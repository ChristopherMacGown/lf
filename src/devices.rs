// Device profiles for Luckfox Pico variants

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocType {
    RV1103,
    RV1106,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootMedium {
    SpiNand,
    SdCard,
}

#[derive(Debug, Clone)]
pub struct PartitionLayout {
    pub name: &'static str,
    pub sector_offset: u32, // 512-byte sectors
}

#[derive(Debug, Clone)]
pub struct DeviceProfile {
    pub name: &'static str,
    pub soc: SocType,
    pub boot_medium: BootMedium,
    pub ram_mb: u32,
    pub flash_mb: Option<u32>, // None for SD Card (variable)
    pub dts: &'static str,
    pub partitions: &'static [PartitionLayout],
    pub cma_mb: u32, // rk_dma_heap_cma bootarg (reference firmware uses 1M for all)

    // U-Boot build config
    pub uboot_defconfig: &'static str,
    pub uboot_medium_fragment: &'static str, // "rk-sfc.config" or "rk-emmc.config"

    // Blob references (relative to rkbin base) — used by loader building
    pub ddr_blob: &'static str,
    pub usbplug_blob: &'static str,
    pub spl_blob: &'static str,
    pub hpmcu_blob: Option<&'static str>,
}

// RV1106 SPI-NAND partition layout (256 MB flash)
// Matches the reference Luckfox sysupgrade firmware layout.
// 256K(env),256K@256K(idblock),512K(uboot),4M(boot),30M(oem),10M(userdata),~210M(rootfs)
//
// Vendor storage (/dev/vendor_storage) does NOT need a dedicated partition — the
// CONFIG_ROCKCHIP_MTD_VENDOR_STORAGE kernel driver uses reserved blocks at the
// end of SPI-NAND, independent of the MTD partition layout.
const RV1106_NAND_PARTITIONS: &[PartitionLayout] = &[
    PartitionLayout {
        name: "env",
        sector_offset: 0x0000_0000,
    },
    PartitionLayout {
        name: "idblock",
        sector_offset: 0x0000_0200, // 256K
    },
    PartitionLayout {
        name: "uboot",
        sector_offset: 0x0000_0400, // 512K
    },
    PartitionLayout {
        name: "boot",
        sector_offset: 0x0000_0800, // 1024K
    },
    PartitionLayout {
        name: "oem",
        sector_offset: 0x0000_2800, // 5120K
    },
    PartitionLayout {
        name: "userdata",
        sector_offset: 0x0001_1800, // 35840K
    },
    PartitionLayout {
        name: "rootfs",
        sector_offset: 0x0001_6800, // 46080K
    },
];

// RV1103 SPI-NAND partition layout (128 MB flash)
// Same structure as RV1106 but smaller rootfs (128 MB total flash)
const RV1103_NAND_PARTITIONS: &[PartitionLayout] = &[
    PartitionLayout {
        name: "env",
        sector_offset: 0x0000_0000,
    },
    PartitionLayout {
        name: "idblock",
        sector_offset: 0x0000_0200, // 256K
    },
    PartitionLayout {
        name: "uboot",
        sector_offset: 0x0000_0400, // 512K
    },
    PartitionLayout {
        name: "boot",
        sector_offset: 0x0000_0800, // 1024K
    },
    PartitionLayout {
        name: "oem",
        sector_offset: 0x0000_2800, // 5120K
    },
    PartitionLayout {
        name: "userdata",
        sector_offset: 0x0001_1800, // 35840K
    },
    PartitionLayout {
        name: "rootfs",
        sector_offset: 0x0001_4800, // 42240K
    },
];

// SD Card partition layout (common for both SoCs)
const SDCARD_PARTITIONS: &[PartitionLayout] = &[
    PartitionLayout {
        name: "env",
        sector_offset: 0x0000_0000,
    },
    PartitionLayout {
        name: "idblock",
        sector_offset: 0x0000_0040,
    },
    PartitionLayout {
        name: "uboot",
        sector_offset: 0x0000_0440,
    },
    PartitionLayout {
        name: "boot",
        sector_offset: 0x0000_0840,
    },
    PartitionLayout {
        name: "oem",
        sector_offset: 0x0001_0840,
    },
    PartitionLayout {
        name: "userdata",
        sector_offset: 0x0011_0840,
    },
    PartitionLayout {
        name: "rootfs",
        sector_offset: 0x0019_0840,
    },
];

/// Define an RV1103-based device. All RV1103 devices share SoC family constants.
macro_rules! rv1103_device {
    ($name:expr, $dts:expr, $medium:expr, $parts:expr, $flash:expr, $hpmcu:expr, $medium_frag:expr) => {
        DeviceProfile {
            name: $name,
            soc: SocType::RV1103,
            boot_medium: $medium,
            ram_mb: 64,
            flash_mb: $flash,
            dts: $dts,
            partitions: $parts,
            cma_mb: 1,
            uboot_defconfig: "rv1103b_defconfig",
            uboot_medium_fragment: $medium_frag,
            ddr_blob: "bin/rv11/rv1103b_ddr_924MHz_v1.05.bin",
            usbplug_blob: "bin/rv11/rv1103b_usbplug_v1.00.bin",
            spl_blob: "bin/rv11/rv1103b_spl_v1.00.bin",
            hpmcu_blob: $hpmcu,
        }
    };
}

/// Define an RV1106-based device. All RV1106 devices share SoC family constants.
macro_rules! rv1106_device {
    ($name:expr, $dts:expr, $medium:expr, $parts:expr, $flash:expr, $hpmcu:expr, $medium_frag:expr) => {
        DeviceProfile {
            name: $name,
            soc: SocType::RV1106,
            boot_medium: $medium,
            ram_mb: 256,
            flash_mb: $flash,
            dts: $dts,
            partitions: $parts,
            cma_mb: 1,
            uboot_defconfig: "rv1106_defconfig",
            uboot_medium_fragment: $medium_frag,
            ddr_blob: "bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin",
            usbplug_blob: "bin/rv11/rv1106_usbplug_v1.09.bin",
            spl_blob: "bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin",
            hpmcu_blob: $hpmcu,
        }
    };
}

pub const DEVICES: &[DeviceProfile] = &[
    // ── RV1103 devices ──
    rv1103_device!(
        "pico",
        "rv1103g-luckfox-pico.dts",
        BootMedium::SdCard,
        SDCARD_PARTITIONS,
        None,
        None,
        "rk-emmc.config"
    ),
    rv1103_device!(
        "pico-mini",
        "rv1103g-luckfox-pico-mini.dts",
        BootMedium::SpiNand,
        RV1103_NAND_PARTITIONS,
        Some(128),
        Some("bin/rv11/rv1103b_hpmcu_tb_v1.00.bin"),
        "rk-sfc.config"
    ),
    rv1103_device!(
        "pico-mini-b",
        "rv1103g-luckfox-pico-mini.dts",
        BootMedium::SpiNand,
        RV1103_NAND_PARTITIONS,
        Some(128),
        Some("bin/rv11/rv1103b_hpmcu_tb_v1.00.bin"),
        "rk-sfc.config"
    ),
    rv1103_device!(
        "pico-plus",
        "rv1103g-luckfox-pico-plus.dts",
        BootMedium::SpiNand,
        RV1103_NAND_PARTITIONS,
        Some(128),
        Some("bin/rv11/rv1103b_hpmcu_tb_v1.00.bin"),
        "rk-sfc.config"
    ),
    rv1103_device!(
        "pico-webbee",
        "rv1103g-luckfox-pico-webbee.dts",
        BootMedium::SpiNand,
        RV1103_NAND_PARTITIONS,
        Some(128),
        None,
        "rk-sfc.config"
    ),
    // ── RV1106 devices ──
    rv1106_device!(
        "pico-zero",
        "rv1106g-luckfox-pico-zero.dts",
        BootMedium::SdCard,
        SDCARD_PARTITIONS,
        None,
        None,
        "rk-emmc.config"
    ),
    rv1106_device!(
        "pico-pro-max",
        "rv1106g-luckfox-pico-pro-max.dts",
        BootMedium::SpiNand,
        RV1106_NAND_PARTITIONS,
        Some(256),
        Some("bin/rv11/rv1106_hpmcu_tb_v1.01.bin"),
        "rk-sfc.config"
    ),
    rv1106_device!(
        "pico-ultra",
        "rv1106g-luckfox-pico-ultra.dts",
        BootMedium::SpiNand,
        RV1106_NAND_PARTITIONS,
        Some(256),
        Some("bin/rv11/rv1106_hpmcu_tb_v1.01.bin"),
        "rk-sfc.config"
    ),
    rv1106_device!(
        "pico-ultra-w",
        "rv1106g-luckfox-pico-ultra-w.dts",
        BootMedium::SpiNand,
        RV1106_NAND_PARTITIONS,
        Some(256),
        Some("bin/rv11/rv1106_hpmcu_tb_v1.01.bin"),
        "rk-sfc.config"
    ),
    rv1106_device!(
        "pico-pi",
        "rv1106g-luckfox-pico-pi.dts",
        BootMedium::SdCard,
        SDCARD_PARTITIONS,
        None,
        None,
        "rk-emmc.config"
    ),
    rv1106_device!(
        "pico-pi-w",
        "rv1106g-luckfox-pico-pi-w.dts",
        BootMedium::SdCard,
        SDCARD_PARTITIONS,
        None,
        None,
        "rk-emmc.config"
    ),
];

pub fn get_device(name: &str) -> Option<&'static DeviceProfile> {
    DEVICES.iter().find(|d| d.name == name)
}

pub fn list_devices() -> Vec<&'static str> {
    DEVICES.iter().map(|d| d.name).collect()
}

/// RKFW chip type: `SoC` name without "RV" prefix, as 4 ASCII bytes big-endian.
/// e.g. RV1106 → "1106" → `0x31313036`
pub fn rkfw_chip_type(profile: &DeviceProfile) -> u32 {
    let name = match profile.soc {
        SocType::RV1103 => b"1103",
        SocType::RV1106 => b"1106",
    };
    u32::from_be_bytes(*name)
}

/// Build a partition name -> sector offset map for a device
pub fn partition_map(profile: &DeviceProfile) -> HashMap<&'static str, u32> {
    profile
        .partitions
        .iter()
        .map(|p| (p.name, p.sector_offset))
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn all_devices_loadable() {
        for name in list_devices() {
            let dev = get_device(name).expect("unwrap");
            assert_eq!(dev.name, name);
        }
    }

    #[test]
    fn device_count() {
        assert_eq!(DEVICES.len(), 11);
    }

    #[test]
    fn rv1106_nand_partitions() {
        let dev = get_device("pico-pro-max").expect("unwrap");
        assert_eq!(dev.soc, SocType::RV1106);
        assert_eq!(dev.boot_medium, BootMedium::SpiNand);
        assert_eq!(dev.flash_mb, Some(256));

        let pmap = partition_map(dev);
        assert_eq!(pmap.get("boot"), Some(&0x0000_0800));
        assert_eq!(pmap.get("rootfs"), Some(&0x0001_6800));
    }

    #[test]
    fn rv1103_nand_partitions() {
        let dev = get_device("pico-mini").expect("unwrap");
        assert_eq!(dev.soc, SocType::RV1103);
        assert_eq!(dev.boot_medium, BootMedium::SpiNand);
        assert_eq!(dev.flash_mb, Some(128));

        let pmap = partition_map(dev);
        assert_eq!(pmap.get("boot"), Some(&0x0000_0800));
        assert_eq!(pmap.get("rootfs"), Some(&0x0001_4800));
    }

    #[test]
    fn sdcard_partitions() {
        let dev = get_device("pico-pi").expect("unwrap");
        assert_eq!(dev.boot_medium, BootMedium::SdCard);
        assert_eq!(dev.flash_mb, None);
    }
}
