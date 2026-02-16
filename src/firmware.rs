// Firmware image parsing (RKFW / RKAF formats)

use crate::error::{Error, Result};

use std::fs;
use std::path::Path;

pub const RKFW_HEADER_SIZE: usize = 102; // 0x66
pub const RKAF_HEADER_SIZE: usize = 140; // 0x8C
pub const RKAF_ENTRY_SIZE: usize = 112; // 0x70

fn read_le32(data: &[u8], off: usize) -> Result<u32> {
    data.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| Error::Firmware(format!("Read u32 at offset {off} out of bounds")))
}

fn read_cstring(data: &[u8], off: usize, max: usize) -> Result<String> {
    let slice = data.get(off..off + max).ok_or_else(|| {
        Error::Firmware(format!(
            "Read string at offset {off} len {max} out of bounds"
        ))
    })?;
    let end = slice.iter().position(|&b| b == 0).unwrap_or(max);
    Ok(String::from_utf8_lossy(&slice[..end]).into_owned())
}

/// RKFW container header — all fields parsed from the binary format.
#[allow(dead_code)] // Protocol fields: parsed from RKFW header, not all currently used
pub struct RkfwHeader {
    pub version: u32,
    pub chip_type: u32,
    pub boot_offset: u32,
    pub boot_size: u32,
    pub fw_offset: u32,
    pub fw_size: u32,
}

/// RKAF partition entry — all fields parsed from the binary format.
#[allow(dead_code)] // Protocol fields: parsed from RKAF entry table, not all currently used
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
    pub fn entry_data(&self, entry: &FirmwareEntry) -> Result<&[u8]> {
        let rkaf = self.rkaf_data();
        let start = entry.data_offset as usize;
        let end = start
            .checked_add(entry.data_size as usize)
            .ok_or_else(|| Error::Firmware("Entry data offset overflow".to_string()))?;

        rkaf.get(start..end).ok_or_else(|| {
            Error::Firmware(format!(
                "Entry '{}' data range {}..{} exceeds RKAF size {}",
                entry.name,
                start,
                end,
                rkaf.len()
            ))
        })
    }
}

pub fn parse_firmware(path: &Path) -> Result<Firmware> {
    let data = fs::read(path)
        .map_err(|e| Error::Firmware(format!("Failed to read firmware file: {e}")))?;
    parse_firmware_data(data)
}

fn parse_firmware_data(data: Vec<u8>) -> Result<Firmware> {
    if data.len() < 4 {
        return Err(Error::Firmware("Firmware file too small".to_string()));
    }

    let tag = &data[0..4];
    let (boot_range, rkfw_header, rkaf_range) = if tag == b"RKFW" {
        if data.len() < RKFW_HEADER_SIZE {
            return Err(Error::Firmware("RKFW header truncated".to_string()));
        }
        let hdr = RkfwHeader {
            version: read_le32(&data, 0x06)?,
            chip_type: read_le32(&data, 0x15)?,
            boot_offset: read_le32(&data, 0x19)?,
            boot_size: read_le32(&data, 0x1D)?,
            fw_offset: read_le32(&data, 0x21)?,
            fw_size: read_le32(&data, 0x25)?,
        };

        let bo = hdr.boot_offset as usize;
        let bs = hdr.boot_size as usize;
        let boot_end = bo
            .checked_add(bs)
            .ok_or_else(|| Error::Firmware("RKFW boot offset + size overflow".to_string()))?;
        if boot_end > data.len() {
            return Err(Error::Firmware(
                "RKFW boot section extends past end of file".to_string(),
            ));
        }

        let fo = hdr.fw_offset as usize;
        let fs = hdr.fw_size as usize;
        let fw_end = fo
            .checked_add(fs)
            .ok_or_else(|| Error::Firmware("RKFW firmware offset + size overflow".to_string()))?;
        if fw_end > data.len() {
            return Err(Error::Firmware(
                "RKFW firmware section extends past end of file".to_string(),
            ));
        }

        if fs < 4 || &data[fo..fo + 4] != b"RKAF" {
            return Err(Error::Firmware(
                "Embedded RKAF has invalid signature".to_string(),
            ));
        }

        (Some(bo..boot_end), Some(hdr), fo..fw_end)
    } else if tag == b"RKAF" {
        (None, None, 0..data.len())
    } else {
        return Err(Error::Firmware("Invalid firmware file format".to_string()));
    };

    let rkaf = &data[rkaf_range.clone()];

    if rkaf.len() < RKAF_HEADER_SIZE {
        return Err(Error::Firmware("RKAF header truncated".to_string()));
    }

    let model = read_cstring(rkaf, 0x08, 64)?;
    let manufacturer = read_cstring(rkaf, 0x48, 64)?;
    let entry_count = read_le32(rkaf, 0x88)? as usize;

    let entries_end = entry_count
        .checked_mul(RKAF_ENTRY_SIZE)
        .and_then(|n| n.checked_add(RKAF_HEADER_SIZE))
        .ok_or_else(|| Error::Firmware("RKAF entry table size overflow".to_string()))?;
    if entries_end > rkaf.len() {
        return Err(Error::Firmware(
            "RKAF entry table extends past end of data".to_string(),
        ));
    }

    if entry_count == 0 {
        return Err(Error::Firmware(
            "Firmware contains no partition entries".to_string(),
        ));
    }

    let mut entries = Vec::with_capacity(entry_count);
    for i in 0..entry_count {
        let base = RKAF_HEADER_SIZE + i * RKAF_ENTRY_SIZE;
        let entry = FirmwareEntry {
            name: read_cstring(rkaf, base, 32)?,
            path: read_cstring(rkaf, base + 0x20, 64)?,
            data_offset: read_le32(rkaf, base + 0x60)?,
            flash_offset: read_le32(rkaf, base + 0x64)?,
            padded_size: read_le32(rkaf, base + 0x68)?,
            data_size: read_le32(rkaf, base + 0x6C)?,
        };

        // Validate entry data range
        let data_start = entry.data_offset as usize;
        if let Some(data_end) = data_start.checked_add(entry.data_size as usize) {
            if data_end > rkaf.len() {
                return Err(Error::Firmware(format!(
                    "Entry '{}' data range {}..{} exceeds RKAF size {}",
                    entry.name,
                    data_start,
                    data_end,
                    rkaf.len()
                )));
            }
        } else {
            return Err(Error::Firmware(format!(
                "Entry '{}' data offset overflow: offset={}, size={}",
                entry.name, entry.data_offset, entry.data_size
            )));
        }

        entries.push(entry);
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

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// Build a minimal valid RKAF image with one partition entry.
    fn make_rkaf(
        model: &str,
        mfr: &str,
        name: &str,
        path: &str,
        flash_offset: u32,
        payload: &[u8],
    ) -> Vec<u8> {
        let data_offset = RKAF_HEADER_SIZE + RKAF_ENTRY_SIZE;
        let total = data_offset + payload.len();
        let mut buf = vec![0u8; total];

        buf[0..4].copy_from_slice(b"RKAF");
        let mb = model.as_bytes();
        buf[0x08..0x08 + mb.len().min(63)].copy_from_slice(&mb[..mb.len().min(63)]);
        let fb = mfr.as_bytes();
        buf[0x48..0x48 + fb.len().min(63)].copy_from_slice(&fb[..fb.len().min(63)]);
        buf[0x88..0x8C].copy_from_slice(&1u32.to_le_bytes());

        let base = RKAF_HEADER_SIZE;
        let nb = name.as_bytes();
        buf[base..base + nb.len().min(31)].copy_from_slice(&nb[..nb.len().min(31)]);
        let pb = path.as_bytes();
        buf[base + 0x20..base + 0x20 + pb.len().min(63)].copy_from_slice(&pb[..pb.len().min(63)]);
        buf[base + 0x60..base + 0x64].copy_from_slice(&(data_offset as u32).to_le_bytes());
        buf[base + 0x64..base + 0x68].copy_from_slice(&flash_offset.to_le_bytes());
        buf[base + 0x68..base + 0x6C].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        buf[base + 0x6C..base + 0x70].copy_from_slice(&(payload.len() as u32).to_le_bytes());

        buf[data_offset..].copy_from_slice(payload);
        buf
    }

    /// Wrap an RKAF image inside an RKFW container with a fake boot section.
    fn make_rkfw(rkaf: &[u8], boot: &[u8]) -> Vec<u8> {
        let boot_offset = RKFW_HEADER_SIZE;
        let fw_offset = boot_offset + boot.len();
        let total = fw_offset + rkaf.len();
        let mut buf = vec![0u8; total];

        buf[0..4].copy_from_slice(b"RKFW");
        buf[0x06..0x0A].copy_from_slice(&1u32.to_le_bytes()); // version
        buf[0x15..0x19].copy_from_slice(&0x11u32.to_le_bytes()); // chip_type
        buf[0x19..0x1D].copy_from_slice(&(boot_offset as u32).to_le_bytes());
        buf[0x1D..0x21].copy_from_slice(&(boot.len() as u32).to_le_bytes());
        buf[0x21..0x25].copy_from_slice(&(fw_offset as u32).to_le_bytes());
        buf[0x25..0x29].copy_from_slice(&(rkaf.len() as u32).to_le_bytes());

        buf[boot_offset..boot_offset + boot.len()].copy_from_slice(boot);
        buf[fw_offset..].copy_from_slice(rkaf);
        buf
    }

    #[test]
    fn parse_rkaf_basic() {
        let payload = vec![0xAA; 64];
        let data = make_rkaf(
            "TestModel",
            "TestMfr",
            "boot",
            "/boot.img",
            0x2000,
            &payload,
        );
        let fw = parse_firmware_data(data).expect("unwrap");

        assert!(fw.rkfw_header.is_none());
        assert!(fw.boot_data().is_none());
        assert_eq!(fw.model, "TestModel");
        assert_eq!(fw.manufacturer, "TestMfr");
        assert_eq!(fw.entries.len(), 1);
        assert_eq!(fw.entries[0].name, "boot");
        assert_eq!(fw.entries[0].path, "/boot.img");
        assert_eq!(fw.entries[0].flash_offset, 0x2000);
        assert_eq!(fw.entries[0].data_size, 64);
    }

    #[test]
    fn parse_rkaf_entry_data() {
        let payload = b"hello firmware data";
        let data = make_rkaf("M", "F", "rootfs", "/rootfs.img", 0x4000, payload);
        let fw = parse_firmware_data(data).expect("unwrap");

        let entry = &fw.entries[0];
        assert_eq!(fw.entry_data(entry).expect("unwrap"), payload);
    }

    #[test]
    fn parse_rkfw_wrapping_rkaf() {
        let payload = vec![0xBB; 32];
        let rkaf = make_rkaf("Model", "Mfr", "parameter", "/parameter", 0x0000, &payload);
        let boot = vec![0xCC; 128];
        let data = make_rkfw(&rkaf, &boot);
        let fw = parse_firmware_data(data).expect("unwrap");

        let hdr = fw.rkfw_header.as_ref().expect("unwrap");
        assert_eq!(hdr.chip_type, 0x11);
        assert_eq!(hdr.boot_size, 128);
        assert_eq!(fw.boot_data().expect("unwrap"), boot.as_slice());
        assert_eq!(fw.model, "Model");
        assert_eq!(fw.entries.len(), 1);
        assert_eq!(fw.entries[0].name, "parameter");
    }

    #[test]
    fn error_file_too_small() {
        let err = parse_firmware_data(vec![0; 3]).err().expect("unwrap");
        assert!(
            matches!(err, Error::Firmware(ref msg) if msg.contains("too small")),
            "got: {err}"
        );
    }

    #[test]
    fn error_invalid_tag() {
        let err = parse_firmware_data(vec![0; 100]).err().expect("unwrap");
        assert!(
            matches!(err, Error::Firmware(ref msg) if msg.contains("Invalid firmware")),
            "got: {err}"
        );
    }

    #[test]
    fn error_truncated_rkaf_header() {
        let mut data = vec![0u8; 50];
        data[0..4].copy_from_slice(b"RKAF");
        let err = parse_firmware_data(data).err().expect("unwrap");
        assert!(
            matches!(err, Error::Firmware(ref msg) if msg.contains("truncated")),
            "got: {err}"
        );
    }

    #[test]
    fn error_zero_entries() {
        let mut data = vec![0u8; RKAF_HEADER_SIZE];
        data[0..4].copy_from_slice(b"RKAF");
        // entry_count = 0 at 0x88
        let err = parse_firmware_data(data).err().expect("unwrap");
        assert!(
            matches!(err, Error::Firmware(ref msg) if msg.contains("no partition")),
            "got: {err}"
        );
    }

    #[test]
    fn error_entry_table_overflow() {
        let mut data = vec![0u8; RKAF_HEADER_SIZE];
        data[0..4].copy_from_slice(b"RKAF");
        data[0x88..0x8C].copy_from_slice(&100u32.to_le_bytes()); // 100 entries but no space
        let err = parse_firmware_data(data).err().expect("unwrap");
        assert!(
            matches!(err, Error::Firmware(ref msg) if msg.contains("entry table")),
            "got: {err}"
        );
    }

    #[test]
    fn error_entry_data_out_of_bounds() {
        // Create RKAF with entry pointing past data end
        let data_offset = RKAF_HEADER_SIZE + RKAF_ENTRY_SIZE;
        let total = data_offset + 10; // Only 10 bytes of data
        let mut buf = vec![0u8; total];

        buf[0..4].copy_from_slice(b"RKAF");
        buf[0x88..0x8C].copy_from_slice(&1u32.to_le_bytes()); // 1 entry

        let base = RKAF_HEADER_SIZE;
        let name = b"bad";
        buf[base..base + 3].copy_from_slice(name);
        buf[base + 0x60..base + 0x64].copy_from_slice(&(data_offset as u32).to_le_bytes()); // data_offset
        buf[base + 0x64..base + 0x68].copy_from_slice(&0u32.to_le_bytes()); // flash_offset
        buf[base + 0x68..base + 0x6C].copy_from_slice(&100u32.to_le_bytes()); // padded_size
        buf[base + 0x6C..base + 0x70].copy_from_slice(&100u32.to_le_bytes()); // data_size=100 but only 10 bytes available

        let err = parse_firmware_data(buf).err().expect("unwrap");
        assert!(
            matches!(err, Error::Firmware(ref msg) if msg.contains("exceeds RKAF size")),
            "got: {err}"
        );
    }

    #[test]
    fn error_rkfw_boot_overflow() {
        let mut data = vec![0u8; RKFW_HEADER_SIZE];
        data[0..4].copy_from_slice(b"RKFW");
        data[0x19..0x1D].copy_from_slice(&(RKFW_HEADER_SIZE as u32).to_le_bytes());
        data[0x1D..0x21].copy_from_slice(&999_999u32.to_le_bytes()); // boot_size way too big
        let err = parse_firmware_data(data).err().expect("unwrap");
        assert!(
            matches!(err, Error::Firmware(ref msg) if msg.contains("boot")),
            "got: {err}"
        );
    }

    #[test]
    fn read_cstring_null_terminated() {
        let data = b"hello\0world";
        assert_eq!(read_cstring(data, 0, 11).expect("unwrap"), "hello");
    }

    #[test]
    fn read_cstring_max_length() {
        let data = b"abcdefghij";
        assert_eq!(read_cstring(data, 0, 5).expect("unwrap"), "abcde");
    }
}
