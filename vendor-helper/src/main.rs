// Minimal helper for reading/writing Rockchip vendor storage via ioctl.
// Cross-compile for armv7-unknown-linux-musleabihf and push to device via ADB.
//
// Usage: lf-vendor read <id>
//        lf-vendor write <id> <hex-string>

use std::fs::OpenOptions;
use std::os::unix::io::AsRawFd;

const VENDOR_REQ_TAG: u32 = 0x56524551;
const VENDOR_MAX_SIZE: usize = 1024;

// ioctl numbers: _IOW('v', 0x01, u32) and _IOW('v', 0x02, u32)
// On ARM Linux: dir=1 (IOC_WRITE=1), size=4, type='v'=0x76, nr=0x01/0x02
// _IOC(dir, type, nr, size) = (dir << 30) | (size << 16) | (type << 8) | nr
const VENDOR_READ_IO: u32 = (1 << 30) | (4 << 16) | (0x76 << 8) | 0x01;
const VENDOR_WRITE_IO: u32 = (1 << 30) | (4 << 16) | (0x76 << 8) | 0x02;

#[repr(C)]
struct RkVendorReq {
    tag: u32,
    id: u16,
    len: u16,
    data: [u8; VENDOR_MAX_SIZE],
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: lf-vendor read <id>");
        eprintln!("       lf-vendor write <id> <hex-string>");
        std::process::exit(1);
    }

    let cmd = &args[1];
    let id: u16 = args[2].parse().unwrap_or_else(|_| {
        eprintln!("Invalid id: {}", args[2]);
        std::process::exit(1);
    });

    match cmd.as_str() {
        "read" => vendor_read(id),
        "write" => {
            if args.len() < 4 {
                eprintln!("Usage: lf-vendor write <id> <hex-string>");
                std::process::exit(1);
            }
            vendor_write(id, &args[3]);
        }
        _ => {
            eprintln!("Unknown command: {cmd}");
            std::process::exit(1);
        }
    }
}

fn vendor_read(id: u16) {
    let fd = OpenOptions::new()
        .read(true)
        .open("/dev/vendor_storage")
        .unwrap_or_else(|e| {
            eprintln!("Failed to open /dev/vendor_storage: {e}");
            std::process::exit(1);
        });

    let mut req = RkVendorReq {
        tag: VENDOR_REQ_TAG,
        id,
        len: VENDOR_MAX_SIZE as u16,
        data: [0u8; VENDOR_MAX_SIZE],
    };

    let ret = unsafe { libc::ioctl(fd.as_raw_fd(), VENDOR_READ_IO as _, &mut req as *mut _) };
    if ret != 0 {
        eprintln!("Vendor read ioctl failed: {ret}");
        std::process::exit(1);
    }

    let len = req.len as usize;
    for b in &req.data[..len] {
        print!("{b:02x}");
    }
    println!();
}

fn vendor_write(id: u16, hex: &str) {
    let data = hex_decode(hex).unwrap_or_else(|| {
        eprintln!("Invalid hex string");
        std::process::exit(1);
    });

    if data.len() > VENDOR_MAX_SIZE {
        eprintln!(
            "Data too large: {} bytes (max {VENDOR_MAX_SIZE})",
            data.len()
        );
        std::process::exit(1);
    }

    let fd = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/vendor_storage")
        .unwrap_or_else(|e| {
            eprintln!("Failed to open /dev/vendor_storage: {e}");
            std::process::exit(1);
        });

    let mut req = RkVendorReq {
        tag: VENDOR_REQ_TAG,
        id,
        len: data.len() as u16,
        data: [0u8; VENDOR_MAX_SIZE],
    };
    req.data[..data.len()].copy_from_slice(&data);

    let ret = unsafe { libc::ioctl(fd.as_raw_fd(), VENDOR_WRITE_IO as _, &mut req as *mut _) };
    if ret != 0 {
        eprintln!("Vendor write ioctl failed: {ret}");
        std::process::exit(1);
    }

    println!("OK");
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
