// SPDX-License-Identifier: GPL-2.0-only

//! Open-firmware `MSCF` 48-byte `__code` configuration schema, CRC-16/CCITT-FALSE,
//! JSON/TOML declarative profile codecs, and strictly offline `3C C3` firmware image patcher.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::proto::ProtoError;
use crate::proto::edid::{EDID_HEADER, EdidSummary, block_checksum_valid, parse_edid};
use crate::proto::image::{
    ContainerKind, HEADER_LEN, ImageReport, MagicClass, V3_BANKED_CODE_LEN, compute_header_sum,
    parse_image, sum16,
};
pub use crate::proto::regs::{XRAM_EDID_STAGE, XRAM_EDID_STAGE_LEN};
pub use crate::proto::wire::{
    CFG_SUB_EDID_CMD, CFG_SUB_GET_INFO2, CFG_SUB_MIXER_GET, CFG_SUB_MIXER_SET, CFG_SUB_NVS_CMD,
    CFG_SUB_OSD_CMD, CFG_SUB_TESTGEN, CFG_SUB_TX_CTRL,
};

pub const MSCF_MAGIC: [u8; 4] = *b"MSCF";
pub const MSCF_SCHEMA_VER: u8 = 1;
pub const MSCF_BLOB_LEN: usize = 48;
/// Byte offset of `body` inside `struct ms_cfg_blob`.
pub const MSCF_POLICY_OFFSET: u8 = 22;
pub const MSCF_BODY_LEN: usize = 24;
pub const MSCF_META_RESERVED_LEN: usize = 6;
pub const MSCF_SERIAL_LEN: usize = 8;
pub const MSCF_BODY_RESERVED_LEN: usize = 1;
pub const MSCF_EDID_LEN: u16 = 256;

// Runtime EDID HPD low hold limits (ms and 10 ms firmware ticks).
pub const EDID_HPD_HOLD_DEFAULT_MS: u16 = 300;
pub const EDID_HPD_HOLD_MIN_MS: u16 = 100;
pub const EDID_HPD_HOLD_MAX_MS: u16 = 1000;
pub const EDID_HPD_HOLD_DEFAULT_TICKS: u8 = 30;
pub const EDID_HPD_HOLD_MIN_TICKS: u8 = 10;
pub const EDID_HPD_HOLD_MAX_TICKS: u8 = 100;
/// Highest runtime-writable `SET_KEY` ID (non-contiguous: `0..=10` and `19..=22`, validate with `CfgKey::from_id`).
pub const MSCF_MAX_SET_KEY: u8 = 22;

// V3 banked container HOME boundary and mirror region (C:7FD0..7FFF -> B0:FFD0..FFFF).
pub const V3_HOME_END: usize = 0x8000;
pub const V3_COMMON_MIRROR_SRC: usize = 0x7FD0;
pub const V3_BANK0_MIRROR_DST: usize = 0xFFD0;
pub const V3_MIRROR_LEN: usize = 0x30;

// Canonical target IDs (`target_id` byte [6]).
pub const TARGET_MS2130: u8 = 0x30;
pub const TARGET_MS2131: u8 = 0x31;
pub const TARGET_MS2130S: u8 = 0x32;
pub const TARGET_MS2131S: u8 = 0x33;

// Canonical capability bitmask (`cap_flags` byte [7]).
pub const CAP_HDMI_TX: u8 = 0x01;
pub const CAP_SPDIF_OUT: u8 = 0x02;
pub const CAP_EXT_CODEC: u8 = 0x04;
pub const CAP_UVC_XU: u8 = 0x08;
pub const CAP_FLASH_SAVE: u8 = 0x10;
pub const CAP_S_SERIES: u8 = 0x20;
pub const CAP_OSD: u8 = 0x40;
pub const CAP_ASPECT_MODE: u8 = 0x80;

// Extended capability bitmask returned by HID `0xA0 0x06` (`GET_INFO2`, byte [2]).
pub const CAP2_COLD_RESET: u8 = 0x01;
pub const CAP2_AUDIO_MIXER: u8 = 0x02;
pub const CAP2_UAC_OUT: u8 = 0x04;
pub const CAP2_TESTGEN: u8 = 0x08;
pub const CAP2_LIVE_OSD: u8 = 0x10;
pub const CAP2_TX_CTRL: u8 = 0x20;

/// Compute CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`, no reflect, xorout `0x0000`).
pub fn crc16_ccitt_false(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Target chip encoded in `MSCF` byte `[6]` and HID `0xA0 0x00` `GET_INFO`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MscfTarget {
    Ms2130,
    Ms2131,
    Ms2130s,
    Ms2131s,
    Unknown(u8),
}

impl MscfTarget {
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            TARGET_MS2130 => Self::Ms2130,
            TARGET_MS2131 => Self::Ms2131,
            TARGET_MS2130S => Self::Ms2130s,
            TARGET_MS2131S => Self::Ms2131s,
            other => Self::Unknown(other),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Ms2130 => TARGET_MS2130,
            Self::Ms2131 => TARGET_MS2131,
            Self::Ms2130s => TARGET_MS2130S,
            Self::Ms2131s => TARGET_MS2131S,
            Self::Unknown(raw) => raw,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ms2130 => "ms2130",
            Self::Ms2131 => "ms2131",
            Self::Ms2130s => "ms2130s",
            Self::Ms2131s => "ms2131s",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl fmt::Display for MscfTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unknown(raw) => write!(f, "unknown(0x{raw:02X})"),
            known => f.write_str(known.as_str()),
        }
    }
}

/// Decoded compile-time firmware capability bitmask (`cap_flags`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MscfCaps {
    pub raw: u8,
    pub hdmi_tx: bool,
    pub spdif_out: bool,
    pub ext_codec: bool,
    pub uvc_xu: bool,
    pub flash_save: bool,
    pub s_series: bool,
    pub osd: bool,
    #[serde(default)]
    pub aspect_mode: bool,
}

impl MscfCaps {
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            raw: bits,
            hdmi_tx: (bits & CAP_HDMI_TX) != 0,
            spdif_out: (bits & CAP_SPDIF_OUT) != 0,
            ext_codec: (bits & CAP_EXT_CODEC) != 0,
            uvc_xu: (bits & CAP_UVC_XU) != 0,
            flash_save: (bits & CAP_FLASH_SAVE) != 0,
            s_series: (bits & CAP_S_SERIES) != 0,
            osd: (bits & CAP_OSD) != 0,
            aspect_mode: (bits & CAP_ASPECT_MODE) != 0,
        }
    }

    pub const fn to_bits(self) -> u8 {
        self.raw
    }

    pub fn active_names(self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.hdmi_tx {
            names.push("hdmi_tx");
        }
        if self.spdif_out {
            names.push("spdif_out");
        }
        if self.ext_codec {
            names.push("ext_codec");
        }
        if self.uvc_xu {
            names.push("uvc_xu");
        }
        if self.flash_save {
            names.push("flash_save");
        }
        if self.s_series {
            names.push("s_series");
        }
        if self.osd {
            names.push("osd");
        }
        if self.aspect_mode {
            names.push("aspect_mode");
        }
        names
    }

    pub fn labels(self) -> Vec<&'static str> {
        self.active_names()
    }
}

impl fmt::Display for MscfCaps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.active_names();
        if names.is_empty() {
            f.write_str("none")
        } else {
            f.write_str(&names.join(", "))
        }
    }
}

/// Decoded extended capability bitmask (`cap2_flags` returned by HID `0xA0 0x06` `GET_INFO2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MscfCaps2 {
    pub raw: u8,
    pub cold_reset: bool,
    #[serde(default)]
    pub audio_mixer: bool,
    #[serde(default)]
    pub uac_out: bool,
    #[serde(default)]
    pub testgen: bool,
    #[serde(default)]
    pub live_osd: bool,
    #[serde(default)]
    pub tx_ctrl: bool,
}

impl MscfCaps2 {
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            raw: bits,
            cold_reset: (bits & CAP2_COLD_RESET) != 0,
            audio_mixer: (bits & CAP2_AUDIO_MIXER) != 0,
            uac_out: (bits & CAP2_UAC_OUT) != 0,
            testgen: (bits & CAP2_TESTGEN) != 0,
            live_osd: (bits & CAP2_LIVE_OSD) != 0,
            tx_ctrl: (bits & CAP2_TX_CTRL) != 0,
        }
    }

    pub const fn to_bits(self) -> u8 {
        self.raw
    }

    pub fn active_names(self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.cold_reset {
            names.push("cold_reset");
        }
        if self.audio_mixer {
            names.push("audio_mixer");
        }
        if self.uac_out {
            names.push("uac_out");
        }
        if self.testgen {
            names.push("testgen");
        }
        if self.live_osd {
            names.push("live_osd");
        }
        if self.tx_ctrl {
            names.push("tx_ctrl");
        }
        names
    }

    pub fn labels(self) -> Vec<&'static str> {
        self.active_names()
    }
}

impl fmt::Display for MscfCaps2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.active_names();
        if names.is_empty() {
            f.write_str("none")
        } else {
            f.write_str(&names.join(", "))
        }
    }
}

/// Active configuration source reported by HID `0xA0 0x00` (`GET_INFO`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MscfSource {
    CodeDefault,
    RamOverride,
    HardFallback,
    Recovery,
    FlashNvs,
    Unknown(u8),
}

impl MscfSource {
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::CodeDefault,
            1 => Self::RamOverride,
            2 => Self::HardFallback,
            3 => Self::Recovery,
            4 => Self::FlashNvs,
            other => Self::Unknown(other),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::CodeDefault => 0,
            Self::RamOverride => 1,
            Self::HardFallback => 2,
            Self::Recovery => 3,
            Self::FlashNvs => 4,
            Self::Unknown(raw) => raw,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CodeDefault => "code_default",
            Self::RamOverride => "ram_override",
            Self::HardFallback => "hard_fallback",
            Self::Recovery => "recovery",
            Self::FlashNvs => "flash_nvs",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl fmt::Display for MscfSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unknown(raw) => write!(f, "unknown(0x{raw:02X})"),
            known => f.write_str(known.as_str()),
        }
    }
}

/// No-signal capture behavior (`body[0]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NosigMode {
    Colorbar,
    HoldStream,
}

impl NosigMode {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Colorbar),
            1 => Ok(Self::HoldStream),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "nosig_mode",
                value,
                expected: "0 (colorbar) or 1 (hold_stream)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Colorbar => 0,
            Self::HoldStream => 1,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Colorbar => "colorbar",
            Self::HoldStream => "hold_stream",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "colorbar" => Ok(Self::Colorbar),
            "1" | "hold_stream" | "hold-stream" => Ok(Self::HoldStream),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid nosig_mode '{s}' (expected colorbar or hold_stream)"
            ))),
        }
    }
}

impl fmt::Display for NosigMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Default MJPEG quantization preset (`body[3]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MjpegQDefault {
    Auto,
    Q75,
    Q55,
    Q35,
    Q25,
}

impl MjpegQDefault {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Auto),
            1 => Ok(Self::Q75),
            2 => Ok(Self::Q55),
            3 => Ok(Self::Q35),
            4 => Ok(Self::Q25),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "mjpeg_q_default",
                value,
                expected: "0..=4 (auto, q75, q55, q35, q25)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Q75 => 1,
            Self::Q55 => 2,
            Self::Q35 => 3,
            Self::Q25 => 4,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Q75 => "q75",
            Self::Q55 => "q55",
            Self::Q35 => "q35",
            Self::Q25 => "q25",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "auto" => Ok(Self::Auto),
            "1" | "q75" => Ok(Self::Q75),
            "2" | "q55" => Ok(Self::Q55),
            "3" | "q35" => Ok(Self::Q35),
            "4" | "q25" => Ok(Self::Q25),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid mjpeg_q_default '{s}' (expected auto, q75, q55, q35, or q25)"
            ))),
        }
    }
}

impl fmt::Display for MjpegQDefault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// MJPEG VEHC color matrix mode (`body[4]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MjpegVehcMode {
    Neutral,
    Stock,
}

impl MjpegVehcMode {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Neutral),
            1 => Ok(Self::Stock),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "mjpeg_vehc_mode",
                value,
                expected: "0 (neutral) or 1 (stock)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Neutral => 0,
            Self::Stock => 1,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Stock => "stock",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "neutral" => Ok(Self::Neutral),
            "1" | "stock" => Ok(Self::Stock),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid mjpeg_vehc_mode '{s}' (expected neutral or stock)"
            ))),
        }
    }
}

impl fmt::Display for MjpegVehcMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// EDID sourcing policy (`body[6]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdidMode {
    Auto,
    Fallback,
}

impl EdidMode {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Auto),
            1 => Ok(Self::Fallback),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "edid_mode",
                value,
                expected: "0 (auto) or 1 (fallback)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Fallback => 1,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fallback => "fallback",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "auto" => Ok(Self::Auto),
            "1" | "fallback" => Ok(Self::Fallback),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid edid_mode '{s}' (expected auto or fallback)"
            ))),
        }
    }
}

impl fmt::Display for EdidMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Runtime EDID / HPD action for HID `0xA0 0x05` (`CFG_SUB_EDID_CMD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum EdidRuntimeAction {
    /// Restore compiled fallback EDID and re-enable TX auto-DDC (`edid_runtime_override = 0`).
    Restore = 0,
    /// Validate `XRAM_EDID_STAGE` (`0x2100..=0x21FF`), commit to EDID RAM, and pulse HPD.
    Commit = 1,
    /// Re-pulse HDMI RX HPD while keeping the currently active EDID.
    HpdPulse = 2,
}

impl EdidRuntimeAction {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Restore),
            1 => Some(Self::Commit),
            2 => Some(Self::HpdPulse),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Restore => "restore",
            Self::Commit => "commit",
            Self::HpdPulse => "hpd_pulse",
        }
    }
}

impl fmt::Display for EdidRuntimeAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Runtime hardware AV test pattern generator mode for HID `0xA0 0x09` (`CFG_SUB_TESTGEN`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TestgenMode {
    #[default]
    Off = 0,
    Smpte = 1,
    Checker = 2,
    Ramp = 3,
    Avsync = 4,
}

impl TestgenMode {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Smpte,
        Self::Checker,
        Self::Ramp,
        Self::Avsync,
    ];

    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Off),
            1 => Some(Self::Smpte),
            2 => Some(Self::Checker),
            3 => Some(Self::Ramp),
            4 => Some(Self::Avsync),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Smpte => "smpte",
            Self::Checker => "checker",
            Self::Ramp => "ramp",
            Self::Avsync => "avsync",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "none" => Ok(Self::Off),
            "1" | "smpte" | "bars" => Ok(Self::Smpte),
            "2" | "checker" | "sharpness" | "chroma" => Ok(Self::Checker),
            "3" | "ramp" | "gradient" => Ok(Self::Ramp),
            "4" | "avsync" | "av-sync" | "sync" => Ok(Self::Avsync),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid testgen mode '{s}' (expected off, smpte, checker, ramp, or avsync)"
            ))),
        }
    }
}

impl fmt::Display for TestgenMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Live SDRAM OSD banner action for HID `0xA0 0x0A` (`CFG_SUB_OSD_CMD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum OsdLiveAction {
    Status = 0,
    Begin = 1,
    Commit = 2,
    Clear = 3,
}

impl OsdLiveAction {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Status),
            1 => Some(Self::Begin),
            2 => Some(Self::Commit),
            3 => Some(Self::Clear),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Begin => "begin",
            Self::Commit => "commit",
            Self::Clear => "clear",
        }
    }
}

impl fmt::Display for OsdLiveAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// NVS persistence subcommand action for HID `0xA0 0x0B` (`CFG_SUB_NVS_CMD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum NvsAction {
    Status = 0,
    Save = 1,
    Reset = 2,
}

impl NvsAction {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Status),
            1 => Some(Self::Save),
            2 => Some(Self::Reset),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Save => "save",
            Self::Reset => "reset",
        }
    }
}

impl fmt::Display for NvsAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Execution state of the firmware NVS worker (`0xA0 0x0B` reply byte `[2]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NvsState {
    Idle,
    Pending,
    Busy,
    Unknown(u8),
}

impl NvsState {
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Idle,
            1 => Self::Pending,
            2 => Self::Busy,
            other => Self::Unknown(other),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Pending => 1,
            Self::Busy => 2,
            Self::Unknown(raw) => raw,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Pending => "pending",
            Self::Busy => "busy",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl fmt::Display for NvsState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unknown(raw) => write!(f, "unknown(0x{raw:02X})"),
            known => f.write_str(known.as_str()),
        }
    }
}

/// Last NVS worker error code (`0xA0 0x0B` reply byte `[3]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NvsErr {
    Ok,
    Recovery,
    FlashSize,
    CodecBusy,
    SpiFail,
    BadArg,
    Unknown(u8),
}

impl NvsErr {
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Ok,
            1 => Self::Recovery,
            2 => Self::FlashSize,
            3 => Self::CodecBusy,
            4 => Self::SpiFail,
            5 => Self::BadArg,
            other => Self::Unknown(other),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Recovery => 1,
            Self::FlashSize => 2,
            Self::CodecBusy => 3,
            Self::SpiFail => 4,
            Self::BadArg => 5,
            Self::Unknown(raw) => raw,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Recovery => "recovery",
            Self::FlashSize => "flash_size",
            Self::CodecBusy => "codec_busy",
            Self::SpiFail => "spi_fail",
            Self::BadArg => "bad_arg",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl fmt::Display for NvsErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unknown(raw) => write!(f, "unknown(0x{raw:02X})"),
            known => f.write_str(known.as_str()),
        }
    }
}

/// Convert a runtime EDID HPD hold duration in milliseconds (`100..=1000`) to 10 ms firmware ticks.
pub const fn edid_hold_ms_to_ticks(hold_ms: u16) -> Result<u8, ProtoError> {
    if hold_ms < EDID_HPD_HOLD_MIN_MS || hold_ms > EDID_HPD_HOLD_MAX_MS {
        return Err(ProtoError::InvalidEdidHoldMs(hold_ms));
    }
    let rounded = (hold_ms + 5) / 10;
    let ticks = if rounded < EDID_HPD_HOLD_MIN_TICKS as u16 {
        EDID_HPD_HOLD_MIN_TICKS
    } else if rounded > EDID_HPD_HOLD_MAX_TICKS as u16 {
        EDID_HPD_HOLD_MAX_TICKS
    } else {
        rounded as u8
    };
    Ok(ticks)
}

/// Hardware aspect-ratio scaling mode (`body[19]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectMode {
    #[default]
    Stretch = 0,
    Aspect = 1,
    /// No scaling: the source 1:1 in the top-left corner of the frame (V2).
    Native = 2,
}

impl AspectMode {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Stretch),
            1 => Ok(Self::Aspect),
            2 => Ok(Self::Native),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "aspect_mode",
                value,
                expected: "0 (stretch), 1 (aspect) or 2 (native)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Stretch => 0,
            Self::Aspect => 1,
            Self::Native => 2,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stretch => "stretch",
            Self::Aspect => "aspect",
            Self::Native => "native",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "stretch" => Ok(Self::Stretch),
            "1" | "aspect" => Ok(Self::Aspect),
            "2" | "native" => Ok(Self::Native),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid aspect_mode '{s}' (expected stretch, aspect or native)"
            ))),
        }
    }
}

impl fmt::Display for AspectMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Hardware deinterlacer mode (`body[20]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeinterlaceMode {
    #[default]
    Auto = 0,
    Bypass = 1,
}

impl DeinterlaceMode {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Auto),
            1 => Ok(Self::Bypass),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "deinterlace",
                value,
                expected: "0 (auto) or 1 (bypass)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Bypass => 1,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Bypass => "bypass",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "auto" => Ok(Self::Auto),
            "1" | "bypass" => Ok(Self::Bypass),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid deinterlace '{s}' (expected auto or bypass)"
            ))),
        }
    }
}

impl fmt::Display for DeinterlaceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Full-to-limited RGB range conversion policy (`body[21]`, V2 `0xF039[4]` / V3 `0xF135[0]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RgbLimitMode {
    #[default]
    Auto = 0,
    Off = 1,
    On = 2,
}

impl RgbLimitMode {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Auto),
            1 => Ok(Self::Off),
            2 => Ok(Self::On),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "rgb_limit",
                value,
                expected: "0 (auto), 1 (off), or 2 (on)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Off => 1,
            Self::On => 2,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Off => "off",
            Self::On => "on",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "auto" => Ok(Self::Auto),
            "1" | "off" | "full" | "false" => Ok(Self::Off),
            "2" | "on" | "limited" | "true" => Ok(Self::On),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid rgb_limit '{s}' (expected auto, off, or on)"
            ))),
        }
    }
}

impl fmt::Display for RgbLimitMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Low-latency single-buffer / genlock policy (`body[22]`, `0=auto, 1=genlock`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LowLatencyMode {
    #[default]
    Auto = 0,
    Genlock = 1,
}

impl LowLatencyMode {
    pub const fn from_raw(raw: u8) -> Result<Self, ProtoError> {
        match raw {
            0 => Ok(Self::Auto),
            1 => Ok(Self::Genlock),
            value => Err(ProtoError::InvalidOpenCfgValue {
                key: "low_latency",
                value,
                expected: "0 (auto) or 1 (genlock)",
            }),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Genlock => 1,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Genlock => "genlock",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, ProtoError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "0" | "auto" | "off" | "false" => Ok(Self::Auto),
            "1" | "genlock" | "on" | "true" => Ok(Self::Genlock),
            _ => Err(ProtoError::InvalidMscf(format!(
                "invalid low_latency '{s}' (expected auto or genlock)"
            ))),
        }
    }
}

impl fmt::Display for LowLatencyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Runtime-mutable policy key (`key_id` `0..=10` or `19..=22`, matching `body` byte offsets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CfgKey {
    NosigMode = 0,
    RawBypassMode = 1,
    Sharpness = 2,
    MjpegQDefault = 3,
    MjpegVehcMode = 4,
    SpdifOutMode = 5,
    EdidMode = 6,
    PuBrightness = 7,
    PuContrast = 8,
    PuHue = 9,
    PuSaturation = 10,
    AspectMode = 19,
    Deinterlace = 20,
    RgbLimit = 21,
    LowLatency = 22,
}

impl CfgKey {
    pub const ALL: [Self; 15] = [
        Self::NosigMode,
        Self::RawBypassMode,
        Self::Sharpness,
        Self::MjpegQDefault,
        Self::MjpegVehcMode,
        Self::SpdifOutMode,
        Self::EdidMode,
        Self::PuBrightness,
        Self::PuContrast,
        Self::PuHue,
        Self::PuSaturation,
        Self::AspectMode,
        Self::Deinterlace,
        Self::RgbLimit,
        Self::LowLatency,
    ];

    pub const fn id(self) -> u8 {
        self as u8
    }

    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::NosigMode),
            1 => Some(Self::RawBypassMode),
            2 => Some(Self::Sharpness),
            3 => Some(Self::MjpegQDefault),
            4 => Some(Self::MjpegVehcMode),
            5 => Some(Self::SpdifOutMode),
            6 => Some(Self::EdidMode),
            7 => Some(Self::PuBrightness),
            8 => Some(Self::PuContrast),
            9 => Some(Self::PuHue),
            10 => Some(Self::PuSaturation),
            19 => Some(Self::AspectMode),
            20 => Some(Self::Deinterlace),
            21 => Some(Self::RgbLimit),
            22 => Some(Self::LowLatency),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::NosigMode => "nosig_mode",
            Self::RawBypassMode => "raw_bypass_mode",
            Self::Sharpness => "sharpness",
            Self::MjpegQDefault => "mjpeg_q_default",
            Self::MjpegVehcMode => "mjpeg_vehc_mode",
            Self::SpdifOutMode => "spdif_out_mode",
            Self::EdidMode => "edid_mode",
            Self::PuBrightness => "pu_brightness",
            Self::PuContrast => "pu_contrast",
            Self::PuHue => "pu_hue",
            Self::PuSaturation => "pu_saturation",
            Self::AspectMode => "aspect_mode",
            Self::Deinterlace => "deinterlace",
            Self::RgbLimit => "rgb_limit",
            Self::LowLatency => "low_latency",
        }
    }

    pub fn parse_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nosig_mode" | "nosig-mode" | "nosig" => Some(Self::NosigMode),
            "raw_bypass_mode" | "raw-bypass-mode" | "raw_bypass" | "raw-bypass" => {
                Some(Self::RawBypassMode)
            }
            "sharpness" => Some(Self::Sharpness),
            "mjpeg_q_default" | "mjpeg-q-default" | "mjpeg_q" | "mjpeg-q" => {
                Some(Self::MjpegQDefault)
            }
            "mjpeg_vehc_mode" | "mjpeg-vehc-mode" | "mjpeg_vehc" | "mjpeg-vehc" => {
                Some(Self::MjpegVehcMode)
            }
            "spdif_out_mode" | "spdif-out-mode" | "spdif_out" | "spdif-out" => {
                Some(Self::SpdifOutMode)
            }
            "edid_mode" | "edid-mode" => Some(Self::EdidMode),
            "pu_brightness" | "pu-brightness" | "brightness" => Some(Self::PuBrightness),
            "pu_contrast" | "pu-contrast" | "contrast" => Some(Self::PuContrast),
            "pu_hue" | "pu-hue" | "hue" => Some(Self::PuHue),
            "pu_saturation" | "pu-saturation" | "saturation" => Some(Self::PuSaturation),
            "aspect_mode" | "aspect-mode" | "aspect" => Some(Self::AspectMode),
            "deinterlace" | "deinterlace_mode" | "deinterlace-mode" | "deint" => {
                Some(Self::Deinterlace)
            }
            "rgb_limit" | "rgb-limit" => Some(Self::RgbLimit),
            "low_latency" | "low-latency" | "genlock" => Some(Self::LowLatency),
            _ => None,
        }
    }

    pub fn validate_raw_value(self, value: u8) -> Result<(), ProtoError> {
        match self {
            Self::NosigMode => {
                let _ = NosigMode::from_raw(value)?;
                Ok(())
            }
            Self::RawBypassMode => {
                if value <= 3 {
                    Ok(())
                } else {
                    Err(ProtoError::InvalidOpenCfgValue {
                        key: "raw_bypass_mode",
                        value,
                        expected: "0..=3",
                    })
                }
            }
            Self::Sharpness => {
                if value <= 1 {
                    Ok(())
                } else {
                    Err(ProtoError::InvalidOpenCfgValue {
                        key: "sharpness",
                        value,
                        expected: "0 (false) or 1 (true)",
                    })
                }
            }
            Self::MjpegQDefault => {
                let _ = MjpegQDefault::from_raw(value)?;
                Ok(())
            }
            Self::MjpegVehcMode => {
                let _ = MjpegVehcMode::from_raw(value)?;
                Ok(())
            }
            Self::SpdifOutMode => {
                if value <= 1 {
                    Ok(())
                } else {
                    Err(ProtoError::InvalidOpenCfgValue {
                        key: "spdif_out_mode",
                        value,
                        expected: "0 (false) or 1 (true)",
                    })
                }
            }
            Self::EdidMode => {
                let _ = EdidMode::from_raw(value)?;
                Ok(())
            }
            Self::PuBrightness | Self::PuContrast | Self::PuHue | Self::PuSaturation => {
                if value <= 100 {
                    Ok(())
                } else {
                    Err(ProtoError::InvalidOpenCfgValue {
                        key: self.name(),
                        value,
                        expected: "0..=100",
                    })
                }
            }
            Self::AspectMode => {
                let _ = AspectMode::from_raw(value)?;
                Ok(())
            }
            Self::Deinterlace => {
                let _ = DeinterlaceMode::from_raw(value)?;
                Ok(())
            }
            Self::RgbLimit => {
                let _ = RgbLimitMode::from_raw(value)?;
                Ok(())
            }
            Self::LowLatency => {
                let _ = LowLatencyMode::from_raw(value)?;
                Ok(())
            }
        }
    }

    pub fn parse_value(self, s: &str) -> Result<u8, ProtoError> {
        match self {
            Self::NosigMode => Ok(NosigMode::parse_str(s)?.to_raw()),
            Self::RawBypassMode => {
                let v = s.trim().parse::<u8>().map_err(|_| {
                    ProtoError::InvalidMscf(format!(
                        "invalid raw_bypass_mode '{s}' (expected 0..=3)"
                    ))
                })?;
                self.validate_raw_value(v)?;
                Ok(v)
            }
            Self::Sharpness => parse_bool_str("sharpness", s).map(u8::from),
            Self::MjpegQDefault => Ok(MjpegQDefault::parse_str(s)?.to_raw()),
            Self::MjpegVehcMode => Ok(MjpegVehcMode::parse_str(s)?.to_raw()),
            Self::SpdifOutMode => parse_bool_str("spdif_out_mode", s).map(u8::from),
            Self::EdidMode => Ok(EdidMode::parse_str(s)?.to_raw()),
            Self::PuBrightness | Self::PuContrast | Self::PuHue | Self::PuSaturation => {
                let v = s.trim().parse::<u8>().map_err(|_| {
                    ProtoError::InvalidMscf(format!(
                        "invalid {} '{s}' (expected 0..=100)",
                        self.name()
                    ))
                })?;
                self.validate_raw_value(v)?;
                Ok(v)
            }
            Self::AspectMode => Ok(AspectMode::parse_str(s)?.to_raw()),
            Self::Deinterlace => Ok(DeinterlaceMode::parse_str(s)?.to_raw()),
            Self::RgbLimit => Ok(RgbLimitMode::parse_str(s)?.to_raw()),
            Self::LowLatency => Ok(LowLatencyMode::parse_str(s)?.to_raw()),
        }
    }

    pub fn format_raw_value(self, raw: u8) -> String {
        match self {
            Self::NosigMode => NosigMode::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
            Self::RawBypassMode => raw.to_string(),
            Self::Sharpness | Self::SpdifOutMode => match raw {
                0 => "false".into(),
                1 => "true".into(),
                _ => format!("invalid({raw})"),
            },
            Self::MjpegQDefault => MjpegQDefault::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
            Self::MjpegVehcMode => MjpegVehcMode::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
            Self::EdidMode => EdidMode::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
            Self::PuBrightness | Self::PuContrast | Self::PuHue | Self::PuSaturation => {
                raw.to_string()
            }
            Self::AspectMode => AspectMode::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
            Self::Deinterlace => DeinterlaceMode::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
            Self::RgbLimit => RgbLimitMode::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
            Self::LowLatency => LowLatencyMode::from_raw(raw)
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|_| format!("invalid({raw})")),
        }
    }

    pub const fn get_raw(self, body: &MscfBody) -> u8 {
        match self {
            Self::NosigMode => body.nosig_mode.to_raw(),
            Self::RawBypassMode => body.raw_bypass_mode,
            Self::Sharpness => body.sharpness as u8,
            Self::MjpegQDefault => body.mjpeg_q_default.to_raw(),
            Self::MjpegVehcMode => body.mjpeg_vehc_mode.to_raw(),
            Self::SpdifOutMode => body.spdif_out_mode as u8,
            Self::EdidMode => body.edid_mode.to_raw(),
            Self::PuBrightness => body.pu_def[0],
            Self::PuContrast => body.pu_def[1],
            Self::PuHue => body.pu_def[2],
            Self::PuSaturation => body.pu_def[3],
            Self::AspectMode => body.aspect_mode.to_raw(),
            Self::Deinterlace => body.deinterlace.to_raw(),
            Self::RgbLimit => body.rgb_limit.to_raw(),
            Self::LowLatency => body.low_latency.to_raw(),
        }
    }

    pub fn set_raw(self, body: &mut MscfBody, raw: u8) -> Result<(), ProtoError> {
        self.validate_raw_value(raw)?;
        match self {
            Self::NosigMode => body.nosig_mode = NosigMode::from_raw(raw)?,
            Self::RawBypassMode => body.raw_bypass_mode = raw,
            Self::Sharpness => body.sharpness = raw != 0,
            Self::MjpegQDefault => body.mjpeg_q_default = MjpegQDefault::from_raw(raw)?,
            Self::MjpegVehcMode => body.mjpeg_vehc_mode = MjpegVehcMode::from_raw(raw)?,
            Self::SpdifOutMode => body.spdif_out_mode = raw != 0,
            Self::EdidMode => body.edid_mode = EdidMode::from_raw(raw)?,
            Self::PuBrightness => body.pu_def[0] = raw,
            Self::PuContrast => body.pu_def[1] = raw,
            Self::PuHue => body.pu_def[2] = raw,
            Self::PuSaturation => body.pu_def[3] = raw,
            Self::AspectMode => body.aspect_mode = AspectMode::from_raw(raw)?,
            Self::Deinterlace => body.deinterlace = DeinterlaceMode::from_raw(raw)?,
            Self::RgbLimit => body.rgb_limit = RgbLimitMode::from_raw(raw)?,
            Self::LowLatency => body.low_latency = LowLatencyMode::from_raw(raw)?,
        }
        Ok(())
    }
}

impl fmt::Display for CfgKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

pub fn parse_bool_str(key: &'static str, s: &str) -> Result<bool, ProtoError> {
    match s.trim().to_ascii_lowercase().as_str() {
        "0" | "false" | "off" | "no" => Ok(false),
        "1" | "true" | "on" | "yes" => Ok(true),
        _ => Err(ProtoError::InvalidMscf(format!(
            "invalid {key} '{s}' (expected true/false, on/off, or 1/0)"
        ))),
    }
}

/// Validate a raw `key_id` (`0..=10` or `19..=22`) and value byte before transmitting `0xA0 0x03`.
pub fn validate_cfg_key_value(key_id: u8, val: u8) -> Result<CfgKey, ProtoError> {
    let key = CfgKey::from_id(key_id).ok_or(ProtoError::InvalidOpenCfgKey(key_id))?;
    key.validate_raw_value(val)?;
    Ok(key)
}

/// Mutable 24-byte policy body (`MSCF` bytes `[22..46]`, mirrored in firmware `__xdata cfg_live`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MscfBody {
    pub nosig_mode: NosigMode,
    pub raw_bypass_mode: u8,
    pub sharpness: bool,
    pub mjpeg_q_default: MjpegQDefault,
    pub mjpeg_vehc_mode: MjpegVehcMode,
    pub spdif_out_mode: bool,
    pub edid_mode: EdidMode,
    pub pu_def: [u8; 4],
    pub serial_override: Option<String>,
    #[serde(default)]
    pub aspect_mode: AspectMode,
    #[serde(default)]
    pub deinterlace: DeinterlaceMode,
    #[serde(default)]
    pub rgb_limit: RgbLimitMode,
    #[serde(default)]
    pub low_latency: LowLatencyMode,
    pub reserved: [u8; MSCF_BODY_RESERVED_LEN],
}

impl Default for MscfBody {
    fn default() -> Self {
        Self {
            nosig_mode: NosigMode::Colorbar,
            raw_bypass_mode: 0,
            sharpness: false,
            mjpeg_q_default: MjpegQDefault::Auto,
            mjpeg_vehc_mode: MjpegVehcMode::Neutral,
            spdif_out_mode: false,
            edid_mode: EdidMode::Auto,
            pu_def: [50, 50, 50, 50],
            serial_override: None,
            aspect_mode: AspectMode::Stretch,
            deinterlace: DeinterlaceMode::Auto,
            rgb_limit: RgbLimitMode::Auto,
            low_latency: LowLatencyMode::Auto,
            reserved: [0u8; MSCF_BODY_RESERVED_LEN],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgDiffEntry {
    pub key: String,
    pub live: String,
    pub default: String,
}

impl MscfBody {
    /// Decode and strictly validate a 24-byte `MSCF` policy body.
    pub fn from_bytes(raw: &[u8; MSCF_BODY_LEN]) -> Result<Self, ProtoError> {
        let nosig_mode = NosigMode::from_raw(raw[0])?;
        let raw_bypass_mode = raw[1];
        CfgKey::RawBypassMode.validate_raw_value(raw_bypass_mode)?;
        CfgKey::Sharpness.validate_raw_value(raw[2])?;
        let sharpness = raw[2] != 0;
        let mjpeg_q_default = MjpegQDefault::from_raw(raw[3])?;
        let mjpeg_vehc_mode = MjpegVehcMode::from_raw(raw[4])?;
        CfgKey::SpdifOutMode.validate_raw_value(raw[5])?;
        let spdif_out_mode = raw[5] != 0;
        let edid_mode = EdidMode::from_raw(raw[6])?;

        let pu_def = [raw[7], raw[8], raw[9], raw[10]];
        for (idx, &v) in pu_def.iter().enumerate() {
            let key = CfgKey::from_id(7 + idx as u8).expect("PU key id");
            key.validate_raw_value(v)?;
        }

        let serial_slice = &raw[11..19];
        let serial_override = if serial_slice == [0xFF; MSCF_SERIAL_LEN] {
            None
        } else if serial_slice.iter().all(u8::is_ascii_digit) {
            let s = std::str::from_utf8(serial_slice)
                .expect("ASCII digits are valid UTF-8")
                .to_string();
            Some(s)
        } else {
            return Err(ProtoError::InvalidMscf(format!(
                "invalid serial_override bytes {:02X?} (expected 8 ASCII digits or 0xFFx8)",
                serial_slice
            )));
        };

        let aspect_mode = AspectMode::from_raw(raw[19])?;
        let deinterlace = DeinterlaceMode::from_raw(raw[20])?;
        let rgb_limit = RgbLimitMode::from_raw(raw[21])?;
        let low_latency = LowLatencyMode::from_raw(raw[22])?;

        let mut reserved = [0u8; MSCF_BODY_RESERVED_LEN];
        reserved.copy_from_slice(&raw[23..24]);

        Ok(Self {
            nosig_mode,
            raw_bypass_mode,
            sharpness,
            mjpeg_q_default,
            mjpeg_vehc_mode,
            spdif_out_mode,
            edid_mode,
            pu_def,
            serial_override,
            aspect_mode,
            deinterlace,
            rgb_limit,
            low_latency,
            reserved,
        })
    }

    pub fn validate(&self) -> Result<(), ProtoError> {
        CfgKey::RawBypassMode.validate_raw_value(self.raw_bypass_mode)?;
        for (idx, &v) in self.pu_def.iter().enumerate() {
            let key = CfgKey::from_id(7 + idx as u8).expect("PU key id");
            key.validate_raw_value(v)?;
        }
        if let Some(ref ser) = self.serial_override {
            validate_serial_digits(ser)?;
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<[u8; MSCF_BODY_LEN], ProtoError> {
        self.validate()?;
        let mut out = [0u8; MSCF_BODY_LEN];
        out[0] = self.nosig_mode.to_raw();
        out[1] = self.raw_bypass_mode;
        out[2] = u8::from(self.sharpness);
        out[3] = self.mjpeg_q_default.to_raw();
        out[4] = self.mjpeg_vehc_mode.to_raw();
        out[5] = u8::from(self.spdif_out_mode);
        out[6] = self.edid_mode.to_raw();
        out[7..11].copy_from_slice(&self.pu_def);
        if let Some(ref ser) = self.serial_override {
            out[11..19].copy_from_slice(ser.as_bytes());
        } else {
            out[11..19].fill(0xFF);
        }
        out[19] = self.aspect_mode.to_raw();
        out[20] = self.deinterlace.to_raw();
        out[21] = self.rgb_limit.to_raw();
        out[22] = self.low_latency.to_raw();
        out[23..24].copy_from_slice(&self.reserved);
        Ok(out)
    }

    pub fn to_full_profile(&self) -> MscfProfile {
        MscfProfile {
            vid: None,
            pid: None,
            video_name: None,
            audio_name: None,
            serial: Some(
                self.serial_override
                    .clone()
                    .unwrap_or_else(|| "auto".to_string()),
            ),
            nosig_mode: Some(self.nosig_mode),
            raw_bypass_mode: Some(self.raw_bypass_mode),
            sharpness: Some(self.sharpness),
            mjpeg_q_default: Some(self.mjpeg_q_default),
            mjpeg_vehc_mode: Some(self.mjpeg_vehc_mode),
            spdif_out_mode: Some(self.spdif_out_mode),
            edid_mode: Some(self.edid_mode),
            pu_def: Some(self.pu_def),
            aspect_mode: Some(self.aspect_mode),
            deinterlace: Some(self.deinterlace),
            rgb_limit: Some(self.rgb_limit),
            low_latency: Some(self.low_latency),
        }
    }

    /// Export ONLY policy keys that differ from `default` (Betaflight `diff` style).
    pub fn diff_profile(&self, default: &Self) -> MscfProfile {
        MscfProfile {
            vid: None,
            pid: None,
            video_name: None,
            audio_name: None,
            serial: if self.serial_override != default.serial_override {
                Some(
                    self.serial_override
                        .clone()
                        .unwrap_or_else(|| "auto".to_string()),
                )
            } else {
                None
            },
            nosig_mode: (self.nosig_mode != default.nosig_mode).then_some(self.nosig_mode),
            raw_bypass_mode: (self.raw_bypass_mode != default.raw_bypass_mode)
                .then_some(self.raw_bypass_mode),
            sharpness: (self.sharpness != default.sharpness).then_some(self.sharpness),
            mjpeg_q_default: (self.mjpeg_q_default != default.mjpeg_q_default)
                .then_some(self.mjpeg_q_default),
            mjpeg_vehc_mode: (self.mjpeg_vehc_mode != default.mjpeg_vehc_mode)
                .then_some(self.mjpeg_vehc_mode),
            spdif_out_mode: (self.spdif_out_mode != default.spdif_out_mode)
                .then_some(self.spdif_out_mode),
            edid_mode: (self.edid_mode != default.edid_mode).then_some(self.edid_mode),
            pu_def: (self.pu_def != default.pu_def).then_some(self.pu_def),
            aspect_mode: (self.aspect_mode != default.aspect_mode).then_some(self.aspect_mode),
            deinterlace: (self.deinterlace != default.deinterlace).then_some(self.deinterlace),
            rgb_limit: (self.rgb_limit != default.rgb_limit).then_some(self.rgb_limit),
            low_latency: (self.low_latency != default.low_latency).then_some(self.low_latency),
        }
    }

    pub fn diff_entries(&self, default: &Self) -> Vec<CfgDiffEntry> {
        let mut out = Vec::new();
        for key in CfgKey::ALL {
            let live_raw = key.get_raw(self);
            let def_raw = key.get_raw(default);
            if live_raw != def_raw {
                out.push(CfgDiffEntry {
                    key: key.name().to_string(),
                    live: key.format_raw_value(live_raw),
                    default: key.format_raw_value(def_raw),
                });
            }
        }
        if self.serial_override != default.serial_override {
            out.push(CfgDiffEntry {
                key: "serial".to_string(),
                live: self
                    .serial_override
                    .clone()
                    .unwrap_or_else(|| "auto".to_string()),
                default: default
                    .serial_override
                    .clone()
                    .unwrap_or_else(|| "auto".to_string()),
            });
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MscfBlob {
    pub schema_ver: u8,
    pub struct_len: u8,
    pub target_id: u8,
    pub target: MscfTarget,
    pub caps: MscfCaps,
    pub fw_ver: [u8; 3],
    pub policy_offset: u8,
    pub edid_code_addr: u16,
    pub edid_len: u16,
    pub meta_reserved: [u8; MSCF_META_RESERVED_LEN],
    pub body: MscfBody,
    pub stored_crc16: u16,
    pub computed_crc16: u16,
    pub crc_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_offset: Option<usize>,
}

impl MscfBlob {
    /// Parse a 48-byte `MSCF` struct, checking layout constants and computing CRC-16.
    ///
    /// Does not reject a CRC mismatch on its own (`crc_ok` reflects validity) so callers
    /// like `inspect` can report bad CRCs explicitly; `find_mscf_in_code` enforces `crc_ok`.
    pub fn from_bytes(raw: &[u8; MSCF_BLOB_LEN]) -> Result<Self, ProtoError> {
        if raw[0..4] != MSCF_MAGIC {
            return Err(ProtoError::InvalidMscf("missing MSCF magic".into()));
        }
        let schema_ver = raw[4];
        if schema_ver != MSCF_SCHEMA_VER {
            return Err(ProtoError::InvalidMscf(format!(
                "unsupported schema_ver {schema_ver} (expected {MSCF_SCHEMA_VER})"
            )));
        }
        let struct_len = raw[5];
        if usize::from(struct_len) != MSCF_BLOB_LEN {
            return Err(ProtoError::InvalidMscf(format!(
                "unexpected struct_len {struct_len} (expected {MSCF_BLOB_LEN})"
            )));
        }
        let target_id = raw[6];
        let cap_flags = raw[7];
        let fw_ver = [raw[8], raw[9], raw[10]];
        let policy_offset = raw[11];
        if policy_offset != MSCF_POLICY_OFFSET {
            return Err(ProtoError::InvalidMscf(format!(
                "unexpected policy_offset {policy_offset} (expected {MSCF_POLICY_OFFSET})"
            )));
        }
        let edid_code_addr = u16::from_le_bytes([raw[12], raw[13]]);
        let edid_len = u16::from_le_bytes([raw[14], raw[15]]);
        let mut meta_reserved = [0u8; MSCF_META_RESERVED_LEN];
        meta_reserved.copy_from_slice(&raw[16..22]);

        let mut body_raw = [0u8; MSCF_BODY_LEN];
        body_raw.copy_from_slice(&raw[22..46]);
        let body = MscfBody::from_bytes(&body_raw)?;

        let stored_crc16 = u16::from_le_bytes([raw[46], raw[47]]);
        let computed_crc16 = crc16_ccitt_false(&raw[0..46]);

        Ok(Self {
            schema_ver,
            struct_len,
            target_id,
            target: MscfTarget::from_raw(target_id),
            caps: MscfCaps::from_bits(cap_flags),
            fw_ver,
            policy_offset,
            edid_code_addr,
            edid_len,
            meta_reserved,
            body,
            stored_crc16,
            computed_crc16,
            crc_ok: stored_crc16 == computed_crc16,
            code_offset: None,
        })
    }

    /// Serialize into 48 bytes with a freshly computed CRC-16/CCITT-FALSE at `[46..48]`.
    pub fn to_bytes(&self) -> Result<[u8; MSCF_BLOB_LEN], ProtoError> {
        if self.schema_ver != MSCF_SCHEMA_VER {
            return Err(ProtoError::InvalidMscf(format!(
                "unsupported schema_ver {} (expected {MSCF_SCHEMA_VER})",
                self.schema_ver
            )));
        }
        if usize::from(self.struct_len) != MSCF_BLOB_LEN {
            return Err(ProtoError::InvalidMscf(format!(
                "unexpected struct_len {} (expected {MSCF_BLOB_LEN})",
                self.struct_len
            )));
        }
        if self.policy_offset != MSCF_POLICY_OFFSET {
            return Err(ProtoError::InvalidMscf(format!(
                "unexpected policy_offset {} (expected {MSCF_POLICY_OFFSET})",
                self.policy_offset
            )));
        }
        let body_bytes = self.body.to_bytes()?;
        let mut out = [0u8; MSCF_BLOB_LEN];
        out[0..4].copy_from_slice(&MSCF_MAGIC);
        out[4] = self.schema_ver;
        out[5] = self.struct_len;
        out[6] = self.target_id;
        out[7] = self.caps.to_bits();
        out[8..11].copy_from_slice(&self.fw_ver);
        out[11] = self.policy_offset;
        out[12..14].copy_from_slice(&self.edid_code_addr.to_le_bytes());
        out[14..16].copy_from_slice(&self.edid_len.to_le_bytes());
        out[16..22].copy_from_slice(&self.meta_reserved);
        out[22..46].copy_from_slice(&body_bytes);
        let crc = crc16_ccitt_false(&out[0..46]);
        out[46..48].copy_from_slice(&crc.to_le_bytes());
        Ok(out)
    }

    /// File offset of the embedded EDID inside a `3C C3` container (`0x30 + edid_code_addr`).
    pub const fn edid_file_offset(&self) -> Option<usize> {
        if self.edid_code_addr == 0 || self.edid_len == 0 {
            None
        } else {
            Some(HEADER_LEN + self.edid_code_addr as usize)
        }
    }
}

/// Find all `MSCF` magic positions in `code`, ignoring the V3 `B0:FFD0..FFFF` mirror region.
pub fn find_mscf_magic_positions(code: &[u8]) -> Vec<usize> {
    if code.len() < MSCF_MAGIC.len() {
        return Vec::new();
    }
    let is_v3 = code.len() == V3_BANKED_CODE_LEN;
    let mirror_end = V3_BANK0_MIRROR_DST + V3_MIRROR_LEN;
    code.windows(MSCF_MAGIC.len())
        .enumerate()
        .filter_map(|(i, w)| {
            if w != MSCF_MAGIC {
                return None;
            }
            if is_v3 && (V3_BANK0_MIRROR_DST..mirror_end).contains(&i) {
                return None;
            }
            Some(i)
        })
        .collect()
}

/// Locate the unique `MSCF` block in a raw SDCC `CODE` image, stamp `edid_code_addr` and
/// CRC-16/CCITT-FALSE, and validate layout bounds and embedded EDID header.
pub fn stamp_mscf_in_code(
    code: &mut [u8],
    edid_code_addr: u16,
    expected_mscf_addr: Option<usize>,
    v3: bool,
) -> Result<usize, ProtoError> {
    let matches = find_mscf_magic_positions(code);
    if matches.is_empty() {
        return Err(ProtoError::MscfNotFound);
    }
    if matches.len() != 1 {
        return Err(ProtoError::MscfDuplicate {
            count: matches.len(),
        });
    }

    let off = matches[0];
    let limit = if v3 { V3_HOME_END } else { code.len() };
    if off + MSCF_BLOB_LEN > limit {
        return Err(ProtoError::InvalidMscf(format!(
            "MSCF at 0x{off:04X}+{MSCF_BLOB_LEN} exceeds limit 0x{limit:04X}"
        )));
    }
    if let Some(exp) = expected_mscf_addr {
        if exp != off {
            return Err(ProtoError::InvalidMscf(format!(
                "MSCF offset 0x{off:04X} does not match .map _ms_cfg_default 0x{exp:04X}"
            )));
        }
    }

    let edid_off = usize::from(edid_code_addr);
    if edid_off + usize::from(MSCF_EDID_LEN) > limit {
        return Err(ProtoError::InvalidMscf(format!(
            "_fallback_edid at 0x{edid_off:04X}+{MSCF_EDID_LEN} exceeds limit 0x{limit:04X}"
        )));
    }
    if code[edid_off..edid_off + 8] != EDID_HEADER {
        return Err(ProtoError::InvalidMscf(format!(
            "bad EDID header at _fallback_edid 0x{edid_off:04X}"
        )));
    }

    let schema_ver = code[off + 4];
    let struct_len = code[off + 5];
    let policy_ofs = code[off + 11];
    let edid_len = u16::from_le_bytes([code[off + 14], code[off + 15]]);
    if schema_ver != MSCF_SCHEMA_VER
        || usize::from(struct_len) != MSCF_BLOB_LEN
        || policy_ofs != MSCF_POLICY_OFFSET
    {
        return Err(ProtoError::InvalidMscf(format!(
            "invalid MSCF header: schema={schema_ver} len={struct_len} policy_ofs={policy_ofs}"
        )));
    }
    if edid_len != MSCF_EDID_LEN {
        return Err(ProtoError::InvalidMscf(format!(
            "invalid MSCF edid_len={edid_len}, expected {MSCF_EDID_LEN}"
        )));
    }

    code[off + 12..off + 14].copy_from_slice(&edid_code_addr.to_le_bytes());
    let crc = crc16_ccitt_false(&code[off..off + 46]);
    code[off + 46..off + 48].copy_from_slice(&crc.to_le_bytes());
    Ok(off)
}

/// Locate the unique `MSCF` 48-byte block inside a firmware `CODE` payload and verify its CRC-16.
///
/// On V3 banked images (`code.len() == 0x18000`), ignores the mirrored `B0:FFD0..FFFF`
/// (`0xFFD0..0x10000`) copy of `C:7FD0..7FFF`.
///
/// Enforces:
/// - `0` occurrences -> `Ok(None)`
/// - `>1` occurrences -> `Err(ProtoError::MscfDuplicate { count })`
/// - `1` occurrence -> validates structure + body ranges + `crc16`, returning `Ok(Some((offset, blob)))`.
pub fn find_mscf_in_code(code: &[u8]) -> Result<Option<(usize, MscfBlob)>, ProtoError> {
    let positions = find_mscf_magic_positions(code);

    if positions.is_empty() {
        return Ok(None);
    }
    if positions.len() > 1 {
        return Err(ProtoError::MscfDuplicate {
            count: positions.len(),
        });
    }

    let pos = positions[0];
    let slice = code
        .get(pos..pos + MSCF_BLOB_LEN)
        .ok_or_else(|| ProtoError::InvalidMscf("MSCF block extends past end of code".into()))?;
    let arr: [u8; MSCF_BLOB_LEN] = slice.try_into().expect("48-byte MSCF slice");
    let mut blob = MscfBlob::from_bytes(&arr)?;
    blob.code_offset = Some(pos);
    if !blob.crc_ok {
        return Err(ProtoError::MscfBadCrc {
            stored: blob.stored_crc16,
            computed: blob.computed_crc16,
        });
    }
    Ok(Some((pos, blob)))
}

/// Best-effort `MSCF` inspector for `image::parse_image`.
///
/// Returns `Some(blob)` (including `crc_ok == false` when an unmistakable `MSCF` block has a
/// corrupted CRC) while returning `None` on stock firmware without `MSCF`.
pub(crate) fn inspect_mscf_in_code(code: &[u8]) -> Option<MscfBlob> {
    match find_mscf_in_code(code) {
        Ok(Some((_, blob))) => Some(blob),
        Err(ProtoError::MscfBadCrc { .. }) => {
            let pos = *find_mscf_magic_positions(code).first()?;
            let slice = code.get(pos..pos + MSCF_BLOB_LEN)?;
            let arr: [u8; MSCF_BLOB_LEN] = slice.try_into().ok()?;
            let mut blob = MscfBlob::from_bytes(&arr).ok()?;
            blob.code_offset = Some(pos);
            Some(blob)
        }
        _ => None,
    }
}

/// Serde helper for `Option<u16>` that accepts either a hex string (`"0x345F"` / `"345f"`)
/// or an integer (`0x345f` in TOML / `13407` in JSON), and serializes as `"0xXXXX"`.
mod opt_u16_hex_or_int {
    use super::*;
    use serde::de::{self, Visitor};

    pub fn serialize<S>(val: &Option<u16>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match val {
            Some(v) => serializer.serialize_str(&format!("0x{v:04X}")),
            None => serializer.serialize_none(),
        }
    }

    struct InnerVisitor;

    impl Visitor<'_> for InnerVisitor {
        type Value = u16;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a 16-bit integer or hex string like \"0x345F\"")
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            u16::try_from(v).map_err(|_| E::custom(format!("u16 out of range: {v}")))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            u16::try_from(v).map_err(|_| E::custom(format!("u16 out of range: {v}")))
        }

        fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
            let trimmed = s.trim();
            let hex = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
                .unwrap_or(trimmed);
            u16::from_str_radix(hex, 16)
                .map_err(|e| E::custom(format!("invalid hex u16 '{s}': {e}")))
        }
    }

    struct OptVisitor;

    impl<'de> Visitor<'de> for OptVisitor {
        type Value = Option<u16>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an optional 16-bit integer or hex string")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_any(InnerVisitor).map(Some)
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            InnerVisitor.visit_u64(v).map(Some)
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            InnerVisitor.visit_i64(v).map(Some)
        }

        fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
            InnerVisitor.visit_str(s).map(Some)
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<u16>, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(OptVisitor)
    }
}

/// Declarative JSON/TOML configuration profile shared by `ms213xtool image patch` and `config export/import`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MscfProfile {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_u16_hex_or_int"
    )]
    pub vid: Option<u16>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_u16_hex_or_int"
    )]
    pub pid: Option<u16>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "video",
        alias = "video_str"
    )]
    pub video_name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "audio",
        alias = "audio_str"
    )]
    pub audio_name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "serial_override"
    )]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nosig_mode: Option<NosigMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_bypass_mode: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mjpeg_q_default: Option<MjpegQDefault>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mjpeg_vehc_mode: Option<MjpegVehcMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spdif_out_mode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edid_mode: Option<EdidMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pu_def: Option<[u8; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_mode: Option<AspectMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deinterlace: Option<DeinterlaceMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgb_limit: Option<RgbLimitMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_latency: Option<LowLatencyMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileFormat {
    Json,
    Toml,
}

impl ProfileFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.trim().to_ascii_lowercase().as_str() {
            "json" => Some(Self::Json),
            "toml" => Some(Self::Toml),
            _ => None,
        }
    }
}

fn validate_serial_digits(s: &str) -> Result<(), ProtoError> {
    if s.len() != MSCF_SERIAL_LEN || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ProtoError::InvalidMscf(format!(
            "serial must be exactly 8 ASCII digits or \"auto\" (got {s:?})"
        )));
    }
    Ok(())
}

/// Parse a `serial` override string: `"auto"` -> `None`, or 8 ASCII digits -> `Some(s)`.
pub fn parse_serial_override(s: &str) -> Result<Option<String>, ProtoError> {
    let trimmed = s.trim();
    if trimmed.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    validate_serial_digits(trimmed)?;
    Ok(Some(trimmed.to_string()))
}

/// Encode a `3C C3` 16-byte USB string slot (`""` clears to `[0xFF; 16]`; else 1..=15 printable ASCII).
pub fn encode_string_slot(value: &str) -> Result<[u8; 16], ProtoError> {
    let mut slot = [0xFFu8; 16];
    if value.is_empty() {
        return Ok(slot);
    }
    let bytes = value.as_bytes();
    if bytes.len() > 15 {
        return Err(ProtoError::InvalidMscf(format!(
            "USB string slot {value:?} exceeds maximum 15 ASCII characters"
        )));
    }
    if !bytes.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
        return Err(ProtoError::InvalidMscf(format!(
            "USB string slot {value:?} must contain only printable 7-bit ASCII (0x20..=0x7E)"
        )));
    }
    slot[0] = (bytes.len() + 1) as u8;
    slot[1..1 + bytes.len()].copy_from_slice(bytes);
    Ok(slot)
}

impl MscfProfile {
    pub fn from_json_str(s: &str) -> Result<Self, ProtoError> {
        let p: Self =
            serde_json::from_str(s).map_err(|e| ProtoError::ProfileParse(format!("JSON: {e}")))?;
        p.validate()?;
        Ok(p)
    }

    pub fn to_json_pretty(&self) -> Result<String, ProtoError> {
        self.validate()?;
        serde_json::to_string_pretty(self)
            .map_err(|e| ProtoError::ProfileParse(format!("JSON serialize: {e}")))
    }

    pub fn from_toml_str(s: &str) -> Result<Self, ProtoError> {
        let p: Self =
            toml::from_str(s).map_err(|e| ProtoError::ProfileParse(format!("TOML: {e}")))?;
        p.validate()?;
        Ok(p)
    }

    pub fn to_toml_string(&self) -> Result<String, ProtoError> {
        self.validate()?;
        toml::to_string_pretty(self)
            .map_err(|e| ProtoError::ProfileParse(format!("TOML serialize: {e}")))
    }

    pub fn parse_auto(content: &str, ext: Option<&str>) -> Result<Self, ProtoError> {
        if let Some(fmt) = ext.and_then(ProfileFormat::from_extension) {
            return match fmt {
                ProfileFormat::Json => Self::from_json_str(content),
                ProfileFormat::Toml => Self::from_toml_str(content),
            };
        }
        let trimmed = content.trim_start();
        if trimmed.starts_with('{') {
            Self::from_json_str(content)
        } else {
            Self::from_toml_str(content).or_else(|toml_err| {
                Self::from_json_str(content).map_err(|json_err| {
                    ProtoError::ProfileParse(format!(
                        "could not parse as TOML ({toml_err}) or JSON ({json_err})"
                    ))
                })
            })
        }
    }

    pub fn validate(&self) -> Result<(), ProtoError> {
        if let Some(ref v) = self.video_name {
            let _ = encode_string_slot(v)?;
        }
        if let Some(ref a) = self.audio_name {
            let _ = encode_string_slot(a)?;
        }
        if let Some(ref ser) = self.serial {
            let _ = parse_serial_override(ser)?;
        }
        if let Some(rb) = self.raw_bypass_mode {
            CfgKey::RawBypassMode.validate_raw_value(rb)?;
        }
        if let Some(pu) = self.pu_def {
            for (idx, &v) in pu.iter().enumerate() {
                let key = CfgKey::from_id(7 + idx as u8).expect("PU key id");
                key.validate_raw_value(v)?;
            }
        }
        Ok(())
    }

    pub fn merge_override(&mut self, overrides: &Self) {
        if overrides.vid.is_some() {
            self.vid = overrides.vid;
        }
        if overrides.pid.is_some() {
            self.pid = overrides.pid;
        }
        if overrides.video_name.is_some() {
            self.video_name = overrides.video_name.clone();
        }
        if overrides.audio_name.is_some() {
            self.audio_name = overrides.audio_name.clone();
        }
        if overrides.serial.is_some() {
            self.serial = overrides.serial.clone();
        }
        if overrides.nosig_mode.is_some() {
            self.nosig_mode = overrides.nosig_mode;
        }
        if overrides.raw_bypass_mode.is_some() {
            self.raw_bypass_mode = overrides.raw_bypass_mode;
        }
        if overrides.sharpness.is_some() {
            self.sharpness = overrides.sharpness;
        }
        if overrides.mjpeg_q_default.is_some() {
            self.mjpeg_q_default = overrides.mjpeg_q_default;
        }
        if overrides.mjpeg_vehc_mode.is_some() {
            self.mjpeg_vehc_mode = overrides.mjpeg_vehc_mode;
        }
        if overrides.spdif_out_mode.is_some() {
            self.spdif_out_mode = overrides.spdif_out_mode;
        }
        if overrides.edid_mode.is_some() {
            self.edid_mode = overrides.edid_mode;
        }
        if overrides.pu_def.is_some() {
            self.pu_def = overrides.pu_def;
        }
        if overrides.aspect_mode.is_some() {
            self.aspect_mode = overrides.aspect_mode;
        }
        if overrides.deinterlace.is_some() {
            self.deinterlace = overrides.deinterlace;
        }
        if overrides.rgb_limit.is_some() {
            self.rgb_limit = overrides.rgb_limit;
        }
        if overrides.low_latency.is_some() {
            self.low_latency = overrides.low_latency;
        }
    }

    /// Return the names of present fields that only take effect via offline `ms213xtool image patch`
    /// (`3C C3` header or `serial_override`) and cannot be applied over volatile RAM `0xA0`.
    pub fn header_only_field_names(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.vid.is_some() {
            out.push("vid");
        }
        if self.pid.is_some() {
            out.push("pid");
        }
        if self.video_name.is_some() {
            out.push("video_name");
        }
        if self.audio_name.is_some() {
            out.push("audio_name");
        }
        if self.serial.is_some() {
            out.push("serial");
        }
        out
    }

    /// Expand all present runtime-writable policy fields (`0..=10`, `19..=22`) into `(CfgKey, raw_u8)` pairs.
    pub fn policy_key_values(&self) -> Result<Vec<(CfgKey, u8)>, ProtoError> {
        self.validate()?;
        let mut pairs = Vec::new();
        if let Some(v) = self.nosig_mode {
            pairs.push((CfgKey::NosigMode, v.to_raw()));
        }
        if let Some(v) = self.raw_bypass_mode {
            pairs.push((CfgKey::RawBypassMode, v));
        }
        if let Some(v) = self.sharpness {
            pairs.push((CfgKey::Sharpness, u8::from(v)));
        }
        if let Some(v) = self.mjpeg_q_default {
            pairs.push((CfgKey::MjpegQDefault, v.to_raw()));
        }
        if let Some(v) = self.mjpeg_vehc_mode {
            pairs.push((CfgKey::MjpegVehcMode, v.to_raw()));
        }
        if let Some(v) = self.spdif_out_mode {
            pairs.push((CfgKey::SpdifOutMode, u8::from(v)));
        }
        if let Some(v) = self.edid_mode {
            pairs.push((CfgKey::EdidMode, v.to_raw()));
        }
        if let Some(pu) = self.pu_def {
            pairs.push((CfgKey::PuBrightness, pu[0]));
            pairs.push((CfgKey::PuContrast, pu[1]));
            pairs.push((CfgKey::PuHue, pu[2]));
            pairs.push((CfgKey::PuSaturation, pu[3]));
        }
        if let Some(v) = self.aspect_mode {
            pairs.push((CfgKey::AspectMode, v.to_raw()));
        }
        if let Some(v) = self.deinterlace {
            pairs.push((CfgKey::Deinterlace, v.to_raw()));
        }
        if let Some(v) = self.rgb_limit {
            pairs.push((CfgKey::RgbLimit, v.to_raw()));
        }
        if let Some(v) = self.low_latency {
            pairs.push((CfgKey::LowLatency, v.to_raw()));
        }
        Ok(pairs)
    }

    pub const fn is_empty(&self) -> bool {
        self.vid.is_none()
            && self.pid.is_none()
            && self.video_name.is_none()
            && self.audio_name.is_none()
            && self.serial.is_none()
            && self.nosig_mode.is_none()
            && self.raw_bypass_mode.is_none()
            && self.sharpness.is_none()
            && self.mjpeg_q_default.is_none()
            && self.mjpeg_vehc_mode.is_none()
            && self.spdif_out_mode.is_none()
            && self.edid_mode.is_none()
            && self.pu_def.is_none()
            && self.aspect_mode.is_none()
            && self.deinterlace.is_none()
            && self.rgb_limit.is_none()
            && self.low_latency.is_none()
    }
}

/// Built-in declarative configuration preset (for `ms213xtool config preset` and `ms213xtool image patch --preset`).
#[derive(Debug, Clone, Copy)]
pub struct ConfigPreset {
    pub name: &'static str,
    pub summary: &'static str,
    pub description: &'static str,
    profile_fn: fn() -> MscfProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigPresetInfo {
    pub name: &'static str,
    pub summary: &'static str,
    pub description: &'static str,
    pub profile: MscfProfile,
}

impl ConfigPreset {
    pub fn profile(&self) -> MscfProfile {
        (self.profile_fn)()
    }

    pub fn info(&self) -> ConfigPresetInfo {
        ConfigPresetInfo {
            name: self.name,
            summary: self.summary,
            description: self.description,
            profile: self.profile(),
        }
    }
}

fn preset_hsdaoh_profile() -> MscfProfile {
    MscfProfile {
        nosig_mode: Some(NosigMode::HoldStream),
        raw_bypass_mode: Some(3),
        sharpness: Some(false),
        edid_mode: Some(EdidMode::Fallback),
        pu_def: Some([50, 50, 50, 50]),
        deinterlace: Some(DeinterlaceMode::Bypass),
        ..Default::default()
    }
}

fn preset_default_profile() -> MscfProfile {
    MscfProfile {
        nosig_mode: Some(NosigMode::Colorbar),
        raw_bypass_mode: Some(0),
        sharpness: Some(false),
        mjpeg_q_default: Some(MjpegQDefault::Auto),
        mjpeg_vehc_mode: Some(MjpegVehcMode::Neutral),
        edid_mode: Some(EdidMode::Auto),
        pu_def: Some([50, 50, 50, 50]),
        deinterlace: Some(DeinterlaceMode::Auto),
        low_latency: Some(LowLatencyMode::Auto),
        ..Default::default()
    }
}

pub const CONFIG_PRESETS: &[ConfigPreset] = &[
    ConfigPreset {
        name: "hsdaoh",
        summary: "raw_bypass=3, sharpness=off, pu=50, nosig=hold_stream, edid=fallback, deinterlace=bypass",
        description: "Bit-exact raw HDMI data streaming (hsdaoh / SDR / digital data capture)",
        profile_fn: preset_hsdaoh_profile,
    },
    ConfigPreset {
        name: "default",
        summary: "raw_bypass=0, sharpness=off, pu=50, nosig=colorbar, edid=auto, deinterlace=auto, low_latency=auto",
        description: "Standard open-firmware capture defaults",
        profile_fn: preset_default_profile,
    },
];

pub fn find_config_preset(name: &str) -> Option<&'static ConfigPreset> {
    let needle = name.trim().to_ascii_lowercase();
    CONFIG_PRESETS.iter().find(|p| p.name == needle)
}

pub fn config_preset_names_csv() -> String {
    CONFIG_PRESETS
        .iter()
        .map(|p| p.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Strictly validate a 256-byte replacement EDID (header + both 128-byte block checksums).
pub fn validate_replacement_edid(edid: &[u8]) -> Result<EdidSummary, ProtoError> {
    if edid.len() != usize::from(MSCF_EDID_LEN) {
        return Err(ProtoError::InvalidEdid(
            "replacement EDID must be exactly 256 bytes",
        ));
    }
    if edid[0..8] != EDID_HEADER {
        return Err(ProtoError::InvalidEdid(
            "missing 8-byte EDID header (00 FF FF FF FF FF FF 00)",
        ));
    }
    if !block_checksum_valid(&edid[0..128]) {
        return Err(ProtoError::InvalidEdid(
            "EDID base block (bytes 0..128) checksum invalid",
        ));
    }
    if edid[126] > 1 {
        return Err(ProtoError::InvalidEdid(
            "replacement EDID supports at most 1 extension block (256 bytes max)",
        ));
    }
    if edid[126] == 1 && !block_checksum_valid(&edid[128..256]) {
        return Err(ProtoError::InvalidEdid(
            "EDID CTA-861 extension block (bytes 128..256) checksum invalid",
        ));
    }
    if edid[126] == 0 && edid[128..256].iter().any(|&b| b != 0) {
        return Err(ProtoError::InvalidEdid(
            "EDID declares 0 extension blocks but bytes 128..256 are non-zero",
        ));
    }
    parse_edid(edid)
}

/// Validate a 128-byte or 256-byte EDID for live runtime upload (`0x2100..=0x21FF` + `0xA0 0x05`).
///
/// Validates Block 0 header (`00 FF FF FF FF FF FF 00`) and mod-256 checksum, plus Block 1 checksum
/// when `blk0[126] >= 1`. Pads 128-byte base-only EDIDs to 256 bytes with a zeroed Block 1.
pub fn prepare_runtime_edid(
    edid: &[u8],
) -> Result<([u8; XRAM_EDID_STAGE_LEN], EdidSummary), ProtoError> {
    if edid.len() != 128 && edid.len() != XRAM_EDID_STAGE_LEN {
        return Err(ProtoError::InvalidEdid(
            "runtime EDID must be exactly 128 or 256 bytes",
        ));
    }
    if edid[0..8] != EDID_HEADER {
        return Err(ProtoError::InvalidEdid(
            "missing 8-byte EDID header (00 FF FF FF FF FF FF 00)",
        ));
    }
    if !block_checksum_valid(&edid[0..128]) {
        return Err(ProtoError::InvalidEdid(
            "EDID base block (bytes 0..128) checksum invalid",
        ));
    }
    let ext_count = edid[126];
    if ext_count > 1 {
        return Err(ProtoError::InvalidEdid(
            "runtime EDID supports at most 1 extension block (256 bytes max)",
        ));
    }

    let mut staged = [0u8; XRAM_EDID_STAGE_LEN];
    staged[0..128].copy_from_slice(&edid[0..128]);
    if edid.len() == 128 {
        if ext_count != 0 {
            return Err(ProtoError::InvalidEdid(
                "128-byte EDID declares an extension block; provide a full 256-byte EDID",
            ));
        }
    } else if ext_count >= 1 {
        if !block_checksum_valid(&edid[128..256]) {
            return Err(ProtoError::InvalidEdid(
                "EDID extension block (bytes 128..256) checksum invalid",
            ));
        }
        staged[128..256].copy_from_slice(&edid[128..256]);
    }

    let summary = parse_edid(&staged)?;
    Ok((staged, summary))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchRequest {
    pub profile: MscfProfile,
    pub edid: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchChange {
    pub field: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchOutput {
    pub container_kind: ContainerKind,
    pub file_size: usize,
    pub code_len: usize,
    pub v3_mirror_synced: bool,
    pub edid_patched: bool,
    pub edid_file_offset: Option<usize>,
    pub changes: Vec<PatchChange>,
    pub mscf_crc16: u16,
    pub header_sum: u16,
    pub code_sum: u16,
    pub report: ImageReport,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

fn format_opt_hex16(v: Option<u16>) -> String {
    v.map_or_else(|| "default (0xFFFF)".into(), |x| format!("0x{x:04X}"))
}

fn format_opt_str(v: Option<&str>) -> String {
    v.map_or_else(|| "unset".into(), |s| format!("{s:?}"))
}

fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    let a_end = a_start.saturating_add(a_len);
    let b_end = b_start.saturating_add(b_len);
    a_start < b_end && b_start < a_end
}

/// Strictly offline transformation of a valid V2/V3/V3b `3C C3` open-firmware image.
///
/// Validates container checksums, unique `MSCF` block + CRC-16, all profile ranges, capability
/// flags (`CAP_SPDIF_OUT`), and optional 256-byte EDID checksums before mutating any byte.
/// Synchronizes V3 `B0:FFD0..FFFF` from `C:7FD0..7FFF`, recomputes `MSCF crc16`, `hsum16`
/// (including header byte `0x0B`), and `csum16`, and preserves any tail bytes past the trailer
/// (V3b OSD slots, flash serials, or full flash padding).
pub fn patch_firmware_image(data: &[u8], req: &PatchRequest) -> Result<PatchOutput, ProtoError> {
    req.profile.validate()?;
    let edid_summary = match req.edid.as_deref() {
        Some(raw) => Some(validate_replacement_edid(raw)?),
        None => None,
    };

    let before_report = parse_image(data)?;
    if before_report.header.magic_class != MagicClass::SpiFlash3cC3 {
        return Err(ProtoError::UnsupportedPatchContainer(
            before_report.container_kind,
        ));
    }
    if !before_report.header_checksum_ok || !before_report.code_checksum_ok {
        return Err(ProtoError::CorruptInputImage {
            header_ok: before_report.header_checksum_ok,
            code_ok: before_report.code_checksum_ok,
        });
    }

    let code_slice = &data[HEADER_LEN..before_report.trailer_offset];
    let (mscf_code_off, mut mscf) =
        find_mscf_in_code(code_slice)?.ok_or(ProtoError::MscfNotFound)?;

    if req.profile.spdif_out_mode == Some(true) && !mscf.caps.spdif_out {
        return Err(ProtoError::InvalidMscf(
            "spdif_out_mode=true requires CAP_SPDIF_OUT (cap_flags bit 1) in target firmware"
                .into(),
        ));
    }
    if req.profile.edid_mode == Some(EdidMode::Fallback) && !mscf.caps.hdmi_tx {
        return Err(ProtoError::InvalidMscf(
            "edid_mode=fallback requires CAP_HDMI_TX (cap_flags bit 0) in target firmware".into(),
        ));
    }
    if matches!(
        req.profile.aspect_mode,
        Some(AspectMode::Aspect | AspectMode::Native)
    ) && !mscf.caps.aspect_mode
    {
        return Err(ProtoError::InvalidMscf(
            "aspect_mode=aspect/native requires CAP_ASPECT_MODE (cap_flags bit 7) in target firmware"
                .into(),
        ));
    }

    let is_v3 = before_report.code_len == V3_BANKED_CODE_LEN;

    let edid_code_off = if req.edid.is_some() {
        if mscf.edid_len != MSCF_EDID_LEN {
            return Err(ProtoError::InvalidMscf(format!(
                "firmware MSCF edid_len is {} (expected {MSCF_EDID_LEN})",
                mscf.edid_len
            )));
        }
        let off = usize::from(mscf.edid_code_addr);
        let max_edid_end = if is_v3 {
            V3_HOME_END
        } else {
            before_report.code_len
        };
        if off == 0 || off + usize::from(MSCF_EDID_LEN) > max_edid_end {
            return Err(ProtoError::InvalidMscf(format!(
                "MSCF edid_code_addr 0x{off:04X}+256 exceeds {} bound 0x{max_edid_end:X}",
                if is_v3 { "V3 HOME" } else { "code_len" }
            )));
        }
        if ranges_overlap(
            off,
            usize::from(MSCF_EDID_LEN),
            mscf_code_off,
            MSCF_BLOB_LEN,
        ) {
            return Err(ProtoError::InvalidMscf(
                "MSCF edid_code_addr overlaps MSCF config block".into(),
            ));
        }
        Some(off)
    } else {
        None
    };

    let mut out = data.to_vec();
    let mut changes = Vec::new();

    if let Some(vid) = req.profile.vid {
        let new_opt = (vid != 0xFFFF).then_some(vid);
        if before_report.header.vid != new_opt {
            changes.push(PatchChange {
                field: "vid".into(),
                before: format_opt_hex16(before_report.header.vid),
                after: format_opt_hex16(new_opt),
            });
        }
        out[0x04..0x06].copy_from_slice(&vid.to_be_bytes());
    }
    if let Some(pid) = req.profile.pid {
        let new_opt = (pid != 0xFFFF).then_some(pid);
        if before_report.header.pid != new_opt {
            changes.push(PatchChange {
                field: "pid".into(),
                before: format_opt_hex16(before_report.header.pid),
                after: format_opt_hex16(new_opt),
            });
        }
        out[0x06..0x08].copy_from_slice(&pid.to_be_bytes());
    }
    if let Some(ref vname) = req.profile.video_name {
        let slot = encode_string_slot(vname)?;
        let new_opt = (!vname.is_empty()).then_some(vname.as_str());
        if before_report.header.video_slot.value.as_deref() != new_opt {
            changes.push(PatchChange {
                field: "video_name".into(),
                before: format_opt_str(before_report.header.video_slot.value.as_deref()),
                after: format_opt_str(new_opt),
            });
        }
        out[0x10..0x20].copy_from_slice(&slot);
    }
    if let Some(ref aname) = req.profile.audio_name {
        let slot = encode_string_slot(aname)?;
        let new_opt = (!aname.is_empty()).then_some(aname.as_str());
        if before_report.header.audio_slot.value.as_deref() != new_opt {
            changes.push(PatchChange {
                field: "audio_name".into(),
                before: format_opt_str(before_report.header.audio_slot.value.as_deref()),
                after: format_opt_str(new_opt),
            });
        }
        out[0x20..0x30].copy_from_slice(&slot);
    }

    let before_body = mscf.body.clone();
    if let Some(v) = req.profile.nosig_mode {
        if before_body.nosig_mode != v {
            changes.push(PatchChange {
                field: "nosig_mode".into(),
                before: before_body.nosig_mode.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.nosig_mode = v;
    }
    if let Some(v) = req.profile.raw_bypass_mode {
        if before_body.raw_bypass_mode != v {
            changes.push(PatchChange {
                field: "raw_bypass_mode".into(),
                before: before_body.raw_bypass_mode.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.raw_bypass_mode = v;
    }
    if let Some(v) = req.profile.sharpness {
        if before_body.sharpness != v {
            changes.push(PatchChange {
                field: "sharpness".into(),
                before: before_body.sharpness.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.sharpness = v;
    }
    if let Some(v) = req.profile.mjpeg_q_default {
        if before_body.mjpeg_q_default != v {
            changes.push(PatchChange {
                field: "mjpeg_q_default".into(),
                before: before_body.mjpeg_q_default.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.mjpeg_q_default = v;
    }
    if let Some(v) = req.profile.mjpeg_vehc_mode {
        if before_body.mjpeg_vehc_mode != v {
            changes.push(PatchChange {
                field: "mjpeg_vehc_mode".into(),
                before: before_body.mjpeg_vehc_mode.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.mjpeg_vehc_mode = v;
    }
    if let Some(v) = req.profile.spdif_out_mode {
        if before_body.spdif_out_mode != v {
            changes.push(PatchChange {
                field: "spdif_out_mode".into(),
                before: before_body.spdif_out_mode.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.spdif_out_mode = v;
    }
    if let Some(v) = req.profile.edid_mode {
        if before_body.edid_mode != v {
            changes.push(PatchChange {
                field: "edid_mode".into(),
                before: before_body.edid_mode.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.edid_mode = v;
    }
    if let Some(pu) = req.profile.pu_def {
        if before_body.pu_def != pu {
            changes.push(PatchChange {
                field: "pu_def".into(),
                before: format!("{:?}", before_body.pu_def),
                after: format!("{pu:?}"),
            });
        }
        mscf.body.pu_def = pu;
    }
    if let Some(ref ser) = req.profile.serial {
        let parsed = parse_serial_override(ser)?;
        if before_body.serial_override != parsed {
            changes.push(PatchChange {
                field: "serial".into(),
                before: before_body
                    .serial_override
                    .clone()
                    .unwrap_or_else(|| "auto".into()),
                after: parsed.clone().unwrap_or_else(|| "auto".into()),
            });
        }
        mscf.body.serial_override = parsed;
    }
    if let Some(v) = req.profile.aspect_mode {
        if before_body.aspect_mode != v {
            changes.push(PatchChange {
                field: "aspect_mode".into(),
                before: before_body.aspect_mode.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.aspect_mode = v;
    }
    if let Some(v) = req.profile.deinterlace {
        if before_body.deinterlace != v {
            changes.push(PatchChange {
                field: "deinterlace".into(),
                before: before_body.deinterlace.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.deinterlace = v;
    }
    if let Some(v) = req.profile.rgb_limit {
        if before_body.rgb_limit != v {
            changes.push(PatchChange {
                field: "rgb_limit".into(),
                before: before_body.rgb_limit.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.rgb_limit = v;
    }
    if let Some(v) = req.profile.low_latency {
        if before_body.low_latency != v {
            changes.push(PatchChange {
                field: "low_latency".into(),
                before: before_body.low_latency.to_string(),
                after: v.to_string(),
            });
        }
        mscf.body.low_latency = v;
    }

    let mscf_bytes = mscf.to_bytes()?;
    let mscf_crc16 = u16::from_le_bytes([mscf_bytes[46], mscf_bytes[47]]);
    let mscf_file_off = HEADER_LEN + mscf_code_off;
    out[mscf_file_off..mscf_file_off + MSCF_BLOB_LEN].copy_from_slice(&mscf_bytes);

    let mut edid_file_offset = None;
    if let (Some(edid_raw), Some(code_off), Some(summary)) =
        (req.edid.as_deref(), edid_code_off, edid_summary)
    {
        let file_off = HEADER_LEN + code_off;
        let old_edid = &out[file_off..file_off + usize::from(MSCF_EDID_LEN)];
        let old_desc = parse_edid(old_edid)
            .map(|e| format!("{} 0x{:04X}", e.manufacturer, e.product_code))
            .unwrap_or_else(|_| "raw".into());
        let new_desc = format!("{} 0x{:04X}", summary.manufacturer, summary.product_code);
        if old_edid != edid_raw {
            changes.push(PatchChange {
                field: "edid".into(),
                before: old_desc,
                after: new_desc,
            });
        }
        out[file_off..file_off + usize::from(MSCF_EDID_LEN)].copy_from_slice(edid_raw);
        edid_file_offset = Some(file_off);
    }

    if is_v3 {
        let src_start = HEADER_LEN + V3_COMMON_MIRROR_SRC;
        let dst_start = HEADER_LEN + V3_BANK0_MIRROR_DST;
        let mut mirror = [0u8; V3_MIRROR_LEN];
        mirror.copy_from_slice(&out[src_start..src_start + V3_MIRROR_LEN]);
        out[dst_start..dst_start + V3_MIRROR_LEN].copy_from_slice(&mirror);
    }

    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&out[0..HEADER_LEN]);
    let header_sum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let trailer = before_report.trailer_offset;
    let code_sum = sum16(&out[HEADER_LEN..trailer]);
    out[trailer..trailer + 2].copy_from_slice(&header_sum.to_be_bytes());
    out[trailer + 2..trailer + 4].copy_from_slice(&code_sum.to_be_bytes());

    let after_report = parse_image(&out)?;
    if !after_report.header_checksum_ok || !after_report.code_checksum_ok {
        return Err(ProtoError::InvalidMscf(
            "internal checksum self-verification failed".into(),
        ));
    }
    let _ = find_mscf_in_code(&out[HEADER_LEN..after_report.trailer_offset])?
        .ok_or(ProtoError::MscfNotFound)?;

    Ok(PatchOutput {
        container_kind: after_report.container_kind,
        file_size: out.len(),
        code_len: after_report.code_len,
        v3_mirror_synced: is_v3,
        edid_patched: edid_file_offset.is_some(),
        edid_file_offset,
        changes,
        mscf_crc16,
        header_sum,
        code_sum,
        report: after_report,
        bytes: out,
    })
}

pub const TX_CAP_PAT_DEF_HW: u8 = 0x04;
pub const TX_CAP_PAT_BLACK_HW: u8 = 0x11;
pub const TX_CAP_PAT_MAX: u8 = 0x11;
/// Solid white (`#FFFFFF`) default HDMI loop-out privacy color (matches USB capture HW `0x04`).
pub const TX_BLANK_DEF_RGB: [u8; 3] = [0xFF, 0xFF, 0xFF];
/// Official FOSDEM logo purple (`#AB1B93`) named color for loop-out privacy blanking.
pub const TX_BLANK_FOSDEM_RGB: [u8; 3] = [0xAB, 0x1B, 0x93];

/// Map a solid RGB triplet to the matching hardware USB capture pattern (`0xFCBA`), if one exists.
pub const fn matching_cap_pattern_for_rgb(rgb: [u8; 3]) -> Option<u8> {
    match rgb {
        [0xFF, 0xFF, 0xFF] => Some(0x04), // white
        [0x00, 0x00, 0x00] => Some(0x11), // black
        [0x00, 0x00, 0xFF] => Some(0x01), // blue
        [0x00, 0xFF, 0x00] => Some(0x02), // green
        [0xFF, 0x00, 0x00] => Some(0x03), // red
        _ => None,
    }
}

pub const TX_BLANK_OPT_MUTE_AUD: u8 = 0x01;
pub const TX_BLANK_OPT_GCP_AVMUTE: u8 = 0x02;
pub const TX_BLANK_OPT_P21_BTN: u8 = 0x04;

pub const TX_AUD_F_MUTE: u8 = 0x01;
pub const TX_AUD_F_LR_SWAP: u8 = 0x02;

/// Privacy blanking scope (`both` is the safety default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxBlankScope {
    #[default]
    Both,
    Loopout,
    Capture,
    Off,
}

impl TxBlankScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Loopout => "loopout",
            Self::Capture => "capture",
            Self::Off => "off",
        }
    }
}

impl fmt::Display for TxBlankScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TxBlankScope {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "both" | "all" => Ok(Self::Both),
            "loopout" | "loop_out" | "loopout_only" | "tx" | "hdmi" => Ok(Self::Loopout),
            "capture" | "capture_only" | "usb" => Ok(Self::Capture),
            "off" | "none" => Ok(Self::Off),
            other => Err(format!(
                "invalid privacy scope '{other}' (expected: both, loopout, capture, or off)"
            )),
        }
    }
}

/// HDMI TX output signaling / color space override (`mode_flags[1:0]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxOutMode {
    #[default]
    Auto = 0,
    ForceRgb = 1,
    ForceDvi = 2,
    ForceHdmiRgb = 3,
}

impl TxOutMode {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Auto),
            1 => Some(Self::ForceRgb),
            2 => Some(Self::ForceDvi),
            3 => Some(Self::ForceHdmiRgb),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ForceRgb => "rgb",
            Self::ForceDvi => "dvi",
            Self::ForceHdmiRgb => "hdmi_rgb",
        }
    }
}

impl fmt::Display for TxOutMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TxOutMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "auto" | "0" => Ok(Self::Auto),
            "rgb" | "force_rgb" | "1" => Ok(Self::ForceRgb),
            "force" | "dvi" | "force_dvi" | "2" => Ok(Self::ForceDvi),
            "hdmi_rgb" | "force_hdmi_rgb" | "3" => Ok(Self::ForceHdmiRgb),
            other => Err(format!(
                "invalid TX output mode '{other}' (expected: auto, force/dvi, rgb, or hdmi-rgb)"
            )),
        }
    }
}

/// HDMI TX HDR DRM InfoFrame forwarding policy (`mode_flags[2]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxHdrMode {
    #[default]
    Auto = 0,
    Strip = 1,
}

impl TxHdrMode {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Auto),
            1 => Some(Self::Strip),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Strip => "strip",
        }
    }
}

impl fmt::Display for TxHdrMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TxHdrMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "pass" | "passthrough" | "0" => Ok(Self::Auto),
            "strip" | "off" | "1" => Ok(Self::Strip),
            other => Err(format!(
                "invalid HDR mode '{other}' (expected: auto or strip)"
            )),
        }
    }
}

/// HDMI TX VSIF InfoFrame policy (`mode_flags[4:3]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxVsifMode {
    #[default]
    Auto = 0,
    Passthrough = 1,
    Strip = 2,
}

impl TxVsifMode {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Auto),
            1 => Some(Self::Passthrough),
            2 => Some(Self::Strip),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Passthrough => "passthrough",
            Self::Strip => "strip",
        }
    }
}

impl fmt::Display for TxVsifMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TxVsifMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "0" => Ok(Self::Auto),
            "passthrough" | "pass" | "1" => Ok(Self::Passthrough),
            "strip" | "off" | "2" => Ok(Self::Strip),
            other => Err(format!(
                "invalid VSIF mode '{other}' (expected: auto, passthrough, or strip)"
            )),
        }
    }
}

/// MS2131S HDMI TX audio source (`0xD28E[5:4]` + `0xD28D[2:1]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxAudSrc {
    #[default]
    Hdmi = 0,
    Mic = 1,
    Line = 2,
    I2s2 = 3,
}

impl TxAudSrc {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Hdmi),
            1 => Some(Self::Mic),
            2 => Some(Self::Line),
            3 => Some(Self::I2s2),
            _ => None,
        }
    }

    pub const fn to_raw(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hdmi => "hdmi",
            Self::Mic => "mic",
            Self::Line => "line",
            Self::I2s2 => "i2s2",
        }
    }
}

impl fmt::Display for TxAudSrc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TxAudSrc {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hdmi" | "0" => Ok(Self::Hdmi),
            "mic" | "1" => Ok(Self::Mic),
            "line" | "2" => Ok(Self::Line),
            "i2s2" | "i2s" | "3" => Ok(Self::I2s2),
            other => Err(format!(
                "invalid TX audio source '{other}' (expected: hdmi, mic, line, or i2s2)"
            )),
        }
    }
}

/// Parameter IDs for `0xA0 0x0C 0x01 <param_id> <val>` (`TX_ACT_SET_PARAM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum TxParam {
    TxBlankEn = 0,
    BlankOpts = 1,
    Avmute = 2,
    OutMode = 3,
    HdrMode = 4,
    VsifMode = 5,
    AudSrc = 6,
    AudVol = 7,
    AudFlags = 8,
    AutoAvmute = 9,
    CapPattern = 10,
    CapBlankEn = 11,
    Reset = 0xFF,
}

impl TxParam {
    pub const fn id(self) -> u8 {
        self as u8
    }

    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::TxBlankEn),
            1 => Some(Self::BlankOpts),
            2 => Some(Self::Avmute),
            3 => Some(Self::OutMode),
            4 => Some(Self::HdrMode),
            5 => Some(Self::VsifMode),
            6 => Some(Self::AudSrc),
            7 => Some(Self::AudVol),
            8 => Some(Self::AudFlags),
            9 => Some(Self::AutoAvmute),
            10 => Some(Self::CapPattern),
            11 => Some(Self::CapBlankEn),
            0xFF => Some(Self::Reset),
            _ => None,
        }
    }

    pub const fn max_val(self) -> u8 {
        match self {
            Self::TxBlankEn
            | Self::Avmute
            | Self::HdrMode
            | Self::AutoAvmute
            | Self::CapBlankEn => 1,
            Self::BlankOpts => 7,
            Self::OutMode | Self::AudSrc | Self::AudFlags => 3,
            Self::VsifMode => 2,
            Self::AudVol => 255,
            Self::CapPattern => TX_CAP_PAT_MAX,
            Self::Reset => 0,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::TxBlankEn => "tx_blank_en",
            Self::BlankOpts => "blank_opts",
            Self::Avmute => "avmute",
            Self::OutMode => "out_mode",
            Self::HdrMode => "hdr_mode",
            Self::VsifMode => "vsif_mode",
            Self::AudSrc => "aud_src",
            Self::AudVol => "aud_vol",
            Self::AudFlags => "aud_flags",
            Self::AutoAvmute => "auto_avmute",
            Self::CapPattern => "cap_pattern",
            Self::CapBlankEn => "cap_blank_en",
            Self::Reset => "reset",
        }
    }

    pub fn validate_value(self, val: u8) -> Result<(), ProtoError> {
        if val > self.max_val() {
            return Err(ProtoError::InvalidOpenCfgValue {
                key: self.name(),
                value: val,
                expected: match self {
                    Self::Reset => "0",
                    Self::TxBlankEn
                    | Self::Avmute
                    | Self::HdrMode
                    | Self::AutoAvmute
                    | Self::CapBlankEn => "0..=1",
                    Self::VsifMode => "0..=2",
                    Self::OutMode | Self::AudSrc | Self::AudFlags => "0..=3",
                    Self::BlankOpts => "0..=7",
                    Self::CapPattern => "0..=17 (0x00..=0x11)",
                    Self::AudVol => "0..=255",
                },
            });
        }
        Ok(())
    }
}

/// Human-readable name for a hardware capture privacy test pattern index (`0x00..=0x11`).
/// Indices verified against live MS2131S `0xFCBA` output.
pub fn cap_pattern_name(hw_pat: u8) -> &'static str {
    match hw_pat {
        0x00 => "black0",
        0x01 => "blue",
        0x02 => "green",
        0x03 => "red",
        0x04 => "white",
        0x05 => "grid",
        0x06 => "hgrad",
        0x07 => "vgrad",
        0x08 => "colorbar",
        0x09 => "hramp",
        0x0A => "vramp",
        0x0B => "graybars",
        0x0C => "rgbw",
        0x0D => "stripes",
        0x0E => "redramp",
        0x0F => "greenramp",
        0x10 => "blueramp",
        0x11 => "black",
        _ => "unknown",
    }
}

/// Parse a capture privacy hardware test pattern name or numeric index (`0..=17` / `0x00..=0x11`).
pub fn parse_cap_pattern(raw: &str) -> Result<u8, String> {
    let s = raw.trim().to_ascii_lowercase().replace('-', "_");
    match s.as_str() {
        "black" | "solid_black" => return Ok(TX_CAP_PAT_BLACK_HW),
        "black0" => return Ok(0x00),
        "blue" => return Ok(0x01),
        "green" => return Ok(0x02),
        "red" => return Ok(0x03),
        "white" => return Ok(0x04),
        "grid" | "crosshatch" => return Ok(0x05),
        "hgrad" => return Ok(0x06),
        "vgrad" => return Ok(0x07),
        "colorbar" | "colorbars" | "bars" => return Ok(0x08),
        "hramp" => return Ok(0x09),
        "vramp" => return Ok(0x0A),
        "graybars" | "greybars" => return Ok(0x0B),
        "rgbw" | "rgbw_ramp" => return Ok(0x0C),
        "stripes" | "vstripes" => return Ok(0x0D),
        "redramp" => return Ok(0x0E),
        "greenramp" => return Ok(0x0F),
        "blueramp" => return Ok(0x10),
        _ => {}
    }
    let val = if let Some(rest) = s.strip_prefix("pattern") {
        rest.parse::<u8>()
    } else if let Some(hex) = s.strip_prefix("0x") {
        u8::from_str_radix(hex, 16)
    } else {
        s.parse::<u8>()
    }
    .map_err(|_| {
        format!(
            "invalid capture pattern '{raw}' (valid: black, blue, green, red, white, grid, hgrad, vgrad, colorbar, hramp, vramp, graybars, rgbw, stripes, redramp, greenramp, blueramp, or 0..=17 / 0x00..=0x11)"
        )
    })?;
    if val > TX_CAP_PAT_MAX {
        return Err(format!(
            "capture pattern {val} out of range (expected 0..=17 / 0x00..=0x11)"
        ));
    }
    Ok(val)
}

/// Parse a solid RGB blanking color (`fosdem`, `black`, `blue`, `red`, `green`, `white`, `gray`, `#RRGGBB`, `R,G,B`).
pub fn parse_rgb_color(raw: &str) -> Result<[u8; 3], String> {
    let s = raw.trim();
    match s.to_ascii_lowercase().as_str() {
        "fosdem" => return Ok(TX_BLANK_FOSDEM_RGB),
        "black" => return Ok([0, 0, 0]),
        "blue" => return Ok([0, 0, 255]),
        "green" => return Ok([0, 255, 0]),
        "red" => return Ok([255, 0, 0]),
        "white" => return Ok([255, 255, 255]),
        "gray" | "grey" => return Ok([128, 128, 128]),
        "cyan" => return Ok([0, 255, 255]),
        "magenta" => return Ok([255, 0, 255]),
        "yellow" => return Ok([255, 255, 0]),
        _ => {}
    }
    if s.contains(',') {
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() != 3 {
            return Err(format!(
                "invalid RGB triplet '{raw}' (expected R,G,B with values 0..=255)"
            ));
        }
        let r = parts[0]
            .trim()
            .parse::<u8>()
            .map_err(|_| format!("invalid red component in '{raw}'"))?;
        let g = parts[1]
            .trim()
            .parse::<u8>()
            .map_err(|_| format!("invalid green component in '{raw}'"))?;
        let b = parts[2]
            .trim()
            .parse::<u8>()
            .map_err(|_| format!("invalid blue component in '{raw}'"))?;
        return Ok([r, g, b]);
    }
    let hex = s
        .strip_prefix('#')
        .or_else(|| s.strip_prefix("0x"))
        .unwrap_or(s);
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r =
            u8::from_str_radix(&hex[0..2], 16).map_err(|_| format!("invalid hex color '{raw}'"))?;
        let g =
            u8::from_str_radix(&hex[2..4], 16).map_err(|_| format!("invalid hex color '{raw}'"))?;
        let b =
            u8::from_str_radix(&hex[4..6], 16).map_err(|_| format!("invalid hex color '{raw}'"))?;
        return Ok([r, g, b]);
    }
    Err(format!(
        "invalid color '{raw}' (expected: fosdem, black, blue, red, green, white, gray, #RRGGBB, or R,G,B)"
    ))
}

/// Atomic blank request for `0xA0 0x0C 0x02 <flags> <R> <G> <B>` (`TX_ACT_SET_BLANK`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TxBlankRequest {
    pub tx_blank_en: bool,
    pub cap_blank_en: bool,
    pub rgb: Option<[u8; 3]>,
    pub opts: Option<(bool, bool)>,
}

impl TxBlankRequest {
    pub const fn to_flags(self) -> u8 {
        let mut f = 0u8;
        if self.tx_blank_en {
            f |= 0x01;
        }
        if self.rgb.is_some() {
            f |= 0x02;
        }
        if let Some((mute_aud, gcp_avmute)) = self.opts {
            f |= 0x04;
            if mute_aud {
                f |= 0x08;
            }
            if gcp_avmute {
                f |= 0x10;
            }
        }
        if self.cap_blank_en {
            f |= 0x20;
        }
        f
    }
}

/// Decoded live HDMI TX loop-out and privacy control state (`0xA0 0x0C` GET pages 0 & 1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TxCtrlState {
    pub tx_blank_en: bool,
    pub cap_blank_en: bool,
    pub blank_mute_aud: bool,
    pub blank_gcp_avmute: bool,
    pub p21_btn_en: bool,
    pub avmute_en: bool,
    pub tx_active: bool,
    pub tx_hpd: bool,
    pub blank_rgb: [u8; 3],
    pub out_mode: TxOutMode,
    pub hdr_mode: TxHdrMode,
    pub vsif_mode: TxVsifMode,
    pub auto_avmute: bool,
    pub tx_is_dvi: bool,
    pub freeze_frame: bool,
    pub aud_src: TxAudSrc,
    pub aud_vol: u8,
    pub aud_vol_db: Option<f32>,
    pub tx_aud_mute: bool,
    pub aud_lr_swap: bool,
    pub cap_pattern: u8,
    pub cap_pattern_name: String,
}

impl TxCtrlState {
    pub fn from_pages(page0: [u8; 4], page1: [u8; 4]) -> Result<Self, ProtoError> {
        let st = page0[0];
        let mf = page1[0];
        let out_mode = TxOutMode::from_raw(mf & 0x03).ok_or(ProtoError::InvalidOpenCfgValue {
            key: "out_mode",
            value: mf & 0x03,
            expected: "0..=3",
        })?;
        let hdr_mode =
            TxHdrMode::from_raw((mf >> 2) & 0x01).ok_or(ProtoError::InvalidOpenCfgValue {
                key: "hdr_mode",
                value: (mf >> 2) & 0x01,
                expected: "0..=1",
            })?;
        let vsif_mode =
            TxVsifMode::from_raw((mf >> 3) & 0x03).ok_or(ProtoError::InvalidOpenCfgValue {
                key: "vsif_mode",
                value: (mf >> 3) & 0x03,
                expected: "0..=2",
            })?;
        let aud_src = TxAudSrc::from_raw(page1[1]).ok_or(ProtoError::InvalidOpenCfgValue {
            key: "aud_src",
            value: page1[1],
            expected: "0..=3",
        })?;
        let aud_vol = page1[2];
        let aud_vol_db = if aud_vol == 0 {
            None
        } else {
            Some(-(f32::from(aud_vol)) * 0.5)
        };
        let af_pat = page1[3];
        let cap_pattern = af_pat >> 3;
        if cap_pattern > TX_CAP_PAT_MAX {
            return Err(ProtoError::InvalidOpenCfgValue {
                key: "cap_pattern",
                value: cap_pattern,
                expected: "0..=17 (0x00..=0x11)",
            });
        }
        Ok(Self {
            tx_blank_en: (st & 0x01) != 0,
            blank_mute_aud: (st & 0x02) != 0,
            blank_gcp_avmute: (st & 0x04) != 0,
            p21_btn_en: (st & 0x08) != 0,
            avmute_en: (st & 0x10) != 0,
            tx_active: (st & 0x20) != 0,
            tx_hpd: (st & 0x40) != 0,
            cap_blank_en: (st & 0x80) != 0,
            blank_rgb: [page0[1], page0[2], page0[3]],
            out_mode,
            hdr_mode,
            vsif_mode,
            auto_avmute: (mf & 0x20) != 0,
            tx_is_dvi: (mf & 0x40) != 0,
            freeze_frame: (mf & 0x80) != 0,
            aud_src,
            aud_vol,
            aud_vol_db,
            tx_aud_mute: (af_pat & TX_AUD_F_MUTE) != 0,
            aud_lr_swap: (af_pat & TX_AUD_F_LR_SWAP) != 0,
            cap_pattern,
            cap_pattern_name: cap_pattern_name(cap_pattern).to_string(),
        })
    }

    pub const fn privacy_scope(&self, has_hdmi_tx: bool) -> TxBlankScope {
        if !has_hdmi_tx {
            return if self.cap_blank_en {
                TxBlankScope::Capture
            } else {
                TxBlankScope::Off
            };
        }
        match (self.tx_blank_en, self.cap_blank_en) {
            (true, true) => TxBlankScope::Both,
            (true, false) => TxBlankScope::Loopout,
            (false, true) => TxBlankScope::Capture,
            (false, false) => TxBlankScope::Off,
        }
    }

    /// Returns a loud, unmistakable warning string whenever partial privacy is active on a
    /// dual-output (HDMI TX loop-out + USB capture) device.
    pub fn partial_privacy_warning(&self, has_hdmi_tx: bool) -> Option<String> {
        if !has_hdmi_tx {
            return None;
        }
        if self.tx_blank_en && !self.cap_blank_en {
            Some(
                "WARNING: PARTIAL PRIVACY ACTIVE - HDMI loop-out is blanked, but USB CAPTURE IS STILL LIVE!"
                    .to_string(),
            )
        } else if !self.tx_blank_en && self.cap_blank_en {
            Some(
                "WARNING: PARTIAL PRIVACY ACTIVE - USB capture is blanked, but HDMI LOOP-OUT IS STILL LIVE!"
                    .to_string(),
            )
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::image::{
        OSD_BYTE_LEN, OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END, TRAILER_LEN, V3_TRAILER_END,
    };

    fn make_valid_edid_256(mfg_b0: u8, mfg_b1: u8, product_code: u16) -> Vec<u8> {
        let mut edid = vec![0u8; 256];
        edid[0..8].copy_from_slice(&EDID_HEADER);
        edid[8] = mfg_b0;
        edid[9] = mfg_b1;
        edid[10..12].copy_from_slice(&product_code.to_le_bytes());
        edid[18] = 1;
        edid[19] = 3;
        edid[126] = 1; // 1 CTA-861 extension
        let sum0: u8 = edid[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[127] = 0u8.wrapping_sub(sum0);

        edid[128] = 0x02; // CTA-861 tag
        edid[129] = 0x03; // revision 3
        edid[130] = 0x04; // DTD offset
        edid[131] = 0x40; // basic audio
        edid[0xD8] = product_code as u8;
        let sum1: u8 = edid[128..255].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[255] = 0u8.wrapping_sub(sum1);
        edid
    }

    fn make_sample_blob(target_id: u8, cap_flags: u8, edid_code_addr: u16) -> MscfBlob {
        let mut blob = MscfBlob {
            schema_ver: MSCF_SCHEMA_VER,
            struct_len: MSCF_BLOB_LEN as u8,
            target_id,
            target: MscfTarget::from_raw(target_id),
            caps: MscfCaps::from_bits(cap_flags),
            fw_ver: [1, 2, 3],
            policy_offset: MSCF_POLICY_OFFSET,
            edid_code_addr,
            edid_len: MSCF_EDID_LEN,
            meta_reserved: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
            body: MscfBody::default(),
            stored_crc16: 0,
            computed_crc16: 0,
            crc_ok: true,
            code_offset: None,
        };
        let bytes = blob.to_bytes().unwrap();
        blob = MscfBlob::from_bytes(&bytes).unwrap();
        blob
    }

    fn pack_synthetic_v2(
        code_len: usize,
        mscf_off: usize,
        edid_off: usize,
        blob: &MscfBlob,
        edid: &[u8],
    ) -> Vec<u8> {
        let mut img = vec![0xFFu8; HEADER_LEN + code_len + TRAILER_LEN];
        img[0..16].copy_from_slice(&[
            0x3C,
            0xC3,
            (code_len >> 8) as u8,
            code_len as u8,
            0x34,
            0x5F,
            0x21,
            0x31,
            0x80,
            0x00,
            0x00,
            0x05, // non-zero byte 0x0B to verify hsum16 includes 0x0B
            26,
            11,
            25,
            0,
        ]);
        img[HEADER_LEN + mscf_off..HEADER_LEN + mscf_off + MSCF_BLOB_LEN]
            .copy_from_slice(&blob.to_bytes().unwrap());
        img[HEADER_LEN + edid_off..HEADER_LEN + edid_off + edid.len()].copy_from_slice(edid);

        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
        let csum = sum16(&img[HEADER_LEN..HEADER_LEN + code_len]);
        let tr = HEADER_LEN + code_len;
        img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
        img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
        img
    }

    fn pack_synthetic_v3(
        mscf_off: usize,
        edid_off: usize,
        blob: &MscfBlob,
        edid: &[u8],
        with_osd_tail: bool,
    ) -> Vec<u8> {
        let total = if with_osd_tail {
            OSD_SLOT0_OFFSET + OSD_BYTE_LEN + 128
        } else {
            V3_TRAILER_END
        };
        let mut img = vec![0xFFu8; total];
        img[0..16].copy_from_slice(&[
            0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x07, 26, 11, 25, 0,
        ]);
        img[HEADER_LEN + mscf_off..HEADER_LEN + mscf_off + MSCF_BLOB_LEN]
            .copy_from_slice(&blob.to_bytes().unwrap());
        img[HEADER_LEN + edid_off..HEADER_LEN + edid_off + edid.len()].copy_from_slice(edid);

        // Put distinct bytes into C:7FD0..7FFF and mirror to B0:FFD0..FFFF.
        let mut mirror = [0u8; V3_MIRROR_LEN];
        mirror.copy_from_slice(
            &img[HEADER_LEN + V3_COMMON_MIRROR_SRC
                ..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
        );
        img[HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
            .copy_from_slice(&mirror);

        if with_osd_tail {
            for (i, b) in img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN]
                .iter_mut()
                .enumerate()
            {
                *b = ((i % 251) as u8).wrapping_add(1);
            }
        }

        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
        let csum = sum16(&img[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]);
        let tr = HEADER_LEN + V3_BANKED_CODE_LEN;
        img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
        img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
        img
    }

    #[test]
    fn crc16_ccitt_false_standard_check_vector() {
        assert_eq!(crc16_ccitt_false(b"123456789"), 0x29B1);
    }

    #[test]
    fn mscf_blob_roundtrip_and_uniqueness_checks() {
        let mut blob = make_sample_blob(TARGET_MS2131, CAP_HDMI_TX | CAP_SPDIF_OUT, 0x0400);
        blob.body.nosig_mode = NosigMode::HoldStream;
        blob.body.raw_bypass_mode = 3;
        blob.body.sharpness = true;
        blob.body.mjpeg_q_default = MjpegQDefault::Q55;
        blob.body.mjpeg_vehc_mode = MjpegVehcMode::Stock;
        blob.body.spdif_out_mode = true;
        blob.body.edid_mode = EdidMode::Fallback;
        blob.body.pu_def = [40, 55, 50, 60];
        blob.body.serial_override = Some("20260105".into());
        blob.body.aspect_mode = AspectMode::Aspect;
        blob.body.deinterlace = DeinterlaceMode::Bypass;
        blob.body.rgb_limit = RgbLimitMode::Off;
        blob.body.low_latency = LowLatencyMode::Genlock;
        blob.body.reserved = [5];

        let raw = blob.to_bytes().unwrap();
        assert_eq!(&raw[0..4], b"MSCF");
        assert_eq!(raw[4], 1);
        assert_eq!(raw[5], 48);
        assert_eq!(raw[6], 0x31);
        assert_eq!(raw[7], 0x03);
        assert_eq!(&raw[8..11], &[1, 2, 3]);
        assert_eq!(raw[11], 22);
        assert_eq!(&raw[12..14], &0x0400u16.to_le_bytes());
        assert_eq!(&raw[14..16], &256u16.to_le_bytes());
        assert_eq!(raw[22], 1);
        assert_eq!(raw[23], 3);
        assert_eq!(raw[24], 1);
        assert_eq!(raw[25], 2);
        assert_eq!(raw[26], 1);
        assert_eq!(raw[27], 1);
        assert_eq!(raw[28], 1);
        assert_eq!(&raw[29..33], &[40, 55, 50, 60]);
        assert_eq!(&raw[33..41], b"20260105");
        assert_eq!(raw[41], 1);
        assert_eq!(raw[42], 1);
        assert_eq!(raw[43], 1);
        assert_eq!(raw[44], 1);
        assert_eq!(raw[45], 5);

        let parsed = MscfBlob::from_bytes(&raw).unwrap();
        assert!(parsed.crc_ok);
        assert_eq!(parsed.body, blob.body);
        assert_eq!(parsed.meta_reserved, blob.meta_reserved);

        let mut code = vec![0x00u8; 512];
        code[64..64 + MSCF_BLOB_LEN].copy_from_slice(&raw);
        let (off, found) = find_mscf_in_code(&code).unwrap().unwrap();
        assert_eq!(off, 64);
        assert_eq!(found.code_offset, Some(64));

        let mut dup = code.clone();
        dup[256..256 + MSCF_BLOB_LEN].copy_from_slice(&raw);
        assert_eq!(
            find_mscf_in_code(&dup),
            Err(ProtoError::MscfDuplicate { count: 2 })
        );

        let mut bad_crc = code;
        bad_crc[64 + 22] ^= 0x01;
        assert!(matches!(
            find_mscf_in_code(&bad_crc),
            Err(ProtoError::MscfBadCrc { .. })
        ));
    }

    #[test]
    fn profile_json_and_toml_roundtrip_and_hex_or_int_vid_pid() {
        let profile = MscfProfile {
            vid: Some(0x345F),
            pid: Some(0x2131),
            video_name: Some("FOSDEM Cam 1".into()),
            audio_name: Some("FOSDEM Aud 1".into()),
            serial: Some("20260105".into()),
            nosig_mode: Some(NosigMode::HoldStream),
            raw_bypass_mode: Some(3),
            sharpness: Some(false),
            mjpeg_q_default: Some(MjpegQDefault::Q75),
            mjpeg_vehc_mode: Some(MjpegVehcMode::Neutral),
            spdif_out_mode: Some(true),
            edid_mode: Some(EdidMode::Fallback),
            pu_def: Some([48, 52, 50, 55]),
            aspect_mode: Some(AspectMode::Aspect),
            deinterlace: Some(DeinterlaceMode::Bypass),
            rgb_limit: Some(RgbLimitMode::Off),
            low_latency: Some(LowLatencyMode::Genlock),
        };

        let json = profile.to_json_pretty().unwrap();
        let from_json = MscfProfile::from_json_str(&json).unwrap();
        assert_eq!(from_json, profile);

        let toml_text = profile.to_toml_string().unwrap();
        let from_toml = MscfProfile::from_toml_str(&toml_text).unwrap();
        assert_eq!(from_toml, profile);

        let json_int =
            r#"{"vid": 13407, "pid": "2133", "serial": "auto", "mjpeg_q_default": "q25"}"#;
        let p_int = MscfProfile::from_json_str(json_int).unwrap();
        assert_eq!(p_int.vid, Some(0x345F));
        assert_eq!(p_int.pid, Some(0x2133));
        assert_eq!(p_int.serial.as_deref(), Some("auto"));
        assert_eq!(p_int.mjpeg_q_default, Some(MjpegQDefault::Q25));
        assert_eq!(p_int.aspect_mode, None);
        assert_eq!(p_int.deinterlace, None);

        let toml_hex_int = "vid = 0x345f\npid = 0x2130\nnosig_mode = \"colorbar\"\n";
        let p_toml = MscfProfile::from_toml_str(toml_hex_int).unwrap();
        assert_eq!(p_toml.vid, Some(0x345F));
        assert_eq!(p_toml.pid, Some(0x2130));
        assert_eq!(p_toml.nosig_mode, Some(NosigMode::Colorbar));
        assert_eq!(p_toml.aspect_mode, None);
        assert_eq!(p_toml.deinterlace, None);
    }

    #[test]
    fn patch_v2_updates_header_mscf_edid_and_preserves_hsum_byte_0b() {
        let orig_edid = make_valid_edid_256(0x21, 0x57, 0x1001);
        let new_edid = make_valid_edid_256(0x38, 0xA3, 0x2002);
        let blob = make_sample_blob(
            TARGET_MS2131,
            CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_ASPECT_MODE,
            0x0400,
        );
        let img = pack_synthetic_v2(0x1000, 0x0200, 0x0400, &blob, &orig_edid);

        let req = PatchRequest {
            profile: MscfProfile {
                vid: Some(0x1234),
                pid: Some(0x5678),
                video_name: Some("OpenMS2131".into()),
                audio_name: Some("OpenAud".into()),
                serial: Some("20261125".into()),
                nosig_mode: Some(NosigMode::HoldStream),
                raw_bypass_mode: Some(2),
                sharpness: Some(true),
                mjpeg_q_default: Some(MjpegQDefault::Q35),
                mjpeg_vehc_mode: Some(MjpegVehcMode::Stock),
                spdif_out_mode: Some(true),
                edid_mode: Some(EdidMode::Fallback),
                pu_def: Some([45, 55, 50, 60]),
                aspect_mode: Some(AspectMode::Aspect),
                deinterlace: Some(DeinterlaceMode::Bypass),
                rgb_limit: Some(RgbLimitMode::Off),
                low_latency: Some(LowLatencyMode::Genlock),
            },
            edid: Some(new_edid.clone()),
        };

        let patched = patch_firmware_image(&img, &req).unwrap();
        assert_eq!(patched.container_kind, ContainerKind::V2Flat);
        assert!(!patched.v3_mirror_synced);
        assert!(patched.edid_patched);
        assert_eq!(patched.edid_file_offset, Some(HEADER_LEN + 0x0400));
        assert_eq!(patched.bytes[0x0B], 0x05);
        assert_eq!(
            &patched.bytes[HEADER_LEN + 0x0400..HEADER_LEN + 0x0500],
            new_edid.as_slice()
        );

        let rep = parse_image(&patched.bytes).unwrap();
        assert!(rep.header_checksum_ok);
        assert!(rep.code_checksum_ok);
        assert_eq!(rep.header.vid, Some(0x1234));
        assert_eq!(rep.header.pid, Some(0x5678));
        assert_eq!(rep.header.video_slot.value.as_deref(), Some("OpenMS2131"));
        assert_eq!(rep.header.audio_slot.value.as_deref(), Some("OpenAud"));
        let m = rep.mscf.expect("patched MSCF");
        assert!(m.crc_ok);
        assert_eq!(m.body.nosig_mode, NosigMode::HoldStream);
        assert_eq!(m.body.raw_bypass_mode, 2);
        assert!(m.body.sharpness);
        assert_eq!(m.body.mjpeg_q_default, MjpegQDefault::Q35);
        assert_eq!(m.body.mjpeg_vehc_mode, MjpegVehcMode::Stock);
        assert!(m.body.spdif_out_mode);
        assert_eq!(m.body.edid_mode, EdidMode::Fallback);
        assert_eq!(m.body.pu_def, [45, 55, 50, 60]);
        assert_eq!(m.body.serial_override.as_deref(), Some("20261125"));
        assert_eq!(m.body.aspect_mode, AspectMode::Aspect);
        assert_eq!(m.body.deinterlace, DeinterlaceMode::Bypass);
    }

    #[test]
    fn patch_v3_syncs_b0_mirror_and_preserves_v3b_osd_tail() {
        // Place MSCF in common (0x0200) and EDID at 0x7F00..0x8000 so replacing EDID
        // mutates C:7FD0..7FFF and MUST mirror identically into B0:FFD0..FFFF before csum16.
        let orig_edid = make_valid_edid_256(0x21, 0x57, 0x3001);
        let new_edid = make_valid_edid_256(0x38, 0xA3, 0x3002);
        let blob = make_sample_blob(TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES, 0x7F00);
        let img = pack_synthetic_v3(0x0200, 0x7F00, &blob, &orig_edid, true);
        let orig_tail = img[V3_TRAILER_END..].to_vec();
        let orig_mirror = img
            [HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
            .to_vec();

        let req = PatchRequest {
            profile: MscfProfile {
                nosig_mode: Some(NosigMode::HoldStream),
                raw_bypass_mode: Some(1),
                ..Default::default()
            },
            edid: Some(new_edid.clone()),
        };

        let patched = patch_firmware_image(&img, &req).unwrap();
        assert_eq!(patched.container_kind, ContainerKind::V3bBankedOsd);
        assert!(patched.v3_mirror_synced);
        let new_common = &patched.bytes
            [HEADER_LEN + V3_COMMON_MIRROR_SRC..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN];
        let new_b0_mirror = &patched.bytes
            [HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN];
        assert_eq!(new_common, new_b0_mirror);
        assert_ne!(new_b0_mirror, orig_mirror.as_slice());
        assert_eq!(new_b0_mirror, &new_edid[0xD0..0x100]);
        assert_eq!(&patched.bytes[V3_TRAILER_END..], orig_tail.as_slice());
        assert!(patched.report.header_checksum_ok && patched.report.code_checksum_ok);
        assert_eq!(patched.report.osd_slots.len(), 1);
    }

    #[test]
    fn patch_rejects_bad_edid_and_unsupported_spdif() {
        let orig_edid = make_valid_edid_256(0x21, 0x57, 0x1001);
        let blob = make_sample_blob(TARGET_MS2130, 0x00, 0x0400);
        let img = pack_synthetic_v2(0x1000, 0x0200, 0x0400, &blob, &orig_edid);

        assert!(matches!(
            patch_firmware_image(
                &img,
                &PatchRequest {
                    profile: MscfProfile::default(),
                    edid: Some(orig_edid[..128].to_vec()),
                }
            ),
            Err(ProtoError::InvalidEdid(_))
        ));

        let mut bad_hdr = orig_edid.clone();
        bad_hdr[0] = 0xAA;
        assert!(matches!(
            patch_firmware_image(
                &img,
                &PatchRequest {
                    profile: MscfProfile::default(),
                    edid: Some(bad_hdr),
                }
            ),
            Err(ProtoError::InvalidEdid(_))
        ));

        let mut bad_base = orig_edid.clone();
        bad_base[127] ^= 0x01;
        assert!(matches!(
            patch_firmware_image(
                &img,
                &PatchRequest {
                    profile: MscfProfile::default(),
                    edid: Some(bad_base),
                }
            ),
            Err(ProtoError::InvalidEdid(_))
        ));

        let mut bad_ext = orig_edid.clone();
        bad_ext[255] ^= 0x01;
        assert!(matches!(
            patch_firmware_image(
                &img,
                &PatchRequest {
                    profile: MscfProfile::default(),
                    edid: Some(bad_ext),
                }
            ),
            Err(ProtoError::InvalidEdid(_))
        ));

        assert!(matches!(
            patch_firmware_image(
                &img,
                &PatchRequest {
                    profile: MscfProfile {
                        spdif_out_mode: Some(true),
                        ..Default::default()
                    },
                    edid: None,
                }
            ),
            Err(ProtoError::InvalidMscf(_))
        ));

        assert!(matches!(
            patch_firmware_image(
                &img,
                &PatchRequest {
                    profile: MscfProfile {
                        aspect_mode: Some(AspectMode::Aspect),
                        ..Default::default()
                    },
                    edid: None,
                }
            ),
            Err(ProtoError::InvalidMscf(ref m)) if m.contains("CAP_ASPECT_MODE")
        ));

        let v3_blob = make_sample_blob(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES | CAP_OSD,
            0x7F00,
        );
        let v3_img = pack_synthetic_v3(0x0200, 0x7F00, &v3_blob, &orig_edid, false);
        assert!(matches!(
            patch_firmware_image(
                &v3_img,
                &PatchRequest {
                    profile: MscfProfile {
                        aspect_mode: Some(AspectMode::Aspect),
                        ..Default::default()
                    },
                    edid: None,
                }
            ),
            Err(ProtoError::InvalidMscf(ref m)) if m.contains("CAP_ASPECT_MODE")
        ));
        let v3_stretch = patch_firmware_image(
            &v3_img,
            &PatchRequest {
                profile: MscfProfile {
                    aspect_mode: Some(AspectMode::Stretch),
                    ..Default::default()
                },
                edid: None,
            },
        )
        .unwrap();
        assert_eq!(
            v3_stretch.report.mscf.unwrap().body.aspect_mode,
            AspectMode::Stretch
        );
    }

    #[test]
    fn v3_find_mscf_excludes_b0_mirror_and_enforces_home_edid_bound() {
        let orig_edid = make_valid_edid_256(0x21, 0x57, 0x4001);
        let new_edid = make_valid_edid_256(0x38, 0xA3, 0x4002);

        let blob_in_mirror = make_sample_blob(TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES, 0x0400);
        let img_mirror = pack_synthetic_v3(
            V3_COMMON_MIRROR_SRC,
            0x0400,
            &blob_in_mirror,
            &orig_edid,
            false,
        );
        let code_mirror = &img_mirror[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN];
        let (off, found) = find_mscf_in_code(code_mirror).unwrap().unwrap();
        assert_eq!(off, V3_COMMON_MIRROR_SRC);
        assert_eq!(found.code_offset, Some(V3_COMMON_MIRROR_SRC));

        let patched = patch_firmware_image(
            &img_mirror,
            &PatchRequest {
                profile: MscfProfile {
                    nosig_mode: Some(NosigMode::HoldStream),
                    ..Default::default()
                },
                edid: None,
            },
        )
        .unwrap();
        assert_eq!(
            &patched.bytes[HEADER_LEN + V3_COMMON_MIRROR_SRC
                ..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
            &patched.bytes[HEADER_LEN + V3_BANK0_MIRROR_DST
                ..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        );
        assert_eq!(
            patched.report.mscf.unwrap().body.nosig_mode,
            NosigMode::HoldStream
        );

        let mut dup_code = code_mirror.to_vec();
        let raw_blob = blob_in_mirror.to_bytes().unwrap();
        dup_code[0x8100..0x8100 + MSCF_BLOB_LEN].copy_from_slice(&raw_blob);
        assert_eq!(
            find_mscf_in_code(&dup_code),
            Err(ProtoError::MscfDuplicate { count: 2 })
        );

        for bad_addr in [0x7F01u16, 0x8000, 0x9000] {
            let blob_bad_edid =
                make_sample_blob(TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES, bad_addr);
            let img_bad = pack_synthetic_v3(0x0200, 0x0400, &blob_bad_edid, &orig_edid, false);
            let err = patch_firmware_image(
                &img_bad,
                &PatchRequest {
                    profile: MscfProfile::default(),
                    edid: Some(new_edid.clone()),
                },
            )
            .unwrap_err();
            assert!(
                matches!(err, ProtoError::InvalidMscf(ref m) if m.contains("V3 HOME")),
                "expected V3 HOME bound rejection for edid_code_addr=0x{bad_addr:04X}, got {err:?}"
            );
        }
    }

    #[test]
    fn mscf_caps_decodes_all_flags_including_uvc_xu_and_osd() {
        assert_eq!(CAP_HDMI_TX, 0x01);
        assert_eq!(CAP_SPDIF_OUT, 0x02);
        assert_eq!(CAP_EXT_CODEC, 0x04);
        assert_eq!(CAP_UVC_XU, 0x08);
        assert_eq!(CAP_FLASH_SAVE, 0x10);
        assert_eq!(CAP_S_SERIES, 0x20);
        assert_eq!(CAP_OSD, 0x40);
        assert_eq!(CAP_ASPECT_MODE, 0x80);

        let empty = MscfCaps::from_bits(0x00);
        assert_eq!(empty.to_bits(), 0x00);
        assert!(!empty.uvc_xu && !empty.osd && !empty.aspect_mode);
        assert!(empty.labels().is_empty());
        assert!(empty.active_names().is_empty());
        assert_eq!(empty.to_string(), "none");

        let only_osd = MscfCaps::from_bits(CAP_OSD);
        assert!(only_osd.osd);
        assert!(!only_osd.uvc_xu && !only_osd.hdmi_tx && !only_osd.aspect_mode);
        assert_eq!(only_osd.labels(), vec!["osd"]);
        assert_eq!(only_osd.to_string(), "osd");

        let only_xu = MscfCaps::from_bits(CAP_UVC_XU);
        assert!(only_xu.uvc_xu);
        assert!(!only_xu.osd && !only_xu.aspect_mode);
        assert_eq!(only_xu.labels(), vec!["uvc_xu"]);
        assert_eq!(only_xu.to_string(), "uvc_xu");

        let only_aspect = MscfCaps::from_bits(CAP_ASPECT_MODE);
        assert!(only_aspect.aspect_mode);
        assert!(!only_aspect.osd && !only_aspect.uvc_xu);
        assert_eq!(only_aspect.labels(), vec!["aspect_mode"]);
        assert_eq!(only_aspect.to_string(), "aspect_mode");

        let all = MscfCaps::from_bits(
            CAP_HDMI_TX
                | CAP_SPDIF_OUT
                | CAP_EXT_CODEC
                | CAP_UVC_XU
                | CAP_FLASH_SAVE
                | CAP_S_SERIES
                | CAP_OSD
                | CAP_ASPECT_MODE,
        );
        assert_eq!(all.to_bits(), 0xFF);
        assert!(
            all.hdmi_tx
                && all.spdif_out
                && all.ext_codec
                && all.uvc_xu
                && all.flash_save
                && all.s_series
                && all.osd
                && all.aspect_mode
        );
        assert_eq!(
            all.labels(),
            vec![
                "hdmi_tx",
                "spdif_out",
                "ext_codec",
                "uvc_xu",
                "flash_save",
                "s_series",
                "osd",
                "aspect_mode",
            ]
        );
        assert_eq!(all.active_names(), all.labels());
        assert_eq!(
            all.to_string(),
            "hdmi_tx, spdif_out, ext_codec, uvc_xu, flash_save, s_series, osd, aspect_mode"
        );

        let v3b_caps =
            MscfCaps::from_bits(CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU | CAP_S_SERIES | CAP_OSD);
        let json = serde_json::to_value(v3b_caps).unwrap();
        assert_eq!(json["raw"], 0x6B);
        assert_eq!(json["hdmi_tx"], true);
        assert_eq!(json["spdif_out"], true);
        assert_eq!(json["ext_codec"], false);
        assert_eq!(json["uvc_xu"], true);
        assert_eq!(json["flash_save"], false);
        assert_eq!(json["s_series"], true);
        assert_eq!(json["osd"], true);
        assert_eq!(json["aspect_mode"], false);
        let roundtrip: MscfCaps = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip, v3b_caps);
    }

    #[test]
    fn v3b_116736_mscf_cap_osd_inspect_and_patch_preserves_osd_tail_byte_exact() {
        let orig_edid = make_valid_edid_256(0x21, 0x57, 0x5001);
        let new_edid = make_valid_edid_256(0x38, 0xA3, 0x5002);
        let cap_flags = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU | CAP_S_SERIES | CAP_OSD;
        let blob = make_sample_blob(TARGET_MS2131S, cap_flags, 0x7F00);

        // Build exact canonical 116,736 B (0x1C800) V3b image:
        // 0x00000..0x18033 V3a container + 0x18034..0x19FFF 0xFF pad
        // + 0x1A000..0x1C719 10,010 B 4bpp OSD slot 0 + 0x1C71A..0x1C7FF 230 B 0xFF pad.
        assert_eq!(OSD_SLOT0_PADDED_END, 116_736);
        let mut img = vec![0xFFu8; OSD_SLOT0_PADDED_END];
        img[0..16].copy_from_slice(&[
            0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x07, 26, 5, 21, 0,
        ]);
        img[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN]
            .copy_from_slice(&blob.to_bytes().unwrap());
        img[HEADER_LEN + 0x7F00..HEADER_LEN + 0x7F00 + orig_edid.len()].copy_from_slice(&orig_edid);

        let mut mirror = [0u8; V3_MIRROR_LEN];
        mirror.copy_from_slice(
            &img[HEADER_LEN + V3_COMMON_MIRROR_SRC
                ..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
        );
        img[HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
            .copy_from_slice(&mirror);

        // Deterministic 4bpp OSD slot 0 bitmap (10,010 B = 20,020 pixels):
        // 2,000 bytes 0xF0 (2,000 non-blank) + 1,000 bytes 0x07 (1,000 non-blank)
        // + 1,005 bytes 0xA5 (2,010 non-blank) + 6,005 bytes 0x00 (0 non-blank) = 5,010 non-blank.
        let osd_slice = &mut img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN];
        osd_slice[0..2_000].fill(0xF0);
        osd_slice[2_000..3_000].fill(0x07);
        osd_slice[3_000..4_005].fill(0xA5);
        osd_slice[4_005..OSD_BYTE_LEN].fill(0x00);

        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
        let csum = sum16(&img[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]);
        let tr = HEADER_LEN + V3_BANKED_CODE_LEN;
        img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
        img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

        let before = parse_image(&img).unwrap();
        assert_eq!(before.file_size, 116_736);
        assert_eq!(before.container_kind, ContainerKind::V3bBankedOsd);
        assert!(before.header_checksum_ok && before.code_checksum_ok);
        assert_eq!(before.osd_slots.len(), 1);
        let osd_before = &before.osd_slots[0];
        assert_eq!(osd_before.slot, 0);
        assert_eq!(osd_before.offset, OSD_SLOT0_OFFSET);
        assert_eq!(osd_before.byte_len, OSD_BYTE_LEN);
        assert_eq!(osd_before.non_blank_pixels, 5_010);
        assert_eq!(osd_before.total_pixels, 20_020);
        assert!((osd_before.coverage_pct - (5_010.0 * 100.0 / 20_020.0)).abs() < 1e-4);
        assert!(osd_before.preceding_pad_clean);
        assert_eq!(osd_before.sha256.len(), 64);

        let mscf_before = before.mscf.as_ref().expect("V3b MSCF decoded");
        assert!(mscf_before.crc_ok);
        assert_eq!(mscf_before.caps.raw, 0x6B);
        assert!(mscf_before.caps.osd);
        assert!(mscf_before.caps.uvc_xu);
        assert_eq!(
            mscf_before.caps.labels(),
            vec!["hdmi_tx", "spdif_out", "uvc_xu", "s_series", "osd"]
        );

        let orig_tail = img[V3_TRAILER_END..OSD_SLOT0_PADDED_END].to_vec();
        assert_eq!(orig_tail.len(), 116_736 - V3_TRAILER_END);

        let req = PatchRequest {
            profile: MscfProfile {
                vid: Some(0x345F),
                pid: Some(0x2133),
                video_name: Some("Open2131S OSD".into()),
                audio_name: Some("Open2131S Aud".into()),
                serial: Some("20260521".into()),
                nosig_mode: Some(NosigMode::HoldStream),
                raw_bypass_mode: Some(3),
                sharpness: Some(true),
                mjpeg_q_default: Some(MjpegQDefault::Q75),
                mjpeg_vehc_mode: Some(MjpegVehcMode::Stock),
                spdif_out_mode: Some(true),
                edid_mode: Some(EdidMode::Fallback),
                pu_def: Some([48, 52, 50, 56]),
                aspect_mode: None,
                deinterlace: Some(DeinterlaceMode::Bypass),
                rgb_limit: None,
                low_latency: Some(LowLatencyMode::Genlock),
            },
            edid: Some(new_edid.clone()),
        };

        let patched = patch_firmware_image(&img, &req).unwrap();
        assert_eq!(patched.bytes.len(), 116_736);
        assert_eq!(patched.container_kind, ContainerKind::V3bBankedOsd);
        assert!(patched.v3_mirror_synced);
        assert!(patched.edid_patched);
        assert_eq!(
            &patched.bytes[HEADER_LEN + V3_COMMON_MIRROR_SRC
                ..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
            &patched.bytes[HEADER_LEN + V3_BANK0_MIRROR_DST
                ..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        );
        assert_eq!(
            &patched.bytes[HEADER_LEN + V3_BANK0_MIRROR_DST
                ..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN],
            &new_edid[0xD0..0x100]
        );
        assert_eq!(
            &patched.bytes[V3_TRAILER_END..OSD_SLOT0_PADDED_END],
            orig_tail.as_slice()
        );

        let after = parse_image(&patched.bytes).unwrap();
        assert_eq!(after.container_kind, ContainerKind::V3bBankedOsd);
        assert!(after.header_checksum_ok && after.code_checksum_ok);
        assert_eq!(after.header.vid, Some(0x345F));
        assert_eq!(after.header.pid, Some(0x2133));
        assert_eq!(
            after.header.video_slot.value.as_deref(),
            Some("Open2131S OSD")
        );
        assert_eq!(
            after.header.audio_slot.value.as_deref(),
            Some("Open2131S Aud")
        );
        assert_eq!(after.osd_slots, before.osd_slots);

        let mscf_after = after.mscf.expect("patched V3b MSCF");
        assert!(mscf_after.crc_ok);
        assert_eq!(mscf_after.caps, mscf_before.caps);
        assert_eq!(mscf_after.body.nosig_mode, NosigMode::HoldStream);
        assert_eq!(mscf_after.body.raw_bypass_mode, 3);
        assert!(mscf_after.body.sharpness);
        assert_eq!(mscf_after.body.mjpeg_q_default, MjpegQDefault::Q75);
        assert_eq!(mscf_after.body.mjpeg_vehc_mode, MjpegVehcMode::Stock);
        assert!(mscf_after.body.spdif_out_mode);
        assert_eq!(mscf_after.body.edid_mode, EdidMode::Fallback);
        assert_eq!(mscf_after.body.pu_def, [48, 52, 50, 56]);
        assert_eq!(mscf_after.body.serial_override.as_deref(), Some("20260521"));
        assert_eq!(mscf_after.body.deinterlace, DeinterlaceMode::Bypass);
    }

    #[test]
    fn stamp_mscf_in_code_stamps_edid_addr_and_crc16() {
        let edid = make_valid_edid_256(0x3D, 0xB3, 0x2131);
        let mut code = vec![0xFFu8; 0x1000];
        let mscf_off = 0x0100usize;
        let edid_off = 0x0400usize;
        let mut raw = [0u8; MSCF_BLOB_LEN];
        raw[0..4].copy_from_slice(&MSCF_MAGIC);
        raw[4] = MSCF_SCHEMA_VER;
        raw[5] = MSCF_BLOB_LEN as u8;
        raw[6] = TARGET_MS2131;
        raw[7] = CAP_HDMI_TX;
        raw[8..11].copy_from_slice(&[1, 0, 0]);
        raw[11] = MSCF_POLICY_OFFSET;
        raw[14..16].copy_from_slice(&MSCF_EDID_LEN.to_le_bytes());
        raw[22..46].copy_from_slice(&MscfBody::default().to_bytes().unwrap());
        code[mscf_off..mscf_off + MSCF_BLOB_LEN].copy_from_slice(&raw);
        code[edid_off..edid_off + edid.len()].copy_from_slice(&edid);

        assert_eq!(find_mscf_magic_positions(&code), vec![mscf_off]);
        let stamped =
            stamp_mscf_in_code(&mut code, edid_off as u16, Some(mscf_off), false).unwrap();
        assert_eq!(stamped, mscf_off);

        let (found_off, blob) = find_mscf_in_code(&code).unwrap().unwrap();
        assert_eq!(found_off, mscf_off);
        assert_eq!(blob.edid_code_addr, edid_off as u16);
        assert!(blob.crc_ok);

        assert!(stamp_mscf_in_code(&mut code, edid_off as u16, Some(mscf_off + 2), false).is_err());
        code[edid_off] = 0xAA;
        assert!(stamp_mscf_in_code(&mut code, edid_off as u16, Some(mscf_off), false).is_err());
    }

    #[test]
    fn aspect_mode_codec_key_19_and_body_diff_roundtrip() {
        assert_eq!(AspectMode::default(), AspectMode::Stretch);
        assert_eq!(AspectMode::Stretch.to_raw(), 0);
        assert_eq!(AspectMode::Aspect.to_raw(), 1);
        assert_eq!(AspectMode::from_raw(0).unwrap(), AspectMode::Stretch);
        assert_eq!(AspectMode::from_raw(1).unwrap(), AspectMode::Aspect);
        assert_eq!(AspectMode::Native.to_raw(), 2);
        assert_eq!(AspectMode::from_raw(2).unwrap(), AspectMode::Native);
        assert_eq!(AspectMode::parse_str("native").unwrap(), AspectMode::Native);
        assert!(AspectMode::from_raw(3).is_err());
        assert_eq!(
            AspectMode::parse_str("stretch").unwrap(),
            AspectMode::Stretch
        );
        assert_eq!(AspectMode::parse_str("0").unwrap(), AspectMode::Stretch);
        assert_eq!(AspectMode::parse_str("aspect").unwrap(), AspectMode::Aspect);
        assert_eq!(AspectMode::parse_str("1").unwrap(), AspectMode::Aspect);
        assert!(AspectMode::parse_str("pillarbox").is_err());

        assert_eq!(CfgKey::AspectMode.id(), 19);
        assert_eq!(CfgKey::from_id(19), Some(CfgKey::AspectMode));
        assert_eq!(CfgKey::Deinterlace.id(), 20);
        assert_eq!(CfgKey::from_id(20), Some(CfgKey::Deinterlace));
        assert_eq!(CfgKey::RgbLimit.id(), 21);
        assert_eq!(CfgKey::from_id(21), Some(CfgKey::RgbLimit));
        assert_eq!(CfgKey::LowLatency.id(), 22);
        assert_eq!(CfgKey::from_id(22), Some(CfgKey::LowLatency));
        for bad_id in (11u8..=18).chain([23u8, 24, 255]) {
            assert_eq!(CfgKey::from_id(bad_id), None);
        }
        assert_eq!(CfgKey::parse_name("aspect_mode"), Some(CfgKey::AspectMode));
        assert_eq!(CfgKey::parse_name("aspect-mode"), Some(CfgKey::AspectMode));
        assert_eq!(CfgKey::parse_name("aspect"), Some(CfgKey::AspectMode));
        assert_eq!(CfgKey::AspectMode.parse_value("aspect").unwrap(), 1);
        assert_eq!(CfgKey::AspectMode.format_raw_value(0), "stretch");
        assert_eq!(CfgKey::AspectMode.format_raw_value(1), "aspect");

        let def = MscfBody::default();
        let mut live = def.clone();
        CfgKey::AspectMode.set_raw(&mut live, 1).unwrap();
        assert_eq!(live.aspect_mode, AspectMode::Aspect);
        assert_eq!(CfgKey::AspectMode.get_raw(&live), 1);

        let raw = live.to_bytes().unwrap();
        assert_eq!(raw[19], 1);
        assert_eq!(raw[20], 0);
        assert_eq!(&raw[21..24], &[0, 0, 0]);
        assert_eq!(MscfBody::from_bytes(&raw).unwrap(), live);

        let mut native_raw = raw;
        native_raw[19] = 2;
        assert_eq!(
            MscfBody::from_bytes(&native_raw).unwrap().aspect_mode,
            AspectMode::Native
        );
        let mut bad_raw = raw;
        bad_raw[19] = 3;
        assert!(MscfBody::from_bytes(&bad_raw).is_err());

        let diff_entries = live.diff_entries(&def);
        assert_eq!(diff_entries.len(), 1);
        assert_eq!(diff_entries[0].key, "aspect_mode");
        assert_eq!(diff_entries[0].live, "aspect");
        assert_eq!(diff_entries[0].default, "stretch");

        let diff_prof = live.diff_profile(&def);
        assert_eq!(diff_prof.aspect_mode, Some(AspectMode::Aspect));
        assert_eq!(
            diff_prof.policy_key_values().unwrap(),
            vec![(CfgKey::AspectMode, 1)]
        );
    }

    #[test]
    fn deinterlace_mode_codec_key_20_body_diff_and_v2_v3_patch() {
        assert_eq!(DeinterlaceMode::default(), DeinterlaceMode::Auto);
        assert_eq!(DeinterlaceMode::Auto.to_raw(), 0);
        assert_eq!(DeinterlaceMode::Bypass.to_raw(), 1);
        assert_eq!(DeinterlaceMode::from_raw(0).unwrap(), DeinterlaceMode::Auto);
        assert_eq!(
            DeinterlaceMode::from_raw(1).unwrap(),
            DeinterlaceMode::Bypass
        );
        assert!(DeinterlaceMode::from_raw(2).is_err());
        assert_eq!(
            DeinterlaceMode::parse_str("auto").unwrap(),
            DeinterlaceMode::Auto
        );
        assert_eq!(
            DeinterlaceMode::parse_str("0").unwrap(),
            DeinterlaceMode::Auto
        );
        assert_eq!(
            DeinterlaceMode::parse_str("bypass").unwrap(),
            DeinterlaceMode::Bypass
        );
        assert_eq!(
            DeinterlaceMode::parse_str("1").unwrap(),
            DeinterlaceMode::Bypass
        );
        assert!(DeinterlaceMode::parse_str("bob").is_err());

        assert_eq!(CfgKey::parse_name("deinterlace"), Some(CfgKey::Deinterlace));
        assert_eq!(
            CfgKey::parse_name("deinterlace_mode"),
            Some(CfgKey::Deinterlace)
        );
        assert_eq!(
            CfgKey::parse_name("deinterlace-mode"),
            Some(CfgKey::Deinterlace)
        );
        assert_eq!(CfgKey::parse_name("deint"), Some(CfgKey::Deinterlace));
        assert_eq!(CfgKey::Deinterlace.parse_value("bypass").unwrap(), 1);
        assert_eq!(CfgKey::Deinterlace.format_raw_value(0), "auto");
        assert_eq!(CfgKey::Deinterlace.format_raw_value(1), "bypass");

        let def = MscfBody::default();
        let mut live = def.clone();
        CfgKey::Deinterlace.set_raw(&mut live, 1).unwrap();
        assert_eq!(live.deinterlace, DeinterlaceMode::Bypass);
        assert_eq!(CfgKey::Deinterlace.get_raw(&live), 1);

        let raw = live.to_bytes().unwrap();
        assert_eq!(raw[19], 0);
        assert_eq!(raw[20], 1);
        assert_eq!(&raw[21..24], &[0, 0, 0]);
        assert_eq!(MscfBody::from_bytes(&raw).unwrap(), live);

        let mut bad_raw = raw;
        bad_raw[20] = 2;
        assert!(MscfBody::from_bytes(&bad_raw).is_err());

        let diff_entries = live.diff_entries(&def);
        assert_eq!(diff_entries.len(), 1);
        assert_eq!(diff_entries[0].key, "deinterlace");
        assert_eq!(diff_entries[0].live, "bypass");
        assert_eq!(diff_entries[0].default, "auto");

        let diff_prof = live.diff_profile(&def);
        assert_eq!(diff_prof.deinterlace, Some(DeinterlaceMode::Bypass));
        assert_eq!(
            diff_prof.policy_key_values().unwrap(),
            vec![(CfgKey::Deinterlace, 1)]
        );

        let edid = make_valid_edid_256(0x21, 0x57, 0x6001);
        let v2_blob = make_sample_blob(TARGET_MS2130, 0x00, 0x0400);
        let v2_img = pack_synthetic_v2(0x1000, 0x0200, 0x0400, &v2_blob, &edid);
        let v3_blob = make_sample_blob(TARGET_MS2130S, CAP_S_SERIES, 0x0400);
        let v3_img = pack_synthetic_v3(0x0200, 0x0400, &v3_blob, &edid, false);
        let req = PatchRequest {
            profile: MscfProfile {
                deinterlace: Some(DeinterlaceMode::Bypass),
                ..Default::default()
            },
            edid: None,
        };
        let patched_v2 = patch_firmware_image(&v2_img, &req).unwrap();
        assert_eq!(
            patched_v2.report.mscf.unwrap().body.deinterlace,
            DeinterlaceMode::Bypass
        );
        let patched_v3 = patch_firmware_image(&v3_img, &req).unwrap();
        assert_eq!(
            patched_v3.report.mscf.unwrap().body.deinterlace,
            DeinterlaceMode::Bypass
        );
    }

    #[test]
    fn low_latency_and_rgb_limit_key_21_22_body_diff_and_v2_v3_patch() {
        assert_eq!(LowLatencyMode::default(), LowLatencyMode::Auto);
        assert_eq!(LowLatencyMode::Auto.to_raw(), 0);
        assert_eq!(LowLatencyMode::Genlock.to_raw(), 1);
        assert_eq!(LowLatencyMode::from_raw(0).unwrap(), LowLatencyMode::Auto);
        assert_eq!(
            LowLatencyMode::from_raw(1).unwrap(),
            LowLatencyMode::Genlock
        );
        assert!(LowLatencyMode::from_raw(2).is_err());
        assert_eq!(
            LowLatencyMode::parse_str("auto").unwrap(),
            LowLatencyMode::Auto
        );
        assert_eq!(
            LowLatencyMode::parse_str("genlock").unwrap(),
            LowLatencyMode::Genlock
        );
        assert_eq!(
            LowLatencyMode::parse_str("on").unwrap(),
            LowLatencyMode::Genlock
        );
        assert!(LowLatencyMode::parse_str("bogus").is_err());
        assert_eq!(CfgKey::parse_name("low_latency"), Some(CfgKey::LowLatency));
        assert_eq!(CfgKey::parse_name("low-latency"), Some(CfgKey::LowLatency));
        assert_eq!(CfgKey::parse_name("genlock"), Some(CfgKey::LowLatency));
        assert_eq!(CfgKey::LowLatency.parse_value("genlock").unwrap(), 1);
        assert_eq!(CfgKey::LowLatency.format_raw_value(0), "auto");
        assert_eq!(CfgKey::LowLatency.format_raw_value(1), "genlock");

        let def = MscfBody::default();
        let mut live = def.clone();
        CfgKey::LowLatency.set_raw(&mut live, 1).unwrap();
        CfgKey::RgbLimit.set_raw(&mut live, 1).unwrap();
        assert_eq!(live.low_latency, LowLatencyMode::Genlock);
        assert_eq!(live.rgb_limit, RgbLimitMode::Off);

        let raw = live.to_bytes().unwrap();
        assert_eq!(raw[21], 1);
        assert_eq!(raw[22], 1);
        assert_eq!(raw[23], 0);
        assert_eq!(MscfBody::from_bytes(&raw).unwrap(), live);

        let mut bad_raw = raw;
        bad_raw[22] = 2;
        assert!(MscfBody::from_bytes(&bad_raw).is_err());

        let diff_prof = live.diff_profile(&def);
        assert_eq!(diff_prof.rgb_limit, Some(RgbLimitMode::Off));
        assert_eq!(diff_prof.low_latency, Some(LowLatencyMode::Genlock));
        assert_eq!(
            diff_prof.policy_key_values().unwrap(),
            vec![(CfgKey::RgbLimit, 1), (CfgKey::LowLatency, 1)]
        );

        let edid = make_valid_edid_256(0x21, 0x57, 0x6001);
        let v2_blob = make_sample_blob(TARGET_MS2130, 0x00, 0x0400);
        let v2_img = pack_synthetic_v2(0x1000, 0x0200, 0x0400, &v2_blob, &edid);
        let v3_blob = make_sample_blob(TARGET_MS2130S, CAP_S_SERIES, 0x0400);
        let v3_img = pack_synthetic_v3(0x0200, 0x0400, &v3_blob, &edid, false);
        let req = PatchRequest {
            profile: MscfProfile {
                rgb_limit: Some(RgbLimitMode::On),
                low_latency: Some(LowLatencyMode::Genlock),
                ..Default::default()
            },
            edid: None,
        };
        let patched_v2 = patch_firmware_image(&v2_img, &req).unwrap();
        let b2 = patched_v2.report.mscf.unwrap().body;
        assert_eq!(b2.rgb_limit, RgbLimitMode::On);
        assert_eq!(b2.low_latency, LowLatencyMode::Genlock);
        let patched_v3 = patch_firmware_image(&v3_img, &req).unwrap();
        let b3 = patched_v3.report.mscf.unwrap().body;
        assert_eq!(b3.rgb_limit, RgbLimitMode::On);
        assert_eq!(b3.low_latency, LowLatencyMode::Genlock);
    }

    #[test]
    fn runtime_edid_action_hold_ticks_and_prepare_128_or_256() {
        assert_eq!(
            EdidRuntimeAction::from_raw(0),
            Some(EdidRuntimeAction::Restore)
        );
        assert_eq!(
            EdidRuntimeAction::from_raw(1),
            Some(EdidRuntimeAction::Commit)
        );
        assert_eq!(
            EdidRuntimeAction::from_raw(2),
            Some(EdidRuntimeAction::HpdPulse)
        );
        assert_eq!(EdidRuntimeAction::from_raw(3), None);
        assert_eq!(EdidRuntimeAction::Restore.to_raw(), 0);
        assert_eq!(EdidRuntimeAction::Commit.to_raw(), 1);
        assert_eq!(EdidRuntimeAction::HpdPulse.to_raw(), 2);

        assert_eq!(EDID_HPD_HOLD_DEFAULT_MS, 300);
        assert_eq!(EDID_HPD_HOLD_DEFAULT_TICKS, 30);
        assert_eq!(edid_hold_ms_to_ticks(100), Ok(10));
        assert_eq!(edid_hold_ms_to_ticks(150), Ok(15));
        assert_eq!(edid_hold_ms_to_ticks(300), Ok(30));
        assert_eq!(edid_hold_ms_to_ticks(1000), Ok(100));
        assert_eq!(
            edid_hold_ms_to_ticks(99),
            Err(ProtoError::InvalidEdidHoldMs(99))
        );
        assert_eq!(
            edid_hold_ms_to_ticks(1001),
            Err(ProtoError::InvalidEdidHoldMs(1001))
        );

        let (staged256, sum256) = prepare_runtime_edid(&crate::proto::edid::OPEN_OMS_EDID).unwrap();
        assert_eq!(staged256, crate::proto::edid::OPEN_OMS_EDID);
        assert_eq!(sum256.size_bytes, 256);
        assert!(sum256.checksums_valid);

        let mut blk0 = [0u8; 128];
        blk0.copy_from_slice(&crate::proto::edid::OPEN_OMS_EDID[0..128]);
        blk0[126] = 0;
        let sum0: u8 = blk0[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        blk0[127] = 0u8.wrapping_sub(sum0);
        let (staged128, sum128) = prepare_runtime_edid(&blk0).unwrap();
        assert_eq!(&staged128[0..128], &blk0);
        assert_eq!(&staged128[128..256], &[0u8; 128]);
        assert_eq!(sum128.size_bytes, 128);
        assert!(sum128.checksums_valid);

        assert!(prepare_runtime_edid(&crate::proto::edid::OPEN_OMS_EDID[0..128]).is_err());

        assert!(prepare_runtime_edid(&[0u8; 64]).is_err());
        let mut bad_hdr = blk0;
        bad_hdr[0] = 0xFF;
        assert!(prepare_runtime_edid(&bad_hdr).is_err());
        let mut bad_blk0 = blk0;
        bad_blk0[127] ^= 0x01;
        assert!(prepare_runtime_edid(&bad_blk0).is_err());
        let mut bad_blk1 = crate::proto::edid::OPEN_OMS_EDID;
        bad_blk1[255] ^= 0x01;
        assert!(prepare_runtime_edid(&bad_blk1).is_err());
    }

    #[test]
    fn mscf_caps2_decodes_and_formats_cold_reset_without_touching_cap_flags() {
        assert_eq!(CAP_ASPECT_MODE, 0x80);
        assert_eq!(CAP_FLASH_SAVE, 0x10);
        assert_eq!(CAP2_COLD_RESET, 0x01);

        let none = MscfCaps2::from_bits(0x00);
        assert_eq!(none.raw, 0x00);
        assert_eq!(none.to_bits(), 0x00);
        assert!(!none.cold_reset);
        assert!(none.active_names().is_empty());
        assert_eq!(none.to_string(), "none");

        let cr = MscfCaps2::from_bits(CAP2_COLD_RESET);
        assert_eq!(cr.raw, 0x01);
        assert_eq!(cr.to_bits(), 0x01);
        assert!(cr.cold_reset);
        assert_eq!(cr.labels(), vec!["cold_reset"]);
        assert_eq!(cr.to_string(), "cold_reset");

        let extra = MscfCaps2::from_bits(0x81);
        assert_eq!(extra.raw, 0x81);
        assert!(extra.cold_reset);
        assert!(!extra.audio_mixer);
        assert!(!extra.uac_out);
        assert_eq!(extra.labels(), vec!["cold_reset"]);

        let full = MscfCaps2::from_bits(
            CAP2_COLD_RESET | CAP2_AUDIO_MIXER | CAP2_UAC_OUT | CAP2_TESTGEN | CAP2_LIVE_OSD,
        );
        assert_eq!(full.raw, 0x1F);
        assert!(full.cold_reset);
        assert!(full.audio_mixer);
        assert!(full.uac_out);
        assert!(full.testgen);
        assert!(full.live_osd);
        assert_eq!(
            full.labels(),
            vec![
                "cold_reset",
                "audio_mixer",
                "uac_out",
                "testgen",
                "live_osd"
            ]
        );
        assert_eq!(
            full.to_string(),
            "cold_reset, audio_mixer, uac_out, testgen, live_osd"
        );
    }

    #[test]
    fn config_presets_validate_and_hsdaoh_sets_raw_bit_exact_profile() {
        assert!(config_preset_names_csv().contains("hsdaoh"));
        assert!(find_config_preset("nonexistent").is_none());

        for preset in CONFIG_PRESETS {
            let prof = preset.profile();
            prof.validate().expect("preset must validate");
            assert!(
                prof.header_only_field_names().is_empty(),
                "preset '{}' must only contain runtime-compatible policy keys",
                preset.name
            );
            let toml_str = prof.to_toml_string().unwrap();
            let parsed = MscfProfile::from_toml_str(&toml_str).unwrap();
            assert_eq!(parsed, prof);
        }

        let hsdaoh = find_config_preset("HSDAOH").expect("case-insensitive hsdaoh lookup");
        assert_eq!(hsdaoh.name, "hsdaoh");
        let prof = hsdaoh.profile();
        assert_eq!(prof.raw_bypass_mode, Some(3));
        assert_eq!(prof.sharpness, Some(false));
        assert_eq!(prof.pu_def, Some([50, 50, 50, 50]));
        assert_eq!(prof.nosig_mode, Some(NosigMode::HoldStream));
        assert_eq!(prof.edid_mode, Some(EdidMode::Fallback));
        assert_eq!(prof.deinterlace, Some(DeinterlaceMode::Bypass));
        assert_eq!(prof.spdif_out_mode, None);
        assert_eq!(prof.aspect_mode, None);
    }

    #[test]
    fn mscf_source_flash_nvs_and_nvs_enums_roundtrip() {
        assert_eq!(MscfSource::from_raw(4), MscfSource::FlashNvs);
        assert_eq!(MscfSource::FlashNvs.to_raw(), 4);
        assert_eq!(MscfSource::FlashNvs.as_str(), "flash_nvs");
        assert_eq!(MscfSource::FlashNvs.to_string(), "flash_nvs");
        assert_eq!(
            serde_json::to_value(MscfSource::FlashNvs).unwrap(),
            serde_json::json!("flash_nvs")
        );

        assert_eq!(NvsAction::from_raw(0), Some(NvsAction::Status));
        assert_eq!(NvsAction::from_raw(1), Some(NvsAction::Save));
        assert_eq!(NvsAction::from_raw(2), Some(NvsAction::Reset));
        assert_eq!(NvsAction::from_raw(3), None);
        assert_eq!(NvsAction::Save.to_raw(), 1);
        assert_eq!(NvsAction::Reset.as_str(), "reset");

        assert_eq!(NvsState::from_raw(0), NvsState::Idle);
        assert_eq!(NvsState::from_raw(1), NvsState::Pending);
        assert_eq!(NvsState::from_raw(2), NvsState::Busy);
        assert_eq!(NvsState::from_raw(9), NvsState::Unknown(9));
        assert_eq!(NvsState::Busy.as_str(), "busy");

        assert_eq!(NvsErr::from_raw(0), NvsErr::Ok);
        assert_eq!(NvsErr::from_raw(1), NvsErr::Recovery);
        assert_eq!(NvsErr::from_raw(2), NvsErr::FlashSize);
        assert_eq!(NvsErr::from_raw(3), NvsErr::CodecBusy);
        assert_eq!(NvsErr::from_raw(4), NvsErr::SpiFail);
        assert_eq!(NvsErr::from_raw(5), NvsErr::BadArg);
        assert_eq!(NvsErr::from_raw(6), NvsErr::Unknown(6));
        assert_eq!(NvsErr::FlashSize.as_str(), "flash_size");
        assert_eq!(NvsErr::CodecBusy.as_str(), "codec_busy");
        assert_eq!(NvsErr::SpiFail.as_str(), "spi_fail");
    }

    #[test]
    fn tx_ctrl_state_cap_pattern_rgb_and_partial_privacy_warnings() {
        assert_eq!(CAP2_TX_CTRL, 0x20);
        let c2 = MscfCaps2::from_bits(CAP2_COLD_RESET | CAP2_TX_CTRL);
        assert!(c2.tx_ctrl);
        assert_eq!(c2.labels(), vec!["cold_reset", "tx_ctrl"]);

        assert_eq!(parse_cap_pattern("black").unwrap(), TX_CAP_PAT_BLACK_HW);
        assert_eq!(parse_cap_pattern("colorbar").unwrap(), 0x08);
        assert_eq!(parse_cap_pattern("grid").unwrap(), 0x05);
        assert_eq!(parse_cap_pattern("rgbw").unwrap(), 0x0C);
        assert_eq!(parse_cap_pattern("0x11").unwrap(), 0x11);
        assert_eq!(parse_cap_pattern("17").unwrap(), 0x11);
        assert!(parse_cap_pattern("18").is_err());
        assert_eq!(cap_pattern_name(0x11), "black");
        assert_eq!(cap_pattern_name(0x08), "colorbar");
        assert_eq!(cap_pattern_name(0x05), "grid");

        assert_eq!(parse_rgb_color("fosdem").unwrap(), TX_BLANK_FOSDEM_RGB);
        assert_eq!(parse_rgb_color("white").unwrap(), TX_BLANK_DEF_RGB);
        assert_eq!(parse_rgb_color("black").unwrap(), [0, 0, 0]);
        assert_eq!(matching_cap_pattern_for_rgb([0xFF, 0xFF, 0xFF]), Some(0x04));
        assert_eq!(matching_cap_pattern_for_rgb([0x00, 0x00, 0x00]), Some(0x11));
        assert_eq!(matching_cap_pattern_for_rgb([0x00, 0x00, 0xFF]), Some(0x01));
        assert_eq!(matching_cap_pattern_for_rgb([0x00, 0xFF, 0x00]), Some(0x02));
        assert_eq!(matching_cap_pattern_for_rgb([0xFF, 0x00, 0x00]), Some(0x03));
        assert_eq!(matching_cap_pattern_for_rgb(TX_BLANK_FOSDEM_RGB), None);
        assert_eq!(parse_rgb_color("blue").unwrap(), [0, 0, 255]);
        assert_eq!(parse_rgb_color("#1234AB").unwrap(), [0x12, 0x34, 0xAB]);
        assert_eq!(parse_rgb_color("0x010203").unwrap(), [1, 2, 3]);
        assert_eq!(parse_rgb_color("10, 20, 30").unwrap(), [10, 20, 30]);
        assert!(parse_rgb_color("notacolor").is_err());
        assert!(parse_rgb_color("#12345G").is_err());
        assert!(parse_rgb_color("0x12345").is_err());
        assert!(parse_rgb_color("#1234567").is_err());
        assert!(parse_rgb_color("10,20").is_err());
        assert!(parse_rgb_color("300,0,0").is_err());

        // Default page0/page1: unblanked, cap_pattern = 0x11 (black)
        let def = TxCtrlState::from_pages([0x0A, 0, 0, 0], [0x20, 0, 0, TX_CAP_PAT_BLACK_HW << 3])
            .unwrap();
        assert!(!def.tx_blank_en);
        assert!(!def.cap_blank_en);
        assert!(def.blank_mute_aud);
        assert!(def.p21_btn_en);
        assert!(def.auto_avmute);
        assert_eq!(def.cap_pattern, TX_CAP_PAT_BLACK_HW);
        assert_eq!(def.cap_pattern_name, "black");
        assert_eq!(def.privacy_scope(true), TxBlankScope::Off);
        assert!(def.partial_privacy_warning(true).is_none());

        // Both blanked: no partial warning
        let both =
            TxCtrlState::from_pages([0x81, 0, 0, 0x40], [0x20, 0, 12, TX_CAP_PAT_BLACK_HW << 3])
                .unwrap();
        assert_eq!(both.privacy_scope(true), TxBlankScope::Both);
        assert!(both.partial_privacy_warning(true).is_none());
        assert_eq!(both.aud_vol_db, Some(-6.0));

        // Loopout-only: warns USB capture is STILL LIVE
        let lo = TxCtrlState::from_pages([0x01, 0, 0, 0], [0x20, 0, 0, 0]).unwrap();
        assert_eq!(lo.privacy_scope(true), TxBlankScope::Loopout);
        assert!(
            lo.partial_privacy_warning(true)
                .unwrap()
                .contains("USB CAPTURE IS STILL LIVE")
        );

        // Capture-only: warns HDMI loop-out is STILL LIVE (only on HDMI TX boards)
        let cap = TxCtrlState::from_pages([0x80, 0, 0, 0], [0x20, 0, 0, 0]).unwrap();
        assert_eq!(cap.privacy_scope(true), TxBlankScope::Capture);
        assert!(
            cap.partial_privacy_warning(true)
                .unwrap()
                .contains("HDMI LOOP-OUT IS STILL LIVE")
        );
        assert!(cap.partial_privacy_warning(false).is_none());
    }
}
