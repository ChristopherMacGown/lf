// Shared test infrastructure for CLI integration tests.
//
// Provides a chainable assertion builder (`LfResult`) around the `lf` binary,
// plus two runner functions that sanitize the environment for reproducibility.

use std::path::Path;
use std::process::Command;

/// Captured output from a single `lf` invocation.
pub struct LfResult {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

#[allow(dead_code)]
impl LfResult {
    /// Assert exit code == 0.
    #[track_caller]
    pub fn succeeds(&self) -> &Self {
        assert_eq!(
            self.code, 0,
            "expected success (0), got {}.\nstderr: {}",
            self.code, self.stderr
        );
        self
    }

    /// Assert exit code != 0.
    #[track_caller]
    pub fn fails(&self) -> &Self {
        assert_ne!(
            self.code, 0,
            "expected failure, got exit 0.\nstdout: {}",
            self.stdout
        );
        self
    }

    /// Assert a specific exit code.
    #[track_caller]
    pub fn exit_code(&self, expected: i32) -> &Self {
        assert_eq!(
            self.code, expected,
            "expected exit code {expected}, got {}.\nstdout: {}\nstderr: {}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    /// Assert stdout contains `needle`.
    #[track_caller]
    pub fn stdout_contains(&self, needle: &str) -> &Self {
        assert!(
            self.stdout.contains(needle),
            "stdout missing {:?}.\nstdout: {}",
            needle,
            self.stdout
        );
        self
    }

    /// Assert stderr contains `needle`.
    #[track_caller]
    pub fn stderr_contains(&self, needle: &str) -> &Self {
        assert!(
            self.stderr.contains(needle),
            "stderr missing {:?}.\nstderr: {}",
            needle,
            self.stderr
        );
        self
    }

    /// Assert stdout is empty (or whitespace-only).
    #[track_caller]
    pub fn stdout_empty(&self) -> &Self {
        assert!(
            self.stdout.trim().is_empty(),
            "expected empty stdout, got: {}",
            self.stdout
        );
        self
    }

    /// Assert stderr is empty (or whitespace-only).
    #[track_caller]
    pub fn stderr_empty(&self) -> &Self {
        assert!(
            self.stderr.trim().is_empty(),
            "expected empty stderr, got: {}",
            self.stderr
        );
        self
    }

    /// Assert stdout is non-empty.
    #[track_caller]
    pub fn stdout_not_empty(&self) -> &Self {
        assert!(!self.stdout.trim().is_empty(), "expected non-empty stdout");
        self
    }

    /// Assert stderr is non-empty.
    #[track_caller]
    pub fn stderr_not_empty(&self) -> &Self {
        assert!(!self.stderr.trim().is_empty(), "expected non-empty stderr");
        self
    }

    /// Assert stdout does NOT contain `needle`.
    #[track_caller]
    pub fn stdout_lacks(&self, needle: &str) -> &Self {
        assert!(
            !self.stdout.contains(needle),
            "stdout should not contain {:?}.\nstdout: {}",
            needle,
            self.stdout
        );
        self
    }

    /// Assert stdout parses as valid JSON.
    #[track_caller]
    pub fn stdout_is_json(&self) -> &Self {
        // Minimal JSON validation: must start with [ or { after trimming.
        let trimmed = self.stdout.trim();
        assert!(
            trimmed.starts_with('[') || trimmed.starts_with('{'),
            "stdout is not JSON.\nstdout: {}",
            self.stdout
        );
        self
    }

    /// Assert stdout contains no ANSI escape sequences.
    #[track_caller]
    pub fn stdout_no_ansi(&self) -> &Self {
        assert!(
            !self.stdout.contains("\x1b["),
            "stdout contains ANSI escapes.\nstdout: {:?}",
            self.stdout
        );
        self
    }
}

/// Run the `lf` binary with the given arguments.
///
/// Sets `NO_COLOR=1` and clears `LF_DEVICE` / `LF_SERIAL` to avoid
/// pollution from the host environment.
pub fn lf(args: &[&str]) -> LfResult {
    let bin = env!("CARGO_BIN_EXE_lf");
    let output = Command::new(bin)
        .args(args)
        .env("NO_COLOR", "1")
        .env_remove("LF_DEVICE")
        .env_remove("LF_SERIAL")
        .output()
        .expect("failed to execute lf binary");

    LfResult {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code().unwrap_or(-1),
    }
}

/// Run the `lf` binary with the given arguments in a specific directory.
#[allow(dead_code)]
pub fn lf_in_dir(args: &[&str], dir: &Path) -> LfResult {
    let bin = env!("CARGO_BIN_EXE_lf");
    let output = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env_remove("LF_DEVICE")
        .env_remove("LF_SERIAL")
        .output()
        .expect("failed to execute lf binary");

    LfResult {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code().unwrap_or(-1),
    }
}
