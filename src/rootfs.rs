// UBI/UBIFS rootfs image building

use crate::error::{Error, Result};

use crate::devices::DeviceProfile;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const NAND_PAGE_SIZE: u32 = 2048;
const NAND_ERASE_BLOCK_SIZE: u32 = 131_072; // 128 KB
const NAND_LEB_SIZE: u32 = NAND_ERASE_BLOCK_SIZE - 2 * NAND_PAGE_SIZE; // 126_976

/// Get max LEB count for rootfs partition based on device
const fn get_rootfs_max_leb_count(profile: &DeviceProfile) -> u32 {
    // From FIRMWARE_BUILD_SPEC Section 5.1
    match profile.soc {
        crate::devices::SocType::RV1106 => 1730, // ~209.5 MB
        crate::devices::SocType::RV1103 => 698,  // ~84.5 MB
    }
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
    // Create ubinize config
    let temp_dir = std::env::temp_dir();
    let ubinize_cfg = temp_dir.join("lf_ubinize.cfg");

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

    // Clean up temp file
    let _ = fs::remove_file(ubinize_cfg);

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

    Ok(())
}

/// Build complete rootfs.img from tarball or directory
pub fn build_rootfs_img(source: &Path, output_path: &Path, profile: &DeviceProfile) -> Result<()> {
    // Check platform
    #[cfg(target_os = "macos")]
    {
        eprintln!("WARNING: UBI/UBIFS tools (mtd-utils) are not available on macOS.");
        eprintln!("Options:");
        eprintln!("  1. Use Docker: docker run -it -v $PWD:/work ubuntu:22.04");
        eprintln!("     Then: apt-get update && apt-get install -y mtd-utils");
        eprintln!("  2. Use a Linux VM or build server");
        eprintln!("  3. For SD Card devices, create ext4 images instead (see BUILD_GUIDE.md)");
        eprintln!();
    }
    // Create temp directory (cleaned up automatically via RAII)
    let temp_dir = TempDir::new()
        .map_err(|e| Error::Build(format!("Failed to create temp directory: {e}")))?;
    let extract_dir = temp_dir.path().join("rootfs");
    let ubifs_path = temp_dir.path().join("rootfs.ubifs");

    // Extract or use source directory
    let source_dir = if source.extension().and_then(|s| s.to_str()) == Some("gz")
        || source.extension().and_then(|s| s.to_str()) == Some("tar")
    {
        println!("Extracting tarball...");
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

    println!("Building UBIFS image...");
    let max_leb = get_rootfs_max_leb_count(profile);
    build_ubifs(&source_dir, &ubifs_path, max_leb)?;

    println!("Building UBI container...");
    build_ubi(&ubifs_path, output_path, "rootfs")?;

    // Temp directory cleaned up automatically when TempDir is dropped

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
        assert_eq!(get_rootfs_max_leb_count(dev), 1730);
    }

    #[test]
    fn rootfs_max_leb_rv1103() {
        let dev = devices::get_device("pico-mini").expect("unwrap");
        assert_eq!(get_rootfs_max_leb_count(dev), 698);
    }

    #[test]
    fn nand_constants() {
        assert_eq!(NAND_PAGE_SIZE, 2048);
        assert_eq!(NAND_ERASE_BLOCK_SIZE, 131_072);
        assert_eq!(NAND_LEB_SIZE, 126_976);
    }
}
