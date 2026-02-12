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
