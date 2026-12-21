// SPDX-License-Identifier: GPL-2.0-only

//! Deterministic offline hardware mock (`MockTransport`, `MockBackend`, `MockHandle`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::proto::ProtoError;
use crate::proto::audio::{
    MIXER_FLAG_CODEC_INITED, MIXER_FLAG_HP_MUTE, MIXER_FLAG_MIC_MUTE, MIXER_FLAG_MIC_PLUGGED,
    MIXER_FLAG_UAC_OUT_ACTIVE, MixerCaptureSource, MixerMonitorSource, MixerParam, MixerState,
};
use crate::proto::cfg::{
    CAP_ASPECT_MODE, CAP_EXT_CODEC, CAP_FLASH_SAVE, CAP_HDMI_TX, CAP_S_SERIES, CAP_SPDIF_OUT,
    CAP2_AUDIO_MIXER, CAP2_LIVE_OSD, CAP2_TESTGEN, CAP2_TX_CTRL, CAP2_UAC_OUT, MSCF_BODY_LEN,
    MSCF_SCHEMA_VER, MscfBody, NvsAction, OsdLiveAction, TX_BLANK_DEF_RGB, TX_BLANK_OPT_P21_BTN,
    TX_CAP_PAT_DEF_HW, TestgenMode, TxParam, validate_cfg_key_value,
};
use crate::proto::chip::{
    ChipFamily, ChipModel, is_hid_only_pid, is_s_series_pid, lookup_known_device,
};
use crate::proto::edid::{EDID_HEADER, block_checksum_valid};
use crate::proto::image::OSD_LOGO_RAW_LEN;
use crate::proto::regs::{
    PIN_MUX_SPI_BIT, REG_EDID_RAM, REG_PIN_MUX, SFR_P3, SFR_SPIM_CFG, SPIM_CFG_ENABLE_MASK,
    TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_EDID_SHADOW, XRAM_EDID_STAGE, XRAM_EDID_STAGE_LEN,
    XRAM_TELEMETRY_BASE,
};
use crate::proto::wire::{
    BULK_CHUNK_MAX, BULK_REPORT_ID, BULK_REPORT_LEN, CFG_SUB_EDID_CMD, CFG_SUB_GET_INFO2,
    CFG_SUB_MIXER_GET, CFG_SUB_MIXER_SET, CFG_SUB_NVS_CMD, CFG_SUB_OSD_CMD, CFG_SUB_TESTGEN,
    CFG_SUB_TX_CTRL, FEATURE_REPORT_LEN, FLASH_BURST_MAX, Framing, NVS_FLAG_ACTIVE_SEC,
    NVS_FLAG_FLASH_OK, NVS_FLAG_HAS_SAVED, NVS_FLAG_MIXER_SAVED, NVS_FLAG_TX_SAVED,
    OP_BULK_FLASH_ARM, OP_ERASE_PENDING_GET, OP_ERASE_SECTOR, OP_FLASH_SIZE, OP_HID_ONLY_SET,
    OP_OPEN_CFG, OP_READ_DATA, OP_READ_FLASH_8, OP_READ_FLASH_BURST, OP_READ_SFR, OP_WRITE_DATA,
    OP_WRITE_FLASH_1, OP_WRITE_FLASH_4, OP_WRITE_SFR, OPEN_CFG_ACK_MASK, OPEN_CFG_SUB_GET_DEFAULT,
    OPEN_CFG_SUB_GET_INFO, OPEN_CFG_SUB_GET_LIVE, OPEN_CFG_SUB_RESET_RAM, OPEN_CFG_SUB_SET_KEY,
    OSD_LIVE_REPORT2_ID, OSD_LIVE_REPORT2_LEN, OSD_LIVE_STREAM_REPORT3_LEN, PAYLOAD_LEN,
    SECTOR_SIZE, TESTGEN_FLAG_FORCE, TX_ACT_GET, TX_ACT_SET_BLANK, TX_ACT_SET_PARAM,
    classify_report_descriptor, is_sfr_readable, is_sfr_writable, validate_bulk_arm_report,
    validate_flash_report, validate_xfer8_report,
};

use crate::hid::backend::{filter_candidates, select_single_device};
use crate::hid::transport::{
    DeviceBackend, DeviceInfo, DeviceSelector, Transport, TransportError, TransportKind,
    phys_port_prefix,
};
use crate::hid::usbfs::{normalize_feature_reply, validate_raw_device_feature};

/// Poison byte filled into stale payload lanes (`d1..d3`) on 1-byte double-read windows.
pub const DOUBLE_READ_POISON: u8 = 0xEE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockTxCtrl {
    pub tx_blank_en: bool,
    pub cap_blank_en: bool,
    pub blank_opts: u8,
    pub blank_rgb: [u8; 3],
    pub avmute_en: bool,
    pub tx_active: bool,
    pub tx_hpd: bool,
    pub mode_flags: u8,
    pub tx_is_dvi: bool,
    pub freeze_frame: bool,
    pub aud_src: u8,
    pub aud_vol: u8,
    pub aud_flags: u8,
    pub cap_pattern: u8,
}

impl Default for MockTxCtrl {
    fn default() -> Self {
        Self {
            tx_blank_en: false,
            cap_blank_en: false,
            blank_opts: 0,
            blank_rgb: TX_BLANK_DEF_RGB,
            avmute_en: false,
            tx_active: false,
            tx_hpd: false,
            mode_flags: 0,
            tx_is_dvi: false,
            freeze_frame: false,
            aud_src: 0,
            aud_vol: 0,
            aud_flags: 0,
            cap_pattern: TX_CAP_PAT_DEF_HW,
        }
    }
}

impl MockTxCtrl {
    fn blank_status_byte(&self, has_hdmi_tx: bool) -> u8 {
        let mut st = (self.blank_opts & 0x07) << 1;
        if self.tx_blank_en {
            st |= 0x01;
        }
        if self.avmute_en {
            st |= 0x10;
        }
        if has_hdmi_tx {
            if self.tx_active {
                st |= 0x20;
            }
            if self.tx_hpd {
                st |= 0x40;
            }
        }
        if self.cap_blank_en {
            st |= 0x80;
        }
        st
    }

    fn has_non_default_prefs(&self) -> bool {
        self.blank_opts != 0
            || self.blank_rgb != TX_BLANK_DEF_RGB
            || self.mode_flags != 0
            || self.aud_src != 0
            || self.aud_vol != 0
            || self.aud_flags != 0
            || self.cap_pattern != TX_CAP_PAT_DEF_HW
    }
}

/// Optional open-firmware HID `0xA0` volatile RAM config responder state for `MockTransport`.
#[derive(Debug, Clone, PartialEq)]
pub struct MockOpenCfg {
    pub schema_ver: u8,
    pub target_id: u8,
    pub cap_flags: u8,
    pub cap2_flags: Option<u8>,
    pub fw_major: u8,
    pub fw_minor: u8,
    pub fw_patch: u8,
    pub recovery: bool,
    pub hard_fallback: bool,
    pub default_body: [u8; MSCF_BODY_LEN],
    pub live_body: [u8; MSCF_BODY_LEN],
    pub edid_runtime_override: bool,
    pub last_edid_action: Option<(u8, u8)>,
    pub hpd_pulse_count: usize,
    pub fallback_edid: Option<[u8; XRAM_EDID_STAGE_LEN]>,
    pub mixer: MixerState,
    pub testgen_mode: u8,
    pub testgen_flags: u8,
    pub testgen_active: u8,
    pub cur_format: u8,
    pub osd_live_valid: bool,
    pub osd_live_force: bool,
    pub osd_rx_armed: bool,
    pub osd_rx_rem: u16,
    pub osd_stream_busy: bool,
    pub osd_sdram_ready: bool,
    pub osd_live_buf: Vec<u8>,
    pub osd_rx_staging: Vec<u8>,
    pub osd_bulk_reports: Vec<(u8, usize)>,
    pub nvs_flash_ok: bool,
    pub nvs_state: u8,
    pub nvs_last_err: u8,
    pub nvs_has_saved: bool,
    pub nvs_active_sector: u8,
    pub nvs_active_slot: u8,
    pub nvs_seq: u32,
    pub nvs_mixer_saved: bool,
    pub nvs_tx_saved: bool,
    pub nvs_saved_body: Option<[u8; MSCF_BODY_LEN]>,
    pub nvs_saved_mixer: Option<MixerState>,
    pub tx_ctrl: MockTxCtrl,
    pub nvs_active_source: bool,
    pub ram_override: bool,
    pub nvs_forced_last_err: Option<u8>,
    pub nvs_busy_polls_left: u8,
    pub nvs_pending_op: u8,
}

impl MockOpenCfg {
    pub fn new(
        target_id: u8,
        cap_flags: u8,
        fw_major: u8,
        fw_minor: u8,
        default_body: &MscfBody,
    ) -> Self {
        let raw = default_body
            .to_bytes()
            .expect("valid default MscfBody for MockOpenCfg");
        let mut mixer = MixerState::default();
        if (cap_flags & (CAP_S_SERIES | CAP_EXT_CODEC)) == (CAP_S_SERIES | CAP_EXT_CODEC) {
            mixer.codec_inited = true;
        }
        Self {
            schema_ver: MSCF_SCHEMA_VER,
            target_id,
            cap_flags,
            cap2_flags: None,
            fw_major,
            fw_minor,
            fw_patch: 0,
            recovery: false,
            hard_fallback: false,
            default_body: raw,
            live_body: raw,
            edid_runtime_override: false,
            last_edid_action: None,
            hpd_pulse_count: 0,
            fallback_edid: None,
            mixer,
            testgen_mode: 0,
            testgen_flags: 0,
            testgen_active: 0,
            cur_format: 3,
            osd_live_valid: false,
            osd_live_force: false,
            osd_rx_armed: false,
            osd_rx_rem: 0,
            osd_stream_busy: false,
            osd_sdram_ready: true,
            osd_live_buf: Vec::new(),
            osd_rx_staging: Vec::new(),
            osd_bulk_reports: Vec::new(),
            nvs_flash_ok: (cap_flags & CAP_FLASH_SAVE) != 0,
            nvs_state: 0,
            nvs_last_err: 0,
            nvs_has_saved: false,
            nvs_active_sector: 0,
            nvs_active_slot: 0xFF,
            nvs_seq: 0,
            nvs_mixer_saved: false,
            nvs_tx_saved: false,
            nvs_saved_body: None,
            nvs_saved_mixer: None,
            tx_ctrl: MockTxCtrl::default(),
            nvs_active_source: false,
            ram_override: false,
            nvs_forced_last_err: None,
            nvs_busy_polls_left: 0,
            nvs_pending_op: 0,
        }
    }

    pub fn with_nvs_flash_ok(mut self, ok: bool) -> Self {
        self.nvs_flash_ok = ok;
        self
    }

    pub fn with_nvs_forced_last_err(mut self, err: u8) -> Self {
        self.nvs_forced_last_err = Some(err);
        self
    }

    pub fn with_nvs_busy_polls(mut self, polls: u8) -> Self {
        self.nvs_busy_polls_left = polls;
        self
    }

    pub fn with_cap2(mut self, cap2_flags: u8) -> Self {
        self.cap2_flags = Some(cap2_flags);
        if (cap2_flags & CAP2_AUDIO_MIXER) != 0 {
            self.mixer.codec_inited = true;
        }
        self
    }

    pub fn with_cap2_flags(self, cap2_flags: u8) -> Self {
        self.with_cap2(cap2_flags)
    }

    pub fn with_mixer(mut self, mixer: MixerState) -> Self {
        self.mixer = mixer;
        self
    }

    pub fn with_tx_ctrl(mut self, tx_ctrl: MockTxCtrl) -> Self {
        self.tx_ctrl = tx_ctrl;
        self
    }

    pub fn with_fw_patch(mut self, fw_patch: u8) -> Self {
        self.fw_patch = fw_patch;
        self
    }

    pub fn with_osd_stream_busy(mut self, busy: bool) -> Self {
        self.osd_stream_busy = busy;
        self
    }

    pub fn with_osd_sdram_ready(mut self, ready: bool) -> Self {
        self.osd_sdram_ready = ready;
        self
    }

    pub fn with_fallback_edid(mut self, edid: [u8; XRAM_EDID_STAGE_LEN]) -> Self {
        self.fallback_edid = Some(edid);
        self
    }

    pub fn with_recovery(mut self, recovery: bool) -> Self {
        self.recovery = recovery;
        self
    }

    pub fn with_hard_fallback(mut self, hard_fallback: bool) -> Self {
        self.hard_fallback = hard_fallback;
        self
    }

    pub fn cfg_source_raw(&self) -> u8 {
        if self.recovery {
            3
        } else if self.nvs_active_source {
            4
        } else if self.hard_fallback {
            2
        } else if self.ram_override || self.live_body != self.default_body {
            1
        } else {
            0
        }
    }

    fn apply_nvs_save(&mut self) {
        if self.nvs_has_saved {
            if self.nvs_active_slot >= 127 {
                self.nvs_active_sector ^= 1;
                self.nvs_active_slot = 0;
            } else {
                self.nvs_active_slot += 1;
            }
        } else {
            self.nvs_has_saved = true;
            self.nvs_active_sector = 0;
            self.nvs_active_slot = 0;
        }
        self.nvs_seq = self.nvs_seq.saturating_add(1);
        self.nvs_saved_body = Some(self.live_body);
        if (self.cap2_flags.unwrap_or(0) & CAP2_AUDIO_MIXER) != 0 {
            self.nvs_mixer_saved = true;
            self.nvs_saved_mixer = Some(self.mixer.clone());
        } else {
            self.nvs_mixer_saved = false;
            self.nvs_saved_mixer = None;
        }
        if (self.cap2_flags.unwrap_or(0) & CAP2_TX_CTRL) != 0
            && (self.nvs_tx_saved || self.tx_ctrl.has_non_default_prefs())
        {
            self.nvs_tx_saved = true;
        }
        self.nvs_active_source = true;
        self.ram_override = false;
        self.nvs_last_err = 0;
        self.nvs_state = 0;
    }

    fn apply_nvs_reset(&mut self) {
        self.nvs_has_saved = false;
        self.nvs_active_sector = 0;
        self.nvs_active_slot = 0xFF;
        self.nvs_seq = 0;
        self.nvs_mixer_saved = false;
        self.nvs_tx_saved = false;
        self.nvs_saved_body = None;
        self.nvs_saved_mixer = None;
        let tx_act = self.tx_ctrl.tx_active;
        let tx_hpd = self.tx_ctrl.tx_hpd;
        let tx_dvi = self.tx_ctrl.tx_is_dvi;
        let freeze = self.tx_ctrl.freeze_frame;
        self.tx_ctrl = MockTxCtrl {
            tx_active: tx_act,
            tx_hpd,
            tx_is_dvi: tx_dvi,
            freeze_frame: freeze,
            ..MockTxCtrl::default()
        };
        self.live_body = self.default_body;
        self.edid_runtime_override = false;
        self.testgen_mode = 0;
        self.testgen_flags = 0;
        self.testgen_active = 0;
        let plugged = self.mixer.mic_plugged;
        let inited = self.mixer.codec_inited;
        let out_act = self.mixer.uac_out_active;
        self.mixer = MixerState::default();
        self.mixer.mic_plugged = plugged;
        self.mixer.codec_inited = inited;
        self.mixer.uac_out_active = out_act;
        self.nvs_active_source = false;
        self.ram_override = false;
        self.nvs_last_err = 0;
        self.nvs_state = 0;
    }

    fn nvs_flags_byte(&self) -> u8 {
        let mut flags = 0u8;
        if self.nvs_has_saved {
            flags |= NVS_FLAG_HAS_SAVED;
        }
        if self.nvs_flash_ok {
            flags |= NVS_FLAG_FLASH_OK;
        }
        if self.nvs_active_sector != 0 {
            flags |= NVS_FLAG_ACTIVE_SEC;
        }
        if self.nvs_mixer_saved {
            flags |= NVS_FLAG_MIXER_SAVED;
        }
        if self.nvs_tx_saved {
            flags |= NVS_FLAG_TX_SAVED;
        }
        flags
    }
}

#[derive(Debug, Clone)]
pub struct MockTransport {
    family: ChipFamily,
    framing: Framing,
    has_bulk_report3: bool,
    report3_payload_len: Option<usize>,
    info: DeviceInfo,
    normal_vid: u16,
    normal_pid: u16,
    hid_only_vid: u16,
    hid_only_pid: u16,
    hid_only: bool,
    unshifted_report1: bool,
    unshifted_report1_in_hid_only: bool,
    xdata: Vec<u8>,
    idata: [u8; 256],
    sfrs: [u8; 256],
    flash: Vec<u8>,
    flash_size_override: Option<u32>,
    enforce_pin_mux: bool,
    enforce_spim_cfg: bool,
    enforce_p3_cs: bool,
    fail_bulk_report3: bool,
    fail_bulk_write: bool,
    corrupt_bulk_report3: bool,
    disable_0x34_write: bool,
    corrupt_write_offset: Option<usize>,
    readonly_stub: bool,
    ignore_0xfc: bool,
    fc_disconnect_error: bool,
    stall_unknown_opcode: bool,
    open_cfg: Option<MockOpenCfg>,
    burst_buf: [u8; 4096],
    hid_spi_adr: u32,
    hid_spi_todo: u16,
    last_f8_byte: u8,
    reenum_count: usize,
    erased_sectors: Vec<u32>,
    raw_device_writes: Vec<(u8, u16, [u8; FEATURE_REPORT_LEN])>,
    tx_log: Vec<[u8; FEATURE_REPORT_LEN]>,
}

impl MockTransport {
    pub fn new(vid: u16, pid: u16, family: ChipFamily, framing: Framing) -> Self {
        let known = lookup_known_device(vid, pid);
        let mut xdata = vec![0u8; 65536];
        match family {
            ChipFamily::V2 => {
                xdata[0xFF00..0xFF03].copy_from_slice(&[0xA7, 0x13, 0x0A]);
            }
            ChipFamily::V3 => {
                xdata[0xFF00..0xFF03].copy_from_slice(&[0xC7, 0x13, 0x0A]);
            }
            ChipFamily::V1 => {
                xdata[0xF800..0xF803].copy_from_slice(&[0xA7, 0x10, 0x9A]);
            }
        }
        let has_bulk = framing == Framing::NumberedReport1;
        let hid_only = is_hid_only_pid(vid, pid);
        let iface = known.map_or(if hid_only { 0 } else { 4 }, |k| k.default_interface);
        let (hid_only_vid, hid_only_pid) = if hid_only {
            (vid, pid)
        } else {
            (0x345F, 0x0001)
        };
        let info = DeviceInfo {
            vid,
            pid,
            model_guess: known.and_then(|k| k.model),
            family_guess: known.and_then(|k| k.family_hint),
            is_s_series_pid: is_s_series_pid(vid, pid),
            is_hid_only: hid_only,
            transport_kind: TransportKind::Mock,
            manufacturer: Some("MACROSILICON".into()),
            product: Some(known.map_or("Mock MS213x", |k| k.name).into()),
            serial: Some("MOCK0001".into()),
            interface_number: iface,
            usage_page: 0xFF00,
            usage: 1,
            path: format!("mock://{vid:04x}:{pid:04x}"),
            busnum: Some(1),
            devnum: Some(2),
            usb_port: Some("1-1".into()),
            hid_phys: Some(format!("usb-0000:00:14.0-1/input{iface}")),
            descriptor_len: Some(if has_bulk { 54 } else { 23 }),
            framing: Some(framing),
            has_bulk_report3: Some(has_bulk),
            descriptor_error: None,
        };

        Self {
            family,
            framing,
            has_bulk_report3: has_bulk,
            report3_payload_len: has_bulk.then_some(BULK_CHUNK_MAX),
            info,
            normal_vid: vid,
            normal_pid: pid,
            hid_only_vid,
            hid_only_pid,
            hid_only,
            unshifted_report1: false,
            unshifted_report1_in_hid_only: false,
            xdata,
            idata: [0u8; 256],
            sfrs: [0u8; 256],
            flash: Vec::new(),
            flash_size_override: None,
            enforce_pin_mux: false,
            enforce_spim_cfg: false,
            enforce_p3_cs: false,
            fail_bulk_report3: false,
            fail_bulk_write: false,
            corrupt_bulk_report3: false,
            disable_0x34_write: false,
            corrupt_write_offset: None,
            readonly_stub: false,
            ignore_0xfc: false,
            fc_disconnect_error: false,
            stall_unknown_opcode: false,
            open_cfg: None,
            burst_buf: [0u8; 4096],
            hid_spi_adr: 0,
            hid_spi_todo: 0,
            last_f8_byte: 0,
            reenum_count: 0,
            erased_sectors: Vec::new(),
            raw_device_writes: Vec::new(),
            tx_log: Vec::new(),
        }
    }

    /// Create a mock device while validating a raw HID report descriptor through the real guard.
    pub fn open_with_descriptor(
        vid: u16,
        pid: u16,
        family: ChipFamily,
        descriptor: &[u8],
    ) -> Result<Self, TransportError> {
        let dinfo = classify_report_descriptor(descriptor, vid, pid)?;
        let mut mock = Self::new(vid, pid, family, dinfo.framing);
        mock.has_bulk_report3 = dinfo.has_bulk_report3;
        mock.report3_payload_len = dinfo.report3_payload_len;
        mock.info.descriptor_len = Some(dinfo.len);
        mock.info.has_bulk_report3 = Some(dinfo.has_bulk_report3);
        Ok(mock)
    }

    pub fn for_model(model: ChipModel) -> Self {
        let (vid, pid, framing) = match model {
            ChipModel::Ms2109 => (0x534D, 0x2109, Framing::UnnumberedReport0),
            ChipModel::Ms2130 => (0x345F, 0x2130, Framing::UnnumberedReport0),
            ChipModel::Ms2131 => (0x345F, 0x2131, Framing::UnnumberedReport0),
            ChipModel::Ms2130s => (0x345F, 0x2132, Framing::NumberedReport1),
            ChipModel::Ms2131s | ChipModel::Ms2131sZ6 => (0x345F, 0x2133, Framing::NumberedReport1),
            ChipModel::Ms213xRomV2 => (0x534D, 0x2130, Framing::NumberedReport1),
            ChipModel::Ms213xRomV3 => (0x345F, 0x0001, Framing::NumberedReport1),
            ChipModel::UnknownV2 => (0x345F, 0x2130, Framing::UnnumberedReport0),
            ChipModel::UnknownV3 => (0x345F, 0x2132, Framing::NumberedReport1),
        };
        Self::new(vid, pid, model.family(), framing)
    }

    pub fn with_topology(
        mut self,
        busnum: u8,
        devnum: u8,
        usb_port: impl Into<String>,
        hid_phys_prefix: impl Into<String>,
    ) -> Self {
        let prefix = hid_phys_prefix.into();
        let iface = self.info.interface_number;
        self.info.busnum = Some(busnum);
        self.info.devnum = Some(devnum);
        self.info.usb_port = Some(usb_port.into());
        self.info.hid_phys = if prefix.is_empty() {
            None
        } else {
            Some(format!("{prefix}/input{iface}"))
        };
        self.info.path = if self.hid_only {
            format!("/dev/bus/usb/{busnum:03}/{devnum:03}")
        } else {
            format!("/dev/mock_hidraw{devnum}")
        };
        self
    }

    pub fn with_serial(mut self, serial: Option<String>) -> Self {
        self.info.serial = serial;
        self
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.info.path = path.into();
        self
    }

    pub fn with_transport_kind(mut self, kind: TransportKind) -> Self {
        self.info.transport_kind = kind;
        self
    }

    pub fn with_hid_only_ids(mut self, vid: u16, pid: u16) -> Self {
        self.hid_only_vid = vid;
        self.hid_only_pid = pid;
        self
    }

    pub fn with_xdata_slice(mut self, base_addr: u16, bytes: &[u8]) -> Self {
        let start = usize::from(base_addr);
        let copy_len = bytes.len().min(self.xdata.len().saturating_sub(start));
        self.xdata[start..start + copy_len].copy_from_slice(&bytes[..copy_len]);
        self
    }

    pub fn with_idata(mut self, bytes: &[u8]) -> Self {
        let n = bytes.len().min(256);
        self.idata[..n].copy_from_slice(&bytes[..n]);
        self
    }

    pub fn with_sfr(mut self, sfr: u8, val: u8) -> Self {
        self.sfrs[usize::from(sfr)] = val;
        self
    }

    pub fn with_flash(mut self, bytes: Vec<u8>) -> Self {
        self.flash = bytes;
        self
    }

    pub fn with_flash_size(mut self, size: u32) -> Self {
        self.flash_size_override = Some(size);
        self
    }

    /// When enabled, flash queries return size 0 and `0xFF` bytes unless `XDATA[0xF01F]` bit 4 is set.
    pub fn with_enforce_pin_mux(mut self, enforce: bool) -> Self {
        self.enforce_pin_mux = enforce;
        self
    }

    /// When enabled, SPI opcodes (`0xF4`/`0xF5`/`0xF7`/`0xE7`/`0xFB`/`0x34`/`0xF6`) fail loudly
    /// unless `SFR[0xC7] & 0xD0 == 0xD0`, modeling the live `MS2130S` `while (!SPIM_DONE)` hang.
    pub fn with_enforce_spim_cfg(mut self, enforce: bool) -> Self {
        self.enforce_spim_cfg = enforce;
        self
    }

    /// When enabled, SPI flash operations require `SFR[P3]` bit 2 (`CS#` output latch) cleared.
    pub fn with_enforce_p3_cs(mut self, enforce: bool) -> Self {
        self.enforce_p3_cs = enforce;
        self
    }

    /// Simulate stock non-S `345f:0001` unshifted Report 1 replies (`cmd_buf[0]` clobbered with `0x01`).
    pub fn with_unshifted_report1_in_hid_only(mut self, enabled: bool) -> Self {
        self.unshifted_report1_in_hid_only = enabled;
        self
    }

    /// Force Report 3 bulk flash reads to fail so fallback to `0xF7`/`0xF5`/`0xE7+Report1` can be verified.
    pub fn with_fail_bulk_report3(mut self, fail: bool) -> Self {
        self.fail_bulk_report3 = fail;
        self
    }

    /// Force Report 3 bulk flash writes to fail so fallback to `0x34`/`0xF6` can be verified.
    pub fn with_fail_bulk_write(mut self, fail: bool) -> Self {
        self.fail_bulk_write = fail;
        self
    }

    /// Return corrupted data on Report 3 reads so `0xE7` vs `0xF5` cross-check fallback can be verified.
    pub fn with_corrupt_bulk_report3(mut self, corrupt: bool) -> Self {
        self.corrupt_bulk_report3 = corrupt;
        self
    }

    /// Make `0x34` 4-byte flash writes silently no-op so `0xF6` 1-byte fallback can be verified.
    pub fn with_disable_0x34_write(mut self, disable: bool) -> Self {
        self.disable_0x34_write = disable;
        self
    }

    /// Flip bit 0 when programming `offset` so post-flash readback verification failure can be tested.
    pub fn with_corrupt_write_offset(mut self, offset: Option<usize>) -> Self {
        self.corrupt_write_offset = offset;
        self
    }

    /// Simulate read-only open firmware that ignores write/erase/0xFC/0xB6/0xC6 and STALLs Report 3.
    pub fn with_readonly_stub(mut self, enabled: bool) -> Self {
        self.readonly_stub = enabled;
        self
    }

    /// Ignore `0xFC` HID-only switch so re-enumeration timeout handling can be verified.
    pub fn with_ignore_0xfc(mut self, ignore: bool) -> Self {
        self.ignore_0xfc = ignore;
        self
    }

    /// Return a HID transport error (e.g. `EPROTO`) when `0xFC` triggers immediate USB disconnect.
    pub fn with_0xfc_disconnect_error(mut self, enabled: bool) -> Self {
        self.fc_disconnect_error = enabled;
        self
    }

    /// Simulate stock firmware that STALLs unknown HID opcodes (such as `0xA0`) instead of echoing.
    pub fn with_stall_unknown_opcode(mut self, stall: bool) -> Self {
        self.stall_unknown_opcode = stall;
        self
    }

    pub fn with_open_cfg(mut self, open_cfg: MockOpenCfg) -> Self {
        self.open_cfg = Some(open_cfg);
        self
    }

    pub fn open_cfg(&self) -> Option<&MockOpenCfg> {
        self.open_cfg.as_ref()
    }

    pub fn flash(&self) -> &[u8] {
        &self.flash
    }

    pub fn xdata(&self) -> &[u8] {
        &self.xdata
    }

    pub fn xdata_mut(&mut self) -> &mut [u8] {
        &mut self.xdata
    }

    pub fn sfr(&self, sfr: u8) -> u8 {
        self.sfrs[usize::from(sfr)]
    }

    pub fn erased_sectors(&self) -> &[u32] {
        &self.erased_sectors
    }

    pub fn raw_device_writes(&self) -> &[(u8, u16, [u8; FEATURE_REPORT_LEN])] {
        &self.raw_device_writes
    }

    pub fn reenum_count(&self) -> usize {
        self.reenum_count
    }

    pub fn is_hid_only(&self) -> bool {
        self.hid_only
    }

    pub fn tx_log(&self) -> &[[u8; FEATURE_REPORT_LEN]] {
        &self.tx_log
    }

    fn spi_hw_ready(&self) -> bool {
        let mux_ok =
            !self.enforce_pin_mux || (self.xdata[usize::from(REG_PIN_MUX)] & PIN_MUX_SPI_BIT) != 0;
        let cs_ok = !self.enforce_p3_cs || (self.sfrs[usize::from(SFR_P3)] & 0x04) == 0;
        mux_ok && cs_ok
    }

    fn check_spim_cfg_enabled(&self) -> Result<(), TransportError> {
        if self.enforce_spim_cfg
            && (self.sfrs[usize::from(SFR_SPIM_CFG)] & SPIM_CFG_ENABLE_MASK) != SPIM_CFG_ENABLE_MASK
        {
            return Err(TransportError::Hid(
                "mock trap: SPI opcode sent while SPIM_CFG (SFR 0xC7) is disabled".into(),
            ));
        }
        Ok(())
    }

    fn read_flash_byte(&self, addr: u32) -> u8 {
        if !self.spi_hw_ready() {
            return 0xFF;
        }
        self.flash.get(addr as usize).copied().unwrap_or(0xFF)
    }

    fn reported_flash_size(&self) -> u32 {
        if !self.spi_hw_ready() {
            return 0;
        }
        if let Some(sz) = self.flash_size_override {
            return sz;
        }
        if self.flash.is_empty() {
            return 0;
        }
        self.flash.len() as u32
    }

    fn program_nor(&mut self, addr: u32, payload: &[u8]) {
        if !self.spi_hw_ready() {
            return;
        }
        for (i, &b) in payload.iter().enumerate() {
            let pos = addr as usize + i;
            if pos >= self.flash.len() {
                break;
            }
            let mut val = b;
            if self.corrupt_write_offset == Some(pos) {
                val ^= 0x01;
            }
            // Real SPI NOR flash can only program 1-bits to 0-bits without erasing.
            self.flash[pos] &= val;
        }
    }

    fn reenumerate(&mut self) {
        self.reenum_count += 1;
        let next_devnum = self.info.devnum.unwrap_or(1).wrapping_add(1);
        let bus = self.info.busnum.unwrap_or(1);

        let (vid, pid) = if self.hid_only {
            (self.hid_only_vid, self.hid_only_pid)
        } else {
            (self.normal_vid, self.normal_pid)
        };
        let iface = if self.hid_only { 0 } else { 4 };
        let framing = if self.hid_only {
            if matches!((vid, pid), (0x534D, 0x2130) | (0x534D, 0x2131)) {
                Framing::UnnumberedReport0
            } else {
                Framing::NumberedReport1
            }
        } else if self.family == ChipFamily::V3 {
            Framing::NumberedReport1
        } else {
            Framing::UnnumberedReport0
        };
        let has_bulk = framing == Framing::NumberedReport1;
        let known = lookup_known_device(vid, pid);

        self.framing = framing;
        self.has_bulk_report3 = has_bulk;
        self.report3_payload_len = if has_bulk {
            self.report3_payload_len.or(Some(BULK_CHUNK_MAX))
        } else {
            None
        };
        self.unshifted_report1 = false;
        self.hid_spi_todo = 0;

        self.info.vid = vid;
        self.info.pid = pid;
        self.info.model_guess = known.and_then(|k| k.model);
        self.info.family_guess = known.and_then(|k| k.family_hint);
        self.info.is_s_series_pid = is_s_series_pid(vid, pid);
        self.info.is_hid_only = is_hid_only_pid(vid, pid);
        self.info.interface_number = iface;
        self.info.devnum = Some(next_devnum);
        self.info.path = if self.hid_only {
            format!("/dev/bus/usb/{bus:03}/{next_devnum:03}")
        } else {
            format!("/dev/mock_hidraw{next_devnum}")
        };
        if let Some(ref phys) = self.info.hid_phys {
            let prefix = phys_port_prefix(phys).to_string();
            if !prefix.is_empty() {
                self.info.hid_phys = Some(format!("{prefix}/input{iface}"));
            }
        }
        self.info.descriptor_len = Some(if has_bulk { 54 } else { 23 });
        self.info.framing = Some(framing);
        self.info.has_bulk_report3 = Some(has_bulk);
    }

    fn wire_is_unshifted(&self) -> bool {
        self.hid_only
            && self.unshifted_report1_in_hid_only
            && self.framing == Framing::NumberedReport1
    }

    fn apply_write_data(&mut self, report: &[u8; FEATURE_REPORT_LEN]) {
        if self.readonly_stub {
            return;
        }
        if report[2] == 0xDD && report[3] == 0xFF && report[4] == 0x5A {
            self.reenumerate();
            return;
        }
        let addr = u16::from_be_bytes([report[2], report[3]]);
        self.xdata[usize::from(addr)] = report[4];
    }
}

impl Transport for MockTransport {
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
        self.tx_log.push(*report);

        let op = report[1];
        let mut p = [
            report[1], report[2], report[3], report[4], report[5], report[6], report[7], report[8],
        ];

        // Model the real firmware trap: if a previous 0xE7 armed hid_spi_todo > 0 and caller
        // did NOT disarm with 0xFD/0xF4 before issuing a Report 1 GET_REPORT, fail loudly!
        if op != OP_ERASE_PENDING_GET && op != OP_FLASH_SIZE && self.hid_spi_todo > 0 {
            return Err(TransportError::Hid(
                "mock trap: Report 1 GET_REPORT invoked while hid_spi_todo > 0".into(),
            ));
        }

        match op {
            OP_READ_DATA => {
                let ah = p[1];
                let al = p[2];
                if ah == 0x00 {
                    for i in 0..4u8 {
                        p[3 + usize::from(i)] = self.idata[usize::from(al.wrapping_add(i))];
                    }
                } else {
                    let addr = u16::from_be_bytes([ah, al]);
                    let is_v2_f8_lag =
                        self.family == ChipFamily::V2 && (0xF800..=0xF83F).contains(&addr);
                    let is_double_read = (0xF300..=0xF4FF).contains(&addr)
                        || is_v2_f8_lag
                        || (self.family == ChipFamily::V3 && (0xFE00..=0xFE6F).contains(&addr));
                    let is_unaligned_e = (0xE000..=0xEFFF).contains(&addr) && (addr & 3) != 0;

                    if is_v2_f8_lag {
                        // Stock V2 executes only one MOVX per 0xB5 in 0xF800..=0xF83F,
                        // returning the previous byte and latching the requested one.
                        let current = self.xdata[usize::from(addr)];
                        p[3] = self.last_f8_byte;
                        self.last_f8_byte = current;
                        p[4] = DOUBLE_READ_POISON;
                        p[5] = DOUBLE_READ_POISON;
                        p[6] = DOUBLE_READ_POISON;
                    } else if is_double_read || is_unaligned_e {
                        p[3] = self.xdata[usize::from(addr)];
                        p[4] = DOUBLE_READ_POISON;
                        p[5] = DOUBLE_READ_POISON;
                        p[6] = DOUBLE_READ_POISON;
                    } else {
                        for i in 0..4usize {
                            let idx = usize::from(addr.wrapping_add(i as u16));
                            p[3 + i] = self.xdata[idx];
                        }
                    }
                }
            }
            OP_READ_SFR => {
                let sfr = p[1];
                if is_sfr_readable(self.family, sfr) {
                    p[2] = self.sfrs[usize::from(sfr)];
                }
                // Unknown SFR leaves p[2] unchanged, matching real firmware.
            }
            OP_FLASH_SIZE => {
                self.check_spim_cfg_enabled()?;
                self.hid_spi_todo = 0;
                let sz = self.reported_flash_size().to_be_bytes();
                match self.family {
                    ChipFamily::V2 => {
                        p[0] = OP_FLASH_SIZE;
                        p[1] = OP_FLASH_SIZE;
                        p[2..6].copy_from_slice(&sz);
                    }
                    ChipFamily::V3 => {
                        p[0] = OP_FLASH_SIZE;
                        p[1..5].copy_from_slice(&sz);
                    }
                    ChipFamily::V1 => {
                        p.fill(0);
                    }
                }
            }
            OP_READ_FLASH_8 => {
                self.check_spim_cfg_enabled()?;
                let addr = (u32::from(p[1]) << 16) | (u32::from(p[2]) << 8) | u32::from(p[3]);
                for (i, slot) in p.iter_mut().enumerate() {
                    *slot = self.read_flash_byte(addr + i as u32);
                }
            }
            OP_READ_FLASH_BURST => {
                let sub = p[1];
                let n = usize::from(u16::from_be_bytes([p[5], p[6]]));
                if sub != 0 {
                    self.check_spim_cfg_enabled()?;
                    let count = n.min(usize::from(FLASH_BURST_MAX));
                    let addr = (u32::from(p[2]) << 16) | (u32::from(p[3]) << 8) | u32::from(p[4]);
                    for i in 0..count {
                        self.burst_buf[i] = self.read_flash_byte(addr + i as u32);
                    }
                } else {
                    for (i, slot) in p.iter_mut().enumerate() {
                        *slot = self.burst_buf.get(n + i).copied().unwrap_or(0xFF);
                    }
                }
            }
            OP_ERASE_PENDING_GET => {
                self.hid_spi_todo = 0;
                p[1] = OP_ERASE_PENDING_GET;
                p[2] = 0;
            }
            OP_OPEN_CFG => {
                let Some(ref mut cfg) = self.open_cfg else {
                    if self.stall_unknown_opcode {
                        return Err(TransportError::Hid(
                            "mock STALL on unknown opcode 0xA0 (stock firmware)".into(),
                        ));
                    }
                    // Stock firmware echoes cmd_buf unchanged (still subject to unshifted Report 1 wire format).
                    let wire = if self.wire_is_unshifted() {
                        [0x01, p[1], p[2], p[3], p[4], p[5], p[6], p[7], 0xAA]
                    } else {
                        [
                            self.framing.report_id(),
                            p[0],
                            p[1],
                            p[2],
                            p[3],
                            p[4],
                            p[5],
                            p[6],
                            p[7],
                        ]
                    };
                    return normalize_feature_reply(
                        self.framing,
                        op,
                        self.unshifted_report1,
                        &wire,
                    );
                };

                let sub = p[1];
                match sub {
                    OPEN_CFG_SUB_GET_INFO => {
                        p = [
                            OP_OPEN_CFG,
                            OPEN_CFG_SUB_GET_INFO | OPEN_CFG_ACK_MASK,
                            cfg.schema_ver,
                            cfg.target_id,
                            cfg.cap_flags,
                            cfg.cfg_source_raw(),
                            cfg.fw_major,
                            cfg.fw_minor,
                        ];
                    }
                    OPEN_CFG_SUB_GET_LIVE | OPEN_CFG_SUB_GET_DEFAULT => {
                        let ofs = p[2];
                        let src = if sub == OPEN_CFG_SUB_GET_LIVE {
                            &cfg.live_body
                        } else {
                            &cfg.default_body
                        };
                        p = [OP_OPEN_CFG, sub | OPEN_CFG_ACK_MASK, ofs, 0, 0, 0, 0, 0];
                        if usize::from(ofs) >= MSCF_BODY_LEN {
                            p[7] = 2; // range
                        } else {
                            let start = usize::from(ofs);
                            for i in 0..4usize {
                                p[3 + i] = src.get(start + i).copied().unwrap_or(0);
                            }
                        }
                    }
                    OPEN_CFG_SUB_SET_KEY => {
                        let key_id = p[2];
                        let val = p[3];
                        p = [
                            OP_OPEN_CFG,
                            OPEN_CFG_SUB_SET_KEY | OPEN_CFG_ACK_MASK,
                            key_id,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ];
                        if cfg.recovery {
                            p[7] = 4; // recovery
                        } else if (key_id == 5 && val == 1 && (cfg.cap_flags & CAP_SPDIF_OUT) == 0)
                            || (key_id == 6 && val != 0 && (cfg.cap_flags & CAP_HDMI_TX) == 0)
                            || (key_id == 19 && val != 0 && (cfg.cap_flags & CAP_ASPECT_MODE) == 0)
                        {
                            p[7] = 3; // unsupported
                        } else {
                            match validate_cfg_key_value(key_id, val) {
                                Ok(_) => {
                                    cfg.live_body[usize::from(key_id)] = val;
                                    cfg.ram_override = true;
                                    cfg.nvs_active_source = false;
                                    p[3] = val;
                                    p[7] = 0;
                                }
                                Err(ProtoError::InvalidOpenCfgKey(_)) => {
                                    p[7] = 1; // bad_key
                                }
                                Err(_) => {
                                    p[7] = 2; // range
                                }
                            }
                        }
                    }
                    OPEN_CFG_SUB_RESET_RAM => {
                        p = [
                            OP_OPEN_CFG,
                            OPEN_CFG_SUB_RESET_RAM | OPEN_CFG_ACK_MASK,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ];
                        if cfg.recovery {
                            p[7] = 4; // recovery
                        } else {
                            cfg.live_body = cfg.default_body;
                            cfg.ram_override = false;
                            cfg.nvs_active_source = false;
                            cfg.edid_runtime_override = false;
                            cfg.testgen_mode = 0;
                            cfg.testgen_flags = 0;
                            cfg.testgen_active = 0;
                            let tm_base = usize::from(XRAM_TELEMETRY_BASE);
                            if self.xdata[tm_base..tm_base + 2] == TELEMETRY_MAGIC
                                && self.xdata[tm_base + 2] == TELEMETRY_VER
                            {
                                self.xdata[tm_base + 0x19] &= 0x7F;
                            }
                        }
                    }
                    CFG_SUB_EDID_CMD => {
                        let action = p[2];
                        let hold_ticks = p[3];
                        p = [
                            OP_OPEN_CFG,
                            CFG_SUB_EDID_CMD | OPEN_CFG_ACK_MASK,
                            action,
                            hold_ticks,
                            0,
                            0,
                            0,
                            0,
                        ];
                        if cfg.recovery {
                            p[7] = 4; // recovery
                        } else if action > 2 {
                            p[7] = 2; // range
                        } else {
                            let eff_hold = if hold_ticks == 0 {
                                15
                            } else {
                                hold_ticks.clamp(10, 100)
                            };
                            let stage_base = usize::from(XRAM_EDID_STAGE);
                            let shadow_base = usize::from(XRAM_EDID_SHADOW);
                            let hw_base = usize::from(REG_EDID_RAM);
                            let tm_base = usize::from(XRAM_TELEMETRY_BASE);
                            let tm_valid = self.xdata[tm_base..tm_base + 2] == TELEMETRY_MAGIC
                                && self.xdata[tm_base + 2] == TELEMETRY_VER;

                            match action {
                                0 => {
                                    cfg.edid_runtime_override = false;
                                    if let Some(fb) = cfg.fallback_edid {
                                        self.xdata[shadow_base..shadow_base + XRAM_EDID_STAGE_LEN]
                                            .copy_from_slice(&fb);
                                        self.xdata[hw_base..hw_base + XRAM_EDID_STAGE_LEN]
                                            .copy_from_slice(&fb);
                                    }
                                    if tm_valid {
                                        self.xdata[tm_base + 0x19] &= 0x7F;
                                    }
                                    cfg.last_edid_action = Some((action, eff_hold));
                                    cfg.hpd_pulse_count += 1;
                                }
                                1 => {
                                    let mut staged = [0u8; XRAM_EDID_STAGE_LEN];
                                    staged.copy_from_slice(
                                        &self.xdata[stage_base..stage_base + XRAM_EDID_STAGE_LEN],
                                    );
                                    let blk0_ok = staged[0..8] == EDID_HEADER
                                        && block_checksum_valid(&staged[0..128]);
                                    let blk1_ok = if staged[126] >= 1 {
                                        block_checksum_valid(&staged[128..256])
                                    } else {
                                        staged[128..256].fill(0);
                                        self.xdata[stage_base + 128..stage_base + 256].fill(0);
                                        true
                                    };
                                    if blk0_ok && blk1_ok {
                                        self.xdata[shadow_base..shadow_base + XRAM_EDID_STAGE_LEN]
                                            .copy_from_slice(&staged);
                                        self.xdata[hw_base..hw_base + XRAM_EDID_STAGE_LEN]
                                            .copy_from_slice(&staged);
                                        cfg.edid_runtime_override = true;
                                        if tm_valid {
                                            self.xdata[tm_base + 0x19] |= 0x80;
                                        }
                                        cfg.last_edid_action = Some((action, eff_hold));
                                        cfg.hpd_pulse_count += 1;
                                    }
                                }
                                2 => {
                                    cfg.last_edid_action = Some((action, eff_hold));
                                    cfg.hpd_pulse_count += 1;
                                }
                                _ => {}
                            }
                        }
                    }
                    CFG_SUB_GET_INFO2 => {
                        if let Some(cap2) = cfg.cap2_flags {
                            p = [
                                OP_OPEN_CFG,
                                CFG_SUB_GET_INFO2 | OPEN_CFG_ACK_MASK,
                                cap2,
                                cfg.fw_patch,
                                0,
                                0,
                                0,
                                0,
                            ];
                        } else {
                            p = [
                                OP_OPEN_CFG,
                                CFG_SUB_GET_INFO2 | OPEN_CFG_ACK_MASK,
                                0,
                                0,
                                0,
                                0,
                                0,
                                1,
                            ];
                        }
                    }
                    CFG_SUB_MIXER_GET => {
                        let page = p[2];
                        let cap2 = cfg.cap2_flags.unwrap_or(0);
                        p = [
                            OP_OPEN_CFG,
                            CFG_SUB_MIXER_GET | OPEN_CFG_ACK_MASK,
                            page,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ];
                        if (cap2 & CAP2_AUDIO_MIXER) == 0 {
                            p[7] = 3; // unsupported
                        } else if page == 0 {
                            let mut flags = 0u8;
                            if cfg.mixer.mic_mute {
                                flags |= MIXER_FLAG_MIC_MUTE;
                            }
                            if cfg.mixer.hp_mute {
                                flags |= MIXER_FLAG_HP_MUTE;
                            }
                            if cfg.mixer.mic_plugged {
                                flags |= MIXER_FLAG_MIC_PLUGGED;
                            }
                            if cfg.mixer.codec_inited {
                                flags |= MIXER_FLAG_CODEC_INITED;
                            }
                            if cfg.mixer.uac_out_active {
                                flags |= MIXER_FLAG_UAC_OUT_ACTIVE;
                            }
                            p[3] = cfg.mixer.capture.to_raw();
                            p[4] = cfg.mixer.monitor.to_raw();
                            p[5] = cfg.mixer.balance;
                            p[6] = flags;
                        } else if page == 1 {
                            p[3] = cfg.mixer.mic_gain;
                            p[4] = cfg.mixer.adc_vol;
                            p[5] = cfg.mixer.hp_vol;
                        } else {
                            p[7] = 2; // range
                        }
                    }
                    CFG_SUB_MIXER_SET => {
                        let param_id = p[2];
                        let val = p[3];
                        let cap2 = cfg.cap2_flags.unwrap_or(0);
                        p = [
                            OP_OPEN_CFG,
                            CFG_SUB_MIXER_SET | OPEN_CFG_ACK_MASK,
                            param_id,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ];
                        if (cap2 & CAP2_AUDIO_MIXER) == 0 {
                            p[7] = 3; // unsupported
                        } else if cfg.recovery {
                            p[7] = 4; // recovery
                        } else {
                            match MixerParam::from_id(param_id) {
                                None => p[7] = 1, // bad_key
                                Some(param) => {
                                    if param.validate_value(val).is_err() {
                                        p[7] = 2; // range
                                    } else if param == MixerParam::Monitor
                                        && val >= 2
                                        && (cap2 & CAP2_UAC_OUT) == 0
                                    {
                                        p[7] = 3; // unsupported
                                    } else {
                                        let mut range_err = false;
                                        match param {
                                            MixerParam::Capture => {
                                                match MixerCaptureSource::from_raw(val) {
                                                    Some(src) => cfg.mixer.capture = src,
                                                    None => range_err = true,
                                                }
                                            }
                                            MixerParam::Monitor => {
                                                match MixerMonitorSource::from_raw(val) {
                                                    Some(src) => cfg.mixer.monitor = src,
                                                    None => range_err = true,
                                                }
                                            }
                                            MixerParam::Balance => cfg.mixer.balance = val,
                                            MixerParam::MicGain => cfg.mixer.mic_gain = val,
                                            MixerParam::MicMute => cfg.mixer.mic_mute = val != 0,
                                            MixerParam::AdcVol => cfg.mixer.adc_vol = val,
                                            MixerParam::HpVol => cfg.mixer.hp_vol = val,
                                            MixerParam::HpMute => cfg.mixer.hp_mute = val != 0,
                                            MixerParam::Reset => {
                                                let plugged = cfg.mixer.mic_plugged;
                                                let inited = cfg.mixer.codec_inited;
                                                let out_act = cfg.mixer.uac_out_active;
                                                cfg.mixer = MixerState::default();
                                                cfg.mixer.mic_plugged = plugged;
                                                cfg.mixer.codec_inited = inited;
                                                cfg.mixer.uac_out_active = out_act;
                                            }
                                        }
                                        if range_err {
                                            p[7] = 2; // range
                                        } else {
                                            cfg.mixer = MixerState::from_raw_fields(
                                                cfg.mixer.capture,
                                                cfg.mixer.monitor,
                                                cfg.mixer.balance,
                                                cfg.mixer.mic_gain,
                                                cfg.mixer.mic_mute,
                                                cfg.mixer.adc_vol,
                                                cfg.mixer.hp_vol,
                                                cfg.mixer.hp_mute,
                                                cfg.mixer.mic_plugged,
                                                cfg.mixer.codec_inited,
                                                cfg.mixer.uac_out_active,
                                            );
                                            p[3] = val;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    CFG_SUB_TESTGEN => {
                        let act = p[2];
                        let mode = p[3];
                        let flags = p[4];
                        let mut err = 0u8;
                        if (cfg.cap2_flags.unwrap_or(0) & CAP2_TESTGEN) == 0 {
                            err = 3; // unsupported
                        } else if cfg.recovery {
                            err = 4; // recovery
                        } else if act == 1 {
                            if TestgenMode::from_raw(mode).is_none()
                                || (flags & !TESTGEN_FLAG_FORCE) != 0
                            {
                                err = 2; // range
                            } else {
                                cfg.testgen_mode = mode;
                                cfg.testgen_flags = if mode == 0 { 0 } else { flags };
                                cfg.testgen_active = u8::from(mode != 0);
                            }
                        } else if act != 0 {
                            err = 2; // range
                        }
                        p = [
                            OP_OPEN_CFG,
                            CFG_SUB_TESTGEN | OPEN_CFG_ACK_MASK,
                            cfg.testgen_mode,
                            cfg.testgen_flags,
                            cfg.testgen_active,
                            cfg.cur_format,
                            0,
                            err,
                        ];
                    }
                    CFG_SUB_OSD_CMD => {
                        let act = p[2];
                        let mut err = 0u8;
                        if (cfg.cap2_flags.unwrap_or(0) & CAP2_LIVE_OSD) == 0 {
                            err = 3; // unsupported
                        } else if cfg.recovery {
                            err = 4; // recovery
                        } else {
                            match OsdLiveAction::from_raw(act) {
                                Some(OsdLiveAction::Status) => {}
                                Some(OsdLiveAction::Begin) => {
                                    let req_len = u16::from_be_bytes([p[3], p[4]]);
                                    if req_len == 0 || usize::from(req_len) > OSD_LOGO_RAW_LEN {
                                        err = 2; // range
                                    } else {
                                        cfg.osd_rx_armed = true;
                                        cfg.osd_rx_rem = req_len;
                                        cfg.osd_rx_staging.clear();
                                        cfg.osd_sdram_ready = true;
                                    }
                                }
                                Some(OsdLiveAction::Commit) => {
                                    let flags = p[3];
                                    if !cfg.osd_rx_armed
                                        || cfg.osd_rx_rem != 0
                                        || (flags & !TESTGEN_FLAG_FORCE) != 0
                                    {
                                        err = 2; // range
                                    } else {
                                        cfg.osd_rx_armed = false;
                                        cfg.osd_live_valid = true;
                                        cfg.osd_live_force = (flags & TESTGEN_FLAG_FORCE) != 0;
                                        cfg.osd_live_buf = cfg.osd_rx_staging.clone();
                                    }
                                }
                                Some(OsdLiveAction::Clear) => {
                                    cfg.osd_rx_armed = false;
                                    cfg.osd_rx_rem = 0;
                                    cfg.osd_rx_staging.clear();
                                    cfg.osd_live_valid = false;
                                    cfg.osd_live_force = false;
                                    cfg.osd_live_buf.clear();
                                }
                                None => {
                                    err = 2; // range
                                }
                            }
                        }
                        let mut state = 0u8;
                        if cfg.osd_live_valid {
                            state |= 0x01;
                        }
                        if cfg.osd_rx_armed {
                            state |= 0x02;
                        }
                        if cfg.osd_live_force {
                            state |= 0x04;
                        }
                        if cfg.osd_stream_busy {
                            state |= 0x08;
                        }
                        if cfg.osd_sdram_ready {
                            state |= 0x10;
                        }
                        let rem = cfg.osd_rx_rem.to_be_bytes();
                        p = [
                            OP_OPEN_CFG,
                            CFG_SUB_OSD_CMD | OPEN_CFG_ACK_MASK,
                            state,
                            rem[0],
                            rem[1],
                            0,
                            0,
                            err,
                        ];
                    }
                    CFG_SUB_NVS_CMD => {
                        let act = p[2];
                        p = [
                            OP_OPEN_CFG,
                            CFG_SUB_NVS_CMD | OPEN_CFG_ACK_MASK,
                            cfg.nvs_state,
                            cfg.nvs_last_err,
                            cfg.nvs_flags_byte(),
                            cfg.nvs_active_slot,
                            (cfg.nvs_seq & 0xFF) as u8,
                            0,
                        ];
                        if (cfg.cap_flags & CAP_FLASH_SAVE) == 0 {
                            p[7] = 3; // unsupported
                        } else {
                            match NvsAction::from_raw(act) {
                                Some(NvsAction::Status) => {
                                    if cfg.nvs_pending_op != 0 && cfg.nvs_busy_polls_left > 0 {
                                        cfg.nvs_busy_polls_left -= 1;
                                        if cfg.nvs_busy_polls_left == 0 {
                                            let op_kind = cfg.nvs_pending_op;
                                            cfg.nvs_pending_op = 0;
                                            if let Some(forced) = cfg.nvs_forced_last_err.take() {
                                                cfg.nvs_last_err = forced;
                                                cfg.nvs_state = 0;
                                            } else if op_kind == 1 {
                                                cfg.apply_nvs_save();
                                            } else if op_kind == 2 {
                                                cfg.apply_nvs_reset();
                                                let tm_base = usize::from(XRAM_TELEMETRY_BASE);
                                                if self.xdata[tm_base..tm_base + 2]
                                                    == TELEMETRY_MAGIC
                                                    && self.xdata[tm_base + 2] == TELEMETRY_VER
                                                {
                                                    self.xdata[tm_base + 0x19] &= 0x7F;
                                                }
                                            }
                                        } else {
                                            cfg.nvs_state = 2; // busy
                                        }
                                    }
                                    p[2] = cfg.nvs_state;
                                    p[3] = cfg.nvs_last_err;
                                    p[4] = cfg.nvs_flags_byte();
                                    p[5] = cfg.nvs_active_slot;
                                    p[6] = (cfg.nvs_seq & 0xFF) as u8;
                                    p[7] = 0;
                                }
                                Some(NvsAction::Save) => {
                                    if cfg.recovery {
                                        p[7] = 4; // recovery
                                    } else if !cfg.nvs_flash_ok {
                                        p[3] = 2; // flash_size
                                        p[7] = 3; // unsupported
                                    } else if cfg.nvs_pending_op != 0 || cfg.nvs_state != 0 {
                                        p[2] = cfg.nvs_state;
                                        p[7] = 2; // range
                                    } else if cfg.nvs_busy_polls_left > 0 {
                                        cfg.nvs_pending_op = 1;
                                        cfg.nvs_state = 1; // pending
                                        cfg.nvs_last_err = 0;
                                        p[2] = 1;
                                        p[3] = 0;
                                        p[7] = 0;
                                    } else if let Some(forced) = cfg.nvs_forced_last_err.take() {
                                        cfg.nvs_last_err = forced;
                                        cfg.nvs_state = 0;
                                        p[2] = 1;
                                        p[3] = 0;
                                        p[7] = 0;
                                    } else {
                                        cfg.apply_nvs_save();
                                        p[2] = 1;
                                        p[3] = 0;
                                        p[4] = cfg.nvs_flags_byte();
                                        p[5] = cfg.nvs_active_slot;
                                        p[6] = (cfg.nvs_seq & 0xFF) as u8;
                                        p[7] = 0;
                                    }
                                }
                                Some(NvsAction::Reset) => {
                                    if cfg.recovery {
                                        p[7] = 4; // recovery
                                    } else if !cfg.nvs_flash_ok {
                                        p[3] = 2; // flash_size
                                        p[7] = 3; // unsupported
                                    } else if cfg.nvs_pending_op != 0 || cfg.nvs_state != 0 {
                                        p[2] = cfg.nvs_state;
                                        p[7] = 2; // range
                                    } else if cfg.nvs_busy_polls_left > 0 {
                                        cfg.nvs_pending_op = 2;
                                        cfg.nvs_state = 1; // pending
                                        cfg.nvs_last_err = 0;
                                        p[2] = 1;
                                        p[3] = 0;
                                        p[7] = 0;
                                    } else if let Some(forced) = cfg.nvs_forced_last_err.take() {
                                        cfg.nvs_last_err = forced;
                                        cfg.nvs_state = 0;
                                        p[2] = 1;
                                        p[3] = 0;
                                        p[7] = 0;
                                    } else {
                                        cfg.apply_nvs_reset();
                                        let tm_base = usize::from(XRAM_TELEMETRY_BASE);
                                        if self.xdata[tm_base..tm_base + 2] == TELEMETRY_MAGIC
                                            && self.xdata[tm_base + 2] == TELEMETRY_VER
                                        {
                                            self.xdata[tm_base + 0x19] &= 0x7F;
                                        }
                                        p[2] = 1;
                                        p[3] = 0;
                                        p[4] = cfg.nvs_flags_byte();
                                        p[5] = cfg.nvs_active_slot;
                                        p[6] = (cfg.nvs_seq & 0xFF) as u8;
                                        p[7] = 0;
                                    }
                                }
                                None => {
                                    p[3] = 5; // bad_arg
                                    p[7] = 1; // bad_key
                                }
                            }
                        }
                    }
                    CFG_SUB_TX_CTRL => {
                        let act = p[2];
                        let arg0 = p[3];
                        let arg1 = p[4];
                        let b5 = p[5];
                        let b6 = p[6];
                        let has_tx = (cfg.cap_flags & CAP_HDMI_TX) != 0;
                        let is_s = (cfg.cap_flags & CAP_S_SERIES) != 0;
                        p = [
                            OP_OPEN_CFG,
                            CFG_SUB_TX_CTRL | OPEN_CFG_ACK_MASK,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ];
                        if (cfg.cap2_flags.unwrap_or(0) & CAP2_TX_CTRL) == 0 {
                            p[7] = 3; // unsupported
                        } else if act == TX_ACT_GET {
                            p[2] = arg0;
                            if arg0 == 0 {
                                p[3] = cfg.tx_ctrl.blank_status_byte(has_tx);
                                p[4] = cfg.tx_ctrl.blank_rgb[0];
                                p[5] = cfg.tx_ctrl.blank_rgb[1];
                                p[6] = cfg.tx_ctrl.blank_rgb[2];
                            } else if arg0 == 1 {
                                let mut mf = cfg.tx_ctrl.mode_flags & 0x3F;
                                if has_tx && cfg.tx_ctrl.tx_is_dvi {
                                    mf |= 0x40;
                                }
                                if cfg.tx_ctrl.freeze_frame {
                                    mf |= 0x80;
                                }
                                p[3] = mf;
                                p[4] = cfg.tx_ctrl.aud_src;
                                p[5] = cfg.tx_ctrl.aud_vol;
                                p[6] =
                                    (cfg.tx_ctrl.aud_flags & 0x03) | (cfg.tx_ctrl.cap_pattern << 3);
                            } else {
                                p[7] = 2; // range
                            }
                        } else if cfg.recovery {
                            p[7] = 4; // recovery
                        } else if act == TX_ACT_SET_PARAM {
                            p[2] = arg0;
                            if arg0 == TxParam::Reset.id() {
                                if arg1 != 0 {
                                    p[7] = 2;
                                } else {
                                    let tx_act = cfg.tx_ctrl.tx_active;
                                    let tx_hpd = cfg.tx_ctrl.tx_hpd;
                                    let tx_dvi = cfg.tx_ctrl.tx_is_dvi;
                                    let freeze = cfg.tx_ctrl.freeze_frame;
                                    cfg.tx_ctrl = MockTxCtrl {
                                        tx_active: tx_act,
                                        tx_hpd,
                                        tx_is_dvi: tx_dvi,
                                        freeze_frame: freeze,
                                        ..MockTxCtrl::default()
                                    };
                                }
                            } else if let Some(param) = TxParam::from_id(arg0) {
                                if arg1 > param.max_val() {
                                    p[7] = 2;
                                } else if (!has_tx
                                    && !matches!(
                                        param,
                                        TxParam::BlankOpts
                                            | TxParam::CapPattern
                                            | TxParam::CapBlankEn
                                    ))
                                    || (!is_s
                                        && param == TxParam::BlankOpts
                                        && (arg1 & TX_BLANK_OPT_P21_BTN) != 0)
                                    || (has_tx && !is_s && param == TxParam::AudSrc)
                                {
                                    p[7] = 3;
                                } else {
                                    match param {
                                        TxParam::TxBlankEn => cfg.tx_ctrl.tx_blank_en = arg1 != 0,
                                        TxParam::BlankOpts => cfg.tx_ctrl.blank_opts = arg1,
                                        TxParam::Avmute => cfg.tx_ctrl.avmute_en = arg1 != 0,
                                        TxParam::OutMode => {
                                            cfg.tx_ctrl.mode_flags =
                                                (cfg.tx_ctrl.mode_flags & !0x03) | (arg1 & 0x03);
                                        }
                                        TxParam::HdrMode => {
                                            cfg.tx_ctrl.mode_flags = (cfg.tx_ctrl.mode_flags
                                                & !0x04)
                                                | ((arg1 & 0x01) << 2);
                                        }
                                        TxParam::VsifMode => {
                                            cfg.tx_ctrl.mode_flags = (cfg.tx_ctrl.mode_flags
                                                & !0x18)
                                                | ((arg1 & 0x03) << 3);
                                        }
                                        TxParam::AudSrc => cfg.tx_ctrl.aud_src = arg1,
                                        TxParam::AudVol => cfg.tx_ctrl.aud_vol = arg1,
                                        TxParam::AudFlags => cfg.tx_ctrl.aud_flags = arg1,
                                        TxParam::AutoAvmute => {
                                            cfg.tx_ctrl.mode_flags = (cfg.tx_ctrl.mode_flags
                                                & !0x20)
                                                | ((arg1 & 0x01) << 5);
                                        }
                                        TxParam::CapPattern => cfg.tx_ctrl.cap_pattern = arg1,
                                        TxParam::CapBlankEn => cfg.tx_ctrl.cap_blank_en = arg1 != 0,
                                        TxParam::Reset => unreachable!(),
                                    }
                                    p[3] = arg1;
                                }
                            } else {
                                p[7] = 1; // bad_key
                            }
                        } else if act == TX_ACT_SET_BLANK {
                            p[2] = TX_ACT_SET_BLANK;
                            if (arg0 & 0xC0) != 0 {
                                p[7] = 2;
                            } else {
                                let mut tx_en = (arg0 & 0x01) != 0;
                                let cap_en = (arg0 & 0x20) != 0;
                                if !has_tx && tx_en && !cap_en {
                                    p[7] = 3;
                                } else {
                                    if !has_tx {
                                        tx_en = false;
                                    }
                                    if (arg0 & 0x02) != 0 {
                                        cfg.tx_ctrl.blank_rgb = [arg1, b5, b6];
                                    }
                                    if (arg0 & 0x04) != 0 {
                                        cfg.tx_ctrl.blank_opts =
                                            (cfg.tx_ctrl.blank_opts & !0x03) | ((arg0 >> 3) & 0x03);
                                    }
                                    cfg.tx_ctrl.tx_blank_en = tx_en;
                                    cfg.tx_ctrl.cap_blank_en = cap_en;
                                    p[3] = cfg.tx_ctrl.blank_status_byte(has_tx) & 0x8F;
                                    p[4] = cfg.tx_ctrl.blank_rgb[0];
                                    p[5] = cfg.tx_ctrl.blank_rgb[1];
                                    p[6] = cfg.tx_ctrl.blank_rgb[2];
                                }
                            }
                        } else {
                            p[7] = 1;
                        }
                    }
                    other => {
                        return Err(TransportError::Proto(ProtoError::ForbiddenOpenCfgSub(
                            other,
                        )));
                    }
                }
            }
            other => return Err(TransportError::Proto(ProtoError::ForbiddenOpcode(other))),
        }

        let wire = if self.wire_is_unshifted() {
            // Stock non-S 345f:0001 overwrites cmd_buf[0] = 0x01 without shifting;
            // wire[8] leaks adjacent XDATA byte 0xAA.
            [0x01, p[1], p[2], p[3], p[4], p[5], p[6], p[7], 0xAA]
        } else {
            [
                self.framing.report_id(),
                p[0],
                p[1],
                p[2],
                p[3],
                p[4],
                p[5],
                p[6],
                p[7],
            ]
        };
        normalize_feature_reply(self.framing, op, self.unshifted_report1, &wire)
    }

    fn bulk_read_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        buf: &mut [u8; BULK_REPORT_LEN],
    ) -> Result<usize, TransportError> {
        if self.framing != Framing::NumberedReport1 || !self.has_bulk_report3 {
            return Err(TransportError::UnsupportedBulkRead);
        }
        let len_u16 =
            validate_bulk_arm_report(arm_report, self.info.vid, self.info.pid, self.framing)?;
        let len = usize::from(len_u16);

        self.tx_log.push(*arm_report);
        self.check_spim_cfg_enabled()?;
        self.hid_spi_adr =
            u32::from_be_bytes([arm_report[2], arm_report[3], arm_report[4], arm_report[5]]);
        self.hid_spi_todo = len_u16;

        if self.readonly_stub || self.fail_bulk_report3 {
            // Simulate hidraw failure leaving firmware armed until caller disarms with 0xFD.
            return Err(TransportError::Hid("simulated Report 3 EOVERFLOW".into()));
        }

        buf.fill(0);
        buf[0] = BULK_REPORT_ID;
        for i in 0..len {
            let b = self.read_flash_byte(self.hid_spi_adr + i as u32);
            buf[1 + i] = if self.corrupt_bulk_report3 {
                b ^ 0xA5
            } else {
                b
            };
        }
        self.hid_spi_todo = 0;
        Ok(len)
    }

    fn send_flash_cmd(&mut self, report: &[u8; FEATURE_REPORT_LEN]) -> Result<(), TransportError> {
        validate_flash_report(
            report,
            self.info.vid,
            self.info.pid,
            self.framing,
            Some(self.family),
        )?;
        if report[1] == OP_BULK_FLASH_ARM {
            return Err(TransportError::Proto(ProtoError::BulkArmDisallowedInXfer8));
        }
        self.tx_log.push(*report);

        if self.readonly_stub {
            return Ok(());
        }

        match report[1] {
            OP_WRITE_DATA => {
                self.apply_write_data(report);
            }
            OP_WRITE_SFR => {
                let sfr = report[2];
                if is_sfr_writable(self.family, sfr) {
                    self.sfrs[usize::from(sfr)] = report[3];
                }
            }
            OP_HID_ONLY_SET => {
                if self.ignore_0xfc {
                    if self.fc_disconnect_error {
                        return Err(TransportError::Hid(
                            "flash send_feature_report failed: ioctl (GFEATURE): EPROTO: Protocol error"
                                .into(),
                        ));
                    }
                    return Ok(());
                }
                let flag = report[2] != 0;
                if self.family == ChipFamily::V3 {
                    self.xdata[usize::from(REG_PIN_MUX)] |= PIN_MUX_SPI_BIT;
                    self.sfrs[usize::from(SFR_SPIM_CFG)] |= SPIM_CFG_ENABLE_MASK;
                    self.sfrs[usize::from(SFR_P3)] &= !0x04;
                }
                let was_hid_only = self.hid_only;
                self.hid_only = flag;
                if !was_hid_only {
                    self.reenumerate();
                }
                if self.fc_disconnect_error {
                    return Err(TransportError::Hid(
                        "flash send_feature_report failed: ioctl (GFEATURE): EPROTO: Protocol error"
                            .into(),
                    ));
                }
            }
            OP_ERASE_SECTOR => {
                self.check_spim_cfg_enabled()?;
                let raw_addr = (u32::from(report[2]) << 16)
                    | (u32::from(report[3]) << 8)
                    | u32::from(report[4]);
                let base = (raw_addr as usize) & !(SECTOR_SIZE - 1);
                if self.spi_hw_ready() && base + SECTOR_SIZE <= self.flash.len() {
                    self.flash[base..base + SECTOR_SIZE].fill(0xFF);
                    self.erased_sectors.push(base as u32);
                }
            }
            OP_WRITE_FLASH_4 => {
                self.check_spim_cfg_enabled()?;
                if !self.disable_0x34_write {
                    let addr = (u32::from(report[2]) << 16)
                        | (u32::from(report[3]) << 8)
                        | u32::from(report[4]);
                    self.program_nor(addr, &report[5..9]);
                }
            }
            OP_WRITE_FLASH_1 => {
                self.check_spim_cfg_enabled()?;
                let addr = (u32::from(report[2]) << 16)
                    | (u32::from(report[3]) << 8)
                    | u32::from(report[4]);
                self.program_nor(addr, &[report[5]]);
            }
            other => {
                return Err(TransportError::Proto(ProtoError::ForbiddenFlashOpcode(
                    other,
                )));
            }
        }
        Ok(())
    }

    fn bulk_write_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        payload_report: &[u8; BULK_REPORT_LEN],
    ) -> Result<(), TransportError> {
        if self.framing != Framing::NumberedReport1 || !self.has_bulk_report3 {
            return Err(TransportError::UnsupportedBulkWrite);
        }
        validate_flash_report(
            arm_report,
            self.info.vid,
            self.info.pid,
            self.framing,
            Some(self.family),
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

        let len_u16 = u16::from_be_bytes([arm_report[6], arm_report[7]]);
        let len = usize::from(len_u16);
        self.tx_log.push(*arm_report);
        self.check_spim_cfg_enabled()?;
        self.hid_spi_adr =
            u32::from_be_bytes([arm_report[2], arm_report[3], arm_report[4], arm_report[5]]);
        self.hid_spi_todo = len_u16;

        if self.readonly_stub || self.fail_bulk_write {
            self.hid_spi_todo = 0;
            return Err(TransportError::Hid(
                "simulated EP0 STALL on Report 3 write".into(),
            ));
        }

        self.program_nor(self.hid_spi_adr, &payload_report[1..1 + len]);
        self.hid_spi_adr = self.hid_spi_adr.saturating_add(len as u32);
        self.hid_spi_todo = 0;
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
        self.check_spim_cfg_enabled()?;
        let arm = [
            Framing::NumberedReport1.report_id(),
            OP_BULK_FLASH_ARM,
            (offset >> 24) as u8,
            (offset >> 16) as u8,
            (offset >> 8) as u8,
            offset as u8,
            0x00,
            PAYLOAD_LEN as u8,
            0x00,
        ];
        self.tx_log.push(arm);
        let mut out = [0xFFu8; PAYLOAD_LEN];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = self.read_flash_byte(offset + i as u32);
        }
        self.hid_spi_todo = 0;
        Ok(out)
    }

    fn send_raw_device_feature(
        &mut self,
        req_type: u8,
        w_index: u16,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<(), TransportError> {
        let _ = validate_raw_device_feature(req_type, report, &self.info)?;
        self.raw_device_writes.push((req_type, w_index, *report));
        self.tx_log.push(*report);
        self.apply_write_data(report);
        Ok(())
    }

    fn send_osd_bulk_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        if self.framing != Framing::NumberedReport1 {
            return Err(TransportError::UnsupportedBulkWrite);
        }
        let Some(ref mut cfg) = self.open_cfg else {
            return Err(TransportError::Hid(
                "mock STALL on live OSD report (stock firmware)".into(),
            ));
        };
        if cfg.recovery || !cfg.osd_rx_armed || cfg.osd_rx_rem == 0 {
            return Err(TransportError::Hid(
                "mock STALL on live OSD report (not armed)".into(),
            ));
        }
        let rep_id = report.first().copied().unwrap_or(0);
        match rep_id {
            OSD_LIVE_REPORT2_ID if (2..=OSD_LIVE_REPORT2_LEN).contains(&report.len()) => {}
            BULK_REPORT_ID if (2..=BULK_REPORT_LEN).contains(&report.len()) => {
                if !self.has_bulk_report3 {
                    return Err(TransportError::UnsupportedBulkWrite);
                }
                if self.fail_bulk_write
                    || (cfg.osd_stream_busy && report.len() > OSD_LIVE_STREAM_REPORT3_LEN)
                {
                    return Err(TransportError::Hid(
                        "simulated EP0 STALL on live OSD Report 3 write".into(),
                    ));
                }
            }
            _ => {
                return Err(TransportError::Hid(format!(
                    "invalid mock live OSD report (id=0x{rep_id:02x}, len={})",
                    report.len()
                )));
            }
        }
        let take = (report.len() - 1).min(usize::from(cfg.osd_rx_rem));
        cfg.osd_rx_staging.extend_from_slice(&report[1..1 + take]);
        cfg.osd_rx_rem -= take as u16;
        cfg.osd_bulk_reports.push((rep_id, take));
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct MockHandle {
    inner: Arc<Mutex<MockTransport>>,
    info: DeviceInfo,
    framing: Framing,
    has_bulk_report3: bool,
    report3_payload_len: Option<usize>,
}

impl MockHandle {
    fn from_shared(inner: Arc<Mutex<MockTransport>>) -> Self {
        let mut dev = inner.lock().expect("mock device lock");
        dev.unshifted_report1 = false;
        let info = dev.device_info().clone();
        let framing = dev.framing();
        let has_bulk_report3 = dev.has_bulk_report3();
        let report3_payload_len = dev.bulk_report3_payload_len();
        drop(dev);
        Self {
            inner,
            info,
            framing,
            has_bulk_report3,
            report3_payload_len,
        }
    }
}

impl Transport for MockHandle {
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
        self.inner
            .lock()
            .expect("mock device lock")
            .unshifted_report1()
    }

    fn set_unshifted_report1(&mut self, enabled: bool) {
        self.inner
            .lock()
            .expect("mock device lock")
            .set_unshifted_report1(enabled);
    }

    fn xfer8(
        &mut self,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<[u8; FEATURE_REPORT_LEN], TransportError> {
        self.inner.lock().expect("mock device lock").xfer8(report)
    }

    fn bulk_read_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        buf: &mut [u8; BULK_REPORT_LEN],
    ) -> Result<usize, TransportError> {
        self.inner
            .lock()
            .expect("mock device lock")
            .bulk_read_flash_chunk(arm_report, buf)
    }

    fn send_flash_cmd(&mut self, report: &[u8; FEATURE_REPORT_LEN]) -> Result<(), TransportError> {
        self.inner
            .lock()
            .expect("mock device lock")
            .send_flash_cmd(report)
    }

    fn bulk_write_flash_chunk(
        &mut self,
        arm_report: &[u8; FEATURE_REPORT_LEN],
        payload_report: &[u8; BULK_REPORT_LEN],
    ) -> Result<(), TransportError> {
        self.inner
            .lock()
            .expect("mock device lock")
            .bulk_write_flash_chunk(arm_report, payload_report)
    }

    fn read_flash_8_unshifted(&mut self, offset: u32) -> Result<[u8; PAYLOAD_LEN], TransportError> {
        self.inner
            .lock()
            .expect("mock device lock")
            .read_flash_8_unshifted(offset)
    }

    fn send_raw_device_feature(
        &mut self,
        req_type: u8,
        w_index: u16,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<(), TransportError> {
        self.inner
            .lock()
            .expect("mock device lock")
            .send_raw_device_feature(req_type, w_index, report)
    }

    fn send_osd_bulk_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        self.inner
            .lock()
            .expect("mock device lock")
            .send_osd_bulk_report(report)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MockBackend {
    devices: Vec<Arc<Mutex<MockTransport>>>,
    clock_secs: Arc<Mutex<f64>>,
}

impl MockBackend {
    pub fn new(devices: Vec<MockTransport>) -> Self {
        Self {
            devices: devices
                .into_iter()
                .map(|d| Arc::new(Mutex::new(d)))
                .collect(),
            clock_secs: Arc::new(Mutex::new(0.0)),
        }
    }

    pub fn push(&mut self, device: MockTransport) {
        self.devices.push(Arc::new(Mutex::new(device)));
    }

    pub fn device(&self, idx: usize) -> Arc<Mutex<MockTransport>> {
        Arc::clone(&self.devices[idx])
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }
}

impl DeviceBackend for MockBackend {
    type Transport = MockHandle;

    fn discover(
        &self,
        selector: &DeviceSelector,
        hid_only_only: bool,
    ) -> Result<Vec<DeviceInfo>, TransportError> {
        let mut candidates = Vec::new();
        for dev_arc in &self.devices {
            let dev = dev_arc.lock().expect("mock device lock");
            let info = dev.device_info().clone();
            let vid = info.vid;
            let pid = info.pid;
            let id_ok = if hid_only_only {
                let custom_ok =
                    selector.vid.is_none_or(|v| v == vid) && selector.pid.is_none_or(|p| p == pid);
                if is_hid_only_pid(vid, pid) {
                    custom_ok
                } else {
                    selector.has_custom_vid_pid() && custom_ok
                }
            } else if selector.has_custom_vid_pid() {
                selector.vid.is_none_or(|v| v == vid) && selector.pid.is_none_or(|p| p == pid)
            } else {
                lookup_known_device(vid, pid).is_some()
            };
            if id_ok {
                candidates.push(info);
            }
        }
        Ok(filter_candidates(candidates, selector))
    }

    fn open_node(&self, node: &DeviceInfo) -> Result<Self::Transport, TransportError> {
        for dev_arc in &self.devices {
            let dev = dev_arc.lock().expect("mock device lock");
            let cur = dev.device_info();
            if cur.path == node.path && cur.vid == node.vid && cur.pid == node.pid {
                if is_s_series_pid(cur.vid, cur.pid) && dev.framing() == Framing::UnnumberedReport0
                {
                    return Err(TransportError::Proto(ProtoError::UnsupportedFullSpeedS {
                        vid: cur.vid,
                        pid: cur.pid,
                    }));
                }
                drop(dev);
                return Ok(MockHandle::from_shared(Arc::clone(dev_arc)));
            }
        }
        Err(TransportError::NoDevice)
    }

    fn open_selector(&self, selector: &DeviceSelector) -> Result<Self::Transport, TransportError> {
        let candidates = self.discover(selector, false)?;
        let node = select_single_device(candidates, selector)?;
        self.open_node(&node)
    }

    fn sleep(&self, dur: Duration) {
        let mut clk = self.clock_secs.lock().expect("mock clock lock");
        *clk += dur.as_secs_f64();
    }

    fn monotonic_secs(&self) -> f64 {
        *self.clock_secs.lock().expect("mock clock lock")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::regs::{SFR_P2, SFR_SPIM_CMD, SFR_SPIM_CTRL};
    use crate::proto::wire::{
        FlashCmd, ReadOnlyCmd, decode_flash_size, decode_flash_size_compat, decode_read_data,
        encode_feature_report, encode_flash_report, reply_payload,
    };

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
    fn mock_descriptor_refuses_report0_on_s_series() {
        for pid in [0x2132u16, 0x2133, 0x0001] {
            let err =
                MockTransport::open_with_descriptor(0x345F, pid, ChipFamily::V3, &HID_REPORT_ALT)
                    .unwrap_err();
            assert!(matches!(
                err,
                TransportError::Proto(ProtoError::UnsupportedFullSpeedS { vid: 0x345F, pid: p }) if p == pid
            ));
        }

        let mut ok =
            MockTransport::open_with_descriptor(0x345F, 0x2133, ChipFamily::V3, &HID_REPORT_VS)
                .unwrap();
        let bad_rep0 = encode_feature_report(
            ReadOnlyCmd::ReadData { addr: 0xFF00 },
            Framing::UnnumberedReport0,
        )
        .unwrap();
        let err = ok.xfer8(&bad_rep0).unwrap_err();
        assert!(matches!(
            err,
            TransportError::Proto(ProtoError::ForbiddenReport0OnS {
                vid: 0x345F,
                pid: 0x2133
            })
        ));
    }

    #[test]
    fn mock_models_double_read_poison_v2_f8_lag_and_f4_shift() {
        let mut v2 = MockTransport::for_model(ChipModel::Ms2131).with_flash(vec![0xAA; 0x10000]);
        v2.xdata_mut()[0xF800..0xF804].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        v2.xdata_mut()[0xF300..0xF302].copy_from_slice(&[0xCD, 0x64]);

        let req_f800 = encode_feature_report(
            ReadOnlyCmd::ReadData { addr: 0xF800 },
            Framing::UnnumberedReport0,
        )
        .unwrap();
        let rep1 = reply_payload(&v2.xfer8(&req_f800).unwrap());
        assert_eq!(rep1[3], 0x00);
        assert_eq!(&rep1[4..7], &[DOUBLE_READ_POISON; 3]);
        let rep2 = reply_payload(&v2.xfer8(&req_f800).unwrap());
        assert_eq!(rep2[3], 0x11);
        assert_eq!(&rep2[4..7], &[DOUBLE_READ_POISON; 3]);

        let req_f801 = encode_feature_report(
            ReadOnlyCmd::ReadData { addr: 0xF801 },
            Framing::UnnumberedReport0,
        )
        .unwrap();
        assert_eq!(reply_payload(&v2.xfer8(&req_f801).unwrap())[3], 0x11);
        assert_eq!(reply_payload(&v2.xfer8(&req_f801).unwrap())[3], 0x22);

        let req_f300 = encode_feature_report(
            ReadOnlyCmd::ReadData { addr: 0xF300 },
            Framing::UnnumberedReport0,
        )
        .unwrap();
        let rep_f3 = reply_payload(&v2.xfer8(&req_f300).unwrap());
        assert_eq!(rep_f3[3], 0xCD);
        assert_eq!(&rep_f3[4..7], &[DOUBLE_READ_POISON; 3]);

        let f4_v2 =
            encode_feature_report(ReadOnlyCmd::FlashSize, Framing::UnnumberedReport0).unwrap();
        let f4_v2_rep = reply_payload(&v2.xfer8(&f4_v2).unwrap());
        assert_eq!(f4_v2_rep[1], 0xF4);
        assert_eq!(
            decode_flash_size(ChipFamily::V2, &f4_v2_rep).unwrap(),
            0x10000
        );

        let mut v3 = MockTransport::for_model(ChipModel::Ms2131s).with_flash(vec![0xBB; 0x80000]);
        v3.xdata_mut()[0xFE00] = 0x5A;
        let req_fe00 = encode_feature_report(
            ReadOnlyCmd::ReadData { addr: 0xFE00 },
            Framing::NumberedReport1,
        )
        .unwrap();
        let rep_fe = reply_payload(&v3.xfer8(&req_fe00).unwrap());
        assert_eq!(rep_fe[3], 0x5A);
        assert_eq!(&rep_fe[4..7], &[DOUBLE_READ_POISON; 3]);

        let f4_v3 =
            encode_feature_report(ReadOnlyCmd::FlashSize, Framing::NumberedReport1).unwrap();
        let f4_v3_rep = reply_payload(&v3.xfer8(&f4_v3).unwrap());
        assert_eq!(f4_v3_rep[0], 0xF4);
        assert_eq!(
            decode_flash_size(ChipFamily::V3, &f4_v3_rep).unwrap(),
            0x80000
        );
    }

    #[test]
    fn mock_open_cfg_allows_spdif_zero_and_rejects_spdif_one_without_cap() {
        use crate::proto::cfg::TARGET_MS2130;
        use crate::proto::wire::{OpenCfgErr, cfg_set_key_req, decode_cfg_set_key};

        let cfg = MockOpenCfg::new(TARGET_MS2130, 0x00, 0, 3, &MscfBody::default());
        let mut mock = MockTransport::for_model(ChipModel::Ms2130).with_open_cfg(cfg);

        let req0 = cfg_set_key_req(Framing::UnnumberedReport0, 5, 0).unwrap();
        let rep0 = reply_payload(&mock.xfer8(&req0).unwrap());
        assert_eq!(decode_cfg_set_key(5, &rep0).unwrap(), 0);

        let req1 = cfg_set_key_req(Framing::UnnumberedReport0, 5, 1).unwrap();
        let rep1 = reply_payload(&mock.xfer8(&req1).unwrap());
        assert_eq!(
            decode_cfg_set_key(5, &rep1),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Unsupported))
        );

        let req_asp0 = cfg_set_key_req(Framing::UnnumberedReport0, 19, 0).unwrap();
        let rep_asp0 = reply_payload(&mock.xfer8(&req_asp0).unwrap());
        assert_eq!(decode_cfg_set_key(19, &rep_asp0).unwrap(), 0);

        let req_asp1 = cfg_set_key_req(Framing::UnnumberedReport0, 19, 1).unwrap();
        let rep_asp1 = reply_payload(&mock.xfer8(&req_asp1).unwrap());
        assert_eq!(
            decode_cfg_set_key(19, &rep_asp1),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Unsupported))
        );

        let cfg_cap = MockOpenCfg::new(TARGET_MS2130, CAP_ASPECT_MODE, 0, 4, &MscfBody::default());
        let mut mock_cap = MockTransport::for_model(ChipModel::Ms2130).with_open_cfg(cfg_cap);
        let rep_cap1 = reply_payload(&mock_cap.xfer8(&req_asp1).unwrap());
        assert_eq!(decode_cfg_set_key(19, &rep_cap1).unwrap(), 1);

        for val in [0u8, 1] {
            let req_d = cfg_set_key_req(Framing::UnnumberedReport0, 20, val).unwrap();
            let rep_d = reply_payload(&mock.xfer8(&req_d).unwrap());
            assert_eq!(decode_cfg_set_key(20, &rep_d).unwrap(), val);
            assert_eq!(mock.open_cfg().unwrap().live_body[20], val);
        }
        let raw_bad_deint = [0x00, OP_OPEN_CFG, OPEN_CFG_SUB_SET_KEY, 20, 2, 0, 0, 0, 0];
        let rep_bad_deint = reply_payload(&mock.xfer8(&raw_bad_deint).unwrap());
        assert_eq!(
            decode_cfg_set_key(20, &rep_bad_deint),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Range))
        );

        // TX-less MS2130 allows edid_mode=0 (auto) and rejects edid_mode=1 (fallback).
        let req_edid0 = cfg_set_key_req(Framing::UnnumberedReport0, 6, 0).unwrap();
        let rep_edid0 = reply_payload(&mock.xfer8(&req_edid0).unwrap());
        assert_eq!(decode_cfg_set_key(6, &rep_edid0).unwrap(), 0);

        let req_edid1 = cfg_set_key_req(Framing::UnnumberedReport0, 6, 1).unwrap();
        let rep_edid1 = reply_payload(&mock.xfer8(&req_edid1).unwrap());
        assert_eq!(
            decode_cfg_set_key(6, &rep_edid1),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Unsupported))
        );

        // V2 MS2131 rejects TX_BLANK_OPT_P21_BTN (0x04) while allowing 0x03.
        use crate::proto::wire::{cfg_tx_set_param_req, decode_cfg_tx_set_param};
        let v2_tx_cfg =
            MockOpenCfg::new(0x31, CAP_HDMI_TX, 0, 6, &MscfBody::default()).with_cap2(CAP2_TX_CTRL);
        let mut v2_tx_mock = MockTransport::for_model(ChipModel::Ms2131).with_open_cfg(v2_tx_cfg);
        let req_bo_ok =
            cfg_tx_set_param_req(Framing::UnnumberedReport0, TxParam::BlankOpts, 0x03).unwrap();
        let rep_bo_ok = reply_payload(&v2_tx_mock.xfer8(&req_bo_ok).unwrap());
        assert_eq!(
            decode_cfg_tx_set_param(TxParam::BlankOpts, &rep_bo_ok).unwrap(),
            0x03
        );
        let req_bo_bad = cfg_tx_set_param_req(
            Framing::UnnumberedReport0,
            TxParam::BlankOpts,
            TX_BLANK_OPT_P21_BTN,
        )
        .unwrap();
        let rep_bo_bad = reply_payload(&v2_tx_mock.xfer8(&req_bo_bad).unwrap());
        assert_eq!(
            decode_cfg_tx_set_param(TxParam::BlankOpts, &rep_bo_bad),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Unsupported))
        );
    }

    #[test]
    fn mock_open_cfg_handles_runtime_edid_stage_commit_restore_and_hpd_pulse() {
        use crate::proto::cfg::{EdidRuntimeAction, TARGET_MS2131S};
        use crate::proto::wire::{
            OpenCfgErr, cfg_edid_cmd_req, decode_cfg_edid_cmd, encode_edid_stage_write_report,
        };

        let mut edid = [0u8; 256];
        edid[0..8].copy_from_slice(&EDID_HEADER);
        edid[8] = 0x3D;
        edid[9] = 0xB3;
        edid[126] = 0;
        let sum0 = edid[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[127] = 0u8.wrapping_sub(sum0);

        let mut fb_edid = edid;
        fb_edid[10] = 0x99;
        let fb_sum = fb_edid[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        fb_edid[127] = 0u8.wrapping_sub(fb_sum);

        let cfg = MockOpenCfg::new(TARGET_MS2131S, 0x23, 0, 5, &MscfBody::default())
            .with_fallback_edid(fb_edid);
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);

        for (ofs, &b) in edid.iter().enumerate() {
            let rep = encode_edid_stage_write_report(Framing::NumberedReport1, ofs as u8, b);
            mock.send_flash_cmd(&rep).unwrap();
        }
        assert_eq!(
            &mock.xdata()[usize::from(XRAM_EDID_STAGE)..usize::from(XRAM_EDID_STAGE) + 256],
            &edid
        );

        let commit_req = cfg_edid_cmd_req(Framing::NumberedReport1, EdidRuntimeAction::Commit, 20);
        let commit_rep = reply_payload(&mock.xfer8(&commit_req).unwrap());
        assert_eq!(
            decode_cfg_edid_cmd(EdidRuntimeAction::Commit, &commit_rep).unwrap(),
            20
        );
        assert!(mock.open_cfg().unwrap().edid_runtime_override);
        assert_eq!(mock.open_cfg().unwrap().last_edid_action, Some((1, 20)));
        assert_eq!(mock.open_cfg().unwrap().hpd_pulse_count, 1);
        assert_eq!(
            &mock.xdata()[usize::from(XRAM_EDID_SHADOW)..usize::from(XRAM_EDID_SHADOW) + 256],
            &edid
        );
        assert_eq!(
            &mock.xdata()[usize::from(REG_EDID_RAM)..usize::from(REG_EDID_RAM) + 256],
            &edid
        );

        let pulse_req = cfg_edid_cmd_req(Framing::NumberedReport1, EdidRuntimeAction::HpdPulse, 0);
        let pulse_rep = reply_payload(&mock.xfer8(&pulse_req).unwrap());
        assert_eq!(
            decode_cfg_edid_cmd(EdidRuntimeAction::HpdPulse, &pulse_rep).unwrap(),
            0
        );
        assert!(mock.open_cfg().unwrap().edid_runtime_override);
        assert_eq!(mock.open_cfg().unwrap().last_edid_action, Some((2, 15)));
        assert_eq!(mock.open_cfg().unwrap().hpd_pulse_count, 2);

        let restore_req =
            cfg_edid_cmd_req(Framing::NumberedReport1, EdidRuntimeAction::Restore, 15);
        let restore_rep = reply_payload(&mock.xfer8(&restore_req).unwrap());
        assert_eq!(
            decode_cfg_edid_cmd(EdidRuntimeAction::Restore, &restore_rep).unwrap(),
            15
        );
        assert!(!mock.open_cfg().unwrap().edid_runtime_override);
        assert_eq!(mock.open_cfg().unwrap().last_edid_action, Some((0, 15)));
        assert_eq!(mock.open_cfg().unwrap().hpd_pulse_count, 3);
        assert_eq!(
            &mock.xdata()[usize::from(XRAM_EDID_SHADOW)..usize::from(XRAM_EDID_SHADOW) + 256],
            &fb_edid
        );

        let rec_cfg =
            MockOpenCfg::new(TARGET_MS2131S, 0x23, 0, 5, &MscfBody::default()).with_recovery(true);
        let mut rec_mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(rec_cfg);
        let rec_rep = reply_payload(&rec_mock.xfer8(&pulse_req).unwrap());
        assert_eq!(
            decode_cfg_edid_cmd(EdidRuntimeAction::HpdPulse, &rec_rep),
            Err(ProtoError::OpenCfgDevice(OpenCfgErr::Recovery))
        );
    }

    #[test]
    fn mock_flash_nor_and_mask_sector_erase_and_spi_sfr_setup() {
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s)
            .with_flash(vec![0xAA; 0x4000])
            .with_enforce_pin_mux(true)
            .with_enforce_spim_cfg(true)
            .with_enforce_p3_cs(true)
            .with_sfr(SFR_P3, 0xFF)
            .with_sfr(SFR_SPIM_CFG, 0x10);

        for cmd in [
            FlashCmd::WriteSfr {
                sfr: SFR_P2,
                value: 0xFF,
            },
            FlashCmd::WriteSfr {
                sfr: SFR_P3,
                value: 0xE3,
            },
            FlashCmd::WriteSfr {
                sfr: SFR_SPIM_CFG,
                value: 0xD0,
            },
            FlashCmd::WriteSfr {
                sfr: SFR_SPIM_CTRL,
                value: 0x00,
            },
            FlashCmd::WriteSfr {
                sfr: SFR_SPIM_CMD,
                value: 0xC0,
            },
            FlashCmd::WriteData {
                addr: REG_PIN_MUX,
                value: PIN_MUX_SPI_BIT,
            },
        ] {
            let rep = encode_flash_report(cmd, Framing::NumberedReport1).unwrap();
            mock.send_flash_cmd(&rep).unwrap();
        }

        let w4_no_erase = encode_flash_report(
            FlashCmd::WriteFlash4 {
                offset: 0,
                data: [0x55, 0x55, 0x55, 0x55],
            },
            Framing::NumberedReport1,
        )
        .unwrap();
        mock.send_flash_cmd(&w4_no_erase).unwrap();
        assert_eq!(&mock.flash()[0..4], &[0x00, 0x00, 0x00, 0x00]);

        let erase0 = encode_flash_report(
            FlashCmd::EraseSector4k { offset: 0x0000 },
            Framing::NumberedReport1,
        )
        .unwrap();
        mock.send_flash_cmd(&erase0).unwrap();
        assert_eq!(mock.erased_sectors(), &[0x0000]);
        assert_eq!(&mock.flash()[0..4], &[0xFF; 4]);
        assert_eq!(&mock.flash()[0x1000..0x1004], &[0xAA; 4]);

        let arm = encode_flash_report(
            FlashCmd::BulkFlashArm { offset: 0, len: 16 },
            Framing::NumberedReport1,
        )
        .unwrap();
        let mut payload = [0xFFu8; BULK_REPORT_LEN];
        payload[0] = BULK_REPORT_ID;
        payload[1..17].copy_from_slice(&[
            0x3C, 0xC3, 0x80, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
        ]);
        mock.bulk_write_flash_chunk(&arm, &payload).unwrap();
        assert_eq!(&mock.flash()[0..4], &[0x3C, 0xC3, 0x80, 0x00]);

        let w1 = encode_flash_report(
            FlashCmd::WriteFlash1 {
                offset: 16,
                value: 0x7E,
            },
            Framing::NumberedReport1,
        )
        .unwrap();
        mock.send_flash_cmd(&w1).unwrap();
        assert_eq!(mock.flash()[16], 0x7E);
    }

    #[test]
    fn mock_backend_reenumerates_on_same_port_and_isolates_existing_0001_sibling() {
        let mut target = MockTransport::for_model(ChipModel::Ms2131)
            .with_topology(1, 4, "1-2.1", "usb-0000:00:14.0-2.1")
            .with_flash(vec![0x3C, 0xC3, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66])
            .with_unshifted_report1_in_hid_only(true);
        target.xdata_mut()[0xFF00..0xFF03].copy_from_slice(&[0xB7, 0x13, 0x0A]);

        let existing_0001 =
            MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
                .with_topology(1, 9, "1-2.2", "usb-0000:00:14.0-2.2");

        let backend = MockBackend::new(vec![target, existing_0001]);

        let before = backend.discover(&DeviceSelector::default(), true).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].usb_port.as_deref(), Some("1-2.2"));

        let sel_target = DeviceSelector {
            port: Some("1-2.1".into()),
            ..Default::default()
        };
        let mut handle = backend.open_selector(&sel_target).unwrap();
        assert_eq!(handle.device_info().pid, 0x2131);
        let enter =
            encode_flash_report(FlashCmd::HidOnlySet { enabled: true }, handle.framing()).unwrap();
        handle.send_flash_cmd(&enter).unwrap();

        backend.sleep(Duration::from_millis(250));
        assert!((backend.monotonic_secs() - 0.25).abs() < 1e-6);

        let after = backend.discover(&sel_target, true).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].vid, 0x345F);
        assert_eq!(after[0].pid, 0x0001);
        assert_eq!(after[0].devnum, Some(5));
        assert_eq!(after[0].usb_port.as_deref(), Some("1-2.1"));

        let mut rec = backend.open_node(&after[0]).unwrap();
        let req_id =
            encode_feature_report(ReadOnlyCmd::ReadData { addr: 0xFF00 }, rec.framing()).unwrap();
        let raw_id = rec.xfer8(&req_id).unwrap();
        assert_eq!(raw_id[0], 0x01);
        assert_eq!(raw_id[1], 0xFF);
        assert_eq!(raw_id[2], 0x00);
        assert_eq!(&raw_id[3..6], &[0xB7, 0x13, 0x0A]);

        rec.set_unshifted_report1(true);
        let norm_id = rec.xfer8(&req_id).unwrap();
        assert_eq!(
            decode_read_data(0xFF00, &reply_payload(&norm_id)).unwrap(),
            [0xB7, 0x13, 0x0A, 0x00]
        );
        let req_f4 = encode_feature_report(ReadOnlyCmd::FlashSize, rec.framing()).unwrap();
        let rep_f4 = reply_payload(&rec.xfer8(&req_f4).unwrap());
        assert_eq!(
            decode_flash_size_compat(ChipFamily::V2, true, &rep_f4).unwrap(),
            8
        );

        let req_f5 =
            encode_feature_report(ReadOnlyCmd::ReadFlash8 { offset: 0 }, rec.framing()).unwrap();
        assert!(rec.xfer8(&req_f5).is_err());

        let req_f7 = encode_feature_report(
            ReadOnlyCmd::FlashBurstFill { offset: 0, len: 8 },
            rec.framing(),
        )
        .unwrap();
        assert!(rec.xfer8(&req_f7).is_err());

        assert_eq!(
            rec.read_flash_8_unshifted(0).unwrap(),
            [0x3C, 0xC3, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66]
        );
    }

    #[test]
    fn mock_open_with_descriptor_tracks_report3_4095_and_4096_lengths() {
        const DESC_4095: [u8; 54] = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
            0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x08, 0x09, 0x01, 0xB1,
            0x02, 0x85, 0x02, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x3F, 0x09, 0x01,
            0xB1, 0x02, 0x85, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F,
            0x09, 0x01, 0xB1, 0x02, 0xC0,
        ];
        let mut desc_4096 = DESC_4095;
        desc_4096[47] = 0x00;
        desc_4096[48] = 0x10;

        let dev_4095 =
            MockTransport::open_with_descriptor(0x345F, 0x2133, ChipFamily::V3, &DESC_4095)
                .unwrap();
        assert!(dev_4095.has_bulk_report3());
        assert_eq!(dev_4095.bulk_report3_payload_len(), Some(4095));

        let dev_4096 =
            MockTransport::open_with_descriptor(0x345F, 0x2133, ChipFamily::V3, &desc_4096)
                .unwrap();
        assert!(dev_4096.has_bulk_report3());
        assert_eq!(dev_4096.bulk_report3_payload_len(), Some(4096));
    }

    #[test]
    fn mock_open_cfg_nvs_save_poll_and_reset_roundtrip() {
        use crate::proto::cfg::{CAP_HDMI_TX, NvsErr, NvsState, TARGET_MS2131S};
        use crate::proto::wire::{cfg_nvs_cmd_req, decode_cfg_nvs_cmd};

        let cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES,
            0,
            6,
            &MscfBody::default(),
        )
        .with_cap2(CAP2_AUDIO_MIXER)
        .with_nvs_busy_polls(2);
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);

        let st0 = decode_cfg_nvs_cmd(&reply_payload(
            &mock
                .xfer8(&cfg_nvs_cmd_req(
                    Framing::NumberedReport1,
                    NvsAction::Status,
                ))
                .unwrap(),
        ))
        .unwrap();
        assert_eq!(st0.state, NvsState::Idle);
        assert!(!st0.has_saved);
        assert!(st0.flash_ok);
        assert_eq!(st0.active_slot, 0xFF);

        let save_ack = mock
            .xfer8(&cfg_nvs_cmd_req(Framing::NumberedReport1, NvsAction::Save))
            .unwrap();
        assert_eq!(reply_payload(&save_ack)[2], 1); // pending
        assert_eq!(reply_payload(&save_ack)[7], 0);

        let poll1 = decode_cfg_nvs_cmd(&reply_payload(
            &mock
                .xfer8(&cfg_nvs_cmd_req(
                    Framing::NumberedReport1,
                    NvsAction::Status,
                ))
                .unwrap(),
        ))
        .unwrap();
        assert_eq!(poll1.state, NvsState::Busy);

        let poll2 = decode_cfg_nvs_cmd(&reply_payload(
            &mock
                .xfer8(&cfg_nvs_cmd_req(
                    Framing::NumberedReport1,
                    NvsAction::Status,
                ))
                .unwrap(),
        ))
        .unwrap();
        assert_eq!(poll2.state, NvsState::Idle);
        assert_eq!(poll2.last_err, NvsErr::Ok);
        assert!(poll2.has_saved);
        assert!(poll2.mixer_saved);
        assert_eq!(poll2.active_sector, 0);
        assert_eq!(poll2.active_slot, 0);
        assert_eq!(poll2.seq_lo, 1);
        assert_eq!(mock.open_cfg().unwrap().cfg_source_raw(), 4);

        mock.xfer8(&cfg_nvs_cmd_req(Framing::NumberedReport1, NvsAction::Reset))
            .unwrap();
        let after_rst = decode_cfg_nvs_cmd(&reply_payload(
            &mock
                .xfer8(&cfg_nvs_cmd_req(
                    Framing::NumberedReport1,
                    NvsAction::Status,
                ))
                .unwrap(),
        ))
        .unwrap();
        assert!(!after_rst.has_saved);
        assert_eq!(after_rst.active_slot, 0xFF);
        assert_eq!(after_rst.seq_lo, 0);
        assert_eq!(mock.open_cfg().unwrap().cfg_source_raw(), 0);
    }

    #[test]
    fn mock_mixer_rejects_invalid_capture_and_monitor_values() {
        let cfg = MockOpenCfg::new(0x33, 0x3F, 0, 7, &MscfBody::default())
            .with_cap2_flags(CAP2_AUDIO_MIXER | CAP2_UAC_OUT);
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);

        let bad_cap = mock.xfer8(&[
            0x01,
            OP_OPEN_CFG,
            CFG_SUB_MIXER_SET,
            MixerParam::Capture.id(),
            0xFF,
            0,
            0,
            0,
            0,
        ]);
        assert!(matches!(
            bad_cap,
            Err(TransportError::Proto(
                ProtoError::InvalidOpenCfgValue { .. }
            ))
        ));

        let bad_mon = mock.xfer8(&[
            0x01,
            OP_OPEN_CFG,
            CFG_SUB_MIXER_SET,
            MixerParam::Monitor.id(),
            0xFE,
            0,
            0,
            0,
            0,
        ]);
        assert!(matches!(
            bad_mon,
            Err(TransportError::Proto(
                ProtoError::InvalidOpenCfgValue { .. }
            ))
        ));
    }
}
