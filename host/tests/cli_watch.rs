// SPDX-License-Identifier: GPL-2.0-only

#![cfg(feature = "cli")]
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::process::Command;

use ms213xtool::chip::{ChipError, Device, TelemetryExt, TelemetryMirror, TelemetrySnapshot};
use ms213xtool::hid::{DeviceInfo, MockOpenCfg, MockTransport, Transport, TransportError};
use ms213xtool::proto::audio::{IEC958_FS_48000, IEC958_FS_96000};
use ms213xtool::proto::cfg::{CAP_HDMI_TX, CAP_S_SERIES, MscfBody, TARGET_MS2131S};
use ms213xtool::proto::chip::ChipModel;
use ms213xtool::proto::regs::{
    TELEMETRY_EXT_MAGIC, TELEMETRY_EXT_VER, TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_TELEMETRY_BASE,
    XRAM_TELEMETRY_EXT_LEN, XRAM_TELEMETRY_LEN,
};
use ms213xtool::proto::wire::{
    FEATURE_REPORT_LEN, Framing, OP_READ_DATA, is_allowed_readonly_opcode,
    is_strictly_readonly_report,
};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_ms213xtool")
}

fn encode_snapshot_bytes(snap: &TelemetrySnapshot) -> [u8; 64] {
    let mut raw = [0u8; 64];
    let tm = &snap.mirror;
    raw[0x00..0x02].copy_from_slice(&TELEMETRY_MAGIC);
    raw[0x02] = tm.ver;
    raw[0x03] = tm.seq;
    let mut flags = 0u8;
    if tm.signal_present {
        flags |= 0x01;
    }
    if tm.hdmi_flag {
        flags |= 0x02;
    }
    if tm.av_muted {
        flags |= 0x04;
    }
    if tm.video_running {
        flags |= 0x08;
    }
    if tm.interlaced {
        flags |= 0x10;
    }
    if tm.hsync_pos {
        flags |= 0x20;
    }
    if tm.vsync_pos {
        flags |= 0x40;
    }
    if tm.hdr_valid {
        flags |= 0x80;
    }
    raw[0x04] = flags;
    raw[0x05] = tm.rx_state;
    raw[0x06..0x08].copy_from_slice(&tm.in_hactive.to_le_bytes());
    raw[0x08..0x0A].copy_from_slice(&tm.in_vactive.to_le_bytes());
    raw[0x0A..0x0C].copy_from_slice(&tm.in_vfreq_x100.to_le_bytes());
    raw[0x0C..0x0E].copy_from_slice(&tm.in_pixclk_10k.to_le_bytes());
    raw[0x0E] = (tm.color_space & 0x03)
        | ((tm.color_depth_code & 0x03) << 2)
        | ((tm.pixel_repetition & 0x0F) << 4);
    raw[0x0F] = tm.colorimetry;
    raw[0x10] = tm.vic;
    raw[0x11] = (tm.avi_q_yq & 0x33)
        | if tm.hdcp_encrypted { 0x40 } else { 0 }
        | if tm.gcp_avmute { 0x80 } else { 0 };
    raw[0x12..0x14].copy_from_slice(&tm.out_hactive.to_le_bytes());
    raw[0x14..0x16].copy_from_slice(&tm.out_vactive.to_le_bytes());
    raw[0x16] = tm.stream_fps;
    raw[0x17] = tm.cur_format;
    raw[0x18] = tm.hdr_eotf;
    raw[0x19] = (tm.edid_fsm & 0x7F) | if tm.edid_override { 0x80 } else { 0 };
    raw[0x1A] = tm.iec958_fs_code;
    raw[0x1B] = tm.vsync_fps_last;
    raw[0x1C..0x20].copy_from_slice(&tm.vsync_cnt.to_le_bytes());

    if let Some(ext) = snap.ext {
        let t2 = &mut raw[XRAM_TELEMETRY_LEN..XRAM_TELEMETRY_LEN + XRAM_TELEMETRY_EXT_LEN];
        t2[0..2].copy_from_slice(&TELEMETRY_EXT_MAGIC);
        t2[2] = ext.ver;
        t2[3] = (ext.raw_bypass_mode & 0x03)
            | ((ext.vsi_video_format & 0x03) << 2)
            | ((ext.vsi_structure_3d & 0x0F) << 4);
        t2[4] = ext.vsi_hdmi_vic;
        t2[5] = (ext.avi_scan_info & 0x03)
            | ((ext.avi_aspect_ratio & 0x03) << 2)
            | ((ext.avi_it_content & 0x07) << 4)
            | if ext.cable_present { 0x80 } else { 0 };
        t2[6..8].copy_from_slice(&ext.tmds_clk_10k.to_le_bytes());
        t2[8..10].copy_from_slice(&ext.lock_acq_cnt.to_le_bytes());
        t2[10..12].copy_from_slice(&ext.lock_loss_cnt.to_le_bytes());
        t2[12..14].copy_from_slice(&ext.sig_loss_cnt.to_le_bytes());
        t2[14..16].copy_from_slice(&ext.hdr_max_display_mastering_lum.to_le_bytes());
        t2[16..18].copy_from_slice(&ext.hdr_min_display_mastering_lum.to_le_bytes());
        t2[18..20].copy_from_slice(&ext.hdr_max_cll.to_le_bytes());
        t2[20..22].copy_from_slice(&ext.hdr_max_fall.to_le_bytes());
        let cc = ext.aif_channels.map_or(0u8, |c| c.saturating_sub(1) & 0x07);
        t2[22] = (ext.hdr_metadata_id & 0x07) | (cc << 4) | if ext.acr_active { 0x80 } else { 0 };
        t2[23] = u8::from(ext.cfg_nosig_hold)
            | (u8::from(ext.cfg_sharpness) << 1)
            | (u8::from(ext.cfg_edid_fallback) << 2)
            | (u8::from(ext.cfg_deinterlace_bypass) << 3)
            | (u8::from(ext.dv_active) << 4)
            | (u8::from(ext.dv_low_latency) << 5)
            | (u8::from(ext.dv_capable) << 7);
        t2[24..27].copy_from_slice(&ext.acr_n.to_le_bytes()[..3]);
        t2[27..30].copy_from_slice(&ext.acr_cts.to_le_bytes()[..3]);
        t2[30..32].copy_from_slice(&ext.clk_chg_cnt.to_le_bytes());
    }
    raw
}

fn base_snapshot(signal_present: bool) -> TelemetrySnapshot {
    TelemetrySnapshot {
        mirror: TelemetryMirror {
            ver: TELEMETRY_VER,
            seq: 1,
            flags_raw: if signal_present { 0x0B } else { 0x08 },
            signal_present,
            hdmi_flag: signal_present,
            av_muted: false,
            video_running: true,
            interlaced: false,
            hsync_pos: true,
            vsync_pos: true,
            hdr_valid: false,
            rx_state: if signal_present { 4 } else { 0 },
            in_hactive: if signal_present { 1920 } else { 0 },
            in_vactive: if signal_present { 1080 } else { 0 },
            in_vfreq_x100: if signal_present { 6000 } else { 0 },
            in_pixclk_10k: if signal_present { 14850 } else { 0 },
            color_space: 0,
            color_depth_code: 0,
            pixel_repetition: 0,
            colorimetry: if signal_present { 2 } else { 0 },
            vic: if signal_present { 16 } else { 0 },
            avi_q_yq: if signal_present { 0x02 } else { 0 },
            hdcp_encrypted: false,
            gcp_avmute: false,
            out_hactive: 1920,
            out_vactive: 1080,
            stream_fps: 60,
            cur_format: 1,
            hdr_eotf: 0xFF,
            edid_fsm: 3,
            edid_override: false,
            iec958_fs_code: IEC958_FS_48000,
            vsync_fps_last: 60,
            vsync_cnt: 10,
        },
        ext: Some(TelemetryExt {
            ver: TELEMETRY_EXT_VER,
            raw_bypass_mode: 0,
            vsi_video_format: 0,
            vsi_hdmi_vic: 0,
            vsi_structure_3d: 0,
            avi_scan_info: 0,
            avi_aspect_ratio: 2,
            avi_it_content: 0,
            cable_present: signal_present,
            tmds_clk_10k: if signal_present { 14850 } else { 0 },
            lock_acq_cnt: 1,
            lock_loss_cnt: 0,
            sig_loss_cnt: 0,
            clk_chg_cnt: 0,
            hdr_metadata_id: 0,
            hdr_max_display_mastering_lum: 0,
            hdr_min_display_mastering_lum: 0,
            hdr_max_cll: 0,
            hdr_max_fall: 0,
            aif_channels: if signal_present { Some(2) } else { None },
            acr_active: signal_present,
            acr_n: if signal_present { 6144 } else { 0 },
            acr_cts: if signal_present { 148_500 } else { 0 },
            cfg_nosig_hold: false,
            cfg_sharpness: false,
            cfg_edid_fallback: false,
            cfg_deinterlace_bypass: false,
            dv_capable: true,
            dv_active: false,
            dv_low_latency: false,
        }),
    }
}

struct SequenceMockTransport {
    inner: MockTransport,
    frames: VecDeque<[u8; 64]>,
}

impl SequenceMockTransport {
    fn new(inner: MockTransport, frames: Vec<[u8; 64]>) -> Self {
        Self {
            inner,
            frames: VecDeque::from(frames),
        }
    }
}

impl Transport for SequenceMockTransport {
    fn framing(&self) -> Framing {
        self.inner.framing()
    }

    fn has_bulk_report3(&self) -> bool {
        self.inner.has_bulk_report3()
    }

    fn device_info(&self) -> &DeviceInfo {
        self.inner.device_info()
    }

    fn xfer8(
        &mut self,
        report: &[u8; FEATURE_REPORT_LEN],
    ) -> Result<[u8; FEATURE_REPORT_LEN], TransportError> {
        let cmd_off = usize::from(self.framing() == Framing::NumberedReport1);
        if report[cmd_off] == OP_READ_DATA {
            let addr = u16::from_be_bytes([report[cmd_off + 1], report[cmd_off + 2]]);
            if addr == XRAM_TELEMETRY_BASE {
                if let Some(frame) = self.frames.pop_front() {
                    let base = usize::from(XRAM_TELEMETRY_BASE);
                    self.inner.xdata_mut()[base..base + 64].copy_from_slice(&frame);
                }
            }
        }
        self.inner.xfer8(report)
    }
}

#[test]
fn cli_watch_help_and_argument_validation() {
    let help = Command::new(bin_path())
        .args(["watch", "--help"])
        .output()
        .expect("run ms213xtool watch --help");
    assert!(help.status.success());
    let help_txt = String::from_utf8(help.stdout).unwrap();
    for expected in ["--interval", "--exec", "--count", "--json", "--port"] {
        assert!(
            help_txt.contains(expected),
            "watch --help missing {expected}"
        );
    }

    for bad_interval in ["0", "19", "60001", "not-a-number"] {
        let out = Command::new(bin_path())
            .args(["watch", "--interval", bad_interval])
            .output()
            .expect("run ms213xtool watch --interval <bad>");
        assert_eq!(out.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--interval must be between 20 and 60000 ms"),
            "unexpected stderr for {bad_interval}: {stderr}"
        );
    }

    for bad_count in ["0", "abc"] {
        let out = Command::new(bin_path())
            .args(["watch", "--count", bad_count])
            .output()
            .expect("run ms213xtool watch --count <bad>");
        assert_eq!(out.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--count must be >= 1"),
            "unexpected stderr for {bad_count}: {stderr}"
        );
    }

    let missing = Command::new(bin_path())
        .args(["watch", "--serial", "NONEXISTENT_WATCH_9999"])
        .output()
        .expect("run ms213xtool watch with nonexistent serial");
    assert_eq!(missing.status.code(), Some(3));
}

#[test]
fn mock_transport_sequence_reads_readonly_snapshots_and_rejects_v1_and_stock() {
    let cfg = MockOpenCfg::new(
        TARGET_MS2131S,
        CAP_HDMI_TX | CAP_S_SERIES,
        0,
        6,
        &MscfBody::default(),
    );
    let inner = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);

    let f0 = base_snapshot(false);
    let mut f1 = base_snapshot(true);
    f1.mirror.seq = 2;
    let mut f2 = f1;
    f2.mirror.seq = 3;
    f2.mirror.hdr_valid = true;
    f2.mirror.hdr_eotf = 2;
    f2.mirror.color_depth_code = 1;
    f2.mirror.colorimetry = 9;
    f2.ext.as_mut().unwrap().hdr_max_cll = 1000;
    f2.ext.as_mut().unwrap().hdr_max_fall = 400;
    let mut f3 = f2;
    f3.mirror.seq = 4;
    f3.mirror.iec958_fs_code = IEC958_FS_96000;
    f3.ext.as_mut().unwrap().aif_channels = Some(6);
    let mut f4 = f3;
    f4.mirror.seq = 5;
    f4.ext.as_mut().unwrap().dv_active = true;
    f4.ext.as_mut().unwrap().dv_low_latency = true;
    let f5 = base_snapshot(false);

    let tr = SequenceMockTransport::new(
        inner,
        vec![
            encode_snapshot_bytes(&f0),
            encode_snapshot_bytes(&f1),
            encode_snapshot_bytes(&f2),
            encode_snapshot_bytes(&f3),
            encode_snapshot_bytes(&f4),
            encode_snapshot_bytes(&f5),
        ],
    );
    let mut dev = Device::probe(tr).unwrap();

    let s0 = dev.read_telemetry_snapshot().unwrap();
    assert!(!s0.mirror.signal_present);
    let s1 = dev.read_telemetry_snapshot().unwrap();
    assert!(s1.mirror.signal_present);
    assert_eq!(s1.mirror.in_hactive, 1920);
    let s2 = dev.read_telemetry_snapshot().unwrap();
    assert!(s2.mirror.hdr_valid);
    assert_eq!(s2.mirror.hdr_eotf_name(), "pq_hdr10");
    assert_eq!(s2.ext.unwrap().hdr_max_cll, 1000);
    let s3 = dev.read_telemetry_snapshot().unwrap();
    assert_eq!(s3.mirror.iec958_fs_code, IEC958_FS_96000);
    assert_eq!(s3.ext.unwrap().aif_channels, Some(6));
    let s4 = dev.read_telemetry_snapshot().unwrap();
    let s4_ext = s4.ext.unwrap();
    assert!(s4_ext.dv_capable);
    assert!(s4_ext.dv_active);
    assert!(s4_ext.dv_low_latency);
    assert_eq!(s4_ext.dv_mode_name(), Some("lldv"));
    let s5 = dev.read_telemetry_snapshot().unwrap();
    assert!(!s5.mirror.signal_present);

    for rep in dev.transport().inner.tx_log() {
        let op = rep[1];
        assert!(
            is_allowed_readonly_opcode(op) && is_strictly_readonly_report(rep),
            "non-readonly HID report sent during telemetry snapshot sequence: {rep:02X?}"
        );
    }

    let mut v1_dev = Device::probe(MockTransport::for_model(ChipModel::Ms2109)).unwrap();
    assert!(matches!(
        v1_dev.read_telemetry_snapshot(),
        Err(ChipError::Unsupported(_))
    ));

    let mut stock_dev = Device::probe(MockTransport::for_model(ChipModel::Ms2131s)).unwrap();
    assert!(matches!(
        stock_dev.read_telemetry_snapshot(),
        Err(ChipError::Unsupported(_))
    ));
}
