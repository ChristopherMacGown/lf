mod crc16;
mod firmware;
mod flash;
mod rc4;
mod usb_protocol;

use std::env;
use std::path::Path;

fn usage(prog: &str) -> ! {
    eprintln!("Usage: {prog} <command>");
    eprintln!();
    eprintln!("Commands:");
    eprintln!("  device list              List connected Rockchip devices");
    eprintln!("  flash <firmware_file>    Flash firmware to device");
    std::process::exit(1);
}

fn cmd_device_list() {
    let dev = match usb_protocol::open_device() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let mode = if dev.maskrom { "maskrom" } else { "loader" };
    println!(
        "Found device: {} (pid=0x{:04x}), mode={}",
        dev.chip_name, dev.pid, mode
    );
    println!("Endpoint IN: 0x{:02x}, OUT: 0x{:02x}", dev.epin, dev.epout);
}

fn cmd_flash(args: &[String]) {
    if args.is_empty() {
        eprintln!("Usage: lf flash <firmware_file>");
        std::process::exit(1);
    }

    let firmware_path = &args[0];

    if !Path::new(firmware_path).exists() {
        eprintln!("File not found: {}", firmware_path);
        std::process::exit(1);
    }

    println!("Firmware file: {}", firmware_path);

    let dev = match usb_protocol::open_device() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let mode = if dev.maskrom { "maskrom" } else { "loader" };
    println!(
        "Found device: {} (pid=0x{:04x}), mode={}",
        dev.chip_name, dev.pid, mode
    );
    println!("Endpoint IN: 0x{:02x}, OUT: 0x{:02x}", dev.epin, dev.epout);
}

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        usage(&args[0]);
    }

    match args[1].as_str() {
        "device" => {
            if args.get(2).map(|s| s.as_str()) != Some("list") {
                usage(&args[0]);
            }
            cmd_device_list();
        }
        "flash" => cmd_flash(&args[2..]),
        _ => usage(&args[0]),
    }
}
