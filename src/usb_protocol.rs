// Rockchip USB protocol implementation (CBW/CSW, bulk transfers, commands)

use rusb::{Context, DeviceHandle, UsbContext};
use std::time::Duration;

const ROCKCHIP_VID: u16 = 0x2207;
const TIMEOUT: Duration = Duration::from_millis(2000);
const MAX_BULK_CHUNK: usize = 131072; // 128 KB
const MAX_LBA_SECTORS: u16 = 16384; // 8 MiB per raw command

const CBW_SIGNATURE: u32 = 0x55534243; // "USBC"
const CSW_SIGNATURE: u32 = 0x55534253; // "USBS"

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

pub struct DeviceCtx {
    pub handle: DeviceHandle<Context>,
    pub epin: u8,
    pub epout: u8,
    pub maskrom: bool,
    pub pid: u16,
    pub chip_name: String,
}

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

fn gen_tag() -> u32 {
    let mut tag: u32 = 0;
    for _ in 0..4 {
        tag = (tag << 8) | (rand::random::<u8>() as u32);
    }
    tag
}

/// Build a 31-byte CBW. Mixed endianness per spec.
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
    // signature: big-endian
    cbw[0..4].copy_from_slice(&CBW_SIGNATURE.to_be_bytes());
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
fn parse_csw(buf: &[u8; 13], expected_tag: u32) -> Result<u8, String> {
    let sig = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if sig != CSW_SIGNATURE {
        return Err(format!(
            "Protocol error: bad CSW signature 0x{sig:08x}, expected 0x{CSW_SIGNATURE:08x}"
        ));
    }
    let tag = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if tag != expected_tag {
        return Err(format!(
            "Protocol error: tag mismatch (got 0x{tag:08x}, expected 0x{expected_tag:08x})"
        ));
    }
    Ok(buf[0x0C])
}

impl DeviceCtx {
    /// Bulk send with 128 KB chunking. Retries once on timeout.
    fn bulk_send(&self, data: &[u8]) -> Result<(), String> {
        let mut offset = 0;
        while offset < data.len() {
            let chunk = std::cmp::min(MAX_BULK_CHUNK, data.len() - offset);
            let result = self
                .handle
                .write_bulk(self.epout, &data[offset..offset + chunk], TIMEOUT);
            let sent = match result {
                Ok(n) => n,
                Err(rusb::Error::Timeout) => {
                    // Retry once
                    self.handle
                        .write_bulk(self.epout, &data[offset..offset + chunk], TIMEOUT)
                        .map_err(|e| format!("Bulk send failed at offset {offset} after retry: {e}"))?
                }
                Err(e) => return Err(format!("Bulk send failed at offset {offset}: {e}")),
            };
            offset += sent;
        }
        Ok(())
    }

    /// Bulk receive. Retries once on timeout.
    fn bulk_recv(&self, total: usize) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; total];
        let mut offset = 0;
        while offset < total {
            let result = self
                .handle
                .read_bulk(self.epin, &mut buf[offset..], TIMEOUT);
            let n = match result {
                Ok(n) => n,
                Err(rusb::Error::Timeout) => {
                    // Retry once
                    self.handle
                        .read_bulk(self.epin, &mut buf[offset..], TIMEOUT)
                        .map_err(|e| format!("Bulk recv failed at offset {offset} after retry: {e}"))?
                }
                Err(e) => return Err(format!("Bulk recv failed at offset {offset}: {e}")),
            };
            offset += n;
        }
        Ok(buf)
    }

    /// Send CBW, receive CSW. No data phase.
    fn execute_nodata(&self, cbw: &[u8; 31], tag: u32) -> Result<u8, String> {
        self.bulk_send(cbw)?;
        let csw_buf = self.bulk_recv(13)?;
        parse_csw(csw_buf[..13].try_into().unwrap(), tag)
    }

    /// Send CBW, receive data, receive CSW.
    fn execute_read(&self, cbw: &[u8; 31], tag: u32, len: usize) -> Result<Vec<u8>, String> {
        self.bulk_send(cbw)?;
        let data = self.bulk_recv(len)?;
        let csw_buf = self.bulk_recv(13)?;
        let status = parse_csw(csw_buf[..13].try_into().unwrap(), tag)?;
        if status != 0 {
            return Err(format!("Command failed with status {status}"));
        }
        Ok(data)
    }

    /// Send CBW, send data, receive CSW.
    fn execute_write(&self, cbw: &[u8; 31], tag: u32, data: &[u8]) -> Result<u8, String> {
        self.bulk_send(cbw)?;
        self.bulk_send(data)?;
        let csw_buf = self.bulk_recv(13)?;
        parse_csw(csw_buf[..13].try_into().unwrap(), tag)
    }

    // ── Commands ──

    pub fn test_unit_ready(&self) -> Result<bool, String> {
        let tag = gen_tag();
        let cbw = build_cbw(tag, 0, FLAG_IN, 6, 0x00, 0x00, 0, 0);
        let status = self.execute_nodata(&cbw, tag)?;
        Ok(status == 0)
    }

    pub fn read_flash_info(&self) -> Result<FlashInfo, String> {
        let tag = gen_tag();
        let cbw = build_cbw(tag, 512, FLAG_IN, 6, 0x1a, 0x00, 0, 0);
        let data = self.execute_read(&cbw, tag, 512)?;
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

    pub fn read_capability(&self) -> Result<[u8; 8], String> {
        let tag = gen_tag();
        let cbw = build_cbw(tag, 8, FLAG_IN, 6, 0xaa, 0x00, 0, 0);
        let data = self.execute_read(&cbw, tag, 8)?;
        let mut cap = [0u8; 8];
        cap.copy_from_slice(&data[..8]);
        Ok(cap)
    }

    /// Read sectors from flash. Automatically chunks to MAX_LBA_SECTORS.
    pub fn read_lba(&self, sector: u32, total_sectors: u16) -> Result<Vec<u8>, String> {
        let mut result = Vec::with_capacity(total_sectors as usize * 512);
        let mut remaining = total_sectors;
        let mut addr = sector;
        while remaining > 0 {
            let n = std::cmp::min(MAX_LBA_SECTORS, remaining);
            let byte_len = n as u32 * 512;
            let tag = gen_tag();
            let cbw = build_cbw(tag, byte_len, FLAG_IN, 10, 0x14, 0x00, addr, n);
            let data = self.execute_read(&cbw, tag, byte_len as usize)?;
            result.extend_from_slice(&data);
            addr += n as u32;
            remaining -= n;
        }
        Ok(result)
    }

    /// Write a single LBA chunk (up to MAX_LBA_SECTORS). Retries once on CSW error.
    pub fn write_lba_raw(&self, sector: u32, count: u16, data: &[u8]) -> Result<(), String> {
        let byte_len = count as u32 * 512;
        let tag = gen_tag();
        let cbw = build_cbw(tag, byte_len, FLAG_OUT, 10, 0x15, 0x00, sector, count);
        let status = self.execute_write(&cbw, tag, data)?;
        if status != 0 {
            // Retry once
            let tag = gen_tag();
            let cbw = build_cbw(tag, byte_len, FLAG_OUT, 10, 0x15, 0x00, sector, count);
            let status = self.execute_write(&cbw, tag, data)?;
            if status != 0 {
                return Err(format!("WriteLBA failed at sector {sector} after retry"));
            }
        }
        Ok(())
    }

    /// Write sectors to flash. Automatically chunks to MAX_LBA_SECTORS.
    pub fn write_lba(&self, sector: u32, data: &[u8]) -> Result<(), String> {
        let total_sectors = ((data.len() + 511) / 512) as u16;
        let mut remaining = total_sectors;
        let mut addr = sector;
        let mut offset = 0usize;
        while remaining > 0 {
            let n = std::cmp::min(MAX_LBA_SECTORS, remaining);
            let byte_len = n as usize * 512;
            let end = std::cmp::min(offset + byte_len, data.len());
            let mut chunk = vec![0u8; byte_len];
            chunk[..end - offset].copy_from_slice(&data[offset..end]);
            self.write_lba_raw(addr, n, &chunk)?;
            addr += n as u32;
            offset += byte_len;
            remaining -= n;
        }
        Ok(())
    }

    pub fn erase_lba(&self, sector: u32, total_sectors: u16) -> Result<(), String> {
        let mut remaining = total_sectors;
        let mut addr = sector;
        while remaining > 0 {
            let n = std::cmp::min(MAX_LBA_SECTORS, remaining);
            let tag = gen_tag();
            let cbw = build_cbw(tag, 0, FLAG_OUT, 10, 0x25, 0x00, addr, n);
            let status = self.execute_nodata(&cbw, tag)?;
            if status != 0 {
                return Err(format!("EraseLBA failed at sector {addr}"));
            }
            addr += n as u32;
            remaining -= n;
        }
        Ok(())
    }

    pub fn reset_device(&self, subcode: u8) -> Result<(), String> {
        let tag = gen_tag();
        let cbw = build_cbw(tag, 0, FLAG_OUT, 6, 0xff, subcode, 0, 0);
        let status = self.execute_nodata(&cbw, tag)?;
        if status != 0 {
            return Err("ResetDevice failed".to_string());
        }
        Ok(())
    }
}

pub fn open_device() -> Result<DeviceCtx, String> {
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

        let chip_name = match chip_name_for_pid(desc.product_id()) {
            Some(name) => name,
            None => continue,
        };

        let handle = device
            .open()
            .map_err(|e| format!("Failed to open device: {e}"))?;

        // Detach kernel driver if active on interface 0
        if handle.kernel_driver_active(0).unwrap_or(false) {
            handle
                .detach_kernel_driver(0)
                .map_err(|e| format!("Failed to detach kernel driver: {e}"))?;
        }

        handle
            .claim_interface(0)
            .map_err(|e| format!("Failed to claim interface 0: {e}"))?;

        // bcdUSB bit 0: 0 = maskrom, 1 = loader
        let maskrom = (desc.usb_version().sub_minor() & 0x01) == 0;

        // Find bulk endpoints
        let config = device
            .active_config_descriptor()
            .map_err(|e| format!("Failed to get config descriptor: {e}"))?;

        let mut epin: Option<u8> = None;
        let mut epout: Option<u8> = None;

        for interface in config.interfaces() {
            for setting in interface.descriptors() {
                for endpoint in setting.endpoint_descriptors() {
                    if endpoint.transfer_type() == rusb::TransferType::Bulk {
                        if endpoint.direction() == rusb::Direction::In {
                            epin = Some(endpoint.address());
                        } else {
                            epout = Some(endpoint.address());
                        }
                    }
                }
            }
        }

        let epin = epin.ok_or("No bulk IN endpoint found")?;
        let epout = epout.ok_or("No bulk OUT endpoint found")?;

        return Ok(DeviceCtx {
            handle,
            epin,
            epout,
            maskrom,
            pid: desc.product_id(),
            chip_name: chip_name.to_string(),
        });
    }

    Err("No Rockchip device found. Is the device connected and in maskrom/loader mode?".to_string())
}
