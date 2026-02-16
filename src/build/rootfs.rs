// UBI/UBIFS rootfs image building

use crate::error::{Error, Result};

use crate::devices::DeviceProfile;
use crate::reporter::Reporter;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const NAND_PAGE_SIZE: u32 = 2048;
const NAND_ERASE_BLOCK_SIZE: u32 = 131_072; // 128 KB
const NAND_LEB_SIZE: u32 = NAND_ERASE_BLOCK_SIZE - 2 * NAND_PAGE_SIZE; // 126_976

/// Compute max LEB count for rootfs from the device's partition layout and flash size.
///
/// Rootfs is always the last partition. Available space =
/// `flash_size - rootfs_offset - 1 MB BBT reserve`, divided by LEB size.
const fn get_rootfs_max_leb_count(profile: &DeviceProfile) -> u32 {
    // Only SPI-NAND devices have a fixed flash size
    let flash_bytes = match profile.flash_mb {
        Some(mb) => mb * 1024 * 1024,
        None => return 0, // SD Card — no fixed rootfs size
    };

    // Find rootfs partition offset (last partition)
    let partitions = profile.partitions;
    let rootfs_bytes_offset = if partitions.is_empty() {
        0
    } else {
        // sector_offset is in 512-byte sectors
        partitions[partitions.len() - 1].sector_offset * 512
    };

    // Reserve 1 MB at end of flash for bad block table
    let reserve = 1024 * 1024;

    let available = flash_bytes - rootfs_bytes_offset - reserve;
    available / NAND_LEB_SIZE
}

/// Check if native mkfs.ubifs is available
fn has_native_ubifs_tools() -> bool {
    Command::new("mkfs.ubifs").arg("--version").status().is_ok()
}

/// Build UBIFS image from directory
pub fn build_ubifs(source_dir: &Path, output_path: &Path, max_leb_count: u32) -> Result<()> {
    let output = Command::new("mkfs.ubifs")
        .arg("-x")
        .arg("lzo") // LZO compression
        .arg("-e")
        .arg(format!("{NAND_LEB_SIZE}")) // LEB size
        .arg("-m")
        .arg(format!("{NAND_PAGE_SIZE}")) // Min I/O (page size)
        .arg("-c")
        .arg(format!("{max_leb_count}")) // Max LEB count
        .arg("-d")
        .arg(source_dir) // Source directory
        .arg("-F") // Space fixup
        .arg("-v") // Verbose
        .arg("-o")
        .arg(output_path) // Output file
        .output()
        .map_err(|e| {
            Error::Build(format!(
                "Failed to execute mkfs.ubifs: {e}\nMake sure mtd-utils is installed"
            ))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Build(format!("mkfs.ubifs failed: {stderr}")));
    }

    Ok(())
}

/// Build UBI image wrapping UBIFS
pub fn build_ubi(ubifs_path: &Path, output_path: &Path, vol_name: &str) -> Result<()> {
    // Create ubinize config in a unique temp directory (avoids races between
    // concurrent builds that would clobber a fixed-name temp file).
    let temp_dir = TempDir::new()
        .map_err(|e| Error::Build(format!("Failed to create temp directory: {e}")))?;
    let ubinize_cfg = temp_dir.path().join("ubinize.cfg");

    let config = format!(
        "[ubifs]\n\
         mode=ubi\n\
         vol_id=0\n\
         vol_type=dynamic\n\
         vol_name={}\n\
         vol_alignment=1\n\
         vol_flags=autoresize\n\
         image={}\n",
        vol_name,
        ubifs_path.display()
    );

    fs::write(&ubinize_cfg, config)
        .map_err(|e| Error::Build(format!("Failed to write ubinize config: {e}")))?;

    // Call ubinize
    let output = Command::new("ubinize")
        .arg("-o")
        .arg(output_path)
        .arg("-m")
        .arg(format!("{NAND_PAGE_SIZE}"))
        .arg("-p")
        .arg(format!("{NAND_ERASE_BLOCK_SIZE}"))
        .arg("-v")
        .arg(&ubinize_cfg)
        .output()
        .map_err(|e| {
            Error::Build(format!(
                "Failed to execute ubinize: {e}\nMake sure mtd-utils is installed"
            ))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Build(format!("ubinize failed: {stderr}")));
    }

    // temp_dir auto-cleans on drop

    Ok(())
}

/// Extract tarball to temporary directory
pub fn extract_tarball(tarball: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| Error::Build(format!("Failed to create extraction directory: {e}")))?;

    let output = Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(dest_dir)
        .output()
        .map_err(|e| Error::Build(format!("Failed to execute tar: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Build(format!("tar extraction failed: {stderr}")));
    }

    // Ensure virtual FS mount points exist (kernel needs these to mount
    // devtmpfs, procfs, sysfs, etc. — older tarballs may exclude them entirely)
    for dir in ["dev", "proc", "sys", "run"] {
        let _ = fs::create_dir_all(dest_dir.join(dir));
    }

    Ok(())
}

/// Build UBI rootfs image inside a Docker container.
/// Used when native mtd-utils aren't available (e.g. macOS).
fn build_rootfs_img_docker(
    source: &Path,
    output_path: &Path,
    profile: &DeviceProfile,
) -> Result<()> {
    let max_leb = get_rootfs_max_leb_count(profile);

    // Resolve to absolute paths for Docker volume mounts.
    // Mount the *directory* containing the tarball rather than the file itself —
    // bind-mounting a single file fails on macOS/Colima (Docker creates a
    // directory at the mount point instead of a file).
    let source_abs = source
        .canonicalize()
        .map_err(|e| Error::Build(format!("Failed to resolve source path: {e}")))?;
    let source_dir = source_abs
        .parent()
        .ok_or_else(|| Error::Build("Source path has no parent directory".to_string()))?;
    let source_name = source_abs
        .file_name()
        .ok_or_else(|| Error::Build("Source path has no filename".to_string()))?
        .to_string_lossy();

    let output_dir = output_path
        .parent()
        .ok_or_else(|| Error::Build("Output path has no parent directory".to_string()))?;
    fs::create_dir_all(output_dir)
        .map_err(|e| Error::Build(format!("Failed to create output directory: {e}")))?;
    let output_dir_abs = output_dir
        .canonicalize()
        .map_err(|e| Error::Build(format!("Failed to resolve output directory: {e}")))?;
    let output_name = output_path
        .file_name()
        .ok_or_else(|| Error::Build("Output path has no filename".to_string()))?
        .to_string_lossy();

    let script = format!(
        "set -e && \
         apt-get update -qq >/dev/null && \
         apt-get install -y -qq mtd-utils >/dev/null 2>&1 && \
         mkdir -p /work/rootfs && \
         tar xzf /input/{source_name} -C /work/rootfs && \
         mkdir -p /work/rootfs/dev /work/rootfs/proc /work/rootfs/sys /work/rootfs/run && \
         mkfs.ubifs -x lzo \
           -e {NAND_LEB_SIZE} -m {NAND_PAGE_SIZE} -c {max_leb} \
           -d /work/rootfs -F -o /work/rootfs.ubifs && \
         printf '[ubifs]\\nmode=ubi\\nvol_id=0\\nvol_type=dynamic\\n\
vol_name=rootfs\\nvol_alignment=1\\nvol_flags=autoresize\\n\
image=/work/rootfs.ubifs\\n' > /work/ubinize.cfg && \
         ubinize -o /output/{output_name} \
           -m {NAND_PAGE_SIZE} -p {NAND_ERASE_BLOCK_SIZE} \
           /work/ubinize.cfg"
    );

    let output = Command::new("docker")
        .arg("run")
        .arg("--rm")
        .arg("-v")
        .arg(format!("{}:/input:ro", source_dir.display()))
        .arg("-v")
        .arg(format!("{}:/output", output_dir_abs.display()))
        .arg("ubuntu:22.04")
        .arg("sh")
        .arg("-c")
        .arg(&script)
        .output()
        .map_err(|e| Error::Build(format!("Failed to run Docker for UBI build: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Build(format!("Docker UBI build failed: {stderr}")));
    }

    Ok(())
}

/// Build complete rootfs.img from tarball or directory.
/// Uses native mtd-utils if available, otherwise falls back to Docker.
pub fn build_rootfs_img(
    source: &Path,
    output_path: &Path,
    profile: &DeviceProfile,
    reporter: &Reporter,
) -> Result<()> {
    if has_native_ubifs_tools() {
        // Native path: extract, mkfs.ubifs, ubinize
        let temp_dir = TempDir::new()
            .map_err(|e| Error::Build(format!("Failed to create temp directory: {e}")))?;
        let extract_dir = temp_dir.path().join("rootfs");
        let ubifs_path = temp_dir.path().join("rootfs.ubifs");

        let source_dir = if source.extension().and_then(|s| s.to_str()) == Some("gz")
            || source.extension().and_then(|s| s.to_str()) == Some("tar")
        {
            reporter.status("Extracting tarball...");
            extract_tarball(source, &extract_dir)?;
            extract_dir
        } else if source.is_dir() {
            source.to_path_buf()
        } else {
            return Err(Error::Build(format!(
                "Source must be a directory or .tar.gz file: {}",
                source.display()
            )));
        };

        reporter.status("Building UBIFS image...");
        let max_leb = get_rootfs_max_leb_count(profile);
        build_ubifs(&source_dir, &ubifs_path, max_leb)?;

        reporter.status("Building UBI container...");
        build_ubi(&ubifs_path, output_path, "rootfs")?;
    } else {
        // Docker fallback
        reporter.status("mkfs.ubifs not found, using Docker for UBI build...");
        build_rootfs_img_docker(source, output_path, profile)?;
    }

    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::devices;

    #[test]
    fn rootfs_max_leb_rv1106() {
        let dev = devices::get_device("pico-pro-max").expect("unwrap");
        // 256MB - rootfs offset (0x16800 sectors * 512) - 1MB reserve, / LEB size
        assert_eq!(get_rootfs_max_leb_count(dev), 1734);
    }

    #[test]
    fn rootfs_max_leb_rv1103() {
        let dev = devices::get_device("pico-mini").expect("unwrap");
        // 128MB - rootfs offset (0x14800 sectors * 512) - 1MB reserve, / LEB size
        assert_eq!(get_rootfs_max_leb_count(dev), 710);
    }

    #[test]
    fn nand_constants() {
        assert_eq!(NAND_PAGE_SIZE, 2048);
        assert_eq!(NAND_ERASE_BLOCK_SIZE, 131_072);
        assert_eq!(NAND_LEB_SIZE, 126_976);
    }
}
