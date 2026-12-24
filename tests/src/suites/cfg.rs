// SPDX-License-Identifier: GPL-2.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::fwtool::map::parse_map_symbols_file;
use clap::Args;
use ms213xtool::proto::cfg::{
    V3_BANK0_MIRROR_DST, V3_COMMON_MIRROR_SRC, V3_MIRROR_LEN, crc16_ccitt_false,
    find_mscf_magic_positions,
};
use ms213xtool::proto::image::{
    HEADER_LEN, MagicClass, V3_BANKED_CODE_LEN, compute_header_sum, sum16,
};
use ms213xtool::proto::{
    TelemetryExt, TelemetryMirror, XRAM_TELEMETRY_BASE, XRAM_TELEMETRY_EXT_BASE,
    XRAM_TELEMETRY_EXT_LEN, XRAM_TELEMETRY_LEN, decode_telemetry_ext, decode_telemetry_mirror,
};

use crate::EmuError;
use crate::fixtures::{
    CFG_DESC_RECOVERY_SS, HdmiModeSpec, build_dirty_hdmi20_edid_256, expected_qtab_raster_row,
    expected_qtab_row, gd, get_le32, hdmi_mode, hid_get, hid_set, make_flash_with_serial,
    make_vs_probe, make_vs_probe_q, parse_tlv, r16, r16_be, set_if_req, utf16_desc, uvc_get,
    uvc_set,
};
use crate::periph::{ChipModelConfig, CodecI2cConfig, HostStep, StepOutcome, WaitCond};
use crate::runner::{
    ProfileOptions, ProfileResult, run_flash_profile, run_profile, run_profile_with_hook,
};

#[derive(Debug, Clone, Args)]
pub struct CfgArgs {
    #[arg(long)]
    pub v3: bool,
    #[arg(long, value_parser = ["ms2130", "ms2131", "ms2130s", "ms2131s"])]
    pub target: String,
    pub code: PathBuf,
    pub map: PathBuf,
    pub bin: PathBuf,
}

const PU_SELECTORS: [u8; 4] = [0x02, 0x03, 0x06, 0x07];
const UVC_XU_GUID: &[u8; 16] = b"MS213XCFGXU00001";
const UVC_XU_ENTITY: u8 = 4;
const UVC_XU_KEY_OFS: [usize; 8] = [0, 1, 2, 3, 5, 6, 19, 20];

fn target_id(target: &str) -> Result<u8, EmuError> {
    match target {
        "ms2130" => Ok(0x30),
        "ms2131" => Ok(0x31),
        "ms2130s" => Ok(0x32),
        "ms2131s" => Ok(0x33),
        other => Err(EmuError::Assertion(format!("unknown target '{other}'"))),
    }
}

fn sym_u16(syms: &BTreeMap<String, u32>, name: &str) -> Result<usize, EmuError> {
    syms.get(name)
        .map(|&v| (v & 0xFFFF) as usize)
        .ok_or_else(|| EmuError::Assertion(format!("missing symbol '{name}' in .map")))
}

fn hex_str(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for &byte in b {
        use std::fmt::Write as _;
        let _ = write!(s, "{byte:02x}");
    }
    s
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

fn verify_container_checksums(bin_bytes: &[u8], v3: bool) -> Result<(), EmuError> {
    if bin_bytes.len() < HEADER_LEN + 4 || &bin_bytes[0..2] != b"\x3C\xC3" {
        return Err(EmuError::Assertion("bad container magic/length".into()));
    }
    let code_len_field = usize::from(r16_be(bin_bytes, 2));
    let code_len = if v3 {
        if code_len_field != 0x8000 {
            return Err(EmuError::Assertion(format!(
                "V3 code_len_field=0x{code_len_field:04X}, want 0x8000"
            )));
        }
        V3_BANKED_CODE_LEN
    } else {
        code_len_field
    };
    let base_len = HEADER_LEN + code_len + 4;
    if v3 && bin_bytes.len() == 0x1_C800 {
        if !bin_bytes[base_len..0x1_A000].iter().all(|&b| b == 0xFF)
            || !bin_bytes[0x1_C71A..0x1_C800].iter().all(|&b| b == 0xFF)
        {
            return Err(EmuError::Assertion(
                "V3b OSD padding bytes are not 0xFF".into(),
            ));
        }
    } else if bin_bytes.len() != base_len {
        return Err(EmuError::Assertion(format!(
            "container len {} != expected {base_len}",
            bin_bytes.len()
        )));
    }

    let hdr: &[u8; HEADER_LEN] = bin_bytes[..HEADER_LEN].try_into().expect("48-byte header");
    let code = &bin_bytes[HEADER_LEN..HEADER_LEN + code_len];
    if v3
        && code[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
            != code[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]
    {
        return Err(EmuError::Assertion("V3 B0 mirror out of sync".into()));
    }
    let stored_hsum = r16_be(bin_bytes, HEADER_LEN + code_len);
    let stored_csum = r16_be(bin_bytes, HEADER_LEN + code_len + 2);
    let calc_hsum = compute_header_sum(MagicClass::SpiFlash3cC3, hdr);
    let calc_csum = sum16(code);
    if stored_hsum != calc_hsum {
        return Err(EmuError::Assertion(format!(
            "hsum mismatch: 0x{stored_hsum:04X} != 0x{calc_hsum:04X}"
        )));
    }
    if stored_csum != calc_csum {
        return Err(EmuError::Assertion(format!(
            "csum mismatch: 0x{stored_csum:04X} != 0x{calc_csum:04X}"
        )));
    }
    Ok(())
}

fn repack_container_checksums(bin_buf: &mut [u8], v3: bool) {
    let code_len = if v3 {
        V3_BANKED_CODE_LEN
    } else {
        usize::from(r16_be(bin_buf, 2))
    };
    if v3 {
        let mut tmp = [0u8; V3_MIRROR_LEN];
        tmp.copy_from_slice(
            &bin_buf[HEADER_LEN + V3_COMMON_MIRROR_SRC
                ..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
        );
        bin_buf[HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
            .copy_from_slice(&tmp);
    }
    let hdr_arr: &[u8; HEADER_LEN] = bin_buf[..HEADER_LEN].try_into().expect("48-byte header");
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, hdr_arr);
    let csum = sum16(&bin_buf[HEADER_LEN..HEADER_LEN + code_len]);
    let tr = HEADER_LEN + code_len;
    bin_buf[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    bin_buf[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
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
                "{name}: bad numbered HID reply {}",
                hex_str(raw)
            )));
        }
        Ok(&raw[1..])
    } else {
        if raw.len() != 8 {
            return Err(EmuError::Assertion(format!(
                "{name}: bad unnumbered HID reply {}",
                hex_str(raw)
            )));
        }
        Ok(raw)
    }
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

fn normal_hid_if(syms: &BTreeMap<String, u32>) -> u8 {
    if syms.contains_key("_alt_aud_out") {
        5
    } else {
        4
    }
}

fn run_emu(
    code: &[u8],
    flash_bytes: &[u8],
    script: Vec<HostStep>,
    v3: bool,
    speed: u8,
    p2_pin_mask: u8,
    max_insns: u64,
) -> Result<ProfileResult, EmuError> {
    let mut cfg = if v3 {
        ChipModelConfig::v3(speed)
    } else {
        ChipModelConfig::v2(speed)
    };
    cfg.p2_pin_mask = p2_pin_mask;
    cfg.track_sfr_writes = true;
    let opts = ProfileOptions {
        cfg,
        max_insns: Some(max_insns),
        x3f02_canary: v3,
        ..ProfileOptions::default()
    };
    run_profile(code, flash_bytes, script, opts)
}

fn check_cfg_apply_ea0_static(map_path: &Path) -> Result<usize, EmuError> {
    let asm_path = super::variant_sibling(map_path, "cfg.asm");
    let text = fs::read_to_string(&asm_path).map_err(|source| EmuError::IoPath {
        path: asm_path.clone(),
        source,
    })?;
    let mut in_fn = false;
    let mut in_ea0 = false;
    let mut cur = 0usize;
    let mut max_insns = 0usize;
    let mut sections = 0usize;

    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("_cfg_apply_pending:") {
            in_fn = true;
            continue;
        }
        if in_fn {
            let is_new_fn = line.starts_with('_')
                && line.contains(':')
                && line
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_');
            let is_area =
                line == ".area" || line.starts_with(".area ") || line.starts_with(".area\t");
            if is_new_fn || is_area {
                break;
            }
        }
        if !in_fn {
            continue;
        }
        if line.starts_with('.') {
            continue;
        }
        if let Some(lbl) = line.strip_suffix(':') {
            if !lbl.is_empty()
                && lbl
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
            {
                continue;
            }
        }
        let mut parts = line.split_whitespace();
        let op = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("");
        if op == "clr" && arg == "_EA" {
            in_ea0 = true;
            cur = 0;
            sections += 1;
            continue;
        }
        if op == "setb" && arg == "_EA" {
            if in_ea0 {
                max_insns = max_insns.max(cur);
                in_ea0 = false;
            }
            continue;
        }
        if in_ea0 {
            cur += 1;
        }
    }

    if in_ea0 {
        return Err(EmuError::Assertion(
            "unclosed clr _EA in _cfg_apply_pending".into(),
        ));
    }
    if sections == 0 {
        return Err(EmuError::Assertion(
            "no EA=0 section found in _cfg_apply_pending".into(),
        ));
    }
    if max_insns > 48 {
        return Err(EmuError::Assertion(format!(
            "_cfg_apply_pending EA=0 section is {max_insns} insns (> 48)"
        )));
    }
    Ok(max_insns)
}

fn read_24b_body(res: &ProfileResult, prefix: &str, numbered: bool) -> Result<[u8; 24], EmuError> {
    let mut out = [0u8; 24];
    for ofs in (0..24usize).step_by(4) {
        let rep = hid_cfg_reply(res, &format!("{prefix}_{ofs}"), numbered)?;
        if rep[0] != 0xA0 || usize::from(rep[2]) != ofs || rep[7] != 0 {
            return Err(EmuError::Assertion(format!(
                "{prefix}_{ofs}: {}",
                hex_str(rep)
            )));
        }
        out[ofs..ofs + 4].copy_from_slice(&rep[3..7]);
    }
    Ok(out)
}

fn check_offline_patch_and_fallback(
    bin_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<(Vec<u8>, u8, u8), EmuError> {
    verify_container_checksums(bin_bytes, v3)?;
    let code_len = if v3 {
        V3_BANKED_CODE_LEN
    } else {
        usize::from(r16_be(bin_bytes, 2))
    };
    let orig_code = &bin_bytes[HEADER_LEN..HEADER_LEN + code_len];
    let mscf_off = find_mscf(orig_code, v3)?;
    let orig_blob = &orig_code[mscf_off..mscf_off + 48];

    let exp_tid = target_id(target)?;
    if orig_blob[4] != 1 || orig_blob[5] != 48 || orig_blob[6] != exp_tid {
        return Err(EmuError::Assertion(format!(
            "unexpected MSCF header bytes: {:02X?}",
            &orig_blob[4..8]
        )));
    }
    let cap_flags = orig_blob[7];
    let exp_ver = [
        env!("CARGO_PKG_VERSION_MAJOR").parse::<u8>().unwrap(),
        env!("CARGO_PKG_VERSION_MINOR").parse::<u8>().unwrap(),
        env!("CARGO_PKG_VERSION_PATCH").parse::<u8>().unwrap(),
    ];
    if orig_blob[8..11] != exp_ver || orig_blob[11] != 22 {
        return Err(EmuError::Assertion(format!(
            "unexpected MSCF fw_ver/policy_ofs: {:?}/{} (expected {:?}/22)",
            &orig_blob[8..11],
            orig_blob[11],
            exp_ver
        )));
    }
    let edid_addr = usize::from(r16(orig_blob, 12));
    let edid_len = r16(orig_blob, 14);
    let sym_edid = sym_u16(syms, "_fallback_edid")?;
    if edid_len != 256 || edid_addr != sym_edid {
        return Err(EmuError::Assertion(format!(
            "MSCF edid_addr/len mismatch: 0x{edid_addr:04X}/{edid_len} vs 0x{sym_edid:04X}/256"
        )));
    }
    let orig_crc = r16(orig_blob, 46);
    if orig_crc != crc16_ccitt_false(&orig_blob[..46]) {
        return Err(EmuError::Assertion("original MSCF CRC16 mismatch".into()));
    }

    let has_tx = (cap_flags & 0x01) != 0;
    let has_spdif = (cap_flags & 0x02) != 0;
    if has_tx != matches!(target, "ms2131" | "ms2131s") {
        return Err(EmuError::Assertion(format!(
            "has_tx={has_tx} mismatch for {target}"
        )));
    }
    if !matches!(target, "ms2131" | "ms2131s") && (cap_flags & 0x04) != 0 {
        return Err(EmuError::Assertion(format!(
            "unexpected CAP_EXT_CODEC on {target}"
        )));
    }
    if ((cap_flags & 0x20) != 0) != v3 {
        return Err(EmuError::Assertion(format!(
            "CAP_S_SERIES mismatch on {target}"
        )));
    }
    if (cap_flags & 0x80) == 0 {
        return Err(EmuError::Assertion(format!(
            "CAP_ASPECT_MODE mismatch on {target}: cap_flags=0x{cap_flags:02X}"
        )));
    }

    let mut patched_bin = bin_bytes.to_vec();
    let p_mscf = HEADER_LEN + mscf_off;
    let mut new_body = [0u8; 24];
    new_body[0] = 1; // nosig_mode = hold_stream
    new_body[1] = 3; // raw_bypass_mode = 3
    new_body[2] = 1; // sharpness = 1
    new_body[3] = 2; // mjpeg_q_default = 2 (fixed row 1)
    new_body[4] = 1; // mjpeg_vehc_mode = 1 (stock midpoint)
    new_body[5] = u8::from(has_spdif);
    new_body[6] = u8::from(has_tx); // edid_mode = 1 on TX targets, 0 on TX-less
    new_body[7..11].copy_from_slice(&[60, 40, 55, 45]);
    new_body[11..19].copy_from_slice(b"20260105");
    new_body[19] = 1; // aspect_mode = 1 on both V2 and V3
    new_body[20] = 1; // deinterlace = 1 (bypass)
    new_body[21] = 1; // rgb_limit = 1 (off)
    new_body[22] = 1; // low_latency = 1 (genlock)

    patched_bin[p_mscf + 22..p_mscf + 46].copy_from_slice(&new_body);
    let new_crc = crc16_ccitt_false(&patched_bin[p_mscf..p_mscf + 46]);
    patched_bin[p_mscf + 46..p_mscf + 48].copy_from_slice(&new_crc.to_le_bytes());

    let p_edid = HEADER_LEN + edid_addr;
    let mut edid_mut = patched_bin[p_edid..p_edid + 256].to_vec();
    if edid_mut[102] != b'O' {
        return Err(EmuError::Assertion(format!(
            "unexpected EDID byte 102: 0x{:02X}",
            edid_mut[102]
        )));
    }
    edid_mut[102] = b'P';
    let s0: u8 = edid_mut[..127]
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b));
    edid_mut[127] = 0u8.wrapping_sub(s0);
    if edid_mut[..128].iter().fold(0u8, |a, &b| a.wrapping_add(b)) != 0
        || edid_mut[128..256]
            .iter()
            .fold(0u8, |a, &b| a.wrapping_add(b))
            != 0
    {
        return Err(EmuError::Assertion("mutated EDID checksum invalid".into()));
    }
    patched_bin[p_edid..p_edid + 256].copy_from_slice(&edid_mut);

    repack_container_checksums(&mut patched_bin, v3);
    verify_container_checksums(&patched_bin, v3)?;
    if v3
        && bin_bytes.len() == 0x1_C800
        && patched_bin[0x1_8034..0x1_C800] != bin_bytes[0x1_8034..0x1_C800]
    {
        return Err(EmuError::Assertion(
            "V3b OSD tail 0x18034..0x1C7FF altered by offline patch".into(),
        ));
    }

    let patched_code = patched_bin[HEADER_LEN..HEADER_LEN + code_len].to_vec();
    let flash_bytes = make_flash_with_serial(v3);
    let numbered = v3;
    let hid_if = normal_hid_if(syms);
    let vehc_base: usize = if v3 { 0xFC80 } else { 0xF6B0 };
    let iso_ctl: usize = if v3 { 0xF720 } else { 0xF120 };
    let iso_pkt: usize = if v3 { 0xF72A } else { 0xF12A };

    let mut script_ss = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(80_000),
    ];
    if has_tx {
        script_ss.push(HostStep::sink_hpd(
            true,
            Some(build_dirty_hdmi20_edid_256()),
        ));
        script_ss.push(HostStep::wait(250_000));
    }
    script_ss.push(HostStep::snapshot("boot_patched"));
    script_ss.extend(hid_cfg_steps(
        "info",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    for ofs in (0..24u8).step_by(4) {
        script_ss.extend(hid_cfg_steps(
            &format!("live_{ofs}"),
            [0xA0, 0x01, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script_ss.extend(hid_cfg_steps(
            &format!("def_{ofs}"),
            [0xA0, 0x02, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    for (idx, &sel) in PU_SELECTORS.iter().enumerate() {
        script_ss.push(HostStep::control_in(
            format!("pu_def_{idx}"),
            uvc_get(0x87, sel, 2, 0, 2, 0),
        ));
        script_ss.push(HostStep::control_in(
            format!("pu_cur_{idx}"),
            uvc_get(0x81, sel, 2, 0, 2, 0),
        ));
    }

    script_ss.extend(hid_cfg_steps(
        "raw0",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script_ss.push(HostStep::wait(40_000));
    script_ss.push(HostStep::snapshot("after_raw0"));

    script_ss.extend(hid_cfg_steps(
        "nosig0",
        [0xA0, 0x03, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    for k in 7..=10u8 {
        script_ss.extend(hid_cfg_steps(
            &format!("pu50_{k}"),
            [0xA0, 0x03, k, 50, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    script_ss.push(HostStep::wait(60_000));
    script_ss.push(uvc_set_step(
        "c_mjpg",
        2,
        0,
        1,
        &make_vs_probe_q(2, 1, 166_666, 0),
    ));
    script_ss.push(HostStep::ep7_in(500_000));
    script_ss.push(HostStep::wait(150_000));
    script_ss.push(HostStep::snapshot("mjpg_stock_vehc"));

    let res = run_emu(
        &patched_code,
        &flash_bytes,
        script_ss,
        v3,
        4,
        0xFF,
        16_000_000,
    )?;
    if res.first_bytes("str3")? != utf16_desc("20260105").as_slice() {
        return Err(EmuError::Assertion("SS serial_override mismatch".into()));
    }
    let info = hid_cfg_reply(&res, "info", numbered)?;
    let exp_info = [0xA0, 0x80, 1, exp_tid, cap_flags, 0, exp_ver[0], exp_ver[1]];
    if info != exp_info {
        return Err(EmuError::Assertion(format!(
            "patched GET_INFO={}",
            hex_str(info)
        )));
    }
    if read_24b_body(&res, "live", numbered)? != new_body {
        return Err(EmuError::Assertion("patched GET_LIVE mismatch".into()));
    }
    if read_24b_body(&res, "def", numbered)? != new_body {
        return Err(EmuError::Assertion("patched GET_DEFAULT mismatch".into()));
    }

    for (idx, exp_val) in [60u16, 40, 55, 45].into_iter().enumerate() {
        let got_def = r16(res.first_bytes(&format!("pu_def_{idx}"))?, 0);
        let got_cur = r16(res.first_bytes(&format!("pu_cur_{idx}"))?, 0);
        if got_def != exp_val || got_cur != exp_val {
            return Err(EmuError::Assertion(format!(
                "PU[{idx}] def={got_def} cur={got_cur} want {exp_val}"
            )));
        }
    }

    let snap_boot = res.snapshot("boot_patched")?;
    let xb = &snap_boot.x;
    if xb[sym_u16(syms, "_nosig_mode")?] != 1
        || xb[sym_u16(syms, "_raw_bypass_mode")?] != 3
        || xb[sym_u16(syms, "_mjpeg_qtab_row")?] != 1
    {
        return Err(EmuError::Assertion(
            "patched runtime RAM globals mismatch".into(),
        ));
    }
    if xb[iso_ctl] != 0x80 || xb[iso_pkt] != 0x80 {
        return Err(EmuError::Assertion(format!(
            "patched ISO_CTL/PKT mismatch: 0x{:02X}/0x{:02X}",
            xb[iso_ctl], xb[iso_pkt]
        )));
    }
    let ep7_starts_boot = res
        .model
        .ep7_cmds
        .iter()
        .filter(|c| c.op == 6 && c.ic <= snap_boot.ic)
        .count();
    if ep7_starts_boot != 0 {
        return Err(EmuError::Assertion(format!(
            "patched nosig_mode=1 started EP7 ({ep7_starts_boot})"
        )));
    }
    if xb[vehc_base + 0x0E] != 0x11 || xb[vehc_base + 0x0F] != 0x11 {
        return Err(EmuError::Assertion(
            "patched raw_bypass=3 VEHC bypass bits not set".into(),
        ));
    }
    if !v3 && (xb[0xF600] & 0x80) != 0x80 {
        return Err(EmuError::Assertion(
            "patched raw_bypass=3 did not set 0xF600[7]".into(),
        ));
    }
    if has_spdif && (xb[0xD090] & 0x03) != 0x02 {
        return Err(EmuError::Assertion(
            "patched spdif_out_mode=1 did not enable ASP 0xD090[1:0]=0x02".into(),
        ));
    }

    let qtabs = if v3 {
        &res.model.s_mjpeg_qtabs
    } else {
        &res.model.mjpeg_qtabs
    };
    let exp_q1 = if target == "ms2130s" {
        expected_qtab_raster_row(1)
    } else {
        expected_qtab_row(55)
    };
    if qtabs.first().map(Vec::as_slice) != Some(exp_q1.as_slice()) {
        return Err(EmuError::Assertion(
            "patched mjpeg_q_default=2 did not load row 1 at boot".into(),
        ));
    }
    if res.model.edid_ram.as_slice() != edid_mut.as_slice() {
        return Err(EmuError::Assertion(
            "patched fallback_edid not loaded into EDID RAM".into(),
        ));
    }
    if has_tx {
        if res.model.ddc_bursts != 0 {
            return Err(EmuError::Assertion(format!(
                "patched edid_mode=1 still ran DDC ({} bursts)",
                res.model.ddc_bursts
            )));
        }
        if xb[sym_u16(syms, "_edid_fsm_state")?] != 0 {
            return Err(EmuError::Assertion("edid_fsm_state != 0".into()));
        }
    }

    let xr0 = &res.snapshot("after_raw0")?.x;
    if (xr0[vehc_base] & 0x01) != 0x01
        || xr0[vehc_base + 0x0E] != 0x00
        || xr0[vehc_base + 0x0F] != 0x00
    {
        return Err(EmuError::Assertion(
            "patched sharpness=1 after raw0 mismatch".into(),
        ));
    }

    let xm = &res.snapshot("mjpg_stock_vehc")?.x;
    if xm[vehc_base + 0x10] != 245
        || xm[vehc_base + 0x11] != 148
        || xm[vehc_base + 0x13] != 0
        || xm[vehc_base + 0x12] != 180
        || xm[vehc_base + 0x0E] != 0
        || xm[vehc_base + 0x0F] != 0
        || (xm[vehc_base] & 0x01) != 0
        || xm[sym_u16(syms, "_mjpeg_qtab_row")?] != 1
    {
        return Err(EmuError::Assertion(
            "mjpg_stock_vehc register parity mismatch".into(),
        ));
    }

    let res_hs = run_emu(
        &patched_code,
        &flash_bytes,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        ],
        v3,
        0,
        0xFF,
        6_000_000,
    )?;
    let exp_hs_serial = "20260105";
    if res_hs.first_bytes("str3")? != utf16_desc(exp_hs_serial).as_slice() {
        return Err(EmuError::Assertion(format!(
            "HS serial_override mismatch (want {exp_hs_serial})"
        )));
    }

    let mut bad_bin = patched_bin;
    bad_bin[p_mscf + 46] ^= 0x01;
    repack_container_checksums(&mut bad_bin, v3);
    let bad_code = &bad_bin[HEADER_LEN..HEADER_LEN + code_len];
    let mut script_bad = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    script_bad.extend(hid_cfg_steps(
        "info0",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    for ofs in (0..24u8).step_by(4) {
        script_bad.extend(hid_cfg_steps(
            &format!("live_{ofs}"),
            [0xA0, 0x01, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script_bad.extend(hid_cfg_steps(
            &format!("def_{ofs}"),
            [0xA0, 0x02, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    script_bad.extend(hid_cfg_steps(
        "set0",
        [0xA0, 0x03, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script_bad.extend(hid_cfg_steps(
        "info1",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script_bad.extend(hid_cfg_steps(
        "rst",
        [0xA0, 0x04, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script_bad.extend(hid_cfg_steps(
        "info2",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let res_bad = run_emu(bad_code, &flash_bytes, script_bad, v3, 4, 0xFF, 8_000_000)?;
    let hard_def: [u8; 24] = [
        0, 0, 0, 0, 0, 0, 0, 50, 50, 50, 50, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0,
        0, 0, 0,
    ];
    if hid_cfg_reply(&res_bad, "info0", numbered)?
        != [0xA0, 0x80, 1, exp_tid, cap_flags, 2, exp_ver[0], exp_ver[1]]
        || read_24b_body(&res_bad, "live", numbered)? != hard_def
        || read_24b_body(&res_bad, "def", numbered)? != hard_def
        || hid_cfg_reply(&res_bad, "set0", numbered)? != [0xA0, 0x83, 0, 1, 0, 0, 0, 0]
        || hid_cfg_reply(&res_bad, "info1", numbered)?[5] != 1
        || hid_cfg_reply(&res_bad, "rst", numbered)? != [0xA0, 0x84, 0, 0, 0, 0, 0, 0]
        || hid_cfg_reply(&res_bad, "info2", numbered)?[5] != 2
    {
        return Err(EmuError::Assertion(
            "corrupt MSCF CRC fallback verification failed".into(),
        ));
    }

    Ok((patched_code, exp_tid, cap_flags))
}

#[allow(clippy::too_many_arguments)]
fn check_hid_0xa0_and_recovery(
    code: &[u8],
    patched_code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    exp_tid: u8,
    cap_flags: u8,
) -> Result<(), EmuError> {
    let mscf_off = find_mscf(code, v3)?;
    let fw_major = code[mscf_off + 8];
    let fw_minor = code[mscf_off + 9];
    let fw_patch = code[mscf_off + 10];
    let has_uac_out = syms.contains_key("_alt_aud_out");
    let has_mixer = v3 && (cap_flags & 0x04) != 0;
    let exp_cap2: u8 = if v3 { 0x39 } else { 0x20 }
        | if has_mixer { 0x02 } else { 0 }
        | if has_uac_out { 0x04 } else { 0 };
    let compiled_body: [u8; 24] = code[mscf_off + 22..mscf_off + 46]
        .try_into()
        .expect("24-byte body");
    let has_tx = (cap_flags & 0x01) != 0;
    let has_spdif = (cap_flags & 0x02) != 0;
    let has_aspect = (cap_flags & 0x80) != 0;
    let numbered = v3;
    let hid_if = normal_hid_if(syms);
    let vehc_base: usize = if v3 { 0xFC80 } else { 0xF6B0 };
    let flash_bytes = make_flash_with_serial(v3);

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
        HostStep::snapshot("before_a0"),
    ];
    script.extend(hid_cfg_steps(
        "info0",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "info2_0",
        [0xA0, 0x06, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    for ofs in (0..24u8).step_by(4) {
        script.extend(hid_cfg_steps(
            &format!("live0_{ofs}"),
            [0xA0, 0x01, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script.extend(hid_cfg_steps(
            &format!("def0_{ofs}"),
            [0xA0, 0x02, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    script.extend(hid_cfg_steps(
        "live_tail",
        [0xA0, 0x01, 22, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "live_oob",
        [0xA0, 0x01, 24, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "def_oob",
        [0xA0, 0x02, 24, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    script.extend(hid_cfg_steps(
        "sub_bad",
        [0xA0, 0x0D, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "tg_get0",
        [0xA0, 0x09, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "tg_set_smpte",
        [0xA0, 0x09, 1, 1, 1, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "tg_set_avsync",
        [0xA0, 0x09, 1, 4, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "tg_set_oor",
        [0xA0, 0x09, 1, 5, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "tg_set_off",
        [0xA0, 0x09, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "osd_st0",
        [0xA0, 0x0A, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "osd_begin_zero",
        [0xA0, 0x0A, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "osd_begin_big",
        [0xA0, 0x0A, 1, 0x27, 0x1B, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "osd_begin_8",
        [0xA0, 0x0A, 1, 0x00, 0x08, 0, 0, 0],
        numbered,
        hid_if,
    ));
    if v3 {
        let mut rep2 = [0u8; 64];
        rep2[0] = 0x02;
        rep2[1..9].copy_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
        let (setup, data) = hid_set(0x0302, hid_if, &rep2);
        script.push(HostStep::control_out("osd_rep2_chunk", setup, data));
    }
    script.extend(hid_cfg_steps(
        "osd_st_after_rx",
        [0xA0, 0x0A, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "osd_commit",
        [0xA0, 0x0A, 2, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "osd_clear",
        [0xA0, 0x0A, 3, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "edid_bad_act",
        [0xA0, 0x05, 3, 15, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "sub_7f",
        [0xA0, 0x7F, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "key_11",
        [0xA0, 0x03, 11, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "key_18",
        [0xA0, 0x03, 18, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "key_23",
        [0xA0, 0x03, 23, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "key_ff",
        [0xA0, 0x03, 0xFF, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    for (k, bad_v) in [
        (0u8, 2u8),
        (1, 4),
        (2, 2),
        (3, 5),
        (4, 2),
        (5, 2),
        (6, 2),
        (7, 101),
        (10, 255),
        (19, 3),
        (20, 2),
        (21, 3),
        (22, 2),
    ] {
        script.extend(hid_cfg_steps(
            &format!("oor_{k}"),
            [0xA0, 0x03, k, bad_v, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    script.extend(hid_cfg_steps(
        "lowlat_1",
        [0xA0, 0x03, 22, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "lowlat_0",
        [0xA0, 0x03, 22, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "rgblim_1",
        [0xA0, 0x03, 21, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "rgblim_2",
        [0xA0, 0x03, 21, 2, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "rgblim_0",
        [0xA0, 0x03, 21, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "deint_1",
        [0xA0, 0x03, 20, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "deint_0",
        [0xA0, 0x03, 20, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "aspect_1",
        [0xA0, 0x03, 19, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "aspect_0",
        [0xA0, 0x03, 19, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "spdif_1",
        [0xA0, 0x03, 5, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "spdif_0",
        [0xA0, 0x03, 5, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    if has_spdif {
        script.push(HostStep::wait(40_000));
        script.push(HostStep::snapshot("spdif_off"));
        script.extend(hid_cfg_steps(
            "spdif_on",
            [0xA0, 0x03, 5, 1, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script.push(HostStep::wait(40_000));
        script.push(HostStep::snapshot("spdif_on"));
    }

    script.extend(hid_cfg_steps(
        "set_raw0",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_sharp1",
        [0xA0, 0x03, 2, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_mjpg3",
        [0xA0, 0x03, 3, 3, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_pu0_70",
        [0xA0, 0x03, 7, 70, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_nosig1",
        [0xA0, 0x03, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(60_000));
    script.push(HostStep::control_in(
        "pu0_def_70",
        uvc_get(0x87, 0x02, 2, 0, 2, 0),
    ));
    script.push(HostStep::control_in(
        "pu0_cur_70",
        uvc_get(0x81, 0x02, 2, 0, 2, 0),
    ));
    script.push(HostStep::snapshot("after_sets"));
    script.extend(hid_cfg_steps(
        "info_ram",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let edid_cap: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    if has_tx {
        let fsm_addr = sym_u16(syms, "_edid_fsm_state")?;
        let cap_sink = Arc::clone(&edid_cap);
        let cap_fb = Arc::clone(&edid_cap);

        script.extend(hid_cfg_steps(
            "edid_auto",
            [0xA0, 0x03, 6, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script.push(HostStep::sink_hpd(
            true,
            Some(build_dirty_hdmi20_edid_256()),
        ));
        script.push(HostStep::hdmi_wait_cond(
            "sink_act",
            WaitCond::new(move |c, m| {
                if c.x[fsm_addr] == 3 {
                    cap_sink
                        .lock()
                        .expect("lock")
                        .insert("sink".into(), m.edid_ram.to_vec());
                    true
                } else {
                    false
                }
            }),
            2_500_000,
        ));
        script.push(HostStep::snapshot("edid_sink_active"));

        script.extend(hid_cfg_steps(
            "edid_fb",
            [0xA0, 0x03, 6, 1, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script.push(HostStep::hdmi_wait_cond(
            "fb_back",
            WaitCond::new(move |c, m| {
                if c.x[fsm_addr] == 0 {
                    cap_fb
                        .lock()
                        .expect("lock")
                        .insert("fb".into(), m.edid_ram.to_vec());
                    true
                } else {
                    false
                }
            }),
            2_500_000,
        ));
        script.push(HostStep::snapshot("edid_forced_fb"));
        script.push(HostStep::sink_hpd(false, None));
    } else {
        script.extend(hid_cfg_steps(
            "edid_unsup_1",
            [0xA0, 0x03, 6, 1, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script.extend(hid_cfg_steps(
            "edid_unsup_0",
            [0xA0, 0x03, 6, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }

    script.extend(hid_cfg_steps(
        "reset",
        [0xA0, 0x04, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::control_in(
        "pu0_def_rst",
        uvc_get(0x87, 0x02, 2, 0, 2, 0),
    ));
    script.push(HostStep::snapshot("after_reset"));
    script.extend(hid_cfg_steps(
        "info_rst",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    for ofs in (0..24u8).step_by(4) {
        script.extend(hid_cfg_steps(
            &format!("live1_{ofs}"),
            [0xA0, 0x01, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }

    let res = run_emu(code, &flash_bytes, script, v3, 4, 0xFF, 20_000_000)?;
    let ic0 = res.snapshot("before_a0")?.ic;
    let spi_wr: Vec<_> = res
        .model
        .sfr_writes
        .iter()
        .filter(|&&(ic, s, _)| ic >= ic0 && (s == 0xC8 || s == 0xC9))
        .collect();
    if !spi_wr.is_empty() {
        return Err(EmuError::Assertion(format!(
            "HID 0xA0 triggered SPI writes: {:?}",
            &spi_wr[..spi_wr.len().min(8)]
        )));
    }

    if hid_cfg_reply(&res, "info0", numbered)?
        != [0xA0, 0x80, 1, exp_tid, cap_flags, 0, fw_major, fw_minor]
        || hid_cfg_reply(&res, "info2_0", numbered)? != [0xA0, 0x86, exp_cap2, fw_patch, 0, 0, 0, 0]
        || read_24b_body(&res, "live0", numbered)? != compiled_body
        || read_24b_body(&res, "def0", numbered)? != compiled_body
        || hid_cfg_reply(&res, "live_tail", numbered)?
            != [
                0xA0,
                0x81,
                22,
                compiled_body[22],
                compiled_body[23],
                0,
                0,
                0,
            ]
        || hid_cfg_reply(&res, "live_oob", numbered)? != [0xA0, 0x81, 24, 0, 0, 0, 0, 2]
        || hid_cfg_reply(&res, "def_oob", numbered)? != [0xA0, 0x82, 24, 0, 0, 0, 0, 2]
        || hid_cfg_reply(&res, "sub_bad", numbered)? != [0xA0, 0x8D, 0, 0, 0, 0, 0, 1]
        || hid_cfg_reply(&res, "edid_bad_act", numbered)? != [0xA0, 0x85, 3, 15, 0, 0, 0, 2]
        || hid_cfg_reply(&res, "sub_7f", numbered)? != [0xA0, 0xFF, 0, 0, 0, 0, 0, 1]
        || hid_cfg_reply(&res, "key_11", numbered)? != [0xA0, 0x83, 11, 0, 0, 0, 0, 1]
        || hid_cfg_reply(&res, "key_18", numbered)? != [0xA0, 0x83, 18, 0, 0, 0, 0, 1]
        || hid_cfg_reply(&res, "key_23", numbered)? != [0xA0, 0x83, 23, 0, 0, 0, 0, 1]
        || hid_cfg_reply(&res, "key_ff", numbered)? != [0xA0, 0x83, 0xFF, 0, 0, 0, 0, 1]
    {
        return Err(EmuError::Assertion(
            "HID 0xA0 read/error reply mismatch".into(),
        ));
    }
    for k in [0u8, 1, 2, 3, 4, 5, 6, 7, 10, 19, 20, 21, 22] {
        let rep = hid_cfg_reply(&res, &format!("oor_{k}"), numbered)?;
        if rep != [0xA0, 0x83, k, 0, 0, 0, 0, 2] {
            return Err(EmuError::Assertion(format!("oor_{k}: {}", hex_str(rep))));
        }
    }
    let rep_rl1 = hid_cfg_reply(&res, "rgblim_1", numbered)?;
    let rep_rl2 = hid_cfg_reply(&res, "rgblim_2", numbered)?;
    let rep_rl0 = hid_cfg_reply(&res, "rgblim_0", numbered)?;
    if rep_rl1 != [0xA0, 0x83, 21, 1, 0, 0, 0, 0]
        || rep_rl2 != [0xA0, 0x83, 21, 2, 0, 0, 0, 0]
        || rep_rl0 != [0xA0, 0x83, 21, 0, 0, 0, 0, 0]
    {
        return Err(EmuError::Assertion(format!(
            "{target}: rgb_limit SET_KEY reply mismatch: {} / {} / {}",
            hex_str(rep_rl1),
            hex_str(rep_rl2),
            hex_str(rep_rl0)
        )));
    }
    if hid_cfg_reply(&res, "lowlat_1", numbered)? != [0xA0, 0x83, 22, 1, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "lowlat_0", numbered)? != [0xA0, 0x83, 22, 0, 0, 0, 0, 0]
    {
        return Err(EmuError::Assertion(format!(
            "{target}: low_latency key 22 SET_KEY reply mismatch"
        )));
    }
    if v3 {
        let tg0 = hid_cfg_reply(&res, "tg_get0", numbered)?;
        let tg1 = hid_cfg_reply(&res, "tg_set_smpte", numbered)?;
        let tg4 = hid_cfg_reply(&res, "tg_set_avsync", numbered)?;
        let tg_oor = hid_cfg_reply(&res, "tg_set_oor", numbered)?;
        let tg_off = hid_cfg_reply(&res, "tg_set_off", numbered)?;
        if tg0[0..4] != [0xA0, 0x89, 0, 0]
            || tg0[7] != 0
            || tg1[0..4] != [0xA0, 0x89, 1, 1]
            || tg1[7] != 0
            || tg4[0..4] != [0xA0, 0x89, 4, 0]
            || tg4[7] != 0
            || tg_oor[7] != 2
            || tg_off[0..4] != [0xA0, 0x89, 0, 0]
            || tg_off[7] != 0
        {
            return Err(EmuError::Assertion(format!(
                "V3 0xA0 0x09 testgen reply mismatch: {} / {} / {} / {} / {}",
                hex_str(tg0),
                hex_str(tg1),
                hex_str(tg4),
                hex_str(tg_oor),
                hex_str(tg_off),
            )));
        }
        let osd0 = hid_cfg_reply(&res, "osd_st0", numbered)?;
        let osd_z = hid_cfg_reply(&res, "osd_begin_zero", numbered)?;
        let osd_big = hid_cfg_reply(&res, "osd_begin_big", numbered)?;
        let osd_b8 = hid_cfg_reply(&res, "osd_begin_8", numbered)?;
        let osd_rx = hid_cfg_reply(&res, "osd_st_after_rx", numbered)?;
        let osd_cm = hid_cfg_reply(&res, "osd_commit", numbered)?;
        let osd_cl = hid_cfg_reply(&res, "osd_clear", numbered)?;
        if osd0[0..2] != [0xA0, 0x8A]
            || osd0[7] != 0
            || (osd0[2] & 0x07) != 0
            || osd_z[7] != 2
            || osd_big[7] != 2
            || osd_b8[7] != 0
            || (osd_b8[2] & 0x02) == 0
            || [osd_b8[3], osd_b8[4]] != [0x00, 0x08]
            || osd_rx[7] != 0
            || (osd_rx[2] & 0x02) == 0
            || [osd_rx[3], osd_rx[4]] != [0x00, 0x00]
            || osd_cm[7] != 0
            || (osd_cm[2] & 0x07) != 0x05
            || osd_cl[7] != 0
            || (osd_cl[2] & 0x07) != 0
        {
            return Err(EmuError::Assertion(format!(
                "V3 0xA0 0x0A live OSD reply mismatch: st0={} z={} big={} b8={} rx={} cm={} cl={}",
                hex_str(osd0),
                hex_str(osd_z),
                hex_str(osd_big),
                hex_str(osd_b8),
                hex_str(osd_rx),
                hex_str(osd_cm),
                hex_str(osd_cl),
            )));
        }
    } else if hid_cfg_reply(&res, "tg_get0", numbered)? != [0xA0, 0x89, 0, 0, 0, 0, 0, 3]
        || hid_cfg_reply(&res, "osd_st0", numbered)? != [0xA0, 0x8A, 0, 0, 0, 0, 0, 3]
    {
        return Err(EmuError::Assertion(
            "V2 0xA0 0x09/0x0A must return CFG_ERR_UNSUPPORTED (3)".into(),
        ));
    }
    if hid_cfg_reply(&res, "deint_1", numbered)? != [0xA0, 0x83, 20, 1, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "deint_0", numbered)? != [0xA0, 0x83, 20, 0, 0, 0, 0, 0]
    {
        return Err(EmuError::Assertion(
            "deinterlace key 20 SET_KEY reply mismatch".into(),
        ));
    }
    let rep_asp1 = hid_cfg_reply(&res, "aspect_1", numbered)?;
    let rep_asp0 = hid_cfg_reply(&res, "aspect_0", numbered)?;
    if has_aspect {
        if rep_asp1 != [0xA0, 0x83, 19, 1, 0, 0, 0, 0]
            || rep_asp0 != [0xA0, 0x83, 19, 0, 0, 0, 0, 0]
        {
            return Err(EmuError::Assertion(format!(
                "V2 aspect_mode SET_KEY reply mismatch: {} / {}",
                hex_str(rep_asp1),
                hex_str(rep_asp0)
            )));
        }
    } else if rep_asp1 != [0xA0, 0x83, 19, 0, 0, 0, 0, 3]
        || rep_asp0 != [0xA0, 0x83, 19, 0, 0, 0, 0, 0]
    {
        return Err(EmuError::Assertion(format!(
            "V3 unsupported aspect_mode reply mismatch: {} / {}",
            hex_str(rep_asp1),
            hex_str(rep_asp0)
        )));
    }

    let rep_sp1 = hid_cfg_reply(&res, "spdif_1", numbered)?;
    if has_spdif {
        if rep_sp1 != [0xA0, 0x83, 5, 1, 0, 0, 0, 0]
            || hid_cfg_reply(&res, "spdif_0", numbered)? != [0xA0, 0x83, 5, 0, 0, 0, 0, 0]
        {
            return Err(EmuError::Assertion("SPDIF SET_KEY reply mismatch".into()));
        }
        let xoff = &res.snapshot("spdif_off")?.x;
        let xon = &res.snapshot("spdif_on")?.x;
        let has_ext_codec = (cap_flags & 0x04) != 0;
        let off_ok = if has_ext_codec {
            (xoff[0xD090] & 0x03) == 0x02 && (xoff[0xF01D] & 0x0F) == 0x02
        } else {
            (xoff[0xD090] & 0x03) == 0x01 && xoff[0xD0AA] == 0
        };
        if !off_ok
            || (xon[0xD090] & 0x03) != 0x02
            || (xon[0xF01D] & 0x0F) != 0x00
            || !res.model.asp_d097_writes.is_empty()
            || (xoff[0xF01F] & 0x10) != 0x10
        {
            return Err(EmuError::Assertion(
                "SPDIF runtime HW state mismatch".into(),
            ));
        }
    } else {
        if rep_sp1 != [0xA0, 0x83, 5, 0, 0, 0, 0, 3]
            || hid_cfg_reply(&res, "spdif_0", numbered)? != [0xA0, 0x83, 5, 0, 0, 0, 0, 0]
        {
            return Err(EmuError::Assertion(format!(
                "unsupported SPDIF got {}",
                hex_str(rep_sp1)
            )));
        }
        if target == "ms2130s" && !res.model.asp_non_mute_writes.is_empty() {
            return Err(EmuError::Assertion(
                "ms2130s wrote ASP non-mute regs".into(),
            ));
        }
    }

    if hid_cfg_reply(&res, "info_ram", numbered)?
        != [0xA0, 0x80, 1, exp_tid, cap_flags, 1, fw_major, fw_minor]
    {
        return Err(EmuError::Assertion("info_ram mismatch".into()));
    }
    let xs = &res.snapshot("after_sets")?.x;
    if xs[sym_u16(syms, "_nosig_mode")?] != 1
        || (xs[vehc_base] & 0x01) != 0x01
        || xs[sym_u16(syms, "_mjpeg_qtab_row")?] != 2
        || r16(res.first_bytes("pu0_def_70")?, 0) != 70
        || r16(res.first_bytes("pu0_cur_70")?, 0) != 70
        || xs[vehc_base + 0x0E] != 0
        || xs[vehc_base + 0x0F] != 0
    {
        return Err(EmuError::Assertion("after_sets HW state mismatch".into()));
    }

    if has_tx {
        let fb_addr = sym_u16(syms, "_fallback_edid")?;
        let fb_ref = &code[fb_addr..fb_addr + 256];
        let caps = edid_cap.lock().expect("lock");
        if res.snapshot("edid_sink_active")?.x[sym_u16(syms, "_edid_fsm_state")?] != 3
            || caps.get("sink").map(|v| &v[8..10]) != Some(b"\x52\x74".as_slice())
            || res.snapshot("edid_forced_fb")?.x[sym_u16(syms, "_edid_fsm_state")?] != 0
            || caps.get("fb").map(Vec::as_slice) != Some(fb_ref)
        {
            return Err(EmuError::Assertion(
                "TX runtime edid_mode toggle verification failed".into(),
            ));
        }
    } else if hid_cfg_reply(&res, "edid_unsup_1", numbered)? != [0xA0, 0x83, 6, 0, 0, 0, 0, 3]
        || hid_cfg_reply(&res, "edid_unsup_0", numbered)? != [0xA0, 0x83, 6, 0, 0, 0, 0, 0]
    {
        return Err(EmuError::Assertion(
            "TX-less edid_mode must return CFG_ERR_UNSUPPORTED (3)".into(),
        ));
    }

    if hid_cfg_reply(&res, "reset", numbered)? != [0xA0, 0x84, 0, 0, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "info_rst", numbered)?
            != [0xA0, 0x80, 1, exp_tid, cap_flags, 0, fw_major, fw_minor]
        || read_24b_body(&res, "live1", numbered)? != compiled_body
        || r16(res.first_bytes("pu0_def_rst")?, 0) != u16::from(compiled_body[7])
    {
        return Err(EmuError::Assertion("RESET_RAM verification failed".into()));
    }

    let norm_wval: u16 = if v3 { 0x0301 } else { 0x0300 };
    let fc_payload: Vec<u8> = if v3 {
        vec![1, 0xFC, 0x01, 0, 0, 0, 0, 0, 0]
    } else {
        vec![0xFC, 0x01, 0, 0, 0, 0, 0, 0]
    };
    let (fc_setup, fc_data) = hid_set(norm_wval, hid_if, &fc_payload);
    let mut script_rec = vec![
        HostStep::control_in("str3_boot", gd(3, 3, 255, 0x0409)),
        HostStep::control_in(
            "set_addr_b",
            [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_b",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_out("fc_enter", fc_setup, fc_data),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, 64, 0)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::snapshot("rec_a0_start"),
    ];
    script_rec.extend(hid_cfg_steps(
        "info",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "info2",
        [0xA0, 0x06, 0, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "live0",
        [0xA0, 0x01, 0, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "set0",
        [0xA0, 0x03, 0, 1, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "rst",
        [0xA0, 0x04, 0, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "edid_rec",
        [0xA0, 0x05, 1, 15, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "mixer_set_rec",
        [0xA0, 0x08, 0, 1, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "tg_rec",
        [0xA0, 0x09, 1, 1, 0, 0, 0, 0],
        true,
        0,
    ));
    script_rec.extend(hid_cfg_steps(
        "osd_rec",
        [0xA0, 0x0A, 1, 0, 8, 0, 0, 0],
        true,
        0,
    ));
    script_rec.push(HostStep::snapshot("rec_a0_end"));

    let res_rec = run_flash_profile(
        patched_code,
        &flash_bytes,
        script_rec,
        v3,
        if v3 { 0x3F02 } else { 0x7F02 },
        4,
        0xFD,
        20_000_000,
    )?;
    if res_rec.first_bytes("str3_boot")? != utf16_desc("20260105").as_slice() {
        return Err(EmuError::Assertion(
            "P2.1==0 must boot normal with patched serial".into(),
        ));
    }
    if res_rec.first_bytes("cfg")? != CFG_DESC_RECOVERY_SS {
        return Err(EmuError::Assertion("recovery CFG mismatch".into()));
    }
    if res_rec.first_bytes("str3")? == utf16_desc("20260105").as_slice() {
        return Err(EmuError::Assertion(
            "HID-only mode must ignore serial_override".into(),
        ));
    }
    if hid_cfg_reply(&res_rec, "info", true)?
        != [0xA0, 0x80, 1, exp_tid, cap_flags, 3, fw_major, fw_minor]
        || hid_cfg_reply(&res_rec, "info2", true)? != [0xA0, 0x86, exp_cap2, fw_patch, 0, 0, 0, 0]
        || hid_cfg_reply(&res_rec, "live0", true)? != [0xA0, 0x81, 0, 0, 0, 0, 0, 0]
        || hid_cfg_reply(&res_rec, "set0", true)? != [0xA0, 0x83, 0, 0, 0, 0, 0, 4]
        || hid_cfg_reply(&res_rec, "rst", true)? != [0xA0, 0x84, 0, 0, 0, 0, 0, 4]
        || hid_cfg_reply(&res_rec, "edid_rec", true)? != [0xA0, 0x85, 1, 15, 0, 0, 0, 4]
        || hid_cfg_reply(&res_rec, "mixer_set_rec", true)?
            != [0xA0, 0x88, 0, 0, 0, 0, 0, if has_mixer { 4 } else { 3 }]
        || hid_cfg_reply(&res_rec, "tg_rec", true)?[7] != (if v3 { 4 } else { 3 })
        || hid_cfg_reply(&res_rec, "osd_rec", true)?[7] != (if v3 { 4 } else { 3 })
    {
        return Err(EmuError::Assertion(
            "HID-only 0xA0 recovery reply mismatch".into(),
        ));
    }
    if v3 {
        let bw0 = &res_rec.snapshot("rec_a0_start")?.bank_writes;
        let bw1 = &res_rec.snapshot("rec_a0_end")?.bank_writes;
        if bw0 != bw1 {
            return Err(EmuError::Assertion(format!(
                "HID-only 0xA0 switched banks: {bw0:?} -> {bw1:?}"
            )));
        }
    }
    Ok(())
}

fn check_s_rgb24_bypass_regressions(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let flash_bytes = make_flash_with_serial(true);
    let f620_marks: Arc<Mutex<BTreeMap<String, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xFCB9] & 1) == 0
    });
    let is_unplugged = WaitCond::new(move |c, _m| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);
    let mark_f620 = |tag: &'static str| {
        let marks = Arc::clone(&f620_marks);
        WaitCond::new(move |_c, m| {
            marks
                .lock()
                .expect("lock")
                .insert(tag.into(), m.f620_strobes);
            true
        })
    };

    let hid_if = normal_hid_if(syms);
    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    script.extend(hid_cfg_steps(
        "init_nosig0",
        [0xA0, 0x03, 0, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "init_raw0",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "init_sh0",
        [0xA0, 0x03, 2, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(60_000));
    script.push(HostStep::ep7_in(500_000));

    script.push(HostStep::hdmi_mode("1080p60_rgb", false));
    script.push(HostStep::hdmi_wait_cond(
        "lock_rgb",
        is_locked.clone(),
        3_000_000,
    ));
    script.push(uvc_set_step(
        "c_rgb_1080",
        2,
        0,
        1,
        &make_vs_probe_q(4, 1, 166_666, 0),
    ));
    script.push(HostStep::wait(500_000));
    script.push(HostStep::hdmi_wait_cond(
        "m1_pre_f620",
        mark_f620("m1_before"),
        50_000,
    ));
    script.push(HostStep::snapshot("m1_before"));
    script.extend(hid_cfg_steps(
        "m1_sh1",
        [0xA0, 0x03, 2, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "m1_vehc1",
        [0xA0, 0x03, 4, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::hdmi_wait_cond(
        "m1_post_f620",
        mark_f620("m1_after"),
        50_000,
    ));
    script.push(HostStep::snapshot("m1_after"));
    script.extend(hid_cfg_steps(
        "m1_pu60",
        [0xA0, 0x03, 7, 60, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(1_000_000));
    script.push(HostStep::snapshot("m1_pu_exit"));
    script.extend(hid_cfg_steps(
        "m1_pu50",
        [0xA0, 0x03, 7, 50, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(1_000_000));
    script.push(HostStep::snapshot("m1_pu_reenter"));

    script.push(uvc_set_step(
        "c_rgb_720",
        2,
        0,
        1,
        &make_vs_probe_q(4, 2, 166_666, 0),
    ));
    script.push(HostStep::wait(1_000_000));
    script.extend(hid_cfg_steps(
        "m3_raw2",
        [0xA0, 0x03, 1, 2, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(500_000));
    script.push(HostStep::snapshot("m3_raw2"));
    script.extend(hid_cfg_steps(
        "m3_raw0",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(500_000));
    script.push(HostStep::snapshot("m3_raw0"));

    script.push(HostStep::hdmi_unplug());
    script.push(HostStep::hdmi_wait_cond("u_y444", is_unplugged, 2_000_000));
    script.push(uvc_set_step(
        "c_rgb_1080b",
        2,
        0,
        1,
        &make_vs_probe_q(4, 1, 166_666, 0),
    ));
    script.push(HostStep::wait(120_000));
    script.push(HostStep::hdmi_mode("4k30_y444", false));
    script.push(HostStep::hdmi_wait_cond("lock_y444", is_locked, 3_000_000));
    script.push(HostStep::wait(100_000));
    script.push(HostStep::hdmi_wait_cond(
        "m2b_pre",
        mark_f620("m2b_before"),
        50_000,
    ));
    script.push(HostStep::snapshot("m2b_before"));
    script.extend(hid_cfg_steps(
        "m2b_sh0",
        [0xA0, 0x03, 2, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "m2b_sh1",
        [0xA0, 0x03, 2, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "m2b_pu60",
        [0xA0, 0x03, 7, 60, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "m2b_pu50",
        [0xA0, 0x03, 7, 50, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(120_000));
    script.push(HostStep::hdmi_wait_cond(
        "m2b_post",
        mark_f620("m2b_after"),
        50_000,
    ));
    script.push(HostStep::snapshot("m2b_after"));

    script.push(HostStep::control_in(
        "vs_stop",
        [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00],
    ));
    script.push(HostStep::wait(120_000));
    script.push(HostStep::hdmi_wait_cond(
        "m2a_pre",
        mark_f620("m2a_before"),
        50_000,
    ));
    script.push(HostStep::snapshot("m2a_idle_before"));
    script.extend(hid_cfg_steps(
        "m2a_sh0",
        [0xA0, 0x03, 2, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "m2a_sh1",
        [0xA0, 0x03, 2, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "m2a_pu60",
        [0xA0, 0x03, 7, 60, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "m2a_pu50",
        [0xA0, 0x03, 7, 50, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(120_000));
    script.push(HostStep::hdmi_wait_cond(
        "m2a_post",
        mark_f620("m2a_after"),
        50_000,
    ));
    script.push(HostStep::snapshot("m2a_idle_after"));

    let res = run_emu(code, &flash_bytes, script, true, 4, 0xFF, 36_000_000)?;
    let marks = f620_marks.lock().expect("lock");

    let xm1_pre = &res.snapshot("m1_before")?.x;
    let xm1_post = &res.snapshot("m1_after")?.x;
    if xm1_pre[0x1F00] != 0x20
        || xm1_pre[0xF136] != 0x0C
        || xm1_pre[0xFC80] != 0x00
        || xm1_pre[0xFC8E] != 0x11
        || xm1_pre[0xFC8F] != 0x11
        || xm1_post[0x1F00] != 0x20
        || xm1_post[0xFC80] != 0x00
        || xm1_post[0xFC8E] != 0x11
        || xm1_post[0xFC8F] != 0x11
    {
        return Err(EmuError::Assertion(format!(
            "{target} M1 regression: LUMA=0x{:02X} CHROMA=0x{:02X}",
            xm1_post[0xFC8E], xm1_post[0xFC8F]
        )));
    }
    if marks.get("m1_after") != marks.get("m1_before") {
        return Err(EmuError::Assertion(format!(
            "{target} M1 spurious f620 strobe: {:?} -> {:?}",
            marks.get("m1_before"),
            marks.get("m1_after")
        )));
    }
    let xpe = &res.snapshot("m1_pu_exit")?.x;
    let xpr = &res.snapshot("m1_pu_reenter")?.x;
    if xpe[0x1F00] != 0x02
        || xpe[0xFC8E] != 0x00
        || xpe[0xFC8F] != 0x00
        || xpe[0xFC80] != 0x01
        || xpr[0x1F00] != 0x20
        || xpr[0xFC8E] != 0x11
        || xpr[0xFC8F] != 0x11
        || xpr[0xFC80] != 0x00
    {
        return Err(EmuError::Assertion(format!(
            "{target} M1 PU exit/reenter mismatch"
        )));
    }

    let xm3 = &res.snapshot("m3_raw2")?.x;
    let xm3_off = &res.snapshot("m3_raw0")?.x;
    if xm3[0x1F00] != 0x02
        || xm3[0xF136] != 0x0C
        || xm3[0xFC80] != 0x00
        || xm3[0xFC8E] != 0x11
        || xm3[0xFC8F] != 0x11
        || xm3_off[0xF136] != 0x08
        || xm3_off[0xFC80] != 0x01
    {
        return Err(EmuError::Assertion(format!(
            "{target} M3 regression: raw2(1F00=0x{:02X} F136=0x{:02X} FC80=0x{:02X}) raw0(F136=0x{:02X} FC80=0x{:02X})",
            xm3[0x1F00], xm3[0xF136], xm3[0xFC80], xm3_off[0xF136], xm3_off[0xFC80]
        )));
    }

    let xm2b_pre = res.snapshot("m2b_before")?;
    let xm2b_post = res.snapshot("m2b_after")?;
    if xm2b_post.x[vrun_addr] != 1
        || xm2b_post.x[0x1F00] != 0x01
        || xm2b_post.cap_disables != xm2b_pre.cap_disables
        || xm2b_post.cap_enables != xm2b_pre.cap_enables
    {
        return Err(EmuError::Assertion(format!(
            "{target} M2(b) spurious restart on YCbCr RGB24"
        )));
    }

    let xm2a_pre = &res.snapshot("m2a_idle_before")?.x;
    let xm2a_post = &res.snapshot("m2a_idle_after")?.x;
    if xm2a_pre[vrun_addr] != 0
        || (xm2a_pre[0xF04C] & 0x07) != 0x00
        || (xm2a_pre[0xF050] & 0x01) != 0x01
        || (xm2a_pre[0xD180] & 0x07) != 0x07
        || (xm2a_pre[0xD1C0] & 0x07) != 0x07
        || (xm2a_pre[0xF00E] & 0x0C) != 0x00
        || (xm2a_pre[0xF00D] & 0x04) != 0x04
        || xm2a_post[vrun_addr] != 0
        || (xm2a_post[0xF04C] & 0x07) != 0x00
        || (xm2a_post[0xF050] & 0x01) != 0x01
        || (xm2a_post[0xD180] & 0x07) != 0x07
        || (xm2a_post[0xD1C0] & 0x07) != 0x07
        || (xm2a_post[0xF00E] & 0x0C) != 0x00
        || xm2a_post[0xF00D] != xm2a_pre[0xF00D]
        || marks.get("m2a_after") != marks.get("m2a_before")
    {
        return Err(EmuError::Assertion(format!(
            "{target} M2(a) idle capture regression"
        )));
    }
    Ok(())
}

fn audit_xu_cfg_descriptor(
    cfg: &[u8],
    hid_desc: &[u8],
    exp_len: usize,
    exp_hid_ofs: usize,
    exp_bm: [u8; 2],
    buf_cap: usize,
    label: &str,
) -> Result<(), EmuError> {
    if cfg.len() != exp_len || exp_len > buf_cap || usize::from(r16(cfg, 2)) != exp_len {
        return Err(EmuError::Assertion(format!(
            "{label}: cfg len={} want {exp_len} (cap={buf_cap})",
            cfg.len()
        )));
    }
    if hid_desc != &cfg[exp_hid_ofs..exp_hid_ofs + 9] {
        return Err(EmuError::Assertion(format!(
            "{label}: HID_DT_HID offset mismatch"
        )));
    }
    let tlvs = parse_tlv(cfg).map_err(|e| EmuError::Assertion(format!("{label}: {e}")))?;
    let mut cur_if: i16 = -1;
    let mut if0: Vec<&[u8]> = Vec::new();
    for (_pos, d) in &tlvs {
        if d[1] == 0x04 {
            cur_if = i16::from(d[2]);
        }
        if cur_if == 0 {
            if0.push(d.as_slice());
        }
    }
    let vc_hdr: Vec<_> = if0
        .iter()
        .copied()
        .filter(|d| d[1] == 0x24 && d[2] == 0x01)
        .collect();
    let it_list: Vec<_> = if0
        .iter()
        .copied()
        .filter(|d| d[1] == 0x24 && d[2] == 0x02)
        .collect();
    let pu_list: Vec<_> = if0
        .iter()
        .copied()
        .filter(|d| d[1] == 0x24 && d[2] == 0x05)
        .collect();
    let xu_list: Vec<_> = if0
        .iter()
        .copied()
        .filter(|d| d[1] == 0x24 && d[2] == 0x06)
        .collect();
    let ot_list: Vec<_> = if0
        .iter()
        .copied()
        .filter(|d| d[1] == 0x24 && d[2] == 0x03)
        .collect();

    if vc_hdr.len() != 1 || r16(vc_hdr[0], 5) != 78 {
        return Err(EmuError::Assertion(format!(
            "{label}: VC header wTotalLength != 78"
        )));
    }
    if it_list.len() != 1 || it_list[0][3] != 1 {
        return Err(EmuError::Assertion(format!("{label}: bad IT descriptor")));
    }
    if pu_list.len() != 1 || pu_list[0][3] != 2 || pu_list[0][4] != 1 {
        return Err(EmuError::Assertion(format!("{label}: bad PU descriptor")));
    }
    if xu_list.len() != 1 {
        return Err(EmuError::Assertion(format!(
            "{label}: missing VC_EXTENSION_UNIT"
        )));
    }
    let xu = xu_list[0];
    if xu.len() != 27
        || xu[0] != 27
        || xu[1] != 0x24
        || xu[2] != 0x06
        || xu[3] != UVC_XU_ENTITY
        || &xu[4..20] != UVC_XU_GUID
        || xu[20] != 16
        || xu[21] != 1
        || xu[22] != 2
        || xu[23] != 2
        || xu[24] != exp_bm[0]
        || xu[25] != exp_bm[1]
        || xu[26] != 0
    {
        return Err(EmuError::Assertion(format!(
            "{label}: malformed VC_EXTENSION_UNIT descriptor (bm=[0x{:02X}, 0x{:02X}], want [0x{:02X}, 0x{:02X}])",
            xu[24], xu[25], exp_bm[0], exp_bm[1]
        )));
    }
    if ot_list.len() != 1 || ot_list[0][3] != 3 || ot_list[0][7] != UVC_XU_ENTITY {
        return Err(EmuError::Assertion(format!(
            "{label}: OT 3 bSourceID != {UVC_XU_ENTITY}"
        )));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum V3UacMode {
    Standard3Alt,
    Uac6ch16,
    Uac6ch24,
}

fn detect_v3_uac_mode(cfg: &[u8], is_ss: bool) -> Result<V3UacMode, EmuError> {
    let tlvs = parse_tlv(cfg)?;
    let mut cur_if: i16 = -1;
    let mut cur_alt: u8 = 0;
    let mut if3_alts: Vec<u8> = Vec::new();
    let mut alt1_ch: Option<u8> = None;
    let mut alt1_sub: Option<u8> = None;
    let mut alt1_bits: Option<u8> = None;
    let mut alt1_attr: Option<u8> = None;
    let mut alt1_mps: Option<u16> = None;
    let mut alt1_ss_bpi: Option<u16> = None;
    for (_pos, d) in &tlvs {
        if d.len() >= 9 && d[1] == 0x04 {
            cur_if = i16::from(d[2]);
            cur_alt = d[3];
            if cur_if == 3 {
                if3_alts.push(cur_alt);
            }
        } else if cur_if == 3 && cur_alt == 1 {
            if d.len() >= 7 && d[1] == 0x24 && d[2] == 0x02 {
                alt1_ch = Some(d[4]);
                alt1_sub = Some(d[5]);
                alt1_bits = Some(d[6]);
            } else if d.len() >= 7 && d[1] == 0x05 && d[2] == 0x82 {
                alt1_attr = Some(d[3]);
                alt1_mps = Some(r16(d, 4));
            } else if d.len() >= 6 && d[1] == 0x30 {
                alt1_ss_bpi = Some(r16(d, 4));
            }
        }
    }
    if if3_alts == [0, 1] && alt1_ch == Some(6) {
        if alt1_attr != Some(0x0D) {
            return Err(EmuError::Assertion(format!(
                "6ch EP 0x82 bmAttributes mismatch: {alt1_attr:?}"
            )));
        }
        if alt1_sub == Some(3) && alt1_bits == Some(24) {
            if alt1_mps != Some(864) || (is_ss && alt1_ss_bpi != Some(864)) {
                return Err(EmuError::Assertion(format!(
                    "24-bit 6ch descriptor MPS mismatch: mps={alt1_mps:?} ss_bpi={alt1_ss_bpi:?}"
                )));
            }
            return Ok(V3UacMode::Uac6ch24);
        }
        if alt1_sub == Some(2) && alt1_bits == Some(16) {
            if alt1_mps != Some(576) || (is_ss && alt1_ss_bpi != Some(576)) {
                return Err(EmuError::Assertion(format!(
                    "16-bit 6ch descriptor MPS mismatch: mps={alt1_mps:?} ss_bpi={alt1_ss_bpi:?}"
                )));
            }
            return Ok(V3UacMode::Uac6ch16);
        }
        return Err(EmuError::Assertion(format!(
            "unexpected 6ch format descriptor: sub={alt1_sub:?} bits={alt1_bits:?}"
        )));
    }
    Ok(V3UacMode::Standard3Alt)
}

fn is_v3_uac_6ch_cfg(cfg: &[u8]) -> bool {
    matches!(
        detect_v3_uac_mode(cfg, false),
        Ok(V3UacMode::Uac6ch16 | V3UacMode::Uac6ch24)
    )
}

fn check_v3_uac_6ch_identity(
    code: &[u8],
    target: &str,
    has_uac_out: bool,
) -> Result<V3UacMode, EmuError> {
    let mut flash_5 = vec![0xFFu8; 0x2_0000];
    flash_5[0x018040..0x018050].copy_from_slice(b"2026112400002135");
    let res_ss_5 = run_emu(
        code,
        &flash_5,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("cfg", gd(2, 0, 2048, 0)),
            HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        ],
        true,
        4,
        0xFF,
        6_000_000,
    )?;
    let mode = detect_v3_uac_mode(res_ss_5.first_bytes("cfg")?, true)?;
    let uac_out_bit: u16 = if has_uac_out { 0x0004 } else { 0x0000 };
    let (exp_bcd_ss, exp_bcd_hs, exp_ser_5, exp_ser_9, exp_fb_ss, exp_fb_hs) = match mode {
        V3UacMode::Standard3Alt => (
            0x3100u16 | uac_out_bit,
            0x2100u16 | uac_out_bit,
            "2026112400002135",
            "2026112400002139",
            "20210623",
            "32601202",
        ),
        V3UacMode::Uac6ch16 => (
            0x3101u16 | uac_out_bit,
            0x2101u16 | uac_out_bit,
            "2026112400002136",
            "2026112400002130",
            "20210624",
            "42601202",
        ),
        V3UacMode::Uac6ch24 => (
            0x3102u16 | uac_out_bit,
            0x2102u16 | uac_out_bit,
            "2026112400002137",
            "2026112400002131",
            "20210625",
            "52601202",
        ),
    };
    let got_bcd_ss = r16(res_ss_5.first_bytes("dev")?, 12);
    if got_bcd_ss != exp_bcd_ss {
        return Err(EmuError::Assertion(format!(
            "{target}: SS bcdDevice=0x{got_bcd_ss:04X}, want 0x{exp_bcd_ss:04X} (mode={mode:?})"
        )));
    }
    if res_ss_5.first_bytes("str3")? != utf16_desc(exp_ser_5).as_slice() {
        return Err(EmuError::Assertion(format!(
            "{target}: SS flash serial mismatch (want {exp_ser_5}, mode={mode:?})"
        )));
    }

    let mut flash_9 = vec![0xFFu8; 0x2_0000];
    flash_9[0x018040..0x018050].copy_from_slice(b"2026112400002139");
    let res_ss_9 = run_emu(
        code,
        &flash_9,
        vec![HostStep::control_in("str3", gd(3, 3, 255, 0x0409))],
        true,
        4,
        0xFF,
        6_000_000,
    )?;
    if res_ss_9.first_bytes("str3")? != utf16_desc(exp_ser_9).as_slice() {
        return Err(EmuError::Assertion(format!(
            "{target}: SS flash serial wrap mismatch (want {exp_ser_9}, mode={mode:?})"
        )));
    }

    let blank_flash = vec![0xFFu8; 0x2_0000];
    let res_ss_blank = run_emu(
        code,
        &blank_flash,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        ],
        true,
        4,
        0xFF,
        6_000_000,
    )?;
    if res_ss_blank.first_bytes("str3")? != utf16_desc(exp_fb_ss).as_slice() {
        return Err(EmuError::Assertion(format!(
            "{target}: SS blank-flash serial mismatch (want {exp_fb_ss}, mode={mode:?})"
        )));
    }

    let res_hs_blank = run_emu(
        code,
        &blank_flash,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("cfg", gd(2, 0, 2048, 0)),
            HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        ],
        true,
        0,
        0xFF,
        6_000_000,
    )?;
    if detect_v3_uac_mode(res_hs_blank.first_bytes("cfg")?, false)? != mode {
        return Err(EmuError::Assertion(format!(
            "{target}: HS/SS UAC 6ch config mismatch"
        )));
    }
    let got_bcd_hs = r16(res_hs_blank.first_bytes("dev")?, 12);
    if got_bcd_hs != exp_bcd_hs {
        return Err(EmuError::Assertion(format!(
            "{target}: HS bcdDevice=0x{got_bcd_hs:04X}, want 0x{exp_bcd_hs:04X} (mode={mode:?})"
        )));
    }
    if res_hs_blank.first_bytes("str3")? != utf16_desc(exp_fb_hs).as_slice() {
        return Err(EmuError::Assertion(format!(
            "{target}: HS blank-flash serial mismatch (want {exp_fb_hs}, mode={mode:?})"
        )));
    }

    if matches!(mode, V3UacMode::Uac6ch16 | V3UacMode::Uac6ch24) {
        let res_aud = run_emu(
            code,
            &blank_flash,
            vec![
                HostStep::control_in("dev", gd(1, 0, 18, 0)),
                HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
                HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
                HostStep::control_in("alt1", set_if_req(3, 1)),
                HostStep::wait(120_000),
                HostStep::ep5_nrdy(0x1000, 0),
                HostStep::wait(80_000),
                HostStep::snapshot("aud_alt1"),
            ],
            true,
            4,
            0xFF,
            8_000_000,
        )?;
        let xa = &res_aud.snapshot("aud_alt1")?.x[..];
        let exp_aud_ctrl: u8 = if mode == V3UacMode::Uac6ch24 {
            0x59
        } else {
            0x49
        };
        let exp_mps: u16 = if mode == V3UacMode::Uac6ch24 {
            0x0360
        } else {
            0x0240
        };
        let got_aud_ctrl = xa[0xF0B0] & !0x04;
        let got_mps = u16::from_le_bytes([xa[0xF706], xa[0xF707]]);
        if got_aud_ctrl != exp_aud_ctrl || xa[0xF0BA] != 0x23 || got_mps != exp_mps {
            return Err(EmuError::Assertion(format!(
                "{target}: 6ch HW mismatch (mode={mode:?}): F0B0&~4=0x{got_aud_ctrl:02X} (want 0x{exp_aud_ctrl:02X}), F0BA=0x{:02X} (want 0x23), F706=0x{got_mps:04X} (want 0x{exp_mps:04X})",
                xa[0xF0BA]
            )));
        }
    }
    Ok(mode)
}

fn check_uvc_xu(
    code: &[u8],
    patched_code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    cap_flags: u8,
) -> Result<bool, EmuError> {
    if (cap_flags & 0x08) == 0 {
        return Ok(false);
    }

    let has_tx = (cap_flags & 0x01) != 0;
    let has_spdif = (cap_flags & 0x02) != 0;
    let has_aspect = (cap_flags & 0x80) != 0;
    let has_tx_ctrl = syms.contains_key("_tx_ctrl");
    let exp_xu_bm: [u8; 2] = [
        0xAF | if has_spdif { 0x10 } else { 0 } | if has_aspect { 0x40 } else { 0 },
        0xE7 | if has_tx_ctrl { 0x08 } else { 0 }
            | if has_tx_ctrl && v3 && has_tx { 0x10 } else { 0 },
    ];
    let numbered = v3;
    let hid_if = normal_hid_if(syms);
    let vehc_base: usize = if v3 { 0xFC80 } else { 0xF6B0 };
    let buf_cap: usize = if v3 { 2048 } else { 1024 };

    let mscf_off = find_mscf(code, v3)?;
    let compiled_body = &code[mscf_off + 22..mscf_off + 46];
    let exp_max: [u8; 8] = [
        1,
        3,
        1,
        4,
        u8::from(has_spdif),
        1,
        2 * u8::from(has_aspect),
        1,
    ];
    let mut exp_def = [0u8; 8];
    for (i, &k) in UVC_XU_KEY_OFS.iter().enumerate() {
        exp_def[i] = if (k == 5 && !has_spdif) || (k == 6 && !has_tx) || (k == 19 && !has_aspect) {
            0
        } else {
            compiled_body[k]
        };
    }
    let flash_bytes = make_flash_with_serial(v3);

    let has_uac_out = v3 && syms.contains_key("_alt_aud_out");
    let ep0_base: u32 = if has_uac_out { 0xDC00 } else { 0xF000 };
    let ep0_end: u32 = ep0_base + 0x0800;

    let res_hs = run_emu(
        code,
        &flash_bytes,
        vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("cfg", gd(2, 0, buf_cap as u16, 0)),
            HostStep::control_in("osc", gd(7, 0, buf_cap as u16, 0)),
            HostStep::control_in(
                "hid_desc",
                [0x81, 0x06, 0x00, 0x21, hid_if, 0x00, 0x09, 0x00],
            ),
        ],
        v3,
        0,
        0xFF,
        6_000_000,
    )?;
    let hs_cfg = res_hs.first_bytes("cfg")?;
    let hs_osc = res_hs.first_bytes("osc")?;
    let uac_6ch = v3 && is_v3_uac_6ch_cfg(hs_cfg);
    let ss_trim = if uac_6ch { 147 } else { 0 };
    let hs_trim = if uac_6ch { 129 } else { 0 };
    let ss_out = if has_uac_out { 90 } else { 0 };
    let hs_out = if has_uac_out { 84 } else { 0 };
    let exp_ss_len: usize = if v3 { 1748 - ss_trim + ss_out } else { 853 };
    let exp_hs_len: usize = if v3 { 1402 - hs_trim + hs_out } else { 785 };
    let exp_ss_hid: usize = exp_ss_len - 22;
    let exp_hs_hid: usize = exp_hs_len - 16;
    audit_xu_cfg_descriptor(
        hs_cfg,
        res_hs.first_bytes("hid_desc")?,
        exp_hs_len,
        exp_hs_hid,
        exp_xu_bm,
        buf_cap,
        &format!("{target}_HS"),
    )?;
    if hs_osc[0] != 9 || hs_osc[1] != 7 || hs_osc[2..] != hs_cfg[2..] {
        return Err(EmuError::Assertion("OTHER_SPEED_CONFIG mismatch".into()));
    }
    if v3 {
        for &(bpl, sz) in &res_hs.model.ep0_in_trbs {
            if bpl != ep0_base || bpl + sz > ep0_end {
                return Err(EmuError::Assertion(format!(
                    "HS EP0 IN TRB out of bounds: bpl=0x{bpl:04X} sz={sz}"
                )));
            }
        }
    }

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, buf_cap as u16, 0)),
        HostStep::control_in(
            "hid_desc",
            [0x81, 0x06, 0x00, 0x21, hid_if, 0x00, 0x09, 0x00],
        ),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(40_000),
        HostStep::snapshot("before_cfg_live"),
        HostStep::control_in("cfg_live", gd(2, 0, buf_cap as u16, 0)),
        HostStep::snapshot("before_xu"),
    ];
    for cs in 1..=8u8 {
        script.push(HostStep::control_in(
            format!("len_{cs}"),
            uvc_get(0x85, cs, UVC_XU_ENTITY, 0, 2, 0),
        ));
        script.push(HostStep::control_in(
            format!("info_{cs}"),
            uvc_get(0x86, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
        script.push(HostStep::control_in(
            format!("min_{cs}"),
            uvc_get(0x82, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
        script.push(HostStep::control_in(
            format!("max_{cs}"),
            uvc_get(0x83, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
        script.push(HostStep::control_in(
            format!("res_{cs}"),
            uvc_get(0x84, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
        script.push(HostStep::control_in(
            format!("def_{cs}"),
            uvc_get(0x87, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
        script.push(HostStep::control_in(
            format!("cur0_{cs}"),
            uvc_get(0x81, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
    }

    script.push(uvc_set_step("set_cs2_0", 2, UVC_XU_ENTITY, 0, &[0]));
    script.push(uvc_set_step("set_cs3_1", 3, UVC_XU_ENTITY, 0, &[1]));
    script.push(uvc_set_step("set_cs4_3", 4, UVC_XU_ENTITY, 0, &[3]));
    script.push(uvc_set_step("set_cs1_1", 1, UVC_XU_ENTITY, 0, &[1]));
    script.push(uvc_set_step("set_cs5_0", 5, UVC_XU_ENTITY, 0, &[0]));
    script.push(uvc_set_step("set_cs6_1", 6, UVC_XU_ENTITY, 0, &[1]));
    script.push(uvc_set_step("set_cs7_0", 7, UVC_XU_ENTITY, 0, &[0]));
    script.push(uvc_set_step("set_cs8_1", 8, UVC_XU_ENTITY, 0, &[1]));
    script.push(HostStep::wait(60_000));
    script.push(HostStep::snapshot("xu_hw_1"));

    for cs in 1..=8u8 {
        script.push(HostStep::control_in(
            format!("cur1_{cs}"),
            uvc_get(0x81, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
        script.push(HostStep::control_in(
            format!("def1_{cs}"),
            uvc_get(0x87, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
    }
    script.extend(hid_cfg_steps(
        "info_after_xu",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    script.push(uvc_set_step("set_cs2_3", 2, UVC_XU_ENTITY, 0, &[3]));
    script.push(HostStep::wait(60_000));
    script.push(HostStep::snapshot("xu_raw3"));

    script.push(uvc_set_step("set_cs5_1", 5, UVC_XU_ENTITY, 0, &[1]));
    if has_spdif {
        script.push(HostStep::wait(50_000));
        script.push(HostStep::snapshot("xu_spdif1"));
    } else {
        script.push(HostStep::control_in(
            "err_cs5_1",
            uvc_get(0x81, 0x02, 0, 0, 1, 0),
        ));
    }

    script.push(uvc_set_step("set_cs7_1", 7, UVC_XU_ENTITY, 0, &[1]));
    if has_aspect {
        script.push(HostStep::control_in(
            "cur_cs7_1",
            uvc_get(0x81, 7, UVC_XU_ENTITY, 0, 1, 0),
        ));
    } else {
        script.push(HostStep::control_in(
            "err_cs7_1",
            uvc_get(0x81, 0x02, 0, 0, 1, 0),
        ));
    }

    let edid_cap: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    if has_tx {
        let fsm_addr = sym_u16(syms, "_edid_fsm_state")?;
        let cap_sink = Arc::clone(&edid_cap);
        let cap_fb = Arc::clone(&edid_cap);
        script.push(uvc_set_step("set_cs6_0", 6, UVC_XU_ENTITY, 0, &[0]));
        script.push(HostStep::wait(40_000));
        script.push(HostStep::sink_hpd(
            true,
            Some(build_dirty_hdmi20_edid_256()),
        ));
        script.push(HostStep::hdmi_wait_cond(
            "xu_sink",
            WaitCond::new(move |c, m| {
                if c.x[fsm_addr] == 3 {
                    cap_sink
                        .lock()
                        .expect("lock")
                        .insert("sink".into(), m.edid_ram.to_vec());
                    true
                } else {
                    false
                }
            }),
            2_500_000,
        ));
        script.push(uvc_set_step("set_cs6_1b", 6, UVC_XU_ENTITY, 0, &[1]));
        script.push(HostStep::hdmi_wait_cond(
            "xu_fb",
            WaitCond::new(move |c, m| {
                if c.x[fsm_addr] == 0 {
                    cap_fb
                        .lock()
                        .expect("lock")
                        .insert("fb".into(), m.edid_ram.to_vec());
                    true
                } else {
                    false
                }
            }),
            2_500_000,
        ));
        script.push(HostStep::sink_hpd(false, None));
    }

    script.extend([
        HostStep::control_in("bad_unit5", uvc_get(0x81, 1, 5, 0, 1, 0)),
        HostStep::control_in("err_unit5", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in("bad_cs0", uvc_get(0x81, 0, UVC_XU_ENTITY, 0, 1, 0)),
        HostStep::control_in("err_cs0", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in("bad_cs17", uvc_get(0x81, 17, UVC_XU_ENTITY, 0, 1, 0)),
        HostStep::control_in("err_cs17", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in("bad_wlo", uvc_get(0x81, 1, UVC_XU_ENTITY, 0, 1, 1)),
        HostStep::control_in("err_wlo", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in("bad_len1", uvc_get(0x85, 1, UVC_XU_ENTITY, 0, 1, 0)),
        HostStep::control_in("err_len1", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        uvc_set_step("bad_set2", 1, UVC_XU_ENTITY, 0, &[0, 0]),
        HostStep::control_in("err_set2", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_in(
            "bad_set0",
            [0x21, 0x01, 0x00, 0x01, 0x00, UVC_XU_ENTITY, 0x00, 0x00],
        ),
        HostStep::control_in("err_set0", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
    ]);
    for (cs, bad_v) in [
        (1u8, 2u8),
        (2, 4),
        (3, 2),
        (4, 5),
        (5, 2),
        (6, 2),
        (7, 3),
        (8, 2),
    ] {
        script.push(uvc_set_step(
            format!("oor_cs{cs}"),
            cs,
            UVC_XU_ENTITY,
            0,
            &[bad_v],
        ));
        script.push(HostStep::control_in(
            format!("err_oor_cs{cs}"),
            uvc_get(0x81, 0x02, 0, 0, 1, 0),
        ));
    }

    script.extend(hid_cfg_steps(
        "xu_reset",
        [0xA0, 0x04, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(50_000));
    for cs in 1..=8u8 {
        script.push(HostStep::control_in(
            format!("cur_rst_{cs}"),
            uvc_get(0x81, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
    }

    let res = run_emu(code, &flash_bytes, script, v3, 4, 0xFF, 22_000_000)?;
    let ss_cfg = res.first_bytes("cfg")?;
    audit_xu_cfg_descriptor(
        ss_cfg,
        res.first_bytes("hid_desc")?,
        exp_ss_len,
        exp_ss_hid,
        exp_xu_bm,
        buf_cap,
        &format!("{target}_SS"),
    )?;
    if res.first_bytes("cfg_live")? != ss_cfg {
        return Err(EmuError::Assertion("cfg_live != cfg".into()));
    }
    if v3 {
        for &(bpl, sz) in &res.model.ep0_in_trbs {
            if bpl != ep0_base || bpl + sz > ep0_end {
                return Err(EmuError::Assertion(format!(
                    "SS EP0 IN TRB out of bounds: bpl=0x{bpl:04X} sz={sz}"
                )));
            }
        }
        if res.snapshot("before_xu")?.bm_video_a_head
            != res.snapshot("before_cfg_live")?.bm_video_a_head
        {
            return Err(EmuError::Assertion("cfg_live clobbered DMA_VIDEO_A".into()));
        }
    } else if res.snapshot("before_xu")?.bm_hdr_a != res.snapshot("before_cfg_live")?.bm_hdr_a {
        return Err(EmuError::Assertion("cfg_live clobbered bm_hdr_a".into()));
    }

    let ic0 = res.snapshot("before_xu")?.ic;
    let spi_wr: Vec<_> = res
        .model
        .sfr_writes
        .iter()
        .filter(|&&(ic, s, _)| ic >= ic0 && (s == 0xC8 || s == 0xC9))
        .collect();
    if !spi_wr.is_empty() {
        return Err(EmuError::Assertion(format!(
            "UVC XU triggered SPI writes: {:?}",
            &spi_wr[..spi_wr.len().min(8)]
        )));
    }

    for (i, cs) in (1..=8u8).enumerate() {
        let exp_info = if exp_max[i] != 0 { 0x03 } else { 0x01 };
        if res.first_bytes(&format!("len_{cs}"))? != [0x01, 0x00]
            || res.first_bytes(&format!("info_{cs}"))? != [exp_info]
            || res.first_bytes(&format!("min_{cs}"))? != [0x00]
            || res.first_bytes(&format!("max_{cs}"))? != [exp_max[i]]
            || res.first_bytes(&format!("res_{cs}"))? != [0x01]
            || res.first_bytes(&format!("def_{cs}"))? != [exp_def[i]]
            || res.first_bytes(&format!("cur0_{cs}"))? != [exp_def[i]]
        {
            return Err(EmuError::Assertion(format!(
                "XU CS {cs} GET_* metadata mismatch"
            )));
        }
    }
    for (cs, want_v) in [
        (1u8, 1u8),
        (2, 0),
        (3, 1),
        (4, 3),
        (5, 0),
        (6, u8::from(has_tx)),
        (7, 0),
        (8, 1),
    ] {
        if res.first_bytes(&format!("cur1_{cs}"))? != [want_v]
            || res.first_bytes(&format!("def1_{cs}"))? != [exp_def[usize::from(cs - 1)]]
        {
            return Err(EmuError::Assertion(format!(
                "XU CS {cs} after SET_CUR mismatch"
            )));
        }
    }
    if hid_cfg_reply(&res, "info_after_xu", numbered)?[5] != 1 {
        return Err(EmuError::Assertion(
            "XU SET_CUR did not set cfg_source=1".into(),
        ));
    }
    let xh1 = &res.snapshot("xu_hw_1")?.x;
    if xh1[sym_u16(syms, "_nosig_mode")?] != 1
        || (xh1[vehc_base] & 0x01) != 0x01
        || xh1[sym_u16(syms, "_mjpeg_qtab_row")?] != 2
    {
        return Err(EmuError::Assertion("xu_hw_1 HW state mismatch".into()));
    }
    let xr3 = &res.snapshot("xu_raw3")?.x;
    if xr3[vehc_base + 0x0E] != 0x11
        || xr3[vehc_base + 0x0F] != 0x11
        || (xr3[vehc_base] & 0x01) != 0
        || (!v3 && (xr3[0xF600] & 0x80) != 0x80)
    {
        return Err(EmuError::Assertion("xu_raw3 HW state mismatch".into()));
    }
    if has_spdif {
        if res.first("set_cs5_1")?.outcome != StepOutcome::Ok
            || (res.snapshot("xu_spdif1")?.x[0xD090] & 0x03) != 0x02
        {
            return Err(EmuError::Assertion("XU CS 5 SPDIF enable failed".into()));
        }
    } else if res.first("set_cs5_1")?.outcome != StepOutcome::Stall
        || res.first_bytes("err_cs5_1")? != [0x07]
    {
        return Err(EmuError::Assertion(
            "XU CS 5 unsupported SPDIF did not STALL/0x07".into(),
        ));
    }

    if has_aspect {
        if res.first("set_cs7_1")?.outcome != StepOutcome::Ok
            || res.first_bytes("cur_cs7_1")? != [1]
        {
            return Err(EmuError::Assertion(
                "XU CS 7 aspect_mode enable failed on V2".into(),
            ));
        }
    } else if res.first("set_cs7_1")?.outcome != StepOutcome::Stall
        || res.first_bytes("err_cs7_1")? != [0x07]
    {
        return Err(EmuError::Assertion(
            "XU CS 7 unsupported aspect_mode did not STALL/0x07 on V3".into(),
        ));
    }

    if has_tx {
        let fb_addr = sym_u16(syms, "_fallback_edid")?;
        let fb_ref = &code[fb_addr..fb_addr + 256];
        let caps = edid_cap.lock().expect("lock");
        if caps.get("sink").map(|v| &v[8..10]) != Some(b"\x52\x74".as_slice())
            || caps.get("fb").map(Vec::as_slice) != Some(fb_ref)
        {
            return Err(EmuError::Assertion(
                "XU CS 6 edid_mode toggle verification failed".into(),
            ));
        }
    }

    for (name, err_name, exp_err) in [
        ("bad_unit5", "err_unit5", 0x05u8),
        ("bad_cs0", "err_cs0", 0x06),
        ("bad_cs17", "err_cs17", 0x06),
        ("bad_wlo", "err_wlo", 0x06),
        ("bad_len1", "err_len1", 0x07),
        ("bad_set2", "err_set2", 0x04),
        ("bad_set0", "err_set0", 0x04),
    ] {
        if res.first(name)?.outcome != StepOutcome::Stall || res.first_bytes(err_name)? != [exp_err]
        {
            return Err(EmuError::Assertion(format!(
                "{name}/{err_name} did not STALL/0x{exp_err:02X}"
            )));
        }
    }
    for cs in 1..=8u8 {
        let exp_oor_err = if exp_max[usize::from(cs - 1)] != 0 {
            0x04
        } else {
            0x07
        };
        if res.first(&format!("oor_cs{cs}"))?.outcome != StepOutcome::Stall
            || res.first_bytes(&format!("err_oor_cs{cs}"))? != [exp_oor_err]
        {
            return Err(EmuError::Assertion(format!(
                "oor_cs{cs} did not STALL/0x{exp_oor_err:02X}"
            )));
        }
        if res.first_bytes(&format!("cur_rst_{cs}"))? != [exp_def[usize::from(cs - 1)]] {
            return Err(EmuError::Assertion(format!(
                "cur_rst_{cs} did not revert after RESET_RAM"
            )));
        }
    }

    let patched_def: [u8; 8] = [
        1,
        3,
        1,
        2,
        u8::from(has_spdif),
        u8::from(has_tx),
        u8::from(has_aspect),
        1,
    ];
    let mut script_pdef = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    for cs in 1..=8u8 {
        script_pdef.push(HostStep::control_in(
            format!("pdef_{cs}"),
            uvc_get(0x87, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
    }
    let res_pdef = run_emu(
        patched_code,
        &flash_bytes,
        script_pdef,
        v3,
        4,
        0xFF,
        6_000_000,
    )?;
    for (i, cs) in (1..=8u8).enumerate() {
        if res_pdef.first_bytes(&format!("pdef_{cs}"))? != [patched_def[i]] {
            return Err(EmuError::Assertion(format!(
                "patched GET_DEF CS {cs} mismatch"
            )));
        }
    }

    let norm_wval: u16 = if v3 { 0x0301 } else { 0x0300 };
    let fc_payload: Vec<u8> = if v3 {
        vec![1, 0xFC, 0x01, 0, 0, 0, 0, 0, 0]
    } else {
        vec![0xFC, 0x01, 0, 0, 0, 0, 0, 0]
    };
    let (fc_setup, fc_data) = hid_set(norm_wval, hid_if, &fc_payload);
    let script_rec_xu = vec![
        HostStep::control_in("dev_b", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_b",
            [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_b",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_out("fc_enter", fc_setup, fc_data),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("xu_rec_get", uvc_get(0x81, 1, UVC_XU_ENTITY, 0, 1, 0)),
        uvc_set_step("xu_rec_set", 1, UVC_XU_ENTITY, 0, &[1]),
    ];
    let res_rec = run_flash_profile(
        patched_code,
        &flash_bytes,
        script_rec_xu,
        v3,
        if v3 { 0x3F02 } else { 0x7F02 },
        4,
        0xFD,
        20_000_000,
    )?;
    if res_rec.first("xu_rec_get")?.outcome != StepOutcome::Stall
        || res_rec.first("xu_rec_set")?.outcome != StepOutcome::Stall
    {
        return Err(EmuError::Assertion(
            "UVC XU did not STALL in recovery mode".into(),
        ));
    }
    Ok(true)
}

fn make_1080i_mode() -> Result<HdmiModeSpec, EmuError> {
    Ok(hdmi_mode("1080p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1080p60_rgb fixture".into()))?
        .with_overrides(
            true,
            &[
                (0xE09C, 0x0002_3181),
                (0xE148, 0x2C72_0000),
                (0xE14C, 0x0898_0000),
                (0xE160, 0x0006_1A80),
                (0xE168, 540),
                (0xE170, 563),
                (0xE180, 0x0000_110F),
                (0xE184, 0x0118_0780),
                (0xE188, 0x002C_0058),
                (0xE18C, 0x0017_021C),
                (0xE190, 0x0005_0002),
                (0xE194, 0x0000_000F),
                (0xE198, 0x0118_0780),
                (0xE19C, 0x002C_0058),
                (0xE3A4, 0x0508_A800),
            ],
        ))
}

fn hid_b6_step(name: &str, addr: u16, val: u8, numbered: bool, iface: u8) -> HostStep {
    let payload8 = [
        0xB6,
        (addr >> 8) as u8,
        (addr & 0xFF) as u8,
        val,
        0,
        0,
        0,
        0,
    ];
    if numbered {
        let mut pkt = [0u8; 9];
        pkt[0] = 0x01;
        pkt[1..9].copy_from_slice(&payload8);
        let (setup, data) = hid_set(0x0301, iface, &pkt);
        HostStep::control_out(name, setup, data)
    } else {
        let (setup, data) = hid_set(0x0300, iface, &payload8);
        HostStep::control_out(name, setup, data)
    }
}

fn decode_tm_from_xram(x: &[u8], tag: &str) -> Result<TelemetryMirror, EmuError> {
    let base = usize::from(XRAM_TELEMETRY_BASE);
    let raw: [u8; XRAM_TELEMETRY_LEN] = x[base..base + XRAM_TELEMETRY_LEN]
        .try_into()
        .expect("32-byte telemetry mirror");
    decode_telemetry_mirror(&raw).ok_or_else(|| {
        EmuError::Assertion(format!(
            "{tag}: invalid telemetry mirror at 0x{XRAM_TELEMETRY_BASE:04X}: {}",
            hex_str(&raw)
        ))
    })
}

fn decode_t2_from_xram(x: &[u8], tag: &str) -> Result<TelemetryExt, EmuError> {
    let base = usize::from(XRAM_TELEMETRY_EXT_BASE);
    let raw: [u8; XRAM_TELEMETRY_EXT_LEN] = x[base..base + XRAM_TELEMETRY_EXT_LEN]
        .try_into()
        .expect("32-byte extended telemetry mirror");
    decode_telemetry_ext(&raw).ok_or_else(|| {
        EmuError::Assertion(format!(
            "{tag}: invalid extended telemetry mirror at 0x{XRAM_TELEMETRY_EXT_BASE:04X}: {}",
            hex_str(&raw)
        ))
    })
}

fn check_v2_aspect_ratio(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let flash_bytes = make_flash_with_serial(false);

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let is_unplugged = WaitCond::new(move |c, _m| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);

    let m_480p = hdmi_mode("480p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 480p60_rgb fixture".into()))?;
    let m_1080i = make_1080i_mode()?;

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    script.extend(hid_cfg_steps(
        "asp_init_nosig0",
        [0xA0, 0x03, 0, 0, 0, 0, 0, 0],
        false,
        4,
    ));
    script.extend(hid_cfg_steps(
        "asp_init_raw0",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(uvc_set_step(
        "c_1080p",
        2,
        0,
        1,
        &make_vs_probe(1, 1, 166_666, 0),
    ));
    script.push(HostStep::ep7_in(700_000));

    script.push(HostStep::hdmi_raw_mode("480p", m_480p));
    script.push(HostStep::hdmi_wait_cond(
        "lock_480p",
        is_locked.clone(),
        2_500_000,
    ));
    script.extend(hid_cfg_steps(
        "asp_on1",
        [0xA0, 0x03, 19, 1, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("pillar_on"));

    script.extend(hid_cfg_steps(
        "asp_off",
        [0xA0, 0x03, 19, 0, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("pillar_off"));

    script.extend(hid_cfg_steps(
        "asp_on2",
        [0xA0, 0x03, 19, 1, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("pillar_on2"));

    script.extend(hid_cfg_steps(
        "raw3_on",
        [0xA0, 0x03, 1, 3, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("guard_raw"));
    script.extend(hid_cfg_steps(
        "raw3_off",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("after_raw_off"));

    // native (aspect_mode = 2): the 480p source 1:1 in the top-left corner of the 1080p frame.
    script.extend(hid_cfg_steps(
        "native_on",
        [0xA0, 0x03, 19, 2, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("native_480"));
    script.extend(hid_cfg_steps(
        "native_back1",
        [0xA0, 0x03, 19, 1, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));

    script.push(HostStep::hdmi_unplug());
    script.push(HostStep::hdmi_wait_cond(
        "unplug_cb",
        is_unplugged.clone(),
        1_500_000,
    ));
    script.push(HostStep::snapshot("guard_nosig"));

    script.push(uvc_set_step(
        "c_1600x1200",
        2,
        0,
        1,
        &make_vs_probe(1, 4, 166_666, 0),
    ));
    script.push(HostStep::wait(150_000));
    script.push(HostStep::hdmi_mode("1080p60_rgb", false));
    script.push(HostStep::hdmi_wait_cond(
        "lock_1080p",
        is_locked.clone(),
        2_500_000,
    ));
    script.push(HostStep::snapshot("letterbox_1080_1600"));

    // native: a 1080p source in a 1600x1200 frame keeps 1600 columns and its 1080 lines, top-left.
    script.extend(hid_cfg_steps(
        "native_on2",
        [0xA0, 0x03, 19, 2, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("native_1080_1600"));
    script.extend(hid_cfg_steps(
        "native_back2",
        [0xA0, 0x03, 19, 1, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(HostStep::wait(80_000));

    script.push(HostStep::hdmi_unplug());
    script.push(HostStep::hdmi_wait_cond(
        "unplug_1080p",
        is_unplugged,
        1_500_000,
    ));
    script.push(uvc_set_step(
        "c_1080p_i",
        2,
        0,
        1,
        &make_vs_probe(1, 1, 166_666, 0),
    ));
    script.push(HostStep::wait(150_000));
    script.push(HostStep::hdmi_raw_mode("1080i60", m_1080i));
    script.push(HostStep::hdmi_wait_cond("lock_1080i", is_locked, 2_500_000));
    script.push(HostStep::snapshot("ilace_1080i_1080p"));

    script.push(uvc_set_step(
        "c_1600x1200_i",
        2,
        0,
        1,
        &make_vs_probe(1, 4, 166_666, 0),
    ));
    script.push(HostStep::wait(150_000));
    script.push(HostStep::snapshot("ilace_1080i_1600"));

    let res = run_emu(code, &flash_bytes, script, false, 4, 0xFF, 32_000_000)?;

    let read_win = |x: &[u8], base: usize| -> (u16, u16, u16, u16) {
        (
            r16(x, base),
            r16(x, base + 2),
            r16(x, base + 4),
            r16(x, base + 6),
        )
    };
    let assert_otg = |tag: &str,
                      exp_win2: (u16, u16, u16, u16),
                      exp_in: (u16, u16, u16, u16),
                      exp_sc_wh: (u16, u16)|
     -> Result<(), EmuError> {
        let x = &res.snapshot(tag)?.x[..];
        let w1 = read_win(x, 0xF62E);
        let w2 = read_win(x, 0xF63A);
        let w3 = read_win(x, 0xF646);
        let sc = (r16(x, 0xF660), r16(x, 0xF662));
        if x[0xF668..=0xF66B] != [0x10, 0x80, 0x80, 0x02] {
            return Err(EmuError::Assertion(format!(
                "{target}/{tag}: border regs {:02X?} != [10, 80, 80, 02]",
                &x[0xF668..=0xF66B]
            )));
        }
        if w2 != exp_win2 || w1 != exp_in || w3 != exp_in || sc != exp_sc_wh {
            return Err(EmuError::Assertion(format!(
                "{target}/{tag}: W1={w1:?} W2={w2:?} W3={w3:?} F660/62={sc:?}, want W2={exp_win2:?} W1/W3={exp_in:?} F660/62={exp_sc_wh:?}"
            )));
        }
        Ok(())
    };

    let full_1080 = (96, 2016, 20, 1100);
    let pillar_1080 = (96 + 240, 96 + 1680, 20, 1100);
    let full_1600 = (248, 1848, 20, 1220);
    let letter_1600 = (248, 1848, 20 + 150, 20 + 150 + 900);

    assert_otg("pillar_on", full_1080, pillar_1080, (1440, 1080))?;
    assert_otg("pillar_off", full_1080, full_1080, (1920, 1080))?;
    assert_otg("pillar_on2", full_1080, pillar_1080, (1440, 1080))?;
    assert_otg("guard_raw", full_1080, full_1080, (1920, 1080))?;
    assert_otg("after_raw_off", full_1080, pillar_1080, (1440, 1080))?;
    assert_otg("guard_nosig", full_1080, full_1080, (1920, 1080))?;
    assert_otg("letterbox_1080_1600", full_1600, letter_1600, (1600, 900))?;
    assert_otg("ilace_1080i_1080p", full_1080, full_1080, (1920, 1080))?;
    assert_otg("ilace_1080i_1600", full_1600, letter_1600, (1600, 900))?;
    assert_otg(
        "native_480",
        full_1080,
        (96, 96 + 640, 20, 20 + 480),
        (640, 480),
    )?;
    assert_otg(
        "native_1080_1600",
        full_1600,
        (248, 248 + 1600, 20, 20 + 1080),
        (1600, 1080),
    )?;

    // native is 1:1: Stage-A window equals the source, no decimation, both Q12 ratios unity.
    let xn = &res.snapshot("native_480")?.x[..];
    let native_regs = (
        r16(xn, 0xF606),
        r16(xn, 0xF60E),
        r16(xn, 0xF65B),
        r16(xn, 0xF65D),
        xn[0xF601] & 0x3F,
    );
    if native_regs != (640, 480, 0x1000, 0x1000, 0x04) {
        return Err(EmuError::Assertion(format!(
            "{target}: native 480p scaler (OUT_W, OUT_H, HSCALE, VSCALE, HDECIM)={native_regs:?}, want (640, 480, 0x1000, 0x1000, 0x04)"
        )));
    }

    // Verify interlaced field-height fix: REG_SCALER_IN_H (0xF60C) is 540 for 1080i
    // while frame height (1080) was preserved for scaler_compute_aspect() above.
    let sc_in_h_prog = r16(&res.snapshot("letterbox_1080_1600")?.x[..], 0xF60C);
    let sc_in_h_i1080 = r16(&res.snapshot("ilace_1080i_1080p")?.x[..], 0xF60C);
    let sc_in_h_i1600 = r16(&res.snapshot("ilace_1080i_1600")?.x[..], 0xF60C);
    if sc_in_h_prog != 1080 || sc_in_h_i1080 != 540 || sc_in_h_i1600 != 540 {
        return Err(EmuError::Assertion(format!(
            "{target}: REG_SCALER_IN_H mismatch: 1080p={sc_in_h_prog} (want 1080), 1080i->1080p={sc_in_h_i1080} (want 540), 1080i->1600={sc_in_h_i1600} (want 540)"
        )));
    }
    Ok(())
}

fn check_wave3a_edid_telemetry_interlace(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    cap_flags: u8,
) -> Result<(), EmuError> {
    let has_tx = (cap_flags & 0x01) != 0;
    let numbered = v3;
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let ovr_addr = sym_u16(syms, "_edid_runtime_override")?;
    let fsm_addr = if has_tx {
        Some(sym_u16(syms, "_edid_fsm_state")?)
    } else {
        None
    };
    let fb_addr = sym_u16(syms, "_fallback_edid")?;
    let fb_ref = &code[fb_addr..fb_addr + 256];

    let mut custom_edid = fb_ref.to_vec();
    if custom_edid[102] != b'O' {
        return Err(EmuError::Assertion(format!(
            "{target}: unexpected fallback_edid[102] = 0x{:02X}",
            custom_edid[102]
        )));
    }
    custom_edid[102] = b'R';
    let s0: u8 = custom_edid[..127]
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b));
    custom_edid[127] = 0u8.wrapping_sub(s0);

    let mut bad_edid = custom_edid.clone();
    bad_edid[127] ^= 0x01;

    let m_1080i = make_1080i_mode()?;
    let flash_bytes = make_flash_with_serial(v3);

    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });
    let is_unplugged = WaitCond::new(move |c, _m| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);
    let is_hpd_high = WaitCond::new(|c, _m| (c.x[0xF063] & 0x08) != 0 && (c.x[0xE000] & 0x01) != 0);
    let is_hpd_low = WaitCond::new(|c, _m| (c.x[0xF063] & 0x08) == 0 && (c.x[0xE000] & 0x01) == 0);

    let edid_snaps: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let hpd_counts: Arc<Mutex<BTreeMap<String, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));

    let mark_state = |tag: &'static str| {
        let es = Arc::clone(&edid_snaps);
        let hc = Arc::clone(&hpd_counts);
        WaitCond::new(move |_c, m| {
            es.lock()
                .expect("lock")
                .insert(tag.into(), m.edid_ram.to_vec());
            hc.lock()
                .expect("lock")
                .insert(tag.into(), m.hpd_scdc_resets);
            true
        })
    };

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(120_000),
        HostStep::snapshot("before_w3a"),
        HostStep::snapshot("tm_nosig0"),
        HostStep::wait(160_000),
        HostStep::snapshot("tm_nosig1"),
    ];

    script.push(HostStep::hdmi_mode("1080p60_rgb", false));
    script.push(HostStep::hdmi_wait_cond(
        "lock_1080p",
        is_locked.clone(),
        3_000_000,
    ));
    script.push(HostStep::hdmi_wait_cond(
        "hpd_hi_init",
        is_hpd_high.clone(),
        1_500_000,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::hdmi_wait_cond(
        "mark_pre_bad",
        mark_state("pre_bad"),
        50_000,
    ));
    script.push(HostStep::snapshot("tm_1080p"));

    let hid_if = normal_hid_if(syms);
    script.push(HostStep::poke_xram_slice(0x2100, bad_edid));
    script.extend(hid_cfg_steps(
        "edid_bad",
        [0xA0, 0x05, 1, 15, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(120_000));
    script.push(HostStep::hdmi_wait_cond(
        "mark_after_bad",
        mark_state("after_bad"),
        50_000,
    ));
    script.push(HostStep::snapshot("after_bad_edid"));

    script.push(HostStep::poke_xram_slice(0x2100, custom_edid.clone()));
    for (idx, tag) in [
        (0usize, "b6_hdr0"),
        (102, "b6_name"),
        (127, "b6_sum0"),
        (255, "b6_sum1"),
    ] {
        script.push(hid_b6_step(
            tag,
            0x2100 + idx as u16,
            custom_edid[idx],
            numbered,
            hid_if,
        ));
    }
    script.extend(hid_cfg_steps(
        "edid_commit",
        [0xA0, 0x05, 1, 15, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    {
        let es = Arc::clone(&edid_snaps);
        let hc = Arc::clone(&hpd_counts);
        script.push(HostStep::hdmi_wait_cond(
            "commit_hold",
            WaitCond::new(move |c, m| {
                if c.x[ovr_addr] == 1 && (c.x[0xF063] & 0x08) == 0 && (c.x[0xE000] & 0x01) == 0 {
                    es.lock()
                        .expect("lock")
                        .insert("commit_hold".into(), m.edid_ram.to_vec());
                    hc.lock()
                        .expect("lock")
                        .insert("commit_hold".into(), m.hpd_scdc_resets);
                    true
                } else {
                    false
                }
            }),
            1_000_000,
        ));
    }
    script.push(HostStep::snapshot("edid_commit_hold"));
    script.push(HostStep::hdmi_wait_cond(
        "commit_reassert",
        WaitCond::new(move |c, _m| {
            (c.x[0xF063] & 0x08) != 0
                && (c.x[0xE000] & 0x01) != 0
                && fsm_addr.is_none_or(|a| c.x[a] == 0)
        }),
        3_000_000,
    ));
    script.push(HostStep::wait(100_000));
    script.push(HostStep::hdmi_wait_cond(
        "mark_commit_done",
        mark_state("commit_done"),
        50_000,
    ));
    script.push(HostStep::snapshot("edid_commit_done"));

    script.extend(hid_cfg_steps(
        "edid_pulse",
        [0xA0, 0x05, 2, 12, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    {
        let hc = Arc::clone(&hpd_counts);
        let is_low = is_hpd_low.clone();
        script.push(HostStep::hdmi_wait_cond(
            "pulse_hold",
            WaitCond::new(move |c, m| {
                if (is_low.0)(c, m) {
                    hc.lock()
                        .expect("lock")
                        .insert("pulse_hold".into(), m.hpd_scdc_resets);
                    true
                } else {
                    false
                }
            }),
            1_000_000,
        ));
    }
    script.push(HostStep::hdmi_wait_cond(
        "pulse_reassert",
        is_hpd_high.clone(),
        3_000_000,
    ));
    script.push(HostStep::wait(100_000));
    script.push(HostStep::hdmi_wait_cond(
        "mark_pulse_done",
        mark_state("pulse_done"),
        50_000,
    ));
    script.push(HostStep::snapshot("edid_pulse_done"));

    script.extend(hid_cfg_steps(
        "edid_restore",
        [0xA0, 0x05, 0, 12, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    {
        let hc = Arc::clone(&hpd_counts);
        script.push(HostStep::hdmi_wait_cond(
            "restore_hold",
            WaitCond::new(move |c, m| {
                if c.x[ovr_addr] == 0 && (c.x[0xF063] & 0x08) == 0 && (c.x[0xE000] & 0x01) == 0 {
                    hc.lock()
                        .expect("lock")
                        .insert("restore_hold".into(), m.hpd_scdc_resets);
                    true
                } else {
                    false
                }
            }),
            1_000_000,
        ));
    }
    script.push(HostStep::hdmi_wait_cond(
        "restore_reassert",
        is_hpd_high,
        3_000_000,
    ));
    script.push(HostStep::wait(100_000));
    script.push(HostStep::hdmi_wait_cond(
        "mark_restore_done",
        mark_state("restore_done"),
        50_000,
    ));
    script.push(HostStep::snapshot("edid_restore_done"));

    script.push(HostStep::hdmi_unplug());
    script.push(HostStep::hdmi_wait_cond(
        "unplug_1080p",
        is_unplugged,
        1_500_000,
    ));
    script.push(HostStep::hdmi_raw_mode("1080i60", m_1080i));
    script.push(HostStep::hdmi_wait_cond("lock_1080i", is_locked, 3_000_000));
    script.push(HostStep::wait(100_000));
    script.push(HostStep::snapshot("tm_1080i"));

    let mut cfg = if v3 {
        ChipModelConfig::v3(4)
    } else {
        ChipModelConfig::v2(4)
    };
    cfg.p2_pin_mask = 0xFF;
    cfg.track_sfr_writes = true;
    cfg.irq_stress_period = 20_000;
    let opts = ProfileOptions {
        cfg,
        max_insns: Some(26_000_000),
        x3f02_canary: v3,
        ..ProfileOptions::default()
    };
    let res = run_profile(code, &flash_bytes, script, opts)?;

    let ic0 = res.snapshot("before_w3a")?.ic;
    let spi_wr: Vec<_> = res
        .model
        .sfr_writes
        .iter()
        .filter(|&&(ic, s, _)| ic >= ic0 && (s == 0xC8 || s == 0xC9))
        .collect();
    if !spi_wr.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target}: Wave 3A triggered SPI writes: {:?}",
            &spi_wr[..spi_wr.len().min(8)]
        )));
    }

    let tm_ns0 = decode_tm_from_xram(&res.snapshot("tm_nosig0")?.x[..], "tm_nosig0")?;
    let tm_ns1 = decode_tm_from_xram(&res.snapshot("tm_nosig1")?.x[..], "tm_nosig1")?;
    if tm_ns0.ver != 1
        || tm_ns0.rx_state != 0
        || tm_ns0.signal_present
        || tm_ns0.edid_override
        || tm_ns1.seq == tm_ns0.seq
        || tm_ns1.vsync_cnt <= tm_ns0.vsync_cnt
    {
        return Err(EmuError::Assertion(format!(
            "{target}: no-signal telemetry mismatch: ns0={tm_ns0:?} ns1={tm_ns1:?}"
        )));
    }

    let tm_1080p = decode_tm_from_xram(&res.snapshot("tm_1080p")?.x[..], "tm_1080p")?;
    let t2_ns0 = decode_t2_from_xram(&res.snapshot("tm_nosig0")?.x[..], "tm_nosig0")?;
    let t2_1080p = decode_t2_from_xram(&res.snapshot("tm_1080p")?.x[..], "tm_1080p")?;
    if tm_1080p.rx_state != 4
        || !tm_1080p.signal_present
        || tm_1080p.in_hactive != 1920
        || tm_1080p.in_vactive != 1080
        || tm_1080p.interlaced
        || tm_1080p.edid_override
        || tm_1080p.vsync_cnt <= tm_ns1.vsync_cnt
        || t2_ns0.cable_present
        || t2_ns0.lock_acq_cnt != 0
        || !t2_1080p.cable_present
        || t2_1080p.tmds_clk_10k == 0
        || t2_1080p.lock_acq_cnt < 1
    {
        return Err(EmuError::Assertion(format!(
            "{target}: 1080p telemetry mismatch: tm={tm_1080p:?} t2_ns0={t2_ns0:?} t2_1080p={t2_1080p:?}"
        )));
    }

    if hid_cfg_reply(&res, "edid_bad", numbered)? != [0xA0, 0x85, 1, 15, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "edid_commit", numbered)? != [0xA0, 0x85, 1, 15, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "edid_pulse", numbered)? != [0xA0, 0x85, 2, 12, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "edid_restore", numbered)? != [0xA0, 0x85, 0, 12, 0, 0, 0, 0]
    {
        return Err(EmuError::Assertion(format!(
            "{target}: 0xA0 0x05 reply mismatch"
        )));
    }

    let es = edid_snaps.lock().expect("lock");
    let hc = hpd_counts.lock().expect("lock");
    let hpd_pre_bad = *hc.get("pre_bad").expect("pre_bad");
    let hpd_after_bad = *hc.get("after_bad").expect("after_bad");
    let hpd_commit = *hc.get("commit_hold").expect("commit_hold");
    let hpd_pulse = *hc.get("pulse_hold").expect("pulse_hold");
    let hpd_restore = *hc.get("restore_hold").expect("restore_hold");

    let x_bad = &res.snapshot("after_bad_edid")?.x[..];
    if hpd_after_bad != hpd_pre_bad
        || (x_bad[0xF063] & 0x08) == 0
        || (x_bad[0xE000] & 0x01) == 0
        || x_bad[ovr_addr] != 0
        || es.get("after_bad").map(Vec::as_slice) != Some(fb_ref)
        || &x_bad[0x2000..0x2100] != fb_ref
    {
        return Err(EmuError::Assertion(format!(
            "{target}: bad EDID was not rejected cleanly (hpd {hpd_pre_bad}->{hpd_after_bad}, ovr={})",
            x_bad[ovr_addr]
        )));
    }

    let x_chold = &res.snapshot("edid_commit_hold")?.x[..];
    let x_cdone = &res.snapshot("edid_commit_done")?.x[..];
    let tm_cdone = decode_tm_from_xram(x_cdone, "edid_commit_done")?;
    if hpd_commit != hpd_after_bad + 1
        || es.get("commit_hold").map(Vec::as_slice) != Some(custom_edid.as_slice())
        || &x_chold[0x2000..0x2100] != custom_edid.as_slice()
        || es.get("commit_done").map(Vec::as_slice) != Some(custom_edid.as_slice())
        || &x_cdone[0x2000..0x2100] != custom_edid.as_slice()
        || x_cdone[ovr_addr] != 1
        || !tm_cdone.edid_override
    {
        return Err(EmuError::Assertion(format!(
            "{target}: valid EDID commit failed (hpd {hpd_after_bad}->{hpd_commit}, ovr={}, tm_ovr={})",
            x_cdone[ovr_addr], tm_cdone.edid_override
        )));
    }

    let x_pdone = &res.snapshot("edid_pulse_done")?.x[..];
    if hpd_pulse != hpd_commit + 1
        || x_pdone[ovr_addr] != 1
        || es.get("pulse_done").map(Vec::as_slice) != Some(custom_edid.as_slice())
        || &x_pdone[0x2000..0x2100] != custom_edid.as_slice()
    {
        return Err(EmuError::Assertion(format!(
            "{target}: action=2 HPD-only pulse failed (hpd {hpd_commit}->{hpd_pulse}, ovr={})",
            x_pdone[ovr_addr]
        )));
    }

    let x_rdone = &res.snapshot("edid_restore_done")?.x[..];
    let tm_rdone = decode_tm_from_xram(x_rdone, "edid_restore_done")?;
    if hpd_restore != hpd_pulse + 1
        || x_rdone[ovr_addr] != 0
        || es.get("restore_done").map(Vec::as_slice) != Some(fb_ref)
        || &x_rdone[0x2000..0x2100] != fb_ref
        || tm_rdone.edid_override
    {
        return Err(EmuError::Assertion(format!(
            "{target}: action=0 restore failed (hpd {hpd_pulse}->{hpd_restore}, ovr={}, tm_ovr={})",
            x_rdone[ovr_addr], tm_rdone.edid_override
        )));
    }

    let x_i = &res.snapshot("tm_1080i")?.x[..];
    let tm_i = decode_tm_from_xram(x_i, "tm_1080i")?;
    let sc_in_h_reg: usize = if v3 { 0xF612 } else { 0xF60C };
    let sc_in_h = r16(x_i, sc_in_h_reg);
    if tm_i.rx_state != 4
        || !tm_i.signal_present
        || !tm_i.interlaced
        || tm_i.in_hactive != 1920
        || tm_i.in_vactive != 1080
        || tm_i.vsync_cnt <= tm_rdone.vsync_cnt
        || res.model.irq_injected[1] == 0
        || sc_in_h != 540
    {
        return Err(EmuError::Assertion(format!(
            "{target}: 1080i telemetry/field-height mismatch: sc_in_h@0x{sc_in_h_reg:04X}={sc_in_h} (want 540), tm={tm_i:?}, int1_inj={}",
            res.model.irq_injected[1]
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn make_custom_hdmi_mode(
    pclk_10k: u16,
    hactive: u16,
    hblank: u16,
    hfp: u16,
    hsync: u16,
    vactive: u16,
    vblank: u16,
    vfp: u16,
    vsync: u16,
    interlaced: bool,
    pr: u8,
    vic: u8,
) -> Result<HdmiModeSpec, EmuError> {
    let htotal = hactive + hblank;
    let vtotal = vactive + vblank;
    let ckm_cnt = ((u64::from(pclk_10k) * 4095) / 2400) as u32;
    let hfreq_hz = (u64::from(pclk_10k) * 10_000) / u64::from(htotal);
    let md_ht0_n = (384_000_000u64 / hfreq_hz) as u32;
    let ht1 = (u32::from(hblank) << 16) | u32::from(hactive);
    let ht2 = (u32::from(hsync) << 16) | u32::from(hfp);
    let vt1 = (u32::from(vblank) << 16) | u32::from(vactive);
    let vt2 = (u32::from(vsync) << 16) | u32::from(vfp);
    let vt3 = u32::from(vblank.saturating_sub(vfp + vsync));
    let md_sts = if interlaced { 0x0000_110F } else { 0x0000_1107 };
    let avi_hb = (u32::from(pr & 0x0F) << 24) | 0x0000_0D02;
    let avi_pb = (u32::from(vic & 0x7F) << 24) | 0x0008_A800;

    Ok(hdmi_mode("1080p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1080p60_rgb fixture".into()))?
        .with_overrides(
            true,
            &[
                (0xE09C, 0x0002_0000 | (ckm_cnt & 0xFFFF)),
                (0xE148, md_ht0_n << 16),
                (0xE14C, u32::from(htotal) << 16),
                (0xE168, u32::from(vactive)),
                (0xE170, u32::from(vtotal)),
                (0xE180, md_sts),
                (0xE184, ht1),
                (0xE188, ht2),
                (0xE18C, vt1),
                (0xE190, vt2),
                (0xE194, vt3),
                (0xE198, ht1),
                (0xE19C, ht2),
                (0xE3A0, avi_hb),
                (0xE3A4, avi_pb),
            ],
        ))
}

fn check_wave3b_hdr_and_deinterlace(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<(), EmuError> {
    let numbered = v3;
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let hdr_valid_addr = sym_u16(syms, "_rx_hdr_valid")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let flash_bytes = make_flash_with_serial(v3);

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });
    let is_unplugged = WaitCond::new(move |c, _m| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);
    let is_hdr_valid = WaitCond::new(move |c, _m| c.x[hdr_valid_addr] == 1);

    // PQ/HDR10 DRM InfoFrame capture vector (ver=0x01, len=0x1A, cks=0x5C, eotf=0x02).
    let mut drm_pq = [0u8; 32];
    drm_pq[0] = 0x01;
    drm_pq[1] = 0x1A;
    drm_pq[4] = 0x5C;
    drm_pq[5] = 0x02;
    let mut drm_pq_resv = drm_pq;
    drm_pq_resv[4] = 0x64;
    drm_pq_resv[5] = 0xFA;
    let mut drm_bad = drm_pq;
    drm_bad[4] ^= 0x01;

    let m_1080i = make_1080i_mode()?;
    let fmt_idx: u8 = if v3 { 3 } else { 1 }; // V3 NV12 (0x1F00==0x10 -> 0xF582 & 0xFE82), V2 YUY2

    let hid_if = normal_hid_if(syms);
    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    script.extend(hid_cfg_steps(
        "w3b_nosig0",
        [0xA0, 0x03, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "w3b_raw0",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(uvc_set_step(
        "c_fmt",
        2,
        0,
        1,
        &make_vs_probe(fmt_idx, 1, 166_666, 0),
    ));
    script.push(HostStep::ep7_in(500_000));

    script.push(HostStep::hdmi_mode("1080p60_rgb", false));
    script.push(HostStep::hdmi_wait_cond(
        "lock_sdr",
        is_locked.clone(),
        3_000_000,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("tm_sdr"));

    script.extend(hid_cfg_steps(
        "rgblim_set_off",
        [0xA0, 0x03, 21, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("rgblim_off"));
    script.extend(hid_cfg_steps(
        "rgblim_set_on",
        [0xA0, 0x03, 21, 2, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("rgblim_on"));
    script.extend(hid_cfg_steps(
        "rgblim_set_auto",
        [0xA0, 0x03, 21, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("rgblim_auto"));

    script.push(HostStep::hdmi_drm(drm_bad, 1 << 30));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("tm_hdr_bad"));

    script.push(HostStep::hdmi_drm(drm_pq, 1 << 30));
    script.push(HostStep::hdmi_wait_cond(
        "wait_hdr",
        is_hdr_valid,
        1_500_000,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("tm_hdr_pq"));

    script.push(HostStep::hdmi_drm(drm_pq_resv, 1 << 30));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("tm_hdr_resv"));

    script.push(HostStep::hdmi_unplug());
    script.push(HostStep::hdmi_wait_cond(
        "unplug_hdr",
        is_unplugged,
        2_000_000,
    ));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("tm_hdr_unplug"));

    script.push(HostStep::hdmi_raw_mode("1080i60", m_1080i));
    script.push(HostStep::hdmi_wait_cond("lock_1080i", is_locked, 3_000_000));
    script.push(HostStep::wait(80_000));
    script.push(HostStep::snapshot("deint_auto0"));

    script.extend(hid_cfg_steps(
        "deint_set1",
        [0xA0, 0x03, 20, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(100_000));
    script.push(HostStep::snapshot("deint_bypass"));

    script.extend(hid_cfg_steps(
        "deint_set0",
        [0xA0, 0x03, 20, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script.push(HostStep::wait(100_000));
    script.push(HostStep::snapshot("deint_auto1"));

    script.extend(hid_cfg_steps(
        "deint_oor2",
        [0xA0, 0x03, 20, 2, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let res = run_emu(code, &flash_bytes, script, v3, 4, 0xFF, 28_000_000)?;

    let tm_sdr = decode_tm_from_xram(&res.snapshot("tm_sdr")?.x[..], "tm_sdr")?;
    let tm_bad = decode_tm_from_xram(&res.snapshot("tm_hdr_bad")?.x[..], "tm_hdr_bad")?;
    let x_pq = &res.snapshot("tm_hdr_pq")?.x[..];
    let tm_pq = decode_tm_from_xram(x_pq, "tm_hdr_pq")?;
    let x_resv = &res.snapshot("tm_hdr_resv")?.x[..];
    let tm_resv = decode_tm_from_xram(x_resv, "tm_hdr_resv")?;
    let rx_eotf_addr = sym_u16(syms, "_rx_hdr_eotf")?;
    let x_unplug = &res.snapshot("tm_hdr_unplug")?.x[..];
    let tm_unplug = decode_tm_from_xram(x_unplug, "tm_hdr_unplug")?;
    let t2_unplug = decode_t2_from_xram(x_unplug, "tm_hdr_unplug")?;
    let pdec_ists_pq = u32::from_le_bytes([x_pq[0xEF80], x_pq[0xEF81], x_pq[0xEF82], x_pq[0xEF83]]);

    if tm_sdr.hdr_valid || tm_sdr.hdr_eotf != 0xFF {
        return Err(EmuError::Assertion(format!(
            "{target}: SDR unexpectedly flagged HDR: {tm_sdr:?}"
        )));
    }
    if tm_bad.hdr_valid || tm_bad.hdr_eotf != 0xFF {
        return Err(EmuError::Assertion(format!(
            "{target}: bad-checksum DRM was not rejected: {tm_bad:?}"
        )));
    }
    if !tm_pq.hdr_valid || tm_pq.hdr_eotf != 2 || (pdec_ists_pq & (1 << 30)) != 0 {
        return Err(EmuError::Assertion(format!(
            "{target}: valid PQ DRM telemetry mismatch: tm={tm_pq:?}, pdec_ists=0x{pdec_ists_pq:08X}"
        )));
    }
    if !tm_resv.hdr_valid || tm_resv.hdr_eotf != 2 || x_resv[rx_eotf_addr] != 2 {
        return Err(EmuError::Assertion(format!(
            "{target}: reserved-bits DRM EOTF not masked (& 0x07): tm={tm_resv:?}, rx_hdr_eotf=0x{:02X}",
            x_resv[rx_eotf_addr]
        )));
    }
    if tm_unplug.hdr_valid
        || tm_unplug.hdr_eotf != 0xFF
        || t2_unplug.lock_loss_cnt < 1
        || t2_unplug.sig_loss_cnt < 1
        || t2_unplug.hdr_max_cll != 0
    {
        return Err(EmuError::Assertion(format!(
            "{target}: HDR/loss telemetry mismatch on unplug: tm={tm_unplug:?} t2={t2_unplug:?}"
        )));
    }

    if hid_cfg_reply(&res, "deint_set1", numbered)? != [0xA0, 0x83, 20, 1, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "deint_set0", numbered)? != [0xA0, 0x83, 20, 0, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "deint_oor2", numbered)? != [0xA0, 0x83, 20, 0, 0, 0, 0, 2]
    {
        return Err(EmuError::Assertion(format!(
            "{target}: deinterlace 0xA0 reply mismatch"
        )));
    }
    let check_deint_regs = |tag: &str, want_on: bool| -> Result<(), EmuError> {
        let x = &res.snapshot(tag)?.x[..];
        let b_f582 = (x[0xF582] & 0x40) != 0;
        if v3 {
            let pm = x[0x1F00];
            let b_fe82 = (x[0xFE82] & 0x40) != 0;
            if pm != 0x10 || b_f582 != want_on || b_fe82 != want_on {
                return Err(EmuError::Assertion(format!(
                    "{target}/{tag}: V3 deint regs mismatch (pm=0x{pm:02X}, F582=0x{:02X}, FE82=0x{:02X}, want_on={want_on})",
                    x[0xF582], x[0xFE82]
                )));
            }
        } else {
            let b_f5a4 = (x[0xF5A4] & 0x04) != 0;
            if b_f582 != want_on || b_f5a4 != want_on {
                return Err(EmuError::Assertion(format!(
                    "{target}/{tag}: V2 deint regs mismatch (F582=0x{:02X}, F5A4=0x{:02X}, want_on={want_on})",
                    x[0xF582], x[0xF5A4]
                )));
            }
        }
        Ok(())
    };
    check_deint_regs("deint_auto0", true)?;
    check_deint_regs("deint_bypass", false)?;
    check_deint_regs("deint_auto1", true)?;

    if !v3 {
        let f_auto0 = res.snapshot("tm_sdr")?.x[0xF039];
        let f_off = res.snapshot("rgblim_off")?.x[0xF039];
        let f_on = res.snapshot("rgblim_on")?.x[0xF039];
        let f_auto1 = res.snapshot("rgblim_auto")?.x[0xF039];
        if f_auto0 != 0xB4 || f_off != 0xA4 || f_on != 0xB4 || f_auto1 != 0xB4 {
            return Err(EmuError::Assertion(format!(
                "{target}: V2 rgb_limit 0xF039 mismatch (auto0=0x{f_auto0:02X}, off=0x{f_off:02X}, on=0x{f_on:02X}, auto1=0x{f_auto1:02X})"
            )));
        }
    } else {
        let f_auto0 = res.snapshot("tm_sdr")?.x[0xF135];
        let f_off = res.snapshot("rgblim_off")?.x[0xF135];
        let f_on = res.snapshot("rgblim_on")?.x[0xF135];
        let f_auto1 = res.snapshot("rgblim_auto")?.x[0xF135];
        if f_auto0 != 0x09 || f_off != 0x08 || f_on != 0x09 || f_auto1 != 0x09 {
            return Err(EmuError::Assertion(format!(
                "{target}: V3 rgb_limit 0xF135 mismatch (auto0=0x{f_auto0:02X}, off=0x{f_off:02X}, on=0x{f_on:02X}, auto1=0x{f_auto1:02X})"
            )));
        }
    }
    Ok(())
}

fn check_v2_wave3b_ultrawide_and_pr(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let flash_bytes = make_flash_with_serial(false);

    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let is_unplugged = WaitCond::new(move |c, _m| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);

    let m_2560x1080_60 =
        make_custom_hdmi_mode(18563, 2560, 240, 88, 44, 1080, 25, 4, 5, false, 0, 0)?;
    let m_3440x1440_50 =
        make_custom_hdmi_mode(26532, 3440, 160, 48, 32, 1440, 34, 3, 10, false, 0, 0)?;
    let m_3440x1440_60 =
        make_custom_hdmi_mode(31975, 3440, 160, 48, 32, 1440, 41, 3, 10, false, 0, 0)?;
    let m_1440x240p_pr1 =
        make_custom_hdmi_mode(2700, 1440, 276, 38, 124, 240, 22, 4, 3, false, 1, 8)?;
    let m_1440x480i_pr1 =
        make_custom_hdmi_mode(2700, 1440, 276, 38, 124, 240, 22, 4, 3, true, 1, 6)?;

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    script.extend(hid_cfg_steps(
        "uw_nosig0",
        [0xA0, 0x03, 0, 0, 0, 0, 0, 0],
        false,
        4,
    ));
    script.extend(hid_cfg_steps(
        "uw_raw0",
        [0xA0, 0x03, 1, 0, 0, 0, 0, 0],
        false,
        4,
    ));
    script.extend(hid_cfg_steps(
        "uw_asp1",
        [0xA0, 0x03, 19, 1, 0, 0, 0, 0],
        false,
        4,
    ));
    script.push(uvc_set_step(
        "c_1080p60",
        2,
        0,
        1,
        &make_vs_probe(1, 1, 166_666, 0),
    ));
    script.push(HostStep::ep7_in(500_000));

    let modes = [
        ("uw_2560_60", m_2560x1080_60),
        ("uw_3440_50", m_3440x1440_50),
        ("uw_3440_60", m_3440x1440_60),
        ("pr_240p", m_1440x240p_pr1),
        ("pr_480i", m_1440x480i_pr1),
    ];
    for (i, (tag, spec)) in modes.into_iter().enumerate() {
        if i > 0 {
            script.push(HostStep::hdmi_unplug());
            script.push(HostStep::hdmi_wait_cond(
                format!("unplug_{tag}"),
                is_unplugged.clone(),
                2_000_000,
            ));
        }
        script.push(HostStep::hdmi_raw_mode(tag, spec));
        script.push(HostStep::hdmi_wait_cond(
            format!("lock_{tag}"),
            is_locked.clone(),
            3_000_000,
        ));
        script.push(HostStep::wait(60_000));
        script.push(HostStep::snapshot(tag));
    }

    let res = run_emu(code, &flash_bytes, script, false, 4, 0xFF, 38_000_000)?;

    for (tag, exp_in_w, exp_win_w, exp_win_h, exp_disp) in [
        ("uw_2560_60", 2560u16, 1920u16, 810u16, (1920u16, 810u16)),
        ("uw_3440_50", 3440, 1920, 804, (1920, 804)),
        ("uw_3440_60", 3440, 1280, 804, (1920, 804)),
    ] {
        let x = &res.snapshot(tag)?.x[..];
        let in_w = r16(x, 0xF604);
        let win_w = r16(x, 0xF606);
        let win_h = r16(x, 0xF60E);
        let disp = (r16(x, 0xF660), r16(x, 0xF662));
        if in_w != exp_in_w || win_w != exp_win_w || win_h != exp_win_h || disp != exp_disp {
            return Err(EmuError::Assertion(format!(
                "{target}/{tag}: scaler mismatch: in_w={in_w} (want {exp_in_w}), win={win_w}x{win_h} (want {exp_win_w}x{exp_win_h}), disp={disp:?} (want {exp_disp:?})"
            )));
        }
    }

    // Check Pixel-Repetition (PR=1): REG_SCALER_IN_W keeps full 1440 TMDS link width
    // while scaler_compute_aspect divides ar_w by 2 to 720.
    for (tag, exp_in_h, exp_disp) in [
        ("pr_240p", 240u16, (1920u16, 640u16)),
        ("pr_480i", 240, (1620, 1080)),
    ] {
        let x = &res.snapshot(tag)?.x[..];
        let in_w = r16(x, 0xF604);
        let in_h = r16(x, 0xF60C);
        let disp = (r16(x, 0xF660), r16(x, 0xF662));
        let tm = decode_tm_from_xram(x, tag)?;
        if in_w != 1440 || in_h != exp_in_h || disp != exp_disp || tm.pixel_repetition != 1 {
            return Err(EmuError::Assertion(format!(
                "{target}/{tag}: PR=1 scaler mismatch: in={in_w}x{in_h} (want 1440x{exp_in_h}), disp={disp:?} (want {exp_disp:?}), pr={}",
                tm.pixel_repetition
            )));
        }
    }
    Ok(())
}

fn check_v2_aspect_default_2(
    bin_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
) -> Result<(), EmuError> {
    let code_len = usize::from(r16_be(bin_bytes, 2));
    let mut patched = bin_bytes[HEADER_LEN..HEADER_LEN + code_len].to_vec();
    let mscf_off = find_mscf(&patched, false)?;
    patched[mscf_off + 22 + 19] = 2; // MS_ASPECT_MODE_DEFAULT = 2 (native)
    let crc = crc16_ccitt_false(&patched[mscf_off..mscf_off + 46]);
    patched[mscf_off + 46..mscf_off + 48].copy_from_slice(&crc.to_le_bytes());

    let flash_bytes = make_flash_with_serial(false);
    let hid_if = normal_hid_if(syms);
    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(40_000),
        HostStep::control_in("pu_asp_def", uvc_get(0x87, 0x01, 2, 0, 2, 0)),
        HostStep::control_in("pu_asp_cur", uvc_get(0x81, 0x01, 2, 0, 2, 0)),
        HostStep::control_in("xu_asp_def", uvc_get(0x87, 7, UVC_XU_ENTITY, 0, 1, 0)),
    ];
    script.extend(hid_cfg_steps(
        "live_19",
        [0xA0, 0x01, 19, 0, 0, 0, 0, 0],
        false,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "def_19",
        [0xA0, 0x02, 19, 0, 0, 0, 0, 0],
        false,
        hid_if,
    ));

    let res = run_emu(&patched, &flash_bytes, script, false, 4, 0xFF, 10_000_000)?;
    if res.first_bytes("pu_asp_def")? != [2, 0]
        || res.first_bytes("pu_asp_cur")? != [2, 0]
        || res.first_bytes("xu_asp_def")? != [2]
        || hid_cfg_reply(&res, "live_19", false)?[3] != 2
        || hid_cfg_reply(&res, "def_19", false)?[3] != 2
    {
        return Err(EmuError::Assertion(format!(
            "{target}: V2 MS_ASPECT_MODE_DEFAULT=2 mismatch"
        )));
    }
    Ok(())
}

fn patch_code_nosig_raw(
    code: &[u8],
    v3: bool,
    nosig: u8,
    raw_bypass: u8,
) -> Result<Vec<u8>, EmuError> {
    let mscf_off = find_mscf(code, v3)?;
    let mut patched = code.to_vec();
    patched[mscf_off + 22] = nosig;
    patched[mscf_off + 23] = raw_bypass;
    let crc = crc16_ccitt_false(&patched[mscf_off..mscf_off + 46]);
    patched[mscf_off + 46..mscf_off + 48].copy_from_slice(&crc.to_le_bytes());
    if v3
        && (V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN).contains(&mscf_off)
        && patched.len() >= V3_BANK0_MIRROR_DST + V3_MIRROR_LEN
    {
        let mut tmp = [0u8; V3_MIRROR_LEN];
        tmp.copy_from_slice(&patched[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]);
        patched[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN].copy_from_slice(&tmp);
    }
    Ok(patched)
}

fn check_wave4b_dwc3_ep7_hardening(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<(), EmuError> {
    let numbered = v3;
    let flash_bytes = make_flash_with_serial(v3);
    let iso_ctl: usize = if v3 { 0xF720 } else { 0xF120 };
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let vs_dirty_addr = sym_u16(syms, "_vs_dirty")?;
    let mjpeg_en_addr = sym_u16(syms, "_mjpeg_enabled")?;

    let clear_halt_ep7: [u8; 8] = [0x02, 0x01, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00];
    let code_hold = patch_code_nosig_raw(code, v3, 1, 0)?;
    let code_cb = patch_code_nosig_raw(code, v3, 0, 0)?;

    let mut script_e1 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("e1_vs_commit", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::wait(50_000),
        HostStep::snapshot("e1_parked"),
        HostStep::ep7_in(20_000),
        HostStep::snapshot("e1_nrdy"),
    ];
    let hid_if = normal_hid_if(syms);
    script_e1.extend(hid_cfg_steps(
        "e1_nosig_cb",
        [0xA0, 0x03, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    script_e1.push(HostStep::hdmi_wait_cond(
        "e1_wait_start",
        WaitCond::new(|_c, m| m.ep7_xfer_active),
        1_500_000,
    ));
    script_e1.push(HostStep::snapshot("e1_resumed_start"));
    script_e1.push(HostStep::ep7_in(500_000));
    script_e1.push(HostStep::hdmi_wait_cond(
        "e1_wait_live",
        WaitCond::new(move |c, _| {
            c.x[slive_addr] == 1 && c.x[vrun_addr] == 1 && c.x[iso_ctl] == 0x89
        }),
        1_500_000,
    ));
    script_e1.push(HostStep::snapshot("e1_live"));

    let res_e1 = run_emu(&code_hold, &flash_bytes, script_e1, v3, 4, 0xFF, 18_000_000)?;
    let s_parked = res_e1.snapshot("e1_parked")?;
    let s_nrdy = res_e1.snapshot("e1_nrdy")?;
    let s_resumed = res_e1.snapshot("e1_resumed_start")?;
    let s_live = res_e1.snapshot("e1_live")?;
    if s_parked.ep7_xfer_active || s_parked.x[iso_ctl] != 0x80 {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-1: parked state invalid: active={} iso_ctl=0x{:02X}",
            s_parked.ep7_xfer_active, s_parked.x[iso_ctl]
        )));
    }
    if !s_nrdy.ep7_nrdy_pending || s_nrdy.x[slive_addr] != 0 {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-1: Ep7In in hold_stream did not enter NRDY Flow Control: nrdy={} live={}",
            s_nrdy.ep7_nrdy_pending, s_nrdy.x[slive_addr]
        )));
    }
    let resume_cmds = &res_e1.model.ep7_cmds[s_parked.ep7_cmd_count..s_resumed.ep7_cmd_count];
    if resume_cmds.iter().any(|c| c.op == 5) {
        let ops: Vec<u8> = resume_cmds.iter().map(|c| c.op).collect();
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-1: want 0->1 issued CLEARSTALL on EP7 (ops={ops:?})"
        )));
    }
    if s_resumed.ep7_erdy_count < 1 || s_resumed.ep7_wedged || s_resumed.ep7_nrdy_pending {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-1: STARTTRANSFER failed to emit ERDY cleanly: erdy={} wedged={} nrdy={}",
            s_resumed.ep7_erdy_count, s_resumed.ep7_wedged, s_resumed.ep7_nrdy_pending
        )));
    }
    if s_live.x[slive_addr] != 1
        || s_live.x[vrun_addr] != 1
        || s_live.x[iso_ctl] != 0x89
        || !res_e1.model.dwc3_violations.is_empty()
    {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-1: live resume failed: live={} vrun={} iso_ctl=0x{:02X} viols={:?}",
            s_live.x[slive_addr],
            s_live.x[vrun_addr],
            s_live.x[iso_ctl],
            res_e1.model.dwc3_violations
        )));
    }

    let script_e2 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::snapshot("e2_pre_halt"),
        HostStep::control_in("e2_clr_halt", clear_halt_ep7),
        HostStep::snapshot("e2_post_halt"),
        HostStep::ep7_in(500_000),
        HostStep::hdmi_wait_cond(
            "e2_wait_live",
            WaitCond::new(move |c, _| {
                c.x[slive_addr] == 1 && c.x[vrun_addr] == 1 && c.x[iso_ctl] == 0x89
            }),
            1_500_000,
        ),
        HostStep::snapshot("e2_live"),
    ];
    let res_e2 = run_emu(&code_cb, &flash_bytes, script_e2, v3, 4, 0xFF, 15_000_000)?;
    let s2_pre = res_e2.snapshot("e2_pre_halt")?;
    let s2_post = res_e2.snapshot("e2_post_halt")?;
    let s2_live = res_e2.snapshot("e2_live")?;
    if s2_pre.x[slive_addr] != 0 || !s2_pre.ep7_xfer_active {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-2: pre-halt precondition mismatch: live={} active={}",
            s2_pre.x[slive_addr], s2_pre.ep7_xfer_active
        )));
    }
    let e2_ops: Vec<u8> = res_e2.model.ep7_cmds[s2_pre.ep7_cmd_count..s2_post.ep7_cmd_count]
        .iter()
        .map(|c| c.op)
        .collect();
    if e2_ops != [8, 5, 6] {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-2: pre-live CLEAR_HALT expected [8, 5, 6] (ENDTRANSFER->CLEARSTALL->STARTTRANSFER), got {e2_ops:?}"
        )));
    }
    if s2_live.x[slive_addr] != 1
        || s2_live.x[iso_ctl] != 0x89
        || !res_e2.model.dwc3_violations.is_empty()
    {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-2: Ep7In after pre-live CLEAR_HALT failed: live={} iso_ctl=0x{:02X} viols={:?}",
            s2_live.x[slive_addr], s2_live.x[iso_ctl], res_e2.model.dwc3_violations
        )));
    }

    let mut script_e3 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    for cyc in 0..3usize {
        script_e3.push(uvc_set_step(
            format!("e3_commit_{cyc}"),
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ));
        script_e3.push(HostStep::snapshot(format!("e3_post_commit_{cyc}")));
        script_e3.push(HostStep::ep7_in(500_000));
        script_e3.push(HostStep::hdmi_wait_cond(
            format!("e3_wait_live_{cyc}"),
            WaitCond::new(move |c, _| {
                c.x[slive_addr] == 1 && c.x[vrun_addr] == 1 && c.x[iso_ctl] == 0x89
            }),
            1_500_000,
        ));
        script_e3.push(HostStep::snapshot(format!("e3_live_{cyc}")));
        script_e3.push(HostStep::control_in(
            format!("e3_clr_halt_{cyc}"),
            clear_halt_ep7,
        ));
        script_e3.push(HostStep::snapshot(format!("e3_post_halt_{cyc}")));
        script_e3.push(HostStep::wait(100_000));
    }
    let res_e3 = run_emu(&code_cb, &flash_bytes, script_e3, v3, 4, 0xFF, 28_000_000)?;
    for cyc in 0..3usize {
        let sc_live = res_e3.snapshot(&format!("e3_live_{cyc}"))?;
        let sc_halt = res_e3.snapshot(&format!("e3_post_halt_{cyc}"))?;
        if sc_live.x[slive_addr] != 1 || sc_live.x[vrun_addr] != 1 || sc_live.x[iso_ctl] != 0x89 {
            return Err(EmuError::Assertion(format!(
                "{target}/Emu-3 cyc {cyc}: stream not live: live={} vrun={} iso_ctl=0x{:02X}",
                sc_live.x[slive_addr], sc_live.x[vrun_addr], sc_live.x[iso_ctl]
            )));
        }
        let halt_slice = &res_e3.model.ep7_cmds[sc_live.ep7_cmd_count..sc_halt.ep7_cmd_count];
        let halt_ops: Vec<u8> = halt_slice.iter().map(|c| c.op).collect();
        if halt_ops != [8, 5, 6] {
            return Err(EmuError::Assertion(format!(
                "{target}/Emu-3 cyc {cyc}: live CLEAR_HALT expected [8, 5, 6], got {halt_ops:?}"
            )));
        }
        let (end_iso, clr_iso) = if v3 {
            (halt_slice[0].iso_ctl_s, halt_slice[1].iso_ctl_s)
        } else {
            (halt_slice[0].iso_ctl, halt_slice[1].iso_ctl)
        };
        if end_iso != 0x89 {
            return Err(EmuError::Assertion(format!(
                "{target}/Emu-3 cyc {cyc}: ISO_CTL was 0x{end_iso:02X} (want 0x89) at ENDTRANSFER"
            )));
        }
        if clr_iso != 0x80 {
            return Err(EmuError::Assertion(format!(
                "{target}/Emu-3 cyc {cyc}: ISO_CTL was 0x{clr_iso:02X} (want 0x80) at CLEARSTALL"
            )));
        }
        let pkt_writes = if v3 {
            &res_e3.model.s_iso_pkt_writes
        } else {
            &res_e3.model.iso_pkt_writes
        };
        let ctl_writes = if v3 {
            &res_e3.model.s_iso_ctl_writes
        } else {
            &res_e3.model.iso_ctl_writes
        };
        let pkt80 = pkt_writes
            .iter()
            .find(|&&(ic, v)| ic > halt_slice[0].ic && ic < halt_slice[1].ic && v == 0x80)
            .map(|&(ic, _)| ic);
        let ctl80 = ctl_writes
            .iter()
            .find(|&&(ic, v)| ic > halt_slice[0].ic && ic < halt_slice[1].ic && v == 0x80)
            .map(|&(ic, _)| ic);
        if !matches!((pkt80, ctl80), (Some(p), Some(c)) if p < c) {
            return Err(EmuError::Assertion(format!(
                "{target}/Emu-3 cyc {cyc}: missing ENDTRANSFER -> ISO_PKT_SIZE16=0x80 -> ISO_CTL=0x80 -> CLEARSTALL order (pkt80={pkt80:?} ctl80={ctl80:?})"
            )));
        }
        if sc_halt.sblk_fifo_dirty {
            return Err(EmuError::Assertion(format!(
                "{target}/Emu-3 cyc {cyc}: sblk_fifo_dirty still true after CLEAR_HALT"
            )));
        }
        if cyc >= 1 {
            let prev_halt = res_e3.snapshot(&format!("e3_post_halt_{}", cyc - 1))?;
            let post_cm = res_e3.snapshot(&format!("e3_post_commit_{cyc}"))?;
            let cm_cmds = &res_e3.model.ep7_cmds[prev_halt.ep7_cmd_count..post_cm.ep7_cmd_count];
            if cm_cmds.iter().any(|c| c.op == 5) {
                let ops: Vec<u8> = cm_cmds.iter().map(|c| c.op).collect();
                return Err(EmuError::Assertion(format!(
                    "{target}/Emu-3 cyc {cyc}: VS_COMMIT issued extra CLEARSTALL on EP7 (ops={ops:?})"
                )));
            }
        }
    }
    if !res_e3.model.dwc3_violations.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-3: unexpected DWC3 violations: {:?}",
            res_e3.model.dwc3_violations
        )));
    }

    let is_locked = WaitCond::new(move |c, _| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[mute_reg] & 1) == 0
    });
    let script_e4 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("e4_lock", is_locked, 2_500_000),
        uvc_set_step(
            "e4_commit_1080p_yuyv",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ),
        HostStep::ep7_in(500_000),
        HostStep::hdmi_wait_cond(
            "e4_wait_yuyv",
            WaitCond::new(move |c, _| {
                c.x[slive_addr] == 1
                    && c.x[vrun_addr] == 1
                    && c.x[iso_ctl] == 0x89
                    && c.x[mjpeg_en_addr] == 0
                    && c.x[vs_dirty_addr] == 0
            }),
            2_000_000,
        ),
        HostStep::snapshot("e4_yuyv_1080p"),
        uvc_set_step(
            "e4_commit_720p_mjpg",
            2,
            0,
            1,
            &make_vs_probe(2, 2, 166_666, 0),
        ),
        HostStep::hdmi_wait_cond(
            "e4_wait_mjpg",
            WaitCond::new(move |c, _| {
                c.x[slive_addr] == 1
                    && c.x[vrun_addr] == 1
                    && c.x[iso_ctl] == 0x89
                    && c.x[mjpeg_en_addr] == 1
                    && c.x[vs_dirty_addr] == 0
            }),
            3_500_000,
        ),
        HostStep::snapshot("e4_mjpg_720p"),
    ];
    let res_e4 = run_emu(&code_cb, &flash_bytes, script_e4, v3, 4, 0xFF, 28_000_000)?;
    let s4_yuyv = &res_e4.snapshot("e4_yuyv_1080p")?.x[..];
    let s4_mjpg = &res_e4.snapshot("e4_mjpg_720p")?.x[..];
    let (sc_w_reg, sc_h_reg) = if v3 {
        (0xF624, 0xF628)
    } else {
        (0xF606, 0xF60E)
    };
    let yuyv_dims = (r16(s4_yuyv, sc_w_reg), r16(s4_yuyv, sc_h_reg));
    let mjpg_dims = (r16(s4_mjpg, sc_w_reg), r16(s4_mjpg, sc_h_reg));
    if s4_yuyv[vrun_addr] != 1 || s4_yuyv[mjpeg_en_addr] != 0 || yuyv_dims != (1920, 1080) {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-4: initial 1080p YUYV mismatch: vrun={} mjpg={} dims={yuyv_dims:?}",
            s4_yuyv[vrun_addr], s4_yuyv[mjpeg_en_addr]
        )));
    }
    if s4_mjpg[vrun_addr] != 1
        || s4_mjpg[slive_addr] != 1
        || s4_mjpg[mjpeg_en_addr] != 1
        || s4_mjpg[iso_ctl] != 0x89
        || mjpg_dims != (1280, 720)
        || !res_e4.model.dwc3_violations.is_empty()
    {
        return Err(EmuError::Assertion(format!(
            "{target}/Emu-4: mid-stream 720p MJPEG switch failed: vrun={} live={} mjpg={} iso_ctl=0x{:02X} dims={mjpg_dims:?} viols={:?}",
            s4_mjpg[vrun_addr],
            s4_mjpg[slive_addr],
            s4_mjpg[mjpeg_en_addr],
            s4_mjpg[iso_ctl],
            res_e4.model.dwc3_violations
        )));
    }
    Ok(())
}

fn check_hdcp_telemetry_and_hud(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<bool, EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let hud_act_addr = syms.get("_hud_active").map(|&a| (a & 0xFFFF) as usize);
    let hud_drawn_addr = syms.get("_hud_drawn").map(|&a| (a & 0xFFFF) as usize);
    let flash = vec![0xFFu8; if v3 { 0x2_0000 } else { 0x1_0000 }];
    let is_locked = WaitCond::new(move |c, _| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4);

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];

    if let (Some(ha), Some(hd)) = (hud_act_addr, hud_drawn_addr) {
        script.push(uvc_set_step(
            "c_hud",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166666, 0),
        ));
        script.push(HostStep::ep7_in(200_000));
        script.push(HostStep::hdmi_wait_cond(
            "wait_hud_nosig",
            WaitCond::new(move |c, _| {
                c.x[vrun_addr] == 1 && c.x[ha] == 1 && c.x[hd] == 1 && c.x[0xF058] == 0x00
            }),
            6_000_000,
        ));
        script.push(HostStep::snapshot("hud_nosig"));
    }

    script.push(HostStep::hdmi_mode("1080p60_rgb", false));
    script.push(HostStep::hdmi_wait_cond("lock_clean", is_locked, 3_000_000));
    script.push(HostStep::wait(200_000));
    script.push(HostStep::snapshot("tm_clean"));

    script.push(HostStep::poke_xram(0xE0FD, 0x02));
    if let (Some(ha), Some(hd)) = (hud_act_addr, hud_drawn_addr) {
        script.push(HostStep::hdmi_wait_cond(
            "wait_hud_hdcp",
            WaitCond::new(move |c, _| {
                c.x[ha] == 1
                    && c.x[hd] == 1
                    && (c.x[usize::from(XRAM_TELEMETRY_BASE) + 0x11] & 0x40) != 0
            }),
            6_000_000,
        ));
    } else {
        script.push(HostStep::wait(1_200_000));
    }
    script.push(HostStep::snapshot("tm_hdcp"));

    script.push(HostStep::poke_xram(0xE0FD, 0x00));
    script.push(HostStep::poke_xram(0xE380, 0x02));
    script.push(HostStep::wait(2_000_000));
    script.push(HostStep::snapshot("tm_avmute"));

    script.push(HostStep::poke_xram(0xE380, 0x00));
    if let Some(ha) = hud_act_addr {
        script.push(HostStep::hdmi_wait_cond(
            "wait_hud_exit",
            WaitCond::new(move |c, _| {
                c.x[ha] == 0 && (c.x[usize::from(XRAM_TELEMETRY_BASE) + 0x11] & 0xC0) == 0
            }),
            4_000_000,
        ));
    } else {
        script.push(HostStep::wait(1_200_000));
    }
    script.push(HostStep::snapshot("tm_restored"));

    let res = run_emu(code, &flash, script, v3, 4, 0xFF, 32_000_000)?;

    let x_clean = &res.snapshot("tm_clean")?.x[..];
    let tm_clean = decode_tm_from_xram(x_clean, "tm_clean")?;
    if tm_clean.hdcp_encrypted || tm_clean.gcp_avmute || (tm_clean.avi_q_yq & !0x33) != 0 {
        return Err(EmuError::Assertion(format!(
            "{target}: clean signal set HDCP/AVMUTE bits: hdcp={} gcp_avmute={} avi_q_yq=0x{:02X}",
            tm_clean.hdcp_encrypted, tm_clean.gcp_avmute, tm_clean.avi_q_yq
        )));
    }

    let x_hdcp = &res.snapshot("tm_hdcp")?.x[..];
    let tm_hdcp = decode_tm_from_xram(x_hdcp, "tm_hdcp")?;
    if !tm_hdcp.hdcp_encrypted || tm_hdcp.gcp_avmute || (tm_hdcp.avi_q_yq & !0x33) != 0 {
        return Err(EmuError::Assertion(format!(
            "{target}: HDCP_STS[9] not reflected in telemetry +0x11[6]: hdcp={} gcp_avmute={} avi_q_yq=0x{:02X}",
            tm_hdcp.hdcp_encrypted, tm_hdcp.gcp_avmute, tm_hdcp.avi_q_yq
        )));
    }

    let x_avm = &res.snapshot("tm_avmute")?.x[..];
    let tm_avm = decode_tm_from_xram(x_avm, "tm_avmute")?;
    if tm_avm.hdcp_encrypted || !tm_avm.gcp_avmute || !tm_avm.av_muted {
        return Err(EmuError::Assertion(format!(
            "{target}: GCP AVMUTE not reflected in telemetry +0x11[7]: hdcp={} gcp_avmute={} av_muted={}",
            tm_avm.hdcp_encrypted, tm_avm.gcp_avmute, tm_avm.av_muted
        )));
    }

    let x_rst = &res.snapshot("tm_restored")?.x[..];
    let tm_rst = decode_tm_from_xram(x_rst, "tm_restored")?;
    if tm_rst.hdcp_encrypted || tm_rst.gcp_avmute {
        return Err(EmuError::Assertion(format!(
            "{target}: HDCP/AVMUTE bits did not clear: hdcp={} gcp_avmute={}",
            tm_rst.hdcp_encrypted, tm_rst.gcp_avmute
        )));
    }

    if let (Some(ha), Some(hd)) = (hud_act_addr, hud_drawn_addr) {
        let x_hud = &res.snapshot("hud_nosig")?.x[..];
        let sc2_w = u16::from_le_bytes([x_hud[0xF622], x_hud[0xF623]]);
        let sc2_h = u16::from_le_bytes([x_hud[0xF626], x_hud[0xF627]]);
        if x_hud[vrun_addr] != 1
            || x_hud[ha] != 1
            || x_hud[hd] != 1
            || sc2_w != 320
            || sc2_h != 180
            || (x_hud[0xFCB9] & 0x01) != 0x00
            || res.model.sdram_win_closes < 5
            || !res.model.sdram_win_bad_writes.is_empty()
            || !res.model.sdram_win_f008_violations.is_empty()
            || res.model.sdram_words.is_empty()
        {
            return Err(EmuError::Assertion(format!(
                "{target}: HUD no-signal state mismatch: vrun={} act={} drawn={} sc2={}x{} mute=0x{:02X} closes={} words={}",
                x_hud[vrun_addr],
                x_hud[ha],
                x_hud[hd],
                sc2_w,
                sc2_h,
                x_hud[0xFCB9],
                res.model.sdram_win_closes,
                res.model.sdram_words.len()
            )));
        }
        if x_clean[ha] != 0 || x_clean[0xF058] != 0x00 {
            return Err(EmuError::Assertion(format!(
                "{target}: HUD did not exit cleanly on 1080p60 lock (hud_active={}, win_hi=0x{:02X})",
                x_clean[ha], x_clean[0xF058]
            )));
        }
        if x_hdcp[ha] != 1 || x_hdcp[hd] != 1 {
            return Err(EmuError::Assertion(format!(
                "{target}: HUD did not activate alert banner on HDCP_STS[9] (act={} drawn={})",
                x_hdcp[ha], x_hdcp[hd]
            )));
        }
        if x_rst[ha] != 0 || x_rst[0xF058] != 0x00 {
            return Err(EmuError::Assertion(format!(
                "{target}: HUD did not exit cleanly after HDCP/AVMUTE cleared (hud_active={}, win_hi=0x{:02X})",
                x_rst[ha], x_rst[0xF058]
            )));
        }
        return Ok(true);
    }
    Ok(false)
}

fn check_audio_mixer_and_uac_out(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    cap_flags: u8,
) -> Result<(bool, bool), EmuError> {
    let has_mixer = v3 && (cap_flags & 0x04) != 0;
    let has_uac_out = syms.contains_key("_alt_aud_out");
    let numbered = v3;
    let hid_if = normal_hid_if(syms);
    let flash_bytes = make_flash_with_serial(v3);

    if !has_mixer {
        let mut script = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::wait(40_000),
        ];
        script.extend(hid_cfg_steps(
            "mix_get_unsup",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        script.extend(hid_cfg_steps(
            "mix_set_unsup",
            [0xA0, 0x08, 0, 1, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        let res = run_emu(code, &flash_bytes, script, v3, 4, 0xFF, 8_000_000)?;
        if hid_cfg_reply(&res, "mix_get_unsup", numbered)? != [0xA0, 0x87, 0, 0, 0, 0, 0, 3]
            || hid_cfg_reply(&res, "mix_set_unsup", numbered)? != [0xA0, 0x88, 0, 0, 0, 0, 0, 3]
        {
            return Err(EmuError::Assertion(format!(
                "{target}: expected CFG_ERR_UNSUPPORTED (3) for mixer cmds"
            )));
        }
        return Ok((false, false));
    }

    let mut cfg = ChipModelConfig::v3(4);
    cfg.codec_i2c = Some(CodecI2cConfig {
        respond: true,
        stuck_scl_low: false,
    });
    cfg.p0_val = Some(0xCB);
    cfg.p2_pin_mask = 0xFF;

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, 2048, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(120_000),
    ];
    script.extend(hid_cfg_steps(
        "get_p0_def",
        [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "get_p1_def",
        [0xA0, 0x07, 1, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "get_p2_oor",
        [0xA0, 0x07, 2, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_bad_param",
        [0xA0, 0x08, 8, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_cap_oor",
        [0xA0, 0x08, 0, 4, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_gain_oor",
        [0xA0, 0x08, 3, 64, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_cap_mic",
        [0xA0, 0x08, 0, 2, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(120_000));
    script.push(HostStep::snapshot("after_cap_mic"));

    script.extend(hid_cfg_steps(
        "set_cap_mix",
        [0xA0, 0x08, 0, 3, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_bal_40",
        [0xA0, 0x08, 2, 0x40, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(200_000));
    script.push(HostStep::snapshot("after_cap_mix"));

    // Exercise mic/HP gain and mute while capture=mix (mic ADC powered on via R25=0x0FC).
    script.extend(hid_cfg_steps(
        "set_mic_gain",
        [0xA0, 0x08, 3, 0x30, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_adc_vol",
        [0xA0, 0x08, 5, 0x80, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_hp_vol",
        [0xA0, 0x08, 6, 0xD0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_mic_mute1",
        [0xA0, 0x08, 4, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_hp_mute1",
        [0xA0, 0x08, 7, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(600_000));

    script.extend(hid_cfg_steps(
        "set_mic_mute0",
        [0xA0, 0x08, 4, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_hp_mute0",
        [0xA0, 0x08, 7, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(600_000));

    script.extend(hid_cfg_steps(
        "set_cap_hdmi",
        [0xA0, 0x08, 0, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "set_mon_mix",
        [0xA0, 0x08, 1, 1, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(200_000));
    script.push(HostStep::snapshot("after_cap_hdmi_mon_mix"));

    script.extend(hid_cfg_steps(
        "set_mon_usb",
        [0xA0, 0x08, 1, 2, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(120_000));
    script.push(HostStep::snapshot("after_mon_usb"));

    script.extend(hid_cfg_steps(
        "set_reset",
        [0xA0, 0x08, 0xFF, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.push(HostStep::wait(600_000));
    script.push(HostStep::snapshot("after_mixer_reset"));
    script.extend(hid_cfg_steps(
        "get_p0_rst",
        [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));
    script.extend(hid_cfg_steps(
        "get_p1_rst",
        [0xA0, 0x07, 1, 0, 0, 0, 0, 0],
        true,
        hid_if,
    ));

    if has_uac_out {
        script.push(HostStep::control_in("out_alt1", set_if_req(4, 1)));
        // Fire XferNotReady immediately (before main loop clears aud_out_cfg_dirty)
        // to ensure EP4 StartTransfer never drops an early host ISO OUT token.
        script.push(HostStep::ep4_nrdy(0x1000));
        script.push(HostStep::control_in(
            "out_get_if1",
            [0x81, 0x0A, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00],
        ));
        script.push(HostStep::wait(160_000));
        script.push(HostStep::snapshot("uac_out_active"));
        script.extend(hid_cfg_steps(
            "get_p0_uac_on",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
        script.push(HostStep::control_in(
            "fu5_mute_get0",
            [0xA1, 0x81, 0x00, 0x01, 0x02, 0x05, 0x01, 0x00],
        ));
        script.push(HostStep::control_out(
            "fu5_mute_set1",
            [0x21, 0x01, 0x00, 0x01, 0x02, 0x05, 0x01, 0x00],
            vec![1],
        ));
        script.push(HostStep::wait(350_000));
        script.push(HostStep::control_in(
            "fu5_mute_get1",
            [0xA1, 0x81, 0x00, 0x01, 0x02, 0x05, 0x01, 0x00],
        ));
        script.push(HostStep::snapshot("uac_out_muted"));
        script.push(HostStep::control_in("out_alt0", set_if_req(4, 0)));
        script.push(HostStep::control_in(
            "out_get_if0",
            [0x81, 0x0A, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00],
        ));
        script.push(HostStep::wait(400_000));
        script.push(HostStep::snapshot("uac_out_stopped"));
        script.extend(hid_cfg_steps(
            "get_p0_uac_off",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }

    let opts = ProfileOptions {
        cfg,
        max_insns: Some(30_000_000),
        x3f02_canary: true,
        ..ProfileOptions::default()
    };
    let res = run_profile(code, &flash_bytes, script, opts)?;

    if hid_cfg_reply(&res, "get_p0_def", true)? != [0xA0, 0x87, 0, 0, 0, 128, 0x08, 0]
        || hid_cfg_reply(&res, "get_p1_def", true)? != [0xA0, 0x87, 1, 0x23, 0xC3, 0xE8, 0, 0]
        || hid_cfg_reply(&res, "get_p2_oor", true)? != [0xA0, 0x87, 2, 0, 0, 0, 0, 2]
        || hid_cfg_reply(&res, "set_bad_param", true)? != [0xA0, 0x88, 8, 0, 0, 0, 0, 1]
        || hid_cfg_reply(&res, "set_cap_oor", true)? != [0xA0, 0x88, 0, 0, 0, 0, 0, 2]
        || hid_cfg_reply(&res, "set_gain_oor", true)? != [0xA0, 0x88, 3, 0, 0, 0, 0, 2]
        || hid_cfg_reply(&res, "set_cap_mic", true)? != [0xA0, 0x88, 0, 2, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "set_cap_mix", true)? != [0xA0, 0x88, 0, 3, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "set_bal_40", true)? != [0xA0, 0x88, 2, 0x40, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "set_cap_hdmi", true)? != [0xA0, 0x88, 0, 1, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "set_mon_mix", true)? != [0xA0, 0x88, 1, 1, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "set_reset", true)? != [0xA0, 0x88, 0xFF, 0, 0, 0, 0, 0]
        || hid_cfg_reply(&res, "get_p0_rst", true)? != [0xA0, 0x87, 0, 0, 0, 128, 0x08, 0]
        || hid_cfg_reply(&res, "get_p1_rst", true)? != [0xA0, 0x87, 1, 0x23, 0xC3, 0xE8, 0, 0]
    {
        return Err(EmuError::Assertion(format!(
            "{target}: HID 0xA0 mixer reply mismatch"
        )));
    }

    let x_mic = &res.snapshot("after_cap_mic")?.x;
    if x_mic[0xD284] != 0x08
        || x_mic[0xD285] != 0xFF
        || x_mic[0xD286] != 0x08
        || x_mic[0xD287] != 0x00
        || (x_mic[0xD28E] & 0x03) != 0x01
    {
        return Err(EmuError::Assertion(format!(
            "{target}: capture=mic regs mismatch: D284..D287={:02X?} D28E=0x{:02X}",
            &x_mic[0xD284..0xD288],
            x_mic[0xD28E]
        )));
    }

    let x_mix = &res.snapshot("after_cap_mix")?.x;
    if x_mix[0xD284] != 0x09
        || x_mix[0xD286] != 0x08
        || x_mix[0xD287] != 0x40
        || (x_mix[0xD28E] & 0x03) != 0x01
    {
        return Err(EmuError::Assertion(format!(
            "{target}: capture=mix balance=0x40 regs mismatch: D284..D287={:02X?} D28E=0x{:02X}",
            &x_mix[0xD284..0xD288],
            x_mix[0xD28E]
        )));
    }

    let x_hm = &res.snapshot("after_cap_hdmi_mon_mix")?.x;
    if (x_hm[0xD28E] & 0x0F) != 0x06 || x_hm[0xD288] != 0x08 {
        return Err(EmuError::Assertion(format!(
            "{target}: capture=hdmi monitor=mix regs mismatch: D288=0x{:02X} D28E=0x{:02X}",
            x_hm[0xD288], x_hm[0xD28E]
        )));
    }

    let mon_usb_rep = hid_cfg_reply(&res, "set_mon_usb", true)?;
    if has_uac_out {
        if mon_usb_rep != [0xA0, 0x88, 1, 2, 0, 0, 0, 0] {
            return Err(EmuError::Assertion(format!(
                "{target}: monitor=usb_out failed: {}",
                hex_str(mon_usb_rep)
            )));
        }
        let x_mu = &res.snapshot("after_mon_usb")?.x;
        if (x_mu[0xD28E] & 0x0C) != 0x08
            || (x_mu[0xF01F] & 0x40) != 0x40
            || (x_mu[0xF016] & 0x80) != 0x00
        {
            return Err(EmuError::Assertion(format!(
                "{target}: monitor=usb_out HW mismatch: D28E=0x{:02X} F01F=0x{:02X} F016=0x{:02X}",
                x_mu[0xD28E], x_mu[0xF01F], x_mu[0xF016]
            )));
        }
    } else if mon_usb_rep != [0xA0, 0x88, 1, 0, 0, 0, 0, 3] {
        return Err(EmuError::Assertion(format!(
            "{target}: monitor=usb_out must return unsupported without UAC OUT: {}",
            hex_str(mon_usb_rep)
        )));
    }

    let x_rst = &res.snapshot("after_mixer_reset")?.x;
    if x_rst[0xD284..0xD28A] != [0x08, 0x00, 0x09, 0x00, 0x08, 0x00]
        || (x_rst[0xD28E] & 0x0F) != 0x01
        || (x_rst[0xF01F] & 0x40) != 0x00
    {
        return Err(EmuError::Assertion(format!(
            "{target}: mixer reset regs mismatch: D284..D289={:02X?} D28E=0x{:02X} F01F=0x{:02X}",
            &x_rst[0xD284..0xD28A],
            x_rst[0xD28E],
            x_rst[0xF01F]
        )));
    }

    let slave = res
        .model
        .codec_slave
        .as_ref()
        .ok_or_else(|| EmuError::Assertion("missing codec_slave in mixer test".into()))?;
    for expected_pair in [
        (0x32u8, 0xFCu8), // R25 AIN/ADC on when capture=mic/mix
        (0x32, 0xC0),     // R25 AIN/ADC off when mic muted or capture=hdmi/reset
        (0x01, 0xB0),     // R0  mic muted (0x30 | 0x80)
        (0x03, 0xB0),     // R1  mic muted
        (0x2B, 0x00),     // R21 LADC muted
        (0x2D, 0x00),     // R22 RADC muted
        (0x04, 0x80),     // R2  LOUT1V analog muted + ZC
        (0x07, 0x80),     // R3  ROUT1V analog muted + ZC + VU
        (0x50, 0x80),     // R40 LOUT2V analog muted + ZC
        (0x53, 0x80),     // R41 ROUT2V analog muted + ZC + VU
        (0x14, 0x00),     // R10 LDAC muted
        (0x17, 0x00),     // R11 RDAC muted + VU
        (0x0A, 0x08),     // R5  DACMU=1
        (0x01, 0x30),     // R0  mic unmuted (0x30)
        (0x03, 0x30),     // R1  mic unmuted
        (0x2B, 0x80),     // R21 LADC 0x80
        (0x2D, 0x80),     // R22 RADC 0x80
        (0x0A, 0x00),     // R5  DACMU=0
        (0x14, 0xFE),     // R10 LDAC -0.5 dB (hp_vol=0xD0 split)
        (0x17, 0xFE),     // R11 RDAC -0.5 dB + VU
        (0x04, 0xE2),     // R2  LOUT1V -23 dB (0x62 | ZC)
        (0x07, 0xE2),     // R3  ROUT1V -23 dB (0x62 | ZC) + VU
        (0x50, 0xE2),     // R40 LOUT2V -23 dB (0x62 | ZC)
        (0x53, 0xE2),     // R41 ROUT2V -23 dB (0x62 | ZC) + VU
    ] {
        if !slave.writes.contains(&expected_pair) {
            return Err(EmuError::Assertion(format!(
                "{target}: missing CJC8988 mixer write {expected_pair:?}"
            )));
        }
    }
    if !slave.bad_pin_mux.is_empty() || !slave.unexpected_addrs.is_empty() {
        return Err(EmuError::Assertion(format!(
            "{target}: CJC8988 I2C bus hygiene violation during mixer sync"
        )));
    }

    if has_uac_out {
        let cfg_desc = res.first_bytes("cfg")?;
        if cfg_desc.len() < 9 || cfg_desc[4] != 6 {
            return Err(EmuError::Assertion(format!(
                "{target}: UAC OUT config descriptor bNumInterfaces != 6"
            )));
        }
        let tlvs = parse_tlv(cfg_desc)?;
        let mut saw_as_out_ep = false;
        let mut saw_hid_if5 = false;
        let mut cur_if = -1i16;
        let mut cur_alt = 0u8;
        for (_pos, d) in &tlvs {
            if d.len() >= 9 && d[1] == 0x04 {
                cur_if = i16::from(d[2]);
                cur_alt = d[3];
                if cur_if == 5 && d[5] == 0x03 {
                    saw_hid_if5 = true;
                }
            } else if cur_if == 4
                && cur_alt == 1
                && d.len() >= 7
                && d[1] == 0x05
                && d[2] == 0x02
                && d[3] == 0x09
                && r16(d, 4) == 192
            {
                saw_as_out_ep = true;
            }
        }
        if !saw_as_out_ep || !saw_hid_if5 {
            return Err(EmuError::Assertion(format!(
                "{target}: UAC OUT descriptor missing EP 0x02 ({saw_as_out_ep}) or HID IF 5 ({saw_hid_if5})"
            )));
        }

        if res.first_bytes("out_get_if1")? != [1]
            || res.first_bytes("out_get_if0")? != [0]
            || res.first_bytes("fu5_mute_get0")? != [0]
            || res.first_bytes("fu5_mute_get1")? != [1]
        {
            return Err(EmuError::Assertion(format!(
                "{target}: UAC OUT GET_INTERFACE / FU 5 mute mismatch"
            )));
        }
        if hid_cfg_reply(&res, "get_p0_uac_on", true)? != [0xA0, 0x87, 0, 0, 0, 128, 0x18, 0]
            || hid_cfg_reply(&res, "get_p0_uac_off", true)? != [0xA0, 0x87, 0, 0, 0, 128, 0x08, 0]
        {
            return Err(EmuError::Assertion(format!(
                "{target}: MIXER_FLAG_UAC_OUT_ACTIVE toggle mismatch"
            )));
        }

        let x_on = &res.snapshot("uac_out_active")?.x;
        let x_mut = &res.snapshot("uac_out_muted")?.x;
        let x_off = &res.snapshot("uac_out_stopped")?.x;
        if (x_on[0xD090] & 0x03) != 0x02
            || (x_on[0xD093] & 0x73) != 0x20
            || (x_on[0xD095] & 0x20) != 0x00
            || (x_on[0xD096] & 0x77) != 0x11
            || (x_on[0xD09C] & 0x08) != 0x00
            || x_on[0xD09D] != 0x00
            || (x_on[0xF0B0] & 0x04) != 0x04
            || x_on[0xF025] != 0x40
            || x_on[0xF084] != 0x40
            || x_on[0xD288] != 0x08
            || x_on[0xD289] != 0x00
            || (x_on[0xD28E] & 0x0C) != 0x08
            || (x_on[0xF01F] & 0x40) != 0x40
            || (x_on[0xF016] & 0x80) != 0x00
            || x_on[0xF740] != 0x0D
            || x_on[0xF74B] != 0x8A
        {
            return Err(EmuError::Assertion(format!(
                "{target}: UAC OUT active HW mismatch: D090=0x{:02X} D093=0x{:02X} D095=0x{:02X} D096=0x{:02X} D09C=0x{:02X} D09D=0x{:02X} F0B0=0x{:02X} F025=0x{:02X} D288..89={:02X?} D28E=0x{:02X} F01F=0x{:02X} F016=0x{:02X} F740=0x{:02X} F74B=0x{:02X}",
                x_on[0xD090],
                x_on[0xD093],
                x_on[0xD095],
                x_on[0xD096],
                x_on[0xD09C],
                x_on[0xD09D],
                x_on[0xF0B0],
                x_on[0xF025],
                &x_on[0xD288..0xD28A],
                x_on[0xD28E],
                x_on[0xF01F],
                x_on[0xF016],
                x_on[0xF740],
                x_on[0xF74B]
            )));
        }
        if x_mut[0xD288] != 0x08
            || x_mut[0xD289] != 0x00
            || (x_mut[0xD28E] & 0x0C) != 0x08
            || (x_mut[0xF01F] & 0x40) != 0x40
            || x_mut[0xD09D] != 0x01
            || x_off[0xF740] != 0x00
            || (x_off[0xD28E] & 0x0C) != 0x00
            || (x_off[0xF01F] & 0x40) != 0x00
        {
            return Err(EmuError::Assertion(format!(
                "{target}: UAC OUT mute/stop HW mismatch: mut_D288..89={:02X?} mut_D28E=0x{:02X} mut_F01F=0x{:02X} mut_D09D=0x{:02X} off_F740=0x{:02X} off_D28E=0x{:02X} off_F01F=0x{:02X}",
                &x_mut[0xD288..0xD28A],
                x_mut[0xD28E],
                x_mut[0xF01F],
                x_mut[0xD09D],
                x_off[0xF740],
                x_off[0xD28E],
                x_off[0xF01F]
            )));
        }
        if slave.regs.get(&3) != Some(&0x1EE) || slave.regs.get(&25) != Some(&0x0C0) {
            return Err(EmuError::Assertion(format!(
                "{target}: UAC OUT stop did not restore CJC8988 R3=0x1EE / R25=0x0C0: R3={:?} R25={:?}",
                slave.regs.get(&3),
                slave.regs.get(&25)
            )));
        }
        let ep4_cfg =
            res.model.depcmd.iter().any(|&(_, ep, cmd, _, par1, _)| {
                ep == 4 && (cmd & 0x0F) == 1 && par1 == 0x0803_0600
            });
        let ep4_start = res
            .model
            .depcmd
            .iter()
            .any(|&(_, ep, cmd, _, _, _)| ep == 4 && (cmd & 0x0F) == 6);
        let ep4_end = res
            .model
            .depcmd
            .iter()
            .any(|&(_, ep, cmd, _, _, _)| ep == 4 && (cmd & 0x0F) == 8);
        let trb0_ctrl = u32::from_le_bytes(res.model.bm[0xF89C..0xF8A0].try_into().expect("4B"));
        let trb1_ctrl = u32::from_le_bytes(res.model.bm[0xF8AC..0xF8B0].try_into().expect("4B"));
        if !ep4_cfg
            || !ep4_start
            || !ep4_end
            || trb0_ctrl != 0x0000_0469
            || trb1_ctrl != 0x0000_0469
            || !res.model.dwc3_violations.is_empty()
        {
            return Err(EmuError::Assertion(format!(
                "{target}: EP4 DWC3 lifecycle mismatch: cfg={ep4_cfg} start={ep4_start} end={ep4_end} trb0=0x{trb0_ctrl:08X} trb1=0x{trb1_ctrl:08X} violations={:?}",
                res.model.dwc3_violations
            )));
        }
    }

    Ok((true, has_uac_out))
}

fn check_uvc_pu_backlight_aspect(
    code: &[u8],
    patched_code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<(), EmuError> {
    let cfg_live_addr = sym_u16(syms, "_cfg_live")?;
    let blank_flash = vec![0xFFu8; if v3 { 0x2_0000 } else { 0x1_0000 }];
    let (set_ok1_setup, set_ok1_data) = uvc_set(0x01, 2, 0, &1u16.to_le_bytes(), 0);
    let (set_ok0_setup, set_ok0_data) = uvc_set(0x01, 2, 0, &0u16.to_le_bytes(), 0);
    let (set_ok2_setup, set_ok2_data) = uvc_set(0x01, 2, 0, &2u16.to_le_bytes(), 0);
    let (set_bad3_setup, set_bad3_data) = uvc_set(0x01, 2, 0, &3u16.to_le_bytes(), 0);

    let script = vec![
        HostStep::control_in("cfg", gd(2, 0, 2048, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("pu_info", uvc_get(0x86, 0x01, 2, 0, 1, 0)),
        HostStep::control_in("pu_min", uvc_get(0x82, 0x01, 2, 0, 2, 0)),
        HostStep::control_in("pu_max", uvc_get(0x83, 0x01, 2, 0, 2, 0)),
        HostStep::control_in("pu_res", uvc_get(0x84, 0x01, 2, 0, 2, 0)),
        HostStep::control_in("pu_def", uvc_get(0x87, 0x01, 2, 0, 2, 0)),
        HostStep::control_in("pu_cur0", uvc_get(0x81, 0x01, 2, 0, 2, 0)),
        HostStep::control_in("vc_err_get", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
        HostStep::control_out("pu_set1", set_ok1_setup, set_ok1_data),
        HostStep::control_in("pu_cur1", uvc_get(0x81, 0x01, 2, 0, 2, 0)),
        HostStep::snapshot("after_set1"),
        HostStep::control_out("pu_set0", set_ok0_setup, set_ok0_data.clone()),
        HostStep::control_in("pu_cur_back0", uvc_get(0x81, 0x01, 2, 0, 2, 0)),
        HostStep::snapshot("after_set0"),
        HostStep::control_out("pu_set2", set_ok2_setup, set_ok2_data),
        HostStep::control_in("pu_cur2", uvc_get(0x81, 0x01, 2, 0, 2, 0)),
        HostStep::snapshot("after_set2"),
        HostStep::control_out("pu_set0b", set_ok0_setup, set_ok0_data.clone()),
        HostStep::control_out("pu_set_bad3", set_bad3_setup, set_bad3_data),
        HostStep::control_in("vc_err_bad3", uvc_get(0x81, 0x02, 0, 0, 1, 0)),
    ];
    let res = run_emu(code, &blank_flash, script, v3, 4, 0xFF, 8_000_000)?;

    let cfg_bytes = res.first_bytes("cfg")?;
    let tlvs = parse_tlv(cfg_bytes)?;
    let pu = tlvs
        .iter()
        .find(|(_, d)| d.len() == 11 && d[1] == 0x24 && d[2] == 0x05 && d[3] == 0x02)
        .map(|(_, d)| d.as_slice())
        .ok_or_else(|| EmuError::Assertion(format!("{target}: missing PU descriptor")))?;
    let exp_bm1 = 1u8;
    if pu[8] != 0x1F || pu[9] != exp_bm1 {
        return Err(EmuError::Assertion(format!(
            "{target}: PU bmControls=[0x{:02X}, 0x{:02X}], want [0x1F, 0x{:02X}]",
            pu[8], pu[9], exp_bm1
        )));
    }

    if res.first_bytes("pu_info")? != [0x03]
        || r16(res.first_bytes("pu_min")?, 0) != 0
        || r16(res.first_bytes("pu_max")?, 0) != 2
        || r16(res.first_bytes("pu_res")?, 0) != 1
        || r16(res.first_bytes("pu_def")?, 0) != 0
        || r16(res.first_bytes("pu_cur0")?, 0) != 0
        || !res.first("pu_set1")?.outcome.is_ok()
        || r16(res.first_bytes("pu_cur1")?, 0) != 1
        || res.snapshot("after_set1")?.x[cfg_live_addr + 19] != 1
        || !res.first("pu_set0")?.outcome.is_ok()
        || r16(res.first_bytes("pu_cur_back0")?, 0) != 0
        || res.snapshot("after_set0")?.x[cfg_live_addr + 19] != 0
        || !res.first("pu_set2")?.outcome.is_ok()
        || r16(res.first_bytes("pu_cur2")?, 0) != 2
        || res.snapshot("after_set2")?.x[cfg_live_addr + 19] != 2
        || !res.first("pu_set0b")?.outcome.is_ok()
        || !res.first("pu_set_bad3")?.outcome.is_stall()
        || res.first_bytes("vc_err_bad3")? != [0x04]
    {
        return Err(EmuError::Assertion(format!(
            "{target}: V2 PU Backlight Comp (CS=0x01) aspect control mismatch"
        )));
    }

    // Patched V2 image has MSCF aspect_mode=1: verify GET_DEF == 1 and SET_CUR(0) preserves GET_DEF.
    let res_p = run_emu(
        patched_code,
        &blank_flash,
        vec![
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("pu_def", uvc_get(0x87, 0x01, 2, 0, 2, 0)),
            HostStep::control_in("pu_cur", uvc_get(0x81, 0x01, 2, 0, 2, 0)),
            HostStep::control_out("pu_set0", set_ok0_setup, set_ok0_data),
            HostStep::control_in("pu_cur_after", uvc_get(0x81, 0x01, 2, 0, 2, 0)),
            HostStep::control_in("pu_def_after", uvc_get(0x87, 0x01, 2, 0, 2, 0)),
        ],
        v3,
        4,
        0xFF,
        6_000_000,
    )?;
    if r16(res_p.first_bytes("pu_def")?, 0) != 1
        || r16(res_p.first_bytes("pu_cur")?, 0) != 1
        || r16(res_p.first_bytes("pu_cur_after")?, 0) != 0
        || r16(res_p.first_bytes("pu_def_after")?, 0) != 1
    {
        return Err(EmuError::Assertion(format!(
            "{target}: patched V2 PU CS=0x01 GET_DEF/GET_CUR mismatch"
        )));
    }
    Ok(())
}

fn check_spi_uid_iserial(
    code: &[u8],
    patched_code: &[u8],
    target: &str,
    v3: bool,
    v3_uac_mode: V3UacMode,
) -> Result<bool, EmuError> {
    let has_spi_uid = true;
    let blank_flash = vec![0xFFu8; if v3 { 0x2_0000 } else { 0x1_0000 }];
    let test_uid: [u8; 16] = [
        0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x10, 0x20, 0x30,
        0x4F,
    ];

    let run_uid = |fw: &[u8],
                   flash: &[u8],
                   speed: u8,
                   uid: Option<[u8; 16]>,
                   strict: bool|
     -> Result<ProfileResult, EmuError> {
        let mut opts = if v3 {
            ProfileOptions::v3(speed)
        } else {
            ProfileOptions::v2(speed)
        };
        opts.cfg.spi_uid = uid;
        opts.cfg.spi_uid_zbit_strict = strict;
        opts.max_insns = Some(6_000_000);
        run_profile(
            fw,
            flash,
            vec![HostStep::control_in("str3", gd(3, 3, 255, 0x0409))],
            opts,
        )
    };

    if !has_spi_uid {
        let res = run_uid(code, &blank_flash, 4, Some(test_uid), true)?;
        if res.first_bytes("str3")? != utf16_desc("20210623").as_slice() {
            return Err(EmuError::Assertion(format!(
                "{target}: expected fixed fallback serial without SPI UID"
            )));
        }
        return Ok(false);
    }

    let (exp_uid_str, exp_fb_ss) = if v3 {
        match v3_uac_mode {
            V3UacMode::Standard3Alt => ("DEADBEEF0123456789ABCDEF1020304F", "20210623"),
            V3UacMode::Uac6ch16 => ("DEADBEEF0123456789ABCDEF10203040", "20210624"),
            V3UacMode::Uac6ch24 => ("DEADBEEF0123456789ABCDEF10203041", "20210625"),
        }
    } else {
        ("DEADBEEF0123456789ABCDEF1020304F", "20210623")
    };

    // 1. Blank flash + valid UID (Zbit-strict 0x4B 00 00 00 FF) -> 32-char uppercase hex on SS & HS.
    for speed in [4u8, 0u8] {
        let res = run_uid(code, &blank_flash, speed, Some(test_uid), true)?;
        if res.first_bytes("str3")? != utf16_desc(exp_uid_str).as_slice() {
            return Err(EmuError::Assertion(format!(
                "{target}: speed={speed} SPI UID iSerial mismatch (want {exp_uid_str})"
            )));
        }
        let has_reset = res
            .model
            .flash_log
            .iter()
            .any(|(pfx, len)| *len == 8 && pfx.as_slice() == [0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        let has_rduid = res
            .model
            .flash_log
            .iter()
            .any(|(pfx, len)| *len == 21 && pfx.as_slice() == [0x4B, 0x00, 0x00, 0x00, 0xFF]);
        if !has_reset || !has_rduid {
            return Err(EmuError::Assertion(format!(
                "{target}: speed={speed} missing 8x0xFF reset or 0x4B 00 00 00 FF (21B) in flash_log: {:?}",
                res.model.flash_log
            )));
        }
    }

    // 1b. 64-bit SPI UID (bytes 8..15 all 0xFF) trims cleanly to 16-char uppercase hex.
    let uid64: [u8; 16] = [
        0xF5, 0x5E, 0x41, 0x17, 0x20, 0x3A, 0x54, 0x58, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF,
    ];
    let exp_uid64 = if v3 {
        match v3_uac_mode {
            V3UacMode::Standard3Alt => "F55E4117203A5458",
            V3UacMode::Uac6ch16 => "F55E4117203A5459",
            V3UacMode::Uac6ch24 => "F55E4117203A545A",
        }
    } else {
        "F55E4117203A5458"
    };
    let res64 = run_uid(code, &blank_flash, 4, Some(uid64), true)?;
    if res64.first_bytes("str3")? != utf16_desc(exp_uid64).as_slice() {
        return Err(EmuError::Assertion(format!(
            "{target}: 64-bit SPI UID trim mismatch (want {exp_uid64})"
        )));
    }

    // 2. Explicit factory flash serial still wins over SPI UID.
    let mut flash_explicit = blank_flash.clone();
    let exp_flash_ser = if v3 {
        flash_explicit[0x018040..0x018050].copy_from_slice(b"2026112400002135");
        match v3_uac_mode {
            V3UacMode::Standard3Alt => "2026112400002135",
            V3UacMode::Uac6ch16 => "2026112400002136",
            V3UacMode::Uac6ch24 => "2026112400002137",
        }
    } else {
        flash_explicit[0x0FC40..0x0FC48].copy_from_slice(&[2, 0, 2, 6, 0, 5, 2, 1]);
        "20260521"
    };
    let res_flash = run_uid(code, &flash_explicit, 4, Some(test_uid), true)?;
    if res_flash.first_bytes("str3")? != utf16_desc(exp_flash_ser).as_slice() {
        return Err(EmuError::Assertion(format!(
            "{target}: explicit flash serial did not override SPI UID (want {exp_flash_ser})"
        )));
    }

    // 3. MSCF serial_override ("20260105") still wins over SPI UID.
    let res_ovr = run_uid(patched_code, &blank_flash, 4, Some(test_uid), true)?;
    if res_ovr.first_bytes("str3")? != utf16_desc("20260105").as_slice() {
        return Err(EmuError::Assertion(format!(
            "{target}: MSCF serial_override did not override SPI UID"
        )));
    }

    // 4. All-0x00 and all-0xFF UIDs fall back to fixed serial ("20210623" / 6ch bump).
    for bad_uid in [[0x00u8; 16], [0xFFu8; 16]] {
        let res_bad = run_uid(code, &blank_flash, 4, Some(bad_uid), true)?;
        if res_bad.first_bytes("str3")? != utf16_desc(exp_fb_ss).as_slice() {
            return Err(EmuError::Assertion(format!(
                "{target}: invalid UID 0x{:02X}x16 did not fall back to {exp_fb_ss}",
                bad_uid[0]
            )));
        }
    }

    Ok(true)
}

const V2_NVS_SEC0: usize = 0x01_0000;
const V2_NVS_SEC1: usize = 0x01_1000;
const V3_NVS_SEC0: usize = 0x01_D000;
const V3_NVS_SEC1: usize = 0x01_E000;
const NVS_SEC_LEN: usize = 0x1000;
const V3_OSD0_ADDR: usize = 0x01_A000;
const V3_OSD0_LEN: usize = 0x2800;
const V3_OSD1_ADDR: usize = 0x01_F000;
const V3_OSD1_LEN: usize = 0x2800;
const SPI_WR_ERASE_OPS: [u8; 6] = [0x02, 0x20, 0x52, 0xD8, 0xC7, 0x60];

struct NvsCtx<'a> {
    code: &'a [u8],
    patched_code: &'a [u8],
    syms: &'a BTreeMap<String, u32>,
    target: &'a str,
    v3: bool,
    has_tx: bool,
    has_spdif: bool,
    has_aspect: bool,
    has_ext_codec: bool,
    has_mixer: bool,
    has_uac_out: bool,
    hid_if: u8,
    nvs_state_addr: usize,
    nvs_pending_addr: usize,
}

impl NvsCtx<'_> {
    fn sec0(&self) -> usize {
        if self.v3 { V3_NVS_SEC0 } else { V2_NVS_SEC0 }
    }

    fn sec1(&self) -> usize {
        if self.v3 { V3_NVS_SEC1 } else { V2_NVS_SEC1 }
    }

    fn reenum_addr(&self) -> u16 {
        if self.v3 { 0x3F02 } else { 0x7F02 }
    }

    fn wait_nvs_idle(&self) -> HostStep {
        let st_addr = self.nvs_state_addr;
        let pend_addr = self.nvs_pending_addr;
        HostStep::hdmi_wait_cond(
            "nvs_idle",
            WaitCond::new(move |c, _| c.x[st_addr] == 0 && c.x[pend_addr] == 0),
            10_000_000,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run_sim<F>(
        &self,
        fw: &[u8],
        flash_bytes: &[u8],
        script: Vec<HostStep>,
        check_forbidden_spi: bool,
        allow_reenum: bool,
        max_insns: u64,
        hook: F,
    ) -> Result<ProfileResult, EmuError>
    where
        F: FnMut(&mut crate::cpu::C51, &mut crate::periph::ChipModel),
    {
        let mut cfg = if self.v3 {
            ChipModelConfig::v3(4)
        } else {
            ChipModelConfig::v2(4)
        };
        cfg.writable_flash = true;
        cfg.reenum_flag_addr = Some(self.reenum_addr());
        cfg.p2_pin_mask = 0xFF;
        cfg.track_sfr_writes = true;
        if self.has_ext_codec {
            cfg.codec_i2c = Some(CodecI2cConfig {
                respond: true,
                stuck_scl_low: false,
            });
            if self.has_mixer {
                cfg.p0_val = Some(0xCB);
            }
        }
        let opts = ProfileOptions {
            cfg,
            max_insns: Some(max_insns),
            check_forbidden_spi,
            check_pin_mux: !allow_reenum,
            check_canaries: !allow_reenum,
            x3f02_canary: !allow_reenum && self.v3,
            wait_for_idle_ring: allow_reenum,
            ..ProfileOptions::default()
        };
        run_profile_with_hook(fw, flash_bytes, script, opts, hook)
    }
}

fn encode_nvs_slot(seq: u32, policy: &[u8; 13], mixer: Option<&[u8; 9]>) -> [u8; 32] {
    let mut rec = [0u8; 32];
    rec[0] = b'N';
    rec[1] = b'V';
    rec[2] = 1;
    rec[3] = if mixer.is_some() { 0x03 } else { 0x01 };
    rec[4..8].copy_from_slice(&seq.to_le_bytes());
    rec[8..21].copy_from_slice(policy);
    if let Some(m) = mixer {
        rec[21..30].copy_from_slice(m);
    }
    let crc = crc16_ccitt_false(&rec[..30]);
    rec[30..32].copy_from_slice(&crc.to_le_bytes());
    rec
}

fn encode_nvs_tx_slot(seq: u32, tx9: &[u8; 9]) -> [u8; 32] {
    let mut rec = [0u8; 32];
    rec[0] = b'N';
    rec[1] = b'V';
    rec[2] = 1;
    rec[3] = 0x04;
    rec[4..8].copy_from_slice(&seq.to_le_bytes());
    rec[8..17].copy_from_slice(tx9);
    let crc = crc16_ccitt_false(&rec[..30]);
    rec[30..32].copy_from_slice(&crc.to_le_bytes());
    rec
}

fn make_nvs_flash(v3: bool) -> Vec<u8> {
    let mut buf = vec![0xFFu8; 0x4_0000];
    if v3 {
        buf[0x01_8040..0x01_8050].copy_from_slice(b"9999888877776666");
        for i in 0..V3_OSD0_LEN {
            buf[V3_OSD0_ADDR + i] = (((i * 31) ^ 0x5A) & 0xFF) as u8;
        }
        for i in 0..V3_OSD1_LEN {
            buf[V3_OSD1_ADDR + i] = (((i * 47) ^ 0xC3) & 0xFF) as u8;
        }
    } else {
        buf[0x00_FC40..0x00_FC48].copy_from_slice(&[9, 8, 7, 6, 5, 4, 3, 2]);
    }
    for (i, byte) in buf.iter_mut().enumerate().take(0x1000usize) {
        *byte = (((i * 17) ^ 0x3C) & 0xFF) as u8;
    }
    buf
}

fn flash_op_addr(cmd: &[u8]) -> Option<usize> {
    if cmd.len() >= 4 {
        Some((usize::from(cmd[1]) << 16) | (usize::from(cmd[2]) << 8) | usize::from(cmd[3]))
    } else {
        None
    }
}

fn count_spi_wr_erase(log: &[(Vec<u8>, usize)]) -> usize {
    log.iter()
        .filter(|(cmd, _)| cmd.first().is_some_and(|op| SPI_WR_ERASE_OPS.contains(op)))
        .count()
}

fn push_policy_sets(script: &mut Vec<HostStep>, numbered: bool, hid_if: u8, policy: &[u8; 13]) {
    let keys: [u8; 13] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 19, 20];
    for (&k, &v) in keys.iter().zip(policy.iter()) {
        script.extend(hid_cfg_steps(
            &format!("pk_{k}"),
            [0xA0, 0x03, k, v, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
}

fn push_mixer_sets(script: &mut Vec<HostStep>, hid_if: u8, mixer: &[u8; 9]) {
    for (p, &v) in mixer[..8].iter().enumerate() {
        script.extend(hid_cfg_steps(
            &format!("mx_{p}"),
            [0xA0, 0x08, p as u8, v, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }
}

fn push_read_live_24(script: &mut Vec<HostStep>, prefix: &str, numbered: bool, hid_if: u8) {
    for ofs in (0..24u8).step_by(4) {
        script.extend(hid_cfg_steps(
            &format!("{prefix}_{ofs}"),
            [0xA0, 0x01, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
}

fn assert_nvs_status(
    res: &ProfileResult,
    name: &str,
    numbered: bool,
    exp: [u8; 6],
) -> Result<(), EmuError> {
    let rep = hid_cfg_reply(res, name, numbered)?;
    let want = [0xA0, 0x8B, exp[0], exp[1], exp[2], exp[3], exp[4], exp[5]];
    if rep != want {
        return Err(EmuError::Assertion(format!(
            "{name}: got {}, want {}",
            hex_str(rep),
            hex_str(&want)
        )));
    }
    Ok(())
}

fn check_nvs_save_reload_and_reset(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let mscf_off = find_mscf(ctx.patched_code, ctx.v3)?;
    let patched_def_body: [u8; 24] = ctx.patched_code[mscf_off + 22..mscf_off + 46]
        .try_into()
        .expect("24-byte body");

    let saved_policy: [u8; 13] = [0, 2, 0, 4, 0, 0, 0, 72, 33, 64, 28, 0, 0];
    let saved_mixer: [u8; 9] = [
        3,
        if ctx.has_uac_out { 3 } else { 1 },
        0x40,
        0x2A,
        1,
        0x90,
        0xB8,
        1,
        1,
    ];
    let mut exp_saved_body = [0u8; 24];
    exp_saved_body[0..11].copy_from_slice(&saved_policy[0..11]);
    exp_saved_body[11..19].copy_from_slice(b"20260105");
    exp_saved_body[19] = saved_policy[11];
    exp_saved_body[20] = saved_policy[12];
    exp_saved_body[21] = 2; // rgb_limit=on overrides patched_def_body[21]=1 (off)
    exp_saved_body[22] = 0; // low_latency=auto overrides patched_def_body[22]=1 (genlock)

    let flash0 = make_flash_with_serial(ctx.v3);
    let mut s1 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s1.extend(hid_cfg_steps(
        "st_init",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "bad_ff",
        [0xA0, 0x0B, 0xFF, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "bad_03",
        [0xA0, 0x0B, 0x03, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    push_policy_sets(&mut s1, numbered, hid_if, &saved_policy);
    s1.extend(hid_cfg_steps(
        "pk_21",
        [0xA0, 0x03, 21, 2, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "pk_22",
        [0xA0, 0x03, 22, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    if ctx.has_mixer {
        push_mixer_sets(&mut s1, hid_if, &saved_mixer);
    }
    s1.extend(hid_cfg_steps(
        "save1",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(ctx.wait_nvs_idle());
    s1.extend(hid_cfg_steps(
        "st_s1",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    // Multi-save in-sector append: slot 0 -> slot 1 -> slot 2 with 0 erases.
    s1.extend(hid_cfg_steps(
        "mut2",
        [0xA0, 0x03, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "save2",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(ctx.wait_nvs_idle());
    s1.extend(hid_cfg_steps(
        "st_s2",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "mut3",
        [0xA0, 0x03, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "save3",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(ctx.wait_nvs_idle());
    s1.extend(hid_cfg_steps(
        "st_s3",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let res1 = ctx.run_sim(
        ctx.patched_code,
        &flash0,
        s1,
        false,
        false,
        25_000_000,
        |_, _| {},
    )?;
    let mix_bit = if ctx.has_mixer { 0x08 } else { 0x00 };
    assert_nvs_status(&res1, "st_init", numbered, [0, 0, 0x02, 0xFF, 0, 0])?;
    assert_nvs_status(&res1, "bad_ff", numbered, [0, 5, 0, 0, 0, 1])?;
    assert_nvs_status(&res1, "bad_03", numbered, [0, 5, 0, 0, 0, 1])?;
    if hid_cfg_reply(&res1, "save1", numbered)?[2] != 1
        || hid_cfg_reply(&res1, "save1", numbered)?[7] != 0
    {
        return Err(EmuError::Assertion(format!(
            "{}: save1 reply mismatch",
            ctx.target
        )));
    }
    assert_nvs_status(&res1, "st_s1", numbered, [0, 0, 0x03 | mix_bit, 0, 1, 0])?;
    assert_nvs_status(&res1, "st_s2", numbered, [0, 0, 0x03 | mix_bit, 1, 2, 0])?;
    assert_nvs_status(&res1, "st_s3", numbered, [0, 0, 0x03 | mix_bit, 2, 3, 0])?;
    if res1.model.se_count != 0 || res1.model.pp_count != 3 {
        return Err(EmuError::Assertion(format!(
            "{}: multi-save append counts se={} pp={} (want 0/3)",
            ctx.target, res1.model.se_count, res1.model.pp_count
        )));
    }

    // Boot 2: fresh C51 on resulting flash verifies reload, UVC defs, serial_override, and Reset.
    let mut s2 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(100_000),
    ];
    s2.extend(hid_cfg_steps(
        "info_nvs",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s2.extend(hid_cfg_steps(
        "st_boot2",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    push_read_live_24(&mut s2, "live_nvs", numbered, hid_if);
    for ofs in (0..24u8).step_by(4) {
        s2.extend(hid_cfg_steps(
            &format!("def_nvs_{ofs}"),
            [0xA0, 0x02, ofs, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    s2.push(HostStep::control_in(
        "pu_sharp_def_nvs",
        uvc_get(0x87, 0x08, 2, 0, 2, 0),
    ));
    if ctx.has_aspect {
        s2.push(HostStep::control_in(
            "pu_aspect_def_nvs",
            uvc_get(0x87, 0x01, 2, 0, 2, 0),
        ));
    }
    if ctx.has_mixer {
        s2.extend(hid_cfg_steps(
            "mix0_nvs",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
        s2.extend(hid_cfg_steps(
            "mix1_nvs",
            [0xA0, 0x07, 1, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }
    if ctx.has_tx {
        s2.extend(hid_cfg_steps(
            "edid_ovr",
            [0xA0, 0x05, 1, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    if ctx.v3 {
        s2.extend(hid_cfg_steps(
            "tg_on",
            [0xA0, 0x09, 1, 1, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }
    s2.extend(hid_cfg_steps(
        "nvs_reset",
        [0xA0, 0x0B, 2, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s2.push(ctx.wait_nvs_idle());
    s2.push(HostStep::wait(60_000));
    s2.extend(hid_cfg_steps(
        "st_rst",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s2.extend(hid_cfg_steps(
        "info_rst",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    push_read_live_24(&mut s2, "live_rst", numbered, hid_if);
    s2.push(HostStep::control_in(
        "pu_sharp_def_rst",
        uvc_get(0x87, 0x08, 2, 0, 2, 0),
    ));
    if ctx.has_aspect {
        s2.push(HostStep::control_in(
            "pu_aspect_def_rst",
            uvc_get(0x87, 0x01, 2, 0, 2, 0),
        ));
    }
    if ctx.has_mixer {
        s2.extend(hid_cfg_steps(
            "mix0_rst",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
        s2.extend(hid_cfg_steps(
            "mix1_rst",
            [0xA0, 0x07, 1, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }
    if ctx.v3 {
        s2.extend(hid_cfg_steps(
            "tg_after_rst",
            [0xA0, 0x09, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }

    let res2 = ctx.run_sim(
        ctx.patched_code,
        &res1.model.flash,
        s2,
        false,
        false,
        25_000_000,
        |_, _| {},
    )?;
    if res2.first_bytes("str3")? != utf16_desc("20260105").as_slice() {
        return Err(EmuError::Assertion(format!(
            "{}: NVS reload clobbered MSCF serial_override",
            ctx.target
        )));
    }
    if hid_cfg_reply(&res2, "info_nvs", numbered)?[5] != 4 {
        return Err(EmuError::Assertion(format!(
            "{}: NVS boot cfg_source={}, want 4",
            ctx.target,
            hid_cfg_reply(&res2, "info_nvs", numbered)?[5]
        )));
    }
    assert_nvs_status(&res2, "st_boot2", numbered, [0, 0, 0x03 | mix_bit, 2, 3, 0])?;
    if read_24b_body(&res2, "live_nvs", numbered)? != exp_saved_body
        || read_24b_body(&res2, "def_nvs", numbered)? != patched_def_body
        || r16(res2.first_bytes("pu_sharp_def_nvs")?, 0) != 0
    {
        return Err(EmuError::Assertion(format!(
            "{}: NVS reload body/default/sharpness mismatch",
            ctx.target
        )));
    }
    if ctx.has_aspect && r16(res2.first_bytes("pu_aspect_def_nvs")?, 0) != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: V2 NVS reload pu_aspect_def != 0",
            ctx.target
        )));
    }
    if ctx.has_mixer {
        let m0 = hid_cfg_reply(&res2, "mix0_nvs", true)?;
        let m1 = hid_cfg_reply(&res2, "mix1_nvs", true)?;
        if m0[3..6] != [saved_mixer[0], saved_mixer[1], saved_mixer[2]]
            || (m0[6] & 0x03) != 0x03
            || m1[3..6] != [saved_mixer[3], saved_mixer[5], saved_mixer[6]]
        {
            return Err(EmuError::Assertion(format!(
                "{}: NVS reload mixer mismatch: {} / {}",
                ctx.target,
                hex_str(m0),
                hex_str(m1)
            )));
        }
    }

    assert_nvs_status(&res2, "st_rst", numbered, [0, 0, 0x02, 0xFF, 0, 0])?;
    if hid_cfg_reply(&res2, "info_rst", numbered)?[5] != 0
        || read_24b_body(&res2, "live_rst", numbered)? != patched_def_body
        || r16(res2.first_bytes("pu_sharp_def_rst")?, 0) != 1
    {
        return Err(EmuError::Assertion(format!(
            "{}: NVS Reset live/source/sharpness restore mismatch",
            ctx.target
        )));
    }
    if ctx.has_aspect && r16(res2.first_bytes("pu_aspect_def_rst")?, 0) != 1 {
        return Err(EmuError::Assertion(format!(
            "{}: V2 NVS Reset pu_aspect_def != 1",
            ctx.target
        )));
    }
    if ctx.has_mixer {
        let m0 = hid_cfg_reply(&res2, "mix0_rst", true)?;
        let m1 = hid_cfg_reply(&res2, "mix1_rst", true)?;
        if m0[3..6] != [0, 0, 128] || (m0[6] & 0x03) != 0 || m1[3..6] != [0x23, 0xC3, 0xE8] {
            return Err(EmuError::Assertion(format!(
                "{}: NVS Reset mixer restore mismatch: {} / {}",
                ctx.target,
                hex_str(m0),
                hex_str(m1)
            )));
        }
    }
    if ctx.v3 {
        let tg = hid_cfg_reply(&res2, "tg_after_rst", true)?;
        if tg[0..4] != [0xA0, 0x89, 0, 0] || tg[7] != 0 {
            return Err(EmuError::Assertion(format!(
                "{}: V3 NVS Reset did not clear testgen_mode: {}",
                ctx.target,
                hex_str(tg)
            )));
        }
    }
    if !res2.model.flash[ctx.sec0()..ctx.sec0() + NVS_SEC_LEN]
        .iter()
        .all(|&b| b == 0xFF)
        || !res2.model.flash[ctx.sec1()..ctx.sec1() + NVS_SEC_LEN]
            .iter()
            .all(|&b| b == 0xFF)
    {
        return Err(EmuError::Assertion(format!(
            "{}: NVS Reset did not erase both NVS sectors to 0xFF",
            ctx.target
        )));
    }

    // Boot 3: verify reboot after Reset boots to factory defaults (has_saved=0, cfg_source=0).
    let mut s3 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s3.extend(hid_cfg_steps(
        "info3",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s3.extend(hid_cfg_steps(
        "st3",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    push_read_live_24(&mut s3, "live3", numbered, hid_if);

    let res3 = ctx.run_sim(
        ctx.patched_code,
        &res2.model.flash,
        s3,
        true,
        false,
        15_000_000,
        |_, _| {},
    )?;
    if hid_cfg_reply(&res3, "info3", numbered)?[5] != 0
        || read_24b_body(&res3, "live3", numbered)? != patched_def_body
    {
        return Err(EmuError::Assertion(format!(
            "{}: post-reset reboot did not load MSCF defaults",
            ctx.target
        )));
    }
    assert_nvs_status(&res3, "st3", numbered, [0, 0, 0x02, 0xFF, 0, 0])?;
    Ok(())
}

fn check_nvs_rollover_and_power_cut(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let mix_bit = if ctx.has_mixer { 0x08 } else { 0x00 };

    let mut flash_128 = make_nvs_flash(ctx.v3);
    let seed_pol: [u8; 13] = [0, 1, 0, 2, 0, 0, 0, 51, 52, 53, 54, 0, 0];
    let seed_mix: [u8; 9] = [1, 0, 128, 20, 0, 195, 240, 0, 0];
    for slot in 0..128usize {
        let mut pol = seed_pol;
        pol[7] = (40 + (slot % 40)) as u8;
        let rec = encode_nvs_slot(
            (slot + 1) as u32,
            &pol,
            if ctx.has_mixer { Some(&seed_mix) } else { None },
        );
        let ofs = ctx.sec0() + slot * 32;
        flash_128[ofs..ofs + 32].copy_from_slice(&rec);
    }

    let roll_pol: [u8; 13] = [
        1,
        2,
        1,
        3,
        1,
        u8::from(ctx.has_spdif),
        u8::from(ctx.has_tx),
        65,
        45,
        55,
        40,
        u8::from(ctx.has_aspect),
        1,
    ];
    let roll_mix: [u8; 9] = [2, 1, 0x60, 0x1F, 1, 0xA8, 0xCC, 0, 1];
    let exp_roll_rec = encode_nvs_slot(
        129,
        &roll_pol,
        if ctx.has_mixer { Some(&roll_mix) } else { None },
    );

    let build_rollover_script = || {
        let mut sc = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::wait(60_000),
        ];
        sc.extend(hid_cfg_steps(
            "st_pre",
            [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        push_policy_sets(&mut sc, numbered, hid_if, &roll_pol);
        if ctx.has_mixer {
            push_mixer_sets(&mut sc, hid_if, &roll_mix);
        }
        sc.extend(hid_cfg_steps(
            "save_129",
            [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        sc.push(ctx.wait_nvs_idle());
        sc.extend(hid_cfg_steps(
            "st_post",
            [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        sc
    };

    // 1. Clean 128-slot ping-pong rollover: Sector 1 slot 0 written BEFORE Sector 0 erased.
    let res_roll = ctx.run_sim(
        ctx.code,
        &flash_128,
        build_rollover_script(),
        false,
        false,
        25_000_000,
        |_, _| {},
    )?;
    assert_nvs_status(
        &res_roll,
        "st_pre",
        numbered,
        [0, 0, 0x03 | mix_bit, 127, 128, 0],
    )?;
    assert_nvs_status(
        &res_roll,
        "st_post",
        numbered,
        [0, 0, 0x07 | mix_bit, 0, 129, 0],
    )?;

    let idx_pp_sec1 = res_roll
        .model
        .flash_log
        .iter()
        .position(|(cmd, _)| cmd.first() == Some(&0x02) && flash_op_addr(cmd) == Some(ctx.sec1()))
        .ok_or_else(|| EmuError::Assertion(format!("{}: missing 0x02 at sec1", ctx.target)))?;
    let idx_se_sec0 = res_roll
        .model
        .flash_log
        .iter()
        .position(|(cmd, _)| cmd.first() == Some(&0x20) && flash_op_addr(cmd) == Some(ctx.sec0()))
        .ok_or_else(|| EmuError::Assertion(format!("{}: missing 0x20 at sec0", ctx.target)))?;
    if idx_pp_sec1 >= idx_se_sec0 {
        return Err(EmuError::Assertion(format!(
            "{}: rollover erased sec0 ({idx_se_sec0}) before committing sec1 ({idx_pp_sec1})",
            ctx.target
        )));
    }
    if res_roll
        .model
        .spi_ops
        .iter()
        .any(|&(op, _)| matches!(op, 0x52 | 0xD8 | 0xC7 | 0x60))
        || res_roll.model.se_count != 1
        || res_roll.model.pp_count != 1
    {
        return Err(EmuError::Assertion(format!(
            "{}: rollover used forbidden erase or bad counts (se={}, pp={})",
            ctx.target, res_roll.model.se_count, res_roll.model.pp_count
        )));
    }
    if !res_roll.model.flash[ctx.sec0()..ctx.sec0() + NVS_SEC_LEN]
        .iter()
        .all(|&b| b == 0xFF)
        || res_roll.model.flash[ctx.sec1()..ctx.sec1() + 32] != exp_roll_rec
        || res_roll.model.flash[..ctx.sec0()] != flash_128[..ctx.sec0()]
        || res_roll.model.flash[ctx.sec1() + NVS_SEC_LEN..] != flash_128[ctx.sec1() + NVS_SEC_LEN..]
    {
        return Err(EmuError::Assertion(format!(
            "{}: rollover modified adjacent FW/serial/OSD regions or bad sec0/sec1 contents",
            ctx.target
        )));
    }

    // 2. Power-cut during Sector 0 erase (0x20 #1): Sector 1 slot 0 (seq=129) survives and boots.
    let res_cut = ctx.run_sim(
        ctx.code,
        &flash_128,
        build_rollover_script(),
        false,
        false,
        25_000_000,
        |_, m| {
            m.power_cut_on_spi_op = Some((0x20, 1));
        },
    )?;
    if !res_cut.model.power_cut_triggered {
        return Err(EmuError::Assertion(format!(
            "{}: rollover erase power-cut hook did not trigger",
            ctx.target
        )));
    }
    if res_cut.model.flash[ctx.sec1()..ctx.sec1() + 32] != exp_roll_rec {
        return Err(EmuError::Assertion(format!(
            "{}: seq=129 was not committed to sec1 before erase power-cut",
            ctx.target
        )));
    }
    let mut s_reboot_cut = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s_reboot_cut.extend(hid_cfg_steps(
        "info_cut",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_reboot_cut.extend(hid_cfg_steps(
        "st_cut",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    push_read_live_24(&mut s_reboot_cut, "live_cut", numbered, hid_if);
    s_reboot_cut.push(HostStep::control_in(
        "sharp_def_cut",
        uvc_get(0x87, 0x08, 2, 0, 2, 0),
    ));
    if ctx.has_aspect {
        s_reboot_cut.push(HostStep::control_in(
            "aspect_def_cut",
            uvc_get(0x87, 0x01, 2, 0, 2, 0),
        ));
    }
    if ctx.has_mixer {
        s_reboot_cut.extend(hid_cfg_steps(
            "mix0_cut",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }
    let res_rec_boot = ctx.run_sim(
        ctx.code,
        &res_cut.model.flash,
        s_reboot_cut,
        true,
        false,
        15_000_000,
        |_, _| {},
    )?;
    if hid_cfg_reply(&res_rec_boot, "info_cut", numbered)?[5] != 4 {
        return Err(EmuError::Assertion(format!(
            "{}: post-power-cut boot did not load FlashNvs (src={})",
            ctx.target,
            hid_cfg_reply(&res_rec_boot, "info_cut", numbered)?[5]
        )));
    }
    assert_nvs_status(
        &res_rec_boot,
        "st_cut",
        numbered,
        [0, 0, 0x07 | mix_bit, 0, 129, 0],
    )?;
    let live_cut = read_24b_body(&res_rec_boot, "live_cut", numbered)?;
    if live_cut[..11] != roll_pol[..11]
        || live_cut[19] != roll_pol[11]
        || live_cut[20] != roll_pol[12]
        || r16(res_rec_boot.first_bytes("sharp_def_cut")?, 0) != 1
    {
        return Err(EmuError::Assertion(format!(
            "{}: post-power-cut boot restored wrong payload",
            ctx.target
        )));
    }
    if ctx.has_aspect && r16(res_rec_boot.first_bytes("aspect_def_cut")?, 0) != 1 {
        return Err(EmuError::Assertion(format!(
            "{}: post-power-cut V2 pu_aspect_def != 1",
            ctx.target
        )));
    }
    if ctx.has_mixer {
        let m0 = hid_cfg_reply(&res_rec_boot, "mix0_cut", true)?;
        if m0[3..6] != [roll_mix[0], roll_mix[1], roll_mix[2]] {
            return Err(EmuError::Assertion(format!(
                "{}: post-power-cut mixer mismatch: {}",
                ctx.target,
                hex_str(m0)
            )));
        }
    }

    // 3. Torn/corrupt non-0xFF slot (even with [0..1]==0xFF) + power-cut during 0x02 write.
    let mut flash_torn = make_nvs_flash(ctx.v3);
    let slot0_rec = encode_nvs_slot(
        1,
        &seed_pol,
        if ctx.has_mixer { Some(&seed_mix) } else { None },
    );
    flash_torn[ctx.sec0()..ctx.sec0() + 32].copy_from_slice(&slot0_rec);
    // Dirty slot 1 with [0..1] == 0xFF, 0xFF and non-0xFF tail bytes.
    flash_torn[ctx.sec0() + 32 + 2] = 0xAA;
    flash_torn[ctx.sec0() + 32 + 15] = 0x55;

    let mut s_torn = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s_torn.extend(hid_cfg_steps(
        "st_torn0",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_torn.extend(hid_cfg_steps(
        "mut_s2",
        [0xA0, 0x03, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_torn.extend(hid_cfg_steps(
        "save_s2",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_torn.push(ctx.wait_nvs_idle());
    s_torn.extend(hid_cfg_steps(
        "st_torn1",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    let res_torn = ctx.run_sim(
        ctx.code,
        &flash_torn,
        s_torn,
        false,
        false,
        20_000_000,
        |_, _| {},
    )?;
    assert_nvs_status(
        &res_torn,
        "st_torn0",
        numbered,
        [0, 0, 0x03 | mix_bit, 0, 1, 0],
    )?;
    assert_nvs_status(
        &res_torn,
        "st_torn1",
        numbered,
        [0, 0, 0x03 | mix_bit, 2, 2, 0],
    )?;

    // Power-cut mid-write (0x02 #1) into slot 3: next boot falls back to slot 2 and saves at slot 4.
    let mut s_wr_cut = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s_wr_cut.extend(hid_cfg_steps(
        "s_mut3",
        [0xA0, 0x03, 1, 2, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_wr_cut.extend(hid_cfg_steps(
        "save_cut_wr",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_wr_cut.push(ctx.wait_nvs_idle());
    let res_wr_cut = ctx.run_sim(
        ctx.code,
        &res_torn.model.flash,
        s_wr_cut,
        false,
        false,
        20_000_000,
        |_, m| {
            m.power_cut_on_spi_op = Some((0x02, 1));
        },
    )?;
    if !res_wr_cut.model.power_cut_triggered {
        return Err(EmuError::Assertion(format!(
            "{}: write power-cut hook did not trigger",
            ctx.target
        )));
    }
    let mut s_post_wrcut = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s_post_wrcut.extend(hid_cfg_steps(
        "st_wrcut_boot",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_post_wrcut.extend(hid_cfg_steps(
        "save_slot4",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_post_wrcut.push(ctx.wait_nvs_idle());
    s_post_wrcut.extend(hid_cfg_steps(
        "st_slot4",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    let res_post_wrcut = ctx.run_sim(
        ctx.code,
        &res_wr_cut.model.flash,
        s_post_wrcut,
        false,
        false,
        20_000_000,
        |_, _| {},
    )?;
    assert_nvs_status(
        &res_post_wrcut,
        "st_wrcut_boot",
        numbered,
        [0, 0, 0x03 | mix_bit, 2, 2, 0],
    )?;
    assert_nvs_status(
        &res_post_wrcut,
        "st_slot4",
        numbered,
        [0, 0, 0x03 | mix_bit, 4, 3, 0],
    )?;

    // 4. NVS rollover with TX_CTRL companion record from slot 127 (127 + 2 > 128) +
    //    power-cut between policy write (0x02 #1) and TX_CTRL companion write (0x02 #2).
    let mut flash_127 = make_nvs_flash(ctx.v3);
    for slot in 0..126usize {
        let mut pol = seed_pol;
        pol[7] = (40 + (slot % 40)) as u8;
        let rec = encode_nvs_slot(
            (slot + 1) as u32,
            &pol,
            if ctx.has_mixer { Some(&seed_mix) } else { None },
        );
        let ofs = ctx.sec0() + slot * 32;
        flash_127[ofs..ofs + 32].copy_from_slice(&rec);
    }
    let sec0_tx: [u8; 9] = [0x01, 0x22, 0x33, 0x44, 0x04, 0x00, 0x10, 0x02, 0x07];
    let exp_tx_127 = encode_nvs_tx_slot(127, &sec0_tx);
    let tx_slot_ofs = ctx.sec0() + 126 * 32;
    flash_127[tx_slot_ofs..tx_slot_ofs + 32].copy_from_slice(&exp_tx_127);

    let roll_pol2: [u8; 13] = [
        1,
        1,
        1,
        2,
        1,
        u8::from(ctx.has_spdif),
        u8::from(ctx.has_tx),
        62,
        42,
        58,
        44,
        u8::from(ctx.has_aspect),
        1,
    ];
    let roll_mix2: [u8; 9] = [1, 1, 0x70, 0x22, 0, 0x90, 0xB0, 1, 1];
    let exp_pol_128 = encode_nvs_slot(
        128,
        &roll_pol2,
        if ctx.has_mixer {
            Some(&roll_mix2)
        } else {
            None
        },
    );
    let exp_tx_129 = encode_nvs_tx_slot(129, &sec0_tx);

    let build_tx_roll_script = || {
        let mut sc = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::wait(60_000),
        ];
        sc.extend(hid_cfg_steps(
            "st_tx_pre",
            [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        push_policy_sets(&mut sc, numbered, hid_if, &roll_pol2);
        if ctx.has_mixer {
            push_mixer_sets(&mut sc, hid_if, &roll_mix2);
        }
        sc.extend(hid_cfg_steps(
            "save_tx_roll",
            [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        sc.push(ctx.wait_nvs_idle());
        sc.extend(hid_cfg_steps(
            "st_tx_post",
            [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        sc
    };

    let res_tx_roll = ctx.run_sim(
        ctx.code,
        &flash_127,
        build_tx_roll_script(),
        false,
        false,
        25_000_000,
        |_, _| {},
    )?;
    assert_nvs_status(
        &res_tx_roll,
        "st_tx_pre",
        numbered,
        [0, 0, 0x13 | mix_bit, 126, 127, 0],
    )?;
    assert_nvs_status(
        &res_tx_roll,
        "st_tx_post",
        numbered,
        [0, 0, 0x17 | mix_bit, 1, 129, 0],
    )?;
    let idx_pp_pol = res_tx_roll
        .model
        .flash_log
        .iter()
        .position(|(cmd, _)| cmd.first() == Some(&0x02) && flash_op_addr(cmd) == Some(ctx.sec1()))
        .ok_or_else(|| EmuError::Assertion(format!("{}: missing 0x02 sec1 slot0", ctx.target)))?;
    let idx_pp_tx = res_tx_roll
        .model
        .flash_log
        .iter()
        .position(|(cmd, _)| {
            cmd.first() == Some(&0x02) && flash_op_addr(cmd) == Some(ctx.sec1() + 32)
        })
        .ok_or_else(|| EmuError::Assertion(format!("{}: missing 0x02 sec1 slot1", ctx.target)))?;
    let idx_se_tx_sec0 = res_tx_roll
        .model
        .flash_log
        .iter()
        .position(|(cmd, _)| cmd.first() == Some(&0x20) && flash_op_addr(cmd) == Some(ctx.sec0()))
        .ok_or_else(|| {
            EmuError::Assertion(format!("{}: missing 0x20 sec0 in tx rollover", ctx.target))
        })?;
    if !(idx_pp_pol < idx_pp_tx && idx_pp_tx < idx_se_tx_sec0) {
        return Err(EmuError::Assertion(format!(
            "{}: bad tx rollover order pol={idx_pp_pol} tx={idx_pp_tx} se={idx_se_tx_sec0}",
            ctx.target
        )));
    }
    if !res_tx_roll.model.flash[ctx.sec0()..ctx.sec0() + NVS_SEC_LEN]
        .iter()
        .all(|&b| b == 0xFF)
        || res_tx_roll.model.flash[ctx.sec1()..ctx.sec1() + 32] != exp_pol_128
        || res_tx_roll.model.flash[ctx.sec1() + 32..ctx.sec1() + 64] != exp_tx_129
    {
        return Err(EmuError::Assertion(format!(
            "{}: tx companion rollover sec0/sec1 contents mismatch",
            ctx.target
        )));
    }

    let res_tx_cut = ctx.run_sim(
        ctx.code,
        &flash_127,
        build_tx_roll_script(),
        false,
        false,
        25_000_000,
        |_, m| {
            m.power_cut_on_spi_op = Some((0x02, 2));
        },
    )?;
    if !res_tx_cut.model.power_cut_triggered {
        return Err(EmuError::Assertion(format!(
            "{}: tx companion rollover power-cut did not trigger",
            ctx.target
        )));
    }
    if res_tx_cut.model.flash[ctx.sec1()..ctx.sec1() + 32] != exp_pol_128
        || res_tx_cut.model.flash[tx_slot_ofs..tx_slot_ofs + 32] != exp_tx_127
    {
        return Err(EmuError::Assertion(format!(
            "{}: tx companion power-cut did not preserve sec1 policy + sec0 tx_ctrl",
            ctx.target
        )));
    }

    let mut s_tx_cut_boot = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s_tx_cut_boot.extend(hid_cfg_steps(
        "info_txcut",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_tx_cut_boot.extend(hid_cfg_steps(
        "st_txcut",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    push_read_live_24(&mut s_tx_cut_boot, "live_txcut", numbered, hid_if);
    s_tx_cut_boot.extend(hid_cfg_steps(
        "tx_g0_txcut",
        [0xA0, 0x0C, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_tx_cut_boot.extend(hid_cfg_steps(
        "tx_g1_txcut",
        [0xA0, 0x0C, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    let res_tx_boot = ctx.run_sim(
        ctx.code,
        &res_tx_cut.model.flash,
        s_tx_cut_boot,
        true,
        false,
        15_000_000,
        |_, _| {},
    )?;
    if hid_cfg_reply(&res_tx_boot, "info_txcut", numbered)?[5] != 4 {
        return Err(EmuError::Assertion(format!(
            "{}: post-tx-cut boot did not load FlashNvs",
            ctx.target
        )));
    }
    assert_nvs_status(
        &res_tx_boot,
        "st_txcut",
        numbered,
        [0, 0, 0x17 | mix_bit, 0, 128, 0],
    )?;
    let live_txcut = read_24b_body(&res_tx_boot, "live_txcut", numbered)?;
    if live_txcut[..11] != roll_pol2[..11]
        || live_txcut[19] != roll_pol2[11]
        || live_txcut[20] != roll_pol2[12]
    {
        return Err(EmuError::Assertion(format!(
            "{}: post-tx-cut boot restored wrong sec1 policy",
            ctx.target
        )));
    }
    let tx_g0_cut = hid_cfg_reply(&res_tx_boot, "tx_g0_txcut", numbered)?;
    let tx_g1_cut = hid_cfg_reply(&res_tx_boot, "tx_g1_txcut", numbered)?;
    if tx_g0_cut[4..7] != [0x22, 0x33, 0x44]
        || ((tx_g0_cut[3] >> 1) & 0x07) != 0x01
        || (tx_g1_cut[6] >> 3) != 0x07
        || (tx_g1_cut[6] & 0x03) != 0x02
        || tx_g1_cut[5] != 0x10
        || (tx_g1_cut[3] & 0x04) != 0x04
    {
        return Err(EmuError::Assertion(format!(
            "{}: post-tx-cut boot did not recover sec0 tx_ctrl companion: g0={} g1={}",
            ctx.target,
            hex_str(tx_g0_cut),
            hex_str(tx_g1_cut)
        )));
    }
    Ok(())
}

fn check_nvs_undersized_flash(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let bad_jedecs: &[[u8; 3]] = if ctx.v3 {
        &[[0xEF, 0x40, 0x10], [0xEF, 0x40, 0x11]]
    } else {
        &[[0xEF, 0x40, 0x10]]
    };

    let mut flash = make_nvs_flash(ctx.v3);
    let rec = encode_nvs_slot(1, &[1, 2, 1, 3, 1, 0, 1, 60, 40, 55, 45, 0, 1], None);
    flash[ctx.sec0()..ctx.sec0() + 32].copy_from_slice(&rec);

    for &jedec in bad_jedecs {
        let mut sc = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::wait(60_000),
        ];
        sc.extend(hid_cfg_steps(
            "info_small",
            [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        sc.extend(hid_cfg_steps(
            "st_small",
            [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        sc.extend(hid_cfg_steps(
            "save_small",
            [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        sc.extend(hid_cfg_steps(
            "rst_small",
            [0xA0, 0x0B, 2, 0, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));

        let res = ctx.run_sim(ctx.code, &flash, sc, true, false, 15_000_000, |_, m| {
            m.jedec_id = Some(jedec);
        })?;
        if hid_cfg_reply(&res, "info_small", numbered)?[5] != 0 {
            return Err(EmuError::Assertion(format!(
                "{}: undersized JEDEC {jedec:02X?} loaded NVS instead of MSCF defaults",
                ctx.target
            )));
        }
        assert_nvs_status(&res, "st_small", numbered, [0, 0, 0, 0xFF, 0, 0])?;
        assert_nvs_status(&res, "save_small", numbered, [0, 2, 0, 0, 0, 3])?;
        assert_nvs_status(&res, "rst_small", numbered, [0, 2, 0, 0, 0, 3])?;
        if count_spi_wr_erase(&res.model.flash_log) != 0 || res.model.flash != flash {
            return Err(EmuError::Assertion(format!(
                "{}: undersized JEDEC {jedec:02X?} emitted SPI writes/erases",
                ctx.target
            )));
        }
    }
    Ok(())
}

fn check_nvs_codec_busy(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let busy_addr = sym_u16(ctx.syms, "_codec_i2c_busy")?;
    let hid_if = ctx.hid_if;
    let numbered = ctx.v3;
    let flash = make_nvs_flash(ctx.v3);

    // 1. Defer while codec_i2c_busy != 0, then complete once cleared.
    let busy_wr_ops = Arc::new(Mutex::new(None::<(usize, usize)>));
    let busy_wr_ops_cap = Arc::clone(&busy_wr_ops);
    let mut s_defer = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(100_000),
    ];
    s_defer.extend(hid_cfg_steps(
        "mut0",
        [0xA0, 0x03, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_defer.push(HostStep::poke_xram(busy_addr as u16, 1));
    s_defer.extend(hid_cfg_steps(
        "save_busy",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_defer.extend(hid_cfg_steps(
        "save_dup",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_defer.push(HostStep::wait(5_000));
    s_defer.push(HostStep::hdmi_wait_cond(
        "chk_no_spi",
        WaitCond::new(move |_c, m| {
            *busy_wr_ops_cap.lock().expect("lock") = Some((m.pp_count, m.se_count));
            true
        }),
        10_000,
    ));
    s_defer.extend(hid_cfg_steps(
        "st_waiting",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_defer.push(HostStep::poke_xram(busy_addr as u16, 0));
    s_defer.push(ctx.wait_nvs_idle());
    s_defer.extend(hid_cfg_steps(
        "st_done",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let res_defer = ctx.run_sim(
        ctx.code,
        &flash,
        s_defer,
        false,
        false,
        20_000_000,
        |_, _| {},
    )?;
    if hid_cfg_reply(&res_defer, "save_busy", numbered)?[2] != 1
        || hid_cfg_reply(&res_defer, "save_busy", numbered)?[7] != 0
        || hid_cfg_reply(&res_defer, "save_dup", numbered)?[7] != 2
    {
        return Err(EmuError::Assertion(format!(
            "{}: codec busy pending/duplicate reply mismatch",
            ctx.target
        )));
    }
    assert_nvs_status(&res_defer, "st_waiting", numbered, [1, 0, 0x02, 0xFF, 0, 0])?;
    if *busy_wr_ops.lock().expect("lock") != Some((0, 0)) {
        return Err(EmuError::Assertion(format!(
            "{}: NVS wrote/erased SPI while codec_i2c_busy != 0",
            ctx.target
        )));
    }
    let mix_bit = if ctx.has_mixer { 0x08 } else { 0x00 };
    assert_nvs_status(
        &res_defer,
        "st_done",
        numbered,
        [0, 0, 0x03 | mix_bit, 0, 1, 0],
    )?;

    // 2. Persistent codec_i2c_busy != 0 times out cleanly with last_err=3 and 0 SPI writes.
    let mut s_to = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(100_000),
    ];
    s_to.push(HostStep::poke_xram(busy_addr as u16, 1));
    s_to.extend(hid_cfg_steps(
        "save_to",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s_to.push(ctx.wait_nvs_idle());
    s_to.extend(hid_cfg_steps(
        "st_to",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let res_to = ctx.run_sim(ctx.code, &flash, s_to, true, false, 30_000_000, |_, _| {})?;
    assert_nvs_status(&res_to, "st_to", numbered, [0, 3, 0x02, 0xFF, 0, 0])?;
    if count_spi_wr_erase(&res_to.model.flash_log) != 0 || res_to.model.flash != flash {
        return Err(EmuError::Assertion(format!(
            "{}: codec busy timeout emitted SPI writes",
            ctx.target
        )));
    }
    Ok(())
}

fn check_nvs_recovery_and_security(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let mix_bit = if ctx.has_mixer { 0x08 } else { 0x00 };
    let flash = make_nvs_flash(ctx.v3);
    let saved_pol: [u8; 13] = [
        1,
        2,
        1,
        3,
        1,
        u8::from(ctx.has_spdif),
        0,
        77,
        44,
        55,
        33,
        u8::from(ctx.has_aspect),
        1,
    ];
    let saved_mix: [u8; 9] = [2, 1, 0x55, 0x20, 1, 0xA0, 0xC0, 1, 1];

    let norm_spi_set = |name: &str, p8: [u8; 8]| -> HostStep {
        let pkt = if numbered {
            let mut v = vec![0x01];
            v.extend_from_slice(&p8);
            v
        } else {
            p8.to_vec()
        };
        let (setup, data) = hid_set(0x0301, hid_if, &pkt);
        HostStep::control_out(name, setup, data)
    };
    let fc_step = |name: &str, iface: u8, enter: u8| -> HostStep {
        let wval = if iface == 0 || numbered {
            0x0301
        } else {
            0x0300
        };
        let pkt = if iface == 0 || numbered {
            vec![1, 0xFC, enter, 0, 0, 0, 0, 0, 0]
        } else {
            vec![0xFC, enter, 0, 0, 0, 0, 0, 0]
        };
        let (setup, data) = hid_set(wval, iface, &pkt);
        HostStep::control_out(name, setup, data)
    };

    let busy_logs = Arc::new(Mutex::new((0usize, 0usize)));
    let busy_logs_b = Arc::clone(&busy_logs);
    let busy_logs_a = Arc::clone(&busy_logs);

    let mut sc = vec![
        HostStep::control_in("dev0", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr0",
            [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("set_cfg0", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    push_policy_sets(&mut sc, numbered, hid_if, &saved_pol);
    if ctx.has_mixer {
        push_mixer_sets(&mut sc, hid_if, &saved_mix);
    }
    sc.extend(hid_cfg_steps(
        "save_norm",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    sc.push(ctx.wait_nvs_idle());
    if ctx.has_mixer {
        let busy_addr = sym_u16(ctx.syms, "_codec_i2c_busy")?;
        let dirty_addr = sym_u16(ctx.syms, "_mixer_dirty")?;
        sc.push(HostStep::hdmi_wait_cond(
            "nvs_busy_codec_idle",
            WaitCond::new(move |c, _| c.x[busy_addr] == 0 && c.x[dirty_addr] == 0),
            2_000_000,
        ));
    }
    sc.push(HostStep::snapshot("nvs_busy_pre"));
    sc.push(HostStep::hdmi_wait_cond(
        "nvs_busy_log0",
        WaitCond::new(move |_c, m| {
            busy_logs_b.lock().expect("lock").0 = m.flash_log.len();
            true
        }),
        10_000,
    ));
    sc.push(HostStep::poke_xram(ctx.nvs_state_addr as u16, 2));
    sc.push(norm_spi_set(
        "stall_f5_busy",
        [0xF5, 0x00, 0x00, 0x00, 0, 0, 0, 0],
    ));
    sc.push(norm_spi_set(
        "stall_f7_busy",
        [0xF7, 0x00, 0x00, 0x00, 0, 0, 0, 0],
    ));
    sc.push(norm_spi_set("s_f4_busy", [0xF4, 0, 0, 0, 0, 0, 0, 0]));
    sc.push(HostStep::control_in(
        "g_f4_busy",
        hid_get(0x0301, hid_if, if numbered { 9 } else { 8 }),
    ));
    sc.push(norm_spi_set(
        "pinmux_busy",
        [0xB6, 0xF0, 0x1F, 0xA5, 0, 0, 0, 0],
    ));
    sc.push(norm_spi_set("p3_busy", [0xC6, 0xB0, 0x5A, 0, 0, 0, 0, 0]));
    sc.push(norm_spi_set(
        "p3cfg_busy",
        [0xC6, 0xB1, 0xA5, 0, 0, 0, 0, 0],
    ));
    sc.push(HostStep::snapshot("nvs_busy_guards"));
    sc.push(HostStep::hdmi_wait_cond(
        "nvs_busy_log1",
        WaitCond::new(move |_c, m| {
            busy_logs_a.lock().expect("lock").1 = m.flash_log.len();
            true
        }),
        10_000,
    ));
    sc.push(HostStep::poke_xram(ctx.nvs_state_addr as u16, 0));
    sc.push(norm_spi_set(
        "stall_34",
        [0x34, 0x00, 0x10, 0x00, 0x11, 0x22, 0x33, 0x44],
    ));
    sc.push(norm_spi_set(
        "stall_f6",
        [0xF6, 0x00, 0x10, 0x00, 0x5A, 0, 0, 0],
    ));
    sc.push(norm_spi_set(
        "stall_fb",
        [0xFB, 0x00, 0x10, 0x00, 0, 0, 0, 0],
    ));
    sc.push(norm_spi_set("stall_fe", [0xFE, 0, 0, 0, 0, 0, 0, 0]));
    sc.push(norm_spi_set("stall_ff", [0xFF, 0, 0, 0, 0, 0, 0, 0]));
    sc.push(fc_step("fc_enter", hid_if, 1));
    sc.push(HostStep::wait_reenum(2));
    sc.push(HostStep::control_in("dev_rec", gd(1, 0, 18, 0)));
    sc.push(HostStep::control_in(
        "set_addr_rec",
        [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00],
    ));
    sc.push(HostStep::control_in(
        "set_cfg_rec",
        [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
    ));
    sc.extend(hid_cfg_steps(
        "info_rec",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    sc.extend(hid_cfg_steps(
        "st_rec",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    sc.extend(hid_cfg_steps(
        "save_rec",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    sc.extend(hid_cfg_steps(
        "rst_rec",
        [0xA0, 0x0B, 2, 0, 0, 0, 0, 0],
        true,
        0,
    ));
    sc.push(fc_step("fc_exit", 0, 0));
    sc.push(HostStep::wait_reenum(3));
    sc.push(HostStep::control_in("dev_exit", gd(1, 0, 18, 0)));
    sc.push(HostStep::control_in(
        "set_addr_exit",
        [0x00, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00],
    ));
    sc.push(HostStep::control_in(
        "set_cfg_exit",
        [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
    ));
    sc.push(HostStep::wait(60_000));
    sc.extend(hid_cfg_steps(
        "info_exit",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    sc.extend(hid_cfg_steps(
        "st_exit",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    push_read_live_24(&mut sc, "live_exit", numbered, hid_if);
    if ctx.has_mixer {
        sc.extend(hid_cfg_steps(
            "mix0_exit",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }

    let res = ctx.run_sim(ctx.code, &flash, sc, false, true, 60_000_000, |_, _| {})?;
    for k in [
        "stall_f5_busy",
        "stall_f7_busy",
        "stall_34",
        "stall_f6",
        "stall_fb",
        "stall_fe",
        "stall_ff",
    ] {
        if !res.first(k)?.outcome.is_stall() {
            return Err(EmuError::Assertion(format!(
                "{}: normal-mode {k} did not STALL",
                ctx.target
            )));
        }
    }
    let exp_f4_busy: &[u8] = if numbered {
        &[0x01, 0xF4, 0, 0, 0, 0, 0, 0, 0]
    } else {
        &[0xF4, 0xF4, 0, 0, 0, 0, 0, 0]
    };
    if res.first_bytes("g_f4_busy")? != exp_f4_busy {
        return Err(EmuError::Assertion(format!(
            "{}: 0xF4 while nvs_state=BUSY returned {}, want {}",
            ctx.target,
            hex_str(res.first_bytes("g_f4_busy")?),
            hex_str(exp_f4_busy)
        )));
    }
    let (log0, log1) = *busy_logs.lock().expect("lock");
    if log0 != log1 {
        return Err(EmuError::Assertion(format!(
            "{}: HID SPI commands touched SPI while nvs_state=BUSY ({log0} -> {log1})",
            ctx.target
        )));
    }
    let pre_busy = res.snapshot("nvs_busy_pre")?;
    let at_busy = res.snapshot("nvs_busy_guards")?;
    if at_busy.x[0xF01F] != pre_busy.x[0xF01F] || at_busy.x[0xF01F] == 0xA5 {
        return Err(EmuError::Assertion(format!(
            "{}: REG_PIN_MUX mutated while nvs_state=BUSY (0x{:02X} -> 0x{:02X})",
            ctx.target, pre_busy.x[0xF01F], at_busy.x[0xF01F]
        )));
    }
    if at_busy.sfr[0xB0] != pre_busy.sfr[0xB0] || at_busy.sfr[0xB0] == 0x5A {
        return Err(EmuError::Assertion(format!(
            "{}: P3 mutated while nvs_state=BUSY (0x{:02X} -> 0x{:02X})",
            ctx.target, pre_busy.sfr[0xB0], at_busy.sfr[0xB0]
        )));
    }
    if at_busy.sfr[0xB1] != pre_busy.sfr[0xB1] || at_busy.sfr[0xB1] == 0xA5 {
        return Err(EmuError::Assertion(format!(
            "{}: P3_CFG mutated while nvs_state=BUSY (0x{:02X} -> 0x{:02X})",
            ctx.target, pre_busy.sfr[0xB1], at_busy.sfr[0xB1]
        )));
    }
    if hid_cfg_reply(&res, "info_rec", true)?[5] != 3
        || hid_cfg_reply(&res, "st_rec", true)?[7] != 0
        || hid_cfg_reply(&res, "save_rec", true)?[7] != 4
        || hid_cfg_reply(&res, "rst_rec", true)?[7] != 4
    {
        return Err(EmuError::Assertion(format!(
            "{}: recovery 0xA0 0x0B rejection mismatch",
            ctx.target
        )));
    }
    if res.model.pp_count != 1 || res.model.se_count != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: recovery 0xA0 0x0B caused unexpected flash ops pp={} se={}",
            ctx.target, res.model.pp_count, res.model.se_count
        )));
    }
    if hid_cfg_reply(&res, "info_exit", numbered)?[5] != 4 {
        return Err(EmuError::Assertion(format!(
            "{}: exiting recovery did not reload FlashNvs (src={})",
            ctx.target,
            hid_cfg_reply(&res, "info_exit", numbered)?[5]
        )));
    }
    assert_nvs_status(&res, "st_exit", numbered, [0, 0, 0x03 | mix_bit, 0, 1, 0])?;
    let live_exit = read_24b_body(&res, "live_exit", numbered)?;
    if live_exit[..11] != saved_pol[..11]
        || live_exit[19] != saved_pol[11]
        || live_exit[20] != saved_pol[12]
    {
        return Err(EmuError::Assertion(format!(
            "{}: exiting recovery restored wrong NVS policy body",
            ctx.target
        )));
    }
    if ctx.has_mixer {
        let m0 = hid_cfg_reply(&res, "mix0_exit", true)?;
        if m0[3..6] != [saved_mix[0], saved_mix[1], saved_mix[2]] {
            return Err(EmuError::Assertion(format!(
                "{}: exiting recovery restored wrong mixer state: {}",
                ctx.target,
                hex_str(m0)
            )));
        }
    }
    Ok(())
}

fn check_nvs_cap_clamping(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    if ctx.has_spdif && ctx.has_aspect && (!ctx.has_mixer || ctx.has_uac_out) {
        return Ok(());
    }
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let mut flash = make_nvs_flash(ctx.v3);
    let mut pol: [u8; 13] = [0, 0, 0, 0, 0, 0, 0, 50, 50, 50, 50, 0, 0];
    if !ctx.has_spdif {
        pol[5] = 1;
    }
    if !ctx.has_aspect {
        pol[11] = 1;
    }
    let mix = [0, 2, 128, 35, 0, 195, 232, 0, 1];
    let rec = encode_nvs_slot(1, &pol, if ctx.has_mixer { Some(&mix) } else { None });
    flash[ctx.sec0()..ctx.sec0() + 32].copy_from_slice(&rec);

    let mut sc = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    sc.extend(hid_cfg_steps(
        "live4",
        [0xA0, 0x01, 4, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    sc.extend(hid_cfg_steps(
        "live16",
        [0xA0, 0x01, 16, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    if ctx.has_mixer {
        sc.extend(hid_cfg_steps(
            "mix0",
            [0xA0, 0x07, 0, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
    }

    let res = ctx.run_sim(ctx.code, &flash, sc, true, false, 15_000_000, |_, _| {})?;
    let live4 = hid_cfg_reply(&res, "live4", numbered)?;
    let live16 = hid_cfg_reply(&res, "live16", numbered)?;
    if !ctx.has_spdif && live4[4] != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: NVS boot failed to clamp unsupported spdif_out_mode=1 to 0 (got {})",
            ctx.target, live4[4]
        )));
    }
    if !ctx.has_aspect && live16[6] != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: NVS boot failed to clamp unsupported aspect_mode=1 to 0 (got {})",
            ctx.target, live16[6]
        )));
    }
    if ctx.has_mixer && !ctx.has_uac_out {
        let m0 = hid_cfg_reply(&res, "mix0", true)?;
        if m0[4] != 0 {
            return Err(EmuError::Assertion(format!(
                "{}: NVS boot failed to clamp unsupported monitor_src=2 to 0 (got {})",
                ctx.target, m0[4]
            )));
        }
    }
    Ok(())
}

fn check_nvs_rgb_limit_and_low_latency_persistence(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let sig_addr = sym_u16(ctx.syms, "_signal_present")?;
    let rx_st_addr = sym_u16(ctx.syms, "_rx_state")?;
    let f6e9_or_fcb9 = if ctx.v3 { 0xFCB9 } else { 0xF6E9 };
    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[f6e9_or_fcb9] & 1) == 0
    });

    // Boot 1: default MSCF has rgb_limit=0, low_latency=0; set rgb_limit=1 (off) & low_latency=1 (genlock) and save to NVS.
    let flash0 = make_flash_with_serial(ctx.v3);
    let mut s1 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s1.extend(hid_cfg_steps(
        "set_rgblim_off",
        [0xA0, 0x03, 21, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "set_lowlat_on",
        [0xA0, 0x03, 22, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "save_rgblim",
        [0xA0, 0x0B, 1, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(ctx.wait_nvs_idle());
    s1.extend(hid_cfg_steps(
        "st_saved",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let res1 = ctx.run_sim(ctx.code, &flash0, s1, false, false, 15_000_000, |_, _| {})?;
    if hid_cfg_reply(&res1, "set_rgblim_off", numbered)? != [0xA0, 0x83, 21, 1, 0, 0, 0, 0]
        || hid_cfg_reply(&res1, "set_lowlat_on", numbered)? != [0xA0, 0x83, 22, 1, 0, 0, 0, 0]
    {
        return Err(EmuError::Assertion(format!(
            "{}: NVS set rgb_limit=off / low_latency=genlock reply mismatch",
            ctx.target
        )));
    }
    let mix_bit = if ctx.has_mixer { 0x08 } else { 0x00 };
    assert_nvs_status(&res1, "st_saved", numbered, [0, 0, 0x03 | mix_bit, 0, 1, 0])?;
    let slot_flags = res1.model.flash[ctx.sec0() + 3];
    if (slot_flags & 0x04) == 0 {
        return Err(EmuError::Assertion(format!(
            "{}: NVS slot flags 0x{slot_flags:02X} missing NVS_F_LOW_LATENCY (0x04)",
            ctx.target
        )));
    }
    if ctx.v3 {
        if ((slot_flags & 0x18) >> 3) != 1 {
            return Err(EmuError::Assertion(format!(
                "{}: V3 NVS slot flags 0x{slot_flags:02X} rgb_limit != 1",
                ctx.target
            )));
        }
    } else if res1.model.flash[ctx.sec0() + 21] != 1 {
        return Err(EmuError::Assertion(format!(
            "{}: V2 NVS slot byte 21 = {}, want 1 (rgb_limit=off)",
            ctx.target,
            res1.model.flash[ctx.sec0() + 21]
        )));
    }

    // Boot 2: fresh C51 boots from saved flash and locks 1080p60 Full RGB -> verifies NVS persistence + CSC reg.
    let mut s2 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s2.extend(hid_cfg_steps(
        "info_boot2",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s2.extend(hid_cfg_steps(
        "live_20",
        [0xA0, 0x01, 20, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s2.extend(hid_cfg_steps(
        "def_20",
        [0xA0, 0x02, 20, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s2.push(uvc_set_step(
        "c_yuy2",
        2,
        0,
        1,
        &make_vs_probe(1, 1, 166_666, 0),
    ));
    s2.push(HostStep::ep7_in(500_000));
    s2.push(HostStep::hdmi_mode("1080p60_rgb", false));
    s2.push(HostStep::hdmi_wait_cond("lock_rgb", is_locked, 3_000_000));
    s2.push(HostStep::wait(80_000));
    s2.push(HostStep::snapshot("nvs_rgblim_off"));

    let res2 = ctx.run_sim(
        ctx.code,
        &res1.model.flash,
        s2,
        false,
        false,
        20_000_000,
        |_, _| {},
    )?;
    if hid_cfg_reply(&res2, "info_boot2", numbered)?[5] != 4 {
        return Err(EmuError::Assertion(format!(
            "{}: NVS rgb_limit=off reboot cfg_source={}, want 4",
            ctx.target,
            hid_cfg_reply(&res2, "info_boot2", numbered)?[5]
        )));
    }
    let live_20 = hid_cfg_reply(&res2, "live_20", numbered)?;
    let def_20 = hid_cfg_reply(&res2, "def_20", numbered)?;
    if live_20[4] != 1 || live_20[5] != 1 || def_20[4] != 0 || def_20[5] != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: NVS reboot live={}/{} def={}/{} (want 1/1 and 0/0)",
            ctx.target, live_20[4], live_20[5], def_20[4], def_20[5]
        )));
    }
    if ctx.v3 {
        let f135 = res2.snapshot("nvs_rgblim_off")?.x[0xF135];
        if f135 != 0x08 {
            return Err(EmuError::Assertion(format!(
                "{}: V3 NVS rgb_limit=off reboot 0xF135=0x{f135:02X}, want 0x08",
                ctx.target
            )));
        }
    } else {
        let f039 = res2.snapshot("nvs_rgblim_off")?.x[0xF039];
        if f039 != 0xA4 {
            return Err(EmuError::Assertion(format!(
                "{}: V2 NVS rgb_limit=off reboot 0xF039=0x{f039:02X}, want 0xA4",
                ctx.target
            )));
        }
    }

    // Boot 3: verify backward compatibility with v0.6.5 NVS record (flags bits [4:2] = 0).
    let mut legacy_flash = make_nvs_flash(ctx.v3);
    let pol = [1u8, 0, 1, 0, 0, 0, 0, 50, 50, 50, 50, 0, 0];
    let mix = [1u8, 1, 128, 35, 0, 195, 232, 0, 0];
    let legacy_rec = encode_nvs_slot(1, &pol, if ctx.has_mixer { Some(&mix) } else { None });
    legacy_flash[ctx.sec0()..ctx.sec0() + 32].copy_from_slice(&legacy_rec);
    let mut s3 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];
    s3.extend(hid_cfg_steps(
        "info_leg",
        [0xA0, 0x00, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s3.extend(hid_cfg_steps(
        "live_leg20",
        [0xA0, 0x01, 20, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    let res3 = ctx.run_sim(
        ctx.code,
        &legacy_flash,
        s3,
        true,
        false,
        15_000_000,
        |_, _| {},
    )?;
    let leg20 = hid_cfg_reply(&res3, "live_leg20", numbered)?;
    if hid_cfg_reply(&res3, "info_leg", numbered)?[5] != 4 || leg20[4] != 0 || leg20[5] != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: v0.6.5 NVS compat mismatch: src={} rgb={} ll={}",
            ctx.target,
            hid_cfg_reply(&res3, "info_leg", numbered)?[5],
            leg20[4],
            leg20[5],
        )));
    }
    Ok(())
}

fn check_low_latency_genlock(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
) -> Result<(), EmuError> {
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let f6e9_or_fcb9 = if v3 { 0xFCB9 } else { 0xF6E9 };
    let is_locked = WaitCond::new(move |c, _m| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[f6e9_or_fcb9] & 1) == 0
    });
    let is_unplugged = WaitCond::new(move |c, _m| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);
    let flash_bytes = make_flash_with_serial(v3);
    let hid_if = normal_hid_if(syms);

    let m_1080p59 = hdmi_mode("1080p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1080p60_rgb fixture".into()))?
        .with_overrides(false, &[(0xE170, 0x0478)]);
    let m_1080p50 = hdmi_mode("1080p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1080p60_rgb fixture".into()))?
        .with_overrides(false, &[(0xE170, 0x0546)]);

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(60_000),
    ];

    if !v3 {
        script.push(uvc_set_step(
            "c_yuy2",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ));
        script.push(HostStep::ep7_in(500_000));
        script.push(HostStep::hdmi_mode("1080p60_rgb", false));
        script.push(HostStep::hdmi_wait_cond(
            "lock_60",
            is_locked.clone(),
            3_000_000,
        ));
        script.push(HostStep::wait(80_000));
        script.push(HostStep::snapshot("v2_auto"));

        script.extend(hid_cfg_steps(
            "v2_ll1",
            [0xA0, 0x03, 22, 1, 0, 0, 0, 0],
            false,
            hid_if,
        ));
        script.push(HostStep::wait(120_000));
        script.push(HostStep::snapshot("v2_gl_60"));

        script.push(HostStep::hdmi_unplug());
        script.push(HostStep::hdmi_wait_cond(
            "unplug_50",
            is_unplugged.clone(),
            2_000_000,
        ));
        script.push(HostStep::hdmi_raw_mode("1080p50", m_1080p50));
        script.push(HostStep::hdmi_wait_cond(
            "lock_50",
            is_locked.clone(),
            3_000_000,
        ));
        script.push(HostStep::wait(120_000));
        script.push(HostStep::snapshot("v2_gl_50"));

        script.push(HostStep::hdmi_unplug());
        script.push(HostStep::hdmi_wait_cond(
            "unplug_60b",
            is_unplugged,
            2_000_000,
        ));
        script.push(HostStep::hdmi_mode("1080p60_rgb", false));
        script.push(HostStep::hdmi_wait_cond(
            "lock_60b",
            is_locked.clone(),
            3_000_000,
        ));
        script.push(uvc_set_step(
            "c_yuy2_30",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 333_333, 0),
        ));
        script.push(HostStep::wait(1_200_000));
        script.push(HostStep::snapshot("v2_gl_30"));

        script.extend(hid_cfg_steps(
            "v2_ll0",
            [0xA0, 0x03, 22, 0, 0, 0, 0, 0],
            false,
            hid_if,
        ));
        script.push(HostStep::wait(200_000));
        script.push(HostStep::snapshot("v2_ll0_30"));

        script.push(uvc_set_step(
            "c_yuy2_60b",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ));
        script.push(HostStep::wait(1_200_000));
        script.push(HostStep::snapshot("v2_gl_off"));

        let res = run_emu(code, &flash_bytes, script, false, 4, 0xFF, 35_000_000)?;
        let xa = &res.snapshot("v2_auto")?.x[..];
        let x60 = &res.snapshot("v2_gl_60")?.x[..];
        let x50 = &res.snapshot("v2_gl_50")?.x[..];
        let x30 = &res.snapshot("v2_gl_30")?.x[..];
        let x30_off = &res.snapshot("v2_ll0_30")?.x[..];
        let xoff = &res.snapshot("v2_gl_off")?.x[..];
        let rd24 = |x: &[u8], a: usize| u32::from(r16(x, a)) | (u32::from(x[a + 2]) << 16);
        let is_sb_win = |x: &[u8]| {
            rd24(x, 0xF591) == 0x00_0000
                && rd24(x, 0xF584) == 0x1F_FFFF
                && rd24(x, 0xF594) == 0x00_0000
                && rd24(x, 0xF587) == 0x1F_FFFF
        };
        let is_pll2_210 =
            |x: &[u8]| x[0xD121] == 3 && x[0xD122] == 1 && x[0xD123] == 69 && (x[0xD124] & 7) == 3;
        let is_pll2_180 = |x: &[u8]| {
            x[0xD121] == 3 && x[0xD122] == 1 && x[0xD123] == 0x4A && (x[0xD124] & 7) == 4
        };
        if (xa[0xF58E] & 0x22) != 0
            || (xa[0xF582] & 0x80) != 0
            || xa[0xF006] != 2
            || r16(xa, 0xF622) != 2370
            || r16(xa, 0xF624) != 1125
            || !is_pll2_180(xa)
        {
            return Err(EmuError::Assertion(format!(
                "{target}: V2 low_latency=0 unexpected state (F58E=0x{:02X}, F582=0x{:02X}, F006={}, htot={}, vt={}, D121..4={:02X} {:02X} {:02X} {:02X})",
                xa[0xF58E],
                xa[0xF582],
                xa[0xF006],
                r16(xa, 0xF622),
                r16(xa, 0xF624),
                xa[0xD121],
                xa[0xD122],
                xa[0xD123],
                xa[0xD124]
            )));
        }
        if (x60[0xF58E] & 0x22) != 0x20
            || (x60[0xF582] & 0x80) != 0x80
            || !is_sb_win(x60)
            || x60[0xF006] != 2
            || !is_pll2_210(x60)
            || r16(x60, 0xF622) != 2200
            || r16(x60, 0xF624) != 1212
        {
            return Err(EmuError::Assertion(format!(
                "{target}: V2 low_latency=1 60Hz mismatch (F58E=0x{:02X}, F582=0x{:02X}, F006={}, vt={}, D123={})",
                x60[0xF58E],
                x60[0xF582],
                x60[0xF006],
                r16(x60, 0xF624),
                x60[0xD123]
            )));
        }
        if (x50[0xF58E] & 0x22) != 0
            || (x50[0xF582] & 0x80) != 0
            || x50[0xF006] != 2
            || !is_pll2_180(x50)
            || r16(x50, 0xF624) != 1125
        {
            return Err(EmuError::Assertion(format!(
                "{target}: V2 low_latency=1 50Hz out-of-range engaged single-buf (F58E=0x{:02X}, vt={}, D123={})",
                x50[0xF58E],
                r16(x50, 0xF624),
                x50[0xD123]
            )));
        }
        if (x30[0xF58E] & 0x22) != 0x20
            || (x30[0xF582] & 0x80) != 0x80
            || !is_sb_win(x30)
            || x30[0xF006] != 2
            || !is_pll2_210(x30)
            || r16(x30, 0xF622) != 2200
            || r16(x30, 0xF624) != 2424
        {
            return Err(EmuError::Assertion(format!(
                "{target}: V2 low_latency=1 60->30 Phase A mismatch (F58E=0x{:02X}, F582=0x{:02X}, F006={}, htot={}, vtot={}, D123={})",
                x30[0xF58E],
                x30[0xF582],
                x30[0xF006],
                r16(x30, 0xF622),
                r16(x30, 0xF624),
                x30[0xD123]
            )));
        }
        if (x30_off[0xF58E] & 0x22) != 0x22
            || (x30_off[0xF582] & 0x80) != 0x80
            || x30_off[0xF006] != 5
            || !is_pll2_180(x30_off)
            || r16(x30_off, 0xF622) != 2370
            || r16(x30_off, 0xF624) != 1125
        {
            return Err(EmuError::Assertion(format!(
                "{target}: V2 low_latency=0 60->30 did not revert (F58E=0x{:02X}, F006={}, vtot={}, D123={})",
                x30_off[0xF58E],
                x30_off[0xF006],
                r16(x30_off, 0xF624),
                x30_off[0xD123]
            )));
        }
        if (xoff[0xF58E] & 0x22) != 0
            || (xoff[0xF582] & 0x80) != 0
            || xoff[0xF006] != 2
            || !is_pll2_180(xoff)
            || r16(xoff, 0xF624) != 1125
        {
            return Err(EmuError::Assertion(format!(
                "{target}: V2 low_latency=0 did not revert single-buf (F58E=0x{:02X}, F006={}, D123={})",
                xoff[0xF58E], xoff[0xF006], xoff[0xD123]
            )));
        }
    } else {
        // 1. RGB24 1080p59.00 vs 1080p60: low_latency=0 -> 0x01, low_latency=1 -> 0x20.
        script.push(uvc_set_step(
            "c_rgb",
            2,
            0,
            1,
            &make_vs_probe_q(4, 1, 166_666, 0),
        ));
        script.push(HostStep::ep7_in(500_000));
        script.push(HostStep::hdmi_raw_mode("1080p59", m_1080p59.clone()));
        script.push(HostStep::hdmi_wait_cond(
            "lock_59",
            is_locked.clone(),
            3_000_000,
        ));
        script.push(HostStep::wait(100_000));
        script.push(HostStep::snapshot("v3_rgb_auto"));

        script.extend(hid_cfg_steps(
            "v3_ll1",
            [0xA0, 0x03, 22, 1, 0, 0, 0, 0],
            true,
            hid_if,
        ));
        script.push(HostStep::wait(100_000));
        script.push(HostStep::snapshot("v3_rgb_ll1"));

        // 2. YUY2 1080p59.00 vs 1080p60: low_latency=1 -> PATH_MODE=0x02; 50 Hz -> 0x01.
        script.push(uvc_set_step(
            "c_yuy2",
            2,
            0,
            1,
            &make_vs_probe_q(1, 1, 166_666, 0),
        ));
        script.push(HostStep::wait(120_000));
        script.push(HostStep::snapshot("v3_yuy2_ll1"));

        // 3. NV12 1080p59.00 vs 1080p60: low_latency=1 -> nv12_dual=0 (0xF5BF == 0x00).
        script.push(uvc_set_step(
            "c_nv12",
            2,
            0,
            1,
            &make_vs_probe_q(3, 1, 166_666, 0),
        ));
        script.push(HostStep::wait(120_000));
        script.push(HostStep::snapshot("v3_nv12_ll1"));

        // 4. Out-of-range 50 Hz NV12: nv12_dual stays enabled (0xF5BF != 0x00).
        script.push(HostStep::hdmi_unplug());
        script.push(HostStep::hdmi_wait_cond(
            "unplug_50",
            is_unplugged.clone(),
            2_000_000,
        ));
        script.push(HostStep::hdmi_raw_mode("1080p50", m_1080p50));
        script.push(HostStep::hdmi_wait_cond(
            "lock_50",
            is_locked.clone(),
            3_000_000,
        ));
        script.push(HostStep::wait(120_000));
        script.push(HostStep::snapshot("v3_nv12_50"));

        // 5. Back to 59 Hz + disable low_latency=0 -> reverts PATH_MODE=0x01 on YUY2 and nv12_dual on NV12.
        script.push(HostStep::hdmi_unplug());
        script.push(HostStep::hdmi_wait_cond(
            "unplug_59b",
            is_unplugged,
            2_000_000,
        ));
        script.push(HostStep::hdmi_raw_mode("1080p59b", m_1080p59));
        script.push(HostStep::hdmi_wait_cond(
            "lock_59b",
            is_locked.clone(),
            3_000_000,
        ));
        script.extend(hid_cfg_steps(
            "v3_ll0",
            [0xA0, 0x03, 22, 0, 0, 0, 0, 0],
            true,
            hid_if,
        ));
        script.push(HostStep::wait(120_000));
        script.push(HostStep::snapshot("v3_nv12_ll0"));

        let res = run_emu(code, &flash_bytes, script, true, 4, 0xFF, 36_000_000)?;
        let s_rgb_auto = res.snapshot("v3_rgb_auto")?;
        let s_rgb_ll1 = res.snapshot("v3_rgb_ll1")?;
        let xr_auto = &s_rgb_auto.x;
        let xr_ll1 = &s_rgb_ll1.x;
        let xy_ll1 = &res.snapshot("v3_yuy2_ll1")?.x;
        let xn_ll1 = &res.snapshot("v3_nv12_ll1")?.x;
        let xn_50 = &res.snapshot("v3_nv12_50")?.x;
        let xn_ll0 = &res.snapshot("v3_nv12_ll0")?.x;
        if xr_auto[0x1F00] != 0x01 || xr_ll1[0x1F00] != 0x20 {
            return Err(EmuError::Assertion(format!(
                "{target}: V3 RGB24 59Hz PATH_MODE mismatch (auto=0x{:02X} want 0x01, ll1=0x{:02X} want 0x20)",
                xr_auto[0x1F00], xr_ll1[0x1F00]
            )));
        }
        if s_rgb_ll1.cap_enables <= s_rgb_auto.cap_enables {
            return Err(EmuError::Assertion(format!(
                "{target}: V3 live low_latency toggle did not re-apply frame rate (cap_enables {} -> {})",
                s_rgb_auto.cap_enables, s_rgb_ll1.cap_enables
            )));
        }
        if xy_ll1[0x1F00] != 0x02 {
            return Err(EmuError::Assertion(format!(
                "{target}: V3 YUY2 59Hz low_latency=1 PATH_MODE=0x{:02X}, want 0x02",
                xy_ll1[0x1F00]
            )));
        }
        if xn_ll1[0x1F00] != 0x10 || xn_ll1[0xF5BF] != 0x00 {
            return Err(EmuError::Assertion(format!(
                "{target}: V3 NV12 59Hz low_latency=1 mismatch (pm=0x{:02X} F5BF=0x{:02X})",
                xn_ll1[0x1F00], xn_ll1[0xF5BF]
            )));
        }
        if xn_50[0xF5BF] == 0x00 {
            return Err(EmuError::Assertion(format!(
                "{target}: V3 NV12 50Hz out-of-range cleared 0xF5BF",
            )));
        }
        if xn_ll0[0xF5BF] == 0x00 {
            return Err(EmuError::Assertion(format!(
                "{target}: V3 NV12 low_latency=0 did not restore nv12_dual",
            )));
        }
    }
    Ok(())
}

fn check_wave2_tx_ctrl_and_xu_9_16(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let reg_vmute = if ctx.v3 { 0xFCB9 } else { 0xF6E9 };
    let reg_tpat = if ctx.v3 { 0xFCBA } else { 0xF6EA };
    let sig_addr = sym_u16(ctx.syms, "_signal_present")?;
    let rx_st_addr = sym_u16(ctx.syms, "_rx_state")?;
    let tx_act_addr = if ctx.has_tx {
        Some(sym_u16(ctx.syms, "_tx_active")?)
    } else {
        None
    };

    // Boot 1: UVC compliance (MJPEG wCompQuality 0..10000, V3 RGB24 bMatrixCoefficients=0) +
    // HID 0xA0 0x0C TX/Privacy HW checks + UVC XU CS 9..16 + Companion NVS save.
    let flash0 = make_nvs_flash(ctx.v3);
    let mut s1 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("cfg", gd(2, 0, if ctx.v3 { 2048 } else { 1024 }, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(40_000),
        // UVC VS_PROBE MJPEG wCompQuality GET_MIN (0) & GET_MAX (10000)
        uvc_set_step("probe_mjpeg", 1, 0, 1, &make_vs_probe(2, 1, 166_666, 0)),
        HostStep::control_in("probe_min", uvc_get(0x82, 1, 0, 1, 26, 0)),
        HostStep::control_in("probe_max", uvc_get(0x83, 1, 0, 1, 26, 0)),
    ];

    // Lock HDMI RX 1080p60 RGB (+ sink HPD on TX boards) so TX & telemetry registers are live
    if ctx.has_tx {
        s1.push(HostStep::sink_hpd(
            true,
            Some(build_dirty_hdmi20_edid_256()),
        ));
    }
    s1.push(HostStep::hdmi_mode("1080p60_rgb", false));
    if let Some(ta) = tx_act_addr {
        s1.push(HostStep::hdmi_wait_cond(
            "w2_lock",
            WaitCond::new(move |c, _m| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && c.x[ta] == 1),
            3_000_000,
        ));
    } else {
        s1.push(HostStep::hdmi_wait_cond(
            "w2_lock",
            WaitCond::new(move |c, _m| c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4),
            2_500_000,
        ));
    }

    // 1. Default 0xA0 0x0C GET page 0 & 1 (unblanked, cap_pattern == 0x11 black)
    s1.extend(hid_cfg_steps(
        "tx_g0_def",
        [0xA0, 0x0C, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "tx_g1_def",
        [0xA0, 0x0C, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    // 2. Atomic SET_BLANK (both + RGB 0x11,0x22,0x33 + mute_aud + gcp_avmute)
    let both_flags = if ctx.has_tx { 0x3F } else { 0x2E };
    s1.extend(hid_cfg_steps(
        "tx_blank_both",
        [0xA0, 0x0C, 2, both_flags, 0x11, 0x22, 0x33, 0],
        numbered,
        hid_if,
    ));
    s1.push(HostStep::wait(50_000));
    s1.push(HostStep::snapshot("snap_blank_both"));

    // 3. Capture pattern switching (bars4=0x04 -> colorbar=0x00 -> black=0x11)
    s1.extend(hid_cfg_steps(
        "tx_pat_bars4",
        [0xA0, 0x0C, 1, 10, 0x04, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(HostStep::wait(40_000));
    s1.push(HostStep::snapshot("snap_pat_bars4"));
    s1.extend(hid_cfg_steps(
        "tx_pat_cb",
        [0xA0, 0x0C, 1, 10, 0x00, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(HostStep::wait(40_000));
    s1.push(HostStep::snapshot("snap_pat_cb"));
    s1.extend(hid_cfg_steps(
        "tx_pat_blk",
        [0xA0, 0x0C, 1, 10, 0x11, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(HostStep::wait(40_000));
    s1.push(HostStep::snapshot("snap_pat_blk"));

    // 4. TX-specific controls vs non-TX guards
    if ctx.has_tx {
        // Loopout-only (0x01) unblanks capture while keeping TX blanked
        s1.extend(hid_cfg_steps(
            "tx_blank_lo",
            [0xA0, 0x0C, 2, 0x01, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(40_000));
        s1.push(HostStep::snapshot("snap_blank_lo"));
        // Unblank both, then test GCP AVMUTE, HDR strip, DVI force, TX aud vol/flags, aud_src
        s1.extend(hid_cfg_steps(
            "tx_unblank",
            [0xA0, 0x0C, 2, 0x00, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_avm_on",
            [0xA0, 0x0C, 1, 2, 1, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_hdr_strip",
            [0xA0, 0x0C, 1, 4, 1, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_vol_14",
            [0xA0, 0x0C, 1, 7, 0x14, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_aflg_3",
            [0xA0, 0x0C, 1, 8, 0x03, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_audsrc_1",
            [0xA0, 0x0C, 1, 6, 1, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(60_000));
        s1.push(HostStep::snapshot("snap_tx_ctrls"));
        s1.extend(hid_cfg_steps(
            "tx_dvi_on",
            [0xA0, 0x0C, 1, 3, 2, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(80_000));
        s1.push(HostStep::snapshot("snap_tx_dvi"));
        // Restore out_mode=auto and aud_flags=0 before XU checks
        s1.extend(hid_cfg_steps(
            "tx_dvi_off",
            [0xA0, 0x0C, 1, 3, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_aflg_0",
            [0xA0, 0x0C, 1, 8, 0x00, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_avm_off",
            [0xA0, 0x0C, 1, 2, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(80_000));
    } else {
        s1.extend(hid_cfg_steps(
            "tx_lo_refuse",
            [0xA0, 0x0C, 2, 0x01, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_hdr_refuse",
            [0xA0, 0x0C, 1, 4, 1, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.extend(hid_cfg_steps(
            "tx_unblank",
            [0xA0, 0x0C, 2, 0x00, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(40_000));
    }

    // 4b. TX_BLANK_OPT_P21_BTN guard (V2 unsupported, V3 ok) + TX_PARAM_AUD_FLAGS TX_DIRTY_CAP
    s1.extend(hid_cfg_steps(
        "tx_bopt_p21",
        [0xA0, 0x0C, 1, 1, 0x04, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.extend(hid_cfg_steps(
        "tx_bopt_0",
        [0xA0, 0x0C, 1, 1, 0x00, 0, 0, 0],
        numbered,
        hid_if,
    ));
    if ctx.has_tx {
        s1.push(HostStep::control_in("uac_in_alt1", set_if_req(3, 1)));
        s1.extend(hid_cfg_steps(
            "tx_cap_blank_only",
            [0xA0, 0x0C, 2, 0x20, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(40_000));
        s1.push(HostStep::snapshot("snap_cap_unmuted"));
        s1.extend(hid_cfg_steps(
            "tx_aflg_cap_mute",
            [0xA0, 0x0C, 1, 8, 0x01, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(40_000));
        s1.push(HostStep::snapshot("snap_cap_aflg_mute"));
        s1.extend(hid_cfg_steps(
            "tx_aflg_cap_unmute",
            [0xA0, 0x0C, 1, 8, 0x00, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::wait(40_000));
        s1.push(HostStep::snapshot("snap_cap_aflg_unmute"));
        s1.extend(hid_cfg_steps(
            "tx_cap_unblank",
            [0xA0, 0x0C, 2, 0x00, 0, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s1.push(HostStep::control_in("uac_in_alt0", set_if_req(3, 0)));
    } else {
        s1.extend(hid_cfg_steps(
            "tx_aflg_unsup",
            [0xA0, 0x0C, 1, 8, 0x01, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    s1.extend(hid_cfg_steps(
        "tx_bopt_restore",
        [0xA0, 0x0C, 1, 1, 0x02, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s1.push(HostStep::wait(40_000));

    // 5. UVC XU CS 9..16 checks (GET_LEN/INFO/MIN/MAX/RES/DEF/CUR + SET_CUR + OOR STALLs)
    let mscf_off_xu = find_mscf(ctx.code, ctx.v3)?;
    let compiled_body_xu = &ctx.code[mscf_off_xu + 22..mscf_off_xu + 46];
    let exp_xu9_16_def: [u8; 8] = [
        compiled_body_xu[4],
        compiled_body_xu[21],
        compiled_body_xu[22],
        0,
        0,
        0,
        0,
        0,
    ];
    let exp_xu9_16_max: [u8; 8] = [
        1,
        2,
        1,
        if ctx.has_tx { 0x0F } else { 0x04 },
        if ctx.v3 && ctx.has_tx { 3 } else { 0 },
        1,
        0,
        2,
    ];
    let exp_xu9_16_info: [u8; 8] = [
        0x03,
        0x03,
        0x03,
        0x03,
        if ctx.v3 && ctx.has_tx { 0x03 } else { 0x01 },
        0x03,
        0x01,
        0x03,
    ];
    for cs in 9..=16u8 {
        s1.push(HostStep::control_in(
            format!("xu{cs}_len"),
            uvc_get(0x85, cs, UVC_XU_ENTITY, 0, 2, 0),
        ));
        s1.push(HostStep::control_in(
            format!("xu{cs}_info"),
            uvc_get(0x86, cs, UVC_XU_ENTITY, 0, 1, 0),
        ));
        if cs == 15 {
            s1.push(HostStep::control_in(
                "xu15_cur",
                uvc_get(0x81, 15, UVC_XU_ENTITY, 0, 8, 0),
            ));
            for (rname, req) in [
                ("xu15_min_stall", 0x82u8),
                ("xu15_max_stall", 0x83),
                ("xu15_res_stall", 0x84),
                ("xu15_def_stall", 0x87),
            ] {
                s1.push(HostStep::control_in(
                    rname,
                    uvc_get(req, 15, UVC_XU_ENTITY, 0, 1, 0),
                ));
                s1.push(HostStep::control_in(
                    format!("{rname}_err"),
                    uvc_get(0x81, 0x02, 0, 0, 1, 0),
                ));
            }
        } else {
            s1.push(HostStep::control_in(
                format!("xu{cs}_min"),
                uvc_get(0x82, cs, UVC_XU_ENTITY, 0, 1, 0),
            ));
            s1.push(HostStep::control_in(
                format!("xu{cs}_max"),
                uvc_get(0x83, cs, UVC_XU_ENTITY, 0, 1, 0),
            ));
            s1.push(HostStep::control_in(
                format!("xu{cs}_res"),
                uvc_get(0x84, cs, UVC_XU_ENTITY, 0, 1, 0),
            ));
            s1.push(HostStep::control_in(
                format!("xu{cs}_def"),
                uvc_get(0x87, cs, UVC_XU_ENTITY, 0, 1, 0),
            ));
            s1.push(HostStep::control_in(
                format!("xu{cs}_cur0"),
                uvc_get(0x81, cs, UVC_XU_ENTITY, 0, 1, 0),
            ));
        }
    }

    s1.extend([
        uvc_set_step("xu9_set", 9, UVC_XU_ENTITY, 0, &[1]),
        HostStep::control_in("xu9_cur", uvc_get(0x81, 9, UVC_XU_ENTITY, 0, 1, 0)),
        uvc_set_step("xu10_set", 10, UVC_XU_ENTITY, 0, &[2]),
        HostStep::control_in("xu10_cur", uvc_get(0x81, 10, UVC_XU_ENTITY, 0, 1, 0)),
        uvc_set_step("xu11_set", 11, UVC_XU_ENTITY, 0, &[1]),
        HostStep::control_in("xu11_cur", uvc_get(0x81, 11, UVC_XU_ENTITY, 0, 1, 0)),
        uvc_set_step(
            "xu12_set",
            12,
            UVC_XU_ENTITY,
            0,
            &[if ctx.has_tx { 0x05 } else { 0x04 }],
        ),
        HostStep::control_in("xu12_cur", uvc_get(0x81, 12, UVC_XU_ENTITY, 0, 1, 0)),
    ]);
    if ctx.v3 && ctx.has_tx {
        s1.extend([
            uvc_set_step("xu13_set2", 13, UVC_XU_ENTITY, 0, &[2]),
            HostStep::control_in("xu13_cur2", uvc_get(0x81, 13, UVC_XU_ENTITY, 0, 1, 0)),
            uvc_set_step("xu13_set0", 13, UVC_XU_ENTITY, 0, &[0]),
            HostStep::control_in("xu13_cur0b", uvc_get(0x81, 13, UVC_XU_ENTITY, 0, 1, 0)),
        ]);
    }
    s1.extend([
        uvc_set_step("xu14_set1", 14, UVC_XU_ENTITY, 0, &[1]),
        HostStep::wait(40_000),
        HostStep::snapshot("snap_freeze1"),
        uvc_set_step("xu14_set0", 14, UVC_XU_ENTITY, 0, &[0]),
        HostStep::wait(40_000),
        HostStep::snapshot("snap_freeze0"),
    ]);

    let oor_cs9_16: [(u8, u8, u8); 8] = [
        (9, 2, 0x04),
        (10, 3, 0x04),
        (11, 2, 0x04),
        (12, if ctx.has_tx { 0x10 } else { 0x05 }, 0x04),
        (
            13,
            if ctx.v3 && ctx.has_tx { 4 } else { 1 },
            if ctx.v3 && ctx.has_tx { 0x04 } else { 0x07 },
        ),
        (14, 2, 0x04),
        (15, 0, 0x07),
        (16, 3, 0x04),
    ];
    for &(cs, bad_v, _) in &oor_cs9_16 {
        s1.push(uvc_set_step(
            format!("oor_xu{cs}"),
            cs,
            UVC_XU_ENTITY,
            0,
            &[bad_v],
        ));
        s1.push(HostStep::control_in(
            format!("err_oor_xu{cs}"),
            uvc_get(0x81, 0x02, 0, 0, 1, 0),
        ));
    }

    // 6. Set cap_pattern=0x07 (checker) + active transient blank & avmute, then save via XU CS 16!
    s1.extend(hid_cfg_steps(
        "tx_pat_chk",
        [0xA0, 0x0C, 1, 10, 0x07, 0, 0, 0],
        numbered,
        hid_if,
    ));
    if ctx.has_tx {
        s1.extend(hid_cfg_steps(
            "tx_avm_pre_save",
            [0xA0, 0x0C, 1, 2, 1, 0, 0, 0],
            numbered,
            hid_if,
        ));
    }
    s1.push(uvc_set_step("xu16_save", 16, UVC_XU_ENTITY, 0, &[1]));
    s1.push(ctx.wait_nvs_idle());
    s1.extend(hid_cfg_steps(
        "nvs_st_after_w2",
        [0xA0, 0x0B, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));

    let res1 = ctx.run_sim(ctx.code, &flash0, s1, false, false, 30_000_000, |_, _| {})?;

    // Verify UVC compliance: MJPEG wCompQuality 0..10000
    let pmin = res1.first_bytes("probe_min")?;
    let pmax = res1.first_bytes("probe_max")?;
    if r16(pmin, 14) != 0 || r16(pmax, 14) != 10_000 {
        return Err(EmuError::Assertion(format!(
            "{}: MJPEG VS_PROBE wCompQuality min={} max={}, want 0..10000",
            ctx.target,
            r16(pmin, 14),
            r16(pmax, 14)
        )));
    }
    // Verify V3 RGB24 VS_COLORFORMAT bMatrixCoefficients == 0x00
    if ctx.v3 {
        let cfg_b = res1.first_bytes("cfg")?;
        let tlvs = parse_tlv(cfg_b).map_err(|e| EmuError::Assertion(e.to_string()))?;
        let mut saw_rgb_fmt = false;
        let mut rgb_matrix = None;
        for (_, d) in &tlvs {
            if d.len() >= 21 && d[1] == 0x24 && d[2] == 0x04 && d[5..9] == [0x7D, 0xEB, 0x36, 0xE4]
            {
                saw_rgb_fmt = true;
            } else if saw_rgb_fmt && d.len() == 6 && d[1] == 0x24 && d[2] == 0x0D {
                rgb_matrix = Some(d[5]);
                break;
            }
        }
        if saw_rgb_fmt && rgb_matrix != Some(0x00) {
            return Err(EmuError::Assertion(format!(
                "{}: RGB24 VS_COLORFORMAT bMatrixCoefficients={rgb_matrix:?}, want Some(0x00)",
                ctx.target
            )));
        }
    }

    // Verify default 0xA0 0x0C GET page 0 & 1
    let g0 = hid_cfg_reply(&res1, "tx_g0_def", numbered)?;
    let g1 = hid_cfg_reply(&res1, "tx_g1_def", numbered)?;
    if g0[0] != 0xA0
        || g0[1] != 0x8C
        || g0[2] != 0
        || (g0[3] & 0x91) != 0
        || g0[4..7] != [0xFF, 0xFF, 0xFF]
        || g0[7] != 0
    {
        return Err(EmuError::Assertion(format!(
            "{}: bad tx_g0_def {}",
            ctx.target,
            hex_str(g0)
        )));
    }
    if g1[0] != 0xA0 || g1[1] != 0x8C || g1[2] != 1 || (g1[6] >> 3) != 0x04 || g1[7] != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: bad tx_g1_def {}",
            ctx.target,
            hex_str(g1)
        )));
    }

    // Verify atomic blank + capture pattern HW registers
    let sb = &res1.snapshot("snap_blank_both")?.x;
    if (sb[reg_vmute] & 0x01) == 0 || (sb[reg_tpat] & 0x1F) != 0x04 {
        return Err(EmuError::Assertion(format!(
            "{}: cap blank HW mismatch vmute=0x{:02X} tpat=0x{:02X}",
            ctx.target, sb[reg_vmute], sb[reg_tpat]
        )));
    }
    if ctx.has_tx
        && ((sb[0xFB07] & 0x06) != 0x06
            || (sb[0xFB13] & 0x01) == 0
            || sb[0xFB10] != 0x11
            || sb[0xFB11] != 0x22
            || sb[0xFB12] != 0x33
            || (sb[0xFB0E] & 0x80) == 0)
    {
        return Err(EmuError::Assertion(format!(
            "{}: TX blank HW mismatch FB07=0x{:02X} FB0E=0x{:02X} FB10..13={:02X} {:02X} {:02X} {:02X}",
            ctx.target, sb[0xFB07], sb[0xFB0E], sb[0xFB10], sb[0xFB11], sb[0xFB12], sb[0xFB13]
        )));
    }
    if (res1.snapshot("snap_pat_bars4")?.x[reg_tpat] & 0x1F) != 0x04
        || (res1.snapshot("snap_pat_cb")?.x[reg_tpat] & 0x1F) != 0x00
        || (res1.snapshot("snap_pat_blk")?.x[reg_tpat] & 0x1F) != 0x11
    {
        return Err(EmuError::Assertion(format!(
            "{}: cap_pattern HW switch failed",
            ctx.target
        )));
    }
    if ctx.has_tx {
        let slo = &res1.snapshot("snap_blank_lo")?.x;
        if (slo[0xFB07] & 0x02) == 0 || (slo[reg_vmute] & 0x01) != 0 {
            return Err(EmuError::Assertion(format!(
                "{}: loopout-only blank mismatch FB07=0x{:02X} vmute=0x{:02X}",
                ctx.target, slo[0xFB07], slo[reg_vmute]
            )));
        }
        let stx = &res1.snapshot("snap_tx_ctrls")?.x;
        if (stx[0xFB0E] & 0x80) == 0
            || (stx[0xFB0E] & 0x04) != 0
            || (stx[0xFB07] & 0x04) == 0
            || (stx[0xFB70] & 0x01) != 0
            || stx[0xFB71] != 0x14
            || stx[0xFB37] != 0x01
        {
            return Err(EmuError::Assertion(format!(
                "{}: TX ctrl HW mismatch FB0E=0x{:02X} FB07=0x{:02X} FB70=0x{:02X} FB71=0x{:02X} FB37=0x{:02X}",
                ctx.target, stx[0xFB0E], stx[0xFB07], stx[0xFB70], stx[0xFB71], stx[0xFB37]
            )));
        }
        let audsrc_rep = hid_cfg_reply(&res1, "tx_audsrc_1", numbered)?;
        if ctx.v3 {
            if audsrc_rep[7] != 0 || (stx[0xD28E] & 0x30) != 0x00 || (stx[0xD28D] & 0x06) != 0x00 {
                return Err(EmuError::Assertion(format!(
                    "{}: S-series TX aud_src=mic failed rep={} D28E=0x{:02X} D28D=0x{:02X}",
                    ctx.target,
                    hex_str(audsrc_rep),
                    stx[0xD28E],
                    stx[0xD28D]
                )));
            }
        } else if audsrc_rep[7] != 3 {
            return Err(EmuError::Assertion(format!(
                "{}: V2 TX aud_src must return err=3, got {}",
                ctx.target,
                hex_str(audsrc_rep)
            )));
        }
        let sdvi = &res1.snapshot("snap_tx_dvi")?.x;
        if (sdvi[0xFB03] & 0x01) == 0 {
            return Err(EmuError::Assertion(format!(
                "{}: DVI force did not set 0xFB03[0] (0x{:02X})",
                ctx.target, sdvi[0xFB03]
            )));
        }
    } else if hid_cfg_reply(&res1, "tx_lo_refuse", numbered)?[7] != 3
        || hid_cfg_reply(&res1, "tx_hdr_refuse", numbered)?[7] != 3
    {
        return Err(EmuError::Assertion(format!(
            "{}: non-TX device did not refuse TX-only commands with err=3",
            ctx.target
        )));
    }

    let bopt_p21 = hid_cfg_reply(&res1, "tx_bopt_p21", numbered)?;
    if ctx.v3 {
        if bopt_p21 != [0xA0, 0x8C, 1, 0x04, 0, 0, 0, 0] {
            return Err(EmuError::Assertion(format!(
                "{}: S-series rejected TX_BLANK_OPT_P21_BTN: {}",
                ctx.target,
                hex_str(bopt_p21)
            )));
        }
    } else if bopt_p21 != [0xA0, 0x8C, 1, 0, 0, 0, 0, 3] {
        return Err(EmuError::Assertion(format!(
            "{}: V2 did not refuse TX_BLANK_OPT_P21_BTN with err=3: {}",
            ctx.target,
            hex_str(bopt_p21)
        )));
    }
    if ctx.has_tx {
        let x_cap_u = &res1.snapshot("snap_cap_unmuted")?.x;
        let x_cap_m = &res1.snapshot("snap_cap_aflg_mute")?.x;
        let x_cap_u2 = &res1.snapshot("snap_cap_aflg_unmute")?.x;
        if (x_cap_u[0xF0B0] & 0x04) != 0
            || (x_cap_m[0xF0B0] & 0x04) != 0x04
            || (x_cap_u2[0xF0B0] & 0x04) != 0
        {
            return Err(EmuError::Assertion(format!(
                "{}: TX_PARAM_AUD_FLAGS TX_DIRTY_CAP mismatch F0B0: unmuted=0x{:02X} mute=0x{:02X} unmute2=0x{:02X}",
                ctx.target, x_cap_u[0xF0B0], x_cap_m[0xF0B0], x_cap_u2[0xF0B0]
            )));
        }
    } else if hid_cfg_reply(&res1, "tx_aflg_unsup", numbered)?[7] != 3 {
        return Err(EmuError::Assertion(format!(
            "{}: non-TX did not refuse TX_PARAM_AUD_FLAGS with err=3",
            ctx.target
        )));
    }

    // Verify UVC XU CS 9..16 metadata, SET_CUR, and OOR STALLs
    for (idx, cs) in (9..=16u8).enumerate() {
        let want_len = if cs == 15 { [8u8, 0] } else { [1, 0] };
        if res1.first_bytes(&format!("xu{cs}_len"))? != want_len
            || res1.first_bytes(&format!("xu{cs}_info"))? != [exp_xu9_16_info[idx]]
        {
            return Err(EmuError::Assertion(format!(
                "{}: XU CS {cs} GET_LEN/GET_INFO mismatch",
                ctx.target
            )));
        }
        if cs == 15 {
            for rname in [
                "xu15_min_stall",
                "xu15_max_stall",
                "xu15_res_stall",
                "xu15_def_stall",
            ] {
                if res1.first(rname)?.outcome != StepOutcome::Stall
                    || res1.first_bytes(&format!("{rname}_err"))? != [0x07]
                {
                    return Err(EmuError::Assertion(format!(
                        "{}: {rname} did not STALL/0x07",
                        ctx.target
                    )));
                }
            }
        } else {
            let exp_cur0 = match cs {
                13 if ctx.v3 && ctx.has_tx => 1,
                16 => 0x04,
                _ => exp_xu9_16_def[idx],
            };
            if res1.first_bytes(&format!("xu{cs}_min"))? != [0x00]
                || res1.first_bytes(&format!("xu{cs}_max"))? != [exp_xu9_16_max[idx]]
                || res1.first_bytes(&format!("xu{cs}_res"))? != [0x01]
                || res1.first_bytes(&format!("xu{cs}_def"))? != [exp_xu9_16_def[idx]]
                || res1.first_bytes(&format!("xu{cs}_cur0"))? != [exp_cur0]
            {
                return Err(EmuError::Assertion(format!(
                    "{}: XU CS {cs} GET_MIN/MAX/RES/DEF/CUR mismatch",
                    ctx.target
                )));
            }
        }
    }
    if res1.first_bytes("xu9_cur")? != [1]
        || res1.first_bytes("xu10_cur")? != [2]
        || res1.first_bytes("xu11_cur")? != [1]
        || res1.first_bytes("xu12_cur")? != [if ctx.has_tx { 0x05 } else { 0x04 }]
        || (res1.snapshot("snap_freeze1")?.x[0xF582] & 0x08) == 0
        || (res1.snapshot("snap_freeze0")?.x[0xF582] & 0x08) != 0
    {
        return Err(EmuError::Assertion(format!(
            "{}: UVC XU CS 9..16 SET_CUR verification failed",
            ctx.target
        )));
    }
    if ctx.v3
        && ctx.has_tx
        && (res1.first_bytes("xu13_cur2")? != [2] || res1.first_bytes("xu13_cur0b")? != [0])
    {
        return Err(EmuError::Assertion(format!(
            "{}: ms2131s XU CS 13 SET_CUR/GET_CUR failed",
            ctx.target
        )));
    }
    let xu15 = res1.first_bytes("xu15_cur")?;
    if (xu15[0] & 0x01) == 0 || r16(xu15, 4) != 1920 || r16(xu15, 6) != 1080 {
        return Err(EmuError::Assertion(format!(
            "{}: XU CS 15 rx_telemetry mismatch {}",
            ctx.target,
            hex_str(xu15)
        )));
    }
    for &(cs, _, exp_err) in &oor_cs9_16 {
        if res1.first(&format!("oor_xu{cs}"))?.outcome != StepOutcome::Stall
            || res1.first_bytes(&format!("err_oor_xu{cs}"))? != [exp_err]
        {
            return Err(EmuError::Assertion(format!(
                "{}: oor_xu{cs} did not STALL/0x{exp_err:02X}",
                ctx.target
            )));
        }
    }

    // Verify Companion NVS TX_SAVED bit (0x10)
    let nvs_st = hid_cfg_reply(&res1, "nvs_st_after_w2", numbered)?;
    if (nvs_st[4] & 0x11) != 0x11 {
        return Err(EmuError::Assertion(format!(
            "{}: NVS status after XU16 save missing TX_SAVED (0x10): {}",
            ctx.target,
            hex_str(nvs_st)
        )));
    }

    // Boot 2: Cold reboot from mutated flash -> non-transient TX prefs persist, transient blank/avmute MUST boot 0!
    let flash_saved = res1.model.flash.clone();
    let mut s2 = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(50_000),
    ];
    s2.extend(hid_cfg_steps(
        "boot2_g0",
        [0xA0, 0x0C, 0, 0, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s2.extend(hid_cfg_steps(
        "boot2_g1",
        [0xA0, 0x0C, 0, 1, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    let res2 = ctx.run_sim(
        ctx.code,
        &flash_saved,
        s2,
        false,
        false,
        10_000_000,
        |_, _| {},
    )?;
    let b2_g0 = hid_cfg_reply(&res2, "boot2_g0", numbered)?;
    let b2_g1 = hid_cfg_reply(&res2, "boot2_g1", numbered)?;
    // Transient bits (b0=tx_blank, b4=avmute, b7=cap_blank) MUST ALL be 0 after cold boot!
    if (b2_g0[3] & 0x91) != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: transient blank/avmute leaked across cold reboot: {}",
            ctx.target,
            hex_str(b2_g0)
        )));
    }
    // Non-transient cap_pattern=0x07 MUST survive cold boot on all targets!
    if (b2_g1[6] >> 3) != 0x07 {
        return Err(EmuError::Assertion(format!(
            "{}: cap_pattern=0x07 did not persist across cold boot: {}",
            ctx.target,
            hex_str(b2_g1)
        )));
    }
    if ctx.has_tx
        && (b2_g0[4..7] != [0x11, 0x22, 0x33] || (b2_g1[3] & 0x04) == 0 || b2_g1[5] != 0x14)
    {
        return Err(EmuError::Assertion(format!(
            "{}: TX NVS prefs did not persist across cold boot: g0={} g1={}",
            ctx.target,
            hex_str(b2_g0),
            hex_str(b2_g1)
        )));
    }

    if ctx.has_tx {
        let ta = tx_act_addr.ok_or_else(|| EmuError::Assertion("missing _tx_active".into()))?;
        let tx_dirty_addr = sym_u16(ctx.syms, "_tx_ctrl_dirty")?;
        let vsif_mode = hdmi_mode("4k30_y444_vsif")
            .ok_or_else(|| EmuError::Assertion("missing 4k30_y444_vsif".into()))?
            .with_overrides(
                true,
                &[
                    (0xE3E0, 0x2F00_0C03),
                    (0xE3E4, 0x0000_0008),
                    (0xE368, 0xDEAD_BEEF),
                    (0xE36C, 0x0000_0000),
                ],
            );
        let mut s_vsif = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::sink_hpd(true, Some(build_dirty_hdmi20_edid_256())),
            HostStep::hdmi_raw_mode("4k30_raw_vsif", vsif_mode),
            HostStep::hdmi_wait_cond(
                "vsif_lock",
                WaitCond::new(move |c, _| {
                    c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && c.x[ta] == 1
                }),
                3_000_000,
            ),
            HostStep::wait(40_000),
            HostStep::snapshot("vsif_auto"),
        ];
        s_vsif.extend(hid_cfg_steps(
            "vsif_pt",
            [0xA0, 0x0C, 1, 5, 1, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s_vsif.push(HostStep::hdmi_wait_cond(
            "vsif_pt_sync",
            WaitCond::new(move |c, _| c.x[tx_dirty_addr] == 0),
            500_000,
        ));
        s_vsif.push(HostStep::wait(40_000));
        s_vsif.push(HostStep::snapshot("vsif_pt_snap"));
        s_vsif.extend(hid_cfg_steps(
            "vsif_strip",
            [0xA0, 0x0C, 1, 5, 2, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s_vsif.push(HostStep::hdmi_wait_cond(
            "vsif_strip_sync",
            WaitCond::new(move |c, _| c.x[tx_dirty_addr] == 0),
            500_000,
        ));
        s_vsif.push(HostStep::wait(40_000));
        s_vsif.push(HostStep::snapshot("vsif_strip_snap"));

        let res_vsif = ctx.run_sim(
            ctx.code,
            &flash0,
            s_vsif,
            false,
            false,
            15_000_000,
            |_, _| {},
        )?;
        let x_auto = &res_vsif.snapshot("vsif_auto")?.x;
        let x_pt = &res_vsif.snapshot("vsif_pt_snap")?.x;
        let x_strip = &res_vsif.snapshot("vsif_strip_snap")?.x;
        if (x_auto[0xFB0F] & 0x01) != 0
            || (x_pt[0xFB0F] & 0x01) != 0x01
            || (x_strip[0xFB0F] & 0x01) != 0
        {
            return Err(EmuError::Assertion(format!(
                "{}: TX_VSIF_PASSTHROUGH HW mismatch FB0F: auto=0x{:02X} pt=0x{:02X} strip=0x{:02X}",
                ctx.target, x_auto[0xFB0F], x_pt[0xFB0F], x_strip[0xFB0F]
            )));
        }
        let saw_raw_vsif = res_vsif
            .model
            .tx_infoframes
            .iter()
            .any(|(itype, ver, ilen, pkt)| {
                *itype == 0x81
                    && *ver == 1
                    && *ilen == 8
                    && pkt.len() >= 8
                    && pkt[1..8] == [0x03, 0x0C, 0x00, 0xEF, 0xBE, 0xAD, 0xDE]
            });
        if !saw_raw_vsif {
            return Err(EmuError::Assertion(format!(
                "{}: TX_VSIF_PASSTHROUGH did not emit raw RX VSIF packet: {:?}",
                ctx.target, res_vsif.model.tx_infoframes
            )));
        }
    }
    Ok(())
}

fn check_tx_cap_privacy_across_lock(ctx: &NvsCtx<'_>) -> Result<(), EmuError> {
    let numbered = ctx.v3;
    let hid_if = ctx.hid_if;
    let reg_vmute = if ctx.v3 { 0xFCB9 } else { 0xF6E9 };
    let reg_tpat = if ctx.v3 { 0xFCBA } else { 0xF6EA };
    let sig_addr = sym_u16(ctx.syms, "_signal_present")?;
    let rx_st_addr = sym_u16(ctx.syms, "_rx_state")?;
    let avm_addr = sym_u16(ctx.syms, "_av_muted")?;
    let vrun_addr = sym_u16(ctx.syms, "_video_running")?;
    let slive_addr = sym_u16(ctx.syms, "_stream_live")?;
    let tx_dirty_addr = sym_u16(ctx.syms, "_tx_ctrl_dirty")?;

    let leak_seen = Arc::new(AtomicBool::new(false));
    let leak_flag = Arc::clone(&leak_seen);
    let wait_locked_unmuted = WaitCond::new(move |c, _m| {
        if (c.x[reg_vmute] & 0x01) == 0 || (c.x[reg_tpat] & 0x1F) != 0x07 {
            leak_flag.store(true, Ordering::Relaxed);
        }
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && c.x[avm_addr] == 0
    });

    let flash0 = make_flash_with_serial(ctx.v3);
    let mut s = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::wait(40_000),
        uvc_set_step("c_yuy2", 2, 0, 1, &make_vs_probe_q(1, 1, 166_666, 0)),
        HostStep::ep7_in(400_000),
        HostStep::hdmi_wait_cond(
            "priv_live_nosig",
            WaitCond::new(move |c, _m| c.x[vrun_addr] == 1 && c.x[slive_addr] == 1),
            1_000_000,
        ),
    ];
    s.extend(hid_cfg_steps(
        "priv_pat_chk",
        [0xA0, 0x0C, 1, 10, 0x07, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s.extend(hid_cfg_steps(
        "priv_arm_blank",
        [0xA0, 0x0C, 2, 0x20, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s.push(HostStep::hdmi_wait_cond(
        "priv_armed",
        WaitCond::new(move |c, _m| {
            c.x[tx_dirty_addr] == 0
                && (c.x[reg_vmute] & 0x01) == 1
                && (c.x[reg_tpat] & 0x1F) == 0x07
        }),
        1_500_000,
    ));
    s.push(HostStep::snapshot("cap_priv_nosig"));
    s.push(HostStep::hdmi_mode("1080p60_rgb", false));
    s.push(HostStep::hdmi_wait_cond(
        "priv_lock_unmute",
        wait_locked_unmuted,
        3_500_000,
    ));
    s.push(HostStep::wait(80_000));
    s.push(HostStep::snapshot("cap_priv_locked"));
    s.extend(hid_cfg_steps(
        "priv_disarm",
        [0xA0, 0x0C, 2, 0x00, 0, 0, 0, 0],
        numbered,
        hid_if,
    ));
    s.push(HostStep::hdmi_wait_cond(
        "priv_unblanked",
        WaitCond::new(move |c, _m| c.x[tx_dirty_addr] == 0 && (c.x[reg_vmute] & 0x01) == 0),
        1_000_000,
    ));
    s.push(HostStep::snapshot("cap_priv_unblanked"));

    let res = ctx.run_sim(ctx.code, &flash0, s, false, false, 20_000_000, |_, _| {})?;
    let x_ns = &res.snapshot("cap_priv_nosig")?.x;
    if (x_ns[reg_vmute] & 0x01) != 1 || (x_ns[reg_tpat] & 0x1F) != 0x07 {
        return Err(EmuError::Assertion(format!(
            "{}: cap privacy not armed during NO SIGNAL vmute=0x{:02X} tpat=0x{:02X}",
            ctx.target, x_ns[reg_vmute], x_ns[reg_tpat]
        )));
    }
    if leak_seen.load(Ordering::Relaxed) {
        return Err(EmuError::Assertion(format!(
            "{}: capture privacy unblank/pattern leak across NO SIGNAL -> HDMI lock",
            ctx.target
        )));
    }
    let x_lk = &res.snapshot("cap_priv_locked")?.x;
    if x_lk[sig_addr] != 1
        || x_lk[rx_st_addr] != 4
        || x_lk[avm_addr] != 0
        || (x_lk[reg_vmute] & 0x01) != 1
        || (x_lk[reg_tpat] & 0x1F) != 0x07
    {
        return Err(EmuError::Assertion(format!(
            "{}: cap privacy failed after unmute_ticks>=5 sig={} rx={} avm={} vmute=0x{:02X} tpat=0x{:02X}",
            ctx.target,
            x_lk[sig_addr],
            x_lk[rx_st_addr],
            x_lk[avm_addr],
            x_lk[reg_vmute],
            x_lk[reg_tpat]
        )));
    }
    let x_ub = &res.snapshot("cap_priv_unblanked")?.x;
    if (x_ub[reg_vmute] & 0x01) != 0 {
        return Err(EmuError::Assertion(format!(
            "{}: cap privacy did not unmute after disarm vmute=0x{:02X}",
            ctx.target, x_ub[reg_vmute]
        )));
    }
    Ok(())
}

fn check_spi_nvs_persistence(
    code: &[u8],
    patched_code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    cap_flags: u8,
) -> Result<(), EmuError> {
    if (cap_flags & 0x10) == 0 {
        return Err(EmuError::Assertion(format!(
            "{target}: MS_CAP_FLASH_SAVE (0x10) missing in cap_flags=0x{cap_flags:02X}"
        )));
    }
    let ctx = NvsCtx {
        code,
        patched_code,
        syms,
        target,
        v3,
        has_tx: (cap_flags & 0x01) != 0,
        has_spdif: (cap_flags & 0x02) != 0,
        has_aspect: (cap_flags & 0x80) != 0,
        has_ext_codec: (cap_flags & 0x04) != 0,
        has_mixer: v3 && (cap_flags & 0x04) != 0,
        has_uac_out: syms.contains_key("_alt_aud_out"),
        hid_if: normal_hid_if(syms),
        nvs_state_addr: sym_u16(syms, "_nvs_state")?,
        nvs_pending_addr: sym_u16(syms, "_nvs_pending_op")?,
    };

    check_nvs_save_reload_and_reset(&ctx)?;
    check_nvs_rgb_limit_and_low_latency_persistence(&ctx)?;
    check_nvs_rollover_and_power_cut(&ctx)?;
    check_nvs_undersized_flash(&ctx)?;
    check_nvs_cap_clamping(&ctx)?;
    if ctx.has_ext_codec {
        check_nvs_codec_busy(&ctx)?;
    }
    check_nvs_recovery_and_security(&ctx)?;
    check_tx_cap_privacy_across_lock(&ctx)?;
    check_wave2_tx_ctrl_and_xu_9_16(&ctx)?;
    Ok(())
}

fn vsif_regs(
    oui: [u8; 3],
    payload: &[u8],
    vlen_override: Option<u8>,
    cks_xor: u8,
) -> (u32, u32, [u8; 24]) {
    let vlen = vlen_override.unwrap_or((3 + payload.len()) as u8);
    let mut pb_tail = [0u8; 24];
    let n = payload.len().min(24);
    pb_tail[..n].copy_from_slice(&payload[..n]);
    let body_sum = oui
        .iter()
        .chain(payload.iter().take(usize::from(vlen).saturating_sub(3)))
        .fold(0u8, |acc, &b| acc.wrapping_add(b));
    let pb0 = 0u8.wrapping_sub(
        0x81u8
            .wrapping_add(0x01)
            .wrapping_add(vlen)
            .wrapping_add(body_sum),
    ) ^ cks_xor;
    let st0 = u32::from_le_bytes([oui[0], oui[1], oui[2], pb0]);
    let st1 = u32::from(vlen);
    (st0, st1, pb_tail)
}

fn push_vsif_poke(
    script: &mut Vec<HostStep>,
    oui: [u8; 3],
    payload: &[u8],
    vlen_override: Option<u8>,
    cks_xor: u8,
    ef80_bits: u32,
) {
    let (st0, st1, pb_tail) = vsif_regs(oui, payload, vlen_override, cks_xor);
    script.push(HostStep::poke_xram_slice(
        0xE3E0,
        st0.to_le_bytes().to_vec(),
    ));
    script.push(HostStep::poke_xram_slice(
        0xE3E4,
        st1.to_le_bytes().to_vec(),
    ));
    script.push(HostStep::poke_xram_slice(0xE368, pb_tail.to_vec()));
    script.push(HostStep::poke_xram_slice(
        0xEF80,
        ef80_bits.to_le_bytes().to_vec(),
    ));
}

fn check_dv_lldv_and_vsif(
    code: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    v3: bool,
    cap_flags: u8,
) -> Result<(), EmuError> {
    let has_tx = (cap_flags & 0x01) != 0;
    let numbered = v3;
    let hid_if = normal_hid_if(syms);
    let sig_addr = sym_u16(syms, "_signal_present")?;
    let rx_st_addr = sym_u16(syms, "_rx_state")?;
    let mute_reg: usize = if v3 { 0xFCB9 } else { 0xF6E9 };
    let vsi_valid_addr = if has_tx {
        Some(sym_u16(syms, "_rx_vsi_valid")?)
    } else {
        None
    };
    let tx_act_addr = if has_tx {
        Some(sym_u16(syms, "_tx_active")?)
    } else {
        None
    };
    let tx_dirty_addr = sym_u16(syms, "_tx_ctrl_dirty")?;
    let flash0 = make_flash_with_serial(v3);

    let is_locked = WaitCond::new(move |c, _| {
        c.x[sig_addr] == 1
            && c.x[rx_st_addr] == 4
            && (c.x[mute_reg] & 1) == 0
            && tx_act_addr.is_none_or(|ta| c.x[ta] == 1)
    });
    let is_unplugged = WaitCond::new(move |c, _| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);
    let vsi_irq_cleared = WaitCond::new(|c, _| (get_le32(&c.x[..], 0xEF80) & 0x0800_8000) == 0);

    let mut dv_std_pl = [0u8; 24];
    dv_std_pl[0] = 0x02;
    let mut lldv_pl = [0u8; 24];
    lldv_pl[0] = 0x03;
    lldv_pl[1] = 0xAA;
    lldv_pl[2] = 0x55;
    let hdmi14_4k_pl = [0x20u8, 0x01];
    let bad_hdmi14_pl = [0xAAu8, 0xBB];

    let mut s = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    if has_tx {
        s.push(HostStep::sink_hpd(
            true,
            Some(build_dirty_hdmi20_edid_256()),
        ));
        s.extend(hid_cfg_steps(
            "dv_vsif_pt",
            [0xA0, 0x0C, 1, 5, 1, 0, 0, 0],
            numbered,
            hid_if,
        ));
        s.push(HostStep::hdmi_wait_cond(
            "dv_pt_dirty",
            WaitCond::new(move |c, _| c.x[tx_dirty_addr] == 0),
            500_000,
        ));
    }
    s.push(HostStep::hdmi_mode("1080p60_rgb", false));
    s.push(HostStep::hdmi_wait_cond(
        "dv_lock_sdr",
        is_locked.clone(),
        3_000_000,
    ));
    s.push(HostStep::wait(60_000));
    s.push(HostStep::snapshot("dv_sdr"));

    // Case 4a: bad checksum / out-of-range vlen from clean SDR state
    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &dv_std_pl,
        None,
        0x01,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_bad_cks",
        vsi_irq_cleared.clone(),
        300_000,
    ));
    s.push(HostStep::snapshot("dv_bad_cks"));

    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &lldv_pl,
        Some(2),
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_vlen_lo",
        vsi_irq_cleared.clone(),
        300_000,
    ));
    s.push(HostStep::snapshot("dv_bad_vlen_lo"));

    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &lldv_pl,
        Some(28),
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_vlen_hi",
        vsi_irq_cleared.clone(),
        300_000,
    ));
    s.push(HostStep::snapshot("dv_bad_vlen_hi"));

    // Case 2: Standard DV
    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &dv_std_pl,
        None,
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_std",
        WaitCond::new(|c, _| {
            (c.x[0x1F57] & 0xF0) == 0x90 && (get_le32(&c.x[..], 0xEF80) & (1 << 15)) == 0
        }),
        400_000,
    ));
    s.push(HostStep::snapshot("dv_std"));

    // Case 3: LLDV + TX_VSIF_PASSTHROUGH
    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &lldv_pl,
        None,
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_lldv",
        WaitCond::new(|c, _| {
            (c.x[0x1F57] & 0xF0) == 0xB0 && (get_le32(&c.x[..], 0xEF80) & (1 << 15)) == 0
        }),
        400_000,
    ));
    s.push(HostStep::snapshot("dv_lldv"));

    // Case 4b: bad checksum / bad vlen while LLDV is active must not overwrite valid VSIF
    push_vsif_poke(
        &mut s,
        [0x03, 0x0C, 0x00],
        &bad_hdmi14_pl,
        None,
        0x01,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_bad_active1",
        vsi_irq_cleared.clone(),
        300_000,
    ));
    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &dv_std_pl,
        Some(28),
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_bad_active2",
        vsi_irq_cleared.clone(),
        300_000,
    ));
    s.push(HostStep::snapshot("dv_bad_while_active"));

    // Case 5a: ~500 ms expiry for LLDV while 0xE3E0..0xE37C remain latched
    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &lldv_pl,
        None,
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_rearm_exp",
        WaitCond::new(|c, _| {
            (c.x[0x1F57] & 0xF0) == 0xB0 && (get_le32(&c.x[..], 0xEF80) & (1 << 15)) == 0
        }),
        400_000,
    ));
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_expire",
        WaitCond::new(move |c, _| {
            (c.x[0x1F57] & 0x30) == 0
                && vsi_valid_addr.is_none_or(|a| c.x[a] == 0)
                && (!has_tx || (c.x[0xFB0F] & 0x01) == 0)
        }),
        2_000_000,
    ));
    s.push(HostStep::snapshot("dv_expired"));

    // Case 5b: ~500 ms expiry for HDMI 1.4b 4K VSIF (clears rx_info.video_format)
    push_vsif_poke(
        &mut s,
        [0x03, 0x0C, 0x00],
        &hdmi14_4k_pl,
        None,
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "vsi_4k_wait_active",
        WaitCond::new(move |c, _| {
            (c.x[0x1F43] & 0x0C) == 0x04
                && (get_le32(&c.x[..], 0xEF80) & (1 << 15)) == 0
                && vsi_valid_addr.is_none_or(|a| c.x[a] == 1)
                && (!has_tx || (c.x[0xFB0F] & 0x01) == 1)
        }),
        400_000,
    ));
    s.push(HostStep::snapshot("vsi_4k_active"));
    s.push(HostStep::hdmi_wait_cond(
        "vsi_4k_wait_expire",
        WaitCond::new(move |c, _| {
            (c.x[0x1F43] & 0x0C) == 0
                && vsi_valid_addr.is_none_or(|a| c.x[a] == 0)
                && (!has_tx || (c.x[0xFB0F] & 0x01) == 0)
        }),
        2_000_000,
    ));
    s.push(HostStep::snapshot("vsi_4k_expired"));

    // Case 6: AVI change acceleration (0xEF80[24] without fresh VSIF -> ~150 ms)
    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &lldv_pl,
        None,
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_pre_avi",
        WaitCond::new(|c, _| {
            (c.x[0x1F57] & 0xF0) == 0xB0 && (get_le32(&c.x[..], 0xEF80) & (1 << 15)) == 0
        }),
        400_000,
    ));
    s.push(HostStep::snapshot("dv_pre_avi_accel"));
    s.push(HostStep::poke_xram_slice(
        0xEF80,
        0x0100_0000u32.to_le_bytes().to_vec(),
    ));
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_avi_accel",
        WaitCond::new(move |c, _| {
            (c.x[0x1F57] & 0x30) == 0
                && vsi_valid_addr.is_none_or(|a| c.x[a] == 0)
                && (!has_tx || (c.x[0xFB0F] & 0x01) == 0)
        }),
        450_000,
    ));
    s.push(HostStep::snapshot("dv_post_avi_accel"));

    // Case 7a: Unplug cleanup with active LLDV
    push_vsif_poke(
        &mut s,
        [0x46, 0xD0, 0x00],
        &lldv_pl,
        None,
        0x00,
        0x0000_8000,
    );
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_pre_unplug",
        WaitCond::new(|c, _| {
            (c.x[0x1F57] & 0xF0) == 0xB0 && (get_le32(&c.x[..], 0xEF80) & (1 << 15)) == 0
        }),
        400_000,
    ));
    s.push(HostStep::hdmi_unplug());
    s.push(HostStep::hdmi_wait_cond(
        "dv_wait_unplug",
        is_unplugged.clone(),
        2_000_000,
    ));
    s.push(HostStep::snapshot("dv_unplug"));

    // Case 7b: Unplug cleanup with active HDMI 1.4b 4K VSIF
    s.push(HostStep::hdmi_mode("4k30_y444_vsif", false));
    s.push(HostStep::hdmi_wait_cond(
        "vsi_4k_lock",
        WaitCond::new(move |c, _| {
            c.x[sig_addr] == 1
                && c.x[rx_st_addr] == 4
                && (c.x[mute_reg] & 1) == 0
                && (c.x[0x1F43] & 0x0C) == 0x04
                && tx_act_addr.is_none_or(|ta| c.x[ta] == 1)
        }),
        3_000_000,
    ));
    s.push(HostStep::snapshot("vsi_4k_pre_unplug"));
    s.push(HostStep::hdmi_unplug());
    s.push(HostStep::hdmi_wait_cond(
        "vsi_4k_wait_unplug",
        is_unplugged,
        2_000_000,
    ));
    s.push(HostStep::snapshot("vsi_4k_post_unplug"));

    let res = run_emu(code, &flash0, s, v3, 4, 0xFF, 25_000_000)?;

    let check_clean_state = |tag: &str| -> Result<(), EmuError> {
        let x = &res.snapshot(tag)?.x[..];
        let t2 = decode_t2_from_xram(x, tag)?;
        if (x[0x1F57] & 0xF0) != 0x80 || t2.vsi_video_format != 0 || t2.vsi_hdmi_vic != 0 {
            return Err(EmuError::Assertion(format!(
                "{target}/{tag}: expected clean DV/VSIF state (0x1F57=0x{:02X}, vfmt={}, hvic={})",
                x[0x1F57], t2.vsi_video_format, t2.vsi_hdmi_vic
            )));
        }
        if let Some(va) = vsi_valid_addr {
            if x[va] != 0 || (x[0xFB0F] & 0x01) != 0 {
                return Err(EmuError::Assertion(format!(
                    "{target}/{tag}: expected rx_vsi_valid=0 and 0xFB0F[0]=0, got valid={} FB0F=0x{:02X}",
                    x[va], x[0xFB0F]
                )));
            }
        }
        Ok(())
    };

    check_clean_state("dv_sdr")?;
    for tag in ["dv_bad_cks", "dv_bad_vlen_lo", "dv_bad_vlen_hi"] {
        check_clean_state(tag)?;
        let x = &res.snapshot(tag)?.x[..];
        if (get_le32(x, 0xEF80) & 0x0800_8000) != 0 {
            return Err(EmuError::Assertion(format!(
                "{target}/{tag}: VSI IRQ bit not cleared: 0x{:08X}",
                get_le32(x, 0xEF80)
            )));
        }
    }

    let x_std = &res.snapshot("dv_std")?.x[..];
    let t2_std = decode_t2_from_xram(x_std, "dv_std")?;
    if (x_std[0x1F57] & 0xF0) != 0x90
        || (get_le32(x_std, 0xEF80) & (1 << 15)) != 0
        || t2_std.vsi_video_format != 0
    {
        return Err(EmuError::Assertion(format!(
            "{target}/dv_std: 0x1F57=0x{:02X} ef80=0x{:08X} vfmt={}",
            x_std[0x1F57],
            get_le32(x_std, 0xEF80),
            t2_std.vsi_video_format
        )));
    }
    if let Some(va) = vsi_valid_addr {
        if x_std[va] != 1 || (x_std[0xFB0F] & 0x01) != 1 {
            return Err(EmuError::Assertion(format!(
                "{target}/dv_std: TX passthrough mismatch valid={} FB0F=0x{:02X}",
                x_std[va], x_std[0xFB0F]
            )));
        }
    }

    for tag in ["dv_lldv", "dv_bad_while_active"] {
        let x = &res.snapshot(tag)?.x[..];
        let t2 = decode_t2_from_xram(x, tag)?;
        if (x[0x1F57] & 0xF0) != 0xB0
            || (get_le32(x, 0xEF80) & (1 << 15)) != 0
            || t2.vsi_video_format != 0
        {
            return Err(EmuError::Assertion(format!(
                "{target}/{tag}: expected LLDV 0xB0, got 0x1F57=0x{:02X} ef80=0x{:08X} vfmt={}",
                x[0x1F57],
                get_le32(x, 0xEF80),
                t2.vsi_video_format
            )));
        }
        if let Some(va) = vsi_valid_addr {
            if x[va] != 1 || (x[0xFB0F] & 0x01) != 1 {
                return Err(EmuError::Assertion(format!(
                    "{target}/{tag}: TX passthrough mismatch valid={} FB0F=0x{:02X}",
                    x[va], x[0xFB0F]
                )));
            }
        }
    }

    if has_tx {
        let saw_lldv_tx = res.model.tx_infoframes.iter().any(|(t, ver, ilen, pkt)| {
            *t == 0x81
                && *ver == 1
                && *ilen == 27
                && pkt.len() >= 28
                && pkt[1..7] == [0x46, 0xD0, 0x00, 0x03, 0xAA, 0x55]
                && pkt
                    .iter()
                    .fold(0x81u8.wrapping_add(*ver).wrapping_add(*ilen), |a, &b| {
                        a.wrapping_add(b)
                    })
                    == 0
        });
        if !saw_lldv_tx {
            return Err(EmuError::Assertion(format!(
                "{target}: TX_VSIF_PASSTHROUGH did not forward raw LLDV VSIF: {:?}",
                res.model.tx_infoframes
            )));
        }
        let saw_bad_tx = res.model.tx_infoframes.iter().any(|(t, _, _, pkt)| {
            *t == 0x81 && pkt.len() >= 6 && pkt[1..6] == [0x03, 0x0C, 0x00, 0xAA, 0xBB]
        });
        if saw_bad_tx {
            return Err(EmuError::Assertion(format!(
                "{target}: bad-checksum VSIF leaked to HDMI TX"
            )));
        }
    }

    check_clean_state("dv_expired")?;
    let x_dv_exp = &res.snapshot("dv_expired")?.x[..];
    if x_dv_exp[0xE3E0..0xE3E3] != [0x46, 0xD0, 0x00]
        || x_dv_exp[0xE3E4] != 27
        || x_dv_exp[0xE368..0xE36B] != [0x03, 0xAA, 0x55]
    {
        return Err(EmuError::Assertion(format!(
            "{target}/dv_expired: expected HW VSI regs latched"
        )));
    }

    let x_4k_act = &res.snapshot("vsi_4k_active")?.x[..];
    let t2_4k_act = decode_t2_from_xram(x_4k_act, "vsi_4k_active")?;
    if t2_4k_act.vsi_video_format != 1 || t2_4k_act.vsi_hdmi_vic != 1 {
        return Err(EmuError::Assertion(format!(
            "{target}/vsi_4k_active: expected vfmt=1 hvic=1, got vfmt={} hvic={}",
            t2_4k_act.vsi_video_format, t2_4k_act.vsi_hdmi_vic
        )));
    }
    check_clean_state("vsi_4k_expired")?;
    let x_4k_exp = &res.snapshot("vsi_4k_expired")?.x[..];
    if x_4k_exp[0xE3E0..0xE3E3] != [0x03, 0x0C, 0x00] {
        return Err(EmuError::Assertion(format!(
            "{target}/vsi_4k_expired: expected HW VSI regs latched"
        )));
    }

    check_clean_state("dv_post_avi_accel")?;
    let avi_ic_delta = res.snapshot("dv_post_avi_accel")?.ic - res.snapshot("dv_pre_avi_accel")?.ic;
    if avi_ic_delta >= 450_000 {
        return Err(EmuError::Assertion(format!(
            "{target}: AVI acceleration took too long ({avi_ic_delta} insns)"
        )));
    }

    check_clean_state("dv_unplug")?;
    let x_4k_pre = &res.snapshot("vsi_4k_pre_unplug")?.x[..];
    let t2_4k_pre = decode_t2_from_xram(x_4k_pre, "vsi_4k_pre_unplug")?;
    if t2_4k_pre.vsi_video_format != 1 || t2_4k_pre.vsi_hdmi_vic != 1 {
        return Err(EmuError::Assertion(format!(
            "{target}/vsi_4k_pre_unplug: expected vfmt=1 hvic=1"
        )));
    }
    if let Some(va) = vsi_valid_addr {
        if x_4k_pre[va] != 1 || (x_4k_pre[0xFB0F] & 0x01) != 1 {
            return Err(EmuError::Assertion(format!(
                "{target}/vsi_4k_pre_unplug: expected valid=1 and FB0F[0]=1"
            )));
        }
    }
    check_clean_state("vsi_4k_post_unplug")?;
    Ok(())
}

pub fn run(args: &CfgArgs) -> Result<(), EmuError> {
    if crc16_ccitt_false(b"123456789") != 0x29B1 {
        return Err(EmuError::Assertion(
            "CRC-16/CCITT-FALSE self-test failed".into(),
        ));
    }

    let code = fs::read(&args.code).map_err(|source| EmuError::IoPath {
        path: args.code.clone(),
        source,
    })?;
    let bin_bytes = fs::read(&args.bin).map_err(|source| EmuError::IoPath {
        path: args.bin.clone(),
        source,
    })?;
    let syms = parse_map_symbols_file(&args.map)?;

    let ea0_insns = check_cfg_apply_ea0_static(&args.map)?;
    let (patched_code, exp_tid, cap_flags) =
        check_offline_patch_and_fallback(&bin_bytes, &syms, &args.target, args.v3)?;
    check_hid_0xa0_and_recovery(
        &code,
        &patched_code,
        &syms,
        &args.target,
        args.v3,
        exp_tid,
        cap_flags,
    )?;
    check_wave3a_edid_telemetry_interlace(&code, &syms, &args.target, args.v3, cap_flags)?;
    check_wave3b_hdr_and_deinterlace(&code, &syms, &args.target, args.v3)?;
    check_dv_lldv_and_vsif(&code, &syms, &args.target, args.v3, cap_flags)?;
    check_low_latency_genlock(&code, &syms, &args.target, args.v3)?;
    check_wave4b_dwc3_ep7_hardening(&code, &syms, &args.target, args.v3)?;
    let hud_ok = check_hdcp_telemetry_and_hud(&code, &syms, &args.target, args.v3)?;
    let (mixer_ok, uac_out_ok) =
        check_audio_mixer_and_uac_out(&code, &syms, &args.target, args.v3, cap_flags)?;
    let mut v3_uac_mode = V3UacMode::Standard3Alt;
    if args.v3 {
        v3_uac_mode = check_v3_uac_6ch_identity(&code, &args.target, uac_out_ok)?;
        check_s_rgb24_bypass_regressions(&code, &syms, &args.target)?;
    } else {
        check_v2_aspect_ratio(&code, &syms, &args.target)?;
        check_v2_wave3b_ultrawide_and_pr(&code, &syms, &args.target)?;
        check_v2_aspect_default_2(&bin_bytes, &syms, &args.target)?;
    }
    let xu_ok = check_uvc_xu(
        &code,
        &patched_code,
        &syms,
        &args.target,
        args.v3,
        cap_flags,
    )?;
    check_uvc_pu_backlight_aspect(&code, &patched_code, &syms, &args.target, args.v3)?;
    let spi_uid_ok =
        check_spi_uid_iserial(&code, &patched_code, &args.target, args.v3, v3_uac_mode)?;
    check_spi_nvs_persistence(
        &code,
        &patched_code,
        &syms,
        &args.target,
        args.v3,
        cap_flags,
    )?;

    let mut extra = String::from(
        ", wave3a(edid_0xA0_05+telemetry_vsync+1080i_540)=OK, wave3b(hdr_drm_0x87+deint_k20)=OK, dv_vsif(sdr+dv+lldv+cks+exp+avi+unplug)=OK, wave4b_dwc3(Emu1..4)=OK, hdcp_avmute_tm=OK, pu_aspect(CS01)=OK, spi_nvs(save/reload+128slot_rollover+power_cut+torn+undersize+reset+rec_exit)=OK",
    );
    if spi_uid_ok {
        extra.push_str(", spi_uid(0x4B+hex32+prio+bad_fb)=OK");
    }
    if hud_ok {
        extra.push_str(", v3_hud(320x180+hdcp_alert+exit)=OK");
    }
    if args.v3 {
        match v3_uac_mode {
            V3UacMode::Uac6ch16 => extra.push_str(", uac_6ch_id(bcd=3101/2101+ser_bump+576B)=OK"),
            V3UacMode::Uac6ch24 => {
                extra.push_str(", uac_6ch_24bit(bcd=3102/2102+ser_bump2+864B+0x59)=OK");
            }
            V3UacMode::Standard3Alt => {}
        }
        extra.push_str(", s_rgb24(M1/M2/M3)=OK");
    } else {
        extra
            .push_str(", v2_aspect(pillar/letter/1080i/guards/toggle)=OK, v2_w3b(uw_wr+pr1_ar)=OK");
    }
    if mixer_ok {
        extra.push_str(", mixer(0xA0_07/08+MIX1..3+CJC8988)=OK");
    }
    if uac_out_ok {
        extra.push_str(", uac_out(IF4+EP02+FU5+0xF740+MUX5)=OK");
    }
    if xu_ok {
        extra.push_str(", uvc_xu(SS/HS+8reqs+8cs+HW+STALLs)=OK");
    }
    println!(
        "PASS MSCF + HID 0xA0 E2E ({}, tgt=0x{:02X}, cap=0x{:02X}): offline_patch(10fields+EDID+serial)=OK, corrupt_crc_fallback=OK, 0xA0(INFO/LIVE/DEF/SET/RESET+errs+0_SPI_wr)=OK, recovery(src=3,err=4)=OK, cfg_apply_EA0={}<=48{}",
        args.target, exp_tid, cap_flags, ea0_insns, extra
    );
    Ok(())
}
