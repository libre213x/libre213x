// SPDX-License-Identifier: GPL-2.0-only

//! Guarded SPI NOR flash programming, HID-only recovery mode switching, SPI pad/controller
//! initialization, dry-run verification, and 100% post-flash SHA-256 readback verification.
//!
//! Safety invariants:
//! - Default `Device::dump_firmware()` in `flash.rs` stays strictly zero-write.
//! - Chip-erase opcodes (`0xFE`, `0xFF`) are permanently absent; only `ceil(len/4096)` 4 KiB
//!   sectors are erased via `0xFB`, preserving V2 sector `0xF000` (`0x00FC40` per-unit serial).
//! - Pre-existing `345f:0001` / ROM devices are snapshotted before `0xFC 0x01` and excluded
//!   during strict same-port re-enumeration polling.
//! - Family mismatch (`V2` vs `V3`) is unoverridable; MSCF `target_id` mismatch refuses before
//!   `0xFC 0x01` unless explicitly overridden.
//! - Post-flash readback SHA-256 mismatch leaves the chip parked in HID-only mode (ignoring
//!   `reboot` / `exit_hid_only`) with explicit backup restore guidance.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::hid::{
    DeviceBackend, DeviceSelector, Transport, TransportError, TransportKind, phys_port_prefix,
};
use crate::proto::ProtoError;
use crate::proto::cfg::MscfTarget;
use crate::proto::chip::{ChipFamily, ChipModel, is_hid_only_pid, pid_to_target_id};
use crate::proto::image::{
    ContainerKind, FLASH_SERIAL_OFFSET_V2, FLASH_SERIAL_OFFSET_V3, FlashImageInfo, HEADER_LEN,
    OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END, OSD_SLOT1_OFFSET, OSD_SLOT1_PADDED_END, TRAILER_LEN,
    V2_MAX_CODE_LEN, V3_TRAILER_END, parse_image, sha256_hex, validate_flash_image,
};
use crate::proto::regs::{
    PIN_MUX_ALT_BIT, PIN_MUX_SPI_BIT, REG_PIN_MUX, SFR_P2, SFR_P3, SFR_SPIM_CFG, SFR_SPIM_CMD,
    SFR_SPIM_CTRL, SPI_IN_GPIOS, SPI_OUT_GPIOS, SPIM_CFG_ENABLE_MASK, SPIM_CMD_NEXT,
    SPIM_CTRL_BURST_MASK,
};
use crate::proto::wire::{
    BULK_CHUNK_MAX, BULK_REPORT_ID, BULK_REPORT_LEN, FlashCmd, Framing, SECTOR_SIZE,
    encode_flash_report, is_sfr_writable,
};

use crate::chip::device::{ChipInfo, Device};
use crate::chip::error::ChipError;
use crate::chip::flash::{DumpScope, FirmwareDump, FlashReadMethod};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteMode {
    /// Auto-probe Report 3 bulk write -> `0x34` 4-byte write -> `0xF6` 1-byte write.
    #[default]
    Auto,
    /// Require `0xE7` + Report 3 bulk write (fail if unavailable).
    Bulk,
    /// Require `0x34` 4-byte write (with `0xF6` for trailing < 4 bytes).
    Write4b,
    /// Force `0xF6` 1-byte write.
    Write1b,
}

impl WriteMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Bulk => "bulk",
            Self::Write4b => "4b",
            Self::Write1b => "1b",
        }
    }
}

impl fmt::Display for WriteMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlashWriteMethod {
    BulkReport3,
    Write4B,
    Write1B,
    None,
}

impl FlashWriteMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BulkReport3 => "0xE7+Report3",
            Self::Write4B => "0x34-4B",
            Self::Write1B => "0xF6-1B",
            Self::None => "none",
        }
    }
}

/// Pre-`0xFC` identity captured so `exit_hid_only` can restore stock volatile descriptors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidOnlyOrigin {
    pub orig_vid: u16,
    pub orig_pid: u16,
    pub orig_iface: u16,
    pub orig_pin_mux: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashEvent {
    Log(String),
    Progress {
        phase: &'static str,
        done: u32,
        total: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashPlan {
    pub device_path: String,
    pub vid: u16,
    pub pid: u16,
    pub family: ChipFamily,
    pub image_label: String,
    pub image_size: usize,
    pub image_sha256: String,
    pub num_sectors: usize,
    pub erase_end_offset: usize,
    pub flash_size: u32,
}

#[derive(Debug, Clone)]
pub struct DryRunOptions {
    pub selector: DeviceSelector,
    pub expect_backup_bytes: Option<Vec<u8>>,
    pub expect_backup_label: Option<String>,
    pub expect_sha256: Option<String>,
    pub read_len: Option<u32>,
    pub already_hid_only: bool,
    pub exit_hid_only: bool,
    pub reenum_timeout_secs: f64,
}

impl Default for DryRunOptions {
    fn default() -> Self {
        Self {
            selector: DeviceSelector::default(),
            expect_backup_bytes: None,
            expect_backup_label: None,
            expect_sha256: None,
            read_len: None,
            already_hid_only: false,
            exit_hid_only: false,
            reenum_timeout_secs: 10.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DryRunReport {
    pub device_path: String,
    pub vid: u16,
    pub pid: u16,
    pub family: ChipFamily,
    pub model: ChipModel,
    pub unshifted_report1: bool,
    pub pin_mux: u8,
    pub spim_cfg: u8,
    pub reported_flash_size: u32,
    pub read_len: u32,
    pub read_method: FlashReadMethod,
    pub sha256: String,
    pub expected_sha256: Option<String>,
    pub prefix_compared_len: Option<usize>,
    pub matched: Option<bool>,
    pub image_valid: bool,
    pub image_error: Option<String>,
    pub container_kind: Option<ContainerKind>,
    pub exited_hid_only: bool,
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct FlashOptions {
    pub selector: DeviceSelector,
    pub image_bytes: Vec<u8>,
    pub image_label: String,
    pub verify_backup_bytes: Option<Vec<u8>>,
    pub verify_backup_label: Option<String>,
    pub force_skip_backup_check: bool,
    pub allow_target_mismatch: bool,
    pub already_hid_only: bool,
    pub wait_replug: bool,
    pub reboot: bool,
    pub exit_hid_only: bool,
    pub write_mode: WriteMode,
    pub reenum_timeout_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlashReport {
    pub device_path: String,
    pub vid: u16,
    pub pid: u16,
    pub family: ChipFamily,
    pub model: ChipModel,
    pub unshifted_report1: bool,
    pub image_size: usize,
    pub container_kind: ContainerKind,
    pub image_sha256: String,
    pub readback_sha256: String,
    pub reported_flash_size: u32,
    pub sectors_erased: usize,
    pub write_method: FlashWriteMethod,
    pub readback_method: FlashReadMethod,
    pub backup_verified: bool,
    pub backup_sha256: Option<String>,
    pub exited_hid_only: bool,
    #[serde(default)]
    pub cold_reboot_attempted: bool,
    #[serde(default)]
    pub cold_rebooted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_reboot_device_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_reboot_vid: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_reboot_pid: Option<u16>,
    pub warnings: Vec<String>,
}

/// Validate that `img_info` matches `chip` silicon family (unoverridable) and MSCF `target_id`
/// (cross-checked against normal-mode PID `345f:2130..2133` and/or `open_cfg.target_id`).
///
/// Must be called BEFORE sending `0xFC 0x01` so mismatched images never disturb the device.
pub fn check_target_id_match(
    img_info: &FlashImageInfo,
    chip: &ChipInfo,
    allow_target_mismatch: bool,
) -> Result<Option<String>, ChipError> {
    // Silicon family (V2 flat vs V3 banked) is NEVER overridable.
    if img_info.family != chip.family {
        return Err(ChipError::FamilyMismatch {
            image_family: img_info.family,
            chip_family: chip.family,
            chip_id0: chip.chip_id.id_ff00[0],
        });
    }

    let Some(ref mscf) = img_info.mscf else {
        return Ok(None);
    };
    let img_tid = mscf.target_id;
    let img_name = MscfTarget::from_raw(img_tid).to_string();

    let mut checks: Vec<(String, u8)> = Vec::new();
    if let Some(pid_tid) = pid_to_target_id(chip.usb.vid, chip.usb.pid) {
        checks.push((
            format!("PID {:04x}:{:04x}", chip.usb.vid, chip.usb.pid),
            pid_tid,
        ));
    }
    if let Some(ref cfg) = chip.open_cfg {
        if !matches!(MscfTarget::from_raw(cfg.target_id), MscfTarget::Unknown(_)) {
            checks.push((format!("open_cfg 0x{:02X}", cfg.target_id), cfg.target_id));
        }
    }

    let mismatches: Vec<String> = checks
        .into_iter()
        .filter(|(_, tid)| *tid != img_tid)
        .map(|(src, tid)| format!("{src} ({})", MscfTarget::from_raw(tid)))
        .collect();

    if mismatches.is_empty() {
        return Ok(None);
    }

    let device_detail = mismatches.join(", ");
    if allow_target_mismatch {
        return Ok(Some(format!(
            "WARNING: target ID mismatch: image MSCF target is 0x{img_tid:02X} ({img_name}) but connected device reports {device_detail}; continuing due to --allow-target-mismatch"
        )));
    }

    Err(ChipError::TargetIdMismatch {
        image_target_id: img_tid,
        image_target_name: img_name,
        device_detail,
    })
}

impl<T: Transport> Device<T> {
    pub fn write_xdata_u8(&mut self, addr: u16, value: u8) -> Result<(), ChipError> {
        let rep = encode_flash_report(FlashCmd::WriteData { addr, value }, self.info.framing)?;
        self.transport.send_flash_cmd(&rep)?;
        Ok(())
    }

    /// Write one whitelisted 8051 SFR (`0xC6`, 23 V2 / 26 V3; never `0xFD` or `0xFF`).
    pub fn write_sfr(&mut self, sfr: u8, value: u8) -> Result<(), ChipError> {
        if !is_sfr_writable(self.info.family, sfr) {
            return Err(ChipError::Proto(ProtoError::UnwritableSfr {
                family: self.info.family,
                sfr,
            }));
        }
        let rep = encode_flash_report(FlashCmd::WriteSfr { sfr, value }, self.info.framing)?;
        self.transport.send_flash_cmd(&rep)?;
        Ok(())
    }

    /// Configure and verify SPI master pads, SFRs, and `PIN_MUX` bit 4 on V2 and V3.
    ///
    /// Configures `P2 |= 0x1C`, `P3 = (P3 | 0x20) & !0x1C`, `SPIM_CFG |= 0xD0`,
    /// `SPIM_CTRL &= !0xC0`, `SPIM_CMD = 0xC0`, `PIN_MUX = (PIN_MUX & !0x80) | 0x10`,
    /// then reads back and enforces `PIN_MUX[4] == 1 && SPIM_CFG & 0xD0 == 0xD0 && P3 & 0x04 == 0`.
    pub fn ensure_spi_ready(&mut self) -> Result<(u8, u8), ChipError> {
        if self.info.family == ChipFamily::V1 {
            return Err(ChipError::Unsupported(
                "SPI flash access is only supported on V2/V3 MS213x devices",
            ));
        }

        let pin_mux_init = self.read_xdata_u8(REG_PIN_MUX)?;
        let spim_cfg_init = self.read_sfr(SFR_SPIM_CFG)?;
        let p3_init = self.read_sfr(SFR_P3)?;

        // Always configure volatile SPI pads/ctrl so both V2 (where stock 0xFC leaves PIN_MUX
        // clear and P3|=0x3C) and V3 (where stock MS2130S boots with SPIM_CFG=0x10) start clean.
        // Read-only stubs ignore 0xB6/0xC6 and fail loudly at the verification readback if gated.
        if let (Ok(p2), Ok(spim_ctrl)) = (self.read_sfr(SFR_P2), self.read_sfr(SFR_SPIM_CTRL)) {
            let _ = self.write_sfr(SFR_P2, p2 | SPI_OUT_GPIOS);
            let _ = self.write_sfr(SFR_P3, (p3_init | SPI_IN_GPIOS) & !SPI_OUT_GPIOS);
            let _ = self.write_sfr(SFR_SPIM_CFG, spim_cfg_init | SPIM_CFG_ENABLE_MASK);
            let _ = self.write_sfr(SFR_SPIM_CTRL, spim_ctrl & !SPIM_CTRL_BURST_MASK);
            let _ = self.write_sfr(SFR_SPIM_CMD, SPIM_CMD_NEXT);
            let _ = self.write_xdata_u8(
                REG_PIN_MUX,
                (pin_mux_init & !PIN_MUX_ALT_BIT) | PIN_MUX_SPI_BIT,
            );
        }

        let pin_mux = self.read_xdata_u8(REG_PIN_MUX)?;
        let spim_cfg = self.read_sfr(SFR_SPIM_CFG)?;
        let p3 = self.read_sfr(SFR_P3)?;
        if (pin_mux & PIN_MUX_SPI_BIT) == 0
            || (spim_cfg & SPIM_CFG_ENABLE_MASK) != SPIM_CFG_ENABLE_MASK
            || (p3 & 0x04) != 0
        {
            return Err(ChipError::SpiSetupFailed {
                pin_mux,
                spim_cfg,
                p3,
            });
        }

        self.info.pin_mux = Some(pin_mux);
        self.info.spim_cfg = Some(spim_cfg);
        Ok((pin_mux, spim_cfg))
    }

    fn has_stock_v3_desc_layout(&mut self) -> bool {
        for (hs_addr, ss_addr) in [(0x1050u16, 0x1062u16), (0x104Fu16, 0x1061u16)] {
            if let (Ok(hs), Ok(ss)) = (self.read_xdata(hs_addr, 4), self.read_xdata(ss_addr, 4)) {
                if hs == [0x12, 0x01, 0x00, 0x02] && ss == [0x12, 0x01, 0x20, 0x03] {
                    return true;
                }
            }
        }
        false
    }

    /// Send `0xFC 0x01` to enter HID-only mode, including stock V3 `stream_live` spin unstick.
    pub fn send_enter_hid_only_cmd(&mut self) -> Result<(), ChipError> {
        let stock_v3 = self.info.open_cfg.is_none()
            && self.info.family == ChipFamily::V3
            && self.has_stock_v3_desc_layout();

        let enter_rep =
            encode_flash_report(FlashCmd::HidOnlySet { enabled: true }, self.info.framing)?;
        self.transport.send_flash_cmd(&enter_rep)?;

        if !stock_v3 {
            return Ok(());
        }

        // Stock V3 firmware can spin waiting for stream_live != 0 when a UVC probe
        // left streaming flags set without starting capture, starving the main loop.
        if let (Ok(idata_33), Ok(flag_3f02), Ok(stream_live)) = (
            self.read_idata(0x33, 4),
            self.read_xdata_u8(0x3F02),
            self.read_xdata_u8(0x12B2),
        ) {
            if flag_3f02 == 1 && stream_live == 0 && idata_33[0] != 0 && idata_33[3] != 0 {
                let _ = self.write_xdata_u8(0x12B2, 1);
            }
        }

        Ok(())
    }

    fn restore_stock_hid_only_ram(&mut self, origin: HidOnlyOrigin) -> bool {
        let candidates: &[(u16, u16, u16)] = match self.info.family {
            ChipFamily::V3 => &[(0x1050, 0x1062, 0x119A), (0x104F, 0x1061, 0x119A)],
            ChipFamily::V2 => &[(0x1BE7, 0x1BF9, 0x119A), (0x1A8C, 0x1A9E, 0x119A)],
            ChipFamily::V1 => return false,
        };
        let [vid_lo, vid_hi] = origin.orig_vid.to_le_bytes();
        let [pid_lo, pid_hi] = origin.orig_pid.to_le_bytes();
        let expect_hs = [
            0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, vid_lo, vid_hi, 0x01, 0x00,
        ];
        let expect_ss = [
            0x12, 0x01, 0x20, 0x03, 0x00, 0x00, 0x00, 0x09, vid_lo, vid_hi, 0x01, 0x00,
        ];

        for &(hs_addr, ss_addr, if_hid_addr) in candidates {
            let (Ok(hs), Ok(ss), Ok(if_hid)) = (
                self.read_xdata(hs_addr, 12),
                self.read_xdata(ss_addr, 12),
                self.read_xdata_u8(if_hid_addr),
            ) else {
                return false;
            };
            if hs == expect_hs && ss == expect_ss && if_hid == 0xFF {
                for base in [hs_addr, ss_addr] {
                    if self.write_xdata_u8(base + 4, 0xEF).is_err()
                        || self.write_xdata_u8(base + 5, 0x02).is_err()
                        || self.write_xdata_u8(base + 6, 0x01).is_err()
                        || self.write_xdata_u8(base + 10, pid_lo).is_err()
                        || self.write_xdata_u8(base + 11, pid_hi).is_err()
                    {
                        return false;
                    }
                }
                return self
                    .write_xdata_u8(if_hid_addr, origin.orig_iface as u8)
                    .is_ok();
            }
        }
        false
    }

    /// Clear `hid_only` (`0xFC 0x00`) and trigger soft USB re-enumeration (`0xB6 DD FF 5A`).
    ///
    /// When `origin` is provided on stock firmware (e.g. dry-run / dump exit), restores the
    /// volatile RAM USB descriptors and `if_hid` byte clobbered by stock `0xFC 0x01`, then
    /// routes the final `REG_PIN_MUX` restore and `0xB6 DD FF 5A` via `bmRequestType = 0x20`
    /// (`Recipient::Device`, `wIndex = orig_iface`) on USB control transports.
    pub fn exit_hid_only(&mut self, origin: Option<HidOnlyOrigin>) -> Result<(), ChipError> {
        let mut restored_stock = false;
        if self.info.open_cfg.is_none() {
            if let Some(orig) = origin {
                if !is_hid_only_pid(orig.orig_vid, orig.orig_pid) {
                    restored_stock = self.restore_stock_hid_only_ram(orig);
                }
            }
        }

        let clear_rep =
            encode_flash_report(FlashCmd::HidOnlySet { enabled: false }, self.info.framing)?;
        match self.transport.send_flash_cmd(&clear_rep) {
            Ok(()) => {}
            Err(TransportError::Hid(_) | TransportError::Usb(_)) => return Ok(()),
            Err(e) => return Err(e.into()),
        }

        // Stock 0xFC 0x00 clears hid_only without re-enumerating, disabling wIndex=0 HID
        // routing. Route final volatile restores via RECIP_DEVICE (0x20) + wIndex=orig_iface.
        // After hid_only=0, stock V2 drops back to unnumbered Report 0 while V3 stays Report 1.
        if restored_stock
            && matches!(
                self.info.usb.transport_kind,
                TransportKind::Usbfs | TransportKind::Mock
            )
        {
            if let Some(orig) = origin {
                let prefix = if self.info.family == ChipFamily::V2 {
                    Framing::UnnumberedReport0
                } else {
                    self.info.framing
                };
                if let Some(orig_pm) = orig.orig_pin_mux {
                    if let Ok(pin_rep) = encode_flash_report(
                        FlashCmd::WriteData {
                            addr: REG_PIN_MUX,
                            value: orig_pm,
                        },
                        prefix,
                    ) {
                        let _ =
                            self.transport
                                .send_raw_device_feature(0x20, orig.orig_iface, &pin_rep);
                    }
                }
                if let Ok(reenum_rep) = encode_flash_report(FlashCmd::SoftReenum, prefix) {
                    let _ =
                        self.transport
                            .send_raw_device_feature(0x20, orig.orig_iface, &reenum_rep);
                }
                return Ok(());
            }
        }

        // Open firmware may already disconnect on 0xFC 0x00, so ignore disconnect errors.
        let reenum_rep = encode_flash_report(FlashCmd::SoftReenum, self.info.framing)?;
        let _ = self.transport.send_flash_cmd(&reenum_rep);
        Ok(())
    }

    /// Send the 4-byte recovery-only atomic Mask ROM cold reset (`0xFC 0x5A 0xA5 0x3C`).
    ///
    /// Strictly gated: refuses unless silicon is V2/V3 (`MS213x`), `CAP2_COLD_RESET` was
    /// confirmed via `0xA0 0x06`, and the device is currently in HID-only recovery mode.
    pub fn send_cold_reset_cmd(&mut self) -> Result<(), ChipError> {
        if !matches!(self.info.family, ChipFamily::V2 | ChipFamily::V3) {
            return Err(ChipError::Unsupported(
                "atomic cold reset is only supported on V2/V3 MS213x devices",
            ));
        }
        if !self.info.supports_cold_reset() {
            return Err(ChipError::Unsupported(
                "running firmware does not advertise CAP2_COLD_RESET via 0xA0 0x06",
            ));
        }
        if !(self.info.usb.is_hid_only || is_hid_only_pid(self.info.usb.vid, self.info.usb.pid)) {
            return Err(ChipError::Unsupported(
                "atomic cold reset is only permitted in 345f:0001 recovery mode",
            ));
        }
        let rep = encode_flash_report(FlashCmd::ColdReset, self.info.framing)?;
        self.transport.send_flash_cmd(&rep)?;
        Ok(())
    }

    pub fn erase_sector_4k(&mut self, offset: u32) -> Result<(), ChipError> {
        let aligned = offset & !0xFFF;
        let rep = encode_flash_report(
            FlashCmd::EraseSector4k { offset: aligned },
            self.info.framing,
        )?;
        self.transport.send_flash_cmd(&rep)?;
        Ok(())
    }

    pub fn write_flash_4(&mut self, offset: u32, data: [u8; 4]) -> Result<(), ChipError> {
        let rep = encode_flash_report(FlashCmd::WriteFlash4 { offset, data }, self.info.framing)?;
        self.transport.send_flash_cmd(&rep)?;
        Ok(())
    }

    pub fn write_flash_1(&mut self, offset: u32, value: u8) -> Result<(), ChipError> {
        let rep = encode_flash_report(FlashCmd::WriteFlash1 { offset, value }, self.info.framing)?;
        self.transport.send_flash_cmd(&rep)?;
        Ok(())
    }

    fn bulk_write_chunk(&mut self, offset: u32, chunk: &[u8]) -> Result<(), ChipError> {
        let len = u16::try_from(chunk.len()).map_err(|_| {
            ChipError::FlashOp(format!("bulk write chunk too large: {}", chunk.len()))
        })?;
        let arm = encode_flash_report(FlashCmd::BulkFlashArm { offset, len }, self.info.framing)?;
        let mut pkt = [0xFFu8; BULK_REPORT_LEN];
        pkt[0] = BULK_REPORT_ID;
        pkt[1..1 + chunk.len()].copy_from_slice(chunk);
        self.transport.bulk_write_flash_chunk(&arm, &pkt)?;
        Ok(())
    }

    /// Program `data` starting at SPI flash offset `0x000000` using Report 3 bulk write with
    /// automatic verified fallback to `0x34` 4-byte write and `0xF6` 1-byte write.
    ///
    /// For multi-sector images (`data.len() > 4096`), sector 0 (`0x000000..0x000FFF`, holding the
    /// `3C C3` boot header) is programmed LAST after all higher sectors are written so an
    /// interrupted flash leaves sector 0 blank (`0xFF`) for immediate Mask ROM fallback.
    pub fn write_flash<F: FnMut(FlashEvent)>(
        &mut self,
        data: &[u8],
        write_mode: WriteMode,
        on_event: &mut F,
    ) -> Result<FlashWriteMethod, ChipError> {
        let total = data.len();
        if total == 0 {
            return Ok(FlashWriteMethod::None);
        }
        let total_u32 = total as u32;
        let sector0_last = total > SECTOR_SIZE;
        let segments: &[(usize, usize)] = if sector0_last {
            &[(SECTOR_SIZE, total), (0, SECTOR_SIZE)]
        } else {
            &[(0, total)]
        };

        let can_bulk = matches!(write_mode, WriteMode::Auto | WriteMode::Bulk)
            && self.info.framing == Framing::NumberedReport1
            && self.info.has_bulk_report3;
        if write_mode == WriteMode::Bulk && !can_bulk {
            return Err(ChipError::WriteProbeFailed(
                "requested --write-mode=bulk but device has no Report ID 3 descriptor",
            ));
        }

        if can_bulk {
            let (first_start, first_end) = segments[0];
            let first_len = (first_end - first_start).min(BULK_CHUNK_MAX);
            let first_chunk = &data[first_start..first_start + first_len];
            let witness_rel = first_chunk.iter().position(|&b| b != 0xFF);
            let mut bulk_ok = false;
            if let Some(rel) = witness_rel {
                if self
                    .bulk_write_chunk(first_start as u32, first_chunk)
                    .is_ok()
                {
                    let chk_len = first_len.min(8);
                    let w_rel = rel.min(first_len - chk_len);
                    let w_ofs = first_start + w_rel;
                    if let Ok(check8) = self.read_flash_8_unchecked(w_ofs as u32) {
                        if check8[..chk_len] == data[w_ofs..w_ofs + chk_len] {
                            bulk_ok = true;
                        }
                    }
                } else {
                    let _ = self.disarm_bulk_read();
                }
            }

            if bulk_ok {
                let mut written = first_len;
                on_event(FlashEvent::Progress {
                    phase: "Writing",
                    done: written as u32,
                    total: total_u32,
                });
                let mut ofs = first_start + first_len;
                while ofs < first_end {
                    let chunk_len = (first_end - ofs).min(BULK_CHUNK_MAX);
                    self.bulk_write_chunk(ofs as u32, &data[ofs..ofs + chunk_len])?;
                    ofs += chunk_len;
                    written += chunk_len;
                    on_event(FlashEvent::Progress {
                        phase: "Writing",
                        done: written as u32,
                        total: total_u32,
                    });
                }
                for &(seg_start, seg_end) in &segments[1..] {
                    let mut seg_ofs = seg_start;
                    while seg_ofs < seg_end {
                        let chunk_len = (seg_end - seg_ofs).min(BULK_CHUNK_MAX);
                        self.bulk_write_chunk(seg_ofs as u32, &data[seg_ofs..seg_ofs + chunk_len])?;
                        seg_ofs += chunk_len;
                        written += chunk_len;
                        on_event(FlashEvent::Progress {
                            phase: "Writing",
                            done: written as u32,
                            total: total_u32,
                        });
                    }
                }
                return Ok(FlashWriteMethod::BulkReport3);
            }

            if write_mode == WriteMode::Bulk {
                return Err(ChipError::WriteProbeFailed(
                    "Report 3 bulk write probe failed",
                ));
            }
            // Unconditionally re-erase the probed sector before fallback so partial bulk
            // programming past the first 8 bytes can never corrupt subsequent writes.
            if witness_rel.is_some() {
                self.erase_sector_4k(first_start as u32)?;
            }
        }

        if matches!(write_mode, WriteMode::Auto | WriteMode::Write4b) && total >= 4 {
            let mut probe_ofs = None;
            'find_probe: for &(seg_start, seg_end) in segments {
                let mut ofs = seg_start;
                while ofs + 4 <= seg_end {
                    if data[ofs..ofs + 4] != [0xFF; 4] {
                        probe_ofs = Some(ofs);
                        break 'find_probe;
                    }
                    ofs += 4;
                }
            }
            let Some(probe_ofs) = probe_ofs else {
                for &(seg_start, seg_end) in segments {
                    let tail_start = seg_start + ((seg_end - seg_start) & !3);
                    for (ofs, &b) in data[tail_start..seg_end].iter().enumerate() {
                        if b != 0xFF {
                            self.write_flash_1((tail_start + ofs) as u32, b)?;
                        }
                    }
                }
                on_event(FlashEvent::Progress {
                    phase: "Writing",
                    done: total_u32,
                    total: total_u32,
                });
                return Ok(FlashWriteMethod::Write4B);
            };

            let word: [u8; 4] = data[probe_ofs..probe_ofs + 4]
                .try_into()
                .map_err(|_| ChipError::FlashOp("internal error: invalid 4-byte slice".into()))?;
            let mut w4_ok = false;
            if self.write_flash_4(probe_ofs as u32, word).is_ok() {
                if let Ok(check8) = self.read_flash_8_unchecked(probe_ofs as u32) {
                    if check8[..4] == word {
                        w4_ok = true;
                    }
                }
            }

            if w4_ok {
                let mut written = 0usize;
                for &(seg_start, seg_end) in segments {
                    let mut ofs = seg_start;
                    while ofs + 4 <= seg_end {
                        if ofs != probe_ofs {
                            let w: [u8; 4] = data[ofs..ofs + 4].try_into().map_err(|_| {
                                ChipError::FlashOp("internal error: invalid 4-byte slice".into())
                            })?;
                            if w != [0xFF; 4] {
                                self.write_flash_4(ofs as u32, w)?;
                            }
                        }
                        ofs += 4;
                        written += 4;
                        if written % 256 == 0 || written >= total {
                            on_event(FlashEvent::Progress {
                                phase: "Writing",
                                done: written as u32,
                                total: total_u32,
                            });
                        }
                    }
                    while ofs < seg_end {
                        if data[ofs] != 0xFF {
                            self.write_flash_1(ofs as u32, data[ofs])?;
                        }
                        ofs += 1;
                        written += 1;
                    }
                }
                on_event(FlashEvent::Progress {
                    phase: "Writing",
                    done: total_u32,
                    total: total_u32,
                });
                return Ok(FlashWriteMethod::Write4B);
            }

            if write_mode == WriteMode::Write4b {
                return Err(ChipError::WriteProbeFailed(
                    "0x34 4-byte flash write probe failed",
                ));
            }
            if self.read_flash_8_unchecked(probe_ofs as u32)?[..4] != [0xFF; 4] {
                self.erase_sector_4k((probe_ofs & !0xFFF) as u32)?;
            }
        }

        let mut written = 0usize;
        for &(seg_start, seg_end) in segments {
            for (rel, &byte_val) in data[seg_start..seg_end].iter().enumerate() {
                let ofs = seg_start + rel;
                if byte_val != 0xFF {
                    self.write_flash_1(ofs as u32, byte_val)?;
                }
                written += 1;
                if written % 256 == 0 || written == total {
                    on_event(FlashEvent::Progress {
                        phase: "Writing",
                        done: written as u32,
                        total: total_u32,
                    });
                }
            }
        }
        Ok(FlashWriteMethod::Write1B)
    }

    /// Program `data` starting at `base_offset` using an already-verified write method.
    fn write_flash_range_with_method(
        &mut self,
        base_offset: u32,
        data: &[u8],
        method: FlashWriteMethod,
    ) -> Result<(), ChipError> {
        let Some(first_non_ff) = data.iter().position(|&b| b != 0xFF) else {
            return Ok(());
        };
        let last_non_ff = data
            .iter()
            .rposition(|&b| b != 0xFF)
            .unwrap_or(first_non_ff);
        let span = &data[first_non_ff..=last_non_ff];
        let span_base = base_offset + first_non_ff as u32;

        match method {
            FlashWriteMethod::None => Ok(()),
            FlashWriteMethod::BulkReport3 => {
                let mut ofs = 0usize;
                while ofs < span.len() {
                    let chunk_len = (span.len() - ofs).min(BULK_CHUNK_MAX);
                    self.bulk_write_chunk(span_base + ofs as u32, &span[ofs..ofs + chunk_len])?;
                    ofs += chunk_len;
                }
                Ok(())
            }
            FlashWriteMethod::Write4B => {
                let mut ofs = 0usize;
                while ofs + 4 <= span.len() {
                    let word: [u8; 4] = span[ofs..ofs + 4].try_into().map_err(|_| {
                        ChipError::FlashOp("internal error: invalid 4-byte slice".into())
                    })?;
                    if word != [0xFF; 4] {
                        self.write_flash_4(span_base + ofs as u32, word)?;
                    }
                    ofs += 4;
                }
                while ofs < span.len() {
                    if span[ofs] != 0xFF {
                        self.write_flash_1(span_base + ofs as u32, span[ofs])?;
                    }
                    ofs += 1;
                }
                Ok(())
            }
            FlashWriteMethod::Write1B => {
                for (rel, &byte_val) in span.iter().enumerate() {
                    if byte_val != 0xFF {
                        self.write_flash_1(span_base + rel as u32, byte_val)?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Derive firmware container length from flash header bytes `0x00..0x2F` and V3b OSD slots.
    pub fn detect_flash_container_len(&mut self, flash_size: u32) -> Result<u32, ChipError> {
        let mut hdr = Vec::with_capacity(HEADER_LEN);
        for ofs in (0..HEADER_LEN as u32).step_by(8) {
            hdr.extend_from_slice(&self.read_flash_8_unchecked(ofs)?);
        }
        if hdr.len() < HEADER_LEN || hdr[0] != 0x3C || hdr[1] != 0xC3 {
            let fallback = if self.info.family == ChipFamily::V3 {
                V3_TRAILER_END as u32
            } else {
                0x10000
            };
            return Ok(flash_size.min(fallback));
        }

        let code_len_field = u16::from_be_bytes([hdr[2], hdr[3]]);
        if code_len_field == 0x8000 {
            let mut end = V3_TRAILER_END as u32;
            if flash_size >= OSD_SLOT0_PADDED_END as u32
                && self
                    .read_flash_8_unchecked(OSD_SLOT0_OFFSET as u32)?
                    .iter()
                    .any(|&b| b != 0xFF)
            {
                end = OSD_SLOT0_PADDED_END as u32;
            }
            if flash_size >= OSD_SLOT1_PADDED_END as u32
                && self
                    .read_flash_8_unchecked(OSD_SLOT1_OFFSET as u32)?
                    .iter()
                    .any(|&b| b != 0xFF)
            {
                end = OSD_SLOT1_PADDED_END as u32;
            }
            return Ok(flash_size.min(end));
        }

        if code_len_field >= 1 && usize::from(code_len_field) <= V2_MAX_CODE_LEN {
            let len = (HEADER_LEN + usize::from(code_len_field) + TRAILER_LEN) as u32;
            return Ok(flash_size.min(len));
        }
        Ok(flash_size.min(0x10000))
    }
}

/// Switch `dev` into HID-only recovery mode (`345f:0001`) if not already in HID-only / ROM mode,
/// snapshotting and excluding all pre-existing `345f:0001` / ROM siblings before sending `0xFC 0x01`
/// and enforcing strict same-port USB topology matching + silicon family consistency.
pub fn enter_hid_only<B, F>(
    backend: &B,
    mut dev: Device<B::Transport>,
    already_hid_only: bool,
    reenum_timeout_secs: f64,
    on_event: &mut F,
) -> Result<(Device<B::Transport>, HidOnlyOrigin), ChipError>
where
    B: DeviceBackend,
    F: FnMut(FlashEvent),
{
    let usb = dev.info().usb.clone();
    let origin = HidOnlyOrigin {
        orig_vid: usb.vid,
        orig_pid: usb.pid,
        orig_iface: u16::try_from(usb.interface_number).unwrap_or(4),
        orig_pin_mux: dev.info().pin_mux,
    };

    if already_hid_only || usb.is_hid_only || is_hid_only_pid(usb.vid, usb.pid) {
        on_event(FlashEvent::Log(format!(
            "Device already in HID-only/ROM mode: {} ({:04x}:{:04x}, unshifted_r1={})",
            usb.path,
            usb.vid,
            usb.pid,
            dev.info().unshifted_report1
        )));
        return Ok((dev, origin));
    }

    let orig_phys_prefix = usb
        .hid_phys
        .as_deref()
        .map(phys_port_prefix)
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned);
    let orig_usb_port = usb
        .usb_port
        .as_deref()
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned);
    let orig_family = dev.info().family;

    // Snapshot all pre-existing HID-only / ROM nodes BEFORE sending 0xFC 0x01 so another chip
    // already parked in 345f:0001 can never be hijacked.
    let pre_existing = backend.discover(&DeviceSelector::default(), true)?;
    let excluded_paths: HashSet<String> = pre_existing.iter().map(|n| n.path.clone()).collect();
    let excluded_phys: HashSet<String> = pre_existing
        .iter()
        .filter_map(|n| n.hid_phys.as_deref().map(phys_port_prefix))
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let excluded_usb_ports: HashSet<String> = pre_existing
        .iter()
        .filter_map(|n| n.usb_port.clone())
        .filter(|p| !p.is_empty())
        .collect();
    if !pre_existing.is_empty() {
        on_event(FlashEvent::Log(format!(
            "Excluding {} pre-existing HID-only node(s) during re-enumeration wait.",
            pre_existing.len()
        )));
    }

    on_event(FlashEvent::Log(format!(
        "Sending 0xFC 0x01 to {} ({:04x}:{:04x}) to enter HID-only mode...",
        usb.path, usb.vid, usb.pid
    )));
    let mut last_error: Option<String> = None;
    match dev.send_enter_hid_only_cmd() {
        Ok(()) => {}
        Err(ChipError::Transport(TransportError::Hid(msg) | TransportError::Usb(msg))) => {
            // Stock V2 and open firmware can drop USB before the SET_FEATURE status stage finishes.
            on_event(FlashEvent::Log(format!(
                "0xFC 0x01 returned transport error during disconnect ({msg}); waiting for HID-only re-enumeration..."
            )));
            last_error = Some(msg);
        }
        Err(e) => return Err(e),
    }
    drop(dev);

    let deadline = backend.monotonic_secs() + reenum_timeout_secs;

    while backend.monotonic_secs() < deadline {
        backend.sleep(Duration::from_millis(150));
        let nodes = match backend.discover(&DeviceSelector::default(), true) {
            Ok(n) => n,
            Err(e) => {
                last_error = Some(e.to_string());
                continue;
            }
        };

        let mut candidates = Vec::new();
        for n in nodes {
            if excluded_paths.contains(&n.path) {
                continue;
            }
            if let Some(p) = n.hid_phys.as_deref().map(phys_port_prefix) {
                if !p.is_empty() && excluded_phys.contains(p) {
                    continue;
                }
            }
            if let Some(ref up) = n.usb_port {
                if !up.is_empty() && excluded_usb_ports.contains(up) {
                    continue;
                }
            }

            // Strict same-port binding: when the original USB port is known, require a same-port
            // match and NEVER fall back to an unrelated HID-only device on another port.
            if let Some(ref want_phys) = orig_phys_prefix {
                let got_phys = n.hid_phys.as_deref().map(phys_port_prefix);
                if got_phys != Some(want_phys.as_str()) {
                    continue;
                }
            } else if let Some(ref want_usb) = orig_usb_port {
                if n.usb_port.as_deref() != Some(want_usb.as_str()) {
                    continue;
                }
            }

            candidates.push(n);
        }

        if candidates.len() == 1 {
            let node = &candidates[0];
            let transport = match backend.open_node(node) {
                Ok(t) => t,
                Err(e) => {
                    last_error = Some(e.to_string());
                    continue;
                }
            };
            let new_dev = match Device::probe(transport) {
                Ok(d) => d,
                Err(e) => {
                    last_error = Some(e.to_string());
                    continue;
                }
            };
            if new_dev.info().family != orig_family {
                return Err(ChipError::ReenumFamilyMismatch {
                    expected: orig_family,
                    actual: new_dev.info().family,
                });
            }
            on_event(FlashEvent::Log(format!(
                "Re-enumerated in HID-only mode: {} ({:04x}:{:04x}, report3={}, unshifted_r1={})",
                new_dev.info().usb.path,
                new_dev.info().usb.vid,
                new_dev.info().usb.pid,
                new_dev.info().has_bulk_report3,
                new_dev.info().unshifted_report1
            )));
            return Ok((new_dev, origin));
        }
    }

    let port_hint = orig_phys_prefix.or(orig_usb_port).unwrap_or_default();
    Err(ChipError::ReenumTimeout {
        timeout_secs: reenum_timeout_secs,
        port_hint,
        last_error,
    })
}

const WAIT_REPLUG_POLL: Duration = Duration::from_millis(5);
const REENUM_RECOVERY_POLL: Duration = Duration::from_millis(25);
const COLD_RESET_MIN_TIMEOUT_SECS: f64 = 12.0;

fn format_selector_hint(selector: &DeviceSelector) -> String {
    let mut parts = Vec::new();
    if let Some(ref p) = selector.port {
        parts.push(format!("port={p}"));
    }
    if let Some(ref p) = selector.path {
        parts.push(format!("path={p}"));
    }
    if let (Some(v), Some(p)) = (selector.vid, selector.pid) {
        parts.push(format!("{v:04x}:{p:04x}"));
    } else if let Some(v) = selector.vid {
        parts.push(format!("vid={v:04x}"));
    } else if let Some(p) = selector.pid {
        parts.push(format!("pid={p:04x}"));
    }
    if let Some(ref s) = selector.serial {
        parts.push(format!("serial={s}"));
    }
    parts.join(" ")
}

fn format_ambiguous_candidates(nodes: &[crate::hid::DeviceInfo]) -> String {
    nodes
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
        .join("\n")
}

struct CaughtRecoveryDevice<T: Transport> {
    dev: Device<T>,
    orig_phys_prefix: Option<String>,
    orig_usb_port: Option<String>,
}

/// Poll every 5 ms for a matching device to appear on USB, cleanly retrying transient udev
/// `EACCES` / `EBUSY` open errors, and immediately fire `0xFC 0x01` (with zero pre-probe
/// round-trips) to catch unstable/crashing firmware into `345f:0001` recovery mode.
fn wait_replug_and_catch_recovery<B, F>(
    backend: &B,
    selector: &DeviceSelector,
    timeout_secs: f64,
    on_event: &mut F,
) -> Result<CaughtRecoveryDevice<B::Transport>, ChipError>
where
    B: DeviceBackend,
    F: FnMut(FlashEvent),
{
    let pre_existing = backend.discover(&DeviceSelector::default(), true)?;
    let excluded_paths: HashSet<String> = pre_existing.iter().map(|n| n.path.clone()).collect();
    let excluded_phys: HashSet<String> = pre_existing
        .iter()
        .filter_map(|n| n.hid_phys.as_deref().map(phys_port_prefix))
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let excluded_usb_ports: HashSet<String> = pre_existing
        .iter()
        .filter_map(|n| n.usb_port.clone())
        .filter(|p| !p.is_empty())
        .collect();

    let sel_hint = format_selector_hint(selector);
    if sel_hint.is_empty() {
        on_event(FlashEvent::Log(format!(
            "Armed --wait-replug (5 ms poll, timeout {timeout_secs:.1}s). Unplug and replug MS213x now..."
        )));
    } else {
        on_event(FlashEvent::Log(format!(
            "Armed --wait-replug for {sel_hint} (5 ms poll, timeout {timeout_secs:.1}s). Unplug and replug MS213x now..."
        )));
    }

    let deadline = backend.monotonic_secs() + timeout_secs;
    let mut last_error: Option<String> = None;
    let mut last_logged_err: Option<String> = None;

    let (orig_phys_prefix, orig_usb_port, caught_path, caught_vid, caught_pid) = loop {
        if backend.monotonic_secs() >= deadline {
            return Err(ChipError::ReplugTimeout {
                timeout_secs,
                port_hint: sel_hint,
                last_error,
            });
        }

        let nodes = match backend.discover(selector, false) {
            Ok(n) => n,
            Err(e) => {
                last_error = Some(e.to_string());
                backend.sleep(WAIT_REPLUG_POLL);
                continue;
            }
        };

        if nodes.is_empty() {
            backend.sleep(WAIT_REPLUG_POLL);
            continue;
        }
        if nodes.len() > 1 {
            return Err(ChipError::Transport(TransportError::AmbiguousDevice {
                count: nodes.len(),
                candidates: format_ambiguous_candidates(&nodes),
            }));
        }

        let node = &nodes[0];
        let mut transport = match backend.open_node(node) {
            Ok(t) => t,
            Err(err @ (TransportError::Proto(_) | TransportError::Lock { .. })) => {
                return Err(ChipError::Transport(err));
            }
            Err(e) => {
                let msg = e.to_string();
                if last_logged_err.as_deref() != Some(msg.as_str()) {
                    on_event(FlashEvent::Log(format!(
                        "Device {} appeared; retrying open while udev/USB settles ({msg})...",
                        node.path
                    )));
                    last_logged_err = Some(msg.clone());
                }
                last_error = Some(msg);
                backend.sleep(WAIT_REPLUG_POLL);
                continue;
            }
        };

        let info = transport.device_info().clone();
        let orig_phys = info
            .hid_phys
            .as_deref()
            .map(phys_port_prefix)
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned);
        let orig_port = info
            .usb_port
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned);

        if info.is_hid_only || is_hid_only_pid(info.vid, info.pid) {
            match Device::probe(transport) {
                Ok(dev) => {
                    on_event(FlashEvent::Log(format!(
                        "Caught device already in HID-only/ROM mode: {} ({:04x}:{:04x}, chip_id={}, {})",
                        dev.info().usb.path,
                        dev.info().usb.vid,
                        dev.info().usb.pid,
                        dev.info().chip_id.primary_hex(),
                        dev.info().family
                    )));
                    return Ok(CaughtRecoveryDevice {
                        dev,
                        orig_phys_prefix: orig_phys,
                        orig_usb_port: orig_port,
                    });
                }
                Err(ChipError::Transport(err @ TransportError::Proto(_))) => {
                    return Err(ChipError::Transport(err));
                }
                Err(e) => {
                    last_error = Some(e.to_string());
                    backend.sleep(WAIT_REPLUG_POLL);
                    continue;
                }
            }
        }

        // Fast path: fire 0xFC 0x01 immediately with ZERO pre-probe transfers so unstable
        // firmware that disconnects < 1 s after enumeration is caught into 345f:0001.
        let enter_rep =
            encode_flash_report(FlashCmd::HidOnlySet { enabled: true }, transport.framing())?;
        match transport.send_flash_cmd(&enter_rep) {
            Ok(()) => {
                on_event(FlashEvent::Log(format!(
                    "Caught {} ({:04x}:{:04x}) and sent immediate 0xFC 0x01; waiting for 345f:0001 recovery...",
                    info.path, info.vid, info.pid
                )));
            }
            Err(TransportError::Hid(msg) | TransportError::Usb(msg)) => {
                on_event(FlashEvent::Log(format!(
                    "Caught {} ({:04x}:{:04x}); 0xFC 0x01 saw USB disconnect ({msg}); waiting for 345f:0001 recovery...",
                    info.path, info.vid, info.pid
                )));
                last_error = Some(msg);
            }
            Err(e) => return Err(ChipError::Transport(e)),
        }
        drop(transport);
        break (orig_phys, orig_port, info.path, info.vid, info.pid);
    };

    let reenum_wait_secs = timeout_secs.min(10.0);
    let reenum_deadline = backend.monotonic_secs() + reenum_wait_secs;
    while backend.monotonic_secs() < reenum_deadline {
        backend.sleep(REENUM_RECOVERY_POLL);
        let nodes = match backend.discover(&DeviceSelector::default(), true) {
            Ok(n) => n,
            Err(e) => {
                last_error = Some(e.to_string());
                continue;
            }
        };

        let mut candidates = Vec::new();
        for n in nodes {
            if excluded_paths.contains(&n.path) {
                continue;
            }
            if let Some(p) = n.hid_phys.as_deref().map(phys_port_prefix) {
                if !p.is_empty() && excluded_phys.contains(p) {
                    continue;
                }
            }
            if let Some(ref up) = n.usb_port {
                if !up.is_empty() && excluded_usb_ports.contains(up) {
                    continue;
                }
            }
            if let Some(ref want_phys) = orig_phys_prefix {
                let got_phys = n.hid_phys.as_deref().map(phys_port_prefix);
                if got_phys != Some(want_phys.as_str()) {
                    continue;
                }
            } else if let Some(ref want_usb) = orig_usb_port {
                if n.usb_port.as_deref() != Some(want_usb.as_str()) {
                    continue;
                }
            }
            candidates.push(n);
        }

        if candidates.len() == 1 {
            let node = &candidates[0];
            let transport = match backend.open_node(node) {
                Ok(t) => t,
                Err(err @ (TransportError::Proto(_) | TransportError::Lock { .. })) => {
                    return Err(ChipError::Transport(err));
                }
                Err(e) => {
                    last_error = Some(e.to_string());
                    continue;
                }
            };
            let new_dev = match Device::probe(transport) {
                Ok(d) => d,
                Err(e) => {
                    last_error = Some(e.to_string());
                    continue;
                }
            };
            on_event(FlashEvent::Log(format!(
                "Re-enumerated in HID-only mode from {} ({:04x}:{:04x}): {} ({:04x}:{:04x}, chip_id={}, {}, report3={}, unshifted_r1={})",
                caught_path,
                caught_vid,
                caught_pid,
                new_dev.info().usb.path,
                new_dev.info().usb.vid,
                new_dev.info().usb.pid,
                new_dev.info().chip_id.primary_hex(),
                new_dev.info().family,
                new_dev.info().has_bulk_report3,
                new_dev.info().unshifted_report1
            )));
            return Ok(CaughtRecoveryDevice {
                dev: new_dev,
                orig_phys_prefix,
                orig_usb_port,
            });
        }
    }

    let port_hint = orig_phys_prefix.or(orig_usb_port).unwrap_or(sel_hint);
    Err(ChipError::ReenumTimeout {
        timeout_secs: reenum_wait_secs,
        port_hint,
        last_error,
    })
}

struct ColdResetOutcome {
    re_enumerated: Option<(String, u16, u16)>,
    warning: Option<String>,
}

fn matches_target_port(
    hid_phys: Option<&str>,
    usb_port: Option<&str>,
    target_phys_prefix: Option<&str>,
    target_usb_port: Option<&str>,
) -> bool {
    if target_phys_prefix.is_none() && target_usb_port.is_none() {
        return true;
    }
    let phys_match = match (
        target_phys_prefix,
        hid_phys.map(phys_port_prefix).filter(|p| !p.is_empty()),
    ) {
        (Some(want), Some(got)) => Some(want == got),
        _ => None,
    };
    let usb_match = match (target_usb_port, usb_port.filter(|p| !p.is_empty())) {
        (Some(want), Some(got)) => Some(want == got),
        _ => None,
    };
    !matches!(
        (phys_match, usb_match),
        (Some(false), _) | (_, Some(false)) | (None, None)
    )
}

fn is_expected_normal_pid(
    family: ChipFamily,
    vid: u16,
    pid: u16,
    vid_override: Option<u16>,
    pid_override: Option<u16>,
) -> bool {
    if is_hid_only_pid(vid, pid) {
        return false;
    }
    let default_pid_ok = match family {
        ChipFamily::V2 => matches!(pid, 0x2130 | 0x2131),
        ChipFamily::V3 => matches!(pid, 0x2132 | 0x2133),
        ChipFamily::V1 => false,
    };
    if vid == 0x345F && default_pid_ok {
        return true;
    }
    if vid_override.is_some() || pid_override.is_some() {
        let vid_ok = match vid_override {
            Some(v) => vid == v,
            None => vid == 0x345F,
        };
        let pid_ok = match pid_override {
            Some(p) => pid == p,
            None => default_pid_ok,
        };
        return vid_ok && pid_ok;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn attempt_cold_reset<B, F>(
    backend: &B,
    mut dev: Device<B::Transport>,
    orig_phys_prefix: Option<&str>,
    orig_usb_port: Option<&str>,
    vid_override: Option<u16>,
    pid_override: Option<u16>,
    reenum_timeout_secs: f64,
    on_event: &mut F,
) -> Result<ColdResetOutcome, ChipError>
where
    B: DeviceBackend,
    F: FnMut(FlashEvent),
{
    let expected_family = dev.info().family;
    let pid_desc = if expected_family == ChipFamily::V2 {
        "345f:2130 / 345f:2131"
    } else {
        "345f:2132 / 345f:2133"
    };
    let rec_usb = dev.info().usb.clone();
    let target_phys_prefix = orig_phys_prefix
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            rec_usb
                .hid_phys
                .as_deref()
                .map(phys_port_prefix)
                .filter(|p| !p.is_empty())
                .map(ToOwned::to_owned)
        });
    let target_usb_port = orig_usb_port
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            rec_usb
                .usb_port
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(ToOwned::to_owned)
        });

    let custom_sel = if vid_override.is_some() || pid_override.is_some() {
        Some(DeviceSelector {
            vid: vid_override.or(Some(0x345F)),
            pid: pid_override,
            ..Default::default()
        })
    } else {
        None
    };

    // Snapshot pre-existing normal-mode siblings before triggering cold reset so another
    // capture card on a different port can never be mistaken for the newly booted device.
    let mut pre_existing = backend.discover(&DeviceSelector::default(), false)?;
    if let Some(ref csel) = custom_sel {
        if let Ok(extra) = backend.discover(csel, false) {
            pre_existing.extend(extra);
        }
    }
    let pre_normal: Vec<_> = pre_existing
        .into_iter()
        .filter(|n| !n.is_hid_only && !is_hid_only_pid(n.vid, n.pid))
        .collect();
    let excluded_paths: HashSet<String> = pre_normal.iter().map(|n| n.path.clone()).collect();
    let excluded_phys: HashSet<String> = pre_normal
        .iter()
        .filter_map(|n| n.hid_phys.as_deref().map(phys_port_prefix))
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let excluded_usb_ports: HashSet<String> = pre_normal
        .iter()
        .filter_map(|n| n.usb_port.clone())
        .filter(|p| !p.is_empty())
        .collect();

    on_event(FlashEvent::Log(format!(
        "Sending atomic cold reset (0xFC 0x5A 0xA5 0x3C) to {} ({:04x}:{:04x}) to reload SPI flash via Mask ROM...",
        rec_usb.path, rec_usb.vid, rec_usb.pid
    )));
    let mut last_error: Option<String> = None;
    match dev.send_cold_reset_cmd() {
        Ok(()) => {}
        Err(ChipError::Transport(TransportError::Hid(msg) | TransportError::Usb(msg))) => {
            // Expected: firmware calls dwc3_disconnect() immediately on atomic cold reset.
            on_event(FlashEvent::Log(format!(
                "Atomic cold reset returned expected USB disconnect ({msg}); waiting for normal-mode re-enumeration..."
            )));
        }
        Err(e) => return Err(e),
    }
    drop(dev);

    let wait_secs = reenum_timeout_secs.max(COLD_RESET_MIN_TIMEOUT_SECS);
    on_event(FlashEvent::Log(format!(
        "Waiting up to {wait_secs:.1}s for device to leave 345f:0001 and re-enumerate in normal mode ({pid_desc})..."
    )));
    let deadline = backend.monotonic_secs() + wait_secs;
    let mut saw_recovery_disconnect = false;
    let mut last_recovery_node: Option<(String, u16, u16)> = None;
    let mut recovery_reappeared: Option<(String, u16, u16)> = None;
    let mut logged_recovery_reappear = false;

    while backend.monotonic_secs() < deadline {
        backend.sleep(Duration::from_millis(150));
        let mut nodes = match backend.discover(&DeviceSelector::default(), false) {
            Ok(n) => n,
            Err(e) => {
                last_error = Some(e.to_string());
                continue;
            }
        };
        if let Some(ref csel) = custom_sel {
            if let Ok(extra) = backend.discover(csel, false) {
                for item in extra {
                    if !nodes.iter().any(|existing| existing.path == item.path) {
                        nodes.push(item);
                    }
                }
            }
        }

        let mut same_port_recovery: Option<(String, u16, u16)> = None;
        let mut candidates = Vec::new();
        for n in nodes {
            let on_target_port = matches_target_port(
                n.hid_phys.as_deref(),
                n.usb_port.as_deref(),
                target_phys_prefix.as_deref(),
                target_usb_port.as_deref(),
            );
            if is_hid_only_pid(n.vid, n.pid) {
                if on_target_port {
                    same_port_recovery = Some((n.path.clone(), n.vid, n.pid));
                }
                continue;
            }
            if !is_expected_normal_pid(expected_family, n.vid, n.pid, vid_override, pid_override) {
                continue;
            }
            if excluded_paths.contains(&n.path) {
                continue;
            }
            if let Some(p) = n.hid_phys.as_deref().map(phys_port_prefix) {
                if !p.is_empty() && excluded_phys.contains(p) {
                    continue;
                }
            }
            if let Some(ref up) = n.usb_port {
                if !up.is_empty() && excluded_usb_ports.contains(up) {
                    continue;
                }
            }
            // On non-Linux hosts, Hidraw normal-mode nodes lack hid_phys/usb_port metadata
            // while Usbfs recovery nodes only provide target_usb_port. Do not reject a newly
            // appeared Hidraw candidate solely for missing port tags (pre-existing siblings
            // are already filtered out via excluded_paths).
            let hidraw_no_port_meta = n.transport_kind == TransportKind::Hidraw
                && n.hid_phys.is_none()
                && n.usb_port.is_none()
                && target_phys_prefix.is_none();
            if !on_target_port && !hidraw_no_port_meta {
                continue;
            }

            candidates.push(n);
        }

        if let Some((ref rpath, rvid, rpid)) = same_port_recovery {
            if saw_recovery_disconnect || rpath != &rec_usb.path {
                recovery_reappeared = Some((rpath.clone(), rvid, rpid));
                if !logged_recovery_reappear {
                    logged_recovery_reappear = true;
                    on_event(FlashEvent::Log(format!(
                        "Device re-enumerated in recovery/Mask ROM mode ({rpath}, {rvid:04x}:{rpid:04x}) instead of normal mode ({pid_desc}); continuing to wait..."
                    )));
                }
            }
            last_recovery_node = same_port_recovery;
        } else {
            saw_recovery_disconnect = true;
            last_recovery_node = None;
        }

        if candidates.len() == 1 {
            let node = &candidates[0];
            let transport = match backend.open_node(node) {
                Ok(t) => t,
                Err(e) => {
                    last_error = Some(e.to_string());
                    continue;
                }
            };
            let new_dev = match Device::probe(transport) {
                Ok(d) => d,
                Err(e) => {
                    last_error = Some(e.to_string());
                    continue;
                }
            };
            if new_dev.info().family != expected_family {
                last_error = Some(format!(
                    "re-enumerated device family {} != {expected_family}",
                    new_dev.info().family
                ));
                continue;
            }
            let new_usb = new_dev.info().usb.clone();
            on_event(FlashEvent::Log(format!(
                "Cold-booted newly flashed firmware: {} ({:04x}:{:04x}); no USB replug needed.",
                new_usb.path, new_usb.vid, new_usb.pid
            )));
            return Ok(ColdResetOutcome {
                re_enumerated: Some((new_usb.path, new_usb.vid, new_usb.pid)),
                warning: None,
            });
        }
    }

    let port_part = target_usb_port
        .or(target_phys_prefix)
        .map(|p| format!(" on port {p}"))
        .unwrap_or_default();
    let state_part = if let Some((path, vid, pid)) = recovery_reappeared {
        format!("; device re-enumerated in recovery/Mask ROM mode ({path} {vid:04x}:{pid:04x})")
    } else if let Some((path, vid, pid)) = last_recovery_node {
        format!("; device remained in recovery mode ({path} {vid:04x}:{pid:04x})")
    } else if saw_recovery_disconnect {
        "; device disconnected and did not reappear on USB".to_string()
    } else {
        String::new()
    };
    let err_part = last_error
        .as_deref()
        .filter(|e| !e.is_empty())
        .map(|e| format!(" (last error: {e})"))
        .unwrap_or_default();
    let warn = format!(
        "Warning: cold reset did not re-enumerate within {wait_secs:.1}s{port_part}{state_part}{err_part}; flash is 100% verified -- unplug and replug USB to boot the new firmware"
    );
    on_event(FlashEvent::Log(warn.clone()));
    Ok(ColdResetOutcome {
        re_enumerated: None,
        warning: Some(warn),
    })
}

/// Dump SPI flash after entering HID-only mode and configuring SPI pads/controller.
///
/// Used only when the caller explicitly passes `--enter-hid-only`; default `Device::dump_firmware()`
/// remains strictly zero-write.
#[allow(clippy::too_many_arguments)]
pub fn dump_firmware_with_hid_only<B, F>(
    backend: &B,
    selector: &DeviceSelector,
    scope: DumpScope,
    offset_override: Option<u32>,
    len_override: Option<u32>,
    already_hid_only: bool,
    exit_after: bool,
    reenum_timeout_secs: f64,
    on_event: &mut F,
) -> Result<FirmwareDump, ChipError>
where
    B: DeviceBackend,
    F: FnMut(FlashEvent),
{
    let transport = backend.open_selector(selector)?;
    let dev = Device::probe(transport)?;
    if dev.info().family == ChipFamily::V1 {
        return Err(ChipError::Unsupported(
            "SPI flash dumping is only supported on V2/V3 MS213x devices",
        ));
    }

    let (mut dev, origin) = enter_hid_only(
        backend,
        dev,
        already_hid_only,
        reenum_timeout_secs,
        on_event,
    )?;
    let (pin_mux, spim_cfg) = dev.ensure_spi_ready()?;
    let reported_flash_size = dev.read_flash_size_unchecked()?;

    let offset = offset_override.unwrap_or(0);
    let length = match len_override {
        Some(explicit) => explicit,
        None => match scope {
            DumpScope::FullFlash => {
                if reported_flash_size == 0 {
                    return Err(ChipError::FlashUnavailable {
                        pin_mux,
                        spim_cfg,
                        reported_size: 0,
                    });
                }
                reported_flash_size.saturating_sub(offset)
            }
            DumpScope::ImageOnly => {
                if offset != 0 {
                    return Err(ChipError::Unsupported("--image-only requires offset 0"));
                }
                if reported_flash_size == 0 {
                    return Err(ChipError::FlashUnavailable {
                        pin_mux,
                        spim_cfg,
                        reported_size: 0,
                    });
                }
                dev.resolve_image_only_len_checked(reported_flash_size)?
            }
        },
    };

    let (bytes, method_used, warnings) =
        dev.read_flash_dual_verified(offset, length, |phase, done, total| {
            on_event(FlashEvent::Progress { phase, done, total });
        })?;
    on_event(FlashEvent::Log(format!(
        "Dual-read backup verified (2/2 identical reads, {} bytes via {}).",
        bytes.len(),
        method_used.as_str()
    )));
    let image = if offset == 0 {
        parse_image(&bytes).ok()
    } else {
        None
    };

    if exit_after {
        on_event(FlashEvent::Log(
            "Exiting HID-only mode (0xFC 0x00 + 0xB6 DD FF 5A)...".into(),
        ));
        dev.exit_hid_only(Some(origin))?;
    }

    Ok(FirmwareDump {
        offset,
        length,
        reported_flash_size,
        pin_mux,
        spi_mux_enabled: (pin_mux & PIN_MUX_SPI_BIT) != 0,
        spim_cfg,
        method_used,
        warnings,
        image,
        bytes,
    })
}

/// Read-only HID-only readback and SHA-256 verification (never erases or programs flash).
pub fn run_dry_run<B, F>(
    backend: &B,
    opts: &DryRunOptions,
    on_event: &mut F,
) -> Result<DryRunReport, ChipError>
where
    B: DeviceBackend,
    F: FnMut(FlashEvent),
{
    if opts.read_len == Some(0) {
        return Err(ChipError::FlashOp(
            "invalid --read-len 0; must be positive".into(),
        ));
    }

    let mut expected_digest = opts.expect_sha256.as_ref().map(|s| s.to_ascii_lowercase());
    if let Some(ref expected_bytes) = opts.expect_backup_bytes {
        if expected_bytes.is_empty() {
            return Err(ChipError::FlashOp("expected backup file is empty".into()));
        }
        if let Some(req_len) = opts.read_len {
            if (req_len as usize) < expected_bytes.len() {
                return Err(ChipError::FlashOp(format!(
                    "--read-len ({req_len}) is shorter than backup ({} B)",
                    expected_bytes.len()
                )));
            }
        }
        let file_sha = sha256_hex(expected_bytes);
        if let Some(ref exp) = expected_digest {
            if *exp != file_sha {
                return Err(ChipError::FlashOp(format!(
                    "--expect-sha256 {exp} != SHA-256 of backup ({file_sha})"
                )));
            }
        }
        expected_digest = Some(file_sha);
    }

    let transport = backend.open_selector(&opts.selector)?;
    let dev = Device::probe(transport)?;
    if dev.info().family == ChipFamily::V1 {
        return Err(ChipError::Unsupported(
            "SPI flash operations are only supported on V2/V3 MS213x devices",
        ));
    }

    on_event(FlashEvent::Log(format!(
        "Found {}: {:04x}:{:04x}, chip_id={} ({})",
        dev.info().usb.path,
        dev.info().usb.vid,
        dev.info().usb.pid,
        dev.info().chip_id.primary_hex(),
        dev.info().family
    )));

    let (mut dev, origin) = enter_hid_only(
        backend,
        dev,
        opts.already_hid_only,
        opts.reenum_timeout_secs,
        on_event,
    )?;

    let (pin_mux, spim_cfg) = dev.ensure_spi_ready()?;
    let flash_size = dev.read_flash_size_unchecked()?;
    on_event(FlashEvent::Log(format!(
        "SPI ready (PIN_MUX=0x{pin_mux:02X}, SPIM_CFG=0x{spim_cfg:02X}), flash_size={flash_size} bytes ({} KiB)",
        flash_size / 1024
    )));
    if flash_size == 0 {
        return Err(ChipError::FlashUnavailable {
            pin_mux,
            spim_cfg,
            reported_size: 0,
        });
    }

    let target_len = if let Some(explicit) = opts.read_len {
        explicit
    } else if let Some(ref exp_bytes) = opts.expect_backup_bytes {
        exp_bytes.len() as u32
    } else {
        dev.detect_flash_container_len(flash_size)?
    };
    if target_len > flash_size {
        return Err(ChipError::FlashCapacityExceeded {
            label: "requested read length",
            size: target_len as usize,
            capacity: flash_size,
        });
    }

    let (bytes, read_method, warnings) = dev.read_flash_checked(0, target_len, |done, total| {
        on_event(FlashEvent::Progress {
            phase: "Readback",
            done,
            total,
        });
    })?;
    let actual_sha = sha256_hex(&bytes);
    on_event(FlashEvent::Log(format!(
        "Read {} bytes via {}; SHA-256={actual_sha}",
        bytes.len(),
        read_method.as_str()
    )));

    let (image_valid, image_error, container_kind) = match validate_flash_image(&bytes) {
        Ok(img) => (true, None, Some(img.container_kind)),
        Err(e) => (false, Some(e.to_string()), None),
    };

    let (prefix_compared_len, matched) = match (&expected_digest, &opts.expect_backup_bytes) {
        (Some(exp), Some(exp_bytes)) if exp_bytes.len() < bytes.len() => {
            let prefix_len = exp_bytes.len();
            let prefix_sha = sha256_hex(&bytes[..prefix_len]);
            (Some(prefix_len), Some(prefix_sha == *exp))
        }
        (Some(exp), _) => (None, Some(actual_sha == *exp)),
        (None, _) => (None, None),
    };

    let mut exited_hid_only = false;
    if opts.exit_hid_only {
        on_event(FlashEvent::Log(
            "Exiting HID-only mode (0xFC 0x00 + 0xB6 DD FF 5A)...".into(),
        ));
        dev.exit_hid_only(Some(origin))?;
        exited_hid_only = true;
    }

    Ok(DryRunReport {
        device_path: dev.info().usb.path.clone(),
        vid: dev.info().usb.vid,
        pid: dev.info().usb.pid,
        family: dev.info().family,
        model: dev.info().model,
        unshifted_report1: dev.info().unshifted_report1,
        pin_mux,
        spim_cfg,
        reported_flash_size: flash_size,
        read_len: bytes.len() as u32,
        read_method,
        sha256: actual_sha,
        expected_sha256: expected_digest,
        prefix_compared_len,
        matched,
        image_valid,
        image_error,
        container_kind,
        exited_hid_only,
        warnings,
        bytes,
    })
}

/// Full guarded flash workflow: offline image validation, family + MSCF target-ID guard before
/// `0xFC 0x01`, HID-only switch, SPI setup, live pre-erase backup SHA-256 check, user confirmation,
/// `ceil(len/4096)` 4 KiB sector erase + sector-0 `0xFF*8` witness, verified write with fallback,
/// and 100% readback SHA-256 verification (staying parked in HID-only mode on mismatch).
pub fn run_flash<B, C, F>(
    backend: &B,
    opts: &FlashOptions,
    mut confirm_fn: C,
    on_event: &mut F,
) -> Result<FlashReport, ChipError>
where
    B: DeviceBackend,
    C: FnMut(&FlashPlan) -> Result<bool, ChipError>,
    F: FnMut(FlashEvent),
{
    if opts.verify_backup_bytes.is_none() && !opts.force_skip_backup_check {
        return Err(ChipError::BackupRequired);
    }

    let img_info = validate_flash_image(&opts.image_bytes)?;
    on_event(FlashEvent::Log(format!(
        "Image validated: {} ({} B, {}/{}, hsum=0x{:04X}, csum=0x{:04X}, sha256={})",
        opts.image_label,
        img_info.size,
        img_info.container_kind,
        img_info.family,
        img_info.header_sum,
        img_info.code_sum,
        img_info.sha256
    )));

    let backup_sha = if let Some(ref b) = opts.verify_backup_bytes {
        if b.is_empty() {
            return Err(ChipError::FlashOp("backup file is empty".into()));
        }
        Some(sha256_hex(b))
    } else {
        None
    };

    let mut warnings = Vec::new();
    let (mut dev, orig_phys_prefix, orig_usb_port) = if opts.wait_replug {
        let CaughtRecoveryDevice {
            dev: caught_dev,
            orig_phys_prefix: orig_phys,
            orig_usb_port: orig_port,
        } = wait_replug_and_catch_recovery(
            backend,
            &opts.selector,
            opts.reenum_timeout_secs,
            on_event,
        )?;
        if caught_dev.info().family == ChipFamily::V1 {
            return Err(ChipError::Unsupported(
                "SPI flash programming is only supported on V2/V3 MS213x devices",
            ));
        }
        if let Some(warn) =
            check_target_id_match(&img_info, caught_dev.info(), opts.allow_target_mismatch)?
        {
            on_event(FlashEvent::Log(warn.clone()));
            warnings.push(warn);
        }
        (caught_dev, orig_phys, orig_port)
    } else {
        let transport = backend.open_selector(&opts.selector)?;
        let dev = Device::probe(transport)?;
        if dev.info().family == ChipFamily::V1 {
            return Err(ChipError::Unsupported(
                "SPI flash programming is only supported on V2/V3 MS213x devices",
            ));
        }
        on_event(FlashEvent::Log(format!(
            "Found {}: {:04x}:{:04x}, chip_id={} ({})",
            dev.info().usb.path,
            dev.info().usb.vid,
            dev.info().usb.pid,
            dev.info().chip_id.primary_hex(),
            dev.info().family
        )));

        if let Some(warn) =
            check_target_id_match(&img_info, dev.info(), opts.allow_target_mismatch)?
        {
            on_event(FlashEvent::Log(warn.clone()));
            warnings.push(warn);
        }

        let orig_phys_prefix = dev
            .info()
            .usb
            .hid_phys
            .as_deref()
            .map(phys_port_prefix)
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned);
        let orig_usb_port = dev
            .info()
            .usb
            .usb_port
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned);

        let (dev, _origin) = enter_hid_only(
            backend,
            dev,
            opts.already_hid_only,
            opts.reenum_timeout_secs,
            on_event,
        )?;
        (dev, orig_phys_prefix, orig_usb_port)
    };
    let (pin_mux, spim_cfg) = dev.ensure_spi_ready()?;
    let flash_size = dev.read_flash_size_unchecked()?;
    on_event(FlashEvent::Log(format!(
        "SPI ready (PIN_MUX=0x{pin_mux:02X}, SPIM_CFG=0x{spim_cfg:02X}), flash_size={flash_size} bytes ({} KiB)",
        flash_size / 1024
    )));
    if flash_size == 0 {
        return Err(ChipError::FlashUnavailable {
            pin_mux,
            spim_cfg,
            reported_size: 0,
        });
    }
    if img_info.size > flash_size as usize {
        return Err(ChipError::FlashCapacityExceeded {
            label: "image",
            size: img_info.size,
            capacity: flash_size,
        });
    }
    if let Some(ref b) = opts.verify_backup_bytes {
        if b.len() > flash_size as usize {
            return Err(ChipError::FlashCapacityExceeded {
                label: "backup",
                size: b.len(),
                capacity: flash_size,
            });
        }
    }

    let mut backup_verified = false;
    if !opts.force_skip_backup_check {
        let backup_bytes = opts
            .verify_backup_bytes
            .as_ref()
            .ok_or(ChipError::BackupRequired)?;
        let expected_backup_sha = backup_sha.as_ref().ok_or(ChipError::BackupRequired)?;
        let (live_before, read_method, read_warns) =
            dev.read_flash_checked(0, backup_bytes.len() as u32, |done, total| {
                on_event(FlashEvent::Progress {
                    phase: "Backup check",
                    done,
                    total,
                });
            })?;
        warnings.extend(read_warns);
        let live_sha = sha256_hex(&live_before);
        if live_sha != *expected_backup_sha {
            return Err(ChipError::BackupMismatch {
                expected: expected_backup_sha.clone(),
                actual: live_sha,
            });
        }
        backup_verified = true;
        on_event(FlashEvent::Log(format!(
            "Live flash matches backup (via {}, SHA-256 verified).",
            read_method.as_str()
        )));
    }

    // Erase strictly ceil(len(image) / 4096) sectors.
    // - V2: when an image reaches sector 0xF000 (0x00F000..0x00FFFF) while staying <= 0x00FC40,
    //   read-modify-preserve the non-0xFF tail in 0x00FC40..0x00FFFF across the erase.
    // - V3: when an image reaches sector 0x18 (0x018000..0x018FFF) and the image does not supply
    //   non-0xFF bytes in 0x018040..min(size, 0x019000) (V3a or V3b .bin, but NOT a full SPI
    //   backup), read-modify-preserve 0x018040..0x018FFF AFTER SHA-256 verification.
    let max_sectors = (flash_size as usize) / SECTOR_SIZE;
    let num_sectors = img_info.size.div_ceil(SECTOR_SIZE).min(max_sectors);
    let erase_end_offset = num_sectors * SECTOR_SIZE;
    let preserve_v2_tail = dev.info().family == ChipFamily::V2
        && erase_end_offset >= 0x10000
        && (flash_size as usize) >= 0x10000
        && img_info.size <= FLASH_SERIAL_OFFSET_V2;
    let v2_tail_len = 0x10000usize - FLASH_SERIAL_OFFSET_V2;

    const V3_SERIAL_SECTOR_END: usize = 0x19000;
    let v3_serial_len = V3_SERIAL_SECTOR_END - FLASH_SERIAL_OFFSET_V3;
    let v3_image_serial_blank = opts.image_bytes.len() <= FLASH_SERIAL_OFFSET_V3
        || opts.image_bytes
            [FLASH_SERIAL_OFFSET_V3..opts.image_bytes.len().min(V3_SERIAL_SECTOR_END)]
            .iter()
            .all(|&b| b == 0xFF);
    let preserve_v3_serial = dev.info().family == ChipFamily::V3
        && erase_end_offset >= V3_SERIAL_SECTOR_END
        && (flash_size as usize) >= V3_SERIAL_SECTOR_END
        && v3_image_serial_blank;

    let plan = FlashPlan {
        device_path: dev.info().usb.path.clone(),
        vid: dev.info().usb.vid,
        pid: dev.info().usb.pid,
        family: dev.info().family,
        image_label: opts.image_label.clone(),
        image_size: img_info.size,
        image_sha256: img_info.sha256.clone(),
        num_sectors,
        erase_end_offset,
        flash_size,
    };
    on_event(FlashEvent::Log(format!(
        "Plan: erase {} x 4 KiB sectors (0x000000..0x{:06X}), write {} bytes (sector 0 last), then full SHA-256 readback verify.",
        plan.num_sectors, plan.erase_end_offset, plan.image_size
    )));

    if !confirm_fn(&plan)? {
        return Err(ChipError::Aborted("aborted by user before erasing"));
    }

    let preserved_v2_tail = if preserve_v2_tail {
        let (tail_bytes, _tail_method, tail_warns) =
            dev.read_flash_checked(FLASH_SERIAL_OFFSET_V2 as u32, v2_tail_len as u32, |_, _| {})?;
        warnings.extend(tail_warns);
        let non_ff_count = tail_bytes.iter().filter(|&&b| b != 0xFF).count();
        if non_ff_count > 0 {
            on_event(FlashEvent::Log(format!(
                "Preserving {non_ff_count} non-0xFF byte(s) in V2 tail 0x{:06X}..0x00FFFF across sector 0xF000 erase.",
                FLASH_SERIAL_OFFSET_V2
            )));
            Some(tail_bytes)
        } else {
            None
        }
    } else {
        None
    };

    let preserved_v3_serial = if preserve_v3_serial {
        let (serial_bytes, _ser_method, ser_warns) = dev.read_flash_checked(
            FLASH_SERIAL_OFFSET_V3 as u32,
            v3_serial_len as u32,
            |_, _| {},
        )?;
        warnings.extend(ser_warns);
        let non_ff_count = serial_bytes.iter().filter(|&&b| b != 0xFF).count();
        if non_ff_count > 0 {
            on_event(FlashEvent::Log(format!(
                "Preserving {non_ff_count} non-0xFF byte(s) in V3 serial region 0x{:06X}..0x018FFF across sector 0x18 erase.",
                FLASH_SERIAL_OFFSET_V3
            )));
            Some(serial_bytes)
        } else {
            None
        }
    } else {
        None
    };

    for idx in 0..num_sectors {
        dev.erase_sector_4k((idx * SECTOR_SIZE) as u32)?;
    }
    if dev.read_flash_8_unchecked(0)? != [0xFFu8; 8] {
        return Err(ChipError::Sector0EraseFailed);
    }
    on_event(FlashEvent::Log(format!("Erased {num_sectors} sector(s).")));

    let write_method = dev.write_flash(&opts.image_bytes, opts.write_mode, on_event)?;
    on_event(FlashEvent::Log(format!(
        "Wrote {} bytes via {}.",
        img_info.size,
        write_method.as_str()
    )));

    if let Some(ref tail_bytes) = preserved_v2_tail {
        dev.write_flash_range_with_method(FLASH_SERIAL_OFFSET_V2 as u32, tail_bytes, write_method)?;
    }

    let (readback, readback_method, rb_warns) =
        dev.read_flash_checked(0, img_info.size as u32, |done, total| {
            on_event(FlashEvent::Progress {
                phase: "Verifying",
                done,
                total,
            });
        })?;
    warnings.extend(rb_warns);
    let readback_sha = sha256_hex(&readback);
    if readback_sha != img_info.sha256 {
        let first_diff = (0..img_info.size)
            .find(|&i| readback.get(i).copied() != Some(opts.image_bytes[i]))
            .unwrap_or(0);
        // Intentionally stay parked in HID-only mode (do NOT call exit_hid_only / reboot).
        return Err(ChipError::ReadbackMismatch {
            expected_sha256: img_info.sha256,
            actual_sha256: readback_sha,
            first_diff_offset: first_diff,
            expected_byte: opts.image_bytes[first_diff],
            actual_byte: readback.get(first_diff).copied().unwrap_or(0xFF),
            device_path: dev.info().usb.path.clone(),
            backup_hint: opts.verify_backup_label.clone(),
        });
    }

    if let Some(ref tail_bytes) = preserved_v2_tail {
        let (tail_rb, _tail_rb_method, tail_rb_warns) =
            dev.read_flash_checked(FLASH_SERIAL_OFFSET_V2 as u32, v2_tail_len as u32, |_, _| {})?;
        warnings.extend(tail_rb_warns);
        if tail_rb != *tail_bytes {
            let diff_rel = (0..tail_bytes.len())
                .find(|&i| tail_rb.get(i).copied() != Some(tail_bytes[i]))
                .unwrap_or(0);
            return Err(ChipError::FlashOp(format!(
                "V2 tail restore verification failed at 0x{:06X} (expected 0x{:02X}, got 0x{:02X}); device left in recovery mode",
                FLASH_SERIAL_OFFSET_V2 + diff_rel,
                tail_bytes[diff_rel],
                tail_rb.get(diff_rel).copied().unwrap_or(0xFF)
            )));
        }
        on_event(FlashEvent::Log(format!(
            "Restored and verified V2 tail at 0x{:06X}..0x00FFFF.",
            FLASH_SERIAL_OFFSET_V2
        )));
    }

    if let Some(ref v3_serial_bytes) = preserved_v3_serial {
        dev.write_flash_range_with_method(
            FLASH_SERIAL_OFFSET_V3 as u32,
            v3_serial_bytes,
            write_method,
        )?;
        let (serial_rb, _ser_rb_method, ser_rb_warns) = dev.read_flash_checked(
            FLASH_SERIAL_OFFSET_V3 as u32,
            v3_serial_len as u32,
            |_, _| {},
        )?;
        warnings.extend(ser_rb_warns);
        if serial_rb != *v3_serial_bytes {
            let diff_rel = (0..v3_serial_bytes.len())
                .find(|&i| serial_rb.get(i).copied() != Some(v3_serial_bytes[i]))
                .unwrap_or(0);
            return Err(ChipError::FlashOp(format!(
                "V3 serial restore verification failed at 0x{:06X} (expected 0x{:02X}, got 0x{:02X}); device left in recovery mode",
                FLASH_SERIAL_OFFSET_V3 + diff_rel,
                v3_serial_bytes[diff_rel],
                serial_rb.get(diff_rel).copied().unwrap_or(0xFF)
            )));
        }
        on_event(FlashEvent::Log(format!(
            "Restored and verified V3 serial region at 0x{:06X}..0x018FFF.",
            FLASH_SERIAL_OFFSET_V3
        )));
    }

    on_event(FlashEvent::Log(format!(
        "FLASH VERIFIED: 100% SHA-256 match ({readback_sha}) via {}.",
        readback_method.as_str()
    )));

    let rec_device_path = dev.info().usb.path.clone();
    let rec_vid = dev.info().usb.vid;
    let rec_pid = dev.info().usb.pid;
    let rec_family = dev.info().family;
    let rec_model = dev.info().model;
    let rec_unshifted_report1 = dev.info().unshifted_report1;
    let rec_is_hid_only = dev.info().usb.is_hid_only || is_hid_only_pid(rec_vid, rec_pid);
    let rec_supports_cold_reset = dev.info().supports_cold_reset();

    let mut exited_hid_only = false;
    let mut cold_reboot_attempted = false;
    let mut cold_rebooted = false;
    let mut cold_reboot_device_path = None;
    let mut cold_reboot_vid = None;
    let mut cold_reboot_pid = None;

    if opts.reboot
        && matches!(rec_family, ChipFamily::V2 | ChipFamily::V3)
        && rec_supports_cold_reset
        && rec_is_hid_only
    {
        cold_reboot_attempted = true;
        let outcome = attempt_cold_reset(
            backend,
            dev,
            orig_phys_prefix.as_deref(),
            orig_usb_port.as_deref(),
            img_info.vid_override,
            img_info.pid_override,
            opts.reenum_timeout_secs,
            on_event,
        )?;
        if let Some((new_path, new_vid, new_pid)) = outcome.re_enumerated {
            cold_rebooted = true;
            exited_hid_only = true;
            cold_reboot_device_path = Some(new_path);
            cold_reboot_vid = Some(new_vid);
            cold_reboot_pid = Some(new_pid);
        }
        if let Some(warn) = outcome.warning {
            warnings.push(warn);
        }
    } else if opts.reboot || opts.exit_hid_only {
        if opts.reboot {
            let reason = if !matches!(rec_family, ChipFamily::V2 | ChipFamily::V3) {
                format!("chip family {rec_family} does not support Mask ROM cold reset")
            } else if !rec_is_hid_only {
                "device is not in 345f:0001 recovery mode".to_string()
            } else {
                "running firmware does not advertise CAP2_COLD_RESET via 0xA0 0x06".to_string()
            };
            on_event(FlashEvent::Log(format!(
                "Atomic cold reset unavailable ({reason}); sending soft re-enumeration (0xFC 0x00 + 0xB6 DD FF 5A)..."
            )));
        } else {
            on_event(FlashEvent::Log(
                "Sending soft re-enumeration (0xFC 0x00 + 0xB6 DD FF 5A)...".into(),
            ));
        }
        dev.exit_hid_only(None)?;
        exited_hid_only = true;
        on_event(FlashEvent::Log(
            "Soft re-enumeration sent; unplug and replug USB to cold-boot the new firmware.".into(),
        ));
    }

    Ok(FlashReport {
        device_path: rec_device_path,
        vid: rec_vid,
        pid: rec_pid,
        family: rec_family,
        model: rec_model,
        unshifted_report1: rec_unshifted_report1,
        image_size: img_info.size,
        container_kind: img_info.container_kind,
        image_sha256: img_info.sha256,
        readback_sha256: readback_sha,
        reported_flash_size: flash_size,
        sectors_erased: num_sectors,
        write_method,
        readback_method,
        backup_verified,
        backup_sha256: backup_sha,
        exited_hid_only,
        cold_reboot_attempted,
        cold_rebooted,
        cold_reboot_device_path,
        cold_reboot_vid,
        cold_reboot_pid,
        warnings,
    })
}
