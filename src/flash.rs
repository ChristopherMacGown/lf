// High-level flash orchestration

use crate::firmware::{Firmware, FirmwareEntry};
use crate::usb_protocol::DeviceCtx;

fn write_partition(dev: &DeviceCtx, fw: &Firmware, entry: &FirmwareEntry) -> Result<(), String> {
    let sector_count = (entry.data_size as usize + 511) / 512;
    println!(
        "Writing {} to sector 0x{:08x} ({} bytes)...",
        entry.name, entry.flash_offset, entry.data_size
    );

    // Build sector-aligned buffer (zero-padded)
    let data = fw.entry_data(entry);
    let mut buf = vec![0u8; sector_count * 512];
    buf[..data.len()].copy_from_slice(data);

    dev.write_lba(entry.flash_offset, &buf)?;

    println!("  Done: {} ({} sectors written)", entry.name, sector_count);
    Ok(())
}

fn should_write(entry: &FirmwareEntry) -> bool {
    entry.flash_offset != 0xFFFFFFFF && entry.data_size != 0 && entry.path != "SELF"
}

pub fn upgrade_firmware(dev: &DeviceCtx, fw: &Firmware) -> Result<(), String> {
    if !dev.test_unit_ready()? {
        return Err("Device not ready".to_string());
    }

    let flash_info = dev.read_flash_info()?;
    let cap = dev.read_capability()?;
    let cap_u16 = u16::from_le_bytes([cap[0], cap[1]]);

    println!(
        "Flash size: {} sectors ({} MB)",
        flash_info.sector_total,
        flash_info.sector_total / 2048
    );
    println!("Capabilities: 0x{:04x}", cap_u16);

    // Write "parameter" (or "env") partition first
    for entry in &fw.entries {
        if (entry.name == "parameter" || entry.name == "env") && should_write(entry) {
            write_partition(dev, fw, entry)?;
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
        write_partition(dev, fw, entry)?;
    }

    dev.reset_device(0x00)?;
    println!("Firmware upgrade complete, device resetting");
    Ok(())
}
