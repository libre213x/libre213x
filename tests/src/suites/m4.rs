// SPDX-License-Identifier: GPL-2.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::fwtool::map::parse_map_symbols_file;
use clap::Args;
use ms213xtool::proto::cfg::{V3_BANK0_MIRROR_DST, V3_MIRROR_LEN, find_mscf_magic_positions};

use crate::EmuError;
use crate::fixtures::{
    HdmiModeSpec, build_dirty_hdmi20_edid_256, build_dvi_edid_128, build_eddc_blockmap_384, gd,
    hdmi_mode, hid_get, hid_set, load_edid_ref_for, make_flash_with_serial, make_vs_probe_q, r16,
    set_if_req, uac_get, uac_set, uvc_set,
};
use crate::periph::{BusOp, HostStep, WaitCond};
use crate::runner::{ProfileResult, run_m4_sim};

#[derive(Debug, Clone, Args)]
pub struct M4Args {
    #[arg(long)]
    pub v3: bool,
    #[arg(long, value_parser = ["ms2130", "ms2131", "ms2130s", "ms2131s"])]
    pub target: String,
    #[arg(long)]
    pub seq: bool,
    #[arg(long)]
    pub fw_dir: Option<PathBuf>,
    pub code: PathBuf,
    pub map: PathBuf,
    pub bin: PathBuf,
}

fn frame_dims(frm: u8) -> (u16, u16) {
    match frm {
        1 => (1920, 1080),
        2 => (1280, 720),
        3 => (640, 480),
        4 => (1600, 1200),
        5 => (800, 600),
        6 => (640, 360),
        _ => (0, 0),
    }
}

fn lock_mode_spec(name: &str) -> Result<(HdmiModeSpec, u16, u16), EmuError> {
    let spec = hdmi_mode(name)
        .ok_or_else(|| EmuError::Assertion(format!("unknown HDMI mode '{name}'")))?;
    let (w, h) = match name {
        "1080p60_rgb" | "1080p50_rgb" => (1920, 1080),
        "720p60_hdmi" | "720p60_dvi" => (1280, 720),
        "4k30_y444" => (3840, 2160),
        other => {
            return Err(EmuError::Assertion(format!(
                "unsupported lock mode '{other}'"
            )));
        }
    };
    Ok((spec, w, h))
}

fn sym_u16(syms: &BTreeMap<String, u32>, name: &str) -> Result<usize, EmuError> {
    syms.get(name)
        .map(|&v| (v & 0xFFFF) as usize)
        .ok_or_else(|| EmuError::Assertion(format!("missing symbol '{name}' in .map")))
}

fn find_mscf(code: &[u8], v3: bool) -> Result<usize, EmuError> {
    let mut matches = find_mscf_magic_positions(code);
    if v3 {
        matches
            .retain(|&m| !(V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN).contains(&m));
    }
    if matches.len() != 1 {
        return Err(EmuError::Assertion(format!(
            "expected unique MSCF in CODE, found {matches:X?}"
        )));
    }
    Ok(matches[0])
}

fn uvc_set_step(
    name: impl Into<String>,
    cs: u8,
    entity: u8,
    iface: u8,
    payload: &[u8],
) -> HostStep {
    let (setup, data) = uvc_set(cs, entity, iface, payload, 0);
    HostStep::control_out(name, setup, data)
}

fn uac_set_step(name: impl Into<String>, cs: u8, entity: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = uac_set(cs, entity, payload, 2, 0);
    HostStep::control_out(name, setup, data)
}

fn hid_cfg_steps(name: &str, payload8: [u8; 8], numbered: bool, iface: u8) -> [HostStep; 2] {
    if numbered {
        let mut pkt = [0u8; 9];
        pkt[0] = 0x01;
        pkt[1..9].copy_from_slice(&payload8);
        let (setup, data) = hid_set(0x0301, iface, &pkt);
        [
            HostStep::control_out(format!("s_{name}"), setup, data),
            HostStep::control_in(format!("g_{name}"), hid_get(0x0301, iface, 9)),
        ]
    } else {
        let (setup, data) = hid_set(0x0300, iface, &payload8);
        [
            HostStep::control_out(format!("s_{name}"), setup, data),
            HostStep::control_in(format!("g_{name}"), hid_get(0x0300, iface, 8)),
        ]
    }
}

fn hid_cfg_reply<'a>(
    res: &'a ProfileResult,
    name: &str,
    numbered: bool,
) -> Result<&'a [u8], EmuError> {
    let raw = res.first_bytes(&format!("g_{name}"))?;
    if numbered {
        if raw.len() != 9 || raw[0] != 0x01 {
            return Err(EmuError::Assertion(format!(
                "{name}: bad numbered HID reply (len={})",
                raw.len()
            )));
        }
        Ok(&raw[1..])
    } else {
        if raw.len() != 8 {
            return Err(EmuError::Assertion(format!(
                "{name}: bad unnumbered HID reply (len={})",
                raw.len()
            )));
        }
        Ok(raw)
    }
}

fn resolve_fw_dir_for_m4(fw_dir: Option<&Path>, code_path: &Path) -> Option<PathBuf> {
    if let Some(d) = fw_dir {
        return Some(d.to_path_buf());
    }
    if let Some(d) = crate::fixtures::resolve_fw_dir(None) {
        return Some(d);
    }
    let abs = fs::canonicalize(code_path).ok()?;
    for anc in abs.ancestors() {
        if anc.join("firmware/src/edid.c").is_file() {
            return Some(anc.join("firmware"));
        }
        if anc.join("src/edid.c").is_file() {
            return Some(anc.to_path_buf());
        }
    }
    None
}

fn stress_s_lock(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<String, EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let sc_in_w: usize = if v3 { 0xF610 } else { 0xF604 };
    let sc_in_h: usize = if v3 { 0xF612 } else { 0xF60C };

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });
    let is_nosig = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0 && (c.x[mute_reg] & 1) == 1
    });

    let cycle_modes = ["1080p60_rgb", "720p60_hdmi", "4k30_y444", "720p60_dvi"];
    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::ep7_in(400_000),
    ];

    for i in 0..20usize {
        let mode_name = cycle_modes[i % cycle_modes.len()];
        if i % 5 == 0 && mode_name != "720p60_hdmi" {
            script.push(HostStep::hdmi_glitch(mode_name, false));
        } else {
            let (spec, _w, _h) = lock_mode_spec(mode_name)?;
            script.push(HostStep::hdmi_raw_mode(mode_name, spec));
        }
        script.push(HostStep::hdmi_wait_cond(
            format!("lock_{i}"),
            is_locked.clone(),
            2_500_000,
        ));
        script.push(HostStep::snapshot(format!("lock_{i}")));
        script.push(HostStep::hdmi_unplug());
        script.push(HostStep::hdmi_wait_cond(
            format!("nosig_{i}"),
            is_nosig.clone(),
            1_500_000,
        ));
        script.push(HostStep::snapshot(format!("nosig_{i}")));
    }

    let res = run_m4_sim(code, flash_bytes, script, v3, syms, 4, 35_000_000, false)?;

    for i in 0..20usize {
        let mode_name = cycle_modes[i % cycle_modes.len()];
        let (_spec, src_w, src_h) = lock_mode_spec(mode_name)?;
        let exp_in_w = if !v3 && src_h == 2160 {
            src_w / 2
        } else {
            src_w
        };
        let exp_in_h = if !v3 && src_h == 2160 {
            src_h / 2
        } else {
            src_h
        };

        let xl = &res.snapshot(&format!("lock_{i}"))?.x;
        if xl[sig_addr] != 1
            || xl[rx_st_addr] != 4
            || (xl[mute_reg] & 1) != 0
            || xl[vrun_addr] != 1
            || xl[slive_addr] != 1
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOCK cycle {i} ({mode_name}) not locked+streaming"
            )));
        }
        let got_w = r16(&xl[..], sc_in_w);
        let got_h = r16(&xl[..], sc_in_h);
        if got_w != exp_in_w || got_h != exp_in_h {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOCK cycle {i} ({mode_name}): scaler_in=({got_w}x{got_h}) want ({exp_in_w}x{exp_in_h})"
            )));
        }
        let xn = &res.snapshot(&format!("nosig_{i}"))?.x;
        if xn[sig_addr] != 0
            || xn[rx_st_addr] != 0
            || (xn[mute_reg] & 1) != 1
            || xn[vrun_addr] != 1
            || xn[slive_addr] != 1
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOCK cycle {i} ({mode_name}) nosig state mismatch"
            )));
        }
    }

    Ok(format!("S-LOCK=20/20(maxSP=0x{:02X})", res.max_sp))
}

fn stress_s_fmt(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<String, EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let cur_fmt_addr = sym_u16(syms, "_cur_format")?;
    let cur_frm_addr = sym_u16(syms, "_cur_frame")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let iso_ctl: usize = if v3 { 0xF720 } else { 0xF120 };
    let mjpeg_base: usize = if v3 { 0xFE00 } else { 0xF800 };
    let out_w_reg: usize = if v3 { 0xF624 } else { 0xF606 };
    let out_h_reg: usize = if v3 { 0xF628 } else { 0xF60E };

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });

    let fmt_seq: Vec<(u8, u8, u32, u16)> = if v3 {
        vec![
            (1, 1, 166_666, 0),
            (2, 1, 166_666, 7500),
            (3, 1, 166_666, 0),
            (4, 1, 166_666, 0),
            (1, 2, 166_666, 0),
            (2, 2, 166_666, 5500),
            (3, 2, 166_666, 0),
            (4, 2, 166_666, 0),
            (1, 3, 166_666, 0),
            (2, 3, 166_666, 3500),
            (3, 3, 166_666, 0),
            (4, 1, 166_666, 0),
            (2, 1, 333_333, 2000),
            (4, 1, 166_666, 0),
            (3, 2, 166_666, 0),
            (1, 1, 333_333, 0),
            (4, 3, 166_666, 0),
            (2, 2, 166_666, 7500),
            (4, 1, 166_666, 0),
            (1, 2, 166_666, 0),
            (3, 1, 166_666, 0),
            (2, 3, 166_666, 5500),
            (4, 1, 166_666, 0),
            (1, 1, 166_666, 0),
        ]
    } else {
        let base_v2 = [
            (1u8, 1u8, 166_666u32, 0u16),
            (2, 1, 166_666, 7500),
            (1, 2, 166_666, 0),
            (2, 2, 166_666, 5500),
            (1, 3, 166_666, 0),
            (2, 3, 166_666, 3500),
            (2, 1, 333_333, 2000),
            (1, 1, 333_333, 0),
        ];
        [base_v2, base_v2, base_v2].concat()
    };

    let ep83_get_st: [u8; 8] = [0x82, 0x00, 0x00, 0x00, 0x83, 0x00, 0x02, 0x00];
    let ep83_set_halt: [u8; 8] = [0x02, 0x03, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];
    let ep83_clr_halt: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("fmt_lock", is_locked, 2_500_000),
        uvc_set_step("c_init", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::ep7_in(400_000),
    ];

    for (i, &(fmt, frm, iv, qual)) in fmt_seq.iter().enumerate() {
        let mode = i % 4;
        if mode == 1 {
            script.push(HostStep::control_in(format!("si0_{i}"), set_if_req(1, 0)));
            script.push(HostStep::control_in(format!("ch1_{i}"), ep83_clr_halt));
            script.push(HostStep::wait(35_000));
            script.push(uvc_set_step(
                format!("cm_{i}"),
                2,
                0,
                1,
                &make_vs_probe_q(fmt, frm, iv, qual),
            ));
            script.push(HostStep::ep7_in(380_000));
        } else if mode == 2 {
            script.push(HostStep::control_in(format!("ch_{i}"), ep83_clr_halt));
            script.push(HostStep::wait(35_000));
            script.push(uvc_set_step(
                format!("cm_{i}"),
                2,
                0,
                1,
                &make_vs_probe_q(fmt, frm, iv, qual),
            ));
            script.push(HostStep::ep7_in(380_000));
        } else if mode == 3 && (i == 3 || i == 15) {
            script.push(HostStep::control_in(format!("sh_{i}"), ep83_set_halt));
            script.push(HostStep::control_in(format!("st_h_{i}"), ep83_get_st));
            script.push(HostStep::control_in(format!("ch_{i}"), ep83_clr_halt));
            script.push(HostStep::control_in(format!("st_c_{i}"), ep83_get_st));
            script.push(HostStep::wait(35_000));
            script.push(uvc_set_step(
                format!("cm_{i}"),
                2,
                0,
                1,
                &make_vs_probe_q(fmt, frm, iv, qual),
            ));
            script.push(HostStep::ep7_in(380_000));
        } else {
            script.push(uvc_set_step(
                format!("cm_{i}"),
                2,
                0,
                1,
                &make_vs_probe_q(fmt, frm, iv, qual),
            ));
            script.push(HostStep::wait(500_000));
        }
        script.push(HostStep::control_in(format!("epst_{i}"), ep83_get_st));
        script.push(HostStep::snapshot(format!("fmt_{i}")));
    }

    let res = run_m4_sim(code, flash_bytes, script, v3, syms, 4, 36_000_000, false)?;

    for hi in [3usize, 15] {
        if res.first_bytes(&format!("st_h_{hi}"))? != [0x01, 0x00] {
            return Err(EmuError::Assertion(format!(
                "{target} SET_HALT status mismatch"
            )));
        }
        if res.first_bytes(&format!("st_c_{hi}"))? != [0x00, 0x00] {
            return Err(EmuError::Assertion(format!(
                "{target} CLEAR_HALT status mismatch"
            )));
        }
    }

    for (i, &(fmt, frm, _iv, _qual)) in fmt_seq.iter().enumerate() {
        if res.first_bytes(&format!("epst_{i}"))? != [0x00, 0x00] {
            return Err(EmuError::Assertion(format!(
                "{target} S-FMT cycle {i} EP 0x83 wedged halted!"
            )));
        }
        let xs = &res.snapshot(&format!("fmt_{i}"))?.x;
        let (w, h) = frame_dims(frm);
        if xs[vrun_addr] != 1
            || xs[slive_addr] != 1
            || xs[iso_ctl] != 0x89
            || xs[cur_fmt_addr] != fmt
            || xs[cur_frm_addr] != frm
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-FMT cycle {i} stream/format state mismatch"
            )));
        }
        let got_w = r16(&xs[..], out_w_reg);
        let got_h = r16(&xs[..], out_h_reg);
        if got_w != w || got_h != h {
            return Err(EmuError::Assertion(format!(
                "{target} S-FMT cycle {i}: out=({got_w}x{got_h}) want ({w}x{h})"
            )));
        }
        if (xs[0xF04C] & 0x01) != 0x01 || (xs[0xF04D] & 0x60) != 0x60 {
            return Err(EmuError::Assertion(format!(
                "{target} S-FMT cycle {i} F04C/F04D mismatch"
            )));
        }

        if fmt == 2 {
            if (xs[0xF04C] & 0x02) != 0x02
                || xs[mjpeg_base + 0x20] != 0x01
                || &xs[mjpeg_base..mjpeg_base + 4] != b"\x00\x00\x00\x01"
                || r16(&xs[..], mjpeg_base + 0x21) != w
                || r16(&xs[..], mjpeg_base + 0x23) != h
            {
                return Err(EmuError::Assertion(format!(
                    "{target} S-FMT cycle {i} MJPEG armed regs mismatch"
                )));
            }
        } else if (xs[0xF04C] & 0x02) != 0x00
            || xs[mjpeg_base + 0x20] != 0x00
            || &xs[mjpeg_base..mjpeg_base + 4] != b"\x00\x00\x00\x00"
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-FMT cycle {i} stale MJPEG regs!"
            )));
        }

        if v3 {
            if fmt == 4 && frm == 1 {
                if xs[0x1F00] != 0x20
                    || xs[0xF007] != 0x08
                    || xs[0xF136] != 0x0C
                    || xs[0xFC80] != 0x00
                    || xs[0xFC8E] != 0x11
                    || xs[0xFC8F] != 0x11
                {
                    return Err(EmuError::Assertion(format!(
                        "{target} S-FMT cycle {i} RGB24 bypass regs mismatch"
                    )));
                }
            } else {
                if xs[0x1F00] == 0x20 {
                    return Err(EmuError::Assertion(format!(
                        "{target} S-FMT cycle {i} stale PATH_MODE=0x20!"
                    )));
                }
                if fmt == 2 {
                    if xs[0x1F00] != 0x02 || (xs[0xF007] & 0x8B) != 0x8B {
                        return Err(EmuError::Assertion(format!(
                            "{target} S-FMT cycle {i} MJPEG path/F007 mismatch"
                        )));
                    }
                } else if fmt == 3 {
                    if (xs[0xF007] & 0x8B) != 0x0B {
                        return Err(EmuError::Assertion(format!(
                            "{target} S-FMT cycle {i} NV12 F007=0x{:02X}",
                            xs[0xF007]
                        )));
                    }
                } else if (xs[0xF007] & 0x8B) != 0x8B {
                    return Err(EmuError::Assertion(format!(
                        "{target} S-FMT cycle {i} scaler F007=0x{:02X}",
                        xs[0xF007]
                    )));
                }
                if fmt != 4 && xs[0xF136] != 0x00 {
                    return Err(EmuError::Assertion(format!(
                        "{target} S-FMT cycle {i} stale 0xF136=0x{:02X}",
                        xs[0xF136]
                    )));
                }
            }
        }
    }

    if res.model.m4_f620_strobes < 24 {
        return Err(EmuError::Assertion(format!(
            "{target} S-FMT too few f620 strobes: {}",
            res.model.m4_f620_strobes
        )));
    }
    if res.model.cap_enables.len() != res.model.cap_disables.len() + 1 {
        return Err(EmuError::Assertion(format!(
            "{target} S-FMT unbalanced capture transitions: en={} dis={}",
            res.model.cap_enables.len(),
            res.model.cap_disables.len()
        )));
    }
    Ok(format!(
        "S-FMT=24/24(f620={},cap={}/{})",
        res.model.m4_f620_strobes,
        res.model.cap_enables.len(),
        res.model.cap_disables.len()
    ))
}

fn stress_s_zlen_burst(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<String, EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let iso_ctl: usize = if v3 { 0xF720 } else { 0xF120 };
    let sc_in_w: usize = if v3 { 0xF610 } else { 0xF604 };
    let sc_in_h: usize = if v3 { 0xF612 } else { 0xF60C };

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });
    let is_live = WaitCond::new(move |c, _m| {
        c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && (c.x[0xF04C] & 0x01) == 0x01
    });

    let burst_modes = [
        "720p60_hdmi",
        "1080p60_rgb",
        "4k30_y444",
        "1080p60_rgb",
        "720p60_hdmi",
        "1080p60_rgb",
        "4k30_y444",
        "1080p60_rgb",
        "720p60_hdmi",
        "1080p60_rgb",
        "4k30_y444",
        "1080p60_rgb",
    ];

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::ep7_in(20_000),
        HostStep::hdmi_wait_cond("zb_live", is_live, 800_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("zb_init", is_locked, 2_500_000),
        HostStep::snapshot("zb_base"),
    ];

    for (i, &mname) in burst_modes.iter().enumerate() {
        if v3 && i == 8 {
            script.push(uvc_set_step(
                "c_rgb24",
                2,
                0,
                1,
                &make_vs_probe_q(4, 1, 166_666, 0),
            ));
            script.push(HostStep::hdmi_wait_cond(
                "zb_rgb24",
                WaitCond::new(|c, _m| c.x[0x1F00] == 0x20),
                400_000,
            ));
            script.push(HostStep::snapshot("zb_pre8"));
        }
        let (spec, src_w, src_h) = lock_mode_spec(mname)?;
        let exp_in_w = if !v3 && src_h == 2160 {
            src_w / 2
        } else {
            src_w
        };
        let exp_in_h = if !v3 && src_h == 2160 {
            src_h / 2
        } else {
            src_h
        };
        let prev_snap = if i == 0 {
            "zb_base".to_string()
        } else if v3 && i == 8 {
            "zb_pre8".to_string()
        } else {
            format!("zb_{}", i - 1)
        };
        script.push(HostStep::hdmi_raw_mode(mname, spec));
        script.push(HostStep::hdmi_wait_cond(
            format!("zb_{i}"),
            WaitCond::new(move |c, m| {
                let Some(base) = m.snapshots.get(&prev_snap) else {
                    return false;
                };
                m.cap_disables.len() > base.cap_disables
                    && m.cap_enables.len() > base.cap_enables
                    && m.cap_enables.len() == m.cap_disables.len() + 1
                    && c.x[sig_addr] == 1
                    && c.x[rx_st_addr] == 4
                    && (c.x[mute_reg] & 1) == 0
                    && r16(&c.x[..], sc_in_w) == exp_in_w
                    && r16(&c.x[..], sc_in_h) == exp_in_h
            }),
            2_500_000,
        ));
        script.push(HostStep::snapshot(format!("zb_{i}")));
    }

    let res = run_m4_sim(code, flash_bytes, script, v3, syms, 4, 26_000_000, false)?;
    let base_dis = res.snapshot("zb_base")?.cap_disables;
    let mut prev_dis = base_dis;
    let mut prev_en = res.snapshot("zb_base")?.cap_enables;

    for (i, &mname) in burst_modes.iter().enumerate() {
        let (_spec, src_w, src_h) = lock_mode_spec(mname)?;
        let exp_in_w = if !v3 && src_h == 2160 {
            src_w / 2
        } else {
            src_w
        };
        let exp_in_h = if !v3 && src_h == 2160 {
            src_h / 2
        } else {
            src_h
        };
        let sn = res.snapshot(&format!("zb_{i}"))?;
        let xs = &sn.x;
        if xs[sig_addr] != 1
            || xs[rx_st_addr] != 4
            || (xs[mute_reg] & 1) != 0
            || xs[vrun_addr] != 1
            || xs[slive_addr] != 1
            || xs[iso_ctl] != 0x89
            || r16(&xs[..], sc_in_w) != exp_in_w
            || r16(&xs[..], sc_in_h) != exp_in_h
            || (xs[0xF04C] & 0x01) != 0x01
            || (xs[0xF04D] & 0x60) != 0x60
            || (xs[0xF050] & 0x01) != 0x00
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-ZLEN-BURST {i} ({mname}) state mismatch"
            )));
        }

        let d_dis = sn.cap_disables - prev_dis;
        let d_en = sn.cap_enables - prev_en;
        if d_dis == 0 || d_dis != d_en {
            return Err(EmuError::Assertion(format!(
                "{target} S-ZLEN-BURST {i} ({mname}) unbalanced capture restart: dis={d_dis} en={d_en}"
            )));
        }
        prev_dis = sn.cap_disables;
        prev_en = sn.cap_enables;

        if v3 && i >= 8 {
            if mname == "1080p60_rgb" {
                if xs[0x1F00] != 0x20 || xs[0xF007] != 0x08 {
                    return Err(EmuError::Assertion(format!(
                        "{target} S-ZLEN-BURST {i} RGB24 bypass mismatch"
                    )));
                }
            } else if mname == "4k30_y444" {
                if xs[0x1F00] != 0x01 || (xs[0xF007] & 0x8B) != 0x0B {
                    return Err(EmuError::Assertion(format!(
                        "{target} S-ZLEN-BURST {i} 4k30 slow path mismatch"
                    )));
                }
            } else if xs[0x1F00] != 0x02 || (xs[0xF007] & 0x8B) != 0x8B {
                return Err(EmuError::Assertion(format!(
                    "{target} S-ZLEN-BURST {i} 720p path mismatch"
                )));
            }
        } else if v3 {
            if mname == "4k30_y444" {
                if xs[0x1F00] != 0x01 || (xs[0xF007] & 0x8B) != 0x0B {
                    return Err(EmuError::Assertion(format!(
                        "{target} S-ZLEN-BURST {i} 4k30 path mismatch"
                    )));
                }
            } else if xs[0x1F00] != 0x02 || (xs[0xF007] & 0x8B) != 0x8B {
                return Err(EmuError::Assertion(format!(
                    "{target} S-ZLEN-BURST {i} YUY2 path mismatch"
                )));
            }
        } else if (xs[0xF007] & 0x03) != 0x03 {
            return Err(EmuError::Assertion(format!(
                "{target} S-ZLEN-BURST {i} V2 F007 mismatch"
            )));
        }
    }

    Ok(format!(
        "S-ZLEN-BURST=12/12(restarts={})",
        prev_dis - base_dis
    ))
}

fn stress_s_usb_hotplug(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    cap_flags: u8,
) -> Result<String, EmuError> {
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let has_xu = (cap_flags & 0x08) != 0;
    let has_uac_out = v3 && syms.contains_key("_alt_aud_out");
    let buf_cap: u16 = if v3 { 2048 } else { 1024 };
    let ep0_base: u32 = if v3 {
        if has_uac_out { 0xDC00 } else { 0xF000 }
    } else {
        0xF400
    };
    let ep0_end: u32 = ep0_base + if v3 { 0x0800 } else { 0x0400 };
    let exp_ss_cfg: usize = if v3 {
        1721 + if has_xu { 27 } else { 0 } + if has_uac_out { 90 } else { 0 }
    } else if has_xu {
        853
    } else {
        826
    };
    let exp_hs_cfg: usize = if v3 {
        1375 + if has_xu { 27 } else { 0 } + if has_uac_out { 84 } else { 0 }
    } else if has_xu {
        785
    } else {
        758
    };

    let mut script = Vec::new();
    for i in 0..10u8 {
        let is_ss = i % 2 == 0;
        let spd = if is_ss { 4 } else { 0 };
        if i > 0 {
            script.push(HostStep::usbrst_speed(spd, 90_000));
        }
        script.push(HostStep::control_in(format!("dev_{i}"), gd(1, 0, 18, 0)));
        script.push(HostStep::control_in(
            format!("addr_{i}"),
            [0x00, 0x05, 7 + i, 0x00, 0x00, 0x00, 0x00, 0x00],
        ));
        script.push(HostStep::control_in(
            format!("cfg_{i}"),
            gd(2, 0, buf_cap, 0),
        ));
        script.push(HostStep::control_in(
            format!("setcfg_{i}"),
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ));
        script.push(HostStep::control_in(
            format!("getcfg_{i}"),
            [0x80, 0x08, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00],
        ));
        script.push(HostStep::snapshot(format!("pre_cfglive_{i}")));
        script.push(HostStep::control_in(
            format!("cfglive_{i}"),
            gd(2, 0, buf_cap, 0),
        ));
        script.push(HostStep::snapshot(format!("post_cfglive_{i}")));
        script.push(uvc_set_step(
            format!("cm_{i}"),
            2,
            0,
            1,
            &make_vs_probe_q(1, 3, 333_333, 0),
        ));
        script.push(HostStep::ep7_in(320_000));
        script.push(HostStep::snapshot(format!("live_{i}")));
        if is_ss {
            script.push(HostStep::control_in(
                format!("stop_{i}"),
                [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00],
            ));
            script.push(HostStep::wait(40_000));
            script.push(HostStep::snapshot(format!("stopped_{i}")));
        }
    }

    let res = run_m4_sim(code, flash_bytes, script, v3, syms, 4, 22_000_000, false)?;
    if res.model.ep0_in_trbs.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target} S-USB-HOTPLUG observed 0 EP0 IN TRBs"
        )));
    }
    for &(bpl, sz) in &res.model.ep0_in_trbs {
        if bpl != ep0_base || bpl + sz > ep0_end {
            return Err(EmuError::Assertion(format!(
                "{target} S-USB-HOTPLUG EP0 IN TRB out of bounds: bpl=0x{bpl:04X} sz={sz}"
            )));
        }
    }

    for i in 0..10u8 {
        let is_ss = i % 2 == 0;
        let dev = res.first_bytes(&format!("dev_{i}"))?;
        let cfg = res.first_bytes(&format!("cfg_{i}"))?;
        let cfgl = res.first_bytes(&format!("cfglive_{i}"))?;
        let exp_bcd: u16 = if is_ss { 0x0320 } else { 0x0200 };
        let exp_mps0: u8 = if is_ss { 9 } else { 64 };
        let exp_len = if is_ss { exp_ss_cfg } else { exp_hs_cfg };

        if dev.len() != 18 || r16(dev, 2) != exp_bcd || dev[7] != exp_mps0 {
            return Err(EmuError::Assertion(format!(
                "{target} S-USB-HOTPLUG {i} dev mismatch"
            )));
        }
        if cfg.len() != exp_len
            || usize::from(r16(cfg, 2)) != exp_len
            || cfgl != cfg
            || res.first_bytes(&format!("getcfg_{i}"))? != [0x01]
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-USB-HOTPLUG {i} cfg/getcfg mismatch"
            )));
        }
        if res.snapshot(&format!("post_cfglive_{i}"))?.bm_video_a_head
            != res.snapshot(&format!("pre_cfglive_{i}"))?.bm_video_a_head
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-USB-HOTPLUG {i} GET_DESCRIPTOR(CFG) clobbered DMA_VIDEO_A!"
            )));
        }
        let xl = &res.snapshot(&format!("live_{i}"))?.x;
        if xl[vrun_addr] != 1 || xl[slive_addr] != 1 {
            return Err(EmuError::Assertion(format!(
                "{target} S-USB-HOTPLUG {i} failed to stream"
            )));
        }
        if is_ss {
            let xs = &res.snapshot(&format!("stopped_{i}"))?.x;
            if xs[vrun_addr] != 0 || xs[slive_addr] != 0 {
                return Err(EmuError::Assertion(format!(
                    "{target} S-USB-HOTPLUG {i} failed to stop"
                )));
            }
        }
    }

    Ok(format!(
        "S-USB-HOTPLUG=10/10(SS/HS,trbs={},0clobber)",
        res.model.ep0_in_trbs.len()
    ))
}

fn stress_s_loop_edid(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    fw_dir: Option<&Path>,
) -> Result<String, EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let tx_act_addr = sym_u16(syms, "_tx_active")?;
    let fsm_addr = sym_u16(syms, "_edid_fsm_state")?;
    let alt_aud_addr = sym_u16(syms, "_alt_aud")?;
    let aud_dirty_addr = sym_u16(syms, "_aud_mute_dirty")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let aud_sblk_ctl: usize = if v3 { 0xF700 } else { 0xF100 };
    let aud_alt: u8 = if v3 { 2 } else { 1 };

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });
    let is_stream_ready = WaitCond::new(move |c, _m| {
        c.x[vrun_addr] == 1
            && c.x[slive_addr] == 1
            && (c.x[0xF04C] & 0x01) == 0x01
            && (c.x[mute_reg] & 0x01) == 0
    });
    let is_mute_synced = WaitCond::new(move |c, _m| c.x[aud_dirty_addr] == 0);

    let dirty_256 = build_dirty_hdmi20_edid_256();
    let dvi_128 = build_dvi_edid_128();
    let eddc_384 = build_eddc_blockmap_384();
    let sinks: [(&str, &[u8], bool); 8] = [
        ("hdmi20", &dirty_256, false),
        ("dvi", &dvi_128, true),
        ("eddc", &eddc_384, false),
        ("dvi_m", &dvi_128, true),
        ("hdmi20", &dirty_256, false),
        ("dvi", &dvi_128, true),
        ("eddc", &eddc_384, false),
        ("dvi_m", &dvi_128, true),
    ];

    let edid_caps: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let cap_when = |tag: String, want_fsm: u8, want_tx: u8| {
        let caps = Arc::clone(&edid_caps);
        WaitCond::new(move |c, m| {
            if c.x[fsm_addr] == want_fsm && c.x[tx_act_addr] == want_tx {
                caps.lock()
                    .expect("lock")
                    .insert(tag.clone(), m.edid_ram.to_vec());
                true
            } else {
                false
            }
        })
    };

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, 0),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("le_lock", is_locked, 2_500_000),
        uvc_set_step("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::ep7_in(20_000),
        HostStep::hdmi_wait_cond("le_live", is_stream_ready, 1_200_000),
        HostStep::control_in("uac_on", set_if_req(3, u16::from(aud_alt))),
        HostStep::hdmi_wait_cond("le_uac_sync", is_mute_synced.clone(), 400_000),
        HostStep::ep5_nrdy(0x1000, 0),
        HostStep::wait(25_000),
        HostStep::snapshot("le_base"),
    ];

    for (i, &(kind, payload, _is_dvi)) in sinks.iter().enumerate() {
        script.push(HostStep::sink_hpd(true, Some(payload.to_vec())));
        script.push(HostStep::hdmi_wait_cond(
            format!("hp_{i}"),
            cap_when(format!("plug_{i}"), 3, 1),
            3_000_000,
        ));
        if kind == "dvi_m" {
            script.push(uac_set_step(format!("mute1_{i}"), 0x01, 2, &[0x01]));
            script.push(HostStep::hdmi_wait_cond(
                format!("m1_{i}"),
                is_mute_synced.clone(),
                300_000,
            ));
            script.push(HostStep::snapshot(format!("plug_muted_{i}")));
            script.push(uac_set_step(format!("mute0_{i}"), 0x01, 2, &[0x00]));
            script.push(HostStep::hdmi_wait_cond(
                format!("m0_{i}"),
                is_mute_synced.clone(),
                300_000,
            ));
        }
        script.push(HostStep::snapshot(format!("plug_{i}")));
        script.push(HostStep::sink_hpd(false, None));
        script.push(HostStep::hdmi_wait_cond(
            format!("un_{i}"),
            cap_when(format!("unplug_{i}"), 0, 0),
            3_000_000,
        ));
        script.push(HostStep::snapshot(format!("unplug_{i}")));
    }

    let res = run_m4_sim(code, flash_bytes, script, v3, syms, 4, 55_000_000, false)?;
    let fb_ref = load_edid_ref_for(fw_dir, v3)?;
    let exp_d09d_unmuted: u8 = u8::from(v3 && syms.contains_key("_alt_aud_out"));

    let ic_base = res.snapshot("le_base")?.ic;
    let ic_last = res.snapshot(&format!("unplug_{}", sinks.len() - 1))?.ic;
    let live_frac_wr: Vec<_> = res
        .model
        .fracpll_writes
        .iter()
        .filter(|&&(ic, _, _)| ic > ic_base && ic <= ic_last)
        .collect();
    if !live_frac_wr.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target} S-LOOP-EDID touched fracpll/CLK_GATE during live UVC TX hotplug: {:?}",
            &live_frac_wr[..live_frac_wr.len().min(8)]
        )));
    }

    let xb = &res.snapshot("le_base")?.x;
    if xb[alt_aud_addr] != aud_alt
        || xb[aud_sblk_ctl] != 0x05
        || xb[0xD09D] != exp_d09d_unmuted
        || (xb[0xF0B0] & 0x04) != 0
    {
        return Err(EmuError::Assertion(format!(
            "{target} S-LOOP-EDID baseline UAC state mismatch"
        )));
    }

    let caps = edid_caps.lock().expect("lock");
    let mut edid_checked = 0usize;
    for (i, &(kind, _payload, is_dvi)) in sinks.iter().enumerate() {
        let ed_plug = caps
            .get(&format!("plug_{i}"))
            .ok_or_else(|| EmuError::Assertion(format!("missing plug_{i} EDID capture")))?;
        let ed_un = caps
            .get(&format!("unplug_{i}"))
            .ok_or_else(|| EmuError::Assertion(format!("missing unplug_{i} EDID capture")))?;
        let out_plug =
            crate::fixtures::run_edid_decode_check(ed_plug, &format!("{target}_p{i}"), true)?;
        let _ = crate::fixtures::run_edid_decode_check(ed_un, &format!("{target}_u{i}"), true)?;
        edid_checked += 2;

        if ed_un.as_slice() != fb_ref.as_slice() {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOOP-EDID {i} unplug did not restore fallback EDID"
            )));
        }
        if !out_plug.contains("Basic audio") {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOOP-EDID {i} ({kind}) lost Basic Audio!"
            )));
        }

        let xp = &res.snapshot(&format!("plug_{i}"))?.x;
        if xp[vrun_addr] != 1
            || xp[slive_addr] != 1
            || xp[alt_aud_addr] != aud_alt
            || xp[aud_sblk_ctl] != 0x05
            || xp[0xD09D] != exp_d09d_unmuted
            || (xp[0xF0B0] & 0x04) != 0
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOOP-EDID {i} plug audio/video state mismatch"
            )));
        }
        let dvi_bit = xp[0xFB03] & 0x01;
        if is_dvi && dvi_bit != 1 || !is_dvi && dvi_bit != 0 {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOOP-EDID {i} TX DVI bit={dvi_bit} want {}",
                u8::from(is_dvi)
            )));
        }
        if kind == "dvi_m" {
            let xm = &res.snapshot(&format!("plug_muted_{i}"))?.x;
            if xm[0xD09D] != 1 || (xm[0xF0B0] & 0x04) != 0x04 {
                return Err(EmuError::Assertion(format!(
                    "{target} S-LOOP-EDID {i} DVI mute state mismatch"
                )));
            }
        }
        let xu = &res.snapshot(&format!("unplug_{i}"))?.x;
        if xu[vrun_addr] != 1
            || xu[slive_addr] != 1
            || xu[alt_aud_addr] != aud_alt
            || xu[aud_sblk_ctl] != 0x05
            || xu[0xD09D] != exp_d09d_unmuted
            || (xu[0xF0B0] & 0x04) != 0
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-LOOP-EDID {i} unplug audio/video state mismatch"
            )));
        }
    }

    Ok(format!(
        "S-LOOP-EDID=8/8(edid-decode={edid_checked}/0W/0F,UAC=OK)"
    ))
}

fn verify_hdmi_quartets(
    hdmi_bus_log: &[(bool, BusOp, u16, u8)],
    target: &str,
) -> Result<(usize, usize), EmuError> {
    let mut main_q = 0usize;
    let mut isr_ops = 0usize;
    let mut in_quartet: Option<(BusOp, u16, u16)> = None;

    for &(is_isr, rw, addr, _val) in hdmi_bus_log {
        if is_isr {
            if let Some((q_rw, q_base, q_lane)) = in_quartet {
                return Err(EmuError::Assertion(format!(
                    "{target} 0xE000 quartet SPLIT by ISR ({rw:?} 0x{addr:04X}) mid main {q_rw:?} @ 0x{q_base:04X}+{q_lane}!"
                )));
            }
            isr_ops += 1;
        } else {
            let lane = addr & 3;
            let base = addr & !3;
            match in_quartet {
                None => {
                    if lane != 0 {
                        return Err(EmuError::Assertion(format!(
                            "{target} main 0xE000 access started at unaligned 0x{addr:04X}"
                        )));
                    }
                    in_quartet = Some((rw, base, 1));
                }
                Some((q_rw, q_base, want_lane)) => {
                    if rw != q_rw || base != q_base || lane != want_lane {
                        return Err(EmuError::Assertion(format!(
                            "{target} malformed main 0xE000 quartet: expected {q_rw:?} 0x{:04X}, got {rw:?} 0x{addr:04X}",
                            q_base + want_lane
                        )));
                    }
                    if want_lane == 3 {
                        main_q += 1;
                        in_quartet = None;
                    } else {
                        in_quartet = Some((q_rw, q_base, want_lane + 1));
                    }
                }
            }
        }
    }
    if let Some(q) = in_quartet {
        return Err(EmuError::Assertion(format!(
            "{target} truncated main 0xE000 quartet at end of log: {q:?}"
        )));
    }
    Ok((main_q, isr_ops))
}

fn stress_s_hid_concurrency(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<String, EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let numbered = v3;
    let aud_alt: u8 = if v3 { 2 } else { 1 };
    let mjpeg_hi: u16 = if v3 { 0xFE } else { 0xF8 };

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });

    let hid_if: u8 = if v3 && syms.contains_key("_alt_aud_out") {
        5
    } else {
        4
    };
    let b5_steps = |name: &str, addr: u16| -> [HostStep; 2] {
        hid_cfg_steps(
            name,
            [0xB5, (addr >> 8) as u8, (addr & 0xFF) as u8, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        )
    };
    let c5_steps = |name: &str, sfr: u8| -> [HostStep; 2] {
        hid_cfg_steps(name, [0xC5, sfr, 0, 0, 0, 0, 0, 0], numbered, hid_if)
    };

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, 0),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("hc_lock", is_locked, 2_500_000),
        uvc_set_step("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::ep7_in(350_000),
        HostStep::control_in("uac_on", set_if_req(3, u16::from(aud_alt))),
        HostStep::wait(40_000),
        HostStep::ep5_nrdy(0x1000, 0),
        HostStep::wait(40_000),
        HostStep::m4_audit_start(),
        HostStep::m4_irq_rand(Some(0x4D34_5354)),
        HostStep::arm_quartet_hid(BusOp::Read),
    ];
    script.extend(b5_steps("q_rd_e180", 0xE180));
    script.push(HostStep::arm_quartet_hid(BusOp::Write));
    script.extend(b5_steps("q_wr_e180", 0xE180));

    let b5_addrs: [u16; 10] = [
        0xE09C,
        0xE180,
        0xE184,
        0xE360,
        0xE3A4,
        0xE181,
        0xF600,
        0xF604,
        0xF622,
        (mjpeg_hi << 8) | 0x20,
    ];
    let c5_sfrs: [u8; 6] = [0x80, 0x88, 0xA0, 0xB0, 0xC7, if v3 { 0xFC } else { 0x89 }];

    for r in 0..8usize {
        let a0 = b5_addrs[(r * 2) % b5_addrs.len()];
        let a1 = b5_addrs[(r * 2 + 1) % b5_addrs.len()];
        let sfr = c5_sfrs[r % c5_sfrs.len()];
        script.extend(b5_steps(&format!("b5a_{r}"), a0));
        script.extend(b5_steps(&format!("b5b_{r}"), a1));
        script.extend(c5_steps(&format!("c5_{r}"), sfr));
        script.extend(hid_cfg_steps(
            &format!("a0_info_{r}"),
            [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script.extend(hid_cfg_steps(
            &format!("a0_live_{r}"),
            [0xA0, 0x01, ((r * 4) % 24) as u8, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        if r % 3 == 0 {
            script.extend(hid_cfg_steps(
                &format!("a0_set_{r}"),
                [0xA0, 0x03, 2, (r & 1) as u8, 0, 0, 0, 0],
                numbered,
                hid_if,
            ));
        } else if r % 3 == 1 {
            script.extend(hid_cfg_steps(
                &format!("a0_set_{r}"),
                [0xA0, 0x03, 3, ((r % 4) + 1) as u8, 0, 0, 0, 0],
                numbered,
                hid_if,
            ));
        } else {
            script.extend(hid_cfg_steps(
                &format!("a0_set_{r}"),
                [0xA0, 0x03, 0, (r & 1) as u8, 0, 0, 0, 0],
                numbered,
                hid_if,
            ));
        }
        let mute_v = u8::from(r % 2 == 0);
        script.push(uac_set_step(format!("uac_m_{r}"), 0x01, 2, &[mute_v]));
        if r == 4 {
            script.extend(hid_cfg_steps(
                "a0_rst",
                [0xA0, 0x04, 0, 0, 0, 0, 0, 0],
                numbered,
                hid_if,
            ));
        }
        script.push(HostStep::wait(25_000));
    }

    script.push(uac_set_step("uac_unmute_fin", 0x01, 2, &[0x00]));
    script.push(HostStep::control_in(
        "uac_get_fin",
        uac_get(0x81, 0x01, 2, 2, 1, 0),
    ));
    script.extend(hid_cfg_steps(
        "a0_rst_fin",
        [0xA0, 0x04, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(50_000));
    script.push(HostStep::m4_irq_rand(None));
    // Drain out of any active EA=0 0xE000 quartet critical section before stopping simulation.
    script.push(HostStep::hdmi_wait_cond(
        "hc_ea_idle",
        WaitCond::new(|c, _m| (c.sfr[0xA8] & 0x80) != 0),
        5_000,
    ));
    script.push(HostStep::snapshot("hc_end"));

    let res = run_m4_sim(code, flash_bytes, script, v3, syms, 4, 16_000_000, true)?;

    let (main_q, isr_ops) = verify_hdmi_quartets(&res.model.hdmi_bus_log, target)?;
    if main_q < 20 || isr_ops < 20 {
        return Err(EmuError::Assertion(format!(
            "{target} insufficient 0xE000 concurrency coverage ({main_q}/{isr_ops})"
        )));
    }
    let hit_ops: Vec<BusOp> = res
        .model
        .quartet_irq_hits
        .iter()
        .map(|&(op, _, _)| op)
        .collect();
    if hit_ops != [BusOp::Read, BusOp::Write] {
        return Err(EmuError::Assertion(format!(
            "{target} mid-quartet IE0 preemption did not fire on both R & W: {:?}",
            res.model.quartet_irq_hits
        )));
    }

    let isr_f0b0_wr: Vec<_> = res
        .model
        .f0b0_events
        .iter()
        .filter(|&&(_, is_isr, op, _)| is_isr && op == BusOp::Write)
        .collect();
    let main_f0b0_wr = res
        .model
        .f0b0_events
        .iter()
        .filter(|&&(_, is_isr, op, _)| !is_isr && op == BusOp::Write)
        .count();
    if !isr_f0b0_wr.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target} ISR wrote 0xF0B0: {:?}",
            &isr_f0b0_wr[..isr_f0b0_wr.len().min(8)]
        )));
    }
    if main_f0b0_wr < 4 {
        return Err(EmuError::Assertion(format!(
            "{target} expected >= 4 main-loop 0xF0B0 updates, got {main_f0b0_wr}"
        )));
    }
    if res.first_bytes("uac_get_fin")? != [0x00] {
        return Err(EmuError::Assertion(format!("{target} final UAC mute != 0")));
    }
    let xend = &res.snapshot("hc_end")?.x;
    let exp_d09d_hc = u8::from(v3 && syms.contains_key("_alt_aud_out"));
    if xend[0xD09D] != exp_d09d_hc
        || (xend[0xF0B0] & 0x04) != 0
        || xend[vrun_addr] != 1
        || xend[slive_addr] != 1
    {
        return Err(EmuError::Assertion(format!(
            "{target} S-HID-CONCURRENCY final audio/video state mismatch"
        )));
    }

    if res.max_ea0_audit > 48 {
        return Err(EmuError::Assertion(format!(
            "{target} S-HID-CONCURRENCY max_EA0={} > 48 insns!",
            res.max_ea0_audit
        )));
    }
    if res.bank_mismatches != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} V3 bank shadow mismatches: {}",
            res.bank_mismatches
        )));
    }
    if res.isr_banked_hits != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} ISR executed banked PC >= 0x8000: {}",
            res.isr_banked_hits
        )));
    }
    if target == "ms2131" {
        let bad_p2: Vec<_> = res
            .model
            .p2_writes_post_ea1
            .iter()
            .copied()
            .filter(|&(_, _, v)| (v & 0x3E) != 0x3E)
            .collect();
        if !bad_p2.is_empty() {
            return Err(EmuError::Assertion(format!(
                "{target} post-boot non-LED P2 writes: {:?}",
                &bad_p2[..bad_p2.len().min(8)]
            )));
        }
        let saw_led_on = res
            .model
            .p2_writes_post_ea1
            .iter()
            .any(|&(_, _, v)| (v & 0x81) == 0x00);
        if !saw_led_on {
            return Err(EmuError::Assertion(format!(
                "{target} expected HDMI IN (P2.7) and USB stream (P2.0) LEDs active-low: {:?}",
                res.model.p2_writes_post_ea1
            )));
        }
    } else if !res.model.p2_writes_post_ea1.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target} post-boot P2 writes: {:?}",
            &res.model.p2_writes_post_ea1[..res.model.p2_writes_post_ea1.len().min(8)]
        )));
    }
    if v3 && (res.cpu.bank_counts[0] == 0 || res.cpu.bank_counts[1] == 0) {
        return Err(EmuError::Assertion(format!(
            "{target} expected both banks 0 and 1 active: {:?}",
            res.cpu.bank_writes_map()
        )));
    }

    let rc = res.model.rand_irq_counts;
    if rc[0] == 0 || rc[1] == 0 || rc[2] == 0 || rc[3] < 2 {
        return Err(EmuError::Assertion(format!(
            "{target} not all 4 IRQ vectors fired: {rc:?}"
        )));
    }

    for r in 0..8usize {
        if hid_cfg_reply(&res, &format!("b5a_{r}"), numbered)?[0] != 0xB5
            || hid_cfg_reply(&res, &format!("b5b_{r}"), numbered)?[0] != 0xB5
            || hid_cfg_reply(&res, &format!("c5_{r}"), numbered)?[0] != 0xC5
            || &hid_cfg_reply(&res, &format!("a0_info_{r}"), numbered)?[0..2] != b"\xA0\x80"
            || hid_cfg_reply(&res, &format!("a0_live_{r}"), numbered)?[7] != 0
            || hid_cfg_reply(&res, &format!("a0_set_{r}"), numbered)?[7] != 0
        {
            return Err(EmuError::Assertion(format!(
                "{target} HID reply invalid at round {r}"
            )));
        }
    }
    if hid_cfg_reply(&res, "a0_rst", numbered)?[7] != 0
        || hid_cfg_reply(&res, "a0_rst_fin", numbered)?[7] != 0
    {
        return Err(EmuError::Assertion(format!(
            "{target} HID reset reply invalid"
        )));
    }

    let total_irqs: usize = rc.iter().sum();
    Ok(format!(
        "S-HID-CONCURRENCY=OK(q={main_q}/0split,f0b0_wr={main_f0b0_wr}/0race,maxEA0={}<=48,bankErr=0,P2wr=0,irqs={total_irqs})",
        res.max_ea0_audit
    ))
}

fn stress_s_mjpeg_recovery(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<String, EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let mjpeg_en_addr = sym_u16(syms, "_mjpeg_enabled")?;
    let stream_fps_addr = sym_u16(syms, "_stream_fps")?;
    let out_timing_addr = sym_u16(syms, "_out_timing")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let iso_ctl: usize = if v3 { 0xF720 } else { 0xF120 };
    let mjpeg_base: usize = if v3 { 0xFE00 } else { 0xF800 };
    let out_w_reg: usize = if v3 { 0xF624 } else { 0xF606 };
    let out_h_reg: usize = if v3 { 0xF628 } else { 0xF60E };

    let is_nosig_mjpg = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 0
            && c.x[rx_st_addr] == 0
            && (c.x[mute_reg] & 0x01) == 1
            && c.x[vrun_addr] == 1
            && c.x[slive_addr] == 1
            && c.x[mjpeg_en_addr] == 1
            && (c.x[0xF04C] & 0x03) == 0x03
            && (c.x[0xF04D] & 0x60) == 0x60
    });
    let is_locked_mjpg = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1
            && c.x[rx_st_addr] == 4
            && (c.x[mute_reg] & 0x01) == 0
            && c.x[vrun_addr] == 1
            && c.x[slive_addr] == 1
            && c.x[mjpeg_en_addr] == 1
            && (c.x[0xF04C] & 0x03) == 0x03
    });

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("c_mjpg_50", 2, 0, 1, &make_vs_probe_q(2, 1, 200_000, 0)),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond("mj_nosig_wait", is_nosig_mjpg.clone(), 1_500_000),
        HostStep::snapshot("mj_nosig"),
        HostStep::hdmi_mode("1080p50_rgb", false),
        HostStep::hdmi_wait_cond("mj_lock1_wait", is_locked_mjpg.clone(), 2_500_000),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mj_lock1"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("mj_unplug_wait", is_nosig_mjpg, 1_500_000),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mj_unplug"),
        HostStep::hdmi_mode("1080p50_rgb", false),
        HostStep::hdmi_wait_cond("mj_lock2_wait", is_locked_mjpg, 6_000_000),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mj_lock2"),
    ];

    let res = run_m4_sim(code, flash_bytes, script, v3, syms, 4, 40_000_000, false)?;

    let qtabs = if v3 {
        &res.model.s_mjpeg_qtabs
    } else {
        &res.model.mjpeg_qtabs
    };
    if qtabs.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target} S-MJPEG-RECOV empty qtabs"
        )));
    }

    for (tag, want_sig, want_rx_st, want_mute) in [
        ("mj_nosig", 0u8, 0u8, 1u8),
        ("mj_lock1", 1, 4, 0),
        ("mj_unplug", 0, 0, 1),
        ("mj_lock2", 1, 4, 0),
    ] {
        let xs = &res.snapshot(tag)?.x;
        let ot_w = r16(&xs[..], out_timing_addr + 5);
        let ot_h = r16(&xs[..], out_timing_addr + 7);
        let hw_w = r16(&xs[..], out_w_reg);
        let hw_h = r16(&xs[..], out_h_reg);
        let mj_w = r16(&xs[..], mjpeg_base + 0x21);
        let mj_h = r16(&xs[..], mjpeg_base + 0x23);
        if xs[sig_addr] != want_sig
            || xs[rx_st_addr] != want_rx_st
            || (xs[mute_reg] & 0x01) != want_mute
            || xs[vrun_addr] != 1
            || xs[slive_addr] != 1
            || xs[mjpeg_en_addr] != 1
            || xs[mjpeg_base + 0x20] != 0x01
            || &xs[mjpeg_base..mjpeg_base + 4] != b"\x00\x00\x00\x01"
            || (xs[0xF04C] & 0x03) != 0x03
            || xs[iso_ctl] != 0x89
            || xs[stream_fps_addr] != 50
            || ot_w != 1920
            || ot_h != 1080
            || hw_w != 1920
            || hw_h != 1080
            || mj_w != 1920
            || mj_h != 1080
        {
            return Err(EmuError::Assertion(format!(
                "{target} S-MJPEG-RECOV {tag} mismatch: sig={} rx={} mute={} vrun={} slive={} mj={} ctrl=0x{:02X} head={:02X?} F04C=0x{:02X} iso=0x{:02X} fps={} ot={}x{} hw={}x{} mj_dim={}x{}",
                xs[sig_addr],
                xs[rx_st_addr],
                xs[mute_reg] & 0x01,
                xs[vrun_addr],
                xs[slive_addr],
                xs[mjpeg_en_addr],
                xs[mjpeg_base + 0x20],
                &xs[mjpeg_base..mjpeg_base + 4],
                xs[0xF04C],
                xs[iso_ctl],
                xs[stream_fps_addr],
                ot_w,
                ot_h,
                hw_w,
                hw_h,
                mj_w,
                mj_h
            )));
        }
    }

    Ok(format!(
        "S-MJPEG-RECOV=1080p50(nosig->lock->unplug->lock,qtabs={})",
        qtabs.len()
    ))
}

pub fn run(args: &M4Args) -> Result<(), EmuError> {
    let t0 = Instant::now();
    let code = fs::read(&args.code).map_err(|source| EmuError::IoPath {
        path: args.code.clone(),
        source,
    })?;
    let syms = parse_map_symbols_file(&args.map)?;
    let mscf_off = find_mscf(&code, args.v3)?;
    let cap_flags = code[mscf_off + 7];
    let has_tx = (cap_flags & 0x01) != 0;
    if has_tx != matches!(args.target.as_str(), "ms2131" | "ms2131s") {
        return Err(EmuError::Assertion(format!(
            "has_tx={has_tx} mismatch for {}",
            args.target
        )));
    }
    let flash_bytes = make_flash_with_serial(args.v3);
    let fw_dir = resolve_fw_dir_for_m4(args.fw_dir.as_deref(), &args.code);
    let target = args.target.as_str();
    let v3 = args.v3;

    let mut results = if args.seq {
        let mut out = vec![
            stress_s_lock(&code, &flash_bytes, &syms, target, v3)?,
            stress_s_fmt(&code, &flash_bytes, &syms, target, v3)?,
            stress_s_zlen_burst(&code, &flash_bytes, &syms, target, v3)?,
            stress_s_usb_hotplug(&code, &flash_bytes, &syms, target, v3, cap_flags)?,
        ];
        if has_tx {
            out.push(stress_s_loop_edid(
                &code,
                &flash_bytes,
                &syms,
                target,
                v3,
                fw_dir.as_deref(),
            )?);
        }
        out.push(stress_s_hid_concurrency(
            &code,
            &flash_bytes,
            &syms,
            target,
            v3,
        )?);
        out.push(stress_s_mjpeg_recovery(
            &code,
            &flash_bytes,
            &syms,
            target,
            v3,
        )?);
        out
    } else {
        std::thread::scope(|s| -> Result<Vec<String>, EmuError> {
            let h_lock = s.spawn(|| stress_s_lock(&code, &flash_bytes, &syms, target, v3));
            let h_fmt = s.spawn(|| stress_s_fmt(&code, &flash_bytes, &syms, target, v3));
            let h_zlen = s.spawn(|| stress_s_zlen_burst(&code, &flash_bytes, &syms, target, v3));
            let h_hp =
                s.spawn(|| stress_s_usb_hotplug(&code, &flash_bytes, &syms, target, v3, cap_flags));
            let h_loop = has_tx.then(|| {
                s.spawn(|| {
                    stress_s_loop_edid(&code, &flash_bytes, &syms, target, v3, fw_dir.as_deref())
                })
            });
            let h_hid =
                s.spawn(|| stress_s_hid_concurrency(&code, &flash_bytes, &syms, target, v3));
            let h_mj = s.spawn(|| stress_s_mjpeg_recovery(&code, &flash_bytes, &syms, target, v3));

            let mut out = vec![
                h_lock.join().expect("lock thread panicked")?,
                h_fmt.join().expect("fmt thread panicked")?,
                h_zlen.join().expect("zlen thread panicked")?,
                h_hp.join().expect("hotplug thread panicked")?,
            ];
            if let Some(h) = h_loop {
                out.push(h.join().expect("loop thread panicked")?);
            }
            out.push(h_hid.join().expect("hid thread panicked")?);
            out.push(h_mj.join().expect("mjpeg recovery thread panicked")?);
            Ok(out)
        })?
    };

    if !has_tx {
        results.insert(4, "S-LOOP-EDID=N/A(no-TX)".to_string());
    }

    let dt = t0.elapsed().as_secs_f64();
    println!(
        "PASS stress suite ({}, cap=0x{:02X}, {:.1}s): {}",
        args.target,
        cap_flags,
        dt,
        results.join(", ")
    );
    Ok(())
}
