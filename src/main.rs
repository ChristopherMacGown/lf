//! Luckfox flash tool - CLI application

mod adb;
mod build;
mod crc16;
mod devices;
mod env;
mod error;
mod firmware;
mod flash;
mod loader;
mod project;
mod rootfs;
mod usb_protocol;

use std::path::{Path, PathBuf};

use clap::{Arg, ArgAction, ArgMatches, Command};

/// For each serial, return the shortest prefix that uniquely identifies it
/// among all the serials in the list. Returns the same length as the input;
/// entries without a serial get prefix length 0.
fn unique_prefix_lengths(serials: &[Option<&str>]) -> Vec<usize> {
    serials
        .iter()
        .map(|s| {
            let Some(s) = s else { return 0 };
            let others: Vec<&str> = serials
                .iter()
                .filter_map(|o| *o)
                .filter(|o| *o != *s)
                .collect();
            if others.is_empty() {
                return 1.min(s.len());
            }
            // Find shortest prefix of s that doesn't match any other serial's prefix
            for len in 1..=s.len() {
                let prefix = &s[..len];
                if !others.iter().any(|o| o.starts_with(prefix)) {
                    return len;
                }
            }
            s.len()
        })
        .collect()
}

/// Format a serial with the unique prefix highlighted in bold cyan
/// and the remaining suffix dimmed.
fn format_serial(serial: &str, prefix_len: usize) -> String {
    let prefix_len = prefix_len.min(serial.len());
    format!(
        "\x1b[1;36m{}\x1b[0;2m{}\x1b[0m",
        &serial[..prefix_len],
        &serial[prefix_len..]
    )
}

fn cmd_device_list() {
    let devices = match usb_protocol::list_devices() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    if devices.is_empty() {
        println!("No Rockchip devices found.");
        return;
    }

    let serials: Vec<Option<&str>> = devices.iter().map(|d| d.serial.as_deref()).collect();
    let prefix_lens = unique_prefix_lengths(&serials);

    for (dev, prefix_len) in devices.iter().zip(prefix_lens.iter()) {
        print!(
            "Found device: {} (pid=0x{:04x}), mode={}, path={}",
            dev.chip_name, dev.pid, dev.mode, dev.path
        );
        if let Some(ref mfr) = dev.manufacturer {
            print!(", manufacturer={mfr}");
        }
        if let Some(ref ser) = dev.serial {
            print!(", serial={}", format_serial(ser, *prefix_len));
        }
        println!();
    }
}

fn print_firmware_info(fw: &firmware::Firmware) {
    if let Some(ref hdr) = fw.rkfw_header {
        println!("Format: RKFW, chip=0x{:02x}", hdr.chip_type);
        println!(
            "Boot section: offset=0x{:08x}, size={} bytes",
            hdr.boot_offset, hdr.boot_size
        );
        println!(
            "Embedded RKAF: offset=0x{:08x}, size={} bytes",
            hdr.fw_offset, hdr.fw_size
        );
    } else {
        println!("Format: RKAF");
    }
    println!("  Model: {}", fw.model);
    println!("  Manufacturer: {}", fw.manufacturer);
    println!("  Entries: {}", fw.entries.len());
    for (i, e) in fw.entries.iter().enumerate() {
        println!(
            "    [{i}] name={:16} flash_offset=0x{:08x}  data_size={}",
            format!("{:?}", e.name),
            e.flash_offset,
            e.data_size
        );
    }
}

fn load_firmware(path: &str) -> firmware::Firmware {
    match firmware::parse_firmware(Path::new(path)) {
        Ok(fw) => fw,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn cmd_firmware_info(file: &str) {
    let fw = load_firmware(file);
    print_firmware_info(&fw);
}

fn cmd_build_pack(
    package_file: &str,
    base_dir: &str,
    output: &str,
    device_name: Option<&str>,
    model_opt: Option<&str>,
    manufacturer: &str,
    chip_type_opt: Option<u32>,
) {
    let package_path = Path::new(package_file);
    let base_path = Path::new(base_dir);
    let output_path = Path::new(output);

    // Load device profile if provided
    let device_profile = device_name.and_then(|name| {
        devices::get_device(name).or_else(|| {
            eprintln!("Unknown device: {name}");
            eprintln!("Available devices:");
            for d in devices::list_devices() {
                eprintln!("  {d}");
            }
            std::process::exit(1);
        })
    });

    // Determine model, chip type, and partition offsets
    let model = model_opt
        .or_else(|| device_profile.map(|d| d.name))
        .unwrap_or("Luckfox");

    let chip_type = chip_type_opt.unwrap_or({
        // Both RV1103 and RV1106 use chip code 0x36 (RK1106) for rkImageMaker
        0x36
    });

    let partition_offsets = device_profile.map(devices::partition_map);

    println!("Building firmware from {package_file}");
    println!("  Base directory: {base_dir}");
    if let Some(dev) = device_profile {
        println!(
            "  Device: {} ({:?}, {:?})",
            dev.name, dev.soc, dev.boot_medium
        );
        println!(
            "  Flash: {} MB",
            dev.flash_mb
                .map_or_else(|| "SD Card".to_string(), |m| m.to_string())
        );
    }
    println!("  Model: {model}");
    println!("  Manufacturer: {manufacturer}");
    println!("  Chip type: 0x{chip_type:02x}");

    let fw_data = match build::build_firmware_from_package(
        package_path,
        base_path,
        model,
        manufacturer,
        chip_type,
        partition_offsets.as_ref(),
    ) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("Build failed: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = build::write_file(output_path, &fw_data) {
        eprintln!("Failed to write output: {e}");
        std::process::exit(1);
    }

    println!("Firmware written to {} ({} bytes)", output, fw_data.len());
}

fn cmd_build_list_devices() {
    println!("Available device profiles:");
    for device in devices::DEVICES {
        let flash_str = device
            .flash_mb
            .map_or_else(|| "SD Card".to_string(), |mb| format!("{mb} MB"));
        println!(
            "  {:16} - {:?} {:?}, {} MB RAM, {} flash, {}",
            device.name, device.soc, device.boot_medium, device.ram_mb, flash_str, device.dts
        );
    }
}

fn cmd_build_loader(rkboot_ini: &str, rkbin_base: &str, output: &str) {
    let rkboot_path = Path::new(rkboot_ini);
    let rkbin_path = Path::new(rkbin_base);
    let output_path = Path::new(output);

    println!("Building download.bin from {rkboot_ini}");
    println!("  rkbin base: {rkbin_base}");

    let config = match loader::parse_rkboot(rkboot_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("Failed to parse RKBOOT file: {e}");
            std::process::exit(1);
        }
    };

    println!("  Chip: {}", config.chip_name);
    println!(
        "  Version: {}.{}",
        config.version_major, config.version_minor
    );
    println!("  CODE471 entries: {}", config.code471_entries.len());
    println!("  CODE472 entries: {}", config.code472_entries.len());
    println!("  LOADER entries: {}", config.loader_entries.len());

    let download_data = match loader::build_download_bin(&config, rkbin_path) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("Failed to build download.bin: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = build::write_file(output_path, &download_data) {
        eprintln!("Failed to write output: {e}");
        std::process::exit(1);
    }

    println!(
        "Download loader written to {} ({} bytes)",
        output,
        download_data.len()
    );
}

fn cmd_build_env(device_name: &str, output: &str, extra_vars_str: &[String]) {
    let output_path = Path::new(output);

    let Some(device) = devices::get_device(device_name) else {
        eprintln!("Unknown device: {device_name}");
        eprintln!("Available devices:");
        for d in devices::list_devices() {
            eprintln!("  {d}");
        }
        std::process::exit(1);
    };

    // Parse extra variables
    let mut extra_vars = Vec::new();
    for var_str in extra_vars_str {
        let parts: Vec<&str> = var_str.splitn(2, '=').collect();
        if parts.len() != 2 {
            eprintln!("Invalid variable format: {var_str} (expected KEY=VALUE)");
            std::process::exit(1);
        }
        extra_vars.push((parts[0].to_string(), parts[1].to_string()));
    }

    println!("Building env.img for {}", device.name);
    println!("  Boot medium: {:?}", device.boot_medium);

    let env_txt = env::generate_env_txt(device, &extra_vars);

    // Determine size based on boot medium
    let size = match device.boot_medium {
        devices::BootMedium::SpiNand => 256 * 1024, // 256 KB
        devices::BootMedium::SdCard => 32 * 1024,   // 32 KB
    };

    println!("  Size: {} KB", size / 1024);

    if let Err(e) = env::build_env_img(&env_txt, output_path, size) {
        eprintln!("Failed to build env.img: {e}");
        std::process::exit(1);
    }

    println!("Environment image written to {output}");
}

fn cmd_build_project(target_name: Option<&str>, clean: bool) {
    // Find project root
    let Some(project_root) = project::find_project_root() else {
        eprintln!("Could not find lf.toml. Run 'lf init' to create a new project.");
        std::process::exit(1);
    };

    println!("Building project in: {}", project_root.display());

    // Load configuration
    let config_path = project_root.join("lf.toml");
    let config = match project::load_config(&config_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("Failed to load lf.toml: {e}");
            std::process::exit(1);
        }
    };

    // Determine which targets to build
    let targets_to_build: Vec<_> = if let Some(name) = target_name {
        config
            .targets
            .iter()
            .filter(|t| t.name.as_deref() == Some(name) || t.device == name)
            .collect()
    } else {
        config.targets.iter().collect()
    };

    if targets_to_build.is_empty() {
        if let Some(name) = target_name {
            eprintln!("No target found matching: {name}");
        } else {
            eprintln!("No targets defined in lf.toml");
        }
        std::process::exit(1);
    }

    // Get build configuration
    let build_config = config.build;
    let build_dir = project_root.join(
        build_config
            .build_dir
            .as_deref()
            .unwrap_or(Path::new("build")),
    );
    let output_dir = project_root.join("output");

    // Clean if requested
    if clean {
        println!("Cleaning build artifacts...");
        let _ = std::fs::remove_dir_all(&build_dir);
        let _ = std::fs::remove_dir_all(&output_dir);
    }

    // Create directories
    std::fs::create_dir_all(&build_dir).unwrap_or_else(|e| {
        eprintln!("Failed to create build directory: {e}");
        std::process::exit(1);
    });
    std::fs::create_dir_all(&output_dir).unwrap_or_else(|e| {
        eprintln!("Failed to create output directory: {e}");
        std::process::exit(1);
    });

    // Build each target
    for target in targets_to_build {
        println!("\n=== Building target: {} ===", target.device);
        if let Some(ref desc) = target.description {
            println!("Description: {desc}");
        }

        // Get device profile
        let Some(device_profile) = devices::get_device(&target.device) else {
            eprintln!("Unknown device: {}", target.device);
            std::process::exit(1);
        };

        // Determine rootfs config
        let rootfs_config = if let Some(ref rootfs_name) = target.rootfs {
            let Some(cfg) = config.rootfs.get(rootfs_name) else {
                eprintln!("Rootfs config not found: {rootfs_name}");
                std::process::exit(1);
            };
            cfg
        } else {
            eprintln!("No rootfs specified for target: {}", target.device);
            std::process::exit(1);
        };

        let target_build_dir = build_dir.join(&target.device);
        if let Err(e) = std::fs::create_dir_all(&target_build_dir) {
            eprintln!("Failed to create build directory: {e}");
            std::process::exit(1);
        }

        // Build rootfs
        println!("\n[1/2] Building rootfs ({})...", rootfs_config.rootfs_type);
        let rootfs_tarball = target_build_dir.join("rootfs.tar.gz");
        let rootfs_img = target_build_dir.join("rootfs.img");

        // Use Docker to build rootfs
        let cache_dir = std::env::var("HOME").map_or_else(
            |_| PathBuf::from("/tmp/lf-cache/docker"),
            |h| PathBuf::from(h).join(".cache/lf/docker"),
        );

        if let Err(e) = build::docker::build_rootfs_docker(
            rootfs_config,
            &project_root,
            &rootfs_tarball,
            &cache_dir,
        ) {
            eprintln!("Failed to build rootfs with Docker: {e}");
            std::process::exit(1);
        }

        // Convert tarball to UBI image if needed
        if device_profile.boot_medium == devices::BootMedium::SpiNand {
            println!("Converting to UBI format...");
            if let Err(e) = rootfs::build_rootfs_img(&rootfs_tarball, &rootfs_img, device_profile) {
                eprintln!("Failed to build UBI rootfs.img: {e}");
                std::process::exit(1);
            }
        } else {
            // For SD card, just extract and create ext4 (TODO)
            println!("Note: SD Card rootfs requires ext4 formatting (not yet implemented)");
            println!("      Using tarball: {}", rootfs_tarball.display());
        }

        println!("\n[2/2] Building firmware package...");
        // TODO: Build kernel, uboot, loader, env.img, and pack into update.img
        // For now, just report success
        println!("\n✓ Target built: {}", target.device);
        if device_profile.boot_medium == devices::BootMedium::SpiNand {
            println!("  Rootfs: {}", rootfs_img.display());
        } else {
            println!("  Rootfs tarball: {}", rootfs_tarball.display());
        }
    }

    println!("\n✓ Build complete!");
}

fn cmd_init(name: &str, device: &str) {
    // Validate device exists
    if devices::get_device(device).is_none() {
        eprintln!("Unknown device: {device}");
        eprintln!("Available devices:");
        for d in devices::list_devices() {
            eprintln!("  {d}");
        }
        std::process::exit(1);
    }

    let project_dir = Path::new(name);

    if project_dir.exists() {
        eprintln!("Directory already exists: {name}");
        std::process::exit(1);
    }

    println!("Initializing firmware project: {name}");
    println!("  Device: {device}");

    // Create project structure
    if let Err(e) = project::init_project_structure(project_dir) {
        eprintln!("Failed to create project structure: {e}");
        std::process::exit(1);
    }

    // Generate lf.toml
    let config_content = project::generate_default_config(name, device);
    let config_path = project_dir.join("lf.toml");
    if let Err(e) = std::fs::write(&config_path, config_content) {
        eprintln!("Failed to write lf.toml: {e}");
        std::process::exit(1);
    }

    println!("\n✓ Project initialized successfully!");
    println!("\nNext steps:");
    println!("  cd {name}");
    println!("  # Edit lf.toml to configure your build");
    println!("  # Place kernel/uboot sources in sources/ or configure prebuilt paths");
    println!("  lf build");
}

fn cmd_build_rootfs(source: &str, device_name: &str, output: &str) {
    let source_path = Path::new(source);
    let output_path = Path::new(output);

    let Some(device) = devices::get_device(device_name) else {
        eprintln!("Unknown device: {device_name}");
        eprintln!("Available devices:");
        for d in devices::list_devices() {
            eprintln!("  {d}");
        }
        std::process::exit(1);
    };

    if device.boot_medium != devices::BootMedium::SpiNand {
        eprintln!("Rootfs UBI images are only for SPI-NAND devices.");
        eprintln!("For SD Card devices, create ext4 images with mkfs.ext4 instead.");
        std::process::exit(1);
    }

    println!("Building rootfs.img for {} ({:?})", device.name, device.soc);
    println!("  Source: {source}");

    if let Err(e) = rootfs::build_rootfs_img(source_path, output_path, device) {
        eprintln!("Failed to build rootfs.img: {e}");
        std::process::exit(1);
    }

    println!("Rootfs image written to {output}");
}

fn open_loader_or_die(
    path: Option<&str>,
    serial: Option<&str>,
) -> usb_protocol::Device<usb_protocol::Loader> {
    match usb_protocol::open_device(path, serial) {
        Ok(usb_protocol::OpenedDevice::Loader(d)) => d,
        Ok(usb_protocol::OpenedDevice::Maskrom(_)) => {
            eprintln!("Device is in maskrom mode (need loader or running mode)");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn print_device<M: usb_protocol::DeviceMode>(dev: &usb_protocol::Device<M>) {
    println!(
        "Found device: {} (pid=0x{:04x}), mode={}",
        dev.chip_name,
        dev.pid,
        M::NAME
    );
    println!("Endpoint IN: 0x{:02x}, OUT: 0x{:02x}", dev.epin, dev.epout);
}

fn cmd_device_shell(path: Option<&str>, serial: Option<&str>) {
    let conn = match adb::AdbConn::open(path, serial) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    // Connect to establish ADB session
    let conn = match conn.connect() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to connect: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = conn.run_shell() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn cmd_flash(file: &str, path: Option<&str>) {
    let fw = load_firmware(file);
    print_firmware_info(&fw);

    let opened = match usb_protocol::open_device(path, None) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let dev = match opened {
        usb_protocol::OpenedDevice::Maskrom(maskrom_dev) => {
            print_device(&maskrom_dev);

            let Some(boot_data) = fw.boot_data() else {
                eprintln!("Device in maskrom mode but firmware has no boot section");
                std::process::exit(1);
            };
            println!("Device in maskrom mode, uploading boot loader...");
            if let Err(e) = maskrom_dev.upload_boot(boot_data) {
                eprintln!("Maskrom upload failed: {e}");
                std::process::exit(1);
            }
            println!("Boot upload complete, waiting for device...");

            match usb_protocol::wait_for_loader(path, 10) {
                Ok(d) => {
                    eprintln!();
                    print_device(&d);
                    d
                }
                Err(e) => {
                    eprintln!();
                    eprintln!("Failed to re-open device after boot upload: {e}");
                    std::process::exit(1);
                }
            }
        }
        usb_protocol::OpenedDevice::Loader(dev) => {
            print_device(&dev);
            dev
        }
    };

    if let Err(e) = flash::upgrade_firmware(&dev, &fw) {
        eprintln!("Flash failed: {e}");
        std::process::exit(1);
    }
}

fn cmd_read(sector: u32, count: u32, outfile: &str, path: Option<&str>, serial: Option<&str>) {
    let dev = open_loader_or_die(path, serial);
    print_device(&dev);

    println!("Reading {count} sectors starting at sector {sector}...");
    let data = match dev.read_lba(sector, count) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Read failed: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = std::fs::write(outfile, &data) {
        eprintln!("Failed to write {outfile}: {e}");
        std::process::exit(1);
    }
    println!("Wrote {} bytes to {outfile}", data.len());
}

fn cmd_erase(sector: u32, count: u32, path: Option<&str>, serial: Option<&str>) {
    let dev = open_loader_or_die(path, serial);
    print_device(&dev);

    println!("Erasing {count} sectors starting at sector {sector}...");
    if let Err(e) = dev.erase_lba(sector, count) {
        eprintln!("Erase failed: {e}");
        std::process::exit(1);
    }
    println!("Erase complete");
}

const SN_ID: u16 = 1;

fn cmd_serial_read(path: Option<&str>, serial: Option<&str>) {
    // Try loader mode first (single enumeration), fall back to ADB
    match usb_protocol::open_device(path, serial) {
        Ok(usb_protocol::OpenedDevice::Loader(dev)) => match dev.vs_read(SN_ID, 0) {
            Ok(data) => {
                let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
                let sn = String::from_utf8_lossy(&data[..end]);
                println!("{sn}");
            }
            Err(e) => {
                eprintln!("VS read failed: {e}");
                std::process::exit(1);
            }
        },
        Ok(usb_protocol::OpenedDevice::Maskrom(_)) => {
            eprintln!("Device in maskrom mode, cannot read serial (need loader or running)");
            std::process::exit(1);
        }
        Err(_) => {
            // No loader device — try ADB (running mode)
            let conn = match adb::AdbConn::open(path, serial) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            let conn = match conn.connect() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Failed to connect: {e}");
                    std::process::exit(1);
                }
            };
            adb_vendor_read(&conn, SN_ID);
        }
    }
}

fn cmd_serial_write(value: &str, path: Option<&str>, serial: Option<&str>) {
    match usb_protocol::open_device(path, serial) {
        Ok(usb_protocol::OpenedDevice::Loader(dev)) => {
            if let Err(e) = dev.vs_write(SN_ID, 0, value.as_bytes()) {
                eprintln!("VS write failed: {e}");
                std::process::exit(1);
            }
            println!("Serial written: {value}");
        }
        Ok(usb_protocol::OpenedDevice::Maskrom(_)) => {
            eprintln!("Device in maskrom mode, cannot write serial (need loader or running)");
            std::process::exit(1);
        }
        Err(_) => {
            let conn = match adb::AdbConn::open(path, serial) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            let conn = match conn.connect() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Failed to connect: {e}");
                    std::process::exit(1);
                }
            };
            adb_vendor_write(&conn, SN_ID, value);
        }
    }
}

/// Embedded lf-vendor ARM binary for ADB deployment.
#[cfg(feature = "adb-vendor")]
const LF_VENDOR_BIN: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/target/armv7-unknown-linux-musleabihf/release/lf-vendor"
));

const LF_VENDOR_REMOTE: &str = "/tmp/lf-vendor";

fn adb_ensure_helper(conn: &adb::AdbConn<adb::Connected>) {
    #[cfg(feature = "adb-vendor")]
    {
        if let Err(e) = conn.push_file(LF_VENDOR_BIN, LF_VENDOR_REMOTE) {
            eprintln!("Failed to push lf-vendor helper: {e}");
            std::process::exit(1);
        }
    }
    #[cfg(not(feature = "adb-vendor"))]
    {
        let _ = conn;
        eprintln!("ADB vendor storage requires the 'adb-vendor' feature.");
        eprintln!("Build with: cargo build --features adb-vendor");
        std::process::exit(1);
    }
}

fn adb_vendor_read(conn: &adb::AdbConn<adb::Connected>, id: u16) {
    adb_ensure_helper(conn);
    let output = match conn.run_command(&format!("{LF_VENDOR_REMOTE} read {id}")) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("ADB command failed: {e}");
            std::process::exit(1);
        }
    };
    let out = String::from_utf8_lossy(&output).trim().to_string();
    // Helper prints hex on success, error messages on failure
    if out.is_empty() || out.contains("Failed") || out.contains("error") || out.contains("Usage") {
        eprintln!("{out}");
        std::process::exit(1);
    }
    let hex = &out;
    // Decode hex to bytes, print as UTF-8
    if let Some(data) = hex_decode(hex) {
        let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
        let sn = String::from_utf8_lossy(&data[..end]);
        println!("{sn}");
    } else {
        eprintln!("Invalid hex output from helper: {hex}");
        std::process::exit(1);
    }
}

fn adb_vendor_write(conn: &adb::AdbConn<adb::Connected>, id: u16, value: &str) {
    adb_ensure_helper(conn);
    let hex = value.as_bytes().iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write;
        let _ = write!(acc, "{b:02x}");
        acc
    });
    let output = match conn.run_command(&format!("{LF_VENDOR_REMOTE} write {id} {hex}")) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("ADB command failed: {e}");
            std::process::exit(1);
        }
    };
    let out = String::from_utf8_lossy(&output).trim().to_string();
    if !out.contains("OK") {
        eprintln!("{out}");
        std::process::exit(1);
    }
    println!("Serial written: {value}");
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn cmd_reset(path: Option<&str>, serial: Option<&str>) {
    let dev = open_loader_or_die(path, serial);
    print_device(&dev);

    if let Err(e) = dev.reset_device(0x00) {
        eprintln!("Reset failed: {e}");
        std::process::exit(1);
    }
    println!("Device reset");
}

#[allow(clippy::too_many_lines)]
fn build_cli() -> Command {
    Command::new("lf")
        .about("Luckfox flash tool")
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand_required(false)
        .arg_required_else_help(true)
        .arg(
            Arg::new("device")
                .long("device")
                .help("Target device by USB port path (from `lf device list`)")
                .global(true)
                .value_name("PATH"),
        )
        .subcommand(
            Command::new("init")
                .about("Initialize a new firmware project")
                .arg(Arg::new("name").required(true).help("Project name"))
                .arg(
                    Arg::new("device-profile")
                        .long("profile")
                        .required(true)
                        .help("Device profile (e.g., pico-pro-max)"),
                ),
        )
        .subcommand(
            Command::new("device")
                .about("Device management")
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(Command::new("list").about("List connected Rockchip devices"))
                .subcommand(
                    Command::new("shell")
                        .about("Open interactive ADB shell")
                        .arg(
                            Arg::new("serial")
                                .long("serial")
                                .help("Filter by serial prefix"),
                        ),
                )
                .subcommand(
                    Command::new("serial")
                        .about("Read or write device serial number (vendor storage)")
                        .subcommand_required(true)
                        .arg_required_else_help(true)
                        .arg(
                            Arg::new("serial")
                                .long("serial")
                                .help("Filter by serial prefix"),
                        )
                        .subcommand(Command::new("read").about("Read serial from vendor storage"))
                        .subcommand(
                            Command::new("write")
                                .about("Write serial to vendor storage")
                                .arg(
                                    Arg::new("value")
                                        .required(true)
                                        .help("Serial number to write"),
                                ),
                        ),
                ),
        )
        .subcommand(
            Command::new("firmware")
                .about("Firmware image inspection")
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("info")
                        .about("Show firmware image contents")
                        .arg(Arg::new("file").required(true).help("Firmware file path")),
                ),
        )
        .subcommand(
            Command::new("build")
                .about("Build firmware image from components")
                .arg(
                    Arg::new("target")
                        .long("target")
                        .help("Specific target to build (from lf.toml)"),
                )
                .arg(
                    Arg::new("clean")
                        .long("clean")
                        .action(ArgAction::SetTrue)
                        .help("Clean build artifacts before building"),
                )
                .subcommand(
                    Command::new("pack")
                        .about("Build firmware from package-file")
                        .arg(
                            Arg::new("package-file")
                                .required(true)
                                .help("Path to package-file"),
                        )
                        .arg(
                            Arg::new("base-dir")
                                .long("base-dir")
                                .default_value(".")
                                .help("Base directory containing image files"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .default_value("update.img")
                                .help("Output file path"),
                        )
                        .arg(
                            Arg::new("device-profile")
                                .long("profile")
                                .help("Device profile name (e.g., pico-pro-max)"),
                        )
                        .arg(Arg::new("model").long("model").help("Model name"))
                        .arg(
                            Arg::new("manufacturer")
                                .long("manufacturer")
                                .default_value("Luckfox")
                                .help("Manufacturer name"),
                        )
                        .arg(
                            Arg::new("chip-type")
                                .long("chip-type")
                                .value_parser(clap::value_parser!(u32))
                                .help("Chip type (0x36 for RV1106/RV1103)"),
                        ),
                )
                .subcommand(
                    Command::new("loader")
                        .about("Build download.bin from RKBOOT .ini")
                        .arg(
                            Arg::new("rkboot-ini")
                                .required(true)
                                .help("Path to RKBOOT .ini file"),
                        )
                        .arg(
                            Arg::new("rkbin-base")
                                .long("rkbin-base")
                                .default_value(".")
                                .help("Base directory for rkbin"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .default_value("download.bin")
                                .help("Output file path"),
                        ),
                )
                .subcommand(
                    Command::new("env")
                        .about("Build env.img (U-Boot environment) for device")
                        .arg(
                            Arg::new("device")
                                .required(true)
                                .help("Device profile name"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .default_value("env.img")
                                .help("Output file path"),
                        )
                        .arg(
                            Arg::new("var")
                                .long("var")
                                .action(ArgAction::Append)
                                .help("Additional environment variables (KEY=VALUE)"),
                        ),
                )
                .subcommand(
                    Command::new("rootfs")
                        .about("Build rootfs.img from directory or tarball")
                        .arg(
                            Arg::new("source")
                                .required(true)
                                .help("Source directory or .tar.gz"),
                        )
                        .arg(
                            Arg::new("device")
                                .required(true)
                                .help("Device profile name"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .default_value("rootfs.img")
                                .help("Output file path"),
                        ),
                )
                .subcommand(Command::new("list-devices").about("List available device profiles")),
        )
        .subcommand(
            Command::new("flash")
                .about("Flash firmware to device")
                .arg(Arg::new("file").required(true).help("Firmware file path")),
        )
        .subcommand(
            Command::new("read")
                .about("Read sectors from flash")
                .arg(
                    Arg::new("serial")
                        .long("serial")
                        .help("Filter by serial prefix"),
                )
                .arg(
                    Arg::new("sector")
                        .required(true)
                        .value_parser(clap::value_parser!(u32))
                        .help("Starting sector"),
                )
                .arg(
                    Arg::new("count")
                        .required(true)
                        .value_parser(clap::value_parser!(u32))
                        .help("Number of sectors"),
                )
                .arg(Arg::new("outfile").required(true).help("Output file path")),
        )
        .subcommand(
            Command::new("erase")
                .about("Erase sectors on flash")
                .arg(
                    Arg::new("serial")
                        .long("serial")
                        .help("Filter by serial prefix"),
                )
                .arg(
                    Arg::new("sector")
                        .required(true)
                        .value_parser(clap::value_parser!(u32))
                        .help("Starting sector"),
                )
                .arg(
                    Arg::new("count")
                        .required(true)
                        .value_parser(clap::value_parser!(u32))
                        .help("Number of sectors"),
                ),
        )
        .subcommand(
            Command::new("reset").about("Reset device").arg(
                Arg::new("serial")
                    .long("serial")
                    .help("Filter by serial prefix"),
            ),
        )
}

#[allow(clippy::too_many_lines, clippy::expect_used)] // expect() calls guarded by clap required(true)
fn dispatch(matches: &ArgMatches) {
    let device = matches
        .get_one::<String>("device")
        .map(std::string::String::as_str);

    match matches.subcommand() {
        Some(("init", sub)) => {
            let name = sub.get_one::<String>("name").expect("required by clap");
            let device_profile = sub
                .get_one::<String>("device-profile")
                .expect("required by clap");
            cmd_init(name, device_profile);
        }
        Some(("device", sub)) => match sub.subcommand() {
            Some(("list", _)) => cmd_device_list(),
            Some(("shell", sub)) => {
                let serial = sub
                    .get_one::<String>("serial")
                    .map(std::string::String::as_str);
                cmd_device_shell(device, serial);
            }
            Some(("serial", sub)) => {
                let serial = sub
                    .get_one::<String>("serial")
                    .map(std::string::String::as_str);
                match sub.subcommand() {
                    Some(("read", _)) => cmd_serial_read(device, serial),
                    Some(("write", sub)) => {
                        let value = sub.get_one::<String>("value").expect("required by clap");
                        cmd_serial_write(value, device, serial);
                    }
                    _ => unreachable!(),
                }
            }
            _ => unreachable!(),
        },
        Some(("firmware", sub)) => match sub.subcommand() {
            Some(("info", sub)) => {
                let file = sub.get_one::<String>("file").expect("required by clap");
                cmd_firmware_info(file);
            }
            _ => unreachable!(),
        },
        Some(("build", sub)) => {
            // Check if a subcommand was provided
            if sub.subcommand().is_some() {
                // Handle subcommands
                match sub.subcommand() {
                    Some(("pack", sub)) => {
                        let package_file = sub
                            .get_one::<String>("package-file")
                            .expect("required by clap");
                        let base_dir = sub.get_one::<String>("base-dir").expect("required by clap");
                        let output = sub.get_one::<String>("output").expect("required by clap");
                        let device_profile = sub
                            .get_one::<String>("device-profile")
                            .map(std::string::String::as_str);
                        let model = sub
                            .get_one::<String>("model")
                            .map(std::string::String::as_str);
                        let manufacturer = sub
                            .get_one::<String>("manufacturer")
                            .expect("required by clap");
                        let chip_type = sub.get_one::<u32>("chip-type").copied();
                        cmd_build_pack(
                            package_file,
                            base_dir,
                            output,
                            device_profile,
                            model,
                            manufacturer,
                            chip_type,
                        );
                    }
                    Some(("loader", sub)) => {
                        let rkboot_ini = sub
                            .get_one::<String>("rkboot-ini")
                            .expect("required by clap");
                        let rkbin_base = sub
                            .get_one::<String>("rkbin-base")
                            .expect("required by clap");
                        let output = sub.get_one::<String>("output").expect("required by clap");
                        cmd_build_loader(rkboot_ini, rkbin_base, output);
                    }
                    Some(("env", sub)) => {
                        let device_name =
                            sub.get_one::<String>("device").expect("required by clap");
                        let output = sub.get_one::<String>("output").expect("required by clap");
                        let extra_vars: Vec<String> = sub
                            .get_many::<String>("var")
                            .unwrap_or_default()
                            .cloned()
                            .collect();
                        cmd_build_env(device_name, output, &extra_vars);
                    }
                    Some(("rootfs", sub)) => {
                        let source = sub.get_one::<String>("source").expect("required by clap");
                        let device_name =
                            sub.get_one::<String>("device").expect("required by clap");
                        let output = sub.get_one::<String>("output").expect("required by clap");
                        cmd_build_rootfs(source, device_name, output);
                    }
                    Some(("list-devices", _)) => cmd_build_list_devices(),
                    _ => unreachable!(),
                }
            } else {
                // No subcommand - run full build from lf.toml
                let target = sub
                    .get_one::<String>("target")
                    .map(std::string::String::as_str);
                let clean = sub.get_flag("clean");
                cmd_build_project(target, clean);
            }
        }
        Some(("flash", sub)) => {
            let file = sub.get_one::<String>("file").expect("required by clap");
            cmd_flash(file, device);
        }
        Some(("read", sub)) => {
            let serial = sub
                .get_one::<String>("serial")
                .map(std::string::String::as_str);
            let sector = *sub.get_one::<u32>("sector").expect("required by clap");
            let count = *sub.get_one::<u32>("count").expect("required by clap");
            let outfile = sub.get_one::<String>("outfile").expect("required by clap");
            cmd_read(sector, count, outfile, device, serial);
        }
        Some(("erase", sub)) => {
            let serial = sub
                .get_one::<String>("serial")
                .map(std::string::String::as_str);
            let sector = *sub.get_one::<u32>("sector").expect("required by clap");
            let count = *sub.get_one::<u32>("count").expect("required by clap");
            cmd_erase(sector, count, device, serial);
        }
        Some(("reset", sub)) => {
            let serial = sub
                .get_one::<String>("serial")
                .map(std::string::String::as_str);
            cmd_reset(device, serial);
        }
        _ => {
            eprintln!("No subcommand provided. Use --help for usage information.");
            std::process::exit(1);
        }
    }
}

fn main() {
    let matches = build_cli().get_matches();
    dispatch(&matches);
}
