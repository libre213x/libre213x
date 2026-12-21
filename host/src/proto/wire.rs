// SPDX-License-Identifier: GPL-2.0-only

//! HID feature-report framing, descriptor guard, opcode codecs, XDATA read-stride rules,
//! and SFR whitelists.
//!
//! Read-only diagnostic opcodes (`ReadOnlyCmd` / `validate_xfer8_report`) are type-isolated
//! from explicit flash/setup opcodes (`FlashCmd` / `validate_flash_report`).

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::proto::ProtoError;
use crate::proto::audio::MixerParam;
use crate::proto::cfg::{
    CfgKey, EdidRuntimeAction, MSCF_BODY_LEN, MscfCaps, MscfCaps2, MscfSource, MscfTarget,
    NvsAction, NvsErr, NvsState, OsdLiveAction, TestgenMode, TxBlankRequest, TxParam,
    validate_cfg_key_value,
};
use crate::proto::chip::{ChipFamily, is_s_series_pid};
use crate::proto::image::OSD_LOGO_RAW_LEN;
pub use crate::proto::regs::{XRAM_EDID_STAGE, XRAM_EDID_STAGE_LEN};

/// hidapi feature report buffer length for 8-byte vendor commands: `[report_id, payload[0..8]]`.
pub const FEATURE_REPORT_LEN: usize = 9;
pub const PAYLOAD_LEN: usize = 8;
/// HID Report ID 3 bulk flash transfer constants.
///
/// Stock `hid_report_vs` (`96 FF 0F`) declares 4095 payload bytes (4096 B with Report ID),
/// while some vendor S-series descriptors (`96 00 10`) declare 4096 payload bytes (4097 B on
/// Windows). `0xE7` chunk arms remain capped at `BULK_CHUNK_MAX` (4095 bytes).
pub const BULK_REPORT_ID: u8 = 0x03;
pub const BULK_REPORT_LEN: usize = 4096;
pub const BULK_CHUNK_MAX: usize = 4095;
pub const BULK_REPORT3_PAYLOAD_LEN_4095: usize = 4095;
pub const BULK_REPORT3_PAYLOAD_LEN_4096: usize = 4096;
pub const BULK_REPORT_MAX_LEN: usize = BULK_REPORT3_PAYLOAD_LEN_4096 + 1;
/// HID Report ID 2 (64 B = 1 + 63 payload) and streaming-safe Report ID 3 (<=2048 B)
/// used by live SDRAM OSD upload (`0xA0 0x08`).
pub const OSD_LIVE_REPORT2_ID: u8 = 0x02;
pub const OSD_LIVE_REPORT2_LEN: usize = 64;
pub const OSD_LIVE_REPORT2_CHUNK_MAX: usize = 63;
pub const OSD_LIVE_STREAM_REPORT3_LEN: usize = 2048;
pub const OSD_LIVE_STREAM_CHUNK_MAX: usize = 2047;
pub const TESTGEN_FLAG_FORCE: u8 = 0x01;
/// Firmware `buf[]` size for `0xF7` buffered flash read stream.
pub const FLASH_BURST_MAX: u16 = 4096;
pub const SECTOR_SIZE: usize = 4096;
pub const HID_MAX_DESCRIPTOR_SIZE: usize = 4096;

pub const HID_REPORT_DESC_ALT_LEN: usize = 23;
pub const HID_REPORT_DESC_VS_LEN: usize = 54;

// Allowed read-only HID opcodes (+ open-firmware config opcode 0xA0,
// subcommands 0x00..=0x0C).
pub const OP_OPEN_CFG: u8 = 0xA0;
pub const OP_READ_DATA: u8 = 0xB5;
pub const OP_READ_SFR: u8 = 0xC5;
pub const OP_BULK_FLASH_ARM: u8 = 0xE7;
pub const OP_FLASH_SIZE: u8 = 0xF4;
pub const OP_READ_FLASH_8: u8 = 0xF5;
pub const OP_READ_FLASH_BURST: u8 = 0xF7;
pub const OP_ERASE_PENDING_GET: u8 = 0xFD;

// Type-isolated flash and setup opcodes (never accepted by `validate_readonly_report`
// or `validate_xfer8_report`).
pub const OP_WRITE_FLASH_4: u8 = 0x34;
pub const OP_WRITE_DATA: u8 = 0xB6;
pub const OP_WRITE_SFR: u8 = 0xC6;
pub const OP_WRITE_FLASH_1: u8 = 0xF6;
pub const OP_ERASE_SECTOR: u8 = 0xFB;
pub const OP_HID_ONLY_SET: u8 = 0xFC;
/// 4-byte magic prefix for recovery-only atomic Mask ROM cold reset (`0xFC 0x5A 0xA5 0x3C`).
pub const COLD_RESET_MAGIC: [u8; 4] = [OP_HID_ONLY_SET, 0x5A, 0xA5, 0x3C];
pub const COLD_RESET_PAYLOAD: [u8; PAYLOAD_LEN] = [OP_HID_ONLY_SET, 0x5A, 0xA5, 0x3C, 0, 0, 0, 0];
// Permanently banned chip-erase opcodes; always use sector-by-sector 0xFB erase.
pub const OP_ERASE_CHIP: u8 = 0xFE;
pub const OP_ERASE_DEFER: u8 = 0xFF;

// Open-firmware 0xA0 subcommands (0x00..=0x0A volatile/info, 0x0B NVS_CMD, 0x0C TX_CTRL,
// subcommands >= 0x0D forbidden).
pub const OPEN_CFG_SUB_GET_INFO: u8 = 0x00;
pub const OPEN_CFG_SUB_GET_LIVE: u8 = 0x01;
pub const OPEN_CFG_SUB_GET_DEFAULT: u8 = 0x02;
pub const OPEN_CFG_SUB_SET_KEY: u8 = 0x03;
pub const OPEN_CFG_SUB_RESET_RAM: u8 = 0x04;
pub const OPEN_CFG_SUB_EDID_CMD: u8 = 0x05;
pub const CFG_SUB_EDID_CMD: u8 = OPEN_CFG_SUB_EDID_CMD;
pub const OPEN_CFG_SUB_GET_INFO2: u8 = 0x06;
pub const CFG_SUB_GET_INFO2: u8 = OPEN_CFG_SUB_GET_INFO2;
pub const OPEN_CFG_SUB_MIXER_GET: u8 = 0x07;
pub const CFG_SUB_MIXER_GET: u8 = OPEN_CFG_SUB_MIXER_GET;
pub const OPEN_CFG_SUB_MIXER_SET: u8 = 0x08;
pub const CFG_SUB_MIXER_SET: u8 = OPEN_CFG_SUB_MIXER_SET;
pub const OPEN_CFG_SUB_TESTGEN: u8 = 0x09;
pub const CFG_SUB_TESTGEN: u8 = OPEN_CFG_SUB_TESTGEN;
pub const OPEN_CFG_SUB_OSD_CMD: u8 = 0x0A;
pub const CFG_SUB_OSD_CMD: u8 = OPEN_CFG_SUB_OSD_CMD;
pub const OPEN_CFG_SUB_NVS_CMD: u8 = 0x0B;
pub const CFG_SUB_NVS_CMD: u8 = OPEN_CFG_SUB_NVS_CMD;
pub const OPEN_CFG_SUB_TX_CTRL: u8 = 0x0C;
pub const CFG_SUB_TX_CTRL: u8 = OPEN_CFG_SUB_TX_CTRL;
pub const OPEN_CFG_ACK_MASK: u8 = 0x80;

pub const TX_ACT_GET: u8 = 0x00;
pub const TX_ACT_SET_PARAM: u8 = 0x01;
pub const TX_ACT_SET_BLANK: u8 = 0x02;

pub const NVS_FLAG_HAS_SAVED: u8 = 0x01;
pub const NVS_FLAG_FLASH_OK: u8 = 0x02;
pub const NVS_FLAG_ACTIVE_SEC: u8 = 0x04;
pub const NVS_FLAG_MIXER_SAVED: u8 = 0x08;
pub const NVS_FLAG_TX_SAVED: u8 = 0x10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Opcode {
    OpenCfg = OP_OPEN_CFG,
    ReadData = OP_READ_DATA,
    ReadSfr = OP_READ_SFR,
    BulkFlashArm = OP_BULK_FLASH_ARM,
    FlashSize = OP_FLASH_SIZE,
    ReadFlash8 = OP_READ_FLASH_8,
    ReadFlashBurst = OP_READ_FLASH_BURST,
    ErasePendingGet = OP_ERASE_PENDING_GET,
}

impl Opcode {
    pub const fn from_u8(op: u8) -> Option<Self> {
        match op {
            OP_OPEN_CFG => Some(Self::OpenCfg),
            OP_READ_DATA => Some(Self::ReadData),
            OP_READ_SFR => Some(Self::ReadSfr),
            OP_BULK_FLASH_ARM => Some(Self::BulkFlashArm),
            OP_FLASH_SIZE => Some(Self::FlashSize),
            OP_READ_FLASH_8 => Some(Self::ReadFlash8),
            OP_READ_FLASH_BURST => Some(Self::ReadFlashBurst),
            OP_ERASE_PENDING_GET => Some(Self::ErasePendingGet),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCfgInfo {
    pub schema_ver: u8,
    pub target_id: u8,
    pub target: MscfTarget,
    pub caps: MscfCaps,
    pub cfg_source_raw: u8,
    pub cfg_source: MscfSource,
    pub fw_major: u8,
    pub fw_minor: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCfgInfo2 {
    pub caps2: MscfCaps2,
    pub fw_patch: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestgenState {
    pub mode: TestgenMode,
    pub force: bool,
    pub active: bool,
    pub cur_format: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsdLiveState {
    pub valid: bool,
    pub rx_armed: bool,
    pub force: bool,
    pub stream_busy: bool,
    pub sdram_ready: bool,
    pub rx_remaining: u16,
}

/// Decoded 2-sector ping-pong SPI NVS status (`0xA0 0x0B` `NVS_CMD` reply).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvsStatus {
    pub state: NvsState,
    pub last_err: NvsErr,
    pub has_saved: bool,
    pub flash_ok: bool,
    pub active_sector: u8,
    pub mixer_saved: bool,
    #[serde(default)]
    pub tx_saved: bool,
    pub active_slot: u8,
    pub seq_lo: u8,
}

/// Error code returned in byte `[7]` of `0xA0` `GET_LIVE`/`GET_DEFAULT`/`SET_KEY`/`RESET_RAM` replies.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenCfgErr {
    #[error("unknown or read-only key_id (err=1)")]
    BadKey,
    #[error("value or offset out of range (err=2)")]
    Range,
    #[error("feature unsupported by firmware build capabilities (err=3)")]
    Unsupported,
    #[error("device is in recovery mode (err=4)")]
    Recovery,
    #[error("unknown device config error code 0x{0:02X}")]
    Unknown(u8),
}

impl OpenCfgErr {
    pub const fn from_code(code: u8) -> Result<(), Self> {
        match code {
            0 => Ok(()),
            1 => Err(Self::BadKey),
            2 => Err(Self::Range),
            3 => Err(Self::Unsupported),
            4 => Err(Self::Recovery),
            other => Err(Self::Unknown(other)),
        }
    }

    pub const fn to_code(self) -> u8 {
        match self {
            Self::BadKey => 1,
            Self::Range => 2,
            Self::Unsupported => 3,
            Self::Recovery => 4,
            Self::Unknown(c) => c,
        }
    }
}

/// HID Feature Report framing selected from the device's HID report descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Framing {
    /// 23-byte `hid_report_alt`: single unnumbered 8-byte Feature Report (`wValue = 0x0300`).
    /// Valid ONLY on non-S V2 devices; strictly forbidden on S-series PIDs.
    UnnumberedReport0,
    /// 54-byte `hid_report_vs`: numbered Feature Reports 1 (8 B), 2 (63 B), 3 (4095 B).
    NumberedReport1,
}

impl Framing {
    pub const fn report_id(self) -> u8 {
        match self {
            Self::UnnumberedReport0 => 0x00,
            Self::NumberedReport1 => 0x01,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnnumberedReport0 => "unnumbered-report-0",
            Self::NumberedReport1 => "numbered-report-1",
        }
    }
}

impl fmt::Display for Framing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DescriptorInfo {
    pub len: usize,
    pub framing: Framing,
    pub has_bulk_report3: bool,
    pub report3_payload_len: Option<usize>,
}

impl DescriptorInfo {
    /// Total Report ID 3 feature-report wire length (`report3_payload_len + 1`),
    /// returning `Some(4096)` for 4095-byte descriptors or `Some(4097)` for 4096-byte
    /// descriptors, or `None` when Report ID 3 bulk transfers are unavailable.
    pub const fn report3_wire_len(&self) -> Option<usize> {
        match self.report3_payload_len {
            Some(payload_len) => Some(payload_len + 1),
            None => None,
        }
    }
}

pub const fn supported_report3_payload_len(len: u32) -> Option<usize> {
    match len {
        4095 => Some(BULK_REPORT3_PAYLOAD_LEN_4095),
        4096 => Some(BULK_REPORT3_PAYLOAD_LEN_4096),
        _ => None,
    }
}

pub const fn bulk_report3_wire_len(payload_len: usize) -> Option<usize> {
    match payload_len {
        BULK_REPORT3_PAYLOAD_LEN_4095 => Some(BULK_REPORT3_PAYLOAD_LEN_4095 + 1),
        BULK_REPORT3_PAYLOAD_LEN_4096 => Some(BULK_REPORT3_PAYLOAD_LEN_4096 + 1),
        _ => None,
    }
}

/// Parse a USB configuration descriptor to extract the exact HID report descriptor length
/// (`wDescriptorLength` in class descriptor type `0x21`, sub-type `0x22`) for `target_interface`.
///
/// Stock non-S `usb_get_descriptor()` does not clamp `HID_DT_REPORT` `wLength`, so usbdevfs
/// callers must request this exact length instead of 256/4096 bytes.
pub fn parse_hid_report_desc_len_from_config(cfg_desc: &[u8], target_interface: u8) -> Option<u16> {
    let mut pos = 0usize;
    let total = cfg_desc.len();
    let mut cur_iface: Option<u8> = None;

    while pos + 2 <= total {
        let b_len = usize::from(cfg_desc[pos]);
        let b_type = cfg_desc[pos + 1];
        if b_len < 2 || pos + b_len > total {
            break;
        }
        if b_type == 0x04 && b_len >= 9 {
            cur_iface = Some(cfg_desc[pos + 2]);
        } else if b_type == 0x21 && cur_iface == Some(target_interface) && b_len >= 9 {
            let num_desc = usize::from(cfg_desc[pos + 5]);
            for idx in 0..num_desc {
                let ofs = pos + 6 + idx * 3;
                if ofs + 3 > pos + b_len {
                    break;
                }
                if cfg_desc[ofs] == 0x22 {
                    let rdesc_len = u16::from_le_bytes([cfg_desc[ofs + 1], cfg_desc[ofs + 2]]);
                    if rdesc_len > 0 && usize::from(rdesc_len) <= HID_MAX_DESCRIPTOR_SIZE {
                        return Some(rdesc_len);
                    }
                }
            }
        }
        pos += b_len;
    }

    None
}

/// Parse a HID report descriptor and classify safe feature-report framing.
///
/// Enforces S-series Report ID framing:
/// - `hid_report_vs` (numbered Feature Report ID 1 of 8 bytes) -> `Framing::NumberedReport1`.
/// - `hid_report_alt` (unnumbered Feature Report of 8 bytes) -> `Framing::UnnumberedReport0`
///   ONLY on non-S PIDs; returns `UnsupportedFullSpeedS` on any S-series PID because
///   `wValue = 0x0300` falls through to `flash_write()` in S-series `hid_feature_out()`.
pub fn classify_report_descriptor(
    desc: &[u8],
    vid: u16,
    pid: u16,
) -> Result<DescriptorInfo, ProtoError> {
    if desc.is_empty() {
        return Err(ProtoError::UnexpectedReportDescriptor { len: 0 });
    }

    let mut usage_page: u32 = 0;
    let mut report_id: Option<u8> = None;
    let mut report_size: u32 = 0;
    let mut report_count: u32 = 0;
    const HID_GLOBAL_STACK_MAX: usize = 16;
    let mut stack: Vec<(u32, Option<u8>, u32, u32)> = Vec::new();
    let mut feature_reports: Vec<(Option<u8>, u32, u32)> = Vec::new();

    let mut i = 0;
    while i < desc.len() {
        let prefix = desc[i];
        i += 1;
        if prefix == 0xFE {
            // Long item: [0xFE, data_size, long_item_tag, data...]
            if i + 1 >= desc.len() {
                return Err(ProtoError::UnexpectedReportDescriptor { len: desc.len() });
            }
            let data_size = usize::from(desc[i]);
            i = i.saturating_add(2 + data_size);
            continue;
        }
        let size_code = prefix & 0x03;
        let data_len = match size_code {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        if i + data_len > desc.len() {
            return Err(ProtoError::UnexpectedReportDescriptor { len: desc.len() });
        }
        let val = match data_len {
            0 => 0u32,
            1 => u32::from(desc[i]),
            2 => u32::from(u16::from_le_bytes([desc[i], desc[i + 1]])),
            4 => u32::from_le_bytes([desc[i], desc[i + 1], desc[i + 2], desc[i + 3]]),
            _ => 0,
        };
        i += data_len;

        let item_type = (prefix >> 2) & 0x03;
        let item_tag = (prefix >> 4) & 0x0F;

        match (item_type, item_tag) {
            // Global items
            (1, 0x00) => usage_page = val,
            (1, 0x07) => report_size = val,
            (1, 0x08) => {
                let id = u8::try_from(val)
                    .map_err(|_| ProtoError::UnexpectedReportDescriptor { len: desc.len() })?;
                report_id = Some(id);
            }
            (1, 0x09) => report_count = val,
            (1, 0x0A) => {
                if stack.len() >= HID_GLOBAL_STACK_MAX {
                    return Err(ProtoError::UnexpectedReportDescriptor { len: desc.len() });
                }
                stack.push((usage_page, report_id, report_size, report_count));
            }
            (1, 0x0B) => {
                let Some((up, rid, rsize, rcount)) = stack.pop() else {
                    return Err(ProtoError::UnexpectedReportDescriptor { len: desc.len() });
                };
                usage_page = up;
                report_id = rid;
                report_size = rsize;
                report_count = rcount;
            }
            // Main item: Feature (0xB0..0xB3)
            (0, 0x0B) => {
                let total_bits = report_size.saturating_mul(report_count);
                if total_bits % 8 == 0 {
                    feature_reports.push((report_id, total_bits / 8, usage_page));
                }
            }
            _ => {}
        }
    }

    let has_id1_8 = feature_reports
        .iter()
        .any(|&(rid, bytes, _)| rid == Some(1) && bytes == 8);
    let report3_bytes = feature_reports
        .iter()
        .filter(|(rid, _, _)| *rid == Some(BULK_REPORT_ID))
        .fold(0u32, |acc, (_, bytes, _)| acc.saturating_add(*bytes));
    let report3_payload_len = supported_report3_payload_len(report3_bytes);
    let has_vendor_id2 = feature_reports
        .iter()
        .any(|&(rid, _, up)| rid == Some(2) && up >= 0xFF00);
    let has_vendor_id1_padded = feature_reports
        .iter()
        .any(|&(rid, bytes, up)| rid == Some(1) && matches!(bytes, 4095 | 4096) && up >= 0xFF00)
        && has_vendor_id2
        && feature_reports
            .iter()
            .any(|&(rid, _, up)| rid == Some(BULK_REPORT_ID) && up >= 0xFF00)
        && report3_payload_len.is_some();
    if has_id1_8 || has_vendor_id1_padded {
        return Ok(DescriptorInfo {
            len: desc.len(),
            framing: Framing::NumberedReport1,
            has_bulk_report3: report3_payload_len.is_some(),
            report3_payload_len,
        });
    }

    let is_single_unnumbered_8 =
        feature_reports.len() == 1 && feature_reports[0].0.is_none() && feature_reports[0].1 == 8;
    if is_single_unnumbered_8 {
        if is_s_series_pid(vid, pid) {
            return Err(ProtoError::UnsupportedFullSpeedS { vid, pid });
        }
        return Ok(DescriptorInfo {
            len: desc.len(),
            framing: Framing::UnnumberedReport0,
            has_bulk_report3: false,
            report3_payload_len: None,
        });
    }

    Err(ProtoError::UnexpectedReportDescriptor { len: desc.len() })
}

/// Sealed set of read-only vendor commands.
///
/// Write, erase, reset, SDRAM-write, and side-effecting opcodes are absent by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyCmd {
    /// `0xB5`: Read 4 bytes (or 1 byte in double-read windows) from XDATA (`addr >= 0x0100`)
    /// or IDATA (`addr < 0x0100`).
    ReadData { addr: u16 },
    /// `0xC5`: Read one whitelisted 8051 SFR.
    ReadSfr { sfr: u8 },
    /// `0xF4`: Query SPI NOR flash capacity via JEDEC `0x9F`.
    FlashSize,
    /// `0xF5`: Read 8 bytes directly from SPI flash at 24-bit `offset`.
    ReadFlash8 { offset: u32 },
    /// `0xF7` sub `0x01`: Fill firmware 4 KiB staging buffer from SPI flash.
    FlashBurstFill { offset: u32, len: u16 },
    /// `0xF7` sub `0x00`: Drain 8 bytes from firmware staging buffer at `offset <= 4088`.
    FlashBurstDrain { offset: u16 },
    /// `0xFD`: Query `erase_pending` status and reset `hid_spi_todo = 0`.
    ErasePendingGet,
    /// `0xE7` (`mem_sel = 0x00`): Arm Report 3 bulk flash read. Must be followed directly
    /// by `GET_REPORT(3)` (never `GET_REPORT(1)`).
    BulkFlashArm { offset: u32, len: u16 },
}

pub const fn is_allowed_readonly_opcode(op: u8) -> bool {
    Opcode::from_u8(op).is_some()
}

/// True iff `report` is strictly read-only (excludes volatile RAM `0xA0` `SET_KEY`/`RESET_RAM`).
pub const fn is_strictly_readonly_report(report: &[u8; FEATURE_REPORT_LEN]) -> bool {
    let op = report[1];
    if !is_allowed_readonly_opcode(op) {
        return false;
    }
    if op == OP_OPEN_CFG {
        return match report[2] {
            OPEN_CFG_SUB_GET_INFO
            | OPEN_CFG_SUB_GET_LIVE
            | OPEN_CFG_SUB_GET_DEFAULT
            | OPEN_CFG_SUB_GET_INFO2
            | OPEN_CFG_SUB_MIXER_GET => true,
            OPEN_CFG_SUB_TESTGEN | OPEN_CFG_SUB_OSD_CMD | OPEN_CFG_SUB_NVS_CMD
            | OPEN_CFG_SUB_TX_CTRL => report[3] == 0x00,
            _ => false,
        };
    }
    true
}

/// Validate a 9-byte feature report against safety invariants (S-series Report 0 guard,
/// opcode whitelist, `0xE7` flash-only guard, and `0xA0` subcommand/bounds guard).
pub fn validate_readonly_report(
    report: &[u8; FEATURE_REPORT_LEN],
    vid: u16,
    pid: u16,
    expected_framing: Framing,
) -> Result<(), ProtoError> {
    if is_s_series_pid(vid, pid) && report[0] == 0x00 {
        return Err(ProtoError::ForbiddenReport0OnS { vid, pid });
    }
    if report[0] != expected_framing.report_id() {
        return Err(ProtoError::ReportIdMismatch {
            expected: expected_framing.report_id(),
            actual: report[0],
        });
    }
    let op = report[1];
    if !is_allowed_readonly_opcode(op) {
        return Err(ProtoError::ForbiddenOpcode(op));
    }
    if op == OP_OPEN_CFG {
        let sub = report[2];
        match sub {
            OPEN_CFG_SUB_GET_INFO | OPEN_CFG_SUB_RESET_RAM | OPEN_CFG_SUB_GET_INFO2 => {}
            OPEN_CFG_SUB_GET_LIVE | OPEN_CFG_SUB_GET_DEFAULT => {
                if usize::from(report[3]) >= MSCF_BODY_LEN {
                    return Err(ProtoError::InvalidOpenCfgOffset(report[3]));
                }
            }
            OPEN_CFG_SUB_SET_KEY => {
                if CfgKey::from_id(report[3]).is_none() {
                    return Err(ProtoError::InvalidOpenCfgKey(report[3]));
                }
            }
            OPEN_CFG_SUB_EDID_CMD => {
                if EdidRuntimeAction::from_raw(report[3]).is_none() {
                    return Err(ProtoError::InvalidEdidAction(report[3]));
                }
            }
            OPEN_CFG_SUB_MIXER_GET => {
                if report[3] > 1 {
                    return Err(ProtoError::InvalidOpenCfgOffset(report[3]));
                }
            }
            OPEN_CFG_SUB_MIXER_SET => {
                let param = MixerParam::from_id(report[3])
                    .ok_or(ProtoError::InvalidOpenCfgKey(report[3]))?;
                param.validate_value(report[4])?;
            }
            OPEN_CFG_SUB_TESTGEN => {
                let act = report[3];
                if act > 1 {
                    return Err(ProtoError::InvalidTestgenAction(act));
                }
                if act == 1 && TestgenMode::from_raw(report[4]).is_none() {
                    return Err(ProtoError::InvalidTestgenMode(report[4]));
                }
            }
            OPEN_CFG_SUB_OSD_CMD => {
                let act = report[3];
                let Some(parsed_act) = OsdLiveAction::from_raw(act) else {
                    return Err(ProtoError::InvalidOsdLiveAction(act));
                };
                if parsed_act == OsdLiveAction::Begin {
                    let len = u16::from_be_bytes([report[4], report[5]]);
                    if len == 0 || usize::from(len) > OSD_LOGO_RAW_LEN {
                        return Err(ProtoError::InvalidOsdLiveLen(len));
                    }
                }
            }
            OPEN_CFG_SUB_NVS_CMD => {
                if NvsAction::from_raw(report[3]).is_none() {
                    return Err(ProtoError::InvalidOpenCfgValue {
                        key: "nvs_action",
                        value: report[3],
                        expected: "0 (status), 1 (save), or 2 (reset)",
                    });
                }
            }
            OPEN_CFG_SUB_TX_CTRL => match report[3] {
                TX_ACT_GET => {
                    if report[4] > 1 {
                        return Err(ProtoError::InvalidOpenCfgOffset(report[4]));
                    }
                }
                TX_ACT_SET_PARAM => {
                    let param = TxParam::from_id(report[4])
                        .ok_or(ProtoError::InvalidOpenCfgKey(report[4]))?;
                    param.validate_value(report[5])?;
                }
                TX_ACT_SET_BLANK => {
                    if (report[4] & 0xC0) != 0 {
                        return Err(ProtoError::InvalidOpenCfgValue {
                            key: "tx_blank_flags",
                            value: report[4],
                            expected: "bits [7:6] must be 0",
                        });
                    }
                }
                other => {
                    return Err(ProtoError::InvalidOpenCfgValue {
                        key: "tx_ctrl_action",
                        value: other,
                        expected: "0 (get), 1 (set_param), or 2 (set_blank)",
                    });
                }
            },
            other => return Err(ProtoError::ForbiddenOpenCfgSub(other)),
        }
    }
    if op == OP_BULK_FLASH_ARM {
        if report[8] != 0x00 {
            return Err(ProtoError::ForbiddenBulkMemSel(report[8]));
        }
        let len = u16::from_be_bytes([report[6], report[7]]);
        if len == 0 || usize::from(len) > BULK_CHUNK_MAX {
            return Err(ProtoError::InvalidBulkLength(len));
        }
    }
    Ok(())
}

/// Validate a 9-byte feature report for `Transport::xfer8` (SET_REPORT + GET_REPORT(1/0)).
///
/// Explicitly blocks `0xE7` (`OP_BULK_FLASH_ARM`) because calling `GET_REPORT(1)` while
/// `hid_spi_todo > 0` runs unbounded `spi_read(..., &cmd_buf[1])` and overflows 8051 XDATA.
pub fn validate_xfer8_report(
    report: &[u8; FEATURE_REPORT_LEN],
    vid: u16,
    pid: u16,
    expected_framing: Framing,
) -> Result<(), ProtoError> {
    validate_readonly_report(report, vid, pid, expected_framing)?;
    if report[1] == OP_BULK_FLASH_ARM {
        return Err(ProtoError::BulkArmDisallowedInXfer8);
    }
    Ok(())
}

/// Validate a 9-byte `0xE7` arm report for `Transport::bulk_read_flash_chunk`, returning the
/// verified chunk length (`1..=4095`).
pub fn validate_bulk_arm_report(
    report: &[u8; FEATURE_REPORT_LEN],
    vid: u16,
    pid: u16,
    expected_framing: Framing,
) -> Result<u16, ProtoError> {
    validate_readonly_report(report, vid, pid, expected_framing)?;
    if report[1] != OP_BULK_FLASH_ARM {
        return Err(ProtoError::ForbiddenOpcode(report[1]));
    }
    Ok(u16::from_be_bytes([report[6], report[7]]))
}

pub fn encode_feature_report(
    cmd: ReadOnlyCmd,
    framing: Framing,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    let mut out = [0u8; FEATURE_REPORT_LEN];
    out[0] = framing.report_id();

    match cmd {
        ReadOnlyCmd::ReadData { addr } => {
            out[1] = OP_READ_DATA;
            out[2] = (addr >> 8) as u8;
            out[3] = addr as u8;
        }
        ReadOnlyCmd::ReadSfr { sfr } => {
            out[1] = OP_READ_SFR;
            out[2] = sfr;
        }
        ReadOnlyCmd::FlashSize => {
            out[1] = OP_FLASH_SIZE;
        }
        ReadOnlyCmd::ReadFlash8 { offset } => {
            if offset > 0x00FF_FFFF {
                return Err(ProtoError::FlashOffsetOutOfRange(offset));
            }
            out[1] = OP_READ_FLASH_8;
            out[2] = (offset >> 16) as u8;
            out[3] = (offset >> 8) as u8;
            out[4] = offset as u8;
        }
        ReadOnlyCmd::FlashBurstFill { offset, len } => {
            if offset > 0x00FF_FFFF {
                return Err(ProtoError::FlashOffsetOutOfRange(offset));
            }
            if len == 0 || len > FLASH_BURST_MAX {
                return Err(ProtoError::InvalidBurstLength(len));
            }
            out[1] = OP_READ_FLASH_BURST;
            out[2] = 0x01;
            out[3] = (offset >> 16) as u8;
            out[4] = (offset >> 8) as u8;
            out[5] = offset as u8;
            out[6] = (len >> 8) as u8;
            out[7] = len as u8;
        }
        ReadOnlyCmd::FlashBurstDrain { offset } => {
            if offset > FLASH_BURST_MAX - 8 {
                return Err(ProtoError::InvalidBurstDrainOffset(offset));
            }
            out[1] = OP_READ_FLASH_BURST;
            out[2] = 0x00;
            out[6] = (offset >> 8) as u8;
            out[7] = offset as u8;
        }
        ReadOnlyCmd::ErasePendingGet => {
            out[1] = OP_ERASE_PENDING_GET;
        }
        ReadOnlyCmd::BulkFlashArm { offset, len } => {
            if len == 0 || usize::from(len) > BULK_CHUNK_MAX {
                return Err(ProtoError::InvalidBulkLength(len));
            }
            out[1] = OP_BULK_FLASH_ARM;
            out[2] = (offset >> 24) as u8;
            out[3] = (offset >> 16) as u8;
            out[4] = (offset >> 8) as u8;
            out[5] = offset as u8;
            out[6] = (len >> 8) as u8;
            out[7] = len as u8;
            out[8] = 0x00; // flash only, never SDRAM
        }
    }

    Ok(out)
}

/// Type-isolated flash and setup vendor commands.
///
/// Kept strictly separate from `ReadOnlyCmd`: `validate_readonly_report` and
/// `validate_xfer8_report` never accept these opcodes, and chip-erase opcodes
/// (`0xFE`, `0xFF`) are permanently absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashCmd {
    /// `0xB6`: Write one byte to XDATA (`addr >= 0x0100`; IDATA `< 0x0100` forbidden).
    WriteData { addr: u16, value: u8 },
    /// `0xB6 DD FF 5A`: Trigger soft USB disconnect and re-enumeration.
    SoftReenum,
    /// `0xC6`: Write one whitelisted 8051 SFR (23 V2 / 26 V3; never `0xFD` or `0xFF`).
    WriteSfr { sfr: u8, value: u8 },
    /// `0xFC`: Switch between HID-only mode (`true`) and normal mode (`false`).
    HidOnlySet { enabled: bool },
    /// `0xFC 0x5A 0xA5 0x3C`: recovery-only atomic Mask ROM cold reset (V2/V3).
    ColdReset,
    /// `0xFB`: Erase one 4 KiB SPI NOR sector containing 24-bit `offset`.
    EraseSector4k { offset: u32 },
    /// `0x34`: Program 4 bytes to SPI NOR flash at 24-bit `offset`.
    WriteFlash4 { offset: u32, data: [u8; 4] },
    /// `0xF6`: Program 1 byte to SPI NOR flash at 24-bit `offset`.
    WriteFlash1 { offset: u32, value: u8 },
    /// `0xE7` (`mem_sel = 0x00`): Arm Report 3 bulk SPI NOR write (`1..=4095` bytes).
    BulkFlashArm { offset: u32, len: u16 },
}

pub fn encode_flash_report(
    cmd: FlashCmd,
    framing: Framing,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    let mut out = [0u8; FEATURE_REPORT_LEN];
    out[0] = framing.report_id();

    match cmd {
        FlashCmd::WriteData { addr, value } => {
            if addr < 0x0100 {
                return Err(ProtoError::ForbiddenWriteIdata(addr));
            }
            out[1] = OP_WRITE_DATA;
            out[2] = (addr >> 8) as u8;
            out[3] = addr as u8;
            out[4] = value;
        }
        FlashCmd::SoftReenum => {
            out[1] = OP_WRITE_DATA;
            out[2] = 0xDD;
            out[3] = 0xFF;
            out[4] = 0x5A;
        }
        FlashCmd::WriteSfr { sfr, value } => {
            if !is_sfr_writable(ChipFamily::V3, sfr) {
                return Err(ProtoError::UnwritableSfr {
                    family: ChipFamily::V3,
                    sfr,
                });
            }
            out[1] = OP_WRITE_SFR;
            out[2] = sfr;
            out[3] = value;
        }
        FlashCmd::HidOnlySet { enabled } => {
            out[1] = OP_HID_ONLY_SET;
            out[2] = u8::from(enabled);
        }
        FlashCmd::ColdReset => {
            if framing != Framing::NumberedReport1 {
                return Err(ProtoError::ForbiddenColdReset);
            }
            out[1..9].copy_from_slice(&COLD_RESET_PAYLOAD);
        }
        FlashCmd::EraseSector4k { offset } => {
            if offset > 0x00FF_FFFF {
                return Err(ProtoError::FlashOffsetOutOfRange(offset));
            }
            out[1] = OP_ERASE_SECTOR;
            out[2] = (offset >> 16) as u8;
            out[3] = (offset >> 8) as u8;
            out[4] = offset as u8;
        }
        FlashCmd::WriteFlash4 { offset, data } => {
            if offset > 0x00FF_FFFF {
                return Err(ProtoError::FlashOffsetOutOfRange(offset));
            }
            out[1] = OP_WRITE_FLASH_4;
            out[2] = (offset >> 16) as u8;
            out[3] = (offset >> 8) as u8;
            out[4] = offset as u8;
            out[5..9].copy_from_slice(&data);
        }
        FlashCmd::WriteFlash1 { offset, value } => {
            if offset > 0x00FF_FFFF {
                return Err(ProtoError::FlashOffsetOutOfRange(offset));
            }
            out[1] = OP_WRITE_FLASH_1;
            out[2] = (offset >> 16) as u8;
            out[3] = (offset >> 8) as u8;
            out[4] = offset as u8;
            out[5] = value;
        }
        FlashCmd::BulkFlashArm { offset, len } => {
            if offset > 0x00FF_FFFF {
                return Err(ProtoError::FlashOffsetOutOfRange(offset));
            }
            if len == 0 || usize::from(len) > BULK_CHUNK_MAX {
                return Err(ProtoError::InvalidBulkLength(len));
            }
            out[1] = OP_BULK_FLASH_ARM;
            out[2] = (offset >> 24) as u8;
            out[3] = (offset >> 16) as u8;
            out[4] = (offset >> 8) as u8;
            out[5] = offset as u8;
            out[6] = (len >> 8) as u8;
            out[7] = len as u8;
            out[8] = 0x00; // flash only, never SDRAM
        }
    }

    Ok(out)
}

/// Validate a 9-byte flash/setup feature report before sending to hardware.
///
/// Enforces:
/// - Report ID 0 refusal on S-series and `345f:0001`.
/// - Report ID matches `expected_framing`.
/// - Permanent ban on chip-erase opcodes (`0xFE`, `0xFF`).
/// - Strict flash/setup opcode whitelist (`0x34`, `0xB6`, `0xC6`, `0xE7`, `0xF6`, `0xFB`, `0xFC`).
/// - `0xB6` rejects IDATA (`aH == 0x00`).
/// - `0xC6` enforces writable SFR whitelist (never `0xFD` or `0xFF`).
/// - `0xE7` enforces `mem_sel == 0x00` and `len in 1..=4095`.
pub fn validate_flash_report(
    report: &[u8; FEATURE_REPORT_LEN],
    vid: u16,
    pid: u16,
    expected_framing: Framing,
    family: Option<ChipFamily>,
) -> Result<(), ProtoError> {
    if is_s_series_pid(vid, pid) && report[0] == 0x00 {
        return Err(ProtoError::ForbiddenReport0OnS { vid, pid });
    }
    if report[0] != expected_framing.report_id() {
        return Err(ProtoError::ReportIdMismatch {
            expected: expected_framing.report_id(),
            actual: report[0],
        });
    }
    let op = report[1];
    if matches!(op, OP_ERASE_CHIP | OP_ERASE_DEFER) {
        return Err(ProtoError::ForbiddenChipErase(op));
    }
    match op {
        OP_WRITE_DATA => {
            if report[2] == 0x00 {
                let addr = u16::from_be_bytes([report[2], report[3]]);
                return Err(ProtoError::ForbiddenWriteIdata(addr));
            }
        }
        OP_WRITE_SFR => {
            let sfr = report[2];
            let check_family = family.unwrap_or(ChipFamily::V3);
            if !is_sfr_writable(check_family, sfr) {
                return Err(ProtoError::UnwritableSfr {
                    family: check_family,
                    sfr,
                });
            }
        }
        OP_BULK_FLASH_ARM => {
            if report[8] != 0x00 {
                return Err(ProtoError::ForbiddenBulkMemSel(report[8]));
            }
            let len = u16::from_be_bytes([report[6], report[7]]);
            if len == 0 || usize::from(len) > BULK_CHUNK_MAX {
                return Err(ProtoError::InvalidBulkLength(len));
            }
        }
        OP_HID_ONLY_SET => {
            if report[1..5] == COLD_RESET_MAGIC
                && (report[0] != Framing::NumberedReport1.report_id()
                    || matches!(family, Some(ChipFamily::V1)))
            {
                return Err(ProtoError::ForbiddenColdReset);
            }
        }
        OP_ERASE_SECTOR | OP_WRITE_FLASH_4 | OP_WRITE_FLASH_1 => {}
        other => return Err(ProtoError::ForbiddenFlashOpcode(other)),
    }
    Ok(())
}

pub const fn reply_payload(report: &[u8; FEATURE_REPORT_LEN]) -> [u8; PAYLOAD_LEN] {
    [
        report[1], report[2], report[3], report[4], report[5], report[6], report[7], report[8],
    ]
}

/// Decode `0xB5` (`READ_DATA`) reply payload `[B5, aH, aL, d0, d1, d2, d3, ?]`.
pub fn decode_read_data(addr: u16, payload: &[u8; PAYLOAD_LEN]) -> Result<[u8; 4], ProtoError> {
    let ah = (addr >> 8) as u8;
    let al = addr as u8;
    if payload[0] != OP_READ_DATA || payload[1] != ah || payload[2] != al {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X} {:02X}", OP_READ_DATA, ah, al),
            actual: format!("{:02X} {:02X} {:02X}", payload[0], payload[1], payload[2]),
        });
    }
    Ok([payload[3], payload[4], payload[5], payload[6]])
}

/// Decode `0xC5` (`READ_SFR`) reply payload `[C5, sfr, val, ...]`.
pub fn decode_read_sfr(sfr: u8, payload: &[u8; PAYLOAD_LEN]) -> Result<u8, ProtoError> {
    if payload[0] != OP_READ_SFR || payload[1] != sfr {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X}", OP_READ_SFR, sfr),
            actual: format!("{:02X} {:02X}", payload[0], payload[1]),
        });
    }
    Ok(payload[2])
}

/// Decode `0xF4` (`FLASH_SIZE`) reply, accounting for the V2 vs V3 1-byte shift:
/// - V2 (`ms2130`/`ms2131`): echo at `payload[1] == 0xF4`, BE32 size at `payload[2..6]`.
/// - V3 (`ms2130s`/`ms2131s`): echo at `payload[0] == 0xF4`, BE32 size at `payload[1..5]`.
pub fn decode_flash_size(
    family: ChipFamily,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<u32, ProtoError> {
    match family {
        ChipFamily::V2 => {
            if payload[1] != OP_FLASH_SIZE {
                return Err(ProtoError::ReplyEchoMismatch {
                    expected: format!("p[1]={:02X}", OP_FLASH_SIZE),
                    actual: format!("p[1]={:02X}", payload[1]),
                });
            }
            Ok(u32::from_be_bytes([
                payload[2], payload[3], payload[4], payload[5],
            ]))
        }
        ChipFamily::V3 => {
            if payload[0] != OP_FLASH_SIZE {
                return Err(ProtoError::ReplyEchoMismatch {
                    expected: format!("p[0]={:02X}", OP_FLASH_SIZE),
                    actual: format!("p[0]={:02X}", payload[0]),
                });
            }
            Ok(u32::from_be_bytes([
                payload[1], payload[2], payload[3], payload[4],
            ]))
        }
        ChipFamily::V1 => Err(ProtoError::UnsupportedFlashSizeFamily(family)),
    }
}

/// Decode `0xF4` (`FLASH_SIZE`) reply across normal V2/V3 and unshifted Report 1 firmware.
///
/// On stock non-S `345f:0001` (`unshifted_report1 == true`), `payload[0]` was reconstructed
/// from the request opcode and `payload[1] == 0xF4` precedes the BE32 size at `payload[2..6]`.
/// On standard replies, prefers the family's canonical slot and falls back to the alternate slot
/// so open and stock V2/V3 variants decode reliably.
pub fn decode_flash_size_compat(
    family: ChipFamily,
    unshifted_report1: bool,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<u32, ProtoError> {
    if family == ChipFamily::V1 {
        return Err(ProtoError::UnsupportedFlashSizeFamily(family));
    }
    if unshifted_report1 {
        if payload[1] == OP_FLASH_SIZE {
            return Ok(u32::from_be_bytes([
                payload[2], payload[3], payload[4], payload[5],
            ]));
        }
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("p[1]={:02X}", OP_FLASH_SIZE),
            actual: format!("p[1]={:02X}", payload[1]),
        });
    }
    match family {
        ChipFamily::V3 => {
            if payload[0] == OP_FLASH_SIZE {
                Ok(u32::from_be_bytes([
                    payload[1], payload[2], payload[3], payload[4],
                ]))
            } else if payload[1] == OP_FLASH_SIZE {
                Ok(u32::from_be_bytes([
                    payload[2], payload[3], payload[4], payload[5],
                ]))
            } else {
                Err(ProtoError::ReplyEchoMismatch {
                    expected: format!("p[0]={:02X}", OP_FLASH_SIZE),
                    actual: format!("p[0]={:02X}, p[1]={:02X}", payload[0], payload[1]),
                })
            }
        }
        ChipFamily::V2 => {
            if payload[1] == OP_FLASH_SIZE {
                Ok(u32::from_be_bytes([
                    payload[2], payload[3], payload[4], payload[5],
                ]))
            } else if payload[0] == OP_FLASH_SIZE {
                Ok(u32::from_be_bytes([
                    payload[1], payload[2], payload[3], payload[4],
                ]))
            } else {
                Err(ProtoError::ReplyEchoMismatch {
                    expected: format!("p[1]={:02X}", OP_FLASH_SIZE),
                    actual: format!("p[0]={:02X}, p[1]={:02X}", payload[0], payload[1]),
                })
            }
        }
        ChipFamily::V1 => unreachable!(),
    }
}

/// Decode `0xFD` (`ERASE_PENDING_GET`) reply payload `[FD, FD, pending, ...]`.
pub fn decode_erase_pending(payload: &[u8; PAYLOAD_LEN]) -> Result<bool, ProtoError> {
    if payload[1] != OP_ERASE_PENDING_GET {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("p[1]={:02X}", OP_ERASE_PENDING_GET),
            actual: format!("p[1]={:02X}", payload[1]),
        });
    }
    Ok(payload[2] != 0)
}

pub const fn cfg_get_info_req(framing: Framing) -> [u8; FEATURE_REPORT_LEN] {
    [
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_GET_INFO,
        0,
        0,
        0,
        0,
        0,
        0,
    ]
}

pub fn cfg_get_live_req(framing: Framing, ofs: u8) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    if usize::from(ofs) >= MSCF_BODY_LEN {
        return Err(ProtoError::InvalidOpenCfgOffset(ofs));
    }
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_GET_LIVE,
        ofs,
        0,
        0,
        0,
        0,
        0,
    ])
}

pub fn cfg_get_default_req(
    framing: Framing,
    ofs: u8,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    if usize::from(ofs) >= MSCF_BODY_LEN {
        return Err(ProtoError::InvalidOpenCfgOffset(ofs));
    }
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_GET_DEFAULT,
        ofs,
        0,
        0,
        0,
        0,
        0,
    ])
}

pub fn cfg_set_key_req(
    framing: Framing,
    key_id: u8,
    val: u8,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    let _ = validate_cfg_key_value(key_id, val)?;
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_SET_KEY,
        key_id,
        val,
        0,
        0,
        0,
        0,
    ])
}

pub const fn cfg_reset_ram_req(framing: Framing) -> [u8; FEATURE_REPORT_LEN] {
    [
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_RESET_RAM,
        0,
        0,
        0,
        0,
        0,
        0,
    ]
}

pub const fn cfg_edid_cmd_req(
    framing: Framing,
    action: EdidRuntimeAction,
    hold_ticks: u8,
) -> [u8; FEATURE_REPORT_LEN] {
    [
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_EDID_CMD,
        action.to_raw(),
        hold_ticks,
        0,
        0,
        0,
        0,
    ]
}

pub const fn cfg_get_info2_req(framing: Framing) -> [u8; FEATURE_REPORT_LEN] {
    [
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_GET_INFO2,
        0,
        0,
        0,
        0,
        0,
        0,
    ]
}

pub fn cfg_mixer_get_req(
    framing: Framing,
    page: u8,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    if page > 1 {
        return Err(ProtoError::InvalidOpenCfgOffset(page));
    }
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_MIXER_GET,
        page,
        0,
        0,
        0,
        0,
        0,
    ])
}

pub fn cfg_mixer_set_req(
    framing: Framing,
    param: MixerParam,
    val: u8,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    param.validate_value(val)?;
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        OPEN_CFG_SUB_MIXER_SET,
        param.id(),
        val,
        0,
        0,
        0,
        0,
    ])
}

pub const fn cfg_testgen_get_req(framing: Framing) -> [u8; FEATURE_REPORT_LEN] {
    [
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_TESTGEN,
        0,
        0,
        0,
        0,
        0,
        0,
    ]
}

pub const fn cfg_testgen_set_req(
    framing: Framing,
    mode: TestgenMode,
    force: bool,
) -> [u8; FEATURE_REPORT_LEN] {
    let flags = if force && !matches!(mode, TestgenMode::Off) {
        TESTGEN_FLAG_FORCE
    } else {
        0
    };
    [
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_TESTGEN,
        1,
        mode.to_raw(),
        flags,
        0,
        0,
        0,
    ]
}

pub fn cfg_osd_cmd_req(
    framing: Framing,
    action: OsdLiveAction,
    arg_be16: u16,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    if action == OsdLiveAction::Begin && (arg_be16 == 0 || usize::from(arg_be16) > OSD_LOGO_RAW_LEN)
    {
        return Err(ProtoError::InvalidOsdLiveLen(arg_be16));
    }
    let (p3, p4) = match action {
        OsdLiveAction::Begin => ((arg_be16 >> 8) as u8, arg_be16 as u8),
        OsdLiveAction::Commit => ((arg_be16 as u8) & TESTGEN_FLAG_FORCE, 0),
        OsdLiveAction::Status | OsdLiveAction::Clear => (0, 0),
    };
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_OSD_CMD,
        action.to_raw(),
        p3,
        p4,
        0,
        0,
        0,
    ])
}

pub const fn cfg_nvs_cmd_req(framing: Framing, action: NvsAction) -> [u8; FEATURE_REPORT_LEN] {
    [
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_NVS_CMD,
        action.to_raw(),
        0,
        0,
        0,
        0,
        0,
    ]
}

pub fn cfg_tx_get_req(framing: Framing, page: u8) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    if page > 1 {
        return Err(ProtoError::InvalidOpenCfgOffset(page));
    }
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_TX_CTRL,
        TX_ACT_GET,
        page,
        0,
        0,
        0,
        0,
    ])
}

pub fn cfg_tx_set_param_req(
    framing: Framing,
    param: TxParam,
    val: u8,
) -> Result<[u8; FEATURE_REPORT_LEN], ProtoError> {
    param.validate_value(val)?;
    Ok([
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_TX_CTRL,
        TX_ACT_SET_PARAM,
        param.id(),
        val,
        0,
        0,
        0,
    ])
}

pub const fn cfg_tx_set_blank_req(
    framing: Framing,
    req: &TxBlankRequest,
) -> [u8; FEATURE_REPORT_LEN] {
    let rgb = match req.rgb {
        Some(c) => c,
        None => [0, 0, 0],
    };
    [
        framing.report_id(),
        OP_OPEN_CFG,
        CFG_SUB_TX_CTRL,
        TX_ACT_SET_BLANK,
        req.to_flags(),
        rgb[0],
        rgb[1],
        rgb[2],
        0,
    ]
}

pub const fn cold_reset_report() -> [u8; FEATURE_REPORT_LEN] {
    [
        Framing::NumberedReport1.report_id(),
        COLD_RESET_PAYLOAD[0],
        COLD_RESET_PAYLOAD[1],
        COLD_RESET_PAYLOAD[2],
        COLD_RESET_PAYLOAD[3],
        COLD_RESET_PAYLOAD[4],
        COLD_RESET_PAYLOAD[5],
        COLD_RESET_PAYLOAD[6],
        COLD_RESET_PAYLOAD[7],
    ]
}

/// Guarded encoder for a single `0xB6` write strictly within `XRAM_EDID_STAGE` (`0x2100..=0x21FF`).
///
/// Never accepted by `validate_readonly_report` / `xfer8`; callers must transmit via
/// `Transport::send_flash_cmd` only after verifying open firmware via `probe_open_cfg()`.
pub const fn encode_edid_stage_write_report(
    framing: Framing,
    offset: u8,
    value: u8,
) -> [u8; FEATURE_REPORT_LEN] {
    let addr = XRAM_EDID_STAGE + offset as u16;
    [
        framing.report_id(),
        OP_WRITE_DATA,
        (addr >> 8) as u8,
        addr as u8,
        value,
        0,
        0,
        0,
        0,
    ]
}

/// Decode `0xA0 0x00` (`GET_INFO`) reply `[0xA0, 0x80, schema_ver, target_id, cap_flags, cfg_source, fw_maj, fw_min]`.
///
/// Strictly checks `payload[0] == 0xA0 && payload[1] == 0x80` (and `schema_ver != 0`) so stock
/// firmware echoing `[0xA0, 0x00, ...]` returns `None`.
pub const fn decode_cfg_get_info(payload: &[u8; PAYLOAD_LEN]) -> Option<OpenCfgInfo> {
    if payload[0] != OP_OPEN_CFG || payload[1] != (OPEN_CFG_SUB_GET_INFO | OPEN_CFG_ACK_MASK) {
        return None;
    }
    if payload[2] == 0 {
        return None;
    }
    Some(OpenCfgInfo {
        schema_ver: payload[2],
        target_id: payload[3],
        target: MscfTarget::from_raw(payload[3]),
        caps: MscfCaps::from_bits(payload[4]),
        cfg_source_raw: payload[5],
        cfg_source: MscfSource::from_raw(payload[5]),
        fw_major: payload[6],
        fw_minor: payload[7],
    })
}

/// Decode `0xA0 0x06` (`GET_INFO2`) reply `[0xA0, 0x86, cap2_flags, fw_patch, 0, 0, 0, err]`.
///
/// Strictly requires `payload[0] == 0xA0`, `payload[1] == 0x86`, and `payload[7] == 0`
/// (`CFG_ERR_OK`), so both stock echoes (`[0xA0, 0x06, ...]`) and older open firmware
/// (`<= 0.4.x`, returning `err = CFG_ERR_BAD_KEY = 1`) decode cleanly as `None`.
pub const fn decode_cfg_get_info2(payload: &[u8; PAYLOAD_LEN]) -> Option<OpenCfgInfo2> {
    if payload[0] != OP_OPEN_CFG
        || payload[1] != (OPEN_CFG_SUB_GET_INFO2 | OPEN_CFG_ACK_MASK)
        || payload[7] != 0
    {
        return None;
    }
    Some(OpenCfgInfo2 {
        caps2: MscfCaps2::from_bits(payload[2]),
        fw_patch: payload[3],
    })
}

fn decode_cfg_chunk(
    sub: u8,
    expected_ofs: u8,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<[u8; 4], ProtoError> {
    let ack = sub | OPEN_CFG_ACK_MASK;
    if payload[0] != OP_OPEN_CFG || payload[1] != ack || payload[2] != expected_ofs {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X} {:02X}", OP_OPEN_CFG, ack, expected_ofs),
            actual: format!("{:02X} {:02X} {:02X}", payload[0], payload[1], payload[2]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    Ok([payload[3], payload[4], payload[5], payload[6]])
}

/// Decode `0xA0 0x01` (`GET_LIVE`) reply `[0xA0, 0x81, ofs, b0, b1, b2, b3, err]`.
pub fn decode_cfg_get_live(
    expected_ofs: u8,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<[u8; 4], ProtoError> {
    decode_cfg_chunk(OPEN_CFG_SUB_GET_LIVE, expected_ofs, payload)
}

/// Decode `0xA0 0x02` (`GET_DEFAULT`) reply `[0xA0, 0x82, ofs, b0, b1, b2, b3, err]`.
pub fn decode_cfg_get_default(
    expected_ofs: u8,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<[u8; 4], ProtoError> {
    decode_cfg_chunk(OPEN_CFG_SUB_GET_DEFAULT, expected_ofs, payload)
}

/// Decode `0xA0 0x03` (`SET_KEY`) reply `[0xA0, 0x83, key_id, applied_val, 0, 0, 0, err]`.
pub fn decode_cfg_set_key(
    expected_key_id: u8,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<u8, ProtoError> {
    let ack = OPEN_CFG_SUB_SET_KEY | OPEN_CFG_ACK_MASK;
    if payload[0] != OP_OPEN_CFG || payload[1] != ack || payload[2] != expected_key_id {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X} {:02X}", OP_OPEN_CFG, ack, expected_key_id),
            actual: format!("{:02X} {:02X} {:02X}", payload[0], payload[1], payload[2]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    Ok(payload[3])
}

/// Decode `0xA0 0x04` (`RESET_RAM`) reply `[0xA0, 0x84, 0, 0, 0, 0, 0, err]`.
pub fn decode_cfg_reset_ram(payload: &[u8; PAYLOAD_LEN]) -> Result<(), ProtoError> {
    let ack = OPEN_CFG_SUB_RESET_RAM | OPEN_CFG_ACK_MASK;
    if payload[0] != OP_OPEN_CFG || payload[1] != ack {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X}", OP_OPEN_CFG, ack),
            actual: format!("{:02X} {:02X}", payload[0], payload[1]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    Ok(())
}

/// Decode `0xA0 0x05` (`EDID_CMD`) reply `[0xA0, 0x85, action, hold_ticks, 0, 0, 0, err]`.
///
/// Returns the echoed `hold_ticks` on success.
pub fn decode_cfg_edid_cmd(
    expected_action: EdidRuntimeAction,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<u8, ProtoError> {
    let ack = CFG_SUB_EDID_CMD | OPEN_CFG_ACK_MASK;
    let exp_act = expected_action.to_raw();
    if payload[0] != OP_OPEN_CFG || payload[1] != ack || payload[2] != exp_act {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X} {:02X}", OP_OPEN_CFG, ack, exp_act),
            actual: format!("{:02X} {:02X} {:02X}", payload[0], payload[1], payload[2]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    Ok(payload[3])
}

/// Decode `0xA0 0x07` (`MIXER_GET`) reply `[0xA0, 0x87, page, b0, b1, b2, b3, err]`.
pub fn decode_cfg_mixer_get(
    expected_page: u8,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<[u8; 4], ProtoError> {
    decode_cfg_chunk(OPEN_CFG_SUB_MIXER_GET, expected_page, payload)
}

/// Decode `0xA0 0x08` (`MIXER_SET`) reply `[0xA0, 0x88, param_id, applied_val, 0, 0, 0, err]`.
pub fn decode_cfg_mixer_set(
    expected_param: MixerParam,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<u8, ProtoError> {
    let ack = OPEN_CFG_SUB_MIXER_SET | OPEN_CFG_ACK_MASK;
    let exp_id = expected_param.id();
    if payload[0] != OP_OPEN_CFG || payload[1] != ack || payload[2] != exp_id {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X} {:02X}", OP_OPEN_CFG, ack, exp_id),
            actual: format!("{:02X} {:02X} {:02X}", payload[0], payload[1], payload[2]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    Ok(payload[3])
}

/// Decode `0xA0 0x09` (`TESTGEN`) reply `[0xA0, 0x89, mode, flags, active, cur_fmt, 0, err]`.
pub fn decode_cfg_testgen(payload: &[u8; PAYLOAD_LEN]) -> Result<TestgenState, ProtoError> {
    let ack = CFG_SUB_TESTGEN | OPEN_CFG_ACK_MASK;
    if payload[0] != OP_OPEN_CFG || payload[1] != ack {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X}", OP_OPEN_CFG, ack),
            actual: format!("{:02X} {:02X}", payload[0], payload[1]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    let mode =
        TestgenMode::from_raw(payload[2]).ok_or(ProtoError::InvalidTestgenMode(payload[2]))?;
    Ok(TestgenState {
        mode,
        force: (payload[3] & TESTGEN_FLAG_FORCE) != 0,
        active: payload[4] != 0,
        cur_format: payload[5],
    })
}

/// Decode `0xA0 0x0A` (`OSD_CMD`) reply `[0xA0, 0x8A, state, rem_hi, rem_lo, 0, 0, err]`.
pub fn decode_cfg_osd_cmd(payload: &[u8; PAYLOAD_LEN]) -> Result<OsdLiveState, ProtoError> {
    let ack = CFG_SUB_OSD_CMD | OPEN_CFG_ACK_MASK;
    if payload[0] != OP_OPEN_CFG || payload[1] != ack {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X}", OP_OPEN_CFG, ack),
            actual: format!("{:02X} {:02X}", payload[0], payload[1]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    let st = payload[2];
    Ok(OsdLiveState {
        valid: (st & 0x01) != 0,
        rx_armed: (st & 0x02) != 0,
        force: (st & 0x04) != 0,
        stream_busy: (st & 0x08) != 0,
        sdram_ready: (st & 0x10) != 0,
        rx_remaining: u16::from_be_bytes([payload[3], payload[4]]),
    })
}

/// Decode `0xA0 0x0B` (`NVS_CMD`) reply `[0xA0, 0x8B, state, last_err, flags, active_slot, seq_lo, err]`.
pub fn decode_cfg_nvs_cmd(payload: &[u8; PAYLOAD_LEN]) -> Result<NvsStatus, ProtoError> {
    let ack = CFG_SUB_NVS_CMD | OPEN_CFG_ACK_MASK;
    if payload[0] != OP_OPEN_CFG || payload[1] != ack {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X}", OP_OPEN_CFG, ack),
            actual: format!("{:02X} {:02X}", payload[0], payload[1]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    let flags = payload[4];
    Ok(NvsStatus {
        state: NvsState::from_raw(payload[2]),
        last_err: NvsErr::from_raw(payload[3]),
        has_saved: (flags & NVS_FLAG_HAS_SAVED) != 0,
        flash_ok: (flags & NVS_FLAG_FLASH_OK) != 0,
        active_sector: u8::from((flags & NVS_FLAG_ACTIVE_SEC) != 0),
        mixer_saved: (flags & NVS_FLAG_MIXER_SAVED) != 0,
        tx_saved: (flags & NVS_FLAG_TX_SAVED) != 0,
        active_slot: payload[5],
        seq_lo: payload[6],
    })
}

/// Decode `0xA0 0x0C` (`TX_CTRL` GET) reply `[0xA0, 0x8C, page, b0, b1, b2, b3, err]`.
pub fn decode_cfg_tx_get(
    expected_page: u8,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<[u8; 4], ProtoError> {
    decode_cfg_chunk(CFG_SUB_TX_CTRL, expected_page, payload)
}

/// Decode `0xA0 0x0C` (`TX_CTRL` SET_PARAM) reply `[0xA0, 0x8C, param_id, applied_val, 0, 0, 0, err]`.
pub fn decode_cfg_tx_set_param(
    expected_param: TxParam,
    payload: &[u8; PAYLOAD_LEN],
) -> Result<u8, ProtoError> {
    let ack = CFG_SUB_TX_CTRL | OPEN_CFG_ACK_MASK;
    let exp_id = expected_param.id();
    if payload[0] != OP_OPEN_CFG || payload[1] != ack || payload[2] != exp_id {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X} {:02X}", OP_OPEN_CFG, ack, exp_id),
            actual: format!("{:02X} {:02X} {:02X}", payload[0], payload[1], payload[2]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    Ok(payload[3])
}

/// Decode `0xA0 0x0C` (`TX_CTRL` SET_BLANK) reply `[0xA0, 0x8C, 0x02, blank_st, R, G, B, err]`.
pub fn decode_cfg_tx_set_blank(payload: &[u8; PAYLOAD_LEN]) -> Result<(u8, [u8; 3]), ProtoError> {
    let ack = CFG_SUB_TX_CTRL | OPEN_CFG_ACK_MASK;
    if payload[0] != OP_OPEN_CFG || payload[1] != ack || payload[2] != TX_ACT_SET_BLANK {
        return Err(ProtoError::ReplyEchoMismatch {
            expected: format!("{:02X} {:02X} {:02X}", OP_OPEN_CFG, ack, TX_ACT_SET_BLANK),
            actual: format!("{:02X} {:02X} {:02X}", payload[0], payload[1], payload[2]),
        });
    }
    OpenCfgErr::from_code(payload[7])?;
    Ok((payload[3], [payload[4], payload[5], payload[6]]))
}

/// Number of valid data bytes returned by `0xB5` (`READ_DATA`) at XDATA `addr`.
///
/// Reflects the hardware and firmware read windows documented in `docs/hardware.md`
/// and `src/hid.c`:
/// - `addr < 0x0100`: rejected (use `read_idata`).
/// - `0xF300..=0xF4FF`: 1 byte (double-read window on all parts).
/// - `0xF800..=0xF83F` (V2) / `0xFE00..=0xFE6F` (V3): 1 byte (double-read window).
/// - `0xE000..=0xEFFF`: 4 bytes if 4-byte aligned, else 1 byte.
/// - All other XDATA addresses: 4 bytes.
pub fn xdata_read_stride(family: ChipFamily, addr: u16) -> Result<u8, ProtoError> {
    if addr < 0x0100 {
        return Err(ProtoError::XdataLowRange(addr));
    }
    if (0xF300..=0xF4FF).contains(&addr) {
        return Ok(1);
    }
    match family {
        ChipFamily::V2 if (0xF800..=0xF83F).contains(&addr) => return Ok(1),
        ChipFamily::V3 if (0xFE00..=0xFE6F).contains(&addr) => return Ok(1),
        _ => {}
    }
    if (0xE000..=0xEFFF).contains(&addr) {
        return Ok(if (addr & 3) == 0 { 4 } else { 1 });
    }
    Ok(4)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SfrInfo {
    pub addr: u8,
    pub name: &'static str,
    pub v3_only: bool,
}

/// Exact 23 V2 + 4 V3-only SFRs whitelisted by `host_sfr_read()`.
pub const READABLE_SFRS: &[SfrInfo] = &[
    SfrInfo {
        addr: 0x80,
        name: "P0",
        v3_only: false,
    },
    SfrInfo {
        addr: 0x88,
        name: "TCON",
        v3_only: false,
    },
    SfrInfo {
        addr: 0x89,
        name: "TMOD",
        v3_only: false,
    },
    SfrInfo {
        addr: 0x8E,
        name: "SFR_8E",
        v3_only: false,
    },
    SfrInfo {
        addr: 0x90,
        name: "P1",
        v3_only: false,
    },
    SfrInfo {
        addr: 0x98,
        name: "SCON",
        v3_only: false,
    },
    SfrInfo {
        addr: 0x99,
        name: "SBUF",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xA0,
        name: "P2",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xA1,
        name: "P1_CFG",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xA2,
        name: "SFR_A2",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xAA,
        name: "SFR_AA",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xB0,
        name: "P3",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xB1,
        name: "P3_CFG",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xB2,
        name: "SFR_B2",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xBA,
        name: "SFR_BA",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xBC,
        name: "T1_BC",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xBD,
        name: "T1_BD",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xBE,
        name: "T1_BE",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xBF,
        name: "T1_BF",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xC7,
        name: "SPIM_CFG",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xC8,
        name: "SPIM_CMD",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xC9,
        name: "SPIM_DATA",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xCA,
        name: "SPIM_CTRL",
        v3_only: false,
    },
    SfrInfo {
        addr: 0xFA,
        name: "SFR_FA",
        v3_only: true,
    },
    SfrInfo {
        addr: 0xFC,
        name: "SFR_FC",
        v3_only: true,
    },
    SfrInfo {
        addr: 0xFD,
        name: "SFR_FD",
        v3_only: true,
    },
    SfrInfo {
        addr: 0xFE,
        name: "SFR_FE",
        v3_only: true,
    },
];

pub fn is_sfr_readable(family: ChipFamily, sfr: u8) -> bool {
    sfr_info(family, sfr).is_some()
}

pub fn sfr_info(family: ChipFamily, sfr: u8) -> Option<&'static SfrInfo> {
    READABLE_SFRS.iter().find(|entry| {
        entry.addr == sfr
            && match family {
                ChipFamily::V3 => true,
                ChipFamily::V2 => !entry.v3_only,
                ChipFamily::V1 => false,
            }
    })
}

pub fn readable_sfrs(family: ChipFamily) -> Vec<&'static SfrInfo> {
    READABLE_SFRS
        .iter()
        .filter(|entry| match family {
            ChipFamily::V3 => true,
            ChipFamily::V2 => !entry.v3_only,
            ChipFamily::V1 => false,
        })
        .collect()
}

/// Returns true iff `sfr` is in the firmware `0xC6` SFR write switch for `family`.
///
/// Exact 23 V2 / 26 V3 set: excludes `0xFD` (read-only on V3) and `0xFF` (`BANK`).
pub fn is_sfr_writable(family: ChipFamily, sfr: u8) -> bool {
    sfr != 0xFD && is_sfr_readable(family, sfr)
}

pub fn writable_sfrs(family: ChipFamily) -> Vec<&'static SfrInfo> {
    readable_sfrs(family)
        .into_iter()
        .filter(|entry| entry.addr != 0xFD)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn descriptor_guard_accepts_v2_alt_and_v3_vs() {
        let v2 = classify_report_descriptor(&HID_REPORT_ALT, 0x345F, 0x2131).unwrap();
        assert_eq!(v2.framing, Framing::UnnumberedReport0);
        assert!(!v2.has_bulk_report3);
        assert_eq!(v2.report3_payload_len, None);
        assert_eq!(v2.report3_wire_len(), None);

        let v3 = classify_report_descriptor(&HID_REPORT_VS, 0x345F, 0x2133).unwrap();
        assert_eq!(v3.framing, Framing::NumberedReport1);
        assert!(v3.has_bulk_report3);
        assert_eq!(v3.report3_payload_len, Some(4095));
        assert_eq!(v3.report3_wire_len(), Some(4096));
    }

    #[test]
    fn descriptor_guard_accepts_report3_4095_and_4096_and_rejects_other_sizes() {
        let mut desc_4096 = HID_REPORT_VS;
        desc_4096[47] = 0x00;
        desc_4096[48] = 0x10;
        let info_4096 = classify_report_descriptor(&desc_4096, 0x345F, 0x2133).unwrap();
        assert_eq!(info_4096.framing, Framing::NumberedReport1);
        assert!(info_4096.has_bulk_report3);
        assert_eq!(info_4096.report3_payload_len, Some(4096));
        assert_eq!(info_4096.report3_wire_len(), Some(4097));

        let desc_split_4096: [u8; 40] = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
            0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, //
            0x85, 0x03, 0x75, 0x08, 0x96, 0x00, 0x08, 0xB1, 0x02, // 2048 B
            0x75, 0x08, 0x96, 0x00, 0x08, 0xB1, 0x02, // + 2048 B = 4096 B
            0xC0, 0x00, 0x00, 0x00,
        ];
        let info_split =
            classify_report_descriptor(&desc_split_4096[..37], 0x345F, 0x2132).unwrap();
        assert!(info_split.has_bulk_report3);
        assert_eq!(info_split.report3_payload_len, Some(4096));
        assert_eq!(info_split.report3_wire_len(), Some(4097));

        let desc_no_r3: [u8; 21] = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
            0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0,
        ];
        let info_no_r3 = classify_report_descriptor(&desc_no_r3, 0x345F, 0x2133).unwrap();
        assert_eq!(info_no_r3.framing, Framing::NumberedReport1);
        assert!(!info_no_r3.has_bulk_report3);
        assert_eq!(info_no_r3.report3_payload_len, None);
        assert_eq!(info_no_r3.report3_wire_len(), None);

        for bad_len in [64u16, 4094, 4097] {
            let mut desc_bad = HID_REPORT_VS;
            let [lo, hi] = bad_len.to_le_bytes();
            desc_bad[47] = lo;
            desc_bad[48] = hi;
            let info_bad = classify_report_descriptor(&desc_bad, 0x345F, 0x2133).unwrap();
            assert_eq!(info_bad.framing, Framing::NumberedReport1);
            assert!(!info_bad.has_bulk_report3);
            assert_eq!(info_bad.report3_payload_len, None);
            assert_eq!(info_bad.report3_wire_len(), None);
        }

        assert_eq!(bulk_report3_wire_len(4095), Some(4096));
        assert_eq!(bulk_report3_wire_len(4096), Some(4097));
        assert_eq!(bulk_report3_wire_len(4094), None);
        assert_eq!(bulk_report3_wire_len(4097), None);
        assert_eq!(bulk_report3_wire_len(0), None);
    }

    #[test]
    fn descriptor_guard_accepts_stock_4095b_id1_only_with_vendor_ids_2_and_3() {
        // Stock 345f:0001 / shared-Usage descriptor exposing 4095 B on IDs 1, 2, 3.
        let desc_4095_all: [u8; 56] = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
            0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F, 0x09, 0x01,
            0xB1, 0x02, //
            0x85, 0x02, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F, 0x09, 0x02,
            0xB1, 0x02, //
            0x85, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F, 0x09, 0x03,
            0xB1, 0x02, 0xC0,
        ];
        let ok = classify_report_descriptor(&desc_4095_all, 0x345F, 0x0001).unwrap();
        assert_eq!(ok.framing, Framing::NumberedReport1);
        assert!(ok.has_bulk_report3);
        assert_eq!(ok.report3_payload_len, Some(4095));

        // Reject 4095 B ID 1 if non-vendor usage page (< 0xFF00).
        let mut non_vendor = desc_4095_all;
        non_vendor[1] = 0x01;
        non_vendor[2] = 0x00;
        assert!(classify_report_descriptor(&non_vendor, 0x345F, 0x0001).is_err());

        // Reject 4095 B ID 1 if ID 2 or ID 3 is missing.
        let desc_no_id2: [u8; 40] = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
            0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F, 0x09, 0x01,
            0xB1, 0x02, //
            0x85, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F, 0x09, 0x03,
            0xB1, 0x02, 0xC0,
        ];
        assert!(classify_report_descriptor(&desc_no_id2, 0x345F, 0x0001).is_err());
    }

    #[test]
    fn descriptor_guard_refuses_report0_on_all_s_series_pids() {
        for pid in [0x2132u16, 0x2133, 0x0001] {
            let err = classify_report_descriptor(&HID_REPORT_ALT, 0x345F, pid).unwrap_err();
            assert_eq!(err, ProtoError::UnsupportedFullSpeedS { vid: 0x345F, pid });
        }
    }

    #[test]
    fn validate_report_blocks_report0_on_s_and_all_write_opcodes() {
        let rep = encode_feature_report(
            ReadOnlyCmd::ReadData { addr: 0xFF00 },
            Framing::UnnumberedReport0,
        )
        .unwrap();
        assert_eq!(
            validate_readonly_report(&rep, 0x345F, 0x2133, Framing::UnnumberedReport0),
            Err(ProtoError::ForbiddenReport0OnS {
                vid: 0x345F,
                pid: 0x2133
            })
        );

        let forbidden_ops: &[u8] = &[
            0x12, 0x15, 0x34, 0xA6, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC6, 0xD5, 0xD6, 0xE6, 0xF6,
            0xF8, 0xFB, 0xFC, 0xFE, 0xFF,
        ];
        for &op in forbidden_ops {
            let mut bad = [0u8; 9];
            bad[0] = 0x01;
            bad[1] = op;
            assert_eq!(
                validate_readonly_report(&bad, 0x345F, 0x2133, Framing::NumberedReport1),
                Err(ProtoError::ForbiddenOpcode(op))
            );
        }

        let bad_sdram = [0x01, OP_BULK_FLASH_ARM, 0, 0, 0, 0, 0x00, 0x10, 0x01];
        assert_eq!(
            validate_readonly_report(&bad_sdram, 0x345F, 0x2133, Framing::NumberedReport1),
            Err(ProtoError::ForbiddenBulkMemSel(1))
        );

        let arm_ok = encode_feature_report(
            ReadOnlyCmd::BulkFlashArm {
                offset: 0,
                len: 4095,
            },
            Framing::NumberedReport1,
        )
        .unwrap();
        assert_eq!(
            validate_xfer8_report(&arm_ok, 0x345F, 0x2133, Framing::NumberedReport1),
            Err(ProtoError::BulkArmDisallowedInXfer8)
        );
        assert_eq!(
            validate_bulk_arm_report(&arm_ok, 0x345F, 0x2133, Framing::NumberedReport1),
            Ok(4095)
        );

        assert_eq!(
            encode_feature_report(
                ReadOnlyCmd::BulkFlashArm {
                    offset: 0,
                    len: 4096,
                },
                Framing::NumberedReport1,
            ),
            Err(ProtoError::InvalidBulkLength(4096))
        );
        let bad_len = [0x01, OP_BULK_FLASH_ARM, 0, 0, 0, 0, 0x10, 0x00, 0x00];
        assert_eq!(
            validate_bulk_arm_report(&bad_len, 0x345F, 0x2133, Framing::NumberedReport1),
            Err(ProtoError::InvalidBulkLength(4096))
        );

        let bad_rid_desc = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
            0x86, 0x01, 0x01, // Report ID 0x0101 (> 255)
            0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0,
        ];
        assert_eq!(
            classify_report_descriptor(&bad_rid_desc, 0x345F, 0x2133),
            Err(ProtoError::UnexpectedReportDescriptor {
                len: bad_rid_desc.len()
            })
        );
    }

    #[test]
    fn descriptor_guard_handles_nested_global_push_and_pop() {
        // Outer globals: usage_page=0xFF00, report_id=1, report_size=8, report_count=8.
        // Inner Push/Pop overrides globals for Report ID 9, then restores them for Report ID 1.
        let desc = [
            0x06, 0x00, 0xFF, // Usage Page (0xFF00)
            0x09, 0x01, // Usage (1)
            0xA1, 0x01, // Collection (Application)
            0x85, 0x01, // Report ID (1)
            0x75, 0x08, // Report Size (8)
            0x95, 0x08, // Report Count (8)
            0xA4, // Push (depth 1)
            0x05, 0x01, // Usage Page (Generic Desktop)
            0x85, 0x09, // Report ID (9)
            0x75, 0x10, // Report Size (16)
            0x95, 0x02, // Report Count (2)
            0xA4, // Push (depth 2)
            0x05, 0x0C, // Usage Page (Consumer)
            0x85, 0x0A, // Report ID (10)
            0xB4, // Pop (depth 1 -> ID 9, size 16, count 2)
            0xB1, 0x02, // Feature (Data,Var,Abs) -> 4 bytes on Report ID 9
            0xB4, // Pop (depth 0 -> ID 1, size 8, count 8, usage_page 0xFF00)
            0xB1, 0x02, // Feature (Data,Var,Abs) -> 8 bytes on Report ID 1
            0xC0, // End Collection
        ];
        let info = classify_report_descriptor(&desc, 0x345F, 0x2133).unwrap();
        assert_eq!(info.framing, Framing::NumberedReport1);
        assert!(!info.has_bulk_report3);

        // Max supported nesting depth (16 Pushes followed by 16 Pops) succeeds.
        let mut depth16 = vec![0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01];
        depth16.extend_from_slice(&[0x85, 0x01, 0x75, 0x08, 0x95, 0x08]);
        depth16.extend(std::iter::repeat_n(0xA4, 16));
        depth16.extend_from_slice(&[0x05, 0x01, 0x85, 0x07]);
        depth16.extend(std::iter::repeat_n(0xB4, 16));
        depth16.extend_from_slice(&[0xB1, 0x02, 0xC0]);
        let ok = classify_report_descriptor(&depth16, 0x345F, 0x2133).unwrap();
        assert_eq!(ok.framing, Framing::NumberedReport1);
    }

    #[test]
    fn descriptor_guard_rejects_unmatched_pop_and_stack_overflow() {
        let bare_pop = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0xB4, // Pop with empty stack
            0x85, 0x01, 0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0,
        ];
        assert_eq!(
            classify_report_descriptor(&bare_pop, 0x345F, 0x2133),
            Err(ProtoError::UnexpectedReportDescriptor {
                len: bare_pop.len()
            })
        );

        let extra_pop = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
            0xA4, 0xB4, 0xB4, // 1 Push, 2 Pops
            0x85, 0x01, 0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0,
        ];
        assert_eq!(
            classify_report_descriptor(&extra_pop, 0x345F, 0x2133),
            Err(ProtoError::UnexpectedReportDescriptor {
                len: extra_pop.len()
            })
        );

        let mut overflow = vec![0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01];
        overflow.extend(std::iter::repeat_n(0xA4, 17));
        overflow.extend_from_slice(&[0x85, 0x01, 0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0]);
        assert_eq!(
            classify_report_descriptor(&overflow, 0x345F, 0x2133),
            Err(ProtoError::UnexpectedReportDescriptor {
                len: overflow.len()
            })
        );
    }

    #[test]
    fn decode_flash_size_handles_v2_vs_v3_shift() {
        let v2_reply = [0xF4, 0xF4, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(
            decode_flash_size(ChipFamily::V2, &v2_reply).unwrap(),
            0x10000
        );

        let v3_reply = [0xF4, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(
            decode_flash_size(ChipFamily::V3, &v3_reply).unwrap(),
            0x80000
        );
    }

    #[test]
    fn xdata_stride_and_sfr_whitelists() {
        assert_eq!(
            xdata_read_stride(ChipFamily::V2, 0x00FF),
            Err(ProtoError::XdataLowRange(0x00FF))
        );
        assert_eq!(xdata_read_stride(ChipFamily::V2, 0xF300).unwrap(), 1);
        assert_eq!(xdata_read_stride(ChipFamily::V3, 0xF4FF).unwrap(), 1);
        assert_eq!(xdata_read_stride(ChipFamily::V2, 0xF800).unwrap(), 1);
        assert_eq!(xdata_read_stride(ChipFamily::V3, 0xF800).unwrap(), 4);
        assert_eq!(xdata_read_stride(ChipFamily::V2, 0xFE00).unwrap(), 4);
        assert_eq!(xdata_read_stride(ChipFamily::V3, 0xFE00).unwrap(), 1);
        assert_eq!(xdata_read_stride(ChipFamily::V3, 0xFE6F).unwrap(), 1);
        assert_eq!(xdata_read_stride(ChipFamily::V3, 0xFE70).unwrap(), 4);
        assert_eq!(xdata_read_stride(ChipFamily::V2, 0xE180).unwrap(), 4);
        assert_eq!(xdata_read_stride(ChipFamily::V2, 0xE181).unwrap(), 1);

        assert_eq!(readable_sfrs(ChipFamily::V2).len(), 23);
        assert_eq!(readable_sfrs(ChipFamily::V3).len(), 27);
        assert!(!is_sfr_readable(ChipFamily::V2, 0xFC));
        assert!(is_sfr_readable(ChipFamily::V3, 0xFC));
        assert!(is_sfr_readable(ChipFamily::V3, 0xFD));
        assert!(!is_sfr_readable(ChipFamily::V3, 0xFF));
    }

    #[test]
    fn open_cfg_wire_codec_and_stock_echo_rejection() {
        assert_eq!(Opcode::from_u8(OP_OPEN_CFG), Some(Opcode::OpenCfg));
        assert_eq!(Opcode::OpenCfg.as_u8(), 0xA0);

        let info_req = cfg_get_info_req(Framing::NumberedReport1);
        assert_eq!(info_req, [0x01, 0xA0, 0x00, 0, 0, 0, 0, 0, 0]);
        assert!(is_strictly_readonly_report(&info_req));
        validate_xfer8_report(&info_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();

        assert_eq!(
            decode_cfg_get_info(&[0xA0, 0x00, 1, 0x33, 0x21, 0, 1, 0]),
            None
        );
        let parsed = decode_cfg_get_info(&[0xA0, 0x80, 1, 0x33, 0x23, 1, 0, 3]).unwrap();
        assert_eq!(parsed.schema_ver, 1);
        assert_eq!(parsed.target, MscfTarget::Ms2131s);
        assert!(parsed.caps.hdmi_tx && parsed.caps.spdif_out && parsed.caps.s_series);
        assert!(!parsed.caps.uvc_xu && !parsed.caps.osd);
        assert_eq!(parsed.cfg_source, MscfSource::RamOverride);
        assert_eq!((parsed.fw_major, parsed.fw_minor), (0, 3));

        let parsed_xu_osd = decode_cfg_get_info(&[0xA0, 0x80, 1, 0x33, 0x6B, 0, 0, 4]).unwrap();
        assert!(
            parsed_xu_osd.caps.hdmi_tx
                && parsed_xu_osd.caps.spdif_out
                && parsed_xu_osd.caps.uvc_xu
                && parsed_xu_osd.caps.s_series
                && parsed_xu_osd.caps.osd
        );
        assert_eq!(
            parsed_xu_osd.caps.labels(),
            vec!["hdmi_tx", "spdif_out", "uvc_xu", "s_series", "osd"]
        );

        assert!(decode_cfg_get_live(0, &[0xA0, 0x01, 0, 1, 2, 3, 4, 0]).is_err());
        assert_eq!(
            decode_cfg_get_live(4, &[0xA0, 0x81, 4, 10, 20, 30, 40, 0]).unwrap(),
            [10, 20, 30, 40]
        );
        assert_eq!(
            decode_cfg_get_default(0, &[0xA0, 0x82, 0, 0, 0, 0, 0, 2]),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Range))
        );
        assert_eq!(
            decode_cfg_set_key(1, &[0xA0, 0x83, 1, 3, 0, 0, 0, 0]).unwrap(),
            3
        );
        assert_eq!(
            decode_cfg_set_key(5, &[0xA0, 0x83, 5, 0, 0, 0, 0, 3]),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Unsupported))
        );
        assert_eq!(
            decode_cfg_reset_ram(&[0xA0, 0x84, 0, 0, 0, 0, 0, 4]),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Recovery))
        );
        decode_cfg_reset_ram(&[0xA0, 0x84, 0, 0, 0, 0, 0, 0]).unwrap();

        let set_req = cfg_set_key_req(Framing::NumberedReport1, 1, 3).unwrap();
        assert!(!is_strictly_readonly_report(&set_req));
        validate_xfer8_report(&set_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        assert!(cfg_set_key_req(Framing::NumberedReport1, 11, 0).is_err());
        assert!(cfg_set_key_req(Framing::NumberedReport1, 1, 4).is_err());

        for val in [0u8, 1] {
            let aspect_req = cfg_set_key_req(Framing::UnnumberedReport0, 19, val).unwrap();
            assert_eq!(
                aspect_req,
                [0x00, OP_OPEN_CFG, OPEN_CFG_SUB_SET_KEY, 19, val, 0, 0, 0, 0]
            );
            assert!(!is_strictly_readonly_report(&aspect_req));
            validate_xfer8_report(&aspect_req, 0x345F, 0x2131, Framing::UnnumberedReport0).unwrap();

            let deint_req = cfg_set_key_req(Framing::NumberedReport1, 20, val).unwrap();
            assert_eq!(
                deint_req,
                [0x01, OP_OPEN_CFG, OPEN_CFG_SUB_SET_KEY, 20, val, 0, 0, 0, 0]
            );
            assert!(!is_strictly_readonly_report(&deint_req));
            validate_xfer8_report(&deint_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        }
        assert_eq!(
            cfg_set_key_req(Framing::UnnumberedReport0, 19, 3),
            Err(ProtoError::InvalidOpenCfgValue {
                key: "aspect_mode",
                value: 3,
                expected: "0 (stretch), 1 (aspect) or 2 (native)",
            })
        );
        assert_eq!(
            cfg_set_key_req(Framing::NumberedReport1, 20, 2),
            Err(ProtoError::InvalidOpenCfgValue {
                key: "deinterlace",
                value: 2,
                expected: "0 (auto) or 1 (bypass)",
            })
        );
        for v in 0u8..=2 {
            let rgblim_req = cfg_set_key_req(Framing::UnnumberedReport0, 21, v).unwrap();
            assert_eq!(
                rgblim_req,
                [0x00, OP_OPEN_CFG, OPEN_CFG_SUB_SET_KEY, 21, v, 0, 0, 0, 0]
            );
            assert!(!is_strictly_readonly_report(&rgblim_req));
            validate_xfer8_report(&rgblim_req, 0x345F, 0x2131, Framing::UnnumberedReport0).unwrap();
        }
        assert_eq!(
            cfg_set_key_req(Framing::UnnumberedReport0, 21, 3),
            Err(ProtoError::InvalidOpenCfgValue {
                key: "rgb_limit",
                value: 3,
                expected: "0 (auto), 1 (off), or 2 (on)",
            })
        );
        for v in 0u8..=1 {
            let ll_req = cfg_set_key_req(Framing::NumberedReport1, 22, v).unwrap();
            assert_eq!(
                ll_req,
                [0x01, OP_OPEN_CFG, OPEN_CFG_SUB_SET_KEY, 22, v, 0, 0, 0, 0]
            );
            assert!(!is_strictly_readonly_report(&ll_req));
            validate_xfer8_report(&ll_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        }
        assert_eq!(
            cfg_set_key_req(Framing::NumberedReport1, 22, 2),
            Err(ProtoError::InvalidOpenCfgValue {
                key: "low_latency",
                value: 2,
                expected: "0 (auto) or 1 (genlock)",
            })
        );
        for bad_key in (11u8..=18).chain([23u8, 24, 255]) {
            assert_eq!(
                cfg_set_key_req(Framing::NumberedReport1, bad_key, 0),
                Err(ProtoError::InvalidOpenCfgKey(bad_key))
            );
            let raw_bad = [
                0x01,
                OP_OPEN_CFG,
                OPEN_CFG_SUB_SET_KEY,
                bad_key,
                0,
                0,
                0,
                0,
                0,
            ];
            assert_eq!(
                validate_xfer8_report(&raw_bad, 0x345F, 0x2133, Framing::NumberedReport1),
                Err(ProtoError::InvalidOpenCfgKey(bad_key))
            );
        }
        let parsed_aspect = decode_cfg_get_info(&[0xA0, 0x80, 1, 0x31, 0x83, 0, 0, 4]).unwrap();
        assert!(parsed_aspect.caps.aspect_mode);
        assert_eq!(
            parsed_aspect.caps.labels(),
            vec!["hdmi_tx", "spdif_out", "aspect_mode"]
        );

        for action in [
            EdidRuntimeAction::Restore,
            EdidRuntimeAction::Commit,
            EdidRuntimeAction::HpdPulse,
        ] {
            let edid_req = cfg_edid_cmd_req(Framing::NumberedReport1, action, 15);
            assert_eq!(
                edid_req,
                [
                    0x01,
                    OP_OPEN_CFG,
                    CFG_SUB_EDID_CMD,
                    action.to_raw(),
                    15,
                    0,
                    0,
                    0,
                    0
                ]
            );
            assert!(!is_strictly_readonly_report(&edid_req));
            validate_xfer8_report(&edid_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
            assert_eq!(
                decode_cfg_edid_cmd(action, &[0xA0, 0x85, action.to_raw(), 15, 0, 0, 0, 0])
                    .unwrap(),
                15
            );
        }
        assert!(
            decode_cfg_edid_cmd(EdidRuntimeAction::Commit, &[0xA0, 0x05, 1, 15, 0, 0, 0, 0])
                .is_err()
        );
        assert_eq!(
            decode_cfg_edid_cmd(EdidRuntimeAction::Commit, &[0xA0, 0x85, 1, 15, 0, 0, 0, 4]),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Recovery))
        );
        let bad_action = [0x01, OP_OPEN_CFG, CFG_SUB_EDID_CMD, 3, 15, 0, 0, 0, 0];
        assert_eq!(
            validate_xfer8_report(&bad_action, 0x345F, 0x2133, Framing::NumberedReport1),
            Err(ProtoError::InvalidEdidAction(3))
        );

        let stage_rep = encode_edid_stage_write_report(Framing::NumberedReport1, 0xFF, 0x44);
        assert_eq!(
            stage_rep,
            [0x01, OP_WRITE_DATA, 0x21, 0xFF, 0x44, 0, 0, 0, 0]
        );
        assert_eq!(
            validate_readonly_report(&stage_rep, 0x345F, 0x2133, Framing::NumberedReport1),
            Err(ProtoError::ForbiddenOpcode(OP_WRITE_DATA))
        );
        validate_flash_report(
            &stage_rep,
            0x345F,
            0x2133,
            Framing::NumberedReport1,
            Some(ChipFamily::V3),
        )
        .unwrap();

        let info2_req = cfg_get_info2_req(Framing::NumberedReport1);
        assert_eq!(
            info2_req,
            [0x01, OP_OPEN_CFG, CFG_SUB_GET_INFO2, 0, 0, 0, 0, 0, 0]
        );
        assert!(is_strictly_readonly_report(&info2_req));
        validate_xfer8_report(&info2_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        validate_xfer8_report(&info2_req, 0x345F, 0x0001, Framing::NumberedReport1).unwrap();

        let info2_v3 = decode_cfg_get_info2(&[0xA0, 0x86, 0x01, 0x02, 0, 0, 0, 0]).unwrap();
        assert_eq!(info2_v3.caps2.raw, 0x01);
        assert!(info2_v3.caps2.cold_reset);
        assert_eq!(info2_v3.caps2.to_string(), "cold_reset");
        assert_eq!(info2_v3.fw_patch, 2);

        let info2_v2 = decode_cfg_get_info2(&[0xA0, 0x86, 0x00, 0x00, 0, 0, 0, 0]).unwrap();
        assert_eq!(info2_v2.caps2.raw, 0x00);
        assert!(!info2_v2.caps2.cold_reset);
        assert_eq!(info2_v2.caps2.to_string(), "none");

        assert_eq!(
            decode_cfg_get_info2(&[0xA0, 0x86, 0x01, 0x00, 0, 0, 0, 1]),
            None
        );
        assert_eq!(
            decode_cfg_get_info2(&[0xA0, 0x06, 0x01, 0x00, 0, 0, 0, 0]),
            None
        );

        for forbidden_sub in [0x0Du8, 0xFF] {
            let bad = [0x01, OP_OPEN_CFG, forbidden_sub, 0, 0, 0, 0, 0, 0];
            assert_eq!(
                validate_xfer8_report(&bad, 0x345F, 0x2133, Framing::NumberedReport1),
                Err(ProtoError::ForbiddenOpenCfgSub(forbidden_sub))
            );
        }

        // 0xA0 0x0C TX/Privacy control wire codec & read-only classification
        let tx_get0 = cfg_tx_get_req(Framing::NumberedReport1, 0).unwrap();
        assert_eq!(
            tx_get0,
            [0x01, OP_OPEN_CFG, CFG_SUB_TX_CTRL, 0, 0, 0, 0, 0, 0]
        );
        assert!(is_strictly_readonly_report(&tx_get0));
        validate_xfer8_report(&tx_get0, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        assert!(cfg_tx_get_req(Framing::NumberedReport1, 2).is_err());

        let tx_setp =
            cfg_tx_set_param_req(Framing::NumberedReport1, TxParam::CapPattern, 0x04).unwrap();
        assert_eq!(
            tx_setp,
            [0x01, OP_OPEN_CFG, CFG_SUB_TX_CTRL, 1, 10, 4, 0, 0, 0]
        );
        assert!(!is_strictly_readonly_report(&tx_setp));
        validate_xfer8_report(&tx_setp, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();

        let tx_blank = cfg_tx_set_blank_req(
            Framing::NumberedReport1,
            &TxBlankRequest {
                tx_blank_en: true,
                cap_blank_en: true,
                rgb: Some([0x10, 0x20, 0x30]),
                opts: Some((true, false)),
            },
        );
        assert_eq!(
            tx_blank,
            [
                0x01,
                OP_OPEN_CFG,
                CFG_SUB_TX_CTRL,
                2,
                0x2F,
                0x10,
                0x20,
                0x30,
                0
            ]
        );
        assert!(!is_strictly_readonly_report(&tx_blank));
        validate_xfer8_report(&tx_blank, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();

        assert_eq!(
            decode_cfg_tx_get(0, &[0xA0, 0x8C, 0, 0x81, 1, 2, 3, 0]).unwrap(),
            [0x81, 1, 2, 3]
        );
        assert_eq!(
            decode_cfg_tx_set_param(TxParam::CapPattern, &[0xA0, 0x8C, 10, 4, 0, 0, 0, 0]).unwrap(),
            4
        );
        assert_eq!(
            decode_cfg_tx_set_blank(&[0xA0, 0x8C, 2, 0x83, 0x10, 0x20, 0x30, 0]).unwrap(),
            (0x83, [0x10, 0x20, 0x30])
        );

        let nvs_status_req = cfg_nvs_cmd_req(Framing::NumberedReport1, NvsAction::Status);
        assert_eq!(
            nvs_status_req,
            [0x01, OP_OPEN_CFG, CFG_SUB_NVS_CMD, 0, 0, 0, 0, 0, 0]
        );
        assert!(is_strictly_readonly_report(&nvs_status_req));
        validate_xfer8_report(&nvs_status_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();

        for mutating in [NvsAction::Save, NvsAction::Reset] {
            let req = cfg_nvs_cmd_req(Framing::NumberedReport1, mutating);
            assert!(!is_strictly_readonly_report(&req));
            validate_xfer8_report(&req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        }
        for bad_act in [3u8, 4, 0xFF] {
            let bad_nvs = [0x01, OP_OPEN_CFG, CFG_SUB_NVS_CMD, bad_act, 0, 0, 0, 0, 0];
            assert!(!is_strictly_readonly_report(&bad_nvs));
            assert!(
                validate_xfer8_report(&bad_nvs, 0x345F, 0x2133, Framing::NumberedReport1).is_err()
            );
        }

        let nvs_st = decode_cfg_nvs_cmd(&[0xA0, 0x8B, 0, 0, 0x0F, 12, 0x2A, 0]).unwrap();
        assert_eq!(nvs_st.state, NvsState::Idle);
        assert_eq!(nvs_st.last_err, NvsErr::Ok);
        assert!(nvs_st.has_saved);
        assert!(nvs_st.flash_ok);
        assert_eq!(nvs_st.active_sector, 1);
        assert!(nvs_st.mixer_saved);
        assert_eq!(nvs_st.active_slot, 12);
        assert_eq!(nvs_st.seq_lo, 0x2A);

        let parsed_nvs_info = decode_cfg_get_info(&[0xA0, 0x80, 1, 0x33, 0x3B, 4, 0, 6]).unwrap();
        assert!(parsed_nvs_info.caps.flash_save);
        assert_eq!(parsed_nvs_info.cfg_source, MscfSource::FlashNvs);
        assert!(parsed_nvs_info.caps.labels().contains(&"flash_save"));

        let mix_get0 = cfg_mixer_get_req(Framing::NumberedReport1, 0).unwrap();
        assert_eq!(
            mix_get0,
            [0x01, OP_OPEN_CFG, CFG_SUB_MIXER_GET, 0, 0, 0, 0, 0, 0]
        );
        assert!(is_strictly_readonly_report(&mix_get0));
        validate_xfer8_report(&mix_get0, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        assert!(cfg_mixer_get_req(Framing::NumberedReport1, 2).is_err());

        let mix_set = cfg_mixer_set_req(Framing::NumberedReport1, MixerParam::MicGain, 40).unwrap();
        assert_eq!(
            mix_set,
            [0x01, OP_OPEN_CFG, CFG_SUB_MIXER_SET, 3, 40, 0, 0, 0, 0]
        );
        assert!(!is_strictly_readonly_report(&mix_set));
        validate_xfer8_report(&mix_set, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        assert!(cfg_mixer_set_req(Framing::NumberedReport1, MixerParam::MicGain, 64).is_err());

        assert_eq!(
            decode_cfg_mixer_get(0, &[0xA0, 0x87, 0, 1, 2, 128, 0x0C, 0]).unwrap(),
            [1, 2, 128, 0x0C]
        );
        assert_eq!(
            decode_cfg_mixer_set(MixerParam::MicGain, &[0xA0, 0x88, 3, 40, 0, 0, 0, 0]).unwrap(),
            40
        );

        let tg_get = cfg_testgen_get_req(Framing::NumberedReport1);
        assert!(is_strictly_readonly_report(&tg_get));
        validate_xfer8_report(&tg_get, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();

        let tg_set = cfg_testgen_set_req(Framing::NumberedReport1, TestgenMode::Avsync, true);
        assert!(!is_strictly_readonly_report(&tg_set));
        validate_xfer8_report(&tg_set, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        let tg_st = decode_cfg_testgen(&[0xA0, 0x89, 4, 1, 1, 1, 0, 0]).unwrap();
        assert_eq!(tg_st.mode, TestgenMode::Avsync);
        assert!(tg_st.force);
        assert!(tg_st.active);

        let osd_st_req =
            cfg_osd_cmd_req(Framing::NumberedReport1, OsdLiveAction::Status, 0).unwrap();
        assert!(is_strictly_readonly_report(&osd_st_req));
        validate_xfer8_report(&osd_st_req, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();

        let osd_beg = cfg_osd_cmd_req(
            Framing::NumberedReport1,
            OsdLiveAction::Begin,
            OSD_LOGO_RAW_LEN as u16,
        )
        .unwrap();
        assert!(!is_strictly_readonly_report(&osd_beg));
        validate_xfer8_report(&osd_beg, 0x345F, 0x2133, Framing::NumberedReport1).unwrap();
        let osd_st = decode_cfg_osd_cmd(&[0xA0, 0x8A, 0x13, 0x27, 0x1A, 0, 0, 0]).unwrap();
        assert!(osd_st.valid);
        assert!(osd_st.rx_armed);
        assert!(osd_st.sdram_ready);
        assert_eq!(osd_st.rx_remaining, 10_010);
        let bad_rep0 = cfg_get_info_req(Framing::UnnumberedReport0);
        assert_eq!(
            validate_xfer8_report(&bad_rep0, 0x345F, 0x2133, Framing::UnnumberedReport0),
            Err(ProtoError::ForbiddenReport0OnS {
                vid: 0x345F,
                pid: 0x2133
            })
        );
    }

    #[test]
    fn parse_hid_report_desc_len_extracts_exact_interface_length() {
        // Synthetic USB config descriptor: Config(9) + Iface0(9, UVC) + Iface4(9, HID) + HID(9, rdesc=54)
        let cfg = [
            // Configuration descriptor (9 B)
            0x09, 0x02, 0x24, 0x00, 0x02, 0x01, 0x00, 0x80, 0xFA,
            // Interface 0 (Video, 9 B)
            0x09, 0x04, 0x00, 0x00, 0x00, 0x0E, 0x01, 0x00, 0x00,
            // Interface 4 (HID, 9 B)
            0x09, 0x04, 0x04, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00,
            // HID descriptor (9 B): bNumDescriptors=1, type=0x22, wDescriptorLength=54 (0x0036)
            0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x36, 0x00,
        ];
        assert_eq!(parse_hid_report_desc_len_from_config(&cfg, 4), Some(54));
        assert_eq!(parse_hid_report_desc_len_from_config(&cfg, 0), None);

        // Recovery 345f:0001 config: Config(9) + Iface0(9, HID, bNumEndpoints=0) + HID(9, rdesc=54)
        let recovery_cfg = [
            0x09, 0x02, 0x1B, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, //
            0x09, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, //
            0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x36, 0x00,
        ];
        assert_eq!(
            parse_hid_report_desc_len_from_config(&recovery_cfg, 0),
            Some(54)
        );

        let bad_zero = [
            0x09, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, //
            0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x00, 0x00,
        ];
        assert_eq!(parse_hid_report_desc_len_from_config(&bad_zero, 0), None);
        let bad_huge = [
            0x09, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, //
            0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x01, 0x10, // 4097
        ];
        assert_eq!(parse_hid_report_desc_len_from_config(&bad_huge, 0), None);
    }

    #[test]
    fn flash_cmd_codec_and_safety_guards() {
        assert_eq!(writable_sfrs(ChipFamily::V2).len(), 23);
        assert_eq!(writable_sfrs(ChipFamily::V3).len(), 26);
        assert!(!is_sfr_writable(ChipFamily::V3, 0xFD));
        assert!(!is_sfr_writable(ChipFamily::V3, 0xFF));
        assert!(!is_sfr_writable(ChipFamily::V2, 0xFA));
        assert!(is_sfr_writable(ChipFamily::V3, 0xFA));
        assert!(is_sfr_writable(ChipFamily::V2, 0xC7));

        let cmds = [
            FlashCmd::WriteData {
                addr: 0xF01F,
                value: 0x10,
            },
            FlashCmd::SoftReenum,
            FlashCmd::WriteSfr {
                sfr: 0xC7,
                value: 0xD0,
            },
            FlashCmd::HidOnlySet { enabled: true },
            FlashCmd::ColdReset,
            FlashCmd::EraseSector4k { offset: 0x001000 },
            FlashCmd::WriteFlash4 {
                offset: 0x000000,
                data: [0x3C, 0xC3, 0x80, 0x00],
            },
            FlashCmd::WriteFlash1 {
                offset: 0x018033,
                value: 0x5A,
            },
            FlashCmd::BulkFlashArm {
                offset: 0x000000,
                len: 4095,
            },
        ];
        for cmd in cmds {
            let rep = encode_flash_report(cmd, Framing::NumberedReport1).unwrap();
            validate_flash_report(
                &rep,
                0x345F,
                0x0001,
                Framing::NumberedReport1,
                Some(ChipFamily::V3),
            )
            .unwrap();
            assert!(validate_xfer8_report(&rep, 0x345F, 0x0001, Framing::NumberedReport1).is_err());
        }

        for chip_erase_op in [OP_ERASE_CHIP, OP_ERASE_DEFER] {
            let rep = [0x01, chip_erase_op, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(
                validate_flash_report(
                    &rep,
                    0x345F,
                    0x0001,
                    Framing::NumberedReport1,
                    Some(ChipFamily::V3)
                ),
                Err(ProtoError::ForbiddenChipErase(chip_erase_op))
            );
        }

        let rep0 = encode_flash_report(
            FlashCmd::HidOnlySet { enabled: true },
            Framing::UnnumberedReport0,
        )
        .unwrap();
        for pid in [0x2132u16, 0x2133, 0x0001] {
            assert_eq!(
                validate_flash_report(&rep0, 0x345F, pid, Framing::UnnumberedReport0, None),
                Err(ProtoError::ForbiddenReport0OnS { vid: 0x345F, pid })
            );
        }

        assert_eq!(
            encode_flash_report(
                FlashCmd::WriteData {
                    addr: 0x0033,
                    value: 1,
                },
                Framing::NumberedReport1
            ),
            Err(ProtoError::ForbiddenWriteIdata(0x0033))
        );
        let raw_idata = [0x01, OP_WRITE_DATA, 0x00, 0x33, 0x01, 0, 0, 0, 0];
        assert_eq!(
            validate_flash_report(&raw_idata, 0x345F, 0x0001, Framing::NumberedReport1, None),
            Err(ProtoError::ForbiddenWriteIdata(0x0033))
        );

        assert!(
            encode_flash_report(
                FlashCmd::WriteSfr {
                    sfr: 0xFD,
                    value: 0,
                },
                Framing::NumberedReport1
            )
            .is_err()
        );
        let raw_sfr_fa = [0x01, OP_WRITE_SFR, 0xFA, 0x01, 0, 0, 0, 0, 0];
        assert_eq!(
            validate_flash_report(
                &raw_sfr_fa,
                0x345F,
                0x2131,
                Framing::NumberedReport1,
                Some(ChipFamily::V2)
            ),
            Err(ProtoError::UnwritableSfr {
                family: ChipFamily::V2,
                sfr: 0xFA
            })
        );

        let bad_mem = [0x01, OP_BULK_FLASH_ARM, 0, 0, 0, 0, 0x00, 0x08, 0x01];
        assert_eq!(
            validate_flash_report(&bad_mem, 0x345F, 0x0001, Framing::NumberedReport1, None),
            Err(ProtoError::ForbiddenBulkMemSel(1))
        );
        let bad_len = [0x01, OP_BULK_FLASH_ARM, 0, 0, 0, 0, 0x10, 0x00, 0x00];
        assert_eq!(
            validate_flash_report(&bad_len, 0x345F, 0x0001, Framing::NumberedReport1, None),
            Err(ProtoError::InvalidBulkLength(4096))
        );

        let ro_read = [0x01, OP_READ_DATA, 0xFF, 0x00, 0, 0, 0, 0, 0];
        assert_eq!(
            validate_flash_report(&ro_read, 0x345F, 0x0001, Framing::NumberedReport1, None),
            Err(ProtoError::ForbiddenFlashOpcode(OP_READ_DATA))
        );

        let cr_rep = encode_flash_report(FlashCmd::ColdReset, Framing::NumberedReport1).unwrap();
        assert_eq!(cr_rep, cold_reset_report());
        assert_eq!(cr_rep, [0x01, 0xFC, 0x5A, 0xA5, 0x3C, 0, 0, 0, 0]);
        assert_eq!(
            encode_flash_report(FlashCmd::ColdReset, Framing::UnnumberedReport0),
            Err(ProtoError::ForbiddenColdReset)
        );
        assert_eq!(
            validate_flash_report(
                &cr_rep,
                0x345F,
                0x0001,
                Framing::NumberedReport1,
                Some(ChipFamily::V1)
            ),
            Err(ProtoError::ForbiddenColdReset)
        );
        validate_flash_report(
            &cr_rep,
            0x345F,
            0x0001,
            Framing::NumberedReport1,
            Some(ChipFamily::V2),
        )
        .unwrap();
        validate_flash_report(
            &cr_rep,
            0x345F,
            0x0001,
            Framing::NumberedReport1,
            Some(ChipFamily::V3),
        )
        .unwrap();
    }

    #[test]
    fn decode_flash_size_compat_handles_normal_and_unshifted_report1() {
        let v2_reply = [0xF4, 0xF4, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(
            decode_flash_size_compat(ChipFamily::V2, false, &v2_reply).unwrap(),
            0x10000
        );
        assert_eq!(
            decode_flash_size_compat(ChipFamily::V2, true, &v2_reply).unwrap(),
            0x10000
        );

        let v3_reply = [0xF4, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(
            decode_flash_size_compat(ChipFamily::V3, false, &v3_reply).unwrap(),
            0x80000
        );
        assert!(decode_flash_size_compat(ChipFamily::V2, true, &v3_reply).is_err());
        assert_eq!(
            decode_flash_size_compat(ChipFamily::V1, false, &v2_reply),
            Err(ProtoError::UnsupportedFlashSizeFamily(ChipFamily::V1))
        );
    }
}
