// SPDX-License-Identifier: GPL-2.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use crate::fwtool::map::parse_map_symbols;
use clap::Args;

use crate::EmuError;
use crate::fixtures::{
    BOS_DESC, CFG_DESC_M1_HS, CFG_DESC_M1_SS, CFG_DESC_RECOVERY_SS, DEV_DESC_M1_HS, DEV_DESC_M1_SS,
    DEV_QUAL_DESC_M1, HID_REPORT_ALT, HID_REPORT_VS, SS_DEFAULT_PROBE, cfg_desc_v2,
    code_has_uvc_xu, gd, hid_get, hid_set, make_default_synth_v2_flash, make_vs_probe, r16, r24,
    utf16_desc, uvc_get, uvc_set,
};
use crate::periph::{ChipModelConfig, HostStep, Snapshot, StepOutcome};
use crate::runner::{
    ProfileOptions, ProfileResult, host1_script, run_flash_profile, run_profile, run_ucsim_guard,
};

#[derive(Debug, Clone, Args)]
pub struct M1Args {
    pub raw: PathBuf,
    pub ihx: PathBuf,
    pub map: PathBuf,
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

struct ModeSpec {
    label: &'static str,
    w: u16,
    h: u16,
    f006: u8,
    d145: u8,
    d148: u8,
    frac: u32,
    htot: u16,
    vtot: u16,
    hsync: u16,
    vsync: u16,
    win: [u16; 6],
    hdec: u8,
    vdec: u8,
}

fn check_mode_regs(snap: &Snapshot, exp: &ModeSpec) -> Result<(), EmuError> {
    let x = &snap.x[..];
    let label = exp.label;
    ensure!(
        x[0xF006] == exp.f006,
        "{label}: 0xF006=0x{:02X} want 0x{:02X}",
        x[0xF006],
        exp.f006
    );
    ensure!(
        x[0xD145] == exp.d145,
        "{label}: 0xD145=0x{:02X} want 0x{:02X}",
        x[0xD145],
        exp.d145
    );
    ensure!(
        x[0xD148] == exp.d148,
        "{label}: 0xD148=0x{:02X} want 0x{:02X}",
        x[0xD148],
        exp.d148
    );
    let frac = r24(x, 0xD149);
    ensure!(
        frac == exp.frac,
        "{label}: FRAC=0x{frac:06X} want 0x{:06X}",
        exp.frac
    );
    ensure!(
        r16(x, 0xF622) == exp.htot,
        "{label}: HTOT={} want {}",
        r16(x, 0xF622),
        exp.htot
    );
    ensure!(
        r16(x, 0xF624) == exp.vtot,
        "{label}: VTOT={} want {}",
        r16(x, 0xF624),
        exp.vtot
    );
    ensure!(
        r16(x, 0xF626) == exp.hsync,
        "{label}: HSYNC={} want {}",
        r16(x, 0xF626),
        exp.hsync
    );
    ensure!(
        r16(x, 0xF628) == exp.vsync,
        "{label}: VSYNC={} want {}",
        r16(x, 0xF628),
        exp.vsync
    );
    for wbase in [0xF62Eusize, 0xF63A, 0xF646] {
        let got_win = [
            r16(x, wbase),
            r16(x, wbase + 2),
            r16(x, wbase + 4),
            r16(x, wbase + 6),
            r16(x, wbase + 8),
            r16(x, wbase + 10),
        ];
        ensure!(
            got_win == exp.win,
            "{label}: OTG_WIN@0x{wbase:04X}={got_win:?} want {:?}",
            exp.win
        );
    }
    ensure!(
        r16(x, 0xF604) == 1920 && r16(x, 0xF60C) == 1080,
        "{label}: scaler input mismatch"
    );
    ensure!(
        r16(x, 0xF606) == exp.w && r16(x, 0xF60E) == exp.h,
        "{label}: scaler output mismatch"
    );
    ensure!(
        r16(x, 0xF65B) == 0x1000 && r16(x, 0xF65D) == 0x1000,
        "{label}: scaler ratio mismatch"
    );
    ensure!(
        r16(x, 0xF660) == exp.w && r16(x, 0xF662) == exp.h,
        "{label}: capture dim mismatch"
    );
    ensure!(
        (x[0xF601] & 0x3C) == exp.hdec,
        "{label}: HDEC=0x{:02X} want 0x{:02X}",
        x[0xF601],
        exp.hdec
    );
    ensure!(
        x[0xF609] == exp.vdec,
        "{label}: VDEC=0x{:02X} want 0x{:02X}",
        x[0xF609],
        exp.vdec
    );
    ensure!(
        x[0xF6E9] == 0x01 && (x[0xF6EA] & 0x1F) == 0x00,
        "{label}: F6E9/F6EA mismatch"
    );
    ensure!(
        x[0xF007] == 0x03 && (x[0xF04D] & 0x60) == 0x60,
        "{label}: F007/F04D mismatch"
    );
    ensure!(x[0xF120] == 0x89, "{label}: F120 != 0x89");
    ensure!(
        x[0xF124..0xF12A] == [0x00, 0x78, 0x00, 0x3C, 0x20, 0xF9],
        "{label}: F124..F12A mismatch"
    );
    ensure!(
        snap.bm_hdr_a == 0x0000_8C0C && snap.bm_hdr_b == 0x0000_8C0C,
        "{label}: DMA headers mismatch"
    );
    Ok(())
}

fn suite1_host1(code: &[u8], flash_bytes: &[u8]) -> Result<(), EmuError> {
    let opts = ProfileOptions {
        cfg: ChipModelConfig::host1(),
        max_insns: Some(10_000_000),
        poison_xram: false,
        check_invariants: false,
        check_forbidden_spi: false,
        check_pin_mux: false,
        check_canaries: false,
        done_grace_insns: 15_000,
        ..ProfileOptions::default()
    };
    let res = run_profile(code, flash_bytes, host1_script(), opts)?;
    ensure!(
        res.cpu.movx_ri == 0,
        "host1 reported movx@Ri = {}",
        res.cpu.movx_ri
    );
    ensure!(
        res.results.len() == 19 && res.model.unarmed == 0,
        "host1 did not finish 19/19 cleanly: done={} unarmed={}",
        res.results.len(),
        res.model.unarmed
    );

    let exp_ss = cfg_desc_v2(&CFG_DESC_M1_SS, code_has_uvc_xu(code));
    let expected: [(usize, &str, StepOutcome); 19] = [
        (0, "dev", StepOutcome::Data(DEV_DESC_M1_SS.to_vec())),
        (1, "set_address", StepOutcome::Ok),
        (2, "cfg9", StepOutcome::Data(exp_ss[..9].to_vec())),
        (3, "cfg", StepOutcome::Data(exp_ss)),
        (4, "bos", StepOutcome::Data(BOS_DESC.to_vec())),
        (5, "str0", StepOutcome::Data(vec![0x04, 0x03, 0x09, 0x04])),
        (6, "str1", StepOutcome::Data(utf16_desc("libre213x"))),
        (7, "str2", StepOutcome::Data(utf16_desc("Open2131"))),
        (8, "str3", StepOutcome::Data(utf16_desc("12345678"))),
        (9, "set_config", StepOutcome::Ok),
        (
            10,
            "hid_report_desc",
            StepOutcome::Data(HID_REPORT_ALT.to_vec()),
        ),
        (
            11,
            "uvc_probe_get_cur",
            StepOutcome::Data(SS_DEFAULT_PROBE.to_vec()),
        ),
        (12, "hid_set_report_peek_1FC1", StepOutcome::Stall),
        (13, "hid_get_report", StepOutcome::Stall),
        (14, "hid_set_report0_peek_1FC1", StepOutcome::Ok),
        (
            15,
            "hid_get_report0",
            StepOutcome::Data(vec![0xB5, 0x1F, 0xC1, 0x1A, 0x0B, 0x18, 0x00, 0x00]),
        ),
        (16, "hid_set_report0_peek_F007", StepOutcome::Ok),
        (
            17,
            "hid_get_report0",
            StepOutcome::Data(vec![0xB5, 0xF0, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        ),
        (18, "bogus_vendor_req", StepOutcome::Stall),
    ];

    for (idx, exp_name, exp_out) in expected {
        let got = &res.results[idx];
        ensure!(
            got.name == exp_name,
            "step {idx}: got '{}', want '{exp_name}'",
            got.name
        );
        ensure!(
            got.outcome == exp_out,
            "step {idx} ({exp_name}): got {:?}, want {:?}",
            got.outcome,
            exp_out
        );
    }

    println!(
        "PASS Suite 1 (host1.py via run.py): 19/19 OK, uvc_probe_get_cur=exact, 0xF007=00, movx@Ri=0"
    );
    Ok(())
}

fn suite2_profile_a_ss(code: &[u8], flash_bytes: &[u8]) -> Result<ProfileResult, EmuError> {
    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_out(
            "set_sel_def_stall",
            [0x00, 0x30, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00],
            vec![0u8; 6],
        ),
        HostStep::control_in(
            "set_address",
            [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "get_st_if_addr_stall",
            [0x81, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in("cfg9", gd(2, 0, 9, 0)),
        HostStep::control_in("cfg", gd(2, 0, 1024, 0)),
        HostStep::control_in("bos", gd(15, 0, 22, 0)),
        HostStep::control_in("str0", gd(3, 0, 255, 0)),
        HostStep::control_in("str1", gd(3, 1, 255, 0x0409)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in("class_pre_cfg_uvc_stall", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::control_in("class_pre_cfg_hid_stall", hid_get(0x0300, 4, 8)),
        HostStep::control_in(
            "get_cfg_len2_stall",
            [0x80, 0x08, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_cfg_len0_stall",
            [0x80, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_config",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "get_cfg_ok",
            [0x80, 0x08, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00],
        ),
        HostStep::control_in(
            "get_if_len2_stall",
            [0x81, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_if_len0_stall",
            [0x81, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "get_idle_bad_wval_stall",
            [0xA1, 0x02, 0x00, 0x01, 0x04, 0x00, 0x01, 0x00],
        ),
        HostStep::control_in(
            "get_idle_bad_wlen_stall",
            [0xA1, 0x02, 0x00, 0x00, 0x04, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_idle_ok",
            [0xA1, 0x02, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00],
        ),
        HostStep::control_in("hid_desc", [0x81, 0x06, 0x00, 0x21, 0x04, 0x00, 0x09, 0x00]),
        HostStep::control_in(
            "hid_report_desc",
            [0x81, 0x06, 0x00, 0x22, 0x04, 0x00, 0x17, 0x00],
        ),
        HostStep::control_in(
            "get_status_ep83",
            [0x82, 0x00, 0x00, 0x00, 0x83, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_status_ep84",
            [0x82, 0x00, 0x00, 0x00, 0x84, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_st_len1_stall",
            [0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00],
        ),
        HostStep::control_in(
            "rem_wake_stall",
            [0x00, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "test_mode_ss_stall",
            [0x00, 0x03, 0x02, 0x00, 0x00, 0x01, 0x00, 0x00],
        ),
        HostStep::control_in(
            "u1_widx_stall",
            [0x00, 0x03, 0x30, 0x00, 0x01, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "func_susp_bad_opts_stall",
            [0x01, 0x03, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_addr_cfg_stall",
            [0x00, 0x05, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("vs_probe_cur0", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::control_in("vs_probe_min", uvc_get(0x82, 1, 0, 1, 26, 0)),
        HostStep::control_in("vs_probe_max", uvc_get(0x83, 1, 0, 1, 26, 0)),
        HostStep::control_in("vs_probe_def", uvc_get(0x87, 1, 0, 1, 26, 0)),
        HostStep::control_in("vs_probe_len", uvc_get(0x85, 1, 0, 1, 2, 0)),
        HostStep::control_in("vs_probe_info", uvc_get(0x86, 1, 0, 1, 1, 0)),
        HostStep::control_in("vs_probe_res", uvc_get(0x84, 1, 0, 1, 26, 0)),
        HostStep::control_in("vs_commit_res_stall", uvc_get(0x84, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_err_after_res", uvc_get(0x81, 6, 0, 1, 1, 0)),
        HostStep::control_in("vs_err_cleared", uvc_get(0x81, 6, 0, 1, 1, 0)),
        HostStep::control_in("vs_commit_len", uvc_get(0x85, 2, 0, 1, 2, 0)),
        HostStep::control_in("vs_commit_info", uvc_get(0x86, 2, 0, 1, 1, 0)),
        HostStep::control_in("vs_commit_min", uvc_get(0x82, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_err_cmin", uvc_get(0x81, 6, 0, 1, 1, 0)),
        HostStep::control_in("vs_commit_max", uvc_get(0x83, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_err_cmax", uvc_get(0x81, 6, 0, 1, 1, 0)),
        HostStep::control_in("vs_commit_def", uvc_get(0x87, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_err_cdef", uvc_get(0x81, 6, 0, 1, 1, 0)),
        uvc_set_step("vs_probe_short25", 1, 0, 1, &[0u8; 25]),
        HostStep::control_in("vs_err_short25", uvc_get(0x81, 6, 0, 1, 1, 0)),
        {
            let mut p = make_vs_probe(1, 2, 333_333, 0).to_vec();
            p.extend_from_slice(&[0u8; 8]);
            uvc_set_step("vs_probe_uvc11_34", 1, 0, 1, &p)
        },
        {
            let mut p = make_vs_probe(1, 1, 333_333, 0).to_vec();
            p.extend_from_slice(&[0u8; 22]);
            uvc_set_step("vs_probe_uvc15_48", 1, 0, 1, &p)
        },
        uvc_set_step("vs_probe_over49", 1, 0, 1, &[0u8; 49]),
        HostStep::control_in("vs_err_over49", uvc_get(0x81, 6, 0, 1, 1, 0)),
        uvc_set_step("vs_probe_over520", 1, 0, 1, &[0u8; 520]),
        HostStep::control_in("vs_err_over520", uvc_get(0x81, 6, 0, 1, 1, 0)),
        uvc_set_step("vs_commit_over49", 2, 0, 1, &[0u8; 49]),
        HostStep::control_in("vs_err_cover49", uvc_get(0x81, 6, 0, 1, 1, 0)),
        HostStep::snapshot("before_probe_set"),
        uvc_set_step(
            "vs_probe_set_480",
            1,
            0,
            1,
            &make_vs_probe(1, 3, 166_666, 1),
        ),
        HostStep::control_in("vs_probe_cur_480", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::control_in("vs_commit_cur_still_def", uvc_get(0x81, 2, 0, 1, 26, 0)),
        HostStep::snapshot("after_probe_set"),
        uvc_set_step(
            "vs_commit_1080p60",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("mode_1080p60"),
        uvc_set_step(
            "vs_commit_720p60",
            2,
            0,
            1,
            &make_vs_probe(1, 2, 166_666, 0),
        ),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mode_720p60"),
        uvc_set_step(
            "vs_commit_480p60",
            2,
            0,
            1,
            &make_vs_probe(1, 3, 166_666, 0),
        ),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mode_480p60"),
        uvc_set_step(
            "vs_commit_1080p30",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 333_333, 0),
        ),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mode_1080p30"),
        uvc_set_step(
            "vs_commit_720p30",
            2,
            0,
            1,
            &make_vs_probe(1, 2, 333_333, 0),
        ),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mode_720p30"),
    ];

    let pu_axes: [(&str, u8, usize, [u8; 5]); 4] = [
        ("brt", 0x02, 0xF6C0, [0x80, 0xC0, 0x00, 0x40, 0x7F]),
        ("con", 0x03, 0xF6C1, [0x00, 0x40, 0x80, 0xC0, 0xFF]),
        ("hue", 0x06, 0xF6C3, [0x80, 0xC0, 0x00, 0x40, 0x7F]),
        ("sat", 0x07, 0xF6C2, [0x00, 0x40, 0x80, 0xC0, 0xFF]),
    ];
    let pu_pts: [u16; 5] = [0, 25, 50, 75, 100];

    for (pname, cs, _reg, _vals) in &pu_axes {
        script.push(HostStep::control_in(
            format!("pu_{pname}_min"),
            uvc_get(0x82, *cs, 2, 0, 2, 0),
        ));
        script.push(HostStep::control_in(
            format!("pu_{pname}_max"),
            uvc_get(0x83, *cs, 2, 0, 2, 0),
        ));
        script.push(HostStep::control_in(
            format!("pu_{pname}_res"),
            uvc_get(0x84, *cs, 2, 0, 2, 0),
        ));
        script.push(HostStep::control_in(
            format!("pu_{pname}_def"),
            uvc_get(0x87, *cs, 2, 0, 2, 0),
        ));
        script.push(HostStep::control_in(
            format!("pu_{pname}_len"),
            uvc_get(0x85, *cs, 2, 0, 2, 0),
        ));
        script.push(HostStep::control_in(
            format!("pu_{pname}_info"),
            uvc_get(0x86, *cs, 2, 0, 1, 0),
        ));
        for &v in &pu_pts {
            script.push(uvc_set_step(
                &format!("pu_{pname}_set_{v}"),
                *cs,
                2,
                0,
                &v.to_le_bytes(),
            ));
            script.push(HostStep::wait(8_000));
            script.push(HostStep::snapshot(format!("pu_{pname}_{v}")));
            script.push(HostStep::control_in(
                format!("pu_{pname}_get_{v}"),
                uvc_get(0x81, *cs, 2, 0, 2, 0),
            ));
        }
        script.push(uvc_set_step(
            &format!("pu_{pname}_rst50"),
            *cs,
            2,
            0,
            &50u16.to_le_bytes(),
        ));
    }

    script.extend([
        HostStep::control_in("pu_shp_min", uvc_get(0x82, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_max", uvc_get(0x83, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_res", uvc_get(0x84, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_def", uvc_get(0x87, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_len", uvc_get(0x85, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_info", uvc_get(0x86, 0x08, 2, 0, 1, 0)),
        uvc_set_step("pu_shp_set_1", 0x08, 2, 0, &1u16.to_le_bytes()),
        HostStep::wait(8_000),
        HostStep::snapshot("pu_shp_1"),
        HostStep::control_in("pu_shp_get_1", uvc_get(0x81, 0x08, 2, 0, 2, 0)),
        uvc_set_step("pu_shp_set_0", 0x08, 2, 0, &0u16.to_le_bytes()),
        HostStep::wait(8_000),
        HostStep::snapshot("pu_shp_0"),
        HostStep::control_in("pu_shp_get_0", uvc_get(0x81, 0x08, 2, 0, 2, 0)),
        uvc_set_step("pu_shp_oor_2", 0x08, 2, 0, &2u16.to_le_bytes()),
        HostStep::control_in("vc_err_shp_oor", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
    ]);

    script.extend([
        HostStep::wait(8_000),
        HostStep::control_in("vc_bad_unit", uvc_get(0x81, 0x02, 9, 0, 2, 0)),
        HostStep::control_in("vc_err_unit", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in("vc_err_unit_clr", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in("vc_bad_pu_cs", uvc_get(0x81, 0x10, 2, 0, 2, 0)),
        HostStep::control_in("vc_err_pu_cs", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in("vc_bad_it_cs", uvc_get(0x81, 0x02, 1, 0, 2, 0)),
        HostStep::control_in("vc_err_it_cs", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        uvc_set_step("pu_oor_101", 0x02, 2, 0, &101u16.to_le_bytes()),
        HostStep::control_in("vc_err_oor1", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        uvc_set_step("pu_oor_ffff", 0x03, 2, 0, &0xFFFFu16.to_le_bytes()),
        HostStep::control_in("vc_err_oor2", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::snapshot("after_pu_oor"),
        uvc_set_step("vc_err_set_stall", 0x02, 0, 0, &[0x00]),
        HostStep::control_in("vc_err_inv_req", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        hid_set_step("s_b5_1fc0", 0x0300, 4, &[0xB5, 0x1F, 0xC0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5_1fc0", hid_get(0x0300, 4, 8)),
        hid_set_step("s_c5_p2", 0x0300, 4, &[0xC5, 0xA0, 0x00, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_c5_p2", hid_get(0x0300, 4, 8)),
        hid_set_step("s_f4", 0x0300, 4, &[0xF4, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_f4", hid_get(0x0300, 4, 8)),
        hid_set_step(
            "s_f5_fc40",
            0x0300,
            4,
            &[0xF5, 0x00, 0xFC, 0x40, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_f5_fc40", hid_get(0x0300, 4, 8)),
        hid_set_step("s_fd", 0x0300, 4, &[0xFD, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_fd", hid_get(0x0300, 4, 8)),
    ]);
    for op in [0x12u8, 0xF0, 0xF1, 0xF2, 0xF3] {
        script.push(hid_set_step(
            &format!("neg_op_{op:02x}"),
            0x0300,
            4,
            &[op, 0, 0, 0, 0xAA, 0, 0, 0],
        ));
    }

    let mut opts = ProfileOptions::v2(4);
    opts.cfg.track_xdata_writes = true;
    opts.cfg.track_sfr_writes = true;
    opts.max_insns = Some(40_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let exp_ss = cfg_desc_v2(&CFG_DESC_M1_SS, code_has_uvc_xu(code));
    let exp_ss_hid_ofs = exp_ss.len() - 22;
    ensure!(
        expect_data(&res, "dev")? == DEV_DESC_M1_SS,
        "SS dev desc mismatch"
    );
    ensure!(
        expect_data(&res, "cfg9")? == &exp_ss[..9],
        "SS cfg9 mismatch"
    );
    ensure!(
        expect_data(&res, "cfg")? == exp_ss.as_slice(),
        "SS cfg mismatch"
    );
    ensure!(expect_data(&res, "bos")? == BOS_DESC, "BOS mismatch");
    ensure!(
        expect_data(&res, "hid_desc")? == &exp_ss[exp_ss_hid_ofs..exp_ss_hid_ofs + 9],
        "HID desc mismatch"
    );
    ensure!(
        expect_data(&res, "hid_report_desc")? == HID_REPORT_ALT,
        "HID report desc mismatch"
    );
    ensure!(
        expect_data(&res, "get_status_ep83")? == [0x00, 0x00],
        "EP83 status mismatch"
    );
    ensure!(
        expect_data(&res, "get_status_ep84")? == [0x00, 0x00],
        "EP84 status mismatch"
    );

    let ep7_starts: Vec<_> = res.model.ep7_cmds.iter().filter(|c| c.op == 6).collect();
    let ep7_updates: Vec<_> = res.model.ep7_cmds.iter().filter(|c| c.op == 7).collect();
    ensure!(
        !ep7_starts.is_empty() && ep7_starts[0].trb0 == [0u8; 16],
        "initial EP7 STARTTRANSFER TRB0 not zeroed"
    );
    ensure!(
        ep7_updates.len() >= 2
            && ep7_updates[0].hdr_a == 0x0000_8C0C
            && ep7_updates[0].hdr_b == 0x0000_8C0C,
        "EP7 UPDATETRANSFER headers mismatch"
    );
    let snap_before_probe = res.snapshot("before_probe_set")?;
    ensure!(
        snap_before_probe.bm_hdr_b == 0x0000_8C0C,
        "HID init clobbered VIDEO_DMA_B header: 0x{:08X}",
        snap_before_probe.bm_hdr_b
    );

    expect_stall(&res, "set_sel_def_stall")?;
    expect_stall(&res, "get_st_if_addr_stall")?;
    expect_stall(&res, "class_pre_cfg_uvc_stall")?;
    expect_stall(&res, "class_pre_cfg_hid_stall")?;
    expect_stall(&res, "get_cfg_len2_stall")?;
    expect_stall(&res, "get_cfg_len0_stall")?;
    ensure!(
        expect_data(&res, "get_cfg_ok")? == [0x01],
        "get_cfg_ok mismatch"
    );
    expect_stall(&res, "get_if_len2_stall")?;
    expect_stall(&res, "get_if_len0_stall")?;
    expect_stall(&res, "get_idle_bad_wval_stall")?;
    expect_stall(&res, "get_idle_bad_wlen_stall")?;
    ensure!(
        expect_data(&res, "get_idle_ok")? == [0x00],
        "get_idle_ok mismatch"
    );
    expect_stall(&res, "get_st_len1_stall")?;
    expect_stall(&res, "rem_wake_stall")?;
    expect_stall(&res, "test_mode_ss_stall")?;
    expect_stall(&res, "u1_widx_stall")?;
    expect_stall(&res, "func_susp_bad_opts_stall")?;
    expect_stall(&res, "set_addr_cfg_stall")?;
    ensure!(
        expect_data(&res, "vs_probe_cur0")? == SS_DEFAULT_PROBE,
        "vs_probe_cur0 mismatch"
    );
    let probe_min = expect_data(&res, "vs_probe_min")?;
    let probe_max = expect_data(&res, "vs_probe_max")?;
    let probe_def = expect_data(&res, "vs_probe_def")?;
    ensure!(
        u32_le(probe_min, 4) == 166_666,
        "vs_probe_min interval mismatch"
    );
    ensure!(
        u32_le(probe_max, 4) == 333_333,
        "vs_probe_max interval mismatch"
    );
    ensure!(probe_def == SS_DEFAULT_PROBE, "vs_probe_def mismatch");
    ensure!(
        expect_data(&res, "vs_probe_len")? == [0x1A, 0x00],
        "vs_probe_len mismatch"
    );
    ensure!(
        expect_data(&res, "vs_probe_info")? == [0x03],
        "vs_probe_info mismatch"
    );
    ensure!(
        expect_data(&res, "vs_probe_res")? == [0u8; 26],
        "vs_probe_res mismatch"
    );
    expect_stall(&res, "vs_commit_res_stall")?;
    ensure!(
        expect_data(&res, "vs_err_after_res")? == [0x07],
        "vs_err_after_res mismatch"
    );
    ensure!(
        expect_data(&res, "vs_err_cleared")? == [0x00],
        "vs_err_cleared mismatch"
    );
    ensure!(
        expect_data(&res, "vs_commit_len")? == [0x1A, 0x00]
            && expect_data(&res, "vs_commit_info")? == [0x03],
        "vs_commit len/info mismatch"
    );
    ensure!(
        expect_data(&res, "vs_commit_min")? == probe_min
            && expect_data(&res, "vs_err_cmin")? == [0x00],
        "vs_commit_min mismatch"
    );
    ensure!(
        expect_data(&res, "vs_commit_max")? == probe_max
            && expect_data(&res, "vs_err_cmax")? == [0x00],
        "vs_commit_max mismatch"
    );
    ensure!(
        expect_data(&res, "vs_commit_def")? == probe_def
            && expect_data(&res, "vs_err_cdef")? == [0x00],
        "vs_commit_def mismatch"
    );
    expect_stall(&res, "vs_probe_short25")?;
    ensure!(
        expect_data(&res, "vs_err_short25")? == [0x04],
        "vs_err_short25 mismatch"
    );
    expect_ok(&res, "vs_probe_uvc11_34")?;
    expect_ok(&res, "vs_probe_uvc15_48")?;
    expect_stall(&res, "vs_probe_over49")?;
    ensure!(
        expect_data(&res, "vs_err_over49")? == [0x04],
        "vs_err_over49 mismatch"
    );
    expect_stall(&res, "vs_probe_over520")?;
    ensure!(
        expect_data(&res, "vs_err_over520")? == [0x04],
        "vs_err_over520 mismatch"
    );
    expect_stall(&res, "vs_commit_over49")?;
    ensure!(
        expect_data(&res, "vs_err_cover49")? == [0x04],
        "vs_err_cover49 mismatch"
    );

    let cur480 = expect_data(&res, "vs_probe_cur_480")?;
    ensure!(
        cur480[2..4] == [1, 3],
        "vs_probe_cur_480 fmt/frame mismatch"
    );
    ensure!(
        u32_le(cur480, 4) == 166_666,
        "vs_probe_cur_480 interval mismatch"
    );
    ensure!(
        u32_le(cur480, 18) == 640 * 480 * 2,
        "vs_probe_cur_480 frame size mismatch"
    );
    ensure!(
        u32_le(cur480, 22) == 0x3C00,
        "vs_probe_cur_480 max payload mismatch"
    );
    ensure!(
        expect_data(&res, "vs_commit_cur_still_def")? == SS_DEFAULT_PROBE,
        "vs_commit_cur modified by probe"
    );

    let snap_after_probe = res.snapshot("after_probe_set")?;
    for reg in [0xF006usize, 0xF007, 0xF622, 0xF623, 0xF624, 0xF625] {
        ensure!(
            snap_before_probe.x[reg] == snap_after_probe.x[reg],
            "VS_PROBE SET_CUR modified hardware reg 0x{reg:04X}!"
        );
    }

    let mode_specs = [
        ModeSpec {
            label: "mode_1080p60",
            w: 1920,
            h: 1080,
            f006: 0x02,
            d145: 0x01,
            d148: 0x35,
            frac: 0x05_5555,
            htot: 2370,
            vtot: 1125,
            hsync: 44,
            vsync: 5,
            win: [96, 2016, 20, 1100, 0, 0],
            hdec: 0x04,
            vdec: 0x03,
        },
        ModeSpec {
            label: "mode_720p60",
            w: 1280,
            h: 720,
            f006: 0x05,
            d145: 0x02,
            d148: 0x35,
            frac: 0x05_5555,
            htot: 1777,
            vtot: 750,
            hsync: 40,
            vsync: 5,
            win: [130, 1410, 15, 735, 0, 0],
            hdec: 0x08,
            vdec: 0x00,
        },
        ModeSpec {
            label: "mode_480p60",
            w: 640,
            h: 480,
            f006: 0x12,
            d145: 0x04,
            d148: 0x43,
            frac: 0x05_C28F,
            htot: 802,
            vtot: 525,
            hsync: 96,
            vsync: 2,
            win: [64, 704, 20, 500, 0, 0],
            hdec: 0x10,
            vdec: 0x00,
        },
        ModeSpec {
            label: "mode_1080p30",
            w: 1920,
            h: 1080,
            f006: 0x05,
            d145: 0x02,
            d148: 0x35,
            frac: 0x05_5555,
            htot: 2370,
            vtot: 1125,
            hsync: 44,
            vsync: 5,
            win: [96, 2016, 20, 1100, 0, 0],
            hdec: 0x04,
            vdec: 0x03,
        },
        ModeSpec {
            label: "mode_720p30",
            w: 1280,
            h: 720,
            f006: 0x0C,
            d145: 0x04,
            d148: 0x62,
            frac: 0x07_40DA,
            htot: 1641,
            vtot: 750,
            hsync: 40,
            vsync: 5,
            win: [130, 1410, 15, 735, 0, 0],
            hdec: 0x08,
            vdec: 0x00,
        },
    ];
    for ms in &mode_specs {
        check_mode_regs(res.snapshot(ms.label)?, ms)?;
    }

    ensure!(ep7_updates[0].param == 1, "ep7_updates[0] param != 1");
    ensure!(
        u32_le(&ep7_updates[0].trb0, 12) == 0x0000_0011,
        "ep7_updates[0] trb0 ctrl mismatch"
    );
    ensure!(
        u32_le(&ep7_updates[0].trb1, 12) == 0x0000_0811,
        "ep7_updates[0] trb1 ctrl mismatch"
    );
    ensure!(ep7_updates[1].param == 1, "ep7_updates[1] param != 1");
    ensure!(
        u32_le(&ep7_updates[1].trb0, 12) == 0x0000_0011,
        "ep7_updates[1] trb0 ctrl mismatch"
    );
    ensure!(
        u32_le(&ep7_updates[1].trb1, 12) == 0x0000_0011,
        "ep7_updates[1] trb1 ctrl mismatch"
    );

    for (pname, _cs, reg, exp_vals) in &pu_axes {
        ensure!(
            expect_data(&res, &format!("pu_{pname}_min"))? == [0, 0],
            "PU min mismatch"
        );
        ensure!(
            expect_data(&res, &format!("pu_{pname}_max"))? == [100, 0],
            "PU max mismatch"
        );
        ensure!(
            expect_data(&res, &format!("pu_{pname}_res"))? == [1, 0],
            "PU res mismatch"
        );
        ensure!(
            expect_data(&res, &format!("pu_{pname}_def"))? == [50, 0],
            "PU def mismatch"
        );
        ensure!(
            expect_data(&res, &format!("pu_{pname}_len"))? == [2, 0],
            "PU len mismatch"
        );
        ensure!(
            expect_data(&res, &format!("pu_{pname}_info"))? == [3],
            "PU info mismatch"
        );
        for (&v, &exp_reg) in pu_pts.iter().zip(exp_vals.iter()) {
            expect_ok(&res, &format!("pu_{pname}_set_{v}"))?;
            ensure!(
                expect_data(&res, &format!("pu_{pname}_get_{v}"))? == v.to_le_bytes(),
                "PU {pname}({v}) get mismatch"
            );
            let got_reg = res.snapshot(&format!("pu_{pname}_{v}"))?.x[*reg];
            ensure!(
                got_reg == exp_reg,
                "PU {pname}({v}) reg 0x{reg:04X}=0x{got_reg:02X} want 0x{exp_reg:02X}"
            );
        }
    }

    ensure!(
        expect_data(&res, "pu_shp_min")? == [0, 0],
        "PU sharpness min mismatch"
    );
    ensure!(
        expect_data(&res, "pu_shp_max")? == [1, 0],
        "PU sharpness max mismatch"
    );
    ensure!(
        expect_data(&res, "pu_shp_res")? == [1, 0],
        "PU sharpness res mismatch"
    );
    ensure!(
        expect_data(&res, "pu_shp_def")? == [0, 0],
        "PU sharpness def mismatch"
    );
    ensure!(
        expect_data(&res, "pu_shp_len")? == [2, 0],
        "PU sharpness len mismatch"
    );
    ensure!(
        expect_data(&res, "pu_shp_info")? == [3],
        "PU sharpness info mismatch"
    );
    expect_ok(&res, "pu_shp_set_1")?;
    ensure!(
        expect_data(&res, "pu_shp_get_1")? == [1, 0],
        "PU sharpness get(1) mismatch"
    );
    ensure!(
        (res.snapshot("pu_shp_1")?.x[0xF6B0] & 0x01) == 0x01,
        "PU sharpness SET_CUR 1 did not set REG_SHARPNESS[0]"
    );
    expect_ok(&res, "pu_shp_set_0")?;
    ensure!(
        expect_data(&res, "pu_shp_get_0")? == [0, 0],
        "PU sharpness get(0) mismatch"
    );
    ensure!(
        (res.snapshot("pu_shp_0")?.x[0xF6B0] & 0x01) == 0x00,
        "PU sharpness SET_CUR 0 did not clear REG_SHARPNESS[0]"
    );
    expect_stall(&res, "pu_shp_oor_2")?;
    ensure!(
        expect_data(&res, "vc_err_shp_oor")? == [0x04],
        "PU sharpness OOR error code mismatch"
    );

    expect_stall(&res, "vc_bad_unit")?;
    ensure!(
        expect_data(&res, "vc_err_unit")? == [0x05],
        "vc_err_unit mismatch"
    );
    ensure!(
        expect_data(&res, "vc_err_unit_clr")? == [0x00],
        "vc_err_unit_clr mismatch"
    );
    expect_stall(&res, "vc_bad_pu_cs")?;
    ensure!(
        expect_data(&res, "vc_err_pu_cs")? == [0x06],
        "vc_err_pu_cs mismatch"
    );
    expect_stall(&res, "vc_bad_it_cs")?;
    ensure!(
        expect_data(&res, "vc_err_it_cs")? == [0x06],
        "vc_err_it_cs mismatch"
    );
    expect_stall(&res, "pu_oor_101")?;
    ensure!(
        expect_data(&res, "vc_err_oor1")? == [0x04],
        "vc_err_oor1 mismatch"
    );
    expect_stall(&res, "pu_oor_ffff")?;
    ensure!(
        expect_data(&res, "vc_err_oor2")? == [0x04],
        "vc_err_oor2 mismatch"
    );
    let snap_oor = res.snapshot("after_pu_oor")?;
    ensure!(
        snap_oor.x[0xF6C0] == 0x00 && snap_oor.x[0xF6C1] == 0x80,
        "PU OOR modified VEHC registers"
    );
    expect_stall(&res, "vc_err_set_stall")?;
    ensure!(
        expect_data(&res, "vc_err_inv_req")? == [0x07],
        "vc_err_inv_req mismatch"
    );

    ensure!(
        expect_data(&res, "g_b5_1fc0")? == [0xB5, 0x1F, 0xC0, 0x22, 26, 11, 24, 0x00],
        "g_b5_1fc0 mismatch"
    );
    let c5 = expect_data(&res, "g_c5_p2")?;
    ensure!(
        c5[..2] == [0xC5, 0xA0] && (c5[2] & 0x04) == 0x04,
        "g_c5_p2 mismatch"
    );
    ensure!(
        expect_data(&res, "g_f4")? == [0xF4, 0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00],
        "g_f4 mismatch"
    );
    ensure!(
        expect_data(&res, "g_f5_fc40")? == &flash_bytes[0xFC40..0xFC48],
        "g_f5_fc40 mismatch"
    );
    ensure!(
        expect_data(&res, "g_fd")?[..3] == [0xFD, 0xFD, 0x00],
        "g_fd mismatch"
    );
    let neg_start_ic = res.first("g_fd")?.icount;
    let neg_spim: Vec<_> = res
        .model
        .spim_data_writes
        .iter()
        .filter(|&&(ic, _)| ic > neg_start_ic)
        .collect();
    ensure!(
        neg_spim.is_empty(),
        "Profile A negative window touched SFR 0xC9: {neg_spim:?}"
    );

    let mut blank_flash = flash_bytes.to_vec();
    blank_flash[0x04..0x08].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
    blank_flash[0xFC40..0xFC48].fill(0xFF);
    let blank_res = run_profile(
        code,
        &blank_flash,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        ],
        ProfileOptions::v2(4),
    )?;
    ensure!(
        expect_data(&blank_res, "dev")?[8..12] == [0x34, 0x12, 0x78, 0x56],
        "blank flash VID/PID override mismatch"
    );
    ensure!(
        expect_data(&blank_res, "str3")? == utf16_desc("20210623"),
        "blank flash fallback serial mismatch"
    );

    println!(
        "PASS Suite 2 (Profile A Normal SS, poisoned XRAM): UVC+5 modes+PU 4x5+errors+HID+SPI=OK, max_SP=0x{:02X}",
        res.max_sp
    );
    Ok(res)
}

fn suite3_profile_b_hs(code: &[u8], flash_bytes: &[u8]) -> Result<(), EmuError> {
    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_address",
            [0x00, 0x05, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("cfg", gd(2, 0, 1024, 0)),
        HostStep::control_in("dev_qual", gd(6, 0, 10, 0)),
        HostStep::control_in("other_spd", gd(7, 0, 1024, 0)),
        HostStep::control_in("bos_stall", gd(15, 0, 22, 0)),
        HostStep::control_in("str3_hs", gd(3, 3, 255, 0x0409)),
        HostStep::control_in(
            "set_config",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "hid_desc_hs",
            [0x81, 0x06, 0x00, 0x21, 0x04, 0x00, 0x09, 0x00],
        ),
        HostStep::control_out(
            "set_sel_hs_stall",
            [0x00, 0x30, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00],
            vec![0u8; 6],
        ),
        HostStep::control_in(
            "set_isoch_hs_stall",
            [0x00, 0x31, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "func_susp_hs_stall",
            [0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("vs_probe_def_hs", uvc_get(0x87, 1, 0, 1, 26, 0)),
        uvc_set_step(
            "vs_probe_1080p60_req",
            1,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ),
        HostStep::control_in("vs_probe_1080p_got", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step(
            "vs_probe_480p60_req",
            1,
            0,
            1,
            &make_vs_probe(1, 3, 166_666, 0),
        ),
        HostStep::control_in("vs_probe_480p_got", uvc_get(0x81, 1, 0, 1, 26, 0)),
        uvc_set_step("vs_probe_hs_over65", 1, 0, 1, &[0u8; 65]),
        HostStep::control_in("vs_err_hs_over65", uvc_get(0x81, 6, 0, 1, 1, 0)),
        hid_set_step("s_b5", 0x0300, 4, &[0xB5, 0x1F, 0xC0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5", hid_get(0x0300, 4, 8)),
    ];
    let res = run_profile(code, flash_bytes, script, ProfileOptions::v2(0))?;

    let exp_hs = cfg_desc_v2(&CFG_DESC_M1_HS, code_has_uvc_xu(code));
    ensure!(
        expect_data(&res, "dev")? == DEV_DESC_M1_HS,
        "HS dev mismatch"
    );
    ensure!(
        expect_data(&res, "cfg")? == exp_hs.as_slice(),
        "HS cfg mismatch"
    );
    ensure!(
        expect_data(&res, "dev_qual")? == DEV_QUAL_DESC_M1,
        "dev_qual mismatch"
    );
    let mut exp_other = exp_hs;
    exp_other[1] = 0x07;
    ensure!(
        expect_data(&res, "other_spd")? == exp_other.as_slice(),
        "other_spd mismatch"
    );
    expect_stall(&res, "bos_stall")?;
    expect_stall(&res, "set_sel_hs_stall")?;
    expect_stall(&res, "set_isoch_hs_stall")?;
    expect_stall(&res, "func_susp_hs_stall")?;
    ensure!(
        expect_data(&res, "hid_desc_hs")? == &exp_other[exp_other.len() - 16..exp_other.len() - 7],
        "HS HID_DT_HID mismatch"
    );
    ensure!(
        expect_data(&res, "str3_hs")? == utf16_desc("87654321"),
        "HS reversed serial mismatch"
    );
    ensure!(
        u32_le(expect_data(&res, "vs_probe_def_hs")?, 4) == 2_000_000,
        "HS default interval mismatch"
    );
    ensure!(
        u32_le(expect_data(&res, "vs_probe_1080p_got")?, 4) == 2_000_000,
        "HS 1080p snapped interval mismatch"
    );
    ensure!(
        u32_le(expect_data(&res, "vs_probe_480p_got")?, 4) == 333_333,
        "HS 480p interval mismatch"
    );
    expect_stall(&res, "vs_probe_hs_over65")?;
    ensure!(
        expect_data(&res, "vs_err_hs_over65")? == [0x04],
        "HS over65 err mismatch"
    );
    ensure!(
        expect_data(&res, "g_b5")? == [0xB5, 0x1F, 0xC0, 0x22, 26, 11, 24, 0x00],
        "HS HID peek mismatch"
    );

    let ep7_cfgs: Vec<_> = res.model.ep7_cmds.iter().filter(|c| c.op == 1).collect();
    ensure!(
        !ep7_cfgs.is_empty() && ep7_cfgs[0].par0 == 0x0006_1004 && ep7_cfgs[0].par1 == 0x0E00_0200,
        "HS EP7 SETEPCONFIG mismatch"
    );

    println!(
        "PASS Suite 3 (Profile B Normal HS, speed=0, poisoned XRAM): 289B cfg+DMA other_spd+EP7 HS+snapping=OK, max_SP=0x{:02X}",
        res.max_sp
    );
    Ok(())
}

fn suite4_profile_c_recovery(code: &[u8], flash_bytes: &[u8]) -> Result<(), EmuError> {
    let mut rec_flash = flash_bytes.to_vec();
    rec_flash[0x04..0x08].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);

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
        HostStep::control_in(
            "set_address",
            [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("cfg", gd(2, 0, 64, 0)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in(
            "set_config",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::snapshot("rec_enter"),
        HostStep::control_in(
            "hid_desc_0",
            [0x81, 0x06, 0x00, 0x21, 0x00, 0x00, 0x09, 0x00],
        ),
        HostStep::control_in(
            "hid_rdesc_0",
            [0x81, 0x06, 0x00, 0x22, 0x00, 0x00, 54, 0x00],
        ),
        HostStep::control_in("uvc_probe_stall", uvc_get(0x81, 1, 0, 1, 26, 0)),
        hid_set_step("s_b5", 0x0301, 0, &[1, 0xB5, 0x1F, 0xC0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5_1", hid_get(0x0301, 0, 9)),
        HostStep::control_in("g_b5_2", hid_get(0x0301, 0, 9)),
        hid_set_step("s_f4", 0x0301, 0, &[1, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_f4", hid_get(0x0301, 0, 9)),
        hid_set_step("s_f5", 0x0301, 0, &[1, 0xF5, 0x00, 0xFC, 0x40, 0, 0, 0, 0]),
        HostStep::control_in("g_f5", hid_get(0x0301, 0, 9)),
        hid_set_step("s_fd", 0x0301, 0, &[1, 0xFD, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_fd", hid_get(0x0301, 0, 9)),
        hid_set_step(
            "neg_r0300_set",
            0x0300,
            0,
            &[0xB5, 0x1F, 0xC0, 0, 0, 0, 0, 0],
        ),
        hid_set_step(
            "neg_bad_rid",
            0x0301,
            0,
            &[2, 0xB5, 0x1F, 0xC0, 0, 0, 0, 0, 0],
        ),
        hid_set_step("neg_op_f0", 0x0301, 0, &[1, 0xF0, 0, 0, 0, 0xAA, 0, 0, 0]),
        HostStep::wait(60_000),
    ];

    let res = run_flash_profile(code, &rec_flash, script, false, 0x7F02, 4, 0xFD, 60_000_000)?;
    let ic_rec = res.snapshot("rec_enter")?.ic;

    ensure!(
        expect_data(&res, "dev_boot")?[8..12] == [0x34, 0x12, 0x78, 0x56],
        "P2.1==0 failed to boot normal mode"
    );
    ensure!(
        expect_data(&res, "dev")?
            == [
                0x12, 0x01, 0x20, 0x03, 0x00, 0x00, 0x00, 0x09, 0x5F, 0x34, 0x01, 0x00, 0x00, 0x31,
                0x01, 0x02, 0x03, 0x01
            ],
        "345f:0001 dev desc mismatch"
    );
    ensure!(
        expect_data(&res, "cfg")? == CFG_DESC_RECOVERY_SS,
        "recovery cfg mismatch"
    );
    ensure!(
        expect_data(&res, "str2")? == utf16_desc("MS2131 Recovery"),
        "recovery str2 mismatch"
    );
    ensure!(
        expect_data(&res, "str3")? == utf16_desc("00000001"),
        "recovery str3 mismatch"
    );
    ensure!(
        expect_data(&res, "hid_desc_0")? == &CFG_DESC_RECOVERY_SS[18..27],
        "recovery hid_desc_0 mismatch"
    );
    ensure!(
        expect_data(&res, "hid_rdesc_0")? == HID_REPORT_VS,
        "recovery hid_rdesc_0 mismatch"
    );
    expect_stall(&res, "uvc_probe_stall")?;
    let exp_b5 = [0x01, 0xB5, 0x1F, 0xC0, 0x22, 26, 11, 24, 0x00];
    ensure!(
        expect_data(&res, "g_b5_1")? == exp_b5 && expect_data(&res, "g_b5_2")? == exp_b5,
        "recovery g_b5 mismatch"
    );
    ensure!(
        expect_data(&res, "g_f4")? == [0x01, 0xF4, 0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00],
        "recovery g_f4 mismatch"
    );
    let mut exp_f5 = vec![0x01];
    exp_f5.extend_from_slice(&rec_flash[0xFC40..0xFC48]);
    ensure!(
        expect_data(&res, "g_f5")? == exp_f5.as_slice(),
        "recovery g_f5 mismatch"
    );
    expect_stall(&res, "neg_r0300_set")?;
    expect_stall(&res, "neg_bad_rid")?;

    let neg_start_ic = res.first("g_fd")?.icount;
    let neg_spim: Vec<_> = res
        .model
        .spim_data_writes
        .iter()
        .filter(|&&(ic, _)| ic > neg_start_ic)
        .collect();
    ensure!(neg_spim.is_empty(), "recovery negative window touched SPI");

    let bad_video_writes: Vec<_> = res
        .model
        .xdata_writes
        .iter()
        .filter(|&&(ic, ad, _)| {
            ic > ic_rec
                && ((0xD120..=0xD156).contains(&ad)
                    || ((0xF120..=0xF12F).contains(&ad) && ad != 0xF12A)
                    || (0xF600..=0xF6FF).contains(&ad))
        })
        .take(10)
        .collect();
    ensure!(
        bad_video_writes.is_empty(),
        "HID-only mode touched video registers: {bad_video_writes:?}"
    );
    let bad_ep7_cmds: Vec<_> = res
        .model
        .ep7_cmds
        .iter()
        .filter(|c| c.ic > ic_rec && c.op != 2)
        .collect();
    ensure!(
        bad_ep7_cmds.is_empty(),
        "HID-only mode configured/started EP 7: {} cmds",
        bad_ep7_cmds.len()
    );

    println!(
        "PASS Suite 4 (Profile C P2.1==0 normal + 0xFC->345f:0001): 0 video/PLL2/FracPLL/EP7 writes, max_SP=0x{:02X}",
        res.max_sp
    );
    Ok(())
}

fn suite5_stress_and_hold_stream(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    let mut script_5a = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in(
            "set_if1_bad_alt",
            [0x01, 0x0B, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00],
        ),
    ];
    let cycle_modes: [(u8, u8, u32); 4] = [
        (1, 1, 166_666),
        (2, 1, 166_666),
        (2, 2, 166_666),
        (1, 3, 166_666),
    ];
    for i in 0..10usize {
        let (fmt, frame, iv) = cycle_modes[i % cycle_modes.len()];
        script_5a.push(uvc_set_step(
            &format!("c{i}_commit"),
            2,
            0,
            1,
            &make_vs_probe(fmt, frame, iv, 0),
        ));
        script_5a.push(HostStep::ep7_in(650_000));
        script_5a.push(HostStep::snapshot(format!("c{i}_on")));
        if i % 2 == 1 {
            script_5a.push(HostStep::control_in(
                format!("c{i}_set_if0"),
                [0x01, 0x0B, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00],
            ));
            script_5a.push(HostStep::snapshot(format!("c{i}_after_if0")));
        }
        script_5a.push(HostStep::control_in(
            format!("c{i}_clr_halt"),
            [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00],
        ));
        script_5a.push(HostStep::wait(80_000));
        script_5a.push(HostStep::snapshot(format!("c{i}_off")));
    }

    script_5a.extend([
        uvc_set_step("pre_rst_commit", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::ep7_in(650_000),
        HostStep::snapshot("pre_usbrst_on"),
        HostStep::usbrst(150_000),
        HostStep::snapshot("post_usbrst"),
        HostStep::control_in("post_rst_dev", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "post_rst_addr",
            [0x00, 0x05, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "post_rst_cfg1",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        uvc_set_step("post_rst_commit", 2, 0, 1, &make_vs_probe(1, 2, 166_666, 0)),
        HostStep::ep7_in(650_000),
        HostStep::snapshot("post_rst_streaming"),
    ]);

    let mut opts_5a = ProfileOptions::v2(4);
    opts_5a.max_insns = Some(30_000_000);
    let res_5a = run_profile(code, flash_bytes, script_5a, opts_5a)?;
    expect_stall(&res_5a, "set_if1_bad_alt")?;

    for i in 0..10usize {
        let on = res_5a.snapshot(&format!("c{i}_on"))?;
        let off = res_5a.snapshot(&format!("c{i}_off"))?;
        ensure!(
            on.x[0xF007] == 0x03 && on.x[0xF120] == 0x89,
            "cycle {i} failed STREAMON"
        );
        ensure!(
            off.x[0xF007] == 0x00 && off.x[0xF120] == 0x80,
            "cycle {i} failed STREAMOFF"
        );
        ensure!(
            (off.x[0xF04C] & 0x03) == 0x00 && off.x[0xF820] == 0x00,
            "cycle {i} stop left MJPEG mux/encoder armed: F04C=0x{:02X} F820=0x{:02X}",
            off.x[0xF04C],
            off.x[0xF820]
        );
        ensure!(
            (off.x[0xD120] & 0x11) == 0x00,
            "cycle {i} PLL2 not powered off"
        );
        ensure!(
            (off.x[0xD140] & 0x07) == 0x07,
            "cycle {i} FracPLL not disabled"
        );
        ensure!(
            off.bm_hdr_a == 0x0000_8C0C && off.bm_hdr_b == 0x0000_8C0C,
            "cycle {i} CLEAR_FEATURE(HALT) missing 0x8C0C header"
        );
        if i % 2 == 1 {
            let if0 = res_5a.snapshot(&format!("c{i}_after_if0"))?;
            expect_ok(&res_5a, &format!("c{i}_set_if0"))?;
            ensure!(
                if0.ep7_cmd_count == on.ep7_cmd_count,
                "cycle {i} SET_INTERFACE(1,0) emitted EP7 commands on bulk UVC"
            );
            ensure!(
                if0.x[0xF120] == 0x89 && if0.x[0xF007] == 0x03,
                "cycle {i} SET_INTERFACE(1,0) disrupted stream"
            );
        }
    }

    let m5a = &res_5a.model;
    let ep7_ends_5a: Vec<_> = m5a.ep7_cmds.iter().filter(|c| c.op == 8).collect();
    ensure!(
        ep7_ends_5a.len() >= 10,
        "fewer than 10 EP7 ENDTRANSFER cmds"
    );
    let mut exp_link = [0u8; 16];
    exp_link[0..4].copy_from_slice(&0xF920u32.to_le_bytes());
    exp_link[12..16].copy_from_slice(&0x0000_0081u32.to_le_bytes());
    for c_end in &ep7_ends_5a {
        ensure!(
            c_end.iso_ctl == 0x89 && c_end.iso_pkt == 0x00,
            "EP7 ENDTRANSFER must precede streamer flush: ISO_CTL=0x{:02X} ISO_PKT=0x{:02X}",
            c_end.iso_ctl,
            c_end.iso_pkt
        );
        let pkt80 = m5a
            .iso_pkt_writes
            .iter()
            .find(|&&(ic, v)| ic > c_end.ic && v == 0x80)
            .map(|&(ic, _)| ic);
        let ctl80 = m5a
            .iso_ctl_writes
            .iter()
            .find(|&&(ic, v)| ic > c_end.ic && v == 0x80)
            .map(|&(ic, _)| ic);
        ensure!(
            matches!((pkt80, ctl80), (Some(p), Some(c)) if p < c),
            "missing post-ENDTRANSFER ISO_PKT_SIZE16=0x80 -> ISO_CTL=0x80 order after ic={}",
            c_end.ic
        );
    }
    let ep7_restarts_5a: Vec<_> = m5a
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 6 && c.trb0 != [0u8; 16])
        .collect();
    ensure!(ep7_restarts_5a.len() >= 10, "fewer than 10 EP7 restarts");
    for c_st in &ep7_restarts_5a {
        ensure!(
            c_st.link == exp_link,
            "EP7 STARTTRANSFER missing LINK_TRB: {:02X?}",
            c_st.link
        );
    }

    let pre_rst = res_5a.snapshot("pre_usbrst_on")?;
    let post_rst = res_5a.snapshot("post_usbrst")?;
    let post_stream = res_5a.snapshot("post_rst_streaming")?;
    ensure!(
        pre_rst.x[0xF007] == 0x03 && pre_rst.x[0xF120] == 0x89,
        "pre_usbrst_on not streaming"
    );
    ensure!(
        post_rst.x[0xF007] == 0x00 && post_rst.x[0xF120] == 0x80 && post_rst.x[0xF12A] == 0x80,
        "post_usbrst streamer not stopped"
    );
    ensure!(
        (post_rst.dalepena & 0x80) == 0,
        "EP 7 still in DALEPENA after USBRST"
    );
    ensure!(
        expect_data(&res_5a, "post_rst_dev")? == DEV_DESC_M1_SS,
        "post_rst_dev mismatch"
    );
    ensure!(
        post_stream.x[0xF007] == 0x03 && post_stream.x[0xF120] == 0x89,
        "post_rst_streaming not active"
    );

    let nosig_addr = *syms
        .get("_nosig_mode")
        .ok_or_else(|| EmuError::Assertion("missing _nosig_mode in map".into()))?
        as u16;
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present in map".into()))?
        as u16;

    let script_5b = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::poke_xram(nosig_addr, 1),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in(
            "halt_ep83_hold",
            [0x02, 0x03, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "halt_ep84_hold",
            [0x02, 0x03, 0x00, 0x00, 0x84, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "st_ep83_halted",
            [0x82, 0x00, 0x00, 0x00, 0x83, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "st_ep84_halted",
            [0x82, 0x00, 0x00, 0x00, 0x84, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "set_cfg1_dup",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "get_st_ep83",
            [0x82, 0x00, 0x00, 0x00, 0x83, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_st_ep84",
            [0x82, 0x00, 0x00, 0x00, 0x84, 0x00, 0x02, 0x00],
        ),
        uvc_set_step("vs_probe_set", 1, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        uvc_set_step(
            "vs_commit_1080p60",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ),
        uvc_set_step("pu_brt_75", 0x02, 2, 0, &75u16.to_le_bytes()),
        HostStep::wait(80_000),
        HostStep::snapshot("hold_idle"),
        HostStep::poke_xram(sig_addr, 1),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("hold_resumed"),
        HostStep::poke_xram(sig_addr, 0),
        HostStep::wait(100_000),
        HostStep::snapshot("hold_stopped"),
        HostStep::poke_xram(nosig_addr, 0),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("colorbar_resumed"),
    ];
    let mut opts_5b = ProfileOptions::v2(4);
    opts_5b.max_insns = Some(15_000_000);
    let res_5b = run_profile(code, flash_bytes, script_5b, opts_5b)?;

    expect_ok(&res_5b, "set_cfg1")?;
    expect_ok(&res_5b, "set_cfg1_dup")?;
    ensure!(
        expect_data(&res_5b, "st_ep83_halted")? == [0x01, 0x00]
            && expect_data(&res_5b, "st_ep84_halted")? == [0x01, 0x00],
        "EP83/EP84 not halted"
    );
    ensure!(
        expect_data(&res_5b, "get_st_ep83")? == [0x00, 0x00]
            && expect_data(&res_5b, "get_st_ep84")? == [0x00, 0x00],
        "duplicate SET_CONFIGURATION(1) did not clear halt"
    );
    expect_ok(&res_5b, "vs_probe_set")?;
    expect_ok(&res_5b, "vs_commit_1080p60")?;
    expect_ok(&res_5b, "pu_brt_75")?;

    let hold_idle = res_5b.snapshot("hold_idle")?;
    ensure!(
        (hold_idle.dalepena & 0x80) == 0x80,
        "EP 7 not enabled in HOLD_STREAM"
    );
    ensure!(
        hold_idle.x[0xF120] == 0x80 && hold_idle.x[0xF12A] == 0x80,
        "HOLD_STREAM streamer active"
    );
    ensure!(
        hold_idle.iso_ctl_writes.iter().all(|&(_, v)| v != 0x89),
        "0xF120 written 0x89 in HOLD_STREAM!"
    );
    ensure!(
        hold_idle.x[0xF007] == 0x00 && hold_idle.x[0xF04C] == 0x00,
        "HOLD_STREAM F007/F04C non-zero"
    );
    ensure!(
        hold_idle.x[0xF04D] == 0x00 && (hold_idle.x[0xF050] & 0x01) == 0x00,
        "HOLD_STREAM F04D/F050 active"
    );
    ensure!(
        (hold_idle.x[0xD120] & 0x11) == 0x00 && (hold_idle.x[0xD140] & 0x07) == 0x07,
        "HOLD_STREAM PLL2/FracPLL enabled"
    );
    ensure!(
        hold_idle.x[0xF6C0] == 0x40,
        "PU SET_CUR did not apply in HOLD_STREAM"
    );
    let starts_before_resume = res_5b.model.ep7_cmds[..hold_idle.ep7_cmd_count]
        .iter()
        .filter(|c| c.op == 6)
        .count();
    ensure!(
        starts_before_resume == 0,
        "HOLD_STREAM queued STARTTRANSFER ({starts_before_resume})"
    );

    let hold_resumed = res_5b.snapshot("hold_resumed")?;
    ensure!(
        hold_resumed.x[0xF120] == 0x89 && hold_resumed.x[0xF007] == 0x03,
        "hold_resumed failed"
    );
    ensure!(
        r16(&hold_resumed.x[..], 0xF622) == 2370 && hold_resumed.x[0xF006] == 0x02,
        "hold_resumed OTG/F006 mismatch"
    );

    let hold_stopped = res_5b.snapshot("hold_stopped")?;
    ensure!(
        hold_stopped.x[0xF120] == 0x80
            && hold_stopped.x[0xF12A] == 0x80
            && hold_stopped.x[0xF007] == 0x00,
        "hold_stopped did not stop stream"
    );
    let ends_in_hold = res_5b.model.ep7_cmds
        [hold_resumed.ep7_cmd_count..hold_stopped.ep7_cmd_count]
        .iter()
        .filter(|c| c.op == 8)
        .count();
    ensure!(
        ends_in_hold >= 1,
        "missing ENDTRANSFER on want_stream 1 -> 0"
    );

    let cb_resumed = res_5b.snapshot("colorbar_resumed")?;
    ensure!(
        cb_resumed.x[0xF120] == 0x89 && cb_resumed.x[0xF007] == 0x03,
        "colorbar_resumed failed"
    );

    let script_5c = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in(
            "set_cfg_1",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "halt_ep00",
            [0x02, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("clr_ep00", [0x02, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in(
            "halt_ep80",
            [0x02, 0x03, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("clr_ep80", [0x02, 0x01, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_u1", [0x00, 0x03, 48, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_u2", [0x00, 0x03, 49, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in(
            "get_st_u12",
            [0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_0_ep9",
            [0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_1_re",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "get_st_recfg",
            [0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
        ),
    ];
    let mut opts_5c = ProfileOptions::v2(4);
    opts_5c.cfg.ep9_poison_ec00 = true;
    opts_5c.cfg.ep9_stale_on_step = Some("set_cfg_0_ep9".into());
    opts_5c.max_insns = Some(10_000_000);
    let res_5c = run_profile(code, flash_bytes, script_5c, opts_5c)?;

    expect_stall(&res_5c, "halt_ep00")?;
    expect_ok(&res_5c, "clr_ep00")?;
    expect_stall(&res_5c, "halt_ep80")?;
    expect_ok(&res_5c, "clr_ep80")?;
    let ep1_setstall = res_5c
        .model
        .depcmd
        .iter()
        .filter(|d| d.1 == 1 && (d.2 & 0xF) == 4)
        .count();
    ensure!(ep1_setstall == 0, "EP1 SETSTALL emitted: {ep1_setstall}");
    ensure!(
        expect_data(&res_5c, "get_st_u12")? == [0x0C, 0x00]
            && expect_data(&res_5c, "get_st_recfg")? == [0x00, 0x00],
        "U1/U2 status mismatch"
    );
    let bad_dctl = res_5c
        .model
        .dctl_writes
        .iter()
        .filter(|&&(_, v)| (v & ((1 << 10) | (1 << 12))) != 0)
        .count();
    ensure!(bad_dctl == 0, "DCTL enabled U1/U2 bits");
    let ep9_cfg_cnt = res_5c
        .model
        .ep9_cmds
        .iter()
        .filter(|c| c.op == 1 && ((c.par1 >> 16) & 0xFF) == 7)
        .count();
    let ep9_start_cnt = res_5c
        .model
        .ep9_cmds
        .iter()
        .filter(|c| c.op == 6 || c.op == 7)
        .count();
    ensure!(
        ep9_cfg_cnt == 2 && ep9_start_cnt == 0 && (res_5c.model.rega_c720_dalepena & (1 << 9)) != 0,
        "EP9 must run SETEPCONFIG(bInterval_m1=7)+DALEPENA without unsolicited START/UPDATETRANSFER (cfg={ep9_cfg_cnt}, start={ep9_start_cnt}, dalepena=0x{:08X})",
        res_5c.model.rega_c720_dalepena
    );

    let script_5d = vec![
        HostStep::control_in("aborted_dev", gd(1, 0, 18, 0)),
        HostStep::control_in("dev_after_mid_rst", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_after_rst",
            [0x00, 0x05, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("cfg_after_rst", gd(2, 0, 1024, 0)),
    ];
    let mut opts_5d = ProfileOptions::v2(4);
    opts_5d.cfg.mid_data_reset_step = Some("aborted_dev".into());
    opts_5d.max_insns = Some(6_000_000);
    let res_5d = run_profile(code, flash_bytes, script_5d, opts_5d)?;
    ensure!(
        res_5d.model.aborted_once
            && res_5d.first("aborted_dev")?.outcome == StepOutcome::Note("ABORTED_BY_RST".into()),
        "mid-EP0 DATA USBRST did not abort"
    );
    ensure!(
        res_5d.model.setup_trb == Some(0xF800),
        "setup_trb != 0xF800 after mid-data reset"
    );
    let exp_ss = cfg_desc_v2(&CFG_DESC_M1_SS, code_has_uvc_xu(code));
    ensure!(
        expect_data(&res_5d, "dev_after_mid_rst")? == DEV_DESC_M1_SS
            && expect_data(&res_5d, "cfg_after_rst")? == exp_ss.as_slice(),
        "post-mid-data-reset descriptors mismatch"
    );

    let max_sp = res_5a
        .max_sp
        .max(res_5b.max_sp)
        .max(res_5c.max_sp)
        .max(res_5d.max_sp);
    println!(
        "PASS Suite 5 (S-FMT-500 10x STREAMON/OFF + mid-stream USBRST + HOLD_STREAM diff + DWC3 edge): max_SP=0x{max_sp:02X}"
    );
    Ok(())
}

const GOLDEN_MODE_REGS: [(&str, &[(usize, u8)]); 5] = [
    (
        "mode_1080p60",
        &[
            (0xF006, 0x02),
            (0xD145, 0x01),
            (0xD148, 0x35),
            (0xD149, 0x55),
            (0xD14A, 0x55),
            (0xD14B, 0x05),
            (0xF622, 0x42),
            (0xF623, 0x09),
            (0xF624, 0x65),
            (0xF625, 0x04),
            (0xF626, 0x2C),
            (0xF627, 0x00),
            (0xF628, 0x05),
            (0xF629, 0x00),
            (0xF62E, 0x60),
            (0xF62F, 0x00),
            (0xF630, 0xE0),
            (0xF631, 0x07),
            (0xF632, 0x14),
            (0xF633, 0x00),
            (0xF634, 0x4C),
            (0xF635, 0x04),
            (0xF636, 0x00),
            (0xF637, 0x00),
            (0xF638, 0x00),
            (0xF639, 0x00),
            (0xF63A, 0x60),
            (0xF63B, 0x00),
            (0xF63C, 0xE0),
            (0xF63D, 0x07),
            (0xF63E, 0x14),
            (0xF63F, 0x00),
            (0xF640, 0x4C),
            (0xF641, 0x04),
            (0xF642, 0x00),
            (0xF643, 0x00),
            (0xF644, 0x00),
            (0xF645, 0x00),
            (0xF646, 0x60),
            (0xF647, 0x00),
            (0xF648, 0xE0),
            (0xF649, 0x07),
            (0xF64A, 0x14),
            (0xF64B, 0x00),
            (0xF64C, 0x4C),
            (0xF64D, 0x04),
            (0xF64E, 0x00),
            (0xF64F, 0x00),
            (0xF650, 0x00),
            (0xF651, 0x00),
            (0xF604, 0x80),
            (0xF605, 0x07),
            (0xF606, 0x80),
            (0xF607, 0x07),
            (0xF609, 0x03),
            (0xF60C, 0x38),
            (0xF60D, 0x04),
            (0xF60E, 0x38),
            (0xF60F, 0x04),
            (0xF65B, 0x00),
            (0xF65C, 0x10),
            (0xF65D, 0x00),
            (0xF65E, 0x10),
            (0xF660, 0x80),
            (0xF661, 0x07),
            (0xF662, 0x38),
            (0xF663, 0x04),
        ],
    ),
    (
        "mode_480p60",
        &[
            (0xF006, 0x12),
            (0xD145, 0x04),
            (0xD148, 0x43),
            (0xD149, 0x8F),
            (0xD14A, 0xC2),
            (0xD14B, 0x05),
            (0xF622, 0x22),
            (0xF623, 0x03),
            (0xF624, 0x0D),
            (0xF625, 0x02),
            (0xF626, 0x60),
            (0xF627, 0x00),
            (0xF628, 0x02),
            (0xF629, 0x00),
            (0xF62E, 0x40),
            (0xF62F, 0x00),
            (0xF630, 0xC0),
            (0xF631, 0x02),
            (0xF632, 0x14),
            (0xF633, 0x00),
            (0xF634, 0xF4),
            (0xF635, 0x01),
            (0xF636, 0x00),
            (0xF637, 0x00),
            (0xF638, 0x00),
            (0xF639, 0x00),
            (0xF63A, 0x40),
            (0xF63B, 0x00),
            (0xF63C, 0xC0),
            (0xF63D, 0x02),
            (0xF63E, 0x14),
            (0xF63F, 0x00),
            (0xF640, 0xF4),
            (0xF641, 0x01),
            (0xF642, 0x00),
            (0xF643, 0x00),
            (0xF644, 0x00),
            (0xF645, 0x00),
            (0xF646, 0x40),
            (0xF647, 0x00),
            (0xF648, 0xC0),
            (0xF649, 0x02),
            (0xF64A, 0x14),
            (0xF64B, 0x00),
            (0xF64C, 0xF4),
            (0xF64D, 0x01),
            (0xF64E, 0x00),
            (0xF64F, 0x00),
            (0xF650, 0x00),
            (0xF651, 0x00),
            (0xF604, 0x80),
            (0xF605, 0x07),
            (0xF606, 0x80),
            (0xF607, 0x02),
            (0xF609, 0x00),
            (0xF60C, 0x38),
            (0xF60D, 0x04),
            (0xF60E, 0xE0),
            (0xF60F, 0x01),
            (0xF65B, 0x00),
            (0xF65C, 0x10),
            (0xF65D, 0x00),
            (0xF65E, 0x10),
            (0xF660, 0x80),
            (0xF661, 0x02),
            (0xF662, 0xE0),
            (0xF663, 0x01),
        ],
    ),
    (
        "mode_720p60",
        &[
            (0xF006, 0x05),
            (0xD145, 0x02),
            (0xD148, 0x35),
            (0xD149, 0x55),
            (0xD14A, 0x55),
            (0xD14B, 0x05),
            (0xF622, 0xF1),
            (0xF623, 0x06),
            (0xF624, 0xEE),
            (0xF625, 0x02),
            (0xF626, 0x28),
            (0xF627, 0x00),
            (0xF628, 0x05),
            (0xF629, 0x00),
            (0xF62E, 0x82),
            (0xF62F, 0x00),
            (0xF630, 0x82),
            (0xF631, 0x05),
            (0xF632, 0x0F),
            (0xF633, 0x00),
            (0xF634, 0xDF),
            (0xF635, 0x02),
            (0xF636, 0x00),
            (0xF637, 0x00),
            (0xF638, 0x00),
            (0xF639, 0x00),
            (0xF63A, 0x82),
            (0xF63B, 0x00),
            (0xF63C, 0x82),
            (0xF63D, 0x05),
            (0xF63E, 0x0F),
            (0xF63F, 0x00),
            (0xF640, 0xDF),
            (0xF641, 0x02),
            (0xF642, 0x00),
            (0xF643, 0x00),
            (0xF644, 0x00),
            (0xF645, 0x00),
            (0xF646, 0x82),
            (0xF647, 0x00),
            (0xF648, 0x82),
            (0xF649, 0x05),
            (0xF64A, 0x0F),
            (0xF64B, 0x00),
            (0xF64C, 0xDF),
            (0xF64D, 0x02),
            (0xF64E, 0x00),
            (0xF64F, 0x00),
            (0xF650, 0x00),
            (0xF651, 0x00),
            (0xF604, 0x80),
            (0xF605, 0x07),
            (0xF606, 0x00),
            (0xF607, 0x05),
            (0xF609, 0x00),
            (0xF60C, 0x38),
            (0xF60D, 0x04),
            (0xF60E, 0xD0),
            (0xF60F, 0x02),
            (0xF65B, 0x00),
            (0xF65C, 0x10),
            (0xF65D, 0x00),
            (0xF65E, 0x10),
            (0xF660, 0x00),
            (0xF661, 0x05),
            (0xF662, 0xD0),
            (0xF663, 0x02),
        ],
    ),
    (
        "mode_1080p30",
        &[
            (0xF006, 0x05),
            (0xD145, 0x02),
            (0xD148, 0x35),
            (0xD149, 0x55),
            (0xD14A, 0x55),
            (0xD14B, 0x05),
            (0xF622, 0x42),
            (0xF623, 0x09),
            (0xF624, 0x65),
            (0xF625, 0x04),
            (0xF626, 0x2C),
            (0xF627, 0x00),
            (0xF628, 0x05),
            (0xF629, 0x00),
            (0xF62E, 0x60),
            (0xF62F, 0x00),
            (0xF630, 0xE0),
            (0xF631, 0x07),
            (0xF632, 0x14),
            (0xF633, 0x00),
            (0xF634, 0x4C),
            (0xF635, 0x04),
            (0xF636, 0x00),
            (0xF637, 0x00),
            (0xF638, 0x00),
            (0xF639, 0x00),
            (0xF63A, 0x60),
            (0xF63B, 0x00),
            (0xF63C, 0xE0),
            (0xF63D, 0x07),
            (0xF63E, 0x14),
            (0xF63F, 0x00),
            (0xF640, 0x4C),
            (0xF641, 0x04),
            (0xF642, 0x00),
            (0xF643, 0x00),
            (0xF644, 0x00),
            (0xF645, 0x00),
            (0xF646, 0x60),
            (0xF647, 0x00),
            (0xF648, 0xE0),
            (0xF649, 0x07),
            (0xF64A, 0x14),
            (0xF64B, 0x00),
            (0xF64C, 0x4C),
            (0xF64D, 0x04),
            (0xF64E, 0x00),
            (0xF64F, 0x00),
            (0xF650, 0x00),
            (0xF651, 0x00),
            (0xF604, 0x80),
            (0xF605, 0x07),
            (0xF606, 0x80),
            (0xF607, 0x07),
            (0xF609, 0x03),
            (0xF60C, 0x38),
            (0xF60D, 0x04),
            (0xF60E, 0x38),
            (0xF60F, 0x04),
            (0xF65B, 0x00),
            (0xF65C, 0x10),
            (0xF65D, 0x00),
            (0xF65E, 0x10),
            (0xF660, 0x80),
            (0xF661, 0x07),
            (0xF662, 0x38),
            (0xF663, 0x04),
        ],
    ),
    (
        "mode_720p30",
        &[
            (0xF006, 0x0C),
            (0xD145, 0x04),
            (0xD148, 0x62),
            (0xD149, 0xDA),
            (0xD14A, 0x40),
            (0xD14B, 0x07),
            (0xF622, 0x69),
            (0xF623, 0x06),
            (0xF624, 0xEE),
            (0xF625, 0x02),
            (0xF626, 0x28),
            (0xF627, 0x00),
            (0xF628, 0x05),
            (0xF629, 0x00),
            (0xF62E, 0x82),
            (0xF62F, 0x00),
            (0xF630, 0x82),
            (0xF631, 0x05),
            (0xF632, 0x0F),
            (0xF633, 0x00),
            (0xF634, 0xDF),
            (0xF635, 0x02),
            (0xF636, 0x00),
            (0xF637, 0x00),
            (0xF638, 0x00),
            (0xF639, 0x00),
            (0xF63A, 0x82),
            (0xF63B, 0x00),
            (0xF63C, 0x82),
            (0xF63D, 0x05),
            (0xF63E, 0x0F),
            (0xF63F, 0x00),
            (0xF640, 0xDF),
            (0xF641, 0x02),
            (0xF642, 0x00),
            (0xF643, 0x00),
            (0xF644, 0x00),
            (0xF645, 0x00),
            (0xF646, 0x82),
            (0xF647, 0x00),
            (0xF648, 0x82),
            (0xF649, 0x05),
            (0xF64A, 0x0F),
            (0xF64B, 0x00),
            (0xF64C, 0xDF),
            (0xF64D, 0x02),
            (0xF64E, 0x00),
            (0xF64F, 0x00),
            (0xF650, 0x00),
            (0xF651, 0x00),
            (0xF604, 0x80),
            (0xF605, 0x07),
            (0xF606, 0x00),
            (0xF607, 0x05),
            (0xF609, 0x00),
            (0xF60C, 0x38),
            (0xF60D, 0x04),
            (0xF60E, 0xD0),
            (0xF60F, 0x02),
            (0xF65B, 0x00),
            (0xF65C, 0x10),
            (0xF65D, 0x00),
            (0xF65E, 0x10),
            (0xF660, 0x00),
            (0xF661, 0x05),
            (0xF662, 0xD0),
            (0xF663, 0x02),
        ],
    ),
];

fn suite6_parity(profile_a: &ProfileResult) -> Result<(), EmuError> {
    let first_usb_ic = profile_a.results[0].icount;
    let mut m1_x: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
    for &(ic, addr, val) in &profile_a.model.xdata_writes {
        if ic < first_usb_ic {
            m1_x.entry(addr).or_default().push(val);
        }
    }

    let mut m1_wina: BTreeMap<u16, Vec<u32>> = BTreeMap::new();
    for &(ic, _pc, kind, addr, val) in &profile_a.model.wlog {
        if kind == 'A' && ic < first_usb_ic {
            m1_wina.entry(addr).or_default().push(val);
        }
    }

    let expected_boot_x: [(u16, u8); 36] = [
        (0xF052, 0x75),
        (0xF053, 0x00),
        (0xF051, 0x01),
        (0xF054, 0x00),
        (0xF015, 0x10),
        (0xF01D, 0x06),
        (0xF028, 0x00),
        (0xD117, 0x2C),
        (0xD118, 0x90),
        (0xD111, 0x02),
        (0xD112, 0x01),
        (0xD113, 0x2E),
        (0xD119, 0x10),
        (0xD11A, 0x04),
        (0xD114, 0xF2),
        (0xD110, 0x11),
        (0xD121, 0x03),
        (0xD122, 0x01),
        (0xD123, 0x4A),
        (0xD124, 0xF4),
        (0xD127, 0x2C),
        (0xD128, 0x90),
        (0xD129, 0x10),
        (0xD12A, 0x04),
        (0xD143, 0x20),
        (0xD145, 0x04),
        (0xD148, 0x40),
        (0xF6C0, 0x00),
        (0xF6C1, 0x80),
        (0xF6C2, 0x80),
        (0xF6C3, 0x00),
        (0xF00E, 0x04),
        (0xF00B, 0x03),
        (0xF209, 0x02),
        (0xF20E, 0x08),
        (0xF221, 0x03),
    ];
    let expected_boot_x_extra: [(u16, u8); 4] = [
        (0xF082, 0x00),
        (0xF21B, 0x3F),
        (0xF215, 0x01),
        (0xF12A, 0x00),
    ];
    for &(addr, want) in expected_boot_x.iter().chain(expected_boot_x_extra.iter()) {
        let vals = m1_x.get(&addr).map_or(&[][..], Vec::as_slice);
        ensure!(
            vals.contains(&want),
            "boot X:0x{addr:04X} missing 0x{want:02X} (got {vals:02X?})"
        );
    }

    let expected_wina: [(u16, &[u32]); 13] = [
        (0xC704, &[0x4000_0000, 0x8000_0000]),
        (0xC400, &[0x0000_FA00]),
        (0xC404, &[0x0000_0000]),
        (0xC408, &[0x0000_0100]),
        (0xC40C, &[0x0000_0000]),
        (0xC19C, &[0x0000_4000]),
        (0xC200, &[0x0000_140F]),
        (0xC11C, &[0x0000_0000]),
        (0xC110, &[0x0000_2000]),
        (0xC700, &[0x0000_0004]),
        (0xC720, &[0x0000_0003]),
        (0xC708, &[0x0000_0C56]),
        (0xC2C0, &[0x0102_0000]),
    ];
    for &(addr, wants) in &expected_wina {
        let vals = m1_wina.get(&addr).map_or(&[][..], Vec::as_slice);
        for &w in wants {
            ensure!(
                vals.contains(&w),
                "boot DWC3 0x{addr:04X} missing 0x{w:08X}"
            );
        }
    }

    let ep7_cfgs: Vec<_> = profile_a
        .model
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 1)
        .collect();
    ensure!(
        !ep7_cfgs.is_empty() && ep7_cfgs[0].par0 == 0x03C6_2004 && ep7_cfgs[0].par1 == 0x0E00_0200,
        "boot EP7 SETEPCONFIG mismatch"
    );

    for &(snap_key, expected_regs) in &GOLDEN_MODE_REGS {
        let got = &profile_a.snapshot(snap_key)?.x[..];
        for &(addr, want) in expected_regs {
            ensure!(
                got[addr] == want,
                "hardware register parity mismatch ({snap_key}) at 0x{addr:04X}: got 0x{:02X}, want 0x{want:02X}",
                got[addr]
            );
        }
    }

    let n_regs = GOLDEN_MODE_REGS[0].1.len();
    println!(
        "PASS Suite 6 (Boot + 5-mode MS2131 register parity): boot={}x+{}dwc3+EP7, modes=5/5 ({n_regs} regs each)",
        expected_boot_x.len() + expected_boot_x_extra.len(),
        expected_wina.len()
    );
    Ok(())
}

fn suite7_crt_and_irq_stress(
    code: &[u8],
    ihx_path: &std::path::Path,
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    let main_pc = *syms
        .get("_main")
        .ok_or_else(|| EmuError::Assertion("missing _main symbol in map".into()))?
        as u16;
    run_ucsim_guard(ihx_path, main_pc)?;

    let script_irq = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("cfg", gd(2, 0, 1024, 0)),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step(
            "commit_1080p10",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 1_000_000, 0),
        ),
        HostStep::ep7_in(200_000),
        uvc_set_step("pu_brt_25", 0x02, 2, 0, &25u16.to_le_bytes()),
        uvc_set_step("pu_con_75", 0x03, 2, 0, &75u16.to_le_bytes()),
        uvc_set_step("pu_hue_100", 0x06, 2, 0, &100u16.to_le_bytes()),
        uvc_set_step("pu_sat_0", 0x07, 2, 0, &0u16.to_le_bytes()),
        hid_set_step("s_b5_f300", 0x0300, 4, &[0xB5, 0xF3, 0x00, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5_f300", hid_get(0x0300, 4, 8)),
        uvc_set_step("commit_720p60", 2, 0, 1, &make_vs_probe(1, 2, 166_666, 0)),
        HostStep::wait(150_000),
        hid_set_step("s_b5", 0x0300, 4, &[0xB5, 0xF6, 0xC0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5", hid_get(0x0300, 4, 8)),
        HostStep::control_in("clr_halt", [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00]),
        HostStep::wait(80_000),
    ];

    let mut opts_irq = ProfileOptions::v2(4);
    opts_irq.cfg.irq_stress_period = 5_000;
    opts_irq.max_insns = Some(15_000_000);
    let res_irq = run_profile(code, flash_bytes, script_irq, opts_irq)?;
    let inj = res_irq.model.irq_injected;

    let exp_ss = cfg_desc_v2(&CFG_DESC_M1_SS, code_has_uvc_xu(code));
    ensure!(
        expect_data(&res_irq, "dev")? == DEV_DESC_M1_SS
            && expect_data(&res_irq, "cfg")? == exp_ss.as_slice(),
        "IRQ stress descriptors mismatch"
    );
    ensure!(
        expect_data(&res_irq, "g_b5_f300")?[..3] == [0xB5, 0xF3, 0x00],
        "g_b5_f300 mismatch"
    );
    ensure!(
        expect_data(&res_irq, "g_b5")? == [0xB5, 0xF6, 0xC0, 0xC0, 0xC0, 0x00, 0x7F, 0x00],
        "VEHC corrupted under 4-vector IRQ stress"
    );
    ensure!(
        inj[0] > 20 && inj[1] > 20 && inj[2] > 20,
        "IRQs not exercised: t0={} int1={} t1={}",
        inj[0],
        inj[1],
        inj[2]
    );

    let tick_addr = *syms
        .get("_tick_count")
        .ok_or_else(|| EmuError::Assertion("missing _tick_count in map".into()))?
        as usize;
    let ticks = u16::from_le_bytes([res_irq.cpu.ram[tick_addr], res_irq.cpu.ram[tick_addr + 1]]);
    ensure!(ticks > 0, "Timer 0 ISR did not increment tick_count!");

    println!(
        "PASS Suite 7 (s51 CRT guard + 4-vector IRQ stress): _main=0x{main_pc:04X}, P2_wr=0, irqs(t0={},int1={},t1={}), ticks={ticks}, max_SP=0x{:02X}, max_EA0={} insns",
        inj[0], inj[1], inj[2], res_irq.max_sp, res_irq.max_ea0_insns
    );
    Ok(())
}

pub fn run(args: &M1Args) -> Result<(), EmuError> {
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

    suite1_host1(&code, &flash_bytes)?;
    let profile_a = suite2_profile_a_ss(&code, &flash_bytes)?;
    suite3_profile_b_hs(&code, &flash_bytes)?;
    suite4_profile_c_recovery(&code, &flash_bytes)?;
    suite5_stress_and_hold_stream(&code, &flash_bytes, &syms)?;
    suite6_parity(&profile_a)?;
    suite7_crt_and_irq_stress(&code, &args.ihx, &flash_bytes, &syms)?;

    println!("PASS ms2131 boot/USB/HID emulator suite (all 7 suites)");
    Ok(())
}
