// ADB-over-USB protocol for interactive shell sessions.
//
// Implements the ADB transport protocol directly over USB bulk transfers,
// targeting Rockchip devices (VID 0x2207) running Linux with an ADB gadget.
// Uses shell v1 (raw stream) — no shell_v2 multiplexing.

use crate::error::{Error, Result};
use rusb::{Context, DeviceHandle, UsbContext};
use std::io::{self, Read, Write};
use std::time::Duration;

const ROCKCHIP_VID: u16 = 0x2207;
const ADB_CLASS: u8 = 0xFF;
const ADB_SUBCLASS: u8 = 0x42;
const ADB_PROTOCOL: u8 = 0x01;

// ADB protocol constants
const A_CNXN: u32 = 0x4e58_4e43; // "CNXN"
const A_OPEN: u32 = 0x4e45_504f; // "OPEN"
const A_OKAY: u32 = 0x5941_4b4f; // "OKAY"
const A_CLSE: u32 = 0x4553_4c43; // "CLSE"
const A_WRTE: u32 = 0x4554_5257; // "WRTE"

const ADB_VERSION: u32 = 0x0100_0000;
const MAX_PAYLOAD: u32 = 4096;
const USB_TIMEOUT: Duration = Duration::from_millis(2000);
const USB_READ_TIMEOUT: Duration = Duration::from_millis(100);

enum RecvError {
    Timeout,
    Fatal(String),
}

impl From<RecvError> for Error {
    fn from(e: RecvError) -> Self {
        match e {
            RecvError::Timeout => Self::Protocol("ADB receive timeout".to_string()),
            RecvError::Fatal(s) => Self::Protocol(s),
        }
    }
}

/// 24-byte ADB message header (all fields little-endian).
struct AdbMsg {
    command: u32,
    arg0: u32,
    arg1: u32,
    data_length: u32,
    data_checksum: u32,
    magic: u32,
}

impl AdbMsg {
    fn new(command: u32, arg0: u32, arg1: u32, data: &[u8]) -> Self {
        let checksum = data.iter().fold(0u32, |acc, &b| acc.wrapping_add(u32::from(b)));
        #[allow(clippy::cast_possible_truncation)] // Safe: ADB protocol limits payload to MAX_PAYLOAD (4096)
        Self {
            command,
            arg0,
            arg1,
            data_length: data.len() as u32,
            data_checksum: checksum,
            magic: command ^ 0xFF_FFFFFF,
        }
    }

    fn serialize(&self) -> [u8; 24] {
        let mut buf = [0u8; 24];
        buf[0..4].copy_from_slice(&self.command.to_le_bytes());
        buf[4..8].copy_from_slice(&self.arg0.to_le_bytes());
        buf[8..12].copy_from_slice(&self.arg1.to_le_bytes());
        buf[12..16].copy_from_slice(&self.data_length.to_le_bytes());
        buf[16..20].copy_from_slice(&self.data_checksum.to_le_bytes());
        buf[20..24].copy_from_slice(&self.magic.to_le_bytes());
        buf
    }

    const fn parse(buf: &[u8; 24]) -> Self {
        Self {
            command: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            arg0: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            arg1: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            data_length: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            data_checksum: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            magic: u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
        }
    }

    fn validate(&self) -> Result<()> {
        if self.command ^ self.magic != 0xFF_FFFFFF {
            return Err(Error::Protocol(format!(
                "ADB message magic mismatch: cmd=0x{:08x} magic=0x{:08x}",
                self.command, self.magic
            )));
        }
        Ok(())
    }

    const fn cmd_name(&self) -> &'static str {
        match self.command {
            A_CNXN => "CNXN",
            A_OPEN => "OPEN",
            A_OKAY => "OKAY",
            A_CLSE => "CLSE",
            A_WRTE => "WRTE",
            _ => "????",
        }
    }
}

pub struct AdbConn {
    handle: DeviceHandle<Context>,
    iface: u8,
    epin: u8,
    epout: u8,
}

impl AdbConn {
    /// Find and open an ADB device (VID 0x2207, ADB interface class 0xFF/0x42/0x01).
    pub fn open(path_filter: Option<&str>, serial_filter: Option<&str>) -> Result<Self> {
        let ctx = Context::new().map_err(|e| format!("Failed to init libusb: {e}"))?;

        for device in ctx
            .devices()
            .map_err(|e| format!("Failed to list USB devices: {e}"))?
            .iter()
        {
            let desc = match device.device_descriptor() {
                Ok(d) => d,
                Err(_) => continue,
            };

            if desc.vendor_id() != ROCKCHIP_VID {
                continue;
            }

            // Check path filter
            if let Some(path) = path_filter
                && crate::usb_protocol::usb_path(&device) != path {
                    continue;
                }

            let handle = match device.open() {
                Ok(h) => h,
                Err(_) => continue,
            };

            // Check serial prefix filter
            if let Some(filter) = serial_filter {
                let serial_match = handle
                    .read_languages(Duration::from_millis(200))
                    .ok()
                    .and_then(|langs| langs.first().copied())
                    .and_then(|lang| {
                        handle
                            .read_serial_number_string(lang, &desc, Duration::from_millis(200))
                            .ok()
                    })
                    .is_some_and(|s| s.starts_with(filter));
                if !serial_match {
                    continue;
                }
            }

            // Find ADB interface
            let config = match device.active_config_descriptor() {
                Ok(c) => c,
                Err(_) => continue,
            };

            for interface in config.interfaces() {
                for setting in interface.descriptors() {
                    if setting.class_code() == ADB_CLASS
                        && setting.sub_class_code() == ADB_SUBCLASS
                        && setting.protocol_code() == ADB_PROTOCOL
                    {
                        let mut epin = None;
                        let mut epout = None;
                        for ep in setting.endpoint_descriptors() {
                            if ep.transfer_type() == rusb::TransferType::Bulk {
                                match ep.direction() {
                                    rusb::Direction::In => epin = Some(ep.address()),
                                    rusb::Direction::Out => epout = Some(ep.address()),
                                }
                            }
                        }

                        let epin = match epin {
                            Some(e) => e,
                            None => continue,
                        };
                        let epout = match epout {
                            Some(e) => e,
                            None => continue,
                        };

                        let iface = interface.number();

                        // Detach kernel driver if active (Linux only; no-op on macOS)
                        if handle.kernel_driver_active(iface).unwrap_or(false) {
                            let _ = handle.detach_kernel_driver(iface);
                        }
                        handle
                            .claim_interface(iface)
                            .map_err(|e| format!("Failed to claim ADB interface: {e}"))?;

                        return Ok(Self {
                            handle,
                            iface,
                            epin,
                            epout,
                        });
                    }
                }
            }
        }

        Err(Error::Device("No ADB device found. Is the device booted and connected?".to_string()))
    }

    fn send_msg(&self, msg: &AdbMsg, data: &[u8]) -> Result<()> {
        let hdr = msg.serialize();
        self.handle
            .write_bulk(self.epout, &hdr, USB_TIMEOUT)
            .map_err(|e| Error::Protocol(format!("ADB send header failed: {e}")))?;
        if !data.is_empty() {
            self.handle
                .write_bulk(self.epout, data, USB_TIMEOUT)
                .map_err(|e| Error::Protocol(format!("ADB send payload failed: {e}")))?;
        }
        Ok(())
    }

    fn recv_msg(&self, timeout: Duration) -> std::result::Result<(AdbMsg, Vec<u8>), RecvError> {
        let mut hdr_buf = [0u8; 24];
        let n = match self.handle.read_bulk(self.epin, &mut hdr_buf, timeout) {
            Ok(n) => n,
            Err(rusb::Error::Timeout) => return Err(RecvError::Timeout),
            Err(e) => return Err(RecvError::Fatal(format!("ADB recv header failed: {e}"))),
        };
        if n < 24 {
            return Err(RecvError::Fatal(format!("ADB short header: got {n} bytes")));
        }

        let msg = AdbMsg::parse(&hdr_buf);
        msg.validate().map_err(|e| RecvError::Fatal(e.to_string()))?;

        let mut payload = Vec::new();
        if msg.data_length > 0 {
            payload = vec![0u8; msg.data_length as usize];
            let mut offset = 0;
            while offset < payload.len() {
                let n = self
                    .handle
                    .read_bulk(self.epin, &mut payload[offset..], USB_TIMEOUT)
                    .map_err(|e| RecvError::Fatal(format!("ADB recv payload failed: {e}")))?;
                offset += n;
            }
        }

        Ok((msg, payload))
    }

    /// Perform CNXN handshake. Drains stale messages from prior sessions.
    fn connect(&self) -> Result<()> {
        let banner = b"host::\0";
        let msg = AdbMsg::new(A_CNXN, ADB_VERSION, MAX_PAYLOAD, banner);
        self.send_msg(&msg, banner)?;

        // The device may send stale WRTE/CLSE from a prior session before
        // responding with CNXN. Drain until we get it (5 retries = ~10s max).
        for _ in 0..5 {
            let (resp, _) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            if resp.command == A_CNXN {
                // Drain any remaining stale messages with a short timeout
                loop {
                    match self.recv_msg(Duration::from_millis(50)) {
                        Ok((msg, _)) if msg.command != A_CNXN => continue,
                        _ => break,
                    }
                }
                return Ok(());
            }
        }
        Err(Error::Protocol("ADB not responding (is adbd running on the device?)".to_string()))
    }

    /// Open a named stream, returns (`local_id`, `remote_id`).
    fn open_stream(&self, dest: &str) -> Result<(u32, u32)> {
        let local_id: u32 = 1;
        let dest_bytes = format!("{dest}\0");
        let dest_bytes = dest_bytes.as_bytes();
        let msg = AdbMsg::new(A_OPEN, local_id, 0, dest_bytes);
        self.send_msg(&msg, dest_bytes)?;

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Protocol(format!("Timeout opening stream '{dest}'")));
            }
            let (resp, _) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            match resp.command {
                A_OKAY if resp.arg1 == local_id => return Ok((local_id, resp.arg0)),
                A_CLSE if resp.arg1 == local_id => {
                    return Err(Error::Protocol(format!("Device closed stream '{dest}' immediately")));
                }
                _ => continue,
            }
        }
    }

    /// Run a command and collect stdout. Returns output bytes.
    pub fn run_command(&self, cmd: &str) -> Result<Vec<u8>> {
        self.connect()?;
        self.run_command_inner(cmd)
    }

    /// Push a file to the device via ADB sync protocol (binary-safe).
    pub fn push_file(&self, data: &[u8], remote_path: &str) -> Result<()> {
        self.connect()?;
        let (local_id, remote_id) = self.open_stream("sync:")?;

        let deadline = std::time::Instant::now() + Duration::from_secs(30);

        // SEND: path,mode
        let path_mode = format!("{remote_path},0755");
        let mut send_req = Vec::with_capacity(8 + path_mode.len());
        send_req.extend_from_slice(b"SEND");
        #[allow(clippy::cast_possible_truncation)] // Safe: path_mode is a file path string, max few KB
        send_req.extend_from_slice(&(path_mode.len() as u32).to_le_bytes());
        send_req.extend_from_slice(path_mode.as_bytes());
        self.sync_wrte(&send_req, local_id, remote_id, deadline)?;

        // DATA chunks (sync header = 8 bytes, fits in MAX_PAYLOAD)
        let chunk_size = MAX_PAYLOAD as usize - 8;
        let mut offset = 0;
        while offset < data.len() {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Protocol("Timeout pushing file".to_string()));
            }
            let end = std::cmp::min(offset + chunk_size, data.len());
            let chunk = &data[offset..end];
            let mut data_msg = Vec::with_capacity(8 + chunk.len());
            data_msg.extend_from_slice(b"DATA");
            #[allow(clippy::cast_possible_truncation)] // Safe: chunk bounded by MAX_PAYLOAD - 8 (4088 bytes)
            data_msg.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            data_msg.extend_from_slice(chunk);
            self.sync_wrte(&data_msg, local_id, remote_id, deadline)?;
            offset = end;
        }

        // DONE (mtime=0)
        let mut done_msg = Vec::with_capacity(8);
        done_msg.extend_from_slice(b"DONE");
        done_msg.extend_from_slice(&0u32.to_le_bytes());
        self.sync_wrte(&done_msg, local_id, remote_id, deadline)?;

        // Read sync response (OKAY or FAIL) from device WRTE
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Protocol("Timeout waiting for sync response".to_string()));
            }
            let (msg, payload) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            match msg.command {
                A_WRTE => {
                    let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                    self.send_msg(&okay, &[])?;
                    if payload.len() >= 4 {
                        if &payload[..4] == b"OKAY" {
                            break;
                        } else if &payload[..4] == b"FAIL" && payload.len() >= 8 {
                            let msg_len =
                                u32::from_le_bytes(payload[4..8].try_into()?) as usize;
                            let err = String::from_utf8_lossy(
                                &payload[8..std::cmp::min(8 + msg_len, payload.len())],
                            );
                            return Err(Error::Protocol(format!("Sync push failed: {err}")));
                        }
                    }
                }
                A_CLSE => return Err(Error::Protocol("Device closed sync stream".to_string())),
                _ => {}
            }
        }

        // Close sync stream
        let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
        let _ = self.send_msg(&clse, &[]);

        Ok(())
    }

    /// Send a WRTE on the ADB stream and wait for OKAY (with deadline).
    fn sync_wrte(
        &self,
        payload: &[u8],
        local_id: u32,
        remote_id: u32,
        deadline: std::time::Instant,
    ) -> Result<()> {
        let wrte = AdbMsg::new(A_WRTE, local_id, remote_id, payload);
        self.send_msg(&wrte, payload)?;
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Protocol("Timeout in sync write".to_string()));
            }
            let (msg, _) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            match msg.command {
                A_OKAY => return Ok(()),
                A_CLSE => return Err(Error::Protocol("Device closed stream during sync".to_string())),
                _ => {}
            }
        }
    }

    /// Run a command on an already-connected session. Collects stdout.
    fn run_command_inner(&self, cmd: &str) -> Result<Vec<u8>> {
        let (local_id, remote_id) = self.open_stream(&format!("shell:{cmd}"))?;

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut output = Vec::new();
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Protocol(format!("Timeout running command: {cmd}")));
            }
            let (msg, payload) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            match msg.command {
                A_WRTE => {
                    output.extend_from_slice(&payload);
                    let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                    self.send_msg(&okay, &[])?;
                }
                A_OKAY => {}
                A_CLSE => break,
                _ => {}
            }
        }

        let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
        let _ = self.send_msg(&clse, &[]);
        Ok(output)
    }

    /// Run an interactive shell session with terminal raw mode.
    ///
    /// All USB I/O happens on the main thread. A separate thread reads
    /// stdin and sends data via a channel to avoid endpoint races.
    pub fn run_shell(self) -> Result<()> {
        self.connect()?;
        let (local_id, remote_id) = self.open_stream("shell:")?;

        // Enter raw mode only if stdin is a tty
        let tty = is_tty();
        let orig_termios = if tty {
            Some(
                terminal_raw_mode()
                    .map_err(|e| format!("Failed to set terminal raw mode: {e}"))?,
            )
        } else {
            None
        };

        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();

        // Stdin reader thread — just reads and sends to channel.
        // In raw mode, Ctrl-D (0x04) doesn't produce EOF — it's just a byte.
        // Detect it and close the channel so the main loop knows to CLSE.
        let stdin_thread = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let stdin = io::stdin();
            let mut stdin = stdin.lock();
            loop {
                let n = match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                if tty {
                    // In raw mode, check for Ctrl-D (EOT) to close session
                    if buf[..n].contains(&0x04) {
                        break;
                    }
                }
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });

        // Main loop: all USB I/O on this thread
        let stdout = io::stdout();
        let mut stdout = stdout.lock();
        let mut pending_okay = false; // waiting for OKAY after our WRTE
        let mut stdin_closed = false;
        let mut clse_sent = false;
        let mut idle_count: u32 = 0; // consecutive timeouts after stdin EOF

        loop {
            // Try to send stdin data if we're not waiting for OKAY
            if !pending_okay && !stdin_closed {
                match rx.try_recv() {
                    Ok(data) => {
                        let msg = AdbMsg::new(A_WRTE, local_id, remote_id, &data);
                        if self.send_msg(&msg, &data).is_err() {
                            break;
                        }
                        pending_okay = true;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        stdin_closed = true;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }

            // After stdin EOF, close the stream. In tty mode (Ctrl-D),
            // close immediately. In pipe mode, wait for device to go idle
            // so remaining output can arrive.
            let idle_threshold = if tty { 0 } else { 10 };
            if stdin_closed && !pending_okay && !clse_sent && idle_count >= idle_threshold {
                let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
                let _ = self.send_msg(&clse, &[]);
                clse_sent = true;
            }

            // Read from device (short timeout so we can check stdin channel)
            let (msg, payload) = match self.recv_msg(USB_READ_TIMEOUT) {
                Ok(r) => {
                    idle_count = 0;
                    r
                }
                Err(RecvError::Timeout) => {
                    if stdin_closed && !pending_okay {
                        idle_count += 1;
                    }
                    continue;
                }
                Err(RecvError::Fatal(_)) => break,
            };

            match msg.command {
                A_WRTE => {
                    let _ = stdout.write_all(&payload);
                    let _ = stdout.flush();
                    let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                    if self.send_msg(&okay, &[]).is_err() {
                        break;
                    }
                }
                A_OKAY => {
                    pending_okay = false;
                }
                A_CLSE => break,
                _ => {}
            }
        }

        // Send CLSE if we haven't already (e.g. device closed first)
        if !clse_sent {
            let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
            let _ = self.send_msg(&clse, &[]);
        }

        // Restore terminal
        if let Some(termios) = orig_termios {
            terminal_restore(termios);
        }

        let _ = self.handle.release_interface(self.iface);
        drop(rx);
        let _ = stdin_thread.join();
        Ok(())
    }
}

// -- Terminal raw mode via libc --

#[cfg(unix)]
fn is_tty() -> bool {
    unsafe { libc::isatty(libc::STDIN_FILENO) != 0 }
}

#[cfg(unix)]
fn terminal_raw_mode() -> std::result::Result<libc::termios, io::Error> {
    use std::mem::MaybeUninit;

    unsafe {
        let fd = libc::STDIN_FILENO;
        let mut orig = MaybeUninit::<libc::termios>::uninit();
        if libc::tcgetattr(fd, orig.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        let orig = orig.assume_init();

        let mut raw = orig;
        // Input: no ICRNL, no IXON, no ISTRIP, no INPCK
        raw.c_iflag &= !(libc::ICRNL | libc::IXON | libc::ISTRIP | libc::INPCK | libc::BRKINT);
        // Output: no post-processing
        raw.c_oflag &= !libc::OPOST;
        // Local: no echo, no canonical, no signals, no extended
        raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::ISIG | libc::IEXTEN);
        // Read returns after 1 byte, no timeout
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;

        if libc::tcsetattr(fd, libc::TCSAFLUSH, &raw const raw) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(orig)
    }
}

#[cfg(unix)]
fn terminal_restore(orig: libc::termios) {
    unsafe {
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &raw const orig);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn adb_msg_serialize_roundtrip() {
        let data = b"hello";
        let msg = AdbMsg::new(A_CNXN, 0x01_000_000, 4096, data);
        let buf = msg.serialize();
        let parsed = AdbMsg::parse(&buf);
        assert_eq!(parsed.command, A_CNXN);
        assert_eq!(parsed.arg0, 0x01_000_000);
        assert_eq!(parsed.arg1, 4096);
        assert_eq!(parsed.data_length, 5);
        assert_eq!(parsed.magic, A_CNXN ^ 0xFF_FFFFFF);
        parsed.validate().expect("CNXN message should pass validation");
    }

    #[test]
    fn adb_msg_magic_validation() {
        let msg = AdbMsg {
            command: A_OPEN,
            arg0: 1,
            arg1: 0,
            data_length: 0,
            data_checksum: 0,
            magic: 0, // wrong
        };
        assert!(msg.validate().is_err());
    }

    #[test]
    fn adb_msg_checksum() {
        let data = [0x01, 0x02, 0x03];
        let msg = AdbMsg::new(A_WRTE, 1, 2, &data);
        assert_eq!(msg.data_checksum, 6); // 1 + 2 + 3
    }

    #[test]
    fn adb_msg_empty_payload() {
        let msg = AdbMsg::new(A_OKAY, 1, 2, &[]);
        assert_eq!(msg.data_length, 0);
        assert_eq!(msg.data_checksum, 0);
    }

    #[test]
    fn adb_cmd_names() {
        assert_eq!(AdbMsg::new(A_CNXN, 0, 0, &[]).cmd_name(), "CNXN");
        assert_eq!(AdbMsg::new(A_OPEN, 0, 0, &[]).cmd_name(), "OPEN");
        assert_eq!(AdbMsg::new(A_OKAY, 0, 0, &[]).cmd_name(), "OKAY");
        assert_eq!(AdbMsg::new(A_CLSE, 0, 0, &[]).cmd_name(), "CLSE");
        assert_eq!(AdbMsg::new(A_WRTE, 0, 0, &[]).cmd_name(), "WRTE");
        assert_eq!(AdbMsg::new(0x12_345_678, 0, 0, &[]).cmd_name(), "????");
    }
}
