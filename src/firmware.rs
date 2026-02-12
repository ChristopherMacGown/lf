// Firmware image parsing (RKFW / RKAF formats)

use std::fs;
use std::path::Path;

const RKFW_HEADER_SIZE: usize = 102; // 0x66
const RKAF_HEADER_SIZE: usize = 140; // 0x8C
const RKAF_ENTRY_SIZE: usize = 112; // 0x70

fn read_le16(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

fn read_le32(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn read_cstring(data: &[u8], off: usize, max: usize) -> String {
    let slice = &data[off..off + max];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(max);
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

pub struct RkfwHeader {
    pub version: u32,
    pub chip_type: u32,
    pub boot_offset: u32,
    pub boot_size: u32,
    pub fw_offset: u32,
    pub fw_size: u32,
}

pub struct FirmwareEntry {
    pub name: String,
    pub path: String,
    pub data_offset: u32,
    pub flash_offset: u32,
    pub padded_size: u32,
    pub data_size: u32,
}

pub struct Firmware {
    data: Vec<u8>,
    boot_range: Option<std::ops::Range<usize>>,
    rkaf_range: std::ops::Range<usize>,
    pub rkfw_header: Option<RkfwHeader>,
    pub model: String,
    pub manufacturer: String,
    pub entries: Vec<FirmwareEntry>,
}

impl Firmware {
    pub fn boot_data(&self) -> Option<&[u8]> {
        self.boot_range.as_ref().map(|r| &self.data[r.clone()])
    }

    fn rkaf_data(&self) -> &[u8] {
        &self.data[self.rkaf_range.clone()]
    }

    /// Get the raw data for a partition entry.
    pub fn entry_data(&self, entry: &FirmwareEntry) -> &[u8] {
        let rkaf = self.rkaf_data();
        let start = entry.data_offset as usize;
        let end = start + entry.data_size as usize;
        &rkaf[start..end]
    }
}

pub fn parse_firmware(path: &Path) -> Result<Firmware, String> {
    let data = fs::read(path).map_err(|e| format!("Failed to read firmware file: {e}"))?;
    parse_firmware_data(data)
}

fn parse_firmware_data(data: Vec<u8>) -> Result<Firmware, String> {
    if data.len() < 4 {
        return Err("Firmware file too small".to_string());
    }

    let tag = &data[0..4];
    let (boot_range, rkfw_header, rkaf_range) = if tag == b"RKFW" {
        if data.len() < RKFW_HEADER_SIZE {
            return Err("RKFW header truncated".to_string());
        }
        let hdr = RkfwHeader {
            version: read_le32(&data, 0x06),
            chip_type: read_le32(&data, 0x15),
            boot_offset: read_le32(&data, 0x19),
            boot_size: read_le32(&data, 0x1D),
            fw_offset: read_le32(&data, 0x21),
            fw_size: read_le32(&data, 0x25),
        };

        let bo = hdr.boot_offset as usize;
        let bs = hdr.boot_size as usize;
        if bo + bs > data.len() {
            return Err("RKFW boot section extends past end of file".to_string());
        }

        let fo = hdr.fw_offset as usize;
        let fs = hdr.fw_size as usize;
        if fo + fs > data.len() {
            return Err("RKFW firmware section extends past end of file".to_string());
        }

        if fs < 4 || &data[fo..fo + 4] != b"RKAF" {
            return Err("Embedded RKAF has invalid signature".to_string());
        }

        (Some(bo..bo + bs), Some(hdr), fo..fo + fs)
    } else if tag == b"RKAF" {
        (None, None, 0..data.len())
    } else {
        return Err("Invalid firmware file format".to_string());
    };

    let rkaf = &data[rkaf_range.clone()];

    if rkaf.len() < RKAF_HEADER_SIZE {
        return Err("RKAF header truncated".to_string());
    }

    let model = read_cstring(rkaf, 0x08, 64);
    let manufacturer = read_cstring(rkaf, 0x48, 64);
    let entry_count = read_le32(rkaf, 0x88) as usize;

    let entries_end = RKAF_HEADER_SIZE + entry_count * RKAF_ENTRY_SIZE;
    if entries_end > rkaf.len() {
        return Err("RKAF entry table extends past end of data".to_string());
    }

    if entry_count == 0 {
        return Err("Firmware contains no partition entries".to_string());
    }

    let mut entries = Vec::with_capacity(entry_count);
    for i in 0..entry_count {
        let base = RKAF_HEADER_SIZE + i * RKAF_ENTRY_SIZE;
        entries.push(FirmwareEntry {
            name: read_cstring(rkaf, base, 32),
            path: read_cstring(rkaf, base + 0x20, 64),
            data_offset: read_le32(rkaf, base + 0x60),
            flash_offset: read_le32(rkaf, base + 0x64),
            padded_size: read_le32(rkaf, base + 0x68),
            data_size: read_le32(rkaf, base + 0x6C),
        });
    }

    Ok(Firmware {
        data,
        boot_range,
        rkaf_range,
        rkfw_header,
        model,
        manufacturer,
        entries,
    })
}
