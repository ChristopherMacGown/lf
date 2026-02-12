mod adb;
mod crc16;
mod firmware;
mod flash;
mod rc4;
mod usb_protocol;

use std::env;
use std::path::Path;

fn usage(prog: &str) -> ! {
    eprintln!("Usage: {prog} [--serial <serial>] <command>");
    eprintln!();
    eprintln!("Commands:");
    eprintln!("  device list              List connected Rockchip devices");
    eprintln!("  device shell             Open interactive ADB shell");
    eprintln!("  firmware info <file>     Show firmware image contents");
    eprintln!("  flash <firmware_file>    Flash firmware to device");
    eprintln!("  read <sector> <count> <outfile>  Read sectors from flash");
    eprintln!("  erase <sector> <count>   Erase sectors on flash");
    eprintln!("  reset                    Reset device");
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

fn open_or_die(serial: Option<&str>) -> usb_protocol::DeviceCtx {
    match usb_protocol::open_device(serial) {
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

fn cmd_device_shell(serial: Option<&str>) {
    let conn = match adb::AdbConn::open(serial) {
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

fn cmd_flash(args: &[String], serial: Option<&str>) {
    if args.is_empty() {
        eprintln!("Usage: lf flash <firmware_file>");
        std::process::exit(1);
    }

    let fw = load_firmware(&args[0]);
    print_firmware_info(&fw);

    let dev = open_or_die(serial);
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

        let dev = match usb_protocol::wait_for_device(serial, 10) {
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

fn cmd_read(args: &[String], serial: Option<&str>) {
    if args.len() < 3 {
        eprintln!("Usage: lf read <sector> <count> <outfile>");
        std::process::exit(1);
    }

    let sector: u32 = args[0].parse().unwrap_or_else(|_| {
        eprintln!("Invalid sector number: {}", args[0]);
        std::process::exit(1);
    });
    let count: u32 = args[1].parse().unwrap_or_else(|_| {
        eprintln!("Invalid count: {}", args[1]);
        std::process::exit(1);
    });
    let outfile = &args[2];

    let dev = open_or_die(serial);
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

fn cmd_erase(args: &[String], serial: Option<&str>) {
    if args.len() < 2 {
        eprintln!("Usage: lf erase <sector> <count>");
        std::process::exit(1);
    }

    let sector: u32 = args[0].parse().unwrap_or_else(|_| {
        eprintln!("Invalid sector number: {}", args[0]);
        std::process::exit(1);
    });
    let count: u32 = args[1].parse().unwrap_or_else(|_| {
        eprintln!("Invalid count: {}", args[1]);
        std::process::exit(1);
    });

    let dev = open_or_die(serial);
    print_device(&dev);

    println!("Erasing {count} sectors starting at sector {sector}...");
    if let Err(e) = dev.erase_lba(sector, count) {
        eprintln!("Erase failed: {e}");
        std::process::exit(1);
    }
    println!("Erase complete");
}

fn cmd_reset(serial: Option<&str>) {
    let dev = open_or_die(serial);
    print_device(&dev);

    if let Err(e) = dev.reset_device(0x00) {
        eprintln!("Reset failed: {e}");
        std::process::exit(1);
    }
    println!("Device reset");
}

fn main() {
    let args: Vec<String> = env::args().collect();

    // Extract --serial option before dispatching commands
    let mut serial_filter: Option<String> = None;
    let mut positional = Vec::new();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--serial" {
            i += 1;
            if i >= args.len() {
                eprintln!("--serial requires a value");
                std::process::exit(1);
            }
            serial_filter = Some(args[i].clone());
        } else {
            positional.push(args[i].clone());
        }
        i += 1;
    }

    if positional.is_empty() {
        usage(&args[0]);
    }

    let serial = serial_filter.as_deref();

    match positional[0].as_str() {
        "device" => match positional.get(1).map(|s| s.as_str()) {
            Some("list") => cmd_device_list(),
            Some("shell") => cmd_device_shell(serial),
            _ => usage(&args[0]),
        },
        "firmware" => {
            if positional.get(1).map(|s| s.as_str()) != Some("info") {
                usage(&args[0]);
            }
            cmd_firmware_info(&positional[2..]);
        }
        "flash" => cmd_flash(&positional[1..], serial),
        "read" => cmd_read(&positional[1..], serial),
        "erase" => cmd_erase(&positional[1..], serial),
        "reset" => cmd_reset(serial),
        _ => usage(&args[0]),
    }
}
