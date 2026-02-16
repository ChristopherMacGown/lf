// Boot loader (LDR/download.bin) building — replaces boot_merger

use crate::devices::{DeviceProfile, SocType};
use crate::error::{Error, Result};

use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

const LDR_HEADER_SIZE: usize = 102;
const LDR_ENTRY_SIZE: usize = 57;
const DATA_ALIGNMENT: usize = 2048;
const LOADER_FIX_ALIGNMENT: usize = 512;

/// RKBOOT .ini configuration — all fields parsed from the ini file.
#[derive(Debug)]
pub struct RkbootConfig {
    pub chip_name: String,
    pub version_major: u32,
    pub version_minor: u32,
    pub code471_entries: Vec<RkbootEntry>,
    pub code472_entries: Vec<RkbootEntry>,
    pub loader_entries: Vec<RkbootEntry>,
    #[allow(dead_code)] // Parsed from [OUTPUT] section, we use CLI-specified output path instead
    pub output_path: String,
}

#[derive(Debug, Clone)]
pub struct RkbootEntry {
    pub path: String,
    pub sleep: u32, // delay in ms
}

/// Parse RKBOOT .ini file
#[allow(clippy::too_many_lines)]
pub fn parse_rkboot(path: &Path) -> Result<RkbootConfig> {
    let content = fs::read_to_string(path)
        .map_err(|e| Error::Build(format!("Failed to read RKBOOT file: {e}")))?;

    let mut chip_name = String::new();
    let mut version_major = 1;
    let mut version_minor = 0;
    let mut code471_entries = Vec::new();
    let mut code472_entries = Vec::new();
    let mut loader_entries = Vec::new();
    let mut output_path = String::from("download.bin");

    let mut current_section = String::new();
    let mut code471_paths = Vec::new();
    let mut code471_sleep = 0;
    let mut code472_paths = Vec::new();
    let mut loader_map = std::collections::HashMap::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // Section header
        if line.starts_with('[') && line.ends_with(']') {
            current_section = line[1..line.len() - 1].to_string();
            continue;
        }

        // Key=Value
        let parts: Vec<&str> = line.splitn(2, '=').collect();
        if parts.len() != 2 {
            continue;
        }
        let key = parts[0].trim();
        let value = parts[1].trim();

        match current_section.as_str() {
            "CHIP_NAME" => {
                if key == "NAME" {
                    chip_name = value.to_string();
                }
            }
            "VERSION" => {
                if key == "MAJOR" {
                    match value.parse() {
                        Ok(v) => version_major = v,
                        Err(_) => {
                            eprintln!("Warning: invalid VERSION MAJOR '{value}', defaulting to 1")
                        }
                    }
                } else if key == "MINOR" {
                    match value.parse() {
                        Ok(v) => version_minor = v,
                        Err(_) => {
                            eprintln!("Warning: invalid VERSION MINOR '{value}', defaulting to 0")
                        }
                    }
                }
            }
            "CODE471_OPTION" => {
                if key.starts_with("Path") {
                    code471_paths.push(value.to_string());
                } else if key == "Sleep" {
                    match value.parse() {
                        Ok(v) => code471_sleep = v,
                        Err(_) => {
                            eprintln!("Warning: invalid CODE471 Sleep '{value}', defaulting to 0")
                        }
                    }
                }
            }
            "CODE472_OPTION" => {
                if key.starts_with("Path") {
                    code472_paths.push(value.to_string());
                }
            }
            "LOADER_OPTION" => {
                if key.starts_with("LOADER") && !key.contains("_PARAM") {
                    // LOADER1=FlashData
                    loader_map.insert(value.to_string(), String::new());
                } else if !key.starts_with("NUM") {
                    // FlashData=bin/rv11/...
                    if let Some(path_ref) = loader_map.get_mut(key) {
                        *path_ref = value.to_string();
                    }
                }
            }
            "OUTPUT" => {
                if key == "PATH" {
                    output_path = value.to_string();
                }
            }
            _ => {}
        }
    }

    // Build entry lists
    for path in code471_paths {
        code471_entries.push(RkbootEntry {
            path,
            sleep: code471_sleep,
        });
    }
    for path in code472_paths {
        code472_entries.push(RkbootEntry { path, sleep: 0 });
    }
    // LOADER entries in order (FlashData, Hpmcu, FlashBoot)
    for loader_name in ["FlashData", "Hpmcu", "FlashBoot"] {
        if let Some(path) = loader_map.get(loader_name)
            && !path.is_empty()
        {
            loader_entries.push(RkbootEntry {
                path: path.clone(),
                sleep: 0,
            });
        }
    }

    if chip_name.is_empty() {
        return Err(Error::Config("RKBOOT missing CHIP_NAME".to_string()));
    }

    Ok(RkbootConfig {
        chip_name,
        version_major,
        version_minor,
        code471_entries,
        code472_entries,
        loader_entries,
        output_path,
    })
}

/// Build an `RkbootConfig` directly from a device profile (no .ini file needed).
pub fn rkboot_config_from_profile(profile: &DeviceProfile) -> RkbootConfig {
    let chip_name = match profile.soc {
        SocType::RV1103 => "RV1103",
        SocType::RV1106 => "RV1106",
    }
    .to_string();

    let code471_entries = vec![RkbootEntry {
        path: profile.ddr_blob.to_string(),
        sleep: 0,
    }];
    let code472_entries = vec![RkbootEntry {
        path: profile.usbplug_blob.to_string(),
        sleep: 0,
    }];

    let mut loader_entries = vec![RkbootEntry {
        path: profile.spl_blob.to_string(),
        sleep: 0,
    }];
    if let Some(hpmcu) = profile.hpmcu_blob {
        loader_entries.push(RkbootEntry {
            path: hpmcu.to_string(),
            sleep: 0,
        });
    }

    RkbootConfig {
        chip_name,
        version_major: 1,
        version_minor: 0,
        code471_entries,
        code472_entries,
        loader_entries,
        output_path: String::new(),
    }
}

/// Convert chip name to chip type (4-byte BE, skip first 2 chars)
fn convert_chip_type(chip_name: &str) -> u32 {
    let bytes = chip_name.as_bytes();
    let start = 2.min(bytes.len());
    let mut result = [0u8; 4];
    for i in 0..4 {
        if start + i < bytes.len() {
            result[i] = bytes[start + i];
        }
    }
    u32::from_be_bytes(result)
}

/// Convert integer to BCD (binary-coded decimal)
#[allow(clippy::cast_possible_truncation)] // Safe: BCD of single digits (0-99) fits in u16
const fn get_bcd(value: u32) -> u16 {
    let tens = (value / 10) % 10;
    let ones = value % 10;
    ((tens << 4) | ones) as u16
}

/// Extract filename without path or extension for entry name
fn entry_name_from_path(path: &str) -> String {
    let file_name = Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");

    // Remove extension
    let name = file_name.split('.').next().unwrap_or(file_name);

    // Truncate to 19 chars (20 u16s including null terminator)
    let truncated = if name.len() > 19 { &name[..19] } else { name };

    truncated.to_string()
}

/// Build entry descriptor (57 bytes)
fn build_entry(
    entry_type: u32,
    name: &str,
    data_offset: u32,
    data_size: u32,
    data_delay: u32,
) -> [u8; LDR_ENTRY_SIZE] {
    let mut entry = [0u8; LDR_ENTRY_SIZE];

    // Size (byte 0)
    #[allow(clippy::cast_possible_truncation)] // Safe: LDR_ENTRY_SIZE is const 57
    {
        entry[0] = LDR_ENTRY_SIZE as u8;
    }

    // Type (bytes 1-4)
    entry[1..5].copy_from_slice(&entry_type.to_le_bytes());

    // Name as wide chars (bytes 5-44, 20 u16s)
    for (i, ch) in name.chars().take(19).enumerate() {
        let idx = 5 + i * 2;
        entry[idx] = ch as u8;
        entry[idx + 1] = 0; // high byte
    }

    // Data offset (bytes 45-48)
    entry[45..49].copy_from_slice(&data_offset.to_le_bytes());

    // Data size (bytes 49-52)
    entry[49..53].copy_from_slice(&data_size.to_le_bytes());

    // Data delay (bytes 53-56)
    entry[53..57].copy_from_slice(&data_delay.to_le_bytes());

    entry
}

/// Align size to nearest multiple
const fn align_up(size: usize, alignment: usize) -> usize {
    size.div_ceil(alignment) * alignment
}

/// Custom CRC32 for `boot_merger` (non-standard polynomial)
fn boot_crc32(data: &[u8]) -> u32 {
    // CRC32 table from boot_merger.c:33-77
    const CRC_TABLE: [u32; 256] = [
        0x0000_0000,
        0x04C1_1DB7,
        0x0982_3B6E,
        0x0D43_26D9,
        0x1304_76DC,
        0x17C5_6B6B,
        0x1A86_4DB2,
        0x1E47_5005,
        0x2608_EDB8,
        0x22C9_F00F,
        0x2F8A_D6D6,
        0x2B4B_CB61,
        0x350C_9B64,
        0x31CD_86D3,
        0x3C8E_A00A,
        0x384F_BDBD,
        0x4C11_DB70,
        0x48D0_C6C7,
        0x4593_E01E,
        0x4152_FDA9,
        0x5F15_ADAC,
        0x5BD4_B01B,
        0x5697_96C2,
        0x5256_8B75,
        0x6A19_36C8,
        0x6ED8_2B7F,
        0x639B_0DA6,
        0x675A_1011,
        0x791D_4014,
        0x7DDC_5DA3,
        0x709F_7B7A,
        0x745E_66CD,
        0x9823_B6E0,
        0x9CE2_AB57,
        0x91A1_8D8E,
        0x9560_9039,
        0x8B27_C03C,
        0x8FE6_DD8B,
        0x82A5_FB52,
        0x8664_E6E5,
        0xBE2B_5B58,
        0xBAEA_46EF,
        0xB7A9_6036,
        0xB368_7D81,
        0xAD2F_2D84,
        0xA9EE_3033,
        0xA4AD_16EA,
        0xA06C_0B5D,
        0xD432_6D90,
        0xD0F3_7027,
        0xDDB0_56FE,
        0xD971_4B49,
        0xC736_1B4C,
        0xC3F7_06FB,
        0xCEB4_2022,
        0xCA75_3D95,
        0xF23A_8028,
        0xF6FB_9D9F,
        0xFBB8_BB46,
        0xFF79_A6F1,
        0xE13E_F6F4,
        0xE5FF_EB43,
        0xE8BC_CD9A,
        0xEC7D_D02D,
        0x3486_7077,
        0x3047_6DC0,
        0x3D04_4B19,
        0x39C5_56AE,
        0x2782_06AB,
        0x2343_1B1C,
        0x2E00_3DC5,
        0x2AC1_2072,
        0x128E_9DCF,
        0x164F_8078,
        0x1B0C_A6A1,
        0x1FCD_BB16,
        0x018A_EB13,
        0x054B_F6A4,
        0x0808_D07D,
        0x0CC9_CDCA,
        0x7897_AB07,
        0x7C56_B6B0,
        0x7115_9069,
        0x75D4_8DDE,
        0x6B93_DDDB,
        0x6F52_C06C,
        0x6211_E6B5,
        0x66D0_FB02,
        0x5E9F_46BF,
        0x5A5E_5B08,
        0x571D_7DD1,
        0x53DC_6066,
        0x4D9B_3063,
        0x495A_2DD4,
        0x4419_0B0D,
        0x40D8_16BA,
        0xACA5_C697,
        0xA864_DB20,
        0xA527_FDF9,
        0xA1E6_E04E,
        0xBFA1_B04B,
        0xBB60_ADFC,
        0xB623_8B25,
        0xB2E2_9692,
        0x8AAD_2B2F,
        0x8E6C_3698,
        0x832F_1041,
        0x87EE_0DF6,
        0x99A9_5DF3,
        0x9D68_4044,
        0x902B_669D,
        0x94EA_7B2A,
        0xE0B4_1DE7,
        0xE475_0050,
        0xE936_2689,
        0xEDF7_3B3E,
        0xF3B0_6B3B,
        0xF771_768C,
        0xFA32_5055,
        0xFEF3_4DE2,
        0xC6BC_F05F,
        0xC27D_EDE8,
        0xCF3E_CB31,
        0xCBFF_D686,
        0xD5B8_8683,
        0xD179_9B34,
        0xDC3A_BDED,
        0xD8FB_A05A,
        0x690C_E0EE,
        0x6DCD_FD59,
        0x608E_DB80,
        0x644F_C637,
        0x7A08_9632,
        0x7EC9_8B85,
        0x738A_AD5C,
        0x774B_B0EB,
        0x4F04_0D56,
        0x4BC5_10E1,
        0x4686_3638,
        0x4247_2B8F,
        0x5C00_7B8A,
        0x58C1_663D,
        0x5582_40E4,
        0x5143_5D53,
        0x251D_3B9E,
        0x21DC_2629,
        0x2C9F_00F0,
        0x285E_1D47,
        0x3619_4D42,
        0x32D8_50F5,
        0x3F9B_762C,
        0x3B5A_6B9B,
        0x0315_D626,
        0x07D4_CB91,
        0x0A97_ED48,
        0x0E56_F0FF,
        0x1011_A0FA,
        0x14D0_BD4D,
        0x1993_9B94,
        0x1D52_8623,
        0xED0E_660E,
        0xE9CF_7BB9,
        0xE48C_5D60,
        0xE04D_40D7,
        0xFE0A_10D2,
        0xFACB_0D65,
        0xF788_2BBC,
        0xF349_360B,
        0xCB06_8BB6,
        0xCFC7_9601,
        0xC284_B0D8,
        0xC645_AD6F,
        0xD802_FD6A,
        0xDCC3_E0DD,
        0xD180_C604,
        0xD541_DBB3,
        0xA11F_BD7E,
        0xA5DE_A0C9,
        0xA89D_8610,
        0xAC5C_9BA7,
        0xB21B_CBA2,
        0xB6DA_D615,
        0xBB99_F0CC,
        0xBF58_ED7B,
        0x8717_50C6,
        0x83D6_4D71,
        0x8E95_6BA8,
        0x8A54_761F,
        0x9413_261A,
        0x90D2_3BAD,
        0x9D91_1D74,
        0x9950_00C3,
        0xB5ED_D6D8,
        0xB12C_CB6F,
        0xBC6F_EDB6,
        0xB8AE_F001,
        0xA6E9_A004,
        0xA228_BDB3,
        0xAF6B_9B6A,
        0xABAA_86DD,
        0x93E5_3B60,
        0x9724_26D7,
        0x9A67_000E,
        0x9EA6_1DB9,
        0x80E1_4DBC,
        0x8420_500B,
        0x8963_76D2,
        0x8DA2_6B65,
        0xF9FC_0DA8,
        0xFD3D_101F,
        0xF07E_36C6,
        0xF4BF_2B71,
        0xEAF8_7B74,
        0xEE39_66C3,
        0xE37A_401A,
        0xE7BB_5DAD,
        0xDFF4_E010,
        0xDB35_FDA7,
        0xD676_DB7E,
        0xD2B7_C6C9,
        0xCCF0_96CC,
        0xC831_8B7B,
        0xC572_ADA2,
        0xC1B3_B015,
        0x17CE_B438,
        0x130F_A98F,
        0x1E4C_8F56,
        0x1A8D_92E1,
        0x04CA_C2E4,
        0x000B_DF53,
        0x0D48_F98A,
        0x0989_E43D,
        0x31C6_5980,
        0x3507_4437,
        0x3844_62EE,
        0x3C85_7F59,
        0x22C2_2F5C,
        0x2603_32EB,
        0x2B40_1432,
        0x2F81_0985,
        0x5BDF_6F48,
        0x5F1E_72FF,
        0x525D_5426,
        0x569C_4991,
        0x48DB_1994,
        0x4C1A_0423,
        0x4159_22FA,
        0x4598_3F4D,
        0x7DD7_82F0,
        0x7916_9F47,
        0x7455_B99E,
        0x7094_A429,
        0x6ED3_F42C,
        0x6A12_E99B,
        0x6751_CF42,
        0x6390_D2F5,
    ];

    let mut crc = 0u32;
    #[allow(clippy::cast_possible_truncation)] // Safe: crc >> 24 extracts top byte, index is u8
    for &byte in data {
        let index = ((crc >> 24) ^ u32::from(byte)) as u8;
        crc = (crc << 8) ^ CRC_TABLE[index as usize];
    }
    crc
}

/// Build download.bin from RKBOOT config
pub fn build_download_bin(config: &RkbootConfig, rkbin_base: &Path) -> Result<Vec<u8>> {
    // Read all data blobs
    let mut code471_data = Vec::new();
    for entry in &config.code471_entries {
        let path = rkbin_base.join(&entry.path);
        let data = fs::read(&path)
            .map_err(|e| Error::Build(format!("Failed to read CODE471 {}: {e}", entry.path)))?;
        code471_data.push((data, entry.sleep));
    }

    let mut code472_data = Vec::new();
    for entry in &config.code472_entries {
        let path = rkbin_base.join(&entry.path);
        let data = fs::read(&path)
            .map_err(|e| Error::Build(format!("Failed to read CODE472 {}: {e}", entry.path)))?;
        code472_data.push((data, entry.sleep));
    }

    let mut loader_data = Vec::new();
    for entry in &config.loader_entries {
        let path = rkbin_base.join(&entry.path);
        let data = fs::read(&path)
            .map_err(|e| Error::Build(format!("Failed to read LOADER {}: {e}", entry.path)))?;
        loader_data.push((data, entry.sleep));
    }

    // Calculate offsets
    let code471_num = code471_data.len();
    let code472_num = code472_data.len();
    let loader_num = loader_data.len();

    let code471_offset = LDR_HEADER_SIZE;
    let code472_offset = code471_offset + code471_num * LDR_ENTRY_SIZE;
    let loader_offset = code472_offset + code472_num * LDR_ENTRY_SIZE;
    let data_start = loader_offset + loader_num * LDR_ENTRY_SIZE;

    // Calculate aligned data sections
    let mut current_offset = data_start;
    let mut code471_aligned = Vec::new();
    for (data, sleep) in &code471_data {
        let aligned_size = align_up(data.len(), DATA_ALIGNMENT);
        code471_aligned.push((current_offset, aligned_size, *sleep));
        current_offset += aligned_size;
    }

    let mut code472_aligned = Vec::new();
    for (data, sleep) in &code472_data {
        let aligned_size = align_up(data.len(), DATA_ALIGNMENT);
        code472_aligned.push((current_offset, aligned_size, *sleep));
        current_offset += aligned_size;
    }

    let mut loader_aligned = Vec::new();
    for (data, sleep) in &loader_data {
        // LOADER: first align to 512, then to 2048
        let fix_size = align_up(data.len(), LOADER_FIX_ALIGNMENT);
        let aligned_size = align_up(fix_size, DATA_ALIGNMENT);
        loader_aligned.push((current_offset, aligned_size, *sleep));
        current_offset += aligned_size;
    }

    let total_size = current_offset;

    // Allocate output buffer (without CRC32 yet)
    let mut buf = vec![0u8; total_size];

    // Build header
    buf[0..4].copy_from_slice(b"BOOT");
    #[allow(clippy::cast_possible_truncation)] // Safe: LDR_HEADER_SIZE is const 102
    buf[4..6].copy_from_slice(&(LDR_HEADER_SIZE as u16).to_le_bytes());

    // Version (BCD)
    let version_bcd =
        u32::from(get_bcd(config.version_major)) << 8 | u32::from(get_bcd(config.version_minor));
    buf[6..10].copy_from_slice(&version_bcd.to_le_bytes());

    // Merger version
    buf[10..14].copy_from_slice(&0x0103_0000u32.to_le_bytes());

    // Release time
    #[allow(clippy::cast_possible_truncation)] // Safe: date/time components are small values
    let now = jiff::Zoned::now();
    buf[14..16].copy_from_slice(&(now.year() as u16).to_le_bytes());
    buf[16] = now.month() as u8;
    buf[17] = now.day() as u8;
    buf[18] = now.hour() as u8;
    buf[19] = now.minute() as u8;
    buf[20] = now.second() as u8;

    // Chip type
    let chip_type = convert_chip_type(&config.chip_name);
    buf[21..25].copy_from_slice(&chip_type.to_le_bytes());

    // CODE471 info
    #[allow(clippy::cast_possible_truncation)]
    // Safe: entry counts < 10, offsets < 1MB, LDR_ENTRY_SIZE is const 57
    {
        buf[25] = code471_num as u8;
        buf[26..30].copy_from_slice(&(code471_offset as u32).to_le_bytes());
        buf[30] = LDR_ENTRY_SIZE as u8;

        // CODE472 info
        buf[31] = code472_num as u8;
        buf[32..36].copy_from_slice(&(code472_offset as u32).to_le_bytes());
        buf[36] = LDR_ENTRY_SIZE as u8;

        // LOADER info
        buf[37] = loader_num as u8;
        buf[38..42].copy_from_slice(&(loader_offset as u32).to_le_bytes());
        buf[42] = LDR_ENTRY_SIZE as u8;
    }

    // Sign flag
    buf[43] = 0;

    // RC4 flag (1 = disabled)
    buf[44] = 1;

    // Build CODE471 entries
    #[allow(clippy::cast_possible_truncation)] // Safe: loader image offsets and sizes are < 1MB
    for (i, ((data, _), (offset, _size, delay))) in
        code471_data.iter().zip(code471_aligned.iter()).enumerate()
    {
        let name = entry_name_from_path(&config.code471_entries[i].path);
        let entry = build_entry(1, &name, *offset as u32, data.len() as u32, *delay);
        let entry_off = code471_offset + i * LDR_ENTRY_SIZE;
        buf[entry_off..entry_off + LDR_ENTRY_SIZE].copy_from_slice(&entry);
    }

    // Build CODE472 entries
    #[allow(clippy::cast_possible_truncation)] // Safe: loader image offsets and sizes are < 1MB
    for (i, ((data, _), (offset, _size, delay))) in
        code472_data.iter().zip(code472_aligned.iter()).enumerate()
    {
        let name = entry_name_from_path(&config.code472_entries[i].path);
        let entry = build_entry(2, &name, *offset as u32, data.len() as u32, *delay);
        let entry_off = code472_offset + i * LDR_ENTRY_SIZE;
        buf[entry_off..entry_off + LDR_ENTRY_SIZE].copy_from_slice(&entry);
    }

    // Build LOADER entries
    #[allow(clippy::cast_possible_truncation)] // Safe: loader image offsets and sizes are < 1MB
    for (i, ((data, _), (offset, _size, delay))) in
        loader_data.iter().zip(loader_aligned.iter()).enumerate()
    {
        let name = entry_name_from_path(&config.loader_entries[i].path);
        let entry = build_entry(4, &name, *offset as u32, data.len() as u32, *delay);
        let entry_off = loader_offset + i * LDR_ENTRY_SIZE;
        buf[entry_off..entry_off + LDR_ENTRY_SIZE].copy_from_slice(&entry);
    }

    // Write CODE471 data sections
    for ((data, _), (offset, _, _)) in code471_data.iter().zip(code471_aligned.iter()) {
        buf[*offset..*offset + data.len()].copy_from_slice(data);
    }

    // Write CODE472 data sections
    for ((data, _), (offset, _, _)) in code472_data.iter().zip(code472_aligned.iter()) {
        buf[*offset..*offset + data.len()].copy_from_slice(data);
    }

    // Write LOADER data sections
    for ((data, _), (offset, _, _)) in loader_data.iter().zip(loader_aligned.iter()) {
        buf[*offset..*offset + data.len()].copy_from_slice(data);
    }

    // Calculate and append CRC32
    let crc = boot_crc32(&buf);
    buf.extend_from_slice(&crc.to_le_bytes());

    Ok(buf)
}

/// RKNS new IDB (idblock) entry descriptor — 88 bytes.
const IDB_ENTRY_SIZE: usize = 88;
/// Offset within sector 0 where entry descriptors begin.
const IDB_ENTRIES_OFFSET: usize = 0x78;
/// Number of header sectors (before data).
const IDB_HEADER_SECTORS: u16 = 4;

/// Build an RKNS-format idblock.img from DDR and SPL blobs.
///
/// The RKNS "new IDB" format is used by RV1106 and newer chips:
///
/// - Sector 0: `RKNS` header + 2 entry descriptors (with SHA-256 hashes)
/// - Sectors 1–2: zeros
/// - Sector 3: SHA-256 of sectors 0–2
/// - Sector 4+: DDR blob data (2048-byte aligned)
/// - After DDR: SPL blob data (2048-byte aligned)
///
/// If `spl_override` is provided, it is used instead of the rkbin pre-built SPL blob.
/// The U-Boot build compiles an SPL (`spl/u-boot-spl.bin`) that should be preferred
/// over the rkbin "tiny boot" blob — the compiled SPL has full hardware support.
pub fn build_idblock(
    profile: &DeviceProfile,
    rkbin_base: &Path,
    spl_override: Option<&Path>,
) -> Result<Vec<u8>> {
    let ddr_path = rkbin_base.join(profile.ddr_blob);
    let spl_path = spl_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| rkbin_base.join(profile.spl_blob));

    let ddr_data = fs::read(&ddr_path).map_err(|e| {
        Error::Build(format!(
            "Failed to read DDR blob {}: {e}",
            ddr_path.display()
        ))
    })?;
    let spl_data = fs::read(&spl_path).map_err(|e| {
        Error::Build(format!(
            "Failed to read SPL blob {}: {e}",
            spl_path.display()
        ))
    })?;

    // Align each blob to 2048 bytes (4 sectors)
    let ddr_aligned = align_up(ddr_data.len(), DATA_ALIGNMENT);
    let spl_aligned = align_up(spl_data.len(), DATA_ALIGNMENT);

    let ddr_sectors = u16::try_from(ddr_aligned / 512).map_err(|_| {
        Error::Build(format!(
            "DDR blob too large: {} bytes exceeds idblock sector limit",
            ddr_data.len()
        ))
    })?;
    let spl_sectors = u16::try_from(spl_aligned / 512).map_err(|_| {
        Error::Build(format!(
            "SPL blob too large: {} bytes exceeds idblock sector limit",
            spl_data.len()
        ))
    })?;

    let ddr_offset_sectors = IDB_HEADER_SECTORS;
    let spl_offset_sectors = ddr_offset_sectors.checked_add(ddr_sectors).ok_or_else(|| {
        Error::Build("DDR blob too large: sector offset overflows u16".to_string())
    })?;

    let total_size = (IDB_HEADER_SECTORS as usize * 512) + ddr_aligned + spl_aligned;
    let mut buf = vec![0u8; total_size];

    // Write DDR and SPL data
    let ddr_byte_offset = IDB_HEADER_SECTORS as usize * 512;
    buf[ddr_byte_offset..ddr_byte_offset + ddr_data.len()].copy_from_slice(&ddr_data);

    let spl_byte_offset = ddr_byte_offset + ddr_aligned;
    buf[spl_byte_offset..spl_byte_offset + spl_data.len()].copy_from_slice(&spl_data);

    // Compute SHA-256 of each data region (including zero padding)
    let ddr_hash: [u8; 32] =
        Sha256::digest(&buf[ddr_byte_offset..ddr_byte_offset + ddr_aligned]).into();
    let spl_hash: [u8; 32] =
        Sha256::digest(&buf[spl_byte_offset..spl_byte_offset + spl_aligned]).into();

    // ── Sector 0: RKNS header ──
    buf[0..4].copy_from_slice(b"RKNS");
    // bytes 4-7: reserved (zeros)
    // Header metadata size (u16 LE at 0x08)
    buf[0x08..0x0A].copy_from_slice(&0x0180u16.to_le_bytes());
    // Entry count (u16 LE at 0x0A)
    buf[0x0A..0x0C].copy_from_slice(&2u16.to_le_bytes());
    // Version (u32 LE at 0x0C)
    buf[0x0C..0x10].copy_from_slice(&1u32.to_le_bytes());

    // Entry 1: DDR blob
    {
        let e1 = IDB_ENTRIES_OFFSET;
        buf[e1..e1 + 2].copy_from_slice(&ddr_offset_sectors.to_le_bytes());
        buf[e1 + 2..e1 + 4].copy_from_slice(&ddr_sectors.to_le_bytes());
        buf[e1 + 4..e1 + 8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // flag
        // bytes e1+8..e1+12: reserved (0)
        buf[e1 + 12..e1 + 16].copy_from_slice(&1u32.to_le_bytes()); // index
        // bytes e1+16..e1+24: reserved (0)
        buf[e1 + 24..e1 + 56].copy_from_slice(&ddr_hash);

        // Entry 2: SPL blob
        let e2 = e1 + IDB_ENTRY_SIZE;
        buf[e2..e2 + 2].copy_from_slice(&spl_offset_sectors.to_le_bytes());
        buf[e2 + 2..e2 + 4].copy_from_slice(&spl_sectors.to_le_bytes());
        buf[e2 + 4..e2 + 8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // flag
        // bytes e2+8..e2+12: reserved (0)
        buf[e2 + 12..e2 + 16].copy_from_slice(&2u32.to_le_bytes()); // index
        // bytes e2+16..e2+24: reserved (0)
        buf[e2 + 24..e2 + 56].copy_from_slice(&spl_hash);
    }

    // ── Sector 3: SHA-256 of sectors 0–2 ──
    let header_hash: [u8; 32] = Sha256::digest(&buf[0..0x600]).into();
    buf[0x600..0x620].copy_from_slice(&header_hash);

    Ok(buf)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::devices;

    #[test]
    fn convert_chip_type_rv1106() {
        // "RV1106" -> skip "RV" -> "1106" -> 0x3131_3036 (BE)
        assert_eq!(convert_chip_type("RV1106"), 0x3131_3036);
    }

    #[test]
    fn convert_chip_type_rv110e() {
        // "RV110E" -> skip "RV" -> "110E" -> 0x3131_3045 (BE)
        assert_eq!(convert_chip_type("RV110E"), 0x3131_3045);
    }

    #[test]
    fn get_bcd_values() {
        assert_eq!(get_bcd(1), 0x01);
        assert_eq!(get_bcd(15), 0x15);
        assert_eq!(get_bcd(99), 0x99);
    }

    #[test]
    fn entry_name_extraction() {
        // "rv1106_ddr_924MHz_tb_v1" is 23 chars, truncated to 19
        assert_eq!(
            entry_name_from_path("bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin"),
            "rv1106_ddr_924MHz_t"
        );
        assert_eq!(entry_name_from_path("test.bin"), "test");
    }

    #[test]
    fn align_up_2048() {
        assert_eq!(align_up(100, 2048), 2048);
        assert_eq!(align_up(2048, 2048), 2048);
        assert_eq!(align_up(2049, 2048), 4096);
    }

    #[test]
    fn boot_crc32_empty() {
        // Test with empty data
        let crc = boot_crc32(&[]);
        assert_eq!(crc, 0);
    }

    #[test]
    fn boot_crc32_simple() {
        // Test with simple data
        let data = b"BOOT";
        let crc = boot_crc32(data);
        // Just verify it computes without panic; exact value depends on algorithm
        assert_ne!(crc, 0);
    }

    #[test]
    fn build_idblock_format() {
        use sha2::{Digest, Sha256};

        let rkbin = Path::new(env!("HOME")).join(".cache/lf/rkbin");
        if !rkbin.exists() {
            eprintln!(
                "Skipping build_idblock_format: rkbin not found at {}",
                rkbin.display()
            );
            return;
        }

        let profile = devices::get_device("pico-pro-max").expect("device exists");
        let idblock = build_idblock(profile, &rkbin, None).expect("build idblock");

        // Check RKNS magic
        assert_eq!(&idblock[0..4], b"RKNS");

        // Check entry count
        let entry_count = u16::from_le_bytes([idblock[0x0A], idblock[0x0B]]);
        assert_eq!(entry_count, 2);

        // Entry 1: DDR at sector 4
        let e1_offset = u16::from_le_bytes([idblock[0x78], idblock[0x79]]);
        assert_eq!(e1_offset, 4);
        let e1_index =
            u32::from_le_bytes(idblock[0x78 + 12..0x78 + 16].try_into().expect("4 bytes"));
        assert_eq!(e1_index, 1);

        // Entry 2: SPL after DDR
        let e2_offset = u16::from_le_bytes([idblock[0xD0], idblock[0xD1]]);
        assert!(e2_offset > 4, "SPL should follow DDR");
        let e2_index =
            u32::from_le_bytes(idblock[0xD0 + 12..0xD0 + 16].try_into().expect("4 bytes"));
        assert_eq!(e2_index, 2);

        // Verify sector 3 hash = SHA-256(sectors 0-2)
        let expected_s3_hash: [u8; 32] = Sha256::digest(&idblock[0..0x600]).into();
        assert_eq!(&idblock[0x600..0x620], &expected_s3_hash);

        // Verify entry 1 hash = SHA-256(DDR data region)
        let e1_size = u16::from_le_bytes([idblock[0x7A], idblock[0x7B]]) as usize * 512;
        let ddr_start = e1_offset as usize * 512;
        let expected_e1_hash: [u8; 32] =
            Sha256::digest(&idblock[ddr_start..ddr_start + e1_size]).into();
        assert_eq!(&idblock[0x90..0xB0], &expected_e1_hash);

        // Verify entry 2 hash
        let e2_size = u16::from_le_bytes([idblock[0xD2], idblock[0xD3]]) as usize * 512;
        let spl_start = e2_offset as usize * 512;
        let expected_e2_hash: [u8; 32] =
            Sha256::digest(&idblock[spl_start..spl_start + e2_size]).into();
        assert_eq!(&idblock[0xE8..0x108], &expected_e2_hash);

        // File size should be reasonable (DDR ~23KB + SPL ~115KB + header 2KB)
        assert!(idblock.len() > 100_000, "idblock should be >100KB");
        assert!(idblock.len() < 300_000, "idblock should be <300KB");
    }
}
