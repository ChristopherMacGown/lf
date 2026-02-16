// PTY-based shell service for ADB shell sessions.
// Uses openpty/fork/exec via libc — no nix crate.

use crate::error::{Error, Result};
use std::os::unix::io::RawFd;

/// Spawn a shell process with a PTY. Returns the master PTY fd.
///
/// - `command: None` → interactive login shell (`sh -l`)
/// - `command: Some(cmd)` → direct execution (`sh -c "cmd"`)
///
/// For command execution we use `sh -c` so the command runs immediately
/// without waiting for login profile scripts. Interactive shells use
/// `sh -l` so users get their full environment.
pub fn spawn_shell(command: Option<&str>) -> Result<RawFd> {
    let mut master: RawFd = -1;
    let mut slave: RawFd = -1;

    // openpty allocates a PTY pair
    let ret = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ret != 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }

    // Prepare command C string before fork (allocation is safe here)
    let cmd_cstr = match command {
        Some(c) => match std::ffi::CString::new(c) {
            Ok(cs) => Some(cs),
            Err(_) => {
                unsafe {
                    libc::close(master);
                    libc::close(slave);
                }
                return Err(Error::Protocol("command contains null byte".into()));
            }
        },
        None => None,
    };

    let pid = unsafe { libc::fork() };
    if pid < 0 {
        // Fork failed — close both ends
        unsafe {
            libc::close(master);
            libc::close(slave);
        }
        return Err(Error::Io(std::io::Error::last_os_error()));
    }

    if pid == 0 {
        // ── Child process ──
        // Close master side — child only uses slave
        unsafe { libc::close(master) };

        // Create new session and set controlling terminal
        unsafe { libc::setsid() };
        unsafe { libc::ioctl(slave, libc::TIOCSCTTY as _, 0) };

        // Redirect stdin/stdout/stderr to slave PTY
        unsafe {
            libc::dup2(slave, libc::STDIN_FILENO);
            libc::dup2(slave, libc::STDOUT_FILENO);
            libc::dup2(slave, libc::STDERR_FILENO);
        }

        // Close the original slave fd if it's not one of 0/1/2
        if slave > 2 {
            unsafe { libc::close(slave) };
        }

        // Set basic environment
        set_env(b"TERM\0", b"xterm\0");
        set_env(b"PATH\0", b"/usr/bin:/bin:/usr/sbin:/sbin\0");
        set_env(b"HOME\0", b"/root\0");
        set_env(b"SHELL\0", b"/bin/sh\0");

        // Exec shell — command mode or interactive
        unsafe {
            if let Some(ref cmd) = cmd_cstr {
                libc::execl(
                    c"/bin/sh".as_ptr(),
                    c"sh".as_ptr(),
                    c"-c".as_ptr(),
                    cmd.as_ptr(),
                    std::ptr::null::<libc::c_char>(),
                );
            } else {
                libc::execl(
                    c"/bin/sh".as_ptr(),
                    c"sh".as_ptr(),
                    c"-l".as_ptr(),
                    std::ptr::null::<libc::c_char>(),
                );
            }
            // If exec fails, exit immediately
            libc::_exit(127);
        }
    }

    // ── Parent process ──
    // Close slave side — parent only uses master
    unsafe { libc::close(slave) };

    // Set master to non-blocking for poll-based I/O
    let flags = unsafe { libc::fcntl(master, libc::F_GETFL) };
    if flags >= 0 {
        unsafe { libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    }

    Ok(master)
}

/// Set an environment variable using libc (C strings with null terminators).
fn set_env(name: &[u8], value: &[u8]) {
    unsafe {
        libc::setenv(name.as_ptr().cast(), value.as_ptr().cast(), 1);
    }
}

/// Set the window size on a PTY master fd.
#[allow(dead_code)]
pub fn set_window_size(master: RawFd, rows: u16, cols: u16) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    unsafe { libc::ioctl(master, libc::TIOCSWINSZ as _, &ws) };
}

/// Result of a non-blocking PTY read.
pub enum PtyRead {
    /// Read `n` bytes into the buffer.
    Data(usize),
    /// No data available right now (EAGAIN/EWOULDBLOCK). Poll will wake us later.
    WouldBlock,
    /// PTY slave closed (child exited). EIO or read returned 0.
    Closed,
}

/// Read available data from a PTY master fd (non-blocking).
///
/// Returns [`PtyRead::Data`] with bytes read, [`PtyRead::WouldBlock`] if no data
/// is available yet, or [`PtyRead::Closed`] if the PTY slave has been closed
/// (child process exited).
pub fn read_pty(master: RawFd, buf: &mut [u8]) -> Result<PtyRead> {
    let n = unsafe { libc::read(master, buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(PtyRead::WouldBlock);
        }
        // EIO means the child exited (PTY slave closed)
        if err.raw_os_error() == Some(libc::EIO) {
            return Ok(PtyRead::Closed);
        }
        return Err(Error::Io(err));
    }
    if n == 0 {
        return Ok(PtyRead::Closed);
    }
    Ok(PtyRead::Data(n as usize))
}

/// Write data to a PTY master fd (relays to child's stdin).
pub fn write_pty(master: RawFd, data: &[u8]) -> Result<()> {
    let mut offset = 0;
    while offset < data.len() {
        let n = unsafe {
            libc::write(
                master,
                data[offset..].as_ptr().cast(),
                data.len() - offset,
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

/// Close a PTY master fd and wait for the child process.
pub fn close_shell(master: RawFd) {
    unsafe {
        libc::close(master);
        // Reap any zombie children
        libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG);
    }
}
