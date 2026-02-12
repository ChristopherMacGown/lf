mod adb;
mod build;
mod crc16;
mod devices;
mod env;
mod firmware;
mod flash;
mod loader;
mod project;
mod rc4;
mod rootfs;
mod usb_protocol;

use std::path::Path;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "lf", about = "Luckfox flash tool")]
struct Cli {
    /// Target device by USB port path (from `lf device list`)
    #[arg(long, global = true)]
    device: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize a new firmware project
    Init {
        /// Project name
        name: String,
        /// Device profile (e.g., pico-pro-max)
        #[arg(long)]
        device: String,
    },
    /// Device management
    Device {
        #[command(subcommand)]
        action: DeviceAction,
    },
    /// Firmware image inspection
    Firmware {
        #[command(subcommand)]
        action: FirmwareAction,
    },
    /// Build firmware image from components
    Build {
        #[command(subcommand)]
        action: BuildAction,
    },
    /// Flash firmware to device
    Flash { file: String },
    /// Read sectors from flash
    Read {
        /// Filter by serial prefix (loader mode only)
        #[arg(long)]
        serial: Option<String>,
        sector: u32,
        count: u32,
        outfile: String,
    },
    /// Erase sectors on flash
    Erase {
        /// Filter by serial prefix (loader mode only)
        #[arg(long)]
        serial: Option<String>,
        sector: u32,
        count: u32,
    },
    /// Reset device
    Reset {
        /// Filter by serial prefix (loader mode only)
        #[arg(long)]
        serial: Option<String>,
    },
}

#[derive(Subcommand)]
enum DeviceAction {
    /// List connected Rockchip devices (highlighted prefix = shortest unique --serial value)
    List,
    /// Open interactive ADB shell
    Shell {
        /// Filter by serial prefix
        #[arg(long)]
        serial: Option<String>,
    },
    /// Read or write device serial number (vendor storage)
    Serial {
        /// Filter by serial prefix
        #[arg(long)]
        serial: Option<String>,
        #[command(subcommand)]
        action: SerialAction,
    },
}

#[derive(Subcommand)]
enum SerialAction {
    /// Read serial from vendor storage
    Read,
    /// Write serial to vendor storage
    Write { value: String },
}

#[derive(Subcommand)]
enum FirmwareAction {
    /// Show firmware image contents
    Info { file: String },
}

#[derive(Subcommand)]
enum BuildAction {
    /// Build firmware from package-file
    Pack {
        /// Path to package-file
        package_file: String,
        /// Base directory containing image files
        #[arg(long, default_value = ".")]
        base_dir: String,
        /// Output file path
        #[arg(short, long, default_value = "update.img")]
        output: String,
        /// Device profile name (e.g., pico-pro-max, pico-mini, pico-pi)
        #[arg(long)]
        device: Option<String>,
        /// Model name (defaults to device profile if provided)
        #[arg(long)]
        model: Option<String>,
        /// Manufacturer name
        #[arg(long, default_value = "Luckfox")]
        manufacturer: String,
        /// Chip type (0x36 for RV1106/RV1103, auto-detected from device if provided)
        #[arg(long)]
        chip_type: Option<u32>,
    },
    /// Build download.bin from RKBOOT .ini
    Loader {
        /// Path to RKBOOT .ini file
        rkboot_ini: String,
        /// Base directory for rkbin (contains bin/rv11/ subdirectory)
        #[arg(long, default_value = ".")]
        rkbin_base: String,
        /// Output file path
        #[arg(short, long, default_value = "download.bin")]
        output: String,
    },
    /// Build env.img (U-Boot environment) for device
    Env {
        /// Device profile name
        device: String,
        /// Output file path
        #[arg(short, long, default_value = "env.img")]
        output: String,
        /// Additional environment variables (KEY=VALUE)
        #[arg(long = "var")]
        extra_vars: Vec<String>,
    },
    /// Build rootfs.img from directory or tarball
    Rootfs {
        /// Source directory or .tar.gz file
        source: String,
        /// Device profile name (for partition size)
        device: String,
        /// Output file path
        #[arg(short, long, default_value = "rootfs.img")]
        output: String,
    },
    /// List available device profiles
    ListDevices,
}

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

    let chip_type = chip_type_opt.unwrap_or_else(|| {
        // Both RV1103 and RV1106 use chip code 0x36 (RK1106) for rkImageMaker
        0x36
    });

    let partition_offsets = device_profile.map(devices::partition_map);

    println!("Building firmware from {}", package_file);
    println!("  Base directory: {}", base_dir);
    if let Some(ref dev) = device_profile {
        println!("  Device: {} ({:?}, {:?})", dev.name, dev.soc, dev.boot_medium);
        println!("  Flash: {} MB", dev.flash_mb.map(|m| m.to_string()).unwrap_or_else(|| "SD Card".to_string()));
    }
    println!("  Model: {}", model);
    println!("  Manufacturer: {}", manufacturer);
    println!("  Chip type: 0x{:02x}", chip_type);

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
            .map(|mb| format!("{mb} MB"))
            .unwrap_or_else(|| "SD Card".to_string());
        println!(
            "  {:16} - {:?} {:?}, {} RAM, {} flash, {}",
            device.name,
            device.soc,
            device.boot_medium,
            format!("{} MB", device.ram_mb),
            flash_str,
            device.dts
        );
    }
}

fn cmd_build_loader(rkboot_ini: &str, rkbin_base: &str, output: &str) {
    let rkboot_path = Path::new(rkboot_ini);
    let rkbin_path = Path::new(rkbin_base);
    let output_path = Path::new(output);

    println!("Building download.bin from {}", rkboot_ini);
    println!("  rkbin base: {}", rkbin_base);

    let config = match loader::parse_rkboot(rkboot_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("Failed to parse RKBOOT file: {e}");
            std::process::exit(1);
        }
    };

    println!("  Chip: {}", config.chip_name);
    println!("  Version: {}.{}", config.version_major, config.version_minor);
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

    println!("Download loader written to {} ({} bytes)", output, download_data.len());
}

fn cmd_build_env(device_name: &str, output: &str, extra_vars_str: &[String]) {
    let output_path = Path::new(output);

    let device = match devices::get_device(device_name) {
        Some(d) => d,
        None => {
            eprintln!("Unknown device: {device_name}");
            eprintln!("Available devices:");
            for d in devices::list_devices() {
                eprintln!("  {d}");
            }
            std::process::exit(1);
        }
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

    println!("Environment image written to {}", output);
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

    let device = match devices::get_device(device_name) {
        Some(d) => d,
        None => {
            eprintln!("Unknown device: {device_name}");
            eprintln!("Available devices:");
            for d in devices::list_devices() {
                eprintln!("  {d}");
            }
            std::process::exit(1);
        }
    };

    if device.boot_medium != devices::BootMedium::SpiNand {
        eprintln!("Rootfs UBI images are only for SPI-NAND devices.");
        eprintln!("For SD Card devices, create ext4 images with mkfs.ext4 instead.");
        std::process::exit(1);
    }

    println!("Building rootfs.img for {} ({:?})", device.name, device.soc);
    println!("  Source: {}", source);

    if let Err(e) = rootfs::build_rootfs_img(source_path, output_path, device) {
        eprintln!("Failed to build rootfs.img: {e}");
        std::process::exit(1);
    }

    println!("Rootfs image written to {}", output);
}

fn open_or_die(path: Option<&str>, serial: Option<&str>) -> usb_protocol::DeviceCtx {
    match usb_protocol::open_device(path, serial) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn print_device(dev: &usb_protocol::DeviceCtx) {
    let mode = if dev.maskrom { "maskrom" } else { "loader" };
    println!(
        "Found device: {} (pid=0x{:04x}), mode={}",
        dev.chip_name, dev.pid, mode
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

    if let Err(e) = conn.run_shell() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn cmd_flash(file: &str, path: Option<&str>) {
    let fw = load_firmware(file);
    print_firmware_info(&fw);

    let dev = open_or_die(path, None);
    print_device(&dev);

    let dev = if dev.maskrom {
        let boot_data = match fw.boot_data() {
            Some(d) => d,
            None => {
                eprintln!("Device in maskrom mode but firmware has no boot section");
                std::process::exit(1);
            }
        };
        println!("Device in maskrom mode, uploading boot loader...");
        if let Err(e) = dev.maskrom_upload(boot_data) {
            eprintln!("Maskrom upload failed: {e}");
            std::process::exit(1);
        }
        println!("Boot upload complete, waiting for device...");
        drop(dev);

        let dev = match usb_protocol::wait_for_device(path, 10) {
            Ok(d) => {
                eprintln!();
                d
            }
            Err(e) => {
                eprintln!();
                eprintln!("Failed to re-open device after boot upload: {e}");
                std::process::exit(1);
            }
        };
        print_device(&dev);
        if dev.maskrom {
            eprintln!("Device still in maskrom mode after boot upload");
            std::process::exit(1);
        }
        dev
    } else {
        dev
    };

    if let Err(e) = flash::upgrade_firmware(&dev, &fw) {
        eprintln!("Flash failed: {e}");
        std::process::exit(1);
    }
}

fn cmd_read(sector: u32, count: u32, outfile: &str, path: Option<&str>, serial: Option<&str>) {
    let dev = open_or_die(path, serial);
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
    let dev = open_or_die(path, serial);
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
        Ok(dev) if !dev.maskrom => {
            match dev.vs_read(SN_ID, 0) {
                Ok(data) => {
                    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
                    let sn = String::from_utf8_lossy(&data[..end]);
                    println!("{sn}");
                }
                Err(e) => {
                    eprintln!("VS read failed: {e}");
                    std::process::exit(1);
                }
            }
        }
        Ok(_) => {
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
            adb_vendor_read(&conn, SN_ID);
        }
    }
}

fn cmd_serial_write(value: &str, path: Option<&str>, serial: Option<&str>) {
    match usb_protocol::open_device(path, serial) {
        Ok(dev) if !dev.maskrom => {
            if let Err(e) = dev.vs_write(SN_ID, 0, value.as_bytes()) {
                eprintln!("VS write failed: {e}");
                std::process::exit(1);
            }
            println!("Serial written: {value}");
        }
        Ok(_) => {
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
            adb_vendor_write(&conn, SN_ID, value);
        }
    }
}

/// Embedded lf-vendor ARM binary for ADB deployment.
#[cfg(feature = "adb-vendor")]
const LF_VENDOR_BIN: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/target/armv7-unknown-linux-musleabihf/release/lf-vendor"));

const LF_VENDOR_REMOTE: &str = "/tmp/lf-vendor";

fn adb_ensure_helper(conn: &adb::AdbConn) {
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

fn adb_vendor_read(conn: &adb::AdbConn, id: u16) {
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
    match hex_decode(&hex) {
        Some(data) => {
            let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
            let sn = String::from_utf8_lossy(&data[..end]);
            println!("{sn}");
        }
        None => {
            eprintln!("Invalid hex output from helper: {hex}");
            std::process::exit(1);
        }
    }
}

fn adb_vendor_write(conn: &adb::AdbConn, id: u16, value: &str) {
    adb_ensure_helper(conn);
    let hex: String = value.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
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
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn cmd_reset(path: Option<&str>, serial: Option<&str>) {
    let dev = open_or_die(path, serial);
    print_device(&dev);

    if let Err(e) = dev.reset_device(0x00) {
        eprintln!("Reset failed: {e}");
        std::process::exit(1);
    }
    println!("Device reset");
}

fn main() {
    let cli = Cli::parse();
    let device = cli.device.as_deref();
    match cli.command {
        Command::Init { name, device } => cmd_init(&name, &device),
        Command::Device { action } => match action {
            DeviceAction::List => cmd_device_list(),
            DeviceAction::Shell { serial } => {
                cmd_device_shell(device, serial.as_deref())
            }
            DeviceAction::Serial { serial, action } => match action {
                SerialAction::Read => cmd_serial_read(device, serial.as_deref()),
                SerialAction::Write { value } => {
                    cmd_serial_write(&value, device, serial.as_deref())
                }
            },
        },
        Command::Firmware { action } => match action {
            FirmwareAction::Info { file } => cmd_firmware_info(&file),
        },
        Command::Build { action } => match action {
            BuildAction::Pack {
                package_file,
                base_dir,
                output,
                device,
                model,
                manufacturer,
                chip_type,
            } => cmd_build_pack(
                &package_file,
                &base_dir,
                &output,
                device.as_deref(),
                model.as_deref(),
                &manufacturer,
                chip_type.clone(),
            ),
            BuildAction::Loader {
                rkboot_ini,
                rkbin_base,
                output,
            } => cmd_build_loader(&rkboot_ini, &rkbin_base, &output),
            BuildAction::Env {
                device,
                output,
                extra_vars,
            } => cmd_build_env(&device, &output, &extra_vars),
            BuildAction::Rootfs {
                source,
                device,
                output,
            } => cmd_build_rootfs(&source, &device, &output),
            BuildAction::ListDevices => cmd_build_list_devices(),
        },
        Command::Flash { file } => cmd_flash(&file, device),
        Command::Read {
            serial,
            sector,
            count,
            outfile,
        } => cmd_read(sector, count, &outfile, device, serial.as_deref()),
        Command::Erase {
            serial,
            sector,
            count,
        } => cmd_erase(sector, count, device, serial.as_deref()),
        Command::Reset { serial } => cmd_reset(device, serial.as_deref()),
    }
}
