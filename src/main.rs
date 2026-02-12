mod crc16;
mod firmware;
mod flash;
mod rc4;
mod usb_protocol;

use std::env;
use std::path::Path;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() != 3 || args[1] != "flash" {
        eprintln!("Usage: {} flash <firmware_file>", args[0]);
        std::process::exit(1);
    }

    let firmware_path = &args[2];

    if !Path::new(firmware_path).exists() {
        eprintln!("File not found: {}", firmware_path);
        std::process::exit(1);
    }

    println!("Firmware file: {}", firmware_path);
}
