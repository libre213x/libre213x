// SPDX-License-Identifier: GPL-2.0-only

//! Pure-Rust USB control (`nusb`) HID transport for unclaimed HID-only / ROM interfaces
//! (e.g. `345f:0001` with `bNumEndpoints == 0` where Linux `usbhid` creates no `/dev/hidraw*` node,
//! and mask ROM `534d:2130` / `534d:2131`).

use std::fmt;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::time::Duration;

use nusb::MaybeFuture;
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient};

use crate::proto::ProtoError;
use crate::proto::chip::{ChipFamily, is_hid_only_pid, is_s_series_pid, lookup_known_device};
use crate::proto::wire::{
    BULK_REPORT_ID, BULK_REPORT_LEN, FEATURE_REPORT_LEN, Framing, HID_MAX_DESCRIPTOR_SIZE,
    OP_BULK_FLASH_ARM, OP_READ_FLASH_8, OP_READ_FLASH_BURST, OP_WRITE_DATA, OSD_LIVE_REPORT2_ID,
    OSD_LIVE_REPORT2_LEN, PAYLOAD_LEN, ReadOnlyCmd, bulk_report3_wire_len,
    classify_report_descriptor, encode_feature_report, parse_hid_report_desc_len_from_config,
    validate_bulk_arm_report, validate_flash_report, validate_xfer8_report,
};

use crate::hid::lock::{DEVICE_LOCK_TIMEOUT, DeviceLock};
use crate::hid::transport::{DeviceInfo, Transport, TransportError, TransportKind};

const USB_CTRL_TIMEOUT: Duration = Duration::from_millis(5000);
const USB_CLASS_HID: u8 = 0x03;

fn clean_opt_string(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

/// Parse `nusb`'s `bus_id()` string into an 8-bit bus number.
///
/// On macOS, `nusb` formats `bus_id` as lowercase hex (`{:02x}` from IOKit `locationID >> 24`),
/// whereas Linux uses decimal strings and Windows uses PCI/ACPI location paths (`None`).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn parse_bus_id(bus_id: &str, is_macos: bool) -> Option<u8> {
    let trimmed = bus_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_macos {
        let hex = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .unwrap_or(trimmed);
        u8::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u8>().ok()
    }
}

/// Decide whether a non-Linux USB device should be exposed via `nusb` (`Usbfs`).
///
/// On macOS and Windows, normal-mode MS213x HID interfaces (`345f:2130..2133`, `534d:2109`) are
/// owned by the OS HID driver (`hidapi`). Only HID-only / Mask ROM PIDs (`345f:0001`,
/// `534d:2130`, `534d:2131`) or Windows devices explicitly bound to `WinUSB` are exposed via
/// `nusb`, avoiding duplicate `AmbiguousDevice` entries on single-device setups.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn allow_non_linux_usbfs_device(
    vid: u16,
    pid: u16,
    windows_driver: Option<&str>,
) -> bool {
    is_hid_only_pid(vid, pid) || windows_driver.is_some_and(|d| d.eq_ignore_ascii_case("winusb"))
}

#[cfg(not(target_os = "linux"))]
fn format_port_chain(bus_id: &str, port_chain: &[u8]) -> Option<String> {
    if bus_id.is_empty() {
        return None;
    }
    if port_chain.is_empty() {
        return Some(bus_id.to_string());
    }
    let chain = port_chain
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(".");
    Some(format!("{bus_id}-{chain}"))
}

#[cfg(target_os = "linux")]
fn read_sysfs_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Reconstruct kernel `usb_make_path() + /inputN` from a Linux sysfs USB device directory
/// so `hid_phys` matches `hidraw`'s `HID_PHYS` across normal <-> `345f:0001` re-enumeration.
#[cfg(target_os = "linux")]
pub(crate) fn reconstruct_linux_usb_phys(dev_dir: &Path, busnum: u8, iface: u8) -> Option<String> {
    let devpath = read_sysfs_text(&dev_dir.join("devpath")).or_else(|| {
        dev_dir
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|name| name.split_once('-').map(|(_, tail)| tail.to_string()))
    })?;
    let resolved = std::fs::canonicalize(dev_dir).ok()?;
    let components: Vec<String> = resolved
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let usb_bus = format!("usb{busnum}");
    for idx in (1..components.len()).rev() {
        if components[idx] == usb_bus {
            return Some(format!(
                "usb-{}-{devpath}/input{iface}",
                components[idx - 1]
            ));
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_interface_has_kernel_driver(dev_dir: &Path, iface: u8) -> bool {
    let Some(dev_name) = dev_dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let prefix = format!("{dev_name}:");
    let Ok(entries) = std::fs::read_dir(dev_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(&prefix) {
            continue;
        }
        let Some(if_str) = read_sysfs_text(&path.join("bInterfaceNumber")) else {
            continue;
        };
        if u8::from_str_radix(&if_str, 16).ok() == Some(iface) {
            return path.join("driver").exists();
        }
    }
    false
}

fn matches_id_filter(
    vid: u16,
    pid: u16,
    known_present: bool,
    custom_vid: Option<u16>,
    custom_pid: Option<u16>,
    hid_only_only: bool,
) -> bool {
    let custom_matches =
        || custom_vid.is_none_or(|v| v == vid) && custom_pid.is_none_or(|p| p == pid);
    if hid_only_only {
        if is_hid_only_pid(vid, pid) {
            return custom_matches();
        }
        return (custom_vid.is_some() || custom_pid.is_some()) && custom_matches();
    }
    if custom_vid.is_some() || custom_pid.is_some() {
        return custom_matches();
    }
    known_present
}

fn build_device_info(dev: &nusb::DeviceInfo, iface: u8) -> DeviceInfo {
    let vid = dev.vendor_id();
    let pid = dev.product_id();
    let known = lookup_known_device(vid, pid);

    #[cfg(target_os = "linux")]
    let (busnum, devnum, usb_port, hid_phys, path) = {
        let bus = dev.busnum();
        let addr = dev.device_address();
        let sysfs = dev.sysfs_path();
        let port = sysfs
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned);
        let phys = reconstruct_linux_usb_phys(sysfs, bus, iface);
        let dev_path = format!("/dev/bus/usb/{bus:03}/{addr:03}");
        (Some(bus), Some(addr), port, phys, dev_path)
    };

    #[cfg(not(target_os = "linux"))]
    let (busnum, devnum, usb_port, hid_phys, path) = {
        let bus_id = dev.bus_id();
        let addr = dev.device_address();
        let bus = parse_bus_id(bus_id, cfg!(target_os = "macos"));
        let port = format_port_chain(bus_id, dev.port_chain());
        let dev_path = format!("usb://{bus_id}:{addr}:{iface}");
        (bus, Some(addr), port, None, dev_path)
    };

    DeviceInfo {
        vid,
        pid,
        model_guess: known.and_then(|k| k.model),
        family_guess: known.and_then(|k| k.family_hint),
        is_s_series_pid: is_s_series_pid(vid, pid),
        is_hid_only: is_hid_only_pid(vid, pid),
        transport_kind: TransportKind::Usbfs,
        manufacturer: clean_opt_string(dev.manufacturer_string()),
        product: clean_opt_string(dev.product_string()),
        serial: clean_opt_string(dev.serial_number()),
        interface_number: i32::from(iface),
        usage_page: 0xFF00,
        usage: 1,
        path,
        busnum,
        devnum,
        usb_port,
        hid_phys,
        descriptor_len: None,
        framing: None,
        has_bulk_report3: None,
        descriptor_error: None,
    }
}

/// Discover unclaimed MacroSilicon USB HID interfaces (`bInterfaceClass == 0x03`,
/// interface `0`, `4`, or `5`, no kernel driver bound on Linux) without opening any USB device.
pub fn discover_usbfs_devices(
    custom_vid: Option<u16>,
    custom_pid: Option<u16>,
    hid_only_only: bool,
) -> Result<Vec<DeviceInfo>, TransportError> {
    let list = nusb::list_devices()
        .wait()
        .map_err(|e| TransportError::Usb(format!("nusb list_devices failed: {e}")))?;

    let mut out = Vec::new();
    for dev in list {
        let vid = dev.vendor_id();
        let pid = dev.product_id();
        let known = lookup_known_device(vid, pid);
        if !matches_id_filter(
            vid,
            pid,
            known.is_some(),
            custom_vid,
            custom_pid,
            hid_only_only,
        ) {
            continue;
        }

        #[cfg(not(target_os = "linux"))]
        {
            #[cfg(target_os = "windows")]
            let win_driver = dev.driver();
            #[cfg(not(target_os = "windows"))]
            let win_driver = None;

            if !allow_non_linux_usbfs_device(vid, pid, win_driver) {
                continue;
            }
        }

        let mut matched_ifaces: Vec<u8> = dev
            .interfaces()
            .filter(|i| i.class() == USB_CLASS_HID && matches!(i.interface_number(), 0 | 4 | 5))
            .map(|i| i.interface_number())
            .collect();

        // Single-interface WinUSB HID-only recovery fallback when OS omits interface summaries.
        #[cfg(not(target_os = "linux"))]
        if matched_ifaces.is_empty()
            && is_hid_only_pid(vid, pid)
            && dev.interfaces().next().is_none()
        {
            matched_ifaces.push(0);
        }

        matched_ifaces.sort_unstable();
        matched_ifaces.dedup();

        for iface in matched_ifaces {
            #[cfg(target_os = "linux")]
            if linux_interface_has_kernel_driver(dev.sysfs_path(), iface) {
                continue;
            }
            out.push(build_device_info(&dev, iface));
        }
    }

    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Strip leading `0x00` byte for unnumbered Report ID 0 on wire `SET_REPORT`,
/// matching Linux `usbhid_raw_request` / `hidapi`.
pub(crate) fn wire_set_report_slice(data: &[u8]) -> Result<(u8, &[u8]), TransportError> {
    let Some(&report_id) = data.first() else {
        return Err(TransportError::Usb("empty SET_REPORT payload".into()));
    };
    let wire = if report_id == 0x00 { &data[1..] } else { data };
    Ok((report_id, wire))
}

/// Normalize a 9-byte feature report reply, applying stock non-S `345f:0001` unshifted
/// Report 1 reconstruction (`[0x01, req_op, raw[1..8]]`) when `unshifted_report1` is active.
pub(crate) fn normalize_feature_reply(
    framing: Framing,
    req_op: u8,
    unshifted_report1: bool,
    raw: &[u8],
) -> Result<[u8; FEATURE_REPORT_LEN], TransportError> {
    match framing {
        Framing::NumberedReport1 => {
            if raw.len() < FEATURE_REPORT_LEN {
                return Err(TransportError::ShortTransfer {
                    expected: FEATURE_REPORT_LEN,
                    actual: raw.len(),
                });
            }
            if raw[0] != Framing::NumberedReport1.report_id() {
                return Err(TransportError::Proto(ProtoError::ReportIdMismatch {
                    expected: Framing::NumberedReport1.report_id(),
                    actual: raw[0],
                }));
            }
            if unshifted_report1 {
                // Stock non-S 345f:0001 overwrites cmd_buf[0] with 0x01 without shifting;
                // wire[1..8] carry cmd_buf[1..8] and wire[8] is adjacent XDATA.
                let mut out = [0u8; FEATURE_REPORT_LEN];
                out[0] = 0x01;
                out[1] = req_op;
                out[2..FEATURE_REPORT_LEN].copy_from_slice(&raw[1..FEATURE_REPORT_LEN - 1]);
                return Ok(out);
            }
            let mut out = [0u8; FEATURE_REPORT_LEN];
            out.copy_from_slice(&raw[..FEATURE_REPORT_LEN]);
            Ok(out)
        }
        Framing::UnnumberedReport0 => {
            if raw.len() >= FEATURE_REPORT_LEN {
                let mut out = [0u8; FEATURE_REPORT_LEN];
                out.copy_from_slice(&raw[..FEATURE_REPORT_LEN]);
                Ok(out)
            } else if raw.len() == FEATURE_REPORT_LEN - 1 {
                let mut out = [0u8; FEATURE_REPORT_LEN];
                out[0] = 0x00;
                out[1..FEATURE_REPORT_LEN].copy_from_slice(&raw[..FEATURE_REPORT_LEN - 1]);
                Ok(out)
            } else {
                Err(TransportError::ShortTransfer {
                    expected: FEATURE_REPORT_LEN - 1,
                    actual: raw.len(),
                })
            }
        }
    }
}

/// Validate a raw EP0 class `SET_REPORT` (`0x20` Device or `0x21` Interface), restricting it
/// strictly to `0xB6` XDATA writes (`addr >= 0x0100`) for stock post-`0xFC 0x00` cleanup.
pub(crate) fn validate_raw_device_feature(
    req_type: u8,
    report: &[u8; FEATURE_REPORT_LEN],
    info: &DeviceInfo,
) -> Result<(ControlType, Recipient), TransportError> {
    let recipient = match req_type {
        0x20 => Recipient::Device,
        0x21 => Recipient::Interface,
        other => {
            return Err(TransportError::Usb(format!(
                "unsupported raw SET_REPORT bmRequestType 0x{other:02x} (expected 0x20 or 0x21)"
            )));
        }
    };
    if report[0] > 0x01 {
        return Err(TransportError::Proto(ProtoError::ReportIdMismatch {
            expected: 0x01,
            actual: report[0],
        }));
    }
    // Never transmit Report ID 0 to known V3 devices; only stock V2 on 345f:0001
    // (where family_guess is None) drops back to unnumbered Report 0 after 0xFC 0x00.
    if report[0] == 0x00 && info.family_guess == Some(ChipFamily::V3) {
        return Err(TransportError::Proto(ProtoError::ForbiddenReport0OnS {
            vid: info.vid,
            pid: info.pid,
        }));
    }
    if report[1] != OP_WRITE_DATA {
        return Err(TransportError::Proto(ProtoError::ForbiddenFlashOpcode(
            report[1],
        )));
    }
    if report[2] == 0x00 {
        let addr = u16::from_be_bytes([report[2], report[3]]);
        return Err(TransportError::Proto(ProtoError::ForbiddenWriteIdata(addr)));
    }
    Ok((ControlType::Class, recipient))
}

fn read_config_descriptor_ep0(interface: &nusb::Interface) -> Option<Vec<u8>> {
    let hdr = interface
        .control_in(
            ControlIn {
                control_type: ControlType::Standard,
                recipient: Recipient::Device,
                request: 0x06,
                value: 0x0200,
                index: 0,
                length: 9,
            },
            USB_CTRL_TIMEOUT,
        )
        .wait()
        .ok()?;
    if hdr.len() < 9 || hdr[0] < 9 || hdr[1] != 0x02 {
        return None;
    }
    let total_len = u16::from_le_bytes([hdr[2], hdr[3]]);
    if !(9..=8192).contains(&total_len) {
        return None;
    }
    let full = interface
        .control_in(
            ControlIn {
                control_type: ControlType::Standard,
                recipient: Recipient::Device,
                request: 0x06,
                value: 0x0200,
                index: 0,
                length: total_len,
            },
            USB_CTRL_TIMEOUT,
        )
        .wait()
        .ok()?;
    (full.len() >= 9).then_some(full)
}

fn read_hid_report_descriptor(
    device: &nusb::Device,
    interface: &nusb::Interface,
    iface_num: u8,
    path: &str,
) -> Result<Vec<u8>, TransportError> {
    // Stock non-S usb_get_descriptor() does not clamp HID_DT_REPORT wLength, so requesting
    // 256/4096 B leaks trailing DMA garbage. Request exact wDescriptorLength from the active
    // configuration descriptor's HID class descriptor (type 0x21, sub-type 0x22) first.
    let exact_len = device
        .active_configuration()
        .ok()
        .and_then(|cfg| parse_hid_report_desc_len_from_config(cfg.as_bytes(), iface_num))
        .or_else(|| {
            read_config_descriptor_ep0(interface)
                .and_then(|raw| parse_hid_report_desc_len_from_config(&raw, iface_num))
        });

    if let Some(len) = exact_len {
        let data = interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Standard,
                    recipient: Recipient::Interface,
                    request: 0x06,
                    value: 0x2200,
                    index: u16::from(iface_num),
                    length: len,
                },
                USB_CTRL_TIMEOUT,
            )
            .wait()
            .map_err(|e| {
                TransportError::Usb(format!(
                    "GET_DESCRIPTOR(HID_REPORT, len={len}) failed on {path}: {e}"
                ))
            })?;
        if data.is_empty() {
            return Err(TransportError::Usb(format!(
                "empty HID report descriptor on {path}"
            )));
        }
        return Ok(data);
    }

    for req_len in [256u16, HID_MAX_DESCRIPTOR_SIZE as u16] {
        let data = interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Standard,
                    recipient: Recipient::Interface,
                    request: 0x06,
                    value: 0x2200,
                    index: u16::from(iface_num),
                    length: req_len,
                },
                USB_CTRL_TIMEOUT,
            )
            .wait()
            .map_err(|e| {
                TransportError::Usb(format!(
                    "GET_DESCRIPTOR(HID_REPORT, len={req_len}) failed on {path}: {e}"
                ))
            })?;
        if data.is_empty() {
            return Err(TransportError::Usb(format!(
                "empty HID report descriptor on {path}"
            )));
        }
        if data.len() < usize::from(req_len) || usize::from(req_len) == HID_MAX_DESCRIPTOR_SIZE {
            return Ok(data);
        }
    }

    Err(TransportError::Usb(format!(
        "failed to read HID report descriptor on {path}"
    )))
}

fn find_matching_nusb_device(node: &DeviceInfo) -> Result<nusb::DeviceInfo, TransportError> {
    let list = nusb::list_devices()
        .wait()
        .map_err(|e| TransportError::Usb(format!("nusb list_devices failed: {e}")))?;

    for dev in list {
        if dev.vendor_id() != node.vid || dev.product_id() != node.pid {
            continue;
        }
        #[cfg(target_os = "linux")]
        {
            if let (Some(bus), Some(addr)) = (node.busnum, node.devnum) {
                if dev.busnum() == bus && dev.device_address() == addr {
                    return Ok(dev);
                }
            }
            let dev_path = format!(
                "/dev/bus/usb/{:03}/{:03}",
                dev.busnum(),
                dev.device_address()
            );
            if dev_path == node.path {
                return Ok(dev);
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let iface = u8::try_from(node.interface_number).unwrap_or(0);
            let dev_path = format!("usb://{}:{}:{}", dev.bus_id(), dev.device_address(), iface);
            if dev_path == node.path {
                return Ok(dev);
            }
            if let Some(addr) = node.devnum {
                if dev.device_address() == addr
                    && node.usb_port.as_deref().is_none_or(|p| {
                        format_port_chain(dev.bus_id(), dev.port_chain()).as_deref() == Some(p)
                    })
                {
                    return Ok(dev);
                }
            }
        }
    }

    Err(TransportError::NoDevice)
}

pub fn probe_report_descriptor(node: &DeviceInfo) -> Result<Vec<u8>, String> {
    let _device_lock = DeviceLock::try_acquire(node).map_err(|e| e.to_string())?;

    let usb_dev = find_matching_nusb_device(node).map_err(|e| e.to_string())?;
    let iface_num = u8::try_from(node.interface_number).unwrap_or(0);
    let device = usb_dev
        .open()
        .wait()
        .map_err(|e| format!("usb open failed: {e}"))?;
    let interface = device
        .claim_interface(iface_num)
        .wait()
        .map_err(|e| format!("claim_interface({iface_num}) failed: {e}"))?;
    read_hid_report_descriptor(&device, &interface, iface_num, &node.path)
        .map_err(|e| e.to_string())
}

pub struct UsbfsTransport {
    _device: nusb::Device,
    interface: nusb::Interface,
    iface_num: u8,
    info: DeviceInfo,
    framing: Framing,
    has_bulk_report3: bool,
    report3_payload_len: Option<usize>,
    unshifted_report1: bool,
    _device_lock: DeviceLock,
}

impl fmt::Debug for UsbfsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsbfsTransport")
            .field("info", &self.info)
            .field("iface_num", &self.iface_num)
            .field("framing", &self.framing)
            .field("has_bulk_report3", &self.has_bulk_report3)
            .field("report3_payload_len", &self.report3_payload_len)
            .field("unshifted_report1", &self.unshifted_report1)
            .finish()
    }
}

impl UsbfsTransport {
    /// Open a discovered USB HID node via `nusb`, acquire the per-device lockfile, read the
    /// exact-length HID report descriptor, and enforce the S-series Report ID 0 guard.
    pub fn open_node(node: &DeviceInfo) -> Result<Self, TransportError> {
        let device_lock = DeviceLock::acquire(node, DEVICE_LOCK_TIMEOUT)?;
        let usb_dev = find_matching_nusb_device(node)?;
        let iface_num = u8::try_from(node.interface_number).unwrap_or(0);

        let device = usb_dev
            .open()
            .wait()
            .map_err(|e| TransportError::Usb(format!("failed to open {}: {e}", node.path)))?;
        let interface = device.claim_interface(iface_num).wait().map_err(|e| {
            TransportError::Usb(format!(
                "failed to claim USB interface {iface_num} on {}: {e}",
                node.path
            ))
        })?;

        let desc = read_hid_report_descriptor(&device, &interface, iface_num, &node.path)?;
        let dinfo = classify_report_descriptor(&desc, node.vid, node.pid)?;

        let mut info = node.clone();
        info.descriptor_len = Some(dinfo.len);
        info.framing = Some(dinfo.framing);
        info.has_bulk_report3 = Some(dinfo.has_bulk_report3);
        info.descriptor_error = None;

        Ok(Self {
            _device: device,
            interface,
            iface_num,
            info,
            framing: dinfo.framing,
            has_bulk_report3: dinfo.has_bulk_report3,
            report3_payload_len: dinfo.report3_payload_len,
            unshifted_report1: false,
            _device_lock: device_lock,
        })
    }

    fn set_feature_wire(
        &self,
        control_type: ControlType,
        recipient: Recipient,
        w_index: u16,
        data: &[u8],
    ) -> Result<(), TransportError> {
        let (report_id, wire) = wire_set_report_slice(data)?;
        self.interface
            .control_out(
                ControlOut {
                    control_type,
                    recipient,
                    request: 0x09,
                    value: 0x0300 | u16::from(report_id),
                    index: w_index,
                    data: wire,
                },
                USB_CTRL_TIMEOUT,
            )
            .wait()
            .map_err(|e| {
                TransportError::Usb(format!(
                    "SET_REPORT(id={report_id}, len={}) failed: {e}",
                    wire.len()
                ))
            })
    }

    fn get_feature_wire(&self, report_id: u8, total_len: usize) -> Result<Vec<u8>, TransportError> {
        let req_len = if report_id == 0x00 {
            total_len.saturating_sub(1)
        } else {
            total_len
        };
        let req_len_u16 = u16::try_from(req_len)
            .map_err(|_| TransportError::Usb(format!("GET_REPORT length {req_len} exceeds u16")))?;
        let raw = self
            .interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: 0x01,
                    value: 0x0300 | u16::from(report_id),
                    index: u16::from(self.iface_num),
                    length: req_len_u16,
                },
                USB_CTRL_TIMEOUT,
            )
            .wait()
            .map_err(|e| {
                TransportError::Usb(format!(
                    "GET_REPORT(id={report_id}, len={req_len}) failed: {e}"
                ))
            })?;
        if report_id == 0x00 {
            let mut out = Vec::with_capacity(raw.len() + 1);
            out.push(0x00);
            out.extend_from_slice(&raw);
            Ok(out)
        } else {
            Ok(raw)
        }
    }

    fn disarm_bulk(&self) {
        if let Ok(disarm) = encode_feature_report(ReadOnlyCmd::ErasePendingGet, self.framing) {
            let _ = self.set_feature_wire(
                ControlType::Class,
                Recipient::Interface,
                u16::from(self.iface_num),
                &disarm,
            );
            let _ = self.get_feature_wire(self.framing.report_id(), FEATURE_REPORT_LEN);
        }
    }
}

impl Transport for UsbfsTransport {
    fn framing(&self) -> Framing {
        self.framing
    }

    fn has_bulk_report3(&self) -> bool {
        self.has_bulk_report3
    }

    fn bulk_report3_payload_len(&self) -> Option<usize> {
        self.report3_payload_len
    }

    fn device_info(&self) -> &DeviceInfo {
        &self.info
    }

    fn unshifted_report1(&self) -> bool {
        self.unshifted_report1
    }

    fn set_unshifted_report1(&mut self, enabled: bool) {
        self.unshifted_report1 = enabled;
    }

    fn xfer8(
        &mut self,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<[u8; FEATURE_REPORT_LEN], TransportError> {
        validate_xfer8_report(report, self.info.vid, self.info.pid, self.framing)?;
        if self.unshifted_report1 && matches!(report[1], OP_READ_FLASH_8 | OP_READ_FLASH_BURST) {
            return Err(TransportError::Usb(
                "0xF5/0xF7 clobber byte 0 on unshifted Report 1 firmware; use read_flash_8_unshifted"
                    .into(),
            ));
        }

        self.set_feature_wire(
            ControlType::Class,
            Recipient::Interface,
            u16::from(self.iface_num),
            report,
        )?;
        let raw = self.get_feature_wire(self.framing.report_id(), FEATURE_REPORT_LEN)?;
        normalize_feature_reply(self.framing, report[1], self.unshifted_report1, &raw)
    }

    fn bulk_read_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        buf: &mut [u8; BULK_REPORT_LEN],
    ) -> Result<usize, TransportError> {
        if self.framing != Framing::NumberedReport1 || !self.has_bulk_report3 {
            return Err(TransportError::UnsupportedBulkRead);
        }
        let wire_len = self
            .report3_payload_len
            .and_then(bulk_report3_wire_len)
            .ok_or(TransportError::UnsupportedBulkRead)?;
        let armed_len = usize::from(validate_bulk_arm_report(
            arm_report,
            self.info.vid,
            self.info.pid,
            self.framing,
        )?);

        self.set_feature_wire(
            ControlType::Class,
            Recipient::Interface,
            u16::from(self.iface_num),
            arm_report,
        )?;

        match self.get_feature_wire(BULK_REPORT_ID, wire_len) {
            Ok(raw) if raw.len() > armed_len && raw[0] == BULK_REPORT_ID => {
                buf.fill(0);
                let copy_len = raw.len().min(BULK_REPORT_LEN);
                buf[..copy_len].copy_from_slice(&raw[..copy_len]);
                Ok(armed_len)
            }
            Ok(raw) => {
                self.disarm_bulk();
                if raw.first().copied() != Some(BULK_REPORT_ID) {
                    Err(TransportError::Proto(ProtoError::ReportIdMismatch {
                        expected: BULK_REPORT_ID,
                        actual: raw.first().copied().unwrap_or(0),
                    }))
                } else {
                    Err(TransportError::ShortTransfer {
                        expected: armed_len + 1,
                        actual: raw.len(),
                    })
                }
            }
            Err(e) => {
                self.disarm_bulk();
                Err(e)
            }
        }
    }

    fn send_flash_cmd(&mut self, report: &[u8; FEATURE_REPORT_LEN]) -> Result<(), TransportError> {
        validate_flash_report(
            report,
            self.info.vid,
            self.info.pid,
            self.framing,
            self.info.family_guess,
        )?;
        if report[1] == OP_BULK_FLASH_ARM {
            return Err(TransportError::Proto(ProtoError::BulkArmDisallowedInXfer8));
        }
        self.set_feature_wire(
            ControlType::Class,
            Recipient::Interface,
            u16::from(self.iface_num),
            report,
        )
    }

    fn bulk_write_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        payload_report: &[u8; BULK_REPORT_LEN],
    ) -> Result<(), TransportError> {
        if self.framing != Framing::NumberedReport1 || !self.has_bulk_report3 {
            return Err(TransportError::UnsupportedBulkWrite);
        }
        let wire_len = self
            .report3_payload_len
            .and_then(bulk_report3_wire_len)
            .ok_or(TransportError::UnsupportedBulkWrite)?;
        validate_flash_report(
            arm_report,
            self.info.vid,
            self.info.pid,
            self.framing,
            self.info.family_guess,
        )?;
        if arm_report[1] != OP_BULK_FLASH_ARM {
            return Err(TransportError::Proto(ProtoError::ForbiddenFlashOpcode(
                arm_report[1],
            )));
        }
        if payload_report[0] != BULK_REPORT_ID {
            return Err(TransportError::Proto(ProtoError::ReportIdMismatch {
                expected: BULK_REPORT_ID,
                actual: payload_report[0],
            }));
        }

        self.set_feature_wire(
            ControlType::Class,
            Recipient::Interface,
            u16::from(self.iface_num),
            arm_report,
        )?;
        let write_res = if wire_len == BULK_REPORT_LEN {
            self.set_feature_wire(
                ControlType::Class,
                Recipient::Interface,
                u16::from(self.iface_num),
                payload_report,
            )
        } else {
            let mut wire = vec![0xFFu8; wire_len];
            wire[..BULK_REPORT_LEN].copy_from_slice(payload_report);
            self.set_feature_wire(
                ControlType::Class,
                Recipient::Interface,
                u16::from(self.iface_num),
                &wire,
            )
        };
        if let Err(e) = write_res {
            self.disarm_bulk();
            return Err(e);
        }
        Ok(())
    }

    fn read_flash_8_unshifted(&mut self, offset: u32) -> Result<[u8; PAYLOAD_LEN], TransportError> {
        if self.framing != Framing::NumberedReport1 {
            return Err(TransportError::UnsupportedUnshiftedRead);
        }
        if offset > 0x00FF_FFFF {
            return Err(TransportError::Proto(ProtoError::FlashOffsetOutOfRange(
                offset,
            )));
        }
        let arm = encode_feature_report(
            ReadOnlyCmd::BulkFlashArm {
                offset,
                len: PAYLOAD_LEN as u16,
            },
            Framing::NumberedReport1,
        )?;
        let _ = validate_bulk_arm_report(&arm, self.info.vid, self.info.pid, self.framing)?;

        self.set_feature_wire(
            ControlType::Class,
            Recipient::Interface,
            u16::from(self.iface_num),
            &arm,
        )?;
        match self.get_feature_wire(Framing::NumberedReport1.report_id(), FEATURE_REPORT_LEN) {
            Ok(raw) if raw.len() >= FEATURE_REPORT_LEN && raw[0] == 0x01 => {
                let mut out = [0u8; PAYLOAD_LEN];
                out.copy_from_slice(&raw[1..FEATURE_REPORT_LEN]);
                Ok(out)
            }
            Ok(raw) => {
                self.disarm_bulk();
                if raw.first().copied() != Some(0x01) {
                    Err(TransportError::Proto(ProtoError::ReportIdMismatch {
                        expected: 0x01,
                        actual: raw.first().copied().unwrap_or(0),
                    }))
                } else {
                    Err(TransportError::ShortTransfer {
                        expected: FEATURE_REPORT_LEN,
                        actual: raw.len(),
                    })
                }
            }
            Err(e) => {
                self.disarm_bulk();
                Err(e)
            }
        }
    }

    fn send_raw_device_feature(
        &mut self,
        req_type: u8,
        w_index: u16,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<(), TransportError> {
        let (control_type, recipient) = validate_raw_device_feature(req_type, report, &self.info)?;
        self.set_feature_wire(control_type, recipient, w_index, report)
    }

    fn send_osd_bulk_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        if self.framing != Framing::NumberedReport1 {
            return Err(TransportError::UnsupportedBulkWrite);
        }
        match report.first().copied() {
            Some(OSD_LIVE_REPORT2_ID) if (2..=OSD_LIVE_REPORT2_LEN).contains(&report.len()) => {
                let mut wire = [0u8; OSD_LIVE_REPORT2_LEN];
                wire[..report.len()].copy_from_slice(report);
                self.set_feature_wire(
                    ControlType::Class,
                    Recipient::Interface,
                    u16::from(self.iface_num),
                    &wire,
                )
            }
            Some(BULK_REPORT_ID) if (2..=BULK_REPORT_LEN).contains(&report.len()) => {
                if !self.has_bulk_report3 {
                    return Err(TransportError::UnsupportedBulkWrite);
                }
                self.set_feature_wire(
                    ControlType::Class,
                    Recipient::Interface,
                    u16::from(self.iface_num),
                    report,
                )
            }
            _ => Err(TransportError::Usb(format!(
                "invalid live OSD report (len={}, id=0x{:02x})",
                report.len(),
                report.first().copied().unwrap_or(0)
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::chip::ChipModel;

    fn sample_usbfs_info(pid: u16, family_guess: Option<ChipFamily>) -> DeviceInfo {
        DeviceInfo {
            vid: 0x345F,
            pid,
            model_guess: if pid == 0x0001 {
                None
            } else {
                Some(ChipModel::Ms2131s)
            },
            family_guess,
            is_s_series_pid: true,
            is_hid_only: pid == 0x0001,
            transport_kind: TransportKind::Usbfs,
            manufacturer: None,
            product: None,
            serial: None,
            interface_number: 0,
            usage_page: 0xFF00,
            usage: 1,
            path: "/dev/bus/usb/001/005".into(),
            busnum: Some(1),
            devnum: Some(5),
            usb_port: Some("1-2".into()),
            hid_phys: Some("usb-0000:00:14.0-2/input0".into()),
            descriptor_len: Some(54),
            framing: Some(Framing::NumberedReport1),
            has_bulk_report3: Some(true),
            descriptor_error: None,
        }
    }

    #[test]
    fn wire_set_report_strips_leading_zero_only_for_report0() {
        let rep0 = [0x00, 0xB5, 0xFF, 0x00, 0, 0, 0, 0, 0];
        let (id0, wire0) = wire_set_report_slice(&rep0).unwrap();
        assert_eq!(id0, 0x00);
        assert_eq!(wire0, &rep0[1..]);

        let rep1 = [0x01, 0xB5, 0xFF, 0x00, 0, 0, 0, 0, 0];
        let (id1, wire1) = wire_set_report_slice(&rep1).unwrap();
        assert_eq!(id1, 0x01);
        assert_eq!(wire1, &rep1[..]);
    }

    #[test]
    fn normalize_feature_reply_reconstructs_unshifted_report1() {
        let wire = [0x01, 0xFF, 0x00, 0xB7, 0x13, 0x0A, 0x00, 0x00, 0xAA];
        let norm = normalize_feature_reply(Framing::NumberedReport1, 0xB5, true, &wire).unwrap();
        assert_eq!(norm, [0x01, 0xB5, 0xFF, 0x00, 0xB7, 0x13, 0x0A, 0x00, 0x00]);

        let raw = normalize_feature_reply(Framing::NumberedReport1, 0xB5, false, &wire).unwrap();
        assert_eq!(raw, wire);

        let r0_8 = [0xB5, 0xFF, 0x00, 0xA7, 0x13, 0x0A, 0x00, 0x00];
        assert_eq!(
            normalize_feature_reply(Framing::UnnumberedReport0, 0xB5, false, &r0_8).unwrap(),
            [0x00, 0xB5, 0xFF, 0x00, 0xA7, 0x13, 0x0A, 0x00, 0x00]
        );
    }

    #[test]
    fn raw_device_feature_validation_enforces_write_data_and_v3_report0_guard() {
        let shared = sample_usbfs_info(0x0001, None);
        let reenum_r0 = [0x00, OP_WRITE_DATA, 0xDD, 0xFF, 0x5A, 0, 0, 0, 0];
        let (ct, rc) = validate_raw_device_feature(0x20, &reenum_r0, &shared).unwrap();
        assert_eq!(ct, ControlType::Class);
        assert_eq!(rc, Recipient::Device);

        let known_v3 = sample_usbfs_info(0x2133, Some(ChipFamily::V3));
        assert!(matches!(
            validate_raw_device_feature(0x20, &reenum_r0, &known_v3),
            Err(TransportError::Proto(ProtoError::ForbiddenReport0OnS {
                vid: 0x345F,
                pid: 0x2133
            }))
        ));

        let bad_erase = [0x01, 0xFE, 0, 0, 0, 0, 0, 0, 0];
        assert!(validate_raw_device_feature(0x20, &bad_erase, &shared).is_err());
        let bad_idata = [0x01, OP_WRITE_DATA, 0x00, 0x10, 0x01, 0, 0, 0, 0];
        assert!(validate_raw_device_feature(0x20, &bad_idata, &shared).is_err());
        assert!(validate_raw_device_feature(0x40, &reenum_r0, &shared).is_err());
    }

    #[test]
    fn parse_bus_id_handles_macos_hex_and_decimal_and_windows_paths() {
        assert_eq!(parse_bus_id("1a", true), Some(0x1a));
        assert_eq!(parse_bus_id("0x1A", true), Some(0x1a));
        assert_eq!(parse_bus_id("14", true), Some(0x14));
        assert_eq!(parse_bus_id("ff", true), Some(0xff));
        assert_eq!(parse_bus_id("100", true), None);
        assert_eq!(parse_bus_id("", true), None);

        assert_eq!(parse_bus_id("008", false), Some(8));
        assert_eq!(parse_bus_id("14", false), Some(14));
        assert_eq!(parse_bus_id("1a", false), None);
        assert_eq!(
            parse_bus_id("PCIROOT(0)#PCI(0201)#PCI(0000)#USBROOT(0)", false),
            None
        );
        assert_eq!(parse_bus_id("", false), None);
    }

    #[test]
    fn non_linux_usbfs_policy_allows_hid_only_and_windows_winusb_only() {
        for (vid, pid) in [(0x345F, 0x0001), (0x534D, 0x2130), (0x534D, 0x2131)] {
            assert!(allow_non_linux_usbfs_device(vid, pid, None));
            assert!(allow_non_linux_usbfs_device(vid, pid, Some("usbccgp")));
        }

        for (vid, pid) in [
            (0x345F, 0x2130),
            (0x345F, 0x2131),
            (0x345F, 0x2132),
            (0x345F, 0x2133),
            (0x534D, 0x2109),
        ] {
            assert!(!allow_non_linux_usbfs_device(vid, pid, None));
            assert!(!allow_non_linux_usbfs_device(vid, pid, Some("usbccgp")));
            assert!(!allow_non_linux_usbfs_device(vid, pid, Some("HidUsb")));
            assert!(allow_non_linux_usbfs_device(vid, pid, Some("WinUSB")));
            assert!(allow_non_linux_usbfs_device(vid, pid, Some("winusb")));
        }
    }

    #[test]
    fn nonblocking_usbfs_probe_lock_rejects_busy_node() {
        use std::path::PathBuf;

        let base = std::env::var_os("CARGO_TARGET_DIR")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(PathBuf::from))
            })
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
        let dir = base.join(format!("usbfs_probe_lock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let node = DeviceInfo {
            vid: 0x345F,
            pid: 0x0001,
            model_guess: None,
            family_guess: None,
            is_s_series_pid: false,
            is_hid_only: true,
            transport_kind: TransportKind::Usbfs,
            manufacturer: None,
            product: None,
            serial: None,
            interface_number: 0,
            usage_page: 0xFF00,
            usage: 1,
            path: "/dev/bus/usb/004/012".into(),
            busnum: Some(4),
            devnum: Some(12),
            usb_port: Some("4-2".into()),
            hid_phys: None,
            descriptor_len: None,
            framing: None,
            has_bulk_report3: None,
            descriptor_error: None,
        };

        let probe_lock = DeviceLock::acquire_in_dir(&dir, &node, Duration::ZERO)
            .expect("unlocked node acquires device lock");
        let err = DeviceLock::acquire_in_dir(&dir, &node, Duration::ZERO)
            .unwrap_err()
            .to_string();
        assert!(err.contains("device busy"), "unexpected error: {err}");
        drop(probe_lock);

        let probe_lock2 = DeviceLock::acquire_in_dir(&dir, &node, Duration::ZERO)
            .expect("re-acquires after drop");
        drop(probe_lock2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
