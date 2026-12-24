// SPDX-License-Identifier: GPL-2.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::fwtool::map::parse_map_symbols;
use clap::Args;

use crate::EmuError;
use crate::cpu::C51;
use crate::fixtures::{
    BaseEdidParams, CFG_DESC_M1_HS, CFG_DESC_M1_SS, CFG_DESC_RECOVERY_SS, HID_REPORT_ALT,
    HID_REPORT_VS, SS_DEFAULT_PROBE, build_base_edid_block0, build_dirty_hdmi20_edid_256,
    build_dirty_svd_edid_256, build_dvi_edid_128, build_eddc_blockmap_384, cfg_desc_v2_bm,
    code_cap_flags, edid_fix_checksum, expected_qtab_row, gd, get_if_req, get_le32, hdmi_mode,
    hid_get, hid_set, load_edid_ref, make_default_synth_v2_flash, make_vs_probe, make_vs_probe_q,
    parse_tlv, r16, r16_be, r24, run_edid_decode_check, set_if_req, uac_get, uac_set, utf16_desc,
    uvc_get, uvc_set,
};
use crate::periph::{ChipModel, HostStep, WaitCond};
use crate::runner::{ProfileOptions, ProfileResult, run_flash_profile, run_profile};

#[derive(Debug, Clone, Args)]
pub struct M3Args {
    #[arg(long, default_value = "ms2131", value_parser = ["ms2130", "ms2131"])]
    pub target: String,
    #[arg(long)]
    pub fw_dir: Option<PathBuf>,
    #[arg(long)]
    pub spdif_raw: Option<PathBuf>,
    #[arg(long)]
    pub spdif_map: Option<PathBuf>,
    pub raw: PathBuf,
    pub ihx: PathBuf,
    pub map: PathBuf,
    pub bin: PathBuf,
}

macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if !($cond) {
            return Err(EmuError::Assertion(format!($($arg)*)));
        }
    };
}

fn u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn expect_data<'a>(res: &'a ProfileResult, name: &str) -> Result<&'a [u8], EmuError> {
    res.first_bytes(name)
}

fn expect_ok(res: &ProfileResult, name: &str) -> Result<(), EmuError> {
    let st = res.first(name)?;
    ensure!(
        st.outcome.is_ok(),
        "step '{name}' expected OK, got {:?}",
        st.outcome
    );
    Ok(())
}

fn expect_stall(res: &ProfileResult, name: &str) -> Result<(), EmuError> {
    let st = res.first(name)?;
    ensure!(
        st.outcome.is_stall(),
        "step '{name}' expected STALL, got {:?}",
        st.outcome
    );
    Ok(())
}

fn hid_set_step(name: &str, wval: u16, iface: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = hid_set(wval, iface, payload);
    HostStep::control_out(name, setup, data)
}

fn uvc_set_step(name: &str, cs: u8, entity: u8, iface: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = uvc_set(cs, entity, iface, payload, 0);
    HostStep::control_out(name, setup, data)
}

fn uac_set_step(name: &str, cs: u8, entity: u8, payload: &[u8], iface: u8, ch: u8) -> HostStep {
    let (setup, data) = uac_set(cs, entity, payload, iface, ch);
    HostStep::control_out(name, setup, data)
}

fn check1_2_descriptors_and_regression(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    fw_dir: Option<&Path>,
) -> Result<(), EmuError> {
    let expected_pid: u16 = if target == "ms2131" { 0x2131 } else { 0x2130 };
    let expected_prod = if target == "ms2131" {
        "MS2131 Capture"
    } else {
        "MS2130 Capture"
    };
    let blank_flash = vec![0xFFu8; flash_bytes.len()];
    let edid_ref = load_edid_ref(fw_dir)?;

    let script_ss = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, 1024, 0)),
        HostStep::control_in("str1", gd(3, 1, 255, 0x0409)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("str4", gd(3, 4, 255, 0x0409)),
        HostStep::control_in("hid_desc", [0x81, 0x06, 0x00, 0x21, 0x04, 0x00, 0x09, 0x00]),
        HostStep::control_in("hid_rdesc", [0x81, 0x06, 0x00, 0x22, 0x04, 0x00, 23, 0x00]),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("vs_get", uvc_get(0x81, 1, 0, 1, 26, 0)),
        hid_set_step("s_b5", 0x0300, 4, &[0xB5, 0xF0, 0x00, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5", hid_get(0x0300, 4, 8)),
    ];
    let res_ss = run_profile(code, flash_bytes, script_ss, ProfileOptions::v2(4))?;

    let caps = code_cap_flags(code).unwrap_or(0);
    let has_xu = (caps & 0x08) != 0;
    let xu_bm = [0xEF | if (caps & 0x02) != 0 { 0x10 } else { 0 }, 0xEF];
    let exp_ss = cfg_desc_v2_bm(&CFG_DESC_M1_SS, has_xu, xu_bm);
    let exp_hs = cfg_desc_v2_bm(&CFG_DESC_M1_HS, has_xu, xu_bm);
    let exp_ss_hid_ofs = exp_ss.len() - 22;

    let ss_cfg = expect_data(&res_ss, "cfg")?;
    ensure!(
        ss_cfg == exp_ss.as_slice() && ss_cfg.len() == exp_ss.len(),
        "SS cfg mismatch"
    );
    ensure!(
        expect_data(&res_ss, "hid_desc")? == &exp_ss[exp_ss_hid_ofs..exp_ss_hid_ofs + 9],
        "SS hid_desc mismatch"
    );
    ensure!(
        expect_data(&res_ss, "hid_rdesc")? == HID_REPORT_ALT,
        "SS hid_rdesc mismatch"
    );
    ensure!(
        expect_data(&res_ss, "str1")? == utf16_desc("libre213x"),
        "SS str1 mismatch"
    );
    ensure!(
        expect_data(&res_ss, "str2")? == utf16_desc("Open2131"),
        "SS str2 mismatch"
    );
    ensure!(
        expect_data(&res_ss, "str4")? == utf16_desc("Open2131"),
        "SS str4 mismatch"
    );
    ensure!(
        expect_data(&res_ss, "vs_get")? == SS_DEFAULT_PROBE,
        "SS vs_get mismatch"
    );
    ensure!(
        res_ss.model.edid_ram[..] == edid_ref[..],
        "SS EDID_RAM mismatch"
    );
    if target == "ms2130" {
        ensure!(
            res_ss.model.tx_writes.is_empty(),
            "ms2130 touched TX/DDC regs: {:?}",
            &res_ss.model.tx_writes[..res_ss.model.tx_writes.len().min(8)]
        );
    }

    let script_blank = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, 1024, 0)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("str4", gd(3, 4, 255, 0x0409)),
    ];
    let res_bss = run_profile(
        code,
        &blank_flash,
        script_blank.clone(),
        ProfileOptions::v2(4),
    )?;
    let pid_ss = u16_le(expect_data(&res_bss, "dev")?, 10);
    ensure!(
        pid_ss == expected_pid,
        "SS blank PID=0x{pid_ss:04X}, want 0x{expected_pid:04X}"
    );
    ensure!(
        expect_data(&res_bss, "str2")? == utf16_desc(expected_prod),
        "SS blank str2 mismatch"
    );
    ensure!(
        expect_data(&res_bss, "str4")? == utf16_desc("USB3 Digital Audio"),
        "SS blank str4 mismatch"
    );

    let mut script_hs = script_blank;
    script_hs.push(HostStep::control_in("osc", gd(7, 0, 1024, 0)));
    let res_bhs = run_profile(code, &blank_flash, script_hs, ProfileOptions::v2(0))?;
    let pid_hs = u16_le(expect_data(&res_bhs, "dev")?, 10);
    ensure!(
        pid_hs == expected_pid,
        "HS blank PID=0x{pid_hs:04X}, want 0x{expected_pid:04X}"
    );
    let hs_cfg = expect_data(&res_bhs, "cfg")?;
    ensure!(
        hs_cfg == exp_hs.as_slice() && hs_cfg.len() == exp_hs.len(),
        "HS cfg mismatch"
    );
    let osc = expect_data(&res_bhs, "osc")?;
    ensure!(
        osc[0] == 9 && osc[1] == 7 && osc[2..] == exp_hs[2..],
        "HS OTHER_SPEED_CONFIG mismatch"
    );
    ensure!(
        expect_data(&res_bhs, "str4")? == utf16_desc("USB2 Digital Audio"),
        "HS blank str4 mismatch"
    );

    for (label, cfg, exp_len, exp_vs_len) in [
        ("SS", ss_cfg, exp_ss.len(), 0x0245u16),
        ("HS", hs_cfg, exp_hs.len(), 0x0213u16),
    ] {
        let tlvs = parse_tlv(cfg)?;
        ensure!(
            usize::from(u16_le(cfg, 2)) == exp_len,
            "{label} wTotalLength mismatch"
        );
        ensure!(cfg[4] == 5, "{label} bNumInterfaces != 5");
        let mut cur_if: i32 = -1;
        let mut by_if: BTreeMap<i32, Vec<&[u8]>> = BTreeMap::new();
        for (_p, d) in &tlvs {
            if d[1] == 0x04 {
                cur_if = i32::from(d[2]);
            }
            by_if.entry(cur_if).or_default().push(d.as_slice());
        }
        let if1 = by_if
            .get(&1)
            .ok_or_else(|| EmuError::Assertion(format!("{label}: missing IF 1")))?;
        let vs_hdr: Vec<_> = if1
            .iter()
            .copied()
            .filter(|d| d[1] == 0x24 && d[2] == 0x01)
            .collect();
        ensure!(
            vs_hdr.len() == 1 && vs_hdr[0][3] == 2,
            "{label}: bad VS header"
        );
        ensure!(
            u16_le(vs_hdr[0], 4) == exp_vs_len,
            "{label}: VS wTotalLength mismatch"
        );
        let yuy2_frames: Vec<u8> = if1
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x05)
            .map(|d| d[3])
            .collect();
        let mjpg_frames: Vec<u8> = if1
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x07)
            .map(|d| d[3])
            .collect();
        let exp_yuy2: &[u8] = if label == "SS" {
            &[1, 2, 3, 4, 5, 6, 7]
        } else {
            &[1, 2, 3, 4, 5, 6]
        };
        ensure!(
            yuy2_frames.as_slice() == exp_yuy2,
            "{label} yuy2_frames={yuy2_frames:?}"
        );
        ensure!(
            mjpg_frames == [1, 2, 3, 4, 5, 6, 7],
            "{label} mjpg_frames={mjpg_frames:?}"
        );

        let if3 = by_if
            .get(&3)
            .ok_or_else(|| EmuError::Assertion(format!("{label}: missing IF 3")))?;
        let ep82: Vec<_> = if3
            .iter()
            .copied()
            .filter(|d| d[1] == 0x05 && d[2] == 0x82)
            .collect();
        ensure!(
            ep82.len() == 1 && ep82[0][3] == 0x0D && u16_le(ep82[0], 4) == 192 && ep82[0][6] == 4,
            "{label}: bad EP 0x82 descriptor"
        );
        let if2 = by_if
            .get(&2)
            .ok_or_else(|| EmuError::Assertion(format!("{label}: missing IF 2")))?;
        let fu: Vec<_> = if2
            .iter()
            .copied()
            .filter(|d| d[1] == 0x24 && d[2] == 0x06 && d[3] == 2)
            .collect();
        ensure!(
            fu.len() == 1 && fu[0].len() == 10 && fu[0][6] == 0x01,
            "{label}: bad UAC FU"
        );
        if label == "SS" {
            let ep83_idx = if1
                .iter()
                .position(|d| d[1] == 0x05 && d[2] == 0x83)
                .ok_or_else(|| EmuError::Assertion("missing EP 0x83".into()))?;
            let ep83_ss = if1[ep83_idx + 1];
            ensure!(
                ep83_ss[1] == 0x30 && ep83_ss[2] == 0x0F,
                "EP 0x83 SS comp={ep83_ss:02X?}"
            );
        }
    }

    if target == "ms2130" {
        ensure!(
            res_bss.model.tx_writes.is_empty() && res_bhs.model.tx_writes.is_empty(),
            "ms2130 blank flash touched TX regs"
        );
    }

    println!(
        "PASS M3 Checks 1-2 (SS 720B / HS 652B descriptors + PID 0x{expected_pid:04X} + M1/M2 reg): UVC YUY2 6f + MJPEG 5f, UAC async ISO 0x82, STR_AUDIO SS/HS, EDID=256B OK"
    );
    Ok(())
}

fn check3_4_mjpeg_and_hs_clamping(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
) -> Result<(), EmuError> {
    let cases: [(&str, u8, u16, u16, u32, u16); 5] = [
        ("mjpg_1080p_q75", 1, 1920, 1080, 166_666, 7500),
        ("mjpg_1600_q55", 4, 1600, 1200, 166_666, 5500),
        ("mjpg_800_q35", 5, 800, 600, 200_000, 3500),
        ("mjpg_720p_q25", 2, 1280, 720, 333_333, 2000),
        ("mjpg_480p_q0", 3, 640, 480, 166_666, 0),
    ];
    let mut script_ss = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::ep7_in(700_000),
    ];
    for &(label, frm, _w, _h, iv, qual) in &cases {
        let probe = make_vs_probe_q(2, frm, iv, qual);
        script_ss.push(uvc_set_step(&format!("p_{label}"), 1, 0, 1, &probe));
        script_ss.push(HostStep::control_in(
            format!("gp_{label}"),
            uvc_get(0x81, 1, 0, 1, 26, 0),
        ));
        script_ss.push(uvc_set_step(&format!("c_{label}"), 2, 0, 1, &probe));
        script_ss.push(HostStep::wait(200_000));
        script_ss.push(HostStep::snapshot(label));
    }
    script_ss.push(uvc_set_step(
        "c_yuy2",
        2,
        0,
        1,
        &make_vs_probe_q(1, 1, 166_666, 0),
    ));
    script_ss.push(HostStep::wait(200_000));
    script_ss.push(HostStep::snapshot("back_yuy2"));

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(12_000_000);
    let res = run_profile(code, flash_bytes, script_ss, opts)?;
    let m = &res.model;

    let exp_q = [
        expected_qtab_row(75),
        expected_qtab_row(55),
        expected_qtab_row(35),
        expected_qtab_row(25),
    ];
    ensure!(
        m.mjpeg_qtabs.len() >= 6,
        "expected >= 6 Q-table loads, got {}",
        m.mjpeg_qtabs.len()
    );
    ensure!(m.mjpeg_qtabs[0] == exp_q[0], "boot Q75 mismatch");
    ensure!(
        m.mjpeg_qtabs[1] == exp_q[0],
        "first-start Q75 reload mismatch"
    );
    ensure!(m.mjpeg_qtabs[2] == exp_q[1], "Q55 mismatch");
    ensure!(m.mjpeg_qtabs[3] == exp_q[2], "Q35 mismatch");
    ensure!(m.mjpeg_qtabs[4] == exp_q[3], "Q25 mismatch");
    ensure!(m.mjpeg_qtabs[5] == exp_q[0], "Q75 reload mismatch");

    let first_rst_ic = m
        .mjpeg_ctrl_writes
        .iter()
        .find(|&&(_, v)| v == 0x02)
        .map(|&(ic, _)| ic)
        .ok_or_else(|| EmuError::Assertion("missing 0xF820=0x02 reset pulse".into()))?;
    ensure!(
        m.mjpeg_qtab_ics[1] > first_rst_ic,
        "first stream Q-table loaded at {} before 0xF820=0x02 reset at {first_rst_ic}",
        m.mjpeg_qtab_ics[1]
    );

    for &(label, frm, w, h, iv, qual) in &cases {
        let gp = expect_data(&res, &format!("gp_{label}"))?;
        ensure!(
            gp[2] == 2 && gp[3] == frm,
            "{label}: probe fmt/frm mismatch"
        );
        ensure!(u32_le(gp, 4) == iv, "{label}: probe interval mismatch");
        ensure!(u16_le(gp, 14) == qual, "{label}: probe quality mismatch");
        let x = &res.snapshot(label)?.x[..];
        ensure!((x[0xF04C] & 0x02) == 0x02, "{label}: 0xF04C[1] not set");
        ensure!(x[0xF6B0] == 0x00, "{label}: sharpness enabled");
        ensure!(
            r16_be(x, 0xF804) == h,
            "{label}: BE16 0xF804={} want {h}",
            r16_be(x, 0xF804)
        );
        let exp_mcu = (((u32::from(w) * u32::from(h)) >> 7) - 1) as u16;
        ensure!(r16_be(x, 0xF80A) == exp_mcu, "{label}: MCU count mismatch");
        ensure!(
            r16_be(x, 0xF80C) == w,
            "{label}: BE16 0xF80C={} want {w}",
            r16_be(x, 0xF80C)
        );
        ensure!(r16(x, 0xF821) == w, "{label}: LE16 0xF821 mismatch");
        ensure!(r16(x, 0xF823) == h, "{label}: LE16 0xF823 mismatch");
        ensure!(
            x[0xF800..0xF804] == [0x00, 0x00, 0x00, 0x01],
            "{label}: F800 mismatch"
        );
        ensure!(
            x[0xF806..0xF80A] == [0x01, 0xE2, 0x00, 0x00],
            "{label}: F806 mismatch"
        );
        ensure!(
            x[0xF812..0xF816] == [0x21, 0x10, 0x00, 0x00],
            "{label}: F812 mismatch"
        );
        ensure!(
            x[0xF816..0xF81A] == [0x11, 0x07, 0x00, 0x00],
            "{label}: F816 mismatch"
        );
        ensure!(
            x[0xF81A..0xF81E] == [0x11, 0x07, 0x00, 0x00],
            "{label}: F81A mismatch"
        );
    }

    let ctrl_vals: Vec<u8> = m.mjpeg_ctrl_writes.iter().map(|&(_, v)| v).collect();
    ensure!(
        ctrl_vals.len() >= 3 && ctrl_vals[..3] == [0x02, 0x00, 0x01],
        "bad MJPEG_CTRL pulse: {:?}",
        &ctrl_vals[..ctrl_vals.len().min(6)]
    );
    let xy = &res.snapshot("back_yuy2")?.x[..];
    ensure!(
        (xy[0xF04C] & 0x02) == 0x00,
        "0xF04C[1] not cleared on YUY2 return"
    );
    ensure!(
        xy[0xF820] == 0x00,
        "MJPEG_CTRL 0xF820=0x{:02X} not disabled on YUY2 return",
        xy[0xF820]
    );
    ensure!(
        xy[0xF800..0xF804] == [0x00, 0x00, 0x00, 0x00],
        "MJPEG_HEAD not disarmed on YUY2 return"
    );
    if target == "ms2130" {
        ensure!(
            m.tx_writes.is_empty(),
            "ms2130 touched TX regs during MJPEG"
        );
    }

    let script_hs = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("p_y1", 1, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::control_in("g_y1", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("p_y4", 1, 0, 1, &make_vs_probe(1, 4, 166_666, 0)),
        HostStep::control_in("g_y4", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("p_y2", 1, 0, 1, &make_vs_probe(1, 2, 166_666, 0)),
        HostStep::control_in("g_y2", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("p_y5", 1, 0, 1, &make_vs_probe(1, 5, 166_666, 0)),
        HostStep::control_in("g_y5", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("p_m1", 1, 0, 1, &make_vs_probe(2, 1, 166_666, 0)),
        HostStep::control_in("g_m1", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("p_m4", 1, 0, 1, &make_vs_probe(2, 4, 166_666, 0)),
        HostStep::control_in("g_m4", uvc_get(0x81, 1, 0, 1, 26, 0)),
    ];
    let res_hs = run_profile(code, flash_bytes, script_hs, ProfileOptions::v2(0))?;
    ensure!(
        u32_le(expect_data(&res_hs, "g_y1")?, 4) == 2_000_000,
        "HS YUY2 1080p != 5fps"
    );
    ensure!(
        u32_le(expect_data(&res_hs, "g_y4")?, 4) == 2_000_000,
        "HS YUY2 1600x1200 != 5fps"
    );
    ensure!(
        u32_le(expect_data(&res_hs, "g_y2")?, 4) == 1_000_000,
        "HS YUY2 720p != 10fps"
    );
    ensure!(
        u32_le(expect_data(&res_hs, "g_y5")?, 4) == 333_333,
        "HS YUY2 800x600 != 30fps"
    );
    ensure!(
        u32_le(expect_data(&res_hs, "g_m1")?, 4) == 166_666,
        "HS MJPEG 1080p != 60fps"
    );
    ensure!(
        u32_le(expect_data(&res_hs, "g_m4")?, 4) == 166_666,
        "HS MJPEG 1600x1200 != 60fps"
    );
    if target == "ms2130" {
        ensure!(
            res_hs.model.tx_writes.is_empty(),
            "ms2130 HS touched TX regs"
        );
    }

    println!(
        "PASS M3 Checks 3-4 (MJPEG + Annex K Q75/55/35/25 + HS YUY2/MJPEG): 5 resolutions, 4 Q-tables exact, mixed BE16/LE16 OK, HS YUY2 5fps vs MJPEG 60fps OK"
    );
    Ok(())
}

fn check5_scaler_matrix(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;
    let raw_addr = *syms
        .get("_raw_bypass_mode")
        .ok_or_else(|| EmuError::Assertion("missing _raw_bypass_mode".into()))?
        as u16;

    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let is_unplugged =
        WaitCond::new(move |c: &C51, _m: &ChipModel| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);

    let m_480p = hdmi_mode("480p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 480p60_rgb fixture".into()))?;
    let m_1440p = hdmi_mode("1440p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1440p60_rgb fixture".into()))?;
    let m_1366 = hdmi_mode("1366x768_hi_clk")
        .ok_or_else(|| EmuError::Assertion("missing 1366x768_hi_clk fixture".into()))?;

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("c_1080p60", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("l_1080", is_locked.clone(), 2_000_000),
        HostStep::snapshot("1080_to_1080"),
        uvc_set_step("c_720p", 2, 0, 1, &make_vs_probe(1, 2, 166_666, 0)),
        HostStep::wait(150_000),
        HostStep::snapshot("1080_to_720"),
        uvc_set_step("c_480p", 2, 0, 1, &make_vs_probe(1, 3, 166_666, 0)),
        HostStep::wait(150_000),
        HostStep::snapshot("1080_to_480"),
        uvc_set_step("c_1600", 2, 0, 1, &make_vs_probe(1, 4, 166_666, 0)),
        HostStep::wait(150_000),
        HostStep::snapshot("1080_to_1600x1200"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u1", is_unplugged.clone(), 1_000_000),
        uvc_set_step("c_1080b", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::wait(150_000),
        HostStep::hdmi_mode("720p60_dvi", false),
        HostStep::hdmi_wait_cond("l_720", is_locked.clone(), 2_000_000),
        HostStep::snapshot("720_to_1080"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u2", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("480p60_rgb", m_480p),
        HostStep::hdmi_wait_cond("l_480", is_locked.clone(), 2_000_000),
        HostStep::snapshot("480_to_1080"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u3", is_unplugged.clone(), 1_000_000),
        uvc_set_step("c_720b", 2, 0, 1, &make_vs_probe(1, 2, 166_666, 0)),
        HostStep::wait(150_000),
        HostStep::hdmi_mode("4k30_y444", false),
        HostStep::hdmi_wait_cond("l_4k30", is_locked.clone(), 2_000_000),
        HostStep::snapshot("4k30_to_720"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u4", is_unplugged.clone(), 1_000_000),
        uvc_set_step("c_480b", 2, 0, 1, &make_vs_probe(1, 3, 166_666, 0)),
        HostStep::wait(150_000),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("l_4k60", is_locked.clone(), 2_000_000),
        HostStep::snapshot("4k60_to_480"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u5", is_unplugged.clone(), 1_000_000),
        uvc_set_step("c_1080c", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::wait(150_000),
        HostStep::hdmi_raw_mode("1440p60_rgb", m_1440p),
        HostStep::hdmi_wait_cond("l_1440", is_locked.clone(), 2_000_000),
        HostStep::snapshot("1440_to_1080"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u6", is_unplugged, 1_000_000),
        HostStep::hdmi_raw_mode("1366x768_hi", m_1366),
        HostStep::hdmi_wait_cond("l_1366", is_locked, 2_000_000),
        HostStep::snapshot("1366_even"),
        HostStep::poke_xram(raw_addr, 3),
        HostStep::wait(100_000),
        HostStep::snapshot("1366_raw"),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(35_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let assert_sc = |tag: &str,
                     in_wh: (u16, u16),
                     win_wh: (u16, u16),
                     disp_wh: (u16, u16),
                     hsc: u16,
                     vsc: u16,
                     hdec: u8,
                     vdec: u8|
     -> Result<(), EmuError> {
        let x = &res.snapshot(tag)?.x[..];
        let got_in = (r16(x, 0xF604), r16(x, 0xF60C));
        let got_win = (r16(x, 0xF606), r16(x, 0xF60E));
        let got_owin = (r16(x, 0xF660), r16(x, 0xF662));
        let got_hs = r16(x, 0xF65B);
        let got_vs = r16(x, 0xF65D);
        ensure!(got_in == in_wh, "{tag}: in={got_in:?} want {in_wh:?}");
        ensure!(
            got_win == win_wh && got_owin == disp_wh,
            "{tag}: win={got_win:?} want {win_wh:?}, owin={got_owin:?} want {disp_wh:?}"
        );
        ensure!(
            (got_win.0 & 1) == 0,
            "{tag}: odd win_w={} violates 4:2:2 invariant",
            got_win.0
        );
        ensure!(
            got_hs == hsc && got_vs == vsc,
            "{tag}: scale=0x{got_hs:04X}/0x{got_vs:04X} want 0x{hsc:04X}/0x{vsc:04X}"
        );
        ensure!(
            (x[0xF031] & 0x80) == 0,
            "{tag}: stale crop bit 0xF031[7] set!"
        );
        ensure!(
            (x[0xF601] & 0x3C) == hdec,
            "{tag}: HDEC=0x{:02X} want 0x{hdec:02X}",
            x[0xF601]
        );
        ensure!(
            x[0xF609] == vdec,
            "{tag}: VDEC=0x{:02X} want 0x{vdec:02X}",
            x[0xF609]
        );
        Ok(())
    };

    assert_sc(
        "1080_to_1080",
        (1920, 1080),
        (1920, 1080),
        (1920, 1080),
        0x1000,
        0x1000,
        0x04,
        0x03,
    )?;
    assert_sc(
        "1080_to_720",
        (1920, 1080),
        (1280, 720),
        (1280, 720),
        0x1000,
        0x1000,
        0x08,
        0x00,
    )?;
    assert_sc(
        "1080_to_480",
        (1920, 1080),
        (640, 480),
        (640, 480),
        0x1000,
        0x1000,
        0x10,
        0x00,
    )?;
    assert_sc(
        "1080_to_1600x1200",
        (1920, 1080),
        (1600, 1080),
        (1600, 1200),
        0x1000,
        0x0E66,
        0x08,
        0x03,
    )?;
    assert_sc(
        "720_to_1080",
        (1280, 720),
        (1280, 720),
        (1920, 1080),
        0x0AAB,
        0x0AAB,
        0x04,
        0x03,
    )?;
    assert_sc(
        "480_to_1080",
        (640, 480),
        (640, 480),
        (1920, 1080),
        0x0555,
        0x071C,
        0x04,
        0x03,
    )?;
    assert_sc(
        "4k30_to_720",
        (1920, 1080),
        (1280, 720),
        (1280, 720),
        0x1000,
        0x1000,
        0x08,
        0x00,
    )?;
    assert_sc(
        "4k60_to_480",
        (1920, 1080),
        (640, 480),
        (640, 480),
        0x1000,
        0x1000,
        0x10,
        0x00,
    )?;
    assert_sc(
        "1440_to_1080",
        (2560, 1440),
        (1280, 1080),
        (1920, 1080),
        0x0AAB,
        0x1000,
        0x08,
        0x00,
    )?;
    assert_sc(
        "1366_even",
        (1366, 768),
        (682, 768),
        (1920, 1080),
        0x05AF,
        0x0B61,
        0x10,
        0x03,
    )?;

    let x_raw = &res.snapshot("1366_raw")?.x[..];
    ensure!((x_raw[0xF600] & 0x80) == 0x80, "0xF600[7] raw_bypass lost!");
    ensure!(
        r16(x_raw, 0xF606) == 1366,
        "raw_bypass must skip BW halving"
    );
    if target == "ms2130" {
        ensure!(
            res.model.tx_writes.is_empty(),
            "ms2130 scaler touched TX regs"
        );
    }

    println!(
        "PASS M3 Check 5 (Full 10-case Scaler Matrix + ustreamer #282 + 2560x1440): 4K->720p zero crop, even-width 683->682, 0xF600[7] preserved OK"
    );
    Ok(())
}

fn check6_7_8_uac_and_acr_aupll(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;

    let is_locked_unmuted = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });

    const CTS_ONLY: u32 = 0x0040_0000;
    const N_ONLY: u32 = 0x0080_0000;
    const CTS_AND_N: u32 = 0x00C0_0000;

    let acr_rates: [(&str, u32, u32, u32, u8); 7] = [
        ("r32k", 4096, 148_500, 32_000, 0x40),
        ("r44k1", 6272, 165_000, 44_100, 0x04),
        ("r48k", 6144, 148_500, 48_000, 0x04),
        ("r88k2", 12544, 165_000, 88_200, 0x10),
        ("r96k", 12288, 148_500, 96_000, 0x02),
        ("r176k4", 25088, 165_000, 176_400, 0x08),
        ("r192k", 24576, 148_500, 192_000, 0x01),
    ];

    let m_480p = hdmi_mode("480p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 480p60_rgb fixture".into()))?;

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(20_000),
        HostStep::snapshot("init_muted"),
        HostStep::control_in("get_if3_0", get_if_req(3)),
        HostStep::control_in("set_if3_bad", set_if_req(3, 2)),
        HostStep::control_in("fu_cur0", uac_get(0x81, 1, 2, 2, 1, 0)),
        HostStep::control_in("fu_min", uac_get(0x82, 1, 2, 2, 1, 0)),
        HostStep::control_in("fu_max", uac_get(0x83, 1, 2, 2, 1, 0)),
        HostStep::control_in("fu_res", uac_get(0x84, 1, 2, 2, 1, 0)),
        HostStep::control_in("fu_bad_unit", uac_get(0x81, 1, 1, 2, 1, 0)),
        HostStep::control_in("fu_bad_cs", uac_get(0x81, 2, 2, 2, 1, 0)),
        HostStep::control_in("fu_bad_ch", uac_get(0x81, 1, 2, 2, 1, 1)),
        uac_set_step("fu_bad_len", 1, 2, &[0x01, 0x00], 2, 0),
        HostStep::sink_hpd(true, Some(build_dirty_hdmi20_edid_256())),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, 0),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("l_1080_aud", is_locked_unmuted.clone(), 2_500_000),
        HostStep::snapshot("locked_alt0_muted"),
        HostStep::control_in("set_if3_1", set_if_req(3, 1)),
        HostStep::control_in("get_if3_1", get_if_req(3)),
        HostStep::wait(30_000),
        HostStep::snapshot("locked_alt1_unmuted"),
        HostStep::ep5_nrdy(0x1234, 2),
        HostStep::snapshot("ep5_running"),
        uac_set_step("fu_mute_on", 1, 2, &[0x01], 2, 0),
        HostStep::control_in("fu_cur1", uac_get(0x81, 1, 2, 2, 1, 0)),
        HostStep::wait(30_000),
        HostStep::snapshot("host_muted"),
        uac_set_step("fu_mute_off", 1, 2, &[0x00], 2, 0),
        HostStep::control_in("fu_cur2", uac_get(0x81, 1, 2, 2, 1, 0)),
        HostStep::wait(30_000),
        HostStep::snapshot("host_unmuted"),
        HostStep::ep5_defer_end(true),
        HostStep::control_in("set_if3_0", set_if_req(3, 0)),
        HostStep::control_in("get_if3_2", get_if_req(3)),
        HostStep::wait(30_000),
        HostStep::snapshot("alt0_stopped"),
        HostStep::control_in("set_if3_1_pend", set_if_req(3, 1)),
        HostStep::ep5_nrdy(0x1800, 0),
        HostStep::snapshot("pend_nrdy"),
        HostStep::ep5_end_cmplt(),
        HostStep::ep5_defer_end(false),
        HostStep::snapshot("post_end_cmplt"),
        HostStep::ep5_nrdy(0x2000, 0),
        HostStep::control_in(
            "dup_set_cfg1",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("get_if3_d2", get_if_req(3)),
        HostStep::wait(30_000),
        HostStep::snapshot("dup_cfg_stopped"),
        HostStep::control_in("set_if3_1_d2b", set_if_req(3, 1)),
        HostStep::ep5_nrdy(0x2100, 0),
        HostStep::snapshot("dup_cfg_resumed"),
        HostStep::control_in(
            "halt_ep82",
            [0x02, 0x03, 0x00, 0x00, 0x82, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "clr_halt_ep82",
            [0x02, 0x01, 0x00, 0x00, 0x82, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("set_if3_0_pre5b", set_if_req(3, 0)),
        HostStep::control_in("set_if3_1_pre5b", set_if_req(3, 1)),
        HostStep::ep5_nrdy(0x3000, 20),
        HostStep::snapshot("bus_exp_exhausted"),
        HostStep::control_in("set_if3_0_end", set_if_req(3, 0)),
        HostStep::wait(20_000),
    ];

    for &(label, n_val, cts, _hz, _tx_code) in &acr_rates {
        script.push(HostStep::hdmi_acr(0x80, 0x01, cts, n_val, CTS_AND_N));
        script.push(HostStep::wait(40_000));
        script.push(HostStep::snapshot(label));
    }

    script.extend([
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 3740, CTS_AND_N),
        HostStep::wait(40_000),
        HostStep::snapshot("bug1_rate747"),
        HostStep::hdmi_acr(0x00, 0x00, 100, 99999, CTS_AND_N),
        HostStep::wait(40_000),
        HostStep::snapshot("p4_fallback"),
        HostStep::hdmi_afifo_err(0x18),
        HostStep::wait(40_000),
        HostStep::snapshot("afifo_recovered"),
        HostStep::aupll_lock(0x00),
        HostStep::wait(550_000),
        HostStep::aupll_lock(0x03),
        HostStep::snapshot("wdog_done"),
        HostStep::hdmi_unplug(),
        HostStep::wait(100_000),
        HostStep::hdmi_acr(0x80, 0x01, 8250, 4096, 0),
        HostStep::hdmi_raw_mode("480p60_rgb", m_480p),
        HostStep::hdmi_wait_cond("l_480_wide0", is_locked_unmuted.clone(), 2_500_000),
        HostStep::snapshot("bug2_wide0"),
    ]);

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(30_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    ensure!(expect_data(&res, "get_if3_0")? == [0x00], "get_if3_0 != 0");
    expect_stall(&res, "set_if3_bad")?;
    ensure!(expect_data(&res, "get_if3_1")? == [0x01], "get_if3_1 != 1");
    ensure!(expect_data(&res, "get_if3_2")? == [0x00], "get_if3_2 != 0");
    ensure!(
        (res.snapshot("ep5_running")?.dalepena & (1 << 5)) != 0,
        "EP5 not in DALEPENA"
    );
    let cfg_cmds: Vec<_> = m.ep5_cmds.iter().filter(|c| c.op == 1).collect();
    ensure!(
        cfg_cmds.len() == 1 && cfg_cmds[0].par0 == 0x0004_0602 && cfg_cmds[0].par1 == 0x0A03_0400,
        "EP5 SETEPCONFIG count/params mismatch (count={})",
        cfg_cmds.len()
    );
    let start_cmds: Vec<_> = m.ep5_cmds.iter().filter(|c| c.op == 6).collect();
    let first3_params: Vec<u16> = start_cmds.iter().take(3).map(|c| c.param).collect();
    ensure!(
        first3_params == [0x1238, 0x1248, 0x1260],
        "EP 5 BUS_EXPIRY schedule mismatch: {first3_params:04X?}"
    );
    let first3_status: Vec<u8> = start_cmds.iter().take(3).map(|c| c.status).collect();
    ensure!(first3_status == [2, 2, 0], "EP5 status mismatch");

    let s2 = start_cmds[2];
    ensure!(
        (
            u32_le(&s2.trb0, 0),
            u32_le(&s2.trb0, 4),
            u32_le(&s2.trb0, 8),
            u32_le(&s2.trb0, 12)
        ) == (0x0000_F000, 0, 192, 0x0000_0461),
        "EP5 trb0 mismatch"
    );
    ensure!(
        (
            u32_le(&s2.trb1, 0),
            u32_le(&s2.trb1, 4),
            u32_le(&s2.trb1, 8),
            u32_le(&s2.trb1, 12)
        ) == (0x0000_F200, 0, 192, 0x0000_0461),
        "EP5 trb1 mismatch"
    );
    ensure!(
        (
            u32_le(&s2.link, 0),
            u32_le(&s2.link, 4),
            u32_le(&s2.link, 8),
            u32_le(&s2.link, 12)
        ) == (0x0000_F8C0, 0, 0, 0x0000_0081),
        "EP5 link TRB mismatch"
    );
    let x_run = &res.snapshot("ep5_running")?.x[..];
    ensure!(
        x_run[0xF100] == 0x05
            && r16(x_run, 0xF102) == 0xF000
            && r16(x_run, 0xF104) == 0x0400
            && r16(x_run, 0xF106) == 192
            && r16(x_run, 0xF108) == 0xF8C0
            && r16(x_run, 0xF10C) == 0xFA00,
        "EP5 audio streamer registers mismatch"
    );
    let end_cmds: Vec<_> = m.ep5_cmds.iter().filter(|c| c.op == 8).collect();
    ensure!(
        end_cmds.len() >= 3 && end_cmds[0].param == 5 && (end_cmds[0].cmd & 0x0900) == 0x0900,
        "EP5 ENDTRANSFER mismatch"
    );

    let dwc_addr = *syms
        .get("_dwc")
        .ok_or_else(|| EmuError::Assertion("missing _dwc in map".into()))?
        as usize;
    let ep5_flags_addr = dwc_addr + 5 * 8 + 4;
    ensure!(
        res.snapshot("alt0_stopped")?.x[0xF100] == 0x00,
        "SET_INTERFACE(3,0) left REG_AUD_SBLK_CTL running!"
    );
    ensure!(
        res.snapshot("alt0_stopped")?.x[ep5_flags_addr] == 0x0D,
        "EP5 flags while ENDTRANSFER pending: 0x{:02X} (want 0x0D)",
        res.snapshot("alt0_stopped")?.x[ep5_flags_addr]
    );
    let pend_ic = res.snapshot("pend_nrdy")?.ic;
    let starts_before_cmplt = start_cmds.iter().filter(|c| c.ic <= pend_ic).count();
    ensure!(
        starts_before_cmplt == 3,
        "duplicate EP5 STARTTRANSFER while END_TRANSFER_PENDING: {starts_before_cmplt}"
    );
    ensure!(
        res.snapshot("post_end_cmplt")?.x[ep5_flags_addr] == 0x01,
        "EPCmdCmplt did not clear EP5 flags"
    );
    expect_stall(&res, "halt_ep82")?;
    expect_stall(&res, "clr_halt_ep82")?;
    ensure!(
        m.ep5_cmds.iter().all(|c| c.op != 4 && c.op != 5),
        "ISOC EP5 received SETSTALL/CLEARSTALL"
    );
    ensure!(
        expect_data(&res, "get_if3_d2")? == [0x00]
            && res.snapshot("dup_cfg_stopped")?.x[ep5_flags_addr] == 0x01,
        "dup SET_CONFIGURATION(1) did not stop EP5"
    );
    ensure!(
        res.snapshot("dup_cfg_resumed")?.x[0xF100] == 0x05
            && res.snapshot("dup_cfg_resumed")?.x[ep5_flags_addr] == 0x05,
        "dup SET_CONFIGURATION(1) did not resume EP5"
    );
    ensure!(
        start_cmds.len() == 25,
        "expected 25 EP5 STARTTRANSFERs, got {}",
        start_cmds.len()
    );
    ensure!(
        start_cmds[5..].iter().all(|c| c.status == 2),
        "last 20 EP5 STARTTRANSFERs did not all BUS_EXPIRY"
    );
    ensure!(
        res.snapshot("bus_exp_exhausted")?.x[0xF100] == 0x00,
        "0xF100 left running after 20 BUS_EXPIRY!"
    );

    let script_rst = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uac_set_step("m_on", 1, 2, &[0x01], 2, 0),
        HostStep::control_in("m_g1", uac_get(0x81, 1, 2, 2, 1, 0)),
        HostStep::usbrst(4),
        HostStep::control_in(
            "set_addr2",
            [0x00, 0x05, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg1b",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("m_g2", uac_get(0x81, 1, 2, 2, 1, 0)),
    ];
    let res_rst = run_profile(code, flash_bytes, script_rst, ProfileOptions::v2(4))?;
    ensure!(
        expect_data(&res_rst, "m_g1")? == [0x01] && expect_data(&res_rst, "m_g2")? == [0x00],
        "host_aud_mute leaked across USBRST"
    );
    if target == "ms2130" {
        ensure!(
            res_rst.model.tx_writes.is_empty(),
            "ms2130 rst touched TX regs"
        );
    }

    ensure!(
        expect_data(&res, "fu_cur0")? == [0x00]
            && expect_data(&res, "fu_min")? == [0x00]
            && expect_data(&res, "fu_max")? == [0x01]
            && expect_data(&res, "fu_res")? == [0x01],
        "FU GET_CUR/MIN/MAX/RES mismatch"
    );
    for bad in ["fu_bad_unit", "fu_bad_cs", "fu_bad_ch", "fu_bad_len"] {
        expect_stall(&res, bad)?;
    }
    ensure!(
        expect_data(&res, "fu_cur1")? == [0x01] && expect_data(&res, "fu_cur2")? == [0x00],
        "FU mute toggle mismatch"
    );
    for (tag, want_mute) in [
        ("init_muted", 1u8),
        ("locked_alt0_muted", 1),
        ("locked_alt1_unmuted", 0),
        ("host_muted", 1),
        ("host_unmuted", 0),
        ("alt0_stopped", 1),
    ] {
        let xm = &res.snapshot(tag)?.x[..];
        ensure!(
            ((xm[0xF0B0] >> 2) & 1) == want_mute && xm[0xD09D] == want_mute,
            "{tag}: 0xF0B0=0x{:02X} 0xD09D=0x{:02X} want mute={want_mute}",
            xm[0xF0B0],
            xm[0xD09D]
        );
        ensure!(
            (xm[0xF0A6] & 1) == 1,
            "{tag}: HDMI mixer select 0xF0A6[0] cleared"
        );
    }

    ensure!(
        m.fc01_bit4_writes.is_empty(),
        "0xFC01[4] set (unlocks AUPLL on silicon): {:?}",
        &m.fc01_bit4_writes[..m.fc01_bit4_writes.len().min(4)]
    );
    for &(label, _n, _cts, hz, tx_code) in &acr_rates {
        let xa = &res.snapshot(label)?.x[..];
        ensure!(
            r24(xa, 0xF842) == hz,
            "{label}: rate={} want {hz}",
            r24(xa, 0xF842)
        );
        ensure!(r24(xa, 0xF845) == 192_000, "{label}: F845 != 192000");
        ensure!(
            (xa[0xFC01] & 0x10) == 0x00 && xa[0xFC01] == 0x06,
            "{label}: 0xFC01=0x{:02X} want 0x06",
            xa[0xFC01]
        );
        if target == "ms2131" {
            ensure!(
                (xa[0xFB31] & 0x7F) == tx_code,
                "{label}: 0xFB31=0x{:02X} want code 0x{tx_code:02X}",
                xa[0xFB31]
            );
        }
    }

    let xb1 = &res.snapshot("bug1_rate747")?.x[..];
    ensure!(
        xb1[0xFC05] == 6 && (xb1[0xFC00] >> 4) == 6 && xb1[0xFC08] == 0x00,
        "Bug 1 regression: FC05={} FC00=0x{:02X} FC08=0x{:02X}",
        xb1[0xFC05],
        xb1[0xFC00],
        xb1[0xFC08]
    );
    let xp4 = &res.snapshot("p4_fallback")?.x[..];
    ensure!(
        (xp4[0xFC01] & 0x10) == 0x00 && xp4[0xFC01] == 0x06 && r24(xp4, 0xF842) == 48_000,
        "P4 fallback mismatch"
    );
    ensure!(
        get_le32(&res.snapshot("afifo_recovered")?.x[..], 0xEFB0) == 0,
        "AFIFO_ISTS not cleared"
    );
    ensure!(m.aud_fifo_resets >= 10, "aud_fifo_resets < 10");
    ensure!(
        m.aupll_rst_pulses >= 1,
        "50-tick watchdog did not pulse 0xF063[4]"
    );
    let xb2 = &res.snapshot("bug2_wide0")?.x[..];
    ensure!(
        (xb2[0xF062] & 0x90) == 0x10,
        "0xF062=0x{:02X} (EDID_GATE must be 0, bit4=1)",
        xb2[0xF062]
    );
    ensure!(
        (xb2[0xFC00] >> 4) == 6 && xb2[0xFC08] == 0x00,
        "Bug 2 wide=0 burst_sel/pkt_size mismatch"
    );
    if target == "ms2130" {
        ensure!(m.tx_writes.is_empty(), "ms2130 UAC/ACR touched TX regs");
    }

    let fsm_addr = syms.get("_edid_fsm_state").map(|&a| a as usize);
    let tx_act_addr = syms.get("_tx_active").map(|&a| a as usize);
    let is_ms2131 = target == "ms2131";
    let is_hyst_ready = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        if !(c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0) {
            return false;
        }
        if is_ms2131 {
            if let (Some(fa), Some(ta)) = (fsm_addr, tx_act_addr) {
                return c.x[fa] == 3 && c.x[ta] == 1;
            }
        }
        true
    });

    let script_hyst = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::sink_hpd(true, Some(build_dirty_hdmi20_edid_256())),
        HostStep::hdmi_acr(0x00, 0x00, 148_500, 6144, 0),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("h_lock0", is_hyst_ready.clone(), 3_500_000),
        HostStep::wait(200_000),
        HostStep::snapshot("h_silent_lock"),
        HostStep::hdmi_acr(0x00, 0x00, 148_520, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_silent_noop"),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_live_48k"),
        HostStep::hdmi_acr(0x80, 0x01, 148_540, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::hdmi_acr(0x80, 0x01, 148_460, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::hdmi_acr(0x80, 0x01, 146_000, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::hdmi_acr(0x80, 0x01, 151_200, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_jitter_suppressed"),
        HostStep::hdmi_acr(0x80, 0x01, 148_520, 6144, CTS_ONLY),
        HostStep::hdmi_afifo_err(0x18),
        HostStep::wait(40_000),
        HostStep::snapshot("h_jitter_afifo"),
        HostStep::hdmi_acr(0x80, 0x01, 144_500, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_cts_gt2pct"),
        HostStep::hdmi_acr(0x80, 0x01, 74_250, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_cts_96k"),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, CTS_AND_N),
        HostStep::wait(40_000),
        HostStep::snapshot("h_pre_nchg"),
        HostStep::hdmi_acr(0x80, 0x01, 297_000, 12288, N_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_nchg_same_rate"),
        HostStep::hdmi_acr(0x80, 0x01, 297_000, 12288, N_ONLY),
        HostStep::wait(100_000),
        HostStep::snapshot("h_nchg_unchanged"),
        HostStep::hdmi_acr(0x80, 0x01, 0, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_cts_zero"),
        HostStep::hdmi_acr(0x80, 0x01, 1, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_cts_clamp"),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_cts_clamp_rec"),
        HostStep::hdmi_unplug(),
        HostStep::wait(100_000),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, 0),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("h_relock", is_hyst_ready, 2_500_000),
        HostStep::wait(200_000),
        HostStep::snapshot("h_replug_locked"),
        HostStep::hdmi_acr(0x80, 0x01, 148_535, 6144, CTS_ONLY),
        HostStep::wait(40_000),
        HostStep::snapshot("h_replug_jitter"),
    ];

    let mut opts_h = ProfileOptions::v2(4);
    opts_h.max_insns = Some(20_000_000);
    let res_h = run_profile(code, flash_bytes, script_hyst, opts_h)?;
    let mh = &res_h.model;

    let win_cnt = |ics: &[u64], a: &str, b: &str| -> Result<usize, EmuError> {
        let lo = res_h.snapshot(a)?.ic;
        let hi = res_h.snapshot(b)?.ic;
        Ok(ics.iter().filter(|&&ic| ic > lo && ic <= hi).count())
    };

    ensure!(
        mh.fc01_bit4_writes.is_empty(),
        "8G set 0xFC01[4]: {:?}",
        &mh.fc01_bit4_writes[..mh.fc01_bit4_writes.len().min(4)]
    );

    let xsl = &res_h.snapshot("h_silent_lock")?.x[..];
    ensure!(
        xsl[0xFC05] == 4
            && (xsl[0xFC00] >> 4) == 1
            && xsl[0xFC08] == 0x40
            && xsl[0xFC01] == 0x06
            && r24(xsl, 0xF842) == 48_000,
        "8G Case 5 silent lock mismatch"
    );
    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_silent_lock", "h_silent_noop")? == 0,
        "8G silent noop fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_silent_lock", "h_silent_noop")? == 0,
        "8G silent noop fc10"
    );
    ensure!(
        (get_le32(&res_h.snapshot("h_silent_noop")?.x[..], 0xEF80) & CTS_ONLY) == 0,
        "8G silent noop PDEC_ISTS not cleared"
    );
    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_silent_noop", "h_live_48k")? == 1,
        "8G live48k fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_silent_noop", "h_live_48k")? == 1,
        "8G live48k fc10"
    );
    let xl48 = &res_h.snapshot("h_live_48k")?.x[..];
    ensure!(
        xl48[0xFC05] == 6
            && (xl48[0xFC00] >> 4) == 6
            && xl48[0xFC08] == 0x00
            && xl48[0xFC01] == 0x06
            && r24(xl48, 0xF842) == 48_000,
        "8G live 48k regs mismatch"
    );

    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_live_48k", "h_jitter_suppressed")? == 0,
        "8G jitter fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_live_48k", "h_jitter_suppressed")? == 0,
        "8G jitter fc10"
    );
    ensure!(
        (get_le32(&res_h.snapshot("h_jitter_suppressed")?.x[..], 0xEF80) & CTS_ONLY) == 0,
        "8G jitter PDEC_ISTS not cleared"
    );
    ensure!(
        win_cnt(
            &mh.aud_fifo_reset_ics,
            "h_jitter_suppressed",
            "h_jitter_afifo"
        )? == 1,
        "8G jitter+afifo fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_jitter_suppressed", "h_jitter_afifo")? == 0,
        "8G jitter+afifo fc10"
    );
    ensure!(
        (get_le32(&res_h.snapshot("h_jitter_afifo")?.x[..], 0xEF80) & CTS_ONLY) == 0
            && get_le32(&res_h.snapshot("h_jitter_afifo")?.x[..], 0xEFB0) == 0,
        "8G jitter+afifo flags not cleared"
    );

    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_jitter_afifo", "h_cts_gt2pct")? == 1,
        "8G >2% fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_jitter_afifo", "h_cts_gt2pct")? == 1,
        "8G >2% fc10"
    );
    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_cts_gt2pct", "h_cts_96k")? == 1,
        "8G 96k fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_cts_gt2pct", "h_cts_96k")? == 1,
        "8G 96k fc10"
    );
    let x96 = &res_h.snapshot("h_cts_96k")?.x[..];
    ensure!(
        r24(x96, 0xF842) == 96_000 && x96[0xFC01] == 0x06,
        "8G 96k regs mismatch"
    );
    if target == "ms2131" {
        ensure!(
            (x96[0xFB31] & 0x7F) == 0x02,
            "8G 96k TX rate=0x{:02X}",
            x96[0xFB31]
        );
    }

    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_pre_nchg", "h_nchg_same_rate")? == 1,
        "8G nchg fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_pre_nchg", "h_nchg_same_rate")? == 1,
        "8G nchg fc10"
    );
    ensure!(
        r24(&res_h.snapshot("h_nchg_same_rate")?.x[..], 0xF842) == 48_000
            && (get_le32(&res_h.snapshot("h_nchg_same_rate")?.x[..], 0xEF80) & N_ONLY) == 0,
        "8G nchg regs mismatch"
    );
    ensure!(
        win_cnt(
            &mh.aud_fifo_reset_ics,
            "h_nchg_same_rate",
            "h_nchg_unchanged"
        )? == 0
            && win_cnt(&mh.fc10_write_ics, "h_nchg_same_rate", "h_nchg_unchanged")? == 0
            && (get_le32(&res_h.snapshot("h_nchg_unchanged")?.x[..], 0xEF80) & N_ONLY) == 0,
        "8G unchanged N spurious AFIFO/FC10 reset"
    );

    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_nchg_unchanged", "h_cts_zero")? == 1,
        "8G cts0 fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_nchg_unchanged", "h_cts_zero")? == 1,
        "8G cts0 fc10"
    );
    let xz = &res_h.snapshot("h_cts_zero")?.x[..];
    ensure!(
        xz[0xFC05] == 4
            && (xz[0xFC00] >> 4) == 1
            && xz[0xFC08] == 0x40
            && xz[0xFC01] == 0x06
            && r24(xz, 0xF842) == 48_000,
        "8G cts0 fallback mismatch"
    );
    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_cts_zero", "h_cts_clamp")? == 1,
        "8G cts1 fifo reset"
    );
    ensure!(
        r24(&res_h.snapshot("h_cts_clamp")?.x[..], 0xF842) == 192_000,
        "8G cts1 clamp != 192000"
    );
    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_cts_clamp", "h_cts_clamp_rec")? == 1,
        "8G cts1 rec fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_cts_clamp", "h_cts_clamp_rec")? == 1,
        "8G cts1 rec fc10"
    );
    let xcr = &res_h.snapshot("h_cts_clamp_rec")?.x[..];
    ensure!(
        r24(xcr, 0xF842) == 48_000 && xcr[0xFC05] == 6,
        "8G cts1 rec mismatch"
    );

    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_cts_clamp_rec", "h_replug_locked")? >= 1,
        "8G replug fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_cts_clamp_rec", "h_replug_locked")? >= 1,
        "8G replug fc10"
    );
    let xrl = &res_h.snapshot("h_replug_locked")?.x[..];
    ensure!(
        xrl[0xFC05] == 6 && xrl[0xFC01] == 0x06 && r24(xrl, 0xF842) == 48_000,
        "8G replug locked mismatch"
    );
    ensure!(
        win_cnt(&mh.aud_fifo_reset_ics, "h_replug_locked", "h_replug_jitter")? == 0,
        "8G replug jitter fifo reset"
    );
    ensure!(
        win_cnt(&mh.fc10_write_ics, "h_replug_locked", "h_replug_jitter")? == 0,
        "8G replug jitter fc10"
    );
    ensure!(
        (get_le32(&res_h.snapshot("h_replug_jitter")?.x[..], 0xEF80) & CTS_ONLY) == 0,
        "8G replug jitter PDEC_ISTS not cleared"
    );
    if target == "ms2130" {
        ensure!(mh.tx_writes.is_empty(), "ms2130 8G touched TX regs");
    }

    println!(
        "PASS M3 Checks 6-8 (UAC EP 5 + FU Mute + ACR/AUPLL + Watchdog + 8G Hysteresis): BUS_EXPIRY 0x1238->0x1248->0x1260, 7 rates, Bug1+Bug2+P4+AFIFO+Wdog({})+8G OK",
        m.aupll_rst_pulses
    );
    Ok(())
}

fn verify_fracpll_pulses(
    mod_ref: &ChipModel,
    ic_lo: u64,
    ic_hi: u64,
    min_pulses: usize,
    tag: &str,
) -> Result<usize, EmuError> {
    let unmute_ics: Vec<u64> = mod_ref
        .tx_writes
        .iter()
        .filter(|&&(ic, addr, v)| ic > ic_lo && ic <= ic_hi && addr == 0xFB07 && (v & 0x06) == 0)
        .map(|&(ic, _, _)| ic)
        .collect();
    ensure!(
        unmute_ics.len() >= min_pulses,
        "{tag}: expected >= {min_pulses} TX unmutes, got {}",
        unmute_ics.len()
    );
    let fw: Vec<(u64, u16, u8)> = mod_ref
        .fracpll_writes
        .iter()
        .copied()
        .filter(|&(ic, _, _)| ic > ic_lo && ic <= ic_hi)
        .collect();
    ensure!(
        fw.len() == 4 * unmute_ics.len(),
        "{tag}: expected {} fracpll writes for {} TX unmutes, got {}",
        4 * unmute_ics.len(),
        unmute_ics.len(),
        fw.len()
    );
    for (idx, &u_ic) in unmute_ics.iter().enumerate() {
        let w0 = fw[idx * 4];
        let w1 = fw[idx * 4 + 1];
        let w2 = fw[idx * 4 + 2];
        let w3 = fw[idx * 4 + 3];
        ensure!(
            w0.0 > u_ic && (w0.0 - u_ic) < 1000,
            "{tag}[{idx}]: fracpll_pulse_on did not follow unmute immediately: unmute={u_ic} w0={w0:?}"
        );
        ensure!(
            w0.1 == 0xD140 && (w0.2 & 0x07) == 0x00,
            "{tag}[{idx}]: bad w0={w0:?}"
        );
        ensure!(
            w1.1 == 0xF00E && (w1.2 & 0x05) == 0x05,
            "{tag}[{idx}]: bad w1={w1:?}"
        );
        ensure!(
            (w2.0 - w1.0) >= 50_000,
            "{tag}[{idx}]: spin2(10) pulse dwell too short ({} insns)",
            w2.0 - w1.0
        );
        ensure!(
            w2.1 == 0xD140 && w2.2 == (w0.2 | 0x07),
            "{tag}[{idx}]: 0xD140 restore mismatch w0={w0:?} w2={w2:?}"
        );
        ensure!(
            w3.1 == 0xF00E && w3.2 == (w1.2 & !0x01),
            "{tag}[{idx}]: 0xF00E restore mismatch w1={w1:?} w3={w3:?}"
        );
    }
    Ok(unmute_ics.len())
}

fn check9_10_11_12_hdmi_tx_and_hotplug(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    fw_dir: Option<&Path>,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;
    let fsm_addr = *syms
        .get("_edid_fsm_state")
        .ok_or_else(|| EmuError::Assertion("missing _edid_fsm_state".into()))?
        as usize;
    let tx_act_addr = *syms
        .get("_tx_active")
        .ok_or_else(|| EmuError::Assertion("missing _tx_active".into()))?
        as usize;

    let is_locked =
        move |c: &C51| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0;
    let is_locked_tx =
        WaitCond::new(move |c: &C51, _m: &ChipModel| is_locked(c) && c.x[tx_act_addr] == 1);
    let is_locked_wc = WaitCond::new(move |c: &C51, _m: &ChipModel| is_locked(c));
    let is_unplugged =
        WaitCond::new(move |c: &C51, _m: &ChipModel| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);
    let is_sink_active = move |c: &C51| c.x[fsm_addr] == 3 && (c.x[0xF063] & 0x08) == 0x08;
    let is_fallback_done = move |c: &C51| c.x[fsm_addr] == 0 && (c.x[0xF063] & 0x08) == 0x08;

    let dirty_256 = build_dirty_hdmi20_edid_256();
    let dirty_svd_256 = build_dirty_svd_edid_256();
    let eddc_384 = build_eddc_blockmap_384();
    let dvi_128 = build_dvi_edid_128();
    let mut corrupt_256 = dirty_256.clone();
    corrupt_256[127] ^= 0x55;

    let m_480p = hdmi_mode("480p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 480p60_rgb fixture".into()))?;
    let m_720p_hdmi = hdmi_mode("720p60_hdmi")
        .ok_or_else(|| EmuError::Assertion("missing 720p60_hdmi fixture".into()))?;
    let m_4k30_vsif = hdmi_mode("4k30_y444_vsif")
        .ok_or_else(|| EmuError::Assertion("missing 4k30_y444_vsif fixture".into()))?;

    let script_tx = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::snapshot("pre_tx"),
        HostStep::sink_hpd(true, Some(dirty_256.clone())),
        HostStep::hdmi_raw_mode("480p60_rgb", m_480p),
        HostStep::hdmi_wait_cond("tx_b0", is_locked_tx.clone(), 2_500_000),
        HostStep::snapshot("tx_band0"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u0", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("720p60_hdmi", m_720p_hdmi),
        HostStep::hdmi_wait_cond("tx_b1", is_locked_tx.clone(), 2_500_000),
        HostStep::snapshot("tx_band1"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u1", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("tx_b2", is_locked_tx.clone(), 2_500_000),
        HostStep::snapshot("tx_band2"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u2", is_unplugged, 1_000_000),
        HostStep::hdmi_raw_mode("4k30_vsif", m_4k30_vsif),
        HostStep::hdmi_wait_cond("tx_b3", is_locked_tx.clone(), 2_500_000),
        HostStep::snapshot("tx_band3"),
    ];
    let mut opts_tx = ProfileOptions::v2(4);
    opts_tx.max_insns = Some(25_000_000);
    let res_tx = run_profile(code, flash_bytes, script_tx, opts_tx)?;
    let m_tx = &res_tx.model;

    let mut triples: Vec<(u16, u16, u16)> = Vec::new();
    let mut cur_t: BTreeMap<u8, u16> = BTreeMap::new();
    for &(_ic, reg, val) in &m_tx.serm_writes {
        if matches!(reg, 0x06 | 0x10 | 0x15) {
            cur_t.insert(reg, val);
            if cur_t.len() == 3 {
                let t = (cur_t[&0x06], cur_t[&0x10], cur_t[&0x15]);
                if triples.last() != Some(&t) {
                    triples.push(t);
                }
                cur_t.clear();
            }
        }
    }
    ensure!(
        triples
            == [
                (0x01E0, 0x0210, 0x0000),
                (0x0140, 0x0410, 0x0005),
                (0x00A0, 0x0410, 0x000A),
                (0x0000, 0x0210, 0x000F),
            ],
        "4-band TX PLL sequence mismatch: {triples:04X?}"
    );
    for (reg, val) in [
        (0x17u8, 0x0006u16),
        (0x0E, 0x018C),
        (0x09, 0x8039),
        (0x19, 0x0003),
    ] {
        ensure!(
            m_tx.serm_regs.get(&reg).copied() == Some(val),
            "SERM reg 0x{reg:02X}={:?} want 0x{val:04X}",
            m_tx.serm_regs.get(&reg)
        );
    }

    for (itype, exp_ver, exp_len) in [(0x82u8, 2u8, 13u8), (0x84, 1, 10), (0x81, 1, 5)] {
        let (ver, ilen, pkt) = m_tx
            .tx_last_if
            .get(&itype)
            .ok_or_else(|| EmuError::Assertion(format!("missing InfoFrame type 0x{itype:02X}")))?;
        ensure!(
            *ver == exp_ver && *ilen == exp_len,
            "InfoFrame 0x{itype:02X} ver/len mismatch"
        );
        let csum = pkt
            .iter()
            .fold(itype.wrapping_add(*ver).wrapping_add(*ilen), |a, &b| {
                a.wrapping_add(b)
            });
        ensure!(csum == 0, "bad checksum on IF 0x{itype:02X}");
    }
    let vsif_pb = &m_tx.tx_last_if[&0x81].2[1..];
    ensure!(
        vsif_pb[0..3] == [0x03, 0x0C, 0x00] && vsif_pb[3] == 0x20 && vsif_pb[4] == 0x01,
        "VSIF payload mismatch"
    );
    let aud_pb = &m_tx.tx_last_if[&0x84].2[1..];
    ensure!(aud_pb[0] == 0x01, "Audio IF not LPCM 2ch");

    let xb3 = &res_tx.snapshot("tx_band3")?.x[..];
    ensure!(
        (xb3[0xFB07] & 0x06) == 0x00 && (xb3[0xFB0F] & 0x01) == 0x01,
        "tx_band3 FB07/FB0F mismatch"
    );
    ensure!((xb3[0xFB0E] & 0x60) == 0x60, "tx_band3 FB0E mismatch");
    ensure!((xb3[0xF03C] & 0x0F) == 0x05, "tx_band3 F03C Y444 mismatch");

    let tx_pulses = verify_fracpll_pulses(
        m_tx,
        res_tx.snapshot("pre_tx")?.ic,
        res_tx.snapshot("tx_band3")?.ic,
        4,
        "tx_bands",
    )?;
    for btag in ["tx_band0", "tx_band1", "tx_band2", "tx_band3"] {
        let xb = &res_tx.snapshot(btag)?.x[..];
        ensure!(
            (xb[0xD140] & 0x07) == 0x07 && xb[0xF00E] == 0x04,
            "{btag}: fracpll not restored at idle: D140=0x{:02X} F00E=0x{:02X}",
            xb[0xD140],
            xb[0xF00E]
        );
    }

    let script_mc = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::sink_hpd(true, Some(dirty_256.clone())),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("mc_lock", is_locked_tx.clone(), 2_500_000),
        HostStep::poke_xram_slice(0xE3C8, 0x0B00_0005u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xE3A4, 0x4008_A800u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xEF80, 0x0300_0000u32.to_le_bytes().to_vec()),
        HostStep::wait(200_000),
        HostStep::snapshot("tx_mc_64"),
        HostStep::poke_xram_slice(0xE3A4, 0x4008_9801u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xEF80, 0x0100_0000u32.to_le_bytes().to_vec()),
        HostStep::hdmi_wait_cond(
            "avi_scan_aspect",
            WaitCond::new(|_c, m| {
                m.tx_infoframes.iter().any(|(t, _, _, p)| {
                    *t == 0x82 && p.len() >= 3 && (p[1] & 0x03) == 1 && ((p[2] >> 4) & 0x03) == 1
                })
            }),
            1_000_000,
        ),
        HostStep::poke_xram_slice(0xE3E0, 0x2A00_0C03u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xE3E4, 0x0000_0005u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xE368, 0x0000_0040u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xEF80, 0x0800_8000u32.to_le_bytes().to_vec()),
        HostStep::hdmi_wait_cond(
            "vsif_3d_0",
            WaitCond::new(|_c, m| {
                m.tx_infoframes
                    .iter()
                    .any(|(t, _, l, _)| *t == 0x81 && *l == 5)
            }),
            1_000_000,
        ),
        HostStep::poke_xram_slice(0xE3E0, 0xA900_0C03u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xE3E4, 0x0000_0006u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xE368, 0x0080_0040u32.to_le_bytes().to_vec()),
        HostStep::poke_xram_slice(0xEF80, 0x0800_8000u32.to_le_bytes().to_vec()),
        HostStep::hdmi_wait_cond(
            "vsif_3d_8",
            WaitCond::new(|_c, m| {
                m.tx_infoframes
                    .iter()
                    .any(|(t, _, l, _)| *t == 0x81 && *l == 6)
            }),
            1_000_000,
        ),
        HostStep::snapshot("tx_3d_8"),
    ];
    let mut opts_mc = ProfileOptions::v2(4);
    opts_mc.max_insns = Some(12_000_000);
    let res_mc = run_profile(code, flash_bytes, script_mc, opts_mc)?;
    let xmc = &res_mc.snapshot("tx_mc_64")?.x[..];
    ensure!(
        (xmc[0xFB32] & 0x0F) == 0x0F,
        "multi-ch TX 0xFB32=0x{:02X} want 0x0F",
        xmc[0xFB32]
    );
    let mc_aud = &res_mc.model.tx_last_if[&0x84].2[1..];
    ensure!(
        mc_aud[0] == 0x05 && mc_aud[3] == 0x0B,
        "multi-ch Audio IF PB1/PB4 mismatch: {:02X?}",
        &mc_aud[..4]
    );
    let mc_avi = &res_mc.model.tx_last_if[&0x82].2[1..];
    ensure!(
        mc_avi[3] == 64,
        "AVI VIC 64 passthrough mismatch: got {} want 64",
        mc_avi[3]
    );
    ensure!(
        (mc_avi[0] & 0x03) == 1 && ((mc_avi[1] >> 4) & 0x03) == 1,
        "rx_vid_chg_ofs missed scan_info/aspect_ratio change: PB1=0x{:02X} PB2=0x{:02X}",
        mc_avi[0],
        mc_avi[1]
    );
    let vsifs: Vec<_> = res_mc
        .model
        .tx_infoframes
        .iter()
        .filter(|(t, _, _, _)| *t == 0x81)
        .collect();
    ensure!(
        vsifs.iter().any(|(_, ver, ilen, pkt)| {
            *ver == 1
                && *ilen == 5
                && pkt[1..6] == [0x03, 0x0C, 0x00, 0x40, 0x00]
                && pkt
                    .iter()
                    .fold(0x81u8.wrapping_add(*ver).wrapping_add(*ilen), |a, &b| {
                        a.wrapping_add(b)
                    })
                    == 0
        }),
        "missing 5 B 3D VSIF (structure_3d=0): {vsifs:02X?}"
    );
    ensure!(
        vsifs.iter().any(|(_, ver, ilen, pkt)| {
            *ver == 1
                && *ilen == 6
                && pkt[1..7] == [0x03, 0x0C, 0x00, 0x40, 0x80, 0x00]
                && pkt
                    .iter()
                    .fold(0x81u8.wrapping_add(*ver).wrapping_add(*ilen), |a, &b| {
                        a.wrapping_add(b)
                    })
                    == 0
        }),
        "missing 6 B 3D VSIF (structure_3d=8): {vsifs:02X?}"
    );

    let edid_capture: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let cap_and_check = |tag: &'static str, pred: Arc<dyn Fn(&C51) -> bool + Send + Sync>| {
        let cap = Arc::clone(&edid_capture);
        WaitCond::new(move |c: &C51, m: &ChipModel| {
            if pred(c) {
                if let Ok(mut guard) = cap.lock() {
                    guard.insert(tag.to_string(), m.edid_ram.to_vec());
                }
                true
            } else {
                false
            }
        })
    };

    let pred_sink_tx: Arc<dyn Fn(&C51) -> bool + Send + Sync> =
        Arc::new(move |c: &C51| is_sink_active(c) && c.x[tx_act_addr] == 1);
    let pred_fb: Arc<dyn Fn(&C51) -> bool + Send + Sync> = Arc::new(is_fallback_done);

    let script_hp = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::snapshot("pre_hp"),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("src_lock", is_locked_wc, 2_000_000),
        HostStep::snapshot("src_locked_no_sink"),
        HostStep::sink_hpd(true, Some(dirty_256)),
        HostStep::hdmi_wait_cond(
            "hp_hdmi20",
            cap_and_check("dirty_hdmi20", Arc::clone(&pred_sink_tx)),
            2_000_000,
        ),
        HostStep::snapshot("hp_hdmi20"),
        HostStep::sink_hpd(false, None),
        HostStep::wait(80_000),
        HostStep::snapshot("unplug_debounce_mid"),
        HostStep::hdmi_wait_cond(
            "unplug_1",
            cap_and_check("fallback_1", Arc::clone(&pred_fb)),
            2_000_000,
        ),
        HostStep::snapshot("unplug_1"),
        HostStep::sink_hpd(true, Some(eddc_384)),
        HostStep::hdmi_wait_cond(
            "hp_eddc",
            cap_and_check("eddc_384", Arc::clone(&pred_sink_tx)),
            2_000_000,
        ),
        HostStep::sink_hpd(false, None),
        HostStep::hdmi_wait_cond(
            "unplug_2",
            WaitCond::new(move |c: &C51, _m: &ChipModel| is_fallback_done(c)),
            2_000_000,
        ),
        HostStep::sink_hpd(true, Some(dvi_128)),
        HostStep::hdmi_wait_cond(
            "hp_dvi",
            cap_and_check("dvi_128", Arc::clone(&pred_sink_tx)),
            2_000_000,
        ),
        HostStep::snapshot("hp_dvi"),
        HostStep::sink_hpd(false, None),
        HostStep::hdmi_wait_cond("unplug_3", cap_and_check("fallback_2", pred_fb), 2_000_000),
        HostStep::snapshot("unplug_3"),
        HostStep::sink_hpd(true, Some(dirty_svd_256)),
        HostStep::hdmi_wait_cond(
            "hp_svd",
            cap_and_check("dirty_svd", pred_sink_tx),
            2_000_000,
        ),
        HostStep::sink_hpd(false, None),
        HostStep::hdmi_wait_cond(
            "unplug_svd",
            WaitCond::new(move |c: &C51, _m: &ChipModel| is_fallback_done(c)),
            2_000_000,
        ),
        HostStep::sink_hpd(true, Some(corrupt_256)),
        HostStep::wait(300_000),
        HostStep::snapshot("corrupt_sink"),
    ];

    let mut opts_hp = ProfileOptions::v2(4);
    opts_hp.max_insns = Some(35_000_000);
    let res_hp = run_profile(code, flash_bytes, script_hp, opts_hp)?;
    let m_hp = &res_hp.model;
    let caps = edid_capture
        .lock()
        .map_err(|_| EmuError::Assertion("edid_capture mutex poisoned".into()))?;

    let ed_hdmi20 = run_edid_decode_check(&caps["dirty_hdmi20"], "dirty_hdmi20", false)?;
    let _ed_eddc = run_edid_decode_check(&caps["eddc_384"], "eddc_384", false)?;
    let ed_dvi = run_edid_decode_check(&caps["dvi_128"], "dvi_128", false)?;
    let _ed_fb = run_edid_decode_check(&caps["fallback_2"], "fallback", false)?;
    let _ed_svd = run_edid_decode_check(&caps["dirty_svd"], "dirty_svd", false)?;
    let svd_cta = &caps["dirty_svd"][128..256];
    let dtd_start = usize::from(svd_cta[2]).min(127);
    let mut pos = 4usize;
    let mut vdb_svds: Vec<u8> = Vec::new();
    while pos < dtd_start {
        let hdr = svd_cta[pos];
        let tag = (hdr >> 5) & 0x07;
        let blen = usize::from(hdr & 0x1F);
        if tag == 2 {
            vdb_svds.extend_from_slice(&svd_cta[pos + 1..pos + 1 + blen]);
        }
        pos += 1 + blen;
    }
    ensure!(
        vdb_svds == [192, 95, 16, 4],
        "edid_filter failed to drop svd=0x80 and >340 MHz non-4K50/60 VICs: got {vdb_svds:?}"
    );

    ensure!(
        !ed_hdmi20.contains("HDMI Forum") && !ed_hdmi20.contains("YCbCr 4:2:0 Capability Map"),
        "dirty_hdmi20 kept HF-VSDB or Y420CMDB"
    );
    ensure!(
        ed_hdmi20.contains("YCbCr 4:2:0 Video Data Block"),
        "dirty_hdmi20 missing Y420VDB"
    );
    ensure!(
        ed_hdmi20.contains("Maximum TMDS clock: 340 MHz"),
        "dirty_hdmi20 max TMDS != 340 MHz"
    );
    ensure!(
        !ed_hdmi20.contains("AC-3")
            && !ed_hdmi20.contains("Max channels: 8")
            && ed_hdmi20.contains("Max channels: 2"),
        "dirty_hdmi20 audio filter mismatch"
    );
    ensure!(
        ed_hdmi20.contains("Selectable (via AVI Q)"),
        "dirty_hdmi20 VCDB QS bit not set"
    );
    ensure!(
        caps["dirty_hdmi20"] == caps["eddc_384"],
        "E-DDC Block 2 output must match 256 B filter"
    );
    ensure!(
        m_hp.ddc_seg_bursts >= 16,
        "E-DDC SEG_READ8 did not run (seg_bursts={})",
        m_hp.ddc_seg_bursts
    );

    ensure!(
        caps["dvi_128"][126] == 1,
        "DVI sink CTA extension not synthesized"
    );
    ensure!(
        ed_dvi.contains("Basic audio")
            && ed_dvi.contains("Max channels: 2")
            && ed_dvi.contains("Selectable (via AVI Q)"),
        "DVI synthesized CTA missing audio/VCDB"
    );
    let xdvi = &res_hp.snapshot("hp_dvi")?.x[..];
    ensure!(
        (xdvi[0xFB03] & 0x01) == 0x01,
        "TX must enter DVI mode on DVI sink"
    );
    ensure!(
        (xdvi[0xFB08] & 0xC0) == 0x00,
        "TX must output RGB on DVI sink"
    );
    ensure!(
        (xdvi[0xFB0E] & 0x60) == 0x00,
        "TX must not send HDMI InfoFrames on DVI sink"
    );

    ensure!(
        res_hp.snapshot("unplug_debounce_mid")?.x[fsm_addr] == 3,
        "unplug fired before 200 ms debounce!"
    );
    let xu3 = &res_hp.snapshot("unplug_3")?.x[..];
    ensure!(
        xu3[tx_act_addr] == 0 && (xu3[0xFB07] & 0x06) == 0x06,
        "TX did not mute/stop on unplug_3"
    );
    let edid_ref = load_edid_ref(fw_dir)?;
    ensure!(
        caps["fallback_1"] == edid_ref && caps["fallback_2"] == edid_ref,
        "fallback EDID mismatch after unplug"
    );
    ensure!(
        m_hp.edid_ram[..] == edid_ref[..],
        "corrupt sink overwrote fallback EDID!"
    );
    ensure!(
        res_hp.snapshot("corrupt_sink")?.x[fsm_addr] == 0,
        "corrupt sink wedged EDID FSM!"
    );
    ensure!(m_hp.hpd_scdc_resets >= 5, "hpd_scdc_resets < 5");

    let pre_hp_ic = res_hp.snapshot("pre_hp")?.ic;
    let no_sink_ic = res_hp.snapshot("src_locked_no_sink")?.ic;
    let no_sink_fw: Vec<_> = m_hp
        .fracpll_writes
        .iter()
        .filter(|&&(ic, _, _)| ic > pre_hp_ic && ic <= no_sink_ic)
        .collect();
    ensure!(
        no_sink_fw.is_empty(),
        "spurious fracpll writes with TX HPD=0: {no_sink_fw:?}"
    );
    let hp_pulses = verify_fracpll_pulses(
        m_hp,
        no_sink_ic,
        res_hp.snapshot("unplug_3")?.ic,
        3,
        "tx_hotplug",
    )?;
    for htag in ["hp_hdmi20", "hp_dvi"] {
        let xh = &res_hp.snapshot(htag)?.x[..];
        ensure!(
            (xh[0xD140] & 0x07) == 0x07 && xh[0xF00E] == 0x04,
            "{htag}: fracpll not restored at idle: D140=0x{:02X} F00E=0x{:02X}",
            xh[0xD140],
            xh[0xF00E]
        );
    }

    println!(
        "PASS M3 Checks 9-12 (HDMI TX 4-band PLL/IFs + fracpll_pulse_on + Live DDC Hotplug + edid-decode): 4 bands + AVI/AUD/VSIF, fracpll_pulses={tx_pulses}+{hp_pulses}, dirty4K60+EDDC384+DVI128+fallback ALL edid-decode PASS, debounce+corrupt resilient OK"
    );
    Ok(())
}

fn check13_recovery_isolation(code: &[u8], flash_bytes: &[u8]) -> Result<(), EmuError> {
    let script = vec![
        HostStep::control_in("dev_boot", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_boot",
            [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_boot",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        hid_set_step("fc_enter", 0x0300, 4, &[0xFC, 0x01, 0, 0, 0, 0, 0, 0]),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("cfg", gd(2, 0, 64, 0)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("hid_rdesc", [0x81, 0x06, 0x00, 0x22, 0x00, 0x00, 54, 0x00]),
        HostStep::snapshot("rec_enter"),
        hid_set_step("s_b5", 0x0301, 0, &[1, 0xB5, 0x1F, 0xC0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5", hid_get(0x0301, 0, 9)),
        HostStep::wait(80_000),
    ];

    let res = run_flash_profile(
        code,
        flash_bytes,
        script,
        false,
        0x7F02,
        4,
        0xFD,
        60_000_000,
    )?;
    let ic_rec = res.snapshot("rec_enter")?.ic;

    let dev_boot = expect_data(&res, "dev_boot")?;
    let boot_vid = u16_le(dev_boot, 8);
    let boot_pid = u16_le(dev_boot, 10);
    ensure!(
        boot_vid == 0x345F && (boot_pid == 0x2130 || boot_pid == 0x2131),
        "unexpected cold boot VID:PID={boot_vid:04X}:{boot_pid:04X}"
    );
    ensure!(
        expect_data(&res, "cfg")? == CFG_DESC_RECOVERY_SS
            && expect_data(&res, "hid_rdesc")? == HID_REPORT_VS,
        "recovery cfg/hid_rdesc mismatch"
    );
    let ep5_bad: Vec<_> = res
        .model
        .ep5_cmds
        .iter()
        .filter(|c| c.ic > ic_rec && c.op != 2)
        .collect();
    ensure!(ep5_bad.is_empty(), "HID-only mode configured/started EP 5");

    let forbidden: Vec<_> = res
        .model
        .xdata_writes
        .iter()
        .filter(|&&(ic, ad, _)| {
            ic > ic_rec
                && ((0xE000..=0xEFFF).contains(&ad)
                    || (0xF900..=0xF9FF).contains(&ad)
                    || (0xF800..=0xF827).contains(&ad)
                    || (0xF0A0..=0xF0BF).contains(&ad)
                    || (0xF100..=0xF10F).contains(&ad)
                    || (0xFC00..=0xFC3F).contains(&ad)
                    || (0xD090..=0xD0AF).contains(&ad)
                    || (0xFB00..=0xFB7F).contains(&ad)
                    || (0xFD00..=0xFDFF).contains(&ad)
                    || (0xF500..=0xF6FF).contains(&ad))
        })
        .take(10)
        .collect();
    ensure!(
        forbidden.is_empty(),
        "HID-only mode touched forbidden M3 regs: {forbidden:?}"
    );

    println!(
        "PASS M3 Check 13 (P2.1==0 normal + 0xFC->345f:0001 M3 isolation): 0 MJPEG/UAC/AUPLL/ASP/HDMI/TX writes, max_SP=0x{:02X}",
        res.max_sp
    );
    Ok(())
}

fn check14_spdif_i2s_hook(
    flash_bytes: &[u8],
    spdif_raw: Option<&Path>,
    spdif_map: Option<&Path>,
) -> Result<(), EmuError> {
    let (Some(raw_p), Some(map_p)) = (spdif_raw, spdif_map) else {
        return Ok(());
    };
    if !raw_p.is_file() || !map_p.is_file() {
        return Ok(());
    }
    let code = fs::read(raw_p).map_err(|source| EmuError::IoPath {
        path: raw_p.to_path_buf(),
        source,
    })?;
    let map_text = fs::read_to_string(map_p).map_err(|source| EmuError::IoPath {
        path: map_p.to_path_buf(),
        source,
    })?;
    let syms = parse_map_symbols(&map_text);
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present in spdif map".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state in spdif map".into()))?
        as usize;

    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });

    const CTS_AND_N: u32 = 0x00C0_0000;
    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, 0),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("spdif_48k", is_locked, 2_500_000),
        HostStep::snapshot("s48k"),
        HostStep::hdmi_acr(0x80, 0x01, 165_000, 6272, CTS_AND_N),
        HostStep::wait(40_000),
        HostStep::snapshot("s44k1"),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 4096, CTS_AND_N),
        HostStep::wait(40_000),
        HostStep::snapshot("s32k"),
    ];
    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(12_000_000);
    let res = run_profile(&code, flash_bytes, script, opts)?;

    ensure!(
        res.model.asp_d097_writes.is_empty(),
        "0xD097..0xD09A overwritten: {:?}",
        res.model.asp_d097_writes
    );
    for (tag, exp_cnt, exp_ratio) in [
        ("s48k", 0x3C00u16, 0x20u8),
        ("s44k1", 0x3720, 0x20),
        ("s32k", 0x5000, 0x21),
    ] {
        let xs = &res.snapshot(tag)?.x[..];
        ensure!(
            (get_le32(xs, 0xE260) & 0x0000_07FE) == 0,
            "{tag}: AUD_SAO_CTRL muted"
        );
        ensure!(
            r16(xs, 0xD091) == exp_cnt && xs[0xD093] == exp_ratio,
            "{tag}: D091=0x{:04X} D093=0x{:02X}",
            r16(xs, 0xD091),
            xs[0xD093]
        );
        ensure!(
            xs[0xD096] == 0x11 && (xs[0xD090] & 0x03) == 0x02,
            "{tag}: D096/D090 mismatch"
        );
        ensure!(
            (xs[0xF01F] & 0x70) == 0x10,
            "{tag}: PIN_MUX=0x{:02X} (want bit4=1, bits6:5=0)",
            xs[0xF01F]
        );
    }

    println!(
        "PASS M3 Check 14 (MS_ENABLE_SPDIF_I2S_OUT=1 hook): 0xE260 unmuted, 48k/44.1k(0x3720)/32k OK, 0xD097..0xD09A untouched, PIN_MUX[4]=1 OK"
    );
    Ok(())
}

fn parse_rst_labels(text: &str) -> BTreeMap<String, u32> {
    let mut syms = BTreeMap::new();
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 3 {
            continue;
        }
        let hex = parts[0];
        let lineno = parts[1];
        let label = parts[2];
        if hex.len() == 6
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
            && lineno.bytes().all(|b| b.is_ascii_digit())
            && label.ends_with(':')
        {
            let name = label.trim_end_matches(':');
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                if let Ok(addr) = u32::from_str_radix(hex, 16) {
                    syms.insert(name.to_string(), addr);
                }
            }
        }
    }
    syms
}

fn check15_edid_filter_fuzz_regressions(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    map_path: &Path,
    fw_dir: Option<&Path>,
) -> Result<(), EmuError> {
    let fsm_addr = *syms
        .get("_edid_fsm_state")
        .ok_or_else(|| EmuError::Assertion("missing _edid_fsm_state".into()))?
        as usize;
    let sink_caps_addr = *syms
        .get("_sink_caps")
        .ok_or_else(|| EmuError::Assertion("missing _sink_caps".into()))?
        as usize;
    let rst_path = super::variant_sibling(map_path, "edid_filter.rst");
    let rst_text = fs::read_to_string(&rst_path).map_err(|source| EmuError::IoPath {
        path: rst_path,
        source,
    })?;
    let rst_syms = parse_rst_labels(&rst_text);

    let cta_tmp_addr = *rst_syms
        .get("_edid_cta_tmp")
        .ok_or_else(|| EmuError::Assertion("missing _edid_cta_tmp in edid_filter.rst".into()))?
        as u16;
    let adb_lo = *rst_syms
        .get("_ef_handle_adb")
        .ok_or_else(|| EmuError::Assertion("missing _ef_handle_adb in edid_filter.rst".into()))?
        as u16;
    let adb_hi = *rst_syms
        .get("_ef_handle_vdb")
        .ok_or_else(|| EmuError::Assertion("missing _ef_handle_vdb in edid_filter.rst".into()))?
        as u16;
    let oob_lo = cta_tmp_addr + 128;
    let oob_hi = (fsm_addr as u16) + 8;
    let edid_ref = load_edid_ref(fw_dir)?;

    let mk_256 = |cta: [u8; 128]| -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&build_base_edid_block0(BaseEdidParams::default()));
        out.extend_from_slice(&edid_fix_checksum(cta));
        out
    };

    let mut c_oob = [0u8; 128];
    c_oob[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xC0]);
    let mut pos = 4usize;
    c_oob[pos..pos + 32].fill(0x80);
    pos += 32;
    let adb_big: [u8; 16] = [
        0x2F, 0x09, 0x07, 0x07, 0x09, 0x0F, 0x07, 0x09, 0x1F, 0x07, 0x09, 0x3F, 0x07, 0x09, 0x7F,
        0x07,
    ];
    c_oob[pos..pos + adb_big.len()].copy_from_slice(&adb_big);
    pos += adb_big.len();
    c_oob[2] = pos as u8;
    let pay_exploit_oob = mk_256(c_oob);

    let mut c_dtd0 = [0u8; 128];
    c_dtd0[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xC0]);
    c_dtd0[4..127].fill(0x5A);
    let pay_dtd0_nz = mk_256(c_dtd0);

    let mut malformed_cases: Vec<(String, Vec<u8>)> = Vec::new();
    for ds in [3u8, 128, 255] {
        let mut cm = [0u8; 128];
        cm[0..4].copy_from_slice(&[0x02, 0x03, ds, 0xC0]);
        cm[4..22].fill(0x4A);
        malformed_cases.push((format!("dtd_start_{ds}"), mk_256(cm)));
    }

    let mut c_over = [0u8; 128];
    c_over[0..4].copy_from_slice(&[0x02, 0x03, 124, 0xC0]);
    c_over[4..6].copy_from_slice(&[0x41, 16]);
    c_over[120] = 0x5F;
    malformed_cases.push(("tag_len31_at120".to_string(), mk_256(c_over)));

    let mut c_ztag = [0u8; 128];
    c_ztag[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xC0]);
    let zbody = [0x00u8, 0xE0, 0x62, 0x01, 0x02, 0x42, 16, 4];
    c_ztag[4..4 + zbody.len()].copy_from_slice(&zbody);
    c_ztag[2] = (4 + zbody.len()) as u8;
    let pay_zero_tags = mk_256(c_ztag);

    let mut c_mvdb = [0u8; 128];
    c_mvdb[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xC0]);
    let mvbody = [0x43u8, 16, 4, 97, 0x43, 16, 4, 97];
    c_mvdb[4..4 + mvbody.len()].copy_from_slice(&mvbody);
    c_mvdb[2] = (4 + mvbody.len()) as u8;
    let pay_multi_vdb = mk_256(c_mvdb);

    let b0_650 = build_base_edid_block0(BaseEdidParams {
        ext_count: 1,
        dtd_clk_10khz: 65000,
        h_act: 3840,
        h_blk: 560,
        v_act: 2160,
        v_blk: 90,
        h_fp: 176,
        h_sync: 88,
        v_fp: 8,
        v_sync: 10,
        max_pclk_10mhz: 65,
    });
    let mut c_650 = [0u8; 128];
    c_650[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xF1]);
    let body650: [u8; 35] = [
        0x42, 97, 16, 0x2F, 0x0F, 0x7F, 0x07, 0x15, 0x07, 0x50, 0x3D, 0x07, 0xC0, 0x57, 0x06, 0x01,
        0x67, 0x06, 0x01, 0x67, 0x03, 0x0C, 0x00, 0x10, 0x00, 0x00, 0x44, 0x67, 0xD8, 0x5D, 0xC4,
        0x01, 0x78, 0x80, 0x00,
    ];
    c_650[4..4 + body650.len()].copy_from_slice(&body650);
    c_650[2] = (4 + body650.len()) as u8;
    c_650[4 + body650.len()..4 + body650.len() + 18].copy_from_slice(&b0_650[54..72]);
    let c_650 = edid_fix_checksum(c_650);
    let mut pay_dirty_650 = Vec::with_capacity(256);
    pay_dirty_650.extend_from_slice(&b0_650);
    pay_dirty_650.extend_from_slice(&c_650);

    let b0_uw = build_base_edid_block0(BaseEdidParams {
        ext_count: 1,
        dtd_clk_10khz: 31975,
        h_act: 3440,
        h_blk: 160,
        v_act: 1440,
        v_blk: 41,
        h_fp: 48,
        h_sync: 32,
        v_fp: 3,
        v_sync: 10,
        max_pclk_10mhz: 34,
    });
    let mut c_uw = [0u8; 128];
    c_uw[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xF1]);
    let body_uw: [u8; 18] = [
        0x41, 16, 0x23, 0x09, 0x07, 0x07, 0x83, 0x01, 0x00, 0x00, 0x67, 0x03, 0x0C, 0x00, 0x10,
        0x00, 0x00, 0x44,
    ];
    c_uw[4..4 + body_uw.len()].copy_from_slice(&body_uw);
    c_uw[2] = (4 + body_uw.len()) as u8;
    c_uw[4 + body_uw.len()..4 + body_uw.len() + 18].copy_from_slice(&b0_uw[54..72]);
    let c_uw = edid_fix_checksum(c_uw);
    let mut pay_uw_3440 = Vec::with_capacity(256);
    pay_uw_3440.extend_from_slice(&b0_uw);
    pay_uw_3440.extend_from_slice(&c_uw);

    let b0_nhb = build_base_edid_block0(BaseEdidParams {
        ext_count: 1,
        dtd_clk_10khz: 14850,
        h_act: 1920,
        h_blk: 280,
        v_act: 1080,
        v_blk: 45,
        h_fp: 88,
        h_sync: 44,
        v_fp: 4,
        v_sync: 5,
        max_pclk_10mhz: 30,
    });
    let b0_rb2 = build_base_edid_block0(BaseEdidParams {
        ext_count: 1,
        dtd_clk_10khz: 13850,
        h_act: 1920,
        h_blk: 80,
        v_act: 1080,
        v_blk: 31,
        h_fp: 8,
        h_sync: 32,
        v_fp: 3,
        v_sync: 5,
        max_pclk_10mhz: 30,
    });
    let mut c_nhb = [0u8; 128];
    c_nhb[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xF1]);
    c_nhb[4..4 + body_uw.len()].copy_from_slice(&body_uw);
    c_nhb[2] = (4 + body_uw.len()) as u8;
    c_nhb[4 + body_uw.len()..4 + body_uw.len() + 18].copy_from_slice(&b0_rb2[54..72]);
    let c_nhb = edid_fix_checksum(c_nhb);
    let mut pay_narrow_hb = Vec::with_capacity(256);
    pay_narrow_hb.extend_from_slice(&b0_nhb);
    pay_narrow_hb.extend_from_slice(&c_nhb);

    // M3: HF-VSDB only (no HDMI 1.4b VSDB) -> ef_has_hdmi stays 0, sink_caps.is_hdmi == 0
    let mut c_hf_only = [0u8; 128];
    c_hf_only[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xF1]);
    let hf_only_body: [u8; 10] = [0x41, 16, 0x67, 0xD8, 0x5D, 0xC4, 0x01, 0x78, 0x80, 0x00];
    c_hf_only[4..4 + hf_only_body.len()].copy_from_slice(&hf_only_body);
    c_hf_only[2] = (4 + hf_only_body.len()) as u8;
    let pay_hf_vsdb_only = mk_256(c_hf_only);

    // M3: DVI monitor (128B, ext_count=0, no CTA) -> sink_caps.is_hdmi == 0, valid synthesized 256B CTA
    let pay_dvi_no_cta = build_base_edid_block0(BaseEdidParams {
        ext_count: 0,
        ..BaseEdidParams::default()
    })
    .to_vec();

    for (label, payload) in [
        ("fuzz_exploit_oob", pay_exploit_oob),
        ("fuzz_dtd0_nz", pay_dtd0_nz),
        ("fuzz_zero_tags", pay_zero_tags),
        ("fuzz_multi_vdb", pay_multi_vdb),
        ("fuzz_dirty_650", pay_dirty_650),
        ("fuzz_uw_3440", pay_uw_3440),
        ("fuzz_narrow_hb", pay_narrow_hb),
        ("fuzz_hf_vsdb_only", pay_hf_vsdb_only),
        ("fuzz_dvi_no_cta", pay_dvi_no_cta),
    ] {
        let script = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::sink_hpd(true, Some(payload)),
            HostStep::hdmi_wait_cond(
                label,
                WaitCond::new(move |c: &C51, _m: &ChipModel| c.x[fsm_addr] == 3),
                2_000_000,
            ),
            HostStep::snapshot(label),
        ];
        let mut opts = ProfileOptions::v2(4);
        opts.cfg.oob_watch = Some((adb_lo, adb_hi, oob_lo, oob_hi));
        opts.max_insns = Some(6_000_000);
        let res = run_profile(code, flash_bytes, script, opts)?;
        let m = &res.model;
        ensure!(
            res.snapshot(label)?.x[fsm_addr] == 3,
            "{label}: did not reach SINK_ACTIVE"
        );
        let out_edid = &m.edid_ram;
        ensure!(
            out_edid[8..10] == [0x52, 0x74],
            "{label}: EDID_RAM not updated from sink"
        );
        ensure!(
            out_edid[130] <= 127,
            "{label}: invalid CTA dtd_start={}",
            out_edid[130]
        );
        ensure!(
            m.oob_hits.is_empty(),
            "{label}: OOB XRAM writes from ef_handle_adb: {:?}",
            &m.oob_hits[..m.oob_hits.len().min(8)]
        );
        let ed_out = run_edid_decode_check(out_edid, label, false)?;
        if label == "fuzz_dirty_650" {
            ensure!(
                r16(out_edid, 54) == 32500,
                "650 MHz DTD not halved to 325.00 MHz: {}",
                r16(out_edid, 54)
            );
            ensure!(
                !ed_out.contains("AC-3")
                    && !ed_out.contains("DTS")
                    && !ed_out.contains("HDMI Forum"),
                "fuzz_dirty_650 failed to strip codecs/HF-VSDB"
            );
        }
        if label == "fuzz_uw_3440" {
            let cta_dtd_ofs = 128 + usize::from(out_edid[130]);
            ensure!(
                r16(out_edid, 54) == 31975 && r16(out_edid, cta_dtd_ofs) == 31975,
                "3440x1440@60 (319.75 MHz) DTD unexpectedly modified: blk0={} cta={}",
                r16(out_edid, 54),
                r16(out_edid, cta_dtd_ofs)
            );
            ensure!(
                ed_out.contains("Maximum TMDS clock: 340 MHz"),
                "fuzz_uw_3440 max TMDS != 340 MHz"
            );
        }
        if label == "fuzz_multi_vdb" {
            ensure!(
                !ed_out.contains("Duplicate VIC"),
                "fuzz_multi_vdb retained duplicate VICs"
            );
        }
        if label == "fuzz_narrow_hb" {
            let cta_dtd_ofs = 128 + usize::from(out_edid[130]);
            let hb = u16::from(out_edid[cta_dtd_ofs + 3])
                | (u16::from(out_edid[cta_dtd_ofs + 4] & 0x0F) << 8);
            ensure!(hb == 110, "fuzz_narrow_hb CTA DTD hblank={hb}, want 110");
        }
        if label == "fuzz_hf_vsdb_only" || label == "fuzz_dvi_no_cta" {
            let xs = &res.snapshot(label)?.x[..];
            ensure!(
                xs[sink_caps_addr] == 0,
                "{label}: sink_caps.is_hdmi={}, want 0",
                xs[sink_caps_addr]
            );
            ensure!(
                !ed_out.contains("HDMI Forum"),
                "{label}: HF-VSDB leaked into output"
            );
            ensure!(
                ed_out.contains("CEA-861") || ed_out.contains("CTA-861"),
                "{label}: missing synthesized CTA extension"
            );
        }
    }

    for (label, payload) in malformed_cases {
        let script = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::sink_hpd(true, Some(payload)),
            HostStep::wait(250_000),
            HostStep::snapshot(label.clone()),
        ];
        let mut opts = ProfileOptions::v2(4);
        opts.cfg.oob_watch = Some((adb_lo, adb_hi, oob_lo, oob_hi));
        opts.max_insns = Some(5_000_000);
        let res = run_profile(code, flash_bytes, script, opts)?;
        let m = &res.model;
        ensure!(
            m.oob_hits.is_empty(),
            "{label}: OOB XRAM writes: {:?}",
            &m.oob_hits[..m.oob_hits.len().min(8)]
        );
        ensure!(
            res.snapshot(&label)?.x[fsm_addr] == 0,
            "{label}: malformed EDID was accepted!"
        );
        ensure!(
            m.edid_ram[..] == edid_ref[..],
            "{label}: malformed EDID corrupted fallback EDID_RAM!"
        );
    }

    println!(
        "PASS M3 Check 15 (EDID filter adversarial fuzz regressions): exploit_adb_oob(0 OOB)+dtd_start(0/3/128/255)+tag0/len0+tag_over+multi_VDB+650MHz ALL edid-decode PASS"
    );
    Ok(())
}

fn check16_bringup_regressions(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
) -> Result<(), EmuError> {
    let ep83_clr_halt: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];
    let set_if1_alt0: [u8; 8] = [0x01, 0x0B, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00];

    let script_ss = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, 1024, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("vs_commit_min", uvc_get(0x82, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_commit_max", uvc_get(0x83, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_commit_def", uvc_get(0x87, 2, 0, 1, 26, 0)),
        HostStep::snapshot("idle_pre_live"),
        HostStep::control_in("clr_halt_pre_live", ep83_clr_halt),
        HostStep::snapshot("post_pre_live_halt"),
        uvc_set_step("c_mjpg", 2, 0, 1, &make_vs_probe_q(2, 1, 166_666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("mjpg_live"),
        HostStep::control_in("noop_if1", set_if1_alt0),
        HostStep::snapshot("post_noop_if1"),
        HostStep::poke_xram(0xF007, 0x13),
        HostStep::control_in("stop_halt", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("stopped_h2"),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("mjpg_restarted"),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(14_000_000);
    let res = run_profile(code, flash_bytes, script_ss, opts)?;
    let m = &res.model;

    let tlvs = parse_tlv(expect_data(&res, "cfg")?)?;
    let ep83_i = tlvs
        .iter()
        .position(|(_, d)| d[1] == 0x05 && d[2] == 0x83)
        .ok_or_else(|| EmuError::Assertion("missing EP 0x83 in cfg".into()))?;
    ensure!(
        tlvs[ep83_i + 1].1[1] == 0x30 && tlvs[ep83_i + 1].1[2] == 0x0F,
        "C1 bMaxBurst mismatch"
    );

    for k in ["vs_commit_min", "vs_commit_max", "vs_commit_def"] {
        ensure!(expect_data(&res, k)?.len() == 26, "{k} not 26 bytes");
    }

    let xi = &res.snapshot("idle_pre_live")?.x[..];
    ensure!((xi[0xF050] & 0x01) == 0x00, "H4: 0xF050 held at boot/idle");
    ensure!(
        (xi[0xF015] & 0x10) == 0x00,
        "H3: 0xF015 audio unit still off"
    );
    ensure!((xi[0xF005] & 0x08) == 0x08, "H3: 0xF005 audio gate clear");
    ensure!((xi[0xF00D] & 0x08) == 0x08, "H3: 0xF00D audio reset clear");
    ensure!(
        xi[0xF6BE] == 0x11 && xi[0xF6BF] == 0x11,
        "M1: no-signal VEHC 0xF6BE/BF=0x{:02X}/0x{:02X}",
        xi[0xF6BE],
        xi[0xF6BF]
    );

    let idle_cnt = res.snapshot("idle_pre_live")?.ep7_cmd_count;
    let post_pre_cnt = res.snapshot("post_pre_live_halt")?.ep7_cmd_count;
    let mjpg_live_cnt = res.snapshot("mjpg_live")?.ep7_cmd_count;
    let noop_cnt = res.snapshot("post_noop_if1")?.ep7_cmd_count;
    let stopped_cnt = res.snapshot("stopped_h2")?.ep7_cmd_count;

    let pre_starts: Vec<_> = m.ep7_cmds[..idle_cnt]
        .iter()
        .filter(|c| c.op == 6)
        .collect();
    ensure!(
        pre_starts.len() == 1 && pre_starts[0].trb0 == [0u8; 16],
        "H1: missing zero-TRB0 STARTTRANSFER"
    );
    let halt_ops: Vec<u8> = m.ep7_cmds[idle_cnt..post_pre_cnt]
        .iter()
        .map(|c| c.op)
        .collect();
    ensure!(
        halt_ops == [8, 5, 6],
        "Wave 4B: pre-live CLEAR_HALT while active must ENDTRANSFER -> CLEARSTALL -> STARTTRANSFER, got ops={halt_ops:?}"
    );
    expect_ok(&res, "noop_if1")?;
    ensure!(
        noop_cnt == mjpg_live_cnt && res.snapshot("post_noop_if1")?.x[0xF120] == 0x89,
        "Fix (a): SET_INTERFACE(1,0) disrupted stream"
    );
    let live_halt_cmds = &m.ep7_cmds[noop_cnt..stopped_cnt];
    let live_halt_ops: Vec<u8> = live_halt_cmds.iter().map(|c| c.op).collect();
    ensure!(
        live_halt_ops.contains(&8) && live_halt_ops.contains(&5) && live_halt_ops.contains(&6),
        "Fix (a): live CLEAR_HALT ops={live_halt_ops:?}"
    );
    let end_cmd = live_halt_cmds
        .iter()
        .find(|c| c.op == 8)
        .ok_or_else(|| EmuError::Assertion("missing ENDTRANSFER".into()))?;
    let start_cmd = live_halt_cmds
        .iter()
        .find(|c| c.op == 6)
        .ok_or_else(|| EmuError::Assertion("missing STARTTRANSFER".into()))?;
    ensure!(
        end_cmd.iso_ctl == 0x89 && end_cmd.iso_pkt == 0x00,
        "Fix (a): ENDTRANSFER must precede streamer flush (got 0x{:02X}/0x{:02X})",
        end_cmd.iso_ctl,
        end_cmd.iso_pkt
    );
    let pkt80 = m
        .iso_pkt_writes
        .iter()
        .find(|&&(ic, v)| ic > end_cmd.ic && ic < start_cmd.ic && v == 0x80)
        .map(|&(ic, _)| ic);
    let ctl80 = m
        .iso_ctl_writes
        .iter()
        .find(|&&(ic, v)| ic > end_cmd.ic && ic < start_cmd.ic && v == 0x80)
        .map(|&(ic, _)| ic);
    ensure!(
        matches!((pkt80, ctl80), (Some(p), Some(c)) if p < c),
        "Fix (a): missing ENDTRANSFER -> ISO_PKT_SIZE16=0x80 -> ISO_CTL=0x80 order"
    );
    let mut exp_link = [0u8; 16];
    exp_link[0..4].copy_from_slice(&0xF920u32.to_le_bytes());
    exp_link[12..16].copy_from_slice(&0x0000_0081u32.to_le_bytes());
    ensure!(
        start_cmd.link == exp_link,
        "Fix (a): STARTTRANSFER missing LINK_TRB"
    );

    let live_ic_lo = res.snapshot("post_pre_live_halt")?.ic;
    let live_ic_hi = res.snapshot("mjpg_live")?.ic;
    let f600_live: Vec<_> = m
        .f600_writes
        .iter()
        .copied()
        .filter(|&(ic, _, _, _, _, _)| ic > live_ic_lo && ic <= live_ic_hi)
        .collect();
    let f620_live: Vec<_> = m
        .f620_writes
        .iter()
        .copied()
        .filter(|&(ic, _, _, _, _, _)| ic > live_ic_lo && ic <= live_ic_hi)
        .collect();
    ensure!(
        !f600_live.is_empty() && !f620_live.is_empty(),
        "C2: missing streaming strobes f600={} f620={}",
        f600_live.len(),
        f620_live.len()
    );
    for &(_ic, _v, f03, f04, f0b, f0c) in f600_live.iter().chain(f620_live.iter()) {
        ensure!(
            (f03 & 0xFC) == 0xFC
                && (f04 & 0x01) == 0x01
                && (f0b & 0xFC) == 0xFC
                && (f0c & 0x01) == 0x01,
            "C2: strobe with clocks off F003=0x{f03:02X} F004=0x{f04:02X} F00B=0x{f0b:02X} F00C=0x{f0c:02X}"
        );
    }

    let rst_ics: Vec<u64> = m
        .mjpeg_ctrl_writes
        .iter()
        .filter(|&&(_, v)| v == 0x02)
        .map(|&(ic, _)| ic)
        .collect();
    ensure!(
        rst_ics.len() >= 2
            && m.mjpeg_qtab_ics.len() >= 3
            && m.mjpeg_qtab_ics[1] > rst_ics[0]
            && *m.mjpeg_qtab_ics.last().unwrap() > *rst_ics.last().unwrap(),
        "C3: Q-table not reloaded after reset pulse"
    );

    let xh2 = &res.snapshot("stopped_h2")?.x[..];
    ensure!(
        (xh2[0xF007] & 0x13) == 0x10,
        "H2: 0xF007=0x{:02X} after stop (bit 4 lost)",
        xh2[0xF007]
    );
    ensure!(
        (xh2[0xF04C] & 0x03) == 0x00 && xh2[0xF820] == 0x00 && xh2[0xF803] == 0x00,
        "V2 MJPG stop leak"
    );

    let mut opts_wd = ProfileOptions::v2(4);
    opts_wd.cfg.force_otg_stall = true;
    opts_wd.cfg.irq_stress_period = 2_000;
    opts_wd.max_insns = Some(6_000_000);
    let res_wd = run_profile(
        code,
        flash_bytes,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::ep7_in(800_000),
            HostStep::wait(350_000),
            HostStep::snapshot("wd_done"),
        ],
        opts_wd,
    )?;
    ensure!(
        res_wd.model.f041_reads.len() >= 1428,
        "C2 watchdog did not poll 0xF041 ({} reads)",
        res_wd.model.f041_reads.len()
    );
    ensure!(
        res_wd.model.f620_writes.len() >= 4,
        "C2 watchdog did not restart/re-arm 0xF620 ({})",
        res_wd.model.f620_writes.len()
    );

    let mut opts_hs = ProfileOptions::v2(0);
    opts_hs.max_insns = Some(6_000_000);
    let res_hs = run_profile(
        code,
        flash_bytes,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::snapshot("pre_hs_ep7"),
            HostStep::ep7_in(500_000),
            HostStep::snapshot("post_hs_ep7"),
        ],
        opts_hs,
    )?;
    let hs_lo = res_hs.snapshot("pre_hs_ep7")?.ic;
    let hs_hi = res_hs.snapshot("post_hs_ep7")?.ic;
    let hs_upd = res_hs
        .model
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 7 && c.ic > hs_lo && c.ic <= hs_hi)
        .count();
    let hs_phy: Vec<_> = res_hs
        .model
        .gusb2phycfg_writes
        .iter()
        .filter(|&&(ic, _)| ic > hs_lo && ic <= hs_hi)
        .collect();
    ensure!(
        hs_upd >= 1,
        "H1: HS XferInProgress did not issue UPDATETRANSFER"
    );
    ensure!(
        hs_phy.is_empty(),
        "H1: HS UPDATETRANSFER touched GUSB2PHYCFG0: {hs_phy:?}"
    );

    println!(
        "PASS M3 Check 16 ({target} silicon bring-up regressions): C1(bMaxBurst=0x0F)+C2(clocks/strobe/wd={})+C3(qtab_post_rst)+H1(zeroTRB/preHalt/0_PHY)+H2(F007b4)+H3(aud)+H4(F050=0)+M1(VEHC=0x11)+M3(COMMIT)=OK",
        res_wd.model.f041_reads.len()
    );
    Ok(())
}

fn check17_native_1440p30(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;

    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let is_unplugged =
        WaitCond::new(move |c: &C51, _m: &ChipModel| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);

    let m_1440p = hdmi_mode("1440p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1440p60_rgb fixture".into()))?;
    let mut m_3440p = m_1440p.clone();
    for (reg, val) in &mut m_3440p.regs {
        if *reg == 0xE184 || *reg == 0xE198 {
            *val = (160u32 << 16) | 3440u32;
        }
    }

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("p_1440", 1, 0, 1, &make_vs_probe(1, 7, 166_666, 0)),
        HostStep::control_in("gp_1440", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("p_mj7", 1, 0, 1, &make_vs_probe(2, 7, 166_666, 0)),
        HostStep::control_in("gp_mj7", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("c_1440", 2, 0, 1, &make_vs_probe(1, 7, 333_333, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_raw_mode("1440p60_rgb", m_1440p),
        HostStep::hdmi_wait_cond("l_1440", is_locked.clone(), 2_500_000),
        HostStep::snapshot("s_1440_1to1"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_1440", is_unplugged, 1_500_000),
        HostStep::hdmi_raw_mode("3440x1440_60", m_3440p),
        HostStep::hdmi_wait_cond("l_3440", is_locked, 2_500_000),
        HostStep::snapshot("s_3440_to_1440"),
        uvc_set_step("c_1080", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("s_back_1080"),
        uvc_set_step("c_1440_again", 2, 0, 1, &make_vs_probe(1, 7, 333_333, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("s_1440_cached"),
        uvc_set_step("c_1440_mjpeg", 2, 0, 1, &make_vs_probe(2, 7, 333_333, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("s_1440_mjpeg"),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.cfg.eq_pass_taps_210m = Some((20..=30).collect::<BTreeSet<u8>>());
    opts.max_insns = Some(25_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let gp1440 = expect_data(&res, "gp_1440")?;
    ensure!(
        gp1440[2] == 1 && gp1440[3] == 7 && u32_le(gp1440, 4) == 333_333,
        "1440p probe mismatch: fmt={} frm={} iv={}",
        gp1440[2],
        gp1440[3],
        u32_le(gp1440, 4)
    );
    ensure!(
        u32_le(gp1440, 18) == 7_372_800,
        "1440p dwMaxVideoFrameSize={} want 7372800",
        u32_le(gp1440, 18)
    );
    let gpmj7 = expect_data(&res, "gp_mj7")?;
    ensure!(
        gpmj7[2] == 2
            && gpmj7[3] == 7
            && u32_le(gpmj7, 4) == 333_333
            && u32_le(gpmj7, 18) == 7_372_800,
        "1440p MJPEG probe mismatch: fmt={} frm={} iv={} sz={}",
        gpmj7[2],
        gpmj7[3],
        u32_le(gpmj7, 4),
        u32_le(gpmj7, 18)
    );

    let x14 = &res.snapshot("s_1440_1to1")?.x[..];
    ensure!(
        x14[0xD121] == 3 && x14[0xD122] == 1 && x14[0xD123] == 69 && (x14[0xD124] & 0x07) == 3,
        "PLL2 not 210 MHz: D121..D124={:02X} {:02X} {:02X} {:02X}",
        x14[0xD121],
        x14[0xD122],
        x14[0xD123],
        x14[0xD124]
    );
    ensure!(
        (x14[0xF5C1] & 0x1F) == 25,
        "210 MHz SDRAM tap={} want 25",
        x14[0xF5C1] & 0x1F
    );
    ensure!(
        r24(x14, 0xF591) == 0x00_0000
            && r24(x14, 0xF584) == 0x1F_FFFF
            && r24(x14, 0xF594) == 0x00_0000
            && r24(x14, 0xF587) == 0x1F_FFFF
            && (x14[0xF58E] & 0x22) == 0x22
            && (x14[0xF582] & 0x80) == 0x80,
        "1440p single-buffer FRC mismatch: w1={:06X}..{:06X} w2={:06X}..{:06X} F58E={:02X} F582={:02X}",
        r24(x14, 0xF591),
        r24(x14, 0xF584),
        r24(x14, 0xF594),
        r24(x14, 0xF587),
        x14[0xF58E],
        x14[0xF582]
    );
    ensure!(
        r16(x14, 0xF597) == 1280 && r16(x14, 0xF599) == 1280,
        "1440p pitch={}/{} want 1280/1280",
        r16(x14, 0xF597),
        r16(x14, 0xF599)
    );
    ensure!(
        r16(x14, 0xF622) == 2636
            && r16(x14, 0xF624) == 1518
            && r16(x14, 0xF62E) == 60
            && r16(x14, 0xF630) == 2620
            && r16(x14, 0xF63A) == 60
            && r16(x14, 0xF63C) == 2620
            && r16(x14, 0xF646) == 60
            && r16(x14, 0xF648) == 2620
            && x14[0xF006] == 3,
        "1440p OTG timing mismatch: htot={} vtot={} hs={}/{}/{} f006={}",
        r16(x14, 0xF622),
        r16(x14, 0xF624),
        r16(x14, 0xF62E),
        r16(x14, 0xF63A),
        r16(x14, 0xF646),
        x14[0xF006]
    );
    ensure!(
        r16(x14, 0xF604) == 2560
            && r16(x14, 0xF60C) == 1440
            && r16(x14, 0xF606) == 2560
            && r16(x14, 0xF60E) == 1440
            && r16(x14, 0xF65B) == 0x1000
            && r16(x14, 0xF65D) == 0x1000
            && r16(x14, 0xF660) == 2560
            && r16(x14, 0xF662) == 1440
            && (x14[0xF601] & 0x3F) == 0x04
            && x14[0xF609] == 0x03,
        "1440p 1:1 scaler mismatch: in={}x{} win={}x{} scale={:04X}/{:04X} hdec={:02X}",
        r16(x14, 0xF604),
        r16(x14, 0xF60C),
        r16(x14, 0xF606),
        r16(x14, 0xF60E),
        r16(x14, 0xF65B),
        r16(x14, 0xF65D),
        x14[0xF601]
    );

    let x34 = &res.snapshot("s_3440_to_1440")?.x[..];
    ensure!(
        r16(x34, 0xF604) == 3440
            && r16(x34, 0xF606) == 2048
            && r16(x34, 0xF660) == 2560
            && r16(x34, 0xF65B) == 0x0CCD,
        "3440->1440 shrink cap mismatch: in={} win={} disp={} hscale={:04X}",
        r16(x34, 0xF604),
        r16(x34, 0xF606),
        r16(x34, 0xF660),
        r16(x34, 0xF65B)
    );

    let x10 = &res.snapshot("s_back_1080")?.x[..];
    ensure!(
        x10[0xD121] == 3 && x10[0xD122] == 1 && x10[0xD123] == 0x4A && (x10[0xD124] & 0x07) == 4,
        "1080p restore PLL2 not 180 MHz: D121..D124={:02X} {:02X} {:02X} {:02X}",
        x10[0xD121],
        x10[0xD122],
        x10[0xD123],
        x10[0xD124]
    );
    ensure!(
        r24(x10, 0xF591) == 0x00_0000
            && r24(x10, 0xF584) == 0x0F_FFFF
            && r24(x10, 0xF594) == 0x10_0000
            && r24(x10, 0xF587) == 0x1F_FFFF,
        "1080p restore double-buffer FRC mismatch: w1={:06X}..{:06X} w2={:06X}..{:06X}",
        r24(x10, 0xF591),
        r24(x10, 0xF584),
        r24(x10, 0xF594),
        r24(x10, 0xF587)
    );
    ensure!(
        r16(x10, 0xF597) == 960 && r16(x10, 0xF599) == 960,
        "1080p restore pitch={}/{} want 960/960",
        r16(x10, 0xF597),
        r16(x10, 0xF599)
    );
    ensure!(
        x10[0xF006] == 2,
        "1080p restore 0xF006={} want 2",
        x10[0xF006]
    );
    ensure!(
        (x10[0xF5C1] & 0x1F) == 14,
        "1080p restore cached tap={} want 14",
        x10[0xF5C1] & 0x1F
    );

    let x14c = &res.snapshot("s_1440_cached")?.x[..];
    ensure!(
        (x14c[0xF5C1] & 0x1F) == 25 && x14c[0xD123] == 69 && (x14c[0xD124] & 0x07) == 3,
        "1440p cached restore mismatch: tap={} D123={} D124={:02X}",
        x14c[0xF5C1] & 0x1F,
        x14c[0xD123],
        x14c[0xD124]
    );
    // Total 32-tap sweeps across entire run must be strictly 2 (boot 180M + first 210M),
    // so eq_sweep_taps has 32 (boot) + 2 (recycle) + 32 (first 210M) = 66 entries (plus <=4 stop kicks).
    ensure!(
        res.model.eq_sweep_taps.len() < 80,
        "dual-rate tap cache missed: {} kicks (expected 2 sweeps only)",
        res.model.eq_sweep_taps.len()
    );

    let xm = &res.snapshot("s_1440_mjpeg")?.x[..];
    let mj_h = u16::from_be_bytes([xm[0xF804], xm[0xF805]]);
    let mj_mcu = u16::from_be_bytes([xm[0xF80A], xm[0xF80B]]);
    let mj_w = u16::from_be_bytes([xm[0xF80C], xm[0xF80D]]);
    ensure!(
        (xm[0xF04C] & 0x02) != 0
            && xm[0xF803] == 0x01
            && mj_w == 2560
            && mj_h == 1440
            && mj_mcu == 0x707F
            && r16(xm, 0xF821) == 2560
            && r16(xm, 0xF823) == 1440
            && xm[0xD123] == 69
            && r16(xm, 0xF597) == 1280,
        "1440p MJPEG regs mismatch: F04C={:02X} HEAD3={:02X} {}x{} mcu={:04X} enc={}x{} D123={}",
        xm[0xF04C],
        xm[0xF803],
        mj_w,
        mj_h,
        mj_mcu,
        r16(xm, 0xF821),
        r16(xm, 0xF823),
        xm[0xD123]
    );

    let res_hs = run_profile(
        code,
        flash_bytes,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            uvc_set_step("p_hs6", 1, 0, 1, &make_vs_probe(1, 6, 333_333, 0)),
            HostStep::control_in("gp_hs6", uvc_get(0x81, 1, 0, 1, 26, 0)),
            uvc_set_step("p_hs7", 1, 0, 1, &make_vs_probe(1, 7, 333_333, 0)),
            HostStep::control_in("gp_hs7", uvc_get(0x81, 1, 0, 1, 26, 0)),
            uvc_set_step("p_hsmj7", 1, 0, 1, &make_vs_probe(2, 7, 166_666, 0)),
            HostStep::control_in("gp_hsmj7", uvc_get(0x81, 1, 0, 1, 26, 0)),
        ],
        ProfileOptions::v2(0),
    )?;
    let gphs6 = expect_data(&res_hs, "gp_hs6")?;
    ensure!(
        gphs6[2] == 1 && gphs6[3] == 6 && u32_le(gphs6, 4) == 333_333,
        "HS YUY2 frame 6 (640x360) probe mismatch: fmt={} frm={} iv={}",
        gphs6[2],
        gphs6[3],
        u32_le(gphs6, 4)
    );
    let gphs7 = expect_data(&res_hs, "gp_hs7")?;
    ensure!(
        gphs7[2] == 1 && gphs7[3] == 1 && u32_le(gphs7, 4) == 2_000_000,
        "HS YUY2 frame 7 did not clamp to 1080p5: fmt={} frm={} iv={}",
        gphs7[2],
        gphs7[3],
        u32_le(gphs7, 4)
    );
    let gphsmj7 = expect_data(&res_hs, "gp_hsmj7")?;
    ensure!(
        gphsmj7[2] == 2 && gphsmj7[3] == 7 && u32_le(gphsmj7, 4) == 333_333,
        "HS MJPEG frame 7 probe mismatch: fmt={} frm={} iv={}",
        gphsmj7[2],
        gphsmj7[3],
        u32_le(gphsmj7, 4)
    );

    println!(
        "PASS M3 Check 17 ({target} native 2560x1440@30 YUY2+MJPEG): PLL2 210MHz+tap25, 1-buf 0x1FFFFF, pitch 1280, 2636x1518/hs=60/F006=3, MJPEG 0x707F, <=2048 shrink cap, 1080p60 restore OK"
    );
    Ok(())
}

fn check18_v2_1440p_genlock(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;

    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let avi_acked =
        WaitCond::new(|c: &C51, _m: &ChipModel| (get_le32(&c.x[..], 0xEF80) & (1 << 18)) == 0);
    let otg_rearmed = WaitCond::new(|c: &C51, _m: &ChipModel| (c.x[0xF620] & 0x01) != 0);
    let m_1440p = hdmi_mode("1440p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1440p60_rgb fixture".into()))?;

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("c_1440", 2, 0, 1, &make_vs_probe(1, 7, 333_333, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_raw_mode("1440p60_rgb", m_1440p),
        HostStep::hdmi_wait_cond("l_1440", is_locked, 2_500_000),
        HostStep::set_otg_stall(true),
        HostStep::set_soffn(100),
        HostStep::wait(10_000),
        HostStep::snapshot("gl_base"),
        // Frame 1: AVI input pulse at uf=100, output VSYNC at uf=160 (large initial phase offset).
        HostStep::pulse_avi(),
        HostStep::hdmi_wait_cond("avi1_ack", avi_acked.clone(), 100_000),
        HostStep::snapshot("gl_after_avi1"),
        HostStep::set_soffn(160),
        HostStep::wait(1_000),
        HostStep::pulse_int1(),
        HostStep::hdmi_wait_cond("otg1_arm", otg_rearmed.clone(), 100_000),
        HostStep::snapshot("gl_big_pull"),
    ];

    // Two settle frames + six tracked frames (spanning > 20 Timer 0 ticks, > stall lim=13).
    let frames: [(u16, u16, Option<&str>); 8] = [
        (366, 371, None),
        (633, 638, None),
        (900, 918, Some("gl_small_track")),
        (1166, 1184, None),
        (1433, 1451, None),
        (1700, 1718, None),
        (1966, 1984, None),
        (2233, 2251, Some("gl_end")),
    ];
    for (idx, (uf_in, uf_out, snap)) in frames.into_iter().enumerate() {
        script.push(HostStep::set_soffn(uf_in));
        script.push(HostStep::wait(10_000));
        script.push(HostStep::pulse_avi());
        script.push(HostStep::hdmi_wait_cond(
            format!("avi_ack_{idx}"),
            avi_acked.clone(),
            100_000,
        ));
        script.push(HostStep::set_soffn(uf_out));
        script.push(HostStep::wait(1_000));
        script.push(HostStep::pulse_int1());
        script.push(HostStep::hdmi_wait_cond(
            format!("otg_arm_{idx}"),
            otg_rearmed.clone(),
            100_000,
        ));
        if let Some(label) = snap {
            script.push(HostStep::snapshot(label));
        }
    }

    // DVI fallback: stop AVI past GL_AVI_TIMEOUT_16UF (800 uframes) and toggle 0xE160.
    script.push(HostStep::set_soffn(3055));
    script.push(HostStep::wait(10_000));
    script.push(HostStep::set_soffn(3056));
    script.push(HostStep::wait(10_000));
    script.push(HostStep::poke_xram_slice(0xE160, vec![0x81]));
    script.push(HostStep::wait(10_000));
    script.push(HostStep::set_soffn(3074));
    script.push(HostStep::wait(1_000));
    script.push(HostStep::pulse_int1());
    script.push(HostStep::hdmi_wait_cond(
        "otg_arm_dvi",
        otg_rearmed,
        100_000,
    ));
    script.push(HostStep::snapshot("gl_dvi_fb"));

    let mut opts = ProfileOptions::v2(4);
    opts.cfg.eq_pass_taps_210m = Some((20..=30).collect::<BTreeSet<u8>>());
    opts.max_insns = Some(20_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let s_base = res.snapshot("gl_base")?;
    let s_avi1 = res.snapshot("gl_after_avi1")?;
    let s_big = res.snapshot("gl_big_pull")?;
    let s_small = res.snapshot("gl_small_track")?;
    let s_end = res.snapshot("gl_end")?;
    let s_dvi = res.snapshot("gl_dvi_fb")?;

    ensure!(
        (get_le32(&s_avi1.x[..], 0xEF80) & (1 << 18)) == 0 && res.model.pdec_avi_acks == 10,
        "{target} genlock AVI 0xEF80[18] / ack count mismatch: pdec=0x{:08X} acks={}",
        get_le32(&s_avi1.x[..], 0xEF80),
        res.model.pdec_avi_acks
    );

    let vt_big = r16(&s_big.x[..], 0xF624);
    ensure!(
        (1464..=4095).contains(&vt_big) && vt_big != 1518 && (s_big.x[0xF620] & 0x01) != 0,
        "{target} genlock big pull VTOTAL={vt_big} (want in 1464..=4095, !=1518) F620=0x{:02X}",
        s_big.x[0xF620]
    );

    let vt_small = r16(&s_small.x[..], 0xF624);
    ensure!(
        (1464..=4095).contains(&vt_small) && vt_small < 1518 && (s_small.x[0xF620] & 0x01) != 0,
        "{target} genlock small track VTOTAL={vt_small} (want in 1464..1518) F620=0x{:02X}",
        s_small.x[0xF620]
    );

    let vt_dvi = r16(&s_dvi.x[..], 0xF624);
    ensure!(
        (1464..1518).contains(&vt_dvi) && (s_dvi.x[0xF620] & 0x01) != 0,
        "{target} genlock DVI 0xE160 fallback VTOTAL={vt_dvi} (want in 1464..1518) F620=0x{:02X}",
        s_dvi.x[0xF620]
    );

    ensure!(
        s_end.cap_disables == s_base.cap_disables && s_dvi.cap_disables == s_base.cap_disables,
        "{target} genlock triggered spurious stall reset: cap_disables {} -> {}/{}",
        s_base.cap_disables,
        s_end.cap_disables,
        s_dvi.cap_disables
    );

    println!(
        "PASS M3 Check 18 ({target} V2 1440p genlock): AVI acks={}, VTOTAL big={} small={} dvi_fb={} in [1464,4095], 0 stall resets",
        res.model.pdec_avi_acks, vt_big, vt_small, vt_dvi
    );
    Ok(())
}

fn check19_v2_audio_sof_servo(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
) -> Result<(), EmuError> {
    let aclk_stepped = WaitCond::new(|c: &C51, _m: &ChipModel| {
        c.x[0xF084] != 0x40 || c.x[0xF085] != 0x71 || c.x[0xF086] != 0x02
    });

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("alt1", set_if_req(3, 1)),
        HostStep::wait(5_000),
        HostStep::snapshot("s_nom"),
        HostStep::hdmi_wait_cond("wait_servo_step", aclk_stepped, 12_000_000),
        HostStep::snapshot("s_stepped"),
        HostStep::control_in("alt0", set_if_req(3, 0)),
        HostStep::wait(20_000),
        HostStep::snapshot("s_reset"),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.cfg.soffn_drift_ppm = Some(100);
    opts.max_insns = Some(20_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let x_nom = &res.snapshot("s_nom")?.x[..];
    ensure!(
        &x_nom[0xF084..0xF087] == b"\x40\x71\x02",
        "{target} audio servo initial triplet={:02X} {:02X} {:02X}, want 40 71 02",
        x_nom[0xF084],
        x_nom[0xF085],
        x_nom[0xF086]
    );

    let x_step = &res.snapshot("s_stepped")?.x[..];
    let n_val = u32::from(x_step[0xF084]);
    let m_val = u32::from(x_step[0xF085]) | (u32::from(x_step[0xF086]) << 8);
    // +100 ppm crystal drift requires negative-k compensation: N/M < 64/625 with N <= 94, M <= 1023.
    ensure!(
        n_val > 0 && n_val <= 94 && m_val > 0 && m_val <= 1023 && (n_val * 625) < (64 * m_val),
        "{target} audio servo stepped to invalid ratio N={n_val} M={m_val} (want negative-k N/M < 64/625, N<=94, M<=1023)"
    );

    let x_rst = &res.snapshot("s_reset")?.x[..];
    ensure!(
        &x_rst[0xF084..0xF087] == b"\x40\x71\x02",
        "{target} audio servo alt_aud=0 did not reset triplet to 40 71 02: got {:02X} {:02X} {:02X}",
        x_rst[0xF084],
        x_rst[0xF085],
        x_rst[0xF086]
    );

    println!(
        "PASS M3 Check 19 ({target} V2 audio SOF servo): +100ppm stepped 64/625 -> {n_val}/{m_val}, alt0 reset 40 71 02 OK"
    );
    Ok(())
}

fn check20_v2_1080p30_low_latency_genlock(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;
    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let avi_acked =
        WaitCond::new(|c: &C51, _m: &ChipModel| (get_le32(&c.x[..], 0xEF80) & (1 << 18)) == 0);
    let otg_rearmed = WaitCond::new(|c: &C51, _m: &ChipModel| (c.x[0xF620] & 0x01) != 0);

    // Enable low_latency via normal HID SET_REPORT Feature 0x0300 (offset 22) on IF 4.
    let hid_if: u8 = 4;
    let set_ll = |name: &str, val: u8| -> Vec<HostStep> {
        let (setup, data) = hid_set(0x0300, hid_if, &[0xA0, 0x03, 22, val, 0, 0, 0, 0]);
        vec![
            HostStep::control_out(format!("{name}_set"), setup, data),
            HostStep::wait(20_000),
        ]
    };

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("c_1080p30", 2, 0, 1, &make_vs_probe(1, 1, 333_333, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("l_1080p60", is_locked, 3_000_000),
    ];
    script.extend(set_ll("ll1", 1));
    script.push(HostStep::wait(60_000));
    script.push(HostStep::snapshot("ll1_1080p30"));

    // Drive INT1 + Timer 1 genlock across a 1-second Timer 1 wraparound.
    script.push(HostStep::set_otg_stall(true));
    script.push(HostStep::set_soffn(100));
    script.push(HostStep::wait(10_000));
    script.push(HostStep::pulse_avi());
    script.push(HostStep::hdmi_wait_cond("avi0", avi_acked.clone(), 100_000));
    script.push(HostStep::set_soffn(180));
    script.push(HostStep::wait(1_000));
    script.push(HostStep::pulse_int1());
    script.push(HostStep::hdmi_wait_cond(
        "arm0",
        otg_rearmed.clone(),
        100_000,
    ));
    script.push(HostStep::snapshot("gl_30_pull"));

    // Jump SOFFN +8000 uframes (~1 full second) to cross T1 reload 0xFFFFFFFF -> 0xFE91C9FF.
    script.push(HostStep::set_soffn(8180));
    script.push(HostStep::wait(10_000));
    script.push(HostStep::pulse_avi());
    script.push(HostStep::hdmi_wait_cond("avi1", avi_acked, 100_000));
    script.push(HostStep::set_soffn(8185));
    script.push(HostStep::wait(1_000));
    script.push(HostStep::pulse_int1());
    script.push(HostStep::hdmi_wait_cond("arm1", otg_rearmed, 100_000));
    script.push(HostStep::snapshot("gl_30_wrap"));

    // Disable low_latency live -> must revert to div=6 (F006=5), vtotal=1125, PLL2=180MHz.
    script.push(HostStep::set_otg_stall(false));
    script.extend(set_ll("ll0", 0));
    script.push(HostStep::wait(60_000));
    script.push(HostStep::snapshot("ll0_1080p30"));

    let mut opts = ProfileOptions::v2(4);
    opts.cfg.eq_pass_taps_210m = Some((20..=30).collect::<BTreeSet<u8>>());
    opts.max_insns = Some(25_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let s1 = &res.snapshot("ll1_1080p30")?.x[..];
    ensure!(
        (s1[0xF58E] & 0x22) == 0x20
            && (s1[0xF582] & 0x80) == 0x80
            && s1[0xF006] == 2
            && s1[0xD123] == 69
            && r16(s1, 0xF622) == 2200
            && r16(s1, 0xF624) == 2424,
        "{target} 1080p60->30 Phase A mismatch: F58E={:02X} F006={} D123={} htot={} vtot={}",
        s1[0xF58E],
        s1[0xF006],
        s1[0xD123],
        r16(s1, 0xF622),
        r16(s1, 0xF624)
    );

    let vt_pull = r16(&res.snapshot("gl_30_pull")?.x[..], 0xF624);
    let vt_wrap = r16(&res.snapshot("gl_30_wrap")?.x[..], 0xF624);
    ensure!(
        (1104..=4095).contains(&vt_pull) && vt_pull != 2424 && (1104..=4095).contains(&vt_wrap),
        "{target} 1080p30 INT1+T1 genlock invalid VTOTAL: pull={vt_pull} wrap={vt_wrap}"
    );

    let s0 = &res.snapshot("ll0_1080p30")?.x[..];
    ensure!(
        (s0[0xF58E] & 0x22) == 0x22
            && s0[0xF006] == 5
            && s0[0xD123] == 0x4A
            && r16(s0, 0xF622) == 2370
            && r16(s0, 0xF624) == 1125,
        "{target} 1080p60->30 ll=0 revert mismatch: F58E={:02X} F006={} D123={} htot={} vtot={}",
        s0[0xF58E],
        s0[0xF006],
        s0[0xD123],
        r16(s0, 0xF622),
        r16(s0, 0xF624)
    );

    println!(
        "PASS M3 Check 20 ({target} V2 1080p60->30 Phase A + T1 wrap + revert): 2200x2424 F006=2 PLL2=210, pull={vt_pull} wrap={vt_wrap}, ll=0->2370x1125 F006=5 OK"
    );
    Ok(())
}

fn check21_open_ms2130_issue26_720p_dvi_1080p50(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sym = |name: &str| -> Result<usize, EmuError> {
        syms.get(name)
            .map(|&v| v as usize)
            .ok_or_else(|| EmuError::Assertion(format!("missing {name}")))
    };
    let sig_addr = sym("_signal_present")?;
    let rx_st_addr = sym("_rx_state")?;
    let vrun_addr = sym("_video_running")?;
    let slive_addr = sym("_stream_live")?;
    let vs_dirty_addr = sym("_vs_dirty")?;
    let fps_addr = sym("_stream_fps")?;
    let fmt_addr = sym("_cur_format")?;
    let frm_addr = sym("_cur_frame")?;
    let dwc_addr = sym("_dwc")?;
    let ep5_flags_addr = dwc_addr + 5 * 8 + 4;
    let ep7_flags_addr = dwc_addr + 7 * 8 + 4;

    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let live_at = |want_fps: u8| {
        WaitCond::new(move |c: &C51, _m: &ChipModel| {
            c.x[vrun_addr] == 1
                && c.x[slive_addr] == 1
                && c.x[vs_dirty_addr] == 0
                && c.x[fps_addr] == want_fps
                && c.x[0xF120] == 0x89
                && (c.x[0xF6E9] & 1) == 0
        })
    };

    let m_720p_dvi = hdmi_mode("720p60_dvi")
        .ok_or_else(|| EmuError::Assertion("missing 720p60_dvi fixture".into()))?
        .with_overrides(false, &[(0xE09C, 0x0002_317E), (0xE160, 0x0006_1A87)]);
    let ep83_clr_halt: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];
    let ep83_get_st: [u8; 8] = [0x82, 0x00, 0x00, 0x00, 0x83, 0x00, 0x02, 0x00];

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_acr(0x80, 0x01, 74_250, 6144, 0),
        HostStep::hdmi_raw_mode("720p5999_dvi", m_720p_dvi),
        HostStep::hdmi_wait_cond("lock_dvi", is_locked, 3_000_000),
        HostStep::control_in("uac_alt1", set_if_req(3, 1)),
        HostStep::wait(40_000),
        HostStep::ep5_nrdy(0x1000, 0),
        HostStep::wait(40_000),
        // Cold start: CLEAR_FEATURE(HALT) -> VS_COMMIT_CONTROL(YUY2 1920x1080@50)
        HostStep::control_in("cold_clr_halt", ep83_clr_halt),
        HostStep::snapshot("pre_cold_commit"),
        uvc_set_step("cold_commit_50", 2, 0, 1, &make_vs_probe(1, 1, 200_000, 0)),
        HostStep::control_in("get_commit_50", uvc_get(0x81, 2, 0, 1, 26, 0)),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond("wait_cold_50", live_at(50), 2_500_000),
        HostStep::snapshot("cold_1080p50"),
    ];
    for idx in 1..=3usize {
        script.push(HostStep::arm_event_trigger(
            format!("xip_cold_{idx}"),
            WaitCond::new(move |c, _| {
                c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && c.x[0xF120] == 0x89
            }),
            vec![(7 << 1) | (2 << 6)],
            1_000_000,
        ));
        script.push(HostStep::wait(30_000));
    }
    script.extend([
        HostStep::control_in("ep83_st_cold", ep83_get_st),
        HostStep::snapshot("cold_after_xip"),
        // Switch to 1080p60 YUY2 via CLEAR_FEATURE(HALT) + VS_COMMIT_CONTROL
        HostStep::control_in("sw60_clr_halt", ep83_clr_halt),
        uvc_set_step("sw60_commit", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond("wait_sw60", live_at(60), 2_500_000),
        HostStep::snapshot("live_1080p60"),
        // Hot mid-stream VS_COMMIT_CONTROL 1080p60 -> 1080p50 while EP7 TRANSFER_STARTED is set
        uvc_set_step("hot_commit_50", 2, 0, 1, &make_vs_probe(1, 1, 200_000, 0)),
        HostStep::hdmi_wait_cond("wait_hot_50", live_at(50), 2_500_000),
        HostStep::arm_event_trigger(
            "xip_hot_50",
            WaitCond::new(move |c, _| {
                c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && c.x[0xF120] == 0x89
            }),
            vec![(7 << 1) | (2 << 6)],
            1_000_000,
        ),
        HostStep::wait(30_000),
        HostStep::control_in("ep83_st_hot", ep83_get_st),
        HostStep::snapshot("hot_1080p50"),
        // Clean CLEAR_FEATURE(HALT) stop
        HostStep::control_in("stop_clr_halt", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("stopped_i26"),
    ]);

    let mut opts = ProfileOptions::v2(4);
    opts.cfg.track_xdata_writes = true;
    opts.max_insns = Some(30_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    let gc50 = expect_data(&res, "get_commit_50")?;
    ensure!(
        gc50[2] == 1 && gc50[3] == 1 && u32_le(gc50, 4) == 200_000 && u32_le(gc50, 18) == 4_147_200,
        "{target} #26 commit_50 mismatch: fmt={} frm={} iv={} sz={}",
        gc50[2],
        gc50[3],
        u32_le(gc50, 4),
        u32_le(gc50, 18)
    );
    ensure!(
        expect_data(&res, "ep83_st_cold")? == [0x00, 0x00]
            && expect_data(&res, "ep83_st_hot")? == [0x00, 0x00],
        "{target} #26 EP83 halted unexpectedly"
    );

    let x_cold = &res.snapshot("cold_1080p50")?.x[..];
    let x_hot = &res.snapshot("hot_1080p50")?.x[..];
    for (tag, x) in [("cold_1080p50", x_cold), ("hot_1080p50", x_hot)] {
        ensure!(
            x[fmt_addr] == 1 && x[frm_addr] == 1 && x[fps_addr] == 50,
            "{target} #26 {tag} uvc state fmt={} frm={} fps={}",
            x[fmt_addr],
            x[frm_addr],
            x[fps_addr]
        );
        ensure!(
            (x[0xF038] & 0x02) == 0 && x[0xF039] == 0xB4,
            "{target} #26 {tag} DVI Full RGB CSC mismatch: F038=0x{:02X} F039=0x{:02X}",
            x[0xF038],
            x[0xF039]
        );
        ensure!(
            r16(x, 0xF604) == 1280
                && r16(x, 0xF60C) == 720
                && r16(x, 0xF606) == 1280
                && r16(x, 0xF60E) == 720
                && r16(x, 0xF660) == 1920
                && r16(x, 0xF662) == 1080
                && r16(x, 0xF65B) == 0x0AAB
                && r16(x, 0xF65D) == 0x0AAB,
            "{target} #26 {tag} scaler mismatch: in={}x{} win={}x{} disp={}x{} scale={:04X}/{:04X}",
            r16(x, 0xF604),
            r16(x, 0xF60C),
            r16(x, 0xF606),
            r16(x, 0xF60E),
            r16(x, 0xF660),
            r16(x, 0xF662),
            r16(x, 0xF65B),
            r16(x, 0xF65D)
        );
        ensure!(
            x[0xF006] == 3
                && r16(x, 0xF622) == 2133
                && r16(x, 0xF624) == 1125
                && x[0xD123] == 0x4A
                && (x[0xD124] & 0x07) == 4,
            "{target} #26 {tag} OTG/PLL2 mismatch: F006={} htot={} vtot={} D123=0x{:02X} D124=0x{:02X}",
            x[0xF006],
            r16(x, 0xF622),
            r16(x, 0xF624),
            x[0xD123],
            x[0xD124]
        );
        ensure!(
            r24(x, 0xF591) == 0x00_0000
                && r24(x, 0xF584) == 0x0F_FFFF
                && r24(x, 0xF594) == 0x10_0000
                && r24(x, 0xF587) == 0x1F_FFFF
                && r16(x, 0xF597) == 960
                && r16(x, 0xF599) == 960
                && (x[0xF58E] & 0x22) == 0x22
                && (x[0xF582] & 0x80) == 0x80,
            "{target} #26 {tag} double-buf FRC mismatch: w1={:06X}..{:06X} w2={:06X}..{:06X} F58E=0x{:02X} F582=0x{:02X}",
            r24(x, 0xF591),
            r24(x, 0xF584),
            r24(x, 0xF594),
            r24(x, 0xF587),
            x[0xF58E],
            x[0xF582]
        );
        ensure!(
            x[0xF100] == 0x05
                && r16(x, 0xF106) == 192
                && x[0xD09D] == 0x00
                && (x[0xF0B0] & 0x04) == 0x00
                && (x[ep5_flags_addr] & 0x04) == 0x04,
            "{target} #26 {tag} UAC inactive: F100=0x{:02X} F106={} D09D=0x{:02X} F0B0=0x{:02X} ep5=0x{:02X}",
            x[0xF100],
            r16(x, 0xF106),
            x[0xD09D],
            x[0xF0B0],
            x[ep5_flags_addr]
        );
        ensure!(
            x[0xF120] == 0x89 && (x[ep7_flags_addr] & 0x05) == 0x05,
            "{target} #26 {tag} EP7 inactive: F120=0x{:02X} ep7=0x{:02X}",
            x[0xF120],
            x[ep7_flags_addr]
        );
    }

    let s_cold_50 = res.snapshot("cold_1080p50")?;
    let s_cold_xip = res.snapshot("cold_after_xip")?;
    for idx in 1..=3usize {
        ensure!(
            m.event_trigger_hits
                .iter()
                .any(|(lbl, _)| lbl == &format!("xip_cold_{idx}")),
            "{target} #26 missing xip_cold_{idx}"
        );
    }
    let cold_xip_upd = m.ep7_cmds[s_cold_50.ep7_cmd_count..s_cold_xip.ep7_cmd_count]
        .iter()
        .filter(|c| c.op == 7)
        .count();
    ensure!(
        cold_xip_upd == 0 && s_cold_xip.ep7_xfer_active && s_cold_xip.x[0xF120] == 0x89,
        "{target} #26 EP7 dropped or spuriously re-kicked after XFERINPROGRESS: upd={cold_xip_upd}"
    );
    let s_live_60 = res.snapshot("live_1080p60")?;
    ensure!(
        s_live_60.x[fps_addr] == 60
            && s_live_60.x[0xF006] == 2
            && r16(&s_live_60.x[..], 0xF622) == 2370,
        "{target} #26 live 1080p60 precondition mismatch"
    );

    let s_hot = res.snapshot("hot_1080p50")?;
    let s_stop = res.snapshot("stopped_i26")?;
    let stop_cmds = &m.ep7_cmds[s_hot.ep7_cmd_count..s_stop.ep7_cmd_count];
    let stop_ops: Vec<u8> = stop_cmds.iter().map(|c| c.op).collect();
    let pkt80 = m
        .iso_pkt_writes
        .iter()
        .find(|&&(ic, v)| ic > stop_cmds[0].ic && ic < stop_cmds[1].ic && v == 0x80)
        .map(|&(ic, _)| ic);
    let ctl80 = m
        .iso_ctl_writes
        .iter()
        .find(|&&(ic, v)| ic > stop_cmds[0].ic && ic < stop_cmds[1].ic && v == 0x80)
        .map(|&(ic, _)| ic);
    ensure!(
        stop_ops == [8, 5, 6]
            && stop_cmds[0].iso_ctl == 0x89
            && stop_cmds[0].iso_pkt == 0x00
            && stop_cmds[1].iso_ctl == 0x80
            && matches!((pkt80, ctl80), (Some(p), Some(c)) if p < c)
            && !s_stop.sblk_fifo_dirty
            && s_stop.x[0xF120] == 0x80
            && s_stop.x[0xF12A] == 0x00
            && s_stop.x[vrun_addr] == 0
            && s_stop.x[slive_addr] == 0,
        "{target} #26 stop sequence failed: ops={stop_ops:?} dirty={} F120=0x{:02X} F12A=0x{:02X} vrun={}",
        s_stop.sblk_fifo_dirty,
        s_stop.x[0xF120],
        s_stop.x[0xF12A],
        s_stop.x[vrun_addr]
    );
    ensure!(
        m.dwc3_violations.is_empty(),
        "{target} #26 DWC3 violations: {:?}",
        m.dwc3_violations
    );

    println!(
        "PASS M3 Check 21 ({target} open-ms2130#26 720p59.99 DVI -> YUY2 1080p50 + UAC): sc_win=1280x720, out=1920x1080@50 div=4/htot=2133, 2-buf FRC, xip_upd={cold_xip_upd}, hot_sw+stop=OK"
    );
    Ok(())
}

pub fn run(args: &M3Args) -> Result<(), EmuError> {
    let code = fs::read(&args.raw).map_err(|source| EmuError::IoPath {
        path: args.raw.clone(),
        source,
    })?;
    let map_text = fs::read_to_string(&args.map).map_err(|source| EmuError::IoPath {
        path: args.map.clone(),
        source,
    })?;
    let syms = parse_map_symbols(&map_text);
    let flash_bytes = make_default_synth_v2_flash();
    let fw_dir = args.fw_dir.as_deref();
    let target = args.target.as_str();

    check1_2_descriptors_and_regression(&code, &flash_bytes, target, fw_dir)?;
    check3_4_mjpeg_and_hs_clamping(&code, &flash_bytes, target)?;
    check5_scaler_matrix(&code, &flash_bytes, &syms, target)?;
    check6_7_8_uac_and_acr_aupll(&code, &flash_bytes, &syms, target)?;
    if target == "ms2131" {
        check9_10_11_12_hdmi_tx_and_hotplug(&code, &flash_bytes, &syms, fw_dir)?;
    }
    check13_recovery_isolation(&code, &flash_bytes)?;
    if target == "ms2131" {
        check14_spdif_i2s_hook(
            &flash_bytes,
            args.spdif_raw.as_deref(),
            args.spdif_map.as_deref(),
        )?;
        check15_edid_filter_fuzz_regressions(&code, &flash_bytes, &syms, &args.map, fw_dir)?;
    }
    check16_bringup_regressions(&code, &flash_bytes, target)?;
    check17_native_1440p30(&code, &flash_bytes, &syms, target)?;
    check18_v2_1440p_genlock(&code, &flash_bytes, &syms, target)?;
    check19_v2_audio_sof_servo(&code, &flash_bytes, target)?;
    check20_v2_1080p30_low_latency_genlock(&code, &flash_bytes, &syms, target)?;
    check21_open_ms2130_issue26_720p_dvi_1080p50(&code, &flash_bytes, &syms, target)?;
    check22_m5b_v2_regressions(&code, &flash_bytes, &syms, target)?;

    println!("PASS flat emulator suite ({target})");
    Ok(())
}

fn check22_m5b_v2_regressions(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;
    let vrun_addr = *syms
        .get("_video_running")
        .ok_or_else(|| EmuError::Assertion("missing _video_running".into()))?
        as usize;
    let slive_addr = *syms
        .get("_stream_live")
        .ok_or_else(|| EmuError::Assertion("missing _stream_live".into()))?
        as usize;

    // 1. V2 flash serial at 0x0FC40: valid 8-digit decimal -> ASCII; any byte > 9 -> fallback (no ':').
    let mut flash_ok = flash_bytes.to_vec();
    flash_ok[0x0FC40..0x0FC48].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    let mut flash_bad = flash_bytes.to_vec();
    flash_bad[0x0FC40..0x0FC48].copy_from_slice(&[1, 2, 3, 4, 0x0A, 6, 7, 8]);
    for (tag, fb, exp_exact) in [
        ("ser_ok", &flash_ok, Some(utf16_desc("12345678"))),
        ("ser_bad", &flash_bad, None),
    ] {
        let script = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("str3", gd(3, 3, 64, 0x0409)),
        ];
        let mut opts = ProfileOptions::v2(4);
        opts.max_insns = Some(3_000_000);
        let res = run_profile(code, fb, script, opts)?;
        let s3 = expect_data(&res, "str3")?;
        if let Some(exp) = exp_exact {
            ensure!(
                s3 == exp.as_slice(),
                "{target}/{tag}: valid 0xFC40 serial mismatch: {s3:02X?}"
            );
        } else {
            ensure!(
                s3 != utf16_desc("1234:678").as_slice() && s3.len() >= 18,
                "{target}/{tag}: invalid 0xFC40 digit byte was not rejected: {s3:02X?}"
            );
        }
    }

    // 2. V2 640x360 SS + HS streaming + immediate CLEAR_HALT / VS_COMMIT race.
    let clear_halt_ep7: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];
    for (label, speed, iv) in [("SS", 4u8, 166_666u32), ("HS", 3u8, 333_333u32)] {
        let (s_360, d_360) = uvc_set(2, 0, 1, &make_vs_probe(1, 6, iv, 0), 0);
        let (s_race, d_race) = uvc_set(2, 0, 1, &make_vs_probe(1, 6, iv, 0), 0);
        let script = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::hdmi_mode("1080p60_rgb", false),
            HostStep::hdmi_wait_cond(
                "lock_640x360",
                WaitCond::new(move |c, _| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4),
                2_500_000,
            ),
            HostStep::control_out("commit_360", s_360, d_360),
            HostStep::ep7_in(400_000),
            HostStep::hdmi_wait_cond(
                "live_360",
                WaitCond::new(move |c, _| {
                    c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && c.x[0xF120] == 0x89
                }),
                1_500_000,
            ),
            HostStep::snapshot("s_360"),
            // Race: CLEAR_HALT immediately followed by VS_COMMIT -> Ep7In must re-arm cleanly.
            HostStep::control_in("clr_halt_race", clear_halt_ep7),
            HostStep::control_out("commit_race", s_race, d_race),
            HostStep::ep7_in(400_000),
            HostStep::hdmi_wait_cond(
                "live_race",
                WaitCond::new(move |c, _| {
                    c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && c.x[0xF120] == 0x89
                }),
                1_500_000,
            ),
            HostStep::snapshot("s_race"),
        ];
        let mut opts = ProfileOptions::v2(speed);
        opts.max_insns = Some(20_000_000);
        let res = run_profile(code, flash_bytes, script, opts)?;
        let xs = &res.snapshot("s_360")?.x[..];
        let xr = &res.snapshot("s_race")?.x[..];
        ensure!(
            r16(xs, 0xF660) == 640 && r16(xs, 0xF662) == 360 && xs[0xF120] == 0x89,
            "{target}/{label} 640x360 stream mismatch: {}x{} F120=0x{:02X}",
            r16(xs, 0xF660),
            r16(xs, 0xF662),
            xs[0xF120]
        );
        ensure!(
            xr[vrun_addr] == 1
                && xr[slive_addr] == 1
                && xr[0xF120] == 0x89
                && res.model.dwc3_violations.is_empty(),
            "{target}/{label} EP7 CLEAR_HALT/VS_COMMIT race failed: viols={:?}",
            res.model.dwc3_violations
        );
    }

    // 3. V2 tx_apply_avmute: TX audio mute (0xFB07[2]=0x04) must NOT block fracpll_pulse_on() on unmute.
    if target == "ms2131" {
        let tx_act_addr = *syms
            .get("_tx_active")
            .ok_or_else(|| EmuError::Assertion("missing _tx_active".into()))?
            as usize;
        let dirty_256 = build_dirty_hdmi20_edid_256();
        let (s_aflg, d_aflg) = hid_set(0x0300, 4, &[0xA0, 0x0C, 1, 8, 0x01, 0, 0, 0]);
        let (s_blk1, d_blk1) = hid_set(0x0300, 4, &[0xA0, 0x0C, 2, 0x01, 0, 0, 0, 0]);
        let (s_blk0, d_blk0) = hid_set(0x0300, 4, &[0xA0, 0x0C, 2, 0x00, 0, 0, 0, 0]);
        let script_tx = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::sink_hpd(true, Some(dirty_256)),
            HostStep::hdmi_mode("1080p60_rgb", false),
            HostStep::hdmi_wait_cond(
                "tx_lock",
                WaitCond::new(move |c, _| {
                    c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && c.x[tx_act_addr] == 1
                }),
                2_500_000,
            ),
            HostStep::control_out("aflg1", s_aflg, d_aflg),
            HostStep::control_in("g_aflg1", hid_get(0x0300, 4, 8)),
            HostStep::control_out("blk1", s_blk1, d_blk1),
            HostStep::control_in("g_blk1", hid_get(0x0300, 4, 8)),
            HostStep::wait(50_000),
            HostStep::snapshot("before_tx_unmute"),
            HostStep::control_out("blk0", s_blk0, d_blk0),
            HostStep::control_in("g_blk0", hid_get(0x0300, 4, 8)),
            HostStep::wait(350_000),
            HostStep::snapshot("after_tx_unmute"),
        ];
        let mut opts_tx = ProfileOptions::v2(4);
        opts_tx.max_insns = Some(15_000_000);
        let res_tx = run_profile(code, flash_bytes, script_tx, opts_tx)?;
        let xb = &res_tx.snapshot("before_tx_unmute")?;
        let xa = &res_tx.snapshot("after_tx_unmute")?;
        ensure!(
            (xb.x[0xFB07] & 0x06) == 0x06 && (xa.x[0xFB07] & 0x06) == 0x04,
            "{target}: tx_apply_avmute audio-mute mask mismatch FB07: before=0x{:02X} after=0x{:02X}",
            xb.x[0xFB07],
            xa.x[0xFB07]
        );
        let pulses = res_tx
            .model
            .fracpll_writes
            .iter()
            .filter(|&&(ic, _, _)| ic > xb.ic && ic <= xa.ic)
            .count();
        ensure!(
            pulses == 4,
            "{target}: tx_apply_avmute did not pulse fracpll when 0xFB07[2]=1: writes={pulses}"
        );
    }

    // 4. V2 scaler_v2.c out_timing.vfreq before v2_ll_rate_match():
    //    low_latency=1 + 1080p50 in @ 50 fps out -> single-buf genlock (0xF58E & 0x22 == 0x20),
    //    switching out to 60 fps drops genlock (!= 0x20).
    let (s_ll1, d_ll1) = hid_set(0x0300, 4, &[0xA0, 0x03, 22, 1, 0, 0, 0, 0]);
    let (s_c50, d_c50) = uvc_set(2, 0, 1, &make_vs_probe(1, 1, 200_000, 0), 0);
    let (s_c60, d_c60) = uvc_set(2, 0, 1, &make_vs_probe(1, 1, 166_666, 0), 0);
    let script_ll = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_out("ll1", s_ll1, d_ll1),
        HostStep::control_in("g_ll1", hid_get(0x0300, 4, 8)),
        HostStep::hdmi_mode("1080p50_rgb", false),
        HostStep::hdmi_wait_cond(
            "lock_50",
            WaitCond::new(move |c, _| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4),
            2_500_000,
        ),
        HostStep::control_out("c50", s_c50, d_c50),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond(
            "live_50_50",
            WaitCond::new(move |c, _| c.x[vrun_addr] == 1 && c.x[slive_addr] == 1),
            1_500_000,
        ),
        HostStep::snapshot("ll_50_50"),
        HostStep::control_out("c60", s_c60, d_c60),
        HostStep::hdmi_wait_cond(
            "live_50_60",
            WaitCond::new(move |c, _| {
                c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && (c.x[0xF58E] & 0x22) != 0x20
            }),
            1_500_000,
        ),
        HostStep::snapshot("ll_50_60"),
    ];
    let mut opts_ll = ProfileOptions::v2(4);
    opts_ll.max_insns = Some(15_000_000);
    let res_ll = run_profile(code, flash_bytes, script_ll, opts_ll)?;
    let x50 = &res_ll.snapshot("ll_50_50")?.x[..];
    let x60 = &res_ll.snapshot("ll_50_60")?.x[..];
    ensure!(
        (x50[0xF58E] & 0x22) == 0x20 && (x50[0xF582] & 0x80) == 0x80 && x50[0xF006] == 2,
        "{target}: V2 low_latency 1080p50@50 genlock mismatch: F58E=0x{:02X} F582=0x{:02X} F006={}",
        x50[0xF58E],
        x50[0xF582],
        x50[0xF006]
    );
    ensure!(
        (x60[0xF58E] & 0x22) != 0x20,
        "{target}: V2 low_latency 1080p50@60 stayed in single-buf genlock: F58E=0x{:02X}",
        x60[0xF58E]
    );

    // 5. V2 main.c CLEAR_HALT(EP7) -> 0xFC 0x01 HID-only re-enum consumes video_stop_pending & calls video_path_stop().
    let stop_pend_addr = *syms
        .get("_video_stop_pending")
        .ok_or_else(|| EmuError::Assertion("missing _video_stop_pending".into()))?
        as usize;
    let (s_fc1, d_fc1) = hid_set(0x0300, 4, &[0xFC, 0x01, 0, 0, 0, 0, 0, 0]);
    let script_fc = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond(
            "lock_fc",
            WaitCond::new(move |c, _| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4),
            2_500_000,
        ),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond(
            "live_fc",
            WaitCond::new(move |c, _| c.x[vrun_addr] == 1 && c.x[slive_addr] == 1),
            1_500_000,
        ),
        HostStep::control_in("clr_halt_fc", clear_halt_ep7),
        HostStep::control_out("fc_enter", s_fc1, d_fc1),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev_rec", gd(1, 0, 18, 0)),
        HostStep::snapshot("after_fc_rec"),
    ];
    let res_fc = run_flash_profile(
        code,
        flash_bytes,
        script_fc,
        false,
        0x7F02,
        4,
        0xFF,
        20_000_000,
    )?;
    let x_rec = &res_fc.snapshot("after_fc_rec")?.x[..];
    ensure!(
        x_rec[vrun_addr] == 0
            && x_rec[stop_pend_addr] == 0
            && (x_rec[0xF00C] & 0x01) == 0
            && res_fc.model.dwc3_violations.is_empty(),
        "{target}: CLEAR_HALT -> 0xFC reenum left video_stop_pending or video clocks active: vrun={} pend={} F00C=0x{:02X} viols={:?}",
        x_rec[vrun_addr],
        x_rec[stop_pend_addr],
        x_rec[0xF00C],
        res_fc.model.dwc3_violations
    );

    println!(
        "PASS M3 Check 22 ({target} M5b V2 regressions): serial_guard=OK, 640x360_SS+HS+race=OK, ll_50hz=OK, clr_halt_0xFC_stop=OK"
    );
    Ok(())
}
