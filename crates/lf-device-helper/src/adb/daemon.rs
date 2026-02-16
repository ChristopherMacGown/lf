// ADB daemon event loop.
//
// USB reads run on a background thread (FunctionFS doesn't support
// non-blocking I/O reliably). A pipe notifies the main poll loop
// when a USB message arrives. The main loop polls PTY fds + the
// notification pipe, avoiding any blocking on USB endpoints.

use crate::adb::shell::{self, close_shell, read_pty, write_pty, PtyRead};
use crate::adb::sync::SyncSession;
use crate::adb::transport::Transport;
use crate::adb::{AdbMsg, A_CLSE, A_CNXN, A_OKAY, A_OPEN, A_WRTE, ADB_VERSION, DEVICE_BANNER, MAX_PAYLOAD};
use crate::error::Result;
use crate::ffs;
use std::collections::HashMap;
use std::os::unix::io::RawFd;
use std::sync::mpsc;

/// Stream types multiplexed in the daemon.
enum Stream {
    Shell {
        pty_fd: RawFd,
        remote_id: u32,
        /// True when we've sent a WRTE and are waiting for the host's OKAY.
        /// While true, we must not send another WRTE on this stream.
        wrte_pending: bool,
    },
    Sync {
        remote_id: u32,
        session: SyncSession,
    },
}

/// Main entry point for the ADB daemon.
pub fn run() {
    // Redirect stderr to a log file so we have visibility even when
    // started backgrounded by init (which sends stderr to /dev/null).
    redirect_stderr_to_log();
    eprintln!("lf-adbd: starting");

    loop {
        match run_once() {
            Ok(()) => eprintln!("lf-adbd: USB disconnected, restarting"),
            Err(e) => eprintln!("lf-adbd: error: {e}, restarting"),
        }
        // Brief pause before reopening FFS endpoints
        unsafe { libc::usleep(500_000) };
    }
}

/// Run one session: set up FFS, handle messages until disconnect.
fn run_once() -> Result<()> {
    let (ep0, epout, epin) = ffs::setup_ffs()?;
    eprintln!("lf-adbd: FunctionFS ready, waiting for host");

    let transport = Transport { epin, epout };
    let mut streams: HashMap<u32, Stream> = HashMap::new();
    let mut next_local_id: u32 = 1;

    // Wait for CNXN from host (blocking read is fine here)
    let (msg, _payload) = transport.recv_msg()?;
    if msg.command != A_CNXN {
        eprintln!("lf-adbd: expected CNXN, got {}", msg.cmd_name());
        ffs::close_ffs(ep0, epout, epin);
        return Ok(());
    }

    // Send our CNXN response
    let resp = AdbMsg::new(A_CNXN, ADB_VERSION, MAX_PAYLOAD, DEVICE_BANNER);
    transport.send_msg(&resp, DEVICE_BANNER)?;
    eprintln!("lf-adbd: connected to host");

    // Main event loop (spawns USB reader thread internally)
    let result = event_loop(&transport, &mut streams, &mut next_local_id);

    // Clean up all streams
    for stream in streams.values() {
        if let Stream::Shell { pty_fd, .. } = stream {
            close_shell(*pty_fd);
        }
    }
    streams.clear();

    ffs::close_ffs(ep0, epout, epin);
    result
}

/// Event loop: polls PTY fds + a notification pipe for USB messages.
///
/// USB reads happen on a background thread because FunctionFS doesn't
/// respect `O_NONBLOCK` and reports spurious `POLLIN`. The thread does
/// blocking reads and sends parsed messages via `mpsc::channel`. A pipe
/// wakes the poll loop when a message arrives.
fn event_loop(
    transport: &Transport,
    streams: &mut HashMap<u32, Stream>,
    next_local_id: &mut u32,
) -> Result<()> {
    // Create a notification pipe: USB thread writes a byte to wake the poll loop
    let mut pipe_fds = [0i32; 2];
    if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
        return Err(crate::error::Error::Io(std::io::Error::last_os_error()));
    }
    let pipe_read = pipe_fds[0];
    let pipe_write = pipe_fds[1];

    // Channel for USB messages from the reader thread
    let (usb_tx, usb_rx) = mpsc::channel::<(AdbMsg, Vec<u8>)>();

    // Spawn USB reader thread — does blocking reads on epout
    let epout = transport.epout;
    let _usb_thread = std::thread::spawn(move || {
        usb_reader_thread(epout, pipe_write, usb_tx);
    });

    let result = event_loop_inner(transport, streams, next_local_id, pipe_read, &usb_rx);

    // Clean up pipe
    unsafe {
        libc::close(pipe_read);
        libc::close(pipe_write);
    }

    result
}

/// Inner event loop that polls PTY fds and the USB notification pipe.
fn event_loop_inner(
    transport: &Transport,
    streams: &mut HashMap<u32, Stream>,
    next_local_id: &mut u32,
    pipe_read: RawFd,
    usb_rx: &mpsc::Receiver<(AdbMsg, Vec<u8>)>,
) -> Result<()> {
    const MAX_STREAMS: usize = 16;

    loop {
        // Build pollfd array: [pipe_read, pty_0, pty_1, ...]
        let mut pollfds: Vec<libc::pollfd> = Vec::with_capacity(1 + streams.len());

        // Notification pipe (wakes us when USB message arrives)
        pollfds.push(libc::pollfd {
            fd: pipe_read,
            events: libc::POLLIN,
            revents: 0,
        });

        // PTY master fds for shell streams
        let mut pty_ids: Vec<u32> = Vec::new();
        for (&local_id, stream) in streams.iter() {
            if let Stream::Shell { pty_fd, .. } = stream {
                pollfds.push(libc::pollfd {
                    fd: *pty_fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
                pty_ids.push(local_id);
            }
        }

        // Poll with 100ms timeout
        let n = unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as _, 100) };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(crate::error::Error::Io(err));
        }

        // Check for PTY output
        for (i, &local_id) in pty_ids.iter().enumerate() {
            let pfd = &pollfds[1 + i];
            if pfd.revents & (libc::POLLIN | libc::POLLHUP) != 0 {
                handle_pty_output(transport, streams, local_id)?;
            }
        }

        // Check for USB messages via notification pipe
        if pollfds[0].revents & libc::POLLIN != 0 {
            // Drain notification byte(s)
            let mut byte = [0u8; 16];
            let _ = unsafe { libc::read(pipe_read, byte.as_mut_ptr().cast(), byte.len()) };
        }

        // Process all queued USB messages (non-blocking)
        while let Ok((msg, payload)) = usb_rx.try_recv() {
            handle_adb_message(transport, streams, next_local_id, usb_rx, msg, &payload)?;
        }

        // Check if USB reader thread died (pipe write end closed → POLLHUP)
        if pollfds[0].revents & libc::POLLHUP != 0 {
            // No more bytes to drain AND pipe closed → USB disconnect
            if usb_rx.try_recv().is_err() {
                return Ok(());
            }
        }

        // Reap dead streams (PTY closed by child exit)
        reap_dead_streams(transport, streams);

        // Enforce stream limit
        if streams.len() > MAX_STREAMS {
            eprintln!("lf-adbd: too many streams, dropping oldest");
        }
    }
}

/// Background thread: blocking USB reads, sending parsed messages to main loop.
fn usb_reader_thread(
    epout: RawFd,
    pipe_write: RawFd,
    tx: mpsc::Sender<(AdbMsg, Vec<u8>)>,
) {
    let transport = Transport { epin: -1, epout }; // epin unused, reader only
    while let Ok((msg, payload)) = transport.recv_msg() {
        if tx.send((msg, payload)).is_err() {
            break; // main loop dropped receiver
        }
        // Notify the poll loop
        let byte = [1u8];
        let _ = unsafe { libc::write(pipe_write, byte.as_ptr().cast(), 1) };
    }
    // Close pipe write end so main loop sees POLLHUP
    unsafe { libc::close(pipe_write) };
}

/// Handle an incoming ADB message from the host.
fn handle_adb_message(
    transport: &Transport,
    streams: &mut HashMap<u32, Stream>,
    next_local_id: &mut u32,
    usb_rx: &mpsc::Receiver<(AdbMsg, Vec<u8>)>,
    msg: AdbMsg,
    payload: &[u8],
) -> Result<()> {
    match msg.command {
        A_CNXN => {
            // Re-CNXN: host reconnected. Send our banner again.
            let resp = AdbMsg::new(A_CNXN, ADB_VERSION, MAX_PAYLOAD, DEVICE_BANNER);
            transport.send_msg(&resp, DEVICE_BANNER)?;
        }

        A_OPEN => {
            let dest = String::from_utf8_lossy(payload);
            let dest = dest.trim_end_matches('\0');
            let remote_id = msg.arg0;
            let local_id = *next_local_id;
            *next_local_id = next_local_id.wrapping_add(1);
            if *next_local_id == 0 {
                *next_local_id = 1;
            }

            if let Some(cmd) = dest.strip_prefix("shell:") {
                match open_shell_stream(local_id, remote_id, cmd) {
                    Ok(stream) => {
                        streams.insert(local_id, stream);
                        let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                        transport.send_msg(&okay, &[])?;
                    }
                    Err(e) => {
                        eprintln!("lf-adbd: shell spawn failed: {e}");
                        let clse = AdbMsg::new(A_CLSE, 0, remote_id, &[]);
                        transport.send_msg(&clse, &[])?;
                    }
                }
            } else if dest == "shell" {
                // "shell" without colon = interactive shell
                match open_shell_stream(local_id, remote_id, "") {
                    Ok(stream) => {
                        streams.insert(local_id, stream);
                        let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                        transport.send_msg(&okay, &[])?;
                    }
                    Err(e) => {
                        eprintln!("lf-adbd: shell spawn failed: {e}");
                        let clse = AdbMsg::new(A_CLSE, 0, remote_id, &[]);
                        transport.send_msg(&clse, &[])?;
                    }
                }
            } else if dest == "sync:" || dest == "sync" {
                streams.insert(
                    local_id,
                    Stream::Sync {
                        remote_id,
                        session: SyncSession::new(),
                    },
                );
                let okay = AdbMsg::new(A_OKAY, local_id, remote_id, &[]);
                transport.send_msg(&okay, &[])?;
            } else {
                eprintln!("lf-adbd: unknown service: {dest}");
                let clse = AdbMsg::new(A_CLSE, 0, remote_id, &[]);
                transport.send_msg(&clse, &[])?;
            }
        }

        A_WRTE => {
            let remote_id = msg.arg0;
            let local_id = msg.arg1;

            if let Some(stream) = streams.get_mut(&local_id) {
                match stream {
                    Stream::Shell { pty_fd, remote_id: rid, .. } => {
                        let rid = *rid;
                        // Write data to shell's PTY
                        let _ = write_pty(*pty_fd, payload);
                        // Ack the WRTE
                        let okay = AdbMsg::new(A_OKAY, local_id, rid, &[]);
                        transport.send_msg(&okay, &[])?;
                    }
                    Stream::Sync { remote_id: rid, session } => {
                        let rid = *rid;
                        // Process sync command(s)
                        match session.process(payload) {
                            Ok(responses) => {
                                // Ack the WRTE first
                                let okay = AdbMsg::new(A_OKAY, local_id, rid, &[]);
                                transport.send_msg(&okay, &[])?;

                                // Send response frames as WRTE messages
                                for resp_data in &responses {
                                    let wrte = AdbMsg::new(A_WRTE, local_id, rid, resp_data);
                                    transport.send_msg(&wrte, resp_data)?;
                                    // Wait for OKAY from host via the channel
                                    // (USB reads happen on the reader thread).
                                    let _ = usb_rx.recv();
                                }
                            }
                            Err(e) => {
                                eprintln!("lf-adbd: sync error: {e}");
                                let clse = AdbMsg::new(A_CLSE, local_id, rid, &[]);
                                transport.send_msg(&clse, &[])?;
                                streams.remove(&local_id);
                            }
                        }
                    }
                }
            } else {
                // Unknown stream — close it
                let clse = AdbMsg::new(A_CLSE, 0, remote_id, &[]);
                transport.send_msg(&clse, &[])?;
            }
        }

        A_CLSE => {
            let local_id = msg.arg1;
            if let Some(stream) = streams.remove(&local_id) {
                let remote_id = match &stream {
                    Stream::Shell { remote_id, .. } => *remote_id,
                    Stream::Sync { remote_id, .. } => *remote_id,
                };
                if let Stream::Shell { pty_fd, .. } = &stream {
                    close_shell(*pty_fd);
                }
                // Send CLSE back
                let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
                let _ = transport.send_msg(&clse, &[]);
            }
        }

        A_OKAY => {
            // Acknowledgement from host — clear wrte_pending on the target stream.
            // arg1 is our local_id that the host is ACKing.
            let local_id = msg.arg1;
            if let Some(Stream::Shell { wrte_pending, .. }) = streams.get_mut(&local_id) {
                *wrte_pending = false;
            }
        }

        _ => {
            eprintln!("lf-adbd: unknown command: {} (0x{:08x})", msg.cmd_name(), msg.command);
        }
    }

    Ok(())
}

/// Open a shell stream (interactive or command execution).
///
/// For command execution (`cmd` non-empty), spawns `sh -c "cmd"` so the
/// command runs immediately without waiting for login profile scripts.
/// For interactive shells (`cmd` empty), spawns `sh -l` (login shell).
fn open_shell_stream(_local_id: u32, remote_id: u32, cmd: &str) -> Result<Stream> {
    let command = if cmd.is_empty() { None } else { Some(cmd) };
    let pty_fd = shell::spawn_shell(command)?;

    Ok(Stream::Shell { pty_fd, remote_id, wrte_pending: false })
}

/// Read PTY output and send it to the host via WRTE.
///
/// Flow control: only sends a WRTE if no previous WRTE is pending OKAY.
/// The event loop clears `wrte_pending` when A_OKAY arrives.
fn handle_pty_output(
    transport: &Transport,
    streams: &mut HashMap<u32, Stream>,
    local_id: u32,
) -> Result<()> {
    let mut buf = [0u8; MAX_PAYLOAD as usize];

    let (pty_fd, remote_id, pending) = match streams.get(&local_id) {
        Some(Stream::Shell { pty_fd, remote_id, wrte_pending }) => {
            (*pty_fd, *remote_id, *wrte_pending)
        }
        _ => return Ok(()),
    };

    // Don't send another WRTE until the host ACKs the previous one.
    // The data stays in the PTY buffer and poll will wake us again.
    if pending {
        return Ok(());
    }

    match read_pty(pty_fd, &mut buf) {
        Ok(PtyRead::Closed) => {
            close_shell(pty_fd);
            streams.remove(&local_id);
            let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
            let _ = transport.send_msg(&clse, &[]);
        }
        Ok(PtyRead::Data(n)) => {
            let wrte = AdbMsg::new(A_WRTE, local_id, remote_id, &buf[..n]);
            transport.send_msg(&wrte, &buf[..n])?;
            // Mark pending — cleared when host sends OKAY
            if let Some(Stream::Shell { wrte_pending, .. }) = streams.get_mut(&local_id) {
                *wrte_pending = true;
            }
        }
        Ok(PtyRead::WouldBlock) => {
            // Spurious wakeup from poll — no data yet, just wait for next poll cycle
        }
        Err(e) => {
            eprintln!("lf-adbd: stream {local_id}: PTY read error: {e}");
            close_shell(pty_fd);
            streams.remove(&local_id);
            let clse = AdbMsg::new(A_CLSE, local_id, remote_id, &[]);
            let _ = transport.send_msg(&clse, &[]);
        }
    }

    Ok(())
}

/// Reap shell streams whose PTY child processes have exited.
fn reap_dead_streams(transport: &Transport, streams: &mut HashMap<u32, Stream>) {
    // Reap zombie children
    loop {
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if pid <= 0 {
            break;
        }
    }

    // Check each shell stream's PTY — if reading returns EIO, the child is gone
    let dead: Vec<u32> = streams
        .iter()
        .filter_map(|(&local_id, stream)| {
            if let Stream::Shell { pty_fd, .. } = stream {
                // Peek: try a zero-length read to check for EIO
                let mut byte = [0u8; 1];
                let n = unsafe { libc::read(*pty_fd, byte.as_mut_ptr().cast(), 0) };
                if n < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::EIO) {
                        return Some(local_id);
                    }
                }
            }
            None
        })
        .collect();

    for local_id in &dead {
        if let Some(Stream::Shell { pty_fd, remote_id, .. }) = streams.remove(local_id) {
            close_shell(pty_fd);
            let clse = AdbMsg::new(A_CLSE, *local_id, remote_id, &[]);
            let _ = transport.send_msg(&clse, &[]);
        }
    }
}

/// Redirect stderr to /var/log/adbd.log so daemon output is visible
/// even when started backgrounded by init scripts.
fn redirect_stderr_to_log() {
    unsafe {
        let path = b"/var/log/adbd.log\0";
        let fd = libc::open(
            path.as_ptr().cast(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
            0o644,
        );
        if fd >= 0 {
            libc::dup2(fd, libc::STDERR_FILENO);
            libc::close(fd);
        }
    }
}
