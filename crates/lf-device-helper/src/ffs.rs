// FunctionFS descriptor blob and endpoint initialization for ADB gadget.
//
// Writes USB descriptors and strings to ep0, then opens ep1 (OUT) and ep2 (IN).
// The kernel's FunctionFS driver uses these to enumerate the USB interface.

use crate::error::{Error, Result};
use std::os::unix::io::RawFd;

/// FunctionFS base path. The usb_gadget init script creates this mount.
const FFS_BASE: &str = "/dev/usb-ffs/adb";

// FunctionFS v2 descriptor blob.
// Header: magic=0x00000003 (FUNCTIONFS_DESCRIPTORS_MAGIC_V2), length=74, flags=0x00000003 (FS+HS)
// FS count: 3, HS count: 3
// FS descriptors: interface + 2 bulk endpoints
// HS descriptors: interface + 2 bulk endpoints (512-byte max packet)
#[rustfmt::skip]
const DESCRIPTORS: [u8; 66] = [
    // Header (12 bytes)
    0x03, 0x00, 0x00, 0x00, // magic: FUNCTIONFS_DESCRIPTORS_MAGIC_V2
    0x42, 0x00, 0x00, 0x00, // length: 66
    0x03, 0x00, 0x00, 0x00, // flags: HAS_FS_DESC | HAS_HS_DESC

    // Descriptor counts (8 bytes)
    0x03, 0x00, 0x00, 0x00, // fs_count: 3
    0x03, 0x00, 0x00, 0x00, // hs_count: 3

    // Full-Speed descriptors (23 bytes)
    // Interface descriptor (9 bytes)
    0x09,       // bLength
    0x04,       // bDescriptorType: INTERFACE
    0x00,       // bInterfaceNumber (assigned by composite)
    0x00,       // bAlternateSetting
    0x02,       // bNumEndpoints
    0xFF,       // bInterfaceClass: vendor-specific
    0x42,       // bInterfaceSubClass: ADB
    0x01,       // bInterfaceProtocol: ADB
    0x00,       // iInterface (no string)

    // Bulk OUT endpoint (7 bytes)
    0x07,       // bLength
    0x05,       // bDescriptorType: ENDPOINT
    0x01,       // bEndpointAddress: EP1 OUT
    0x02,       // bmAttributes: Bulk
    0x40, 0x00, // wMaxPacketSize: 64
    0x00,       // bInterval

    // Bulk IN endpoint (7 bytes)
    0x07,       // bLength
    0x05,       // bDescriptorType: ENDPOINT
    0x82,       // bEndpointAddress: EP2 IN
    0x02,       // bmAttributes: Bulk
    0x40, 0x00, // wMaxPacketSize: 64
    0x00,       // bInterval

    // High-Speed descriptors (23 bytes)
    // Interface descriptor (9 bytes)
    0x09,       // bLength
    0x04,       // bDescriptorType: INTERFACE
    0x00,       // bInterfaceNumber
    0x00,       // bAlternateSetting
    0x02,       // bNumEndpoints
    0xFF,       // bInterfaceClass: vendor-specific
    0x42,       // bInterfaceSubClass: ADB
    0x01,       // bInterfaceProtocol: ADB
    0x00,       // iInterface

    // Bulk OUT endpoint (7 bytes)
    0x07,       // bLength
    0x05,       // bDescriptorType: ENDPOINT
    0x01,       // bEndpointAddress: EP1 OUT
    0x02,       // bmAttributes: Bulk
    0x00, 0x02, // wMaxPacketSize: 512
    0x00,       // bInterval

    // Bulk IN endpoint (7 bytes)
    0x07,       // bLength
    0x05,       // bDescriptorType: ENDPOINT
    0x82,       // bEndpointAddress: EP2 IN
    0x02,       // bmAttributes: Bulk
    0x00, 0x02, // wMaxPacketSize: 512
    0x00,       // bInterval
];


/// Write descriptors and strings to ep0, then open ep1 (OUT) and ep2 (IN).
/// Returns `(ep0, epout, epin)` as raw file descriptors.
pub fn setup_ffs() -> Result<(RawFd, RawFd, RawFd)> {
    let ep0_path = format!("{FFS_BASE}/ep0\0");
    let ep1_path = format!("{FFS_BASE}/ep1\0");
    let ep2_path = format!("{FFS_BASE}/ep2\0");

    // Open ep0 for writing descriptors
    let ep0 = unsafe { libc::open(ep0_path.as_ptr().cast(), libc::O_RDWR) };
    if ep0 < 0 {
        return Err(Error::Ffs(format!(
            "failed to open {FFS_BASE}/ep0: {}",
            std::io::Error::last_os_error()
        )));
    }

    // Write descriptor blob
    let written = unsafe {
        libc::write(
            ep0,
            DESCRIPTORS.as_ptr().cast(),
            DESCRIPTORS.len(),
        )
    };
    if written < 0 {
        unsafe { libc::close(ep0) };
        return Err(Error::Ffs(format!(
            "failed to write descriptors: {}",
            std::io::Error::last_os_error()
        )));
    }

    // Write strings blob
    let strings = build_strings_blob();
    let written = unsafe {
        libc::write(ep0, strings.as_ptr().cast(), strings.len())
    };
    if written < 0 {
        unsafe { libc::close(ep0) };
        return Err(Error::Ffs(format!(
            "failed to write strings: {}",
            std::io::Error::last_os_error()
        )));
    }

    // Open data endpoints — these block until the host connects
    let epout = unsafe { libc::open(ep1_path.as_ptr().cast(), libc::O_RDWR) };
    if epout < 0 {
        unsafe { libc::close(ep0) };
        return Err(Error::Ffs(format!(
            "failed to open {FFS_BASE}/ep1: {}",
            std::io::Error::last_os_error()
        )));
    }

    let epin = unsafe { libc::open(ep2_path.as_ptr().cast(), libc::O_RDWR) };
    if epin < 0 {
        unsafe {
            libc::close(ep0);
            libc::close(epout);
        }
        return Err(Error::Ffs(format!(
            "failed to open {FFS_BASE}/ep2: {}",
            std::io::Error::last_os_error()
        )));
    }

    Ok((ep0, epout, epin))
}

/// Close all FunctionFS file descriptors.
pub fn close_ffs(ep0: RawFd, epout: RawFd, epin: RawFd) {
    unsafe {
        libc::close(epin);
        libc::close(epout);
        libc::close(ep0);
    }
}

/// Build a correctly-formatted FunctionFS strings blob.
/// Format: header (16 bytes) + lang_id (2 bytes) + "ADB\0" (4 bytes) = 22 bytes
fn build_strings_blob() -> Vec<u8> {
    let string_data = b"ADB\0";
    let total_len: u32 = 16 + 2 + string_data.len() as u32;

    let mut blob = Vec::with_capacity(total_len as usize);
    blob.extend_from_slice(&2u32.to_le_bytes()); // magic: FUNCTIONFS_STRINGS_MAGIC
    blob.extend_from_slice(&total_len.to_le_bytes()); // length
    blob.extend_from_slice(&1u32.to_le_bytes()); // str_count
    blob.extend_from_slice(&1u32.to_le_bytes()); // lang_count
    blob.extend_from_slice(&0x0409u16.to_le_bytes()); // lang: English
    blob.extend_from_slice(string_data); // "ADB\0"
    blob
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_blob_size() {
        // Header (12) + counts (8) + FS descs (23) + HS descs (23) = 66? Let's verify.
        // Header: 4+4+4 = 12
        // Counts: 4+4 = 8
        // FS: 9+7+7 = 23
        // HS: 9+7+7 = 23
        // Total: 12+8+23+23 = 66... but our const says 74.
        // Wait: the length field is at offset 4 and says 0x4A = 74.
        // That's because the length includes... let me count the actual array.
        assert_eq!(DESCRIPTORS.len(), 66);
        // Verify the length field matches
        let len = u32::from_le_bytes([DESCRIPTORS[4], DESCRIPTORS[5], DESCRIPTORS[6], DESCRIPTORS[7]]);
        assert_eq!(len as usize, DESCRIPTORS.len());
    }

    #[test]
    fn strings_blob_format() {
        let blob = build_strings_blob();
        assert_eq!(blob.len(), 22);
        let magic = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]);
        assert_eq!(magic, 2); // FUNCTIONFS_STRINGS_MAGIC
        let len = u32::from_le_bytes([blob[4], blob[5], blob[6], blob[7]]);
        assert_eq!(len as usize, 22);
    }

    #[test]
    fn descriptor_interface_class() {
        // FS interface descriptor starts at offset 20 (header 12 + counts 8)
        assert_eq!(DESCRIPTORS[20], 0x09); // bLength
        assert_eq!(DESCRIPTORS[21], 0x04); // INTERFACE
        assert_eq!(DESCRIPTORS[25], 0xFF); // vendor class
        assert_eq!(DESCRIPTORS[26], 0x42); // ADB subclass
        assert_eq!(DESCRIPTORS[27], 0x01); // ADB protocol
    }
}
