// ADB-over-USB protocol for interactive shell sessions.
//
// Implements the ADB transport protocol directly over USB bulk transfers,
// targeting Rockchip devices (VID 0x2207) running Linux with an ADB gadget.
// Uses shell v1 (raw stream) — no shell_v2 multiplexing.

use crate::error::{Error, Result};
use crate::protocol::rockusb::ROCKCHIP_VID;
use rusb::{Context, DeviceHandle, UsbContext};
use std::io::{self, Read};
use std::time::Duration;
const ADB_CLASS: u8 = 0xFF;
const ADB_SUBCLASS: u8 = 0x42;
const ADB_PROTOCOL: u8 = 0x01;

// ADB protocol constants
const A_CNXN: u32 = u32::from_le_bytes(*b"CNXN");
const A_OPEN: u32 = u32::from_le_bytes(*b"OPEN");
const A_OKAY: u32 = u32::from_le_bytes(*b"OKAY");
const A_CLSE: u32 = u32::from_le_bytes(*b"CLSE");
const A_WRTE: u32 = u32::from_le_bytes(*b"WRTE");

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
        debug_assert!(
            data.len() <= MAX_PAYLOAD as usize,
            "ADB payload {} exceeds MAX_PAYLOAD {MAX_PAYLOAD}",
            data.len()
        );
        let checksum = data
            .iter()
            .fold(0u32, |acc, &b| acc.wrapping_add(u32::from(b)));
        #[allow(clippy::cast_possible_truncation)]
        // Safe: ADB protocol limits payload to MAX_PAYLOAD (4096);
        // caller-enforced, checked by debug_assert above.
        Self {
            command,
            arg0,
            arg1,
            data_length: data.len() as u32,
            data_checksum: checksum,
            magic: command ^ 0xFFFF_FFFF,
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
        if self.command ^ self.magic != 0xFFFF_FFFF {
            return Err(Error::Protocol(format!(
                "ADB message magic mismatch: cmd=0x{:08x} magic=0x{:08x}",
                self.command, self.magic
            )));
        }
        Ok(())
    }

    #[cfg(test)]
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

// Typestate markers (zero-sized types)
pub struct Disconnected;
pub struct Connected;

pub struct AdbConn<State = Disconnected> {
    handle: DeviceHandle<Context>,
    iface: u8,
    epin: u8,
    epout: u8,
    _state: std::marker::PhantomData<State>,
}

// Disconnected state: Can open device and connect
impl AdbConn<Disconnected> {
    /// Find and open an ADB device (VID 0x2207, ADB interface class 0xFF/0x42/0x01).
    pub fn open(path_filter: Option<&str>, serial_filter: Option<&str>) -> Result<Self> {
        let ctx =
            Context::new().map_err(|e| Error::Device(format!("Failed to init libusb: {e}")))?;

        for device in ctx
            .devices()
            .map_err(|e| Error::Device(format!("Failed to list USB devices: {e}")))?
            .iter()
        {
            let Ok(desc) = device.device_descriptor() else {
                continue;
            };

            if desc.vendor_id() != ROCKCHIP_VID {
                continue;
            }

            // Check path filter
            if let Some(path) = path_filter
                && crate::protocol::rockusb::usb_path(&device) != path
            {
                continue;
            }

            let Ok(handle) = device.open() else { continue };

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
            let Ok(config) = device.active_config_descriptor() else {
                continue;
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

                        let Some(epin) = epin else { continue };
                        let Some(epout) = epout else { continue };

                        let iface = interface.number();

                        // Detach kernel driver if active (Linux only; no-op on macOS)
                        if handle.kernel_driver_active(iface).unwrap_or(false) {
                            let _ = handle.detach_kernel_driver(iface);
                        }
                        handle.claim_interface(iface).map_err(|e| {
                            Error::Device(format!("Failed to claim ADB interface: {e}"))
                        })?;

                        return Ok(Self {
                            handle,
                            iface,
                            epin,
                            epout,
                            _state: std::marker::PhantomData,
                        });
                    }
                }
            }
        }

        Err(Error::Device(
            "No ADB device found. Is the device booted and connected?".to_string(),
        ))
    }

    /// Perform CNXN handshake and transition to Connected state.
    pub fn connect(self) -> Result<AdbConn<Connected>> {
        let banner = b"host::\0";
        let msg = AdbMsg::new(A_CNXN, ADB_VERSION, MAX_PAYLOAD, banner);
        self.send_msg(&msg, banner)?;

        // The device may send stale WRTE/CLSE from a prior session before
        // responding with CNXN. Drain until we get it (5 retries = ~10s max).
        //
        // IMPORTANT: We must OKAY any stale WRTEs. The device's old code does
        // a blocking recv_msg() after each WRTE — if we don't respond, the
        // device blocks and its event loop stalls, consuming messages meant
        // for new streams.
        for _ in 0..5 {
            let (resp, _) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            if resp.command == A_CNXN {
                // Drain any remaining stale messages with a short timeout.
                // OKAY stale WRTEs so the device doesn't block.
                loop {
                    match self.recv_msg(Duration::from_millis(100)) {
                        Ok((msg, _)) if msg.command == A_WRTE => {
                            let okay = AdbMsg::new(A_OKAY, 0, msg.arg0, &[]);
                            let _ = self.send_msg(&okay, &[]);
                        }
                        Ok((msg, _)) if msg.command != A_CNXN => {}
                        _ => break,
                    }
                }
                // Transition to Connected state
                return Ok(AdbConn {
                    handle: self.handle,
                    iface: self.iface,
                    epin: self.epin,
                    epout: self.epout,
                    _state: std::marker::PhantomData,
                });
            }
            // Stale message before CNXN — OKAY any WRTEs
            if resp.command == A_WRTE {
                let okay = AdbMsg::new(A_OKAY, 0, resp.arg0, &[]);
                let _ = self.send_msg(&okay, &[]);
            }
        }
        Err(Error::Protocol(
            "ADB not responding (is adbd running on the device?)".to_string(),
        ))
    }
}

// Methods available in all states
impl<State> AdbConn<State> {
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
        msg.validate()
            .map_err(|e| RecvError::Fatal(e.to_string()))?;

        let mut payload = Vec::new();
        if msg.data_length > 0 {
            if msg.data_length > MAX_PAYLOAD {
                return Err(RecvError::Fatal(format!(
                    "ADB payload too large: {} bytes (max {MAX_PAYLOAD})",
                    msg.data_length
                )));
            }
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
}

// Connected state: Can open streams and run commands
impl AdbConn<Connected> {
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
                    return Err(Error::Protocol(format!(
                        "Device closed stream '{dest}' immediately"
                    )));
                }
                // OKAY stale WRTEs so the device doesn't block
                A_WRTE => {
                    let okay = AdbMsg::new(A_OKAY, 0, resp.arg0, &[]);
                    let _ = self.send_msg(&okay, &[]);
                }
                _ => {}
            }
        }
    }

    /// Run a command and collect stdout. Returns output bytes.
    /// (Connection already established in Connected state)
    pub fn run_command(&self, cmd: &str) -> Result<Vec<u8>> {
        self.run_command_inner(cmd)
    }

    /// Push a file to the device via ADB sync protocol (mode 0755).
    ///
    /// Uses the SYNC service: opens a "sync:" stream, then sends
    /// SEND → DATA chunks → DONE, and waits for OKAY/FAIL.
    pub fn push_file(&self, data: &[u8], remote_path: &str) -> Result<()> {
        self.push_file_with_mode(data, remote_path, 0o100_755)
    }

    /// Push a file with an explicit Unix permission mode.
    pub fn push_file_with_mode(&self, data: &[u8], remote_path: &str, mode: u32) -> Result<()> {
        // ADB sync protocol commands (4-byte ASCII)
        const SYNC_SEND: &[u8; 4] = b"SEND";
        const SYNC_DATA: &[u8; 4] = b"DATA";
        const SYNC_DONE: &[u8; 4] = b"DONE";
        const SYNC_OKAY: &[u8; 4] = b"OKAY";
        const SYNC_FAIL: &[u8; 4] = b"FAIL";
        // Each DATA frame = 8-byte header + payload, sent as a single WRTE.
        // Must fit within MAX_PAYLOAD (4096) to avoid crashing adbd.
        const SYNC_CHUNK: usize = MAX_PAYLOAD as usize - 8;

        let (local_id, remote_id) = self.open_stream("sync:")?;

        // Helper: write a sync frame into the WRTE stream
        let send_sync = |tag: &[u8; 4], payload: &[u8]| -> Result<()> {
            let mut frame = Vec::with_capacity(8 + payload.len());
            frame.extend_from_slice(tag);
            #[allow(clippy::cast_possible_truncation)]
            frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            frame.extend_from_slice(payload);

            let msg = AdbMsg::new(A_WRTE, local_id, remote_id, &frame);
            self.send_msg(&msg, &frame)?;

            // Wait for OKAY acknowledgement from transport layer
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if std::time::Instant::now() >= deadline {
                    return Err(Error::Protocol("Timeout waiting for WRTE ack".to_string()));
                }
                let (resp, _) = match self.recv_msg(USB_TIMEOUT) {
                    Ok(r) => r,
                    Err(RecvError::Timeout) => continue,
                    Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
                };
                if resp.command == A_OKAY && resp.arg0 == remote_id {
                    return Ok(());
                }
                // OKAY stale WRTEs from other streams
                if resp.command == A_WRTE && resp.arg0 != remote_id {
                    let okay = AdbMsg::new(A_OKAY, 0, resp.arg0, &[]);
                    let _ = self.send_msg(&okay, &[]);
                }
            }
        };

        // SEND: "path,mode"
        let send_arg = format!("{remote_path},{mode}");
        send_sync(SYNC_SEND, send_arg.as_bytes())?;

        // DATA: file contents in chunks
        for chunk in data.chunks(SYNC_CHUNK) {
            send_sync(SYNC_DATA, chunk)?;
        }

        // DONE: timestamp (0 = let device use current time)
        let done_payload = 0u32.to_le_bytes();
        // DONE frame is tag + u32 timestamp (no length-prefixed payload)
        let mut done_frame = Vec::with_capacity(8);
        done_frame.extend_from_slice(SYNC_DONE);
        done_frame.extend_from_slice(&done_payload);
        let msg = AdbMsg::new(A_WRTE, local_id, remote_id, &done_frame);
        self.send_msg(&msg, &done_frame)?;

        // Wait for sync-level OKAY or FAIL (arrives as WRTE payload)
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Protocol(
                    "Timeout waiting for sync response".to_string(),
                ));
            }
            let (resp, payload) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            match resp.command {
                A_WRTE if resp.arg0 == remote_id => {
                    // Ack the WRTE
                    let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                    self.send_msg(&okay, &[])?;

                    if payload.len() >= 4 {
                        let tag = &payload[..4];
                        // OKAY response is just 4 bytes (no length field)
                        if tag == SYNC_OKAY {
                            break;
                        }
                        // FAIL response has a length + error message
                        if tag == SYNC_FAIL && payload.len() >= 8 {
                            let err_len = u32::from_le_bytes([
                                payload[4], payload[5], payload[6], payload[7],
                            ]) as usize;
                            let err_len = err_len.min(payload.len().saturating_sub(8));
                            let err_msg = if err_len > 0 {
                                String::from_utf8_lossy(&payload[8..8 + err_len]).to_string()
                            } else {
                                "unknown error".to_string()
                            };
                            return Err(Error::Protocol(format!("ADB push failed: {err_msg}")));
                        }
                    }
                }
                // Stale WRTE from another stream — OKAY so device unblocks
                A_WRTE => {
                    let okay = AdbMsg::new(A_OKAY, 0, resp.arg0, &[]);
                    let _ = self.send_msg(&okay, &[]);
                }
                A_CLSE if resp.arg0 == remote_id => {
                    return Err(Error::Protocol("Stream closed during push".to_string()));
                }
                _ => {} // A_OKAY (transport ack), stale CLSE, etc.
            }
        }

        // Close the sync stream
        let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
        let _ = self.send_msg(&clse, &[]);

        Ok(())
    }

    /// Pull a file from the device via ADB sync protocol.
    ///
    /// Opens a "sync:" stream, sends RECV with the remote path, then
    /// reads DATA chunks until DONE. Returns the file contents.
    /// Fails if the file exceeds 64 MB to prevent unbounded memory growth.
    pub fn pull_file(&self, remote_path: &str) -> Result<Vec<u8>> {
        const SYNC_RECV: &[u8; 4] = b"RECV";
        const SYNC_DATA: &[u8; 4] = b"DATA";
        const SYNC_DONE: &[u8; 4] = b"DONE";
        const SYNC_FAIL: &[u8; 4] = b"FAIL";
        const MAX_FILE_SIZE: usize = 64 * 1024 * 1024; // 64 MB

        let (local_id, remote_id) = self.open_stream("sync:")?;

        // Send RECV request
        let path_bytes = remote_path.as_bytes();
        let mut frame = Vec::with_capacity(8 + path_bytes.len());
        frame.extend_from_slice(SYNC_RECV);
        #[allow(clippy::cast_possible_truncation)]
        frame.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
        frame.extend_from_slice(path_bytes);

        let msg = AdbMsg::new(A_WRTE, local_id, remote_id, &frame);
        self.send_msg(&msg, &frame)?;

        // Collect response: DATA chunks until DONE or FAIL
        let mut file_data = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Protocol(
                    "Timeout waiting for sync response".to_string(),
                ));
            }
            let (resp, payload) = match self.recv_msg(USB_TIMEOUT) {
                Ok(r) => r,
                Err(RecvError::Timeout) => continue,
                Err(RecvError::Fatal(e)) => return Err(Error::Protocol(e)),
            };
            match resp.command {
                A_WRTE if resp.arg0 == remote_id => {
                    // Ack the transport WRTE
                    let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                    self.send_msg(&okay, &[])?;

                    // Parse sync frames from the payload — may contain multiple
                    let mut pos = 0;
                    while pos + 8 <= payload.len() {
                        let tag = &payload[pos..pos + 4];
                        let len = u32::from_le_bytes([
                            payload[pos + 4],
                            payload[pos + 5],
                            payload[pos + 6],
                            payload[pos + 7],
                        ]) as usize;
                        pos += 8;

                        if tag == SYNC_DATA {
                            let end = (pos + len).min(payload.len());
                            file_data.extend_from_slice(&payload[pos..end]);
                            if file_data.len() > MAX_FILE_SIZE {
                                return Err(Error::Protocol(format!(
                                    "ADB pull aborted: file exceeds {MAX_FILE_SIZE} byte limit"
                                )));
                            }
                            pos = end;
                        } else if tag == SYNC_DONE {
                            // Close stream and return
                            let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
                            let _ = self.send_msg(&clse, &[]);
                            return Ok(file_data);
                        } else if tag == SYNC_FAIL {
                            let end = (pos + len).min(payload.len());
                            let err_msg = String::from_utf8_lossy(&payload[pos..end]).to_string();
                            return Err(Error::Protocol(format!("ADB pull failed: {err_msg}")));
                        } else {
                            break;
                        }
                    }
                }
                // Stale WRTE from another stream — OKAY so device unblocks
                A_WRTE => {
                    let okay = AdbMsg::new(A_OKAY, 0, resp.arg0, &[]);
                    let _ = self.send_msg(&okay, &[]);
                }
                A_CLSE if resp.arg0 == remote_id => {
                    return Err(Error::Protocol("Stream closed during pull".to_string()));
                }
                _ => {} // A_OKAY (transport ack), stale CLSE, etc.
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
                A_WRTE if msg.arg0 == remote_id => {
                    output.extend_from_slice(&payload);
                    let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                    self.send_msg(&okay, &[])?;
                }
                // Stale WRTE from a different stream — OKAY it so the device
                // doesn't block, but discard the data.
                A_WRTE => {
                    let okay = AdbMsg::new(A_OKAY, 0, msg.arg0, &[]);
                    let _ = self.send_msg(&okay, &[]);
                }
                A_CLSE if msg.arg0 == remote_id => break,
                _ => {} // stale CLSE, A_OKAY, etc.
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
    #[allow(clippy::too_many_lines)]
    pub fn run_shell(self) -> Result<()> {
        // Shell session state machine.
        //
        // Transitions: Active → Pending → Active (normal data flow)
        //              Active → Draining → Closing (stdin EOF, pipe mode)
        //              Active → Closing (stdin EOF, tty mode — immediate)
        //              Any state → break loop (device sends CLSE or fatal error)
        enum State {
            Active,
            Pending,
            Draining(u32),
            Closing,
        }

        let (local_id, remote_id) = self.open_stream("shell:")?;

        // Enter raw mode only if stdin is a tty
        let tty = is_tty();
        let orig_termios = if tty {
            Some(
                terminal_raw_mode()
                    .map_err(|e| Error::Config(format!("Failed to set terminal raw mode: {e}")))?,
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
                if tty && buf[..n].contains(&0x04) {
                    break;
                }
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });

        // Main loop: all USB I/O on this thread
        let mut state = State::Active;

        loop {
            // Try to send stdin data (only when Active — not pending OKAY)
            if matches!(state, State::Active) {
                match rx.try_recv() {
                    Ok(data) => {
                        let msg = AdbMsg::new(A_WRTE, local_id, remote_id, &data);
                        if self.send_msg(&msg, &data).is_err() {
                            break;
                        }
                        state = State::Pending;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        if tty {
                            // TTY mode: close immediately on Ctrl-D / stdin EOF
                            let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
                            let _ = self.send_msg(&clse, &[]);
                            state = State::Closing;
                        } else {
                            // Pipe mode: wait for device output to settle
                            state = State::Draining(0);
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }

            // Pipe mode: after enough idle timeouts, send CLSE
            if let State::Draining(n) = state
                && n >= 10
            {
                let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
                let _ = self.send_msg(&clse, &[]);
                state = State::Closing;
            }

            // Read from device (short timeout so we can poll stdin channel)
            let (msg, payload) = match self.recv_msg(USB_READ_TIMEOUT) {
                Ok(r) => {
                    if let State::Draining(_) = state {
                        state = State::Draining(0);
                    }
                    r
                }
                Err(RecvError::Timeout) => {
                    if let State::Draining(n) = state {
                        state = State::Draining(n + 1);
                    }
                    continue;
                }
                Err(RecvError::Fatal(e)) => {
                    eprintln!("\r\n[adb: fatal: {e}]");
                    break;
                }
            };

            match msg.command {
                A_WRTE if msg.arg0 == remote_id => {
                    // Write directly to fd to bypass any Rust buffering
                    unsafe {
                        libc::write(
                            libc::STDOUT_FILENO,
                            payload.as_ptr().cast(),
                            payload.len(),
                        );
                    }
                    let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                    if self.send_msg(&okay, &[]).is_err() {
                        break;
                    }
                }
                // Stale WRTE from a different stream — OKAY so device unblocks
                A_WRTE => {
                    let okay = AdbMsg::new(A_OKAY, 0, msg.arg0, &[]);
                    let _ = self.send_msg(&okay, &[]);
                }
                A_OKAY if msg.arg0 == remote_id => {
                    if matches!(state, State::Pending) {
                        state = State::Active;
                    }
                }
                A_CLSE if msg.arg0 == remote_id => break,
                _ => {}
            }
        }

        // Send CLSE if we haven't already (e.g. device closed first)
        if !matches!(state, State::Closing) {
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
        let msg = AdbMsg::new(A_CNXN, 0x0100_0000, 4096, data);
        let buf = msg.serialize();
        let parsed = AdbMsg::parse(&buf);
        assert_eq!(parsed.command, A_CNXN);
        assert_eq!(parsed.arg0, 0x0100_0000);
        assert_eq!(parsed.arg1, 4096);
        assert_eq!(parsed.data_length, 5);
        assert_eq!(parsed.magic, A_CNXN ^ 0xFFFF_FFFF);
        parsed
            .validate()
            .expect("CNXN message should pass validation");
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
        assert_eq!(AdbMsg::new(0x1234_5678, 0, 0, &[]).cmd_name(), "????");
    }
}
