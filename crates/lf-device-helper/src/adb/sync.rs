// ADB file sync sub-protocol (STAT/LIST/RECV/SEND).
//
// Sync commands arrive as payloads within ADB WRTE messages on a "sync:" stream.
// Each sync frame: 4-byte ASCII tag + 4-byte little-endian length + payload.

use crate::error::{Error, Result};

// Sync protocol command tags
const SYNC_STAT: &[u8; 4] = b"STAT";
const SYNC_LIST: &[u8; 4] = b"LIST";
const SYNC_SEND: &[u8; 4] = b"SEND";
const SYNC_RECV: &[u8; 4] = b"RECV";
const SYNC_DATA: &[u8; 4] = b"DATA";
const SYNC_DONE: &[u8; 4] = b"DONE";
const SYNC_OKAY: &[u8; 4] = b"OKAY";
const SYNC_FAIL: &[u8; 4] = b"FAIL";
const SYNC_DENT: &[u8; 4] = b"DENT";
const SYNC_QUIT: &[u8; 4] = b"QUIT";

/// Maximum chunk size for DATA frames (fits in MAX_PAYLOAD with header).
const SYNC_CHUNK: usize = 4096 - 8;

/// State machine for an active sync session.
pub struct SyncSession {
    /// Accumulated data for in-progress SEND operations.
    send_buf: Vec<u8>,
    /// Target path for in-progress SEND.
    send_path: String,
    /// Target mode for in-progress SEND.
    send_mode: u32,
    /// Whether we're in the middle of a SEND.
    sending: bool,
}

impl SyncSession {
    pub fn new() -> Self {
        Self {
            send_buf: Vec::new(),
            send_path: String::new(),
            send_mode: 0,
            sending: false,
        }
    }

    /// Process a sync frame received as a WRTE payload.
    /// Returns response frames to send back (may be empty, one, or multiple).
    pub fn process(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>> {
        let mut responses = Vec::new();
        let mut pos = 0;

        while pos + 4 <= data.len() {
            let tag = &data[pos..pos + 4];

            // QUIT has no length field
            if tag == SYNC_QUIT {
                return Ok(responses);
            }

            // DATA during SEND has length + payload
            if self.sending && tag == SYNC_DATA {
                if pos + 8 > data.len() {
                    break;
                }
                let len = read_u32_le(&data[pos + 4..]) as usize;
                pos += 8;
                let end = (pos + len).min(data.len());
                self.send_buf.extend_from_slice(&data[pos..end]);
                pos = end;
                continue;
            }

            // DONE during SEND — finalize the file write
            if self.sending && tag == SYNC_DONE {
                pos += 8; // skip tag + timestamp
                match self.finalize_send() {
                    Ok(()) => responses.push(make_okay()),
                    Err(e) => responses.push(make_fail(&e.to_string())),
                }
                self.sending = false;
                continue;
            }

            // All other commands need at least tag + length
            if pos + 8 > data.len() {
                break;
            }
            let len = read_u32_le(&data[pos + 4..]) as usize;
            pos += 8;
            let end = (pos + len).min(data.len());
            let payload = &data[pos..end];
            pos = end;

            match tag {
                t if t == SYNC_STAT => {
                    responses.push(handle_stat(payload));
                }
                t if t == SYNC_LIST => {
                    responses.extend(handle_list(payload));
                }
                t if t == SYNC_RECV => {
                    responses.extend(handle_recv(payload)?);
                }
                t if t == SYNC_SEND => {
                    self.start_send(payload);
                }
                _ => {
                    responses.push(make_fail("unknown sync command"));
                    break;
                }
            }
        }

        Ok(responses)
    }

    /// Begin a SEND operation. Payload is "path,mode".
    fn start_send(&mut self, payload: &[u8]) {
        let s = String::from_utf8_lossy(payload);
        if let Some((path, mode_str)) = s.rsplit_once(',') {
            self.send_path = path.to_string();
            self.send_mode = mode_str.parse().unwrap_or(0o100_644);
        } else {
            self.send_path = s.to_string();
            self.send_mode = 0o100_644;
        }
        self.send_buf.clear();
        self.sending = true;
    }

    /// Write accumulated SEND data to disk.
    fn finalize_send(&self) -> Result<()> {
        use std::io::Write;

        // Create parent directories if needed
        if let Some(parent) = std::path::Path::new(&self.send_path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let mut file = std::fs::File::create(&self.send_path)
            .map_err(|e| Error::Protocol(format!("{}: {e}", self.send_path)))?;
        file.write_all(&self.send_buf)
            .map_err(|e| Error::Protocol(format!("write {}: {e}", self.send_path)))?;

        // Apply permissions (lower 12 bits)
        let mode = self.send_mode & 0o7777;
        let path_c = format!("{}\0", self.send_path);
        #[allow(clippy::cast_possible_truncation)]
        unsafe {
            libc::chmod(path_c.as_ptr().cast(), mode as libc::mode_t);
        }

        Ok(())
    }
}

/// STAT: return mode, size, mtime for a path.
fn handle_stat(payload: &[u8]) -> Vec<u8> {
    let path = String::from_utf8_lossy(payload);
    let path_c = format!("{path}\0");

    let mut st = unsafe { std::mem::zeroed::<libc::stat>() };
    let ret = unsafe { libc::stat(path_c.as_ptr().cast(), &mut st) };

    let mut resp = Vec::with_capacity(16);
    resp.extend_from_slice(SYNC_STAT);
    if ret == 0 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            resp.extend_from_slice(&(st.st_mode as u32).to_le_bytes());
            resp.extend_from_slice(&(st.st_size as u32).to_le_bytes());
            resp.extend_from_slice(&(st.st_mtime as u32).to_le_bytes());
        }
    } else {
        // File not found — zero stat
        resp.extend_from_slice(&0u32.to_le_bytes());
        resp.extend_from_slice(&0u32.to_le_bytes());
        resp.extend_from_slice(&0u32.to_le_bytes());
    }
    resp
}

/// LIST: return DENT entries for a directory, followed by DONE.
fn handle_list(payload: &[u8]) -> Vec<Vec<u8>> {
    let path = String::from_utf8_lossy(payload);
    let mut responses = Vec::new();

    if let Ok(entries) = std::fs::read_dir(path.as_ref()) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_bytes = name.as_encoded_bytes();

            let meta = entry.metadata();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let (mode, size, mtime) = if let Ok(m) = &meta {
                let mode = {
                    use std::os::unix::fs::MetadataExt;
                    m.mode()
                };
                let size = m.len() as u32;
                let mtime = m.modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0u32, |d| d.as_secs() as u32);
                (mode, size, mtime)
            } else {
                (0u32, 0u32, 0u32)
            };

            let mut dent = Vec::with_capacity(20 + name_bytes.len());
            dent.extend_from_slice(SYNC_DENT);
            dent.extend_from_slice(&mode.to_le_bytes());
            dent.extend_from_slice(&size.to_le_bytes());
            dent.extend_from_slice(&mtime.to_le_bytes());
            #[allow(clippy::cast_possible_truncation)]
            dent.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
            dent.extend_from_slice(name_bytes);
            responses.push(dent);
        }
    }

    // End with DONE
    let mut done = Vec::with_capacity(16);
    done.extend_from_slice(SYNC_DONE);
    done.extend_from_slice(&0u32.to_le_bytes());
    done.extend_from_slice(&0u32.to_le_bytes());
    done.extend_from_slice(&0u32.to_le_bytes());
    responses.push(done);

    responses
}

/// RECV: read a file and return DATA chunks followed by DONE.
fn handle_recv(payload: &[u8]) -> Result<Vec<Vec<u8>>> {
    let path = String::from_utf8_lossy(payload);
    let data = std::fs::read(path.as_ref())
        .map_err(|e| Error::Protocol(format!("{path}: {e}")))?;

    let mut responses = Vec::new();
    for chunk in data.chunks(SYNC_CHUNK) {
        let mut frame = Vec::with_capacity(8 + chunk.len());
        frame.extend_from_slice(SYNC_DATA);
        #[allow(clippy::cast_possible_truncation)]
        frame.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        frame.extend_from_slice(chunk);
        responses.push(frame);
    }

    // DONE with zero timestamp
    let mut done = Vec::with_capacity(8);
    done.extend_from_slice(SYNC_DONE);
    done.extend_from_slice(&0u32.to_le_bytes());
    responses.push(done);

    Ok(responses)
}

/// Build a sync OKAY response frame.
fn make_okay() -> Vec<u8> {
    let mut frame = Vec::with_capacity(4);
    frame.extend_from_slice(SYNC_OKAY);
    frame
}

/// Build a sync FAIL response frame with error message.
fn make_fail(msg: &str) -> Vec<u8> {
    let msg_bytes = msg.as_bytes();
    let mut frame = Vec::with_capacity(8 + msg_bytes.len());
    frame.extend_from_slice(SYNC_FAIL);
    #[allow(clippy::cast_possible_truncation)]
    frame.extend_from_slice(&(msg_bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(msg_bytes);
    frame
}

/// Read a u32 from a little-endian byte slice.
fn read_u32_le(data: &[u8]) -> u32 {
    u32::from_le_bytes([data[0], data[1], data[2], data[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_stat_nonexistent() {
        let resp = handle_stat(b"/nonexistent/path/12345");
        assert_eq!(&resp[..4], SYNC_STAT);
        // All zeros for nonexistent file
        assert_eq!(u32::from_le_bytes([resp[4], resp[5], resp[6], resp[7]]), 0);
    }

    #[test]
    fn sync_okay_frame() {
        let frame = make_okay();
        assert_eq!(&frame[..], b"OKAY");
    }

    #[test]
    fn sync_fail_frame() {
        let frame = make_fail("test error");
        assert_eq!(&frame[..4], b"FAIL");
        let len = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
        assert_eq!(len, 10);
        assert_eq!(&frame[8..], b"test error");
    }

    #[test]
    fn sync_session_quit() {
        let mut session = SyncSession::new();
        let responses = session.process(b"QUIT").unwrap();
        assert!(responses.is_empty());
    }
}
