// Rockchip USB protocol implementation (CBW/CSW, bulk transfers, commands)

use rusb::{Context, DeviceHandle, UsbContext};

const ROCKCHIP_VID: u16 = 0x2207;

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

fn chip_name_for_pid(pid: u16) -> Option<&'static str> {
    KNOWN_PIDS.iter().find(|(p, _)| *p == pid).map(|(_, name)| *name)
}

pub fn open_device() -> Result<DeviceCtx, String> {
    let ctx = Context::new().map_err(|e| format!("Failed to init libusb: {e}"))?;

    for device in ctx.devices().map_err(|e| format!("Failed to list USB devices: {e}"))?.iter() {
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
