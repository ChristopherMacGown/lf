// Boot loader (LDR/download.bin) building — replaces boot_merger

use crate::error::{Error, Result};

use std::fs;
use std::path::Path;

const LDR_HEADER_SIZE: usize = 102;
const LDR_ENTRY_SIZE: usize = 57;
const DATA_ALIGNMENT: usize = 2048;
const LOADER_FIX_ALIGNMENT: usize = 512;

#[derive(Debug)]
pub struct RkbootConfig {
    pub chip_name: String,
    pub version_major: u32,
    pub version_minor: u32,
    pub code471_entries: Vec<RkbootEntry>,
    pub code472_entries: Vec<RkbootEntry>,
    pub loader_entries: Vec<RkbootEntry>,
    pub output_path: String,
}

#[derive(Debug, Clone)]
pub struct RkbootEntry {
    pub path: String,
    pub sleep: u32, // delay in ms
}

/// Parse RKBOOT .ini file
pub fn parse_rkboot(path: &Path) -> Result<RkbootConfig> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read RKBOOT file: {e}"))?;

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
                    version_major = value.parse().unwrap_or(1);
                } else if key == "MINOR" {
                    version_minor = value.parse().unwrap_or(0);
                }
            }
            "CODE471_OPTION" => {
                if key.starts_with("Path") {
                    code471_paths.push(value.to_string());
                } else if key == "Sleep" {
                    code471_sleep = value.parse().unwrap_or(0);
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
        code472_entries.push(RkbootEntry {
            path,
            sleep: 0,
        });
    }
    // LOADER entries in order (FlashData, Hpmcu, FlashBoot)
    for loader_name in ["FlashData", "Hpmcu", "FlashBoot"] {
        if let Some(path) = loader_map.get(loader_name)
            && !path.is_empty() {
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
    let truncated = if name.len() > 19 {
        &name[..19]
    } else {
        name
    };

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
    entry[0] = LDR_ENTRY_SIZE as u8;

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
        0x00000000, 0x04C11DB7, 0x09823B6E, 0x0D4326D9, 0x130476DC, 0x17C56B6B, 0x1A864DB2, 0x1E475005,
        0x2608EDB8, 0x22C9F00F, 0x2F8AD6D6, 0x2B4BCB61, 0x350C9B64, 0x31CD86D3, 0x3C8EA00A, 0x384FBDBD,
        0x4C11DB70, 0x48D0C6C7, 0x4593E01E, 0x4152FDA9, 0x5F15ADAC, 0x5BD4B01B, 0x569796C2, 0x52568B75,
        0x6A1936C8, 0x6ED82B7F, 0x639B0DA6, 0x675A1011, 0x791D4014, 0x7DDC5DA3, 0x709F7B7A, 0x745E66CD,
        0x9823B6E0, 0x9CE2AB57, 0x91A18D8E, 0x95609039, 0x8B27C03C, 0x8FE6DD8B, 0x82A5FB52, 0x8664E6E5,
        0xBE2B5B58, 0xBAEA46EF, 0xB7A96036, 0xB3687D81, 0xAD2F2D84, 0xA9EE3033, 0xA4AD16EA, 0xA06C0B5D,
        0xD4326D90, 0xD0F37027, 0xDDB056FE, 0xD9714B49, 0xC7361B4C, 0xC3F706FB, 0xCEB42022, 0xCA753D95,
        0xF23A8028, 0xF6FB9D9F, 0xFBB8BB46, 0xFF79A6F1, 0xE13EF6F4, 0xE5FFEB43, 0xE8BCCD9A, 0xEC7DD02D,
        0x34867077, 0x30476DC0, 0x3D044B19, 0x39C556AE, 0x278206AB, 0x23431B1C, 0x2E003DC5, 0x2AC12072,
        0x128E9DCF, 0x164F8078, 0x1B0CA6A1, 0x1FCDBB16, 0x018AEB13, 0x054BF6A4, 0x0808D07D, 0x0CC9CDCA,
        0x7897AB07, 0x7C56B6B0, 0x71159069, 0x75D48DDE, 0x6B93DDDB, 0x6F52C06C, 0x6211E6B5, 0x66D0FB02,
        0x5E9F46BF, 0x5A5E5B08, 0x571D7DD1, 0x53DC6066, 0x4D9B3063, 0x495A2DD4, 0x44190B0D, 0x40D816BA,
        0xACA5C697, 0xA864DB20, 0xA527FDF9, 0xA1E6E04E, 0xBFA1B04B, 0xBB60ADFC, 0xB6238B25, 0xB2E29692,
        0x8AAD2B2F, 0x8E6C3698, 0x832F1041, 0x87EE0DF6, 0x99A95DF3, 0x9D684044, 0x902B669D, 0x94EA7B2A,
        0xE0B41DE7, 0xE4750050, 0xE9362689, 0xEDF73B3E, 0xF3B06B3B, 0xF771768C, 0xFA325055, 0xFEF34DE2,
        0xC6BCF05F, 0xC27DEDE8, 0xCF3ECB31, 0xCBFFD686, 0xD5B88683, 0xD1799B34, 0xDC3ABDED, 0xD8FBA05A,
        0x690CE0EE, 0x6DCDFD59, 0x608EDB80, 0x644FC637, 0x7A089632, 0x7EC98B85, 0x738AAD5C, 0x774BB0EB,
        0x4F040D56, 0x4BC510E1, 0x46863638, 0x42472B8F, 0x5C007B8A, 0x58C1663D, 0x558240E4, 0x51435D53,
        0x251D3B9E, 0x21DC2629, 0x2C9F00F0, 0x285E1D47, 0x36194D42, 0x32D850F5, 0x3F9B762C, 0x3B5A6B9B,
        0x0315D626, 0x07D4CB91, 0x0A97ED48, 0x0E56F0FF, 0x1011A0FA, 0x14D0BD4D, 0x19939B94, 0x1D528623,
        0xED0E660E, 0xE9CF7BB9, 0xE48C5D60, 0xE04D40D7, 0xFE0A10D2, 0xFACB0D65, 0xF7882BBC, 0xF349360B,
        0xCB068BB6, 0xCFC79601, 0xC284B0D8, 0xC645AD6F, 0xD802FD6A, 0xDCC3E0DD, 0xD180C604, 0xD541DBB3,
        0xA11FBD7E, 0xA5DEA0C9, 0xA89D8610, 0xAC5C9BA7, 0xB21BCBA2, 0xB6DAD615, 0xBB99F0CC, 0xBF58ED7B,
        0x871750C6, 0x83D64D71, 0x8E956BA8, 0x8A54761F, 0x9413261A, 0x90D23BAD, 0x9D911D74, 0x995000C3,
        0xB5EDD6D8, 0xB12CCB6F, 0xBC6FEDB6, 0xB8AEF001, 0xA6E9A004, 0xA228BDB3, 0xAF6B9B6A, 0xABAA86DD,
        0x93E53B60, 0x972426D7, 0x9A67000E, 0x9EA61DB9, 0x80E14DBC, 0x8420500B, 0x896376D2, 0x8DA26B65,
        0xF9FC0DA8, 0xFD3D101F, 0xF07E36C6, 0xF4BF2B71, 0xEAF87B74, 0xEE3966C3, 0xE37A401A, 0xE7BB5DAD,
        0xDFF4E010, 0xDB35FDA7, 0xD676DB7E, 0xD2B7C6C9, 0xCCF096CC, 0xC8318B7B, 0xC572ADA2, 0xC1B3B015,
        0x17CEB438, 0x130FA98F, 0x1E4C8F56, 0x1A8D92E1, 0x04CAC2E4, 0x000BDF53, 0x0D48F98A, 0x0989E43D,
        0x31C65980, 0x35074437, 0x384462EE, 0x3C857F59, 0x22C22F5C, 0x260332EB, 0x2B401432, 0x2F810985,
        0x5BDF6F48, 0x5F1E72FF, 0x525D5426, 0x569C4991, 0x48DB1994, 0x4C1A0423, 0x415922FA, 0x45983F4D,
        0x7DD782F0, 0x79169F47, 0x7455B99E, 0x7094A429, 0x6ED3F42C, 0x6A12E99B, 0x6751CF42, 0x6390D2F5,
    ];

    let mut crc = 0u32;
    for &byte in data {
        let index = ((crc >> 24) ^ u32::from(byte)) as u8;
        crc = (crc << 8) ^ CRC_TABLE[index as usize];
    }
    crc
}

/// Build download.bin from RKBOOT config
pub fn build_download_bin(
    config: &RkbootConfig,
    rkbin_base: &Path,
) -> Result<Vec<u8>> {
    // Read all data blobs
    let mut code471_data = Vec::new();
    for entry in &config.code471_entries {
        let path = rkbin_base.join(&entry.path);
        let data = fs::read(&path)
            .map_err(|e| format!("Failed to read CODE471 {}: {e}", entry.path))?;
        code471_data.push((data, entry.sleep));
    }

    let mut code472_data = Vec::new();
    for entry in &config.code472_entries {
        let path = rkbin_base.join(&entry.path);
        let data = fs::read(&path)
            .map_err(|e| format!("Failed to read CODE472 {}: {e}", entry.path))?;
        code472_data.push((data, entry.sleep));
    }

    let mut loader_data = Vec::new();
    for entry in &config.loader_entries {
        let path = rkbin_base.join(&entry.path);
        let data = fs::read(&path)
            .map_err(|e| format!("Failed to read LOADER {}: {e}", entry.path))?;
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
    buf[4..6].copy_from_slice(&(LDR_HEADER_SIZE as u16).to_le_bytes());

    // Version (BCD)
    let version_bcd = u32::from(get_bcd(config.version_major)) << 8
        | u32::from(get_bcd(config.version_minor));
    buf[6..10].copy_from_slice(&version_bcd.to_le_bytes());

    // Merger version
    buf[10..14].copy_from_slice(&0x01030000u32.to_le_bytes());

    // Release time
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

    // Sign flag
    buf[43] = 0;

    // RC4 flag (1 = disabled)
    buf[44] = 1;

    // Build CODE471 entries
    for (i, ((data, _), (offset, size, delay))) in
        code471_data.iter().zip(code471_aligned.iter()).enumerate()
    {
        let name = entry_name_from_path(&config.code471_entries[i].path);
        let entry = build_entry(1, &name, *offset as u32, data.len() as u32, *delay);
        let entry_off = code471_offset + i * LDR_ENTRY_SIZE;
        buf[entry_off..entry_off + LDR_ENTRY_SIZE].copy_from_slice(&entry);
    }

    // Build CODE472 entries
    for (i, ((data, _), (offset, size, delay))) in
        code472_data.iter().zip(code472_aligned.iter()).enumerate()
    {
        let name = entry_name_from_path(&config.code472_entries[i].path);
        let entry = build_entry(2, &name, *offset as u32, data.len() as u32, *delay);
        let entry_off = code472_offset + i * LDR_ENTRY_SIZE;
        buf[entry_off..entry_off + LDR_ENTRY_SIZE].copy_from_slice(&entry);
    }

    // Build LOADER entries
    for (i, ((data, _), (offset, size, delay))) in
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

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn convert_chip_type_rv1106() {
        // "RV1106" -> skip "RV" -> "1106" -> 0x31313036 (BE)
        assert_eq!(convert_chip_type("RV1106"), 0x31313036);
    }

    #[test]
    fn convert_chip_type_rv110e() {
        // "RV110E" -> skip "RV" -> "110E" -> 0x31313045 (BE)
        assert_eq!(convert_chip_type("RV110E"), 0x31313045);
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
        assert_eq!(
            entry_name_from_path("test.bin"),
            "test"
        );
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
}
