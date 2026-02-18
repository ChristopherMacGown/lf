// Vendor storage read/write and reboot-to-mode for Rockchip devices.
// Moved from main.rs to support multi-call binary dispatch.

use std::fs::OpenOptions;
use std::os::unix::io::AsRawFd;

const VENDOR_REQ_TAG: u32 = 0x5652_4551;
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

pub fn main(args: &[String]) {
    if args.len() < 2 {
        usage();
    }

    match args[1].as_str() {
        "read" => {
            if args.len() < 3 {
                usage();
            }
            let id: u16 = parse_id(&args[2]);
            vendor_read(id);
        }
        "write" => {
            if args.len() < 4 {
                usage();
            }
            let id: u16 = parse_id(&args[2]);
            vendor_write(id, &args[3]);
        }
        "reboot" => {
            let mode = args.get(2).map(String::as_str).unwrap_or("loader");
            reboot_to_mode(mode);
        }
        _ => {
            println!("Unknown command: {}", args[1]);
            usage();
        }
    }
}

fn usage() -> ! {
    println!("Usage: lf-vendor read <id>");
    println!("       lf-vendor write <id> <hex-string>");
    println!("       lf-vendor reboot [normal|loader|maskrom]");
    std::process::exit(1);
}

fn parse_id(s: &str) -> u16 {
    s.parse().unwrap_or_else(|_| {
        println!("Invalid id: {s}");
        std::process::exit(1);
    })
}

fn vendor_read(id: u16) {
    let fd = OpenOptions::new()
        .read(true)
        .open("/dev/vendor_storage")
        .unwrap_or_else(|e| {
            println!("Failed to open /dev/vendor_storage: {e}");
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
        println!("Vendor read ioctl failed: {ret}");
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
        println!("Invalid hex string");
        std::process::exit(1);
    });

    if data.len() > VENDOR_MAX_SIZE {
        println!(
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
            println!("Failed to open /dev/vendor_storage: {e}");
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
        println!("Vendor write ioctl failed: {ret}");
        std::process::exit(1);
    }

    println!("OK");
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

// ── Reboot to loader/maskrom ────────────────────────────────────────

/// GRF boot mode register on RV1106 (same for RV1103).
const GRF_BOOT_MODE_REG: usize = 0xff02_0200;

/// Magic values written to boot mode register before reboot.
/// U-Boot reads these in `rockchip_get_boot_mode()`.
const BOOT_BL_DOWNLOAD: u32 = 0x5242_C301; // "loader" — enters rockusb
const BOOT_BROM_DOWNLOAD: u32 = 0xEF08_A53C; // "maskrom" — enters bootrom

fn reboot_to_mode(mode: &str) {
    if mode == "normal" {
        println!("Rebooting (normal)...");
        unsafe {
            libc::sync();
        }
        #[cfg(target_os = "linux")]
        unsafe {
            libc::reboot(libc::RB_AUTOBOOT);
        }
        #[cfg(not(target_os = "linux"))]
        {
            println!("reboot syscall only available on Linux");
            std::process::exit(1);
        }
    }

    let magic = match mode {
        "loader" => BOOT_BL_DOWNLOAD,
        "maskrom" => BOOT_BROM_DOWNLOAD,
        _ => {
            println!("Unknown reboot mode: {mode} (use 'normal', 'loader', or 'maskrom')");
            std::process::exit(1);
        }
    };

    println!("Writing 0x{magic:08x} to boot mode register 0x{GRF_BOOT_MODE_REG:08x}");

    let page_size: usize = 4096;
    let page_base = GRF_BOOT_MODE_REG & !(page_size - 1);
    let page_offset = GRF_BOOT_MODE_REG & (page_size - 1);

    unsafe {
        let fd = libc::open(c"/dev/mem".as_ptr(), libc::O_RDWR | libc::O_SYNC);
        if fd < 0 {
            println!("Failed to open /dev/mem");
            std::process::exit(1);
        }

        let map = libc::mmap(
            std::ptr::null_mut(),
            page_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            page_base as libc::off_t,
        );
        if map == libc::MAP_FAILED {
            println!("mmap failed");
            libc::close(fd);
            std::process::exit(1);
        }

        let reg = map.byte_add(page_offset).cast::<u32>();
        let before = std::ptr::read_volatile(reg);
        println!("Register before: 0x{before:08x}");

        std::ptr::write_volatile(reg, magic);

        let after = std::ptr::read_volatile(reg);
        println!("Register after:  0x{after:08x}");

        libc::munmap(map, page_size);
        libc::close(fd);

        println!("Rebooting...");
        libc::sync();
        #[cfg(target_os = "linux")]
        libc::syscall(
            libc::SYS_reboot,
            0xfee1_dead_u32 as libc::c_long, // LINUX_REBOOT_MAGIC1
            0x2812_1969_u32 as libc::c_long, // LINUX_REBOOT_MAGIC2
            0xA1B2_C3D4_u32 as libc::c_long, // LINUX_REBOOT_CMD_RESTART2
            b"loader\0".as_ptr(),
        );
        #[cfg(not(target_os = "linux"))]
        {
            println!("reboot syscall only available on Linux");
            std::process::exit(1);
        }
    }
}
