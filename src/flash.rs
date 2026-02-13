// High-level flash orchestration

use crate::error::{Error, Result};

use crate::firmware::{Firmware, FirmwareEntry};
use crate::usb_protocol::{DeviceCtx, FlashInfo};
use std::io::{self, Write};

const MAX_LBA_SECTORS: u32 = 16384;

fn print_progress(name: &str, written: u32, total: u32) {
    #[allow(clippy::cast_possible_truncation)] // Safe: percentage calculation yields 0-100
    let pct = if total == 0 {
        100
    } else {
        (u64::from(written) * 100 / u64::from(total)) as u32
    };
    let bar_width = 20;
    let filled = (pct as usize * bar_width / 100).min(bar_width);
    let empty = bar_width - filled;
    print!(
        "\rWriting {} [{}{}] {}% ({}/{} sectors)",
        name,
        "=".repeat(filled),
        " ".repeat(empty),
        pct,
        written,
        total
    );
    let _ = io::stdout().flush();
}

fn write_partition(
    dev: &DeviceCtx,
    fw: &Firmware,
    entry: &FirmwareEntry,
    flash_info: &FlashInfo,
) -> Result<()> {
    // Check partition fits on flash
    if entry.flash_offset != 0xFF_FFFFFF {
        let available = u64::from(flash_info
            .sector_total
            .saturating_sub(entry.flash_offset))
            * 512;
        if u64::from(entry.data_size) > available {
            return Err(Error::Firmware(format!(
                "Partition {} too large for flash",
                entry.name
            )));
        }
    }

    #[allow(clippy::cast_possible_truncation)] // Safe: entry.data_size is u32, max 4GB / 512 = 8M sectors fits in u32
    let sector_count = (entry.data_size as usize).div_ceil(512) as u32;

    // Build sector-aligned buffer (zero-padded)
    let data = fw.entry_data(entry);
    let mut buf = vec![0u8; sector_count as usize * 512];
    buf[..data.len()].copy_from_slice(data);

    // Write in chunks with progress
    let mut written: u32 = 0;
    let mut addr = entry.flash_offset;
    let mut offset = 0usize;
    while written < sector_count {
        #[allow(clippy::cast_possible_truncation)] // Safe: min with MAX_LBA_SECTORS (16384) which fits in u16
        let n = std::cmp::min(MAX_LBA_SECTORS, sector_count - written) as u16;
        let byte_len = n as usize * 512;
        dev.write_lba_raw(addr, n, &buf[offset..offset + byte_len])?;
        written += u32::from(n);
        addr += u32::from(n);
        offset += byte_len;
        print_progress(&entry.name, written, sector_count);
    }
    println!();

    // Wait for flash controller to finish background operations before reading back
    for attempt in 1..=30 {
        if matches!(dev.test_unit_ready(), Ok(true)) { break }
        if attempt == 30 {
            return Err(Error::Firmware(format!(
                "Flash controller not ready after writing {}",
                entry.name
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    // Verify: read back and compare
    eprint!("  Verifying {}...", entry.name);
    let _ = io::stderr().flush();
    let readback = dev.read_lba(entry.flash_offset, sector_count)?;
    if readback.len() < buf.len() {
        return Err(Error::Firmware(format!(
            "Verification failed for {}: read back {} bytes, expected {}",
            entry.name,
            readback.len(),
            buf.len()
        )));
    }
    if readback[..buf.len()] != buf[..] {
        for (i, (a, b)) in readback.iter().zip(buf.iter()).enumerate() {
            if a != b {
                return Err(Error::Firmware(format!(
                    "Verification failed for {}: mismatch at byte {} (read 0x{:02x}, expected 0x{:02x})",
                    entry.name, i, a, b
                )));
            }
        }
    }
    eprintln!(" OK");

    println!("  Done: {} ({} sectors written, verified)", entry.name, sector_count);
    Ok(())
}

fn should_write(entry: &FirmwareEntry) -> bool {
    entry.flash_offset != 0xFF_FFFFFF && entry.data_size != 0 && entry.path != "SELF"
}

pub fn upgrade_firmware(dev: &DeviceCtx, fw: &Firmware) -> Result<()> {
    // Wait for device to be ready (may take a moment after maskrom→loader transition)
    let mut ready = false;
    for attempt in 1..=10 {
        match dev.test_unit_ready() {
            Ok(true) => {
                ready = true;
                break;
            }
            _ => {
                if attempt < 10 {
                    eprint!("\rWaiting for device to be ready (attempt {attempt}/10)...");
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        }
    }
    if !ready {
        return Err(Error::Firmware("Device not ready after 10 attempts".to_string()));
    }

    let flash_info = dev.read_flash_info()?;
    let cap = dev.read_capability()?;
    let cap_u16 = u16::from_le_bytes([cap[0], cap[1]]);

    println!(
        "Flash size: {} sectors ({} MB)",
        flash_info.sector_total,
        flash_info.sector_total / 2048
    );
    println!("Capabilities: 0x{cap_u16:04x}");

    // Write "parameter" (or "env") partition first
    for entry in &fw.entries {
        if (entry.name == "parameter" || entry.name == "env") && should_write(entry) {
            write_partition(dev, fw, entry, &flash_info)?;
            break;
        }
    }

    // Write all other entries
    for entry in &fw.entries {
        if entry.name == "parameter" || entry.name == "env" {
            continue;
        }
        if !should_write(entry) {
            continue;
        }
        write_partition(dev, fw, entry, &flash_info)?;
    }

    dev.reset_device(0x00)?;
    println!("Firmware upgrade complete, device resetting");
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn make_entry(name: &str, path: &str, flash_offset: u32, data_size: u32) -> FirmwareEntry {
        FirmwareEntry {
            name: name.to_string(),
            path: path.to_string(),
            data_offset: 0,
            flash_offset,
            padded_size: data_size,
            data_size,
        }
    }

    #[test]
    fn should_write_normal_entry() {
        let e = make_entry("boot", "/boot.img", 0x2000, 1024);
        assert!(should_write(&e));
    }

    #[test]
    fn should_write_skip_marker_offset() {
        let e = make_entry("skip", "/skip.img", 0xFF_FFFFFF, 1024);
        assert!(!should_write(&e));
    }

    #[test]
    fn should_write_zero_size() {
        let e = make_entry("empty", "/empty.img", 0x2000, 0);
        assert!(!should_write(&e));
    }

    #[test]
    fn should_write_self_path() {
        let e = make_entry("self", "SELF", 0x0000, 512);
        assert!(!should_write(&e));
    }

    #[test]
    fn should_write_all_conditions_combined() {
        // SELF path but also skip marker — should still be false
        let e = make_entry("x", "SELF", 0xFF_FFFFFF, 0);
        assert!(!should_write(&e));
    }
}
