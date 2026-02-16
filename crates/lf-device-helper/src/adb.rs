// ADB protocol message format and constants.
// Ported from src/protocol/adb.rs (host side) for device-side use.
// Same wire format; transport layer uses read(2)/write(2) on FunctionFS fds.

pub mod daemon;
pub mod shell;
pub mod sync;
pub mod transport;

// ADB protocol command constants (little-endian ASCII tags)
pub const A_CNXN: u32 = u32::from_le_bytes(*b"CNXN");
pub const A_OPEN: u32 = u32::from_le_bytes(*b"OPEN");
pub const A_OKAY: u32 = u32::from_le_bytes(*b"OKAY");
pub const A_CLSE: u32 = u32::from_le_bytes(*b"CLSE");
pub const A_WRTE: u32 = u32::from_le_bytes(*b"WRTE");
pub const A_AUTH: u32 = u32::from_le_bytes(*b"AUTH");

pub const ADB_VERSION: u32 = 0x0100_0000;
pub const MAX_PAYLOAD: u32 = 4096;

/// Device banner sent during CNXN handshake.
pub const DEVICE_BANNER: &[u8] =
    b"device::ro.product.model=lf;ro.product.name=luckfox\0";

/// 24-byte ADB message header (all fields little-endian).
pub struct AdbMsg {
    pub command: u32,
    pub arg0: u32,
    pub arg1: u32,
    pub data_length: u32,
    pub data_checksum: u32,
    pub magic: u32,
}

impl AdbMsg {
    /// Create a new ADB message with computed checksum and magic.
    #[allow(clippy::cast_possible_truncation)]
    pub fn new(command: u32, arg0: u32, arg1: u32, data: &[u8]) -> Self {
        let checksum = data
            .iter()
            .fold(0u32, |acc, &b| acc.wrapping_add(u32::from(b)));
        Self {
            command,
            arg0,
            arg1,
            data_length: data.len() as u32,
            data_checksum: checksum,
            magic: command ^ 0xFFFF_FFFF,
        }
    }

    /// Serialize to 24-byte wire format.
    pub fn serialize(&self) -> [u8; 24] {
        let mut buf = [0u8; 24];
        buf[0..4].copy_from_slice(&self.command.to_le_bytes());
        buf[4..8].copy_from_slice(&self.arg0.to_le_bytes());
        buf[8..12].copy_from_slice(&self.arg1.to_le_bytes());
        buf[12..16].copy_from_slice(&self.data_length.to_le_bytes());
        buf[16..20].copy_from_slice(&self.data_checksum.to_le_bytes());
        buf[20..24].copy_from_slice(&self.magic.to_le_bytes());
        buf
    }

    /// Parse from 24-byte wire format.
    pub const fn parse(buf: &[u8; 24]) -> Self {
        Self {
            command: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            arg0: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            arg1: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            data_length: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            data_checksum: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            magic: u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
        }
    }

    /// Validate command/magic relationship.
    pub fn validate(&self) -> crate::error::Result<()> {
        if self.command ^ self.magic != 0xFFFF_FFFF {
            return Err(crate::error::Error::Protocol(format!(
                "ADB magic mismatch: cmd=0x{:08x} magic=0x{:08x}",
                self.command, self.magic
            )));
        }
        Ok(())
    }

    /// Command name for debug logging.
    pub const fn cmd_name(&self) -> &'static str {
        match self.command {
            A_CNXN => "CNXN",
            A_OPEN => "OPEN",
            A_OKAY => "OKAY",
            A_CLSE => "CLSE",
            A_WRTE => "WRTE",
            A_AUTH => "AUTH",
            _ => "????",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msg_serialize_roundtrip() {
        let data = b"hello";
        let msg = AdbMsg::new(A_CNXN, ADB_VERSION, MAX_PAYLOAD, data);
        let buf = msg.serialize();
        let parsed = AdbMsg::parse(&buf);
        assert_eq!(parsed.command, A_CNXN);
        assert_eq!(parsed.arg0, ADB_VERSION);
        assert_eq!(parsed.arg1, MAX_PAYLOAD);
        assert_eq!(parsed.data_length, 5);
        assert_eq!(parsed.magic, A_CNXN ^ 0xFFFF_FFFF);
        assert!(parsed.validate().is_ok());
    }

    #[test]
    fn msg_magic_validation() {
        let msg = AdbMsg {
            command: A_OPEN,
            arg0: 1,
            arg1: 0,
            data_length: 0,
            data_checksum: 0,
            magic: 0,
        };
        assert!(msg.validate().is_err());
    }

    #[test]
    fn msg_checksum() {
        let data = [0x01, 0x02, 0x03];
        let msg = AdbMsg::new(A_WRTE, 1, 2, &data);
        assert_eq!(msg.data_checksum, 6);
    }

    #[test]
    fn msg_empty_payload() {
        let msg = AdbMsg::new(A_OKAY, 1, 2, &[]);
        assert_eq!(msg.data_length, 0);
        assert_eq!(msg.data_checksum, 0);
    }

    #[test]
    fn cmd_names() {
        assert_eq!(AdbMsg::new(A_CNXN, 0, 0, &[]).cmd_name(), "CNXN");
        assert_eq!(AdbMsg::new(A_OPEN, 0, 0, &[]).cmd_name(), "OPEN");
        assert_eq!(AdbMsg::new(A_OKAY, 0, 0, &[]).cmd_name(), "OKAY");
        assert_eq!(AdbMsg::new(A_CLSE, 0, 0, &[]).cmd_name(), "CLSE");
        assert_eq!(AdbMsg::new(A_WRTE, 0, 0, &[]).cmd_name(), "WRTE");
        assert_eq!(AdbMsg::new(A_AUTH, 0, 0, &[]).cmd_name(), "AUTH");
        assert_eq!(AdbMsg::new(0x1234_5678, 0, 0, &[]).cmd_name(), "????");
    }
}
