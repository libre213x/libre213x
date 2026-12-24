// SPDX-License-Identifier: GPL-2.0-only

//! Edge-triggered telemetry watcher (`ms213xtool watch`) with NDJSON and `--exec` hooks.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use ms213xtool::chip::{ChipError, Device, TelemetryMirror, TelemetrySnapshot};
use ms213xtool::hid::{DeviceSelector, Transport, UnifiedTransport};
use ms213xtool::proto::audio::{
    IEC958_FS_32000, IEC958_FS_44100, IEC958_FS_48000, IEC958_FS_88200, IEC958_FS_96000,
    IEC958_FS_176400, IEC958_FS_192000,
};

use crate::CliError;
use crate::cli::status::{
    WATCH_DEFAULT_MS, WATCH_MAX_MS, WATCH_MIN_MS, WATCH_WARN_OPEN_MS, is_recovery_mode,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchOptions {
    pub interval_ms: u64,
    pub exec: Option<String>,
    pub count: Option<u64>,
    pub json: bool,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            interval_ms: WATCH_DEFAULT_MS,
            exec: None,
            count: None,
            json: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchEventKind {
    Snapshot,
    SignalLock,
    SignalLoss,
    ModeChange,
    ColorChange,
    HdrChange,
    AudioRate,
}

impl WatchEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::SignalLock => "signal_lock",
            Self::SignalLoss => "signal_loss",
            Self::ModeChange => "mode_change",
            Self::ColorChange => "color_change",
            Self::HdrChange => "hdr_change",
            Self::AudioRate => "audio_rate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchEvent {
    pub event: WatchEventKind,
    pub timestamp_ms: u64,
    pub signal_present: bool,
    pub hdmi: bool,
    pub video_running: bool,
    pub av_muted: bool,
    pub interlaced: bool,
    pub in_width: u16,
    pub in_height: u16,
    pub in_vfreq_hz: f64,
    pub out_width: u16,
    pub out_height: u16,
    pub stream_fps: u8,
    pub format: &'static str,
    pub color_space: &'static str,
    pub color_depth_bpc: u8,
    pub colorimetry: &'static str,
    pub quantization: &'static str,
    pub vic: u8,
    pub hdr_valid: bool,
    pub hdr_eotf: &'static str,
    pub hdr_max_cll: Option<u16>,
    pub hdr_max_fall: Option<u16>,
    pub dv_active: bool,
    pub dv_low_latency: bool,
    pub audio_rate_hz: Option<u32>,
    pub audio_channels: Option<u8>,
    pub telemetry: TelemetrySnapshot,
}

impl WatchEvent {
    pub fn from_snapshot(
        event: WatchEventKind,
        timestamp_ms: u64,
        snap: &TelemetrySnapshot,
    ) -> Self {
        let tm = &snap.mirror;
        let ext = snap.ext;
        let hdr_max_cll = if tm.hdr_valid {
            ext.map(|e| e.hdr_max_cll)
        } else {
            None
        };
        let hdr_max_fall = if tm.hdr_valid {
            ext.map(|e| e.hdr_max_fall)
        } else {
            None
        };
        let dv_active = tm.signal_present && ext.is_some_and(|e| e.dv_capable && e.dv_active);
        let dv_low_latency = dv_active && ext.is_some_and(|e| e.dv_low_latency);
        Self {
            event,
            timestamp_ms,
            signal_present: tm.signal_present,
            hdmi: tm.hdmi_flag,
            video_running: tm.video_running,
            av_muted: tm.av_muted,
            interlaced: tm.interlaced,
            in_width: tm.in_hactive,
            in_height: tm.in_vactive,
            in_vfreq_hz: f64::from(tm.in_vfreq_x100) / 100.0,
            out_width: tm.out_hactive,
            out_height: tm.out_vactive,
            stream_fps: tm.stream_fps,
            format: uvc_format_name(tm.cur_format),
            color_space: tm.color_space_enum().as_str(),
            color_depth_bpc: tm.color_depth_bpc(),
            colorimetry: tm.colorimetry_name(),
            quantization: tm.quantization_name(),
            vic: tm.vic,
            hdr_valid: tm.hdr_valid,
            hdr_eotf: tm.hdr_eotf_name(),
            hdr_max_cll,
            hdr_max_fall,
            dv_active,
            dv_low_latency,
            audio_rate_hz: iec958_fs_hz(tm.iec958_fs_code),
            audio_channels: ext.and_then(|e| e.aif_channels),
            telemetry: *snap,
        }
    }
}

pub fn watch_interval_error_message() -> String {
    format!(
        "--interval must be between {WATCH_MIN_MS} and {WATCH_MAX_MS} ms (default: {WATCH_DEFAULT_MS} ms)"
    )
}

pub fn watch_count_error_message() -> String {
    "--count must be >= 1".to_string()
}

pub fn validate_watch_options(opts: &WatchOptions) -> Result<(), CliError> {
    if !(WATCH_MIN_MS..=WATCH_MAX_MS).contains(&opts.interval_ms) {
        return Err(CliError::usage(watch_interval_error_message()));
    }
    if matches!(opts.count, Some(0)) {
        return Err(CliError::usage(watch_count_error_message()));
    }
    Ok(())
}

pub fn watch_interval_warning(interval_ms: u64) -> Option<String> {
    if interval_ms < WATCH_WARN_OPEN_MS {
        Some(format!(
            "--interval {interval_ms} ms on open firmware creates high USB HID polling load, recommend >= {WATCH_WARN_OPEN_MS} ms (default: {WATCH_DEFAULT_MS} ms)"
        ))
    } else {
        None
    }
}

const fn iec958_fs_hz(code: u8) -> Option<u32> {
    match code {
        IEC958_FS_44100 => Some(44_100),
        IEC958_FS_48000 => Some(48_000),
        IEC958_FS_32000 => Some(32_000),
        IEC958_FS_88200 => Some(88_200),
        IEC958_FS_96000 => Some(96_000),
        IEC958_FS_176400 => Some(176_400),
        IEC958_FS_192000 => Some(192_000),
        _ => None,
    }
}

const fn uvc_format_name(code: u8) -> &'static str {
    match code {
        1 => "yuy2",
        2 => "mjpeg",
        3 => "nv12",
        4 => "rgb24",
        _ => "unknown",
    }
}

fn mode_changed(prev: &TelemetryMirror, cur: &TelemetryMirror) -> bool {
    prev.in_hactive != cur.in_hactive
        || prev.in_vactive != cur.in_vactive
        || prev.in_vfreq_x100 != cur.in_vfreq_x100
        || prev.interlaced != cur.interlaced
        || prev.out_hactive != cur.out_hactive
        || prev.out_vactive != cur.out_vactive
        || prev.stream_fps != cur.stream_fps
        || prev.cur_format != cur.cur_format
        || prev.hdmi_flag != cur.hdmi_flag
        || prev.av_muted != cur.av_muted
        || prev.video_running != cur.video_running
}

fn color_changed(prev: &TelemetryMirror, cur: &TelemetryMirror) -> bool {
    prev.color_space != cur.color_space
        || prev.color_depth_code != cur.color_depth_code
        || prev.colorimetry != cur.colorimetry
        || prev.avi_q_yq != cur.avi_q_yq
        || prev.vic != cur.vic
}

fn snap_dv_state(s: &TelemetrySnapshot) -> (bool, bool) {
    if !s.mirror.signal_present {
        return (false, false);
    }
    match s.ext {
        Some(e) if e.dv_capable && e.dv_active => (true, e.dv_low_latency),
        _ => (false, false),
    }
}

fn hdr_changed(prev: &TelemetrySnapshot, cur: &TelemetrySnapshot) -> bool {
    prev.mirror.hdr_valid != cur.mirror.hdr_valid
        || prev.mirror.hdr_eotf != cur.mirror.hdr_eotf
        || prev.ext.map(|e| e.hdr_metadata_id) != cur.ext.map(|e| e.hdr_metadata_id)
        || prev.ext.map(|e| e.hdr_max_cll) != cur.ext.map(|e| e.hdr_max_cll)
        || prev.ext.map(|e| e.hdr_max_fall) != cur.ext.map(|e| e.hdr_max_fall)
        || snap_dv_state(prev) != snap_dv_state(cur)
}

fn audio_rate_changed(prev: &TelemetrySnapshot, cur: &TelemetrySnapshot) -> bool {
    prev.mirror.iec958_fs_code != cur.mirror.iec958_fs_code
        || prev.ext.and_then(|e| e.aif_channels) != cur.ext.and_then(|e| e.aif_channels)
        || prev.ext.map(|e| e.acr_active) != cur.ext.map(|e| e.acr_active)
}

pub fn classify_events(prev: &TelemetrySnapshot, cur: &TelemetrySnapshot) -> Vec<WatchEventKind> {
    if prev.mirror.signal_present && !cur.mirror.signal_present {
        return vec![WatchEventKind::SignalLoss];
    }

    let mut events = Vec::new();
    if !prev.mirror.signal_present && cur.mirror.signal_present {
        events.push(WatchEventKind::SignalLock);
    }
    if mode_changed(&prev.mirror, &cur.mirror) {
        events.push(WatchEventKind::ModeChange);
    }
    if color_changed(&prev.mirror, &cur.mirror) {
        events.push(WatchEventKind::ColorChange);
    }
    if hdr_changed(prev, cur) {
        events.push(WatchEventKind::HdrChange);
    }
    if audio_rate_changed(prev, cur) {
        events.push(WatchEventKind::AudioRate);
    }
    events
}

pub fn exec_env_vars(ev: &WatchEvent) -> Vec<(&'static str, String)> {
    let bool_str = |b: bool| -> String { if b { "1" } else { "0" }.to_string() };
    vec![
        ("MS213X_EVENT", ev.event.as_str().to_string()),
        ("MS213X_SIGNAL", bool_str(ev.signal_present)),
        ("MS213X_HDMI", bool_str(ev.hdmi)),
        ("MS213X_WIDTH", ev.in_width.to_string()),
        ("MS213X_HEIGHT", ev.in_height.to_string()),
        (
            "MS213X_VFREQ_X100",
            ev.telemetry.mirror.in_vfreq_x100.to_string(),
        ),
        ("MS213X_INTERLACED", bool_str(ev.interlaced)),
        ("MS213X_OUT_WIDTH", ev.out_width.to_string()),
        ("MS213X_OUT_HEIGHT", ev.out_height.to_string()),
        ("MS213X_OUT_FPS", ev.stream_fps.to_string()),
        ("MS213X_FORMAT", ev.format.to_string()),
        ("MS213X_COLOR_SPACE", ev.color_space.to_string()),
        ("MS213X_COLOR_DEPTH", ev.color_depth_bpc.to_string()),
        ("MS213X_COLORIMETRY", ev.colorimetry.to_string()),
        ("MS213X_QUANTIZATION", ev.quantization.to_string()),
        ("MS213X_HDR_VALID", bool_str(ev.hdr_valid)),
        ("MS213X_HDR_EOTF", ev.hdr_eotf.to_string()),
        ("MS213X_DV", bool_str(ev.dv_active)),
        ("MS213X_LLDV", bool_str(ev.dv_low_latency)),
        (
            "MS213X_AUDIO_RATE_HZ",
            ev.audio_rate_hz.map_or_else(String::new, |r| r.to_string()),
        ),
        (
            "MS213X_AUDIO_CHANNELS",
            ev.audio_channels
                .map_or_else(String::new, |c| c.to_string()),
        ),
    ]
}

#[cfg(windows)]
fn build_exec_command(cmd: &str) -> Command {
    let mut c = Command::new("cmd");
    c.arg("/C").arg(cmd);
    c
}

#[cfg(not(windows))]
fn build_exec_command(cmd: &str) -> Command {
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd);
    c
}

fn run_exec_hook(cmd: &str, ev: &WatchEvent) {
    let mut child = build_exec_command(cmd);
    child.envs(exec_env_vars(ev));
    match child.status() {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("warning: --exec hook exited with {status}");
        }
        Err(err) => {
            eprintln!("warning: --exec hook failed to start: {err}");
        }
    }
}

pub fn format_watch_event_human(ev: &WatchEvent) -> String {
    let secs = ev.timestamp_ms / 1000;
    let ms = ev.timestamp_ms % 1000;
    let mut out = String::new();
    let _ = write!(out, "[{secs}.{ms:03}] {:<11}", ev.event.as_str());
    if ev.signal_present {
        let mode = if ev.hdmi { "HDMI" } else { "DVI" };
        let scan = if ev.interlaced { "i" } else { "p" };
        let _ = write!(
            out,
            " sig=1 {mode} {}x{}{scan}@{:.2}Hz out={}x{}@{}({}) run={} mute={} {}/{}bpc/{}/{}/vic={}",
            ev.in_width,
            ev.in_height,
            ev.in_vfreq_hz,
            ev.out_width,
            ev.out_height,
            ev.stream_fps,
            ev.format,
            u8::from(ev.video_running),
            u8::from(ev.av_muted),
            ev.color_space,
            ev.color_depth_bpc,
            ev.colorimetry,
            ev.quantization,
            ev.vic,
        );
        if ev.hdr_valid && ev.hdr_eotf != "none" {
            match (ev.hdr_max_cll, ev.hdr_max_fall) {
                (Some(cll), Some(fall)) if cll > 0 || fall > 0 => {
                    let _ = write!(out, " hdr={}({cll}/{fall})", ev.hdr_eotf);
                }
                _ => {
                    let _ = write!(out, " hdr={}", ev.hdr_eotf);
                }
            }
        } else {
            let _ = write!(out, " hdr=none");
        }
        if ev.dv_active {
            let _ = write!(
                out,
                " dv={}",
                if ev.dv_low_latency {
                    "lldv"
                } else {
                    "standard"
                }
            );
        }
        let rate = ev
            .audio_rate_hz
            .map_or_else(|| "-".to_string(), |r| format!("{r}Hz"));
        let ch = ev
            .audio_channels
            .map_or_else(|| "-".to_string(), |c| format!("{c}ch"));
        let _ = write!(out, " aud={rate}/{ch}");
    } else {
        let _ = write!(
            out,
            " sig=0 none out={}x{}@{}({}) run={} mute={}",
            ev.out_width,
            ev.out_height,
            ev.stream_fps,
            ev.format,
            u8::from(ev.video_running),
            u8::from(ev.av_muted),
        );
    }
    out
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn write_line_flushed(out: &mut dyn Write, line: &str) -> Result<bool, CliError> {
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(CliError::operational(format!("stdout write failed: {e}"))),
    }
}

pub fn run_watch_with_device<T, F>(
    dev: &mut Device<T>,
    opts: &WatchOptions,
    out: &mut dyn Write,
    mut sleep_fn: F,
) -> Result<(), CliError>
where
    T: Transport,
    F: FnMut(Duration),
{
    validate_watch_options(opts)?;
    if is_recovery_mode(dev.info()) {
        return Err(ChipError::Unsupported(
            "device is in 345f:0001 recovery mode, live telemetry is unavailable",
        )
        .into());
    }

    let mut prev: Option<TelemetrySnapshot> = None;
    let mut emitted: u64 = 0;

    loop {
        let cur = dev.read_telemetry_snapshot()?;
        let kinds = match prev {
            None => vec![WatchEventKind::Snapshot],
            Some(ref p) => classify_events(p, &cur),
        };

        for kind in kinds {
            let ev = WatchEvent::from_snapshot(kind, now_unix_ms(), &cur);
            let line = if opts.json {
                serde_json::to_string(&ev)
                    .map_err(|e| CliError::operational(format!("JSON serialization failed: {e}")))?
            } else {
                format_watch_event_human(&ev)
            };

            if !write_line_flushed(out, &line)? {
                return Ok(());
            }

            if let Some(ref cmd) = opts.exec {
                run_exec_hook(cmd, &ev);
            }

            emitted += 1;
            if let Some(limit) = opts.count {
                if emitted >= limit {
                    return Ok(());
                }
            }
        }

        prev = Some(cur);
        sleep_fn(Duration::from_millis(opts.interval_ms));
    }
}

pub fn run(selector: &DeviceSelector, opts: WatchOptions) -> Result<(), CliError> {
    validate_watch_options(&opts)?;

    let transport = UnifiedTransport::open(selector)?;
    let mut dev = Device::probe(transport)?;

    if is_recovery_mode(dev.info()) {
        return Err(ChipError::Unsupported(
            "device is in 345f:0001 recovery mode, live telemetry is unavailable",
        )
        .into());
    }

    if let Some(msg) = watch_interval_warning(opts.interval_ms) {
        eprintln!("warning: {msg}");
    }

    let mut stdout = io::stdout().lock();
    run_watch_with_device(&mut dev, &opts, &mut stdout, thread::sleep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::collections::VecDeque;
    use std::path::PathBuf;

    use ms213xtool::chip::{TelemetryExt, TelemetryMirror};
    use ms213xtool::hid::{DeviceInfo, MockOpenCfg, MockTransport, TransportError};
    use ms213xtool::proto::cfg::{CAP_HDMI_TX, CAP_S_SERIES, MscfBody, TARGET_MS2131S};
    use ms213xtool::proto::chip::{ChipFamily, ChipModel};
    use ms213xtool::proto::regs::{
        TELEMETRY_EXT_MAGIC, TELEMETRY_EXT_VER, TELEMETRY_MAGIC, TELEMETRY_VER,
        XRAM_TELEMETRY_BASE, XRAM_TELEMETRY_EXT_LEN, XRAM_TELEMETRY_LEN,
    };
    use ms213xtool::proto::wire::{FEATURE_REPORT_LEN, Framing, OP_READ_DATA};

    fn sample_mirror(signal_present: bool) -> TelemetryMirror {
        TelemetryMirror {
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
            vsync_cnt: 100,
        }
    }

    fn sample_ext(signal_present: bool) -> TelemetryExt {
        TelemetryExt {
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
        }
    }

    fn sample_snap(signal_present: bool) -> TelemetrySnapshot {
        TelemetrySnapshot {
            mirror: sample_mirror(signal_present),
            ext: Some(sample_ext(signal_present)),
        }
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
            t2[22] =
                (ext.hdr_metadata_id & 0x07) | (cc << 4) | if ext.acr_active { 0x80 } else { 0 };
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

    struct BrokenPipeWriter;

    impl Write for BrokenPipeWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn classify_events_covers_every_category_and_suppresses_volatile_and_loss_noise() {
        let base_locked = sample_snap(true);

        // 1. Volatile counters only -> zero events.
        let mut volatile_only = base_locked;
        volatile_only.mirror.seq = 99;
        volatile_only.mirror.vsync_cnt = 123_456;
        volatile_only.mirror.vsync_fps_last = 59;
        if let Some(ref mut ext) = volatile_only.ext {
            ext.acr_cts = 222_222;
        }
        assert!(classify_events(&base_locked, &volatile_only).is_empty());

        // Volatile tmds_clk_10k when !signal_present -> zero events.
        let mut nosig_a = sample_snap(false);
        let mut nosig_b = sample_snap(false);
        nosig_a.ext.as_mut().unwrap().tmds_clk_10k = 100;
        nosig_b.ext.as_mut().unwrap().tmds_clk_10k = 900;
        nosig_b.mirror.seq = 12;
        assert!(classify_events(&nosig_a, &nosig_b).is_empty());

        // 2. Signal lock (just signal_present flip, plus full lock transition).
        let mut lock_only = sample_snap(false);
        lock_only.mirror.signal_present = true;
        assert_eq!(
            classify_events(&sample_snap(false), &lock_only),
            vec![WatchEventKind::SignalLock]
        );

        let full_lock = sample_snap(true);
        assert_eq!(
            classify_events(&sample_snap(false), &full_lock),
            vec![
                WatchEventKind::SignalLock,
                WatchEventKind::ModeChange,
                WatchEventKind::ColorChange,
                WatchEventKind::AudioRate,
            ]
        );

        // 3. Signal loss suppresses simultaneous zeroed timing/color/hdr/audio noise.
        let mut hdr_locked = sample_snap(true);
        hdr_locked.mirror.hdr_valid = true;
        hdr_locked.mirror.hdr_eotf = 2;
        hdr_locked.ext.as_mut().unwrap().hdr_max_cll = 1000;
        hdr_locked.ext.as_mut().unwrap().hdr_max_fall = 400;
        assert_eq!(
            classify_events(&hdr_locked, &sample_snap(false)),
            vec![WatchEventKind::SignalLoss]
        );

        // 4. Individual categories in deterministic order.
        let mut mode_chg = base_locked;
        mode_chg.mirror.in_hactive = 3840;
        mode_chg.mirror.in_vactive = 2160;
        assert_eq!(
            classify_events(&base_locked, &mode_chg),
            vec![WatchEventKind::ModeChange]
        );

        let mut color_chg = base_locked;
        color_chg.mirror.color_space = 2;
        color_chg.mirror.color_depth_code = 1;
        assert_eq!(
            classify_events(&base_locked, &color_chg),
            vec![WatchEventKind::ColorChange]
        );

        let mut hdr_chg = base_locked;
        hdr_chg.mirror.hdr_valid = true;
        hdr_chg.mirror.hdr_eotf = 2;
        hdr_chg.ext.as_mut().unwrap().hdr_max_cll = 1000;
        assert_eq!(
            classify_events(&base_locked, &hdr_chg),
            vec![WatchEventKind::HdrChange]
        );

        let mut dv_std = base_locked;
        dv_std.ext.as_mut().unwrap().dv_active = true;
        assert_eq!(
            classify_events(&base_locked, &dv_std),
            vec![WatchEventKind::HdrChange]
        );

        let mut dv_lldv = dv_std;
        dv_lldv.ext.as_mut().unwrap().dv_low_latency = true;
        assert_eq!(
            classify_events(&dv_std, &dv_lldv),
            vec![WatchEventKind::HdrChange]
        );

        assert_eq!(
            classify_events(&dv_lldv, &base_locked),
            vec![WatchEventKind::HdrChange]
        );

        // No-signal snapshots with stray DV bits do not trigger HdrChange
        let mut nosig_dv = nosig_a;
        nosig_dv.ext.as_mut().unwrap().dv_active = true;
        nosig_dv.ext.as_mut().unwrap().dv_low_latency = true;
        assert!(classify_events(&nosig_a, &nosig_dv).is_empty());
        let ev_nosig_dv = WatchEvent::from_snapshot(WatchEventKind::Snapshot, 1000, &nosig_dv);
        assert!(!ev_nosig_dv.dv_active);
        assert!(!ev_nosig_dv.dv_low_latency);

        let mut audio_chg = base_locked;
        audio_chg.mirror.iec958_fs_code = IEC958_FS_96000;
        assert_eq!(
            classify_events(&base_locked, &audio_chg),
            vec![WatchEventKind::AudioRate]
        );

        // Multi-category ordered emission.
        let mut multi = base_locked;
        multi.mirror.in_vfreq_x100 = 12000;
        multi.mirror.vic = 63;
        multi.mirror.hdr_valid = true;
        multi.mirror.hdr_eotf = 3;
        multi.ext.as_mut().unwrap().aif_channels = Some(6);
        assert_eq!(
            classify_events(&base_locked, &multi),
            vec![
                WatchEventKind::ModeChange,
                WatchEventKind::ColorChange,
                WatchEventKind::HdrChange,
                WatchEventKind::AudioRate,
            ]
        );
    }

    #[test]
    fn validate_options_and_warnings() {
        assert!(
            validate_watch_options(&WatchOptions {
                interval_ms: 20,
                count: Some(1),
                ..Default::default()
            })
            .is_ok()
        );
        assert!(
            validate_watch_options(&WatchOptions {
                interval_ms: 60_000,
                count: None,
                ..Default::default()
            })
            .is_ok()
        );

        for bad_iv in [0, 19, 60_001] {
            let err = validate_watch_options(&WatchOptions {
                interval_ms: bad_iv,
                ..Default::default()
            })
            .unwrap_err();
            assert_eq!(err.code, 2);
        }

        let bad_cnt = validate_watch_options(&WatchOptions {
            count: Some(0),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(bad_cnt.code, 2);

        assert!(watch_interval_warning(49).is_some());
        assert!(watch_interval_warning(50).is_none());
    }

    #[test]
    fn watch_event_json_and_exec_env_vars() {
        let mut snap = sample_snap(true);
        snap.mirror.color_space = 2; // YCbCr 4:4:4
        snap.mirror.color_depth_code = 1; // 10 bpc
        snap.mirror.colorimetry = 9; // BT.2020
        snap.mirror.avi_q_yq = 0x10; // YQ=1 -> Full
        snap.mirror.hdr_valid = true;
        snap.mirror.hdr_eotf = 2; // pq_hdr10
        snap.mirror.cur_format = 3; // nv12
        snap.ext.as_mut().unwrap().hdr_max_cll = 1000;
        snap.ext.as_mut().unwrap().hdr_max_fall = 400;
        snap.ext.as_mut().unwrap().aif_channels = Some(6);

        let ev = WatchEvent::from_snapshot(WatchEventKind::HdrChange, 1_700_000_000_123, &snap);
        let json_str = serde_json::to_string(&ev).unwrap();
        assert!(!json_str.contains('\n'));
        let val: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(val["event"], "hdr_change");
        assert_eq!(val["timestamp_ms"], 1_700_000_000_123u64);
        assert_eq!(val["signal_present"], true);
        assert_eq!(val["hdmi"], true);
        assert_eq!(val["video_running"], true);
        assert_eq!(val["av_muted"], false);
        assert_eq!(val["interlaced"], false);
        assert_eq!(val["in_width"], 1920);
        assert_eq!(val["in_height"], 1080);
        assert_eq!(val["in_vfreq_hz"], 60.0);
        assert_eq!(val["out_width"], 1920);
        assert_eq!(val["out_height"], 1080);
        assert_eq!(val["stream_fps"], 60);
        assert_eq!(val["format"], "nv12");
        assert_eq!(val["color_space"], "YCbCr 4:4:4");
        assert_eq!(val["color_depth_bpc"], 10);
        assert_eq!(val["colorimetry"], "BT.2020");
        assert_eq!(val["quantization"], "Full");
        assert_eq!(val["vic"], 16);
        assert_eq!(val["hdr_valid"], true);
        assert_eq!(val["hdr_eotf"], "pq_hdr10");
        assert_eq!(val["hdr_max_cll"], 1000);
        assert_eq!(val["hdr_max_fall"], 400);
        assert_eq!(val["dv_active"], false);
        assert_eq!(val["dv_low_latency"], false);
        assert_eq!(val["audio_rate_hz"], 48_000);
        assert_eq!(val["audio_channels"], 6);
        assert_eq!(val["telemetry"]["in_hactive"], 1920);

        let env_map: BTreeMap<&'static str, String> = exec_env_vars(&ev).into_iter().collect();
        assert_eq!(env_map.len(), 21);
        assert_eq!(env_map["MS213X_EVENT"], "hdr_change");
        assert_eq!(env_map["MS213X_SIGNAL"], "1");
        assert_eq!(env_map["MS213X_HDMI"], "1");
        assert_eq!(env_map["MS213X_WIDTH"], "1920");
        assert_eq!(env_map["MS213X_HEIGHT"], "1080");
        assert_eq!(env_map["MS213X_VFREQ_X100"], "6000");
        assert_eq!(env_map["MS213X_INTERLACED"], "0");
        assert_eq!(env_map["MS213X_OUT_WIDTH"], "1920");
        assert_eq!(env_map["MS213X_OUT_HEIGHT"], "1080");
        assert_eq!(env_map["MS213X_OUT_FPS"], "60");
        assert_eq!(env_map["MS213X_FORMAT"], "nv12");
        assert_eq!(env_map["MS213X_COLOR_SPACE"], "YCbCr 4:4:4");
        assert_eq!(env_map["MS213X_COLOR_DEPTH"], "10");
        assert_eq!(env_map["MS213X_COLORIMETRY"], "BT.2020");
        assert_eq!(env_map["MS213X_QUANTIZATION"], "Full");
        assert_eq!(env_map["MS213X_HDR_VALID"], "1");
        assert_eq!(env_map["MS213X_HDR_EOTF"], "pq_hdr10");
        assert_eq!(env_map["MS213X_DV"], "0");
        assert_eq!(env_map["MS213X_LLDV"], "0");
        assert_eq!(env_map["MS213X_AUDIO_RATE_HZ"], "48000");
        assert_eq!(env_map["MS213X_AUDIO_CHANNELS"], "6");

        // Standard DV and LLDV JSON, env vars, and human-readable formatting
        let mut snap_dv = snap;
        snap_dv.ext.as_mut().unwrap().dv_active = true;
        let ev_std =
            WatchEvent::from_snapshot(WatchEventKind::HdrChange, 1_700_000_000_200, &snap_dv);
        assert!(ev_std.dv_active);
        assert!(!ev_std.dv_low_latency);
        assert!(format_watch_event_human(&ev_std).contains(" dv=standard "));
        let dv_env: BTreeMap<&'static str, String> = exec_env_vars(&ev_std).into_iter().collect();
        assert_eq!(dv_env["MS213X_DV"], "1");
        assert_eq!(dv_env["MS213X_LLDV"], "0");

        snap_dv.ext.as_mut().unwrap().dv_low_latency = true;
        let ev_lldv =
            WatchEvent::from_snapshot(WatchEventKind::HdrChange, 1_700_000_000_300, &snap_dv);
        assert!(ev_lldv.dv_active);
        assert!(ev_lldv.dv_low_latency);
        assert!(format_watch_event_human(&ev_lldv).contains(" dv=lldv "));
        let lldv_env: BTreeMap<&'static str, String> =
            exec_env_vars(&ev_lldv).into_iter().collect();
        assert_eq!(lldv_env["MS213X_DV"], "1");
        assert_eq!(lldv_env["MS213X_LLDV"], "1");

        // None audio fields serialize as empty strings in env vars.
        let mut no_aud = sample_snap(false);
        no_aud.mirror.iec958_fs_code = 0xFF;
        let ev_none = WatchEvent::from_snapshot(WatchEventKind::SignalLoss, 1000, &no_aud);
        let none_map: BTreeMap<&'static str, String> =
            exec_env_vars(&ev_none).into_iter().collect();
        assert_eq!(none_map["MS213X_SIGNAL"], "0");
        assert_eq!(none_map["MS213X_HDR_EOTF"], "none");
        assert_eq!(none_map["MS213X_AUDIO_RATE_HZ"], "");
        assert_eq!(none_map["MS213X_AUDIO_CHANNELS"], "");
    }

    #[test]
    fn sequence_mock_watch_emits_ndjson_stops_at_count_and_runs_exec() {
        let cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            6,
            &MscfBody::default(),
        );
        let inner = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);

        // Poll 0: no signal (snapshot)
        let f0 = sample_snap(false);
        // Poll 1: volatile seq bump only (should be ignored)
        let mut f1 = f0;
        f1.mirror.seq = 2;
        f1.mirror.vsync_cnt = 500;
        // Poll 2: signal lock + 1080p60 + color + audio (4 events; --count 3 stops mid-poll!)
        let f2 = sample_snap(true);

        let frames = vec![
            encode_snapshot_bytes(&f0),
            encode_snapshot_bytes(&f1),
            encode_snapshot_bytes(&f2),
        ];
        let tr = SequenceMockTransport::new(inner, frames);
        let mut dev = Device::probe(tr).unwrap();

        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
        let dir = base
            .join("test_tmp")
            .join(format!("ms213x_watch_unit_exec_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("exec_events.txt");
        let _ = std::fs::remove_file(&log_path);

        #[cfg(not(windows))]
        let cmd = format!(
            "printf '%s|%s|%s|%s\\n' \"$MS213X_EVENT\" \"$MS213X_SIGNAL\" \"$MS213X_WIDTH\" \"$MS213X_AUDIO_CHANNELS\" >> '{}'",
            log_path.display()
        );
        #[cfg(windows)]
        let cmd = format!(
            "echo %MS213X_EVENT%^|%MS213X_SIGNAL%^|%MS213X_WIDTH%^|%MS213X_AUDIO_CHANNELS%>>\"{}\"",
            log_path.display()
        );

        let opts = WatchOptions {
            interval_ms: 20,
            exec: Some(cmd),
            count: Some(3),
            json: true,
        };
        let mut out = Vec::new();
        let mut sleeps = 0usize;
        run_watch_with_device(&mut dev, &opts, &mut out, |_| {
            sleeps += 1;
        })
        .unwrap();

        assert_eq!(sleeps, 2);
        let stdout_str = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = stdout_str.lines().collect();
        assert_eq!(lines.len(), 3);
        let e0: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        let e1: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        let e2: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(e0["event"], "snapshot");
        assert_eq!(e0["signal_present"], false);
        assert_eq!(e1["event"], "signal_lock");
        assert_eq!(e1["signal_present"], true);
        assert_eq!(e2["event"], "mode_change");

        let exec_log = std::fs::read_to_string(&log_path).unwrap();
        assert_eq!(
            exec_log,
            "snapshot|0|0|\nsignal_lock|1|1920|2\nmode_change|1|1920|2\n"
        );
        let _ = std::fs::remove_file(&log_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn broken_pipe_and_non_zero_exec_and_unsupported_devices_handled_cleanly() {
        let cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            6,
            &MscfBody::default(),
        );
        let f0 = sample_snap(false);
        let mut f1 = f0;
        f1.mirror.signal_present = true;
        let inner = MockTransport::for_model(ChipModel::Ms2131s)
            .with_open_cfg(cfg.clone())
            .with_xdata_slice(XRAM_TELEMETRY_BASE, &encode_snapshot_bytes(&f0));
        let mut dev = Device::probe(inner).unwrap();

        // BrokenPipe exits cleanly with Ok(()).
        let opts_bp = WatchOptions {
            interval_ms: 50,
            exec: None,
            count: None,
            json: false,
        };
        run_watch_with_device(&mut dev, &opts_bp, &mut BrokenPipeWriter, |_| {}).unwrap();

        // Non-zero --exec exit warns without stopping the watch loop.
        let seq_inner = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg.clone());
        let seq_tr = SequenceMockTransport::new(
            seq_inner,
            vec![encode_snapshot_bytes(&f0), encode_snapshot_bytes(&f1)],
        );
        let mut seq_dev = Device::probe(seq_tr).unwrap();
        let opts_fail_cmd = WatchOptions {
            interval_ms: 50,
            exec: Some("exit 7".to_string()),
            count: Some(2),
            json: false,
        };
        let mut out = Vec::new();
        run_watch_with_device(&mut seq_dev, &opts_fail_cmd, &mut out, |_| {}).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("snapshot"));
        assert!(lines[0].contains("sig=0"));
        assert!(lines[1].contains("signal_lock"));
        assert!(lines[1].contains("sig=1"));

        // V1, stock, and recovery mode reject cleanly.
        let mut v1_dev = Device::probe(MockTransport::for_model(ChipModel::Ms2109)).unwrap();
        let opts_once = WatchOptions {
            count: Some(1),
            ..Default::default()
        };
        let mut sink = Vec::new();
        assert!(run_watch_with_device(&mut v1_dev, &opts_once, &mut sink, |_| {}).is_err());

        let mut stock_dev = Device::probe(MockTransport::for_model(ChipModel::Ms2131s)).unwrap();
        assert!(run_watch_with_device(&mut stock_dev, &opts_once, &mut sink, |_| {}).is_err());

        let rec_tr = MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
            .with_open_cfg(cfg.with_recovery(true));
        let mut rec_dev = Device::probe(rec_tr).unwrap();
        assert!(run_watch_with_device(&mut rec_dev, &opts_once, &mut sink, |_| {}).is_err());
    }
}
