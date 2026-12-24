// SPDX-License-Identifier: GPL-2.0-only

//! Verified XDATA register addresses (V2 vs V3) and the 0x1FC0..0x1FFF InfoBlock decoder.

use serde::{Deserialize, Serialize};

use crate::proto::hdmi::{
    HdmiColorSpace, VsiInfo, VsiVideoFormat, avi_colorimetry_name, avi_quantization_name,
};
use crate::proto::image::{HeaderInfo, parse_header};

// Chip identity
pub const REG_CHIP_ID_213X: u16 = 0xFF00;
pub const REG_CHIP_ID_2109: u16 = 0xF800;

// Fixed info block (64 bytes, 0x1FC0..0x1FFF on V2 and V3)
pub const INFO_BLOCK_ADDR: u16 = 0x1FC0;
pub const INFO_BLOCK_LEN: usize = 64;

// Open-firmware compact XRAM telemetry mirror (32 bytes, 0x1F20..0x1F3F)
pub const XRAM_TELEMETRY_BASE: u16 = 0x1F20;
pub const XRAM_TELEMETRY_LEN: usize = 32;
pub const TELEMETRY_MAGIC: [u8; 2] = *b"TM";
pub const TELEMETRY_VER: u8 = 1;

// Open-firmware extended XRAM telemetry mirror (32 bytes, 0x1F40..0x1F5F)
pub const XRAM_TELEMETRY_EXT_BASE: u16 = 0x1F40;
pub const XRAM_TELEMETRY_EXT_LEN: usize = 32;
pub const TELEMETRY_EXT_MAGIC: [u8; 2] = *b"T2";
pub const TELEMETRY_EXT_VER: u8 = 1;

// Open-firmware EDID shadow (0x2000..0x20FF) and runtime staging buffer (0x2100..0x21FF)
pub const XRAM_EDID_SHADOW: u16 = 0x2000;
pub const XRAM_EDID_STAGE: u16 = 0x2100;
pub const XRAM_EDID_STAGE_LEN: usize = 256;
pub const REG_EDID_RAM: u16 = 0xF900;

// Loop-out firmware EDID RAM scan window (XDATA)
pub const EDID_XDATA_SCAN_START: u16 = 0x2000;
pub const EDID_XDATA_SCAN_END: u16 = 0x2900;

// System control (shared V2 & V3)
pub const REG_PIN_MUX: u16 = 0xF01F;
pub const PIN_MUX_SPI_BIT: u8 = 0x10;
pub const PIN_MUX_ALT_BIT: u8 = 0x80;
pub const SFR_P2: u8 = 0xA0;
pub const SFR_P3: u8 = 0xB0;
pub const SPI_OUT_GPIOS: u8 = 0x1C;
pub const SPI_IN_GPIOS: u8 = 0x20;
pub const SFR_SPIM_CFG: u8 = 0xC7;
pub const SFR_SPIM_CMD: u8 = 0xC8;
pub const SFR_SPIM_CTRL: u8 = 0xCA;
pub const SPIM_CFG_ENABLE_MASK: u8 = 0xD0;
pub const SPIM_CTRL_BURST_MASK: u8 = 0xC0;
pub const SPIM_CMD_NEXT: u8 = 0xC0;
pub const REG_SRC_DETECT: u16 = 0xF024;
pub const SRC_DETECT_BIT: u8 = 0x01;
pub const REG_V3_UAC_RATE_BASE: u16 = 0xF025;
pub const REG_EDID_GATE: u16 = 0xF062;
pub const EDID_GATE_OPEN_BIT: u8 = 0x80;
pub const REG_V3_PATH_FLAGS: u16 = 0xF06C;
pub const V3_PATH_SINGLE_PX_IN_BIT: u8 = 0x02;
pub const V3_PATH_SINGLE_PX_OUT_BIT: u8 = 0x04;
pub const REG_FRAME_BYTES_V2: u16 = 0xF070;
pub const REG_AUD_CTRL: u16 = 0xF0B0;
pub const AUD_CTRL_ACTIVE_BIT: u8 = 0x01;
pub const AUD_CTRL_MUTE_BIT: u8 = 0x04;
pub const AUD_CTRL_24BIT_BIT: u8 = 0x10;
pub const AUD_CTRL_6CH_BIT: u8 = 0x40;
pub const REG_ASP_FORMAT: u16 = 0xD096;
pub const REG_V3_AUD_MIX_COEFF: u16 = 0xD2A2;
pub const V3_AUD_COEFF_6CH: u8 = 0x00;
pub const V3_AUD_COEFF_2CH: u8 = 0x09;

// V3 video/MJPEG clock and reset gates (cleared by output_recycle, set by capture_release)
pub const REG_V3_CLK_EN_1: u16 = 0xF004;
pub const REG_V3_RST_CTRL_0: u16 = 0xF00B;
pub const REG_V3_RST_CTRL_1: u16 = 0xF00C;
pub const V3_CLK_EN_1_VIDEO_MASK: u8 = 0x6F;
pub const V3_RST_CTRL_0_VIDEO_MASK: u8 = 0xF8;
pub const V3_RST_CTRL_1_VIDEO_MASK: u8 = 0x7B;

// V2 audio hardware rate counter
pub const REG_AUD_RATE_STS_V2: u16 = 0xF841;
pub const REG_AUD_RATE_HZ_V2: u16 = 0xF842;

// HDMI RX 32-bit LE register block (identical offsets on V2 and V3)
pub const RX_CLKMON_VAL: u16 = 0xE09C;
pub const RX_MUTE_CH01: u16 = 0xE0B0;
pub const RX_MUTE_CH2: u16 = 0xE0B4;
pub const RX_LINK_STS: u16 = 0xE0BC;
pub const RX_HDCP_STS: u16 = 0xE0FC;
pub const RX_TIM_HPER: u16 = 0xE148;
pub const RX_TIM_HTOT: u16 = 0xE14C;
pub const RX_TIM_VSC: u16 = 0xE15C;
pub const RX_TIM_VCNT: u16 = 0xE160;
pub const RX_TIM_VACT: u16 = 0xE168;
pub const RX_TIM_VTOT: u16 = 0xE170;
pub const RX_TIM_STS: u16 = 0xE180;
pub const RX_TIM_HACT_RAW: u16 = 0xE184;
pub const RX_TIM_HFP_RAW: u16 = 0xE188;
pub const RX_TIM_VACT_BLK: u16 = 0xE18C;
pub const RX_TIM_VSYNC: u16 = 0xE190;
pub const RX_TIM_VBACK: u16 = 0xE194;
pub const RX_TIM_HACT_BLK: u16 = 0xE198;
pub const RX_TIM_HFP_SYNC: u16 = 0xE19C;
pub const RX_AFIFO_STS: u16 = 0xE27C;
pub const RX_PKT_STS: u16 = 0xE360;
pub const RX_PKT_AUD_STS: u16 = 0xE364;
pub const RX_PKT_AUD_ACTIVE_BIT: u32 = 1 << 7;
pub const RX_PKT_VSI0: u16 = 0xE368;
pub const RX_PKT_GCP: u16 = 0xE380;
pub const RX_PKT_ACR_CTS: u16 = 0xE390;
pub const RX_PKT_ACR_N: u16 = 0xE394;
pub const RX_PKT_AVI_HDR: u16 = 0xE3A0;
pub const RX_PKT_AVI_DATA: u16 = 0xE3A4;
pub const RX_PKT_AIF0: u16 = 0xE3C8;
pub const RX_PKT_DRM_HDR: u16 = 0xE4C0;
pub const RX_PKT_DRM_LEN: usize = 32;

// V2 scaler, OTG, picture controls, and MJPEG
pub const REG_V2_SCALER_IN_W: u16 = 0xF604;
pub const REG_V2_OUT_WIDTH: u16 = 0xF606;
pub const REG_V2_SCALER_IN_H: u16 = 0xF60C;
pub const REG_V2_OUT_HEIGHT: u16 = 0xF60E;
pub const REG_V2_OTG_HTOTAL: u16 = 0xF622;
pub const REG_V2_OTG_VTOTAL: u16 = 0xF624;
pub const REG_V2_OTG_HSYNC: u16 = 0xF626;
pub const REG_V2_OTG_VSYNC: u16 = 0xF628;
pub const REG_V2_HSCALE: u16 = 0xF65B;
pub const REG_V2_VSCALE: u16 = 0xF65D;
pub const REG_V2_SCALE_WIN_W: u16 = 0xF660;
pub const REG_V2_SCALE_WIN_H: u16 = 0xF662;
pub const REG_V2_SHARPNESS: u16 = 0xF6B0;
pub const REG_V2_LUMA_PROC: u16 = 0xF6BE;
pub const REG_V2_CHROMA_PROC: u16 = 0xF6BF;
pub const REG_V2_BRIGHTNESS: u16 = 0xF6C0;
pub const REG_V2_CONTRAST: u16 = 0xF6C1;
pub const REG_V2_SATURATION: u16 = 0xF6C2;
pub const REG_V2_HUE: u16 = 0xF6C3;
pub const REG_V2_VIDEO_MUTE: u16 = 0xF6E9;
pub const REG_V2_MJPEG_BASE: u16 = 0xF800;
pub const V2_MJPEG_BLOCK_LEN: usize = 0x25;

// V3 scaler, OTG, picture controls, MJPEG, and OSD
pub const REG_V3_SCALER_IN_W: u16 = 0xF610;
pub const REG_V3_SCALER_IN_H: u16 = 0xF612;
pub const REG_V3_S1_OUT_W: u16 = 0xF614;
pub const REG_V3_S1_OUT_H: u16 = 0xF616;
pub const REG_V3_CAP_MODE: u16 = 0xF618;
pub const REG_V3_SCALE_WIN_W: u16 = 0xF622;
pub const REG_V3_S2_OUT_W: u16 = 0xF624;
pub const REG_V3_SCALE_WIN_H: u16 = 0xF626;
pub const REG_V3_S2_OUT_H: u16 = 0xF628;
pub const REG_V3_HSCALE: u16 = 0xF62E;
pub const REG_V3_VSCALE: u16 = 0xF630;
pub const REG_V3_S2_H_CTRL: u16 = 0xF632;
pub const REG_V3_S2_V_CTRL: u16 = 0xF633;
pub const V3_S2_DIRECT_SIZE_BIT: u8 = 0x80;
pub const V3_S2_BYPASS_BIT: u8 = 0x02;
pub const REG_V3_OUT_FMT_0: u16 = 0xF636;
pub const REG_V3_OUT_FMT_1: u16 = 0xF637;
pub const REG_V3_OTG_HTOTAL: u16 = 0xF638;
pub const REG_V3_OTG_VTOTAL: u16 = 0xF63A;
pub const REG_V3_OTG_HSYNC: u16 = 0xF63C;
pub const REG_V3_OTG_VSYNC: u16 = 0xF63E;
pub const REG_V3_SHARPNESS: u16 = 0xFC80;
pub const REG_V3_LUMA_PROC: u16 = 0xFC8E;
pub const REG_V3_CHROMA_PROC: u16 = 0xFC8F;
pub const REG_V3_BRIGHTNESS: u16 = 0xFC90;
pub const REG_V3_CONTRAST: u16 = 0xFC91;
pub const REG_V3_SATURATION: u16 = 0xFC92;
pub const REG_V3_HUE: u16 = 0xFC93;
pub const REG_V3_VIDEO_MUTE: u16 = 0xFCB9;
pub const REG_V3_MJPEG_BASE: u16 = 0xFE00;
pub const V3_MJPEG_BLOCK_LEN: usize = 0x2B;
pub const REG_V3_SDRAM_FILL_CTRL: u16 = 0xF120;

// Stock V3b OSD XDATA globals (valid only when fwdate_mark == 0x0B)
pub const FWDATE_MARK_Z6: u8 = 0x0B;
pub const REG_Z6_OSD_ROW_IDX: u16 = 0x28E1;
pub const REG_Z6_OSD_DELAY: u16 = 0x28E3;
pub const REG_Z6_OSD_AREA_W: u16 = 0x28E4;
pub const REG_Z6_OSD_AREA_H: u16 = 0x28E6;
pub const REG_Z6_OSD_STATE: u16 = 0x28E8;

// HDMI TX loop-out shell (MS2131 / MS2131S)
pub const REG_TX_STATUS: u16 = 0xFB02;
pub const REG_TX_DVI_MODE: u16 = 0xFB03;
pub const REG_TX_AVMUTE: u16 = 0xFB07;
pub const REG_TX_VID_FMT: u16 = 0xFB08;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfoBlock {
    pub fwdate_mark: u8,
    pub raw_date_bytes: [u8; 4],
    pub fw_build_date: Option<String>,
    pub mirrored_header: Option<HeaderInfo>,
}

impl InfoBlock {
    pub fn from_bytes(buf: &[u8; INFO_BLOCK_LEN]) -> Self {
        let fwdate_mark = buf[0];
        let raw_date_bytes = [buf[0], buf[1], buf[2], buf[3]];
        let year = buf[1];
        let month = buf[2];
        let day = buf[3];

        let fw_build_date =
            if year != 99 && year != 0xFF && (1..=12).contains(&month) && (1..=31).contains(&day) {
                Some(format!(
                    "{:04}-{:02}-{:02}",
                    2000u16 + u16::from(year),
                    month,
                    day
                ))
            } else {
                None
            };

        let mut hdr = [0u8; 48];
        hdr.copy_from_slice(&buf[0x10..0x40]);
        let mirrored_header = parse_header(&hdr).ok();

        Self {
            fwdate_mark,
            raw_date_bytes,
            fw_build_date,
            mirrored_header,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryMirror {
    pub ver: u8,
    pub seq: u8,
    pub flags_raw: u8,
    pub signal_present: bool,
    pub hdmi_flag: bool,
    pub av_muted: bool,
    pub video_running: bool,
    pub interlaced: bool,
    pub hsync_pos: bool,
    pub vsync_pos: bool,
    pub hdr_valid: bool,
    pub rx_state: u8,
    pub in_hactive: u16,
    pub in_vactive: u16,
    pub in_vfreq_x100: u16,
    pub in_pixclk_10k: u16,
    pub color_space: u8,
    pub color_depth_code: u8,
    pub pixel_repetition: u8,
    pub colorimetry: u8,
    pub vic: u8,
    pub avi_q_yq: u8,
    pub hdcp_encrypted: bool,
    pub gcp_avmute: bool,
    pub out_hactive: u16,
    pub out_vactive: u16,
    pub stream_fps: u8,
    pub cur_format: u8,
    pub hdr_eotf: u8,
    pub edid_fsm: u8,
    pub edid_override: bool,
    pub iec958_fs_code: u8,
    pub vsync_fps_last: u8,
    pub vsync_cnt: u32,
}

impl TelemetryMirror {
    pub const fn hdr_eotf_name(&self) -> &'static str {
        if !self.hdr_valid || self.hdr_eotf == 0xFF {
            return "none";
        }
        match self.hdr_eotf {
            0 => "sdr",
            1 => "hdr_gamma",
            2 => "pq_hdr10",
            3 => "hlg",
            _ => "unknown",
        }
    }

    pub const fn color_space_enum(&self) -> HdmiColorSpace {
        HdmiColorSpace::from_avi_y(self.color_space)
    }

    pub const fn color_depth_bpc(&self) -> u8 {
        match self.color_depth_code {
            0 => 8,
            1 => 10,
            2 => 12,
            3 => 16,
            _ => 8,
        }
    }

    pub const fn colorimetry_name(&self) -> &'static str {
        avi_colorimetry_name(self.colorimetry)
    }

    pub const fn rgb_quantization(&self) -> u8 {
        self.avi_q_yq & 0x03
    }

    pub const fn ycc_quantization(&self) -> u8 {
        (self.avi_q_yq >> 4) & 0x03
    }

    pub const fn quantization_name(&self) -> &'static str {
        avi_quantization_name(
            self.color_space_enum(),
            self.rgb_quantization(),
            self.ycc_quantization(),
        )
    }
}

/// Extended 32-byte open-firmware XRAM telemetry mirror (`0x1F40..0x1F5F`, magic `"T2"` v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryExt {
    pub ver: u8,
    pub raw_bypass_mode: u8,
    pub vsi_video_format: u8,
    pub vsi_hdmi_vic: u8,
    pub vsi_structure_3d: u8,
    pub avi_scan_info: u8,
    pub avi_aspect_ratio: u8,
    pub avi_it_content: u8,
    pub cable_present: bool,
    pub tmds_clk_10k: u16,
    pub lock_acq_cnt: u16,
    pub lock_loss_cnt: u16,
    pub sig_loss_cnt: u16,
    pub clk_chg_cnt: u16,
    pub hdr_metadata_id: u8,
    pub hdr_max_display_mastering_lum: u16,
    pub hdr_min_display_mastering_lum: u16,
    pub hdr_max_cll: u16,
    pub hdr_max_fall: u16,
    pub aif_channels: Option<u8>,
    pub acr_active: bool,
    pub acr_n: u32,
    pub acr_cts: u32,
    pub cfg_nosig_hold: bool,
    pub cfg_sharpness: bool,
    pub cfg_edid_fallback: bool,
    pub cfg_deinterlace_bypass: bool,
    pub dv_capable: bool,
    pub dv_active: bool,
    pub dv_low_latency: bool,
}

impl TelemetryExt {
    pub const fn dv_mode_name(&self) -> Option<&'static str> {
        if !self.dv_capable || !self.dv_active {
            None
        } else if self.dv_low_latency {
            Some("lldv")
        } else {
            Some("standard")
        }
    }

    pub const fn vsi_info(&self) -> VsiInfo {
        match self.vsi_video_format {
            1 => VsiInfo {
                video_format: VsiVideoFormat::Extended4k,
                hdmi_vic: Some(self.vsi_hdmi_vic),
                structure_3d: None,
            },
            2 => VsiInfo {
                video_format: VsiVideoFormat::Stereo3d,
                hdmi_vic: None,
                structure_3d: Some(self.vsi_structure_3d),
            },
            _ => VsiInfo {
                video_format: VsiVideoFormat::None,
                hdmi_vic: None,
                structure_3d: None,
            },
        }
    }

    pub const fn tmds_clock_hz(&self) -> u32 {
        (self.tmds_clk_10k as u32) * 10_000
    }

    pub const fn measured_acr_rate_hz(&self) -> Option<u32> {
        if !self.acr_active || self.tmds_clk_10k == 0 || self.acr_n == 0 || self.acr_cts == 0 {
            return None;
        }
        let hz = ((self.tmds_clk_10k as u64) * 10_000 * (self.acr_n as u64))
            / (128u64 * (self.acr_cts as u64));
        if hz >= 28_000 && hz <= 210_000 {
            Some(hz as u32)
        } else {
            None
        }
    }
}

/// Decode the extended 32-byte open-firmware XRAM telemetry mirror (`0x1F40..0x1F5F`).
///
/// Returns `None` if magic (`"T2"`) or version (`1`) does not match (e.g. stock or older firmware).
pub const fn decode_telemetry_ext(buf: &[u8; XRAM_TELEMETRY_EXT_LEN]) -> Option<TelemetryExt> {
    if buf[0] != TELEMETRY_EXT_MAGIC[0]
        || buf[1] != TELEMETRY_EXT_MAGIC[1]
        || buf[2] != TELEMETRY_EXT_VER
    {
        return None;
    }

    let vsi_raw = buf[0x03];
    let avi_ext = buf[0x05];
    let hdr_aif = buf[0x16];
    let cfg_bits = buf[0x17];
    let cc = (hdr_aif >> 4) & 0x07;
    let aif_channels = if cc == 0 { None } else { Some(cc + 1) };
    let acr_n = (buf[0x18] as u32) | ((buf[0x19] as u32) << 8) | ((buf[0x1A] as u32) << 16);
    let acr_cts = (buf[0x1B] as u32) | ((buf[0x1C] as u32) << 8) | ((buf[0x1D] as u32) << 16);
    let dv_capable = (cfg_bits & 0x80) != 0;
    let dv_active = dv_capable && (cfg_bits & 0x10) != 0;
    let dv_low_latency = dv_active && (cfg_bits & 0x20) != 0;

    Some(TelemetryExt {
        ver: buf[0x02],
        raw_bypass_mode: vsi_raw & 0x03,
        vsi_video_format: (vsi_raw >> 2) & 0x03,
        vsi_hdmi_vic: buf[0x04],
        vsi_structure_3d: (vsi_raw >> 4) & 0x0F,
        avi_scan_info: avi_ext & 0x03,
        avi_aspect_ratio: (avi_ext >> 2) & 0x03,
        avi_it_content: (avi_ext >> 4) & 0x07,
        cable_present: (avi_ext & 0x80) != 0,
        tmds_clk_10k: u16::from_le_bytes([buf[0x06], buf[0x07]]),
        lock_acq_cnt: u16::from_le_bytes([buf[0x08], buf[0x09]]),
        lock_loss_cnt: u16::from_le_bytes([buf[0x0A], buf[0x0B]]),
        sig_loss_cnt: u16::from_le_bytes([buf[0x0C], buf[0x0D]]),
        hdr_max_display_mastering_lum: u16::from_le_bytes([buf[0x0E], buf[0x0F]]),
        hdr_min_display_mastering_lum: u16::from_le_bytes([buf[0x10], buf[0x11]]),
        hdr_max_cll: u16::from_le_bytes([buf[0x12], buf[0x13]]),
        hdr_max_fall: u16::from_le_bytes([buf[0x14], buf[0x15]]),
        hdr_metadata_id: hdr_aif & 0x07,
        aif_channels,
        acr_active: (hdr_aif & 0x80) != 0,
        acr_n: acr_n & 0x000F_FFFF,
        acr_cts: acr_cts & 0x000F_FFFF,
        cfg_nosig_hold: (cfg_bits & 0x01) != 0,
        cfg_sharpness: (cfg_bits & 0x02) != 0,
        cfg_edid_fallback: (cfg_bits & 0x04) != 0,
        cfg_deinterlace_bypass: (cfg_bits & 0x08) != 0,
        dv_capable,
        dv_active,
        dv_low_latency,
        clk_chg_cnt: u16::from_le_bytes([buf[0x1E], buf[0x1F]]),
    })
}

/// Decode the 32-byte open-firmware XRAM telemetry mirror read from `0x1F20..0x1F3F`.
///
/// Returns `None` if magic (`"TM"`) or version (`1`) does not match (e.g. stock firmware).
pub const fn decode_telemetry_mirror(buf: &[u8; XRAM_TELEMETRY_LEN]) -> Option<TelemetryMirror> {
    if buf[0] != TELEMETRY_MAGIC[0] || buf[1] != TELEMETRY_MAGIC[1] || buf[2] != TELEMETRY_VER {
        return None;
    }

    let flags_raw = buf[0x04];
    let cs_cd = buf[0x0E];
    let avi_q_hdcp = buf[0x11];
    let edid_state = buf[0x19];

    Some(TelemetryMirror {
        ver: buf[0x02],
        seq: buf[0x03],
        flags_raw,
        signal_present: (flags_raw & 0x01) != 0,
        hdmi_flag: (flags_raw & 0x02) != 0,
        av_muted: (flags_raw & 0x04) != 0,
        video_running: (flags_raw & 0x08) != 0,
        interlaced: (flags_raw & 0x10) != 0,
        hsync_pos: (flags_raw & 0x20) != 0,
        vsync_pos: (flags_raw & 0x40) != 0,
        hdr_valid: (flags_raw & 0x80) != 0,
        rx_state: buf[0x05],
        in_hactive: u16::from_le_bytes([buf[0x06], buf[0x07]]),
        in_vactive: u16::from_le_bytes([buf[0x08], buf[0x09]]),
        in_vfreq_x100: u16::from_le_bytes([buf[0x0A], buf[0x0B]]),
        in_pixclk_10k: u16::from_le_bytes([buf[0x0C], buf[0x0D]]),
        color_space: cs_cd & 0x03,
        color_depth_code: (cs_cd >> 2) & 0x03,
        pixel_repetition: (cs_cd >> 4) & 0x0F,
        colorimetry: buf[0x0F],
        vic: buf[0x10],
        avi_q_yq: avi_q_hdcp & 0x33,
        hdcp_encrypted: (avi_q_hdcp & 0x40) != 0,
        gcp_avmute: (avi_q_hdcp & 0x80) != 0,
        out_hactive: u16::from_le_bytes([buf[0x12], buf[0x13]]),
        out_vactive: u16::from_le_bytes([buf[0x14], buf[0x15]]),
        stream_fps: buf[0x16],
        cur_format: buf[0x17],
        hdr_eotf: buf[0x18],
        edid_fsm: edid_state & 0x7F,
        edid_override: (edid_state & 0x80) != 0,
        iec958_fs_code: buf[0x1A],
        vsync_fps_last: buf[0x1B],
        vsync_cnt: u32::from_le_bytes([buf[0x1C], buf[0x1D], buf[0x1E], buf[0x1F]]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_block_decodes_date_and_mirrored_header() {
        let mut buf = [0xFFu8; 64];
        buf[0..4].copy_from_slice(&[0x01, 0x19, 0x08, 0x1A]); // 2025-08-26
        buf[0x10..0x20].copy_from_slice(&[
            0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 0x14, 0x19,
            0x08, 0x1A,
        ]);

        let info = InfoBlock::from_bytes(&buf);
        assert_eq!(info.fwdate_mark, 0x01);
        assert_eq!(info.fw_build_date.as_deref(), Some("2025-08-26"));
        let hdr = info.mirrored_header.expect("mirrored header");
        assert_eq!(hdr.code_len_field, 0x8000);
        assert_eq!(hdr.build_stamp.to_string(), "2025-08-26");
    }

    #[test]
    fn telemetry_mirror_decodes_exact_le_layout_and_rejects_stock() {
        assert_eq!(decode_telemetry_mirror(&[0u8; XRAM_TELEMETRY_LEN]), None);

        let mut bad_ver = [0u8; XRAM_TELEMETRY_LEN];
        bad_ver[0..2].copy_from_slice(&TELEMETRY_MAGIC);
        bad_ver[2] = 2;
        assert_eq!(decode_telemetry_mirror(&bad_ver), None);

        let mut buf = [0u8; XRAM_TELEMETRY_LEN];
        buf[0x00..0x02].copy_from_slice(&TELEMETRY_MAGIC);
        buf[0x02] = TELEMETRY_VER;
        buf[0x03] = 42;
        // signal_present | hdmi_flag | video_running | hsync_pos | vsync_pos | hdr_valid
        buf[0x04] = 0x01 | 0x02 | 0x08 | 0x20 | 0x40 | 0x80;
        buf[0x05] = 4;
        buf[0x06..0x08].copy_from_slice(&1920u16.to_le_bytes());
        buf[0x08..0x0A].copy_from_slice(&1080u16.to_le_bytes());
        buf[0x0A..0x0C].copy_from_slice(&5994u16.to_le_bytes());
        buf[0x0C..0x0E].copy_from_slice(&14850u16.to_le_bytes());
        // cs=2 (YCbCr444), cd=1 (10-bit), clk_rpt=1
        buf[0x0E] = 2 | (1 << 2) | (1 << 4);
        buf[0x0F] = 6;
        buf[0x10] = 16;
        buf[0x11] = 0x21;
        buf[0x12..0x14].copy_from_slice(&1280u16.to_le_bytes());
        buf[0x14..0x16].copy_from_slice(&720u16.to_le_bytes());
        buf[0x16] = 60;
        buf[0x17] = 1;
        buf[0x18] = 2; // PQ / HDR10
        buf[0x19] = 0x80 | 3; // edid_override=true, edid_fsm=3
        buf[0x1A] = 0x02;
        buf[0x1B] = 60;
        buf[0x1C..0x20].copy_from_slice(&0x0102_0304u32.to_le_bytes());

        let tm = decode_telemetry_mirror(&buf).expect("valid telemetry mirror");
        assert_eq!(tm.ver, 1);
        assert_eq!(tm.seq, 42);
        assert!(tm.signal_present);
        assert!(tm.hdmi_flag);
        assert!(!tm.av_muted);
        assert!(tm.video_running);
        assert!(!tm.interlaced);
        assert!(tm.hsync_pos);
        assert!(tm.vsync_pos);
        assert!(tm.hdr_valid);
        assert_eq!(tm.rx_state, 4);
        assert_eq!(tm.in_hactive, 1920);
        assert_eq!(tm.in_vactive, 1080);
        assert_eq!(tm.in_vfreq_x100, 5994);
        assert_eq!(tm.in_pixclk_10k, 14850);
        assert_eq!(tm.color_space, 2);
        assert_eq!(tm.color_depth_code, 1);
        assert_eq!(tm.pixel_repetition, 1);
        assert_eq!(tm.colorimetry, 6);
        assert_eq!(tm.vic, 16);
        assert_eq!(tm.avi_q_yq, 0x21);
        assert!(!tm.hdcp_encrypted);
        assert!(!tm.gcp_avmute);
        assert_eq!(tm.out_hactive, 1280);
        assert_eq!(tm.out_vactive, 720);
        assert_eq!(tm.stream_fps, 60);
        assert_eq!(tm.cur_format, 1);
        assert_eq!(tm.hdr_eotf, 2);
        assert_eq!(tm.hdr_eotf_name(), "pq_hdr10");
        assert_eq!(tm.edid_fsm, 3);
        assert!(tm.edid_override);
        assert_eq!(tm.iec958_fs_code, 0x02);
        assert_eq!(tm.vsync_fps_last, 60);
        assert_eq!(tm.vsync_cnt, 0x0102_0304);

        buf[0x18] = 0xFF;
        assert_eq!(
            decode_telemetry_mirror(&buf).unwrap().hdr_eotf_name(),
            "none"
        );
        buf[0x18] = 3;
        assert_eq!(
            decode_telemetry_mirror(&buf).unwrap().hdr_eotf_name(),
            "hlg"
        );
        buf[0x04] &= !0x80;
        assert_eq!(
            decode_telemetry_mirror(&buf).unwrap().hdr_eotf_name(),
            "none"
        );
    }

    #[test]
    fn telemetry_mirror_masks_avi_q_yq_and_decodes_hdcp_and_gcp_avmute() {
        let mut buf = [0u8; XRAM_TELEMETRY_LEN];
        buf[0x00..0x02].copy_from_slice(&TELEMETRY_MAGIC);
        buf[0x02] = TELEMETRY_VER;

        buf[0x11] = 0x40 | 0x21;
        let tm_hdcp = decode_telemetry_mirror(&buf).unwrap();
        assert_eq!(tm_hdcp.avi_q_yq, 0x21);
        assert!(tm_hdcp.hdcp_encrypted);
        assert!(!tm_hdcp.gcp_avmute);

        buf[0x11] = 0x80 | 0x1E;
        let tm_avm = decode_telemetry_mirror(&buf).unwrap();
        assert_eq!(tm_avm.avi_q_yq, 0x12);
        assert!(!tm_avm.hdcp_encrypted);
        assert!(tm_avm.gcp_avmute);

        buf[0x11] = 0xFF;
        let tm_both = decode_telemetry_mirror(&buf).unwrap();
        assert_eq!(tm_both.avi_q_yq, 0x33);
        assert!(tm_both.hdcp_encrypted);
        assert!(tm_both.gcp_avmute);
    }

    #[test]
    fn telemetry_ext_decodes_vsi_hdr_acr_and_stability_counters() {
        assert_eq!(decode_telemetry_ext(&[0u8; XRAM_TELEMETRY_EXT_LEN]), None);

        let mut bad_ver = [0u8; XRAM_TELEMETRY_EXT_LEN];
        bad_ver[0..2].copy_from_slice(&TELEMETRY_EXT_MAGIC);
        bad_ver[2] = 2;
        assert_eq!(decode_telemetry_ext(&bad_ver), None);

        let mut buf = [0u8; XRAM_TELEMETRY_EXT_LEN];
        buf[0..2].copy_from_slice(&TELEMETRY_EXT_MAGIC);
        buf[2] = TELEMETRY_EXT_VER;
        // raw_bypass=3, vsi_video_format=1 (4K), structure_3d=0
        buf[0x03] = 3 | (1 << 2);
        buf[0x04] = 1; // 3840x2160@30Hz
        // scan=2 (Underscan), aspect=2 (16:9), itc=4 (Game), cable_present=true
        buf[0x05] = 2 | (2 << 2) | (4 << 4) | 0x80;
        buf[0x06..0x08].copy_from_slice(&14850u16.to_le_bytes()); // 148.50 MHz TMDS
        buf[0x08..0x0A].copy_from_slice(&5u16.to_le_bytes()); // lock_acq_cnt
        buf[0x0A..0x0C].copy_from_slice(&2u16.to_le_bytes()); // lock_loss_cnt
        buf[0x0C..0x0E].copy_from_slice(&1u16.to_le_bytes()); // sig_loss_cnt
        buf[0x0E..0x10].copy_from_slice(&1000u16.to_le_bytes()); // max mastering
        buf[0x10..0x12].copy_from_slice(&50u16.to_le_bytes()); // min mastering
        buf[0x12..0x14].copy_from_slice(&1000u16.to_le_bytes()); // MaxCLL
        buf[0x14..0x16].copy_from_slice(&400u16.to_le_bytes()); // MaxFALL
        buf[0x16] = 0x80 | (5 << 4); // acr_active=1, cc=5 -> 6ch, metadata_id=0
        buf[0x17] = 0x01 | 0x04 | 0x08; // nosig_hold, edid_fallback, deint_bypass
        let acr_n: u32 = 6144;
        let acr_cts: u32 = 148_500;
        buf[0x18..0x1B].copy_from_slice(&acr_n.to_le_bytes()[..3]);
        buf[0x1B..0x1E].copy_from_slice(&acr_cts.to_le_bytes()[..3]);
        buf[0x1E..0x20].copy_from_slice(&3u16.to_le_bytes()); // clk_chg_cnt

        let ext = decode_telemetry_ext(&buf).expect("valid T2 mirror");
        assert_eq!(ext.raw_bypass_mode, 3);
        assert_eq!(ext.vsi_info().video_format, VsiVideoFormat::Extended4k);
        assert_eq!(ext.vsi_info().hdmi_vic_name(), Some("3840x2160@30Hz"));
        assert_eq!(ext.avi_scan_info, 2);
        assert_eq!(ext.avi_aspect_ratio, 2);
        assert_eq!(ext.avi_it_content, 4);
        assert!(ext.cable_present);
        assert_eq!(ext.tmds_clk_10k, 14850);
        assert_eq!(ext.tmds_clock_hz(), 148_500_000);
        assert_eq!(ext.lock_acq_cnt, 5);
        assert_eq!(ext.lock_loss_cnt, 2);
        assert_eq!(ext.sig_loss_cnt, 1);
        assert_eq!(ext.clk_chg_cnt, 3);
        assert_eq!(ext.hdr_max_display_mastering_lum, 1000);
        assert_eq!(ext.hdr_min_display_mastering_lum, 50);
        assert_eq!(ext.hdr_max_cll, 1000);
        assert_eq!(ext.hdr_max_fall, 400);
        assert_eq!(ext.aif_channels, Some(6));
        assert!(ext.acr_active);
        assert_eq!(ext.acr_n, 6144);
        assert_eq!(ext.acr_cts, 148_500);
        assert_eq!(ext.measured_acr_rate_hz(), Some(48_000));
        assert!(ext.cfg_nosig_hold);
        assert!(!ext.cfg_sharpness);
        assert!(ext.cfg_edid_fallback);
        assert!(ext.cfg_deinterlace_bypass);
        assert!(!ext.dv_capable);
        assert!(!ext.dv_active);
        assert!(!ext.dv_low_latency);
        assert_eq!(ext.dv_mode_name(), None);

        // Older T2 v1 with bit 7 == 0 ignores stray bits 4/5
        buf[0x17] = 0x30;
        let legacy = decode_telemetry_ext(&buf).unwrap();
        assert!(!legacy.dv_capable);
        assert!(!legacy.dv_active);
        assert!(!legacy.dv_low_latency);
        assert_eq!(legacy.dv_mode_name(), None);

        // DV capable, inactive
        buf[0x17] = 0x80;
        let cap = decode_telemetry_ext(&buf).unwrap();
        assert!(cap.dv_capable);
        assert!(!cap.dv_active);
        assert!(!cap.dv_low_latency);
        assert_eq!(cap.dv_mode_name(), None);

        // Standard Dolby Vision (0x90)
        buf[0x17] = 0x90;
        let std_dv = decode_telemetry_ext(&buf).unwrap();
        assert!(std_dv.dv_capable);
        assert!(std_dv.dv_active);
        assert!(!std_dv.dv_low_latency);
        assert_eq!(std_dv.dv_mode_name(), Some("standard"));

        // Low-Latency Dolby Vision (0xB0)
        buf[0x17] = 0xB0;
        let lldv = decode_telemetry_ext(&buf).unwrap();
        assert!(lldv.dv_capable);
        assert!(lldv.dv_active);
        assert!(lldv.dv_low_latency);
        assert_eq!(lldv.dv_mode_name(), Some("lldv"));

        // LLDV bit without DV active bit -> dv_low_latency stays false
        buf[0x17] = 0xA0;
        let stray_ll = decode_telemetry_ext(&buf).unwrap();
        assert!(stray_ll.dv_capable);
        assert!(!stray_ll.dv_active);
        assert!(!stray_ll.dv_low_latency);
        assert_eq!(stray_ll.dv_mode_name(), None);
    }
}
