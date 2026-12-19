// SPDX-License-Identifier: GPL-2.0-only

//! Cross-platform `hidapi` + `nusb` transport, Linux sysfs topology enrichment,
//! merged hidraw/usbfs discovery, and descriptor-first S-part guard.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fmt;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use hidapi::{HidApi, HidDevice};

use crate::proto::ProtoError;
use crate::proto::chip::{is_hid_only_pid, is_s_series_pid, lookup_known_device};
use crate::proto::wire::{
    BULK_REPORT_ID, BULK_REPORT_LEN, DescriptorInfo, FEATURE_REPORT_LEN, Framing,
    OP_BULK_FLASH_ARM, OP_READ_FLASH_8, OP_READ_FLASH_BURST, OSD_LIVE_REPORT2_ID,
    OSD_LIVE_REPORT2_LEN, PAYLOAD_LEN, ReadOnlyCmd, bulk_report3_wire_len,
    classify_report_descriptor, encode_feature_report, validate_bulk_arm_report,
    validate_flash_report, validate_xfer8_report,
};

use crate::hid::lock::{DEVICE_LOCK_TIMEOUT, DeviceLock};
use crate::hid::transport::{
    DeviceBackend, DeviceInfo, DeviceSelector, Transport, TransportError, TransportKind,
};
use crate::hid::usbfs::{
    UsbfsTransport, discover_usbfs_devices, normalize_feature_reply, probe_report_descriptor,
};

const MAX_DESC_BUF: usize = 4096;
const VENDOR_USAGE_PAGE: u16 = 0xFF00;

pub(crate) fn is_vendor_hid_interface(interface_number: i32, usage_page: u16) -> bool {
    if usage_page == VENDOR_USAGE_PAGE {
        return true;
    }
    if usage_page != 0 {
        return false;
    }
    // When usage_page is unreported (0), allow only known MacroSilicon HID interfaces:
    // normal-mode IF 4 or IF 5 (MS_UAC_OUT), recovery/HID-only IF 0, or unknown (-1).
    matches!(interface_number, -1 | 0 | 4 | 5)
}

fn usage_page_rank(usage_page: u16) -> u8 {
    match usage_page {
        VENDOR_USAGE_PAGE => 0,
        0 => 1,
        _ => 2,
    }
}

fn cmp_candidate(a: &DeviceInfo, b: &DeviceInfo) -> std::cmp::Ordering {
    usage_page_rank(a.usage_page)
        .cmp(&usage_page_rank(b.usage_page))
        .then_with(|| a.path.cmp(&b.path))
}

fn hid_device_group_key(dev: &DeviceInfo) -> (u16, u16, Option<String>, Option<String>) {
    if let Some(port) = dev.port_key() {
        (dev.vid, dev.pid, Some(port.to_string()), None)
    } else {
        (dev.vid, dev.pid, None, dev.serial.clone())
    }
}

/// Prefer explicit `usage_page == 0xFF00` HID nodes over fallback (`0` / other) HID nodes
/// belonging to the same physical device, and order candidates with `0xFF00` ranked first.
pub(crate) fn prefer_vendor_usage_page(mut candidates: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    let vendor_groups: HashSet<(u16, u16, Option<String>, Option<String>)> = candidates
        .iter()
        .filter(|d| d.transport_kind == TransportKind::Hidraw && d.usage_page == VENDOR_USAGE_PAGE)
        .map(hid_device_group_key)
        .collect();

    candidates.retain(|d| {
        if d.transport_kind != TransportKind::Hidraw || d.usage_page == VENDOR_USAGE_PAGE {
            return true;
        }
        !vendor_groups.contains(&hid_device_group_key(d))
    });
    candidates.sort_by(cmp_candidate);
    candidates
}

fn clean_opt_string(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_hid_phys_from_uevent(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "HID_PHYS" {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_sysfs_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn enrich_hidraw_from_sysfs(
    dev_path: &str,
) -> (Option<u8>, Option<u8>, Option<String>, Option<String>) {
    let Some(dev_name) = Path::new(dev_path).file_name().and_then(|n| n.to_str()) else {
        return (None, None, None, None);
    };
    if !dev_name.starts_with("hidraw") {
        return (None, None, None, None);
    }
    let sys_dir = Path::new("/sys/class/hidraw").join(dev_name);
    let hid_phys = std::fs::read_to_string(sys_dir.join("device").join("uevent"))
        .ok()
        .and_then(|txt| parse_hid_phys_from_uevent(&txt));

    let Ok(mut cur) = std::fs::canonicalize(sys_dir.join("device")) else {
        return (None, None, None, hid_phys);
    };
    for _ in 0..6 {
        let bus_s = read_sysfs_text(&cur.join("busnum"));
        let dev_s = read_sysfs_text(&cur.join("devnum"));
        let vid_s = read_sysfs_text(&cur.join("idVendor"));
        if let (Some(bus_s), Some(dev_s), Some(_)) = (bus_s, dev_s, vid_s) {
            let busnum = bus_s.parse::<u8>().ok();
            let devnum = dev_s.parse::<u8>().ok();
            let usb_port = cur
                .file_name()
                .and_then(|n| n.to_str())
                .map(ToOwned::to_owned);
            return (busnum, devnum, usb_port, hid_phys);
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        cur = parent.to_path_buf();
    }
    (None, None, None, hid_phys)
}

#[cfg(not(target_os = "linux"))]
fn enrich_hidraw_from_sysfs(
    _dev_path: &str,
) -> (Option<u8>, Option<u8>, Option<String>, Option<String>) {
    (None, None, None, None)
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

fn collect_candidates(
    api: &HidApi,
    custom_vid: Option<u16>,
    custom_pid: Option<u16>,
    hid_only_only: bool,
) -> Vec<DeviceInfo> {
    let mut devices = Vec::new();

    for raw in api.device_list() {
        let vid = raw.vendor_id();
        let pid = raw.product_id();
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

        let iface = raw.interface_number();
        let usage_page = raw.usage_page();
        if !is_vendor_hid_interface(iface, usage_page) {
            continue;
        }

        let path = raw.path().to_string_lossy().into_owned();
        let (busnum, devnum, usb_port, hid_phys) = enrich_hidraw_from_sysfs(&path);
        devices.push(DeviceInfo {
            vid,
            pid,
            model_guess: known.and_then(|k| k.model),
            family_guess: known.and_then(|k| k.family_hint),
            is_s_series_pid: is_s_series_pid(vid, pid),
            is_hid_only: is_hid_only_pid(vid, pid),
            transport_kind: TransportKind::Hidraw,
            manufacturer: clean_opt_string(raw.manufacturer_string()),
            product: clean_opt_string(raw.product_string()),
            serial: clean_opt_string(raw.serial_number()),
            interface_number: iface,
            usage_page,
            usage: raw.usage(),
            path,
            busnum,
            devnum,
            usb_port,
            hid_phys,
            descriptor_len: None,
            framing: None,
            has_bulk_report3: None,
            descriptor_error: None,
        });
    }

    prefer_vendor_usage_page(devices)
}

/// Merge `hidraw` and `usbfs` discovery lists, deduplicating by `(vid, pid, port_key, iface)`
/// while preferring kernel-bound `hidraw` entries over `usbfs`.
///
/// On non-Linux OSes where `hidapi` nodes have no `port_key()`, each portless `hidraw` node
/// also suppresses one matching `(vid, pid, interface_number)` `usbfs` entry so a single device
/// never appears twice, while distinct multi-board `usbfs` recovery nodes are preserved.
pub(crate) fn merge_and_dedup_devices(
    hid_nodes: Vec<DeviceInfo>,
    usb_nodes: Vec<DeviceInfo>,
) -> Vec<DeviceInfo> {
    let hid_nodes = prefer_vendor_usage_page(hid_nodes);
    let mut merged = Vec::with_capacity(hid_nodes.len() + usb_nodes.len());
    let mut seen: HashSet<(u16, u16, String, i32)> = HashSet::new();
    let mut portless_hid_counts: HashMap<(u16, u16, i32), usize> = HashMap::new();

    for node in hid_nodes {
        let port = node.port_key().unwrap_or(&node.path).to_string();
        let key = (node.vid, node.pid, port, node.interface_number);
        if seen.insert(key) {
            if node.port_key().is_none() {
                *portless_hid_counts
                    .entry((node.vid, node.pid, node.interface_number))
                    .or_insert(0) += 1;
            }
            merged.push(node);
        }
    }

    for node in usb_nodes {
        let port = node.port_key().unwrap_or(&node.path).to_string();
        let key = (node.vid, node.pid, port, node.interface_number);
        if !seen.insert(key) {
            continue;
        }
        if let Some(remaining) =
            portless_hid_counts.get_mut(&(node.vid, node.pid, node.interface_number))
        {
            if *remaining > 0 {
                *remaining -= 1;
                continue;
            }
        }
        merged.push(node);
    }

    merged.sort_by(cmp_candidate);
    merged
}

pub(crate) fn filter_candidates(
    mut candidates: Vec<DeviceInfo>,
    selector: &DeviceSelector,
) -> Vec<DeviceInfo> {
    candidates.sort_by(cmp_candidate);
    candidates
        .into_iter()
        .enumerate()
        .filter(|(idx, dev)| selector.matches(dev, *idx))
        .map(|(_, dev)| dev)
        .collect()
}

pub(crate) fn select_single_device(
    candidates: Vec<DeviceInfo>,
    selector: &DeviceSelector,
) -> Result<DeviceInfo, TransportError> {
    let mut matched = filter_candidates(candidates, selector);
    if matched.is_empty() {
        return Err(TransportError::NoDevice);
    }
    if matched.len() > 1 {
        matched = prefer_vendor_usage_page(matched);
    }
    if matched.len() > 1 {
        let candidates = matched
            .iter()
            .enumerate()
            .map(|(i, d)| {
                format!(
                    "  [{}] {:04x}:{:04x} {} ({}) port={} serial={} path={}",
                    i,
                    d.vid,
                    d.pid,
                    d.display_model(),
                    d.transport_kind,
                    d.usb_port.as_deref().unwrap_or("-"),
                    d.serial.as_deref().unwrap_or("-"),
                    d.path
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Err(TransportError::AmbiguousDevice {
            count: matched.len(),
            candidates,
        });
    }
    matched.into_iter().next().ok_or(TransportError::NoDevice)
}

fn probe_filtered_with<FReadDesc>(
    candidates: Vec<DeviceInfo>,
    selector: &DeviceSelector,
    mut read_desc: FReadDesc,
) -> Vec<DeviceInfo>
where
    FReadDesc: FnMut(&DeviceInfo) -> Result<Vec<u8>, String>,
{
    let mut matched = filter_candidates(candidates, selector);
    for dev in &mut matched {
        match read_desc(dev) {
            Ok(desc) => {
                dev.descriptor_len = Some(desc.len());
                match classify_report_descriptor(&desc, dev.vid, dev.pid) {
                    Ok(dinfo) => {
                        dev.framing = Some(dinfo.framing);
                        dev.has_bulk_report3 = Some(dinfo.has_bulk_report3);
                    }
                    Err(e) => {
                        dev.descriptor_error = Some(e.to_string());
                    }
                }
            }
            Err(err) => {
                dev.descriptor_error = Some(err);
            }
        }
    }
    matched
}

fn open_selected_with<D, FOpen, FDesc>(
    candidates: Vec<DeviceInfo>,
    selector: &DeviceSelector,
    mut open_fn: FOpen,
    mut desc_fn: FDesc,
) -> Result<(D, DeviceInfo, DescriptorInfo), TransportError>
where
    FOpen: FnMut(&str) -> Result<D, TransportError>,
    FDesc: FnMut(&D) -> Result<Vec<u8>, TransportError>,
{
    let mut info = select_single_device(candidates, selector)?;
    let device = open_fn(&info.path)?;
    let desc = desc_fn(&device)?;
    let dinfo = classify_report_descriptor(&desc, info.vid, info.pid)?;

    info.descriptor_len = Some(dinfo.len);
    info.framing = Some(dinfo.framing);
    info.has_bulk_report3 = Some(dinfo.has_bulk_report3);
    info.descriptor_error = None;

    Ok((device, info, dinfo))
}

/// Discover attached MacroSilicon HID and unclaimed USB HID (`345f:0001` / ROM) nodes
/// without opening any device or issuing any USB control transfers.
pub fn discover_devices(
    selector: &DeviceSelector,
    hid_only_only: bool,
) -> Result<Vec<DeviceInfo>, TransportError> {
    let api = HidApi::new().map_err(|e| TransportError::Hid(e.to_string()))?;
    let hid_nodes = collect_candidates(&api, selector.vid, selector.pid, hid_only_only);
    let usb_nodes = discover_usbfs_devices(selector.vid, selector.pid, hid_only_only)?;
    let merged = merge_and_dedup_devices(hid_nodes, usb_nodes);
    Ok(filter_candidates(merged, selector))
}

/// Enumerate attached MacroSilicon HID/USB devices matching `selector` without opening
/// non-matching sibling nodes or issuing any USB control writes.
pub fn enumerate_devices_filtered(
    selector: &DeviceSelector,
) -> Result<Vec<DeviceInfo>, TransportError> {
    let api = HidApi::new().map_err(|e| TransportError::Hid(e.to_string()))?;
    let hid_nodes = collect_candidates(&api, selector.vid, selector.pid, false);
    let usb_nodes = discover_usbfs_devices(selector.vid, selector.pid, false)?;
    let merged = merge_and_dedup_devices(hid_nodes, usb_nodes);

    Ok(probe_filtered_with(merged, selector, |dev| {
        match dev.transport_kind {
            TransportKind::Hidraw => {
                let cpath = CString::new(dev.path.as_str()).map_err(|_| {
                    "open failed: device path contains interior NUL byte".to_string()
                })?;
                let handle = api
                    .open_path(&cpath)
                    .map_err(|e| format!("open failed: {e}"))?;
                let mut desc = [0u8; MAX_DESC_BUF];
                let n = handle
                    .get_report_descriptor(&mut desc)
                    .map_err(|e| format!("get_report_descriptor failed: {e}"))?;
                Ok(desc[..n].to_vec())
            }
            TransportKind::Usbfs => probe_report_descriptor(dev),
            TransportKind::Mock => Err("mock device cannot be probed via hardware backend".into()),
        }
    }))
}

/// Enumerate attached MacroSilicon HID/USB devices without issuing any USB control writes.
///
/// If `custom_vid` or `custom_pid` is provided, devices matching those IDs are included in
/// addition to the built-in 8-VID:PID table.
pub fn enumerate_devices(
    custom_vid: Option<u16>,
    custom_pid: Option<u16>,
) -> Result<Vec<DeviceInfo>, TransportError> {
    let selector = DeviceSelector {
        vid: custom_vid,
        pid: custom_pid,
        ..Default::default()
    };
    enumerate_devices_filtered(&selector)
}

pub struct HidTransport {
    device: HidDevice,
    info: DeviceInfo,
    framing: Framing,
    has_bulk_report3: bool,
    report3_payload_len: Option<usize>,
    unshifted_report1: bool,
    _device_lock: DeviceLock,
}

impl fmt::Debug for HidTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HidTransport")
            .field("info", &self.info)
            .field("framing", &self.framing)
            .field("has_bulk_report3", &self.has_bulk_report3)
            .field("report3_payload_len", &self.report3_payload_len)
            .field("unshifted_report1", &self.unshifted_report1)
            .finish()
    }
}

fn read_bulk_report3_with<FGet>(
    wire_len: usize,
    armed_len: usize,
    buf: &mut [u8; BULK_REPORT_LEN],
    mut get_feature: FGet,
) -> Result<usize, TransportError>
where
    FGet: FnMut(&mut [u8]) -> Result<usize, String>,
{
    buf.fill(0);
    if wire_len == BULK_REPORT_LEN {
        buf[0] = BULK_REPORT_ID;
        match get_feature(buf) {
            Ok(n) if n > armed_len && buf[0] == BULK_REPORT_ID => Ok(armed_len),
            Ok(n) => {
                if buf[0] != BULK_REPORT_ID {
                    Err(TransportError::Proto(ProtoError::ReportIdMismatch {
                        expected: BULK_REPORT_ID,
                        actual: buf[0],
                    }))
                } else {
                    Err(TransportError::ShortTransfer {
                        expected: armed_len + 1,
                        actual: n,
                    })
                }
            }
            Err(e) => Err(TransportError::Hid(format!(
                "Report 3 get_feature_report failed: {e}"
            ))),
        }
    } else {
        let mut wire = vec![0u8; wire_len];
        wire[0] = BULK_REPORT_ID;
        match get_feature(&mut wire) {
            Ok(n) if n > armed_len && wire[0] == BULK_REPORT_ID => {
                let copy_len = n.min(BULK_REPORT_LEN);
                buf[..copy_len].copy_from_slice(&wire[..copy_len]);
                Ok(armed_len)
            }
            Ok(n) => {
                if wire[0] != BULK_REPORT_ID {
                    Err(TransportError::Proto(ProtoError::ReportIdMismatch {
                        expected: BULK_REPORT_ID,
                        actual: wire[0],
                    }))
                } else {
                    Err(TransportError::ShortTransfer {
                        expected: armed_len + 1,
                        actual: n,
                    })
                }
            }
            Err(e) => Err(TransportError::Hid(format!(
                "Report 3 get_feature_report failed: {e}"
            ))),
        }
    }
}

fn write_bulk_report3_with<FSend>(
    wire_len: usize,
    payload_report: &[u8; BULK_REPORT_LEN],
    mut send_feature: FSend,
) -> Result<(), TransportError>
where
    FSend: FnMut(&[u8]) -> Result<(), String>,
{
    let res = if wire_len == BULK_REPORT_LEN {
        send_feature(payload_report)
    } else {
        let mut wire = vec![0xFFu8; wire_len];
        wire[..BULK_REPORT_LEN].copy_from_slice(payload_report);
        send_feature(&wire)
    };
    res.map_err(|e| TransportError::Hid(format!("Report 3 write send_feature_report failed: {e}")))
}

impl HidTransport {
    /// Resolve `selector`, acquire the per-device advisory lockfile, open ONLY the matched HID
    /// node once, inspect its report descriptor, and enforce the S-series Report ID 0 / Full
    /// Speed safety guard before returning.
    pub fn open(selector: &DeviceSelector) -> Result<Self, TransportError> {
        let api = HidApi::new().map_err(|e| TransportError::Hid(e.to_string()))?;
        let candidates = collect_candidates(&api, selector.vid, selector.pid, false);
        let selected = select_single_device(candidates, selector)?;
        let device_lock = DeviceLock::acquire(&selected, DEVICE_LOCK_TIMEOUT)?;

        let (device, info, dinfo) = open_selected_with(
            vec![selected],
            &DeviceSelector::default(),
            |path| {
                let cpath = CString::new(path).map_err(|_| {
                    TransportError::Hid("device path contains interior NUL byte".into())
                })?;
                api.open_path(&cpath)
                    .map_err(|e| TransportError::Hid(format!("failed to open {path}: {e}")))
            },
            |dev| {
                let mut desc = [0u8; MAX_DESC_BUF];
                let desc_len = dev.get_report_descriptor(&mut desc).map_err(|e| {
                    TransportError::Hid(format!("get_report_descriptor failed: {e}"))
                })?;
                Ok(desc[..desc_len].to_vec())
            },
        )?;

        Self::from_opened(device, info, dinfo, device_lock)
    }

    pub fn open_node(node: &DeviceInfo) -> Result<Self, TransportError> {
        let device_lock = DeviceLock::acquire(node, DEVICE_LOCK_TIMEOUT)?;
        let api = HidApi::new().map_err(|e| TransportError::Hid(e.to_string()))?;
        let cpath = CString::new(node.path.as_str())
            .map_err(|_| TransportError::Hid("device path contains interior NUL byte".into()))?;
        let device = api
            .open_path(&cpath)
            .map_err(|e| TransportError::Hid(format!("failed to open {}: {e}", node.path)))?;

        let mut desc = [0u8; MAX_DESC_BUF];
        let desc_len = device
            .get_report_descriptor(&mut desc)
            .map_err(|e| TransportError::Hid(format!("get_report_descriptor failed: {e}")))?;
        let dinfo = classify_report_descriptor(&desc[..desc_len], node.vid, node.pid)?;

        let mut info = node.clone();
        info.descriptor_len = Some(dinfo.len);
        info.framing = Some(dinfo.framing);
        info.has_bulk_report3 = Some(dinfo.has_bulk_report3);
        info.descriptor_error = None;

        Self::from_opened(device, info, dinfo, device_lock)
    }

    fn from_opened(
        device: HidDevice,
        info: DeviceInfo,
        dinfo: DescriptorInfo,
        device_lock: DeviceLock,
    ) -> Result<Self, TransportError> {
        Ok(Self {
            device,
            info,
            framing: dinfo.framing,
            has_bulk_report3: dinfo.has_bulk_report3,
            report3_payload_len: dinfo.report3_payload_len,
            unshifted_report1: false,
            _device_lock: device_lock,
        })
    }

    fn send_and_recv_8_unlocked(
        &self,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<[u8; FEATURE_REPORT_LEN], TransportError> {
        self.device
            .send_feature_report(report)
            .map_err(|e| TransportError::Hid(format!("send_feature_report failed: {e}")))?;

        let mut rx = [0u8; FEATURE_REPORT_LEN];
        rx[0] = self.framing.report_id();
        let n = self
            .device
            .get_feature_report(&mut rx)
            .map_err(|e| TransportError::Hid(format!("get_feature_report failed: {e}")))?;
        normalize_feature_reply(self.framing, report[1], self.unshifted_report1, &rx[..n])
    }

    fn disarm_bulk_unlocked(&self) {
        if let Ok(disarm) = encode_feature_report(ReadOnlyCmd::ErasePendingGet, self.framing) {
            let _ = self.send_and_recv_8_unlocked(&disarm);
        }
    }
}

impl Transport for HidTransport {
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
            return Err(TransportError::Hid(
                "0xF5/0xF7 clobber byte 0 on unshifted Report 1 firmware; use read_flash_8_unshifted"
                    .into(),
            ));
        }

        self.send_and_recv_8_unlocked(report)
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

        // Arm transfer via Report 1 SET_REPORT (NEVER follow with GET_REPORT(1)).
        self.device.send_feature_report(arm_report).map_err(|e| {
            TransportError::Hid(format!("0xE7 arm send_feature_report failed: {e}"))
        })?;

        let res = read_bulk_report3_with(wire_len, armed_len, buf, |wire| {
            self.device
                .get_feature_report(wire)
                .map_err(|e| e.to_string())
        });
        if res.is_err() {
            // Disarm hid_spi_todo with 0xFD while still holding flock before returning error.
            self.disarm_bulk_unlocked();
        }
        res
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

        self.device
            .send_feature_report(report)
            .map_err(|e| TransportError::Hid(format!("flash send_feature_report failed: {e}")))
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

        self.device.send_feature_report(arm_report).map_err(|e| {
            TransportError::Hid(format!("0xE7 write arm send_feature_report failed: {e}"))
        })?;
        let res = write_bulk_report3_with(wire_len, payload_report, |wire| {
            self.device
                .send_feature_report(wire)
                .map_err(|e| e.to_string())
        });
        if res.is_err() {
            self.disarm_bulk_unlocked();
        }
        res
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

        self.device
            .send_feature_report(&arm)
            .map_err(|e| TransportError::Hid(format!("0xE7 8-byte read arm failed: {e}")))?;

        let mut rx = [0u8; FEATURE_REPORT_LEN];
        rx[0] = Framing::NumberedReport1.report_id();
        match self.device.get_feature_report(&mut rx) {
            Ok(n) if n >= FEATURE_REPORT_LEN && rx[0] == 0x01 => {
                let mut out = [0u8; PAYLOAD_LEN];
                out.copy_from_slice(&rx[1..FEATURE_REPORT_LEN]);
                Ok(out)
            }
            Ok(n) => {
                self.disarm_bulk_unlocked();
                if rx[0] != 0x01 {
                    Err(TransportError::Proto(ProtoError::ReportIdMismatch {
                        expected: 0x01,
                        actual: rx[0],
                    }))
                } else {
                    Err(TransportError::ShortTransfer {
                        expected: FEATURE_REPORT_LEN,
                        actual: n,
                    })
                }
            }
            Err(e) => {
                self.disarm_bulk_unlocked();
                Err(TransportError::Hid(format!(
                    "0xE7+Report1 get_feature_report failed: {e}"
                )))
            }
        }
    }

    fn send_osd_bulk_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        if self.framing != Framing::NumberedReport1 {
            return Err(TransportError::UnsupportedBulkWrite);
        }
        match report.first().copied() {
            Some(OSD_LIVE_REPORT2_ID) if (2..=OSD_LIVE_REPORT2_LEN).contains(&report.len()) => {
                let mut wire = [0u8; OSD_LIVE_REPORT2_LEN];
                wire[..report.len()].copy_from_slice(report);
                self.device
                    .send_feature_report(&wire)
                    .map_err(|e| TransportError::Hid(format!("OSD Report 2 write failed: {e}")))
            }
            Some(BULK_REPORT_ID) if (2..=BULK_REPORT_LEN).contains(&report.len()) => {
                if !self.has_bulk_report3 {
                    return Err(TransportError::UnsupportedBulkWrite);
                }
                let wire_len = self
                    .report3_payload_len
                    .and_then(bulk_report3_wire_len)
                    .ok_or(TransportError::UnsupportedBulkWrite)?;
                let mut wire = vec![0u8; wire_len];
                wire[..report.len()].copy_from_slice(report);
                self.device
                    .send_feature_report(&wire)
                    .map_err(|e| TransportError::Hid(format!("OSD Report 3 write failed: {e}")))
            }
            _ => Err(TransportError::Hid(format!(
                "invalid live OSD report (len={}, id=0x{:02x})",
                report.len(),
                report.first().copied().unwrap_or(0)
            ))),
        }
    }
}

/// Unified hardware transport dispatching between OS HID (`hidapi`) and direct USB control
/// (`nusb`) for unclaimed HID-only / ROM interfaces (`345f:0001`, `534d:2130`, `534d:2131`).
#[derive(Debug)]
pub enum UnifiedTransport {
    Hid(Box<HidTransport>),
    Usb(Box<UsbfsTransport>),
}

impl UnifiedTransport {
    /// Discover merged `hidraw` + `usbfs` devices, resolve `selector` to a single target,
    /// open it, and enforce the S-series Report ID 0 guard before returning.
    pub fn open(selector: &DeviceSelector) -> Result<Self, TransportError> {
        let api = HidApi::new().map_err(|e| TransportError::Hid(e.to_string()))?;
        let hid_nodes = collect_candidates(&api, selector.vid, selector.pid, false);
        let usb_nodes = discover_usbfs_devices(selector.vid, selector.pid, false)?;
        let merged = merge_and_dedup_devices(hid_nodes, usb_nodes);
        let node = select_single_device(merged, selector)?;
        Self::open_node(&node)
    }

    pub fn open_node(node: &DeviceInfo) -> Result<Self, TransportError> {
        match node.transport_kind {
            TransportKind::Hidraw => Ok(Self::Hid(Box::new(HidTransport::open_node(node)?))),
            TransportKind::Usbfs => Ok(Self::Usb(Box::new(UsbfsTransport::open_node(node)?))),
            TransportKind::Mock => Err(TransportError::Hid(
                "cannot open mock DeviceInfo through hardware UnifiedTransport".into(),
            )),
        }
    }
}

impl Transport for UnifiedTransport {
    fn framing(&self) -> Framing {
        match self {
            Self::Hid(t) => t.framing(),
            Self::Usb(t) => t.framing(),
        }
    }

    fn has_bulk_report3(&self) -> bool {
        match self {
            Self::Hid(t) => t.has_bulk_report3(),
            Self::Usb(t) => t.has_bulk_report3(),
        }
    }

    fn bulk_report3_payload_len(&self) -> Option<usize> {
        match self {
            Self::Hid(t) => t.bulk_report3_payload_len(),
            Self::Usb(t) => t.bulk_report3_payload_len(),
        }
    }

    fn device_info(&self) -> &DeviceInfo {
        match self {
            Self::Hid(t) => t.device_info(),
            Self::Usb(t) => t.device_info(),
        }
    }

    fn unshifted_report1(&self) -> bool {
        match self {
            Self::Hid(t) => t.unshifted_report1(),
            Self::Usb(t) => t.unshifted_report1(),
        }
    }

    fn set_unshifted_report1(&mut self, enabled: bool) {
        match self {
            Self::Hid(t) => t.set_unshifted_report1(enabled),
            Self::Usb(t) => t.set_unshifted_report1(enabled),
        }
    }

    fn xfer8(
        &mut self,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<[u8; FEATURE_REPORT_LEN], TransportError> {
        match self {
            Self::Hid(t) => t.xfer8(report),
            Self::Usb(t) => t.xfer8(report),
        }
    }

    fn bulk_read_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        buf: &mut [u8; BULK_REPORT_LEN],
    ) -> Result<usize, TransportError> {
        match self {
            Self::Hid(t) => t.bulk_read_flash_chunk(arm_report, buf),
            Self::Usb(t) => t.bulk_read_flash_chunk(arm_report, buf),
        }
    }

    fn send_flash_cmd(&mut self, report: &[u8; FEATURE_REPORT_LEN]) -> Result<(), TransportError> {
        match self {
            Self::Hid(t) => t.send_flash_cmd(report),
            Self::Usb(t) => t.send_flash_cmd(report),
        }
    }

    fn bulk_write_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        payload_report: &[u8; BULK_REPORT_LEN],
    ) -> Result<(), TransportError> {
        match self {
            Self::Hid(t) => t.bulk_write_flash_chunk(arm_report, payload_report),
            Self::Usb(t) => t.bulk_write_flash_chunk(arm_report, payload_report),
        }
    }

    fn read_flash_8_unshifted(&mut self, offset: u32) -> Result<[u8; PAYLOAD_LEN], TransportError> {
        match self {
            Self::Hid(t) => t.read_flash_8_unshifted(offset),
            Self::Usb(t) => t.read_flash_8_unshifted(offset),
        }
    }

    fn send_raw_device_feature(
        &mut self,
        req_type: u8,
        w_index: u16,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<(), TransportError> {
        match self {
            Self::Hid(t) => t.send_raw_device_feature(req_type, w_index, report),
            Self::Usb(t) => t.send_raw_device_feature(req_type, w_index, report),
        }
    }

    fn send_osd_bulk_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        match self {
            Self::Hid(t) => t.send_osd_bulk_report(report),
            Self::Usb(t) => t.send_osd_bulk_report(report),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RealBackend;

impl DeviceBackend for RealBackend {
    type Transport = UnifiedTransport;

    fn discover(
        &self,
        selector: &DeviceSelector,
        hid_only_only: bool,
    ) -> Result<Vec<DeviceInfo>, TransportError> {
        discover_devices(selector, hid_only_only)
    }

    fn open_node(&self, node: &DeviceInfo) -> Result<Self::Transport, TransportError> {
        UnifiedTransport::open_node(node)
    }

    fn open_selector(&self, selector: &DeviceSelector) -> Result<Self::Transport, TransportError> {
        UnifiedTransport::open(selector)
    }

    fn sleep(&self, dur: Duration) {
        std::thread::sleep(dur);
    }

    fn monotonic_secs(&self) -> f64 {
        static EPOCH: OnceLock<Instant> = OnceLock::new();
        EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::chip::{ChipFamily, ChipModel};

    const HID_REPORT_ALT: [u8; 23] = [
        0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x19, 0x01, 0x29,
        0x02, 0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0,
    ];

    const HID_REPORT_VS: [u8; 54] = [
        0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
        0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x08, 0x09, 0x01, 0xB1, 0x02,
        0x85, 0x02, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x3F, 0x09, 0x01, 0xB1, 0x02,
        0x85, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F, 0x09, 0x01, 0xB1,
        0x02, 0xC0,
    ];

    fn make_candidate(pid: u16, model: ChipModel, serial: &str, path: &str) -> DeviceInfo {
        DeviceInfo {
            vid: 0x345F,
            pid,
            model_guess: Some(model),
            family_guess: Some(ChipFamily::V3),
            is_s_series_pid: true,
            is_hid_only: pid == 0x0001,
            transport_kind: TransportKind::Hidraw,
            manufacturer: Some("MACROSILICON".into()),
            product: Some(model.as_str().into()),
            serial: Some(serial.into()),
            interface_number: 4,
            usage_page: 0xFF00,
            usage: 1,
            path: path.into(),
            busnum: Some(1),
            devnum: Some(2),
            usb_port: Some("1-1".into()),
            hid_phys: Some("usb-0000:00:14.0-1/input4".into()),
            descriptor_len: None,
            framing: None,
            has_bulk_report3: None,
            descriptor_error: None,
        }
    }

    fn dual_s_candidates() -> Vec<DeviceInfo> {
        let mut a = make_candidate(0x2132, ChipModel::Ms2130s, "SER30S", "/dev/hidraw10");
        a.usb_port = Some("1-2.1".into());
        a.hid_phys = Some("usb-0000:00:14.0-2.1/input4".into());

        let mut b = make_candidate(0x2133, ChipModel::Ms2131s, "SER31S", "/dev/hidraw0");
        b.usb_port = Some("1-2.2".into());
        b.hid_phys = Some("usb-0000:00:14.0-2.2/input4".into());

        vec![a, b]
    }

    #[test]
    fn open_path_selector_isolates_from_sibling_devices() {
        let selector = DeviceSelector {
            path: Some("/dev/hidraw10".into()),
            ..Default::default()
        };
        let mut opened = Vec::new();
        let mut desc_reads = 0usize;

        let (handle, info, dinfo) = open_selected_with(
            dual_s_candidates(),
            &selector,
            |path| {
                opened.push(path.to_string());
                Ok(path.to_string())
            },
            |_| {
                desc_reads += 1;
                Ok(HID_REPORT_VS.to_vec())
            },
        )
        .unwrap();

        assert_eq!(handle, "/dev/hidraw10");
        assert_eq!(opened, vec!["/dev/hidraw10".to_string()]);
        assert_eq!(desc_reads, 1);
        assert_eq!(info.pid, 0x2132);
        assert_eq!(dinfo.framing, Framing::NumberedReport1);
        assert!(dinfo.has_bulk_report3);
    }

    #[test]
    fn open_serial_port_and_index_isolate_from_siblings() {
        let by_serial = DeviceSelector {
            serial: Some("SER31S".into()),
            ..Default::default()
        };
        let mut opened_serial = Vec::new();
        let (handle, _, _) = open_selected_with(
            dual_s_candidates(),
            &by_serial,
            |path| {
                opened_serial.push(path.to_string());
                Ok(path.to_string())
            },
            |_| Ok(HID_REPORT_VS.to_vec()),
        )
        .unwrap();
        assert_eq!(handle, "/dev/hidraw0");
        assert_eq!(opened_serial, vec!["/dev/hidraw0".to_string()]);

        let by_port = DeviceSelector {
            port: Some("1-2.1".into()),
            ..Default::default()
        };
        let (handle, _, _) = open_selected_with(
            dual_s_candidates(),
            &by_port,
            |path| Ok(path.to_string()),
            |_| Ok(HID_REPORT_VS.to_vec()),
        )
        .unwrap();
        assert_eq!(handle, "/dev/hidraw10");

        let by_index = DeviceSelector {
            index: Some(1),
            ..Default::default()
        };
        let mut opened_index = Vec::new();
        let (handle, _, _) = open_selected_with(
            dual_s_candidates(),
            &by_index,
            |path| {
                opened_index.push(path.to_string());
                Ok(path.to_string())
            },
            |_| Ok(HID_REPORT_VS.to_vec()),
        )
        .unwrap();
        assert_eq!(handle, "/dev/hidraw10");
        assert_eq!(opened_index, vec!["/dev/hidraw10".to_string()]);
    }

    #[test]
    fn open_ambiguous_selector_opens_zero_devices() {
        let mut opened = Vec::new();
        let err = open_selected_with(
            dual_s_candidates(),
            &DeviceSelector::default(),
            |path| {
                opened.push(path.to_string());
                Ok(path.to_string())
            },
            |_| Ok(HID_REPORT_VS.to_vec()),
        )
        .unwrap_err();

        assert!(matches!(
            err,
            TransportError::AmbiguousDevice { count: 2, .. }
        ));
        assert!(opened.is_empty());
    }

    #[test]
    fn open_path_selector_still_enforces_s_series_report0_guard() {
        let selector = DeviceSelector {
            path: Some("/dev/hidraw10".into()),
            ..Default::default()
        };
        let mut opened = Vec::new();
        let err = open_selected_with(
            dual_s_candidates(),
            &selector,
            |path| {
                opened.push(path.to_string());
                Ok(path.to_string())
            },
            |_| Ok(HID_REPORT_ALT.to_vec()),
        )
        .unwrap_err();

        assert_eq!(opened, vec!["/dev/hidraw10".to_string()]);
        assert!(matches!(
            err,
            TransportError::Proto(ProtoError::UnsupportedFullSpeedS {
                vid: 0x345F,
                pid: 0x2132
            })
        ));
    }

    #[test]
    fn enumerate_filtered_probes_only_matching_path() {
        let selector = DeviceSelector {
            path: Some("/dev/hidraw10".into()),
            ..Default::default()
        };
        let mut probed = Vec::new();
        let out = probe_filtered_with(dual_s_candidates(), &selector, |dev| {
            probed.push(dev.path.clone());
            Ok(HID_REPORT_VS.to_vec())
        });

        assert_eq!(probed, vec!["/dev/hidraw10".to_string()]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, "/dev/hidraw10");
        assert_eq!(out[0].framing, Some(Framing::NumberedReport1));
    }

    #[test]
    fn merge_dedups_hidraw_vs_usbfs_and_keeps_unclaimed_recovery_node() {
        let hid_node = make_candidate(0x2133, ChipModel::Ms2131s, "SER31S", "/dev/hidraw0");

        let mut dup_usb = hid_node.clone();
        dup_usb.transport_kind = TransportKind::Usbfs;
        dup_usb.path = "/dev/bus/usb/001/002".into();

        let mut rec_usb =
            make_candidate(0x0001, ChipModel::Ms213xRomV3, "", "/dev/bus/usb/001/009");
        rec_usb.model_guess = None;
        rec_usb.family_guess = None;
        rec_usb.is_hid_only = true;
        rec_usb.transport_kind = TransportKind::Usbfs;
        rec_usb.interface_number = 0;
        rec_usb.usb_port = Some("1-3".into());
        rec_usb.hid_phys = Some("usb-0000:00:14.0-3/input0".into());

        let merged = merge_and_dedup_devices(vec![hid_node], vec![dup_usb, rec_usb]);
        assert_eq!(merged.len(), 2);
        assert!(
            merged
                .iter()
                .any(|d| d.path == "/dev/hidraw0" && d.transport_kind == TransportKind::Hidraw)
        );
        assert!(
            merged
                .iter()
                .any(|d| d.path == "/dev/bus/usb/001/009" && d.pid == 0x0001)
        );

        let uevent = "DRIVER=hid-generic\nHID_ID=0003:0000345F:00002133\nHID_PHYS=usb-0000:00:14.0-2.1/input4\n";
        assert_eq!(
            parse_hid_phys_from_uevent(uevent).as_deref(),
            Some("usb-0000:00:14.0-2.1/input4")
        );
    }

    #[test]
    fn merge_dedups_non_linux_portless_hidraw_and_preserves_multi_board_0001() {
        let mut mac_hid = make_candidate(
            0x2133,
            ChipModel::Ms2131s,
            "SER31S",
            "IOService:/AppleUSBXHCI/IOHIDDevice@1",
        );
        mac_hid.busnum = None;
        mac_hid.devnum = None;
        mac_hid.usb_port = None;
        mac_hid.hid_phys = None;

        let mut mac_usb_dup = make_candidate(0x2133, ChipModel::Ms2131s, "SER31S", "usb://14:5:4");
        mac_usb_dup.transport_kind = TransportKind::Usbfs;
        mac_usb_dup.busnum = Some(0x14);
        mac_usb_dup.devnum = Some(5);
        mac_usb_dup.usb_port = Some("14-1.2".into());
        mac_usb_dup.hid_phys = None;

        let single = merge_and_dedup_devices(vec![mac_hid.clone()], vec![mac_usb_dup.clone()]);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].transport_kind, TransportKind::Hidraw);
        assert_eq!(single[0].path, mac_hid.path);

        let mut rec_a = make_candidate(0x0001, ChipModel::Ms213xRomV3, "", "usb://14:6:0");
        rec_a.model_guess = None;
        rec_a.family_guess = None;
        rec_a.is_hid_only = true;
        rec_a.transport_kind = TransportKind::Usbfs;
        rec_a.interface_number = 0;
        rec_a.busnum = Some(0x14);
        rec_a.devnum = Some(6);
        rec_a.usb_port = Some("14-1.3".into());
        rec_a.hid_phys = None;

        let mut rec_b = rec_a.clone();
        rec_b.path = "usb://14:7:0".into();
        rec_b.devnum = Some(7);
        rec_b.usb_port = Some("14-1.4".into());

        let mixed = merge_and_dedup_devices(
            vec![mac_hid.clone()],
            vec![mac_usb_dup, rec_a.clone(), rec_b.clone()],
        );
        assert_eq!(mixed.len(), 3);
        assert_eq!(
            mixed
                .iter()
                .filter(|d| d.pid == 0x2133 && d.transport_kind == TransportKind::Hidraw)
                .count(),
            1
        );
        assert_eq!(
            mixed
                .iter()
                .filter(|d| d.pid == 0x0001 && d.transport_kind == TransportKind::Usbfs)
                .count(),
            2
        );

        let mut rec_hid = rec_a.clone();
        rec_hid.transport_kind = TransportKind::Hidraw;
        rec_hid.path = "IOService:/AppleUSBXHCI/IOHIDDevice@2".into();
        rec_hid.busnum = None;
        rec_hid.devnum = None;
        rec_hid.usb_port = None;

        let dual_rec = merge_and_dedup_devices(vec![rec_hid], vec![rec_a, rec_b]);
        assert_eq!(dual_rec.len(), 2);
        assert_eq!(
            dual_rec
                .iter()
                .filter(|d| d.transport_kind == TransportKind::Hidraw)
                .count(),
            1
        );
        assert_eq!(
            dual_rec
                .iter()
                .filter(|d| d.transport_kind == TransportKind::Usbfs)
                .count(),
            1
        );
    }

    #[test]
    fn vendor_hid_interface_accepts_ff00_on_any_iface_and_preserves_linux_fallbacks() {
        for iface in [-1, 0, 1, 2, 3, 4, 5, 6] {
            assert!(is_vendor_hid_interface(iface, 0xFF00));
        }

        assert!(is_vendor_hid_interface(-1, 0));
        assert!(is_vendor_hid_interface(0, 0));
        assert!(is_vendor_hid_interface(4, 0));
        assert!(is_vendor_hid_interface(5, 0));
        for iface in [1, 2, 3, 6] {
            assert!(!is_vendor_hid_interface(iface, 0));
        }

        for usage_page in [0x0001u16, 0x000C, 0xFF01, 0xFFFF] {
            for iface in [-1, 0, 4, 5] {
                assert!(!is_vendor_hid_interface(iface, usage_page));
            }
        }
    }

    #[test]
    fn prefer_vendor_usage_page_ranks_and_disambiguates_multi_interface_s_series() {
        let mut fallback = make_candidate(0x2132, ChipModel::Ms2130s, "SER30S", "/dev/hidraw0");
        fallback.interface_number = 4;
        fallback.usage_page = 0;

        let mut vendor = make_candidate(0x2132, ChipModel::Ms2130s, "SER30S", "/dev/hidraw5");
        vendor.interface_number = 5;
        vendor.usage_page = 0xFF00;
        vendor.hid_phys = Some("usb-0000:00:14.0-1/input5".into());

        let ranked = filter_candidates(
            vec![fallback.clone(), vendor.clone()],
            &DeviceSelector::default(),
        );
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].path, "/dev/hidraw5");
        assert_eq!(ranked[0].usage_page, 0xFF00);
        assert_eq!(ranked[1].path, "/dev/hidraw0");

        let chosen = select_single_device(
            vec![fallback.clone(), vendor.clone()],
            &DeviceSelector::default(),
        )
        .unwrap();
        assert_eq!(chosen.path, "/dev/hidraw5");
        assert_eq!(chosen.interface_number, 5);

        let merged = merge_and_dedup_devices(vec![fallback.clone(), vendor.clone()], vec![]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].path, "/dev/hidraw5");

        let explicit = select_single_device(
            vec![fallback.clone(), vendor.clone()],
            &DeviceSelector {
                path: Some("/dev/hidraw0".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(explicit.path, "/dev/hidraw0");

        for serial in [Some("MACSER".to_string()), None] {
            let mut win_zero = make_candidate(
                0x2132,
                ChipModel::Ms2130s,
                "",
                "IOService:/AppleUSBXHCI/IOHIDDevice@0",
            );
            win_zero.serial = serial.clone();
            win_zero.busnum = None;
            win_zero.devnum = None;
            win_zero.usb_port = None;
            win_zero.hid_phys = None;
            win_zero.interface_number = 4;
            win_zero.usage_page = 0;

            let mut win_ff00 = win_zero.clone();
            win_ff00.path = "IOService:/AppleUSBXHCI/IOHIDDevice@9".into();
            win_ff00.interface_number = 5;
            win_ff00.usage_page = 0xFF00;

            let picked =
                select_single_device(vec![win_zero, win_ff00], &DeviceSelector::default()).unwrap();
            assert_eq!(picked.path, "IOService:/AppleUSBXHCI/IOHIDDevice@9");
            assert_eq!(picked.usage_page, 0xFF00);
        }

        let only_fallback =
            select_single_device(vec![fallback.clone()], &DeviceSelector::default()).unwrap();
        assert_eq!(only_fallback.path, "/dev/hidraw0");

        let mut rec_zero = make_candidate(0x0001, ChipModel::Ms213xRomV3, "", "/dev/hidraw2");
        rec_zero.interface_number = 0;
        rec_zero.usage_page = 0;
        let only_rec = select_single_device(vec![rec_zero], &DeviceSelector::default()).unwrap();
        assert_eq!(only_rec.path, "/dev/hidraw2");
        assert_eq!(only_rec.interface_number, 0);

        let mut board_b = fallback;
        board_b.path = "/dev/hidraw9".into();
        board_b.usb_port = Some("1-2".into());
        board_b.hid_phys = Some("usb-0000:00:14.0-2/input4".into());
        let err =
            select_single_device(vec![vendor, board_b], &DeviceSelector::default()).unwrap_err();
        assert!(matches!(
            err,
            TransportError::AmbiguousDevice { count: 2, .. }
        ));
    }

    #[test]
    fn bulk_report3_framing_supports_4096_and_4097_wire_lengths() {
        // Descriptor with Report ID 3 Count = 4096 (96 00 10 -> 4097 wire bytes).
        let mut desc_4096 = HID_REPORT_VS;
        desc_4096[47] = 0x00;
        desc_4096[48] = 0x10;

        let selector = DeviceSelector {
            path: Some("/dev/hidraw10".into()),
            ..Default::default()
        };
        let (_, info, dinfo) = open_selected_with(
            dual_s_candidates(),
            &selector,
            |path| Ok(path.to_string()),
            |_| Ok(desc_4096.to_vec()),
        )
        .unwrap();
        assert_eq!(info.has_bulk_report3, Some(true));
        assert!(dinfo.has_bulk_report3);
        assert_eq!(dinfo.report3_payload_len, Some(4096));
        assert_eq!(dinfo.report3_wire_len(), Some(4097));

        let mut out_4096 = [0u8; BULK_REPORT_LEN];
        let mut seen_read_len = 0usize;
        let got = read_bulk_report3_with(4096, 4095, &mut out_4096, |wire| {
            seen_read_len = wire.len();
            assert_eq!(wire[0], BULK_REPORT_ID);
            wire[1] = 0x3C;
            wire[4095] = 0xC3;
            Ok(4096)
        })
        .unwrap();
        assert_eq!(seen_read_len, 4096);
        assert_eq!(got, 4095);
        assert_eq!(out_4096[0], BULK_REPORT_ID);
        assert_eq!(out_4096[1], 0x3C);
        assert_eq!(out_4096[4095], 0xC3);

        let mut out_4097 = [0u8; BULK_REPORT_LEN];
        let mut seen_read_len_4097 = 0usize;
        let got = read_bulk_report3_with(4097, 4095, &mut out_4097, |wire| {
            seen_read_len_4097 = wire.len();
            assert_eq!(wire[0], BULK_REPORT_ID);
            wire[1] = 0xA5;
            wire[4095] = 0x5A;
            wire[4096] = 0xEE;
            Ok(4097)
        })
        .unwrap();
        assert_eq!(seen_read_len_4097, 4097);
        assert_eq!(got, 4095);
        assert_eq!(out_4097[0], BULK_REPORT_ID);
        assert_eq!(out_4097[1], 0xA5);
        assert_eq!(out_4097[4095], 0x5A);

        let mut err_buf = [0u8; BULK_REPORT_LEN];
        let short_err = read_bulk_report3_with(4097, 16, &mut err_buf, |wire| {
            assert_eq!(wire.len(), 4097);
            Ok(16)
        })
        .unwrap_err();
        assert!(matches!(
            short_err,
            TransportError::ShortTransfer {
                expected: 17,
                actual: 16
            }
        ));

        let id_err = read_bulk_report3_with(4097, 16, &mut err_buf, |wire| {
            wire[0] = 0x01;
            Ok(4097)
        })
        .unwrap_err();
        assert!(matches!(
            id_err,
            TransportError::Proto(ProtoError::ReportIdMismatch {
                expected: BULK_REPORT_ID,
                actual: 0x01
            })
        ));

        let mut payload = [0xFFu8; BULK_REPORT_LEN];
        payload[0] = BULK_REPORT_ID;
        payload[1] = 0x12;
        payload[4095] = 0x34;

        let mut sent_4096 = Vec::new();
        write_bulk_report3_with(4096, &payload, |wire| {
            sent_4096 = wire.to_vec();
            Ok(())
        })
        .unwrap();
        assert_eq!(sent_4096.len(), 4096);
        assert_eq!(sent_4096[0], BULK_REPORT_ID);
        assert_eq!(sent_4096[1], 0x12);
        assert_eq!(sent_4096[4095], 0x34);

        let mut sent_4097 = Vec::new();
        write_bulk_report3_with(4097, &payload, |wire| {
            sent_4097 = wire.to_vec();
            Ok(())
        })
        .unwrap();
        assert_eq!(sent_4097.len(), 4097);
        assert_eq!(&sent_4097[..4096], &payload[..]);
        assert_eq!(sent_4097[4096], 0xFF);
    }
}
