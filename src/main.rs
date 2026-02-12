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
    eprintln!("  firmware info <file>     Show firmware image contents");
    eprintln!("  flash <firmware_file>    Flash firmware to device");
    std::process::exit(1);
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

    for dev in &devices {
        print!(
            "Found device: {} (pid=0x{:04x}), mode={}",
            dev.chip_name, dev.pid, dev.mode
        );
        if let Some(ref mfr) = dev.manufacturer {
            print!(", manufacturer={mfr}");
        }
        if let Some(ref ser) = dev.serial {
            print!(", serial={ser}");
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

fn cmd_firmware_info(args: &[String]) {
    if args.is_empty() {
        eprintln!("Usage: lf firmware info <file>");
        std::process::exit(1);
    }
    let fw = load_firmware(&args[0]);
    print_firmware_info(&fw);
}

fn cmd_flash(args: &[String]) {
    if args.is_empty() {
        eprintln!("Usage: lf flash <firmware_file>");
        std::process::exit(1);
    }

    let fw = load_firmware(&args[0]);
    print_firmware_info(&fw);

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

    let dev = if dev.maskrom {
        let boot_data = match &fw.boot_data {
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
        std::thread::sleep(std::time::Duration::from_secs(3));

        let dev = match usb_protocol::open_device() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("Failed to re-open device after boot upload: {e}");
                std::process::exit(1);
            }
        };
        let mode = if dev.maskrom { "maskrom" } else { "loader" };
        println!(
            "Found device: {} (pid=0x{:04x}), mode={}",
            dev.chip_name, dev.pid, mode
        );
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
        "firmware" => {
            if args.get(2).map(|s| s.as_str()) != Some("info") {
                usage(&args[0]);
            }
            cmd_firmware_info(&args[3..]);
        }
        "flash" => cmd_flash(&args[2..]),
        _ => usage(&args[0]),
    }
}
