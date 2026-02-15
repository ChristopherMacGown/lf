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
// 256K(env),256K@256K(idblock),512K(uboot),256K(vnvm),4M(boot),30M(oem),10M(userdata),~210M(rootfs)
const RV1106_NAND_PARTITIONS: &[PartitionLayout] = &[
    PartitionLayout {
        name: "env",
        sector_offset: 0x00_000_000,
    },
    PartitionLayout {
        name: "idblock",
        sector_offset: 0x00_000_200, // 256K
    },
    PartitionLayout {
        name: "uboot",
        sector_offset: 0x00_000_400, // 512K
    },
    PartitionLayout {
        name: "vnvm",
        sector_offset: 0x00_000_800, // 1024K — vendor storage for /dev/vendor_storage
    },
    PartitionLayout {
        name: "boot",
        sector_offset: 0x00_000_A00, // 1280K
    },
    PartitionLayout {
        name: "oem",
        sector_offset: 0x00_002_A00, // 5376K
    },
    PartitionLayout {
        name: "userdata",
        sector_offset: 0x00_011_A00, // 36096K
    },
    PartitionLayout {
        name: "rootfs",
        sector_offset: 0x00_016_A00, // 46336K
    },
];

// RV1103 SPI-NAND partition layout (128 MB flash)
// Same structure as RV1106 but smaller rootfs (128 MB total flash)
const RV1103_NAND_PARTITIONS: &[PartitionLayout] = &[
    PartitionLayout {
        name: "env",
        sector_offset: 0x00_000_000,
    },
    PartitionLayout {
        name: "idblock",
        sector_offset: 0x00_000_200, // 256K
    },
    PartitionLayout {
        name: "uboot",
        sector_offset: 0x00_000_400, // 512K
    },
    PartitionLayout {
        name: "vnvm",
        sector_offset: 0x00_000_800, // 1024K — vendor storage for /dev/vendor_storage
    },
    PartitionLayout {
        name: "boot",
        sector_offset: 0x00_000_A00, // 1280K
    },
    PartitionLayout {
        name: "oem",
        sector_offset: 0x00_002_A00, // 5376K
    },
    PartitionLayout {
        name: "userdata",
        sector_offset: 0x00_011_A00, // 36096K
    },
    PartitionLayout {
        name: "rootfs",
        sector_offset: 0x00_014_A00, // 42240K
    },
];

// SD Card partition layout (common for both SoCs)
const SDCARD_PARTITIONS: &[PartitionLayout] = &[
    PartitionLayout {
        name: "env",
        sector_offset: 0x00_000_000,
    },
    PartitionLayout {
        name: "idblock",
        sector_offset: 0x00_000_040,
    },
    PartitionLayout {
        name: "uboot",
        sector_offset: 0x00_000_440,
    },
    PartitionLayout {
        name: "boot",
        sector_offset: 0x00_000_840,
    },
    PartitionLayout {
        name: "oem",
        sector_offset: 0x00_010_840,
    },
    PartitionLayout {
        name: "userdata",
        sector_offset: 0x00_110_840,
    },
    PartitionLayout {
        name: "rootfs",
        sector_offset: 0x00_190_840,
    },
];

pub const DEVICES: &[DeviceProfile] = &[
    // RV1103 devices
    DeviceProfile {
        name: "pico",
        soc: SocType::RV1103,
        boot_medium: BootMedium::SdCard,
        ram_mb: 64,
        flash_mb: None,
        dts: "rv1103g-luckfox-pico.dts",
        partitions: SDCARD_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1103b_defconfig",
        uboot_medium_fragment: "rk-emmc.config",
        ddr_blob: "bin/rv11/rv1103b_ddr_924MHz_v1.05.bin",
        usbplug_blob: "bin/rv11/rv1103b_usbplug_v1.00.bin",
        spl_blob: "bin/rv11/rv1103b_spl_v1.00.bin",
        hpmcu_blob: None,
    },
    DeviceProfile {
        name: "pico-mini",
        soc: SocType::RV1103,
        boot_medium: BootMedium::SpiNand,
        ram_mb: 64,
        flash_mb: Some(128),
        dts: "rv1103g-luckfox-pico-mini.dts",
        partitions: RV1103_NAND_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1103b_defconfig",
        uboot_medium_fragment: "rk-sfc.config",
        ddr_blob: "bin/rv11/rv1103b_ddr_924MHz_v1.05.bin",
        usbplug_blob: "bin/rv11/rv1103b_usbplug_v1.00.bin",
        spl_blob: "bin/rv11/rv1103b_spl_v1.00.bin",
        hpmcu_blob: Some("bin/rv11/rv1103b_hpmcu_tb_v1.00.bin"),
    },
    DeviceProfile {
        name: "pico-mini-b",
        soc: SocType::RV1103,
        boot_medium: BootMedium::SpiNand,
        ram_mb: 64,
        flash_mb: Some(128),
        dts: "rv1103g-luckfox-pico-mini.dts",
        partitions: RV1103_NAND_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1103b_defconfig",
        uboot_medium_fragment: "rk-sfc.config",
        ddr_blob: "bin/rv11/rv1103b_ddr_924MHz_v1.05.bin",
        usbplug_blob: "bin/rv11/rv1103b_usbplug_v1.00.bin",
        spl_blob: "bin/rv11/rv1103b_spl_v1.00.bin",
        hpmcu_blob: Some("bin/rv11/rv1103b_hpmcu_tb_v1.00.bin"),
    },
    DeviceProfile {
        name: "pico-plus",
        soc: SocType::RV1103,
        boot_medium: BootMedium::SpiNand,
        ram_mb: 64,
        flash_mb: Some(128),
        dts: "rv1103g-luckfox-pico-plus.dts",
        partitions: RV1103_NAND_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1103b_defconfig",
        uboot_medium_fragment: "rk-sfc.config",
        ddr_blob: "bin/rv11/rv1103b_ddr_924MHz_v1.05.bin",
        usbplug_blob: "bin/rv11/rv1103b_usbplug_v1.00.bin",
        spl_blob: "bin/rv11/rv1103b_spl_v1.00.bin",
        hpmcu_blob: Some("bin/rv11/rv1103b_hpmcu_tb_v1.00.bin"),
    },
    DeviceProfile {
        name: "pico-webbee",
        soc: SocType::RV1103,
        boot_medium: BootMedium::SpiNand, // Can also be SD, but default to NAND
        ram_mb: 64,
        flash_mb: Some(128),
        dts: "rv1103g-luckfox-pico-webbee.dts",
        partitions: RV1103_NAND_PARTITIONS,
        cma_mb: 1, // Headless networking device
        uboot_defconfig: "rv1103b_defconfig",
        uboot_medium_fragment: "rk-sfc.config",
        ddr_blob: "bin/rv11/rv1103b_ddr_924MHz_v1.05.bin",
        usbplug_blob: "bin/rv11/rv1103b_usbplug_v1.00.bin",
        spl_blob: "bin/rv11/rv1103b_spl_v1.00.bin",
        hpmcu_blob: None,
    },
    // RV1106 devices
    DeviceProfile {
        name: "pico-zero",
        soc: SocType::RV1106,
        boot_medium: BootMedium::SdCard,
        ram_mb: 256,
        flash_mb: None,
        dts: "rv1106g-luckfox-pico-zero.dts",
        partitions: SDCARD_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1106_defconfig",
        uboot_medium_fragment: "rk-emmc.config",
        ddr_blob: "bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin",
        usbplug_blob: "bin/rv11/rv1106_usbplug_v1.09.bin",
        spl_blob: "bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin",
        hpmcu_blob: None,
    },
    DeviceProfile {
        name: "pico-pro-max",
        soc: SocType::RV1106,
        boot_medium: BootMedium::SpiNand,
        ram_mb: 256,
        flash_mb: Some(256),
        dts: "rv1106g-luckfox-pico-pro-max.dts",
        partitions: RV1106_NAND_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1106_defconfig",
        uboot_medium_fragment: "rk-sfc.config",
        ddr_blob: "bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin",
        usbplug_blob: "bin/rv11/rv1106_usbplug_v1.09.bin",
        spl_blob: "bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin",
        hpmcu_blob: Some("bin/rv11/rv1106_hpmcu_tb_v1.01.bin"),
    },
    DeviceProfile {
        name: "pico-ultra",
        soc: SocType::RV1106,
        boot_medium: BootMedium::SpiNand,
        ram_mb: 256,
        flash_mb: Some(256),
        dts: "rv1106g-luckfox-pico-ultra.dts",
        partitions: RV1106_NAND_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1106_defconfig",
        uboot_medium_fragment: "rk-sfc.config",
        ddr_blob: "bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin",
        usbplug_blob: "bin/rv11/rv1106_usbplug_v1.09.bin",
        spl_blob: "bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin",
        hpmcu_blob: Some("bin/rv11/rv1106_hpmcu_tb_v1.01.bin"),
    },
    DeviceProfile {
        name: "pico-ultra-w",
        soc: SocType::RV1106,
        boot_medium: BootMedium::SpiNand,
        ram_mb: 256,
        flash_mb: Some(256),
        dts: "rv1106g-luckfox-pico-ultra-w.dts",
        partitions: RV1106_NAND_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1106_defconfig",
        uboot_medium_fragment: "rk-sfc.config",
        ddr_blob: "bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin",
        usbplug_blob: "bin/rv11/rv1106_usbplug_v1.09.bin",
        spl_blob: "bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin",
        hpmcu_blob: Some("bin/rv11/rv1106_hpmcu_tb_v1.01.bin"),
    },
    DeviceProfile {
        name: "pico-pi",
        soc: SocType::RV1106,
        boot_medium: BootMedium::SdCard,
        ram_mb: 256,
        flash_mb: None,
        dts: "rv1106g-luckfox-pico-pi.dts",
        partitions: SDCARD_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1106_defconfig",
        uboot_medium_fragment: "rk-emmc.config",
        ddr_blob: "bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin",
        usbplug_blob: "bin/rv11/rv1106_usbplug_v1.09.bin",
        spl_blob: "bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin",
        hpmcu_blob: None,
    },
    DeviceProfile {
        name: "pico-pi-w",
        soc: SocType::RV1106,
        boot_medium: BootMedium::SdCard,
        ram_mb: 256,
        flash_mb: None,
        dts: "rv1106g-luckfox-pico-pi-w.dts",
        partitions: SDCARD_PARTITIONS,
        cma_mb: 1,
        uboot_defconfig: "rv1106_defconfig",
        uboot_medium_fragment: "rk-emmc.config",
        ddr_blob: "bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin",
        usbplug_blob: "bin/rv11/rv1106_usbplug_v1.09.bin",
        spl_blob: "bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin",
        hpmcu_blob: None,
    },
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
pub fn partition_map(profile: &DeviceProfile) -> HashMap<String, u32> {
    profile
        .partitions
        .iter()
        .map(|p| (p.name.to_string(), p.sector_offset))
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
        assert_eq!(pmap.get("vnvm"), Some(&0x00_000_800));
        assert_eq!(pmap.get("boot"), Some(&0x00_000_A00));
        assert_eq!(pmap.get("rootfs"), Some(&0x00_016_A00));
    }

    #[test]
    fn rv1103_nand_partitions() {
        let dev = get_device("pico-mini").expect("unwrap");
        assert_eq!(dev.soc, SocType::RV1103);
        assert_eq!(dev.boot_medium, BootMedium::SpiNand);
        assert_eq!(dev.flash_mb, Some(128));

        let pmap = partition_map(dev);
        assert_eq!(pmap.get("vnvm"), Some(&0x00_000_800));
        assert_eq!(pmap.get("rootfs"), Some(&0x00_014_A00));
    }

    #[test]
    fn sdcard_partitions() {
        let dev = get_device("pico-pi").expect("unwrap");
        assert_eq!(dev.boot_medium, BootMedium::SdCard);
        assert_eq!(dev.flash_mb, None);
    }
}
