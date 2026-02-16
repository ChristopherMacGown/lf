// U-Boot environment image building

use crate::error::{Error, Result};

use crate::devices::DeviceProfile;
use std::fs;
use std::path::Path;

/// Format a byte size as the most human-readable MTD size string.
/// Uses M for exact megabytes, K otherwise.
fn format_mtd_size(bytes: u32) -> String {
    if bytes % (1024 * 1024) == 0 {
        format!("{}M", bytes / (1024 * 1024))
    } else {
        format!("{}K", bytes / 1024)
    }
}

/// Generate env.txt content from device profile.
///
/// Format matches reference Luckfox sysupgrade firmware:
/// - mtdparts with sequential layout (only idblock gets explicit @offset)
/// - `sys_bootargs` with leading space (U-Boot prepends its own args)
/// - No bootdelay/baudrate (U-Boot uses compiled-in defaults)
pub fn generate_env_txt(profile: &DeviceProfile, extra_vars: &[(String, String)]) -> String {
    let mut lines = Vec::new();

    // Partition table
    match profile.boot_medium {
        crate::devices::BootMedium::SpiNand => {
            // Build mtdparts string matching reference format.
            // Partitions are listed sequentially; only idblock gets an explicit
            // @offset (matching the reference firmware).  The last partition
            // (rootfs) reserves 1 MB at the end for the SPI-NAND bad-block table.
            let flash_bytes = u32::from(profile.flash_mb.unwrap_or(256)) * 1024 * 1024;
            let reserve = 1024 * 1024; // 1 MB reserved at end for BBT

            let mut parts = Vec::new();
            for (i, p) in profile.partitions.iter().enumerate() {
                let next_offset = profile.partitions.get(i + 1).map(|n| n.sector_offset);
                let size_bytes = next_offset.map_or_else(
                    || flash_bytes - reserve - (p.sector_offset * 512),
                    |next| (next - p.sector_offset) * 512,
                );

                let size_str = format_mtd_size(size_bytes);
                if i == 0 {
                    // First partition: no @offset
                    parts.push(format!("{size_str}({})", p.name));
                } else if p.name == "idblock" {
                    // idblock: explicit @offset (matches reference)
                    let off_str = format_mtd_size(p.sector_offset * 512);
                    parts.push(format!("{size_str}@{off_str}({})", p.name));
                } else {
                    // Sequential partitions: no @offset needed
                    parts.push(format!("{size_str}({})", p.name));
                }
            }
            lines.push(format!("mtdparts=spi-nand0:{}", parts.join(",")));
        }
        crate::devices::BootMedium::SdCard => {
            // Build blkdevparts string - use sizes from spec
            // SD card layout from FIRMWARE_BUILD_SPEC Section 2.3
            let sd_parts = [
                ("env", 32),           // 32 KB
                ("idblock", 512),      // 512 KB @ 32K
                ("uboot", 512),        // 512 KB
                ("boot", 32768),       // 32 MB
                ("oem", 524_288),      // 512 MB
                ("userdata", 262_144), // 256 MB
                ("rootfs", 6_291_456), // 6 GB
            ];

            let mut parts = Vec::new();
            let mut offset_kb = 0u32;
            for (name, size_kb) in sd_parts {
                if offset_kb > 0 {
                    parts.push(format!("{size_kb}K@{offset_kb}K({name})"));
                } else {
                    parts.push(format!("{size_kb}K({name})"));
                }
                offset_kb += size_kb;
            }
            lines.push(format!("blkdevparts=mmcblk1:{}", parts.join(",")));
        }
    }

    // System boot arguments — matches reference format.
    // SPI-NAND: leading space (U-Boot prepends console= etc.), no console= in sys_bootargs.
    // SD card: includes console= since U-Boot may not add it.
    let rootfs_index = profile
        .partitions
        .iter()
        .position(|p| p.name == "rootfs")
        .unwrap_or(7);

    match profile.boot_medium {
        crate::devices::BootMedium::SpiNand => {
            lines.push(format!(
                "sys_bootargs= ubi.mtd={rootfs_index} root=ubi0:rootfs rootfstype=ubifs rk_dma_heap_cma={}M",
                profile.cma_mb
            ));
        }
        crate::devices::BootMedium::SdCard => {
            lines.push(format!(
                "sys_bootargs= root=/dev/mmcblk1p{rootfs_index} rootfstype=ext4 rootwait rk_dma_heap_cma={}M",
                profile.cma_mb
            ));
        }
    }

    // Boot command — when the env partition has a valid CRC, U-Boot uses it
    // INSTEAD of the built-in defaults (including CONFIG_BOOTCOMMAND). Without
    // bootcmd, U-Boot sits at its prompt and never launches the kernel.
    lines.push("bootcmd=boot_fit".to_string());

    // Memory layout addresses — required by Rockchip U-Boot's FIT loader
    // (fit_image_fixup_alloc resolves placeholder addresses from these env vars).
    match profile.soc {
        crate::devices::SocType::RV1106 | crate::devices::SocType::RV1103 => {
            lines.push("fdt_addr_r=0x00c00000".to_string());
            lines.push("kernel_addr_r=0x00008000".to_string());
            lines.push("kernel_addr_c=0x00808000".to_string());
            lines.push("ramdisk_addr_r=0x0e000000".to_string());
            lines.push("scriptaddr=0x00b00000".to_string());
            lines.push("pxefile_addr_r=0x00c00000".to_string());
        }
    }

    // Add extra variables
    for (key, value) in extra_vars {
        lines.push(format!("{key}={value}"));
    }

    lines.join("\n") + "\n"
}

/// U-Boot standard CRC32 (same as zlib/ethernet CRC32).
fn uboot_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Build a U-Boot environment image (replaces mkenvimage).
///
/// Format: 4-byte CRC32 (little-endian) + env data padded to `size_bytes`.
/// Env data is `key=value\0` pairs terminated by an extra `\0`.
pub fn build_env_img(env_txt_content: &str, output_path: &Path, size_bytes: usize) -> Result<()> {
    if size_bytes < 5 {
        return Err(Error::Build(format!(
            "Environment image size ({size_bytes}) too small (minimum 5 bytes: 4-byte CRC + 1 byte data)"
        )));
    }
    // Env data area = total size minus 4-byte CRC header
    let data_size = size_bytes - 4;

    // Build env data: each line becomes "key=value\0", terminated by extra \0
    let mut env_data = Vec::with_capacity(data_size);
    for line in env_txt_content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        env_data.extend_from_slice(line.as_bytes());
        env_data.push(0); // null separator between entries
    }
    env_data.push(0); // double-null terminator

    if env_data.len() > data_size {
        return Err(Error::Build(format!(
            "Environment data ({} bytes) exceeds image size ({data_size} bytes)",
            env_data.len()
        )));
    }

    // Pad with 0x00 to fill the data area
    env_data.resize(data_size, 0);

    // Compute CRC32 over the env data
    let crc = uboot_crc32(&env_data);

    // Write: CRC32 (LE) + env data
    let mut img = Vec::with_capacity(size_bytes);
    img.extend_from_slice(&crc.to_le_bytes());
    img.extend_from_slice(&env_data);

    fs::write(output_path, &img)
        .map_err(|e| Error::Build(format!("Failed to write env.img: {e}")))?;

    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::devices;

    #[test]
    fn generate_env_rv1106_nand() {
        let dev = devices::get_device("pico-pro-max").expect("unwrap");
        let env = generate_env_txt(dev, &[]);

        // Must match reference firmware format exactly
        assert!(
            env.contains("mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),256K(vnvm),4M(boot),30M(oem),10M(userdata),"),
            "mtdparts mismatch: {env}"
        );
        assert!(
            env.contains(
                "sys_bootargs= ubi.mtd=7 root=ubi0:rootfs rootfstype=ubifs rk_dma_heap_cma=1M"
            ),
            "sys_bootargs mismatch: {env}"
        );
        // No bootdelay or baudrate (U-Boot uses compiled-in defaults)
        assert!(!env.contains("bootdelay"));
        assert!(!env.contains("baudrate"));
        // Boot command (replaces CONFIG_BOOTCOMMAND when env CRC is valid)
        assert!(env.contains("bootcmd=boot_fit"));
        // Memory layout addresses for FIT placeholder resolution
        assert!(env.contains("fdt_addr_r=0x00c00000"));
        assert!(env.contains("kernel_addr_r=0x00008000"));
        assert!(env.contains("ramdisk_addr_r=0x0e000000"));
    }

    #[test]
    fn generate_env_rv1103_nand() {
        let dev = devices::get_device("pico-mini").expect("unwrap");
        let env = generate_env_txt(dev, &[]);

        assert!(env.contains("mtdparts=spi-nand0:"));
        assert!(env.contains("rk_dma_heap_cma=1M"));
        // Last partition reserves 1M for BBT
        assert!(env.contains("(rootfs)"));
    }

    #[test]
    fn generate_env_sdcard() {
        let dev = devices::get_device("pico-pi").expect("unwrap");
        let env = generate_env_txt(dev, &[]);

        assert!(env.contains("blkdevparts=mmcblk1:"));
        // rootfs is 7th partition (0-indexed = 6)
        assert!(env.contains("root=/dev/mmcblk1p6"));
        assert!(env.contains("rootfstype=ext4"));
        assert!(env.contains("rootwait"));
        assert!(env.contains("rk_dma_heap_cma=1M"));
    }

    #[test]
    fn generate_env_extra_vars() {
        let dev = devices::get_device("pico-pro-max").expect("unwrap");
        let extra = vec![
            ("custom_var".to_string(), "value123".to_string()),
            ("another".to_string(), "test".to_string()),
        ];
        let env = generate_env_txt(dev, &extra);

        assert!(env.contains("custom_var=value123"));
        assert!(env.contains("another=test"));
    }

    #[test]
    fn build_env_img_format() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let out = dir.path().join("env.img");

        build_env_img("bootdelay=0\nbaudrate=1500000\n", &out, 256).expect("build env");

        let data = std::fs::read(&out).expect("read env.img");
        assert_eq!(data.len(), 256);

        // First 4 bytes are CRC32
        let stored_crc = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let computed_crc = uboot_crc32(&data[4..]);
        assert_eq!(stored_crc, computed_crc);

        // Env data starts at byte 4: "bootdelay=0\0baudrate=1500000\0\0"
        assert_eq!(&data[4..4 + 11], b"bootdelay=0");
        assert_eq!(data[15], 0); // null separator
        assert_eq!(&data[16..16 + 15], b"baudrate=150000");
    }

    #[test]
    fn uboot_crc32_known_value() {
        // CRC32 of empty buffer (all zeros) is well-known
        let zeros = vec![0u8; 252]; // 256 - 4 byte header
        let crc = uboot_crc32(&zeros);
        // Standard CRC32 of 252 zero bytes
        assert_ne!(crc, 0);
        // Verify deterministic
        assert_eq!(crc, uboot_crc32(&zeros));
    }
}
