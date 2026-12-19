// SPDX-License-Identifier: GPL-2.0-only

//! Pure protocol, container parser, MSCF config codec, and register decoders for MacroSilicon MS213x devices.
//!
//! Default diagnostic paths (`wire::ReadOnlyCmd` / `validate_xfer8_report`) are strictly
//! read-only plus volatile open-firmware RAM config (`0xA0` subcommands `0x00..=0x0C`).
//! Flash and setup opcodes are type-isolated under `wire::FlashCmd` / `validate_flash_report`,
//! which permanently bans chip-erase opcodes (`0xFE`, `0xFF`), Report ID 0 on S-series /
//! `345f:0001`, IDATA writes (`addr < 0x0100`), non-whitelisted SFR writes, and SDRAM bulk ops.

pub mod audio;
pub mod cfg;
pub mod chip;
pub mod edid;
pub mod edid_presets;
pub mod hdmi;
pub mod image;
pub mod regs;
pub mod video;
pub mod wire;

pub use hdmi::{HdrEotf, HdrStaticMetadata, compute_pixel_clock_hz, decode_drm_infoframe};
pub use regs::{
    RX_PKT_DRM_HDR, RX_PKT_DRM_LEN, TELEMETRY_EXT_MAGIC, TELEMETRY_EXT_VER, TelemetryExt,
    TelemetryMirror, XRAM_TELEMETRY_BASE, XRAM_TELEMETRY_EXT_BASE, XRAM_TELEMETRY_EXT_LEN,
    XRAM_TELEMETRY_LEN, decode_telemetry_ext, decode_telemetry_mirror,
};

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProtoError {
    #[error(
        "refusing unnumbered Report ID 0 on S-series device {vid:04x}:{pid:04x} (USB 1.1 full-speed descriptor; Report 0 falls through to flash_write)"
    )]
    UnsupportedFullSpeedS { vid: u16, pid: u16 },

    #[error("refusing Report ID 0 on S-series device {vid:04x}:{pid:04x}")]
    ForbiddenReport0OnS { vid: u16, pid: u16 },

    #[error("unexpected HID report descriptor (length {len} bytes)")]
    UnexpectedReportDescriptor { len: usize },

    #[error("report ID mismatch: expected 0x{expected:02x}, got 0x{actual:02x}")]
    ReportIdMismatch { expected: u8, actual: u8 },

    #[error("opcode 0x{0:02x} is not in the permitted HID opcode whitelist")]
    ForbiddenOpcode(u8),

    #[error("chip-erase opcode 0x{0:02x} is permanently forbidden (use sector-by-sector 0xFB)")]
    ForbiddenChipErase(u8),

    #[error("opcode 0x{0:02x} is not in the permitted flash/setup HID opcode whitelist")]
    ForbiddenFlashOpcode(u8),

    #[error(
        "atomic cold reset (0xFC 0x5A 0xA5 0x3C) is only permitted on V2/V3 MS213x devices using Report ID 1"
    )]
    ForbiddenColdReset,

    #[error("0xB6 write to IDATA address 0x{0:04x} (< 0x0100) is forbidden")]
    ForbiddenWriteIdata(u16),

    #[error("SFR 0x{sfr:02x} is not writable on family {family}")]
    UnwritableSfr { family: chip::ChipFamily, sfr: u8 },

    #[error("bulk arm mem_sel 0x{0:02x} is forbidden (must be 0x00 for flash)")]
    ForbiddenBulkMemSel(u8),

    #[error("flash offset 0x{0:08x} exceeds 24-bit address space")]
    FlashOffsetOutOfRange(u32),

    #[error("flash burst length {0} out of valid range 1..=4096")]
    InvalidBurstLength(u16),

    #[error("flash burst drain offset {0} exceeds maximum 4088")]
    InvalidBurstDrainOffset(u16),

    #[error(
        "0xE7 bulk flash arm must use bulk_read_flash_chunk, never xfer8 (GET_REPORT(1) overflows cmd_buf)"
    )]
    BulkArmDisallowedInXfer8,

    #[error("bulk arm length {0} out of valid range 1..=4095")]
    InvalidBulkLength(u16),

    #[error("XDATA address 0x{0:04x} is below 0x0100; use read_idata for 0x00..=0xFF")]
    XdataLowRange(u16),

    #[error("unexpected reply echo: expected {expected}, got {actual}")]
    ReplyEchoMismatch { expected: String, actual: String },

    #[error("flash size query unsupported for chip family {0}")]
    UnsupportedFlashSizeFamily(chip::ChipFamily),

    #[error("image too short: need at least {needed} bytes, got {actual}")]
    ImageTooShort { needed: usize, actual: usize },

    #[error("image too large: {actual} bytes exceeds maximum {max} bytes")]
    ImageTooLarge { max: usize, actual: usize },

    #[error("unknown container magic {0:02x} {1:02x}")]
    UnknownContainerMagic(u8, u8),

    #[error("V2 code_len 0x{0:04x} out of valid range 0x0001..=0xFC00")]
    InvalidV2CodeLen(u16),

    #[error("V3 banked container B0:FFD0..FFFF does not mirror C:7FD0..7FFF")]
    V3MirrorMismatch,

    #[error("MSCF metadata disagrees with container family: {0}")]
    MscfFamilyMismatch(String),

    #[error("invalid flash image: {0}")]
    InvalidFlashImage(String),

    #[error(
        "could not resolve container layout for code_len field 0x{field:04x} in {file_size}-byte image"
    )]
    InvalidContainerLayout { field: u16, file_size: usize },

    #[error("invalid EDID data: {0}")]
    InvalidEdid(&'static str),

    #[error(
        "open-firmware config subcommand 0x{0:02x} is forbidden (only 0x00..=0x08 volatile RAM subcommands are permitted)"
    )]
    ForbiddenOpenCfgSub(u8),

    #[error("invalid testgen action 0x{0:02x} (expected 0=get, 1=set)")]
    InvalidTestgenAction(u8),

    #[error(
        "invalid testgen mode 0x{0:02x} (expected 0=off, 1=smpte, 2=checker, 3=ramp, 4=avsync)"
    )]
    InvalidTestgenMode(u8),

    #[error("invalid live OSD action 0x{0:02x} (expected 0=status, 1=begin, 2=commit, 3=clear)")]
    InvalidOsdLiveAction(u8),

    #[error("invalid live OSD payload length {0} bytes (expected 1..=10010)")]
    InvalidOsdLiveLen(u16),

    #[error("invalid runtime EDID action 0x{0:02x} (expected 0=restore, 1=commit, 2=hpd_pulse)")]
    InvalidEdidAction(u8),

    #[error("invalid EDID HPD hold duration {0} ms (expected 100..=1000 ms)")]
    InvalidEdidHoldMs(u16),

    #[error("open-firmware config body offset {0} out of valid range 0..24")]
    InvalidOpenCfgOffset(u8),

    #[error(
        "open-firmware config key_id {0} is not a valid runtime key (expected 0..=10, 19, or 20)"
    )]
    InvalidOpenCfgKey(u8),

    #[error("invalid value {value} for {key} (expected {expected})")]
    InvalidOpenCfgValue {
        key: &'static str,
        value: u8,
        expected: &'static str,
    },

    #[error("open-firmware device rejected config command: {0}")]
    OpenCfgDevice(#[from] wire::OpenCfgErr),

    #[error("no MSCF config block found in firmware image")]
    MscfNotFound,

    #[error("found {count} MSCF magic occurrences in firmware image (expected exactly 1)")]
    MscfDuplicate { count: usize },

    #[error("MSCF CRC-16 mismatch: stored 0x{stored:04X}, computed 0x{computed:04X}")]
    MscfBadCrc { stored: u16, computed: u16 },

    #[error("invalid MSCF config: {0}")]
    InvalidMscf(String),

    #[error("offline patching only supports 3C C3 SPI flash containers (got {0})")]
    UnsupportedPatchContainer(image::ContainerKind),

    #[error(
        "refusing to patch image with invalid container checksums (header_ok={header_ok}, code_ok={code_ok})"
    )]
    CorruptInputImage { header_ok: bool, code_ok: bool },

    #[error("failed to parse config profile: {0}")]
    ProfileParse(String),

    #[error("invalid OSD image input: {0}")]
    InvalidOsdInput(String),

    #[error(
        "OSD slot 0 patching requires a V3b banked+OSD container (>= {needed} bytes), got {kind} ({actual} bytes)"
    )]
    UnsupportedOsdContainer {
        kind: image::ContainerKind,
        actual: usize,
        needed: usize,
    },
}
