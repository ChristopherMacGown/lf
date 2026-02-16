// Firmware image building (RKAF packing + RKFW wrapping)

pub mod docker;
pub mod env;
pub mod fit;
pub mod kernel;
pub mod loader;
pub mod overlay;
pub mod rootfs;
pub mod uboot;

use crate::error::{Error, Result};
use crate::firmware::{RKAF_ENTRY_SIZE, RKAF_HEADER_SIZE, RKFW_HEADER_SIZE};
use crate::reporter::Reporter;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Validate that a string is safe to interpolate into a shell command.
///
/// Rejects anything containing characters that could enable shell injection
/// (spaces, quotes, semicolons, backticks, etc.). Build parameters come from
/// `DeviceProfile` (static) and `find_cross_compile` (filesystem-derived), so
/// this is defense-in-depth rather than a primary trust boundary.
pub(crate) fn shell_safe(s: &str) -> Result<&str> {
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_./+".contains(&b))
    {
        Ok(s)
    } else {
        Err(Error::Build(format!(
            "Unsafe characters in build parameter: {s}"
        )))
    }
}

/// Render a progress bar line.
///
/// With a cached total: `  Kernel: [############..................] 40%`
/// Without (first build): `  Kernel: 234 steps`
fn render_progress(label: &str, current: u32, total: Option<u32>) -> String {
    const BAR_WIDTH: u32 = 30;

    match total {
        Some(total) if total > 0 => {
            let clamped = current.min(total);
            // Integer math avoids float casts — values are small enough for u64.
            let filled =
                (u64::from(clamped) * u64::from(BAR_WIDTH) / u64::from(total)) as usize;
            let empty = BAR_WIDTH as usize - filled;
            let pct = u64::from(clamped) * 100 / u64::from(total);
            format!(
                "  {label}: [{}{}] {pct}%",
                "#".repeat(filled),
                ".".repeat(empty),
            )
        }
        _ => format!("  {label}: {current} steps"),
    }
}

/// Format a duration as human-readable (e.g. "4m 32s", "12s").
fn format_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// Estimated step counts for progress bars. These don't need to be exact —
/// they just give the user a rough sense of how far along a build is.
const ESTIMATED_STEPS: &[(&str, u32)] = &[
    ("Kernel", 2000),
    ("U-Boot", 800),
    ("Rootfs", 50),
];

fn estimated_total(label: &str) -> Option<u32> {
    ESTIMATED_STEPS
        .iter()
        .find(|(l, _)| *l == label)
        .map(|(_, n)| *n)
}

/// Run a Docker (or other long-running) command with progress streaming.
///
/// - Verbose mode: inherits stdout/stderr directly (full output).
/// - Normal mode: streams stderr line-by-line, showing a single progress line
///   that overwrites itself. On failure, captures and returns the last 30 lines.
pub fn run_with_progress(
    cmd: &mut Command,
    label: &str,
    reporter: &Reporter,
) -> Result<()> {
    if reporter.is_verbose() {
        let status = cmd
            .status()
            .map_err(|e| Error::Build(format!("Failed to run {label}: {e}")))?;
        if !status.success() {
            return Err(Error::Build(format!(
                "{label} failed (exit code {:?})",
                status.code()
            )));
        }
        return Ok(());
    }

    let cached_total = estimated_total(label);

    // Stream stderr for progress, capture both for error reporting
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| Error::Build(format!("Failed to run {label}: {e}")))?;

    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::Build(format!("{label}: failed to capture stderr")))?;

    // Drain stdout in a background thread to prevent pipe-buffer deadlock.
    // The OS pipe buffer is small (~64 KB on macOS); if the child fills it
    // while we only read stderr, both sides block. We only use stdout for
    // error context, but it must be continuously drained.
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Build(format!("{label}: failed to capture stdout")))?;
    let stdout_thread = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        let _ = io::Read::read_to_end(&mut io::BufReader::new(stdout), &mut buf);
        buf
    });

    let stderr_reader = io::BufReader::new(stderr);

    let mut last_lines: VecDeque<String> = VecDeque::new();
    let mut line_count = 0u32;
    let start = std::time::Instant::now();

    for line in stderr_reader.lines() {
        let Ok(line) = line else { break };
        line_count += 1;
        last_lines.push_back(line.clone());
        if last_lines.len() > 30 {
            last_lines.pop_front();
        }

        reporter.progress(&render_progress(label, line_count, cached_total));
    }

    // Stderr is at EOF — child has closed it. Wait for exit + stdout drain.
    let status = child
        .wait()
        .map_err(|e| Error::Build(format!("{label} wait failed: {e}")))?;
    let stdout_bytes = stdout_thread.join().unwrap_or_else(|_| Vec::new());

    if line_count > 0 {
        let elapsed = format_duration(start.elapsed());
        reporter.progress(&format!("  {label} built ({line_count} steps, {elapsed})"));
        reporter.progress_done();
    }

    if !status.success() {
        // Include any stdout in error output too
        let stdout_str = String::from_utf8_lossy(&stdout_bytes);
        for line in stdout_str.lines() {
            last_lines.push_back(line.to_string());
        }
        let tail = last_lines
            .iter()
            .rev()
            .take(30)
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(Error::Build(format!(
            "{label} failed (exit code {:?}):\n{tail}",
            status.code()
        )));
    }

    Ok(())
}

pub struct PackageEntry {
    pub name: String,
    pub path: PathBuf,
}

/// Parse a Rockchip package-file format.
/// Each line: "`partition_name`<TAB>`image_path`"
/// Special entries: "package-file", "bootloader", "parameter"
pub fn parse_package_file(path: &Path) -> Result<Vec<PackageEntry>> {
    let content = fs::read_to_string(path)
        .map_err(|e| Error::Build(format!("Failed to read package-file: {e}")))?;

    let mut entries = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 2 {
            return Err(Error::Build(format!("Invalid package-file line: {line}")));
        }

        entries.push(PackageEntry {
            name: parts[0].to_string(),
            path: PathBuf::from(parts[1]),
        });
    }

    Ok(entries)
}

/// Build an RKAF image from partition entries.
/// Returns the complete RKAF data ready to write or embed in RKFW.
pub fn build_rkaf(
    model: &str,
    manufacturer: &str,
    entries: &[(String, PathBuf, u32)], // (name, path, flash_offset)
    base_dir: &Path,
) -> Result<Vec<u8>> {
    if entries.is_empty() {
        return Err(Error::Build("No partition entries provided".to_string()));
    }

    // Calculate data offset (after header + all entry descriptors)
    let data_start = RKAF_HEADER_SIZE + entries.len() * RKAF_ENTRY_SIZE;

    // Read all partition data and track offsets
    let mut partition_data = Vec::new();
    let mut data_offsets = Vec::new();
    let mut current_offset = data_start;

    for (name, path, _) in entries {
        let full_path = base_dir.join(path);
        let data = fs::read(&full_path)
            .map_err(|e| Error::Build(format!("Failed to read {}: {e}", path.display())))?;

        let offset_u32 = u32::try_from(current_offset).map_err(|_| {
            Error::Build(format!(
                "Firmware too large: total size {current_offset} exceeds 4GB maximum"
            ))
        })?;
        data_offsets.push(offset_u32);
        current_offset = current_offset.checked_add(data.len()).ok_or_else(|| {
            Error::Build(format!(
                "Firmware too large: total size overflows at partition '{name}'"
            ))
        })?;
        partition_data.push(data);
    }

    // Allocate output buffer
    let total_size = current_offset;
    let mut buf = vec![0u8; total_size];

    // Write RKAF header
    buf[0..4].copy_from_slice(b"RKAF");

    // data_length field (total size minus the tag)
    let data_length = u32::try_from(total_size - 4).map_err(|_| {
        Error::Build(format!(
            "Firmware too large: {total_size} bytes exceeds 4GB maximum"
        ))
    })?;
    buf[0x04..0x08].copy_from_slice(&data_length.to_le_bytes());

    // model string (64 bytes max, null-terminated)
    let model_bytes = model.as_bytes();
    let model_len = model_bytes.len().min(63);
    buf[0x08..0x08 + model_len].copy_from_slice(&model_bytes[..model_len]);

    // manufacturer string (64 bytes max, null-terminated)
    let mfr_bytes = manufacturer.as_bytes();
    let mfr_len = mfr_bytes.len().min(63);
    buf[0x48..0x48 + mfr_len].copy_from_slice(&mfr_bytes[..mfr_len]);

    // entry count
    #[allow(clippy::cast_possible_truncation)] // Safe: firmware images have <100 partitions
    buf[0x88..0x8C].copy_from_slice(&(entries.len() as u32).to_le_bytes());

    // Write entry descriptors
    for (i, ((name, path, flash_offset), data_offset)) in
        entries.iter().zip(data_offsets.iter()).enumerate()
    {
        let base = RKAF_HEADER_SIZE + i * RKAF_ENTRY_SIZE;

        // name (32 bytes)
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len().min(31);
        buf[base..base + name_len].copy_from_slice(&name_bytes[..name_len]);

        // path (64 bytes)
        let path_str = path.to_string_lossy();
        let path_bytes = path_str.as_bytes();
        let path_len = path_bytes.len().min(63);
        buf[base + 0x20..base + 0x20 + path_len].copy_from_slice(&path_bytes[..path_len]);

        // data_offset (within RKAF)
        buf[base + 0x60..base + 0x64].copy_from_slice(&data_offset.to_le_bytes());

        // flash_offset (sector address on device)
        buf[base + 0x64..base + 0x68].copy_from_slice(&flash_offset.to_le_bytes());

        // padded_size and data_size (same for our purposes)
        let size = u32::try_from(partition_data[i].len()).map_err(|_| {
            Error::Build(format!(
                "Partition '{}' too large: {} bytes exceeds 4GB maximum",
                name,
                partition_data[i].len()
            ))
        })?;
        buf[base + 0x68..base + 0x6C].copy_from_slice(&size.to_le_bytes());
        buf[base + 0x6C..base + 0x70].copy_from_slice(&size.to_le_bytes());
    }

    // Write partition data
    let mut offset = data_start;
    for data in &partition_data {
        buf[offset..offset + data.len()].copy_from_slice(data);
        offset += data.len();
    }

    Ok(buf)
}

/// Build an RKFW container wrapping an RKAF image with a boot loader.
pub fn build_rkfw(
    rkaf_data: &[u8],
    boot_data: &[u8],
    chip_type: u32,
    version: u32,
    timestamp: Option<jiff::Zoned>,
) -> Result<Vec<u8>> {
    // Validate inputs
    if rkaf_data.len() < 4 || &rkaf_data[0..4] != b"RKAF" {
        return Err(Error::Build(
            "RKAF data does not have valid signature".to_string(),
        ));
    }

    let boot_offset = RKFW_HEADER_SIZE;
    let fw_offset = boot_offset + boot_data.len();
    let total_size = fw_offset + rkaf_data.len();

    let mut buf = vec![0u8; total_size];

    // Write RKFW header
    buf[0..4].copy_from_slice(b"RKFW");

    // header_size (0x04: u16 LE)
    #[allow(clippy::cast_possible_truncation)] // Safe: RKFW_HEADER_SIZE is const 102
    buf[0x04..0x06].copy_from_slice(&(RKFW_HEADER_SIZE as u16).to_le_bytes());

    // version (0x06: u32 LE)
    buf[0x06..0x0A].copy_from_slice(&version.to_le_bytes());

    // merge_ver (0x0A: u32 LE) - set to 1
    buf[0x0A..0x0E].copy_from_slice(&1u32.to_le_bytes());

    // date/time fields (0x0E..0x15) - use provided timestamp or current time
    let now = timestamp.unwrap_or_else(jiff::Zoned::now);
    buf[0x0E..0x10].copy_from_slice(&(now.year() as u16).to_le_bytes());
    buf[0x10] = now.month() as u8;
    buf[0x11] = now.day() as u8;
    buf[0x12] = now.hour() as u8;
    buf[0x13] = now.minute() as u8;
    buf[0x14] = now.second() as u8;

    // chip_type (0x15: u32 LE)
    buf[0x15..0x19].copy_from_slice(&chip_type.to_le_bytes());

    // boot_offset (0x19: u32 LE)
    #[allow(clippy::cast_possible_truncation)] // Safe: boot_offset is RKFW_HEADER_SIZE (102)
    buf[0x19..0x1D].copy_from_slice(&(boot_offset as u32).to_le_bytes());

    // boot_size (0x1D: u32 LE)
    let boot_size = u32::try_from(boot_data.len()).map_err(|_| {
        Error::Build(format!(
            "Boot loader too large: {} bytes exceeds 4GB maximum",
            boot_data.len()
        ))
    })?;
    buf[0x1D..0x21].copy_from_slice(&boot_size.to_le_bytes());

    // fw_offset (0x21: u32 LE)
    let fw_offset_u32 = u32::try_from(fw_offset).map_err(|_| {
        Error::Build(format!(
            "Firmware offset too large: {fw_offset} bytes exceeds 4GB maximum"
        ))
    })?;
    buf[0x21..0x25].copy_from_slice(&fw_offset_u32.to_le_bytes());

    // fw_size (0x25: u32 LE)
    let fw_size = u32::try_from(rkaf_data.len()).map_err(|_| {
        Error::Build(format!(
            "RKAF data too large: {} bytes exceeds 4GB maximum",
            rkaf_data.len()
        ))
    })?;
    buf[0x25..0x29].copy_from_slice(&fw_size.to_le_bytes());

    // reserved (0x29..0x66) - already zeroed

    // Write boot section
    buf[boot_offset..boot_offset + boot_data.len()].copy_from_slice(boot_data);

    // Write RKAF section
    buf[fw_offset..].copy_from_slice(rkaf_data);

    Ok(buf)
}

/// Build a complete firmware image from a package-file.
/// Returns RKFW if boot loader is present, otherwise just RKAF.
/// If `partition_offsets` is provided, uses those for flash offsets, otherwise uses defaults.
pub fn build_firmware_from_package(
    package_file: &Path,
    base_dir: &Path,
    model: &str,
    manufacturer: &str,
    chip_type: u32,
    partition_offsets: Option<&HashMap<&str, u32>>,
) -> Result<Vec<u8>> {
    let entries = parse_package_file(package_file)?;

    // Classify entries
    let mut boot_entry: Option<&PackageEntry> = None;
    let mut pkg_file_entry: Option<&PackageEntry> = None;
    let mut partition_entries = Vec::new();

    for entry in &entries {
        match entry.name.as_str() {
            "package-file" => pkg_file_entry = Some(entry),
            "bootloader" => boot_entry = Some(entry),
            _ => partition_entries.push(entry),
        }
    }

    // Build partition list with flash offsets
    let mut rkaf_entries = Vec::new();

    // Default offsets if no device profile provided (RV1106 SPI-NAND layout)
    let default_offsets = HashMap::from([
        ("env", 0x0000_0000),
        ("idblock", 0x0000_0200),
        ("uboot", 0x0000_0400),
        ("vnvm", 0x0000_0800),
        ("boot", 0x0000_0A00),
        ("oem", 0x0000_2A00),
        ("userdata", 0x0001_1A00),
        ("rootfs", 0x0001_6A00),
    ]);

    let offsets = partition_offsets.unwrap_or(&default_offsets);

    // Partition entries get their flash offset from the device profile
    for entry in &partition_entries {
        let flash_offset = offsets
            .get(entry.name.as_str())
            .copied()
            .unwrap_or(0xFFFF_FFFF);
        rkaf_entries.push((entry.name.clone(), entry.path.clone(), flash_offset));
    }

    // package-file and bootloader are included in the RKAF with skip marker
    if let Some(pkg) = pkg_file_entry {
        rkaf_entries.push((pkg.name.clone(), pkg.path.clone(), 0xFFFF_FFFF));
    }
    if let Some(boot) = &boot_entry {
        rkaf_entries.push((boot.name.clone(), boot.path.clone(), 0xFFFF_FFFF));
    }

    // Build RKAF
    let rkaf_data = build_rkaf(model, manufacturer, &rkaf_entries, base_dir)?;

    // If boot loader present, wrap in RKFW
    if let Some(boot) = boot_entry {
        let boot_path = base_dir.join(&boot.path);
        let boot_data = fs::read(&boot_path)
            .map_err(|e| Error::Build(format!("Failed to read boot loader: {e}")))?;

        build_rkfw(&rkaf_data, &boot_data, chip_type, 1, None)
    } else {
        Ok(rkaf_data)
    }
}

/// Write data to a file.
pub fn write_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(data)?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn progress_bar_with_total() {
        let bar = render_progress("Kernel", 15, Some(30));
        assert_eq!(bar, "  Kernel: [###############...............] 50%");
    }

    #[test]
    fn progress_bar_without_total() {
        let bar = render_progress("Kernel", 234, None);
        assert_eq!(bar, "  Kernel: 234 steps");
    }

    #[test]
    fn progress_bar_clamped_over_total() {
        let bar = render_progress("X", 100, Some(50));
        assert!(bar.contains("100%"));
        assert!(bar.contains("[##############################]"));
    }

    #[test]
    fn format_duration_seconds() {
        assert_eq!(format_duration(std::time::Duration::from_secs(42)), "42s");
    }

    #[test]
    fn format_duration_minutes() {
        assert_eq!(
            format_duration(std::time::Duration::from_secs(272)),
            "4m 32s"
        );
    }

    #[test]
    fn parse_package_file_basic() {
        let tmp = TempDir::new().expect("create temp dir");
        let pkg_path = tmp.path().join("package-file");
        let mut f = fs::File::create(&pkg_path).expect("create package file");
        writeln!(f, "bootloader\tdownload.bin").expect("write line");
        writeln!(f, "parameter\tenv.img").expect("write line");
        writeln!(f, "boot\tboot.img").expect("write line");
        drop(f);

        let entries = parse_package_file(&pkg_path).expect("parse package file");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name, "bootloader");
        assert_eq!(entries[1].name, "parameter");
        assert_eq!(entries[2].name, "boot");
    }

    #[test]
    fn build_rkaf_single_entry() {
        let tmp = TempDir::new().expect("create temp dir");
        let img_path = tmp.path().join("test.img");
        fs::write(&img_path, b"test data").expect("write test file");

        let entries = vec![("boot".to_string(), PathBuf::from("test.img"), 0x1000u32)];

        let rkaf = build_rkaf("TestModel", "TestMfr", &entries, tmp.path()).expect("build RKAF");

        // Verify structure
        assert_eq!(&rkaf[0..4], b"RKAF");

        // Verify model at 0x08
        assert_eq!(&rkaf[0x08..0x08 + 9], b"TestModel");

        // Verify manufacturer at 0x48
        assert_eq!(&rkaf[0x48..0x48 + 7], b"TestMfr");

        // Verify entry count at 0x88
        let entry_count = u32::from_le_bytes([rkaf[0x88], rkaf[0x89], rkaf[0x8A], rkaf[0x8B]]);
        assert_eq!(entry_count, 1);

        // Verify entry name at RKAF_HEADER_SIZE
        assert_eq!(&rkaf[RKAF_HEADER_SIZE..RKAF_HEADER_SIZE + 4], b"boot");

        // Verify flash_offset at RKAF_HEADER_SIZE + 0x64
        let flash_off = u32::from_le_bytes([
            rkaf[RKAF_HEADER_SIZE + 0x64],
            rkaf[RKAF_HEADER_SIZE + 0x65],
            rkaf[RKAF_HEADER_SIZE + 0x66],
            rkaf[RKAF_HEADER_SIZE + 0x67],
        ]);
        assert_eq!(flash_off, 0x1000);

        // Verify data is present
        let data_offset = RKAF_HEADER_SIZE + RKAF_ENTRY_SIZE;
        assert_eq!(&rkaf[data_offset..data_offset + 9], b"test data");
    }

    #[test]
    fn build_rkfw_wrapping() {
        let rkaf = {
            let tmp = TempDir::new().expect("unwrap");
            let img = tmp.path().join("test.img");
            fs::write(&img, b"data").expect("unwrap");
            build_rkaf("M", "F", &[("p".into(), "test.img".into(), 0)], tmp.path()).expect("unwrap")
        };

        let boot_data = b"FAKE_BOOT_LOADER";
        let rkfw = build_rkfw(&rkaf, boot_data, 0x36, 1, None).expect("required for test");

        // Verify RKFW header
        assert_eq!(&rkfw[0..4], b"RKFW");

        // Verify chip_type at 0x15
        let chip = u32::from_le_bytes([rkfw[0x15], rkfw[0x16], rkfw[0x17], rkfw[0x18]]);
        assert_eq!(chip, 0x36);

        // Verify boot section starts at RKFW_HEADER_SIZE
        assert_eq!(
            &rkfw[RKFW_HEADER_SIZE..RKFW_HEADER_SIZE + boot_data.len()],
            boot_data
        );

        // Verify RKAF section follows boot
        let fw_offset = RKFW_HEADER_SIZE + boot_data.len();
        assert_eq!(&rkfw[fw_offset..fw_offset + 4], b"RKAF");
    }
}
