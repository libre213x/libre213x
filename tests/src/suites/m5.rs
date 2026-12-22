// SPDX-License-Identifier: GPL-2.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use crate::fwtool::map::parse_map_symbols_file;
use clap::Args;
use ms213xtool::proto::image::roundtrip_verify;
use serde_json::Value;

use crate::EmuError;
use crate::cpu::{C51, INSN_LEN};
use crate::fixtures::{
    CFG_DESC_RECOVERY_SS, HID_REPORT_VS, SplitMix64, build_dirty_hdmi20_edid_256,
    build_dvi_edid_128, expected_qtab_raster_row, expected_qtab_row, find_ms213x, gd, get_le32,
    hid_get, hid_set, load_edid_ref_for, make_vs_probe_q, parse_tlv, r16, r16_be, r24,
    run_edid_decode_check, set_if_req, uac_get, uac_set, utf16_desc, uvc_get, uvc_set,
};
use crate::periph::{ChipModel, ChipModelConfig, HostStep, StepOutcome, WaitCond};
use crate::runner::{
    ProfileOptions, XcheckBankedArgs, host_s_script_for_hid, run_flash_profile, run_profile,
    run_profile_s, run_profile_with_hook, run_xcheck_banked_summary_buffered,
};

#[derive(Debug, Clone, Copy)]
struct M5Variant {
    hid_if: u8,
    num_if: u8,
    ep0_base: u32,
    ep0_end: u32,
    ss_cfg_len: usize,
    hs_cfg_len: usize,
}

fn detect_m5_variant(code: &[u8], syms: &BTreeMap<String, u32>) -> M5Variant {
    let has_xu = find_mscf_in_home(code).is_some_and(|off| (code[off + 7] & 0x08) != 0);
    let has_uac_out = syms.contains_key("_alt_aud_out");
    let ep0_base: u32 = if has_uac_out { 0xDC00 } else { 0xF000 };
    M5Variant {
        hid_if: if has_uac_out { 5 } else { 4 },
        num_if: if has_uac_out { 6 } else { 5 },
        ep0_base,
        ep0_end: ep0_base + 0x0800,
        ss_cfg_len: 1721 + if has_xu { 27 } else { 0 } + if has_uac_out { 90 } else { 0 },
        hs_cfg_len: 1375 + if has_xu { 27 } else { 0 } + if has_uac_out { 84 } else { 0 },
    }
}

#[derive(Debug, Clone, Args)]
pub struct M5Args {
    #[arg(long, default_value = "ms2131s", value_parser = ["ms2130s", "ms2131s"])]
    pub target: String,
    #[arg(long)]
    pub no_ms213x: bool,
    #[arg(long)]
    pub fw_dir: Option<PathBuf>,
    pub code: PathBuf,
    pub ihx: PathBuf,
    pub map: PathBuf,
    pub bin: PathBuf,
}

fn ensure(cond: bool, msg: impl Into<String>) -> Result<(), EmuError> {
    if cond {
        Ok(())
    } else {
        Err(EmuError::Assertion(msg.into()))
    }
}

fn sym_addr(syms: &BTreeMap<String, u32>, name: &str) -> Result<usize, EmuError> {
    syms.get(name)
        .map(|&v| v as usize)
        .ok_or_else(|| EmuError::Assertion(format!("missing symbol '{name}' in .map")))
}

fn find_mscf_in_home(code: &[u8]) -> Option<usize> {
    let lim = code.len().min(0x8000);
    code[..lim].windows(4).position(|w| w == b"MSCF")
}

fn step_hid_set(name: &str, wval: u16, iface: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = hid_set(wval, iface, payload);
    HostStep::control_out(name, setup, data)
}

fn step_uvc_set(name: &str, cs: u8, entity: u8, iface: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = uvc_set(cs, entity, iface, payload, 0);
    HostStep::control_out(name, setup, data)
}

fn step_uac_set(name: &str, cs: u8, entity: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = uac_set(cs, entity, payload, 2, 0);
    HostStep::control_out(name, setup, data)
}

fn assert_ms2130s_no_tx_or_asp(m: &ChipModel, ctx: &str) -> Result<(), EmuError> {
    ensure(
        m.tx_writes.is_empty(),
        format!(
            "{ctx}: ms2130s wrote TX/DDC regs: {:?}",
            &m.tx_writes[..m.tx_writes.len().min(8)]
        ),
    )?;
    ensure(
        m.asp_non_mute_writes.is_empty(),
        format!(
            "{ctx}: ms2130s wrote ASP regs: {:?}",
            &m.asp_non_mute_writes[..m.asp_non_mute_writes.len().min(8)]
        ),
    )?;
    ensure(
        m.sao_writes.is_empty(),
        format!(
            "{ctx}: ms2130s wrote AUD_SAO_CTRL: {:?}",
            &m.sao_writes[..m.sao_writes.len().min(8)]
        ),
    )?;
    Ok(())
}

fn is_locked_cond(sig_addr: usize, rx_st_addr: usize) -> WaitCond {
    WaitCond::new(move |c, _m| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xFCB9] & 1) == 0)
}

fn is_unplugged_cond(sig_addr: usize, rx_st_addr: usize) -> WaitCond {
    WaitCond::new(move |c, _m| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0)
}

fn check1_host_s_17_of_17(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    var: M5Variant,
) -> Result<(), EmuError> {
    let mut cpu = C51::new(code);
    let mut model = ChipModel::new(
        &mut cpu,
        ChipModelConfig::host_s(),
        flash_bytes.to_vec(),
        host_s_script_for_hid(var.hid_if),
    );

    let mut bank_seen = BTreeSet::from([0u8]);
    let mut last_bank = 0u8;
    while cpu.icount < 8_000_000 {
        cpu.step(&mut model)?;
        if cpu.bank != last_bank {
            last_bank = cpu.bank;
            bank_seen.insert(last_bank);
        }
        model.tick(&mut cpu);
    }

    ensure(
        model.results.len() == 17,
        format!("host_s completed {}/17 steps", model.results.len()),
    )?;
    ensure(
        model.unarmed == 14,
        format!("host_s unarmed={}, want 14", model.unarmed),
    )?;
    ensure(cpu.movx_ri == 0, format!("host_s movx_ri={}", cpu.movx_ri))?;
    let banks_vec: Vec<u8> = bank_seen.into_iter().collect();
    ensure(
        banks_vec == [0, 1],
        format!("expected both banks [0, 1] executed, got {banks_vec:?}"),
    )?;

    let mut by_step: BTreeMap<&str, Vec<&StepOutcome>> = BTreeMap::new();
    for step in &model.results {
        by_step
            .entry(step.name.as_str())
            .or_default()
            .push(&step.outcome);
    }

    let get_b = |name: &str, idx: usize| -> Result<&[u8], EmuError> {
        by_step
            .get(name)
            .and_then(|v| v.get(idx))
            .and_then(|o| o.as_bytes())
            .ok_or_else(|| EmuError::Assertion(format!("host_s missing bytes for {name}[{idx}]")))
    };

    ensure(get_b("dev", 0)?.len() == 18, "host_s dev len != 18")?;
    ensure(
        get_b("cfg", 0)?.len() == var.ss_cfg_len,
        format!("host_s cfg len != {}", var.ss_cfg_len),
    )?;
    ensure(
        get_b("hid_report_desc", 0)? == HID_REPORT_VS,
        "host_s hid_report_desc mismatch",
    )?;
    ensure(
        get_b("uvc_probe_get_cur", 0)?.len() == 26,
        "host_s uvc_probe_get_cur len != 26",
    )?;
    let r0 = get_b("hid_get_report", 0)?;
    let r1 = get_b("hid_get_report", 1)?;
    ensure(
        r0.len() == 9 && r0[0] == 1 && r0[1] == 0xB5,
        format!("host_s hid_get_report[0] bad: {r0:02x?}"),
    )?;
    ensure(
        r1.len() == 9 && r1[0] == 1 && r1[1] == 0xB5,
        format!("host_s hid_get_report[1] bad: {r1:02x?}"),
    )?;
    ensure(
        by_step
            .get("bogus_vendor_req")
            .and_then(|v| v.first())
            .is_some_and(|o| o.is_stall()),
        "host_s bogus_vendor_req did not STALL",
    )?;

    println!(
        "PASS M5 Check 1 ({target} host_s parity): 17/17 PASS, unarmed=14(M4), movx_ri=0, banks=[0,1]"
    );
    Ok(())
}

fn check2_boot_descriptors_and_hid_speeds(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    fw_dir: Option<&Path>,
    var: M5Variant,
) -> Result<(), EmuError> {
    let expected_pid: u16 = if target == "ms2131s" { 0x2133 } else { 0x2132 };
    let expected_prod = if target == "ms2131s" {
        "MS2131S Capture"
    } else {
        "MS2130S Capture"
    };
    let exp_fc: u8 = if target == "ms2131s" { 0x01 } else { 0x00 };
    let exp_t0: u16 = if target == "ms2131s" { 0x00EA } else { 0x0075 };
    let exp_t1: u32 = if target == "ms2131s" {
        0xFD23_93FF
    } else {
        0xFE91_C9FF
    };
    let exp_e2e0: u32 = if target == "ms2131s" {
        0x0030_0034
    } else {
        0x0018_001A
    };

    let fl_len = flash_bytes.len().max(0x020000);
    let mut serial_flash = vec![0xFFu8; fl_len];
    let serial_ascii = b"2026112400002135";
    serial_flash[0x018040..0x018050].copy_from_slice(serial_ascii);
    let blank_flash = vec![0xFFu8; fl_len];

    let script_common = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, 2048, 0)),
        HostStep::control_in("bos", gd(15, 0, 255, 0)),
        HostStep::control_in("str1", gd(3, 1, 255, 0x0409)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in("str4", gd(3, 4, 255, 0x0409)),
        HostStep::control_in(
            "hid_desc",
            [0x81, 0x06, 0x00, 0x21, var.hid_if, 0x00, 0x09, 0x00],
        ),
        HostStep::control_in(
            "hid_rdesc",
            [0x81, 0x06, 0x00, 0x22, var.hid_if, 0x00, 255, 0x00],
        ),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("class_pre_cfg_uvc_stall", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::control_in("class_pre_cfg_hid_stall", hid_get(0x0301, var.hid_if, 9)),
        HostStep::control_in(
            "get_cfg_len2_stall",
            [0x80, 0x08, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in(
            "get_cfg_ok",
            [0x80, 0x08, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00],
        ),
        HostStep::control_in(
            "get_if_len2_stall",
            [0x81, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_idle_bad_wval_stall",
            [0xA1, 0x02, 0x00, 0x01, var.hid_if, 0x00, 0x01, 0x00],
        ),
        HostStep::control_in(
            "get_idle_bad_wlen_stall",
            [0xA1, 0x02, 0x00, 0x00, var.hid_if, 0x00, 0x02, 0x00],
        ),
        HostStep::control_in(
            "get_idle_ok",
            [0xA1, 0x02, 0x00, 0x00, var.hid_if, 0x00, 0x01, 0x00],
        ),
        HostStep::snapshot("before_cfg_live"),
        HostStep::control_in("cfg_live", gd(2, 0, 2048, 0)),
        HostStep::snapshot("boot"),
    ];

    let res_ss = run_profile_s(code, &serial_flash, script_common.clone(), 4)?;
    let m_ss = &res_ss.model;
    let snap = res_ss.snapshot("boot")?;
    let xs = &snap.x[..];
    let sfr = &snap.sfr;

    ensure(
        sfr[0xFC] == exp_fc,
        format!("{target}: SFR 0xFC=0x{:02X} want 0x{exp_fc:02X}", sfr[0xFC]),
    )?;
    ensure(
        r16(xs, 0xF052) == exp_t0,
        format!(
            "{target}: T0 reload=0x{:04X} want 0x{exp_t0:04X}",
            r16(xs, 0xF052)
        ),
    )?;
    let t1 = u32::from_le_bytes([sfr[0xBC], sfr[0xBD], sfr[0xBE], sfr[0xBF]]);
    ensure(
        t1 == exp_t1,
        format!("{target}: T1=0x{t1:08X} want 0x{exp_t1:08X}"),
    )?;
    ensure(
        get_le32(xs, 0xE2E0) == exp_e2e0,
        format!(
            "{target}: 0xE2E0=0x{:08X} want 0x{exp_e2e0:08X}",
            get_le32(xs, 0xE2E0)
        ),
    )?;
    ensure(
        get_le32(xs, 0xEFF0) == 0x0000_0010,
        format!(
            "{target}: 0xEFF0=0x{:08X} want 0x00000010 (HDMI_RX_CTRL_AUD)",
            get_le32(xs, 0xEFF0)
        ),
    )?;
    ensure(
        (xs[0xF00E] & 0x3F) == 0x33
            && (xs[0xD180] & 0x07) == 0x07
            && (xs[0xD1C0] & 0x07) == 0x07
            && (xs[0xF00D] & 0x04) == 0x04,
        format!(
            "idle PLL2/3 gate mismatch: F00E=0x{:02X} D180=0x{:02X} D1C0=0x{:02X} F00D=0x{:02X}",
            xs[0xF00E], xs[0xD180], xs[0xD1C0], xs[0xF00D]
        ),
    )?;
    ensure(
        (sfr[0xC7] & 0xD0) == 0xD0,
        format!("SPIM_CFG 0xC7=0x{:02X} (missing 0xD0 init!)", sfr[0xC7]),
    )?;
    ensure(
        (xs[0xF01F] & 0x10) == 0x10,
        format!("PIN_MUX 0xF01F=0x{:02X}", xs[0xF01F]),
    )?;
    ensure(
        (xs[0xF73C] & 0x02) == 0x02 && (xs[0xF73D] & 0x03) == 0x03,
        "S streamer 0xF73C/0xF73D mismatch",
    )?;
    let edid_ref = load_edid_ref_for(fw_dir, true)?;
    ensure(
        m_ss.edid_ram.as_slice() == edid_ref.as_slice(),
        "EDID RAM mismatch vs src/edid.c",
    )?;
    ensure(
        (xs[0xF510] & 0x08) == 0x08,
        format!("DDR PHY 0xF510=0x{:02X} (bit 3 not set)", xs[0xF510]),
    )?;
    ensure(
        xs[0xF513] == 0x30,
        format!("DDR PHY 0xF513=0x{:02X} want 0x30", xs[0xF513]),
    )?;
    ensure(
        (xs[0xF514] & 0x02) == 0x00,
        format!("DDR PHY 0xF514=0x{:02X} (bit 1 not cleared)", xs[0xF514]),
    )?;
    ensure(
        xs[0xF5E5] == 0x51,
        format!("DDR PHY 0xF5E5=0x{:02X} want 0x51", xs[0xF5E5]),
    )?;
    let edid_shadow = &xs[0x2000..0x2100];
    ensure(
        edid_shadow == edid_ref.as_slice(),
        "XRAM_EDID_SHADOW 0x2000..0x20FF mismatch",
    )?;
    ensure(
        &edid_shadow[..8] == b"\x00\xFF\xFF\xFF\xFF\xFF\xFF\x00",
        "EDID shadow header bad",
    )?;
    let sum0: u8 = edid_shadow[0..128]
        .iter()
        .fold(0u8, |a, &b| a.wrapping_add(b));
    let sum1: u8 = edid_shadow[128..256]
        .iter()
        .fold(0u8, |a, &b| a.wrapping_add(b));
    ensure(sum0 == 0 && sum1 == 0, "EDID shadow checksums non-zero")?;

    ensure(!m_ss.ep0_in_trbs.is_empty(), "no EP0 IN data TRBs observed")?;
    for &(bpl, sz) in &m_ss.ep0_in_trbs {
        ensure(
            bpl == var.ep0_base && bpl + sz <= var.ep0_end,
            format!("EP0 IN TRB out of bounds: bpl=0x{bpl:04X} sz={sz}"),
        )?;
    }
    let ss_cfg = res_ss.first_bytes("cfg")?;
    ensure(res_ss.first_bytes("cfg_live")? == ss_cfg, "cfg_live != cfg")?;
    let va_before = &res_ss.snapshot("before_cfg_live")?.bm_video_a_head;
    let va_after = &res_ss.snapshot("boot")?.bm_video_a_head;
    ensure(
        get_le32(va_before, 0) == 0x0000_8C0C,
        "DMA_VIDEO_A header mismatch",
    )?;
    ensure(
        va_after == va_before,
        "SS GET_DESCRIPTOR(CONFIG) clobbered DMA_VIDEO_A!",
    )?;

    let pipe = m_ss.rega.get(&0xC2C0).copied().unwrap_or(0);
    ensure(
        res_ss.first("class_pre_cfg_uvc_stall")?.outcome.is_stall()
            && res_ss.first("class_pre_cfg_hid_stall")?.outcome.is_stall()
            && res_ss.first("get_cfg_len2_stall")?.outcome.is_stall()
            && res_ss.first("get_if_len2_stall")?.outcome.is_stall()
            && res_ss.first("get_idle_bad_wval_stall")?.outcome.is_stall()
            && res_ss.first("get_idle_bad_wlen_stall")?.outcome.is_stall(),
        "SS pre-config / wLength / GET_IDLE negative check did not STALL",
    )?;
    ensure(
        res_ss.first_bytes("get_cfg_ok")? == [0x01] && res_ss.first_bytes("get_idle_ok")? == [0x00],
        "SS GET_CONFIGURATION / GET_IDLE positive check mismatch",
    )?;
    ensure(
        (pipe & 0x0102_0000) == 0x0100_0000,
        format!("S GUSB3PIPECTL0=0x{pipe:08X} (must not set SUSPHY bit 17)"),
    )?;

    let ep9_cfg = m_ss
        .ep9_cmds
        .iter()
        .rev()
        .find(|c| c.op == 1)
        .ok_or_else(|| EmuError::Assertion("EP 9 HID IN never configured".into()))?;
    let ep9_binterval_m1 = (ep9_cfg.par1 >> 16) & 0xFF;
    let ep9_starts = m_ss
        .ep9_cmds
        .iter()
        .filter(|c| c.op == 6 || c.op == 7)
        .count();
    ensure(
        ep9_binterval_m1 == 7 && ep9_starts == 0 && (m_ss.rega_c720_dalepena & (1 << 9)) != 0,
        format!(
            "EP9 HID IN config mismatch: binterval_m1={ep9_binterval_m1}, starts={ep9_starts}, dalepena=0x{:08X}",
            m_ss.rega_c720_dalepena
        ),
    )?;

    ensure(
        r16(res_ss.first_bytes("dev")?, 10) == expected_pid,
        "SS device PID mismatch",
    )?;
    ensure(
        res_ss.first_bytes("str1")? == utf16_desc("libre213x"),
        "SS str1 mismatch",
    )?;
    ensure(
        res_ss.first_bytes("str2")? == utf16_desc(expected_prod),
        "SS str2 mismatch",
    )?;
    ensure(
        res_ss.first_bytes("str3")? == utf16_desc("2026112400002135"),
        "SS str3 serial mismatch",
    )?;
    ensure(
        res_ss.first_bytes("str4")? == utf16_desc("USB3 Digital Audio"),
        "SS str4 mismatch",
    )?;
    ensure(
        res_ss.first_bytes("hid_rdesc")? == HID_REPORT_VS && HID_REPORT_VS.len() == 54,
        "SS HID report desc mismatch",
    )?;
    let ss_hid_ofs = var.ss_cfg_len - 22;
    ensure(
        ss_cfg.len() == var.ss_cfg_len
            && res_ss.first_bytes("hid_desc")? == &ss_cfg[ss_hid_ofs..ss_hid_ofs + 9],
        "SS cfg len / hid_desc mismatch",
    )?;
    let ss_tlvs = parse_tlv(ss_cfg)?;
    let ep83_i = ss_tlvs
        .iter()
        .position(|(_, d)| d.len() >= 3 && d[1] == 0x05 && d[2] == 0x83)
        .ok_or_else(|| EmuError::Assertion("missing EP 0x83 in SS cfg".into()))?;
    ensure(
        ss_tlvs[ep83_i + 1].1[1] == 0x30 && ss_tlvs[ep83_i + 1].1[2] == 0x0F,
        format!("S EP 0x83 SS comp={:02x?}", ss_tlvs[ep83_i + 1].1),
    )?;

    let mut script_hs = script_common;
    script_hs.push(HostStep::control_in("osc", gd(7, 0, 2048, 0)));
    script_hs.push(HostStep::snapshot("after_osc"));
    // Verify HS 640x360 (frame 6) min/max/snap intervals and frame byte sizes across all 4 formats.
    for (tag, fmt, frm, req_iv) in [
        ("hs360_yuy2", 1u8, 6u8, 166_666u32),
        ("hs360_mjpg", 2u8, 6u8, 166_666u32),
        ("hs360_nv12", 3u8, 6u8, 400_000u32),
        ("hs360_rgb", 4u8, 6u8, 2_000_000u32),
        ("hs1440_mjpg", 2u8, 7u8, 166_666u32),
    ] {
        script_hs.push(step_uvc_set(
            &format!("p_{tag}"),
            1,
            0,
            1,
            &make_vs_probe_q(fmt, frm, req_iv, 0),
        ));
        script_hs.push(HostStep::control_in(
            format!("g_cur_{tag}"),
            uvc_get(0x81, 1, 0, 1, 26, 0),
        ));
        script_hs.push(HostStep::control_in(
            format!("g_min_{tag}"),
            uvc_get(0x82, 1, 0, 1, 26, 0),
        ));
        script_hs.push(HostStep::control_in(
            format!("g_max_{tag}"),
            uvc_get(0x83, 1, 0, 1, 26, 0),
        ));
    }
    let res_hs = run_profile_s(code, &blank_flash, script_hs, 0)?;
    let m_hs = &res_hs.model;
    for &(bpl, sz) in &m_hs.ep0_in_trbs {
        ensure(
            bpl == var.ep0_base && bpl + sz <= var.ep0_end,
            format!("HS EP0 IN TRB out of bounds: bpl=0x{bpl:04X} sz={sz}"),
        )?;
    }
    ensure(
        res_hs.snapshot("after_osc")?.bm_video_a_head
            == res_hs.snapshot("before_cfg_live")?.bm_video_a_head,
        "HS GET_DESCRIPTOR(CFG/OSC) clobbered DMA_VIDEO_A!",
    )?;
    let hs_cfg = res_hs.first_bytes("cfg")?;
    let hs_osc = res_hs.first_bytes("osc")?;
    ensure(
        r16(res_hs.first_bytes("dev")?, 10) == expected_pid,
        "HS device PID mismatch",
    )?;
    let hs_hid_ofs = var.hs_cfg_len - 16;
    ensure(
        hs_cfg.len() == var.hs_cfg_len
            && res_hs.first_bytes("hid_desc")? == &hs_cfg[hs_hid_ofs..hs_hid_ofs + 9],
        "HS cfg len / hid_desc mismatch",
    )?;
    ensure(
        hs_osc[0] == 9 && hs_osc[1] == 7 && hs_osc[2..] == hs_cfg[2..],
        "HS OTHER_SPEED_CONFIG mismatch",
    )?;
    ensure(
        res_hs.first_bytes("hid_rdesc")? == HID_REPORT_VS,
        "HS HID report desc mismatch",
    )?;
    ensure(
        res_hs.first_bytes("str3")? == utf16_desc("32601202"),
        "HS default serial fallback mismatch",
    )?;
    ensure(
        res_hs.first_bytes("str4")? == utf16_desc("USB2 Digital Audio"),
        "HS str4 mismatch",
    )?;
    for (tag, fmt, frm, exp_iv, exp_min, exp_max, exp_sz) in [
        (
            "hs360_yuy2",
            1u8,
            6u8,
            333_333u32,
            333_333u32,
            1_000_000u32,
            460_800u32,
        ),
        (
            "hs360_mjpg",
            2u8,
            6u8,
            166_666u32,
            166_666u32,
            333_333u32,
            460_800u32,
        ),
        (
            "hs360_nv12",
            3u8,
            6u8,
            400_000u32,
            333_333u32,
            1_000_000u32,
            345_600u32,
        ),
        (
            "hs360_rgb",
            4u8,
            6u8,
            1_000_000u32,
            333_333u32,
            1_000_000u32,
            691_200u32,
        ),
        (
            "hs1440_mjpg",
            2u8,
            7u8,
            333_333u32,
            333_333u32,
            333_333u32,
            7_372_800u32,
        ),
    ] {
        let cur = res_hs.first_bytes(&format!("g_cur_{tag}"))?;
        let mn = res_hs.first_bytes(&format!("g_min_{tag}"))?;
        let mx = res_hs.first_bytes(&format!("g_max_{tag}"))?;
        ensure(
            cur[2] == fmt
                && cur[3] == frm
                && get_le32(cur, 4) == exp_iv
                && get_le32(cur, 18) == exp_sz
                && get_le32(mn, 4) == exp_min
                && get_le32(mx, 4) == exp_max,
            format!(
                "{tag}: cur=({},{},iv={},sz={}) min={} max={}",
                cur[2],
                cur[3],
                get_le32(cur, 4),
                get_le32(cur, 18),
                get_le32(mn, 4),
                get_le32(mx, 4)
            ),
        )?;
    }

    let res_fs = run_profile_s(
        code,
        &blank_flash,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in(
                "hid_rdesc",
                [0x81, 0x06, 0x00, 0x22, var.hid_if, 0x00, 255, 0x00],
            ),
        ],
        1,
    )?;
    ensure(
        res_fs.first_bytes("hid_rdesc")? == HID_REPORT_VS,
        "FS HID report desc mismatch",
    )?;

    let guid_yuy2: [u8; 16] = [
        0x59, 0x55, 0x59, 0x32, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
    ];
    let guid_nv12: [u8; 16] = [
        0x4E, 0x56, 0x31, 0x32, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
    ];
    let guid_rgb24: [u8; 16] = [
        0x7D, 0xEB, 0x36, 0xE4, 0x4F, 0x52, 0xCE, 0x11, 0x9F, 0x53, 0x00, 0x20, 0xAF, 0x0B, 0xA7,
        0x70,
    ];
    let base_dims: [(u32, u32); 6] = [
        (1920, 1080),
        (1280, 720),
        (640, 480),
        (1600, 1200),
        (800, 600),
        (640, 360),
    ];

    for (label, cfg, exp_len, exp_vs_len) in [
        ("SS", ss_cfg, var.ss_cfg_len as u16, 1325u16),
        ("HS", hs_cfg, var.hs_cfg_len as u16, 1015u16),
    ] {
        let tlvs = parse_tlv(cfg)?;
        ensure(
            r16(cfg, 2) == exp_len,
            format!("{label} wTotalLength mismatch"),
        )?;
        ensure(
            cfg[4] == var.num_if,
            format!("{label} bNumInterfaces != {}", var.num_if),
        )?;

        let mut cur_if: i16 = -1;
        let mut by_if: BTreeMap<i16, Vec<&[u8]>> = BTreeMap::new();
        for (_, d) in &tlvs {
            if d[1] == 0x04 {
                cur_if = i16::from(d[2]);
            }
            by_if.entry(cur_if).or_default().push(d.as_slice());
        }
        let if0 = by_if
            .get(&0)
            .ok_or_else(|| EmuError::Assertion(format!("{label} missing IF 0")))?;
        let vc_hdr: Vec<&&[u8]> = if0
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x01)
            .collect();
        ensure(
            vc_hdr.len() == 1 && vc_hdr[0].len() == 13 && get_le32(vc_hdr[0], 7) == 150_000_000,
            format!("{label} VC_HEADER dwClockFrequency mismatch"),
        )?;
        let pu_desc: Vec<&&[u8]> = if0
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x05)
            .collect();
        ensure(
            pu_desc.len() == 1
                && pu_desc[0].len() >= 11
                && pu_desc[0][8] == 0x1F
                && pu_desc[0][9] == 0x01,
            format!("{label} PU bmControls mismatch"),
        )?;
        let if1 = by_if
            .get(&1)
            .ok_or_else(|| EmuError::Assertion(format!("{label} missing IF 1")))?;
        let vs_hdr: Vec<&&[u8]> = if1
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x01)
            .collect();
        ensure(
            vs_hdr.len() == 1 && vs_hdr[0][3] == 4 && r16(vs_hdr[0], 4) == exp_vs_len,
            format!("{label} VS_INPUT_HEADER mismatch"),
        )?;

        let uncomp_fmts: Vec<&&[u8]> = if1
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x04)
            .collect();
        let exp_uncomp_hdrs: [(u8, u8, u8, [u8; 16]); 3] = if label == "SS" {
            [
                (1, 8, 16, guid_yuy2),
                (3, 8, 12, guid_nv12),
                (4, 7, 24, guid_rgb24),
            ]
        } else {
            [
                (1, 6, 16, guid_yuy2),
                (3, 6, 12, guid_nv12),
                (4, 6, 24, guid_rgb24),
            ]
        };
        ensure(
            uncomp_fmts.len() == 3,
            format!("{label} expected 3 uncompressed formats"),
        )?;
        for (d, (fidx, nfrm, bpp, guid)) in uncomp_fmts.iter().zip(exp_uncomp_hdrs) {
            ensure(
                d[3] == fidx && d[4] == nfrm && d[21] == bpp && d[5..21] == guid,
                format!("{label} uncompressed format {fidx} mismatch"),
            )?;
        }

        let mjpg_fmts: Vec<&&[u8]> = if1
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x06)
            .collect();
        let exp_mjpg_n: u8 = if label == "SS" { 9 } else { 7 };
        ensure(
            mjpg_fmts.len() == 1 && mjpg_fmts[0][3] == 2 && mjpg_fmts[0][4] == exp_mjpg_n,
            format!("{label} MJPEG format header mismatch"),
        )?;

        let uncomp_frames: Vec<&&[u8]> = if1
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x05)
            .collect();
        type UncompGroup = (u32, u32, u32, Vec<(u32, u32)>, Vec<(u32, u32)>);
        let uncomp_groups: Vec<UncompGroup> = if label == "SS" {
            ensure(
                uncomp_frames.len() == 23,
                "SS expected 23 uncompressed frames",
            )?;
            let mjpg_frames: Vec<&&[u8]> = if1
                .iter()
                .filter(|d| d[1] == 0x24 && d[2] == 0x07)
                .collect();
            ensure(mjpg_frames.len() == 9, "SS expected 9 MJPEG frames")?;
            let exp_mjpg: [(u16, u16, &[u32]); 9] = [
                (1920, 1080, &[41666, 69444, 83333, 166666, 200000, 333333]),
                (1280, 720, &[166666, 200000, 333333]),
                (640, 480, &[166666, 200000, 333333]),
                (1600, 1200, &[166666, 200000, 333333]),
                (800, 600, &[166666, 200000, 333333]),
                (640, 360, &[166666, 200000, 333333]),
                (2560, 1440, &[69444, 166666, 333333]),
                (3840, 2160, &[166666, 333333]),
                (4096, 2160, &[166666, 333333]),
            ];
            for (fi, &(w, h, exp_ivs)) in exp_mjpg.iter().enumerate() {
                let fd = mjpg_frames[fi];
                ensure(
                    usize::from(fd[3]) == fi + 1 && r16(fd, 5) == w && r16(fd, 7) == h,
                    format!("SS MJPEG frame {} dims mismatch", fi + 1),
                )?;
                ensure(
                    get_le32(fd, 17) == u32::from(w) * u32::from(h) * 2,
                    format!("SS MJPEG frame {} max_fb mismatch", fi + 1),
                )?;
                let n_iv = usize::from(fd[25]);
                let got_ivs: Vec<u32> = (0..n_iv).map(|i| get_le32(fd, 26 + 4 * i)).collect();
                ensure(
                    got_ivs.as_slice() == exp_ivs,
                    format!("SS MJPEG f={} ivs={got_ivs:?} want {exp_ivs:?}", fi + 1),
                )?;
            }

            let mut ext_dims = base_dims.to_vec();
            ext_dims.extend_from_slice(&[(2560, 1440), (3840, 2160)]);
            vec![
                (
                    16,
                    2,
                    1,
                    ext_dims.clone(),
                    vec![
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 50),
                        (25, 25),
                    ],
                ),
                (
                    12,
                    3,
                    2,
                    ext_dims,
                    vec![
                        (30, 120),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 30),
                    ],
                ),
                (
                    24,
                    3,
                    1,
                    {
                        let mut rgb_dims = base_dims.to_vec();
                        rgb_dims.push((2560, 1440));
                        rgb_dims
                    },
                    vec![
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 60),
                        (30, 30),
                    ],
                ),
            ]
        } else {
            ensure(
                uncomp_frames.len() == 18,
                "HS expected 18 uncompressed frames",
            )?;
            let mjpg_frames: Vec<&&[u8]> = if1
                .iter()
                .filter(|d| d[1] == 0x24 && d[2] == 0x07)
                .collect();
            ensure(mjpg_frames.len() == 7, "HS expected 7 MJPEG frames")?;
            let hs_mjpg_fd6 = mjpg_frames[5];
            ensure(
                hs_mjpg_fd6[3] == 6 && r16(hs_mjpg_fd6, 5) == 640 && r16(hs_mjpg_fd6, 7) == 360,
                "HS MJPEG frame 6 dims mismatch",
            )?;
            let hs_mjpg_fd7 = mjpg_frames[6];
            ensure(
                hs_mjpg_fd7[3] == 7
                    && r16(hs_mjpg_fd7, 5) == 2560
                    && r16(hs_mjpg_fd7, 7) == 1440
                    && hs_mjpg_fd7[25] == 1
                    && get_le32(hs_mjpg_fd7, 26) == 333_333,
                "HS MJPEG frame 7 (2560x1440@30) mismatch",
            )?;
            let hs_bounds = vec![(5, 5), (5, 10), (10, 30), (5, 5), (10, 30), (10, 30)];
            vec![
                (16, 2, 1, base_dims.to_vec(), hs_bounds.clone()),
                (12, 3, 2, base_dims.to_vec(), hs_bounds.clone()),
                (24, 3, 1, base_dims.to_vec(), hs_bounds),
            ]
        };

        let mut fpos = 0usize;
        for (grp_idx, (bpp, mult_num, mult_den, dims, bounds)) in
            uncomp_groups.into_iter().enumerate()
        {
            for (fi, (w, h)) in dims.into_iter().enumerate() {
                let fd = uncomp_frames[fpos];
                fpos += 1;
                ensure(
                    usize::from(fd[3]) == fi + 1
                        && u32::from(r16(fd, 5)) == w
                        && u32::from(r16(fd, 7)) == h,
                    format!("{label} grp={grp_idx} f={fi} header/dims mismatch"),
                )?;
                let min_br = get_le32(fd, 9);
                let max_br = get_le32(fd, 13);
                let max_fb = get_le32(fd, 17);
                let (fmin, fmax) = bounds[fi];
                ensure(
                    max_fb == (w * h * mult_num) / mult_den,
                    format!("{label} grp={grp_idx} f={fi} max_fb={max_fb}"),
                )?;
                ensure(
                    min_br == w * h * bpp * fmin,
                    format!("{label} grp={grp_idx} f={fi} min_br={min_br}"),
                )?;
                ensure(
                    max_br == w * h * bpp * fmax,
                    format!("{label} grp={grp_idx} f={fi} max_br={max_br}"),
                )?;
            }
        }

        let if3 = by_if
            .get(&3)
            .ok_or_else(|| EmuError::Assertion(format!("{label} missing IF 3")))?;
        let as_alts: Vec<u8> = if3.iter().filter(|d| d[1] == 0x04).map(|d| d[3]).collect();
        ensure(
            as_alts == [0, 1, 2, 3, 4],
            format!("{label} UAC alts={as_alts:?}"),
        )?;
        let ep82: Vec<&&[u8]> = if3
            .iter()
            .filter(|d| d[1] == 0x05 && d[2] == 0x82)
            .collect();
        let ep82_mps: Vec<u16> = ep82.iter().map(|d| r16(d, 4)).collect();
        ensure(
            ep82_mps == [576, 192, 576, 288] && ep82.iter().all(|d| d[3] == 0x0D),
            format!("{label} EP 0x82 mps={ep82_mps:?}"),
        )?;
        let if2 = by_if
            .get(&2)
            .ok_or_else(|| EmuError::Assertion(format!("{label} missing IF 2")))?;
        let fu: Vec<&&[u8]> = if2
            .iter()
            .filter(|d| d[1] == 0x24 && d[2] == 0x06 && d[3] == 2)
            .collect();
        ensure(
            fu.len() == 1 && fu[0].len() == 14 && fu[0][6] == 0x01,
            format!("{label} UAC FU mismatch"),
        )?;
        let hid_if_k = i16::from(var.hid_if);
        let if_hid = by_if
            .get(&hid_if_k)
            .ok_or_else(|| EmuError::Assertion(format!("{label} missing IF {hid_if_k}")))?;
        let hid_dt: Vec<&&[u8]> = if_hid.iter().filter(|d| d[1] == 0x21).collect();
        ensure(
            hid_dt.len() == 1 && r16(hid_dt[0], 7) == 54,
            format!("{label} HID descriptor len != 54"),
        )?;
    }

    if target == "ms2130s" {
        assert_ms2130s_no_tx_or_asp(m_ss, "check2_ss")?;
        assert_ms2130s_no_tx_or_asp(m_hs, "check2_hs")?;
    }

    println!(
        "PASS M5 Check 2 ({target} boot + descriptors + unified 54B HID): \
FC={exp_fc} T0=0x{exp_t0:04X} SPIM_CFG=0x{:02X} EP9=0xE400 \
SS={}B HS={}B 4fmts(8/9/8/7) 4uac_alts HID=54B(SS/HS/FS) serial=OK",
        sfr[0xC7], var.ss_cfg_len, var.hs_cfg_len
    );
    Ok(())
}

fn check3_hid_safety_and_v3_commands(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    hid_if: u8,
) -> Result<(), EmuError> {
    let exp_fc: u8 = if target == "ms2131s" { 0x01 } else { 0x00 };
    let flash_len: u32 = 0x0010_0000;
    let mut exp_f4 = vec![0x01, 0xF4];
    exp_f4.extend_from_slice(&flash_len.to_be_bytes());
    exp_f4.extend_from_slice(&[0x00, 0x00, 0x00]);

    let script_pos = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        step_hid_set("s_f4", 0x0301, hid_if, &[1, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_f4_a", hid_get(0x0301, hid_if, 9)),
        HostStep::control_in("g_f4_b", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_b5_fe04",
            0x0301,
            hid_if,
            &[1, 0xB5, 0xFE, 0x04, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_b5_fe04_a", hid_get(0x0301, hid_if, 9)),
        HostStep::control_in("g_b5_fe04_b", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_c5_fc",
            0x0301,
            hid_if,
            &[1, 0xC5, 0xFC, 0, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_c5_fc", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_c5_c7",
            0x0301,
            hid_if,
            &[1, 0xC5, 0xC7, 0, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_c5_c7", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_c5_fa",
            0x0301,
            hid_if,
            &[1, 0xC5, 0xFA, 0, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_c5_fa", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_c5_fd",
            0x0301,
            hid_if,
            &[1, 0xC5, 0xFD, 0, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_c5_fd", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_c5_fe",
            0x0301,
            hid_if,
            &[1, 0xC5, 0xFE, 0, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_c5_fe", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_c5_ff",
            0x0301,
            hid_if,
            &[1, 0xC5, 0xFF, 0xAA, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_c5_ff", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_f5",
            0x0301,
            hid_if,
            &[1, 0xF5, 0x00, 0x00, 0x00, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_f5", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_f7_base",
            0x0301,
            hid_if,
            &[1, 0xF7, 0x01, 0x00, 0x00, 0x00, 0, 0, 0],
        ),
        step_hid_set(
            "s_f7_off",
            0x0301,
            hid_if,
            &[1, 0xF7, 0x00, 0, 0, 0, 0x00, 0x08, 0],
        ),
        HostStep::control_in("g_f7", hid_get(0x0301, hid_if, 9)),
        step_hid_set("s_fd", 0x0301, hid_if, &[1, 0xFD, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_fd", hid_get(0x0301, hid_if, 9)),
    ];
    let res_p = run_profile_s(code, flash_bytes, script_pos, 4)?;
    let mp = &res_p.model;

    ensure(
        res_p.first_bytes("g_f4_a")? == exp_f4.as_slice(),
        format!(
            "V3 0xF4 got {:02x?} want {exp_f4:02x?}",
            res_p.first_bytes("g_f4_a")?
        ),
    )?;
    ensure(
        res_p.first_bytes("g_f4_b")? == exp_f4.as_slice(),
        "double GET_REPORT(0x0301) after 0xF4 not idempotent!",
    )?;
    ensure(
        res_p.first_bytes("g_b5_fe04_a")? == res_p.first_bytes("g_b5_fe04_b")?,
        "double GET_REPORT after 0xB5 not idempotent!",
    )?;
    let fe04_reads = mp
        .s_mjpeg_reads
        .iter()
        .filter(|&&(_, a)| a == 0xFE04)
        .count();
    ensure(
        fe04_reads >= 2,
        format!("0xB5 on 0xFE04 did not double-read (reads={fe04_reads})"),
    )?;
    ensure(
        res_p.first_bytes("g_c5_fc")?[0..4] == [0x01, 0xC5, 0xFC, exp_fc],
        "0xC5 0xFC mismatch",
    )?;
    ensure(
        (res_p.first_bytes("g_c5_c7")?[3] & 0xD0) == 0xD0,
        "0xC5 0xC7 mismatch",
    )?;
    ensure(
        res_p.first_bytes("g_c5_ff")?[0..4] == [0x01, 0xC5, 0xFF, 0x00],
        "0xC5 on 0xFF must return 0x00",
    )?;
    let mut exp_f5 = vec![0x01u8];
    exp_f5.extend_from_slice(&flash_bytes[0..8]);
    let mut exp_f7 = vec![0x01u8];
    exp_f7.extend_from_slice(&flash_bytes[8..16]);
    ensure(
        res_p.first_bytes("g_f5")? == exp_f5.as_slice(),
        "0xF5 mismatch",
    )?;
    ensure(
        res_p.first_bytes("g_f7")? == exp_f7.as_slice(),
        "0xF7 mismatch",
    )?;
    ensure(
        res_p.first_bytes("g_fd")?[0..4] == [0x01, 0xFD, 0xFD, 0x00],
        "0xFD mismatch",
    )?;

    let mut p0302 = vec![0x02u8];
    p0302.resize(64, 0xAA);
    let mut p0303 = vec![0x03u8];
    p0303.resize(64, 0x55);
    let mut p0304 = vec![0x04u8];
    p0304.resize(9, 0x11);
    let mut p03ff = vec![0xFFu8];
    p03ff.resize(9, 0x22);

    for (sp_name, sp_val) in [("SS", 4u8), ("HS", 0u8), ("FS", 1u8)] {
        let script_neg = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::snapshot("before_neg"),
            step_hid_set(
                "bad_0300",
                0x0300,
                hid_if,
                &[0xB5, 0xF0, 0x07, 0, 0, 0, 0, 0],
            ),
            step_hid_set("bad_0302", 0x0302, hid_if, &p0302),
            step_hid_set("bad_0303", 0x0303, hid_if, &p0303),
            step_hid_set("bad_0304", 0x0304, hid_if, &p0304),
            step_hid_set("bad_03ff", 0x03FF, hid_if, &p03ff),
            HostStep::control_in("bad_get_0300", hid_get(0x0300, hid_if, 8)),
            HostStep::control_in("bad_get_0302", hid_get(0x0302, hid_if, 64)),
            HostStep::control_in("bad_get_0303", hid_get(0x0303, hid_if, 64)),
            step_hid_set("bad_id0", 0x0301, hid_if, &[0, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
            step_hid_set("bad_id2", 0x0301, hid_if, &[2, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
            step_hid_set("op_f0", 0x0301, hid_if, &[1, 0xF0, 0, 0, 0, 0, 0, 0, 0]),
            step_hid_set("op_f1", 0x0301, hid_if, &[1, 0xF1, 0, 0, 0, 0, 0, 0, 0]),
            step_hid_set("op_f2", 0x0301, hid_if, &[1, 0xF2, 0, 0, 0, 0, 0, 0, 0]),
            step_hid_set("op_f3", 0x0301, hid_if, &[1, 0xF3, 0, 0, 0, 0, 0, 0, 0]),
            HostStep::snapshot("after_neg"),
        ];
        let mut opts = ProfileOptions::v3(sp_val);
        opts.cfg.track_sfr_writes = true;
        let res_n = run_profile(code, flash_bytes, script_neg, opts)?;
        let mn = &res_n.model;
        let ic0 = res_n.snapshot("before_neg")?.ic;
        let ic1 = res_n.snapshot("after_neg")?.ic;

        for bad_k in [
            "bad_0300",
            "bad_0302",
            "bad_0303",
            "bad_0304",
            "bad_03ff",
            "bad_get_0300",
            "bad_get_0302",
            "bad_get_0303",
            "bad_id0",
            "bad_id2",
            "op_f0",
            "op_f1",
            "op_f2",
            "op_f3",
        ] {
            let st = res_n.first(bad_k)?;
            ensure(
                st.outcome.is_stall(),
                format!("{sp_name} {bad_k}: got {:?}, want Stall", st.outcome),
            )?;
        }

        let spi_wr: Vec<_> = mn
            .sfr_writes
            .iter()
            .filter(|&&(ic, s, _)| ic0 <= ic && ic <= ic1 && (s == 0xC8 || s == 0xC9))
            .collect();
        ensure(
            spi_wr.is_empty(),
            format!(
                "{sp_name} negative HID wrote SFR 0xC8/0xC9: {:?}",
                &spi_wr[..spi_wr.len().min(8)]
            ),
        )?;
        ensure(
            mn.flash.as_slice() == flash_bytes,
            format!("{sp_name} SPI flash modified!"),
        )?;
    }

    println!(
        "PASS M5 Check 3 ({target} HID safety + V3 cmds): \
0x0300/0302/0303/0304/03FF+badID=STALL(SS/HS/FS), SFR 0xC8/0xC9=0, \
0xF4=0x{flash_len:X}, double_GET=idempotent, 0xFE04_2xR=OK, 27-SFR 0xC5=OK"
    );
    Ok(())
}

fn check4_xcheck_banked(code_path: &Path, target: &str) -> Result<Vec<String>, EmuError> {
    let parent = code_path.parent().unwrap_or_else(|| Path::new("."));
    let wd = parent.join(format!(".xcheck_m5_{}_{}", target, std::process::id()));
    fs::create_dir_all(&wd).map_err(|source| EmuError::IoPath {
        path: wd.clone(),
        source,
    })?;

    let args = XcheckBankedArgs {
        code: code_path.to_path_buf(),
        pieces: 10,
        workdir: wd.clone(),
    };
    let res = run_xcheck_banked_summary_buffered(&args);

    if let Ok(entries) = fs::read_dir(&wd) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension().is_some_and(|e| e == "hex") {
                let _ = fs::remove_file(p);
            }
        }
    }
    let _ = fs::remove_dir(&wd);

    let (summary, mut lines) = res?;
    ensure(
        summary.pieces >= 6 && summary.differing == 0,
        format!(
            "xcheck_banked mismatch: pieces={} differing={} seq={}",
            summary.pieces, summary.differing, summary.bank_seq
        ),
    )?;

    lines.push(format!(
        "PASS M5 Check 4 ({target} xcheck_banked emu vs s51): pieces={}, differing={}, seq={}",
        summary.pieces, summary.differing, summary.bank_seq
    ));
    Ok(lines)
}

fn check5_trampoline_irq_stress(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let shadow_addr = sym_addr(syms, "__bank_shadow")? & 0xFF;
    let call_base = sym_addr(syms, "__sdcc_banked_call")?;
    let ret_base = sym_addr(syms, "__sdcc_banked_ret")?;

    let mut call_pcs = Vec::new();
    let mut pc = call_base;
    while pc < ret_base {
        call_pcs.push(pc as u16);
        pc += usize::from(INSN_LEN[usize::from(code[pc])]);
    }
    let mut ret_pcs = Vec::new();
    pc = ret_base;
    loop {
        ret_pcs.push(pc as u16);
        let op = code[pc];
        pc += usize::from(INSN_LEN[usize::from(op)]);
        if op == 0x22 {
            break;
        }
    }

    let mut call_win_pc = None;
    for idx in 0..call_pcs.len().saturating_sub(1) {
        let p = usize::from(call_pcs[idx]);
        let next_p = usize::from(call_pcs[idx + 1]);
        if code[p] == 0xF5
            && usize::from(code[p + 1]) == shadow_addr
            && code[next_p] == 0xF5
            && code[next_p + 1] == 0xFF
        {
            call_win_pc = Some(call_pcs[idx + 1]);
        }
    }
    let call_win_pc = call_win_pc.ok_or_else(|| {
        EmuError::Assertion("could not locate forward trampoline critical window".into())
    })?;
    ensure(
        ret_pcs.len() >= 2
            && code[usize::from(ret_pcs[0])] == 0xD0
            && usize::from(code[usize::from(ret_pcs[0]) + 1]) == shadow_addr,
        "unexpected __sdcc_banked_ret[0] opcode",
    )?;
    ensure(
        code[usize::from(ret_pcs[1])] == 0x85
            && usize::from(code[usize::from(ret_pcs[1]) + 1]) == shadow_addr
            && code[usize::from(ret_pcs[1]) + 2] == 0xFF,
        "unexpected __sdcc_banked_ret[1] opcode",
    )?;
    let ret_win_pc = ret_pcs[1];
    let mut all_tramp_pcs = call_pcs;
    all_tramp_pcs.extend_from_slice(&ret_pcs);
    let tramp_set: BTreeSet<u16> = all_tramp_pcs.iter().copied().collect();

    let boot_to_main_loop = || -> Result<(C51, ChipModel, [u8; 0x30]), EmuError> {
        let mut cpu = C51::new(code);
        cpu.x[0..0x8000].fill(0xA5);
        let mut model = ChipModel::new(
            &mut cpu,
            ChipModelConfig::v3(4),
            flash_bytes.to_vec(),
            Vec::new(),
        );
        let mlen = flash_bytes.len().min(0x30);
        cpu.x[0x1FD0..0x1FD0 + mlen].copy_from_slice(&flash_bytes[..mlen]);
        cpu.x[0x3F02] = 0x5A;
        let hdr: [u8; 0x30] = cpu.x[0x1FD0..0x2000]
            .try_into()
            .expect("0x1FD0..0x2000 is 48 bytes");

        for _ in 0..4_000_000 {
            cpu.step(&mut model)?;
            if (cpu.sfr[0xA8] & 0x80) != 0 && cpu.insvc.is_empty() {
                break;
            }
        }
        ensure(
            (cpu.sfr[0xA8] & 0x80) != 0,
            "failed to reach EA=1 main loop",
        )?;
        model.ea_seen = true;
        model.p2_writes_post_ea1.clear();
        Ok((cpu, model, hdr))
    };

    let (mut cpu, mut model, hdr) = boot_to_main_loop()?;
    let mut max_sp = cpu.sfr[0x81];
    let mut call_win_hits = 0usize;
    let mut ret_win_hits = 0usize;
    let tick_addr = sym_addr(syms, "_tick_count")? & 0xFF;

    for irq_flag in [0x02u8, 0x20, 0x08, 0x80] {
        let mut pending: BTreeSet<u16> = all_tramp_pcs.iter().copied().collect();
        let mut steps = 0usize;
        while !pending.is_empty() && steps < 600_000 {
            if steps % 500 == 0 && cpu.insvc.is_empty() && (cpu.sfr[0xA8] & 0x80) != 0 {
                let t = u16::from_le_bytes([cpu.ram[tick_addr], cpu.ram[tick_addr + 1]])
                    .wrapping_add(2);
                let tb = t.to_le_bytes();
                cpu.ram[tick_addr] = tb[0];
                cpu.ram[tick_addr + 1] = tb[1];
            }
            cpu.step(&mut model)?;
            steps += 1;
            if cpu.sfr[0x81] > max_sp {
                max_sp = cpu.sfr[0x81];
            }
            if pending.contains(&cpu.pc) && cpu.insvc.is_empty() && (cpu.sfr[0xA8] & 0x80) != 0 {
                let tpc = cpu.pc;
                cpu.sfr[0x88] |= irq_flag;
                cpu.check_irq();
                ensure(
                    !cpu.insvc.is_empty(),
                    format!("IRQ 0x{irq_flag:02X} did not vector at 0x{tpc:04X}"),
                )?;
                if irq_flag == 0x02 {
                    cpu.sfr[0x88] &= !0x02;
                }
                if tpc == call_win_pc {
                    call_win_hits += 1;
                } else if tpc == ret_win_pc {
                    ret_win_hits += 1;
                }
                pending.remove(&tpc);
            }
            if cpu.pc != call_win_pc && cpu.pc != ret_win_pc && cpu.insvc.is_empty() {
                ensure(
                    cpu.ram[shadow_addr] == cpu.bank,
                    format!(
                        "BANK CORRUPTION at PC=0x{:04X}: shadow={} hw={}",
                        cpu.pc, cpu.ram[shadow_addr], cpu.bank
                    ),
                )?;
            }
        }
        ensure(
            pending.is_empty(),
            format!("missed trampoline PCs for flag 0x{irq_flag:02X}: {pending:?}"),
        )?;
    }

    ensure(
        model.p2_writes_post_ea1.is_empty(),
        format!(
            "P2 written during deterministic trampoline torture: {:?}",
            &model.p2_writes_post_ea1[..model.p2_writes_post_ea1.len().min(4)]
        ),
    )?;
    ensure(
        cpu.movx_ri == 0,
        "MOVX @Ri in deterministic trampoline stress",
    )?;
    ensure(
        cpu.x[0x1FD0..0x2000] == hdr && cpu.x[0x3F02] == 0x5A,
        "header/canary corrupted in deterministic trampoline stress",
    )?;

    let mut rand_irqs = 0usize;
    let mut rand_wins = 0usize;
    const FLAGS: [u8; 4] = [0x02, 0x08, 0x20, 0x80];
    for seed in [101u64, 202, 303, 404, 505] {
        let mut rng = SplitMix64::new(seed);
        let (mut cr, mut mr, hdrr) = boot_to_main_loop()?;
        for step_i in 0..40_000usize {
            if step_i % 400 == 0 && cr.insvc.is_empty() && (cr.sfr[0xA8] & 0x80) != 0 {
                let t =
                    u16::from_le_bytes([cr.ram[tick_addr], cr.ram[tick_addr + 1]]).wrapping_add(2);
                let tb = t.to_le_bytes();
                cr.ram[tick_addr] = tb[0];
                cr.ram[tick_addr + 1] = tb[1];
            }
            cr.step(&mut mr)?;
            if cr.sfr[0x81] > max_sp {
                max_sp = cr.sfr[0x81];
            }
            if cr.insvc.is_empty() && (cr.sfr[0xA8] & 0x80) != 0 {
                let in_tr = tramp_set.contains(&cr.pc);
                let fire = if in_tr {
                    (rng.next_u64() & 3) == 0
                } else {
                    rng.next_u64() % 200 == 0
                };
                if fire {
                    if cr.pc == call_win_pc || cr.pc == ret_win_pc {
                        rand_wins += 1;
                    }
                    let flag = FLAGS[(rng.next_u64() as usize) & 3];
                    cr.sfr[0x88] |= flag;
                    cr.check_irq();
                    if flag == 0x02 {
                        cr.sfr[0x88] &= !0x02;
                    }
                    rand_irqs += 1;
                }
            }
            if cr.pc != call_win_pc && cr.pc != ret_win_pc && cr.insvc.is_empty() {
                ensure(
                    cr.ram[shadow_addr] == cr.bank,
                    format!(
                        "seed {seed} bank corruption at PC=0x{:04X}: shadow={} hw={}",
                        cr.pc, cr.ram[shadow_addr], cr.bank
                    ),
                )?;
            }
        }
        ensure(
            mr.p2_writes_post_ea1.is_empty(),
            format!(
                "seed {seed} P2 writes: {:?}",
                &mr.p2_writes_post_ea1[..mr.p2_writes_post_ea1.len().min(4)]
            ),
        )?;
        ensure(cr.movx_ri == 0, format!("seed {seed} executed MOVX @Ri"))?;
        ensure(
            cr.x[0x1FD0..0x2000] == hdrr && cr.x[0x3F02] == 0x5A,
            format!("seed {seed} header/canary corrupted"),
        )?;
    }
    ensure(max_sp <= 0xF0, format!("max_SP 0x{max_sp:02X} > 0xF0"))?;

    println!(
        "PASS M5 Check 5 ({target} trampoline IRQ stress): \
det={}pcsx4vecs win=(call:{call_win_hits},ret:{ret_win_hits}) \
5seed_irqs={rand_irqs}(win:{rand_wins}) max_SP=0x{max_sp:02X} p2_wr=0 corruptions=0",
        all_tramp_pcs.len()
    );
    Ok(())
}

fn check6_video_scaler_mjpeg_nv12_rgb24(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let raw_bp_addr = sym_addr(syms, "_raw_bypass_mode")? as u16;

    let is_locked = is_locked_cond(sig_addr, rx_st_addr);
    let is_unplugged = is_unplugged_cond(sig_addr, rx_st_addr);

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::ep7_in(500_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_1080p", is_locked.clone(), 3_000_000),
        step_uvc_set("c_yuy2_1080p", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("yuy2_1080p"),
        step_uvc_set("c_yuy2_720p", 2, 0, 1, &make_vs_probe_q(1, 2, 166666, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("yuy2_720p"),
        step_uvc_set("c_mjpg_q0", 2, 0, 1, &make_vs_probe_q(2, 1, 166666, 7500)),
        HostStep::wait(500_000),
        HostStep::snapshot("mjpg_1080p"),
        step_uvc_set("c_mjpg_q1", 2, 0, 1, &make_vs_probe_q(2, 5, 166666, 5500)),
        HostStep::wait(500_000),
        HostStep::snapshot("mjpg_800x600"),
        step_uvc_set("c_mjpg_q2", 2, 0, 1, &make_vs_probe_q(2, 2, 166666, 3500)),
        HostStep::wait(500_000),
        step_uvc_set("c_mjpg_q3", 2, 0, 1, &make_vs_probe_q(2, 3, 166666, 2000)),
        HostStep::wait(500_000),
        step_uvc_set("c_nv12_1080p", 2, 0, 1, &make_vs_probe_q(3, 1, 166666, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("nv12_1080p"),
        step_uvc_set("c_rgb_720p", 2, 0, 1, &make_vs_probe_q(4, 2, 166666, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("rgb_720p"),
        step_uvc_set("c_rgb_1080p", 2, 0, 1, &make_vs_probe_q(4, 1, 166666, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("rgb_bypass_auto"),
        step_uvc_set("pu_rgb_exit", 0x02, 2, 0, &75i16.to_le_bytes()),
        HostStep::wait(1_000_000),
        HostStep::snapshot("rgb_pu_exit"),
        step_uvc_set("pu_rgb_reenter", 0x02, 2, 0, &50i16.to_le_bytes()),
        HostStep::wait(1_000_000),
        HostStep::snapshot("rgb_pu_reenter"),
        HostStep::poke_xram(raw_bp_addr, 3),
        step_uvc_set("c_rgb_raw", 2, 0, 1, &make_vs_probe_q(4, 1, 166666, 0)),
        HostStep::wait(1_000_000),
        HostStep::snapshot("rgb_bypass_raw"),
        HostStep::poke_xram(raw_bp_addr, 0),
        step_uvc_set("c_rgb_1080p30", 2, 0, 1, &make_vs_probe_q(4, 1, 333333, 0)),
        HostStep::wait(1_000_000),
        HostStep::snapshot("rgb_1080p30_frc"),
        step_uvc_set("c_mjpg_480p30", 2, 0, 1, &make_vs_probe_q(2, 3, 333333, 0)),
        HostStep::wait(1_000_000),
        HostStep::snapshot("mjpg_480p30_floor"),
        step_uvc_set("c_yuy2_360p", 2, 0, 1, &make_vs_probe_q(1, 6, 166666, 0)),
        HostStep::control_in("g_yuy2_360p", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("yuy2_360p"),
        step_uvc_set("c_mjpg_360p", 2, 0, 1, &make_vs_probe_q(2, 6, 166666, 7500)),
        HostStep::control_in("g_mjpg_360p", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("mjpg_360p"),
        step_uvc_set("c_nv12_360p", 2, 0, 1, &make_vs_probe_q(3, 6, 166666, 0)),
        HostStep::control_in("g_nv12_360p", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("nv12_360p"),
        step_uvc_set("c_rgb_360p", 2, 0, 1, &make_vs_probe_q(4, 6, 166666, 0)),
        HostStep::control_in("g_rgb_360p", uvc_get(0x81, 1, 0, 1, 26, 0)),
        HostStep::wait(500_000),
        HostStep::snapshot("rgb_360p"),
        step_uvc_set("c_back_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::wait(1_000_000),
        HostStep::snapshot("back_yuy2"),
        step_uvc_set("pu_brt", 0x02, 2, 0, &75i16.to_le_bytes()),
        step_uvc_set("pu_con", 0x03, 2, 0, &75u16.to_le_bytes()),
        HostStep::wait(120_000),
        HostStep::snapshot("pu_non_neutral"),
        step_uvc_set("pu_brt_rst", 0x02, 2, 0, &50i16.to_le_bytes()),
        step_uvc_set("pu_con_rst", 0x03, 2, 0, &50u16.to_le_bytes()),
        HostStep::control_in("pu_shp_min", uvc_get(0x82, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_max", uvc_get(0x83, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_res", uvc_get(0x84, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_def", uvc_get(0x87, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_len", uvc_get(0x85, 0x08, 2, 0, 2, 0)),
        HostStep::control_in("pu_shp_info", uvc_get(0x86, 0x08, 2, 0, 1, 0)),
        step_uvc_set("pu_shp_set_1", 0x08, 2, 0, &1u16.to_le_bytes()),
        HostStep::wait(120_000),
        HostStep::snapshot("pu_shp_1"),
        HostStep::control_in("pu_shp_get_1", uvc_get(0x81, 0x08, 2, 0, 2, 0)),
        step_uvc_set("pu_shp_set_0", 0x08, 2, 0, &0u16.to_le_bytes()),
        HostStep::wait(120_000),
        HostStep::snapshot("pu_shp_0"),
        HostStep::control_in("pu_shp_get_0", uvc_get(0x81, 0x08, 2, 0, 2, 0)),
        step_uvc_set("pu_shp_oor_2", 0x08, 2, 0, &2u16.to_le_bytes()),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_420", is_unplugged.clone(), 1_500_000),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("lock_420", is_locked.clone(), 3_000_000),
        HostStep::snapshot("y420"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_rgb", is_unplugged, 1_500_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_rgb2", is_locked, 3_000_000),
        HostStep::snapshot("after_y420_rgb"),
    ];

    let mut opts = ProfileOptions::v3(4);
    opts.max_insns = Some(45_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    let xy1 = &res.snapshot("yuy2_1080p")?.x[..];
    ensure(
        xy1[0xF618] == 0x01 && xy1[0xF636] == 0x12 && xy1[0xF637] == 0x01,
        "yuy2_1080p F618/36/37",
    )?;
    ensure(
        xy1[0x1F00] == 0x02 && (xy1[0xF04C] & 0x06) == 0x00,
        "yuy2_1080p path",
    )?;
    ensure(
        xy1[0xF06C] == 0x06 && xy1[0xF660] == 0x40 && xy1[0xF664] == 0x01,
        "yuy2_1080p F06C/F660/F664",
    )?;
    ensure(
        (xy1[0xF007] & 0x60) == 0x00 && xy1[0xF004] == 0x6F && xy1[0xF00C] == 0x7B,
        "yuy2_1080p F004/07/0C",
    )?;
    ensure(
        (xy1[0xF581] & 0x2B) == 0x23 && (xy1[0xF58B] & 0xA0) == 0x80,
        "yuy2_1080p F581/8B",
    )?;
    ensure(
        xy1[0xF5A4] == 0x12 && xy1[0xF5BF] == 0x00 && xy1[0xF119] == 0x00,
        "yuy2_1080p F5A4/BF/F119",
    )?;
    ensure(
        xy1[0xF5B5] == 0x80 && xy1[0xF5B6] == 0xF0 && xy1[0xF5BE] == 0x78,
        "yuy2_1080p F5B5/B6/BE",
    )?;
    ensure(r24(xy1, 0xF584) == 0x0FD1FF, "yuy2_1080p F584")?;
    ensure(
        (xy1[0xF58E] & 0x22) == 0x22 && (xy1[0xF582] & 0x80) == 0x80,
        "yuy2_1080p F58E/82",
    )?;
    ensure(
        (xy1[0xF510] & 0x08) == 0x08 && xy1[0xF513] == 0x30,
        "yuy2_1080p DDR PHY",
    )?;
    ensure(
        (xy1[0xF514] & 0x02) == 0x00 && xy1[0xF5E5] == 0x51,
        "yuy2_1080p DDR PHY2",
    )?;
    ensure((xy1[0xFE81] & 0x21) == 0x00, "yuy2_1080p FE81")?;
    ensure(m.f620_strobes >= 5, "f620_strobes < 5")?;

    let xy7 = &res.snapshot("yuy2_720p")?.x[..];
    ensure(
        r16(xy7, 0xF610) == 1920 && r16(xy7, 0xF612) == 1080,
        "yuy2_720p in dims",
    )?;
    ensure(
        r16(xy7, 0xF614) == 1280 && r16(xy7, 0xF616) == 720,
        "yuy2_720p sc1 dims",
    )?;
    ensure(
        r16(xy7, 0xF622) == 1280 && r16(xy7, 0xF624) == 1280,
        "yuy2_720p sc2 w",
    )?;
    ensure(
        r16(xy7, 0xF626) == 720 && r16(xy7, 0xF628) == 720,
        "yuy2_720p sc2 h",
    )?;

    let xm1 = &res.snapshot("mjpg_1080p")?.x[..];
    ensure(
        (xm1[0xF04C] & 0x06) == 0x02 && xm1[0xFC80] == 0x00,
        "mjpg_1080p F04C/FC80",
    )?;
    ensure(
        xm1[0x1F00] == 0x02 && xm1[0xF06C] == 0x06 && xm1[0xF660] == 0x40 && xm1[0xF664] == 0x01,
        "mjpg_1080p path",
    )?;
    ensure(
        (xm1[0xF007] & 0x8B) == 0x8B,
        format!(
            "mjpg_1080p: 0xF007=0x{:02X} (want scaler 0x8B)",
            xm1[0xF007]
        ),
    )?;
    ensure(
        (xm1[0xF065] & 0x01) == 0x00 && xm1[0xF004] == 0x6F && xm1[0xF00C] == 0x7B,
        "mjpg_1080p F065/04/0C",
    )?;
    ensure(
        (xm1[0xF581] & 0x2B) == 0x23 && (xm1[0xF58B] & 0xA0) == 0x80 && xm1[0xF583] == 0x0D,
        "mjpg_1080p F581/8B/83",
    )?;
    ensure(
        xm1[0xF5A4] == 0x12 && xm1[0xF5BF] == 0x00 && r24(xm1, 0xF584) == 0x0FD1FF,
        "mjpg_1080p F5A4/BF/84",
    )?;
    ensure(
        (xm1[0xF58E] & 0x22) == 0x22 && (xm1[0xF582] & 0x80) == 0x80,
        "mjpg_1080p F58E/82",
    )?;
    ensure(
        (xm1[0xF861] & 0x21) == 0x00 && xy1[0xF583] == 0x0D,
        "mjpg_1080p F861/F583",
    )?;
    ensure(
        m.s_bogus_tick_writes.is_empty(),
        format!(
            "bogus tick writes: {:?}",
            &m.s_bogus_tick_writes[..m.s_bogus_tick_writes.len().min(4)]
        ),
    )?;
    ensure(
        &xm1[0xFE00..0xFE04] == b"\x00\x00\x00\x01",
        "mjpg_1080p FE00..FE03",
    )?;
    ensure(
        &xm1[0xFE0E..0xFE12] == b"\x00\x00\x00\x00",
        "mjpg_1080p FE0E..FE11",
    )?;
    ensure(
        r16_be(xm1, 0xFE0C) == 1920 && r16(xm1, 0xFE21) == 1920 && r16(xm1, 0xFE23) == 1080,
        "mjpg_1080p dims",
    )?;
    for sl in 0..8usize {
        let sb = if sl == 0 {
            0xFE04
        } else {
            0xFE30 + (sl - 1) * 8
        };
        ensure(r16_be(xm1, sb) == 1080, format!("1080p slice {sl} height"))?;
        ensure(
            &xm1[sb + 2..sb + 6] == b"\x01\xE6\x00\x00",
            format!("1080p slice {sl} mid"),
        )?;
        ensure(
            r16_be(xm1, sb + 6) == 2024,
            format!("1080p slice {sl} last_mcu={}", r16_be(xm1, sb + 6)),
        )?;
    }

    let xm8 = &res.snapshot("mjpg_800x600")?.x[..];
    for sl in 0..8usize {
        let sb = if sl == 0 {
            0xFE04
        } else {
            0xFE30 + (sl - 1) * 8
        };
        let exp_mcu = if sl < 2 { 524 } else { 449 };
        ensure(
            r16_be(xm8, sb + 6) == exp_mcu,
            format!(
                "800x600 slice {sl}: got {} want {exp_mcu}",
                r16_be(xm8, sb + 6)
            ),
        )?;
    }

    ensure(
        m.s_mjpeg_qtabs.len() >= 5,
        format!(
            "expected >= 5 Q-table downloads, got {}",
            m.s_mjpeg_qtabs.len()
        ),
    )?;
    let exp_q: [[u8; 128]; 4] = if target == "ms2131s" {
        [
            expected_qtab_row(75),
            expected_qtab_row(55),
            expected_qtab_row(35),
            expected_qtab_row(25),
        ]
    } else {
        [
            expected_qtab_raster_row(0),
            expected_qtab_raster_row(1),
            expected_qtab_raster_row(2),
            expected_qtab_raster_row(3),
        ]
    };
    ensure(
        m.s_mjpeg_qtabs[0].as_slice() == exp_q[0].as_slice(),
        format!("{target}: boot Q-table row 0 mismatch!"),
    )?;
    for (qi, qrow) in exp_q.iter().enumerate() {
        ensure(
            m.s_mjpeg_qtabs[qi + 1].as_slice() == qrow.as_slice(),
            format!("{target}: stream Q-table row {qi} mismatch!"),
        )?;
    }
    let first_s_rst_ic = m
        .s_mjpeg_ctrl_writes
        .iter()
        .find(|&&(_, v)| v == 0x02)
        .map(|&(ic, _)| ic)
        .ok_or_else(|| EmuError::Assertion("missing 0xFE20=0x02 reset write".into()))?;
    ensure(
        m.s_mjpeg_qtab_ics[1] > first_s_rst_ic,
        format!(
            "S first stream Q-table at {} before 0xFE20=0x02 reset at {first_s_rst_ic}",
            m.s_mjpeg_qtab_ics[1]
        ),
    )?;
    let ctrl_vals: Vec<u8> = m.s_mjpeg_ctrl_writes.iter().map(|&(_, v)| v).collect();
    ensure(
        ctrl_vals.len() >= 3 && ctrl_vals[0..3] == [0x02, 0x00, 0x01],
        format!(
            "bad S MJPEG_CTRL pulse: {:?}",
            &ctrl_vals[..ctrl_vals.len().min(6)]
        ),
    )?;

    let xnv = &res.snapshot("nv12_1080p")?.x[..];
    ensure(
        xnv[0xF618] == 0x03 && xnv[0xF636] == 0x42 && xnv[0xF637] == 0x00,
        "nv12_1080p F618/36/37",
    )?;
    ensure(
        xnv[0xF06C] == 0x06 && xnv[0xF06D] == 0x20 && xnv[0xF06E] == 0x00 && xnv[0xF06F] == 0x01,
        "nv12_1080p F06C..6F",
    )?;
    ensure(
        xnv[0x1F00] == 0x10 && xnv[0xF660] == 0x40 && xnv[0xF664] == 0x01,
        "nv12_1080p path",
    )?;
    ensure(
        (xnv[0xF007] & 0xEB) == 0x0B && xnv[0xF004] == 0x6F && xnv[0xF00C] == 0x7B,
        "nv12_1080p F004/07/0C",
    )?;
    ensure(
        (xnv[0xF581] & 0x2B) == 0x2B && (xnv[0xF58B] & 0xA0) == 0xA0,
        "nv12_1080p Y win",
    )?;
    ensure(
        (xnv[0xFE81] & 0x2B) == 0x2B && (xnv[0xFE8B] & 0xA0) == 0xA0 && xnv[0xFE83] == 0x0D,
        "nv12_1080p UV win",
    )?;
    ensure(
        xnv[0xF5A4] == 0x00 && xnv[0xF5BF] == 0x07,
        "nv12_1080p F5A4/BF",
    )?;
    ensure(
        xnv[0xFEA4] == 0x01 && (xnv[0xFEBD] & 0x10) == 0x10,
        "nv12_1080p FEA4/BD",
    )?;
    ensure(
        (xnv[0xF58E] & 0x22) == 0x00 && (xnv[0xF582] & 0x80) == 0x00,
        "nv12_1080p F58E/82",
    )?;
    ensure(
        (xnv[0xFE8E] & 0x22) == 0x00 && (xnv[0xFE82] & 0x80) == 0x00,
        "nv12_1080p FE8E/82",
    )?;
    ensure(
        r16(xnv, 0xF597) == 480 && r16(xnv, 0xFE97) == 480,
        "nv12_1080p stride",
    )?;
    ensure(
        r16(xnv, 0xF614) == 1920 && r16(xnv, 0xF622) == 1920 && r16(xnv, 0xF624) == 1920,
        "nv12_1080p widths",
    )?;
    ensure(
        r24(xnv, 0xFE91) == 0x0A0000 && r24(xnv, 0xFE94) == 0x1A0000,
        "nv12_1080p UV bases",
    )?;
    ensure(
        r16(xnv, 0xF638) == 2200 && r16(xnv, 0xF63A) == 1125 + 540,
        "nv12_1080p OTG totals",
    )?;
    ensure(
        r16(xnv, 0xF65A) == r16(xnv, 0xF644) + 1620 + 7,
        "nv12_1080p OTG V-end",
    )?;

    let xrs = &res.snapshot("rgb_720p")?.x[..];
    ensure(
        xrs[0xF618] == 0x00 && xrs[0xF636] == 0x0A && xrs[0xF637] == 0x04,
        "rgb_720p F618/36/37",
    )?;
    ensure(
        xrs[0xF06C] == 0x06 && xrs[0xF660] == 0x40 && xrs[0xF664] == 0x07,
        "rgb_720p F06C/F660/64",
    )?;
    ensure(
        (xrs[0xF581] & 0x2B) == 0x23 && (xrs[0xF58B] & 0xA0) == 0x80 && r16(xrs, 0xF597) == 960,
        "rgb_720p F581/8B/97",
    )?;
    ensure(
        xrs[0xF5A4] == 0x12 && xrs[0xF5BF] == 0x00 && xrs[0xF5BE] == 0x78,
        "rgb_720p F5A4/BF/BE",
    )?;
    ensure(r24(xrs, 0xF584) == 0x0A8BFF, "rgb_720p F584")?;
    ensure(
        (xrs[0xF06D] & 0x20) == 0x00 && (xrs[0xF06E] & 0x07) == 0x02,
        "rgb_720p F06D/6E",
    )?;
    ensure(
        xrs[0xF136] == 0x08 && xrs[0x1F00] == 0x02,
        "rgb_720p F136/1F00",
    )?;

    for tag in ["rgb_bypass_auto", "rgb_pu_reenter", "rgb_bypass_raw"] {
        let xrb = &res.snapshot(tag)?.x[..];
        ensure(
            xrb[0xF130] == 0x11 && xrb[0xF131] == 0x08 && xrb[0xF136] == 0x0C,
            format!("{tag} F130/31/36"),
        )?;
        ensure(
            xrb[0xFC80] == 0x00 && xrb[0xFC8E] == 0x11 && xrb[0xFC8F] == 0x11,
            format!("{tag} FC80/8E/8F"),
        )?;
        ensure(
            xrb[0xF618] == 0x00 && xrb[0xF636] == 0x0A && xrb[0xF637] == 0x04,
            format!("{tag} F618/36/37"),
        )?;
        ensure(
            xrb[0x1F00] == 0x20 && xrb[0xF06C] == 0x07 && xrb[0xF664] == 0x07,
            format!("{tag} 1F00/F06C/F664"),
        )?;
        ensure(
            xrb[0xF007] == 0x08,
            format!("{tag}: 0xF007=0x{:02X} want 0x08", xrb[0xF007]),
        )?;
    }

    let xpe = &res.snapshot("rgb_pu_exit")?.x[..];
    ensure(
        xpe[0x1F00] == 0x02 && (xpe[0xF581] & 0x2B) == 0x23 && (xpe[0xF58B] & 0xA0) == 0x80,
        "rgb_pu_exit path",
    )?;
    ensure(
        xpe[0xF130] == 0x10 && xpe[0xF136] == 0x08 && xpe[0xF06C] == 0x06,
        "rgb_pu_exit F130/36/F06C",
    )?;
    ensure(
        (xpe[0xF007] & 0xEB) == 0x8B && xpe[0xFC8E] == 0x00 && xpe[0xFC8F] == 0x00,
        "rgb_pu_exit F007/FC8E/8F",
    )?;

    let xrf = &res.snapshot("rgb_1080p30_frc")?.x[..];
    ensure(
        xrf[0x1F00] == 0x02,
        format!(
            "rgb_1080p30_frc: 0x1F00=0x{:02X} want 0x02 (rate-mismatched RGB24 must not bypass)",
            xrf[0x1F00]
        ),
    )?;
    let xmf = &res.snapshot("mjpg_480p30_floor")?.x[..];
    ensure(
        r16(xmf, 0xF638) == 2539 && (decode_s_pll3_10k(xmf) - 4000).abs() <= 5,
        format!(
            "mjpg_480p30_floor: htotal={} pll3={} want 2539/4000",
            r16(xmf, 0xF638),
            decode_s_pll3_10k(xmf)
        ),
    )?;

    for (tag, fmt, exp_sz) in [
        ("g_yuy2_360p", 1u8, 460_800u32),
        ("g_mjpg_360p", 2u8, 460_800u32),
        ("g_nv12_360p", 3u8, 345_600u32),
        ("g_rgb_360p", 4u8, 691_200u32),
    ] {
        let p = res.first_bytes(tag)?;
        ensure(
            p[2] == fmt && p[3] == 6 && get_le32(p, 4) == 166_666 && get_le32(p, 18) == exp_sz,
            format!(
                "{tag}: fmt={} frm={} iv={} sz={}",
                p[2],
                p[3],
                get_le32(p, 4),
                get_le32(p, 18)
            ),
        )?;
    }

    let xy360 = &res.snapshot("yuy2_360p")?.x[..];
    ensure(
        r16(xy360, 0xF610) == 1920
            && r16(xy360, 0xF612) == 1080
            && r16(xy360, 0xF614) == 640
            && r16(xy360, 0xF616) == 360
            && r16(xy360, 0xF622) == 640
            && r16(xy360, 0xF624) == 640
            && r16(xy360, 0xF626) == 360
            && r16(xy360, 0xF628) == 360
            && r16(xy360, 0xF597) == 320
            && r16(xy360, 0xF638) == 800
            && r16(xy360, 0xF63A) == 385
            && (decode_s_pll3_10k(xy360) - 1848).abs() <= 5,
        "yuy2_360p geometry/timing mismatch",
    )?;

    let xm360 = &res.snapshot("mjpg_360p")?.x[..];
    ensure(
        r16_be(xm360, 0xFE0C) == 640
            && r16(xm360, 0xFE21) == 640
            && r16(xm360, 0xFE23) == 360
            && r16(xm360, 0xF638) == 1731
            && r16(xm360, 0xF63A) == 385
            && (decode_s_pll3_10k(xm360) - 4000).abs() <= 5,
        format!(
            "mjpg_360p mismatch: enc={}x{} ht={} pll3={}",
            r16(xm360, 0xFE21),
            r16(xm360, 0xFE23),
            r16(xm360, 0xF638),
            decode_s_pll3_10k(xm360)
        ),
    )?;
    for sl in 0..8usize {
        let sb = if sl == 0 {
            0xFE04
        } else {
            0xFE30 + (sl - 1) * 8
        };
        ensure(
            r16_be(xm360, sb) == 360 && r16_be(xm360, sb + 6) == 224,
            format!(
                "640x360 slice {sl}: h={} last_mcu={}",
                r16_be(xm360, sb),
                r16_be(xm360, sb + 6)
            ),
        )?;
    }

    let xnv360 = &res.snapshot("nv12_360p")?.x[..];
    ensure(
        xnv360[0x1F00] == 0x10
            && r16(xnv360, 0xF597) == 160
            && r16(xnv360, 0xFE97) == 160
            && r16(xnv360, 0xF624) == 640
            && r16(xnv360, 0xF628) == 360
            && r16(xnv360, 0xF63A) == 385 + 180,
        "nv12_360p geometry/timing mismatch",
    )?;

    let xrgb360 = &res.snapshot("rgb_360p")?.x[..];
    ensure(
        xrgb360[0xF136] == 0x08
            && xrgb360[0x1F00] == 0x02
            && r16(xrgb360, 0xF597) == 480
            && r16(xrgb360, 0xF624) == 640
            && r16(xrgb360, 0xF628) == 360,
        "rgb_360p geometry/stride mismatch",
    )?;

    let xby = &res.snapshot("back_yuy2")?.x[..];
    ensure(
        xby[0xF130] == 0x10 && xby[0xF131] == 0x08 && xby[0xF136] == 0x00,
        "back_yuy2 F130/31/36",
    )?;
    ensure(
        (xby[0xF007] & 0xEB) == 0x8B,
        format!("back_yuy2: 0xF007=0x{:02X} want 0x8B", xby[0xF007]),
    )?;
    ensure(
        m.f007_bit3_cleared.is_empty(),
        format!(
            "C5: 0xF007 bit 3 cleared: {:?}",
            &m.f007_bit3_cleared[..m.f007_bit3_cleared.len().min(4)]
        ),
    )?;

    let xpu = &res.snapshot("pu_non_neutral")?.x[..];
    ensure(
        xpu[0xFC90] != 0x00 && xpu[0xFC91] != 0x80,
        "pu_non_neutral VEHC brightness/contrast",
    )?;
    ensure(
        xpu[0xFC8E] == 0x00 && xpu[0xFC8F] == 0x00,
        "pu_non_neutral FC8E/8F",
    )?;

    ensure(
        res.first_bytes("pu_shp_min")? == [0, 0]
            && res.first_bytes("pu_shp_max")? == [1, 0]
            && res.first_bytes("pu_shp_res")? == [1, 0]
            && res.first_bytes("pu_shp_def")? == [0, 0]
            && res.first_bytes("pu_shp_len")? == [2, 0]
            && res.first_bytes("pu_shp_info")? == [3],
        "S PU sharpness metadata mismatch",
    )?;
    ensure(
        res.first_bytes("pu_shp_get_1")? == [1, 0]
            && (res.snapshot("pu_shp_1")?.x[0xFC80] & 0x01) == 0x01,
        "S PU sharpness SET_CUR 1 mismatch",
    )?;
    ensure(
        res.first_bytes("pu_shp_get_0")? == [0, 0]
            && (res.snapshot("pu_shp_0")?.x[0xFC80] & 0x01) == 0x00,
        "S PU sharpness SET_CUR 0 mismatch",
    )?;
    ensure(
        res.first("pu_shp_oor_2")?.outcome.is_stall(),
        "S PU sharpness SET_CUR 2 did not STALL",
    )?;

    let xy420 = &res.snapshot("y420")?.x[..];
    ensure(
        (xy420[0xF131] & 0x20) == 0x20,
        "4K60 YUV420 did not set 0xF131[5]",
    )?;
    ensure(
        xy420[0xD240] == 0x10 && xy420[0xD241] == 0x56,
        "PLL5 YUV420 preset missing",
    )?;
    ensure(
        (res.snapshot("after_y420_rgb")?.x[0xF131] & 0x20) == 0x00,
        "0xF131[5] latch bug NOT fixed!",
    )?;

    if target == "ms2130s" {
        assert_ms2130s_no_tx_or_asp(m, "check6_video")?;
    }

    let q_kind = if target == "ms2131s" {
        "zigzag(64+1+63)"
    } else {
        "raster(64+64)"
    };
    println!(
        "PASS M5 Check 6 ({target} S video pipeline): YUY2+2stage_scaler, \
8-slice MJPEG({q_kind}), NV12(0xFE80 0A/1A), RGB24+transparent_bypass, \
VEHC(0xFC80), 0xF131[5]_fix=OK"
    );
    Ok(())
}

fn decode_s_pll3_10k(x: &[u8]) -> i64 {
    let sel = x[0xD1C5] & 0x07;
    let frac_en = x[0xD1C7] & 0x01;
    let nint = f64::from(x[0xD1C8]);
    let frac = if frac_en != 0 {
        f64::from(r24(x, 0xD1C9))
    } else {
        0.0
    };
    (2400.0 * (nint + frac / 1_048_576.0) / f64::from(2u32 << sel)).round() as i64
}

fn check6b_highres_highfps_modes(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let vrun_addr = sym_addr(syms, "_video_running")?;
    let vs_dirty_addr = sym_addr(syms, "_vs_dirty")?;
    let is_locked = is_locked_cond(sig_addr, rx_st_addr);
    let is_restarted = WaitCond::new(move |c, _| {
        c.x[vrun_addr] == 1 && c.x[vs_dirty_addr] == 0 && (c.x[0xFCB9] & 1) == 0
    });

    let modes: [(&str, u8, u8, u32); 14] = [
        ("yuy2_1440p50", 1, 7, 200000),
        ("yuy2_4k30", 1, 8, 400000),
        ("nv12_1080p120", 3, 1, 83333),
        ("nv12_1440p60", 3, 7, 166666),
        ("nv12_4k30", 3, 8, 333333),
        ("mjpg_1080p60", 2, 1, 166666),
        ("mjpg_1080p120", 2, 1, 83333),
        ("mjpg_1080p240", 2, 1, 41666),
        ("mjpg_1440p144", 2, 7, 69444),
        ("mjpg_1440p60", 2, 7, 166666),
        ("mjpg_4k60", 2, 8, 166666),
        ("mjpg_4k30", 2, 8, 333333),
        ("mjpg_dci4k60", 2, 9, 166666),
        ("bgr3_1080p60", 4, 1, 166666),
    ];

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::ep7_in(500_000),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("lock_4k", is_locked, 3_000_000),
    ];
    for &(tag, fmt, frm, iv) in &modes {
        let probe = make_vs_probe_q(fmt, frm, iv, 0);
        script.push(step_uvc_set(&format!("p_{tag}"), 1, 0, 1, &probe));
        script.push(HostStep::control_in(
            format!("g_{tag}"),
            uvc_get(0x81, 1, 0, 1, 26, 0),
        ));
        script.push(step_uvc_set(&format!("c_{tag}"), 2, 0, 1, &probe));
        script.push(HostStep::hdmi_wait_cond(
            format!("w_{tag}"),
            is_restarted.clone(),
            2_500_000,
        ));
        script.push(HostStep::snapshot(tag));
    }

    let mut opts = ProfileOptions::v3(4);
    opts.max_insns = Some(40_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    for &(tag, fmt, frm, iv) in &modes {
        let pr = res.first_bytes(&format!("g_{tag}"))?;
        ensure(
            pr[2] == fmt && pr[3] == frm && get_le32(pr, 4) == iv,
            format!(
                "{tag}: VS_PROBE mismatch fmt={} frm={} iv={}",
                pr[2],
                pr[3],
                get_le32(pr, 4)
            ),
        )?;
    }

    for (tag, dst_w, dst_h, otg_ht, otg_vt, fps) in [
        ("yuy2_1440p50", 2560u16, 1440u16, 3000u16, 1500u16, 50i64),
        ("yuy2_4k30", 3840, 2160, 4360, 2250, 25),
    ] {
        let x = &res.snapshot(tag)?.x[..];
        ensure(
            x[0x1F00] == 0x02 && x[0xF06C] == 0x04 && x[0xF660] == 0x40 && x[0xF664] == 0x01,
            tag,
        )?;
        ensure(
            (x[0xF007] & 0x60) == 0x20 && x[0xF004] == 0x6F && x[0xF00C] == 0x7B,
            tag,
        )?;
        ensure(
            (x[0xF04C] & 0x06) == 0x00 && (x[0xF008] & 0x04) == 0x00,
            tag,
        )?;
        ensure(
            (x[0xF581] & 0x2B) == 0x23 && (x[0xF58B] & 0xA0) == 0x80 && r16(x, 0xF597) == 960,
            tag,
        )?;
        ensure(
            x[0xF5A4] == 0x12 && x[0xF5BF] == 0x00 && x[0xF5B5] == 0x80 && x[0xF5B6] == 0xF0,
            tag,
        )?;
        ensure(x[0xF5BE] == 0x78 && r24(x, 0xF584) == 0x1517FF, tag)?;
        ensure(
            (x[0xF58E] & 0x22) == 0x22 && (x[0xF582] & 0x80) == 0x80,
            tag,
        )?;
        ensure(
            r16(x, 0xF610) == 1920 && r16(x, 0xF614) == 1920 && r16(x, 0xF616) == 1440,
            tag,
        )?;
        ensure(r16(x, 0xF622) == 1920 && r16(x, 0xF626) == 1440, tag)?;
        ensure(r16(x, 0xF624) == dst_w && r16(x, 0xF628) == dst_h, tag)?;
        let exp_vmode = if dst_h == 1440 { 0x82 } else { 0x80 };
        ensure(x[0xF632] == 0x80 && x[0xF633] == exp_vmode, tag)?;
        ensure(r16(x, 0xF638) == otg_ht && r16(x, 0xF63A) == otg_vt, tag)?;
        let want_10k = i64::from(otg_ht) * i64::from(otg_vt) * fps / 10000;
        ensure(
            (decode_s_pll3_10k(x) - want_10k).abs() <= 5,
            format!("{tag} PLL3 mismatch"),
        )?;
    }
    let xy4k = &res.snapshot("yuy2_4k30")?.x[..];
    ensure(
        xy4k[0xD1C5] == 2 && xy4k[0xD1C8] == 0x51 && r24(xy4k, 0xD1C9) == 0x0C0000,
        "yuy2_4k30 exact PLL3 mismatch",
    )?;

    for (tag, half_w, dst_h, stride, otg_ht, otg_vt, fps, exp_hsync, exp_hoff) in [
        (
            "nv12_1080p120",
            960u16,
            1080u16,
            240u16,
            1100u16,
            1665u16,
            120i64,
            44u16,
            96u16,
        ),
        ("nv12_1440p60", 1280, 1440, 320, 1500, 2220, 60, 10, 100),
        ("nv12_4k30", 1920, 2160, 480, 2180, 3333, 30, 10, 100),
    ] {
        let x = &res.snapshot(tag)?.x[..];
        ensure(
            x[0x1F00] == 0x10 && x[0xF660] == 0x40 && x[0xF664] == 0x01,
            tag,
        )?;
        ensure(
            x[0xF06C] == 0x00 && x[0xF06D] == 0x20 && x[0xF06E] == 0x00 && x[0xF06F] == 0x01,
            tag,
        )?;
        ensure(
            (x[0xF007] & 0x60) == 0x60 && x[0xF004] == 0x6F && x[0xF00C] == 0x7B,
            tag,
        )?;
        ensure(
            (x[0xF581] & 0x2B) == 0x2B && (x[0xF58B] & 0xA0) == 0xA0,
            tag,
        )?;
        ensure(
            (x[0xFE81] & 0x2B) == 0x2B && (x[0xFE8B] & 0xA0) == 0xA0,
            tag,
        )?;
        ensure(x[0xF5A4] == 0x00 && x[0xF5BF] == 0x07, tag)?;
        ensure(x[0xFEA4] == 0x01 && (x[0xFEBD] & 0x10) == 0x10, tag)?;
        ensure(
            (x[0xF58E] & 0x22) == 0x00 && (x[0xF582] & 0x80) == 0x00,
            tag,
        )?;
        ensure(
            (x[0xFE8E] & 0x22) == 0x00 && (x[0xFE82] & 0x80) == 0x00,
            tag,
        )?;
        ensure(r16(x, 0xF597) == stride && r16(x, 0xFE97) == stride, tag)?;
        let exp_win_h = if tag == "nv12_1440p60" { 1440 } else { 1080 };
        ensure(
            r16(x, 0xF610) == 1920 && r16(x, 0xF614) == half_w && r16(x, 0xF616) == exp_win_h,
            tag,
        )?;
        ensure(
            r16(x, 0xF622) == half_w && r16(x, 0xF624) == half_w && r16(x, 0xF628) == dst_h,
            tag,
        )?;
        ensure(r16(x, 0xF638) == otg_ht && r16(x, 0xF63A) == otg_vt, tag)?;
        ensure(
            r16(x, 0xF63C) == exp_hsync,
            format!("{tag}: hsync={} want {exp_hsync}", r16(x, 0xF63C)),
        )?;
        ensure(
            r16(x, 0xF640) == exp_hoff,
            format!("{tag}: hoffset={} want {exp_hoff}", r16(x, 0xF640)),
        )?;
        let want_10k = 2 * i64::from(otg_ht) * i64::from(otg_vt) * fps / 10000;
        ensure(
            (decode_s_pll3_10k(x) - want_10k).abs() <= 5,
            format!("{tag} PLL3 mismatch"),
        )?;
    }

    let xm60 = &res.snapshot("mjpg_1080p60")?.x[..];
    ensure(
        xm60[0x1F00] == 0x02 && xm60[0xF06C] == 0x04 && xm60[0xF007] == 0xBB,
        "mjpg_1080p60 path",
    )?;
    ensure(
        xm60[0xF004] == 0x6F && xm60[0xF00C] == 0x7B && (xm60[0xF04C] & 0x06) == 0x02,
        "mjpg_1080p60 gates",
    )?;
    ensure(
        (xm60[0xF065] & 0x01) == 0x00 && xm60[0xF660] == 0x40 && xm60[0xF664] == 0x01,
        "mjpg_1080p60 F065/660",
    )?;
    ensure(
        xm60[0xF5A4] == 0x12 && xm60[0xF5BF] == 0x00 && r24(xm60, 0xF584) == 0x0FD1FF,
        "mjpg_1080p60 F580",
    )?;
    ensure(
        (xm60[0xF58E] & 0x22) == 0x22 && (xm60[0xF582] & 0x80) == 0x80,
        "mjpg_1080p60 F58E/82",
    )?;
    ensure((xm60[0xF861] & 0x21) == 0x00, "mjpg_1080p60 F861")?;

    struct MjpgSpec {
        tag: &'static str,
        pmode: u8,
        f06c: u8,
        f007h: u8,
        f618: u8,
        f660: u8,
        f664: u8,
        f008b: u8,
        en1: u8,
        enb: u8,
        e1: u32,
        f14f: u8,
        fticks: u32,
        s1w: u16,
        sc2w: u16,
        otg_ht: u16,
        pll_10k: i64,
        enc_w: u16,
        enc_h: u16,
        exp_mcu: u16,
    }
    let mjpg_specs = [
        MjpgSpec {
            tag: "mjpg_1080p120",
            pmode: 0x44,
            f06c: 0x04,
            f007h: 0x20,
            f618: 0x01,
            f660: 0x41,
            f664: 0x28,
            f008b: 0x00,
            en1: 0x2B,
            enb: 0xA0,
            e1: 0x0FFFFF,
            f14f: 0x00,
            fticks: 1_249_950,
            s1w: 1920,
            sc2w: 1920,
            otg_ht: 2200,
            pll_10k: 14850,
            enc_w: 1920,
            enc_h: 1080,
            exp_mcu: 2024,
        },
        MjpgSpec {
            tag: "mjpg_1080p240",
            pmode: 0x44,
            f06c: 0x04,
            f007h: 0x20,
            f618: 0x01,
            f660: 0x41,
            f664: 0x28,
            f008b: 0x00,
            en1: 0x2B,
            enb: 0xA0,
            e1: 0x0FFFFF,
            f14f: 0x00,
            fticks: 624_900,
            s1w: 1920,
            sc2w: 1920,
            otg_ht: 2200,
            pll_10k: 14850,
            enc_w: 1920,
            enc_h: 1080,
            exp_mcu: 2024,
        },
        MjpgSpec {
            tag: "mjpg_1440p144",
            pmode: 0x44,
            f06c: 0x04,
            f007h: 0x20,
            f618: 0x01,
            f660: 0x41,
            f664: 0x3C,
            f008b: 0x00,
            en1: 0x2B,
            enb: 0xA0,
            e1: 0x0FFFFF,
            f14f: 0x00,
            fticks: 1_041_600,
            s1w: 1920,
            sc2w: 2560,
            otg_ht: 3000,
            pll_10k: 27000,
            enc_w: 2560,
            enc_h: 1440,
            exp_mcu: 3599,
        },
        MjpgSpec {
            tag: "mjpg_1440p60",
            pmode: 0x48,
            f06c: 0x04,
            f007h: 0x20,
            f618: 0x01,
            f660: 0x41,
            f664: 0x3C,
            f008b: 0x00,
            en1: 0x23,
            enb: 0x80,
            e1: 0x1FFFFF,
            f14f: 0x03,
            fticks: 2_499_900,
            s1w: 1920,
            sc2w: 2560,
            otg_ht: 3000,
            pll_10k: 27000,
            enc_w: 2560,
            enc_h: 1440,
            exp_mcu: 3599,
        },
        MjpgSpec {
            tag: "mjpg_4k60",
            pmode: 0x28,
            f06c: 0x07,
            f007h: 0x00,
            f618: 0x00,
            f660: 0x40,
            f664: 0x28,
            f008b: 0x04,
            en1: 0x23,
            enb: 0x80,
            e1: 0x1FFFFF,
            f14f: 0x03,
            fticks: 2_499_900,
            s1w: 3840,
            sc2w: 3840,
            otg_ht: 4360,
            pll_10k: 58860,
            enc_w: 3840,
            enc_h: 2160,
            exp_mcu: 8099,
        },
        MjpgSpec {
            tag: "mjpg_4k30",
            pmode: 0x28,
            f06c: 0x05,
            f007h: 0x20,
            f618: 0x00,
            f660: 0x40,
            f664: 0x28,
            f008b: 0x04,
            en1: 0x23,
            enb: 0x80,
            e1: 0x1FFFFF,
            f14f: 0x03,
            fticks: 4_999_950,
            s1w: 1920,
            sc2w: 3840,
            otg_ht: 4360,
            pll_10k: 29430,
            enc_w: 3840,
            enc_h: 2160,
            exp_mcu: 8099,
        },
        MjpgSpec {
            tag: "mjpg_dci4k60",
            pmode: 0x48,
            f06c: 0x00,
            f007h: 0x60,
            f618: 0x01,
            f660: 0x41,
            f664: 0x07,
            f008b: 0x04,
            en1: 0x23,
            enb: 0x80,
            e1: 0x1FFFFF,
            f14f: 0x03,
            fticks: 2_499_900,
            s1w: 1920,
            sc2w: 2048,
            otg_ht: 2180,
            pll_10k: 58860,
            enc_w: 4096,
            enc_h: 2160,
            exp_mcu: 8639,
        },
    ];
    for sp in &mjpg_specs {
        let x = &res.snapshot(sp.tag)?.x[..];
        ensure(
            x[0x1F00] == sp.pmode,
            format!(
                "{}: 0x1F00=0x{:02X} want 0x{:02X}",
                sp.tag, x[0x1F00], sp.pmode
            ),
        )?;
        ensure(
            x[0xF06C] == sp.f06c,
            format!(
                "{}: 0xF06C=0x{:02X} want 0x{:02X}",
                sp.tag, x[0xF06C], sp.f06c
            ),
        )?;
        ensure(
            x[0xF007] == (sp.f007h | 0x18),
            format!(
                "{}: 0xF007=0x{:02X} want 0x{:02X}",
                sp.tag,
                x[0xF007],
                sp.f007h | 0x18
            ),
        )?;
        ensure(
            x[0xF618] == sp.f618 && x[0xF660] == sp.f660 && x[0xF664] == sp.f664,
            sp.tag,
        )?;
        ensure((x[0xF008] & 0x04) == sp.f008b, sp.tag)?;
        ensure(
            x[0xF004] == 0x7F && x[0xF00C] == 0x7F && (x[0xF04C] & 0x06) == 0x06,
            sp.tag,
        )?;
        let want_f065 = if (sp.pmode & 0x40) != 0 { 0x01 } else { 0x00 };
        ensure((x[0xF065] & 0x01) == want_f065, sp.tag)?;
        ensure(
            (x[0xF861] & 0x2B) == sp.en1 && (x[0xF86B] & 0xA0) == sp.enb && x[0xF863] == 0x0D,
            sp.tag,
        )?;
        ensure(
            (x[0xF86E] & 0x22) == 0x00 && (x[0xF862] & 0x80) == 0x00,
            sp.tag,
        )?;
        ensure(r24(x, 0xF871) == 0 && r24(x, 0xF864) == sp.e1, sp.tag)?;
        ensure(
            get_le32(x, 0xF141) == sp.fticks,
            format!(
                "{}: F141={} want {}",
                sp.tag,
                get_le32(x, 0xF141),
                sp.fticks
            ),
        )?;
        ensure(
            get_le32(x, 0xF145) == 62500 && get_le32(x, 0xF149) == sp.fticks - 62500,
            sp.tag,
        )?;
        ensure(
            x[0xF14F] == sp.f14f && x[0xF150] == 0x40 && x[0xF151] == 0x10,
            sp.tag,
        )?;
        if sp.f14f == 0x03 {
            ensure(
                x[0xF895] == 0x80 && x[0xF896] == 0xF0,
                format!("{}: single-2M ring 0xF895/96", sp.tag),
            )?;
        }
        ensure(
            r16(x, 0xF610) == sp.s1w && r16(x, 0xF624) == sp.sc2w && r16(x, 0xF638) == sp.otg_ht,
            sp.tag,
        )?;
        let got_pll = decode_s_pll3_10k(x);
        ensure(
            (got_pll - sp.pll_10k).abs() <= 5,
            format!("{}: PLL3={got_pll} want {}", sp.tag, sp.pll_10k),
        )?;
        ensure(
            r16(x, 0xFE21) == sp.enc_w
                && r16(x, 0xFE23) == sp.enc_h
                && r16_be(x, 0xFE0A) == sp.exp_mcu,
            sp.tag,
        )?;
    }
    let xdci = &res.snapshot("mjpg_dci4k60")?.x[..];
    ensure(
        r16(xdci, 0xF63C) == 10 && r16(xdci, 0xF640) == 100,
        "mjpg_dci4k60 hsync/hoff",
    )?;
    ensure(
        m.s_bogus_tick_writes.is_empty(),
        "check6b bogus tick writes",
    )?;
    ensure(m.f007_bit3_cleared.is_empty(), "check6b F007 bit 3 cleared")?;

    let xbg = &res.snapshot("bgr3_1080p60")?.x[..];
    ensure(
        xbg[0x1F00] == 0x02 && xbg[0xF06C] == 0x04 && xbg[0xF007] == 0xBB,
        "bgr3_1080p60 path",
    )?;
    ensure(
        xbg[0xF618] == 0x00 && xbg[0xF660] == 0x40 && xbg[0xF664] == 0x07,
        "bgr3_1080p60 F618/660/664",
    )?;
    ensure(
        xbg[0xF004] == 0x6F && xbg[0xF00C] == 0x7B && (xbg[0xF04C] & 0x06) == 0x00,
        "bgr3_1080p60 gates",
    )?;
    ensure(
        xbg[0xF5A4] == 0x12
            && xbg[0xF5BF] == 0x00
            && xbg[0xF5BE] == 0xB4
            && r24(xbg, 0xF584) == 0x17BAFF,
        "bgr3_1080p60 F580",
    )?;
    ensure(
        (xbg[0xF58E] & 0x22) == 0x22 && (xbg[0xF582] & 0x80) == 0x80,
        "bgr3_1080p60 F58E/82",
    )?;
    ensure(
        r16(xbg, 0xF610) == 1920 && r16(xbg, 0xF614) == 1920 && r16(xbg, 0xF616) == 1080,
        "bgr3_1080p60 sc1",
    )?;
    ensure(
        r16(xbg, 0xF622) == 1920 && r16(xbg, 0xF624) == 1920 && r16(xbg, 0xF628) == 1080,
        "bgr3_1080p60 sc2",
    )?;
    ensure(
        r16(xbg, 0xF597) == 1440 && (decode_s_pll3_10k(xbg) - 14850).abs() <= 5,
        "bgr3_1080p60 stride/PLL3",
    )?;

    if target == "ms2130s" {
        assert_ms2130s_no_tx_or_asp(m, "check6b_highres")?;
    }

    println!(
        "PASS M5 Check 6B ({target} high-res/high-fps): YUY2(1440p50/4K30), \
NV12(1080p120/1440p60/4K30 half-W), MJPEG(1080p120/240,1440p60/144,4K30/60,DCI4K60)+tick, \
BGR3(4K->1080p)=OK"
    );
    Ok(())
}

fn check7_uac_3alts_and_tx_or_isolation(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let is_locked = is_locked_cond(sig_addr, rx_st_addr);

    let script_uac = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("alt1", set_if_req(3, 1)),
        HostStep::wait(80_000),
        HostStep::ep5_nrdy(0x1000, 2),
        HostStep::wait(50_000),
        HostStep::snapshot("alt1"),
        step_uac_set("mute_on", 0x01, 2, &[0x01]),
        HostStep::wait(60_000),
        HostStep::snapshot("muted"),
        step_uac_set("mute_off", 0x01, 2, &[0x00]),
        HostStep::wait(60_000),
        HostStep::control_in("alt0_a", set_if_req(3, 0)),
        HostStep::control_in("alt2", set_if_req(3, 2)),
        HostStep::wait(80_000),
        HostStep::ep5_nrdy(0x2000, 0),
        HostStep::wait(50_000),
        HostStep::snapshot("alt2"),
        HostStep::control_in("alt0_b", set_if_req(3, 0)),
        HostStep::control_in("alt3", set_if_req(3, 3)),
        HostStep::wait(80_000),
        HostStep::ep5_nrdy(0x3000, 0),
        HostStep::wait(50_000),
        HostStep::snapshot("alt3"),
        HostStep::control_in("alt0_c", set_if_req(3, 0)),
        HostStep::control_in("alt4", set_if_req(3, 4)),
        HostStep::wait(80_000),
        HostStep::ep5_nrdy(0x3400, 0),
        HostStep::wait(50_000),
        HostStep::snapshot("alt4"),
        HostStep::control_in("alt5_bad", set_if_req(3, 5)),
        HostStep::control_in(
            "halt_ep82",
            [0x02, 0x03, 0x00, 0x00, 0x82, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "clr_halt_ep82",
            [0x02, 0x01, 0x00, 0x00, 0x82, 0x00, 0x00, 0x00],
        ),
        HostStep::ep5_defer_end(true),
        HostStep::control_in("alt0", set_if_req(3, 0)),
        HostStep::wait(60_000),
        HostStep::snapshot("alt0"),
        HostStep::control_in("alt1_same_mps", set_if_req(3, 1)),
        HostStep::ep5_nrdy(0x3800, 0),
        HostStep::snapshot("alt1_pend_nrdy"),
        HostStep::ep5_end_cmplt(),
        HostStep::ep5_defer_end(false),
        HostStep::ep5_nrdy(0x4000, 0),
        HostStep::wait(40_000),
        HostStep::snapshot("alt1_same_mps_ok"),
        HostStep::control_in("alt0_final", set_if_req(3, 0)),
        HostStep::wait(40_000),
    ];

    let mut opts = ProfileOptions::v3(4);
    opts.max_insns = Some(18_000_000);
    let res = run_profile(code, flash_bytes, script_uac, opts)?;
    let m = &res.model;

    ensure(
        res.first("alt5_bad")?.outcome.is_stall(),
        "alt5_bad did not STALL",
    )?;
    ensure(
        res.first("halt_ep82")?.outcome.is_stall()
            && res.first("clr_halt_ep82")?.outcome.is_stall(),
        "ISOC EP82 HALT did not STALL",
    )?;
    let xa1 = &res.snapshot("alt1")?.x[..];

    ensure(
        &xa1[0xF025..0xF028] == b"\x80\x71\x02" && &xa1[0xF084..0xF087] == b"\x80\x71\x02",
        "Alt 1 clocks",
    )?;
    ensure((xa1[0xF0B0] & 0x59) == 0x19, "Alt 1 F0B0")?;
    ensure(
        (xa1[0xD2A2], xa1[0xD2A4], xa1[0xD2A6]) == (0x09, 0x09, 0x09),
        "Alt 1 D2A2/A4/A6",
    )?;
    ensure(
        (xa1[0xFC07] & 0x20) == 0x00 && (get_le32(xa1, 0xE240) & (1 << 17)) != 0,
        "Alt 1 FC07/E240",
    )?;
    ensure(
        xa1[0xF700] == 0x05
            && r16(xa1, 0xF702) == 0xE800
            && r16(xa1, 0xF704) == 0x0800
            && r16(xa1, 0xF706) == 576,
        "Alt 1 F700..06",
    )?;

    let exp_d09d_in_mute: u8 = 0x01;
    let xm = &res.snapshot("muted")?.x[..];
    ensure(
        xm[0xD09D] == exp_d09d_in_mute && (xm[0xF0B0] & 0x04) == 0x04,
        "Mute regs mismatch",
    )?;

    let xa2 = &res.snapshot("alt2")?.x[..];
    ensure(
        &xa2[0xF025..0xF028] == b"\x40\x71\x02" && &xa2[0xF084..0xF087] == b"\x40\x71\x02",
        "Alt 2 clocks",
    )?;
    ensure(
        (xa2[0xF0B0] & 0x59) == 0x09
            && (xa2[0xD2A2], xa2[0xD2A4], xa2[0xD2A6]) == (0x09, 0x09, 0x09),
        "Alt 2 F0B0/D2Ax",
    )?;
    ensure(r16(xa2, 0xF706) == 192, "Alt 2 F706 != 192")?;

    let xa3 = &res.snapshot("alt3")?.x[..];
    ensure(
        &xa3[0xF025..0xF028] == b"\x40\x71\x02" && &xa3[0xF084..0xF087] == b"\x40\x71\x02",
        "Alt 3 clocks",
    )?;
    ensure((xa3[0xF0B0] & 0x59) == 0x49, "Alt 3 F0B0")?;
    ensure(
        (xa3[0xD2A2], xa3[0xD2A4], xa3[0xD2A6]) == (0x00, 0x00, 0x00),
        "Alt 3 6ch must clear 0xD2A2/A4/A6 to 00!",
    )?;
    ensure(
        (xa3[0xD28E] & 0x03) == 0x02,
        "Alt 3 6ch must route MUX4=2 (HDMI RX direct)!",
    )?;
    ensure(r16(xa3, 0xF706) == 576, "Alt 3 F706 != 576")?;

    let xa4 = &res.snapshot("alt4")?.x[..];
    ensure(
        &xa4[0xF025..0xF028] == b"\x40\x71\x02" && &xa4[0xF084..0xF087] == b"\x40\x71\x02",
        "Alt 4 clocks",
    )?;
    ensure(
        (xa4[0xF0B0] & 0x59) == 0x19
            && (xa4[0xD2A2], xa4[0xD2A4], xa4[0xD2A6]) == (0x09, 0x09, 0x09),
        "Alt 4 F0B0/D2Ax",
    )?;
    ensure(r16(xa4, 0xF706) == 288, "Alt 4 F706 != 288")?;

    let ep5_flags_addr = sym_addr(syms, "_dwc")? + 5 * 8 + 4;
    let xalt0 = &res.snapshot("alt0")?.x[..];
    ensure(
        xalt0[0xF700] == 0x00,
        "SET_INTERFACE(3,0) left S REG_AUD_SBLK_CTL (0xF700) running!",
    )?;
    ensure(
        xalt0[ep5_flags_addr] == 0x0D,
        format!(
            "S EP5 flags while ENDTRANSFER pending: 0x{:02X} (want 0x0D)",
            xalt0[ep5_flags_addr]
        ),
    )?;
    ensure(
        !m.ep5_cmds.iter().any(|c| c.op == 4 || c.op == 5),
        "S ISOC EP5 received SETSTALL/CLEARSTALL",
    )?;
    let ep5_cfgs: Vec<_> = m.ep5_cmds.iter().filter(|c| c.op == 1).collect();
    ensure(
        ep5_cfgs.len() == 6,
        format!("S expected 6 EP5 SETEPCONFIG cmds, got {}", ep5_cfgs.len()),
    )?;
    let cfg_mps: Vec<u32> = ep5_cfgs.iter().map(|c| (c.par0 >> 3) & 0x7FF).collect();
    ensure(
        cfg_mps == [192, 576, 192, 576, 288, 576],
        format!("S EP5 mps={cfg_mps:?}"),
    )?;
    ensure(
        ep5_cfgs.iter().all(|c| (c.par0 >> 30) == 0),
        "S EP5 SETEPCONFIG must use ACTION_INIT",
    )?;
    let ep5_starts: Vec<_> = m.ep5_cmds.iter().filter(|c| c.op == 6).collect();
    ensure(
        ep5_starts.iter().filter(|c| c.status == 2).count() == 2,
        "BUS_EXPIRY retries not exercised",
    )?;
    let pend_ic = res.snapshot("alt1_pend_nrdy")?.ic;
    let starts_before = ep5_starts.iter().filter(|c| c.ic <= pend_ic).count();
    ensure(
        starts_before == 6,
        format!("S duplicate EP5 STARTTRANSFER while END_TRANSFER_PENDING: {starts_before}"),
    )?;
    let ep5_ok: Vec<_> = ep5_starts.iter().filter(|c| c.status == 0).collect();
    ensure(ep5_ok.len() == 5, format!("ep5_ok len {}", ep5_ok.len()))?;
    let ok_sz: Vec<u32> = ep5_ok
        .iter()
        .map(|c| get_le32(&c.trb0, 8) & 0xFF_FFFF)
        .collect();
    ensure(
        ok_sz == [576, 192, 576, 288, 576],
        format!("ep5_ok sz={ok_sz:?}"),
    )?;
    for c_ok in &ep5_ok {
        ensure(
            get_le32(&c_ok.trb0, 0) == 0xE800 && get_le32(&c_ok.trb1, 0) == 0xEC00,
            "EP5 TRB DMA addresses != 0xE800/0xEC00",
        )?;
    }

    if target == "ms2130s" {
        ensure((xa1[0xD28E] & 0x03) == 0x02, "ms2130s 0xD28E mismatch")?;
        assert_ms2130s_no_tx_or_asp(m, "check7_uac")?;
        println!(
            "PASS M5 Check 7 (ms2130s 3-alt UAC + zero-TX/ASP isolation): \
Alt1(576B/96k/2ch)+Alt2(192B/48k/2ch)+Alt3(576B/48k/6ch 0xD2A2/A4/A6=00), \
BUS_EXPIRY=2, AUD_DMA=0xE800/EC00, 0 TX/ASP/SAO writes"
        );
        return Ok(());
    }

    let cap_flags = find_mscf_in_home(code).map_or(0u8, |off| code[off + 7]);
    let exp_d28e = if (cap_flags & 0x04) != 0 { 0x21 } else { 0x22 };
    ensure(
        xa1[0xD28E] == exp_d28e && (xa1[0xD280] & 0x01) == 0x01,
        format!("ms2131s 0xD28E=0x{:02X} want 0x{exp_d28e:02X}", xa1[0xD28E]),
    )?;

    let tx_act_addr = sym_addr(syms, "_tx_active")?;
    let fsm_addr = sym_addr(syms, "_edid_fsm_state")?;
    let dirty_256 = build_dirty_hdmi20_edid_256();
    let dvi_128 = build_dvi_edid_128();
    let edid_cap: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));

    let mk_cap = |tag: &'static str, want_fsm: u8, want_tx: u8| {
        let store = Arc::clone(&edid_cap);
        WaitCond::new(move |c, m| {
            if c.x[fsm_addr] == want_fsm && c.x[tx_act_addr] == want_tx {
                if let Ok(mut g) = store.lock() {
                    g.insert(tag.to_string(), m.edid_ram.to_vec());
                }
                true
            } else {
                false
            }
        })
    };

    let script_tx = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("src_lock", is_locked, 3_000_000),
        HostStep::sink_hpd(true, Some(dirty_256)),
        HostStep::hdmi_wait_cond("hp_dirty", mk_cap("dirty", 3, 1), 3_000_000),
        HostStep::snapshot("tx_dirty"),
        HostStep::sink_hpd(false, None),
        HostStep::hdmi_wait_cond("unplug_1", mk_cap("fallback", 0, 0), 3_000_000),
        HostStep::sink_hpd(true, Some(dvi_128)),
        HostStep::hdmi_wait_cond("hp_dvi", mk_cap("dvi", 3, 1), 3_000_000),
        HostStep::snapshot("tx_dvi"),
    ];
    let mut opts_tx = ProfileOptions::v3(4);
    opts_tx.max_insns = Some(22_000_000);
    let res_tx = run_profile(code, flash_bytes, script_tx, opts_tx)?;
    let m_tx = &res_tx.model;
    let xtx = &res_tx.snapshot("tx_dirty")?.x[..];
    let xdvi = &res_tx.snapshot("tx_dvi")?.x[..];

    ensure(
        r16_be(xtx, 0xFDEB) == 0x00C0 && r16_be(xtx, 0xFDED) == 0x00E0,
        "48 MHz SERM_TIMING mismatch",
    )?;
    ensure(
        r16_be(xtx, 0xFD8B) == 0x03C0 && r16_be(xtx, 0xFD8D) == 0x0468,
        "48 MHz DDC_TIMING mismatch",
    )?;
    ensure(
        (xtx[0xF00B] & 0x20) == 0x20,
        format!(
            "S HDMI TX CSC gate 0xF00B=0x{:02X} missing bit 5",
            xtx[0xF00B]
        ),
    )?;
    ensure(
        m_tx.tx_last_if.contains_key(&0x82) && m_tx.tx_last_if.contains_key(&0x84),
        "missing TX AVI/Audio InfoFrames",
    )?;

    let caps = edid_cap
        .lock()
        .map_err(|_| EmuError::Assertion("edid_cap mutex poisoned".into()))?;
    let cap_dirty = caps
        .get("dirty")
        .ok_or_else(|| EmuError::Assertion("missing captured dirty EDID".into()))?;
    let cap_dvi = caps
        .get("dvi")
        .ok_or_else(|| EmuError::Assertion("missing captured DVI EDID".into()))?;
    let cap_fallback = caps
        .get("fallback")
        .ok_or_else(|| EmuError::Assertion("missing captured fallback EDID".into()))?;

    let ed_dirty = run_edid_decode_check(cap_dirty, "m5_dirty", false)?;
    let ed_dvi = run_edid_decode_check(cap_dvi, "m5_dvi", false)?;
    let _ = run_edid_decode_check(cap_fallback, "m5_fallback", false)?;
    ensure(
        &xtx[0x2000..0x2100] == cap_dirty.as_slice(),
        "XRAM_EDID_SHADOW missed dirty sink EDID",
    )?;
    ensure(
        &xdvi[0x2000..0x2100] == cap_dvi.as_slice(),
        "XRAM_EDID_SHADOW missed DVI sink EDID",
    )?;
    ensure(
        !ed_dirty.contains("HDMI Forum") && ed_dirty.contains("Maximum TMDS clock: 340 MHz"),
        "dirty sink EDID filter mismatch",
    )?;
    ensure(
        ed_dvi.contains("Basic audio") && (xdvi[0xFB03] & 0x01) == 0x01,
        "DVI sink EDID / TX mode mismatch",
    )?;

    println!(
        "PASS M5 Check 7 (ms2131s 3-alt UAC + HDMI TX/DDC): \
Alt1/2/3(576/192/576B, 6ch 0xD2A2/A4/A6=00), BUS_EXPIRY=2, \
48MHz SERM/DDC timing OK, dirty+DVI+fallback edid-decode=PASS"
    );
    Ok(())
}

fn check8_nosig_hold_stream(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let nosig_addr = sym_addr(syms, "_nosig_mode")? as u16;
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let vrun_addr = sym_addr(syms, "_video_running")?;
    let slive_addr = sym_addr(syms, "_stream_live")?;

    let is_locked = is_locked_cond(sig_addr, rx_st_addr);
    let is_unplugged = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0 && c.x[vrun_addr] == 0
    });

    let hid_if: u8 = if syms.contains_key("_alt_aud_out") {
        5
    } else {
        4
    };
    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::poke_xram(nosig_addr, 1),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(150_000),
        step_hid_set(
            "s_b5",
            0x0301,
            hid_if,
            &[1, 0xB5, 0xF0, 0x07, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_b5", hid_get(0x0301, hid_if, 9)),
        HostStep::snapshot("parked0"),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock", is_locked, 3_000_000),
        HostStep::ep7_in(500_000),
        HostStep::snapshot("live1"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug", is_unplugged, 2_000_000),
        HostStep::snapshot("parked2"),
    ];
    let mut opts = ProfileOptions::v3(4);
    opts.max_insns = Some(18_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    let p0 = res.snapshot("parked0")?;
    let ep7_st_p0 = m
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 6 && c.ic <= p0.ic)
        .count();
    ensure(
        ep7_st_p0 == 0,
        format!("HOLD_STREAM emitted {ep7_st_p0} STARTTRANSFER while unlocked!"),
    )?;
    let xp0 = &p0.x[..];
    ensure(
        xp0[0xF720] == 0x80 && xp0[0xF72A] == 0x80 && xp0[0xF007] == 0x08,
        "parked0 F720/2A/F007",
    )?;
    ensure(
        (xp0[0xF050] & 0x01) == 0x00 && (xp0[0xF005] & 0x60) == 0x20,
        "parked0 F050/F005",
    )?;
    ensure(
        (xp0[0xF016] & 0x40) == 0x40 && xp0[0xFC8E] == 0x11 && xp0[0xFC8F] == 0x11,
        "parked0 F016/FC8E/8F",
    )?;
    ensure(
        xp0[vrun_addr] == 0 && xp0[slive_addr] == 0,
        "parked0 vrun/slive",
    )?;
    let gb5 = res.first_bytes("g_b5")?;
    ensure(
        gb5.len() == 9 && gb5[0] == 1 && gb5[1] == 0xB5,
        "parked0 HID g_b5",
    )?;

    let xl1 = &res.snapshot("live1")?.x[..];
    ensure(
        xl1[vrun_addr] == 1 && xl1[slive_addr] == 1 && xl1[0xF720] == 0x89,
        "live1 mismatch",
    )?;

    let xp2 = &res.snapshot("parked2")?.x[..];
    ensure(
        m.ep7_cmds.iter().any(|c| c.op == 8),
        "HOLD_STREAM did not emit ENDTRANSFER on unplug!",
    )?;
    ensure(
        xp2[vrun_addr] == 0 && xp2[slive_addr] == 0 && xp2[0xF720] == 0x80 && xp2[0xF72A] == 0x80,
        "parked2 mismatch",
    )?;

    println!(
        "PASS M5 Check 8 ({target} MS_NOSIG_HOLD_STREAM): parked(0 START)->live(1)->parked(0), HID live, 0 wedges"
    );
    Ok(())
}

fn check9_recovery_isolation(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    hid_if: u8,
) -> Result<(), EmuError> {
    let expected_prod = if target == "ms2131s" {
        "MS2131S Recovery"
    } else {
        "MS2130S Recovery"
    };
    let expected_pid: u16 = if target == "ms2131s" { 0x2133 } else { 0x2132 };
    let flash_len: u32 = 0x0010_0000;
    let mut exp_f4 = vec![0x01, 0xF4];
    exp_f4.extend_from_slice(&flash_len.to_be_bytes());
    exp_f4.extend_from_slice(&[0x00, 0x00, 0x00]);

    let mut p0302 = vec![0x02u8];
    p0302.resize(64, 0xAA);
    let mut p0303 = vec![0x03u8];
    p0303.resize(64, 0x55);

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
        step_hid_set(
            "fc_enter",
            0x0301,
            hid_if,
            &[1, 0xFC, 0x01, 0, 0, 0, 0, 0, 0],
        ),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("cfg", gd(2, 0, 64, 0)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("hid_rdesc", [0x81, 0x06, 0x00, 0x22, 0x00, 0x00, 54, 0x00]),
        HostStep::snapshot("rec_neg0"),
        step_hid_set("bad_0300", 0x0300, 0, &[0xB5, 0xF0, 0x07, 0, 0, 0, 0, 0]),
        step_hid_set("bad_0302", 0x0302, 0, &p0302),
        step_hid_set("bad_0303", 0x0303, 0, &p0303),
        step_hid_set("op_f0", 0x0301, 0, &[1, 0xF0, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::snapshot("rec_neg1"),
        step_hid_set("s_f4", 0x0301, 0, &[1, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_f4", hid_get(0x0301, 0, 9)),
        step_hid_set("s_b5", 0x0301, 0, &[1, 0xB5, 0x1F, 0xC0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5", hid_get(0x0301, 0, 9)),
        HostStep::wait(60_000),
        HostStep::snapshot("rec_end"),
    ];

    let res = run_flash_profile(code, flash_bytes, script, true, 0x3F02, 4, 0xFD, 60_000_000)?;
    let m = &res.model;
    let c = &res.cpu;

    let dev_boot = res.first_bytes("dev_boot")?;
    ensure(
        r16(dev_boot, 8) == 0x345F && r16(dev_boot, 10) == expected_pid,
        "P2.1==0 cold boot did not stay normal",
    )?;
    ensure(
        (c.x[0xF005] & 0x40) == 0,
        format!(
            "{target} S REG_SYS_GATE 0xF005=0x{:02X} bit 6 should be 0",
            c.x[0xF005]
        ),
    )?;
    let dev = res.first_bytes("dev")?;
    ensure(
        r16(dev, 8) == 0x345F && r16(dev, 10) == 0x0001,
        "HID-only VID/PID != 345f:0001",
    )?;
    ensure(
        res.first_bytes("cfg")? == CFG_DESC_RECOVERY_SS
            && res.first_bytes("hid_rdesc")? == HID_REPORT_VS,
        "HID-only cfg/hid_rdesc mismatch",
    )?;
    ensure(
        res.model
            .ep9_cmds
            .iter()
            .any(|c| c.op == 1 && ((c.par1 >> 16) & 0xFF) == 7)
            && !res.model.ep9_cmds.iter().any(|c| c.op == 6 || c.op == 7)
            && (res.model.rega_c720_dalepena & (1 << 9)) != 0,
        "HID-only mode must configure EP9 (SETEPCONFIG+DALEPENA) without STARTTRANSFER",
    )?;
    ensure(
        res.first_bytes("str2")? == utf16_desc(expected_prod),
        "HID-only product string mismatch",
    )?;
    for k in ["bad_0300", "bad_0302", "bad_0303", "op_f0"] {
        ensure(
            res.first(k)?.outcome.is_stall(),
            format!("HID-only {k} did not STALL"),
        )?;
    }
    ensure(
        res.first_bytes("g_f4")? == exp_f4.as_slice(),
        "HID-only 0xF4 mismatch",
    )?;
    let gb5 = res.first_bytes("g_b5")?;
    ensure(
        gb5.len() == 9 && &gb5[0..2] == b"\x01\xB5",
        "HID-only 0xB5 mismatch",
    )?;

    let bw0 = &res.snapshot("rec_neg0")?.bank_writes;
    let bw1 = &res.snapshot("rec_end")?.bank_writes;
    ensure(
        bw0 == bw1,
        format!("HID-only mode switched banks: {bw0:?} -> {bw1:?}"),
    )?;

    let ic0 = res.snapshot("rec_neg0")?.ic;
    let ic1 = res.snapshot("rec_neg1")?.ic;
    let spi_neg: Vec<_> = m
        .sfr_writes
        .iter()
        .filter(|&&(ic, s, _)| ic0 <= ic && ic <= ic1 && (s == 0xC8 || s == 0xC9))
        .collect();
    ensure(
        spi_neg.is_empty(),
        format!(
            "HID-only negative HID wrote SFR 0xC8/0xC9: {:?}",
            &spi_neg[..spi_neg.len().min(8)]
        ),
    )?;

    let forbidden: Vec<_> = m
        .xdata_writes
        .iter()
        .filter(|&&(ic, ad, _)| {
            ic > ic0
                && ((0xD180..=0xD2AF).contains(&ad)
                    || (0xD090..=0xD0AF).contains(&ad)
                    || (0xE000..=0xEFFF).contains(&ad)
                    || (0xF500..=0xF6FF).contains(&ad)
                    || (0xF860..=0xF9FF).contains(&ad)
                    || (0xFB00..=0xFEFF).contains(&ad))
        })
        .collect();
    ensure(
        forbidden.is_empty(),
        format!(
            "HID-only mode touched forbidden S regs: {:?}",
            &forbidden[..forbidden.len().min(8)]
        ),
    )?;

    println!(
        "PASS M5 Check 9 ({target} P2.1==0 normal + 0xFC->345f:0001 isolation): 345f:0001, 54B HID, \
0 bank switches in HID-only, 0x0300/02/03=STALL(0 SPI wr), max_SP=0x{:02X}",
        res.max_sp
    );
    Ok(())
}

fn check10_stuck_pll_ea0_bound(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let is_locked = is_locked_cond(sig_addr, rx_st_addr);

    let hid_if: u8 = if syms.contains_key("_alt_aud_out") {
        5
    } else {
        4
    };
    let mut ea0_03 = 0u64;
    let mut ea0_00 = 0u64;
    for stuck_val in [0x03u8, 0x00u8] {
        let script = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            step_uvc_set("commit", 2, 0, 1, &make_vs_probe_q(1, 2, 166666, 0)),
            HostStep::ep7_in(600_000),
            HostStep::hdmi_mode("1080p60_rgb", false),
            HostStep::hdmi_wait_cond("lock_stuck", is_locked.clone(), 4_000_000),
            step_hid_set(
                "s_b5",
                0x0301,
                hid_if,
                &[1, 0xB5, 0xF0, 0x07, 0, 0, 0, 0, 0],
            ),
            HostStep::control_in("g_b5", hid_get(0x0301, hid_if, 9)),
        ];
        let mut opts = ProfileOptions::v3(4);
        opts.max_insns = Some(15_000_000);
        let res = run_profile_with_hook(code, flash_bytes, script, opts, |_c, m| {
            m.stuck_pll_status = Some(stuck_val);
        })?;
        ensure(
            res.max_ea0_insns <= 85_000,
            format!(
                "{target} stuck PLL 0x{stuck_val:02X}: max_EA0={} > 85,000",
                res.max_ea0_insns
            ),
        )?;
        if stuck_val == 0x03 {
            ea0_03 = res.max_ea0_insns;
        } else {
            ea0_00 = res.max_ea0_insns;
        }
    }

    println!(
        "PASS M5 Check 10 ({target} stuck frac PLL EA=0 bound): \
stuck_0x03 max_EA0={ea0_03}, stuck_0x00 max_EA0={ea0_00} (<= 85,000)"
    );
    Ok(())
}

fn osd_luma(n: u8) -> u8 {
    let u8v = ((n & 0x0F) << 4) | (n & 0x0F);
    ((u16::from(u8v) * 0xF3) / 0xFF) as u8
}

fn expected_osd_yuy2_words(logo: &[u8], area_w: u32, area_h: u32) -> BTreeMap<u32, [u8; 4]> {
    let x0 = (area_w - 260) / 2;
    let y0 = (area_h - 77) / 2;
    let mut exp = BTreeMap::new();
    for r in 0..77u32 {
        let y = y0 + r;
        let row = &logo[(r as usize) * 130..(r as usize + 1) * 130];
        for (waddr, &px) in ((area_w * y + x0) / 2..).zip(row.iter()) {
            if px != 0 {
                exp.insert(waddr, [osd_luma(px >> 4), 0x80, osd_luma(px & 0x0F), 0x80]);
            }
        }
    }
    exp
}

fn expected_osd_nv12_words(
    logo: &[u8],
    area_w: u32,
    area_h: u32,
    decim_x2: bool,
) -> BTreeMap<u32, [u8; 4]> {
    let mut x0 = (area_w - 260) / 2;
    let y0 = (area_h - 77) / 2;
    let mut w = 260u32;
    if decim_x2 {
        x0 += w >> 2;
        w >>= 1;
    }
    let mut exp = BTreeMap::new();
    for r in 0..77u32 {
        let y = y0 + r;
        let mut y_addr = (area_w * y + x0) / 4;
        let mut uv_addr = (((area_w * y) / 2 + x0) / 4) + 0x0A0000;
        let mut row = logo[(r as usize) * 130..(r as usize + 1) * 130].to_vec();
        if decim_x2 {
            let half_w = (w >> 1) as usize;
            for j in 0..half_w {
                row[j] = (row[j << 1] & 0xF0) | ((row[(j << 1) + 1] >> 4) & 0x0F);
            }
        }
        for col in 0..(w >> 2) as usize {
            let p0 = row[col * 2];
            let p1 = row[col * 2 + 1];
            if (p0 | p1) != 0 {
                exp.insert(
                    y_addr,
                    [
                        osd_luma(p0 >> 4),
                        osd_luma(p0 & 0x0F),
                        osd_luma(p1 >> 4),
                        osd_luma(p1 & 0x0F),
                    ],
                );
                if (y & 1) == 0 {
                    exp.insert(uv_addr, [0x80, 0x80, 0x80, 0x80]);
                }
            }
            y_addr += 1;
            uv_addr += 1;
        }
    }
    exp
}

fn check11_osd_v3b_splash(
    code: &[u8],
    v3bin_path: &Path,
    syms: &BTreeMap<String, u32>,
    target: &str,
    no_ms213x: bool,
    fw_dir: Option<&Path>,
) -> Result<(), EmuError> {
    let v3_bytes = fs::read(v3bin_path).map_err(|source| EmuError::IoPath {
        path: v3bin_path.to_path_buf(),
        source,
    })?;
    ensure(
        v3_bytes.len() == 116_736,
        format!("V3b container must be 116,736 B, got {}", v3_bytes.len()),
    )?;
    let logo_bytes = &v3_bytes[0x1A000..0x1C71A];
    ensure(
        logo_bytes.len() == 10_010 && logo_bytes.iter().any(|&b| b != 0xFF),
        "V3b OSD logo slot blank or wrong size",
    )?;

    let _ = roundtrip_verify(&v3_bytes)?;

    if !no_ms213x {
        let ms213x = find_ms213x(fw_dir).ok_or_else(|| {
            EmuError::Assertion("ms213x CLI not found (set MS213X or pass --no-ms213x)".into())
        })?;
        let insp = Command::new(&ms213x)
            .args(["--json", "image", "inspect"])
            .arg(v3bin_path)
            .output()?;
        ensure(
            insp.status.success(),
            format!(
                "ms213x inspect failed: {} {}",
                String::from_utf8_lossy(&insp.stderr),
                String::from_utf8_lossy(&insp.stdout)
            ),
        )?;
        let rep: Value = serde_json::from_slice(&insp.stdout)?;
        ensure(
            rep["container_kind"] == "v3b_banked_osd",
            "inspect container_kind",
        )?;
        ensure(rep["file_size"] == 116_736, "inspect file_size")?;
        ensure(
            rep["osd_slots"].as_array().is_some_and(|a| a.len() == 1)
                && rep["osd_slots"][0]["present"] == true,
            "inspect osd_slots",
        )?;
        ensure(rep["mscf"]["caps"]["osd"] == true, "inspect mscf.caps.osd")?;

        let parent = v3bin_path.parent().unwrap_or_else(|| Path::new("."));
        let patched_path = parent.join(format!(
            ".{target}_osd_patch_test_{}.bin",
            std::process::id()
        ));
        let patch_res = (|| -> Result<(), EmuError> {
            let patch_proc = Command::new(&ms213x)
                .args(["--json", "image", "patch"])
                .arg(v3bin_path)
                .arg(&patched_path)
                .args([
                    "-s",
                    "nosig_mode=hold_stream",
                    "-s",
                    "sharpness=on",
                    "--serial",
                    "20261202",
                ])
                .output()?;
            ensure(
                patch_proc.status.success(),
                format!(
                    "ms213x patch-fw failed: {} {}",
                    String::from_utf8_lossy(&patch_proc.stderr),
                    String::from_utf8_lossy(&patch_proc.stdout)
                ),
            )?;
            let patched_bytes = fs::read(&patched_path).map_err(|source| EmuError::IoPath {
                path: patched_path.clone(),
                source,
            })?;
            ensure(patched_bytes.len() == 116_736, "patched V3b len != 116736")?;
            ensure(
                patched_bytes[0x18034..0x1C800] == v3_bytes[0x18034..0x1C800],
                "ms213x patch-fw modified V3b tail 0x18034..0x1C7FF!",
            )?;
            let insp_p = Command::new(&ms213x)
                .args(["--json", "image", "inspect"])
                .arg(&patched_path)
                .output()?;
            ensure(
                insp_p.status.success(),
                format!(
                    "ms213x inspect patched failed: {}",
                    String::from_utf8_lossy(&insp_p.stderr)
                ),
            )?;
            let rep_p: Value = serde_json::from_slice(&insp_p.stdout)?;
            ensure(
                rep_p["container_kind"] == "v3b_banked_osd",
                "patched container_kind",
            )?;
            ensure(
                rep_p["osd_slots"][0]["present"] == true,
                "patched osd_slots",
            )?;
            ensure(rep_p["mscf"]["caps"]["osd"] == true, "patched caps.osd")?;
            ensure(
                rep_p["mscf"]["body"]["nosig_mode"] == "hold_stream",
                "patched nosig_mode",
            )?;
            let _ = roundtrip_verify(&patched_bytes)?;
            Ok(())
        })();
        let _ = fs::remove_file(&patched_path);
        patch_res?;
    }

    let osd_act_addr = sym_addr(syms, "_osd_logo_active")?;
    let osd_row_addr = sym_addr(syms, "_osd_row_idx")?;
    let osd_w_addr = sym_addr(syms, "_osd_area_w")?;
    let osd_h_addr = sym_addr(syms, "_osd_area_h")?;
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let nosig_addr = sym_addr(syms, "_nosig_mode")?;
    let bank_shadow_addr = (sym_addr(syms, "__bank_shadow")? & 0xFF) as u8;

    let osd_mid_render = WaitCond::new(move |c, _m| {
        let r = r16(&c.x[..], osd_row_addr);
        c.x[osd_act_addr] == 1 && (5..=60).contains(&r)
    });
    let osd_done =
        WaitCond::new(move |c, _m| c.x[osd_act_addr] == 1 && r16(&c.x[..], osd_row_addr) == 0xFFFF);
    let is_locked = is_locked_cond(sig_addr, rx_st_addr);

    let hid_if: u8 = if syms.contains_key("_alt_aud_out") {
        5
    } else {
        4
    };
    let script_main = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("uac_alt2", set_if_req(3, 2)),
        HostStep::wait(40_000),
        step_uvc_set("c_yuy2_1080p", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::ep7_in(350_000),
        HostStep::osd_audit(true),
        HostStep::hdmi_wait_cond("yuy2_mid", osd_mid_render.clone(), 2_500_000),
        HostStep::snapshot("yuy2_mid"),
        step_hid_set(
            "s_f5_mid",
            0x0301,
            hid_if,
            &[1, 0xF5, 0x00, 0x00, 0x00, 0, 0, 0, 0],
        ),
        HostStep::control_in("g_f5_mid", hid_get(0x0301, hid_if, 9)),
        step_hid_set(
            "s_f7_base",
            0x0301,
            hid_if,
            &[1, 0xF7, 0x01, 0x01, 0xA0, 0x00, 0, 0, 0],
        ),
        step_hid_set(
            "s_f7_off",
            0x0301,
            hid_if,
            &[1, 0xF7, 0x00, 0, 0, 0, 0x00, 0x82, 0],
        ),
        HostStep::control_in("g_f7_mid", hid_get(0x0301, hid_if, 9)),
        HostStep::hdmi_wait_cond("yuy2_done", osd_done.clone(), 4_000_000),
        HostStep::snapshot("yuy2_done"),
        step_uvc_set("c_nv12_720p", 2, 0, 1, &make_vs_probe_q(3, 2, 166666, 0)),
        HostStep::hdmi_wait_cond("nv12_mid", osd_mid_render, 2_500_000),
        HostStep::hdmi_wait_cond("nv12_done", osd_done.clone(), 4_000_000),
        HostStep::snapshot("nv12_done"),
        step_uac_set("uac_mute_on", 0x01, 2, &[0x01]),
        HostStep::control_in("uac_get_on", uac_get(0x81, 0x01, 2, 2, 1, 0)),
        HostStep::wait(40_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("locked_muted", is_locked.clone(), 4_000_000),
        HostStep::snapshot("locked_muted"),
        step_uac_set("uac_mute_off", 0x01, 2, &[0x00]),
        HostStep::control_in("uac_get_off", uac_get(0x81, 0x01, 2, 2, 1, 0)),
        HostStep::wait(60_000),
        HostStep::snapshot("locked_unmuted"),
        HostStep::osd_audit(false),
    ];
    let mut opts_m = ProfileOptions::v3(4);
    opts_m.max_insns = Some(24_000_000);
    let res_m = run_profile_with_hook(code, &v3_bytes, script_main, opts_m, |_c, m| {
        m.osd_bank_shadow_addr = Some(bank_shadow_addr);
    })?;
    let mm = &res_m.model;

    let sm_mid = res_m.snapshot("yuy2_mid")?;
    let xmid = &sm_mid.x[..];
    ensure(xmid[osd_act_addr] == 1, "yuy2_mid osd_act != 1")?;
    ensure(
        (xmid[0xF582] & 0x08) == 0x08 && (xmid[0xFE82] & 0x08) == 0x08,
        "yuy2_mid freeze",
    )?;
    let exp_d09d_in_mute: u8 = 0x01;
    ensure(
        (xmid[0xF0B0] & 0x04) == 0x04 && xmid[0xD09D] == exp_d09d_in_mute,
        "yuy2_mid audio mute",
    )?;
    ensure(
        (xmid[0xFCB9] & 0x01) == 0x01,
        "VIDEO_MUTE must stay 1 while rendering rows",
    )?;
    ensure(xmid[0x1F00] == 0x01, "yuy2_mid 0x1F00 != 0x01")?;
    ensure(
        sm_mid.sdram_fills.len() > 1,
        "yuy2_mid expected full clear + SMPTE color-bar SDRAM fills",
    )?;
    let f0 = &sm_mid.sdram_fills[0];
    ensure(
        f0.base == 0x000000
            && f0.cnt == 0x100000
            && f0.word == 0x8000_8000
            && f0.bytes == [0x00, 0x80, 0x00, 0x80],
        format!("yuy2_mid fill mismatch: {f0:?}"),
    )?;
    for (name, exp_bytes) in [
        ("75% yellow", [168u8, 44, 168, 136]),
        ("75% cyan", [145u8, 147, 145, 44]),
        ("75% red", [51u8, 109, 51, 212]),
        ("100% white", [235u8, 128, 235, 128]),
    ] {
        ensure(
            sm_mid.sdram_fills.iter().any(|f| f.bytes == exp_bytes),
            format!("yuy2_mid missing SMPTE {name} bar fill"),
        )?;
    }

    let mut exp_f5_mid = vec![0x01u8];
    exp_f5_mid.extend_from_slice(&v3_bytes[0..8]);
    let mut exp_f7_mid = vec![0x01u8];
    exp_f7_mid.extend_from_slice(&v3_bytes[0x1A082..0x1A08A]);
    ensure(
        res_m.first_bytes("g_f5_mid")? == exp_f5_mid.as_slice(),
        "mid-OSD HID 0xF5 corrupted",
    )?;
    ensure(
        res_m.first_bytes("g_f7_mid")? == exp_f7_mid.as_slice(),
        "mid-OSD HID 0xF7 corrupted",
    )?;

    let sm_yd = res_m.snapshot("yuy2_done")?;
    let xyd = &sm_yd.x[..];
    ensure(
        (xyd[0xFCB9] & 0x01) == 0x00,
        "VIDEO_MUTE must clear after row 77 (YUY2)",
    )?;
    ensure(
        xyd[0xF058] == 0x00,
        "paged SDRAM window must close after row write",
    )?;
    ensure(sm_yd.sdram_win_closes >= 77, "sdram_win_closes < 77")?;
    let exp_yuy2 = expected_osd_yuy2_words(logo_bytes, 1920, 1080);
    ensure(
        sm_yd.sdram_words == exp_yuy2,
        format!(
            "YUY2 OSD SDRAM mismatch: got {} words, want {}",
            sm_yd.sdram_words.len(),
            exp_yuy2.len()
        ),
    )?;

    let sm_nd = res_m.snapshot("nv12_done")?;
    let xnd = &sm_nd.x[..];
    ensure(
        xnd[0x1F00] == 0x10 && (xnd[0xF582] & 0x08) == 0x08 && (xnd[0xFE82] & 0x08) == 0x08,
        "nv12_done freeze",
    )?;
    ensure(
        r16(xnd, osd_w_addr) == 1280 && r16(xnd, osd_h_addr) == 720,
        "nv12_done geom",
    )?;
    ensure(
        (xnd[0xFCB9] & 0x01) == 0x00 && xnd[0xF058] == 0x00,
        "nv12_done unmute/close",
    )?;
    let yuy2_fill_count = sm_yd.sdram_fills.len();
    ensure(
        sm_nd.sdram_fills.len() > yuy2_fill_count + 2,
        format!(
            "expected NV12 clear + SMPTE fills after YUY2 ({yuy2_fill_count}), got {}",
            sm_nd.sdram_fills.len()
        ),
    )?;
    let nv12_fills = &sm_nd.sdram_fills[yuy2_fill_count..];
    ensure(
        nv12_fills[0].base == 0x000000
            && nv12_fills[0].cnt == 0x0A0000
            && nv12_fills[0].word == 0x0000_0000,
        "NV12 Y clear fill mismatch",
    )?;
    ensure(
        nv12_fills[1].base == 0x0A0000
            && nv12_fills[1].cnt == 0x040000
            && nv12_fills[1].word == 0x8080_8080,
        "NV12 UV clear fill mismatch",
    )?;
    ensure(
        nv12_fills
            .iter()
            .any(|f| f.base >= 0x0A0000 && f.bytes == [44, 136, 44, 136]),
        "NV12 missing SMPTE 75% yellow UV fill",
    )?;
    let exp_nv12 = expected_osd_nv12_words(logo_bytes, 1280, 720, false);
    ensure(
        sm_nd.sdram_words == exp_nv12,
        format!(
            "NV12 OSD SDRAM mismatch: got {} words, want {}",
            sm_nd.sdram_words.len(),
            exp_nv12.len()
        ),
    )?;

    ensure(
        res_m.first_bytes("uac_get_on")? == [0x01] && res_m.first_bytes("uac_get_off")? == [0x00],
        "UAC mute get mismatch",
    )?;
    let xlm = &res_m.snapshot("locked_muted")?.x[..];
    ensure(xlm[osd_act_addr] == 0, "locked_muted osd_act != 0")?;
    ensure(
        (xlm[0xF582] & 0x08) == 0x00
            && (xlm[0xFE82] & 0x08) == 0x00
            && (xlm[0xF510] & 0x08) == 0x08,
        "locked_muted unfreeze",
    )?;
    ensure(
        (xlm[0xF0B0] & 0x04) == 0x04 && xlm[0xD09D] == exp_d09d_in_mute,
        format!(
            "host UAC mute lost across OSD exit! F0B0=0x{:02X} D09D=0x{:02X}",
            xlm[0xF0B0], xlm[0xD09D]
        ),
    )?;
    let xlu = &res_m.snapshot("locked_unmuted")?.x[..];
    let exp_d09d_unmuted: u8 = u8::from(syms.contains_key("_alt_aud_out"));
    ensure(
        (xlu[0xF0B0] & 0x04) == 0x00 && xlu[0xD09D] == exp_d09d_unmuted,
        format!(
            "host UAC unmute failed! F0B0=0x{:02X} D09D=0x{:02X}",
            xlu[0xF0B0], xlu[0xD09D]
        ),
    )?;

    ensure(
        mm.sdram_win_bad_writes.is_empty(),
        "SDRAM window writes while closed",
    )?;
    ensure(mm.sdram_fill_disables >= 3, "sdram_fill_disables < 3")?;
    ensure(
        mm.osd_max_ea0 <= 512,
        format!("OSD main-loop max_EA0={} > 512 insns!", mm.osd_max_ea0),
    )?;
    ensure(
        mm.osd_bank_mismatches == 0,
        format!("OSD bank shadow mismatches: {}", mm.osd_bank_mismatches),
    )?;
    ensure(
        mm.osd_isr_banked_hits == 0,
        format!("OSD ISR executed banked PC: {}", mm.osd_isr_banked_hits),
    )?;
    ensure(
        mm.osd_bad_p2_writes.is_empty(),
        "non-CS P2 writes during OSD",
    )?;

    let script_nosig = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        step_uvc_set("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::ep7_in(350_000),
        HostStep::hdmi_wait_cond("wait_osd", osd_done.clone(), 4_500_000),
        step_hid_set(
            "set_hold",
            0x0301,
            hid_if,
            &[1, 0xA0, 0x03, 0x00, 0x01, 0, 0, 0, 0],
        ),
        HostStep::control_in("get_hold", hid_get(0x0301, hid_if, 9)),
        HostStep::wait(200_000),
        HostStep::snapshot("after_hold"),
    ];
    let mut opts_ns = ProfileOptions::v3(4);
    opts_ns.max_insns = Some(12_000_000);
    let res_ns = run_profile(code, &v3_bytes, script_nosig, opts_ns)?;
    let xns = &res_ns.snapshot("after_hold")?.x[..];
    ensure(
        xns[nosig_addr] == 1 && xns[osd_act_addr] == 0,
        "4A nosig_mode/osd_act",
    )?;
    ensure(
        (xns[0xF582] & 0x08) == 0x00 && (xns[0xFE82] & 0x08) == 0x00,
        "4A unfreeze",
    )?;
    ensure(
        (xns[0xF510] & 0x08) == 0x08 && (xns[0xFCB9] & 0x01) == 0x01,
        "4A F510/FCB9",
    )?;

    let script_hold_boot = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::poke_xram(nosig_addr as u16, 1),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(250_000),
        HostStep::snapshot("hold_boot"),
    ];
    let mut opts_hb = ProfileOptions::v3(4);
    opts_hb.max_insns = Some(6_000_000);
    let res_hb = run_profile(code, &v3_bytes, script_hold_boot, opts_hb)?;
    ensure(
        res_hb.snapshot("hold_boot")?.x[osd_act_addr] == 0,
        "4B osd_act != 0",
    )?;
    ensure(
        res_hb.model.sdram_fills.is_empty() && res_hb.model.sdram_words.is_empty(),
        "4B touched SDRAM",
    )?;

    let mut blank_osd_flash = v3_bytes.clone();
    blank_osd_flash[0x1A000..0x1C800].fill(0xFF);
    let script_blank = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        step_uvc_set("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::ep7_in(500_000),
        HostStep::wait(400_000),
        HostStep::snapshot("blank_cb"),
    ];
    let mut opts_bl = ProfileOptions::v3(4);
    opts_bl.max_insns = Some(8_000_000);
    let res_bl = run_profile(code, &blank_osd_flash, script_blank, opts_bl)?;
    let xbl = &res_bl.snapshot("blank_cb")?.x[..];
    ensure(xbl[osd_act_addr] == 0, "4C blank OSD activated")?;
    ensure(
        res_bl.model.sdram_fills.is_empty() && res_bl.model.sdram_words.is_empty(),
        "4C touched SDRAM",
    )?;
    ensure(
        (xbl[0xF582] & 0x08) == 0x00 && (xbl[0xFE82] & 0x08) == 0x00,
        "4C freeze",
    )?;
    ensure(
        (xbl[0xFCB9] & 0x01) == 0x01 && (xbl[0xFCBA] & 0x1F) == 0x00,
        "4C colorbar",
    )?;

    let script_rgb_wait = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        step_uvc_set("c_rgb24_1080p", 2, 0, 1, &make_vs_probe_q(4, 1, 166666, 0)),
        HostStep::ep7_in(350_000),
        HostStep::hdmi_wait_cond("rgb24_done", osd_done, 4_500_000),
        HostStep::snapshot("rgb24_done"),
    ];
    let mut opts_rw = ProfileOptions::v3(4);
    opts_rw.max_insns = Some(14_000_000);
    let res_rw = run_profile_with_hook(code, &v3_bytes, script_rgb_wait, opts_rw, |_c, m| {
        m.sdram_fill_busy_reads = 3;
    })?;
    let m_rw = &res_rw.model;
    let srw = res_rw.snapshot("rgb24_done")?;
    let xrw = &srw.x[..];
    ensure(
        !m_rw.sdram_fills.is_empty() && !m_rw.sdram_fill_disable_ics.is_empty(),
        "4D missing SDRAM fill",
    )?;
    let fill_span = m_rw.sdram_fill_disable_ics[0] - m_rw.sdram_fills[0].ic;
    ensure(
        fill_span >= 30_000,
        format!(
            "osd_sdram_fill() wait too short ({fill_span} insns for 3 busy polls; expected spin2(1U)!)"
        ),
    )?;
    ensure(
        m_rw.sdram_fills[0].base == 0x000000
            && m_rw.sdram_fills[0].cnt == 0x100000
            && m_rw.sdram_fills[0].word == 0x8000_8000,
        "4D fill params",
    )?;
    ensure(
        r16(xrw, osd_w_addr) == 1920 && r16(xrw, osd_h_addr) == 1080,
        "4D geom",
    )?;
    ensure(
        xrw[0xF618] == 0x01 && xrw[0xF636] == 0x12 && xrw[0xF637] == 0x01,
        "4D F618/36/37",
    )?;
    ensure(
        (xrw[0xF06E] & 0x07) == 0x02 && xrw[0xF136] == 0x08 && (xrw[0xFCB9] & 0x01) == 0x00,
        "4D F06E/F136/FCB9",
    )?;
    ensure(
        srw.sdram_words == exp_yuy2,
        "RGB24 OSD must render YUY2 in SDRAM",
    )?;

    let osd_ready_addr = sym_addr(syms, "_osd_nosig_ready")?;
    let osd_decim_addr = sym_addr(syms, "_osd_decim_x2")?;
    let vrun_addr = sym_addr(syms, "_video_running")?;
    let pll3_cur_addr = syms.get("_pll3_cur_10k").map(|&v| (v & 0xFFFF) as u16);
    let ep83_clr_halt: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];

    let osd_ready_idle =
        WaitCond::new(move |c, _m| c.x[osd_ready_addr] == 1 && c.x[osd_act_addr] == 0);
    let osd_done_unparked = WaitCond::new(move |c, _m| {
        c.x[osd_act_addr] == 1
            && r16(&c.x[..], osd_row_addr) == 0xFFFF
            && (c.x[0xF04C] & 0x01) != 0
            && c.x[vrun_addr] == 1
    });

    let script_4k60 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_wait_cond("idle_ready", osd_ready_idle.clone(), 2_500_000),
        HostStep::snapshot("idle_ready"),
        step_uvc_set("c_mjpg_4k60", 2, 0, 1, &make_vs_probe_q(2, 8, 166666, 0)),
        HostStep::ep7_in(100_000),
        HostStep::hdmi_wait_cond("mjpg_4k60_up", osd_done_unparked.clone(), 5_000_000),
        HostStep::wait(600_000),
        HostStep::snapshot("mjpg_4k60_steady"),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("live_4k60_lock", is_locked.clone(), 3_500_000),
        HostStep::wait(100_000),
        HostStep::snapshot("live_4k60_after_osd"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("re_osd_after_4k", osd_done_unparked.clone(), 5_000_000),
        HostStep::control_in("halt_s1", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("after_halt_s1"),
        step_uvc_set("c_yuy2_s2", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::ep7_in(100_000),
        HostStep::hdmi_wait_cond("yuy2_s2_up", osd_done_unparked.clone(), 5_000_000),
        HostStep::wait(600_000),
        HostStep::snapshot("yuy2_s2_steady"),
    ];
    let mut opts_4k = ProfileOptions::v3(4);
    opts_4k.max_insns = Some(24_000_000);
    let res_4k = run_profile_with_hook(code, &v3_bytes, script_4k60, opts_4k, |_c, m| {
        m.pll3_cur_addr = pll3_cur_addr;
    })?;
    let m4k = &res_4k.model;

    let s_idle = res_4k.snapshot("idle_ready")?;
    ensure(
        s_idle.sdram_fills.is_empty() && s_idle.sdram_words.is_empty(),
        "idle_ready touched SDRAM",
    )?;
    let s_s1 = res_4k.snapshot("mjpg_4k60_steady")?;
    let s1_edges: Vec<_> = m4k
        .f04c_edges
        .iter()
        .filter(|&&(ic, _, _, _, _)| s_idle.ic < ic && ic <= s_s1.ic)
        .collect();
    let s1_up: Vec<_> = s1_edges
        .iter()
        .filter(|&&(_, o, n, _, _)| (o & 1) == 0 && (n & 1) == 1)
        .collect();
    let s1_dn: Vec<_> = s1_edges
        .iter()
        .filter(|&&(_, o, n, _, _)| (o & 1) == 1 && (n & 1) == 0)
        .collect();
    ensure(
        s1_up.len() == 1 && s1_dn.is_empty(),
        format!("OSD-1 MJPG 4K60 mid-stream glitch: edges={s1_edges:?}"),
    )?;
    ensure(
        (s1_up[0].3 & 1) == 0 && s1_up[0].4 == exp_yuy2.len(),
        format!(
            "OSD-1 Frame 0 not pre-drawn before F04C[0] rise: mute={} words={}/{}",
            s1_up[0].3,
            s1_up[0].4,
            exp_yuy2.len()
        ),
    )?;
    ensure(
        m4k.sdram_win_f008_violations.is_empty(),
        "OSD-2 writes with F008[2]=1",
    )?;
    ensure(
        m4k.sdram_win_cap_violations.is_empty(),
        "OSD-2 writes with active cap/MJPEG",
    )?;
    ensure(
        m4k.sdram_win_high_pll3_violations.is_empty(),
        "OSD-2 writes with PLL3>=300M",
    )?;
    let x4k = &s_s1.x[..];
    ensure(
        x4k[0x1F00] == 0x01 && r16(x4k, osd_w_addr) == 1920 && r16(x4k, osd_h_addr) == 1080,
        "OSD-2 MJPG 4K60 geom",
    )?;
    ensure(
        r16(x4k, 0xF597) == 960 && (x4k[0xF008] & 0x04) == 0x00,
        format!(
            "OSD-2 MJPG 4K60 must keep F008[2]=0 (got 0x{:02X})",
            x4k[0xF008]
        ),
    )?;
    ensure(
        (x4k[0xF04C] & 0x03) == 0x03 && x4k[0xFE20] == 0x01 && x4k[0xFE03] == 0x01,
        "OSD-2 MJPG 4K60 active",
    )?;
    ensure(
        r16(x4k, 0xFE21) == 3840 && r16(x4k, 0xFE23) == 2160 && (x4k[0xFCB9] & 0x01) == 0x00,
        "OSD-2 MJPG 4K60 enc",
    )?;
    if let Some(pa) = pll3_cur_addr {
        ensure(
            r16(x4k, usize::from(pa)) == 20000,
            format!(
                "OSD-2 MJPG 4K60 final PLL3={} want 20000",
                r16(x4k, usize::from(pa))
            ),
        )?;
    }
    ensure(
        s_s1.sdram_words == exp_yuy2,
        "MJPG 4K60 OSD SDRAM logo mismatch!",
    )?;
    ensure(m4k.fc01_bit4_writes.is_empty(), "S-series set 0xFC01[4]")?;

    let x4k_live = &res_4k.snapshot("live_4k60_after_osd")?.x[..];
    ensure(
        x4k_live[osd_act_addr] == 0 && x4k_live[0x1F00] == 0x28,
        "live_4k60_after_osd path",
    )?;
    ensure(
        (x4k_live[0xF008] & 0x04) == 0x04 && (x4k_live[0xF04C] & 0x07) == 0x07,
        "live_4k60_after_osd F008/F04C",
    )?;
    ensure(
        (x4k_live[0xFC01] & 0x10) == 0x00 && x4k_live[0xFC01] == 0x06,
        "live_4k60_after_osd FC01",
    )?;
    if let Some(pa) = pll3_cur_addr {
        ensure(
            r16(x4k_live, usize::from(pa)) == 58860,
            format!(
                "Live 4K60 post-OSD PLL3={} want 58860",
                r16(x4k_live, usize::from(pa))
            ),
        )?;
    }
    let s_hs1 = res_4k.snapshot("after_halt_s1")?;
    ensure(
        s_hs1.x[osd_act_addr] == 0 && s_hs1.x[osd_ready_addr] == 1,
        "after_halt_s1 flags",
    )?;
    let s_s2 = res_4k.snapshot("yuy2_s2_steady")?;
    let s2_edges: Vec<_> = m4k
        .f04c_edges
        .iter()
        .filter(|&&(ic, _, _, _, _)| s_hs1.ic < ic && ic <= s_s2.ic)
        .collect();
    let s2_up: Vec<_> = s2_edges
        .iter()
        .filter(|&&(_, o, n, _, _)| (o & 1) == 0 && (n & 1) == 1)
        .collect();
    let s2_dn: Vec<_> = s2_edges
        .iter()
        .filter(|&&(_, o, n, _, _)| (o & 1) == 1 && (n & 1) == 0)
        .collect();
    ensure(
        s2_up.len() == 1 && s2_dn.is_empty(),
        format!("OSD-1 Stream 2 mid-stream glitch: edges={s2_edges:?}"),
    )?;
    ensure(
        (s2_up[0].3 & 1) == 0 && s2_up[0].4 == exp_yuy2.len(),
        "OSD-1 Stream 2 Frame 0",
    )?;
    ensure(
        s_s2.sdram_words == exp_yuy2,
        "Stream 2 YUY2 OSD SDRAM mismatch",
    )?;

    let script_nv12_hi = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_wait_cond("nv_ready", osd_ready_idle, 2_500_000),
        step_uvc_set("c_nv12_1440p60", 2, 0, 1, &make_vs_probe_q(3, 7, 166666, 0)),
        HostStep::ep7_in(100_000),
        HostStep::hdmi_wait_cond("nv12_1440_done", osd_done_unparked.clone(), 5_000_000),
        HostStep::snapshot("nv12_1440p60"),
        step_uvc_set("c_nv12_4k30", 2, 0, 1, &make_vs_probe_q(3, 8, 333333, 0)),
        HostStep::hdmi_wait_cond("nv12_4k_done", osd_done_unparked.clone(), 5_000_000),
        HostStep::snapshot("nv12_4k30"),
        step_uvc_set("c_nv12_1080p120", 2, 0, 1, &make_vs_probe_q(3, 1, 83333, 0)),
        HostStep::hdmi_wait_cond("nv12_1080_120_done", osd_done_unparked.clone(), 5_000_000),
        HostStep::snapshot("nv12_1080p120"),
    ];
    let mut opts_nvh = ProfileOptions::v3(4);
    opts_nvh.max_insns = Some(24_000_000);
    let res_nvh = run_profile_with_hook(code, &v3_bytes, script_nv12_hi, opts_nvh, |_c, m| {
        m.pll3_cur_addr = pll3_cur_addr;
    })?;
    let mnvh = &res_nvh.model;
    ensure(
        mnvh.sdram_win_cap_violations.is_empty() && mnvh.sdram_win_high_pll3_violations.is_empty(),
        "4F NV12 SDRAM violations",
    )?;
    for (tag, exp_w, exp_stride, exp_decim) in [
        ("nv12_1440p60", 1280u16, 320u16, 1u8),
        ("nv12_4k30", 1920, 480, 0),
        ("nv12_1080p120", 960, 240, 1),
    ] {
        let sn = res_nvh.snapshot(tag)?;
        let xn = &sn.x[..];
        ensure(
            xn[0x1F00] == 0x10 && (xn[0xF007] & 0x40) == 0x40 && xn[0xF06C] == 0x02,
            tag,
        )?;
        ensure(
            r16(xn, osd_w_addr) == exp_w && r16(xn, osd_h_addr) == 1080,
            tag,
        )?;
        ensure(
            xn[osd_decim_addr] == exp_decim,
            format!("{tag}: decim_x2={} want {exp_decim}", xn[osd_decim_addr]),
        )?;
        ensure(
            r16(xn, 0xF597) == exp_stride && r16(xn, 0xFE97) == exp_stride,
            format!(
                "{tag}: stride Y={} UV={} want {exp_stride}",
                r16(xn, 0xF597),
                r16(xn, 0xFE97)
            ),
        )?;
        let exp_nv = expected_osd_nv12_words(logo_bytes, u32::from(exp_w), 1080, exp_decim != 0);
        ensure(
            sn.sdram_words == exp_nv,
            format!(
                "{tag}: NV12 OSD SDRAM mismatch ({} vs {})",
                sn.sdram_words.len(),
                exp_nv.len()
            ),
        )?;
        let y_words: Vec<u32> = sn
            .sdram_words
            .keys()
            .copied()
            .filter(|&w| w < 0x0A0000)
            .collect();
        ensure(!y_words.is_empty(), format!("{tag}: no Y words written"))?;
        let stride_u = u32::from(exp_stride);
        let min_r = y_words.iter().map(|&w| w / stride_u).min().unwrap();
        let max_r = y_words.iter().map(|&w| w / stride_u).max().unwrap();
        let min_c = y_words.iter().map(|&w| (w % stride_u) * 4).min().unwrap();
        let max_c = y_words.iter().map(|&w| (w % stride_u) * 4).max().unwrap();
        ensure(
            min_r >= 501 && max_r <= 577,
            format!("{tag}: Y rows {min_r}..{max_r} out of center!"),
        )?;
        ensure(
            min_c >= (u32::from(exp_w) / 2 - 140) && max_c <= (u32::from(exp_w) / 2 + 140),
            format!("{tag}: Y cols {min_c}..{max_c} wrapped/off-center for width {exp_w}!"),
        )?;
    }

    // 0xFC writes 0xA5 to X:0x3F02, so disable x3f02_canary.
    let is_unplugged = is_unplugged_cond(sig_addr, rx_st_addr);
    let in_rec_wait = WaitCond::new(move |c, _m| c.x[osd_act_addr] == 0 && c.x[vrun_addr] == 0);
    let script_hp_rec = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("hp_lock", is_locked, 3_000_000),
        step_uvc_set("c_yuy2_hp", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::ep7_in(500_000),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("hp_unplug", is_unplugged, 1_500_000),
        HostStep::snapshot("hp_just_unplugged"),
        HostStep::hdmi_wait_cond("hp_osd_done", osd_done_unparked, 5_000_000),
        HostStep::snapshot("hp_osd_done"),
        step_hid_set(
            "enter_rec",
            0x0301,
            hid_if,
            &[1, 0xFC, 0x01, 0, 0, 0, 0, 0, 0],
        ),
        HostStep::hdmi_wait_cond("in_rec_wait", in_rec_wait, 3_000_000),
        HostStep::wait(300_000),
        HostStep::snapshot("in_recovery"),
    ];
    let mut opts_hr = ProfileOptions::v3(4);
    opts_hr.x3f02_canary = false;
    opts_hr.max_ea0_limit = None;
    opts_hr.max_insns = Some(24_000_000);
    let res_hr = run_profile(code, &v3_bytes, script_hp_rec, opts_hr)?;
    let s_unpl = res_hr.snapshot("hp_just_unplugged")?;
    ensure(
        s_unpl.x[osd_act_addr] == 0,
        "1->0 hotplug must debounce before OSD!",
    )?;
    ensure(
        s_unpl.x[osd_ready_addr] == 0,
        "hp_just_unplugged osd_ready != 0",
    )?;
    let s_hpdone = res_hr.snapshot("hp_osd_done")?;
    ensure(
        s_hpdone.x[osd_act_addr] == 1 && s_hpdone.sdram_words == exp_yuy2,
        "hp_osd_done mismatch",
    )?;
    let x_rec = &res_hr.snapshot("in_recovery")?.x[..];
    ensure(
        x_rec[osd_act_addr] == 0 && x_rec[vrun_addr] == 0,
        "in_recovery osd/vrun not 0",
    )?;
    ensure(
        (x_rec[0xF582] & 0x08) == 0 && (x_rec[0xFE82] & 0x08) == 0,
        "in_recovery freeze not cleared",
    )?;

    println!(
        "PASS M5 Check 11 ({target} V3b OSD splash): 116736B+patch_fw_tail=OK, \
YUY2({}w)+NV12({}w)+RGB24+MJPG4K60(preUnpark/0glitch/200M/F008=0->live588M)+NV12_halfOut(1440p/4K/1080p120)=EXACT, \
fillWait={fill_span}insns(3x_spin2), mid_HID_0xF5/F7=OK, UAC_mute_shadow=PRESERVED, \
1->0_debounce+0xFC_halt=OK, HOLD_STREAM+blank_0xFF=SKIPPED, max_EA0={}<=512, bankErr=0, badP2=0",
        exp_yuy2.len(),
        exp_nv12.len(),
        mm.osd_max_ea0
    );
    Ok(())
}

fn check12_s_bringup_regressions(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let ep83_clr_halt: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];
    let set_if1_alt0: [u8; 8] = [0x01, 0x0B, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00];
    let vrun_addr = sym_addr(syms, "_video_running")?;
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let osd_act_addr = syms.get("_osd_logo_active").map(|&v| v as usize);
    let osd_row_addr = syms.get("_osd_row_idx").map(|&v| v as usize);

    let is_locked = is_locked_cond(sig_addr, rx_st_addr);
    let is_unplugged = is_unplugged_cond(sig_addr, rx_st_addr);
    let stream_ready = WaitCond::new(move |c, _m| {
        if c.x[vrun_addr] != 1 || (c.x[0xF04C] & 0x01) == 0 {
            return false;
        }
        if let (Some(oa), Some(or)) = (osd_act_addr, osd_row_addr) {
            if c.x[oa] == 1 {
                return r16(&c.x[..], or) == 0xFFFF;
            }
        }
        true
    });

    let script_ss = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("vs_commit_min", uvc_get(0x82, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_commit_max", uvc_get(0x83, 2, 0, 1, 26, 0)),
        HostStep::control_in("vs_commit_def", uvc_get(0x87, 2, 0, 1, 26, 0)),
        HostStep::snapshot("s_idle"),
        HostStep::control_in("clr_halt_pre", ep83_clr_halt),
        HostStep::snapshot("s_post_pre_halt"),
        step_uvc_set("c_mjpg_nosig", 2, 0, 1, &make_vs_probe_q(2, 1, 166666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_wait_cond("mjpg_nosig_ready", stream_ready.clone(), 5_000_000),
        HostStep::snapshot("s_mjpg_nosig"),
        HostStep::control_in("clr_halt_live", ep83_clr_halt),
        HostStep::snapshot("s_post_live_halt"),
        step_uvc_set(
            "c_nv12_nosig_1080p",
            2,
            0,
            1,
            &make_vs_probe_q(3, 1, 166666, 0),
        ),
        HostStep::snapshot("s_after_commit_nv12"),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_wait_cond("nv12_1080_ready", stream_ready.clone(), 5_000_000),
        HostStep::snapshot("s_nv12_nosig_1080p"),
        step_uvc_set(
            "c_nv12_nosig_1440p",
            2,
            0,
            1,
            &make_vs_probe_q(3, 7, 166666, 0),
        ),
        HostStep::wait(150_000),
        HostStep::hdmi_wait_cond("nv12_1440_ready", stream_ready.clone(), 5_000_000),
        HostStep::snapshot("s_nv12_nosig_1440p"),
        step_uvc_set(
            "c_nv12_back_1080p",
            2,
            0,
            1,
            &make_vs_probe_q(3, 1, 166666, 0),
        ),
        HostStep::wait(120_000),
        HostStep::hdmi_wait_cond("nv12_back_ready", stream_ready, 5_000_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("nv12_lock", is_locked.clone(), 3_000_000),
        HostStep::snapshot("s_nv12_live_1080p"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("nv12_unplug", is_unplugged, 1_500_000),
        HostStep::snapshot("s_nv12_unplug_1080p"),
        HostStep::control_in("noop_if1", set_if1_alt0),
        HostStep::snapshot("s_post_noop_if1"),
        HostStep::control_in("stop_halt", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("s_stopped"),
    ];
    let mut opts = ProfileOptions::v3(4);
    opts.max_insns = Some(36_000_000);
    let res = run_profile(code, flash_bytes, script_ss, opts)?;
    let m = &res.model;

    ensure(
        m.unarmed > 0,
        format!("M4: expected unarmed > 0 on S-series, got {}", m.unarmed),
    )?;
    for k in ["vs_commit_min", "vs_commit_max", "vs_commit_def"] {
        ensure(res.first_bytes(k)?.len() == 26, format!("M3 {k} len != 26"))?;
    }

    let xi = &res.snapshot("s_idle")?.x[..];
    ensure(
        (xi[0xF005] & 0x60) == 0x20,
        format!("C6: 0xF005=0x{:02X}", xi[0xF005]),
    )?;
    ensure(
        (xi[0xF016] & 0x40) == 0x40,
        format!("C6: 0xF016=0x{:02X}", xi[0xF016]),
    )?;
    ensure(
        (xi[0xF050] & 0x01) == 0x00,
        format!("H4: 0xF050=0x{:02X} held at idle", xi[0xF050]),
    )?;
    ensure(
        xi[0xF007] == 0x08,
        format!("C5: idle 0xF007=0x{:02X} want 0x08", xi[0xF007]),
    )?;
    ensure(
        xi[0xFC8E] == 0x11 && xi[0xFC8F] == 0x11,
        "M1: no-signal VEHC must be 0x11",
    )?;

    let n_idle = res.snapshot("s_idle")?.ep7_cmd_count;
    let n_post_pre = res.snapshot("s_post_pre_halt")?.ep7_cmd_count;
    let n_mjpg = res.snapshot("s_mjpg_nosig")?.ep7_cmd_count;
    let n_post_live = res.snapshot("s_post_live_halt")?.ep7_cmd_count;
    let n_after_cm = res.snapshot("s_after_commit_nv12")?.ep7_cmd_count;

    let pre_starts: Vec<_> = m.ep7_cmds[..n_idle].iter().filter(|c| c.op == 6).collect();
    ensure(
        pre_starts.len() == 1 && pre_starts[0].trb0 == [0u8; 16],
        "H1: missing S zero-TRB0 STARTTRANSFER",
    )?;
    let halt_ops: Vec<u8> = m.ep7_cmds[n_idle..n_post_pre]
        .iter()
        .map(|c| c.op)
        .collect();
    ensure(
        halt_ops == [8, 5, 6],
        format!(
            "Wave 4B: S pre-live CLEAR_HALT while active must ENDTRANSFER -> CLEARSTALL -> STARTTRANSFER, got ops={halt_ops:?}"
        ),
    )?;
    let live_halt_cmds = &m.ep7_cmds[n_mjpg..n_post_live];
    let live_halt_ops: Vec<u8> = live_halt_cmds.iter().map(|c| c.op).collect();
    ensure(
        live_halt_ops.contains(&8) && live_halt_ops.contains(&5) && live_halt_ops.contains(&6),
        format!("Fix (a): S live CLEAR_HALT ops={live_halt_ops:?}"),
    )?;
    let s_end_cmd = live_halt_cmds.iter().find(|c| c.op == 8).unwrap();
    let s_start_cmd = live_halt_cmds.iter().find(|c| c.op == 6).unwrap();
    ensure(
        s_end_cmd.iso_ctl_s == 0x89 && s_end_cmd.iso_pkt_s == 0x00,
        format!(
            "Fix (a): S ENDTRANSFER must precede streamer flush: 0x{:02X}/0x{:02X}",
            s_end_cmd.iso_ctl_s, s_end_cmd.iso_pkt_s
        ),
    )?;
    let s_pkt80: Vec<u64> = m
        .s_iso_pkt_writes
        .iter()
        .filter(|&&(ic, v)| s_end_cmd.ic < ic && ic < s_start_cmd.ic && v == 0x80)
        .map(|&(ic, _)| ic)
        .collect();
    let s_ctl80: Vec<u64> = m
        .s_iso_ctl_writes
        .iter()
        .filter(|&&(ic, v)| s_end_cmd.ic < ic && ic < s_start_cmd.ic && v == 0x80)
        .map(|&(ic, _)| ic)
        .collect();
    ensure(
        !s_pkt80.is_empty() && !s_ctl80.is_empty() && s_pkt80[0] < s_ctl80[0],
        "Fix (a): S missing ENDTRANSFER -> ISO_PKT_SIZE16=0x80 -> ISO_CTL=0x80 order",
    )?;
    let mut exp_link = [0u8; 16];
    exp_link[0..4].copy_from_slice(&0xF920u32.to_le_bytes());
    exp_link[12..16].copy_from_slice(&0x0000_0081u32.to_le_bytes());
    ensure(
        s_start_cmd.link == exp_link,
        format!(
            "Fix (a): S STARTTRANSFER missing LINK_TRB: {:02x?}",
            s_start_cmd.link
        ),
    )?;
    ensure(
        m.ep7_cmds[n_post_live..n_after_cm]
            .iter()
            .all(|c| c.op != 5),
        "Fix (a): S VS_COMMIT issued extra CLEARSTALL while started",
    )?;
    ensure(
        res.first("noop_if1")?.outcome.is_ok()
            && res.snapshot("s_post_noop_if1")?.ep7_cmd_count
                == res.snapshot("s_nv12_unplug_1080p")?.ep7_cmd_count,
        "noop_if1 changed EP7 state",
    )?;
    ensure(
        res.snapshot("s_post_noop_if1")?.x[0xF720] == 0x89,
        "noop_if1 stopped streamer",
    )?;

    let xm = &res.snapshot("s_mjpg_nosig")?.x[..];
    ensure(
        xm[0x1F00] == 0x01 && (xm[0xF04C] & 0x07) == 0x03 && xm[0xF007] == 0x0B,
        format!(
            "C8: nosig MJPEG 1F00=0x{:02X} F04C=0x{:02X} F007=0x{:02X}",
            xm[0x1F00], xm[0xF04C], xm[0xF007]
        ),
    )?;
    if osd_act_addr.is_some_and(|oa| xm[oa] == 1) {
        ensure(
            (xm[0xF581] & 0x2B) == 0x23 && (xm[0xF58B] & 0xA0) == 0x80,
            "C8 OSD F581/8B",
        )?;
        ensure(
            (xm[0xF510] & 0x08) == 0x00
                && (xm[0xF582] & 0x08) == 0x08
                && (xm[0xFCB9] & 0x01) == 0x00,
            "C8 OSD freeze/unmute",
        )?;
    } else {
        ensure(
            (xm[0xF581] & 0x2B) == 0x2B
                && (xm[0xF58B] & 0xA0) == 0xA0
                && (xm[0xF510] & 0x08) == 0x08,
            "C8 non-OSD F581/8B/F510",
        )?;
    }
    ensure(
        xm[0xF5A4] == 0x00 && xm[0xF5BF] == 0x00 && xm[0xF004] == 0x6F && xm[0xF00C] == 0x7B,
        "C8 F5A4/BF/F004/0C",
    )?;
    ensure(
        xm[0xF513] == 0x30 && (xm[0xF514] & 0x02) == 0x00 && xm[0xF5E5] == 0x51,
        "C8 DDR PHY",
    )?;
    ensure(
        m.s_mjpeg_qtab_ics.len() >= 3,
        format!(
            "C8: expected >= 3 Q-table loads, got {}",
            m.s_mjpeg_qtab_ics.len()
        ),
    )?;

    let xh = &res.snapshot("s_post_live_halt")?.x[..];
    ensure(
        xh[vrun_addr] == 0
            && xh[0xF007] == 0x08
            && (xh[0xF04C] & 0x07) == 0x00
            && (xh[0xF050] & 0x01) == 0x01,
        "H1 s_post_live_halt park",
    )?;
    ensure(
        (xh[0xF008] & 0x04) == 0x00 && xh[0xFE20] == 0x00 && xh[0xFE03] == 0x00,
        "H1 MJPEG off",
    )?;
    ensure(
        (xh[0xF861] & 0x2B) == 0x00 && (xh[0xF86B] & 0xA0) == 0x00,
        "H1 F860 off",
    )?;

    for (tag, exp_f007, exp_f06c) in [
        ("s_nv12_nosig_1080p", 0x0Bu8, 0x06u8),
        ("s_nv12_nosig_1440p", 0x4B, 0x02),
        ("s_nv12_unplug_1080p", 0x0B, 0x06),
    ] {
        let xn = &res.snapshot(tag)?.x[..];
        ensure(
            xn[vrun_addr] == 1 && xn[sig_addr] == 0 && xn[0x1F00] == 0x10,
            tag,
        )?;
        ensure(
            xn[0xF5BF] == 0x00,
            format!("{tag}: nosig NV12 0xF5BF=0x{:02X}", xn[0xF5BF]),
        )?;
        ensure(
            (xn[0xF581] & 0x2B) == 0x23 && (xn[0xF58B] & 0xA0) == 0x80,
            tag,
        )?;
        ensure(
            (xn[0xFE81] & 0x2B) == 0x23 && (xn[0xFE8B] & 0xA0) == 0x80,
            tag,
        )?;
        ensure(
            xn[0xF007] == exp_f007 && xn[0xF06C] == exp_f06c && xn[0xF06F] == 0x01,
            tag,
        )?;
        ensure(
            xn[0xF618] == 0x03 && xn[0xF636] == 0x42 && xn[0xF637] == 0x00,
            tag,
        )?;
        if osd_act_addr.is_none_or(|oa| xn[oa] == 0) {
            ensure(
                (xn[0xFCB9] & 0x01) == 0x01,
                format!("{tag}: nosig NV12 must stay muted"),
            )?;
        }
    }

    let xnl = &res.snapshot("s_nv12_live_1080p")?.x[..];
    ensure(
        xnl[vrun_addr] == 1 && xnl[sig_addr] == 1 && xnl[0x1F00] == 0x10,
        "s_nv12_live_1080p path",
    )?;
    ensure(
        xnl[0xF5BF] == 0x07,
        format!("s_nv12_live_1080p: 0xF5BF=0x{:02X} want 0x07", xnl[0xF5BF]),
    )?;
    ensure(
        (xnl[0xF581] & 0x2B) == 0x2B && (xnl[0xF58B] & 0xA0) == 0xA0,
        "s_nv12_live_1080p Y win",
    )?;
    ensure(
        (xnl[0xFE81] & 0x2B) == 0x2B && (xnl[0xFE8B] & 0xA0) == 0xA0,
        "s_nv12_live_1080p UV win",
    )?;
    ensure(
        xnl[0xF007] == 0x0B
            && xnl[0xF06C] == 0x06
            && xnl[0xF06F] == 0x01
            && (xnl[0xFCB9] & 0x01) == 0x00,
        "s_nv12_live_1080p regs",
    )?;

    let xst = &res.snapshot("s_stopped")?.x[..];
    ensure(
        xst[0xF007] == 0x08,
        format!("C5: stop 0xF007=0x{:02X}", xst[0xF007]),
    )?;
    ensure(
        (xst[0xD180] & 0x07) == 0x07
            && (xst[0xD1C0] & 0x07) == 0x07
            && (xst[0xF00E] & 0x0C) == 0x00
            && xst[0xF00D] == xnl[0xF00D],
        format!(
            "C6: stop PLL2/3 power-down mismatch D180=0x{:02X} D1C0=0x{:02X} F00E=0x{:02X} F00D=0x{:02X} (want 0x{:02X})",
            xst[0xD180], xst[0xD1C0], xst[0xF00E], xst[0xF00D], xnl[0xF00D]
        ),
    )?;
    ensure(m.f007_bit3_cleared.is_empty(), "C5: 0xF007 bit 3 cleared")?;

    let script_mj = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("mj_lock_4k", is_locked, 3_000_000),
        step_uvc_set("c_mj_4k60", 2, 0, 1, &make_vs_probe_q(2, 8, 166666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("mj_4k60_on"),
        HostStep::control_in("h_mj_4k60", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("mj_4k60_off"),
        step_uvc_set("c_mj_1440p", 2, 0, 1, &make_vs_probe_q(2, 7, 166666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("mj_1440p_on"),
        HostStep::control_in("h_mj_1440p", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("mj_1440p_off"),
        step_uvc_set("c_yuy2_1080p", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::snapshot("yuy2_post_mj_on"),
    ];
    let mut opts_mj = ProfileOptions::v3(4);
    opts_mj.max_insns = Some(24_000_000);
    let res_mj = run_profile(code, flash_bytes, script_mj, opts_mj)?;
    let x4k_on = &res_mj.snapshot("mj_4k60_on")?.x[..];
    ensure(
        x4k_on[0x1F00] == 0x28
            && (x4k_on[0xF861] & 0x2B) == 0x23
            && (x4k_on[0xF86B] & 0xA0) == 0x80
            && (x4k_on[0xF008] & 0x04) == 0x04
            && x4k_on[0xFE20] == 0x01
            && x4k_on[0xFE03] == 0x01,
        "mj_4k60_on mismatch",
    )?;
    ensure(
        (x4k_on[0xF5C0] & 0x01) == 0x01 && x4k_on[0xF5C2] == 0x20 && (x4k_on[0xF5C1] & 0x1F) != 0,
        format!(
            "mj_4k60_on SDRAM PHY state: F5C0=0x{:02X} F5C1=0x{:02X} F5C2=0x{:02X}",
            x4k_on[0xF5C0], x4k_on[0xF5C1], x4k_on[0xF5C2]
        ),
    )?;
    for off_tag in ["mj_4k60_off", "mj_1440p_off"] {
        let xoff = &res_mj.snapshot(off_tag)?.x[..];
        ensure(
            xoff[vrun_addr] == 0 && xoff[0xF720] == 0x80 && (xoff[0xF04C] & 0x07) == 0x00,
            off_tag,
        )?;
        ensure(
            (xoff[0xF861] & 0x2B) == 0x00 && (xoff[0xF86B] & 0xA0) == 0x00,
            format!("{off_tag}: 0xF860 ring leaked armed while idle"),
        )?;
        ensure(
            xoff[0xFE20] == 0x00 && xoff[0xFE03] == 0x00 && (xoff[0xF008] & 0x04) == 0x00,
            off_tag,
        )?;
        ensure(
            xoff[0xF014] == 0x32 && (xoff[0xF015] & 0x01) == 0x01,
            format!("{off_tag}: main-loop video_path_stop() skipped after ISR park"),
        )?;
        ensure(
            (xoff[0xD180] & 0x07) == 0x07
                && (xoff[0xD1C0] & 0x07) == 0x07
                && (xoff[0xF00E] & 0x0C) == 0x00
                && xoff[0xF00D] == x4k_on[0xF00D],
            format!(
                "{off_tag}: PLL2/3 not gated off or 0xF00D changed D180=0x{:02X} D1C0=0x{:02X} F00E=0x{:02X} F00D=0x{:02X}",
                xoff[0xD180], xoff[0xD1C0], xoff[0xF00E], xoff[0xF00D]
            ),
        )?;
    }
    let x14_on = &res_mj.snapshot("mj_1440p_on")?.x[..];
    ensure(
        x14_on[0x1F00] == 0x48
            && (x14_on[0xF861] & 0x2B) == 0x23
            && (x14_on[0xF86B] & 0xA0) == 0x80
            && (x14_on[0xD180] & 0x07) == 0x00
            && (x14_on[0xD1C0] & 0x07) == 0x00
            && (x14_on[0xF00E] & 0x0C) == 0x0C,
        "mj_1440p_on mismatch",
    )?;
    ensure(
        (x14_on[0xF5C0] & 0x01) == 0x01 && x14_on[0xF5C2] == 0x20 && (x14_on[0xF5C1] & 0x1F) != 0,
        format!(
            "mj_1440p_on post-park SDRAM PHY state: F5C0=0x{:02X} F5C1=0x{:02X} F5C2=0x{:02X}",
            x14_on[0xF5C0], x14_on[0xF5C1], x14_on[0xF5C2]
        ),
    )?;
    let xy_on = &res_mj.snapshot("yuy2_post_mj_on")?.x[..];
    ensure(
        xy_on[vrun_addr] == 1
            && xy_on[0xF720] == 0x89
            && (xy_on[0xF04C] & 0x07) == 0x01
            && (xy_on[0xF861] & 0x2B) == 0x00
            && (xy_on[0xF86B] & 0xA0) == 0x00
            && xy_on[0xFE20] == 0x00
            && (xy_on[0xD180] & 0x07) == 0x00
            && (xy_on[0xD1C0] & 0x07) == 0x00
            && (xy_on[0xF00E] & 0x0C) == 0x0C,
        "yuy2_post_mj_on mismatch",
    )?;
    ensure(
        (xy_on[0xF5C0] & 0x01) == 0x01 && xy_on[0xF5C2] == 0x20 && (xy_on[0xF5C1] & 0x1F) != 0,
        format!(
            "yuy2_post_mj_on post-park SDRAM PHY state: F5C0=0x{:02X} F5C1=0x{:02X} F5C2=0x{:02X}",
            xy_on[0xF5C0], xy_on[0xF5C1], xy_on[0xF5C2]
        ),
    )?;

    let script_hs = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::snapshot("pre_hs_ep7"),
        HostStep::ep7_in(100_000),
        HostStep::hdmi_wait_cond(
            "hs_ep7_live",
            WaitCond::new(move |c, _| c.x[vrun_addr] == 1),
            6_000_000,
        ),
        HostStep::snapshot("post_hs_ep7"),
    ];
    let mut opts_hs = ProfileOptions::v3(0);
    opts_hs.max_insns = Some(8_000_000);
    let res_hs = run_profile(code, flash_bytes, script_hs, opts_hs)?;
    let hs_lo = res_hs.snapshot("pre_hs_ep7")?.ic;
    let hs_hi = res_hs.snapshot("post_hs_ep7")?.ic;
    let hs_upd = res_hs
        .model
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 7 && hs_lo < c.ic && c.ic <= hs_hi)
        .count();
    let hs_phy = res_hs
        .model
        .gusb2phycfg_writes
        .iter()
        .filter(|&&(ic, _)| hs_lo < ic && ic <= hs_hi)
        .count();
    ensure(
        hs_upd >= 1 && hs_phy == 0,
        format!("H1 S HS: upd={hs_upd} phy={hs_phy}"),
    )?;

    println!(
        "PASS M5 Check 12 ({target} S bring-up regressions): \
C1+C3+C5(F007b3)+C6(F005/F016/PLL23)+C7+C8(nosig_rearm)+\
H1(zeroTRB/haltPark/0_PHY)+H4(F050=0)+M1(VEHC=0x11)+M3(COMMIT)+M4(unarmed={})=OK",
        m.unarmed
    );
    Ok(())
}

fn check13_m1_m2_regressions(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let rx_info_addr = sym_addr(syms, "_rx_info")?;
    let in_timing_addr = sym_addr(syms, "_in_timing")?;
    let vrun_addr = sym_addr(syms, "_video_running")?;
    let vs_dirty_addr = sym_addr(syms, "_vs_dirty")?;
    let aud_cfg_dirty_addr = sym_addr(syms, "_aud_cfg_dirty")?;
    let apply_sym = sym_addr(syms, "_audio_s_apply_alt")?;
    let apply_bank = (apply_sym >> 16) as u8;
    let apply_pc = (apply_sym & 0xFFFF) as u16;
    let dwc_addr = sym_addr(syms, "_dwc")?;
    let ep5_flags_addr = dwc_addr + 5 * 8 + 4;
    let dev_asleep_addr = dwc_addr + 89;
    let aud_xnr_addr = dwc_addr + 96;
    let dma_b_ofs: u16 = 0x7400;
    let is_locked = is_locked_cond(sig_addr, rx_st_addr);
    let is_unplugged = WaitCond::new(move |c, _| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);
    let is_restarted = WaitCond::new(move |c, _| {
        c.x[vrun_addr] == 1 && c.x[vs_dirty_addr] == 0 && (c.x[0xFCB9] & 1) == 0
    });
    let ep83_clr_halt: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];

    let hdmi_spec = |name: &str| {
        crate::fixtures::hdmi_mode(name)
            .ok_or_else(|| EmuError::Assertion(format!("missing hdmi fixture {name}")))
    };

    // R1.1: 1080p120 (297 MHz, 120 Hz) and 720p120 (148.5 MHz, 120 Hz) -> YUYV FRC
    let mode_1080p120 = hdmi_spec("1080p60_rgb")?
        .with_overrides(true, &[(0xE09C, 0x0002_C602), (0xE148, 0x0B1C_0000)]);
    let mode_720p120 = hdmi_spec("720p60_hdmi")?
        .with_overrides(true, &[(0xE09C, 0x0002_6302), (0xE148, 0x10AA_0000)]);
    // R2.2: YCbCr422 with nonzero GCP deep-color depth (CD=5 -> 10b)
    let mode_y422_10b = hdmi_spec("1080p60_rgb")?.with_overrides(
        true,
        &[
            (0xE0BC, 0x5000_0300),
            (0xE380, 0x0000_0050),
            (0xE3A4, 0x1000_A820),
        ],
    );

    let script_r1 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::ep7_in(400_000),
        // R1.1a: 1080p120 -> 1080p60 / 720p60 YUYV
        HostStep::hdmi_raw_mode("m_1080p120", mode_1080p120),
        HostStep::hdmi_wait_cond("lock_1080p120", is_locked.clone(), 3_000_000),
        step_uvc_set(
            "c_1080p120_1080",
            2,
            0,
            1,
            &make_vs_probe_q(1, 1, 166666, 0),
        ),
        HostStep::hdmi_wait_cond("w_1080p120_1080", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r11_1080p120_1080"),
        step_uvc_set("c_1080p120_720", 2, 0, 1, &make_vs_probe_q(1, 2, 166666, 0)),
        HostStep::hdmi_wait_cond("w_1080p120_720", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r11_1080p120_720"),
        step_uvc_set(
            "c_1080p120_4k60mj",
            2,
            0,
            1,
            &make_vs_probe_q(2, 8, 166666, 0),
        ),
        HostStep::hdmi_wait_cond("w_1080p120_4k60mj", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r11_1080p120_4k60mj"),
        step_uvc_set(
            "c_1080p120_1440_144",
            2,
            0,
            1,
            &make_vs_probe_q(2, 7, 69444, 0),
        ),
        HostStep::hdmi_wait_cond("w_1080p120_1440_144", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r11_1080p120_1440_144"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_1080p120", is_unplugged.clone(), 1_500_000),
        // R1.1b: 720p120 -> 720p60 YUYV
        HostStep::hdmi_raw_mode("m_720p120", mode_720p120),
        HostStep::hdmi_wait_cond("lock_720p120", is_locked.clone(), 3_000_000),
        step_uvc_set("c_720p120_720", 2, 0, 1, &make_vs_probe_q(1, 2, 166666, 0)),
        HostStep::hdmi_wait_cond("w_720p120_720", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r11_720p120_720"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_720p120", is_unplugged.clone(), 1_500_000),
        // R2.2: YCbCr422 with nonzero GCP CD on S-series
        HostStep::hdmi_raw_mode("m_y422_10b", mode_y422_10b),
        HostStep::hdmi_wait_cond("lock_y422", is_locked.clone(), 3_000_000),
        HostStep::snapshot("r22_y422"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_y422", is_unplugged.clone(), 1_500_000),
        // R2.1: RX_IRQ_PKT_N_CHG with unchanged N -> 0 spurious AFIFO resets
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, 0),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_r21", is_locked.clone(), 3_000_000),
        HostStep::wait(120_000),
        HostStep::snapshot("r21_pre"),
        HostStep::hdmi_acr(0x80, 0x01, 148_500, 6144, 1 << 23),
        HostStep::wait(120_000),
        HostStep::snapshot("r21_post"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_r21", is_unplugged.clone(), 1_500_000),
        // R1.2 & R1.3: YUY2 -> 4K60 MJPEG -> NV12 -> NV12 -> YUY2 -> stop/park & OTG off
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("lock_4k", is_locked, 3_000_000),
        step_uvc_set("c_r12_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::hdmi_wait_cond("w_r12_yuy2", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r12_yuy2"),
        step_uvc_set("c_r12_4k60mj", 2, 0, 1, &make_vs_probe_q(2, 8, 166666, 0)),
        HostStep::hdmi_wait_cond("w_r12_4k60mj", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r12_4k60mj"),
        step_uvc_set(
            "c_r12_1440p30mj",
            2,
            0,
            1,
            &make_vs_probe_q(2, 7, 333333, 0),
        ),
        HostStep::hdmi_wait_cond("w_r12_1440p30mj", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r12_1440p30mj"),
        HostStep::arm_event_trigger(
            "ep7_xip_vs_dirty",
            WaitCond::new(move |c, m| {
                c.x[vs_dirty_addr] == 1
                    && m.ep7_xfer_active
                    && (get_le32(&*m.bm, 0xF93C) & 0x0801) == 0x0801
            }),
            vec![(7 << 1) | (2 << 6)],
            3_000_000,
        ),
        step_uvc_set("c_r12_4k30mj", 2, 0, 1, &make_vs_probe_q(2, 8, 333333, 0)),
        HostStep::hdmi_wait_cond("w_r12_4k30mj", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r12_4k30mj"),
        step_uvc_set("c_r13_nv12_a", 2, 0, 1, &make_vs_probe_q(3, 1, 166666, 0)),
        HostStep::hdmi_wait_cond("w_r13_nv12_a", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r13_nv12_a"),
        step_uvc_set("c_r13_nv12_b", 2, 0, 1, &make_vs_probe_q(3, 2, 166666, 0)),
        HostStep::hdmi_wait_cond("w_r13_nv12_b", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r13_nv12_b"),
        step_uvc_set("c_r13_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166666, 0)),
        HostStep::hdmi_wait_cond("w_r13_yuy2", is_restarted.clone(), 2_500_000),
        HostStep::snapshot("r13_yuy2"),
        HostStep::control_in("r13_stop", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("r13_parked"),
        // Cold recommit while EP7 already primed via CLEAR_HALT (stream_live == 0): skips ENDTRANSFER
        step_uvc_set(
            "c_r13_cold_recommit",
            2,
            0,
            1,
            &make_vs_probe_q(1, 1, 166666, 0),
        ),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond("w_r13_cold_recommit", is_restarted, 2_500_000),
        HostStep::snapshot("r13_cold_recommit"),
        HostStep::control_in("r13_stop2", ep83_clr_halt),
        HostStep::wait(150_000),
        HostStep::snapshot("r13_parked2"),
        // Unplug while parked (OTG clocks off) to exercise s_otg_strobe_wait skip
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_r13", is_unplugged, 1_500_000),
        HostStep::snapshot("r13_unplugged_parked"),
    ];

    let mut opts = ProfileOptions::v3(4);
    opts.cfg.track_xdata_writes = true;
    opts.cfg.watch_xram_addrs = vec![vs_dirty_addr as u16];
    opts.max_insns = Some(48_000_000);
    let res = run_profile(code, flash_bytes, script_r1, opts)?;
    let m = &res.model;

    // R1.1 assertions
    for (tag, exp_s1w, exp_s2out, exp_f007_68, exp_f06c) in [
        ("r11_1080p120_1080", 960u16, 1920u16, 0x28u8, 0x04u8),
        ("r11_1080p120_720", 960, 1280, 0x28, 0x04),
        ("r11_720p120_720", 1280, 1280, 0x08, 0x06),
    ] {
        let x = &res.snapshot(tag)?.x[..];
        ensure(
            x[0x1F00] == 0x01
                && (x[0xF007] & 0x68) == exp_f007_68
                && x[0xF06C] == exp_f06c
                && r16(x, 0xF610) == exp_s1w
                && r16(x, 0xF614) == exp_s1w
                && r16(x, 0xF624) == exp_s2out
                && (x[0xF581] & 0x2B) == 0x2B
                && (x[0xF58B] & 0xA0) == 0xA0
                && x[0xF5BF] == 0x00,
            format!(
                "{tag}: pm=0x{:02X} F007=0x{:02X} F06C=0x{:02X} sc1={}->{} sc2_out={} F581=0x{:02X} F58B=0x{:02X}",
                x[0x1F00],
                x[0xF007],
                x[0xF06C],
                r16(x, 0xF610),
                r16(x, 0xF614),
                r16(x, 0xF624),
                x[0xF581],
                x[0xF58B]
            ),
        )?;
    }
    let x120_4kmj = &res.snapshot("r11_1080p120_4k60mj")?.x[..];
    ensure(
        x120_4kmj[0x1F00] == 0x01
            && (x120_4kmj[0xF007] & 0x68) == 0x28
            && x120_4kmj[0xF06C] == 0x04
            && (x120_4kmj[0xF581] & 0x2B) == 0x2B
            && (x120_4kmj[0xF58B] & 0xA0) == 0xA0
            && x120_4kmj[0xF5BF] == 0x00,
        format!(
            "r11_1080p120_4k60mj: pm=0x{:02X} F007=0x{:02X} F06C=0x{:02X} F581=0x{:02X} F58B=0x{:02X}",
            x120_4kmj[0x1F00],
            x120_4kmj[0xF007],
            x120_4kmj[0xF06C],
            x120_4kmj[0xF581],
            x120_4kmj[0xF58B]
        ),
    )?;
    let x120_1440_144 = &res.snapshot("r11_1080p120_1440_144")?.x[..];
    ensure(
        x120_1440_144[0x1F00] == 0x44
            && (x120_1440_144[0xF861] & 0x2B) == 0x2B
            && (x120_1440_144[0xF86B] & 0xA0) == 0xA0,
        format!(
            "r11_1080p120_1440_144: pm=0x{:02X} F861=0x{:02X} F86B=0x{:02X}",
            x120_1440_144[0x1F00], x120_1440_144[0xF861], x120_1440_144[0xF86B]
        ),
    )?;

    // R2.2 assertions
    let xy422 = &res.snapshot("r22_y422")?.x[..];
    let pclk_y422 = r16(xy422, in_timing_addr + 9);
    ensure(
        xy422[sig_addr] == 1
            && xy422[rx_info_addr + 7] == 1
            && xy422[rx_info_addr + 8] == 0
            && (14845..=14860).contains(&pclk_y422),
        format!(
            "R2.2 S YCbCr422 mismatch: sig={} cs={} cd={} pclk={pclk_y422}",
            xy422[sig_addr],
            xy422[rx_info_addr + 7],
            xy422[rx_info_addr + 8]
        ),
    )?;

    // R2.1 assertions
    let r21_lo = res.snapshot("r21_pre")?.ic;
    let r21_hi = res.snapshot("r21_post")?.ic;
    let r21_resets = m
        .aud_fifo_reset_ics
        .iter()
        .filter(|&&ic| ic > r21_lo && ic <= r21_hi)
        .count();
    ensure(
        r21_resets == 0,
        format!("R2.1 unchanged N produced {r21_resets} spurious AFIFO resets"),
    )?;

    // R1.2 assertions
    ensure(
        m.dwc3_sblk_flush_violations == 0
            && m.sdram_win_bad_writes.is_empty()
            && m.sdram_win_f008_violations.is_empty()
            && m.sdram_win_cap_violations.is_empty(),
        format!(
            "R1.2/R1.3 HW invariants violated: sblk={} bad={} f008={} cap={}",
            m.dwc3_sblk_flush_violations,
            m.sdram_win_bad_writes.len(),
            m.sdram_win_f008_violations.len(),
            m.sdram_win_cap_violations.len()
        ),
    )?;
    let r12_lo = res.snapshot("r12_yuy2")?.ic;
    let r12_hi = res.snapshot("r12_4k60mj")?.ic;
    let r12_writes: Vec<(u64, u16, u8)> = m
        .xdata_writes
        .iter()
        .copied()
        .filter(|&(ic, _, _)| ic > r12_lo && ic <= r12_hi)
        .collect();
    let idx_en = r12_writes
        .iter()
        .rposition(|&(_, a, v)| a == 0xF720 && v == 0x89)
        .ok_or_else(|| EmuError::Assertion("R1.2 missing F720=0x89 after 4K60 MJ switch".into()))?;
    let mut flush_step = 0u8;
    for &(_, a, v) in &r12_writes[..idx_en] {
        match (flush_step, a, v) {
            (0, 0xF72A, 0x80) => flush_step = 1,
            (1, 0xF720, 0x80) => flush_step = 2,
            (2, 0xF72A, 0x00) => flush_step = 3,
            _ => {}
        }
    }
    ensure(
        flush_step == 3,
        format!("R1.2 missing SBLK flush sequence before F720=0x89 (stage {flush_step})"),
    )?;
    let idx_rearm = r12_writes
        .iter()
        .rposition(|&(_, a, v)| a == 0xF861 && (v & 0x01) != 0)
        .ok_or_else(|| EmuError::Assertion("R1.2 missing 0xF861 arm for 4K60 MJPG".into()))?;
    let idx_f04c = r12_writes
        .iter()
        .rposition(|&(_, a, v)| a == 0xF04C && (v & 0x01) != 0)
        .ok_or_else(|| EmuError::Assertion("R1.2 missing 0xF04C|=0x01 for 4K60 MJPG".into()))?;
    ensure(
        idx_rearm < idx_f04c,
        "R1.2 0xF860 rearm occurred after 0xF04C|=0x01",
    )?;
    let x_mj4k = &res.snapshot("r12_4k60mj")?.x[..];
    ensure(
        x_mj4k[0x1F00] == 0x28
            && (x_mj4k[0xF008] & 0x04) == 0x04
            && (x_mj4k[0xF5C0] & 0x01) == 0x01
            && x_mj4k[0xF5C2] == 0x20
            && (x_mj4k[0xF5C1] & 0x1F) != 0,
        format!(
            "R1.2 4K60 MJPG end state: pm=0x{:02X} F008=0x{:02X} F5C0=0x{:02X} F5C1=0x{:02X} F5C2=0x{:02X}",
            x_mj4k[0x1F00], x_mj4k[0xF008], x_mj4k[0xF5C0], x_mj4k[0xF5C1], x_mj4k[0xF5C2]
        ),
    )?;
    let x_mj14_30 = &res.snapshot("r12_1440p30mj")?.x[..];
    ensure(
        x_mj14_30[0x1F00] == 0x44
            && (x_mj14_30[0xF861] & 0x2B) == 0x2B
            && (x_mj14_30[0xF86B] & 0xA0) == 0xA0,
        format!(
            "R1.2 4K60->1440p30 MJPG pm=0x{:02X} want 0x44",
            x_mj14_30[0x1F00]
        ),
    )?;
    let x_mj4k30 = &res.snapshot("r12_4k30mj")?.x[..];
    let ic_4k30 = res.snapshot("r12_4k30mj")?.ic;
    ensure(
        x_mj4k30[0x1F00] == 0x28,
        format!(
            "R1.2 4K60->4K30 MJPG pm=0x{:02X} want 0x28",
            x_mj4k30[0x1F00]
        ),
    )?;
    let xip_trig_ic = m
        .event_trigger_hits
        .iter()
        .find(|(lbl, _)| lbl == "ep7_xip_vs_dirty")
        .map(|&(_, ic)| ic)
        .ok_or_else(|| EmuError::Assertion("R1.2 missing ep7_xip_vs_dirty trigger".into()))?;
    let ic_vs0 = m
        .xram_watch_log
        .iter()
        .find(|&&(ic, a, v)| ic > xip_trig_ic && usize::from(a) == vs_dirty_addr && v == 0)
        .map(|&(ic, _, _)| ic)
        .ok_or_else(|| EmuError::Assertion("R1.2 vs_dirty did not clear after XIP".into()))?;
    let early_trb_arm = m.wlog.iter().any(|&(ic, _, kind, ad, val)| {
        xip_trig_ic < ic && ic <= ic_vs0 && kind == 'B' && ad == 0xF92C && val == 0x0000_0011
    });
    let early_f720_89 = m
        .xdata_writes
        .iter()
        .any(|&(ic, a, v)| xip_trig_ic < ic && ic <= ic_vs0 && a == 0xF720 && v == 0x89);
    let post_trb0_ic = m
        .wlog
        .iter()
        .find(|&&(ic, _, kind, ad, val)| {
            ic_vs0 < ic && ic <= ic_4k30 && kind == 'B' && ad == 0xF92C && val == 0x0000_0011
        })
        .map(|&(ic, _, _, _, _)| ic);
    let post_f720_ic = m
        .xdata_writes
        .iter()
        .find(|&&(ic, a, v)| ic_vs0 < ic && ic <= ic_4k30 && a == 0xF720 && v == 0x89)
        .map(|&(ic, _, _)| ic);
    ensure(
        !early_trb_arm
            && !early_f720_89
            && matches!((post_trb0_ic, post_f720_ic), (Some(t), Some(f)) if t < f && (f - t) < 500),
        format!(
            "R1.2 XferInProgress vs_dirty guard failed: early_trb={early_trb_arm} early89={early_f720_89} post_trb={post_trb0_ic:?} post89={post_f720_ic:?}"
        ),
    )?;
    let hot_ep7_end = m
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 8 && r12_lo < c.ic && c.ic <= r12_hi)
        .count();
    ensure(
        hot_ep7_end >= 1,
        "R1.2 hot VS_COMMIT switch did not issue EP7 ENDTRANSFER",
    )?;

    // R1.3 assertions
    let x_nva = &res.snapshot("r13_nv12_a")?.x[..];
    let x_nvb = &res.snapshot("r13_nv12_b")?.x[..];
    ensure(
        x_nva[0xF5BF] == 0x07 && x_nvb[0xF5BF] == 0x07,
        "R1.3 NV12 rapid switch did not arm dual-buf 0xF5BF=0x07",
    )?;
    let x_y2 = &res.snapshot("r13_yuy2")?.x[..];
    ensure(
        x_y2[0xF5BF] == 0x00 && (x_y2[0xF861] & 0x2B) == 0x00 && (x_y2[0xFE81] & 0x2B) == 0x00,
        "R1.3 NV12 -> YUY2 leaked F5BF/F861/FE81",
    )?;
    let x_pk = &res.snapshot("r13_parked")?.x[..];
    ensure(
        x_pk[0xF5BF] == 0x00
            && (x_pk[0xF861] & 0x2B) == 0x00
            && (x_pk[0xF86B] & 0xA0) == 0x00
            && (x_pk[0xF581] & 0x2B) == 0x00
            && (x_pk[0xF58B] & 0xA0) == 0x00
            && (x_pk[0xFE81] & 0x2B) == 0x00
            && (x_pk[0xFE8B] & 0xA0) == 0x00,
        "R1.3 stop/park teardown left F5BF/F860/F580/FE80 armed",
    )?;
    let ic_pk = res.snapshot("r13_parked")?.ic;
    let ic_cold = res.snapshot("r13_cold_recommit")?.ic;
    let cold_ep7_end = m
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 8 && ic_pk < c.ic && c.ic <= ic_cold)
        .count();
    let w_dma_a = m.wlog.iter().any(|&(ic, _, kind, ad, val)| {
        ic_pk < ic && ic <= ic_cold && kind == 'B' && ad == 0x0000 && val == 0x0000_8C0C
    });
    let w_dma_b = m.wlog.iter().any(|&(ic, _, kind, ad, val)| {
        ic_pk < ic && ic <= ic_cold && kind == 'B' && ad == dma_b_ofs && val == 0x0000_8C0C
    });
    ensure(
        cold_ep7_end == 0
            && res.snapshot("r13_cold_recommit")?.x[vrun_addr] == 1
            && w_dma_a
            && w_dma_b,
        format!("R1.3 cold VS_COMMIT mismatch: end={cold_ep7_end} dma_a={w_dma_a} dma_b={w_dma_b}"),
    )?;
    let x_pk2 = &res.snapshot("r13_parked2")?.x[..];
    ensure(
        x_pk2[0xF5BF] == 0x00
            && (x_pk2[0xF861] & 0x2B) == 0x00
            && (x_pk2[0xF581] & 0x2B) == 0x00
            && (x_pk2[0xFE81] & 0x2B) == 0x00,
        "R1.3 post-recommit stop teardown left windows armed",
    )?;
    let mut cur_f004 = 0u8;
    for &(ic, a, v) in &m.xdata_writes {
        if a == 0xF004 {
            cur_f004 = v;
        } else if a == 0xF620 && (v & 0x01) != 0 && (cur_f004 & 0x01) == 0 {
            return Err(EmuError::Assertion(format!(
                "R1.3 s_otg_strobe_wait wrote 0xF620=0x{v:02X} at ic={ic} with F004=0x{cur_f004:02X}"
            )));
        }
    }

    // R2.3: V3 ASRC/SYNC nominal ACLK lock across 48 kHz, 96 kHz, Alt 0 restore, and 6ch Alt 3
    let mut opts_aclk = ProfileOptions::v3(4);
    opts_aclk.cfg.track_xdata_writes = true;
    opts_aclk.cfg.watch_xram_addrs = vec![aud_cfg_dirty_addr as u16, aud_xnr_addr as u16];
    opts_aclk.cfg.soffn_drift_ppm = Some(300);
    opts_aclk.cfg.soffn_tick_24m_x4 = Some(if target == "ms2131s" {
        481_282
    } else {
        483_332
    });
    opts_aclk.max_insns = Some(8_000_000);
    let script_aclk = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("alt2_48k", set_if_req(3, 2)),
        HostStep::wait(100_000),
        HostStep::snapshot("a48_2"),
        HostStep::control_in("alt0_mid", set_if_req(3, 0)),
        HostStep::control_in("alt1_96k", set_if_req(3, 1)),
        HostStep::wait(100_000),
        HostStep::snapshot("a96_1"),
        HostStep::control_in("alt0_end", set_if_req(3, 0)),
        HostStep::wait(100_000),
        HostStep::snapshot("a0_restored"),
        HostStep::control_in("alt3_6ch", set_if_req(3, 3)),
        HostStep::wait(100_000),
        HostStep::snapshot("a48_6ch"),
        HostStep::control_in("alt0_final", set_if_req(3, 0)),
        HostStep::wait(50_000),
        // aud_xnr_pending / s_sync_audio_alt(): inject EP5 XferNotReady mid-audio_s_apply_alt()
        HostStep::snapshot("xnr_pre"),
        HostStep::arm_event_trigger(
            "ep5_nrdy_in_apply",
            WaitCond::new(move |c, _| {
                c.bank == apply_bank
                    && c.pc == apply_pc
                    && c.x[aud_cfg_dirty_addr] == 1
                    && c.x[aud_xnr_addr] == 0
            }),
            vec![(5 << 1) | (3 << 6) | (0x1000 << 16)],
            3_000_000,
        ),
        HostStep::control_in("alt1_xnr", set_if_req(3, 1)),
        HostStep::wait(100_000),
        HostStep::snapshot("xnr_done"),
        HostStep::control_in("alt0_xnr_end", set_if_req(3, 0)),
        HostStep::wait(50_000),
    ];
    let res_aclk = run_profile(code, flash_bytes, script_aclk, opts_aclk)?;
    let x48_2 = &res_aclk.snapshot("a48_2")?.x[..];
    let x96_1 = &res_aclk.snapshot("a96_1")?.x[..];
    let x0_rst = &res_aclk.snapshot("a0_restored")?.x[..];
    let x_6ch = &res_aclk.snapshot("a48_6ch")?.x[..];
    ensure(
        &x48_2[0xF025..0xF028] == b"\x40\x71\x02" && &x48_2[0xF084..0xF087] == b"\x40\x71\x02",
        format!(
            "R2.3 Alt 2 (48k) triplet mismatch: {:?}",
            &x48_2[0xF025..0xF028]
        ),
    )?;
    ensure(
        &x96_1[0xF025..0xF028] == b"\x80\x71\x02" && &x96_1[0xF084..0xF087] == b"\x80\x71\x02",
        format!(
            "R2.3 Alt 1 (96k) triplet mismatch: {:?}",
            &x96_1[0xF025..0xF028]
        ),
    )?;
    ensure(
        &x0_rst[0xF025..0xF028] == b"\x80\x71\x02" && &x0_rst[0xF084..0xF087] == b"\x80\x71\x02",
        format!(
            "R2.3 Alt 0 (alt_aud_out=0) mismatch: {:?}",
            &x0_rst[0xF025..0xF028]
        ),
    )?;
    ensure(
        &x_6ch[0xF025..0xF028] == b"\x40\x71\x02"
            && &x_6ch[0xF084..0xF087] == b"\x40\x71\x02"
            && (x_6ch[0xD28E] & 0x03) == 0x02,
        format!(
            "R2.3 Alt 3 (6ch) mismatch: triplet={:?} D28E=0x{:02X}",
            &x_6ch[0xF025..0xF028],
            x_6ch[0xD28E]
        ),
    )?;
    let xnr_pre = res_aclk.snapshot("xnr_pre")?;
    let xnr_done = res_aclk.snapshot("xnr_done")?;
    let ma = &res_aclk.model;
    ensure(
        xnr_pre.x[aud_xnr_addr] == 0
            && ma
                .event_trigger_hits
                .iter()
                .any(|(l, _)| l == "ep5_nrdy_in_apply"),
        "R2.3 ep5_nrdy_in_apply did not fire cleanly",
    )?;
    let ic_dirty1 = ma
        .xram_watch_log
        .iter()
        .find(|&&(ic, a, v)| ic > xnr_pre.ic && usize::from(a) == aud_cfg_dirty_addr && v == 1)
        .map(|&(ic, _, _)| ic)
        .ok_or_else(|| EmuError::Assertion("R2.3 aud_cfg_dirty=1 missing".into()))?;
    let ic_xnr1 = ma
        .xram_watch_log
        .iter()
        .find(|&&(ic, a, v)| ic > ic_dirty1 && usize::from(a) == aud_xnr_addr && v == 1)
        .map(|&(ic, _, _)| ic)
        .ok_or_else(|| {
            EmuError::Assertion("R2.3 aud_xnr_pending=1 not set while dirty=1".into())
        })?;
    let ic_dirty0 = ma
        .xram_watch_log
        .iter()
        .find(|&&(ic, a, v)| ic > ic_dirty1 && usize::from(a) == aud_cfg_dirty_addr && v == 0)
        .map(|&(ic, _, _)| ic)
        .ok_or_else(|| EmuError::Assertion("R2.3 aud_cfg_dirty=0 missing".into()))?;
    let early_starts = ma
        .ep5_cmds
        .iter()
        .filter(|c| c.op == 6 && xnr_pre.ic < c.ic && c.ic <= ic_dirty0)
        .count();
    let xnr_starts = ma
        .ep5_cmds
        .iter()
        .filter(|c| c.op == 6 && c.status == 0 && ic_dirty0 < c.ic && c.ic <= xnr_done.ic)
        .count();
    ensure(
        ic_xnr1 < ic_dirty0
            && early_starts == 0
            && xnr_done.x[aud_cfg_dirty_addr] == 0
            && xnr_done.x[aud_xnr_addr] == 0
            && xnr_done.x[0xF700] == 0x05
            && (xnr_done.x[ep5_flags_addr] & 0x04) == 0x04
            && xnr_starts >= 1,
        format!(
            "R2.3 aud_xnr_pending failed: xnr1={ic_xnr1} dirty0={ic_dirty0} early={early_starts} F700=0x{:02X} flags=0x{:02X} starts={xnr_starts}",
            xnr_done.x[0xF700], xnr_done.x[ep5_flags_addr]
        ),
    )?;

    // DWC3_DEVT_EOPF mid-audio_s_apply_alt() while aud_xnr_pending == 1 suppresses EP5
    let mut opts_eopf = ProfileOptions::v3(4);
    opts_eopf.cfg.track_xdata_writes = true;
    opts_eopf.cfg.watch_xram_addrs = vec![aud_xnr_addr as u16, dev_asleep_addr as u16];
    opts_eopf.max_insns = Some(8_000_000);
    let script_eopf = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::snapshot("eopf_pre"),
        HostStep::arm_event_trigger(
            "eopf_in_apply",
            WaitCond::new(move |c, _| {
                c.bank == apply_bank && c.pc == apply_pc && c.x[aud_cfg_dirty_addr] == 1
            }),
            vec![(5 << 1) | (3 << 6) | (0x1000 << 16), (6 << 8) | 0x01],
            3_000_000,
        ),
        HostStep::control_in("alt1_eopf", set_if_req(3, 1)),
        HostStep::wait(100_000),
        HostStep::snapshot("eopf_done"),
    ];
    let res_eopf = run_profile(code, flash_bytes, script_eopf, opts_eopf)?;
    let me = &res_eopf.model;
    let eopf_pre = res_eopf.snapshot("eopf_pre")?;
    let eopf_done = res_eopf.snapshot("eopf_done")?;
    let eopf_xnr1 = me
        .xram_watch_log
        .iter()
        .find(|&&(ic, a, v)| ic > eopf_pre.ic && usize::from(a) == aud_xnr_addr && v == 1)
        .map(|&(ic, _, _)| ic)
        .ok_or_else(|| EmuError::Assertion("R2.3 EOPF probe never saw aud_xnr_pending=1".into()))?;
    let eopf_xnr0 = me
        .xram_watch_log
        .iter()
        .any(|&(ic, a, v)| ic > eopf_xnr1 && usize::from(a) == aud_xnr_addr && v == 0);
    let eopf_asleep = me
        .xram_watch_log
        .iter()
        .any(|&(ic, a, v)| ic > eopf_pre.ic && usize::from(a) == dev_asleep_addr && v == 1);
    ensure(
        me.event_trigger_hits
            .iter()
            .any(|(l, _)| l == "eopf_in_apply")
            && eopf_xnr0
            && eopf_asleep
            && me.ep5_cmds.iter().all(|c| c.op != 6)
            && eopf_done.x[aud_xnr_addr] == 0
            && eopf_done.x[dev_asleep_addr] == 1
            && eopf_done.x[0xF700] == 0x00
            && (eopf_done.x[ep5_flags_addr] & 0x04) == 0,
        "R2.3 EOPF mid-apply guard failed to suppress EP5 start",
    )?;

    println!(
        "PASS M5 Check 13 ({target} M1/M2 regressions): R1.1(1080p120/720p120 FRC+4K60=0x01+1440p144=0x44) + R1.2(4K60 SBLK/PLL2+1440p30=0x44+4K30=0x28+xip_vs_dirty) + R1.3(NV12/YUYV/hot-vs-cold/park/OTG) + R2.1(unchanged N) + R2.2(YCbCr422 DC) + R2.3(nominal 48k/96k/Alt0/6ch+aud_xnr_pending+eopf)=OK"
    );
    Ok(())
}

fn check14_open_ms2130_issue26_720p_dvi_1080p50(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let vrun_addr = sym_addr(syms, "_video_running")?;
    let slive_addr = sym_addr(syms, "_stream_live")?;
    let vs_dirty_addr = sym_addr(syms, "_vs_dirty")?;
    let fps_addr = sym_addr(syms, "_stream_fps")?;
    let fmt_addr = sym_addr(syms, "_cur_format")?;
    let frm_addr = sym_addr(syms, "_cur_frame")?;
    let dwc_addr = sym_addr(syms, "_dwc")?;
    let ep5_flags_addr = dwc_addr + 5 * 8 + 4;
    let ep7_flags_addr = dwc_addr + 7 * 8 + 4;

    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xFCB9] & 1) == 0
    });
    let live_at = |want_fps: u8| {
        WaitCond::new(move |c: &C51, _m: &ChipModel| {
            c.x[vrun_addr] == 1
                && c.x[slive_addr] == 1
                && c.x[vs_dirty_addr] == 0
                && c.x[fps_addr] == want_fps
                && c.x[0xF720] == 0x89
                && (c.x[0xFCB9] & 1) == 0
        })
    };

    let m_720p_dvi = crate::fixtures::hdmi_mode("720p60_dvi")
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
        HostStep::control_in("uac_alt2", set_if_req(3, 2)),
        HostStep::wait(60_000),
        HostStep::ep5_nrdy(0x1000, 0),
        HostStep::wait(40_000),
        // Cold start: CLEAR_FEATURE(HALT) -> VS_COMMIT_CONTROL(YUY2 1920x1080@50)
        HostStep::control_in("cold_clr_halt", ep83_clr_halt),
        step_uvc_set(
            "cold_commit_50",
            2,
            0,
            1,
            &make_vs_probe_q(1, 1, 200_000, 0),
        ),
        HostStep::control_in("get_commit_50", uvc_get(0x81, 2, 0, 1, 26, 0)),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond("wait_cold_50", live_at(50), 2_500_000),
        HostStep::snapshot("cold_1080p50"),
    ];
    for idx in 1..=3usize {
        script.push(HostStep::arm_event_trigger(
            format!("xip_cold_{idx}"),
            WaitCond::new(move |c, _| {
                c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && c.x[0xF720] == 0x89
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
        step_uvc_set("sw60_commit", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond("wait_sw60", live_at(60), 2_500_000),
        HostStep::snapshot("live_1080p60"),
        // Hot mid-stream VS_COMMIT_CONTROL 1080p60 -> 1080p50 while EP7 TRANSFER_STARTED is set
        step_uvc_set("hot_commit_50", 2, 0, 1, &make_vs_probe_q(1, 1, 200_000, 0)),
        HostStep::hdmi_wait_cond("wait_hot_50", live_at(50), 2_500_000),
        HostStep::arm_event_trigger(
            "xip_hot_50",
            WaitCond::new(move |c, _| {
                c.x[vrun_addr] == 1 && c.x[slive_addr] == 1 && c.x[0xF720] == 0x89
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

    let mut opts = ProfileOptions::v3(4);
    opts.cfg.track_xdata_writes = true;
    opts.max_insns = Some(30_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    let gc50 = res.first_bytes("get_commit_50")?;
    ensure(
        gc50[2] == 1
            && gc50[3] == 1
            && get_le32(gc50, 4) == 200_000
            && get_le32(gc50, 18) == 4_147_200,
        format!(
            "{target} #26 commit_50 mismatch: fmt={} frm={} iv={} sz={}",
            gc50[2],
            gc50[3],
            get_le32(gc50, 4),
            get_le32(gc50, 18)
        ),
    )?;
    ensure(
        res.first_bytes("ep83_st_cold")? == [0x00, 0x00]
            && res.first_bytes("ep83_st_hot")? == [0x00, 0x00],
        format!("{target} #26 EP83 halted unexpectedly"),
    )?;

    let x_cold = &res.snapshot("cold_1080p50")?.x[..];
    let x_hot = &res.snapshot("hot_1080p50")?.x[..];
    for (tag, x) in [("cold_1080p50", x_cold), ("hot_1080p50", x_hot)] {
        ensure(
            x[fmt_addr] == 1 && x[frm_addr] == 1 && x[fps_addr] == 50,
            format!(
                "{target} #26 {tag} uvc state fmt={} frm={} fps={}",
                x[fmt_addr], x[frm_addr], x[fps_addr]
            ),
        )?;
        ensure(
            x[0xF130] == 0x10 && x[0xF135] == 0x09,
            format!(
                "{target} #26 {tag} DVI Full RGB CSC mismatch: F130=0x{:02X} F135=0x{:02X}",
                x[0xF130], x[0xF135]
            ),
        )?;
        ensure(
            r16(x, 0xF610) == 1280
                && r16(x, 0xF612) == 720
                && r16(x, 0xF614) == 1280
                && r16(x, 0xF616) == 720
                && r16(x, 0xF622) == 1280
                && r16(x, 0xF624) == 1920
                && r16(x, 0xF626) == 720
                && r16(x, 0xF628) == 1080,
            format!(
                "{target} #26 {tag} scaler mismatch: sc1={}x{}->{}x{} sc2={}x{}->{}x{}",
                r16(x, 0xF610),
                r16(x, 0xF612),
                r16(x, 0xF614),
                r16(x, 0xF616),
                r16(x, 0xF622),
                r16(x, 0xF626),
                r16(x, 0xF624),
                r16(x, 0xF628)
            ),
        )?;
        ensure(
            r16(x, 0xF638) == 2200
                && r16(x, 0xF63A) == 1125
                && (decode_s_pll3_10k(x) - 12375).abs() <= 5,
            format!(
                "{target} #26 {tag} OTG/PLL3 mismatch: htot={} vtot={} pll3={}",
                r16(x, 0xF638),
                r16(x, 0xF63A),
                decode_s_pll3_10k(x)
            ),
        )?;
        ensure(
            (x[0xF58E] & 0x22) == 0x22 && (x[0xF582] & 0x80) == 0x80,
            format!(
                "{target} #26 {tag} FRC mismatch: F58E=0x{:02X} F582=0x{:02X}",
                x[0xF58E], x[0xF582]
            ),
        )?;
        ensure(
            x[0xF700] == 0x05
                && r16(x, 0xF706) == 192
                && &x[0xF025..0xF028] == b"\x40\x71\x02"
                && (x[0xF0B0] & 0x04) == 0x00
                && (x[ep5_flags_addr] & 0x04) == 0x04,
            format!(
                "{target} #26 {tag} UAC inactive: F700=0x{:02X} F706={} F0B0=0x{:02X} ep5=0x{:02X}",
                x[0xF700],
                r16(x, 0xF706),
                x[0xF0B0],
                x[ep5_flags_addr]
            ),
        )?;
        ensure(
            x[0xF720] == 0x89 && (x[ep7_flags_addr] & 0x05) == 0x05,
            format!(
                "{target} #26 {tag} EP7 inactive: F720=0x{:02X} ep7=0x{:02X}",
                x[0xF720], x[ep7_flags_addr]
            ),
        )?;
    }

    let s_cold_xip = res.snapshot("cold_after_xip")?;
    for idx in 1..=3usize {
        ensure(
            m.event_trigger_hits
                .iter()
                .any(|(lbl, _)| lbl == &format!("xip_cold_{idx}")),
            format!("{target} #26 missing xip_cold_{idx}"),
        )?;
    }
    ensure(
        s_cold_xip.ep7_xfer_active && s_cold_xip.x[0xF720] == 0x89,
        format!("{target} #26 EP7 dropped after XFERINPROGRESS"),
    )?;

    let s_live_60 = res.snapshot("live_1080p60")?;
    ensure(
        s_live_60.x[fps_addr] == 60 && (decode_s_pll3_10k(&s_live_60.x[..]) - 14850).abs() <= 5,
        format!("{target} #26 live 1080p60 precondition mismatch"),
    )?;

    let s_hot = res.snapshot("hot_1080p50")?;
    let hot_ops: Vec<u8> = m.ep7_cmds[s_live_60.ep7_cmd_count..s_hot.ep7_cmd_count]
        .iter()
        .map(|c| c.op)
        .collect();
    ensure(
        hot_ops.contains(&8) && hot_ops.contains(&6),
        format!("{target} #26 hot VS_COMMIT did not stop/restart EP7 cleanly: ops={hot_ops:?}"),
    )?;

    let s_stop = res.snapshot("stopped_i26")?;
    let stop_cmds = &m.ep7_cmds[s_hot.ep7_cmd_count..s_stop.ep7_cmd_count];
    let stop_ops: Vec<u8> = stop_cmds.iter().map(|c| c.op).collect();
    let pkt80 = m
        .s_iso_pkt_writes
        .iter()
        .find(|&&(ic, v)| ic > stop_cmds[0].ic && ic < stop_cmds[1].ic && v == 0x80)
        .map(|&(ic, _)| ic);
    let ctl80 = m
        .s_iso_ctl_writes
        .iter()
        .find(|&&(ic, v)| ic > stop_cmds[0].ic && ic < stop_cmds[1].ic && v == 0x80)
        .map(|&(ic, _)| ic);
    ensure(
        stop_ops == [8, 5, 6]
            && stop_cmds[0].iso_ctl_s == 0x89
            && stop_cmds[0].iso_pkt_s == 0x00
            && stop_cmds[1].iso_ctl_s == 0x80
            && matches!((pkt80, ctl80), (Some(p), Some(c)) if p < c)
            && !s_stop.sblk_fifo_dirty
            && s_stop.x[0xF720] == 0x80
            && s_stop.x[0xF72A] == 0x00
            && s_stop.x[vrun_addr] == 0
            && s_stop.x[slive_addr] == 0
            && s_stop.x[0xF014] == 0x32
            && (s_stop.x[0xF015] & 0x01) == 0x01,
        format!(
            "{target} #26 stop sequence failed: ops={stop_ops:?} dirty={} F720=0x{:02X} F72A=0x{:02X}",
            s_stop.sblk_fifo_dirty, s_stop.x[0xF720], s_stop.x[0xF72A]
        ),
    )?;
    ensure(
        m.dwc3_violations.is_empty(),
        format!("{target} #26 DWC3 violations: {:?}", m.dwc3_violations),
    )?;
    if target == "ms2130s" {
        assert_ms2130s_no_tx_or_asp(m, "check14_open_ms2130_26")?;
    }

    println!(
        "PASS M5 Check 14 ({target} open-ms2130#26 720p59.99 DVI -> YUY2 1080p50 + UAC): sc_win=1280x720, out=1920x1080@50 PLL3=123.75MHz, FRC=0xF58E/82, hot_sw+stop=OK"
    );
    Ok(())
}

fn hid_a0_steps(name: &str, hid_if: u8, key: u8, val: u8) -> [HostStep; 2] {
    [
        step_hid_set(
            name,
            0x0301,
            hid_if,
            &[0x01, 0xA0, 0x03, key, val, 0, 0, 0, 0],
        ),
        HostStep::control_in(format!("{name}_rep"), hid_get(0x0301, hid_if, 9)),
    ]
}

fn check15_v3_aspect_and_m5b_regressions(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    hid_if: u8,
) -> Result<(), EmuError> {
    let sig_addr = sym_addr(syms, "_signal_present")?;
    let rx_st_addr = sym_addr(syms, "_rx_state")?;
    let vrun_addr = sym_addr(syms, "_video_running")?;
    let slive_addr = sym_addr(syms, "_stream_live")?;
    let is_locked = is_locked_cond(sig_addr, rx_st_addr);
    let is_unplugged = is_unplugged_cond(sig_addr, rx_st_addr);

    // 1. pll_s_fixed_5() re-arm after pll_s_enable(5, 0), 0x20 watchdog gate, rgb_limit=on, 0xF862[3] freeze, 2:1 genlock.
    let mut script_1 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("lock_4k_a", is_locked.clone(), 3_500_000),
        HostStep::wait(40_000),
        HostStep::snapshot("pll5_a"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_4k", is_unplugged.clone(), 2_000_000),
        HostStep::wait(40_000),
        HostStep::snapshot("pll5_off"),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("lock_4k_b", is_locked.clone(), 3_500_000),
        HostStep::wait(40_000),
        HostStep::snapshot("pll5_b"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_rgb", is_unplugged.clone(), 2_000_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_rgb", is_locked.clone(), 3_000_000),
        step_uvc_set("c_rgb", 2, 0, 1, &make_vs_probe_q(4, 1, 166_666, 0)),
        HostStep::ep7_in(500_000),
        HostStep::hdmi_wait_cond(
            "wait_rgb_live",
            WaitCond::new(move |c, _| c.x[vrun_addr] == 1 && c.x[slive_addr] == 1),
            1_500_000,
        ),
        HostStep::snapshot("wdog_0"),
        HostStep::wait(600_000),
        HostStep::snapshot("wdog_1"),
    ];
    script_1.extend(hid_a0_steps("rgblim_on", hid_if, 21, 2));
    script_1.extend([
        HostStep::hdmi_wait_cond(
            "wait_rgblim_on",
            WaitCond::new(|c, _| c.x[0x1F00] == 0x02),
            800_000,
        ),
        HostStep::snapshot("rgb_lim_on"),
    ]);
    script_1.extend(hid_a0_steps("rgblim_auto", hid_if, 21, 0));
    script_1.extend([
        HostStep::hdmi_wait_cond(
            "wait_rgblim_auto",
            WaitCond::new(|c, _| c.x[0x1F00] == 0x20),
            800_000,
        ),
        HostStep::snapshot("rgb_lim_auto"),
        step_uvc_set("c_mjpg_ring", 2, 0, 1, &make_vs_probe_q(2, 1, 83_333, 7500)),
        HostStep::hdmi_wait_cond(
            "wait_mjpg_ring",
            WaitCond::new(move |c, _| (c.x[0x1F00] & 0x0C) != 0 && c.x[vrun_addr] == 1),
            1_200_000,
        ),
        HostStep::snapshot("mjpg_ring"),
        step_uvc_set("xu14_1", 14, 4, 0, &[1]),
        HostStep::hdmi_wait_cond(
            "wait_frz1",
            WaitCond::new(|c, _| (c.x[0xF862] & 0x08) == 0x08),
            1_500_000,
        ),
        HostStep::snapshot("mjpg_frz1"),
        step_uvc_set("xu14_0", 14, 4, 0, &[0]),
        HostStep::hdmi_wait_cond(
            "wait_frz0",
            WaitCond::new(|c, _| (c.x[0xF862] & 0x08) == 0),
            1_000_000,
        ),
        HostStep::snapshot("mjpg_frz0"),
    ]);
    script_1.extend(hid_a0_steps("ll1", hid_if, 22, 1));
    script_1.extend([
        step_uvc_set("c_yuy2_30", 2, 0, 1, &make_vs_probe_q(1, 1, 333_333, 0)),
        HostStep::hdmi_wait_cond(
            "wait_gl_2to1",
            WaitCond::new(move |c, _| c.x[0x1F00] == 0x02 && c.x[vrun_addr] == 1),
            1_200_000,
        ),
        HostStep::wait(100_000),
        HostStep::snapshot("gl_2to1"),
    ]);
    script_1.extend(hid_a0_steps("ll0", hid_if, 22, 0));

    let mut opts1 = ProfileOptions::v3(4);
    opts1.max_insns = Some(35_000_000);
    let res1 = run_profile(code, flash_bytes, script_1, opts1)?;
    for ptag in ["pll5_a", "pll5_b"] {
        let xp = &res1.snapshot(ptag)?.x[..];
        ensure(
            (xp[0xF00E] & 0x20) == 0x20 && (xp[0xD256] & 0x07) == 0x07,
            format!(
                "{target}/{ptag}: pll_s_fixed_5 mismatch F00E=0x{:02X} D256=0x{:02X}",
                xp[0xF00E], xp[0xD256]
            ),
        )?;
    }
    ensure(
        (res1.snapshot("pll5_off")?.x[0xF00E] & 0x20) == 0,
        format!("{target}: pll_s_enable(5,0) did not clear 0xF00E[5]"),
    )?;
    let sw0 = res1.snapshot("wdog_0")?;
    let sw1 = res1.snapshot("wdog_1")?;
    ensure(
        sw0.x[0x1F00] == 0x20 && sw1.m4_f620_strobes == sw0.m4_f620_strobes,
        format!(
            "{target}: watchdog strobed 0xF620 in 0x20 bypass: {} -> {}",
            sw0.m4_f620_strobes, sw1.m4_f620_strobes
        ),
    )?;
    ensure(
        res1.snapshot("rgb_lim_on")?.x[0x1F00] == 0x02
            && res1.snapshot("rgb_lim_auto")?.x[0x1F00] == 0x20,
        format!(
            "{target}: rgb_limit=on/auto RGB24 PATH_MODE mismatch: on=0x{:02X} auto=0x{:02X}",
            res1.snapshot("rgb_lim_on")?.x[0x1F00],
            res1.snapshot("rgb_lim_auto")?.x[0x1F00]
        ),
    )?;
    let xm_ring = &res1.snapshot("mjpg_ring")?.x[..];
    let xm_f1 = &res1.snapshot("mjpg_frz1")?.x[..];
    let xm_f0 = &res1.snapshot("mjpg_frz0")?.x[..];
    ensure(
        (xm_ring[0x1F00] & 0x0C) != 0
            && (xm_f1[0x1F00] & 0x0C) == 0x04
            && (xm_f1[0xF862] & 0x08) == 0x08
            && (xm_f1[0xF582] & 0x08) == 0x08
            && (xm_f0[0xF862] & 0x08) == 0
            && (xm_f0[0xF582] & 0x08) == 0,
        format!(
            "{target}: ring MJPEG 0xF862[3] freeze mismatch: pm=0x{:02X} pm_f1=0x{:02X} f1={:02X}/{:02X} f0={:02X}/{:02X}",
            xm_ring[0x1F00],
            xm_f1[0x1F00],
            xm_f1[0xF862],
            xm_f1[0xF582],
            xm_f0[0xF862],
            xm_f0[0xF582]
        ),
    )?;
    let xgl = &res1.snapshot("gl_2to1")?.x[..];
    let pll3_gl = decode_s_pll3_10k(xgl);
    let vt_gl = r16(xgl, 0xF63A);
    ensure(
        xgl[0x1F00] == 0x02
            && (xgl[0xF58E] & 0x22) == 0x22
            && (1115..=1135).contains(&vt_gl)
            && (pll3_gl - 7425).abs() <= 10,
        format!(
            "{target}: V3 2:1 genlock (60->30) mismatch: pm=0x{:02X} F58E=0x{:02X} vt={vt_gl} pll3={pll3_gl}",
            xgl[0x1F00], xgl[0xF58E]
        ),
    )?;

    // 2. V3 aspect_mode (1 aspect & 2 native) across YUY2, NV12, MJPEG-buf, high-fps MJPEG, RGB24, and zeroing/toggles.
    let mut script_asp = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::ep7_in(500_000),
        HostStep::hdmi_mode("480p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_480p", is_locked.clone(), 3_000_000),
    ];
    script_asp.extend(hid_a0_steps("asp1", hid_if, 19, 1));
    script_asp.extend([
        HostStep::snapshot("pre_yuy2"),
        step_uvc_set("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::wait(250_000),
        HostStep::snapshot("asp_yuy2"),
        step_uvc_set("c_nv12", 2, 0, 1, &make_vs_probe_q(3, 1, 166_666, 0)),
        HostStep::wait(250_000),
        HostStep::snapshot("asp_nv12"),
        step_uvc_set("c_mjpg_buf", 2, 0, 1, &make_vs_probe_q(2, 1, 166_666, 7500)),
        HostStep::wait(250_000),
        HostStep::snapshot("asp_mjpg_buf"),
        step_uvc_set("c_mjpg_120", 2, 0, 1, &make_vs_probe_q(2, 1, 83_333, 7500)),
        HostStep::wait(250_000),
        HostStep::snapshot("asp_mjpg_120"),
        step_uvc_set("c_rgb_box", 2, 0, 1, &make_vs_probe_q(4, 1, 333_333, 0)),
        HostStep::wait(250_000),
        HostStep::snapshot("asp_rgb_box"),
    ]);
    script_asp.extend(hid_a0_steps("asp_rgblim2", hid_if, 21, 2));
    script_asp.extend([
        HostStep::hdmi_wait_cond(
            "wait_rgb_lim_fill",
            WaitCond::new(move |c, m| {
                c.x[vrun_addr] == 1
                    && c.x[0xF135] == 0x09
                    && m.sdram_fills.last().is_some_and(|f| f.word == 0x8010_8010)
            }),
            4_000_000,
        ),
        HostStep::snapshot("asp_rgb_lim"),
    ]);
    script_asp.extend(hid_a0_steps("asp_rgblim0", hid_if, 21, 0));
    script_asp.extend(hid_a0_steps("asp2", hid_if, 19, 2));
    script_asp.extend([
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_1080", is_unplugged.clone(), 4_000_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_1080", is_locked.clone(), 3_000_000),
        step_uvc_set("c_rgb_60", 2, 0, 1, &make_vs_probe_q(4, 1, 166_666, 0)),
        HostStep::wait(250_000),
        HostStep::snapshot("asp_rgb_1to1"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_480b", is_unplugged.clone(), 4_000_000),
        HostStep::hdmi_mode("480p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_480b", is_locked.clone(), 3_000_000),
        step_uvc_set("c_yuy2_b", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::hdmi_wait_cond(
            "wait_yuy2_native",
            WaitCond::new(|c, _| c.x[0x1F00] == 0x02 && (c.x[0xFCB9] & 0x01) == 0),
            4_000_000,
        ),
        HostStep::snapshot("asp_yuy2_native"),
    ]);
    script_asp.extend(hid_a0_steps("asp1_b", hid_if, 19, 1));
    script_asp.extend([
        HostStep::hdmi_wait_cond(
            "wait_rebox",
            WaitCond::new(|c, _| c.x[0xF59C..0xF5A0] != [0; 4]),
            1_000_000,
        ),
        HostStep::snapshot("asp_yuy2_rebox"),
    ]);
    script_asp.extend(hid_a0_steps("asp0", hid_if, 19, 0));
    script_asp.extend([
        HostStep::hdmi_wait_cond(
            "wait_stretch",
            WaitCond::new(|c, _| c.x[0xF59C..0xF5A0] == [0; 4] && c.x[0xFE9C..0xFEA0] == [0; 4]),
            1_000_000,
        ),
        HostStep::snapshot("asp_stretch"),
    ]);
    script_asp.extend(hid_a0_steps("asp1_c", hid_if, 19, 1));
    script_asp.push(HostStep::hdmi_wait_cond(
        "wait_asp1_c",
        WaitCond::new(|c, _| c.x[0xF59C..0xF5A0] != [0; 4]),
        1_000_000,
    ));
    script_asp.extend(hid_a0_steps("raw1", hid_if, 1, 1));
    script_asp.extend([
        HostStep::hdmi_wait_cond(
            "wait_raw_on",
            WaitCond::new(|c, _| c.x[0xF59C..0xF5A0] == [0; 4] && c.x[0xFE9C..0xFEA0] == [0; 4]),
            1_000_000,
        ),
        HostStep::snapshot("asp_raw_on"),
    ]);
    script_asp.extend(hid_a0_steps("raw0", hid_if, 1, 0));
    script_asp.extend([
        HostStep::hdmi_wait_cond(
            "wait_raw_off",
            WaitCond::new(|c, _| c.x[0x1F00] == 0x02 && c.x[0xF59C..0xF5A0] != [0; 4]),
            1_000_000,
        ),
        HostStep::snapshot("asp_raw_off"),
    ]);
    let m_480i = crate::fixtures::hdmi_mode("480p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 480p60_rgb".into()))?
        .with_overrides(
            true,
            &[
                (0xE09C, 0x0002_120B),
                (0xE148, 24405u32 << 16),
                (0xE14C, 858u32 << 16),
                (0xE15C, 720),
                (0xE168, 240),
                (0xE170, 262),
                (0xE180, 0x0000_110F),
                (0xE184, (138u32 << 16) | 720),
                (0xE188, (62u32 << 16) | 19),
                (0xE18C, (22u32 << 16) | 240),
                (0xE190, (3u32 << 16) | 4),
                (0xE194, 15),
                (0xE198, (138u32 << 16) | 720),
                (0xE19C, (62u32 << 16) | 19),
                (0xE3A4, (6u32 << 24) | 0x0008_A800),
            ],
        );
    script_asp.extend(hid_a0_steps("asp2_ilace", hid_if, 19, 2));
    script_asp.extend([
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_480i", is_unplugged.clone(), 4_000_000),
        HostStep::hdmi_raw_mode("720x480i60", m_480i),
        HostStep::hdmi_wait_cond("lock_480i", is_locked, 3_000_000),
        HostStep::hdmi_wait_cond(
            "wait_480i_native",
            WaitCond::new(move |c, _| {
                c.x[vrun_addr] == 1 && (c.x[0xFCB9] & 0x01) == 0 && r16(&*c.x, 0xF616) == 240
            }),
            4_000_000,
        ),
        HostStep::snapshot("asp_480i_native"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_end", is_unplugged, 4_000_000),
        HostStep::wait(80_000),
        HostStep::snapshot("asp_nosig"),
    ]);

    let mut opts2 = ProfileOptions::v3(4);
    opts2.max_insns = Some(50_000_000);
    let res2 = run_profile(code, flash_bytes, script_asp, opts2)?;
    let fills_between = |a: &str, b: &str| -> Result<&[crate::periph::SdramFillRec], EmuError> {
        let sa = res2.snapshot(a)?;
        let sb = res2.snapshot(b)?;
        Ok(&sb.sdram_fills[sa.sdram_fills.len()..])
    };
    let rd_ofs_zero = |x: &[u8]| x[0xF59C..0xF5A0] == [0; 4] && x[0xFE9C..0xFEA0] == [0; 4];

    // Table-driven mode expectations (mode_tag, prev_tag, exp_pm, exp_y_nz, exp_uv_nz, exp_fill_word)
    for (tag, prev, exp_pm_mask, exp_pm_val, y_nz, uv_nz, exp_word) in [
        (
            "asp_yuy2",
            "pre_yuy2",
            0xFFu8,
            0x02u8,
            true,
            false,
            Some(0x8010_8010u32),
        ),
        (
            "asp_nv12",
            "asp_yuy2",
            0xFF,
            0x10,
            true,
            true,
            Some(0x1010_1010),
        ),
        (
            "asp_mjpg_buf",
            "asp_nv12",
            0xFF,
            0x02,
            true,
            false,
            Some(0x8010_8010),
        ),
        (
            "asp_mjpg_120",
            "asp_mjpg_buf",
            0xFF,
            0x01,
            false,
            false,
            None,
        ),
        (
            "asp_rgb_box",
            "asp_mjpg_120",
            0xFF,
            0x02,
            true,
            false,
            Some(0x8010_8010),
        ),
        (
            "asp_rgb_lim",
            "asp_rgb_box",
            0xFF,
            0x02,
            true,
            false,
            Some(0x8010_8010),
        ),
        (
            "asp_rgb_1to1",
            "asp_rgb_lim",
            0xFF,
            0x20,
            false,
            false,
            None,
        ),
        (
            "asp_yuy2_native",
            "asp_rgb_1to1",
            0xFF,
            0x02,
            false,
            false,
            Some(0x8010_8010),
        ),
    ] {
        let x = &res2.snapshot(tag)?.x[..];
        ensure(
            (x[0x1F00] & exp_pm_mask) == exp_pm_val,
            format!(
                "{target}/{tag}: PATH_MODE=0x{:02X} (mask 0x{exp_pm_mask:02X} != 0x{exp_pm_val:02X})",
                x[0x1F00]
            ),
        )?;
        ensure(
            (x[0xF59C..0xF5A0] != [0; 4]) == y_nz && (x[0xFE9C..0xFEA0] != [0; 4]) == uv_nz,
            format!(
                "{target}/{tag}: rd_ofs mismatch F59C={:02X?} FE9C={:02X?}",
                &x[0xF59C..0xF5A0],
                &x[0xFE9C..0xFEA0]
            ),
        )?;
        if let Some(w) = exp_word {
            let delta = fills_between(prev, tag)?;
            ensure(
                delta.iter().any(|f| f.word == w),
                format!("{target}/{tag}: missing SDRAM fill word 0x{w:08X} in {delta:?}"),
            )?;
        }
    }

    // YUY2 wrap tail fill verification & full-range WIN1_END (0x1FFFFF) for wrapped borders.
    let y_fills = fills_between("pre_yuy2", "asp_yuy2")?;
    ensure(
        y_fills
            .iter()
            .any(|f| f.base + f.cnt == 0x20_0000 && f.cnt < 0x10_0000),
        format!("{target}/asp_yuy2: missing small wrap-tail Fill DMA: {y_fills:?}"),
    )?;
    for ptag in ["asp_yuy2", "asp_mjpg_buf", "asp_rgb_box", "asp_yuy2_native"] {
        let xp = &res2.snapshot(ptag)?.x[..];
        let win1_end = r24(xp, 0xF584);
        ensure(
            win1_end == 0x1F_FFFF,
            format!("{target}/{ptag}: PM=0x02 aspect WIN1_END=0x{win1_end:06X} != 0x1FFFFF"),
        )?;
    }

    let x_nv = &res2.snapshot("asp_nv12")?.x[..];
    let win1_end_y = r24(x_nv, 0xF584);
    let uv_start = r24(x_nv, 0xFE91);
    let uv_end = r24(x_nv, 0xFE84);
    ensure(
        x_nv[0xF5BF] == 0x00 && win1_end_y < uv_start && uv_end >= uv_start,
        format!(
            "{target}/asp_nv12: NV12 window overlap/dual mismatch: F5BF=0x{:02X} end_y=0x{win1_end_y:06X} uv=0x{uv_start:06X}..0x{uv_end:06X}",
            x_nv[0xF5BF]
        ),
    )?;
    let nv_fills = fills_between("asp_yuy2", "asp_nv12")?;
    let nv_y_fills: Vec<_> = nv_fills.iter().filter(|f| f.word == 0x1010_1010).collect();
    let nv_uv_fills: Vec<_> = nv_fills.iter().filter(|f| f.word == 0x8080_8080).collect();
    ensure(
        !nv_y_fills.is_empty() && !nv_uv_fills.is_empty(),
        format!("{target}/asp_nv12: missing Y/UV fills: {nv_fills:?}"),
    )?;
    for yf in &nv_y_fills {
        for uvf in &nv_uv_fills {
            let y_hi = yf.base + yf.cnt;
            let uv_hi = uvf.base + uvf.cnt;
            ensure(
                y_hi <= uvf.base || uv_hi <= yf.base,
                format!("{target}/asp_nv12: overlapping Y ({yf:?}) and UV ({uvf:?}) Fill DMA"),
            )?;
        }
    }

    // Zeroing & live toggle checks.
    ensure(
        res2.snapshot("asp_yuy2_rebox")?.x[0xF59C..0xF5A0] != [0; 4]
            && res2.snapshot("asp_raw_off")?.x[0x1F00] == 0x02
            && res2.snapshot("asp_raw_off")?.x[0xF59C..0xF5A0] != [0; 4],
        format!("{target}: rebox/raw_off did not re-enable aspect offsets"),
    )?;
    for ztag in ["asp_stretch", "asp_raw_on", "asp_nosig"] {
        let xz = &res2.snapshot(ztag)?.x[..];
        ensure(
            rd_ofs_zero(xz),
            format!(
                "{target}/{ztag}: non-zero rd_ofs F59C={:02X?} FE9C={:02X?}",
                &xz[0xF59C..0xF5A0],
                &xz[0xFE9C..0xFEA0]
            ),
        )?;
    }

    let x480i = &res2.snapshot("asp_480i_native")?.x[..];
    ensure(
        x480i[0x1F00] == 0x02
            && r16(x480i, 0xF616) == 240
            && r16(x480i, 0xF626) == 540
            && r16(x480i, 0xF628) == 1080,
        format!(
            "{target}/asp_480i_native: interlaced native 1:1 scaler mismatch: pm=0x{:02X} sc1_h={} sc2_in_h={} sc2_out_h={}",
            x480i[0x1F00],
            r16(x480i, 0xF616),
            r16(x480i, 0xF626),
            r16(x480i, 0xF628)
        ),
    )?;

    println!(
        "PASS M5 Check 15 ({target} M5b V3 regressions): pll5_fixed=OK, wdog_0x20_gate=OK, rgb_limit_bypass=OK, 0xF862_freeze=OK, 2to1_genlock=OK, aspect_mode(YUY2/NV12/MJPEG/highfps/RGB24/480i_native/zeroing)=OK"
    );
    Ok(())
}

pub fn run(args: &M5Args) -> Result<(), EmuError> {
    let code = fs::read(&args.code).map_err(|source| EmuError::IoPath {
        path: args.code.clone(),
        source,
    })?;
    ensure(
        code.len() == 98_304,
        format!("expected 98304 B banked code, got {}", code.len()),
    )?;
    let syms = parse_map_symbols_file(&args.map)?;
    let flash_bytes = fs::read(&args.bin).map_err(|source| EmuError::IoPath {
        path: args.bin.clone(),
        source,
    })?;
    let fw_dir = args.fw_dir.as_deref();
    let target = args.target.as_str();

    let var = detect_m5_variant(&code, &syms);

    std::thread::scope(|s| -> Result<(), EmuError> {
        let h4 = s.spawn(|| check4_xcheck_banked(&args.code, target));
        let rest_res = (|| -> Result<(), EmuError> {
            check1_host_s_17_of_17(&code, &flash_bytes, target, var)?;
            check2_boot_descriptors_and_hid_speeds(&code, &flash_bytes, target, fw_dir, var)?;
            check3_hid_safety_and_v3_commands(&code, &flash_bytes, target, var.hid_if)?;
            check5_trampoline_irq_stress(&code, &flash_bytes, &syms, target)?;
            check6_video_scaler_mjpeg_nv12_rgb24(&code, &flash_bytes, &syms, target)?;
            check6b_highres_highfps_modes(&code, &flash_bytes, &syms, target)?;
            check7_uac_3alts_and_tx_or_isolation(&code, &flash_bytes, &syms, target)?;
            check8_nosig_hold_stream(&code, &flash_bytes, &syms, target)?;
            check9_recovery_isolation(&code, &flash_bytes, target, var.hid_if)?;
            check10_stuck_pll_ea0_bound(&code, &flash_bytes, &syms, target)?;

            if let Some(mscf_off) = find_mscf_in_home(&code) {
                if (code[mscf_off + 7] & 0x40) != 0 {
                    check11_osd_v3b_splash(
                        &code,
                        &args.bin,
                        &syms,
                        target,
                        args.no_ms213x,
                        fw_dir,
                    )?;
                }
            }

            check12_s_bringup_regressions(&code, &flash_bytes, &syms, target)?;
            check13_m1_m2_regressions(&code, &flash_bytes, &syms, target)?;
            check14_open_ms2130_issue26_720p_dvi_1080p50(&code, &flash_bytes, &syms, target)?;
            check15_v3_aspect_and_m5b_regressions(&code, &flash_bytes, &syms, target, var.hid_if)?;
            Ok(())
        })();

        let lines4 = h4
            .join()
            .map_err(|_| EmuError::Assertion("check4 thread panicked".into()))??;
        for line in lines4 {
            println!("{line}");
        }
        rest_res
    })?;

    println!("PASS S-series emulator suite ({target})");
    Ok(())
}
