// Rockchip USB protocol implementation (CBW/CSW, bulk transfers, commands)

use std::borrow::Cow;

use crate::error::{Error, Result};
use crate::reporter::{Report, Reportable, Reporter};
use rusb::{Context, DeviceHandle, UsbContext};
use std::time::Duration;

pub const ROCKCHIP_VID: u16 = 0x2207;
const TIMEOUT: Duration = Duration::from_millis(2000);
const MAX_BULK_CHUNK: usize = 131_072; // 128 KB
pub const MAX_LBA_SECTORS: u16 = 16384; // 8 MiB per raw command

// Rockchip uses big-endian for CSW signature (not little-endian per USB spec).
const CSW_SIGNATURE: u32 = u32::from_be_bytes(*b"USBS");

const FLAG_IN: u8 = 0x80;
const FLAG_OUT: u8 = 0x00;

const KNOWN_PIDS: &[(u16, &str)] = &[
    (0x110c, "RK1106"),
    (0x180a, "RK1808"),
    (0x281a, "RK2818"),
    (0x290a, "RK2918"),
    (0x292a, "RK2928"),
    (0x292c, "RK3026"),
    (0x300a, "RK3066"),
    (0x300b, "RK3168"),
    (0x301a, "RK3036"),
    (0x310b, "RK3188"),
    (0x310c, "RK3128"),
    (0x320a, "RK3288"),
    (0x320b, "RK3228"),
    (0x320c, "RK3328"),
    (0x330a, "RK3368"),
    (0x330c, "RK3399"),
    (0x330d, "PX30"),
    (0x330e, "RK3308"),
    (0x350a, "RK3568"),
    (0x350b, "RK3588"),
    (0x350d, "RK3562"),
    (0x350e, "RK3576"),
    (0x350f, "RK3506"),
];

// Typestate markers for device mode
pub trait DeviceMode {
    const NAME: &'static str;
}

pub struct Maskrom;
impl DeviceMode for Maskrom {
    const NAME: &'static str = "maskrom";
}

pub struct Loader;
impl DeviceMode for Loader {
    const NAME: &'static str = "loader";
}

struct BootChunk {
    n: usize,
    total: usize,
}

impl Reportable for BootChunk {
    fn text(&self) -> Cow<'_, str> {
        format!("  Uploading chunk {}/{}", self.n, self.total).into()
    }
}

pub struct Device<Mode> {
    handle: DeviceHandle<Context>,
    pub epin: u8,
    pub epout: u8,
    pub pid: u16,
    pub chip_name: String,
    /// Bulk IN endpoint max packet size (512 for USB 2.0 HS, 1024 for USB 3.0)
    max_packet_size: u16,
    _mode: std::marker::PhantomData<Mode>,
}

pub enum OpenedDevice {
    Maskrom(Device<Maskrom>),
    Loader(Device<Loader>),
}

/// Flash hardware info — all fields parsed from device response.
#[allow(dead_code)] // Protocol fields: parsed from ReadFlashInfo response, not all currently used
pub struct FlashInfo {
    pub sector_total: u32,
    pub block_size: u16,
    pub page_size: u8,
    pub ecc_bits: u8,
    pub access_time: u8,
    pub manufacturer: u8,
    pub chip_select: u8,
}

fn chip_name_for_pid(pid: u16) -> Option<&'static str> {
    KNOWN_PIDS
        .iter()
        .find(|(p, _)| *p == pid)
        .map(|(_, name)| *name)
}

#[inline]
fn gen_cbw_tag() -> u32 {
    rand::random::<u32>()
}

/// Build a 31-byte CBW. Rockchip-specific mixed endianness.
///
/// Standard USB Mass Storage uses little-endian for all CBW/CSW fields,
/// but Rockchip bootrom and loader use big-endian for the tag field,
/// CDB address/size, and CSW signature. The data-transfer length field
/// remains little-endian. Matches rkdeveloptool/RKComm.cpp.
fn build_cbw(
    tag: u32,
    data_len: u32,
    flag: u8,
    cmdlen: u8,
    opcode: u8,
    subcode: u8,
    address: u32,
    size: u16,
) -> [u8; 31] {
    let mut cbw = [0u8; 31];
    cbw[0..4].copy_from_slice(b"USBC"); // USB Mass Storage CBW signature
    // tag: big-endian
    cbw[4..8].copy_from_slice(&tag.to_be_bytes());
    // length: LITTLE-endian
    cbw[8..12].copy_from_slice(&data_len.to_le_bytes());
    // flag
    cbw[0x0C] = flag;
    // lun
    cbw[0x0D] = 0;
    // cmdlen
    cbw[0x0E] = cmdlen;
    // opcode
    cbw[0x0F] = opcode;
    // subcode
    cbw[0x10] = subcode;
    // address: big-endian
    cbw[0x11..0x15].copy_from_slice(&address.to_be_bytes());
    // reserved6
    cbw[0x15] = 0;
    // size: big-endian
    cbw[0x16..0x18].copy_from_slice(&size.to_be_bytes());
    // rest already zeroed
    cbw
}

/// Parse a 13-byte CSW, validate signature and tag.
///
/// Uses big-endian reads to match the Rockchip convention (see `build_cbw`).
fn parse_csw(buf: &[u8; 13], expected_tag: u32) -> Result<u8> {
    let sig = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if sig != CSW_SIGNATURE {
        return Err(Error::Protocol(format!(
            "Protocol error: bad CSW signature 0x{sig:08x}, expected 0x{CSW_SIGNATURE:08x}"
        )));
    }
    let tag = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if tag != expected_tag {
        return Err(Error::Protocol(format!(
            "Protocol error: tag mismatch (got 0x{tag:08x}, expected 0x{expected_tag:08x})"
        )));
    }
    Ok(buf[0x0C])
}

// ── Maskrom-only methods (control transfers) ──

impl Device<Maskrom> {
    /// Send a data section via USB control transfers (maskrom vendor request).
    /// Handles alignment edge case, CRC-16 append, and 4096-byte chunking.
    fn send_vendor_request(&self, code: u16, data: &[u8], reporter: &Reporter) -> Result<()> {
        use crate::protocol::crc16;

        let ctrl_timeout = Duration::from_secs(30);
        let orig_len = data.len();

        // Allocate buffer with extra space: +1 alignment, +2 CRC, +1 pend, +1 margin
        let mut buf = vec![0u8; orig_len + 5];
        buf[..orig_len].copy_from_slice(data);

        let mut len = orig_len;
        let mut pend = false;
        match len % 4096 {
            4095 => len += 1,
            4094 => pend = true,
            _ => {}
        }

        let crc = crc16::crc16(&buf[..len]);
        #[allow(clippy::cast_possible_truncation)] // Safe: extracting high/low bytes from u16
        {
            buf[len] = (crc >> 8) as u8;
            buf[len + 1] = crc as u8;
        }
        len += 2;

        let mut total = 0;
        let total_chunks = len.div_ceil(4096);
        let mut chunk_num = 0;
        while total < len {
            let chunk = std::cmp::min(4096, len - total);
            chunk_num += 1;
            reporter.report(Report::Progress(&BootChunk {
                n: chunk_num,
                total: total_chunks,
            }));
            let n = self
                .handle
                .write_control(
                    0x40,
                    0x0C,
                    0x0000,
                    code,
                    &buf[total..total + chunk],
                    ctrl_timeout,
                )
                .map_err(|e| {
                    Error::Protocol(format!("Control transfer failed at offset {total}: {e}"))
                })?;
            if n != chunk {
                return Err(Error::Protocol(format!(
                    "Control transfer short write at offset {total}: wrote {n}/{chunk}"
                )));
            }
            total += chunk;
        }

        if pend {
            self.handle
                .write_control(0x40, 0x0C, 0x0000, code, &[0x00], ctrl_timeout)
                .map_err(|e| {
                    Error::Protocol(format!("Control transfer trailing byte failed: {e}"))
                })?;
        }

        Ok(())
    }

    /// Upload boot loader via USB control transfers (maskrom mode).
    /// Parses the LDR/BOOT header to extract separate 471 and 472 code
    /// entries, then uploads each via vendor request control transfers.
    /// Boot data is sent as-is; the maskrom ROM handles decryption internally.
    ///
    /// Consumes self because the device disconnects and re-enumerates as a
    /// loader device after the upload completes.
    pub fn upload_boot(self, boot_data: &[u8], reporter: &Reporter) -> Result<()> {
        if boot_data.len() < 102 {
            return Err(Error::Protocol(
                "Boot data too small for LDR header".to_string(),
            ));
        }

        let tag = u32::from_le_bytes([boot_data[0], boot_data[1], boot_data[2], boot_data[3]]);
        if tag != 0x20_52444C && tag != 0x54_4F4F42 {
            return Err(Error::Protocol(format!(
                "Invalid boot header tag: 0x{tag:08x} (expected LDR or BOOT)"
            )));
        }

        let entry_471_count = boot_data[25] as usize;
        let entry_471_offset = u32::from_le_bytes(boot_data[26..30].try_into()?) as usize;
        let entry_471_size = boot_data[30] as usize;

        let entry_472_count = boot_data[31] as usize;
        let entry_472_offset = u32::from_le_bytes(boot_data[32..36].try_into()?) as usize;
        let entry_472_size = boot_data[36] as usize;

        reporter.verbose(&format!(
            "  LDR header: 471 entries={entry_471_count}, 472 entries={entry_472_count}"
        ));

        // Upload 471 entries
        for i in 0..entry_471_count {
            self.upload_boot_entry(
                boot_data,
                0x0471,
                entry_471_offset,
                entry_471_size,
                i,
                reporter,
            )?;
        }

        // Upload 472 entries
        for i in 0..entry_472_count {
            self.upload_boot_entry(
                boot_data,
                0x0472,
                entry_472_offset,
                entry_472_size,
                i,
                reporter,
            )?;
        }

        std::thread::sleep(std::time::Duration::from_secs(1));
        Ok(())
    }

    fn upload_boot_entry(
        &self,
        boot_data: &[u8],
        code: u16,
        table_offset: usize,
        entry_size: usize,
        index: usize,
        reporter: &Reporter,
    ) -> Result<()> {
        let entry_off = index
            .checked_mul(entry_size)
            .and_then(|v| v.checked_add(table_offset))
            .ok_or_else(|| {
                Error::Protocol(format!(
                    "0x{code:04x} entry {index} offset arithmetic overflow"
                ))
            })?;
        if entry_off + 57 > boot_data.len() {
            return Err(Error::Protocol(format!(
                "0x{code:04x} entry {index} extends past boot data"
            )));
        }

        let data_offset =
            u32::from_le_bytes(boot_data[entry_off + 45..entry_off + 49].try_into()?) as usize;
        let data_size =
            u32::from_le_bytes(boot_data[entry_off + 49..entry_off + 53].try_into()?) as usize;
        let data_delay = u32::from_le_bytes(boot_data[entry_off + 53..entry_off + 57].try_into()?);

        if data_size == 0 {
            return Ok(());
        }
        let data_end = data_offset.checked_add(data_size).ok_or_else(|| {
            Error::Protocol(format!(
                "0x{code:04x} entry {index} data offset+size overflow"
            ))
        })?;
        if data_end > boot_data.len() {
            return Err(Error::Protocol(format!(
                "0x{code:04x} entry {index} data extends past boot data"
            )));
        }

        // Boot data is sent as-is via control transfer. The maskrom ROM
        // handles any required decryption internally. RC4 encryption is
        // only used when writing boot images to persistent flash storage,
        // not during USB upload.
        let entry_data = &boot_data[data_offset..data_offset + data_size];

        reporter.verbose(&format!(
            "  Uploading 0x{code:04x} entry {index}: offset=0x{data_offset:x}, size={data_size}"
        ));
        self.send_vendor_request(code, entry_data, reporter)?;
        reporter.report(Report::ProgressDone);

        if data_delay > 0 {
            std::thread::sleep(std::time::Duration::from_millis(u64::from(data_delay)));
        }
        Ok(())
    }
}

// ── Loader-only methods (bulk CBW/CSW transfers) ──

impl Device<Loader> {
    /// Claim USB interface 0 for bulk transfers.
    fn claim_interface(&self) -> Result<()> {
        if self.handle.kernel_driver_active(0).unwrap_or(false) {
            self.handle
                .detach_kernel_driver(0)
                .map_err(|e| Error::Device(format!("Failed to detach kernel driver: {e}")))?;
        }
        self.handle
            .claim_interface(0)
            .map_err(|e| Error::Device(format!("Failed to claim interface 0: {e}")))?;

        // Clear any stale HALT condition on the bulk endpoints. A previous
        // interrupted transfer (Ctrl+C, timeout, crash) can leave an endpoint
        // stalled, causing all subsequent bulk transfers to fail until cleared.
        let _ = self.handle.clear_halt(self.epin);
        let _ = self.handle.clear_halt(self.epout);

        // Drain stale data from the IN endpoint. An interrupted transfer may
        // have left partial CSW bytes in the device's TX buffer — these shift
        // subsequent reads and corrupt the CSW signature check.
        self.flush_in_endpoint();

        Ok(())
    }

    /// Bulk send with 128 KB chunking. Retries once on timeout.
    ///
    /// `rusb` returns `Ok(n)` for partial transfers on timeout (when n > 0),
    /// so `Err(Timeout)` only fires when zero bytes were sent — retry is safe.
    fn bulk_send(&self, data: &[u8]) -> Result<()> {
        let mut offset = 0;
        while offset < data.len() {
            let chunk = std::cmp::min(MAX_BULK_CHUNK, data.len() - offset);
            let result = self
                .handle
                .write_bulk(self.epout, &data[offset..offset + chunk], TIMEOUT);
            let sent = match result {
                Ok(0) => {
                    return Err(Error::Protocol(format!(
                        "Bulk send stalled at offset {offset}"
                    )));
                }
                Ok(n) => n,
                Err(rusb::Error::Timeout) => {
                    // Retry once
                    self.handle
                        .write_bulk(self.epout, &data[offset..offset + chunk], TIMEOUT)
                        .map_err(|e| {
                            Error::Protocol(format!(
                                "Bulk send failed at offset {offset} after retry: {e}"
                            ))
                        })?
                }
                Err(e) => {
                    return Err(Error::Protocol(format!(
                        "Bulk send failed at offset {offset}: {e}"
                    )));
                }
            };
            offset += sent;
        }
        Ok(())
    }

    /// Bulk receive. Stops on short/zero-length packets (end of USB transfer phase).
    /// Returns actual bytes received (may be less than `total`).
    ///
    /// `rusb` returns `Ok(n)` for partial reads on timeout (when n > 0),
    /// so `Err(Timeout)` only fires when zero bytes were received — retry is safe.
    fn bulk_recv(&self, total: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; total];
        let mut offset = 0;
        while offset < total {
            let result = self
                .handle
                .read_bulk(self.epin, &mut buf[offset..], TIMEOUT);
            let n = match result {
                Ok(n) => n,
                Err(rusb::Error::Timeout) if offset > 0 => {
                    // Already got some data, treat timeout as end of transfer
                    break;
                }
                Err(rusb::Error::Timeout) => {
                    // Retry once on first read
                    self.handle
                        .read_bulk(self.epin, &mut buf[offset..], TIMEOUT)
                        .map_err(|e| {
                            Error::Protocol(format!(
                                "Bulk recv failed at offset {offset} after retry: {e}"
                            ))
                        })?
                }
                Err(e) => {
                    return Err(Error::Protocol(format!(
                        "Bulk recv failed at offset {offset}: {e}"
                    )));
                }
            };
            offset += n;
            // Short packet (less than endpoint max) signals end of transfer phase
            if n < usize::from(self.max_packet_size) {
                break;
            }
        }
        buf.truncate(offset);
        Ok(buf)
    }

    fn recv_csw(&self, tag: u32) -> Result<u8> {
        let csw_buf = self.bulk_recv(13)?;
        if csw_buf.len() < 13 {
            return Err(Error::Protocol(format!(
                "Short CSW: got {} bytes, expected 13",
                csw_buf.len()
            )));
        }
        parse_csw(&csw_buf[..13].try_into()?, tag)
    }

    /// Send CBW, receive CSW. No data phase.
    fn execute_nodata(&self, cbw: &[u8; 31], tag: u32) -> Result<u8> {
        self.bulk_send(cbw)?;
        self.recv_csw(tag)
    }

    /// Send CBW, receive data, receive CSW.
    fn execute_read(&self, cbw: &[u8; 31], tag: u32, len: usize) -> Result<Vec<u8>> {
        self.bulk_send(cbw)?;
        let data = self.bulk_recv(len)?;
        let status = self.recv_csw(tag)?;
        if status != 0 {
            return Err(Error::Protocol(format!(
                "Command failed with status {status}"
            )));
        }
        Ok(data)
    }

    /// Send CBW, send data, receive CSW.
    fn execute_write(&self, cbw: &[u8; 31], tag: u32, data: &[u8]) -> Result<u8> {
        self.bulk_send(cbw)?;
        self.bulk_send(data)?;
        self.recv_csw(tag)
    }

    /// Clear HALT condition on both bulk endpoints and drain stale data.
    /// Call this to recover from a stalled pipe (e.g. after an interrupted transfer).
    pub fn clear_endpoints(&self) {
        let _ = self.handle.clear_halt(self.epin);
        let _ = self.handle.clear_halt(self.epout);
        self.flush_in_endpoint();
    }

    /// Drain any stale data from the IN endpoint. An interrupted transfer
    /// may have left partial response bytes queued, which shift subsequent
    /// reads and corrupt framing (e.g. CSW signature mismatch).
    fn flush_in_endpoint(&self) {
        let mut buf = [0u8; 512];
        loop {
            match self
                .handle
                .read_bulk(self.epin, &mut buf, Duration::from_millis(100))
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {} // discard stale data
            }
        }
    }

    // ── Commands ──

    pub fn test_unit_ready(&self) -> Result<bool> {
        let tag = gen_cbw_tag();
        let cbw = build_cbw(tag, 0, FLAG_IN, 6, 0x00, 0x00, 0, 0);
        let status = self.execute_nodata(&cbw, tag)?;
        Ok(status == 0)
    }

    pub fn read_flash_info(&self) -> Result<FlashInfo> {
        let tag = gen_cbw_tag();
        let cbw = build_cbw(tag, 11, FLAG_IN, 6, 0x1a, 0x00, 0, 0);
        let data = self.execute_read(&cbw, tag, 512)?;

        // Validate minimum expected size
        if data.len() < 11 {
            return Err(Error::Protocol(format!(
                "Flash info response too short: got {} bytes, expected 11",
                data.len()
            )));
        }

        Ok(FlashInfo {
            sector_total: u32::from_le_bytes([data[0], data[1], data[2], data[3]]),
            block_size: u16::from_le_bytes([data[4], data[5]]),
            page_size: data[6],
            ecc_bits: data[7],
            access_time: data[8],
            manufacturer: data[9],
            chip_select: data[10],
        })
    }

    pub fn read_capability(&self) -> Result<[u8; 8]> {
        let tag = gen_cbw_tag();
        let cbw = build_cbw(tag, 8, FLAG_IN, 6, 0xaa, 0x00, 0, 0);
        let data = self.execute_read(&cbw, tag, 8)?;

        if data.len() < 8 {
            return Err(Error::Protocol(format!(
                "Capability response too short: got {} bytes, expected 8",
                data.len()
            )));
        }

        let mut cap = [0u8; 8];
        cap.copy_from_slice(&data[..8]);
        Ok(cap)
    }

    /// Read sectors from flash. Automatically chunks to `MAX_LBA_SECTORS`.
    pub fn read_lba(&self, sector: u32, total_sectors: u32) -> Result<Vec<u8>> {
        let capacity = (total_sectors as usize).checked_mul(512).ok_or_else(|| {
            Error::Protocol(format!(
                "Read too large: {total_sectors} sectors exceeds address space"
            ))
        })?;
        let mut result = Vec::with_capacity(capacity);
        let mut remaining = total_sectors;
        let mut addr = sector;
        while remaining > 0 {
            #[allow(clippy::cast_possible_truncation)]
            // Safe: min with MAX_LBA_SECTORS (16384) which fits in u16
            let n = std::cmp::min(u32::from(MAX_LBA_SECTORS), remaining) as u16;
            let byte_len = u32::from(n) * 512;
            let tag = gen_cbw_tag();
            let cbw = build_cbw(tag, byte_len, FLAG_IN, 10, 0x14, 0x00, addr, n);
            #[allow(clippy::cast_possible_truncation)]
            // Safe: byte_len <= MAX_LBA_SECTORS * 512 < usize::MAX
            let data = self.execute_read(&cbw, tag, byte_len as usize)?;
            result.extend_from_slice(&data);
            addr += u32::from(n);
            remaining -= u32::from(n);
        }
        Ok(result)
    }

    /// Write a single LBA chunk (up to `MAX_LBA_SECTORS`). Retries once on CSW error.
    pub fn write_lba_raw(&self, sector: u32, count: u16, data: &[u8]) -> Result<()> {
        let byte_len = u32::from(count) * 512;
        let tag = gen_cbw_tag();
        let cbw = build_cbw(tag, byte_len, FLAG_OUT, 10, 0x15, 0x00, sector, count);
        let status = self.execute_write(&cbw, tag, data)?;
        if status != 0 {
            // Retry once
            let tag = gen_cbw_tag();
            let cbw = build_cbw(tag, byte_len, FLAG_OUT, 10, 0x15, 0x00, sector, count);
            let status = self.execute_write(&cbw, tag, data)?;
            if status != 0 {
                return Err(Error::Protocol(format!(
                    "WriteLBA failed at sector {sector} after retry"
                )));
            }
        }
        Ok(())
    }

    /// Write sectors to flash. Automatically chunks to `MAX_LBA_SECTORS`.
    /// Calls `on_progress(written_sectors, total_sectors)` after each chunk.
    pub fn write_lba(
        &self,
        sector: u32,
        data: &[u8],
        mut on_progress: impl FnMut(u32, u32),
    ) -> Result<()> {
        #[allow(clippy::cast_possible_truncation)] // Validated: sectors <= u32::MAX / 512
        let total_sectors = u32::try_from(data.len().div_ceil(512)).map_err(|_| {
            Error::Protocol(format!(
                "Data too large: {} bytes exceeds maximum flashable size",
                data.len()
            ))
        })?;
        let mut written: u32 = 0;
        let mut addr = sector;
        let mut offset = 0usize;
        let max_chunk_bytes = usize::from(MAX_LBA_SECTORS) * 512;
        let mut chunk = vec![0u8; max_chunk_bytes];
        while written < total_sectors {
            #[allow(clippy::cast_possible_truncation)]
            // Safe: min with MAX_LBA_SECTORS (16384) which fits in u16
            let n = std::cmp::min(u32::from(MAX_LBA_SECTORS), total_sectors - written) as u16;
            let byte_len = usize::from(n) * 512;
            let end = std::cmp::min(offset + byte_len, data.len());
            chunk[..byte_len].fill(0);
            chunk[..end - offset].copy_from_slice(&data[offset..end]);
            self.write_lba_raw(addr, n, &chunk[..byte_len])?;
            written += u32::from(n);
            addr += u32::from(n);
            offset += byte_len;
            on_progress(written, total_sectors);
        }
        Ok(())
    }

    pub fn erase_lba(&self, sector: u32, total_sectors: u32) -> Result<()> {
        let mut remaining = total_sectors;
        let mut addr = sector;
        while remaining > 0 {
            #[allow(clippy::cast_possible_truncation)]
            // Safe: min with MAX_LBA_SECTORS (16384) which fits in u16
            let n = std::cmp::min(u32::from(MAX_LBA_SECTORS), remaining) as u16;
            let tag = gen_cbw_tag();
            let cbw = build_cbw(tag, 0, FLAG_OUT, 10, 0x25, 0x00, addr, n);
            let status = self.execute_nodata(&cbw, tag)?;
            if status != 0 {
                return Err(Error::Protocol(format!("EraseLBA failed at sector {addr}")));
            }
            addr += u32::from(n);
            remaining -= u32::from(n);
        }
        Ok(())
    }

    /// Erase raw NAND blocks. Opcode 0x0b (`ERASE_FORCE`).
    ///
    /// Unlike `erase_lba` (opcode 0x25), this performs actual NAND block erase
    /// and is required for SPI-NAND devices. The address is in blocks (not sectors).
    /// `sectors_per_block` from `FlashInfo` is used to convert.
    pub fn erase_blocks(&self, block: u32, count: u32) -> Result<()> {
        const MAX_ERASE_BLOCKS: u32 = 16;
        let mut remaining = count;
        let mut addr = block;
        while remaining > 0 {
            #[allow(clippy::cast_possible_truncation)]
            // Safe: min with MAX_ERASE_BLOCKS (16) which fits in u16
            let n = std::cmp::min(MAX_ERASE_BLOCKS, remaining) as u16;
            let tag = gen_cbw_tag();
            let cbw = build_cbw(tag, 0, FLAG_OUT, 10, 0x0b, 0x00, addr, n);
            let status = self.execute_nodata(&cbw, tag)?;
            if status != 0 {
                return Err(Error::Protocol(format!(
                    "EraseBlock failed at block {addr}"
                )));
            }
            addr += u32::from(n);
            remaining -= u32::from(n);
        }
        Ok(())
    }

    /// Read from vendor storage. Opcode 0x27.
    /// index = item ID (e.g. 1 for `SN_ID`), `vs_type` = 0 for vendor partition.
    pub fn vs_read(&self, index: u16, vs_type: u16) -> Result<Vec<u8>> {
        let tag = gen_cbw_tag();
        let address = (u32::from(index) << 16) | u32::from(vs_type);
        let len: u16 = 1024;
        let cbw = build_cbw(tag, u32::from(len), FLAG_IN, 10, 0x27, 0x00, address, len);
        self.execute_read(&cbw, tag, len as usize)
    }

    /// Write to vendor storage. Opcode 0x26.
    pub fn vs_write(&self, index: u16, vs_type: u16, data: &[u8]) -> Result<()> {
        let tag = gen_cbw_tag();
        let address = (u32::from(index) << 16) | u32::from(vs_type);
        let len = u16::try_from(data.len()).map_err(|_| {
            Error::Protocol(format!(
                "Vendor storage write too large: {} bytes exceeds u16 maximum",
                data.len()
            ))
        })?;
        let cbw = build_cbw(tag, u32::from(len), FLAG_OUT, 10, 0x26, 0x00, address, len);
        let status = self.execute_write(&cbw, tag, data)?;
        if status != 0 {
            return Err(Error::Protocol(format!(
                "VS write failed with status {status}"
            )));
        }
        Ok(())
    }

    pub fn reset_device(&self, subcode: u8) -> Result<()> {
        let tag = gen_cbw_tag();
        let cbw = build_cbw(tag, 0, FLAG_OUT, 6, 0xff, subcode, 0, 0);
        let status = self.execute_nodata(&cbw, tag)?;
        if status != 0 {
            return Err(Error::Protocol("ResetDevice failed".to_string()));
        }
        Ok(())
    }
}

/// USB device info from enumeration — all fields parsed from descriptors.
pub struct DeviceInfo {
    pub pid: u16,
    pub chip_name: String,
    pub mode: String,
    pub path: String,
    pub manufacturer: Option<String>,
    #[allow(dead_code)] // Parsed from USB descriptor, not currently displayed
    pub product: Option<String>,
    pub serial: Option<String>,
}

/// Format a USB device's bus/port topology path (e.g. "1-2.3").
/// Stable across reconnects as long as the physical port stays the same.
pub fn usb_path<C: rusb::UsbContext>(device: &rusb::Device<C>) -> String {
    let bus = device.bus_number();
    match device.port_numbers() {
        Ok(ports) if !ports.is_empty() => {
            let ports: Vec<String> = ports.iter().map(std::string::ToString::to_string).collect();
            format!("{bus}-{}", ports.join("."))
        }
        _ => format!("{bus}-{}", device.address()),
    }
}

pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    let ctx = Context::new().map_err(|e| Error::Device(format!("Failed to init libusb: {e}")))?;
    let mut devices = Vec::new();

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

        let pid = desc.product_id();

        // Read string descriptors (best-effort, no interface claim needed)
        let (manufacturer, product, serial) = device
            .open()
            .ok()
            .and_then(|h| {
                let lang = h
                    .read_languages(Duration::from_millis(200))
                    .ok()?
                    .into_iter()
                    .next()?;
                let mfr = h
                    .read_manufacturer_string(lang, &desc, Duration::from_millis(200))
                    .ok()
                    .filter(|s| !s.is_empty());
                let prod = h
                    .read_product_string(lang, &desc, Duration::from_millis(200))
                    .ok()
                    .filter(|s| !s.is_empty());
                let ser = h
                    .read_serial_number_string(lang, &desc, Duration::from_millis(200))
                    .ok()
                    .filter(|s| !s.is_empty());
                Some((mfr, prod, ser))
            })
            .unwrap_or((None, None, None));

        let path = usb_path(&device);

        if let Some(chip_name) = chip_name_for_pid(pid) {
            // Known maskrom/loader PID — detect mode
            let bcd_loader = (desc.usb_version().sub_minor() & 0x01) == 1;
            let has_strings = manufacturer.is_some();
            let maskrom = !bcd_loader && !has_strings;
            let mode = if maskrom { "maskrom" } else { "loader" };

            devices.push(DeviceInfo {
                pid,
                chip_name: chip_name.to_string(),
                mode: mode.to_string(),
                path,
                manufacturer,
                product,
                serial,
            });
        } else {
            // Unknown PID (e.g. 0x0019) — device is running
            devices.push(DeviceInfo {
                pid,
                chip_name: product.clone().unwrap_or_else(|| format!("0x{pid:04x}")),
                mode: "running".to_string(),
                path,
                manufacturer,
                product,
                serial,
            });
        }
    }

    Ok(devices)
}

pub fn open_device(path_filter: Option<&str>, serial_filter: Option<&str>) -> Result<OpenedDevice> {
    let ctx = Context::new().map_err(|e| Error::Device(format!("Failed to init libusb: {e}")))?;
    let devices = ctx
        .devices()
        .map_err(|e| Error::Device(format!("Failed to list USB devices: {e}")))?;

    // When a serial prefix is given, resolve it to a unique device first.
    // This mirrors jj-style shortest-unique-prefix matching.
    let target_path: Option<String> = if let Some(prefix) = serial_filter {
        let mut matches: Vec<(String, String)> = Vec::new();
        for device in devices.iter() {
            let Ok(desc) = device.device_descriptor() else {
                continue;
            };
            if desc.vendor_id() != ROCKCHIP_VID || chip_name_for_pid(desc.product_id()).is_none() {
                continue;
            }
            let serial = device
                .open()
                .ok()
                .and_then(|h| {
                    let lang = h
                        .read_languages(Duration::from_millis(200))
                        .ok()?
                        .into_iter()
                        .next()?;
                    h.read_serial_number_string(lang, &desc, Duration::from_millis(200))
                        .ok()
                })
                .unwrap_or_default();
            if serial.starts_with(prefix) {
                matches.push((usb_path(&device), serial));
            }
        }
        match matches.len() {
            0 => {
                return Err(Error::Protocol(format!(
                    "No Rockchip device with serial matching prefix \"{prefix}\""
                )));
            }
            1 => Some(matches.remove(0).0),
            _ => {
                let serials: Vec<&str> = matches.iter().map(|(_, s)| s.as_str()).collect();
                return Err(Error::Protocol(format!(
                    "Serial prefix \"{prefix}\" is ambiguous, matches: {}",
                    serials.join(", ")
                )));
            }
        }
    } else {
        None
    };

    // Determine which path to match: explicit --device takes priority, then serial-resolved path
    let match_path = path_filter.or(target_path.as_deref());

    for device in devices.iter() {
        let Ok(desc) = device.device_descriptor() else {
            continue;
        };

        if desc.vendor_id() != ROCKCHIP_VID {
            continue;
        }

        let Some(chip_name) = chip_name_for_pid(desc.product_id()) else {
            continue;
        };

        if let Some(match_path) = match_path
            && usb_path(&device) != match_path
        {
            continue;
        }

        let handle = device
            .open()
            .map_err(|e| Error::Device(format!("Failed to open device: {e}")))?;

        // Find bulk endpoints
        let config = device
            .active_config_descriptor()
            .map_err(|e| Error::Device(format!("Failed to get config descriptor: {e}")))?;

        let mut epin: Option<u8> = None;
        let mut epout: Option<u8> = None;
        let mut max_packet_size: u16 = 512; // default to USB 2.0 HS

        for interface in config.interfaces() {
            for setting in interface.descriptors() {
                for endpoint in setting.endpoint_descriptors() {
                    if endpoint.transfer_type() == rusb::TransferType::Bulk {
                        if endpoint.direction() == rusb::Direction::In {
                            epin = Some(endpoint.address());
                            max_packet_size = endpoint.max_packet_size();
                        } else {
                            epout = Some(endpoint.address());
                        }
                    }
                }
            }
        }

        let epin = epin.ok_or_else(|| Error::Device("No bulk IN endpoint found".to_string()))?;
        let epout = epout.ok_or_else(|| Error::Device("No bulk OUT endpoint found".to_string()))?;

        // Detect maskrom vs loader mode.
        // bcdUSB bit 0 is unreliable on some chips (e.g. RV1106 always reports 0x0200).
        // In loader mode, the device has a manufacturer string descriptor.
        // In maskrom mode, string descriptors are absent or empty.
        let maskrom = {
            let bcd_loader = (desc.usb_version().sub_minor() & 0x01) == 1;
            let has_strings = desc.manufacturer_string_index().is_some()
                && handle
                    .read_languages(Duration::from_millis(200))
                    .ok()
                    .and_then(|langs| langs.first().copied())
                    .and_then(|lang| {
                        handle
                            .read_manufacturer_string(lang, &desc, Duration::from_millis(200))
                            .ok()
                    })
                    .is_some_and(|s| !s.is_empty());
            !bcd_loader && !has_strings
        };

        let pid = desc.product_id();
        let chip_name = chip_name.to_string();

        if maskrom {
            return Ok(OpenedDevice::Maskrom(Device {
                handle,
                epin,
                epout,
                pid,
                chip_name,
                max_packet_size,
                _mode: std::marker::PhantomData,
            }));
        }

        let dev = Device {
            handle,
            epin,
            epout,
            pid,
            chip_name,
            max_packet_size,
            _mode: std::marker::PhantomData,
        };
        // Claim interface for loader mode (bulk transfers).
        // Maskrom devices only need control transfers (endpoint 0)
        // and claiming the interface can interfere on macOS.
        dev.claim_interface()?;
        return Ok(OpenedDevice::Loader(dev));
    }

    Err(Error::Protocol(
        "No Rockchip device found. Is the device connected and in maskrom/loader mode?".to_string(),
    ))
}

/// Poll USB bus until a loader-mode device appears, with timeout.
/// Used after maskrom boot upload when the device re-enumerates.
pub fn wait_for_loader(
    path_filter: Option<&str>,
    timeout_secs: u64,
    reporter: &Reporter,
) -> Result<Device<Loader>> {
    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match open_device(path_filter, None) {
            Ok(OpenedDevice::Loader(dev)) => {
                reporter.report(Report::ProgressDone);
                return Ok(dev);
            }
            Ok(OpenedDevice::Maskrom(_)) | Err(_) if std::time::Instant::now() < deadline => {
                reporter.report(Report::Progress(&crate::reporter::Msg(&format!(
                    "Waiting for device to appear (attempt {attempt})..."
                ))));
                std::thread::sleep(Duration::from_millis(500));
            }
            Ok(OpenedDevice::Maskrom(_)) => {
                reporter.report(Report::ProgressDone);
                return Err(Error::Device(
                    "Device still in maskrom mode after boot upload".to_string(),
                ));
            }
            Err(e) => {
                reporter.report(Report::ProgressDone);
                return Err(e);
            }
        }
    }
}

/// Poll USB bus until any Rockchip device (maskrom or loader) appears.
/// Used after ADB reboot when the device mode is unknown (SPI-NAND enters
/// maskrom via bootrom, while eMMC/SD may enter loader directly).
pub fn wait_for_any_device(
    path_filter: Option<&str>,
    timeout_secs: u64,
    reporter: &Reporter,
) -> Result<OpenedDevice> {
    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match open_device(path_filter, None) {
            Ok(dev) => {
                reporter.report(Report::ProgressDone);
                return Ok(dev);
            }
            Err(_) if std::time::Instant::now() < deadline => {
                reporter.report(Report::Progress(&crate::reporter::Msg(&format!(
                    "Waiting for device to appear (attempt {attempt})..."
                ))));
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => {
                reporter.report(Report::ProgressDone);
                return Err(e);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn cbw_signature_and_tag() {
        let cbw = build_cbw(0xDE_ADBEEF, 512, FLAG_IN, 6, 0x14, 0x00, 0x1000, 1);
        assert_eq!(cbw.len(), 31);
        // Signature: big-endian "USBC"
        assert_eq!(&cbw[0..4], &0x5553_4243u32.to_be_bytes());
        // Tag: big-endian
        assert_eq!(&cbw[4..8], &0xDE_ADBEEFu32.to_be_bytes());
    }

    #[test]
    fn cbw_data_length_little_endian() {
        let cbw = build_cbw(1, 0x00_020_000, FLAG_OUT, 10, 0x15, 0x00, 0, 256);
        // data_len at bytes 8..12 is little-endian
        assert_eq!(&cbw[8..12], &0x00_020_000u32.to_le_bytes());
    }

    #[test]
    fn cbw_flag_and_opcode() {
        let cbw = build_cbw(1, 0, FLAG_IN, 6, 0xAA, 0xBB, 0, 0);
        assert_eq!(cbw[0x0C], FLAG_IN);
        assert_eq!(cbw[0x0D], 0); // lun
        assert_eq!(cbw[0x0E], 6); // cmdlen
        assert_eq!(cbw[0x0F], 0xAA); // opcode
        assert_eq!(cbw[0x10], 0xBB); // subcode
    }

    #[test]
    fn cbw_address_big_endian() {
        let cbw = build_cbw(1, 0, FLAG_IN, 10, 0x14, 0x00, 0x12_345_678, 0x0100);
        assert_eq!(&cbw[0x11..0x15], &0x12_345_678u32.to_be_bytes());
        assert_eq!(&cbw[0x16..0x18], &0x0100u16.to_be_bytes());
    }

    #[test]
    fn csw_parse_valid() {
        let mut buf = [0u8; 13];
        buf[0..4].copy_from_slice(&CSW_SIGNATURE.to_be_bytes());
        buf[4..8].copy_from_slice(&0xAA_BBCCDDu32.to_be_bytes());
        buf[0x0C] = 0; // status OK
        assert_eq!(parse_csw(&buf, 0xAA_BBCCDD).expect("unwrap"), 0);
    }

    #[test]
    fn csw_parse_nonzero_status() {
        let mut buf = [0u8; 13];
        buf[0..4].copy_from_slice(&CSW_SIGNATURE.to_be_bytes());
        buf[4..8].copy_from_slice(&42u32.to_be_bytes());
        buf[0x0C] = 1; // status error
        assert_eq!(parse_csw(&buf, 42).expect("unwrap"), 1);
    }

    #[test]
    fn csw_bad_signature() {
        let mut buf = [0u8; 13];
        buf[0..4].copy_from_slice(&0x00_000_000u32.to_be_bytes());
        buf[4..8].copy_from_slice(&1u32.to_be_bytes());
        let err = parse_csw(&buf, 1).unwrap_err();
        assert!(
            matches!(err, Error::Protocol(ref msg) if msg.contains("bad CSW signature")),
            "got: {err}"
        );
    }

    #[test]
    fn csw_tag_mismatch() {
        let mut buf = [0u8; 13];
        buf[0..4].copy_from_slice(&CSW_SIGNATURE.to_be_bytes());
        buf[4..8].copy_from_slice(&99u32.to_be_bytes());
        let err = parse_csw(&buf, 100).unwrap_err();
        assert!(
            matches!(err, Error::Protocol(ref msg) if msg.contains("tag mismatch")),
            "got: {err}"
        );
    }

    #[test]
    fn chip_name_known_pid() {
        assert_eq!(chip_name_for_pid(0x110c), Some("RK1106"));
        assert_eq!(chip_name_for_pid(0x350b), Some("RK3588"));
        assert_eq!(chip_name_for_pid(0x330d), Some("PX30"));
    }

    #[test]
    fn chip_name_unknown_pid() {
        assert_eq!(chip_name_for_pid(0x0019), None);
        assert_eq!(chip_name_for_pid(0x0000), None);
        assert_eq!(chip_name_for_pid(0xFFFF), None);
    }
}
