//! Luckfox flash tool - CLI application

use lf::build;
use lf::build::env;
use lf::build::loader;
use lf::build::overlay;
use lf::build::rootfs;
use lf::config;
use lf::devices;
use lf::doctor;
use lf::error;
use lf::firmware;
use lf::flash;
use lf::project;
use lf::protocol::adb;
use lf::protocol::rockusb as usb_protocol;
use lf::reporter;
use lf::sources;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use clap::{Arg, ArgAction, ArgMatches, Command};
use facet::Facet;

use reporter::{OutputMode, Report, Reporter};

/// Print an error message and exit with the given code.
fn die(msg: &dyn std::fmt::Display, code: i32) -> ! {
    eprintln!("{msg}");
    std::process::exit(code)
}

/// Print an error with a recovery hint (if any) and exit with a differentiated code.
fn die_err(e: &error::Error) -> ! {
    eprintln!("{e}");
    if let Some(hint) = reporter::error_hint(e) {
        eprintln!("hint: {hint}");
    }
    std::process::exit(e.exit_code())
}

/// Find the project root and load its config, or die with a helpful message.
///
/// If `project_dir` is `Some`, uses that directory directly (must contain `lf.toml`).
/// Otherwise searches upward from the current directory.
fn load_project(project_dir: Option<&str>) -> (PathBuf, lf::project::ProjectConfig) {
    let root = project_dir.map_or_else(
        || {
            project::find_project_root().unwrap_or_else(|| {
                die(
                    &"Could not find lf.toml. Run 'lf init' to create a new project.",
                    2,
                )
            })
        },
        |dir| {
            let p = PathBuf::from(dir);
            if !p.join("lf.toml").exists() {
                die(&format!("No lf.toml found in {dir}"), 2);
            }
            p
        },
    );
    let config_path = root.join("lf.toml");
    let config = match project::load_config(&config_path) {
        Ok(cfg) => cfg,
        Err(e) => die_err(&e),
    };
    (root, config)
}

/// Find the most recently built firmware image in the project's build directory.
///
/// Looks for `*-update.img` files and returns the one with the newest mtime.
/// Dies if no project is found or no firmware images exist.
fn resolve_project_firmware(project_dir: Option<&str>, reporter: &Reporter) -> String {
    let (root, config) = load_project(project_dir);
    let build_dir = root.join(
        config
            .build
            .build_dir
            .as_deref()
            .unwrap_or_else(|| Path::new("build")),
    );

    let Ok(entries) = std::fs::read_dir(&build_dir) else {
        die(
            &format!(
                "No build directory at {}. Run 'lf build' first.",
                build_dir.display()
            ),
            2,
        )
    };

    let newest = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if name.ends_with("-update.img") {
                let mtime = path.metadata().ok()?.modified().ok()?;
                Some((path, mtime))
            } else {
                None
            }
        })
        .max_by_key(|(_, mtime)| *mtime);

    let (path, _) = newest.unwrap_or_else(|| {
        die(
            &format!(
                "No *-update.img found in {}. Run 'lf build' first.",
                build_dir.display()
            ),
            2,
        )
    });

    reporter.status(&format!("Using {}", path.display()));
    path.to_string_lossy().into_owned()
}

/// Print "Unknown device" with available profiles and exit.
fn die_unknown_device(name: &str, reporter: &Reporter) -> ! {
    use std::fmt::Write as _;
    eprintln!("Unknown device: {name}");
    let mut buf = String::from("Available devices:\n");
    for d in devices::list_devices() {
        let _ = writeln!(buf, "  {d}");
    }
    reporter.status(buf.trim_end());
    std::process::exit(2)
}

/// JSON-serializable device info for `--json` output.
#[derive(Facet)]
struct DeviceJson {
    path: String,
    pid: String,
    chip: String,
    mode: String,
    serial: Option<String>,
    manufacturer: Option<String>,
}

/// JSON-serializable firmware info.
#[derive(Facet)]
struct FirmwareInfoJson {
    format: String,
    chip_type: Option<String>,
    boot_offset: Option<String>,
    boot_size: Option<u32>,
    model: String,
    manufacturer: String,
    entries: Vec<FirmwareEntryJson>,
}

#[derive(Facet)]
struct FirmwareEntryJson {
    name: String,
    flash_offset: String,
    data_size: u32,
}

/// JSON-serializable device hardware info.
#[derive(Facet)]
struct DeviceHwInfoJson {
    sector_total: u32,
    size_mb: u32,
    block_size: u16,
    page_size: u8,
    ecc_bits: u8,
    manufacturer: String,
    capabilities: String,
}

/// Resolve an output file path with project-aware defaults.
///
/// - If `explicit` is `Some`, returns it as-is.
/// - If in a project (lf.toml found), resolves device from hint / config / single target
///   and returns `<project_root>/build/<device>/<filename>`.
/// - Otherwise, returns `<default_filename>` (CWD).
///
/// Placeholder in output path templates, replaced by the resolved device name.
const DEVICE_PLACEHOLDER: &str = "$DEVICE";

fn resolve_output(
    explicit: Option<&str>,
    default_filename: &str,
    device_hint: Option<&str>,
) -> String {
    if let Some(path) = explicit {
        return path.to_string();
    }

    if let Some(project_root) = project::find_project_root() {
        let device = device_hint.map(str::to_string).or_else(|| {
            let config_path = project_root.join("lf.toml");
            let config = project::load_config(&config_path).ok()?;
            config
                .project
                .device
                .or_else(|| (config.targets.len() == 1).then(|| config.targets[0].device.clone()))
        });

        if let Some(device) = device {
            let path = project_root
                .join("build")
                .join(default_filename.replace(DEVICE_PLACEHOLDER, &device));
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            return path.display().to_string();
        }
    }

    default_filename
        .replace(DEVICE_PLACEHOLDER, "unknown")
        .to_string()
}

fn cmd_device_list(reporter: &Reporter) {
    let devices = match usb_protocol::list_devices() {
        Ok(d) => d,
        Err(e) => die_err(&e),
    };

    if reporter.is_json() {
        let entries: Vec<DeviceJson> = devices
            .iter()
            .map(|d| DeviceJson {
                path: d.path.clone(),
                pid: format!("0x{:04x}", d.pid),
                chip: d.chip_name.clone(),
                mode: d.mode.clone(),
                serial: d.serial.clone(),
                manufacturer: d.manufacturer.clone(),
            })
            .collect();
        match facet_json::to_string(&entries) {
            Ok(s) => println!("{s}"),
            Err(e) => die(&format!("JSON serialization failed: {e}"), 1),
        }
        return;
    }

    if devices.is_empty() {
        reporter.status("No Rockchip devices found.");
        return;
    }

    let serials: Vec<Option<&str>> = devices.iter().map(|d| d.serial.as_deref()).collect();
    let prefix_lens = reporter::unique_prefix_lengths(&serials);
    let color = reporter.use_color();

    for (dev, prefix_len) in devices.iter().zip(prefix_lens.iter()) {
        use std::fmt::Write;
        let mut line = format!(
            "Found device: {} (pid=0x{:04x}), mode={}, path={}",
            dev.chip_name, dev.pid, dev.mode, dev.path
        );
        if let Some(ref mfr) = dev.manufacturer {
            let _ = write!(line, ", manufacturer={mfr}");
        }
        if let Some(ref ser) = dev.serial {
            let _ = write!(
                line,
                ", serial={}",
                reporter::format_serial(ser, *prefix_len, color)
            );
        }
        reporter.status(&line);
    }
}

fn report_device<M: usb_protocol::DeviceMode>(dev: &usb_protocol::Device<M>, reporter: &Reporter) {
    reporter.status(&format!(
        "Found device: {} (pid=0x{:04x}), mode={}",
        dev.chip_name,
        dev.pid,
        M::NAME
    ));
    reporter.verbose(&format!(
        "Endpoint IN: 0x{:02x}, OUT: 0x{:02x}",
        dev.epin, dev.epout
    ));
}

fn print_firmware_info(fw: &firmware::Firmware, reporter: &Reporter) {
    if let Some(ref hdr) = fw.rkfw_header {
        reporter.status(&format!("Format: RKFW, chip=0x{:02x}", hdr.chip_type));
        reporter.status(&format!(
            "  Boot: offset=0x{:08x}, size={}",
            hdr.boot_offset, hdr.boot_size
        ));
    } else {
        reporter.status("Format: RKAF");
    }
    reporter.status(&format!("  Model: {}", fw.model));
    reporter.status(&format!("  Manufacturer: {}", fw.manufacturer));
    let partitions: Vec<_> = fw
        .entries
        .iter()
        .filter(|e| e.name != "bootloader" && e.name != "package-file")
        .collect();
    reporter.status(&format!("  Partitions: {}", partitions.len()));
    for (i, e) in partitions.iter().enumerate() {
        reporter.status(&format!(
            "    [{i}] name={:16} flash_offset=0x{:08x}  data_size={}",
            format!("{:?}", e.name),
            e.flash_offset,
            e.data_size
        ));
    }
}

fn load_firmware(path: &str) -> firmware::Firmware {
    match firmware::parse_firmware(Path::new(path)) {
        Ok(fw) => fw,
        Err(e) => die_err(&e),
    }
}

fn cmd_firmware_info(file: &str, reporter: &Reporter) {
    let fw = load_firmware(file);
    if reporter.is_json() {
        let info = FirmwareInfoJson {
            format: if fw.rkfw_header.is_some() {
                "RKFW".to_string()
            } else {
                "RKAF".to_string()
            },
            chip_type: fw
                .rkfw_header
                .as_ref()
                .map(|h| format!("0x{:02x}", h.chip_type)),
            boot_offset: fw
                .rkfw_header
                .as_ref()
                .map(|h| format!("0x{:08x}", h.boot_offset)),
            boot_size: fw.rkfw_header.as_ref().map(|h| h.boot_size),
            model: fw.model.clone(),
            manufacturer: fw.manufacturer.clone(),
            entries: fw
                .entries
                .iter()
                .filter(|e| e.name != "bootloader" && e.name != "package-file")
                .map(|e| FirmwareEntryJson {
                    name: e.name.clone(),
                    flash_offset: format!("0x{:08x}", e.flash_offset),
                    data_size: e.data_size,
                })
                .collect(),
        };
        match facet_json::to_string(&info) {
            Ok(s) => println!("{s}"),
            Err(e) => die(&format!("JSON serialization failed: {e}"), 1),
        }
        return;
    }
    print_firmware_info(&fw, reporter);
}

fn cmd_firmware_unpack(file: &str, output_dir: &str, reporter: &Reporter) {
    let fw = load_firmware(file);
    print_firmware_info(&fw, reporter);

    let out = Path::new(output_dir);
    if let Err(e) = std::fs::create_dir_all(out) {
        die(&format!("Failed to create output directory: {e}"), 1);
    }

    // Extract boot section if present
    if let Some(boot) = fw.boot_data() {
        let boot_path = out.join("boot.bin");
        if let Err(e) = std::fs::write(&boot_path, boot) {
            die(&format!("Failed to write {}: {e}", boot_path.display()), 1);
        }
        reporter.status(&format!("  Extracted boot.bin ({} bytes)", boot.len()));
    }

    // Extract each partition entry
    for entry in &fw.entries {
        let data = match fw.entry_data(entry) {
            Ok(d) => d,
            Err(e) => die_err(&e),
        };
        // Use the entry name as filename, sanitizing path separators
        let name = entry.name.replace('/', "_").replace('\\', "_");
        let entry_path = out.join(&name);
        if let Err(e) = std::fs::write(&entry_path, data) {
            die(&format!("Failed to write {}: {e}", entry_path.display()), 1);
        }
        reporter.status(&format!("  Extracted {name} ({} bytes)", data.len()));
    }

    reporter.complete(&format!(
        "Unpacked {} entries to {output_dir}",
        fw.entries.len()
    ));
}

fn cmd_build_pack(
    package_file: &str,
    base_dir: &str,
    output: &str,
    device_name: Option<&str>,
    model_opt: Option<&str>,
    manufacturer: &str,
    chip_type_opt: Option<u32>,
    reporter: &Reporter,
) {
    let package_path = Path::new(package_file);
    let base_path = Path::new(base_dir);
    let output_path = Path::new(output);

    // Load device profile if provided
    let device_profile = device_name
        .and_then(|name| devices::get_device(name).or_else(|| die_unknown_device(name, reporter)));

    // Determine model, chip type, and partition offsets
    let model = model_opt
        .or_else(|| device_profile.map(|d| d.name))
        .unwrap_or("Luckfox");

    let chip_type =
        chip_type_opt.unwrap_or_else(|| device_profile.map_or(0x36, devices::rkfw_chip_type));

    let partition_offsets = device_profile.map(devices::partition_map);

    reporter.status(&format!("Building firmware from {package_file}"));
    reporter.status(&format!("  Base directory: {base_dir}"));
    if let Some(dev) = device_profile {
        reporter.status(&format!(
            "  Device: {} ({:?}, {:?})",
            dev.name, dev.soc, dev.boot_medium
        ));
        reporter.status(&format!(
            "  Flash: {}",
            dev.flash_mb
                .map_or_else(|| "SD Card".to_string(), |m| format!("{m} MB"))
        ));
    }
    reporter.status(&format!("  Model: {model}"));
    reporter.status(&format!("  Manufacturer: {manufacturer}"));
    reporter.status(&format!("  Chip type: 0x{chip_type:02x}"));

    let fw_data = match build::build_firmware_from_package(
        package_path,
        base_path,
        model,
        manufacturer,
        chip_type,
        partition_offsets.as_ref(),
    ) {
        Ok(data) => data,
        Err(e) => die_err(&e),
    };

    if let Err(e) = build::write_file(output_path, &fw_data) {
        die_err(&error::Error::from(e));
    }

    reporter.complete(&format!(
        "Firmware written to {} ({} bytes)",
        output,
        fw_data.len()
    ));
}

fn cmd_build_list_devices(reporter: &Reporter) {
    reporter.status("Available device profiles:");
    for device in devices::DEVICES {
        let flash_str = device
            .flash_mb
            .map_or_else(|| "SD Card".to_string(), |mb| format!("{mb} MB"));
        reporter.status(&format!(
            "  {:16} - {:?} {:?}, {} MB RAM, {} flash, {}",
            device.name, device.soc, device.boot_medium, device.ram_mb, flash_str, device.dts
        ));
    }
}

fn cmd_build_loader(
    ini_file: Option<&str>,
    profile_name: Option<&str>,
    rkbin_base: Option<&str>,
    output: &str,
    reporter: &Reporter,
) {
    let output_path = Path::new(output);

    // Resolve config + rkbin base from one of three sources
    #[allow(clippy::option_if_let_else)] // Chained fallback logic is clearer as if-let
    let (config, resolved_rkbin) = match (ini_file, profile_name) {
        (Some(ini), _) => {
            // Mode 1: Explicit .ini file
            let Some(base) = rkbin_base else {
                die(&"--rkbin-base is required when using --ini-file", 2);
            };
            reporter.status(&format!("Building download.bin from {ini}"));
            let config = match loader::parse_rkboot(Path::new(ini)) {
                Ok(cfg) => cfg,
                Err(e) => die_err(&e),
            };
            (config, PathBuf::from(base))
        }
        (None, Some(name)) => {
            // Mode 2: Named device profile (standalone)
            let Some(base) = rkbin_base else {
                die(
                    &"--rkbin-base is required when using --profile without a project",
                    2,
                );
            };
            let Some(profile) = devices::get_device(name) else {
                die_unknown_device(name, reporter);
            };
            reporter.status(&format!("Building download.bin for profile {name}"));
            (
                loader::rkboot_config_from_profile(profile),
                PathBuf::from(base),
            )
        }
        (None, None) => {
            // Mode 3: Derive from lf.toml project, or error
            let Some(project_root) = project::find_project_root() else {
                die(&"No --ini-file, --profile, or lf.toml project found", 2);
            };
            let config_path = project_root.join("lf.toml");
            let proj = match project::load_config(&config_path) {
                Ok(cfg) => cfg,
                Err(e) => die_err(&e),
            };

            let device_name = proj.project.device.as_deref().unwrap_or_else(|| {
                if proj.targets.len() == 1 {
                    proj.targets[0].device.as_str()
                } else {
                    die(
                        &"Multiple targets in lf.toml; use --profile to select a device",
                        2,
                    );
                }
            });

            let Some(profile) = devices::get_device(device_name) else {
                die_unknown_device(device_name, reporter);
            };

            let base =
                rkbin_base.map_or_else(|| project_root.join(&proj.sources.rkbin), PathBuf::from);

            reporter.status(&format!(
                "Building download.bin for {} (from lf.toml)",
                profile.name
            ));
            (loader::rkboot_config_from_profile(profile), base)
        }
    };

    reporter.status(&format!("  rkbin base: {}", resolved_rkbin.display()));
    reporter.status(&format!("  Chip: {}", config.chip_name));
    reporter.status(&format!(
        "  Version: {}.{}",
        config.version_major, config.version_minor
    ));
    reporter.status(&format!(
        "  CODE471 entries: {}",
        config.code471_entries.len()
    ));
    reporter.status(&format!(
        "  CODE472 entries: {}",
        config.code472_entries.len()
    ));
    reporter.status(&format!(
        "  LOADER entries: {}",
        config.loader_entries.len()
    ));

    let download_data = match loader::build_download_bin(&config, &resolved_rkbin) {
        Ok(data) => data,
        Err(e) => die_err(&e),
    };

    if let Err(e) = build::write_file(output_path, &download_data) {
        die_err(&error::Error::from(e));
    }

    reporter.complete(&format!(
        "Download loader written to {} ({} bytes)",
        output,
        download_data.len()
    ));
}

fn cmd_build_env(device_name: &str, output: &str, extra_vars_str: &[String], reporter: &Reporter) {
    let output_path = Path::new(output);

    let Some(device) = devices::get_device(device_name) else {
        die_unknown_device(device_name, reporter);
    };

    // Parse extra variables
    let mut extra_vars = Vec::new();
    for var_str in extra_vars_str {
        let parts: Vec<&str> = var_str.splitn(2, '=').collect();
        if parts.len() != 2 {
            die(
                &format!("Invalid variable format: {var_str} (expected KEY=VALUE)"),
                2,
            );
        }
        extra_vars.push((parts[0].to_string(), parts[1].to_string()));
    }

    reporter.status(&format!("Building env.img for {}", device.name));
    reporter.status(&format!("  Boot medium: {:?}", device.boot_medium));

    let env_txt = env::generate_env_txt(device, &extra_vars);

    // Determine size based on boot medium
    let size = match device.boot_medium {
        devices::BootMedium::SpiNand => 256 * 1024, // 256 KB
        devices::BootMedium::SdCard => 32 * 1024,   // 32 KB
    };

    reporter.status(&format!("  Size: {} KB", size / 1024));

    if let Err(e) = env::build_env_img(&env_txt, output_path, size) {
        die_err(&e);
    }

    reporter.complete(&format!("Environment image written to {output}"));
}

fn cmd_build_kernel(output_dir: Option<&str>, project_dir: Option<&str>, reporter: &Reporter) {
    let (project_root, config) = load_project(project_dir);

    let device_name = config.project.device.as_deref().unwrap_or_else(|| {
        if config.targets.len() == 1 {
            config.targets[0].device.as_str()
        } else {
            die(
                &"Multiple targets in lf.toml; set project.device to select one",
                2,
            );
        }
    });
    let Some(profile) = devices::get_device(device_name) else {
        die_unknown_device(device_name, reporter);
    };

    let kernel_config = config.kernel.as_ref().unwrap_or_else(|| {
        die(&"No [kernel] section in lf.toml", 2);
    });

    let kernel_src = kernel_config
        .path
        .as_ref()
        .map(|p| project_root.join(p))
        .or_else(|| config.sources.kernel.clone())
        .unwrap_or_else(|| {
            die(
                &"No kernel source path (set [kernel].path or sources.kernel in lf.toml)",
                2,
            );
        });

    let rkbin = project_root.join(&config.sources.rkbin);
    let toolchain =
        match build::uboot::discover_toolchain(config.sources.toolchain.as_deref(), &rkbin) {
            Ok(tc) => tc,
            Err(e) => die_err(&e),
        };

    let out_dir = output_dir.map_or_else(
        || project_root.join("build").join(device_name),
        PathBuf::from,
    );
    std::fs::create_dir_all(&out_dir).unwrap_or_else(|e| {
        die(&format!("Failed to create output dir: {e}"), 1);
    });

    let defconfig = kernel_config.defconfig.as_deref();
    let dtb_override = kernel_config.dtb.as_deref();
    let fragments: Vec<PathBuf> = kernel_config
        .config_fragments
        .iter()
        .map(|f| project_root.join(f))
        .collect();

    reporter.status(&format!("Building kernel for {device_name}"));
    reporter.verbose(&format!("  Source:    {}", kernel_src.display()));
    reporter.verbose(&format!("  Toolchain: {}", toolchain.display()));
    if let Some(dc) = defconfig {
        reporter.verbose(&format!("  Defconfig: {dc}"));
    }

    match build::kernel::build_kernel(
        &kernel_src,
        &toolchain,
        profile,
        defconfig,
        &fragments,
        dtb_override,
        &out_dir,
        reporter,
    ) {
        Ok(out) => {
            reporter.complete(&format!("boot.img written to {}", out.boot_img.display()));
        }
        Err(e) => die_err(&e),
    }
}

fn cmd_build_project(
    target_name: Option<&str>,
    clean: bool,
    output_override: Option<&str>,
    project_dir: Option<&str>,
    skip_preflight: bool,
    reporter: &Reporter,
) {
    // Find project root and load config
    let (project_root, config) = load_project(project_dir);

    reporter.verbose(&format!("Project root: {}", project_root.display()));

    // Preflight: covers source existence + docker/buildx/binfmt + mtd-utils.
    if !skip_preflight {
        let ctx = doctor::CheckContext {
            project: Some(&config),
            project_root: Some(project_root.as_path()),
        };
        if let Err(e) = doctor::preflight(&ctx, reporter) {
            die_err(&e);
        }
    }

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
            die(&format!("No target found matching: {name}"), 2);
        } else {
            die(&"No targets defined in lf.toml", 2);
        }
    }

    // Get build configuration
    let build_config = &config.build;
    let build_dir = project_root.join(
        build_config
            .build_dir
            .as_deref()
            .unwrap_or_else(|| Path::new("build")),
    );

    // Clean if requested
    if clean {
        reporter.status("Cleaning build artifacts...");
        let _ = std::fs::remove_dir_all(&build_dir);
    }

    // Create build directory
    std::fs::create_dir_all(&build_dir).unwrap_or_else(|e| {
        die(&format!("Failed to create build directory: {e}"), 1);
    });

    // Build each target
    for target in targets_to_build {
        reporter.status(&format!("Building target: {}", target.device));
        if let Some(ref desc) = target.description {
            reporter.verbose(&format!("  Description: {desc}"));
        }

        // Get device profile
        let Some(device_profile) = devices::get_device(&target.device) else {
            die_unknown_device(&target.device, reporter);
        };

        // Determine rootfs config
        let rootfs_config = if let Some(ref rootfs_name) = target.rootfs {
            let Some(cfg) = config.rootfs.get(rootfs_name) else {
                die(&format!("Rootfs config not found: {rootfs_name}"), 2);
            };
            cfg
        } else {
            die(
                &format!("No rootfs specified for target: {}", target.device),
                2,
            );
        };

        let target_build_dir = build_dir.join(&target.device);
        if let Err(e) = std::fs::create_dir_all(&target_build_dir) {
            die(&format!("Failed to create build directory: {e}"), 1);
        }

        build_target_rootfs(
            rootfs_config,
            &project_root,
            device_profile,
            &target_build_dir,
            reporter,
        );
        build_target_uboot(
            &config,
            &project_root,
            device_profile,
            &target_build_dir,
            reporter,
        );
        build_target_kernel(
            &config,
            &project_root,
            device_profile,
            &target_build_dir,
            reporter,
        );
        build_target_package(
            &config,
            build_config,
            &project_root,
            device_profile,
            target,
            &build_dir,
            &target_build_dir,
            output_override,
            reporter,
        );
    }

    reporter.complete("Build complete");
}

fn build_target_rootfs(
    rootfs_config: &project::RootfsConfig,
    project_root: &Path,
    device_profile: &devices::DeviceProfile,
    target_build_dir: &Path,
    reporter: &Reporter,
) {
    reporter.status(&format!(
        "[1/4] Building rootfs ({})...",
        rootfs_config.rootfs_type
    ));
    let rootfs_tarball = target_build_dir.join("rootfs.tar.gz");
    let rootfs_img = target_build_dir.join("rootfs.img");

    let cache_dir = std::env::var("HOME").map_or_else(
        |_| PathBuf::from("/tmp/lf-cache/docker"),
        |h| PathBuf::from(h).join(".cache/lf/docker"),
    );

    if let Err(e) = build::docker::build_rootfs_docker(
        rootfs_config,
        project_root,
        &rootfs_tarball,
        &cache_dir,
        reporter,
    ) {
        die_err(&e);
    }

    if device_profile.boot_medium == devices::BootMedium::SpiNand {
        reporter.verbose("Converting to UBI format...");
        if let Err(e) =
            rootfs::build_rootfs_img(&rootfs_tarball, &rootfs_img, device_profile, reporter)
        {
            die_err(&e);
        }
    } else {
        reporter.verbose("Note: SD Card rootfs requires ext4 formatting (not yet implemented)");
        reporter.verbose(&format!(
            "      Using tarball: {}",
            rootfs_tarball.display()
        ));
    }

    let rootfs_size = std::fs::metadata(&rootfs_tarball)
        .map(|m| m.len())
        .unwrap_or(0);
    reporter.status(&format!(
        "  Rootfs built ({})",
        format_byte_size(rootfs_size)
    ));
}

#[allow(clippy::too_many_lines)]
fn build_target_uboot(
    config: &project::ProjectConfig,
    project_root: &Path,
    device_profile: &devices::DeviceProfile,
    target_build_dir: &Path,
    reporter: &Reporter,
) {
    reporter.status("[2/4] Building U-Boot...");
    let uboot_dir = target_build_dir.join("uboot");
    let Some(ref uboot_config) = config.uboot else {
        reporter.status("  U-Boot skipped (no [uboot] in lf.toml)");
        return;
    };

    if let Some(ref prebuilt) = uboot_config.prebuilt {
        let prebuilt_path = project_root.join(prebuilt);
        reporter.verbose(&format!(
            "  Using prebuilt U-Boot: {}",
            prebuilt_path.display()
        ));
        reporter.status("  Warning: rockusb support cannot be guaranteed with prebuilt images");
        if let Err(e) = std::fs::create_dir_all(&uboot_dir) {
            die(&format!("Failed to create uboot build dir: {e}"), 1);
        }
        if let Err(e) = std::fs::copy(&prebuilt_path, uboot_dir.join("uboot.img")) {
            die(&format!("Failed to copy prebuilt uboot.img: {e}"), 1);
        }
        reporter.status("  U-Boot copied (prebuilt)");
        return;
    }

    let uboot_src = uboot_config
        .path
        .as_ref()
        .map(|p| project_root.join(p))
        .or_else(|| config.sources.uboot.clone());

    let Some(uboot_src) = uboot_src else {
        reporter.status("  U-Boot skipped (set sources.uboot or [uboot].path in lf.toml)");
        return;
    };

    if uboot_dir.join("uboot.img").exists() {
        reporter.status("  U-Boot already built (use --clean to rebuild)");
        return;
    }

    let rkbin = project_root.join(&config.sources.rkbin);
    let toolchain =
        match build::uboot::discover_toolchain(config.sources.toolchain.as_deref(), &rkbin) {
            Ok(tc) => tc,
            Err(e) => die_err(&e),
        };

    reporter.verbose(&format!("  Source:    {}", uboot_src.display()));
    reporter.verbose(&format!("  Toolchain: {}", toolchain.display()));
    reporter.verbose(&format!("  Defconfig: {}", device_profile.uboot_defconfig));
    reporter.verbose(&format!(
        "  Medium:    {}",
        device_profile.uboot_medium_fragment
    ));
    let rockusb_note = match device_profile.boot_medium {
        devices::BootMedium::SdCard => "enabled (U-Boot rockusb)",
        devices::BootMedium::SpiNand => "via rkbin loader (download → rbrom → maskrom)",
    };
    reporter.verbose(&format!("  Rockusb:   {rockusb_note}"));

    match build::uboot::build_uboot(
        &uboot_src,
        &rkbin,
        &toolchain,
        device_profile,
        &uboot_dir,
        reporter,
    ) {
        Ok(out) => {
            reporter.verbose(&format!("  Output: {}", out.uboot_img.display()));
            if out.idblock_img.is_some() {
                reporter.verbose("  Idblock: built with compiled SPL");
            }
            reporter.status("  U-Boot compiled");
        }
        Err(e) => die_err(&e),
    }
}

fn build_target_kernel(
    config: &project::ProjectConfig,
    project_root: &Path,
    device_profile: &devices::DeviceProfile,
    target_build_dir: &Path,
    reporter: &Reporter,
) {
    reporter.status("[3/4] Building kernel...");
    let boot_img_path = target_build_dir.join("boot.img");

    let Some(ref kernel_config) = config.kernel else {
        reporter.status("  Kernel skipped (no [kernel] in lf.toml)");
        return;
    };

    if let Some(ref prebuilt) = kernel_config.prebuilt {
        let prebuilt_path = project_root.join(prebuilt);
        reporter.verbose(&format!(
            "  Using prebuilt boot.img: {}",
            prebuilt_path.display()
        ));
        if let Err(e) = std::fs::copy(&prebuilt_path, &boot_img_path) {
            die(&format!("Failed to copy prebuilt boot.img: {e}"), 1);
        }
        reporter.status("  Kernel copied (prebuilt)");
        return;
    }

    if boot_img_path.exists() {
        reporter.status("  Kernel already built (use --clean to rebuild)");
        return;
    }

    let kernel_src = kernel_config
        .path
        .as_ref()
        .map(|p| project_root.join(p))
        .or_else(|| config.sources.kernel.clone());

    let Some(kernel_src) = kernel_src else {
        reporter.status("  Kernel skipped (set [kernel].path or sources.kernel in lf.toml)");
        return;
    };

    let rkbin = project_root.join(&config.sources.rkbin);
    let toolchain =
        match build::uboot::discover_toolchain(config.sources.toolchain.as_deref(), &rkbin) {
            Ok(tc) => tc,
            Err(e) => die_err(&e),
        };

    let defconfig = kernel_config.defconfig.as_deref();
    let dtb_override = kernel_config.dtb.as_deref();

    let fragments: Vec<PathBuf> = kernel_config
        .config_fragments
        .iter()
        .map(|f| project_root.join(f))
        .collect();

    reporter.verbose(&format!("  Source:    {}", kernel_src.display()));
    reporter.verbose(&format!("  Toolchain: {}", toolchain.display()));
    if let Some(dc) = defconfig {
        reporter.verbose(&format!("  Defconfig: {dc}"));
    }

    match build::kernel::build_kernel(
        &kernel_src,
        &toolchain,
        device_profile,
        defconfig,
        &fragments,
        dtb_override,
        target_build_dir,
        reporter,
    ) {
        Ok(out) => {
            reporter.verbose(&format!("  Output: {}", out.boot_img.display()));
            reporter.status("  Kernel compiled + FIT packaged");
        }
        Err(e) => die_err(&e),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn build_target_package(
    config: &project::ProjectConfig,
    build_config: &project::BuildConfig,
    project_root: &Path,
    device_profile: &devices::DeviceProfile,
    target: &project::Target,
    build_dir: &Path,
    target_build_dir: &Path,
    output_override: Option<&str>,
    reporter: &Reporter,
) {
    reporter.status("[4/4] Packaging firmware...");

    // Build download.bin (boot loader)
    let rkbin_base = project_root.join(&config.sources.rkbin);
    let rkboot_config = loader::rkboot_config_from_profile(device_profile);
    let download_data = match loader::build_download_bin(&rkboot_config, &rkbin_base) {
        Ok(data) => data,
        Err(e) => die_err(&e),
    };
    let download_path = target_build_dir.join("download.bin");
    if let Err(e) = std::fs::write(&download_path, &download_data) {
        die(&format!("Failed to write download.bin: {e}"), 1);
    }
    reporter.verbose(&format!("  download.bin: {} bytes", download_data.len()));

    // Build idblock.img — use Docker-built version if it exists, else fall back to rkbin blobs
    let idblock_dir = target_build_dir.join("uboot");
    if let Err(e) = std::fs::create_dir_all(&idblock_dir) {
        die(&format!("Failed to create uboot dir: {e}"), 1);
    }
    let idblock_path = idblock_dir.join("idblock.img");
    if idblock_path.exists() {
        reporter.verbose("  idblock.img already built (use --clean to rebuild)");
    } else {
        reporter.verbose("  Building idblock.img from rkbin pre-built SPL (fallback)");
        let idblock_data = match loader::build_idblock(device_profile, &rkbin_base, None) {
            Ok(data) => data,
            Err(e) => die_err(&e),
        };
        if let Err(e) = std::fs::write(&idblock_path, &idblock_data) {
            die(&format!("Failed to write idblock.img: {e}"), 1);
        }
        reporter.verbose(&format!(
            "  idblock.img: {} bytes (rkbin fallback)",
            idblock_data.len()
        ));
    }

    // Build env.img
    let extra_vars: Vec<(String, String)> = config
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let env_txt = env::generate_env_txt(device_profile, &extra_vars);
    let env_size = match device_profile.boot_medium {
        devices::BootMedium::SpiNand => 256 * 1024,
        devices::BootMedium::SdCard => 32 * 1024,
    };
    let env_img_path = target_build_dir.join("env.img");
    if let Err(e) = env::build_env_img(&env_txt, &env_img_path, env_size) {
        die_err(&e);
    }
    reporter.verbose(&format!("  env.img: {env_size} bytes"));

    // Write package-file
    let mut pkg_lines = Vec::new();
    pkg_lines.push("package-file\tpackage-file".to_string());
    pkg_lines.push("bootloader\tdownload.bin".to_string());
    pkg_lines.push("env\tenv.img".to_string());

    let conditional_entries: &[(&str, &str)] = &[
        ("idblock", "uboot/idblock.img"),
        ("uboot", "uboot/uboot.img"),
        ("boot", "boot.img"),
        ("rootfs", "rootfs.img"),
        ("oem", "oem.img"),
        ("userdata", "userdata.img"),
    ];
    for &(name, path) in conditional_entries {
        if target_build_dir.join(path).exists() {
            pkg_lines.push(format!("{name}\t{path}"));
        } else if name == "rootfs" && device_profile.boot_medium == devices::BootMedium::SpiNand {
            reporter.status(&format!(
                "  Warning: {path} not found, firmware will be incomplete"
            ));
        }
    }

    let pkg_content = pkg_lines.join("\n") + "\n";
    let pkg_file_path = target_build_dir.join("package-file");
    if let Err(e) = std::fs::write(&pkg_file_path, &pkg_content) {
        die(&format!("Failed to write package-file: {e}"), 1);
    }

    // Build firmware image
    let model = build_config.model.as_deref().unwrap_or(device_profile.name);
    let manufacturer = build_config.manufacturer.as_deref().unwrap_or("Luckfox");
    let partition_offsets = devices::partition_map(device_profile);

    let fw_output = output_override.map_or_else(
        || build_dir.join(format!("{}-update.img", target.device)),
        PathBuf::from,
    );
    reporter.verbose(&format!("  Model: {model}"));
    reporter.verbose(&format!("  Manufacturer: {manufacturer}"));

    let fw_data = match build::build_firmware_from_package(
        &pkg_file_path,
        target_build_dir,
        model,
        manufacturer,
        devices::rkfw_chip_type(device_profile),
        Some(&partition_offsets),
    ) {
        Ok(data) => data,
        Err(e) => die_err(&e),
    };

    if let Err(e) = build::write_file(&fw_output, &fw_data) {
        die_err(&error::Error::from(e));
    }

    reporter.status(&format!(
        "  Firmware: {} ({})",
        fw_output.display(),
        format_byte_size(fw_data.len() as u64)
    ));
}

fn cmd_config(
    key: Option<&str>,
    value: Option<&str>,
    global: bool,
    list: bool,
    unset: bool,
    reporter: &Reporter,
) {
    if list {
        let entries = config::list();
        if entries.is_empty() {
            reporter.status("No config values set");
        } else {
            for (k, v, scope) in &entries {
                reporter.status(&format!("{k} = {v}  ({scope})"));
            }
        }
        return;
    }

    let Some(key) = key else {
        let mut cli = build_cli();
        if let Some(cmd) = cli.find_subcommand_mut("config") {
            let _ = cmd.print_help();
            println!();
        }
        return;
    };

    if unset {
        if let Err(e) = config::unset(key, global) {
            die_err(&e);
        }
        return;
    }

    if let Some(value) = value {
        // Set
        if let Err(e) = config::set(key, value, global) {
            die_err(&e);
        }
    } else {
        // Get
        match config::get(key) {
            Some(v) => reporter.status(&v),
            None => {
                // Check if it's a known key (just unset) vs unknown
                if config::KNOWN_KEYS.iter().any(|(k, _)| *k == key) {
                    std::process::exit(1); // unset, no output (like git config)
                } else {
                    die(&format!("Unknown config key: {key}"), 2);
                }
            }
        }
    }
}

fn cmd_config_upgrade(project_dir: Option<&str>) {
    let root = project_dir.map_or_else(
        || {
            project::find_project_root()
                .unwrap_or_else(|| die(&"No lf.toml found (not in a project directory)", 2))
        },
        |dir| {
            let p = PathBuf::from(dir);
            if !p.join("lf.toml").exists() {
                die(&format!("No lf.toml found in {dir}"), 2);
            }
            p
        },
    );
    let config_path = root.join("lf.toml");

    let upgrade = match project::plan_config_upgrade(&config_path) {
        Ok(u) => u,
        Err(e) => die_err(&e),
    };

    if upgrade.is_empty() {
        eprintln!("lf.toml is up to date");
        return;
    }

    let original = match std::fs::read_to_string(&config_path) {
        Ok(s) => s,
        Err(e) => die(&format!("Failed to read lf.toml: {e}"), 1),
    };
    let upgraded = project::render_config_upgrade(&original, &upgrade);

    // Emit unified diff to stdout (additions only — original is a subsequence of upgraded)
    let old_lines: Vec<&str> = original.lines().collect();
    let new_lines: Vec<&str> = upgraded.lines().collect();
    println!("--- lf.toml");
    println!("+++ lf.toml");
    let mut oi = 0;
    let mut ni = 0;
    while ni < new_lines.len() {
        if oi < old_lines.len() && new_lines[ni] == old_lines[oi] {
            oi += 1;
            ni += 1;
        } else {
            // Found inserted lines — collect the run
            let insert_start = ni;
            while ni < new_lines.len() && (oi >= old_lines.len() || new_lines[ni] != old_lines[oi])
            {
                ni += 1;
            }
            // Show context: 2 lines before, the insertions, 2 lines after
            let ctx_before_start = insert_start.saturating_sub(2);
            let ctx_after_end = (ni + 2).min(new_lines.len());
            let old_ctx_start = oi.saturating_sub(insert_start - ctx_before_start);
            let old_ctx_end = (oi + (ctx_after_end - ni)).min(old_lines.len());
            let added = ni - insert_start;
            println!(
                "@@ -{},{} +{},{} @@",
                old_ctx_start + 1,
                old_ctx_end - old_ctx_start,
                ctx_before_start + 1,
                (old_ctx_end - old_ctx_start) + added,
            );
            // Context before
            for line in &new_lines[ctx_before_start..insert_start] {
                println!(" {line}");
            }
            // Added lines
            for line in &new_lines[insert_start..ni] {
                println!("+{line}");
            }
            // Context after
            for line in &new_lines[ni..ctx_after_end] {
                println!(" {line}");
                oi += 1;
                ni += 1;
            }
        }
    }
    eprintln!("\nApply with: lf config upgrade | patch lf.toml");
}

#[allow(clippy::option_if_let_else)] // match is clearer; arms die on error
fn cmd_doctor(fix: bool, project_dir: Option<&str>, reporter: &Reporter) {
    // Try to load a project; missing is not fatal — the env checks still run.
    let project_bundle: Option<(PathBuf, project::ProjectConfig)> = match project_dir {
        Some(dir) => {
            let p = PathBuf::from(dir);
            if !p.join("lf.toml").exists() {
                die(&format!("No lf.toml found in {dir}"), 2);
            }
            match project::load_config(&p.join("lf.toml")) {
                Ok(cfg) => Some((p, cfg)),
                Err(e) => die_err(&e),
            }
        }
        None => project::find_project_root().and_then(|root| {
            project::load_config(&root.join("lf.toml"))
                .ok()
                .map(|cfg| (root, cfg))
        }),
    };

    let (project_root_opt, config_opt): (Option<&Path>, Option<&project::ProjectConfig>) =
        match &project_bundle {
            Some((root, cfg)) => (Some(root.as_path()), Some(cfg)),
            None => (None, None),
        };

    let ctx = doctor::CheckContext {
        project: config_opt,
        project_root: project_root_opt,
    };

    reporter.status("Running lf doctor...");
    let report = doctor::run(doctor::Scope::Build, &ctx);

    for r in &report.reports {
        doctor::render_outcome(r, reporter);
    }

    let summary = format!(
        "{} ok, {} problem(s), {} skipped",
        report.ok_count(),
        report.problem_count(),
        report.skipped_count()
    );
    reporter.complete(&summary);

    if fix {
        if report.problem_count() == 0 {
            reporter.complete("Nothing to fix.");
            return;
        }
        reporter.status("Applying auto-remediations...");
        if let Err(e) = doctor::apply_fixes(&ctx, &report, reporter) {
            die_err(&e);
        }
        reporter.complete("Fixes applied. Re-run `lf doctor` to verify.");
        return;
    }

    if report.has_errors() {
        std::process::exit(2);
    }
}

fn cmd_init(name: &str, device: &str, fetch: bool, reporter: &Reporter) {
    // Validate device exists
    let Some(profile) = devices::get_device(device) else {
        die_unknown_device(device, reporter);
    };

    let project_dir = Path::new(name);

    if project_dir.exists() {
        die(&format!("Directory already exists: {name}"), 2);
    }

    reporter.status(&format!("Initializing firmware project: {name}"));
    reporter.status(&format!("  Device: {device}"));

    // Create project structure
    if let Err(e) = project::init_project_structure(project_dir) {
        die(&format!("Failed to create project structure: {e}"), 1);
    }

    // Write overlay files (embedded templates + device-specific link_mount)
    let overlay_dir = project_dir.join("overlay");
    if let Err(e) = overlay::write_overlay(
        &overlay_dir,
        name,
        overlay::DEFAULT_IP,
        profile,
        helper_bin(),
    ) {
        die(&format!("Failed to write overlay files: {e}"), 1);
    }

    // Generate lf.toml
    let config_content = project::generate_default_config(name, device);
    let config_path = project_dir.join("lf.toml");
    if let Err(e) = std::fs::write(&config_path, &config_content) {
        die(&format!("Failed to write lf.toml: {e}"), 1);
    }

    reporter.complete("Project initialized");

    if fetch {
        // Load the just-written config and fetch missing sources
        let config = match project::load_config(&config_path) {
            Ok(cfg) => cfg,
            Err(e) => die_err(&e),
        };
        if let Err(e) = sources::fetch_all(&config, reporter) {
            die_err(&e);
        }
    } else {
        reporter.status(&format!("\n  cd {name}"));
        reporter.status("  $EDITOR lf.toml    # configure sources and build");
        reporter.status("  lf sources fetch   # download rkbin + toolchain");
        reporter.status("  lf build");
    }
}

/// JSON-serializable overlay sync result.
#[derive(Facet)]
struct OverlaySyncJson {
    hostname: String,
    ip: String,
    device: String,
    overlay_dir: String,
    files: Vec<String>,
}

fn cmd_overlay_sync(project_dir: Option<&str>, reporter: &Reporter) {
    let (root, config) = load_project(project_dir);

    let hostname = config
        .project
        .hostname
        .as_deref()
        .unwrap_or(&config.project.name);
    let ip = config.project.ip.as_deref().unwrap_or(overlay::DEFAULT_IP);

    let device_name = config.project.device.as_deref().unwrap_or_else(|| {
        if config.targets.len() == 1 {
            config.targets[0].device.as_str()
        } else {
            die(
                &"Multiple targets in lf.toml; set project.device to select one",
                2,
            );
        }
    });
    let Some(profile) = devices::get_device(device_name) else {
        die_unknown_device(device_name, reporter);
    };

    let overlay_dir = root.join("overlay");
    reporter.status(&format!("Syncing overlay in {}", overlay_dir.display()));
    reporter.status(&format!("  hostname: {hostname}"));
    reporter.status(&format!("  ip: {ip}"));
    reporter.status(&format!("  device: {device_name}"));

    if let Err(e) = overlay::write_overlay(&overlay_dir, hostname, ip, profile, helper_bin()) {
        die(&format!("Failed to write overlay files: {e}"), 1);
    }

    if reporter.is_json() {
        // List files that were written
        let mut files = Vec::new();
        collect_files(&overlay_dir, &overlay_dir, &mut files);
        let info = OverlaySyncJson {
            hostname: hostname.to_string(),
            ip: ip.to_string(),
            device: device_name.to_string(),
            overlay_dir: overlay_dir.display().to_string(),
            files,
        };
        match facet_json::to_string(&info) {
            Ok(s) => println!("{s}"),
            Err(e) => die(&format!("JSON serialization failed: {e}"), 1),
        }
        return;
    }

    reporter.complete("Overlay synced");
}

/// Recursively collect file paths relative to `base` from `dir`.
fn collect_files(base: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files(base, &path, out);
        } else if let Ok(rel) = path.strip_prefix(base) {
            out.push(rel.display().to_string());
        }
    }
}

fn cmd_sources_fetch(project_dir: Option<&str>, reporter: &Reporter) {
    let (_root, config) = load_project(project_dir);

    if let Err(e) = sources::fetch_all(&config, reporter) {
        die_err(&e);
    }
}

fn cmd_sources_list(project_dir: Option<&str>, reporter: &Reporter) {
    let (_root, config) = load_project(project_dir);

    reporter.status("Sources (from lf.toml):");
    sources::list_sources(&config.sources, reporter);
}

fn cmd_build_rootfs(source: &str, device_name: &str, output: &str, reporter: &Reporter) {
    let source_path = Path::new(source);
    let output_path = Path::new(output);

    let Some(device) = devices::get_device(device_name) else {
        die_unknown_device(device_name, reporter);
    };

    if device.boot_medium != devices::BootMedium::SpiNand {
        die(
            &"Rootfs UBI images are only for SPI-NAND devices.\nFor SD Card devices, create ext4 images with mkfs.ext4 instead.",
            2,
        );
    }

    reporter.status(&format!(
        "Building rootfs.img for {} ({:?})",
        device.name, device.soc
    ));
    reporter.status(&format!("  Source: {source}"));

    if let Err(e) = rootfs::build_rootfs_img(source_path, output_path, device, reporter) {
        die_err(&e);
    }

    reporter.complete(&format!("Rootfs image written to {output}"));
}

fn open_loader_or_die(
    path: Option<&str>,
    serial: Option<&str>,
) -> usb_protocol::Device<usb_protocol::Loader> {
    match usb_protocol::open_device(path, serial) {
        Ok(usb_protocol::OpenedDevice::Loader(d)) => d,
        Ok(usb_protocol::OpenedDevice::Maskrom(_)) => {
            die_err(&error::Error::Device(
                "Device is in maskrom mode (need loader or running mode)".to_string(),
            ));
        }
        Err(e) => die_err(&e),
    }
}

fn cmd_device_push(
    local_file: &str,
    remote_path: &str,
    mode: u32,
    path: Option<&str>,
    serial: Option<&str>,
    reporter: &Reporter,
) {
    let data = match std::fs::read(local_file) {
        Ok(d) => d,
        Err(e) => die(&format!("Failed to read {local_file}: {e}"), 1),
    };

    let conn = match adb::AdbConn::open(path, serial) {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };
    let conn = match conn.connect() {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };

    reporter.status(&format!(
        "Pushing {local_file} ({} bytes) to {remote_path} (mode {:o})...",
        data.len(),
        mode
    ));
    if let Err(e) = conn.push_file_with_mode(&data, remote_path, mode) {
        die_err(&e);
    }
    reporter.complete(&format!("Pushed to {remote_path}"));
}

fn cmd_device_pull(
    remote_path: &str,
    local_file: &str,
    path: Option<&str>,
    serial: Option<&str>,
    reporter: &Reporter,
) {
    let conn = match adb::AdbConn::open(path, serial) {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };
    let conn = match conn.connect() {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };

    reporter.status(&format!("Pulling {remote_path}..."));
    let data = match conn.pull_file(remote_path) {
        Ok(d) => d,
        Err(e) => die_err(&e),
    };

    if let Err(e) = std::fs::write(local_file, &data) {
        die(&format!("Failed to write {local_file}: {e}"), 1);
    }
    reporter.complete(&format!("Pulled {} bytes to {local_file}", data.len()));
}

fn cmd_device_shell(path: Option<&str>, serial: Option<&str>, command: Option<&str>) {
    let conn = match adb::AdbConn::open(path, serial) {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };

    let conn = match conn.connect() {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };

    if let Some(cmd) = command {
        match conn.run_command(cmd) {
            Ok(output) => {
                use std::io::Write;
                let _ = std::io::stdout().write_all(&output);
            }
            Err(e) => die_err(&e),
        }
    } else if let Err(e) = conn.run_shell() {
        die_err(&e);
    }
}

fn cmd_write(
    sector: u32,
    file: &str,
    path: Option<&str>,
    serial: Option<&str>,
    reporter: &Reporter,
) {
    let dev = open_loader_or_die(path, serial);
    report_device(&dev, reporter);

    let data = match std::fs::read(file) {
        Ok(d) => d,
        Err(e) => die(&format!("Failed to read {file}: {e}"), 1),
    };

    // Pad to 512-byte sector alignment
    #[allow(clippy::cast_possible_truncation)]
    let sector_count = data.len().div_ceil(512) as u32;
    let mut buf = vec![0u8; sector_count as usize * 512];
    buf[..data.len()].copy_from_slice(&data);

    reporter.status(&format!(
        "Writing {} ({} bytes, {} sectors) at sector {sector}...",
        file,
        data.len(),
        sector_count
    ));
    let name = file.to_string();
    dev.write_lba(sector, &buf, |written, total| {
        reporter.report(Report::Progress(&reporter::Msg(&format!(
            "Writing {} [{}] {}% ({}/{} sectors)",
            name,
            {
                #[allow(clippy::cast_possible_truncation)]
                let pct = if total == 0 {
                    100
                } else {
                    (u64::from(written) * 100 / u64::from(total)) as u32
                };
                let bar_width = 20;
                let filled = (pct as usize * bar_width / 100).min(bar_width);
                let empty = bar_width - filled;
                format!("{}{}", "=".repeat(filled), " ".repeat(empty))
            },
            if total == 0 {
                100
            } else {
                #[allow(clippy::cast_possible_truncation)]
                {
                    (u64::from(written) * 100 / u64::from(total)) as u32
                }
            },
            written,
            total
        ))));
    })
    .unwrap_or_else(|e| die_err(&e));
    reporter.report(Report::ProgressDone);
    reporter.complete(&format!("Write complete ({sector_count} sectors written)"));
}

fn cmd_device_info(path: Option<&str>, serial: Option<&str>, reporter: &Reporter) {
    let dev = open_loader_or_die(path, serial);
    report_device(&dev, reporter);

    let flash_info = match dev.read_flash_info() {
        Ok(fi) => fi,
        Err(e) => die_err(&e),
    };
    let cap = match dev.read_capability() {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };
    let cap_u16 = u16::from_le_bytes([cap[0], cap[1]]);

    if reporter.is_json() {
        let info = DeviceHwInfoJson {
            sector_total: flash_info.sector_total,
            size_mb: flash_info.sector_total / 2048,
            block_size: flash_info.block_size,
            page_size: flash_info.page_size,
            ecc_bits: flash_info.ecc_bits,
            manufacturer: format!("0x{:02x}", flash_info.manufacturer),
            capabilities: format!("0x{cap_u16:04x}"),
        };
        match facet_json::to_string(&info) {
            Ok(s) => println!("{s}"),
            Err(e) => die(&format!("JSON serialization failed: {e}"), 1),
        }
        return;
    }

    reporter.status("Flash info:");
    reporter.status(&format!(
        "  Sectors: {} ({} MB)",
        flash_info.sector_total,
        flash_info.sector_total / 2048
    ));
    reporter.status(&format!("  Block size: {} sectors", flash_info.block_size));
    reporter.status(&format!("  Page size: {} sectors", flash_info.page_size));
    reporter.status(&format!("  ECC bits: {}", flash_info.ecc_bits));
    reporter.status(&format!(
        "  Manufacturer: 0x{:02x}",
        flash_info.manufacturer
    ));
    reporter.status(&format!("  Capabilities: 0x{cap_u16:04x}"));
}

fn cmd_wait_for_device(path: Option<&str>, timeout: u64, reporter: &Reporter) {
    let dev = match usb_protocol::wait_for_loader(path, timeout, reporter) {
        Ok(d) => d,
        Err(e) => die_err(&e),
    };
    report_device(&dev, reporter);
}

fn cmd_completions(shell: &str) {
    let shell = match shell {
        "bash" => clap_complete::Shell::Bash,
        "zsh" => clap_complete::Shell::Zsh,
        "fish" => clap_complete::Shell::Fish,
        "elvish" => clap_complete::Shell::Elvish,
        _ => die(&format!("Unknown shell: {shell}"), 2),
    };
    let mut cmd = build_cli();
    clap_complete::generate(shell, &mut cmd, "lf", &mut std::io::stdout());
}

fn cmd_boot(file: &str, path: Option<&str>, serial: Option<&str>, reporter: &Reporter) {
    let data = match std::fs::read(file) {
        Ok(d) => d,
        Err(e) => die(&format!("Failed to read {file}: {e}"), 1),
    };

    match usb_protocol::open_device(path, serial) {
        Ok(usb_protocol::OpenedDevice::Maskrom(dev)) => {
            report_device(&dev, reporter);
            reporter.status(&format!("Uploading boot loader ({} bytes)...", data.len()));
            if let Err(e) = dev.upload_boot(&data, reporter) {
                die_err(&e);
            }
            reporter.status("Boot upload complete, waiting for device...");

            let d = match usb_protocol::wait_for_loader(path, 10, reporter) {
                Ok(d) => d,
                Err(e) => die_err(&e),
            };
            report_device(&d, reporter);
        }
        Ok(usb_protocol::OpenedDevice::Loader(_)) => {
            die(&"Device is already in loader mode", 3);
        }
        Err(e) => die_err(&e),
    }
}

/// Acquire a device in loader mode, handling maskrom boot upload and running-device
/// reboot as needed. Returns the device ready for flashing.
///
/// In dry-run mode with no device available, prints the firmware plan and exits.
#[allow(clippy::too_many_lines)]
fn acquire_loader_device(
    fw: &firmware::Firmware,
    path: Option<&str>,
    serial: Option<&str>,
    dry_run: bool,
    reporter: &Reporter,
) -> usb_protocol::Device<usb_protocol::Loader> {
    // Phase 1: Try to open a maskrom/loader device directly
    #[allow(clippy::option_if_let_else)] // match is clearer than map_or_else with process::exit
    match usb_protocol::open_device(path, serial) {
        Ok(opened) => match opened {
            usb_protocol::OpenedDevice::Maskrom(maskrom_dev) => {
                report_device(&maskrom_dev, reporter);
                upload_boot_and_wait(fw, maskrom_dev, path, reporter)
            }
            usb_protocol::OpenedDevice::Loader(dev) => {
                report_device(&dev, reporter);
                dev
            }
        },
        Err(_) => acquire_via_running_device(fw, path, serial, dry_run, reporter),
    }
}

/// Upload boot loader to a maskrom device and wait for it to appear in loader mode.
fn upload_boot_and_wait(
    fw: &firmware::Firmware,
    maskrom_dev: usb_protocol::Device<usb_protocol::Maskrom>,
    path: Option<&str>,
    reporter: &Reporter,
) -> usb_protocol::Device<usb_protocol::Loader> {
    let Some(boot_data) = fw.boot_data() else {
        die(
            &"Device in maskrom mode but firmware has no boot section",
            4,
        );
    };
    reporter.status("Device in maskrom mode, uploading boot loader...");
    if let Err(e) = maskrom_dev.upload_boot(boot_data, reporter) {
        die_err(&e);
    }
    reporter.status("Boot upload complete, waiting for device...");
    match usb_protocol::wait_for_loader(path, 10, reporter) {
        Ok(d) => {
            report_device(&d, reporter);
            d
        }
        Err(e) => die_err(&e),
    }
}

/// Phase 2-3: No rockusb device found — find a running device, reboot it to
/// loader via ADB, and handle maskrom fallback for SPI-NAND devices.
#[allow(clippy::too_many_lines)]
fn acquire_via_running_device(
    fw: &firmware::Firmware,
    path: Option<&str>,
    serial: Option<&str>,
    dry_run: bool,
    reporter: &Reporter,
) -> usb_protocol::Device<usb_protocol::Loader> {
    // In dry-run mode, don't reboot — just show the partition plan and exit.
    if dry_run {
        reporter.status("Dry run — no device in loader/maskrom mode, showing firmware plan:");
        for entry in &fw.entries {
            if flash::should_write(entry) {
                let sectors = entry.data_size.div_ceil(512);
                reporter.status(&format!(
                    "  {} @ sector 0x{:X} ({} sectors, {} bytes)",
                    entry.name, entry.flash_offset, sectors, entry.data_size
                ));
            }
        }
        std::process::exit(0);
    }

    let devices = match usb_protocol::list_devices() {
        Ok(d) => d,
        Err(e) => die_err(&e),
    };

    let running: Vec<_> = devices
        .iter()
        .filter(|d| d.mode == "running")
        .filter(|d| match (serial, path) {
            (Some(s), _) => d.serial.as_deref().is_some_and(|ds| ds.starts_with(s)),
            (None, Some(p)) => d.path == p,
            (None, None) => true,
        })
        .collect();

    let target = match running.len() {
        0 => {
            die_err(&error::Error::Device(
                "No Rockchip device found (maskrom, loader, or running)".to_string(),
            ));
        }
        1 => &running[0],
        n => {
            die(
                &format!(
                    "Found {n} running devices; use --device or --serial to select one.\nRun `lf device list` to see available devices."
                ),
                3,
            );
        }
    };

    // Remember the USB path (stable across reboots — it's physical)
    let usb_path = target.path.clone();
    reporter.status(&format!(
        "Found running device at path={usb_path}, rebooting to loader..."
    ));

    // Phase 3: Reboot to loader via lf-vendor helper
    let conn = match adb::AdbConn::open(Some(&usb_path), None) {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };
    let conn = match conn.connect() {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };
    adb_reboot_to_loader(&conn);
    drop(conn);

    // SPI-NAND devices enter bootrom (maskrom) via U-Boot's rbrom command,
    // while eMMC/SD devices may enter U-Boot's rockusb (loader) directly.
    // Wait for whichever mode appears and handle accordingly.
    match usb_protocol::wait_for_any_device(Some(&usb_path), 15, reporter) {
        Ok(usb_protocol::OpenedDevice::Loader(d)) => {
            report_device(&d, reporter);
            d
        }
        Ok(usb_protocol::OpenedDevice::Maskrom(maskrom_dev)) => {
            report_device(&maskrom_dev, reporter);
            upload_boot_and_wait(fw, maskrom_dev, Some(&usb_path), reporter)
        }
        Err(e) => die_err(&e),
    }
}

fn cmd_flash(
    file: &str,
    path: Option<&str>,
    serial: Option<&str>,
    dry_run: bool,
    skip_unchanged: bool,
    reporter: &Reporter,
) {
    let fw = load_firmware(file);
    print_firmware_info(&fw, reporter);

    let dev = acquire_loader_device(&fw, path, serial, dry_run, reporter);

    let opts = flash::FlashOptions {
        dry_run,
        skip_unchanged,
    };
    if let Err(e) = flash::upgrade_firmware(&dev, &fw, &opts, reporter) {
        reporter.report(Report::Error(&e));
        if !skip_unchanged {
            eprintln!("hint: To resume a partial flash, re-run with --skip-unchanged");
        }
        std::process::exit(e.exit_code());
    }
}

fn cmd_read(
    sector: u32,
    count: u32,
    outfile: &str,
    path: Option<&str>,
    serial: Option<&str>,
    reporter: &Reporter,
) {
    let dev = open_loader_or_die(path, serial);
    report_device(&dev, reporter);

    reporter.status(&format!(
        "Reading {count} sectors starting at sector {sector}..."
    ));
    let data = match dev.read_lba(sector, count) {
        Ok(d) => d,
        Err(e) => die_err(&e),
    };

    if let Err(e) = std::fs::write(outfile, &data) {
        die(&format!("Failed to write {outfile}: {e}"), 1);
    }
    reporter.complete(&format!("Wrote {} bytes to {outfile}", data.len()));
}

fn format_byte_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{} MB", bytes / (1024 * 1024))
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} bytes")
    }
}

fn cmd_erase(
    sector: u32,
    count: u32,
    force: bool,
    dry_run: bool,
    path: Option<&str>,
    serial: Option<&str>,
    reporter: &Reporter,
) {
    let byte_size = u64::from(count) * 512;
    let human = format_byte_size(byte_size);

    if dry_run {
        reporter.status(&format!(
            "Would erase {count} sectors ({human}) at sector {sector}"
        ));
        return;
    }

    let dev = open_loader_or_die(path, serial);
    report_device(&dev, reporter);

    if !force {
        if !std::io::stdin().is_terminal() {
            die(&"Use --force to confirm erase in non-interactive mode", 1);
        }
        eprint!("Erase {count} sectors ({human}) at sector {sector}? [y/N] ");
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_err() || !line.trim().eq_ignore_ascii_case("y")
        {
            die(&"Aborted.", 1);
        }
    }

    reporter.status(&format!(
        "Erasing {count} sectors starting at sector {sector}..."
    ));
    if let Err(e) = dev.erase_lba(sector, count) {
        die_err(&e);
    }
    reporter.complete("Erase complete");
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
            Err(e) => die_err(&e),
        },
        Ok(usb_protocol::OpenedDevice::Maskrom(_)) => {
            die_err(&error::Error::Device(
                "Device in maskrom mode, cannot read serial (need loader or running)".to_string(),
            ));
        }
        Err(_) => {
            // No loader device — try ADB (running mode)
            let conn = match adb::AdbConn::open(path, serial) {
                Ok(c) => c,
                Err(e) => die_err(&e),
            };
            let conn = match conn.connect() {
                Ok(c) => c,
                Err(e) => die_err(&e),
            };
            adb_vendor_read(&conn, SN_ID);
        }
    }
}

fn cmd_serial_write(value: &str, path: Option<&str>, serial: Option<&str>) {
    match usb_protocol::open_device(path, serial) {
        Ok(usb_protocol::OpenedDevice::Loader(dev)) => {
            if let Err(e) = dev.vs_write(SN_ID, 0, value.as_bytes()) {
                die_err(&e);
            }
            println!("Serial written: {value}");
        }
        Ok(usb_protocol::OpenedDevice::Maskrom(_)) => {
            die_err(&error::Error::Device(
                "Device in maskrom mode, cannot write serial (need loader or running)".to_string(),
            ));
        }
        Err(_) => {
            let conn = match adb::AdbConn::open(path, serial) {
                Ok(c) => c,
                Err(e) => die_err(&e),
            };
            let conn = match conn.connect() {
                Ok(c) => c,
                Err(e) => die_err(&e),
            };
            adb_vendor_write(&conn, SN_ID, value);
        }
    }
}

/// Embedded lf-vendor ARM binary for ADB deployment.
#[cfg(feature = "device-helper")]
const LF_VENDOR_BIN: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../target/armv7-unknown-linux-musleabihf/release/lf-vendor"
));

/// Return the embedded device-helper binary for overlay inclusion.
#[cfg(feature = "device-helper")]
#[allow(clippy::unnecessary_wraps)]
const fn helper_bin() -> Option<&'static [u8]> {
    Some(LF_VENDOR_BIN)
}
#[cfg(not(feature = "device-helper"))]
const fn helper_bin() -> Option<&'static [u8]> {
    None
}

const LF_VENDOR_REMOTE: &str = "/tmp/lf-vendor";

/// Push the lf-vendor helper binary to the device and make it executable.
fn adb_push_helper(conn: &adb::AdbConn<adb::Connected>) {
    #[cfg(feature = "device-helper")]
    {
        if let Err(e) = conn.push_file(LF_VENDOR_BIN, LF_VENDOR_REMOTE) {
            die_err(&e);
        }
        // Busybox adbd may ignore the SEND mode bits — ensure +x explicitly
        let _ = conn.run_command(&format!("chmod 755 {LF_VENDOR_REMOTE}"));
    }
    #[cfg(not(feature = "device-helper"))]
    {
        let _ = conn;
        die(
            &"ADB vendor storage requires the 'device-helper' feature.\nBuild with: cargo build --features device-helper",
            2,
        );
    }
}

fn adb_vendor_read(conn: &adb::AdbConn<adb::Connected>, id: u16) {
    adb_push_helper(conn);
    let output = match conn.run_command(&format!("{LF_VENDOR_REMOTE} read {id}")) {
        Ok(o) => o,
        Err(e) => die_err(&e),
    };
    let out = String::from_utf8_lossy(&output).trim().to_string();
    // Helper prints hex on success, error messages on failure
    if out.is_empty() {
        die(
            &"No response from vendor storage helper (is /dev/vendor_storage available?)",
            5,
        );
    }
    if out.contains("Failed") || out.contains("error") || out.contains("Usage") {
        die(&out, 5);
    }
    let hex = &out;
    // Decode hex to bytes, print as UTF-8
    if let Some(data) = hex_decode(hex) {
        let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
        let sn = String::from_utf8_lossy(&data[..end]);
        println!("{sn}");
    } else {
        die(&format!("Invalid hex output from helper: {hex}"), 5);
    }
}

fn adb_vendor_write(conn: &adb::AdbConn<adb::Connected>, id: u16, value: &str) {
    adb_push_helper(conn);
    let hex = value.as_bytes().iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write;
        let _ = write!(acc, "{b:02x}");
        acc
    });
    let output = match conn.run_command(&format!("{LF_VENDOR_REMOTE} write {id} {hex}")) {
        Ok(o) => o,
        Err(e) => die_err(&e),
    };
    let out = String::from_utf8_lossy(&output).trim().to_string();
    if !out.contains("OK") {
        die(&out, 5);
    }
    println!("Serial written: {value}");
}

/// Reboot a running device to loader mode via the lf-vendor helper.
///
/// Pushes the helper binary, which writes the boot mode register via /dev/mem
/// and calls the reboot syscall with RESTART2("loader"). This is more reliable
/// than the ADB reboot service since busybox adbd doesn't support RESTART2.
fn adb_reboot_to_loader(conn: &adb::AdbConn<adb::Connected>) {
    adb_push_helper(conn);
    // Ignore errors — device reboots mid-stream
    let _ = conn.run_command(&format!("{LF_VENDOR_REMOTE} reboot loader"));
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

fn cmd_reset(mode: &str, path: Option<&str>, serial: Option<&str>, reporter: &Reporter) {
    // Try loader/maskrom device first (rockusb reset)
    match usb_protocol::open_device(path, serial) {
        Ok(usb_protocol::OpenedDevice::Loader(dev)) => {
            report_device(&dev, reporter);
            match mode {
                "normal" => {
                    if let Err(e) = dev.reset_device(0x00) {
                        die_err(&e);
                    }
                }
                "loader" => {
                    reporter.status("Device already in loader mode");
                    return;
                }
                "maskrom" => {
                    die(
                        &"Cannot enter maskrom from loader mode (use hardware BOOT button)",
                        2,
                    );
                }
                _ => unreachable!(),
            }
            reporter.complete("Device reset");
            return;
        }
        Ok(usb_protocol::OpenedDevice::Maskrom(_)) => {
            reporter.status("Device already in maskrom mode");
            if mode != "maskrom" {
                die(
                    &format!(
                        "Device is in maskrom mode; cannot reset to {mode} without a boot loader"
                    ),
                    2,
                );
            }
            return;
        }
        Err(_) => {} // No rockusb device — try ADB below
    }

    // No loader/maskrom device — find a running device and reboot via ADB
    let devices = match usb_protocol::list_devices() {
        Ok(d) => d,
        Err(e) => die_err(&e),
    };

    let running: Vec<_> = devices
        .iter()
        .filter(|d| d.mode == "running")
        .filter(|d| match (serial, path) {
            (Some(s), _) => d.serial.as_deref().is_some_and(|ds| ds.starts_with(s)),
            (None, Some(p)) => d.path == p,
            (None, None) => true,
        })
        .collect();

    let target = match running.len() {
        0 => {
            die_err(&error::Error::Device(
                "No Rockchip device found (maskrom, loader, or running)".to_string(),
            ));
        }
        1 => &running[0],
        n => {
            die(
                &format!(
                    "Found {n} running devices; use --device or --serial to select one.\nRun `lf device list` to see available devices."
                ),
                3,
            );
        }
    };

    let usb_path = target.path.clone();
    reporter.status(&format!(
        "Found running device at path={usb_path}, rebooting to {mode} mode..."
    ));

    let conn = match adb::AdbConn::open(Some(&usb_path), None) {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };
    let conn = match conn.connect() {
        Ok(c) => c,
        Err(e) => die_err(&e),
    };

    match mode {
        "normal" => {
            // Plain reboot — no boot mode register write
            let _ = conn.run_command("reboot");
        }
        "loader" => {
            adb_reboot_to_loader(&conn);
        }
        "maskrom" => {
            adb_push_helper(&conn);
            let _ = conn.run_command(&format!("{LF_VENDOR_REMOTE} reboot maskrom"));
        }
        _ => unreachable!(),
    }
    reporter.complete(&format!("Device rebooting to {mode} mode"));
}

// ── Command definition helpers (shared between canonical and alias locations) ──

/// Parse a u32 value that may be decimal or hex (0x prefix).
fn parse_u32_maybe_hex(s: &str) -> std::result::Result<u32, String> {
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .map_or_else(
            || {
                s.parse::<u32>()
                    .map_err(|e| format!("invalid number '{s}': {e}"))
            },
            |hex| u32::from_str_radix(hex, 16).map_err(|e| format!("invalid hex value '{s}': {e}")),
        )
}

fn serial_arg() -> Arg {
    Arg::new("serial")
        .long("serial")
        .env("LF_SERIAL")
        .help("Filter by serial prefix")
}

fn config_command() -> Command {
    use std::fmt::Write;
    let mut keys_help = String::from("Available keys:");
    for (k, desc) in config::KNOWN_KEYS {
        let _ = write!(keys_help, "\n  {k:24} {desc}");
    }
    Command::new("config")
        .about("Get or set configuration values")
        .after_help(keys_help)
}

fn device_list_command(name: &'static str) -> Command {
    Command::new(name)
        .about("List connected Rockchip devices")
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Output as JSON"),
        )
}

fn shell_command(name: &'static str) -> Command {
    Command::new(name)
        .about("Open interactive ADB shell")
        .arg(serial_arg())
        .arg(
            Arg::new("command")
                .short('c')
                .help("Run a command and print output (non-interactive)"),
        )
}

// ── CLI definition ──────────────────────────────────────────────────

#[allow(clippy::too_many_lines)]
fn build_cli() -> Command {
    Command::new("lf")
        .about("Luckfox flash tool")
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand_required(false)
        .arg_required_else_help(true)
        .arg(
            Arg::new("project")
                .short('p')
                .long("project")
                .env("LF_PROJECT")
                .help("Project directory containing lf.toml")
                .global(true)
                .value_name("DIR"),
        )
        .arg(
            Arg::new("device")
                .long("device")
                .env("LF_DEVICE")
                .help("Target device by USB port path (from `lf device list`)")
                .global(true)
                .value_name("PATH"),
        )
        .arg(
            Arg::new("verbose")
                .short('v')
                .long("verbose")
                .action(ArgAction::SetTrue)
                .global(true)
                .help("Verbose output"),
        )
        .arg(
            Arg::new("quiet")
                .short('q')
                .long("quiet")
                .action(ArgAction::SetTrue)
                .global(true)
                .conflicts_with("verbose")
                .help("Suppress progress output"),
        )
        .arg(
            Arg::new("no-color")
                .long("no-color")
                .action(ArgAction::SetTrue)
                .global(true)
                .help("Disable colored output"),
        )
        // ── Primary commands ──
        .subcommand(
            Command::new("init")
                .about("Initialize a new firmware project")
                .arg(Arg::new("name").required(true).help("Project name"))
                .arg(
                    Arg::new("device-profile")
                        .long("profile")
                        .help("Device profile (default: from config or pico-pro-max; see `lf device profiles`)"),
                )
                .arg(
                    Arg::new("fetch")
                        .long("fetch")
                        .action(ArgAction::SetTrue)
                        .help("Download missing sources (rkbin, toolchain) after init"),
                ),
        )
        .subcommand(
            Command::new("build")
                .alias("b")
                .about("Build firmware components")
                .long_about(
                    "Build firmware components.\n\n\
                     Without a subcommand, builds all targets defined in lf.toml \
                     and produces a flashable firmware image in the build/ directory.",
                )
                .arg(
                    Arg::new("variant")
                        .long("variant")
                        .help("Specific target to build (from lf.toml)"),
                )
                .arg(
                    Arg::new("clean")
                        .long("clean")
                        .action(ArgAction::SetTrue)
                        .help("Clean build artifacts before building"),
                )
                .arg(
                    Arg::new("output")
                        .short('o')
                        .long("output")
                        .help("Override firmware image output path"),
                )
                .arg(
                    Arg::new("skip-preflight")
                        .long("skip-preflight")
                        .action(ArgAction::SetTrue)
                        .help("Skip the `lf doctor` preflight checks before building"),
                )
                .subcommand(
                    Command::new("loader")
                        .about("Build download.bin (boot loader)")
                        .arg(
                            Arg::new("ini-file")
                                .long("ini-file")
                                .help("Path to RKBOOT .ini file (overrides project/profile)"),
                        )
                        .arg(
                            Arg::new("profile")
                                .long("profile")
                                .help("Device profile name (e.g., pico-pro-max)"),
                        )
                        .arg(
                            Arg::new("rkbin-base")
                                .long("rkbin-base")
                                .help("Base directory for rkbin (default: from lf.toml or '.')"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .help("Output file path (default: download.bin, or build/<device>/download.bin in a project)"),
                        )
                        .arg(
                            Arg::new("pack")
                                .long("pack")
                                .action(ArgAction::SetTrue)
                                .help("Repack firmware image after building"),
                        ),
                )
                .subcommand(
                    Command::new("env")
                        .about("Build env.img (U-Boot environment) for device")
                        .arg(
                            Arg::new("profile")
                                .required(true)
                                .help("Device profile name"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .help("Output file path (default: env.img, or build/<device>/env.img in a project)"),
                        )
                        .arg(
                            Arg::new("var")
                                .long("var")
                                .action(ArgAction::Append)
                                .help("Additional environment variables (KEY=VALUE)"),
                        )
                        .arg(
                            Arg::new("pack")
                                .long("pack")
                                .action(ArgAction::SetTrue)
                                .help("Repack firmware image after building"),
                        ),
                )
                .subcommand(
                    Command::new("rootfs")
                        .about("Build rootfs.img from directory or tarball")
                        .arg(
                            Arg::new("source")
                                .help("Source directory or .tar.gz (default: from project config)"),
                        )
                        .arg(
                            Arg::new("profile")
                                .help("Device profile name (default: from project config)"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .help("Output file path (default: rootfs.img, or build/<device>/rootfs.img in a project)"),
                        )
                        .arg(
                            Arg::new("pack")
                                .long("pack")
                                .action(ArgAction::SetTrue)
                                .help("Repack firmware image after building"),
                        ),
                )
                .subcommand(
                    Command::new("kernel")
                        .about("Build boot.img (kernel + DTB as FIT image)")
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .help("Output directory (default: build/<device>/)"),
                        )
                        .arg(
                            Arg::new("pack")
                                .long("pack")
                                .action(ArgAction::SetTrue)
                                .help("Repack firmware image after building"),
                        ),
                ),
        )
        .subcommand(
            Command::new("flash")
                .alias("f")
                .about("Flash firmware to device (handles maskrom automatically)")
                .arg(serial_arg())
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .help("Show what would be written without flashing"),
                )
                .arg(
                    Arg::new("skip-unchanged")
                        .long("skip-unchanged")
                        .action(ArgAction::SetTrue)
                        .help("Skip partitions whose data already matches"),
                )
                .arg(
                    Arg::new("json")
                        .long("json")
                        .action(ArgAction::SetTrue)
                        .help("Output JSONL (one event per line)"),
                )
                .arg(Arg::new("file").help(
                    "Firmware file path (default: most recent build in project)",
                )),
        )
        .subcommand(
            Command::new("device")
                .alias("dev")
                .about("Device management and low-level operations")
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(device_list_command("list"))
                .subcommand(Command::new("profiles").about("List available device profiles"))
                .subcommand(shell_command("shell"))
                .subcommand(
                    Command::new("push")
                        .about("Push a file to the device over ADB")
                        .arg(serial_arg())
                        .arg(Arg::new("file").required(true).help("Local file to push"))
                        .arg(
                            Arg::new("remote-path")
                                .required(true)
                                .help("Destination path on device"),
                        )
                        .arg(
                            Arg::new("mode")
                                .long("mode")
                                .default_value("755")
                                .help("Unix permission mode in octal (default: 755)"),
                        ),
                )
                .subcommand(
                    Command::new("pull")
                        .about("Pull a file from the device over ADB")
                        .arg(serial_arg())
                        .arg(
                            Arg::new("remote-path")
                                .required(true)
                                .help("Path on device to pull"),
                        )
                        .arg(
                            Arg::new("file")
                                .required(true)
                                .help("Local destination file"),
                        ),
                )
                .subcommand(
                    Command::new("info")
                        .about("Show flash geometry and device capabilities")
                        .arg(serial_arg())
                        .arg(
                            Arg::new("json")
                                .long("json")
                                .action(ArgAction::SetTrue)
                                .help("Output as JSON"),
                        ),
                )
                .subcommand(
                    Command::new("serial")
                        .about("Read or write device serial number (vendor storage)")
                        .subcommand_required(true)
                        .arg_required_else_help(true)
                        .arg(serial_arg())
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
                )
                .subcommand(
                    Command::new("read")
                        .about("Read sectors from flash")
                        .arg(serial_arg())
                        .arg(
                            Arg::new("sector")
                                .required(true)
                                .value_parser(parse_u32_maybe_hex)
                                .help("Starting sector; accepts decimal or 0x hex"),
                        )
                        .arg(
                            Arg::new("count")
                                .required(true)
                                .value_parser(parse_u32_maybe_hex)
                                .help("Number of sectors (2048 = 1 MB); accepts 0x hex"),
                        )
                        .arg(Arg::new("outfile").required(true).help("Output file path")),
                )
                .subcommand(
                    Command::new("write")
                        .about("Write raw data to flash at a given sector")
                        .arg(serial_arg())
                        .arg(
                            Arg::new("sector")
                                .required(true)
                                .value_parser(parse_u32_maybe_hex)
                                .help("Starting sector; accepts decimal or 0x hex"),
                        )
                        .arg(Arg::new("file").required(true).help("File to write")),
                )
                .subcommand(
                    Command::new("erase")
                        .about("Erase sectors on flash")
                        .arg(serial_arg())
                        .arg(
                            Arg::new("force")
                                .short('f')
                                .long("force")
                                .action(ArgAction::SetTrue)
                                .help("Skip confirmation prompt"),
                        )
                        .arg(
                            Arg::new("dry-run")
                                .long("dry-run")
                                .action(ArgAction::SetTrue)
                                .help("Show what would be erased without erasing"),
                        )
                        .arg(
                            Arg::new("sector")
                                .required(true)
                                .value_parser(parse_u32_maybe_hex)
                                .help("Starting sector; accepts decimal or 0x hex"),
                        )
                        .arg(
                            Arg::new("count")
                                .required(true)
                                .value_parser(parse_u32_maybe_hex)
                                .help("Number of sectors (2048 = 1 MB); accepts 0x hex"),
                        ),
                )
                .subcommand(
                    Command::new("boot")
                        .about("Upload a boot loader to a device in maskrom mode")
                        .arg(serial_arg())
                        .arg(Arg::new("file").required(true).help("Loader binary file")),
                )
                .subcommand(
                    Command::new("reset")
                        .about("Reset device (works in any mode: running, loader, maskrom)")
                        .arg(serial_arg())
                        .arg(
                            Arg::new("mode")
                                .value_parser(["normal", "loader", "maskrom"])
                                .default_value("normal")
                                .help("Target mode: normal (reboot), loader (rockusb), maskrom (bootrom)"),
                        ),
                )
                .subcommand(
                    Command::new("wait-for-boot")
                        .about("Wait for a device to appear in loader mode")
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_parser(clap::value_parser!(u64))
                                .default_value("30")
                                .help("Timeout in seconds"),
                        ),
                ),
        )
        .subcommand(
            Command::new("firmware")
                .alias("fw")
                .about("Firmware image operations")
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("info")
                        .about("Show firmware image contents")
                        .arg(Arg::new("file").required(true).help("Firmware file path"))
                        .arg(
                            Arg::new("json")
                                .long("json")
                                .action(ArgAction::SetTrue)
                                .help("Output as JSON"),
                        ),
                )
                .subcommand(
                    Command::new("pack")
                        .about(
                            "Build firmware image from package-file (tab-separated: name<TAB>path)",
                        )
                        .arg(
                            Arg::new("package-file")
                                .required(true)
                                .help("Path to package-file"),
                        )
                        .arg(
                            Arg::new("base-dir")
                                .long("base-dir")
                                .help("Base directory containing image files (default: package-file's directory)"),
                        )
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .help("Output file path (default: update.img, or build/<device>-update.img in a project)"),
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
                    Command::new("unpack")
                        .about("Extract partitions from firmware image")
                        .arg(Arg::new("file").required(true).help("Firmware file path"))
                        .arg(
                            Arg::new("output")
                                .short('o')
                                .long("output")
                                .default_value(".")
                                .help("Output directory"),
                        ),
                ),
        )
        .subcommand(
            config_command()
                .subcommand(
                    Command::new("upgrade").about("Show diff of new template sections for lf.toml"),
                )
                .arg(
                    Arg::new("global")
                        .short('g')
                        .long("global")
                        .action(ArgAction::SetTrue)
                        .help("Use global config (~/.config/lf/config.toml)"),
                )
                .arg(
                    Arg::new("list")
                        .short('l')
                        .long("list")
                        .action(ArgAction::SetTrue)
                        .help("List all config values"),
                )
                .arg(
                    Arg::new("unset")
                        .long("unset")
                        .action(ArgAction::SetTrue)
                        .help("Remove a config value"),
                )
                .arg(Arg::new("key").help("Config key (e.g. default.device)"))
                .arg(Arg::new("value").help("Value to set")),
        )
        .subcommand(
            Command::new("sources")
                .about("Manage source dependencies (rkbin, toolchain)")
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("fetch").about("Download missing sources configured in lf.toml"),
                )
                .subcommand(Command::new("list").about("Show source paths and their status")),
        )
        .subcommand(
            Command::new("overlay")
                .about("Manage overlay filesystem")
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("sync")
                        .about("Re-generate overlay/ from lf.toml + current defaults")
                        .arg(
                            Arg::new("json")
                                .long("json")
                                .action(ArgAction::SetTrue)
                                .help("Output as JSON"),
                        ),
                ),
        )
        .subcommand(
            Command::new("completions")
                .about("Generate shell completions")
                .after_help(
                    "Install completions by adding to your shell config:\n\n  \
                     bash:   eval \"$(lf completions bash)\"\n  \
                     zsh:    eval \"$(lf completions zsh)\"\n  \
                     fish:   lf completions fish | source\n  \
                     elvish: eval (lf completions elvish | slurp)",
                )
                .arg(
                    Arg::new("shell")
                        .required(true)
                        .value_parser(["bash", "zsh", "fish", "elvish"])
                        .help("Target shell"),
                ),
        )
        .subcommand(
            Command::new("doctor")
                .about("Diagnose build-environment issues")
                .long_about(
                    "Run a series of environment and project checks used before `lf build`.\n\n\
                     Reports structured problems with copy-pasteable remediation. Never \
                     mutates system state unless `--fix` is given.",
                )
                .arg(
                    Arg::new("fix")
                        .long("fix")
                        .action(ArgAction::SetTrue)
                        .help("Apply auto-remediations for any check that supports them"),
                ),
        )
        // ── Convenience aliases ──
        .subcommand(
            device_list_command("ls").about("List connected devices (alias for `device list`)"),
        )
        .subcommand(
            shell_command("shell").about("Open interactive ADB shell (alias for `device shell`)"),
        )
}

// ── Dispatch helpers ─────────────────────────────────────────────────

fn dispatch_device_list(sub: &ArgMatches, reporter: &Reporter) {
    let list_reporter = if sub.get_flag("json") {
        Reporter::new(OutputMode::Json)
    } else {
        return cmd_device_list(reporter);
    };
    cmd_device_list(&list_reporter);
}

fn dispatch_shell(sub: &ArgMatches, device: Option<&str>) {
    let serial = sub.get_one::<String>("serial").map(String::as_str);
    let command = sub.get_one::<String>("command").map(String::as_str);
    cmd_device_shell(device, serial, command);
}

/// Given an output file path, return the sibling `package-file` path for use in hints.
fn package_file_hint(output: &Path) -> String {
    let dir = output.parent().unwrap_or_else(|| Path::new("."));
    if dir.as_os_str().is_empty() {
        "package-file".to_string()
    } else {
        dir.join("package-file").display().to_string()
    }
}

#[allow(clippy::expect_used)] // expect() calls guarded by clap required(true)
fn dispatch_pack(sub: &ArgMatches, reporter: &Reporter) {
    let package_file = sub
        .get_one::<String>("package-file")
        .expect("required by clap");
    let base_dir_default;
    let base_dir = if let Some(d) = sub.get_one::<String>("base-dir") {
        d.as_str()
    } else {
        // Default to the directory containing the package-file
        let parent = Path::new(package_file)
            .parent()
            .unwrap_or_else(|| Path::new("."));
        base_dir_default = if parent.as_os_str().is_empty() {
            ".".to_string()
        } else {
            parent.to_string_lossy().into_owned()
        };
        &base_dir_default
    };
    let explicit_output = sub.get_one::<String>("output").map(String::as_str);
    let device_profile = sub.get_one::<String>("device-profile").map(String::as_str);

    // For pack, default is build/<device>-update.img (not build/<device>/update.img)
    let output_resolved = resolve_output(explicit_output, "$DEVICE-update.img", device_profile);
    let output = output_resolved.as_str();

    let model = sub.get_one::<String>("model").map(String::as_str);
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
        reporter,
    );
}

#[allow(clippy::too_many_lines, clippy::expect_used)] // expect() calls guarded by clap required(true)
fn dispatch(matches: &ArgMatches, reporter: &Reporter) {
    let project = matches.get_one::<String>("project").map(String::as_str);
    let device = matches.get_one::<String>("device").map(String::as_str);

    // Validate --device looks like a USB port path (e.g. "1-2.3"), not a /dev/ path
    if let Some(d) = device
        && d.starts_with("/dev/")
    {
        die(
            &format!(
                "Invalid device path: {d}\nExpected a USB port path like '1-2.3' from `lf device list`, not a /dev/ path."
            ),
            2,
        );
    }

    match matches.subcommand() {
        Some(("init", sub)) => {
            let name = sub.get_one::<String>("name").expect("required by clap");
            let cfg = config::load();
            let default_device = cfg.default.device.as_deref().unwrap_or("pico-pro-max");
            let device_profile = sub
                .get_one::<String>("device-profile")
                .map_or(default_device, std::string::String::as_str);
            let fetch = sub.get_flag("fetch");
            cmd_init(name, device_profile, fetch, reporter);
        }
        Some(("build", sub)) => {
            if let Some(subcmd) = sub.subcommand() {
                match subcmd {
                    ("loader", sub) => {
                        let ini_file = sub.get_one::<String>("ini-file").map(String::as_str);
                        let profile = sub.get_one::<String>("profile").map(String::as_str);
                        let rkbin_base = sub.get_one::<String>("rkbin-base").map(String::as_str);
                        let explicit = sub.get_one::<String>("output").map(String::as_str);
                        let output = resolve_output(explicit, "$DEVICE/download.bin", profile);
                        cmd_build_loader(ini_file, profile, rkbin_base, &output, reporter);
                        if sub.get_flag("pack") {
                            cmd_build_project(None, false, None, project, false, reporter);
                        } else {
                            let pkg = package_file_hint(Path::new(&output));
                            reporter.status(&format!(
                                "Run `lf fw pack {pkg}` to repack firmware image"
                            ));
                        }
                    }
                    ("env", sub) => {
                        let device_name =
                            sub.get_one::<String>("profile").expect("required by clap");
                        let explicit = sub.get_one::<String>("output").map(String::as_str);
                        let output = resolve_output(explicit, "$DEVICE/env.img", Some(device_name));
                        let extra_vars: Vec<String> = sub
                            .get_many::<String>("var")
                            .unwrap_or_default()
                            .cloned()
                            .collect();
                        cmd_build_env(device_name, &output, &extra_vars, reporter);
                        if sub.get_flag("pack") {
                            cmd_build_project(None, false, None, project, false, reporter);
                        } else {
                            let pkg = package_file_hint(Path::new(&output));
                            reporter.status(&format!(
                                "Run `lf fw pack {pkg}` to repack firmware image"
                            ));
                        }
                    }
                    ("rootfs", sub) => {
                        let source = sub.get_one::<String>("source");
                        let profile = sub.get_one::<String>("profile");
                        let explicit_output = sub.get_one::<String>("output").map(String::as_str);

                        match (source, profile) {
                            (Some(source), Some(device_name)) => {
                                // Explicit args: standalone mode
                                let output = resolve_output(
                                    explicit_output,
                                    "$DEVICE/rootfs.img",
                                    Some(device_name),
                                );
                                cmd_build_rootfs(source, device_name, &output, reporter);
                            }
                            (None, None) => {
                                // No args: build from project config
                                let (project_root, config) = load_project(project);
                                let target = &config.targets[0];
                                let device_name = &target.device;
                                let Some(device_profile) = devices::get_device(device_name) else {
                                    die_unknown_device(device_name, reporter);
                                };
                                let target_build_dir = project_root.join("build").join(device_name);
                                std::fs::create_dir_all(&target_build_dir).unwrap_or_else(|e| {
                                    die(&format!("Failed to create build dir: {e}"), 1);
                                });
                                let rootfs_name = target.rootfs.as_deref().unwrap_or("default");
                                let rootfs_config =
                                    config.rootfs.get(rootfs_name).unwrap_or_else(|| {
                                        die(
                                            &format!(
                                                "Rootfs config '{rootfs_name}' not found in lf.toml"
                                            ),
                                            2,
                                        );
                                    });
                                build_target_rootfs(
                                    rootfs_config,
                                    &project_root,
                                    device_profile,
                                    &target_build_dir,
                                    reporter,
                                );
                                reporter.complete(&format!(
                                    "rootfs.img written to {}",
                                    target_build_dir.join("rootfs.img").display()
                                ));
                            }
                            _ => {
                                die(
                                    &"Provide both <source> and <profile>, or neither (to use project config)",
                                    2,
                                );
                            }
                        }

                        if sub.get_flag("pack") {
                            cmd_build_project(None, false, None, project, false, reporter);
                        }
                    }
                    ("kernel", sub) => {
                        let output = sub.get_one::<String>("output").map(String::as_str);
                        cmd_build_kernel(output, project, reporter);
                        if sub.get_flag("pack") {
                            cmd_build_project(None, false, None, project, false, reporter);
                        } else {
                            // kernel output is a directory (build/<device>/), not a file
                            let pkg = output.map_or_else(
                                || "build/<device>/package-file".to_string(),
                                |d| Path::new(d).join("package-file").display().to_string(),
                            );
                            reporter.status(&format!(
                                "Run `lf fw pack {pkg}` to repack firmware image"
                            ));
                        }
                    }
                    _ => unreachable!(),
                }
            } else {
                let target = sub.get_one::<String>("variant").map(String::as_str);
                let clean = sub.get_flag("clean");
                let output = sub.get_one::<String>("output").map(String::as_str);
                let skip_preflight = sub.get_flag("skip-preflight");
                cmd_build_project(target, clean, output, project, skip_preflight, reporter);
            }
        }
        Some(("flash", sub)) => {
            let serial = sub.get_one::<String>("serial").map(String::as_str);
            let file = sub
                .get_one::<String>("file")
                .map(String::as_str)
                .map_or_else(|| resolve_project_firmware(project, reporter), String::from);
            let dry_run = sub.get_flag("dry-run");
            let skip_unchanged = sub.get_flag("skip-unchanged");
            let json = sub.get_flag("json");
            let flash_reporter = if json {
                Reporter::new(OutputMode::Json)
            } else {
                return cmd_flash(&file, device, serial, dry_run, skip_unchanged, reporter);
            };
            cmd_flash(
                &file,
                device,
                serial,
                dry_run,
                skip_unchanged,
                &flash_reporter,
            );
        }
        Some(("device", sub)) => match sub.subcommand() {
            Some(("list", sub)) => dispatch_device_list(sub, reporter),
            Some(("profiles", _)) => cmd_build_list_devices(reporter),
            Some(("shell", sub)) => dispatch_shell(sub, device),
            Some(("push", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                let file = sub.get_one::<String>("file").expect("required by clap");
                let remote_path = sub
                    .get_one::<String>("remote-path")
                    .expect("required by clap");
                let mode_str = sub.get_one::<String>("mode").expect("has default");
                let perms = u32::from_str_radix(mode_str, 8).unwrap_or_else(|_| {
                    die(&format!("Invalid octal mode: {mode_str}"), 2);
                });
                // ADB sync mode = regular file (0o100000) | permission bits
                let mode = 0o100_000 | perms;
                cmd_device_push(file, remote_path, mode, device, serial, reporter);
            }
            Some(("pull", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                let remote_path = sub
                    .get_one::<String>("remote-path")
                    .expect("required by clap");
                let file = sub.get_one::<String>("file").expect("required by clap");
                cmd_device_pull(remote_path, file, device, serial, reporter);
            }
            Some(("info", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                if sub.get_flag("json") {
                    let json_reporter = Reporter::new(OutputMode::Json);
                    cmd_device_info(device, serial, &json_reporter);
                } else {
                    cmd_device_info(device, serial, reporter);
                }
            }
            Some(("serial", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                match sub.subcommand() {
                    Some(("read", _)) => cmd_serial_read(device, serial),
                    Some(("write", sub)) => {
                        let value = sub.get_one::<String>("value").expect("required by clap");
                        cmd_serial_write(value, device, serial);
                    }
                    _ => unreachable!(),
                }
            }
            Some(("read", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                let sector = *sub.get_one::<u32>("sector").expect("required by clap");
                let count = *sub.get_one::<u32>("count").expect("required by clap");
                let outfile = sub.get_one::<String>("outfile").expect("required by clap");
                cmd_read(sector, count, outfile, device, serial, reporter);
            }
            Some(("write", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                let sector = *sub.get_one::<u32>("sector").expect("required by clap");
                let file = sub.get_one::<String>("file").expect("required by clap");
                cmd_write(sector, file, device, serial, reporter);
            }
            Some(("erase", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                let force = sub.get_flag("force");
                let dry_run = sub.get_flag("dry-run");
                let sector = *sub.get_one::<u32>("sector").expect("required by clap");
                let count = *sub.get_one::<u32>("count").expect("required by clap");
                cmd_erase(sector, count, force, dry_run, device, serial, reporter);
            }
            Some(("boot", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                let file = sub.get_one::<String>("file").expect("required by clap");
                cmd_boot(file, device, serial, reporter);
            }
            Some(("reset", sub)) => {
                let serial = sub.get_one::<String>("serial").map(String::as_str);
                let mode = sub.get_one::<String>("mode").expect("has default");
                cmd_reset(mode, device, serial, reporter);
            }
            Some(("wait-for-boot", sub)) => {
                let timeout = *sub.get_one::<u64>("timeout").expect("has default");
                cmd_wait_for_device(device, timeout, reporter);
            }
            _ => unreachable!(),
        },
        Some(("firmware", sub)) => match sub.subcommand() {
            Some(("info", sub)) => {
                let file = sub.get_one::<String>("file").expect("required by clap");
                if sub.get_flag("json") {
                    let json_reporter = Reporter::new(OutputMode::Json);
                    cmd_firmware_info(file, &json_reporter);
                } else {
                    cmd_firmware_info(file, reporter);
                }
            }
            Some(("pack", sub)) => dispatch_pack(sub, reporter),
            Some(("unpack", sub)) => {
                let file = sub.get_one::<String>("file").expect("required by clap");
                let output = sub.get_one::<String>("output").expect("required by clap");
                cmd_firmware_unpack(file, output, reporter);
            }
            _ => unreachable!(),
        },
        Some(("sources", sub)) => match sub.subcommand() {
            Some(("fetch", _)) => cmd_sources_fetch(project, reporter),
            Some(("list", _)) => cmd_sources_list(project, reporter),
            _ => unreachable!(),
        },
        Some(("overlay", sub)) => match sub.subcommand() {
            Some(("sync", sub)) => {
                if sub.get_flag("json") {
                    let json_reporter = Reporter::new(OutputMode::Json);
                    cmd_overlay_sync(project, &json_reporter);
                } else {
                    cmd_overlay_sync(project, reporter);
                }
            }
            _ => unreachable!(),
        },
        Some(("config", sub)) => {
            if let Some(("upgrade", _)) = sub.subcommand() {
                cmd_config_upgrade(project);
            } else {
                let global = sub.get_flag("global");
                let list = sub.get_flag("list");
                let unset = sub.get_flag("unset");
                let key = sub.get_one::<String>("key").map(String::as_str);
                let value = sub.get_one::<String>("value").map(String::as_str);
                cmd_config(key, value, global, list, unset, reporter);
            }
        }
        Some(("completions", sub)) => {
            let shell = sub.get_one::<String>("shell").expect("required by clap");
            cmd_completions(shell);
        }
        Some(("doctor", sub)) => {
            let fix = sub.get_flag("fix");
            cmd_doctor(fix, project, reporter);
        }
        // Aliases
        Some(("ls", sub)) => dispatch_device_list(sub, reporter),
        Some(("shell", sub)) => dispatch_shell(sub, device),
        _ => {
            die(
                &"No subcommand provided. Use --help for usage information.",
                1,
            );
        }
    }
}

fn main() {
    let matches = match build_cli().try_get_matches() {
        Ok(m) => m,
        Err(e) => {
            // Only hint `lf flash <file>` when clap failed to match a subcommand
            // (not on --help, --version, or errors within a recognised subcommand).
            let args: Vec<String> = std::env::args().skip(1).collect();
            let is_bare_invocation = !args.iter().any(|a| {
                !a.starts_with('-')
                    && [
                        "device",
                        "firmware",
                        "flash",
                        "build",
                        "init",
                        "sources",
                        "config",
                        "completions",
                    ]
                    .contains(&a.as_str())
            });

            if is_bare_invocation
                && matches!(
                    e.kind(),
                    clap::error::ErrorKind::InvalidSubcommand
                        | clap::error::ErrorKind::UnknownArgument
                )
                && let Some(file) = args
                    .iter()
                    .find(|a| !a.starts_with('-') && Path::new(a).is_file())
            {
                let _ = e.print();
                eprintln!("\nhint: Did you mean `lf flash {file}`?");
                std::process::exit(2);
            }
            e.exit();
        }
    };

    let mode = if matches.get_flag("quiet") {
        OutputMode::Quiet
    } else {
        OutputMode::Text {
            verbose: matches.get_flag("verbose"),
            color: !matches.get_flag("no-color")
                && std::env::var_os("NO_COLOR").is_none()
                && std::io::stdout().is_terminal(),
        }
    };
    let reporter = Reporter::new(mode);

    dispatch(&matches, &reporter);
}
