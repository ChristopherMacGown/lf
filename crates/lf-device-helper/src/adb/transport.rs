// FunctionFS I/O layer for ADB messages.
// Reads/writes ADB message headers + payloads over bulk endpoint file descriptors.

use crate::adb::{AdbMsg, MAX_PAYLOAD};
use crate::error::{Error, Result};
use std::os::unix::io::RawFd;

/// Transport layer over FunctionFS bulk endpoints.
pub struct Transport {
    pub epin: RawFd,
    pub epout: RawFd,
}

impl Transport {
    /// Send an ADB message header followed by payload data.
    pub fn send_msg(&self, msg: &AdbMsg, data: &[u8]) -> Result<()> {
        let hdr = msg.serialize();
        write_all(self.epin, &hdr)?;
        if !data.is_empty() {
            write_all(self.epin, data)?;
        }
        Ok(())
    }

    /// Receive an ADB message header and payload (blocking).
    pub fn recv_msg(&self) -> Result<(AdbMsg, Vec<u8>)> {
        let mut hdr_buf = [0u8; 24];
        read_exact(self.epout, &mut hdr_buf)?;

        let msg = AdbMsg::parse(&hdr_buf);
        msg.validate()?;

        let mut payload = Vec::new();
        if msg.data_length > 0 {
            if msg.data_length > MAX_PAYLOAD {
                return Err(Error::Protocol(format!(
                    "payload too large: {} > {MAX_PAYLOAD}",
                    msg.data_length
                )));
            }
            payload = vec![0u8; msg.data_length as usize];
            read_exact(self.epout, &mut payload)?;
        }

        Ok((msg, payload))
    }
}

/// Write all bytes to fd, handling short writes.
fn write_all(fd: RawFd, buf: &[u8]) -> Result<()> {
    let mut offset = 0;
    while offset < buf.len() {
        let n = unsafe {
            libc::write(
                fd,
                buf[offset..].as_ptr().cast(),
                buf.len() - offset,
            )
        };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(Error::Io(err));
        }
        offset += n as usize;
    }
    Ok(())
}

/// Read exactly `buf.len()` bytes from fd, handling short reads.
fn read_exact(fd: RawFd, buf: &mut [u8]) -> Result<()> {
    let mut offset = 0;
    while offset < buf.len() {
        let n = unsafe {
            libc::read(
                fd,
                buf[offset..].as_mut_ptr().cast(),
                buf.len() - offset,
            )
        };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(Error::Io(err));
        }
        if n == 0 {
            return Err(Error::Protocol("unexpected EOF on USB endpoint".into()));
        }
        offset += n as usize;
    }
    Ok(())
}
