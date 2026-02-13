//! Crate-wide error types

use std::fmt;

/// Crate-wide error type
#[derive(Debug)]
pub enum Error {
    /// I/O error
    Io(std::io::Error),
    /// USB error
    Usb(rusb::Error),
    /// Protocol error (ADB, Rockchip, etc.)
    Protocol(String),
    /// Invalid array conversion (slice to array)
    InvalidSlice(std::array::TryFromSliceError),
    /// Configuration/project error
    Config(String),
    /// Build error
    Build(String),
    /// Device not found or selection error
    Device(String),
    /// Firmware parsing error
    Firmware(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Usb(e) => write!(f, "USB error: {e}"),
            Self::Protocol(s) => write!(f, "Protocol error: {s}"),
            Self::InvalidSlice(e) => write!(f, "Invalid slice conversion: {e}"),
            Self::Config(s) => write!(f, "Configuration error: {s}"),
            Self::Build(s) => write!(f, "Build error: {s}"),
            Self::Device(s) => write!(f, "Device error: {s}"),
            Self::Firmware(s) => write!(f, "Firmware error: {s}"),
        }
    }
}

impl Error {
    /// Return a differentiated exit code based on error category.
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::Config(_) | Self::Build(_) => 2,
            Self::Device(_) => 3,
            Self::Firmware(_) => 4,
            Self::Protocol(_) | Self::Usb(_) => 5,
            Self::Io(_) | Self::InvalidSlice(_) => 1,
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Usb(e) => Some(e),
            Self::InvalidSlice(e) => Some(e),
            _ => None,
        }
    }
}

// Conversions from common error types
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<rusb::Error> for Error {
    fn from(e: rusb::Error) -> Self {
        Self::Usb(e)
    }
}

impl From<std::array::TryFromSliceError> for Error {
    fn from(e: std::array::TryFromSliceError) -> Self {
        Self::InvalidSlice(e)
    }
}

/// Crate-wide Result type
pub type Result<T> = std::result::Result<T, Error>;
