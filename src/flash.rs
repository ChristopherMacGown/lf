// High-level flash orchestration

use std::borrow::Cow;

use crate::error::{Error, Result};
use crate::firmware::{Firmware, FirmwareEntry};
use crate::reporter::{Msg, Report, Reportable, Reporter};
use crate::usb_protocol::{Device, FlashInfo, Loader};

/// Options controlling flash behaviour.
pub struct FlashOptions {
    /// Print what would happen without writing anything.
    pub dry_run: bool,
    /// Skip partitions whose on-flash data already matches.
    pub skip_unchanged: bool,
}

// ── Domain Reportable types ──

struct FlashGeometry {
    sector_total: u32,
    cap: u16,
}

impl Reportable for FlashGeometry {
    fn text(&self) -> Cow<'_, str> {
        format!(
            "Flash size: {} sectors ({} MB)\nCapabilities: 0x{:04x}",
            self.sector_total,
            self.sector_total / 2048,
            self.cap
        )
        .into()
    }
}

struct PlanEntry<'a> {
    name: &'a str,
    flash_offset: u32,
    sectors: u32,
    data_size: u32,
}

impl Reportable for PlanEntry<'_> {
    fn text(&self) -> Cow<'_, str> {
        format!(
            "  {} at sector 0x{:08x} ({} sectors, {} bytes)",
            self.name, self.flash_offset, self.sectors, self.data_size
        )
        .into()
    }

    fn json(&self) -> Option<Cow<'_, str>> {
        Some(
            format!(
                "{{\"event\":\"plan\",\"name\":\"{}\",\"offset\":{},\"sectors\":{},\"bytes\":{}}}",
                self.name, self.flash_offset, self.sectors, self.data_size
            )
            .into(),
        )
    }
}

struct PartitionSkip<'a> {
    name: &'a str,
}

impl Reportable for PartitionSkip<'_> {
    fn text(&self) -> Cow<'_, str> {
        format!("  Skipping {} (unchanged)", self.name).into()
    }

    fn json(&self) -> Option<Cow<'_, str>> {
        Some(
            format!(
                "{{\"event\":\"skip\",\"name\":\"{}\",\"reason\":\"unchanged\"}}",
                self.name
            )
            .into(),
        )
    }
}

struct WriteProgress<'a> {
    name: &'a str,
    written: u32,
    total: u32,
}

impl Reportable for WriteProgress<'_> {
    fn text(&self) -> Cow<'_, str> {
        #[allow(clippy::cast_possible_truncation)]
        let pct = if self.total == 0 {
            100
        } else {
            (u64::from(self.written) * 100 / u64::from(self.total)) as u32
        };
        let bar_width = 20;
        let filled = (pct as usize * bar_width / 100).min(bar_width);
        let empty = bar_width - filled;
        format!(
            "Writing {} [{}{}] {}% ({}/{} sectors)",
            self.name,
            "=".repeat(filled),
            " ".repeat(empty),
            pct,
            self.written,
            self.total
        )
        .into()
    }
}

struct PartitionDone<'a> {
    name: &'a str,
    flash_offset: u32,
    sectors: u32,
    data_size: u32,
}

impl Reportable for PartitionDone<'_> {
    fn text(&self) -> Cow<'_, str> {
        format!(
            "  Done: {} ({} sectors written, verified)",
            self.name, self.sectors
        )
        .into()
    }

    fn json(&self) -> Option<Cow<'_, str>> {
        Some(
            format!(
                "{{\"event\":\"write\",\"name\":\"{}\",\"offset\":{},\"sectors\":{},\"bytes\":{},\"verified\":true}}",
                self.name, self.flash_offset, self.sectors, self.data_size
            )
            .into(),
        )
    }
}

struct FlashComplete;

impl Reportable for FlashComplete {
    fn text(&self) -> Cow<'_, str> {
        "Firmware upgrade complete, device resetting".into()
    }

    fn json(&self) -> Option<Cow<'_, str>> {
        Some(r#"{"event":"complete","status":"ok"}"#.into())
    }
}

// ── Flash logic ──

fn write_partition(
    dev: &Device<Loader>,
    fw: &Firmware,
    entry: &FirmwareEntry,
    flash_info: &FlashInfo,
    opts: &FlashOptions,
    reporter: &Reporter,
) -> Result<()> {
    // Check partition fits on flash
    if entry.flash_offset != 0xFFFF_FFFF {
        let available = u64::from(flash_info.sector_total.saturating_sub(entry.flash_offset)) * 512;
        if u64::from(entry.data_size) > available {
            return Err(Error::Firmware(format!(
                "Partition {} too large for flash",
                entry.name
            )));
        }
    }

    // Build sector-aligned buffer (zero-padded) for write + verify
    let data = fw.entry_data(entry)?;
    #[allow(clippy::cast_possible_truncation)]
    // Safe: entry.data_size is u32, max 4GB / 512 = 8M sectors fits in u32
    let sector_count = (data.len()).div_ceil(512) as u32;
    let mut buf = vec![0u8; sector_count as usize * 512];
    buf[..data.len()].copy_from_slice(data);

    // Skip-unchanged: compare on-flash data to new data
    if opts.skip_unchanged {
        let existing = dev.read_lba(entry.flash_offset, sector_count)?;
        if existing.len() >= buf.len() && existing[..buf.len()] == buf[..] {
            reporter.report(Report::Status(&PartitionSkip { name: &entry.name }));
            return Ok(());
        }
    }

    // Write with progress (chunking handled by write_lba)
    let name = entry.name.clone();
    dev.write_lba(entry.flash_offset, &buf, |written, total| {
        reporter.report(Report::Progress(&WriteProgress {
            name: &name,
            written,
            total,
        }));
    })?;
    reporter.report(Report::ProgressDone);

    // Wait for flash controller to finish background operations before reading back
    for attempt in 1..=30 {
        if matches!(dev.test_unit_ready(), Ok(true)) {
            break;
        }
        if attempt == 30 {
            return Err(Error::Firmware(format!(
                "Flash controller not ready after writing {}",
                entry.name
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    // Verify: read back and compare
    reporter.inline(&format!("  Verifying {}...", entry.name));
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
    reporter.status(" OK");
    reporter.report(Report::Complete(&PartitionDone {
        name: &entry.name,
        flash_offset: entry.flash_offset,
        sectors: sector_count,
        data_size: entry.data_size,
    }));

    Ok(())
}

fn should_write(entry: &FirmwareEntry) -> bool {
    entry.flash_offset != 0xFFFF_FFFF && entry.data_size != 0 && entry.path != "SELF"
}

/// Flash a firmware image to a device.
pub fn upgrade_firmware(
    dev: &Device<Loader>,
    fw: &Firmware,
    opts: &FlashOptions,
    reporter: &Reporter,
) -> Result<()> {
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
                    reporter.report(Report::Progress(&Msg(&format!(
                        "Waiting for device to be ready (attempt {attempt}/10)..."
                    ))));
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    }
    if !ready {
        return Err(Error::Firmware(
            "Device not ready after 10 attempts".to_string(),
        ));
    }

    let flash_info = dev.read_flash_info()?;
    let cap = dev.read_capability()?;
    let cap_u16 = u16::from_le_bytes([cap[0], cap[1]]);

    reporter.report(Report::Status(&FlashGeometry {
        sector_total: flash_info.sector_total,
        cap: cap_u16,
    }));

    if opts.dry_run {
        reporter.status("Dry run — the following partitions would be written:");
        for entry in &fw.entries {
            if should_write(entry) {
                let sectors = entry.data_size.div_ceil(512);
                reporter.report(Report::Status(&PlanEntry {
                    name: &entry.name,
                    flash_offset: entry.flash_offset,
                    sectors,
                    data_size: entry.data_size,
                }));
            }
        }
        return Ok(());
    }

    // Write "parameter" (or "env") partition first
    for entry in &fw.entries {
        if (entry.name == "parameter" || entry.name == "env") && should_write(entry) {
            write_partition(dev, fw, entry, &flash_info, opts, reporter)?;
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
        write_partition(dev, fw, entry, &flash_info, opts, reporter)?;
    }

    dev.reset_device(0x00)?;
    reporter.report(Report::Complete(&FlashComplete));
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
        let e = make_entry("skip", "/skip.img", 0xFFFF_FFFF, 1024);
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
        let e = make_entry("x", "SELF", 0xFFFF_FFFF, 0);
        assert!(!should_write(&e));
    }
}
