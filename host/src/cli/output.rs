// SPDX-License-Identifier: GPL-2.0-only

//! Human-readable formatters and JSON output helpers.

use std::fmt::Write as _;

use serde::Serialize;

use ms213xtool::chip::{
    ChipInfo, DryRunReport, EdidReadResult, EdidRuntimeReport, FirmwareDump, FlashReport,
    LiveStatus, OsdLiveReport, TelemetryMirror, TelemetrySnapshot, TestgenReport,
};
use ms213xtool::hid::DeviceInfo;
use ms213xtool::proto::audio::{
    IEC958_FS_32000, IEC958_FS_44100, IEC958_FS_48000, IEC958_FS_88200, IEC958_FS_96000,
    IEC958_FS_176400, IEC958_FS_192000,
};
use ms213xtool::proto::cfg::PatchOutput;
use ms213xtool::proto::edid::EdidSummary;
use ms213xtool::proto::edid_presets::EdidPreset;
use ms213xtool::proto::hdmi::{
    HdmiColorSpace, HdrEotf, VsiVideoFormat, avi_aspect_ratio_name, avi_colorimetry_name,
    avi_it_content_name, avi_scan_info_name,
};
use ms213xtool::proto::image::{ContainerKind, ImageReport};
use ms213xtool::proto::regs::{PIN_MUX_SPI_BIT, SPIM_CFG_ENABLE_MASK};

use crate::CliError;

pub fn print_json<T: Serialize>(value: &T) -> Result<(), CliError> {
    let s = serde_json::to_string_pretty(value)
        .map_err(|e| CliError::operational(format!("JSON serialization failed: {e}")))?;
    println!("{s}");
    Ok(())
}

pub fn format_device_list(devices: &[DeviceInfo]) -> String {
    if devices.is_empty() {
        return "No MacroSilicon HID devices found.\n".to_string();
    }
    let mut out = String::new();
    for (idx, d) in devices.iter().enumerate() {
        let model = d.display_model();
        let product = d.product.as_deref().unwrap_or("-");
        let serial = d.serial.as_deref().unwrap_or("-");
        let bus_dev = match (d.busnum, d.devnum) {
            (Some(b), Some(a)) => format!("{b:03}/{a:03}"),
            _ => "-".into(),
        };
        let port = d
            .usb_port
            .as_deref()
            .or_else(|| d.port_key())
            .unwrap_or("-");
        let mode = if d.is_hid_only { "hid-only" } else { "normal" };
        let framing = match (d.framing, d.descriptor_len, d.descriptor_error.as_deref()) {
            (Some(f), Some(len), _) => format!("{f} ({len}B)"),
            (_, Some(len), Some(err)) => format!("REJECTED ({len}B: {err})"),
            (_, None, Some(err)) => format!("unopened ({err})"),
            _ => "unknown".into(),
        };
        let _ = writeln!(
            out,
            "[{idx}] {:04x}:{:04x}  {model:<16}  bus/dev={bus_dev}  port={port}  transport={}  mode={mode}  if={}  product={product:?}  serial={serial}  framing={framing}  path={}",
            d.vid, d.pid, d.transport_kind, d.interface_number, d.path
        );
    }
    out
}

pub fn print_device_list(devices: &[DeviceInfo]) {
    print!("{}", format_device_list(devices));
}

fn format_chip_info(info: &ChipInfo) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "USB:          {:04x}:{:04x} (interface {}, path {})",
        info.usb.vid, info.usb.pid, info.usb.interface_number, info.usb.path
    );
    if let Some(ref mfg) = info.usb.manufacturer {
        let _ = writeln!(out, "Manufacturer: {mfg}");
    }
    if let Some(ref prod) = info.usb.product {
        let _ = writeln!(out, "Product:      {prod}");
    }
    if let Some(ref ser) = info.usb.serial {
        let _ = writeln!(out, "Serial:       {ser}");
    }
    let _ = writeln!(
        out,
        "Silicon ID:   {} (family {}, model {}, pid_agrees={})",
        info.chip_id.primary_hex(),
        info.family,
        info.model,
        info.pid_agrees
    );
    if info.unshifted_report1 {
        let _ = writeln!(
            out,
            "Framing:      {} (Report 3 bulk={}, unshifted-R1)",
            info.framing, info.has_bulk_report3
        );
    } else {
        let _ = writeln!(
            out,
            "Framing:      {} (Report 3 bulk={})",
            info.framing, info.has_bulk_report3
        );
    }
    if let Some(pm) = info.pin_mux {
        let _ = writeln!(
            out,
            "PIN_MUX:      0x{pm:02X} (SPI mux bit 4: {})",
            if (pm & PIN_MUX_SPI_BIT) != 0 {
                "open"
            } else {
                "closed"
            }
        );
    }
    if let Some(sc) = info.spim_cfg {
        let _ = writeln!(
            out,
            "SPIM_CFG:     0x{sc:02X} (SPI master 0x{SPIM_CFG_ENABLE_MASK:02X}: {})",
            if (sc & SPIM_CFG_ENABLE_MASK) == SPIM_CFG_ENABLE_MASK {
                "enabled"
            } else {
                "disabled"
            }
        );
    }
    if let Some(eg) = info.edid_gate {
        let _ = writeln!(
            out,
            "EDID_GATE:    0x{eg:02X} (bit 7: {})",
            if (eg & 0x80) != 0 { "open" } else { "closed" }
        );
    }
    if let Some(ref ib) = info.info_block {
        let _ = writeln!(
            out,
            "InfoBlock:    mark=0x{:02X} date={}",
            ib.fwdate_mark,
            ib.fw_build_date.as_deref().unwrap_or("unknown")
        );
        if let Some(ref hdr) = ib.mirrored_header {
            let _ = writeln!(
                out,
                "Mirror Hdr:   magic={:02X} {:02X} code_len_field=0x{:04X} flags=0x{:02X} stamp={}",
                hdr.magic[0], hdr.magic[1], hdr.code_len_field, hdr.flags, hdr.build_stamp
            );
            if let Some(ref v) = hdr.video_slot.value {
                let _ = writeln!(out, "  Video Slot: {v:?}");
            }
            if let Some(ref a) = hdr.audio_slot.value {
                let _ = writeln!(out, "  Audio Slot: {a:?}");
            }
        }
    }
    if let Some(ref cfg) = info.open_cfg {
        let fw_ver = match info.open_cfg2 {
            Some(cfg2) => format!("{}.{}.{}", cfg.fw_major, cfg.fw_minor, cfg2.fw_patch),
            None => format!("{}.{}", cfg.fw_major, cfg.fw_minor),
        };
        let _ = writeln!(
            out,
            "Open FW Cfg:  schema=v{} target={} (0x{:02X}) fw={} source={} caps=0x{:02X} ({})",
            cfg.schema_ver,
            cfg.target,
            cfg.target_id,
            fw_ver,
            cfg.cfg_source,
            cfg.caps.raw,
            cfg.caps
        );
        if let Some(cfg2) = info.open_cfg2 {
            let _ = writeln!(
                out,
                "Open FW Ext:  caps2=0x{:02X} ({})",
                cfg2.caps2.raw, cfg2.caps2
            );
        }
    }
    out
}

pub fn print_chip_info(info: &ChipInfo) {
    print!("{}", format_chip_info(info));
}

fn format_edid_summary(out: &mut String, prefix: &str, edid: &EdidSummary) {
    let _ = writeln!(
        out,
        "{prefix}Manufacturer: {}  Product: 0x{:04X}  EDID v{}  Size: {} B ({} ext)  Checksums: {}",
        edid.manufacturer,
        edid.product_code,
        edid.version,
        edid.size_bytes,
        edid.extension_count,
        if edid.checksums_valid { "OK" } else { "BAD" }
    );
    if let Some(ref name) = edid.monitor_name {
        let _ = writeln!(out, "{prefix}Monitor Name: {name}");
    }
    if let Some(dtd) = edid.preferred_timing {
        let _ = writeln!(
            out,
            "{prefix}Preferred:    {}x{}{}{:.2} Hz ({:.2} MHz)",
            dtd.h_active,
            dtd.v_active,
            if dtd.interlaced { "i@" } else { "p@" },
            dtd.refresh_hz,
            dtd.pixel_clock_khz as f64 / 1000.0
        );
    }
    if let Some(ref cta) = edid.cta861 {
        let tmds = cta
            .max_tmds_mhz
            .map_or_else(|| "-".into(), |m| format!("{m} MHz"));
        let _ = writeln!(
            out,
            "{prefix}CTA-861 r{}:   basic_audio={} ycbcr444={} ycbcr422={} max_tmds={tmds}",
            cta.revision, cta.basic_audio, cta.ycbcr444, cta.ycbcr422
        );
        if !cta.vics.is_empty() {
            let vic_list = cta
                .vics
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "{prefix}VICs:         [{vic_list}]");
        }
        for aud in &cta.audio_descriptors {
            let rates = aud
                .sample_rates_khz
                .iter()
                .map(|r| format!("{r}k"))
                .collect::<Vec<_>>()
                .join("/");
            let bits = if aud.lpcm_bit_depths.is_empty() {
                String::new()
            } else {
                format!(
                    " ({} bit)",
                    aud.lpcm_bit_depths
                        .iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join("/")
                )
            };
            let _ = writeln!(
                out,
                "{prefix}Audio SAD:    {} {}ch [{rates}]{bits}",
                aud.format_name, aud.max_channels
            );
        }
    }
}

pub fn print_edid_summary(prefix: &str, edid: &EdidSummary) {
    let mut out = String::new();
    format_edid_summary(&mut out, prefix, edid);
    print!("{out}");
}

pub fn print_edid_read_result(res: &EdidReadResult) {
    match res {
        EdidReadResult::Found {
            source,
            xdata_offset,
            summary,
            ..
        } => {
            println!("EDID Source:  {source} (XDATA 0x{xdata_offset:04X})");
            print_edid_summary("  ", summary);
        }
        EdidReadResult::Unavailable {
            reason, suggestion, ..
        } => {
            println!("EDID:         unavailable");
            println!("Reason:       {reason}");
            println!("Suggestion:   {suggestion}");
        }
    }
}

pub fn format_edid_runtime_report(rep: &EdidRuntimeReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Action:       {}", rep.action);
    let _ = writeln!(
        out,
        "HPD Hold:     {} ms ({} ticks)",
        rep.hold_ms, rep.hold_ticks
    );
    if rep.bytes_staged > 0 {
        let _ = writeln!(
            out,
            "Staged:       {} B (volatile; reverts on power cycle)",
            rep.bytes_staged
        );
    } else {
        let _ = writeln!(out, "Persistence:  volatile (reverts on power cycle)");
    }
    if let Some(ref summary) = rep.summary {
        format_edid_summary(&mut out, "  ", summary);
    }
    out
}

pub fn format_testgen_report(rep: &TestgenReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Mode:         {}", rep.mode);
    let _ = writeln!(
        out,
        "Override:     {}",
        if rep.force {
            "force (overrides live HDMI)"
        } else {
            "no-signal only"
        }
    );
    let _ = writeln!(
        out,
        "Active:       {}",
        if rep.active { "yes" } else { "no" }
    );
    let fmt_name = match rep.cur_format {
        1 => "YUY2 (1)",
        2 => "MJPEG (2)",
        3 => "NV12 (3)",
        4 => "RGB24 (4)",
        other => {
            let _ = writeln!(out, "UVC Format:   {other}");
            let _ = writeln!(out, "Persistence:  volatile (reverts on power cycle)");
            return out;
        }
    };
    let _ = writeln!(out, "UVC Format:   {fmt_name}");
    let _ = writeln!(out, "Persistence:  volatile (reverts on power cycle)");
    out
}

pub fn format_osd_live_report(rep: &OsdLiveReport, source: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(src) = source {
        let _ = writeln!(out, "Source:       {src}");
    }
    let _ = writeln!(
        out,
        "Live Banner:  {}",
        if rep.valid { "loaded in SDRAM" } else { "none" }
    );
    if rep.valid {
        let _ = writeln!(
            out,
            "Override:     {}",
            if rep.force {
                "force (overrides live HDMI)"
            } else {
                "no-signal only"
            }
        );
    }
    if let Some(bytes) = rep.bytes_uploaded {
        let method = rep.method.map_or("unknown", |m| m.as_str());
        let _ = writeln!(
            out,
            "Uploaded:     {bytes} B via {method} (zero SPI flash wear)"
        );
    }
    let _ = writeln!(
        out,
        "SDRAM State:  ready={}  stream_busy={}  armed={}  rem={} B",
        rep.sdram_ready, rep.stream_busy, rep.armed, rep.remaining_bytes
    );
    let _ = writeln!(out, "Persistence:  volatile (reverts on power cycle)");
    out
}

pub fn format_edid_presets(presets: &[EdidPreset]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<16}  {:<15}  {:<28}  Description",
        "Preset", "Preferred", "Audio"
    );
    for p in presets {
        let _ = writeln!(
            out,
            "{:<16}  {:<15}  {:<28}  {}",
            p.name, p.preferred_timing, p.audio_summary, p.description
        );
    }
    out
}

pub fn print_edid_presets(presets: &[EdidPreset]) {
    print!("{}", format_edid_presets(presets));
}

fn format_min_mastering_nits(raw: u16) -> String {
    if raw == 0 {
        return "0".to_string();
    }
    let whole = raw / 10_000;
    let frac = raw % 10_000;
    if frac == 0 {
        whole.to_string()
    } else {
        let frac_str = format!("{frac:04}");
        let trimmed = frac_str.trim_end_matches('0');
        format!("{whole}.{trimmed}")
    }
}

fn format_live_status(st: &LiveStatus) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Device:       {} (family {})", st.model, st.family);
    let rx = &st.hdmi_rx;
    let rx_mode = if !rx.timing_locked {
        "none"
    } else if rx.dvi_mode {
        "DVI"
    } else {
        "HDMI"
    };
    let _ = writeln!(
        out,
        "HDMI RX:      cable={} lock={} mode={rx_mode} tmds={:.2} MHz (stable={}) pixclk={:.2} MHz hdcp={} av_mute={} depth={}bpc",
        rx.source_detected
            .map_or("unknown", |b| if b { "connected" } else { "none" }),
        rx.timing_locked,
        rx.tmds_clock_hz as f64 / 1_000_000.0,
        rx.tmds_clock_stable,
        rx.pixel_clock_hz as f64 / 1_000_000.0,
        rx.hdcp_active,
        rx.av_mute,
        rx.color_depth_bpc
    );
    if let Some(t) = rx.timing {
        let _ = writeln!(
            out,
            "  Timing:     {}x{}{}{:.2} Hz (H total={} blank={} fp={} sync={} bp={}, V total={} blank={} fp={} sync={} bp={}, coherent={})",
            t.h_active,
            t.v_active,
            if t.interlaced { "i@" } else { "p@" },
            t.v_freq_mhz as f64 / 1000.0,
            t.h_total,
            t.h_blank,
            t.h_front_porch,
            t.h_sync,
            t.h_back_porch,
            t.v_total,
            t.v_blank,
            t.v_front_porch,
            t.v_sync,
            t.v_back_porch,
            t.coherent
        );
        let _ = write!(
            out,
            "  AVI/Sync:   {} colorimetry={}({}) range={} VIC={} aspect={} rep={} scan={}",
            rx.avi.color_space.as_str(),
            rx.avi.colorimetry_name(),
            rx.avi.colorimetry,
            rx.avi.quantization_name(),
            rx.avi.vic,
            rx.avi.aspect_ratio_name(),
            rx.avi.pixel_repetition,
            rx.avi.scan_info_name()
        );
        if let Some(itc) = rx.avi.it_content_name() {
            let _ = write!(out, " itc={itc}");
        }
        let _ = writeln!(
            out,
            " sync={}{}",
            if rx.hsync_positive { "+H" } else { "-H" },
            if rx.vsync_positive { "+V" } else { "-V" }
        );
        match rx.vsi.video_format {
            VsiVideoFormat::Extended4k => {
                let vic = rx.vsi.hdmi_vic.unwrap_or(0);
                let label = rx.vsi.hdmi_vic_name().unwrap_or("unknown");
                let _ = writeln!(out, "  VSI:        4K Extended HDMI_VIC={vic} ({label})");
            }
            VsiVideoFormat::Stereo3d => {
                let s3d = rx.vsi.structure_3d.unwrap_or(0);
                let label = rx.vsi.structure_3d_name().unwrap_or("unknown");
                let _ = writeln!(out, "  VSI:        3D structure={s3d} ({label})");
            }
            VsiVideoFormat::None => {}
        }
    }

    if let Some(hdr) = st.hdr {
        let meta = if hdr.metadata_id == 0 {
            "Type1".to_string()
        } else {
            hdr.metadata_id.to_string()
        };
        let mut parts = vec![format!("metadata={meta}")];
        if hdr.max_cll > 0 {
            parts.push(format!("MaxCLL={} nits", hdr.max_cll));
        }
        if hdr.max_fall > 0 {
            parts.push(format!("MaxFALL={} nits", hdr.max_fall));
        }
        if hdr.max_display_mastering_lum > 0 || hdr.min_display_mastering_lum > 0 {
            parts.push(format!(
                "Mastering={}/{} nits",
                hdr.max_display_mastering_lum,
                format_min_mastering_nits(hdr.min_display_mastering_lum)
            ));
        }
        let has_primaries = hdr.display_primaries.iter().any(|&(x, y)| x > 0 || y > 0);
        if has_primaries {
            let [(gx, gy), (bx, by), (rx_p, ry_p)] = hdr.display_primaries;
            parts.push(format!(
                "Primaries=(G:{:.3},{:.3} B:{:.3},{:.3} R:{:.3},{:.3})",
                f64::from(gx) / 50_000.0,
                f64::from(gy) / 50_000.0,
                f64::from(bx) / 50_000.0,
                f64::from(by) / 50_000.0,
                f64::from(rx_p) / 50_000.0,
                f64::from(ry_p) / 50_000.0
            ));
        }
        if hdr.white_point.0 > 0 || hdr.white_point.1 > 0 {
            parts.push(format!(
                "WP=({:.4},{:.4})",
                f64::from(hdr.white_point.0) / 50_000.0,
                f64::from(hdr.white_point.1) / 50_000.0
            ));
        }
        let _ = writeln!(out, "HDR:          {} ({})", hdr.eotf, parts.join(", "));
    }

    if st.telemetry.as_ref().is_none_or(|tm| tm.signal_present) && st.hdmi_rx.timing_locked {
        if let Some(dv_mode) = st.telemetry_ext.as_ref().and_then(|ext| ext.dv_mode_name()) {
            let _ = writeln!(out, "Dolby Vision: {dv_mode}");
        }
    }

    let aud = &st.audio;
    let rate_str = match (
        aud.snapped_rate_hz,
        aud.measured_rate_hz,
        aud.iec958_fs_code,
    ) {
        (Some(snap), Some(meas), Some(code)) => {
            format!("{snap} Hz (measured {meas} Hz, IEC958=0x{code:02X})")
        }
        _ => "inactive".into(),
    };
    let _ = writeln!(
        out,
        "Audio:        rate={rate_str} ACR(N={}, CTS={}) aif_ch={} aif_bits={} fifo=0x{:02X} uac_mute={}",
        aud.acr_n,
        aud.acr_cts,
        aud.aif_channels
            .map_or_else(|| "-".into(), |c| c.to_string()),
        aud.aif_sample_bits
            .map_or_else(|| "-".into(), |b| b.to_string()),
        aud.fifo_status,
        aud.uac_muted
            .map_or("unknown", |m| if m { "yes" } else { "no" })
    );
    if let Some(uac) = aud.uac {
        let rate = uac
            .sample_rate_hz
            .map_or_else(|| "unknown".into(), |r| format!("{r} Hz"));
        let _ = write!(
            out,
            "  UAC:        active={} rate={rate} {}bit {}ch mute={}",
            uac.active, uac.sample_bits, uac.channels, uac.muted
        );
        if let Some(coeff) = uac.mixer_coeff_d2a2 {
            let mode = match uac.mixer_6ch_passthrough {
                Some(true) => "6ch-passthrough",
                Some(false) => "2ch-downmix",
                None => "unknown",
            };
            let _ = write!(out, " mixer={mode}(0x{coeff:02X})");
        }
        let _ = writeln!(out);
    }
    if let Some(hz) = aud.hw_rate_hz_v2 {
        let _ = writeln!(
            out,
            "  V2 Rate:    {hz} Hz (sts=0x{:02X})",
            aud.hw_rate_sts_v2.unwrap_or(0)
        );
    }

    if let Some(sc) = st.scaler {
        if let Some(s2) = sc.v3_stage2 {
            let h_mode = if s2.h_direct_size { "direct" } else { "q12" };
            let v_mode = if s2.v_direct_size { "direct" } else { "q12" };
            let _ = write!(
                out,
                "Scaler/OTG:   s1={}x{}->{}x{} s2={}x{}->{}x{} s2_mode={h_mode}/{v_mode}",
                sc.in_width,
                sc.in_height,
                sc.out_width,
                sc.out_height,
                s2.in_width,
                s2.in_height,
                s2.out_width,
                s2.out_height
            );
            if s2.h_bypass || s2.v_bypass {
                let _ = write!(
                    out,
                    " s2_bypass={}/{}",
                    if s2.h_bypass { "on" } else { "off" },
                    if s2.v_bypass { "on" } else { "off" }
                );
            }
            if !s2.h_direct_size || !s2.v_direct_size {
                let _ = write!(
                    out,
                    " ratio=({:#06x},{:#06x})",
                    sc.hscale_q12, sc.vscale_q12
                );
            }
            let _ = write!(out, " otg={}x{}", sc.otg_htotal, sc.otg_vtotal);
            if let Some(mode) = sc.v3_capture_mode {
                let _ = write!(out, " mode={}", mode.as_str());
            }
            if let Some(pm) = sc.v3_path_mode {
                let _ = write!(out, " path_mode={}", pm.as_str());
            }
            if sc.dual_pixel {
                let _ = write!(
                    out,
                    " dual_pixel=2x(eff={}x{})",
                    sc.effective_out_width(),
                    s2.out_height
                );
            }
            let _ = writeln!(out);
        } else {
            let _ = write!(
                out,
                "Scaler/OTG:   in={}x{} out={}x{} win={}x{} ratio=({:#06x},{:#06x}) otg={}x{}",
                sc.in_width,
                sc.in_height,
                sc.out_width,
                sc.out_height,
                sc.win_width,
                sc.win_height,
                sc.hscale_q12,
                sc.vscale_q12,
                sc.otg_htotal,
                sc.otg_vtotal
            );
            if let Some(mode) = sc.v3_capture_mode {
                let _ = write!(out, " mode={}", mode.as_str());
            }
            if let Some(pm) = sc.v3_path_mode {
                let _ = write!(out, " path_mode={}", pm.as_str());
            }
            if let Some(fb) = sc.frame_bytes_v2 {
                let _ = write!(out, " frame_bytes={fb}");
            }
            let _ = writeln!(out);
        }
    }

    if let Some(pic) = st.picture {
        let _ = writeln!(
            out,
            "Picture:      sharpness={} brightness={} contrast={} saturation={} hue={} video_mute={}",
            pic.sharpness_enabled,
            pic.brightness,
            pic.contrast,
            pic.saturation,
            pic.hue,
            pic.video_muted
        );
    }

    if let Some(mj) = st.mjpeg {
        if mj.clock_gated {
            let _ = writeln!(out, "MJPEG:        enabled=false clock_gated=true");
        } else {
            let _ = write!(
                out,
                "MJPEG:        enabled={} frame={}x{} enc={}x{}",
                mj.enabled, mj.frame_width, mj.frame_height, mj.enc_width, mj.enc_height
            );
            if let Some(slices) = mj.slices {
                let _ = write!(out, " slices={slices}");
            }
            if let Some(fb) = mj.frame_bytes {
                let _ = write!(out, " frame_bytes={fb}");
            }
            let _ = writeln!(out);
        }
    }

    if let Some(tx) = st.hdmi_tx {
        let _ = writeln!(
            out,
            "HDMI TX:      sink_hpd={} mode={} video_mute={} audio_mute={} mode_reg=0x{:02X}",
            tx.sink_hpd,
            if tx.dvi_mode { "DVI" } else { "HDMI" },
            tx.video_muted,
            tx.audio_muted,
            tx.mode_reg
        );
    }

    if let Some(ref osd) = st.osd {
        let _ = write!(
            out,
            "OSD:          sdram_fill_ctrl=0x{:02X} video_mute={}",
            osd.sdram_fill_ctrl, osd.video_muted
        );
        if let Some(ref z6) = osd.z6 {
            let _ = write!(
                out,
                " z6_state={}({}) area={}x{} row=0x{:04X}",
                z6.state_name, z6.state, z6.area_width, z6.area_height, z6.row_idx
            );
        }
        let _ = writeln!(out);
    }

    if let Some(tm) = st.telemetry {
        let hdr_str = if !tm.hdr_valid || tm.hdr_eotf == 0xFF {
            "none".to_string()
        } else {
            format!("{}({})", tm.hdr_eotf_name(), tm.hdr_eotf)
        };
        let _ = writeln!(
            out,
            "Telemetry:    VSYNC: {} ({} fps), edid_override={}, hdr_eotf={}, rx_state={}, seq={}",
            tm.vsync_cnt, tm.vsync_fps_last, tm.edid_override, hdr_str, tm.rx_state, tm.seq
        );
        if let Some(ext) = st.telemetry_ext {
            let _ = writeln!(
                out,
                "  Stream:     locks={} lock_loss={} sig_loss={} clk_chg={} raw_bypass={} nosig={}",
                ext.lock_acq_cnt,
                ext.lock_loss_cnt,
                ext.sig_loss_cnt,
                ext.clk_chg_cnt,
                ext.raw_bypass_mode,
                if ext.cfg_nosig_hold {
                    "hold_stream"
                } else {
                    "colorbar"
                }
            );
        }
    }

    for note in &st.notes {
        let _ = writeln!(out, "Note:         {note}");
    }

    out
}

pub fn print_live_status(st: &LiveStatus) {
    print!("{}", format_live_status(st));
}

const fn rx_state_name(state: u8) -> &'static str {
    match state {
        0 => "no_signal",
        1 => "clk_settle",
        2 => "phy_bringup",
        3 => "mdt_debounce",
        4 => "locked",
        _ => "unknown",
    }
}

const fn color_depth_bpc(code: u8) -> u8 {
    match code {
        0 => 8,
        1 => 10,
        2 => 12,
        3 => 16,
        _ => 8,
    }
}

const fn colorimetry_name(code: u8) -> &'static str {
    avi_colorimetry_name(code)
}

fn uvc_format_label(fmt: u8) -> String {
    match fmt {
        1 => "YUY2".to_string(),
        2 => "MJPEG".to_string(),
        3 => "NV12".to_string(),
        4 => "RGB24".to_string(),
        other => format!("unknown({other})"),
    }
}

const fn edid_fsm_name(state: u8) -> &'static str {
    match state {
        0 => "fallback",
        1 => "read_sink",
        2 => "hpd_hold",
        3 => "sink_active",
        _ => "unknown",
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

pub fn format_telemetry_fast(tm: &TelemetryMirror) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "State:        {} (rx_state={}, video_running={}, av_muted={}, hdcp={}, gcp_avmute={})",
        rx_state_name(tm.rx_state),
        tm.rx_state,
        tm.video_running,
        tm.av_muted,
        tm.hdcp_encrypted,
        tm.gcp_avmute
    );
    if tm.signal_present {
        let mode = if tm.hdmi_flag { "HDMI" } else { "DVI" };
        let _ = writeln!(
            out,
            "Signal:       present (mode={mode}, sync={}{})",
            if tm.hsync_pos { "+H" } else { "-H" },
            if tm.vsync_pos { "+V" } else { "-V" }
        );
        let _ = writeln!(
            out,
            "Input:        {}x{}{} @ {:.2} Hz (pixclk={:.2} MHz, {}, {}bpc, PR={}, colorimetry={}({}), VIC={}, interlaced={})",
            tm.in_hactive,
            tm.in_vactive,
            if tm.interlaced { "i" } else { "p" },
            f64::from(tm.in_vfreq_x100) / 100.0,
            f64::from(tm.in_pixclk_10k) / 100.0,
            HdmiColorSpace::from_avi_y(tm.color_space).as_str(),
            color_depth_bpc(tm.color_depth_code),
            tm.pixel_repetition,
            colorimetry_name(tm.colorimetry),
            tm.colorimetry,
            tm.vic,
            tm.interlaced
        );
    } else {
        let _ = writeln!(out, "Signal:       none (mode=none)");
        let _ = writeln!(out, "Input:        none");
    }
    let _ = writeln!(
        out,
        "Output:       {}x{} @ {} fps ({})",
        tm.out_hactive,
        tm.out_vactive,
        tm.stream_fps,
        uvc_format_label(tm.cur_format)
    );
    if tm.hdr_valid && tm.hdr_eotf != 0xFF {
        let eotf = HdrEotf::from_raw(tm.hdr_eotf);
        let _ = writeln!(
            out,
            "HDR:          {eotf} (eotf={}({}))",
            tm.hdr_eotf_name(),
            tm.hdr_eotf
        );
    }
    let _ = writeln!(
        out,
        "EDID:         {}({}) runtime_override={}",
        edid_fsm_name(tm.edid_fsm),
        tm.edid_fsm,
        tm.edid_override
    );
    match iec958_fs_hz(tm.iec958_fs_code) {
        Some(hz) => {
            let _ = writeln!(
                out,
                "Audio:        {hz} Hz (IEC958=0x{:02X})",
                tm.iec958_fs_code
            );
        }
        None => {
            let _ = writeln!(
                out,
                "Audio:        unknown (IEC958=0x{:02X})",
                tm.iec958_fs_code
            );
        }
    }
    let _ = writeln!(
        out,
        "VSYNC:        {} ({} fps, seq={})",
        tm.vsync_cnt, tm.vsync_fps_last, tm.seq
    );
    out
}

pub fn format_telemetry_snapshot(snap: &TelemetrySnapshot) -> String {
    let tm = &snap.mirror;
    let Some(ext) = snap.ext else {
        return format_telemetry_fast(tm);
    };

    let mut out = String::new();
    let _ = writeln!(
        out,
        "State:        {} (rx_state={}, video_running={}, av_muted={}, hdcp={}, gcp_avmute={}, raw_bypass={})",
        rx_state_name(tm.rx_state),
        tm.rx_state,
        tm.video_running,
        tm.av_muted,
        tm.hdcp_encrypted,
        tm.gcp_avmute,
        ext.raw_bypass_mode
    );
    let cable = if ext.cable_present {
        "connected"
    } else {
        "none"
    };
    if tm.signal_present {
        let mode = if tm.hdmi_flag { "HDMI" } else { "DVI" };
        let _ = writeln!(
            out,
            "Signal:       present (cable={cable}, mode={mode}, sync={}{})",
            if tm.hsync_pos { "+H" } else { "-H" },
            if tm.vsync_pos { "+V" } else { "-V" }
        );
        let _ = write!(
            out,
            "Input:        {}x{}{} @ {:.2} Hz (pixclk={:.2} MHz, tmds={:.2} MHz, {}, {}bpc, colorimetry={}({}), range={}, VIC={}, PR={}, aspect={}, scan={}",
            tm.in_hactive,
            tm.in_vactive,
            if tm.interlaced { "i" } else { "p" },
            f64::from(tm.in_vfreq_x100) / 100.0,
            f64::from(tm.in_pixclk_10k) / 100.0,
            f64::from(ext.tmds_clk_10k) / 100.0,
            tm.color_space_enum().as_str(),
            tm.color_depth_bpc(),
            tm.colorimetry_name(),
            tm.colorimetry,
            tm.quantization_name(),
            tm.vic,
            tm.pixel_repetition,
            avi_aspect_ratio_name(ext.avi_aspect_ratio),
            avi_scan_info_name(ext.avi_scan_info)
        );
        if let Some(itc) = avi_it_content_name(ext.avi_it_content) {
            let _ = write!(out, ", itc={itc}");
        }
        let _ = writeln!(out, ", interlaced={})", tm.interlaced);
        let vsi = ext.vsi_info();
        match vsi.video_format {
            VsiVideoFormat::Extended4k => {
                let vic = vsi.hdmi_vic.unwrap_or(0);
                let label = vsi.hdmi_vic_name().unwrap_or("unknown");
                let _ = writeln!(out, "VSI:          4K Extended HDMI_VIC={vic} ({label})");
            }
            VsiVideoFormat::Stereo3d => {
                let s3d = vsi.structure_3d.unwrap_or(0);
                let label = vsi.structure_3d_name().unwrap_or("unknown");
                let _ = writeln!(out, "VSI:          3D structure={s3d} ({label})");
            }
            VsiVideoFormat::None => {}
        }
    } else {
        let _ = writeln!(
            out,
            "Signal:       none (cable={cable}, mode=none, tmds={:.2} MHz)",
            f64::from(ext.tmds_clk_10k) / 100.0
        );
        let _ = writeln!(out, "Input:        none");
    }
    let _ = writeln!(
        out,
        "Output:       {}x{} @ {} fps ({})",
        tm.out_hactive,
        tm.out_vactive,
        tm.stream_fps,
        uvc_format_label(tm.cur_format)
    );
    if tm.hdr_valid && tm.hdr_eotf != 0xFF {
        let eotf = HdrEotf::from_raw(tm.hdr_eotf);
        let meta = if ext.hdr_metadata_id == 0 {
            "Type1".to_string()
        } else {
            ext.hdr_metadata_id.to_string()
        };
        let mut parts = vec![
            format!("eotf={}({})", tm.hdr_eotf_name(), tm.hdr_eotf),
            format!("metadata={meta}"),
        ];
        if ext.hdr_max_cll > 0 {
            parts.push(format!("MaxCLL={} nits", ext.hdr_max_cll));
        }
        if ext.hdr_max_fall > 0 {
            parts.push(format!("MaxFALL={} nits", ext.hdr_max_fall));
        }
        if ext.hdr_max_display_mastering_lum > 0 || ext.hdr_min_display_mastering_lum > 0 {
            parts.push(format!(
                "Mastering={}/{} nits",
                ext.hdr_max_display_mastering_lum,
                format_min_mastering_nits(ext.hdr_min_display_mastering_lum)
            ));
        }
        let _ = writeln!(out, "HDR:          {eotf} ({})", parts.join(", "));
    }
    if tm.signal_present {
        if let Some(dv_mode) = ext.dv_mode_name() {
            let _ = writeln!(out, "Dolby Vision: {dv_mode}");
        }
    }
    let _ = writeln!(
        out,
        "EDID:         {}({}) runtime_override={}",
        edid_fsm_name(tm.edid_fsm),
        tm.edid_fsm,
        tm.edid_override
    );
    let _ = match iec958_fs_hz(tm.iec958_fs_code) {
        Some(hz) => write!(
            out,
            "Audio:        {hz} Hz (IEC958=0x{:02X})",
            tm.iec958_fs_code
        ),
        None => write!(
            out,
            "Audio:        unknown (IEC958=0x{:02X})",
            tm.iec958_fs_code
        ),
    };
    if ext.acr_active {
        if let Some(meas) = ext.measured_acr_rate_hz() {
            let _ = write!(
                out,
                " ACR(N={}, CTS={}, measured={} Hz)",
                ext.acr_n, ext.acr_cts, meas
            );
        } else {
            let _ = write!(out, " ACR(N={}, CTS={})", ext.acr_n, ext.acr_cts);
        }
    }
    if let Some(ch) = ext.aif_channels {
        let _ = write!(out, " aif_ch={ch}");
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "VSYNC:        {} ({} fps, seq={})",
        tm.vsync_cnt, tm.vsync_fps_last, tm.seq
    );
    let _ = writeln!(
        out,
        "Stream:       locks={} lock_loss={} sig_loss={} clk_chg={} nosig={} sharpness={} edid={} deinterlace={}",
        ext.lock_acq_cnt,
        ext.lock_loss_cnt,
        ext.sig_loss_cnt,
        ext.clk_chg_cnt,
        if ext.cfg_nosig_hold {
            "hold_stream"
        } else {
            "colorbar"
        },
        if ext.cfg_sharpness { "on" } else { "off" },
        if ext.cfg_edid_fallback {
            "fallback"
        } else {
            "auto"
        },
        if ext.cfg_deinterlace_bypass {
            "bypass"
        } else {
            "auto"
        }
    );
    out
}

pub fn print_telemetry_snapshot(snap: &TelemetrySnapshot) {
    print!("{}", format_telemetry_snapshot(snap));
}

fn format_image_report(path: &str, r: &ImageReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "File:         {path} ({} bytes)", r.file_size);
    let _ = writeln!(
        out,
        "Container:    {} (magic {:02X} {:02X})",
        r.container_kind, r.header.magic[0], r.header.magic[1]
    );
    let _ = writeln!(
        out,
        "Code Region:  0x{:04X}..0x{:05X} ({} bytes, header field 0x{:04X})",
        r.code_offset, r.trailer_offset, r.code_len, r.header.code_len_field
    );
    let _ = writeln!(
        out,
        "Header Sum:   0x{:04X} (computed 0x{:04X}) [{}]",
        r.stored_header_sum,
        r.computed_header_sum,
        if r.header_checksum_ok {
            "OK"
        } else {
            "MISMATCH"
        }
    );
    let _ = writeln!(
        out,
        "Code Sum:     0x{:04X} (computed 0x{:04X}) [{}]",
        r.stored_code_sum,
        r.computed_code_sum,
        if r.code_checksum_ok { "OK" } else { "MISMATCH" }
    );
    let _ = writeln!(
        out,
        "USB IDs:      VID={} PID={} flags=0x{:02X}",
        r.header
            .vid
            .map_or_else(|| "default (0xFFFF)".into(), |v| format!("0x{v:04X}")),
        r.header
            .pid
            .map_or_else(|| "default (0xFFFF)".into(), |p| format!("0x{p:04X}")),
        r.header.flags
    );
    let _ = writeln!(
        out,
        "Build Stamp:  {} (raw {:02X} {:02X} {:02X} {:02X})",
        r.header.build_stamp,
        r.header.raw_stamp[0],
        r.header.raw_stamp[1],
        r.header.raw_stamp[2],
        r.header.raw_stamp[3]
    );
    if let (Some(date), Some(off)) = (&r.compile_date, r.compile_date_offset) {
        let _ = writeln!(out, "C51 __DATE__: {date} (file offset 0x{off:04X})");
    }
    if let Some(ref v) = r.header.video_slot.value {
        if r.header.video_slot.residue.is_empty() {
            let _ = writeln!(out, "Video Slot:   {v:?}");
        } else {
            let _ = writeln!(
                out,
                "Video Slot:   {v:?} (residue {:02X?})",
                r.header.video_slot.residue
            );
        }
    }
    if let Some(ref a) = r.header.audio_slot.value {
        if r.header.audio_slot.residue.is_empty() {
            let _ = writeln!(out, "Audio Slot:   {a:?}");
        } else {
            let _ = writeln!(
                out,
                "Audio Slot:   {a:?} (residue {:02X?})",
                r.header.audio_slot.residue
            );
        }
    }
    let _ = writeln!(out, "Full SHA-256: {}", r.full_sha256);
    let _ = writeln!(out, "Code SHA-256: {}", r.code_sha256);
    if let Some(ref ser) = r.flash_serial {
        if r.container_kind == ContainerKind::V2Flat {
            let usb2: String = ser.serial.chars().rev().collect();
            let _ = writeln!(
                out,
                "Flash Serial: {} (USB2: {usb2}) (offset 0x{:05X})",
                ser.serial, ser.offset
            );
        } else {
            let _ = writeln!(
                out,
                "Flash Serial: {} (offset 0x{:05X})",
                ser.serial, ser.offset
            );
        }
    }
    if let Some(ref mscf) = r.mscf {
        let code_off = mscf
            .code_offset
            .map_or_else(|| "unknown".into(), |o| format!("0x{o:04X}"));
        let _ = writeln!(
            out,
            "MSCF Config:  schema=v{} len={} target={} (0x{:02X}) fw={}.{}.{} crc=0x{:04X} (computed 0x{:04X}) [{}] (code {code_off})",
            mscf.schema_ver,
            mscf.struct_len,
            mscf.target,
            mscf.target_id,
            mscf.fw_ver[0],
            mscf.fw_ver[1],
            mscf.fw_ver[2],
            mscf.stored_crc16,
            mscf.computed_crc16,
            if mscf.crc_ok { "OK" } else { "MISMATCH" }
        );
        let _ = writeln!(out, "  Caps:       0x{:02X} ({})", mscf.caps.raw, mscf.caps);
        if let Some(file_off) = mscf.edid_file_offset() {
            let _ = writeln!(
                out,
                "  EDID Slot:  code=0x{:04X} (file 0x{file_off:04X}), {} B",
                mscf.edid_code_addr, mscf.edid_len
            );
        } else {
            let _ = writeln!(out, "  EDID Slot:  none");
        }
        let b = &mscf.body;
        let _ = writeln!(
            out,
            "  Policy:     nosig={} raw_bypass={} sharpness={} mjpeg_q={} mjpeg_vehc={} spdif_out={} edid_mode={} aspect_mode={} deinterlace={} rgb_limit={} low_latency={}",
            b.nosig_mode,
            b.raw_bypass_mode,
            b.sharpness,
            b.mjpeg_q_default,
            b.mjpeg_vehc_mode,
            b.spdif_out_mode,
            b.edid_mode,
            b.aspect_mode,
            b.deinterlace,
            b.rgb_limit,
            b.low_latency
        );
        let _ = writeln!(
            out,
            "  PU Default: brightness={} contrast={} hue={} saturation={}",
            b.pu_def[0], b.pu_def[1], b.pu_def[2], b.pu_def[3]
        );
        let _ = writeln!(
            out,
            "  Serial Ovr: {}",
            b.serial_override.as_deref().unwrap_or("auto")
        );
    }
    for (i, edid) in r.edids.iter().enumerate() {
        let _ = writeln!(out, "EDID[{i}] @ 0x{:04X}:", edid.offset);
        format_edid_summary(&mut out, "  ", &edid.summary);
    }
    for osd in &r.osd_slots {
        let _ = writeln!(
            out,
            "OSD Slot {}:   0x{:05X}..0x{:05X} ({}x{} 4bpp, {} B, {:.1}% non-blank, pad_clean={}, sha256={})",
            osd.slot,
            osd.offset,
            osd.offset + osd.byte_len,
            osd.width,
            osd.height,
            osd.byte_len,
            osd.coverage_pct,
            osd.preceding_pad_clean,
            osd.sha256
        );
    }
    out
}

pub fn print_image_report(path: &str, r: &ImageReport) {
    print!("{}", format_image_report(path, r));
}

#[derive(Debug, Clone)]
pub struct OsdPatchInfo {
    pub file_offset: usize,
    pub byte_len: usize,
    pub sha256: String,
    pub source: String,
}

pub fn format_patch_summary_with_osd(
    input: &str,
    output_path: &str,
    p: &PatchOutput,
    osd: Option<&OsdPatchInfo>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Input:        {input}");
    let _ = writeln!(
        out,
        "Output:       {output_path} ({} bytes, {})",
        p.file_size, p.container_kind
    );
    if let Some(ref mscf) = p.report.mscf {
        let _ = writeln!(
            out,
            "Target FW:    {} (0x{:02X}) v{}.{}.{} caps=0x{:02X} ({})",
            mscf.target,
            mscf.target_id,
            mscf.fw_ver[0],
            mscf.fw_ver[1],
            mscf.fw_ver[2],
            mscf.caps.raw,
            mscf.caps
        );
        let _ = writeln!(
            out,
            "Checksums:    MSCF crc16=0x{:04X} [OK]  hsum16=0x{:04X} [OK]  csum16=0x{:04X} [OK]",
            p.mscf_crc16, p.header_sum, p.code_sum
        );
    } else {
        let _ = writeln!(
            out,
            "Checksums:    hsum16=0x{:04X} [OK]  csum16=0x{:04X} [OK]",
            p.header_sum, p.code_sum
        );
    }
    if p.v3_mirror_synced {
        let _ = writeln!(out, "V3 Mirror:    B0:FFD0..FFFF synced from C:7FD0..7FFF");
    }
    if let Some(off) = p.edid_file_offset {
        let _ = writeln!(out, "EDID Patched: 256 B at file offset 0x{off:04X}");
    }
    if let Some(osd) = osd {
        let _ = writeln!(
            out,
            "OSD Patched:  {} B at file offset 0x{:05X} (260x77 4bpp, {}, sha256={})",
            osd.byte_len, osd.file_offset, osd.source, osd.sha256
        );
    }
    if p.changes.is_empty() {
        let _ = writeln!(
            out,
            "Changes:      none (output verified and re-checksummed)"
        );
    } else {
        let _ = writeln!(out, "Changes ({}):", p.changes.len());
        for ch in &p.changes {
            let _ = writeln!(out, "  {}: {} -> {}", ch.field, ch.before, ch.after);
        }
    }
    let _ = writeln!(out, "Full SHA-256: {}", p.report.full_sha256);
    out
}

#[cfg(test)]
pub fn format_patch_summary(input: &str, output_path: &str, p: &PatchOutput) -> String {
    format_patch_summary_with_osd(input, output_path, p, None)
}

pub fn print_patch_summary(
    input: &str,
    output_path: &str,
    p: &PatchOutput,
    osd: Option<&OsdPatchInfo>,
) {
    print!(
        "{}",
        format_patch_summary_with_osd(input, output_path, p, osd)
    );
}

pub fn print_dump_summary(path: &str, dump: &FirmwareDump) {
    println!(
        "Dumped {} bytes from flash offset 0x{:06X} -> {path} (method {}, reported_size={}, PIN_MUX=0x{:02X}, SPIM_CFG=0x{:02X})",
        dump.length,
        dump.offset,
        dump.method_used.as_str(),
        dump.reported_flash_size,
        dump.pin_mux,
        dump.spim_cfg
    );
    for w in &dump.warnings {
        eprintln!("warning: {w}");
    }
    if let Some(ref img) = dump.image {
        print_image_report(path, img);
    }
}

pub fn format_dry_run_report(r: &DryRunReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Device:       {:04x}:{:04x} {} (family {}, path {}, unshifted_r1={})",
        r.vid, r.pid, r.model, r.family, r.device_path, r.unshifted_report1
    );
    let _ = writeln!(
        out,
        "SPI Ready:    PIN_MUX=0x{:02X}, SPIM_CFG=0x{:02X}, flash_size={} B ({} KiB)",
        r.pin_mux,
        r.spim_cfg,
        r.reported_flash_size,
        r.reported_flash_size / 1024
    );
    let _ = writeln!(
        out,
        "Readback:     {} bytes via {}",
        r.read_len,
        r.read_method.as_str()
    );
    let _ = writeln!(out, "SHA-256:      {}", r.sha256);
    if r.image_valid {
        if let Some(kind) = r.container_kind {
            let _ = writeln!(out, "Container:    {kind} [OK]");
        }
    } else if let Some(ref err) = r.image_error {
        let _ = writeln!(out, "Container:    non-standard ({err})");
    }
    if let (Some(matched), Some(exp)) = (r.matched, r.expected_sha256.as_deref()) {
        let scope = match r.prefix_compared_len {
            Some(plen) => format!("prefix {plen}/{} B", r.read_len),
            None => "full readback".into(),
        };
        let verdict = if matched { "PASS" } else { "FAIL" };
        let _ = writeln!(out, "Dry-Run:      {verdict} ({scope}, expected {exp})");
    }
    if r.exited_hid_only {
        let _ = writeln!(out, "HID-Only:     exited (0xFC 0x00 + 0xB6 DD FF 5A)");
    }
    out
}

pub fn print_dry_run_report(r: &DryRunReport) {
    print!("{}", format_dry_run_report(r));
    for w in &r.warnings {
        eprintln!("warning: {w}");
    }
}

pub fn format_flash_report(r: &FlashReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Device:       {:04x}:{:04x} {} (family {}, path {})",
        r.vid, r.pid, r.model, r.family, r.device_path
    );
    let _ = writeln!(
        out,
        "Image:        {} bytes ({}), flash_size={} B ({} KiB)",
        r.image_size,
        r.container_kind,
        r.reported_flash_size,
        r.reported_flash_size / 1024
    );
    if r.backup_verified {
        let _ = writeln!(
            out,
            "Backup Check: VERIFIED ({})",
            r.backup_sha256.as_deref().unwrap_or("-")
        );
    }
    let _ = writeln!(
        out,
        "Erased:       {} x 4 KiB sectors (0x000000..0x{:06X})",
        r.sectors_erased,
        r.sectors_erased * 4096
    );
    let _ = writeln!(
        out,
        "Written:      {} bytes via {}",
        r.image_size,
        r.write_method.as_str()
    );
    let _ = writeln!(
        out,
        "Verified:     100% SHA-256 MATCH ({}) via {}",
        r.readback_sha256,
        r.readback_method.as_str()
    );
    if r.cold_rebooted {
        if let (Some(path), Some(vid), Some(pid)) = (
            r.cold_reboot_device_path.as_deref(),
            r.cold_reboot_vid,
            r.cold_reboot_pid,
        ) {
            let _ = writeln!(
                out,
                "Next Step:    Cold-booted newly flashed firmware: {path} ({vid:04x}:{pid:04x}); no USB replug needed"
            );
        } else {
            let _ = writeln!(
                out,
                "Next Step:    Cold-booted newly flashed firmware; no USB replug needed"
            );
        }
    } else if r.cold_reboot_attempted {
        if let Some(warn) = r
            .warnings
            .iter()
            .find(|w| w.contains("cold reset did not re-enumerate"))
        {
            let _ = writeln!(out, "Next Step:    {warn}");
        } else {
            let _ = writeln!(
                out,
                "Next Step:    Warning: cold reset did not re-enumerate; flash is 100% verified -- unplug and replug USB to boot the new firmware"
            );
        }
    } else if r.exited_hid_only {
        let _ = writeln!(
            out,
            "Next Step:    soft re-enum sent; unplug and replug USB to cold-boot the new firmware"
        );
    } else {
        let _ = writeln!(
            out,
            "Next Step:    unplug and replug the USB device to boot the newly flashed firmware"
        );
    }
    out
}

pub fn print_flash_report(r: &FlashReport) {
    print!("{}", format_flash_report(r));
    for w in &r.warnings {
        if w.starts_with("Warning:") || w.starts_with("WARNING:") {
            eprintln!("{w}");
        } else {
            eprintln!("warning: {w}");
        }
    }
}

pub fn print_hex_dump(base_addr: u16, bytes: &[u8]) {
    for (row_idx, chunk) in bytes.chunks(16).enumerate() {
        let addr = usize::from(base_addr) + row_idx * 16;
        print!("{addr:04X}: ");
        for i in 0..16 {
            if let Some(&b) = chunk.get(i) {
                print!("{b:02X} ");
            } else {
                print!("   ");
            }
            if i == 7 {
                print!(" ");
            }
        }
        print!(" |");
        for &b in chunk {
            let ch = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            };
            print!("{ch}");
        }
        println!("|");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ms213xtool::chip::Device;
    use ms213xtool::hid::MockTransport;
    use ms213xtool::proto::chip::ChipModel;
    use ms213xtool::proto::regs::{
        REG_AUD_CTRL, REG_V3_AUD_MIX_COEFF, REG_V3_CAP_MODE, REG_V3_CLK_EN_1, REG_V3_MJPEG_BASE,
        REG_V3_PATH_FLAGS, REG_V3_RST_CTRL_0, REG_V3_RST_CTRL_1, REG_V3_S1_OUT_H, REG_V3_S1_OUT_W,
        REG_V3_S2_H_CTRL, REG_V3_S2_OUT_H, REG_V3_S2_OUT_W, REG_V3_S2_V_CTRL, REG_V3_SCALE_WIN_H,
        REG_V3_SCALE_WIN_W, REG_V3_SCALER_IN_H, REG_V3_SCALER_IN_W, REG_V3_UAC_RATE_BASE,
        RX_PKT_STS, SFR_SPIM_CFG,
    };

    #[test]
    fn format_chip_info_displays_spim_cfg_state() {
        let mock_off = MockTransport::for_model(ChipModel::Ms2130s).with_sfr(SFR_SPIM_CFG, 0x00);
        let dev_off = Device::probe(mock_off).unwrap();
        let text_off = format_chip_info(dev_off.info());
        assert!(text_off.contains("SPIM_CFG:     0x00 (SPI master 0xD0: disabled)"));

        let mock_on = MockTransport::for_model(ChipModel::Ms2131s).with_sfr(SFR_SPIM_CFG, 0xD0);
        let dev_on = Device::probe(mock_on).unwrap();
        let text_on = format_chip_info(dev_on.info());
        assert!(text_on.contains("SPIM_CFG:     0xD0 (SPI master 0xD0: enabled)"));
    }

    #[test]
    fn format_live_status_idle_hides_misleading_dvi_and_mjpeg_slices_and_shows_v3_stage2() {
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s);
        mock.xdata_mut()[usize::from(REG_V3_CLK_EN_1)] = 0x6F;
        mock.xdata_mut()[usize::from(REG_V3_RST_CTRL_0)] = 0xFF;
        mock.xdata_mut()[usize::from(REG_V3_RST_CTRL_1)] = 0x7B;
        mock.xdata_mut()[usize::from(REG_V3_PATH_FLAGS)] = 0x06;
        mock.xdata_mut()[usize::from(RX_PKT_STS)..usize::from(RX_PKT_STS) + 4]
            .copy_from_slice(&(1u32 << 28).to_le_bytes());
        mock.xdata_mut()[usize::from(REG_V3_S2_OUT_W)..usize::from(REG_V3_S2_OUT_W) + 2]
            .copy_from_slice(&640u16.to_le_bytes());
        mock.xdata_mut()[usize::from(REG_V3_S2_OUT_H)..usize::from(REG_V3_S2_OUT_H) + 2]
            .copy_from_slice(&480u16.to_le_bytes());
        mock.xdata_mut()[usize::from(REG_V3_S2_H_CTRL)] = 0x80;
        mock.xdata_mut()[usize::from(REG_V3_S2_V_CTRL)] = 0x80;

        let mut dev = Device::probe(mock).unwrap();
        let st = dev.read_status().unwrap();

        assert!(st.hdmi_rx.dvi_mode);
        assert!(!st.hdmi_rx.timing_locked);
        let text = format_live_status(&st);
        assert!(text.contains("lock=false mode=none"));
        assert!(!text.contains("lock=false mode=DVI"));
        assert!(text.contains("s2=0x0->640x480 s2_mode=direct/direct"));
        assert!(!text.contains("dual_pixel="));
        assert!(text.contains("MJPEG:        enabled=false frame=0x0 enc=0x0\n"));
        assert!(!text.contains("slices=8"));
        assert!(!text.contains("Note:"));
    }

    #[test]
    fn format_live_status_v3_clock_gated_dual_pixel_uac_and_mjpeg_frame_bytes() {
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s);
        {
            let x = mock.xdata_mut();
            x[usize::from(REG_V3_CLK_EN_1)] = 0x00;
            x[usize::from(REG_V3_RST_CTRL_0)] = 0x07;
            x[usize::from(REG_V3_RST_CTRL_1)] = 0x00;
            x[usize::from(REG_V3_MJPEG_BASE)..usize::from(REG_V3_MJPEG_BASE) + 0x30].fill(0x01);

            x[usize::from(REG_V3_PATH_FLAGS)] = 0x02;
            x[usize::from(REG_V3_SCALER_IN_W)..usize::from(REG_V3_SCALER_IN_W) + 2]
                .copy_from_slice(&1920u16.to_le_bytes());
            x[usize::from(REG_V3_SCALER_IN_H)..usize::from(REG_V3_SCALER_IN_H) + 2]
                .copy_from_slice(&1080u16.to_le_bytes());
            x[usize::from(REG_V3_S1_OUT_W)..usize::from(REG_V3_S1_OUT_W) + 2]
                .copy_from_slice(&1280u16.to_le_bytes());
            x[usize::from(REG_V3_S1_OUT_H)..usize::from(REG_V3_S1_OUT_H) + 2]
                .copy_from_slice(&1080u16.to_le_bytes());
            x[usize::from(REG_V3_CAP_MODE)] = 0x03;
            x[usize::from(REG_V3_SCALE_WIN_W)..usize::from(REG_V3_SCALE_WIN_W) + 2]
                .copy_from_slice(&1280u16.to_le_bytes());
            x[usize::from(REG_V3_S2_OUT_W)..usize::from(REG_V3_S2_OUT_W) + 2]
                .copy_from_slice(&1280u16.to_le_bytes());
            x[usize::from(REG_V3_SCALE_WIN_H)..usize::from(REG_V3_SCALE_WIN_H) + 2]
                .copy_from_slice(&1080u16.to_le_bytes());
            x[usize::from(REG_V3_S2_OUT_H)..usize::from(REG_V3_S2_OUT_H) + 2]
                .copy_from_slice(&1440u16.to_le_bytes());
            x[usize::from(REG_V3_S2_H_CTRL)] = 0x82;
            x[usize::from(REG_V3_S2_V_CTRL)] = 0x80;

            x[usize::from(REG_AUD_CTRL)] = 0x49;
            x[usize::from(REG_V3_UAC_RATE_BASE)..usize::from(REG_V3_UAC_RATE_BASE) + 3]
                .copy_from_slice(&[0x40, 0x71, 0x02]);
            x[usize::from(REG_V3_AUD_MIX_COEFF)] = 0x00;
        }
        let mut dev = Device::probe(mock).unwrap();
        let st = dev.read_status().unwrap();
        let text = format_live_status(&st);
        assert!(text.contains("MJPEG:        enabled=false clock_gated=true\n"));
        assert!(!text.contains("257x257"));
        assert!(text.contains("mode=nv12 dual_pixel=2x(eff=2560x1440)\n"));
        assert!(text.contains(
            "  UAC:        active=true rate=48000 Hz 16bit 6ch mute=false mixer=6ch-passthrough(0x00)\n"
        ));

        let mut active = MockTransport::for_model(ChipModel::Ms2131s);
        {
            let x = active.xdata_mut();
            x[usize::from(REG_V3_CLK_EN_1)] = 0x6F;
            x[usize::from(REG_V3_RST_CTRL_0)] = 0xFF;
            x[usize::from(REG_V3_RST_CTRL_1)] = 0x7B;
            let fe = usize::from(REG_V3_MJPEG_BASE);
            x[fe..fe + 4].copy_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            x[fe + 0x04..fe + 0x06].copy_from_slice(&1080u16.to_be_bytes());
            x[fe + 0x0C..fe + 0x0E].copy_from_slice(&1920u16.to_be_bytes());
            x[fe + 0x20] = 0x01;
            x[fe + 0x21..fe + 0x23].copy_from_slice(&1920u16.to_le_bytes());
            x[fe + 0x23..fe + 0x25].copy_from_slice(&1080u16.to_le_bytes());
            x[fe + 0x28..fe + 0x2B].copy_from_slice(&[0x31, 0x8D, 0x00]);
        }
        let mut active_dev = Device::probe(active).unwrap();
        let active_text = format_live_status(&active_dev.read_status().unwrap());
        assert!(active_text.contains(
            "MJPEG:        enabled=true frame=1920x1080 enc=1920x1080 slices=8 frame_bytes=36145\n"
        ));
    }

    #[test]
    fn format_image_report_shows_usb2_reversed_serial_only_for_v2() {
        use ms213xtool::proto::image::{
            FLASH_SERIAL_OFFSET_V2, FLASH_SERIAL_OFFSET_V3, HEADER_LEN, MagicClass,
            V3_BANKED_CODE_LEN, compute_header_sum, parse_image,
        };

        let make_image = |total_len: usize, code_len_field: u16, code_len: usize| -> Vec<u8> {
            let mut img = vec![0xFFu8; total_len];
            img[0..16].copy_from_slice(&[
                0x3C,
                0xC3,
                (code_len_field >> 8) as u8,
                code_len_field as u8,
                0xFF,
                0xFF,
                0xFF,
                0xFF,
                0x80,
                0x00,
                0x00,
                0x00,
                0x14,
                0x17,
                0x0C,
                0x10,
            ]);
            let mut hdr = [0u8; HEADER_LEN];
            hdr.copy_from_slice(&img[..HEADER_LEN]);
            let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
            let csum = img[HEADER_LEN..HEADER_LEN + code_len]
                .iter()
                .fold(0u16, |acc, &b| acc.wrapping_add(u16::from(b)));
            let tr = HEADER_LEN + code_len;
            img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
            img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
            img
        };

        let mut v2 = make_image(0x10000, 0x0040, 0x0040);
        v2[FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + 8]
            .copy_from_slice(&[2, 4, 6, 8, 1, 3, 5, 7]);
        let v2_report = parse_image(&v2).unwrap();
        assert_eq!(v2_report.container_kind, ContainerKind::V2Flat);
        let v2_text = format_image_report("v2.bin", &v2_report);
        assert!(v2_text.contains("Flash Serial: 24681357 (USB2: 75318642) (offset 0x0FC40)\n"));
        let v2_json = serde_json::to_value(&v2_report).unwrap();
        assert_eq!(v2_json["flash_serial"]["serial"], "24681357");
        assert_eq!(v2_json["flash_serial"]["offset"], FLASH_SERIAL_OFFSET_V2);
        assert_eq!(v2_json["flash_serial"].as_object().unwrap().len(), 2);

        let mut v3 = make_image(0x19000, 0x8000, V3_BANKED_CODE_LEN);
        v3[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + 8]
            .copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let v3_report = parse_image(&v3).unwrap();
        assert_eq!(v3_report.container_kind, ContainerKind::V3Banked);
        let v3_text = format_image_report("v3.bin", &v3_report);
        assert!(v3_text.contains("Flash Serial: 12345678 (offset 0x18040)\n"));
        assert!(!v3_text.contains("USB2:"));

        v3[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + 16]
            .copy_from_slice(b"2026052100001234");
        let v3_ascii_report = parse_image(&v3).unwrap();
        let v3_ascii_text = format_image_report("v3_ascii.bin", &v3_ascii_report);
        assert!(v3_ascii_text.contains("Flash Serial: 2026052100001234 (offset 0x18040)\n"));
        assert!(!v3_ascii_text.contains("USB2:"));
    }

    #[test]
    fn format_chip_info_and_image_report_display_open_cfg_and_mscf() {
        use ms213xtool::hid::MockOpenCfg;
        use ms213xtool::proto::cfg::{
            CAP_HDMI_TX, CAP_S_SERIES, CAP_SPDIF_OUT, MSCF_BLOB_LEN, MSCF_EDID_LEN,
            MSCF_POLICY_OFFSET, MSCF_SCHEMA_VER, MscfBlob, MscfBody, MscfCaps, MscfTarget,
            TARGET_MS2131S,
        };
        use ms213xtool::proto::image::{
            HEADER_LEN, MagicClass, TRAILER_LEN, compute_header_sum, parse_image,
        };

        let open_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES,
            1,
            2,
            &MscfBody::default(),
        );
        let dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(open_cfg))
                .unwrap();
        let info_txt = format_chip_info(dev.info());
        assert!(info_txt.contains(
            "Open FW Cfg:  schema=v1 target=ms2131s (0x33) fw=1.2 source=code_default caps=0x23 (hdmi_tx, spdif_out, s_series)"
        ));

        let mut blob = MscfBlob {
            schema_ver: MSCF_SCHEMA_VER,
            struct_len: MSCF_BLOB_LEN as u8,
            target_id: TARGET_MS2131S,
            target: MscfTarget::Ms2131s,
            caps: MscfCaps::from_bits(CAP_HDMI_TX | CAP_S_SERIES),
            fw_ver: [1, 2, 3],
            policy_offset: MSCF_POLICY_OFFSET,
            edid_code_addr: 0x0200,
            edid_len: MSCF_EDID_LEN,
            meta_reserved: [0; 6],
            body: MscfBody::default(),
            stored_crc16: 0,
            computed_crc16: 0,
            crc_ok: true,
            code_offset: None,
        };
        let raw_blob = blob.to_bytes().unwrap();
        blob = MscfBlob::from_bytes(&raw_blob).unwrap();

        let code_len = 0x0400usize;
        let mut img = vec![0xFFu8; HEADER_LEN + code_len + TRAILER_LEN];
        img[0..16].copy_from_slice(&[
            0x3C, 0xC3, 0x04, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 26, 11, 25, 0,
        ]);
        img[HEADER_LEN + 0x40..HEADER_LEN + 0x40 + MSCF_BLOB_LEN].copy_from_slice(&raw_blob);
        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
        let csum = img[HEADER_LEN..HEADER_LEN + code_len]
            .iter()
            .fold(0u16, |acc, &b| acc.wrapping_add(u16::from(b)));
        let tr = HEADER_LEN + code_len;
        img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
        img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

        let rep = parse_image(&img).unwrap();
        assert_eq!(rep.mscf.as_ref().unwrap().stored_crc16, blob.stored_crc16);
        let img_txt = format_image_report("open.bin", &rep);
        assert!(img_txt.contains("MSCF Config:  schema=v1 len=48 target=ms2131s (0x33) fw=1.2.3"));
        assert!(img_txt.contains("EDID Slot:  code=0x0200 (file 0x0230), 256 B"));
        assert!(
            img_txt
                .contains("aspect_mode=stretch deinterlace=auto rgb_limit=auto low_latency=auto")
        );
        assert!(img_txt.contains("PU Default: brightness=50 contrast=50 hue=50 saturation=50"));
    }

    #[test]
    fn format_chip_info_and_image_report_display_aspect_mode_cap_and_policy() {
        use ms213xtool::hid::MockOpenCfg;
        use ms213xtool::proto::cfg::{
            AspectMode, CAP_ASPECT_MODE, CAP_HDMI_TX, CAP_SPDIF_OUT, MSCF_BLOB_LEN, MSCF_EDID_LEN,
            MSCF_POLICY_OFFSET, MSCF_SCHEMA_VER, MscfBlob, MscfBody, MscfCaps, MscfTarget,
            TARGET_MS2131,
        };
        use ms213xtool::proto::image::{
            HEADER_LEN, MagicClass, TRAILER_LEN, compute_header_sum, parse_image,
        };

        let cap_flags = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_ASPECT_MODE;
        let body = MscfBody {
            aspect_mode: AspectMode::Aspect,
            ..Default::default()
        };
        let open_cfg = MockOpenCfg::new(TARGET_MS2131, cap_flags, 0, 4, &body);
        let dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131).with_open_cfg(open_cfg))
                .unwrap();
        let info_txt = format_chip_info(dev.info());
        assert!(info_txt.contains(
            "Open FW Cfg:  schema=v1 target=ms2131 (0x31) fw=0.4 source=code_default caps=0x83 (hdmi_tx, spdif_out, aspect_mode)"
        ));
        let info_json = serde_json::to_value(dev.info()).unwrap();
        assert_eq!(info_json["open_cfg"]["caps"]["raw"], 0x83);
        assert_eq!(info_json["open_cfg"]["caps"]["aspect_mode"], true);

        let blob = MscfBlob {
            schema_ver: MSCF_SCHEMA_VER,
            struct_len: MSCF_BLOB_LEN as u8,
            target_id: TARGET_MS2131,
            target: MscfTarget::Ms2131,
            caps: MscfCaps::from_bits(cap_flags),
            fw_ver: [0, 4, 0],
            policy_offset: MSCF_POLICY_OFFSET,
            edid_code_addr: 0x0200,
            edid_len: MSCF_EDID_LEN,
            meta_reserved: [0; 6],
            body,
            stored_crc16: 0,
            computed_crc16: 0,
            crc_ok: true,
            code_offset: None,
        };
        let raw_blob = blob.to_bytes().unwrap();

        let code_len = 0x0400usize;
        let mut img = vec![0xFFu8; HEADER_LEN + code_len + TRAILER_LEN];
        img[0..16].copy_from_slice(&[
            0x3C, 0xC3, 0x04, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 26, 12, 10, 0,
        ]);
        img[HEADER_LEN + 0x40..HEADER_LEN + 0x40 + MSCF_BLOB_LEN].copy_from_slice(&raw_blob);
        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
        let csum = img[HEADER_LEN..HEADER_LEN + code_len]
            .iter()
            .fold(0u16, |acc, &b| acc.wrapping_add(u16::from(b)));
        let tr = HEADER_LEN + code_len;
        img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
        img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

        let rep = parse_image(&img).unwrap();
        let img_txt = format_image_report("open_v2.bin", &rep);
        assert!(img_txt.contains("  Caps:       0x83 (hdmi_tx, spdif_out, aspect_mode)"));
        assert!(img_txt.contains("edid_mode=auto aspect_mode=aspect"));
        let rep_json = serde_json::to_value(&rep).unwrap();
        assert_eq!(rep_json["mscf"]["caps"]["aspect_mode"], true);
        assert_eq!(rep_json["mscf"]["body"]["aspect_mode"], "aspect");
    }

    #[test]
    fn format_chip_info_image_report_and_patch_summary_display_uvc_xu_and_osd() {
        use ms213xtool::hid::MockOpenCfg;
        use ms213xtool::proto::cfg::{
            CAP_HDMI_TX, CAP_OSD, CAP_S_SERIES, CAP_SPDIF_OUT, CAP_UVC_XU, MSCF_BLOB_LEN,
            MSCF_EDID_LEN, MSCF_POLICY_OFFSET, MSCF_SCHEMA_VER, MscfBlob, MscfBody, MscfCaps,
            MscfProfile, MscfTarget, NosigMode, PatchRequest, TARGET_MS2131S, patch_firmware_image,
        };
        use ms213xtool::proto::image::{
            HEADER_LEN, MagicClass, OSD_BYTE_LEN, OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END,
            V3_BANKED_CODE_LEN, compute_header_sum, parse_image,
        };

        let cap_flags = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU | CAP_S_SERIES | CAP_OSD;
        let open_cfg = MockOpenCfg::new(TARGET_MS2131S, cap_flags, 0, 4, &MscfBody::default());
        let dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(open_cfg))
                .unwrap();

        let info_txt = format_chip_info(dev.info());
        assert!(info_txt.contains(
            "Open FW Cfg:  schema=v1 target=ms2131s (0x33) fw=0.4 source=code_default caps=0x6B (hdmi_tx, spdif_out, uvc_xu, s_series, osd)"
        ));
        let info_json = serde_json::to_value(dev.info()).unwrap();
        assert_eq!(info_json["open_cfg"]["caps"]["raw"], 0x6B);
        assert_eq!(info_json["open_cfg"]["caps"]["uvc_xu"], true);
        assert_eq!(info_json["open_cfg"]["caps"]["osd"], true);

        let blob = MscfBlob {
            schema_ver: MSCF_SCHEMA_VER,
            struct_len: MSCF_BLOB_LEN as u8,
            target_id: TARGET_MS2131S,
            target: MscfTarget::Ms2131s,
            caps: MscfCaps::from_bits(cap_flags),
            fw_ver: [0, 4, 0],
            policy_offset: MSCF_POLICY_OFFSET,
            edid_code_addr: 0x0400,
            edid_len: MSCF_EDID_LEN,
            meta_reserved: [0; 6],
            body: MscfBody::default(),
            stored_crc16: 0,
            computed_crc16: 0,
            crc_ok: true,
            code_offset: None,
        };
        let raw_blob = blob.to_bytes().unwrap();

        let mut img = vec![0xFFu8; OSD_SLOT0_PADDED_END];
        img[0..16].copy_from_slice(&[
            0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 26, 5, 21, 0,
        ]);
        img[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN].copy_from_slice(&raw_blob);
        img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + 2_500].fill(0xA5);
        img[OSD_SLOT0_OFFSET + 2_500..OSD_SLOT0_OFFSET + OSD_BYTE_LEN].fill(0x00);

        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
        let csum = img[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]
            .iter()
            .fold(0u16, |acc, &b| acc.wrapping_add(u16::from(b)));
        let tr = HEADER_LEN + V3_BANKED_CODE_LEN;
        img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
        img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

        let rep = parse_image(&img).unwrap();
        let img_txt = format_image_report("open_v3b.bin", &rep);
        assert!(img_txt.contains("Container:    V3b (banked SPI flash + OSD) (magic 3C C3)"));
        assert!(img_txt.contains("  Caps:       0x6B (hdmi_tx, spdif_out, uvc_xu, s_series, osd)"));
        assert!(img_txt.contains("OSD Slot 0:   0x1A000..0x1C71A (260x77 4bpp, 10010 B,"));
        assert!(img_txt.contains("pad_clean=true"));

        let rep_json = serde_json::to_value(&rep).unwrap();
        assert_eq!(rep_json["container_kind"], "v3b_banked_osd");
        assert_eq!(rep_json["mscf"]["caps"]["raw"], 0x6B);
        assert_eq!(rep_json["mscf"]["caps"]["uvc_xu"], true);
        assert_eq!(rep_json["mscf"]["caps"]["osd"], true);
        assert_eq!(rep_json["osd_slots"][0]["non_blank_pixels"], 5_000);

        let patched = patch_firmware_image(
            &img,
            &PatchRequest {
                profile: MscfProfile {
                    nosig_mode: Some(NosigMode::HoldStream),
                    ..Default::default()
                },
                edid: None,
            },
        )
        .unwrap();
        let patch_txt = format_patch_summary("open_v3b.bin", "patched.bin", &patched);
        assert!(
            patch_txt
                .contains("Output:       patched.bin (116736 bytes, V3b (banked SPI flash + OSD))")
        );
        assert!(patch_txt.contains(
            "Target FW:    ms2131s (0x33) v0.4.0 caps=0x6B (hdmi_tx, spdif_out, uvc_xu, s_series, osd)"
        ));
    }

    #[test]
    fn format_device_list_shows_bus_dev_port_transport_and_hid_only_mode() {
        use ms213xtool::hid::TransportKind;
        use ms213xtool::proto::wire::Framing;

        let dev = DeviceInfo {
            vid: 0x345F,
            pid: 0x0001,
            model_guess: None,
            family_guess: None,
            is_s_series_pid: true,
            is_hid_only: true,
            transport_kind: TransportKind::Usbfs,
            manufacturer: Some("MACROSILICON".into()),
            product: Some("MS213x HID".into()),
            serial: None,
            interface_number: 0,
            usage_page: 0xFF00,
            usage: 1,
            path: "/dev/bus/usb/001/009".into(),
            busnum: Some(1),
            devnum: Some(9),
            usb_port: Some("1-2.3".into()),
            hid_phys: Some("usb-0000:00:14.0-2.3/input0".into()),
            descriptor_len: Some(54),
            framing: Some(Framing::NumberedReport1),
            has_bulk_report3: Some(true),
            descriptor_error: None,
        };
        let txt = format_device_list(&[dev]);
        assert!(txt.contains("345f:0001"));
        assert!(txt.contains("MS213x HID-only / ROM"));
        assert!(!txt.contains("MS213xS ROM (V3)"));
        assert!(txt.contains("bus/dev=001/009"));
        assert!(txt.contains("port=1-2.3"));
        assert!(txt.contains("transport=usbfs"));
        assert!(txt.contains("mode=hid-only"));
        assert!(txt.contains("path=/dev/bus/usb/001/009"));
    }

    #[test]
    fn format_live_status_displays_telemetry_mirror_when_present_and_omits_on_stock() {
        use ms213xtool::proto::regs::{TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_TELEMETRY_BASE};

        let mut stock_mock = MockTransport::for_model(ChipModel::Ms2131s);
        let mut stock_dev = Device::probe(stock_mock).unwrap();
        let stock_st = stock_dev.read_status().unwrap();
        assert_eq!(stock_st.telemetry, None);
        let stock_txt = format_live_status(&stock_st);
        assert!(!stock_txt.contains("Telemetry:"));
        let stock_json = serde_json::to_value(&stock_st).unwrap();
        assert!(stock_json["telemetry"].is_null());

        stock_mock = MockTransport::for_model(ChipModel::Ms2131s);
        {
            let x = stock_mock.xdata_mut();
            let base = usize::from(XRAM_TELEMETRY_BASE);
            x[base..base + 2].copy_from_slice(&TELEMETRY_MAGIC);
            x[base + 2] = TELEMETRY_VER;
            x[base + 3] = 7;
            x[base + 4] = 0x81; // signal_present | hdr_valid
            x[base + 5] = 4; // rx_state
            x[base + 0x18] = 2; // PQ / HDR10
            x[base + 0x19] = 0x82; // edid_override=true, edid_fsm=2
            x[base + 0x1B] = 60; // vsync_fps_last
            x[base + 0x1C..base + 0x20].copy_from_slice(&123_456u32.to_le_bytes());
        }
        let mut open_dev = Device::probe(stock_mock).unwrap();
        let open_st = open_dev.read_status().unwrap();
        let open_txt = format_live_status(&open_st);
        assert!(open_txt.contains(
            "Telemetry:    VSYNC: 123456 (60 fps), edid_override=true, hdr_eotf=pq_hdr10(2), rx_state=4, seq=7\n"
        ));
        let open_json = serde_json::to_value(&open_st).unwrap();
        assert_eq!(open_json["telemetry"]["vsync_cnt"], 123_456);
        assert_eq!(open_json["telemetry"]["vsync_fps_last"], 60);
        assert_eq!(open_json["telemetry"]["edid_override"], true);
        assert_eq!(open_json["telemetry"]["hdr_eotf"], 2);
    }

    #[test]
    fn format_live_status_displays_hdr_line_concise_and_with_luminance_and_json() {
        use ms213xtool::proto::hdmi::{DRM_INFOFRAME_TYPE, HdrEotf, MD_STS_SYNC_VALID};
        use ms213xtool::proto::regs::{
            RX_PKT_DRM_HDR, RX_PKT_DRM_LEN, RX_TIM_HACT_BLK, RX_TIM_HACT_RAW, RX_TIM_HFP_RAW,
            RX_TIM_HFP_SYNC, RX_TIM_HTOT, RX_TIM_STS, RX_TIM_VACT, RX_TIM_VACT_BLK, RX_TIM_VTOT,
        };

        let make_locked = |drm: &[u8; RX_PKT_DRM_LEN]| -> LiveStatus {
            let mut mock = MockTransport::for_model(ChipModel::Ms2130);
            let put_u32 = |x: &mut [u8], addr: u16, val: u32| {
                let off = usize::from(addr);
                x[off..off + 4].copy_from_slice(&val.to_le_bytes());
            };
            {
                let x = mock.xdata_mut();
                put_u32(x, RX_TIM_STS, MD_STS_SYNC_VALID);
                put_u32(x, RX_TIM_HTOT, 2200u32 << 16);
                put_u32(x, RX_TIM_HACT_RAW, (280u32 << 16) | 1920);
                put_u32(x, RX_TIM_HACT_BLK, (280u32 << 16) | 1920);
                put_u32(x, RX_TIM_HFP_RAW, (44u32 << 16) | 88);
                put_u32(x, RX_TIM_HFP_SYNC, (44u32 << 16) | 88);
                put_u32(x, RX_TIM_VACT_BLK, (45u32 << 16) | 1080);
                put_u32(x, RX_TIM_VACT, 1080);
                put_u32(x, RX_TIM_VTOT, 1125);
                x[usize::from(RX_PKT_DRM_HDR)..usize::from(RX_PKT_DRM_HDR) + RX_PKT_DRM_LEN]
                    .copy_from_slice(drm);
            }
            let mut dev = Device::probe(mock).unwrap();
            dev.read_status().unwrap()
        };

        let sdr_st = make_locked(&[0u8; RX_PKT_DRM_LEN]);
        assert_eq!(sdr_st.hdr, None);
        assert!(!format_live_status(&sdr_st).contains("HDR:"));
        let sdr_json = serde_json::to_value(&sdr_st).unwrap();
        assert!(sdr_json.get("hdr").is_none());

        let mut concise = [0u8; RX_PKT_DRM_LEN];
        concise[0..6].copy_from_slice(&[0x01, 0x1A, 0x00, 0x00, 0x5C, 0x02]);
        let concise_st = make_locked(&concise);
        assert_eq!(concise_st.hdr.unwrap().eotf, HdrEotf::Pq);
        let concise_txt = format_live_status(&concise_st);
        assert!(concise_txt.contains("HDR:          PQ/HDR10 (metadata=Type1)\n"));

        let mut full = [0u8; RX_PKT_DRM_LEN];
        full[0] = 0x01;
        full[1] = 0x1A;
        full[5] = 0x02;
        full[6] = 0x00;
        full[23..25].copy_from_slice(&1000u16.to_le_bytes());
        full[25..27].copy_from_slice(&50u16.to_le_bytes());
        full[27..29].copy_from_slice(&1000u16.to_le_bytes());
        full[29..31].copy_from_slice(&400u16.to_le_bytes());
        let sum = full[5..31].iter().fold(
            DRM_INFOFRAME_TYPE
                .wrapping_add(full[0])
                .wrapping_add(full[1]),
            |a, &b| a.wrapping_add(b),
        );
        full[4] = 0u8.wrapping_sub(sum);
        let full_st = make_locked(&full);
        let full_txt = format_live_status(&full_st);
        assert!(full_txt.contains(
            "HDR:          PQ/HDR10 (metadata=Type1, MaxCLL=1000 nits, MaxFALL=400 nits, Mastering=1000/0.005 nits)\n"
        ));
        let full_json = serde_json::to_value(&full_st).unwrap();
        assert_eq!(full_json["hdr"]["eotf"], "pq");
        assert_eq!(full_json["hdr"]["metadata_id"], 0);
        assert_eq!(full_json["hdr"]["max_cll"], 1000);
        assert_eq!(full_json["hdr"]["max_fall"], 400);
        assert_eq!(full_json["hdr"]["max_display_mastering_lum"], 1000);
        assert_eq!(full_json["hdr"]["min_display_mastering_lum"], 50);

        use ms213xtool::proto::regs::{TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_TELEMETRY_BASE};
        let mut expired_mock = MockTransport::for_model(ChipModel::Ms2130);
        let put_u32 = |x: &mut [u8], addr: u16, val: u32| {
            let off = usize::from(addr);
            x[off..off + 4].copy_from_slice(&val.to_le_bytes());
        };
        {
            let x = expired_mock.xdata_mut();
            put_u32(x, RX_TIM_STS, MD_STS_SYNC_VALID);
            put_u32(x, RX_TIM_HTOT, 2200u32 << 16);
            put_u32(x, RX_TIM_HACT_RAW, (280u32 << 16) | 1920);
            put_u32(x, RX_TIM_HACT_BLK, (280u32 << 16) | 1920);
            put_u32(x, RX_TIM_HFP_RAW, (44u32 << 16) | 88);
            put_u32(x, RX_TIM_HFP_SYNC, (44u32 << 16) | 88);
            put_u32(x, RX_TIM_VACT_BLK, (45u32 << 16) | 1080);
            put_u32(x, RX_TIM_VACT, 1080);
            put_u32(x, RX_TIM_VTOT, 1125);
            x[usize::from(RX_PKT_DRM_HDR)..usize::from(RX_PKT_DRM_HDR) + RX_PKT_DRM_LEN]
                .copy_from_slice(&concise);
            let tm = usize::from(XRAM_TELEMETRY_BASE);
            x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
            x[tm + 2] = TELEMETRY_VER;
            x[tm + 3] = 5;
            x[tm + 4] = 0x0B; // hdr_valid = false
            x[tm + 5] = 4;
            x[tm + 0x18] = 0xFF;
        }
        let mut expired_dev = Device::probe(expired_mock).unwrap();
        let expired_st = expired_dev.read_status().unwrap();
        assert_eq!(expired_st.hdr, None);
        let expired_txt = format_live_status(&expired_st);
        assert!(!expired_txt.contains("HDR:"));
        assert!(expired_txt.contains("hdr_eotf=none"));
        let expired_json = serde_json::to_value(&expired_st).unwrap();
        assert!(expired_json.get("hdr").is_none());
    }

    #[test]
    fn format_telemetry_fast_renders_locked_hdr_dvi_interlaced_and_nosig() {
        use ms213xtool::proto::regs::{
            TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_TELEMETRY_LEN, decode_telemetry_mirror,
        };

        let mut buf = [0u8; XRAM_TELEMETRY_LEN];
        buf[0..2].copy_from_slice(&TELEMETRY_MAGIC);
        buf[2] = TELEMETRY_VER;
        buf[3] = 42;
        buf[4] = 0x01 | 0x02 | 0x08 | 0x20 | 0x40 | 0x80;
        buf[5] = 4;
        buf[6..8].copy_from_slice(&1920u16.to_le_bytes());
        buf[8..10].copy_from_slice(&1080u16.to_le_bytes());
        buf[10..12].copy_from_slice(&5994u16.to_le_bytes());
        buf[12..14].copy_from_slice(&14850u16.to_le_bytes());
        buf[0x0E] = 2 | (1 << 2); // YCbCr444, 10bpc, PR=0
        buf[0x0F] = 9; // BT.2020
        buf[0x10] = 16;
        buf[0x12..0x14].copy_from_slice(&1920u16.to_le_bytes());
        buf[0x14..0x16].copy_from_slice(&1080u16.to_le_bytes());
        buf[0x16] = 60;
        buf[0x17] = 1; // YUY2
        buf[0x18] = 2; // PQ/HDR10
        buf[0x19] = 0x83; // sink_active + runtime override
        buf[0x1A] = 0x02; // 48 kHz
        buf[0x1B] = 60;
        buf[0x1C..0x20].copy_from_slice(&123_456u32.to_le_bytes());

        let locked = decode_telemetry_mirror(&buf).unwrap();
        let locked_txt = format_telemetry_fast(&locked);
        assert!(locked_txt.contains(
            "State:        locked (rx_state=4, video_running=true, av_muted=false, hdcp=false, gcp_avmute=false)\n"
        ));
        assert!(locked_txt.contains("Signal:       present (mode=HDMI, sync=+H+V)\n"));
        assert!(locked_txt.contains(
            "Input:        1920x1080p @ 59.94 Hz (pixclk=148.50 MHz, YCbCr 4:4:4, 10bpc, PR=0, colorimetry=BT.2020(9), VIC=16, interlaced=false)\n"
        ));
        assert!(locked_txt.contains("Output:       1920x1080 @ 60 fps (YUY2)\n"));
        assert!(locked_txt.contains("HDR:          PQ/HDR10 (eotf=pq_hdr10(2))\n"));
        assert!(locked_txt.contains("EDID:         sink_active(3) runtime_override=true\n"));
        assert!(locked_txt.contains("Audio:        48000 Hz (IEC958=0x02)\n"));
        assert!(locked_txt.contains("VSYNC:        123456 (60 fps, seq=42)\n"));

        buf[4] = 0x01 | 0x10; // signal_present | interlaced, hdmi_flag=false, hdr_valid=false
        buf[6..8].copy_from_slice(&720u16.to_le_bytes());
        buf[8..10].copy_from_slice(&480u16.to_le_bytes());
        buf[12..14].copy_from_slice(&2700u16.to_le_bytes());
        buf[0x0E] = 1 << 4; // RGB, 8bpc, PR=1
        buf[0x0F] = 1; // BT.601
        buf[0x10] = 6;
        buf[0x17] = 2; // MJPEG
        buf[0x18] = 0xFF;
        buf[0x1A] = 0x00; // 44.1 kHz
        let dvi_txt = format_telemetry_fast(&decode_telemetry_mirror(&buf).unwrap());
        assert!(dvi_txt.contains("Signal:       present (mode=DVI, sync=-H-V)\n"));
        assert!(dvi_txt.contains(
            "Input:        720x480i @ 59.94 Hz (pixclk=27.00 MHz, RGB, 8bpc, PR=1, colorimetry=BT.601(1), VIC=6, interlaced=true)\n"
        ));
        assert!(dvi_txt.contains("Output:       1920x1080 @ 60 fps (MJPEG)\n"));
        assert!(!dvi_txt.contains("HDR:"));
        assert!(dvi_txt.contains("Audio:        44100 Hz (IEC958=0x00)\n"));

        buf[4] = 0x00;
        buf[5] = 0;
        buf[0x19] = 0x00;
        let nosig_txt = format_telemetry_fast(&decode_telemetry_mirror(&buf).unwrap());
        assert!(nosig_txt.contains(
            "State:        no_signal (rx_state=0, video_running=false, av_muted=false, hdcp=false, gcp_avmute=false)\n"
        ));
        assert!(nosig_txt.contains("Signal:       none (mode=none)\n"));
        assert!(nosig_txt.contains("Input:        none\n"));
        assert!(!nosig_txt.contains("HDR:"));
        assert!(nosig_txt.contains("EDID:         fallback(0) runtime_override=false\n"));

        buf[0x11] = 0xC0 | 0x21;
        let hdcp_tm = decode_telemetry_mirror(&buf).unwrap();
        let hdcp_txt = format_telemetry_fast(&hdcp_tm);
        assert!(hdcp_txt.contains(
            "State:        no_signal (rx_state=0, video_running=false, av_muted=false, hdcp=true, gcp_avmute=true)\n"
        ));
        let hdcp_json = serde_json::to_value(hdcp_tm).unwrap();
        assert_eq!(hdcp_json["avi_q_yq"], 0x21);
        assert_eq!(hdcp_json["hdcp_encrypted"], true);
        assert_eq!(hdcp_json["gcp_avmute"], true);
    }

    #[test]
    fn format_chip_info_displays_open_cfg2_cold_reset_and_flash_report_outcomes() {
        use ms213xtool::chip::{FlashReadMethod, FlashWriteMethod};
        use ms213xtool::hid::MockOpenCfg;
        use ms213xtool::proto::cfg::{
            CAP_HDMI_TX, CAP_S_SERIES, CAP2_COLD_RESET, MscfBody, MscfCaps2, TARGET_MS2131S,
        };
        use ms213xtool::proto::chip::ChipFamily;
        use ms213xtool::proto::wire::OpenCfgInfo2;

        let open_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            5,
            &MscfBody::default(),
        );
        let dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(open_cfg))
                .unwrap();
        let mut info = dev.info().clone();
        info.open_cfg2 = Some(OpenCfgInfo2 {
            caps2: MscfCaps2::from_bits(CAP2_COLD_RESET),
            fw_patch: 2,
        });
        let info_txt = format_chip_info(&info);
        assert!(info_txt.contains(
            "Open FW Cfg:  schema=v1 target=ms2131s (0x33) fw=0.5.2 source=code_default caps=0x21 (hdmi_tx, s_series)"
        ));
        assert!(info_txt.contains("Open FW Ext:  caps2=0x01 (cold_reset)\n"));
        let info_json = serde_json::to_value(&info).unwrap();
        assert_eq!(info_json["open_cfg2"]["caps2"]["raw"], 0x01);
        assert_eq!(info_json["open_cfg2"]["caps2"]["cold_reset"], true);
        assert_eq!(info_json["open_cfg2"]["fw_patch"], 2);

        let base_report = FlashReport {
            device_path: "/dev/bus/usb/001/005".into(),
            vid: 0x345F,
            pid: 0x0001,
            family: ChipFamily::V3,
            model: ChipModel::Ms213xRomV3,
            unshifted_report1: false,
            image_size: 98_356,
            container_kind: ContainerKind::V3Banked,
            image_sha256: "a".repeat(64),
            readback_sha256: "a".repeat(64),
            reported_flash_size: 262_144,
            sectors_erased: 25,
            write_method: FlashWriteMethod::BulkReport3,
            readback_method: FlashReadMethod::BulkReport3,
            backup_verified: true,
            backup_sha256: Some("b".repeat(64)),
            exited_hid_only: true,
            cold_reboot_attempted: true,
            cold_rebooted: true,
            cold_reboot_device_path: Some("/dev/hidraw3".into()),
            cold_reboot_vid: Some(0x345F),
            cold_reboot_pid: Some(0x2133),
            warnings: Vec::new(),
        };
        let ok_txt = format_flash_report(&base_report);
        assert!(ok_txt.contains(
            "Next Step:    Cold-booted newly flashed firmware: /dev/hidraw3 (345f:2133); no USB replug needed\n"
        ));
        let ok_json = serde_json::to_value(&base_report).unwrap();
        assert_eq!(ok_json["cold_rebooted"], true);
        assert_eq!(ok_json["cold_reboot_device_path"], "/dev/hidraw3");

        let mut timeout_report = base_report.clone();
        timeout_report.exited_hid_only = false;
        timeout_report.cold_rebooted = false;
        timeout_report.cold_reboot_device_path = None;
        timeout_report.cold_reboot_vid = None;
        timeout_report.cold_reboot_pid = None;
        timeout_report.warnings = vec![
            "Warning: cold reset did not re-enumerate within 10.0s on port 1-2.1; flash is 100% verified -- unplug and replug USB to boot the new firmware"
                .into(),
        ];
        let to_txt = format_flash_report(&timeout_report);
        assert!(to_txt.contains(
            "Next Step:    Warning: cold reset did not re-enumerate within 10.0s on port 1-2.1; flash is 100% verified -- unplug and replug USB to boot the new firmware\n"
        ));
        assert!(!to_txt.contains("no USB replug needed"));

        let mut soft_report = base_report;
        soft_report.cold_reboot_attempted = false;
        soft_report.cold_rebooted = false;
        soft_report.exited_hid_only = true;
        soft_report.cold_reboot_device_path = None;
        soft_report.cold_reboot_vid = None;
        soft_report.cold_reboot_pid = None;
        let soft_txt = format_flash_report(&soft_report);
        assert!(soft_txt.contains(
            "Next Step:    soft re-enum sent; unplug and replug USB to cold-boot the new firmware\n"
        ));
    }

    #[test]
    fn format_telemetry_snapshot_and_live_status_render_rich_hdmi_diag_and_stream_counters() {
        use ms213xtool::proto::hdmi::MD_STS_SYNC_VALID;
        use ms213xtool::proto::regs::{
            RX_AFIFO_STS, RX_CLKMON_VAL, RX_LINK_STS, RX_PKT_ACR_CTS, RX_PKT_ACR_N, RX_PKT_AUD_STS,
            RX_PKT_AVI_DATA, RX_PKT_AVI_HDR, RX_PKT_GCP, RX_PKT_VSI0, RX_TIM_HACT_BLK,
            RX_TIM_HACT_RAW, RX_TIM_HFP_RAW, RX_TIM_HFP_SYNC, RX_TIM_HTOT, RX_TIM_STS, RX_TIM_VACT,
            RX_TIM_VACT_BLK, RX_TIM_VTOT, TELEMETRY_EXT_MAGIC, TELEMETRY_EXT_VER, TELEMETRY_MAGIC,
            TELEMETRY_VER, XRAM_TELEMETRY_BASE, XRAM_TELEMETRY_EXT_BASE,
        };

        let mut mock = MockTransport::for_model(ChipModel::Ms2131s);
        let put_u32 = |x: &mut [u8], addr: u16, val: u32| {
            let off = usize::from(addr);
            x[off..off + 4].copy_from_slice(&val.to_le_bytes());
        };
        {
            let x = mock.xdata_mut();
            // Locked 1080p60 10-bit Deep Color YCbCr 4:4:4 BT.2020 Full Range, 16:9, Game ITC, VSI 4K VIC 1
            put_u32(x, RX_CLKMON_VAL, 0x0002_7BC1); // ~185.68 MHz TMDS
            put_u32(x, RX_LINK_STS, 0x5200_0752); // 10bpc +H+V
            put_u32(x, RX_TIM_STS, MD_STS_SYNC_VALID);
            put_u32(x, RX_TIM_HTOT, 2750u32 << 16);
            put_u32(x, RX_TIM_HACT_RAW, (350u32 << 16) | 2400);
            put_u32(x, RX_TIM_HACT_BLK, (280u32 << 16) | 1920);
            put_u32(x, RX_TIM_HFP_RAW, (55u32 << 16) | 110);
            put_u32(x, RX_TIM_HFP_SYNC, (44u32 << 16) | 88);
            put_u32(x, RX_TIM_VACT_BLK, (45u32 << 16) | 1080);
            put_u32(x, RX_TIM_VACT, 1080);
            put_u32(x, RX_TIM_VTOT, 1125);
            put_u32(x, RX_PKT_GCP, 0x0000_0050);
            put_u32(
                x,
                RX_PKT_AVI_DATA,
                2u32 | (2u32 << 5)
                    | (2u32 << 12)
                    | (3u32 << 14)
                    | (6u32 << 20)
                    | (1u32 << 23)
                    | (16u32 << 24),
            );
            put_u32(x, RX_PKT_AVI_HDR, (3u32 << 28) | (1u32 << 30));
            put_u32(x, RX_PKT_VSI0, (1u32 << 5) | (1u32 << 8));
            put_u32(x, RX_AFIFO_STS, 0x06);
            put_u32(x, RX_PKT_AUD_STS, 0x81);
            put_u32(x, RX_PKT_ACR_N, 6144);
            put_u32(x, RX_PKT_ACR_CTS, 185_625);

            // TM mirror (0x1F20..0x1F3F)
            let tm = usize::from(XRAM_TELEMETRY_BASE);
            x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
            x[tm + 2] = TELEMETRY_VER;
            x[tm + 3] = 17;
            x[tm + 4] = 0x01 | 0x02 | 0x08 | 0x20 | 0x40 | 0x80; // locked, HDMI, running, +H+V, hdr_valid
            x[tm + 5] = 4;
            x[tm + 6..tm + 8].copy_from_slice(&1920u16.to_le_bytes());
            x[tm + 8..tm + 10].copy_from_slice(&1080u16.to_le_bytes());
            x[tm + 10..tm + 12].copy_from_slice(&6000u16.to_le_bytes());
            x[tm + 12..tm + 14].copy_from_slice(&14850u16.to_le_bytes());
            x[tm + 0x0E] = 2 | (1 << 2); // YCbCr 4:4:4, 10bpc, PR=0
            x[tm + 0x0F] = 9; // BT.2020
            x[tm + 0x10] = 16;
            x[tm + 0x11] = 0x10; // YQ=1 (Full)
            x[tm + 0x12..tm + 0x14].copy_from_slice(&1920u16.to_le_bytes());
            x[tm + 0x14..tm + 0x16].copy_from_slice(&1080u16.to_le_bytes());
            x[tm + 0x16] = 60;
            x[tm + 0x17] = 1; // YUY2
            x[tm + 0x18] = 2; // PQ/HDR10
            x[tm + 0x1A] = 0x02; // 48 kHz
            x[tm + 0x1B] = 60;
            x[tm + 0x1C..tm + 0x20].copy_from_slice(&77_777u32.to_le_bytes());

            // T2 extended mirror (0x1F40..0x1F5F)
            let t2 = usize::from(XRAM_TELEMETRY_EXT_BASE);
            x[t2..t2 + 2].copy_from_slice(&TELEMETRY_EXT_MAGIC);
            x[t2 + 2] = TELEMETRY_EXT_VER;
            x[t2 + 3] = 3 | (1 << 2); // raw_bypass=3, VSI 4K
            x[t2 + 4] = 1; // HDMI VIC 1
            x[t2 + 5] = 2 | (2 << 2) | (4 << 4) | 0x80; // Underscan, 16:9, Game, cable=true
            x[t2 + 6..t2 + 8].copy_from_slice(&18562u16.to_le_bytes()); // 185.62 MHz TMDS
            x[t2 + 8..t2 + 10].copy_from_slice(&4u16.to_le_bytes()); // locks
            x[t2 + 10..t2 + 12].copy_from_slice(&1u16.to_le_bytes()); // lock_loss
            x[t2 + 12..t2 + 14].copy_from_slice(&1u16.to_le_bytes()); // sig_loss
            x[t2 + 14..t2 + 16].copy_from_slice(&1000u16.to_le_bytes());
            x[t2 + 16..t2 + 18].copy_from_slice(&50u16.to_le_bytes());
            x[t2 + 18..t2 + 20].copy_from_slice(&1000u16.to_le_bytes());
            x[t2 + 20..t2 + 22].copy_from_slice(&400u16.to_le_bytes());
            x[t2 + 22] = 0x80 | (1 << 4); // acr_active, 2ch
            x[t2 + 23] = 0x01 | 0x04 | 0x08; // hold_stream, fallback, deint bypass
            x[t2 + 24..t2 + 27].copy_from_slice(&6144u32.to_le_bytes()[..3]);
            x[t2 + 27..t2 + 30].copy_from_slice(&185_625u32.to_le_bytes()[..3]);
            x[t2 + 30..t2 + 32].copy_from_slice(&2u16.to_le_bytes()); // clk_chg
        }

        let mut dev = Device::probe(mock).unwrap();
        let snap = dev.read_telemetry_snapshot().unwrap();
        assert!(snap.ext.is_some());
        let snap_txt = format_telemetry_snapshot(&snap);
        assert!(snap_txt.contains("raw_bypass=3"));
        assert!(snap_txt.contains("cable=connected"));
        assert!(snap_txt.contains("pixclk=148.50 MHz, tmds=185.62 MHz"));
        assert!(snap_txt.contains("YCbCr 4:4:4, 10bpc, colorimetry=BT.2020(9), range=Full"));
        assert!(snap_txt.contains("aspect=16:9, scan=Underscan, itc=Game"));
        assert!(snap_txt.contains("VSI:          4K Extended HDMI_VIC=1 (3840x2160@30Hz)"));
        assert!(snap_txt.contains("MaxCLL=1000 nits, MaxFALL=400 nits, Mastering=1000/0.005 nits"));
        assert!(snap_txt.contains("ACR(N=6144, CTS=185625, measured=47998 Hz) aif_ch=2"));
        assert!(snap_txt.contains("Stream:       locks=4 lock_loss=1 sig_loss=1 clk_chg=2 nosig=hold_stream sharpness=off edid=fallback deinterlace=bypass"));

        let snap_json = serde_json::to_value(snap).unwrap();
        assert_eq!(snap_json["vsync_cnt"], 77_777);
        assert_eq!(snap_json["ext"]["raw_bypass_mode"], 3);
        assert_eq!(snap_json["ext"]["lock_loss_cnt"], 1);
        assert_eq!(snap_json["ext"]["sig_loss_cnt"], 1);

        let full_st = dev.read_status().unwrap();
        let full_txt = format_live_status(&full_st);
        assert!(full_txt.contains("pixclk=148.5"));
        assert!(full_txt.contains("colorimetry=BT.2020(9) range=Full VIC=16 aspect=16:9"));
        assert!(full_txt.contains("itc=Game sync=+H+V"));
        assert!(full_txt.contains("VSI:        4K Extended HDMI_VIC=1 (3840x2160@30Hz)"));
        assert!(full_txt.contains(
            "Stream:     locks=4 lock_loss=1 sig_loss=1 clk_chg=2 raw_bypass=3 nosig=hold_stream"
        ));
    }

    #[test]
    fn format_chip_info_displays_flash_nvs_source_and_flash_save_cap() {
        use ms213xtool::hid::MockOpenCfg;
        use ms213xtool::proto::cfg::{
            CAP_FLASH_SAVE, CAP_HDMI_TX, CAP_S_SERIES, MscfBody, TARGET_MS2131S,
        };

        let mut cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_FLASH_SAVE | CAP_S_SERIES,
            0,
            6,
            &MscfBody::default(),
        );
        cfg.nvs_active_source = true;
        let mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);
        let dev = Device::probe(mock).unwrap();
        let text = format_chip_info(dev.info());
        assert!(text.contains("source=flash_nvs"));
        assert!(text.contains("flash_save"));

        let json_val = serde_json::to_value(dev.info()).unwrap();
        assert_eq!(json_val["open_cfg"]["cfg_source"], "flash_nvs");
        assert_eq!(json_val["open_cfg"]["caps"]["flash_save"], true);
    }

    #[test]
    fn format_live_status_includes_v3_path_mode_when_present() {
        use ms213xtool::hid::MockOpenCfg;
        use ms213xtool::proto::cfg::{CAP_HDMI_TX, CAP_S_SERIES, MscfBody, TARGET_MS2131S};
        use ms213xtool::proto::video::{V3PathMode, XRAM_V3_PATH_MODE};

        let cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            6,
            &MscfBody::default(),
        );
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);
        mock.xdata_mut()[usize::from(XRAM_V3_PATH_MODE)] = 0x28;
        let mut dev = Device::probe(mock).unwrap();
        let st = dev.read_status().unwrap();
        assert_eq!(
            st.scaler.as_ref().and_then(|s| s.v3_path_mode),
            Some(V3PathMode::Direct4kMjpeg1x2m)
        );
        let txt = format_live_status(&st);
        assert!(txt.contains("path_mode=direct-4k-mjpeg-1x2m"), "txt={txt}");
        let json_val = serde_json::to_value(&st).unwrap();
        assert_eq!(json_val["scaler"]["v3_path_mode"], "direct_4k_mjpeg_1x2m");
    }

    #[test]
    fn format_telemetry_snapshot_and_live_status_render_dolby_vision_gated_on_signal() {
        use ms213xtool::proto::hdmi::MD_STS_SYNC_VALID;
        use ms213xtool::proto::regs::{
            RX_TIM_HACT_BLK, RX_TIM_HACT_RAW, RX_TIM_HFP_RAW, RX_TIM_HFP_SYNC, RX_TIM_HTOT,
            RX_TIM_STS, RX_TIM_VACT, RX_TIM_VACT_BLK, RX_TIM_VTOT, TELEMETRY_EXT_MAGIC,
            TELEMETRY_EXT_VER, TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_TELEMETRY_BASE,
            XRAM_TELEMETRY_EXT_BASE,
        };

        let make_mock = |locked: bool, sig_present: bool, cfg_bits: u8| -> MockTransport {
            let mut mock = MockTransport::for_model(ChipModel::Ms2131s);
            let put_u32 = |x: &mut [u8], addr: u16, val: u32| {
                let off = usize::from(addr);
                x[off..off + 4].copy_from_slice(&val.to_le_bytes());
            };
            let x = mock.xdata_mut();
            if locked {
                put_u32(x, RX_TIM_STS, MD_STS_SYNC_VALID);
                put_u32(x, RX_TIM_HTOT, 2200u32 << 16);
                put_u32(x, RX_TIM_HACT_RAW, (280u32 << 16) | 1920);
                put_u32(x, RX_TIM_HACT_BLK, (280u32 << 16) | 1920);
                put_u32(x, RX_TIM_HFP_RAW, (44u32 << 16) | 88);
                put_u32(x, RX_TIM_HFP_SYNC, (44u32 << 16) | 88);
                put_u32(x, RX_TIM_VACT_BLK, (45u32 << 16) | 1080);
                put_u32(x, RX_TIM_VACT, 1080);
                put_u32(x, RX_TIM_VTOT, 1125);
            }
            let tm = usize::from(XRAM_TELEMETRY_BASE);
            x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
            x[tm + 2] = TELEMETRY_VER;
            x[tm + 4] = if sig_present { 0x03 } else { 0x00 };
            let t2 = usize::from(XRAM_TELEMETRY_EXT_BASE);
            x[t2..t2 + 2].copy_from_slice(&TELEMETRY_EXT_MAGIC);
            x[t2 + 2] = TELEMETRY_EXT_VER;
            x[t2 + 23] = cfg_bits;
            mock
        };

        // Standard DV (0x90) when locked + signal_present
        let mut dev_std = Device::probe(make_mock(true, true, 0x90)).unwrap();
        let snap_std = dev_std.read_telemetry_snapshot().unwrap();
        assert!(format_telemetry_snapshot(&snap_std).contains("Dolby Vision: standard\n"));
        let st_std = dev_std.read_status().unwrap();
        assert!(format_live_status(&st_std).contains("Dolby Vision: standard\n"));

        // LLDV (0xB0) when locked + signal_present
        let mut dev_lldv = Device::probe(make_mock(true, true, 0xB0)).unwrap();
        let snap_lldv = dev_lldv.read_telemetry_snapshot().unwrap();
        assert!(format_telemetry_snapshot(&snap_lldv).contains("Dolby Vision: lldv\n"));
        let st_lldv = dev_lldv.read_status().unwrap();
        assert!(format_live_status(&st_lldv).contains("Dolby Vision: lldv\n"));

        // Legacy T2 without bit 7 (0x30) -> suppressed
        let mut dev_legacy = Device::probe(make_mock(true, true, 0x30)).unwrap();
        let snap_legacy = dev_legacy.read_telemetry_snapshot().unwrap();
        assert!(!format_telemetry_snapshot(&snap_legacy).contains("Dolby Vision:"));
        let st_legacy = dev_legacy.read_status().unwrap();
        assert!(!format_live_status(&st_legacy).contains("Dolby Vision:"));

        // Unlocked or !signal_present -> suppressed even if 0x1F57 has DV bits set
        let mut dev_nosig = Device::probe(make_mock(true, false, 0xB0)).unwrap();
        let snap_nosig = dev_nosig.read_telemetry_snapshot().unwrap();
        assert!(!format_telemetry_snapshot(&snap_nosig).contains("Dolby Vision:"));
        let st_nosig = dev_nosig.read_status().unwrap();
        assert!(!format_live_status(&st_nosig).contains("Dolby Vision:"));

        let mut dev_unlocked = Device::probe(make_mock(false, true, 0xB0)).unwrap();
        let st_unlocked = dev_unlocked.read_status().unwrap();
        assert!(!format_live_status(&st_unlocked).contains("Dolby Vision:"));
    }
}
