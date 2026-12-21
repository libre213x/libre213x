// SPDX-License-Identifier: GPL-2.0-only

//! Open-firmware configuration over HID opcode `0xA0` (subcommands `0x00..=0x0B`).
//!
//! Safety invariant: EVERY mutating call (`set_cfg_key`, `reset_ram_cfg`, `apply_cfg_profile`,
//! `upload_runtime_edid`, `restore_runtime_edid`, `pulse_hpd`, `set_mixer_param`, `reset_mixer`,
//! `save_cfg_nvs`, `reset_saved_nvs`) relies on a mandatory read-only `probe_open_cfg()` (`0xA0 0x00`)
//! pre-flight check and refuses with `ChipError::StockFirmwareConfigRefused` on stock firmware or
//! `ChipError::OpenCfgRecoveryMode` in recovery mode BEFORE ever transmitting any mutating command.

use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::hid::{Transport, TransportError, TransportKind};
use crate::proto::ProtoError;
use crate::proto::audio::{MixerMonitorSource, MixerParam, MixerState};
use crate::proto::cfg::{
    AspectMode, CfgKey, EdidMode, EdidRuntimeAction, MSCF_BODY_LEN, MSCF_SCHEMA_VER, MscfBody,
    MscfProfile, MscfSource, NvsAction, NvsErr, NvsState, OsdLiveAction, TX_BLANK_OPT_P21_BTN,
    TestgenMode, TxBlankRequest, TxCtrlState, TxParam, XRAM_EDID_STAGE_LEN, edid_hold_ms_to_ticks,
    prepare_runtime_edid, validate_cfg_key_value,
};
use crate::proto::chip::ChipFamily;
use crate::proto::edid::EdidSummary;
use crate::proto::image::OSD_LOGO_RAW_LEN;
use crate::proto::wire::{
    BULK_CHUNK_MAX, BULK_REPORT_ID, CFG_SUB_NVS_CMD, NvsStatus, OP_OPEN_CFG, OPEN_CFG_ACK_MASK,
    OSD_LIVE_REPORT2_CHUNK_MAX, OSD_LIVE_REPORT2_ID, OSD_LIVE_STREAM_CHUNK_MAX, OpenCfgErr,
    OpenCfgInfo, OpenCfgInfo2, OsdLiveState, TestgenState, cfg_edid_cmd_req, cfg_get_default_req,
    cfg_get_info_req, cfg_get_info2_req, cfg_get_live_req, cfg_mixer_get_req, cfg_mixer_set_req,
    cfg_nvs_cmd_req, cfg_osd_cmd_req, cfg_reset_ram_req, cfg_set_key_req, cfg_testgen_get_req,
    cfg_testgen_set_req, cfg_tx_get_req, cfg_tx_set_blank_req, cfg_tx_set_param_req,
    decode_cfg_edid_cmd, decode_cfg_get_default, decode_cfg_get_info, decode_cfg_get_info2,
    decode_cfg_get_live, decode_cfg_mixer_get, decode_cfg_mixer_set, decode_cfg_nvs_cmd,
    decode_cfg_osd_cmd, decode_cfg_reset_ram, decode_cfg_set_key, decode_cfg_testgen,
    decode_cfg_tx_get, decode_cfg_tx_set_blank, decode_cfg_tx_set_param,
    encode_edid_stage_write_report, reply_payload,
};

use crate::chip::device::Device;
use crate::chip::error::ChipError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedCfgKey {
    pub key: String,
    pub key_id: u8,
    pub raw_value: u8,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyProfileReport {
    pub applied: Vec<AppliedCfgKey>,
    pub skipped_header_fields: Vec<String>,
    pub volatile: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdidRuntimeReport {
    pub action: EdidRuntimeAction,
    pub hold_ms: u16,
    pub hold_ticks: u8,
    pub bytes_staged: usize,
    pub volatile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<EdidSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestgenReport {
    pub mode: TestgenMode,
    pub force: bool,
    pub active: bool,
    pub cur_format: u8,
    pub volatile: bool,
}

impl From<TestgenState> for TestgenReport {
    fn from(s: TestgenState) -> Self {
        Self {
            mode: s.mode,
            force: s.force,
            active: s.active,
            cur_format: s.cur_format,
            volatile: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsdUploadMethod {
    Report3,
    Report3Stream,
    Report2,
}

impl OsdUploadMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Report3 => "report3",
            Self::Report3Stream => "report3_stream",
            Self::Report2 => "report2",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsdLiveReport {
    pub valid: bool,
    pub armed: bool,
    pub force: bool,
    pub stream_busy: bool,
    pub sdram_ready: bool,
    pub remaining_bytes: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_uploaded: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<OsdUploadMethod>,
    pub volatile: bool,
}

impl OsdLiveReport {
    fn from_state(
        s: OsdLiveState,
        bytes_uploaded: Option<usize>,
        method: Option<OsdUploadMethod>,
    ) -> Self {
        Self {
            valid: s.valid,
            armed: s.rx_armed,
            force: s.force,
            stream_busy: s.stream_busy,
            sdram_ready: s.sdram_ready,
            remaining_bytes: s.rx_remaining,
            bytes_uploaded,
            method,
            volatile: true,
        }
    }
}

impl<T: Transport> Device<T> {
    /// Strictly read-only `0xA0 0x00` (`GET_INFO`) probe for open-firmware MSCF support.
    ///
    /// Returns `Ok(None)` cleanly on stock firmware (whether it echoes `[0xA0, 0x00, ...]`
    /// unchanged or STALLs on the unknown opcode), and `Ok(Some(OpenCfgInfo))` on open firmware.
    pub fn probe_open_cfg(&mut self) -> Result<Option<OpenCfgInfo>, ChipError> {
        if self.info.family == ChipFamily::V1 {
            self.info.open_cfg = None;
            return Ok(None);
        }

        let req = cfg_get_info_req(self.info.framing);
        match self.transport.xfer8(&req) {
            Ok(rep) => {
                let payload = reply_payload(&rep);
                let parsed = decode_cfg_get_info(&payload);
                self.info.open_cfg = parsed;
                Ok(parsed)
            }
            Err(TransportError::Hid(_))
            | Err(TransportError::Usb(_))
            | Err(TransportError::ShortTransfer { .. }) => {
                // Stock firmware may STALL EP0 on an unrecognized vendor opcode; treat as non-open.
                self.info.open_cfg = None;
                Ok(None)
            }
            Err(other) => Err(ChipError::Transport(other)),
        }
    }

    /// Strictly read-only `0xA0 0x06` (`GET_INFO2`) probe for extended open-firmware capabilities.
    ///
    /// Works in both normal capture mode and `345f:0001` recovery mode.
    /// Returns `Ok(None)` cleanly on stock firmware, older open firmware (`<= 0.4.x`, returning
    /// `CFG_ERR_BAD_KEY`), or transports without subcommand `0x06` support.
    pub fn probe_open_cfg2(&mut self) -> Result<Option<OpenCfgInfo2>, ChipError> {
        if self.info.family == ChipFamily::V1 {
            self.info.open_cfg2 = None;
            return Ok(None);
        }

        let req = cfg_get_info2_req(self.info.framing);
        match self.transport.xfer8(&req) {
            Ok(rep) => {
                let payload = reply_payload(&rep);
                let parsed = decode_cfg_get_info2(&payload);
                self.info.open_cfg2 = parsed;
                Ok(parsed)
            }
            Err(
                TransportError::Hid(_)
                | TransportError::Usb(_)
                | TransportError::ShortTransfer { .. }
                | TransportError::Proto(ProtoError::ForbiddenOpenCfgSub(_)),
            ) => {
                self.info.open_cfg2 = None;
                Ok(None)
            }
            Err(other) => Err(ChipError::Transport(other)),
        }
    }

    fn require_open_cfg_readable(&mut self) -> Result<OpenCfgInfo, ChipError> {
        let info = self.info.open_cfg.ok_or(ChipError::OpenCfgNotSupported)?;
        if info.schema_ver != MSCF_SCHEMA_VER {
            return Err(ChipError::UnsupportedOpenCfgSchema {
                schema_ver: info.schema_ver,
            });
        }
        Ok(info)
    }

    fn require_open_cfg_writable(&mut self) -> Result<OpenCfgInfo, ChipError> {
        let info = self
            .info
            .open_cfg
            .ok_or(ChipError::StockFirmwareConfigRefused)?;
        if info.schema_ver != MSCF_SCHEMA_VER {
            return Err(ChipError::UnsupportedOpenCfgSchema {
                schema_ver: info.schema_ver,
            });
        }
        if info.cfg_source == MscfSource::Recovery {
            return Err(ChipError::OpenCfgRecoveryMode);
        }
        Ok(info)
    }

    fn read_cfg_body_raw(&mut self, live: bool) -> Result<MscfBody, ChipError> {
        let _ = self.require_open_cfg_readable()?;
        let framing = self.info.framing;
        let mut raw = [0u8; MSCF_BODY_LEN];

        for chunk_idx in 0..(MSCF_BODY_LEN / 4) {
            let ofs = (chunk_idx * 4) as u8;
            let req = if live {
                cfg_get_live_req(framing, ofs)?
            } else {
                cfg_get_default_req(framing, ofs)?
            };
            let rep = self.transport.xfer8(&req)?;
            let payload = reply_payload(&rep);
            let bytes = if live {
                decode_cfg_get_live(ofs, &payload)?
            } else {
                decode_cfg_get_default(ofs, &payload)?
            };
            let dst = usize::from(ofs);
            raw[dst..dst + 4].copy_from_slice(&bytes);
        }

        Ok(MscfBody::from_bytes(&raw)?)
    }

    /// Read the active 24-byte volatile RAM config via six `0xA0 0x01` (`GET_LIVE`) requests.
    pub fn read_live_cfg(&mut self) -> Result<MscfBody, ChipError> {
        let body = self.read_cfg_body_raw(true)?;
        self.live_cfg_cache = Some(body.clone());
        Ok(body)
    }

    /// Read the compiled 24-byte `__code` `MSCF` default via six `0xA0 0x02` (`GET_DEFAULT`) requests.
    pub fn read_default_cfg(&mut self) -> Result<MscfBody, ChipError> {
        self.read_cfg_body_raw(false)
    }

    fn send_set_key_unchecked(&mut self, key_id: u8, val: u8) -> Result<u8, ChipError> {
        let req = cfg_set_key_req(self.info.framing, key_id, val)?;
        let rep = self.transport.xfer8(&req)?;
        let payload = reply_payload(&rep);
        let applied = decode_cfg_set_key(key_id, &payload)?;
        if let (Some(key), Some(body)) = (CfgKey::from_id(key_id), self.live_cfg_cache.as_mut()) {
            let _ = key.set_raw(body, applied);
        }
        if let Some(info) = self.info.open_cfg.as_mut() {
            info.cfg_source_raw = MscfSource::RamOverride.to_raw();
            info.cfg_source = MscfSource::RamOverride;
        }
        Ok(applied)
    }

    /// Set one volatile RAM policy key (`0..=10`, `19..=22`) via `0xA0 0x03` (`SET_KEY`).
    pub fn set_cfg_key(&mut self, key_id: u8, val: u8) -> Result<u8, ChipError> {
        let key = validate_cfg_key_value(key_id, val)?;
        let info = self.require_open_cfg_writable()?;
        if key == CfgKey::SpdifOutMode && val != 0 && !info.caps.spdif_out {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "spdif_out_mode=true requires CAP_SPDIF_OUT in firmware build",
            ));
        }
        if key == CfgKey::EdidMode && val != 0 && !info.caps.hdmi_tx {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "edid_mode=fallback requires CAP_HDMI_TX in firmware build",
            ));
        }
        if key == CfgKey::AspectMode && val != 0 && !info.caps.aspect_mode {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "aspect_mode=aspect/native requires CAP_ASPECT_MODE in firmware build",
            ));
        }
        self.send_set_key_unchecked(key_id, val)
    }

    pub fn set_cfg_field(&mut self, key: CfgKey, val: u8) -> Result<u8, ChipError> {
        self.set_cfg_key(key.id(), val)
    }

    /// Reset volatile RAM config back to compiled `MSCF` defaults via `0xA0 0x04` (`RESET_RAM`).
    pub fn reset_ram_cfg(&mut self) -> Result<(), ChipError> {
        let _ = self.require_open_cfg_writable()?;
        let req = cfg_reset_ram_req(self.info.framing);
        let rep = self.transport.xfer8(&req)?;
        let payload = reply_payload(&rep);
        decode_cfg_reset_ram(&payload)?;
        self.live_cfg_cache = None;
        if let Some(info) = self.info.open_cfg.as_mut() {
            if info.cfg_source != MscfSource::HardFallback {
                info.cfg_source_raw = MscfSource::CodeDefault.to_raw();
                info.cfg_source = MscfSource::CodeDefault;
            }
        }
        Ok(())
    }

    /// Validate `profile` locally, run the mandatory open-firmware pre-flight check, and apply
    /// all runtime policy keys (`0..=10`, `19..=22`) to volatile RAM via `0xA0 0x03`.
    ///
    /// Header-only fields (`vid`, `pid`, `video_name`, `audio_name`, `serial`) are never sent
    /// over `0xA0` and are reported in `skipped_header_fields`.
    pub fn apply_cfg_profile(
        &mut self,
        profile: &MscfProfile,
    ) -> Result<ApplyProfileReport, ChipError> {
        let key_values = profile.policy_key_values()?;
        let info = self.require_open_cfg_writable()?;

        if profile.spdif_out_mode == Some(true) && !info.caps.spdif_out {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "spdif_out_mode=true requires CAP_SPDIF_OUT in firmware build",
            ));
        }
        if profile.edid_mode == Some(EdidMode::Fallback) && !info.caps.hdmi_tx {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "edid_mode=fallback requires CAP_HDMI_TX in firmware build",
            ));
        }
        if matches!(
            profile.aspect_mode,
            Some(AspectMode::Aspect | AspectMode::Native)
        ) && !info.caps.aspect_mode
        {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "aspect_mode=aspect/native requires CAP_ASPECT_MODE in firmware build",
            ));
        }

        let skipped_header_fields = profile
            .header_only_field_names()
            .into_iter()
            .map(str::to_string)
            .collect();

        let need_source_flip = info.cfg_source != MscfSource::RamOverride;
        let mut sent_any = false;
        let total = key_values.len();
        let mut applied = Vec::with_capacity(total);

        for (idx, (key, raw_val)) in key_values.into_iter().enumerate() {
            let unchanged = self
                .live_cfg_cache
                .as_ref()
                .is_some_and(|b| key.get_raw(b) == raw_val);
            let must_send_for_source = need_source_flip && !sent_any && (idx + 1 == total);
            let applied_raw = if unchanged && !must_send_for_source {
                raw_val
            } else {
                sent_any = true;
                self.send_set_key_unchecked(key.id(), raw_val)?
            };
            applied.push(AppliedCfgKey {
                key: key.name().to_string(),
                key_id: key.id(),
                raw_value: applied_raw,
                value: key.format_raw_value(applied_raw),
            });
        }

        Ok(ApplyProfileReport {
            applied,
            skipped_header_fields,
            volatile: true,
        })
    }

    fn write_edid_stage_bytes(
        &mut self,
        staged: &[u8; XRAM_EDID_STAGE_LEN],
    ) -> Result<(), ChipError> {
        let framing = self.info.framing;
        for (ofs, &byte) in staged.iter().enumerate() {
            let rep = encode_edid_stage_write_report(framing, ofs as u8, byte);
            self.transport.send_flash_cmd(&rep)?;
        }
        Ok(())
    }

    fn send_edid_cmd_unchecked(
        &mut self,
        action: EdidRuntimeAction,
        hold_ticks: u8,
    ) -> Result<u8, ChipError> {
        let req = cfg_edid_cmd_req(self.info.framing, action, hold_ticks);
        let rep = self.transport.xfer8(&req)?;
        let payload = reply_payload(&rep);
        Ok(decode_cfg_edid_cmd(action, &payload)?)
    }

    /// Stage a 128- or 256-byte EDID into `XRAM_EDID_STAGE` (`0x2100..=0x21FF`), commit, and pulse HPD (`0xA0 0x05`, `action=1`).
    pub fn upload_runtime_edid(
        &mut self,
        edid: &[u8],
        hold_ms: u16,
    ) -> Result<EdidRuntimeReport, ChipError> {
        let hold_ticks = edid_hold_ms_to_ticks(hold_ms)?;
        let (staged, summary) = prepare_runtime_edid(edid)?;
        let _ = self.require_open_cfg_writable()?;

        self.write_edid_stage_bytes(&staged)?;
        let ack_ticks = self.send_edid_cmd_unchecked(EdidRuntimeAction::Commit, hold_ticks)?;
        Ok(EdidRuntimeReport {
            action: EdidRuntimeAction::Commit,
            hold_ms,
            hold_ticks: ack_ticks,
            bytes_staged: staged.len(),
            volatile: true,
            summary: Some(summary),
        })
    }

    /// Restore compiled fallback / auto-DDC EDID and pulse HPD via `0xA0 0x05` (`action=0`).
    pub fn restore_runtime_edid(&mut self, hold_ms: u16) -> Result<EdidRuntimeReport, ChipError> {
        let hold_ticks = edid_hold_ms_to_ticks(hold_ms)?;
        let _ = self.require_open_cfg_writable()?;
        let ack_ticks = self.send_edid_cmd_unchecked(EdidRuntimeAction::Restore, hold_ticks)?;
        Ok(EdidRuntimeReport {
            action: EdidRuntimeAction::Restore,
            hold_ms,
            hold_ticks: ack_ticks,
            bytes_staged: 0,
            volatile: true,
            summary: None,
        })
    }

    /// Re-pulse HDMI RX HPD while preserving the active EDID via `0xA0 0x05` (`action=2`).
    pub fn pulse_hpd(&mut self, hold_ms: u16) -> Result<EdidRuntimeReport, ChipError> {
        let hold_ticks = edid_hold_ms_to_ticks(hold_ms)?;
        let _ = self.require_open_cfg_writable()?;
        let ack_ticks = self.send_edid_cmd_unchecked(EdidRuntimeAction::HpdPulse, hold_ticks)?;
        Ok(EdidRuntimeReport {
            action: EdidRuntimeAction::HpdPulse,
            hold_ms,
            hold_ticks: ack_ticks,
            bytes_staged: 0,
            volatile: true,
            summary: None,
        })
    }

    fn require_audio_mixer_caps(
        &mut self,
        writable: bool,
    ) -> Result<(OpenCfgInfo, OpenCfgInfo2), ChipError> {
        let info = if writable {
            self.require_open_cfg_writable()?
        } else {
            self.require_open_cfg_readable()?
        };
        let info2 = self
            .info
            .open_cfg2
            .ok_or(ChipError::OpenCfgUnsupportedFeature(
                "audio mixer requires open firmware advertising CAP2_AUDIO_MIXER via 0xA0 0x06",
            ))?;
        if !info.caps.ext_codec || !info2.caps2.audio_mixer {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "audio mixer requires MS2131S open firmware with CJC8988 codec (CAP2_AUDIO_MIXER)",
            ));
        }
        Ok((info, info2))
    }

    /// Read live MS2131S hardware audio mixer and CJC8988 codec state via `0xA0 0x07` (`MIXER_GET`).
    pub fn read_mixer(&mut self) -> Result<MixerState, ChipError> {
        let _ = self.require_audio_mixer_caps(false)?;
        let framing = self.info.framing;
        let req0 = cfg_mixer_get_req(framing, 0)?;
        let rep0 = self.transport.xfer8(&req0)?;
        let page0 = decode_cfg_mixer_get(0, &reply_payload(&rep0))?;

        let req1 = cfg_mixer_get_req(framing, 1)?;
        let rep1 = self.transport.xfer8(&req1)?;
        let page1 = decode_cfg_mixer_get(1, &reply_payload(&rep1))?;

        Ok(MixerState::from_pages(page0, page1)?)
    }

    /// Update one live MS2131S audio mixer or CJC8988 codec parameter via `0xA0 0x08` (`MIXER_SET`).
    pub fn set_mixer_param(&mut self, param: MixerParam, val: u8) -> Result<u8, ChipError> {
        param.validate_value(val)?;
        let (_, info2) = self.require_audio_mixer_caps(true)?;
        if param == MixerParam::Monitor
            && MixerMonitorSource::from_raw(val).is_some_and(MixerMonitorSource::requires_uac_out)
            && !info2.caps2.uac_out
        {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "monitor=usb_out/mix_usb requires firmware built with -Duac_out=true (CAP2_UAC_OUT)",
            ));
        }
        let req = cfg_mixer_set_req(self.info.framing, param, val)?;
        let rep = self.transport.xfer8(&req)?;
        Ok(decode_cfg_mixer_set(param, &reply_payload(&rep))?)
    }

    /// Reset live MS2131S audio mixer and CJC8988 codec settings to boot defaults via `0xA0 0x08 0xFF`.
    pub fn reset_mixer(&mut self) -> Result<(), ChipError> {
        let _ = self.set_mixer_param(MixerParam::Reset, 0)?;
        Ok(())
    }

    fn require_testgen_cap(&mut self, writable: bool) -> Result<(), ChipError> {
        if writable {
            let _ = self.require_open_cfg_writable()?;
        } else {
            let _ = self.require_open_cfg_readable()?;
        }
        let info2 = self
            .info
            .open_cfg2
            .ok_or(ChipError::OpenCfgUnsupportedFeature(
                "hardware test pattern generator requires CAP2_TESTGEN (S-series V3 open firmware)",
            ))?;
        if !info2.caps2.testgen {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "hardware test pattern generator requires CAP2_TESTGEN (S-series V3 open firmware)",
            ));
        }
        Ok(())
    }

    fn require_live_osd_cap(&mut self, writable: bool) -> Result<(), ChipError> {
        if writable {
            let _ = self.require_open_cfg_writable()?;
        } else {
            let _ = self.require_open_cfg_readable()?;
        }
        let info2 = self
            .info
            .open_cfg2
            .ok_or(ChipError::OpenCfgUnsupportedFeature(
                "live SDRAM OSD banner requires CAP2_LIVE_OSD (S-series V3 open firmware)",
            ))?;
        if !info2.caps2.live_osd {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "live SDRAM OSD banner requires CAP2_LIVE_OSD (S-series V3 open firmware)",
            ));
        }
        Ok(())
    }

    /// Read current hardware AV test pattern generator state via `0xA0 0x09` (`action=0`).
    pub fn get_testgen(&mut self) -> Result<TestgenReport, ChipError> {
        self.require_testgen_cap(false)?;
        let req = cfg_testgen_get_req(self.info.framing);
        let rep = self.transport.xfer8(&req)?;
        let state = decode_cfg_testgen(&reply_payload(&rep))?;
        Ok(TestgenReport::from(state))
    }

    /// Select or disable hardware AV test pattern generator via `0xA0 0x09` (`action=1`).
    pub fn set_testgen(
        &mut self,
        mode: TestgenMode,
        force: bool,
    ) -> Result<TestgenReport, ChipError> {
        self.require_testgen_cap(true)?;
        let req = cfg_testgen_set_req(self.info.framing, mode, force);
        let rep = self.transport.xfer8(&req)?;
        let state = decode_cfg_testgen(&reply_payload(&rep))?;
        Ok(TestgenReport::from(state))
    }

    fn send_osd_cmd_unchecked(
        &mut self,
        action: OsdLiveAction,
        arg_be16: u16,
    ) -> Result<OsdLiveState, ChipError> {
        let req = cfg_osd_cmd_req(self.info.framing, action, arg_be16)?;
        let rep = self.transport.xfer8(&req)?;
        Ok(decode_cfg_osd_cmd(&reply_payload(&rep))?)
    }

    /// Query live SDRAM OSD banner state via `0xA0 0x0A` (`STATUS`).
    pub fn get_live_osd_status(&mut self) -> Result<OsdLiveReport, ChipError> {
        self.require_live_osd_cap(false)?;
        let state = self.send_osd_cmd_unchecked(OsdLiveAction::Status, 0)?;
        Ok(OsdLiveReport::from_state(state, None, None))
    }

    fn wait_live_osd_sdram_ready(
        &mut self,
        mut state: OsdLiveState,
    ) -> Result<OsdLiveState, ChipError> {
        for _ in 0..30 {
            if state.sdram_ready {
                return Ok(state);
            }
            thread::sleep(Duration::from_millis(10));
            state = self.send_osd_cmd_unchecked(OsdLiveAction::Status, 0)?;
        }
        if state.sdram_ready {
            Ok(state)
        } else {
            Err(ChipError::FlashOp(
                "SDRAM did not become ready for live OSD upload within 300 ms".into(),
            ))
        }
    }

    fn stream_osd_chunks(
        &mut self,
        raw_4bpp: &[u8],
        report_id: u8,
        chunk_max: usize,
    ) -> Result<(), TransportError> {
        let mut buf = Vec::with_capacity(chunk_max + 1);
        for chunk in raw_4bpp.chunks(chunk_max) {
            buf.clear();
            buf.push(report_id);
            buf.extend_from_slice(chunk);
            self.transport.send_osd_bulk_report(&buf)?;
        }
        Ok(())
    }

    /// Upload a 260x77 4bpp banner (`1..=10010` bytes) directly into live SDRAM staging
    /// (`0x1FE000`) via HID `0xA0 0x0A` + Report 3 / Report 2 bulk writes without touching SPI flash.
    pub fn upload_live_osd(
        &mut self,
        raw_4bpp: &[u8],
        force: bool,
    ) -> Result<OsdLiveReport, ChipError> {
        if raw_4bpp.is_empty() || raw_4bpp.len() > OSD_LOGO_RAW_LEN {
            return Err(ChipError::Proto(ProtoError::InvalidOsdLiveLen(
                u16::try_from(raw_4bpp.len()).unwrap_or(u16::MAX),
            )));
        }
        let total_len = raw_4bpp.len() as u16;
        self.require_live_osd_cap(true)?;

        let begin = self.send_osd_cmd_unchecked(OsdLiveAction::Begin, total_len)?;
        let begin = self.wait_live_osd_sdram_ready(begin)?;

        let (primary_method, primary_id, primary_chunk) = if !begin.stream_busy
            && self.info.has_bulk_report3
        {
            (OsdUploadMethod::Report3, BULK_REPORT_ID, BULK_CHUNK_MAX)
        } else if self.info.usb.transport_kind == TransportKind::Usbfs && self.info.has_bulk_report3
        {
            (
                OsdUploadMethod::Report3Stream,
                BULK_REPORT_ID,
                OSD_LIVE_STREAM_CHUNK_MAX,
            )
        } else {
            (
                OsdUploadMethod::Report2,
                OSD_LIVE_REPORT2_ID,
                OSD_LIVE_REPORT2_CHUNK_MAX,
            )
        };

        let method = match self.stream_osd_chunks(raw_4bpp, primary_id, primary_chunk) {
            Ok(()) => primary_method,
            Err(_) if primary_method != OsdUploadMethod::Report2 => {
                // Re-arm from byte 0 and fall back to streaming-safe 64-byte Report ID 2.
                let rearm = self.send_osd_cmd_unchecked(OsdLiveAction::Begin, total_len)?;
                let _ = self.wait_live_osd_sdram_ready(rearm)?;
                self.stream_osd_chunks(raw_4bpp, OSD_LIVE_REPORT2_ID, OSD_LIVE_REPORT2_CHUNK_MAX)?;
                OsdUploadMethod::Report2
            }
            Err(e) => return Err(ChipError::Transport(e)),
        };

        let committed = self.send_osd_cmd_unchecked(OsdLiveAction::Commit, u16::from(force))?;
        Ok(OsdLiveReport::from_state(
            committed,
            Some(raw_4bpp.len()),
            Some(method),
        ))
    }

    /// Clear any live SDRAM OSD banner and fall back to the compiled flash OSD/colorbar (`0xA0 0x0A` `CLEAR`).
    pub fn clear_live_osd(&mut self) -> Result<OsdLiveReport, ChipError> {
        self.require_live_osd_cap(true)?;
        let state = self.send_osd_cmd_unchecked(OsdLiveAction::Clear, 0)?;
        Ok(OsdLiveReport::from_state(state, None, None))
    }

    fn require_nvs_cap(&mut self, writable: bool) -> Result<OpenCfgInfo, ChipError> {
        let info = if writable {
            self.require_open_cfg_writable()?
        } else {
            self.require_open_cfg_readable()?
        };
        if !info.caps.flash_save {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "SPI NVS persistence requires CAP_FLASH_SAVE (0x10) in firmware build",
            ));
        }
        Ok(info)
    }

    fn map_nvs_err(op: &'static str, err: NvsErr) -> ChipError {
        match err {
            NvsErr::Recovery => ChipError::OpenCfgRecoveryMode,
            NvsErr::FlashSize => ChipError::NvsFailed {
                op,
                err: Some(err),
                reason: "SPI flash capacity is too small for NVS (requires >= 128 KiB on V2 or >= 256 KiB on V3)"
                    .into(),
            },
            NvsErr::CodecBusy => ChipError::NvsFailed {
                op,
                err: Some(err),
                reason: "CJC8988 audio codec I2C bus remained busy (> 500 ms)".into(),
            },
            NvsErr::SpiFail => ChipError::NvsFailed {
                op,
                err: Some(err),
                reason: "SPI NOR flash write/erase/verify failed (or sequence limit reached)"
                    .into(),
            },
            NvsErr::BadArg => ChipError::NvsFailed {
                op,
                err: Some(err),
                reason: "invalid NVS subcommand argument".into(),
            },
            NvsErr::Ok | NvsErr::Unknown(_) => ChipError::NvsFailed {
                op,
                err: Some(err),
                reason: format!("unexpected NVS error code ({err})"),
            },
        }
    }

    /// Query 2-sector ping-pong SPI NVS status via `0xA0 0x0B 0x00` (`STATUS`).
    pub fn read_nvs_status(&mut self) -> Result<NvsStatus, ChipError> {
        let _ = self.require_nvs_cap(false)?;
        let req = cfg_nvs_cmd_req(self.info.framing, NvsAction::Status);
        let rep = self.transport.xfer8(&req)?;
        Ok(decode_cfg_nvs_cmd(&reply_payload(&rep))?)
    }

    fn run_nvs_op(
        &mut self,
        action: NvsAction,
        op_name: &'static str,
    ) -> Result<NvsStatus, ChipError> {
        const NVS_POLL_MAX: usize = 200;

        let _ = self.require_nvs_cap(true)?;
        let framing = self.info.framing;
        let req = cfg_nvs_cmd_req(framing, action);
        let rep = self.transport.xfer8(&req)?;
        let payload = reply_payload(&rep);
        let ack = CFG_SUB_NVS_CMD | OPEN_CFG_ACK_MASK;
        if payload[0] != OP_OPEN_CFG || payload[1] != ack {
            return Err(ChipError::Proto(ProtoError::ReplyEchoMismatch {
                expected: format!("{:02X} {:02X}", OP_OPEN_CFG, ack),
                actual: format!("{:02X} {:02X}", payload[0], payload[1]),
            }));
        }
        if payload[7] != 0 {
            if payload[7] == 4 {
                return Err(ChipError::OpenCfgRecoveryMode);
            }
            if payload[7] == 3 && payload[3] == NvsErr::FlashSize.to_raw() {
                return Err(Self::map_nvs_err(op_name, NvsErr::FlashSize));
            }
            OpenCfgErr::from_code(payload[7]).map_err(ProtoError::OpenCfgDevice)?;
        }

        let status_req = cfg_nvs_cmd_req(framing, NvsAction::Status);
        for poll_idx in 0..NVS_POLL_MAX {
            if poll_idx > 0 {
                thread::sleep(Duration::from_millis(5));
            }
            let st_rep = self.transport.xfer8(&status_req)?;
            let status = decode_cfg_nvs_cmd(&reply_payload(&st_rep))?;
            if status.state == NvsState::Idle {
                if status.last_err != NvsErr::Ok {
                    return Err(Self::map_nvs_err(op_name, status.last_err));
                }
                match action {
                    NvsAction::Save => {
                        if let Some(info) = self.info.open_cfg.as_mut() {
                            info.cfg_source_raw = MscfSource::FlashNvs.to_raw();
                            info.cfg_source = MscfSource::FlashNvs;
                        }
                    }
                    NvsAction::Reset => {
                        self.live_cfg_cache = None;
                        if let Some(info) = self.info.open_cfg.as_mut() {
                            if info.cfg_source != MscfSource::HardFallback {
                                info.cfg_source_raw = MscfSource::CodeDefault.to_raw();
                                info.cfg_source = MscfSource::CodeDefault;
                            }
                        }
                    }
                    NvsAction::Status => {}
                }
                return Ok(status);
            }
        }

        Err(ChipError::NvsFailed {
            op: op_name,
            err: None,
            reason: "timed out waiting for NVS operation to finish".into(),
        })
    }

    /// Persist active live config (and MS2131S mixer state) to SPI flash NVS via `0xA0 0x0B 0x01`.
    pub fn save_cfg_nvs(&mut self) -> Result<NvsStatus, ChipError> {
        self.run_nvs_op(NvsAction::Save, "save")
    }

    /// Erase both SPI flash NVS sectors and restore factory defaults via `0xA0 0x0B 0x02`.
    pub fn reset_saved_nvs(&mut self) -> Result<NvsStatus, ChipError> {
        self.run_nvs_op(NvsAction::Reset, "reset")
    }

    fn require_tx_ctrl_caps(
        &mut self,
        writable: bool,
    ) -> Result<(OpenCfgInfo, OpenCfgInfo2), ChipError> {
        let info = if writable {
            self.require_open_cfg_writable()?
        } else {
            self.require_open_cfg_readable()?
        };
        let info2 = self
            .info
            .open_cfg2
            .ok_or(ChipError::OpenCfgUnsupportedFeature(
                "TX/privacy control requires open firmware advertising CAP2_TX_CTRL via 0xA0 0x06",
            ))?;
        if !info2.caps2.tx_ctrl {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "TX/privacy control requires open firmware advertising CAP2_TX_CTRL",
            ));
        }
        Ok((info, info2))
    }

    /// Read live HDMI TX loop-out and privacy control state via `0xA0 0x0C 0x00` (pages 0 & 1).
    pub fn read_tx_ctrl(&mut self) -> Result<TxCtrlState, ChipError> {
        let _ = self.require_tx_ctrl_caps(false)?;
        let framing = self.info.framing;
        let req0 = cfg_tx_get_req(framing, 0)?;
        let rep0 = self.transport.xfer8(&req0)?;
        let page0 = decode_cfg_tx_get(0, &reply_payload(&rep0))?;

        let req1 = cfg_tx_get_req(framing, 1)?;
        let rep1 = self.transport.xfer8(&req1)?;
        let page1 = decode_cfg_tx_get(1, &reply_payload(&rep1))?;

        Ok(TxCtrlState::from_pages(page0, page1)?)
    }

    /// Set one HDMI TX / privacy parameter via `0xA0 0x0C 0x01 <param_id> <val>`.
    pub fn set_tx_param(&mut self, param: TxParam, val: u8) -> Result<u8, ChipError> {
        param.validate_value(val)?;
        let (info, _) = self.require_tx_ctrl_caps(true)?;
        if !info.caps.hdmi_tx
            && !matches!(
                param,
                TxParam::BlankOpts | TxParam::CapPattern | TxParam::CapBlankEn | TxParam::Reset
            )
        {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "HDMI loop-out parameter requires HDMI TX hardware (CAP_HDMI_TX)",
            ));
        }
        if !info.caps.s_series && param == TxParam::BlankOpts && (val & TX_BLANK_OPT_P21_BTN) != 0 {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "P2.1 privacy button requires S-series hardware (MS2130S/MS2131S)",
            ));
        }
        if info.caps.hdmi_tx && !info.caps.s_series && param == TxParam::AudSrc {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "TX audio source replacement requires MS2131S S-series hardware",
            ));
        }
        let req = cfg_tx_set_param_req(self.info.framing, param, val)?;
        let rep = self.transport.xfer8(&req)?;
        Ok(decode_cfg_tx_set_param(param, &reply_payload(&rep))?)
    }

    /// Atomically apply privacy blanking (scope, optional RGB color, optional mute/GCP options)
    /// via a single `0xA0 0x0C 0x02` (`TX_ACT_SET_BLANK`) HID transaction.
    pub fn set_tx_blank(&mut self, req: &TxBlankRequest) -> Result<TxCtrlState, ChipError> {
        let (info, _) = self.require_tx_ctrl_caps(true)?;
        if !info.caps.hdmi_tx && req.tx_blank_en && !req.cap_blank_en {
            return Err(ChipError::OpenCfgUnsupportedFeature(
                "loopout-only blanking requires HDMI TX hardware (CAP_HDMI_TX)",
            ));
        }
        let wire_req = cfg_tx_set_blank_req(self.info.framing, req);
        let rep = self.transport.xfer8(&wire_req)?;
        let _ = decode_cfg_tx_set_blank(&reply_payload(&rep))?;
        self.read_tx_ctrl()
    }

    /// Reset HDMI TX / privacy settings back to defaults via `0xA0 0x0C 0x01 0xFF 0x00`.
    pub fn reset_tx_ctrl(&mut self) -> Result<TxCtrlState, ChipError> {
        let _ = self.set_tx_param(TxParam::Reset, 0)?;
        self.read_tx_ctrl()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hid::{MockOpenCfg, MockTransport};
    use crate::proto::cfg::{
        CAP_EXT_CODEC, CAP_FLASH_SAVE, CAP_HDMI_TX, CAP_S_SERIES, CAP_SPDIF_OUT, CAP2_AUDIO_MIXER,
        NosigMode, TARGET_MS2131S,
    };
    use crate::proto::chip::ChipModel;
    use crate::proto::wire::{
        OP_OPEN_CFG, OPEN_CFG_SUB_GET_INFO, OPEN_CFG_SUB_SET_KEY, is_strictly_readonly_report,
    };

    fn make_nvs_dev(cap_flags: u8, cap2_flags: u8) -> Device<MockTransport> {
        let cfg = MockOpenCfg::new(TARGET_MS2131S, cap_flags, 0, 6, &MscfBody::default())
            .with_cap2(cap2_flags);
        Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg)).unwrap()
    }

    #[test]
    fn nvs_save_poll_reset_and_preflight_guards() {
        let caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES;
        let cfg = MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default())
            .with_cap2(CAP2_AUDIO_MIXER)
            .with_nvs_busy_polls(2);
        let mut dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg)).unwrap();

        let st0 = dev.read_nvs_status().unwrap();
        assert!(!st0.has_saved);
        assert!(st0.flash_ok);
        assert_eq!(st0.active_slot, 0xFF);

        dev.set_cfg_field(CfgKey::NosigMode, 1).unwrap();
        dev.set_mixer_param(MixerParam::MicGain, 42).unwrap();
        let saved = dev.save_cfg_nvs().unwrap();
        assert_eq!(saved.state, NvsState::Idle);
        assert_eq!(saved.last_err, NvsErr::Ok);
        assert!(saved.has_saved);
        assert!(saved.mixer_saved);
        assert_eq!(saved.active_sector, 0);
        assert_eq!(saved.active_slot, 0);
        assert_eq!(saved.seq_lo, 1);
        assert_eq!(
            dev.info().open_cfg.unwrap().cfg_source,
            MscfSource::FlashNvs
        );
        assert_eq!(
            dev.probe_open_cfg().unwrap().unwrap().cfg_source,
            MscfSource::FlashNvs
        );

        let reset = dev.reset_saved_nvs().unwrap();
        assert!(!reset.has_saved);
        assert!(!reset.mixer_saved);
        assert_eq!(reset.active_slot, 0xFF);
        assert_eq!(
            dev.probe_open_cfg().unwrap().unwrap().cfg_source,
            MscfSource::CodeDefault
        );
        assert_eq!(dev.read_live_cfg().unwrap().nosig_mode, NosigMode::Colorbar);
        assert_eq!(dev.read_mixer().unwrap().mic_gain, 0x23);

        // Stock firmware refuses save/reset with zero mutating writes.
        let mut stock = Device::probe(MockTransport::for_model(ChipModel::Ms2131s)).unwrap();
        assert!(matches!(
            stock.save_cfg_nvs(),
            Err(ChipError::StockFirmwareConfigRefused)
        ));
        assert!(matches!(
            stock.reset_saved_nvs(),
            Err(ChipError::StockFirmwareConfigRefused)
        ));
        assert!(
            stock
                .transport()
                .tx_log()
                .iter()
                .all(is_strictly_readonly_report)
        );

        // Recovery mode refuses save/reset with zero mutating writes.
        let rec_cfg =
            MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default()).with_recovery(true);
        let mut rec =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(rec_cfg))
                .unwrap();
        assert!(matches!(
            rec.save_cfg_nvs(),
            Err(ChipError::OpenCfgRecoveryMode)
        ));
        assert!(matches!(
            rec.reset_saved_nvs(),
            Err(ChipError::OpenCfgRecoveryMode)
        ));
        assert!(
            rec.transport()
                .tx_log()
                .iter()
                .all(is_strictly_readonly_report)
        );

        // Firmware lacking CAP_FLASH_SAVE refuses NVS operations.
        let mut no_cap = make_nvs_dev(CAP_HDMI_TX | CAP_S_SERIES, 0);
        assert!(matches!(
            no_cap.read_nvs_status(),
            Err(ChipError::OpenCfgUnsupportedFeature(_))
        ));
        assert!(matches!(
            no_cap.save_cfg_nvs(),
            Err(ChipError::OpenCfgUnsupportedFeature(_))
        ));
    }

    #[test]
    fn nvs_maps_flash_size_codec_busy_and_spi_fail_errors() {
        let caps = CAP_HDMI_TX | CAP_FLASH_SAVE | CAP_S_SERIES;

        let small_cfg = MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default())
            .with_nvs_flash_ok(false);
        let mut small_dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(small_cfg))
                .unwrap();
        let err_sz = small_dev.save_cfg_nvs().unwrap_err();
        assert!(matches!(
            err_sz,
            ChipError::NvsFailed {
                err: Some(NvsErr::FlashSize),
                ..
            }
        ));
        assert!(err_sz.to_string().contains("128 KiB"));

        let busy_cfg = MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default())
            .with_nvs_forced_last_err(NvsErr::CodecBusy.to_raw());
        let mut busy_dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(busy_cfg))
                .unwrap();
        let err_busy = busy_dev.save_cfg_nvs().unwrap_err();
        assert!(matches!(
            err_busy,
            ChipError::NvsFailed {
                err: Some(NvsErr::CodecBusy),
                ..
            }
        ));
        assert!(err_busy.to_string().contains("I2C"));

        let spi_cfg = MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default())
            .with_nvs_forced_last_err(NvsErr::SpiFail.to_raw());
        let mut spi_dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(spi_cfg))
                .unwrap();
        let err_spi = spi_dev.reset_saved_nvs().unwrap_err();
        assert!(matches!(
            err_spi,
            ChipError::NvsFailed {
                err: Some(NvsErr::SpiFail),
                ..
            }
        ));
        assert!(err_spi.to_string().contains("SPI NOR"));
    }

    #[test]
    fn composite_flow_skips_redundant_probes_and_unchanged_set_keys() {
        let caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_FLASH_SAVE | CAP_S_SERIES;
        let mut dev = make_nvs_dev(caps, CAP2_AUDIO_MIXER);
        let probe_len = dev.transport().tx_log().len();

        // Composite set + save does zero extra GET_INFO (0xA0 0x00) probes.
        dev.set_cfg_field(CfgKey::NosigMode, 1).unwrap();
        dev.save_cfg_nvs().unwrap();
        let extra_probes = dev.transport().tx_log()[probe_len..]
            .iter()
            .filter(|r| r[1] == OP_OPEN_CFG && r[2] == OPEN_CFG_SUB_GET_INFO)
            .count();
        assert_eq!(extra_probes, 0);

        // Prime live_cfg_cache via read_live_cfg(), reset to CodeDefault, then apply full profile
        // with only 1 changed key: elides unchanged SET_KEYs while reporting all keys and setting RamOverride.
        dev.reset_ram_cfg().unwrap();
        let mut prof = dev.read_live_cfg().unwrap().to_full_profile();
        prof.raw_bypass_mode = Some(3);
        let before_apply = dev.transport().tx_log().len();
        let rep = dev.apply_cfg_profile(&prof).unwrap();
        assert_eq!(rep.applied.len(), 15);
        let sent_set_keys: Vec<u8> = dev.transport().tx_log()[before_apply..]
            .iter()
            .filter(|r| r[1] == OP_OPEN_CFG && r[2] == OPEN_CFG_SUB_SET_KEY)
            .map(|r| r[3])
            .collect();
        assert_eq!(sent_set_keys, vec![CfgKey::RawBypassMode.id()]);
        assert_eq!(
            dev.probe_open_cfg().unwrap().unwrap().cfg_source,
            MscfSource::RamOverride
        );

        // If all keys already match live while cfg_source == CodeDefault, sends 1 SET_KEY to flip cfg_source.
        dev.reset_ram_cfg().unwrap();
        let def_prof = dev.read_live_cfg().unwrap().to_full_profile();
        let before_same = dev.transport().tx_log().len();
        let rep_same = dev.apply_cfg_profile(&def_prof).unwrap();
        assert_eq!(rep_same.applied.len(), 15);
        let sent_same = dev.transport().tx_log()[before_same..]
            .iter()
            .filter(|r| r[1] == OP_OPEN_CFG && r[2] == OPEN_CFG_SUB_SET_KEY)
            .count();
        assert_eq!(sent_same, 1);
        assert_eq!(
            dev.probe_open_cfg().unwrap().unwrap().cfg_source,
            MscfSource::RamOverride
        );
    }

    #[test]
    fn tx_ctrl_atomic_blank_nvs_persistence_and_transient_exclusion() {
        use crate::proto::cfg::{CAP2_TX_CTRL, TX_BLANK_DEF_RGB, TX_CAP_PAT_DEF_HW, TxAudSrc};
        let caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES;
        let mut dev = make_nvs_dev(caps, CAP2_AUDIO_MIXER | CAP2_TX_CTRL);

        let st0 = dev.read_tx_ctrl().unwrap();
        assert!(!st0.tx_blank_en);
        assert!(!st0.cap_blank_en);
        assert_eq!(st0.blank_rgb, TX_BLANK_DEF_RGB);
        assert_eq!(st0.cap_pattern, TX_CAP_PAT_DEF_HW);

        dev.set_tx_param(TxParam::CapPattern, 0x06).unwrap();
        dev.set_tx_param(TxParam::AudSrc, TxAudSrc::Mic.to_raw())
            .unwrap();
        dev.set_tx_param(TxParam::AudVol, 20).unwrap();
        let b = dev
            .set_tx_blank(&TxBlankRequest {
                tx_blank_en: true,
                cap_blank_en: true,
                rgb: Some([0x10, 0x20, 0x30]),
                opts: Some((true, true)),
            })
            .unwrap();
        assert!(b.tx_blank_en);
        assert!(b.cap_blank_en);
        assert_eq!(b.blank_rgb, [0x10, 0x20, 0x30]);
        assert_eq!(b.cap_pattern, 0x06);
        assert_eq!(b.aud_src, TxAudSrc::Mic);

        let saved = dev.save_cfg_nvs().unwrap();
        assert!(saved.has_saved);
        assert!(saved.tx_saved);

        let rst = dev.reset_saved_nvs().unwrap();
        assert!(!rst.has_saved);
        assert!(!rst.tx_saved);
        let st_rst = dev.read_tx_ctrl().unwrap();
        assert_eq!(st_rst.blank_rgb, TX_BLANK_DEF_RGB);
        assert_eq!(st_rst.cap_pattern, TX_CAP_PAT_DEF_HW);
        assert_eq!(st_rst.aud_src, TxAudSrc::Hdmi);
        assert!(!st_rst.tx_blank_en);
        assert!(!st_rst.cap_blank_en);
    }
}
