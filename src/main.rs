mod adb;
mod crc16;
mod firmware;
mod flash;
mod rc4;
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
        /// Filter by serial prefix (loader mode only)
        #[arg(long)]
        serial: Option<String>,
    },
}

#[derive(Subcommand)]
enum FirmwareAction {
    /// Show firmware image contents
    Info { file: String },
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
        Command::Device { action } => match action {
            DeviceAction::List => cmd_device_list(),
            DeviceAction::Shell { serial } => {
                cmd_device_shell(device, serial.as_deref())
            }
        },
        Command::Firmware { action } => match action {
            FirmwareAction::Info { file } => cmd_firmware_info(&file),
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
