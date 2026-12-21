// SPDX-License-Identifier: GPL-2.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fwtool::map::{parse_code_fn_ranges, parse_map_symbols};
use clap::Args;
use ms213xtool::proto::chip::ChipFamily;
use ms213xtool::proto::edid::EDID_HEADER;
use ms213xtool::proto::hdmi::{HdmiRxRegs, decode_hdmi_rx};
use ms213xtool::proto::video::{decode_picture_controls, decode_scaler};

use crate::EmuError;
use crate::cpu::C51;
use crate::fixtures::{
    CFG_DESC_RECOVERY_SS, DEV_DESC_M1_SS, HID_REPORT_VS, HdmiModeSpec, find_ms213x, gd, get_le32,
    hdmi_mode, hid_get, hid_set, load_edid_ref, make_default_synth_v2_flash, make_vs_probe, r16,
    run_edid_decode_check, utf16_desc, uvc_set,
};
use crate::periph::{BusOp, ChipModel, HostStep, PreemptKind, WaitCond};
use crate::runner::{ProfileOptions, ProfileResult, run_flash_profile, run_profile};

#[derive(Debug, Clone, Args)]
pub struct M2Args {
    #[arg(long)]
    pub no_ms213x: bool,
    #[arg(long)]
    pub fw_dir: Option<PathBuf>,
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

fn expect_data<'a>(res: &'a ProfileResult, name: &str) -> Result<&'a [u8], EmuError> {
    res.first_bytes(name)
}

fn hid_set_step(name: &str, wval: u16, iface: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = hid_set(wval, iface, payload);
    HostStep::control_out(name, setup, data)
}

fn uvc_set_step(name: &str, cs: u8, entity: u8, iface: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = uvc_set(cs, entity, iface, payload, 0);
    HostStep::control_out(name, setup, data)
}

fn suite1_boot_ireg_parity(
    code: &[u8],
    flash_bytes: &[u8],
    fw_dir: Option<&Path>,
) -> Result<(), EmuError> {
    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::snapshot("post_boot"),
    ];
    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(6_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;
    let first_usb_ic = res.results[0].icount;

    let boot_e: Vec<(u64, u16, u8)> = m
        .hdmi_writes
        .iter()
        .copied()
        .filter(|&(ic, _, _)| ic < first_usb_ic)
        .collect();

    ensure!(
        boot_e.len() == 392,
        "expected 392 boot writes in 0xE000..0xEFFF, got {}",
        boot_e.len()
    );
    let mut m2_quartets: Vec<(u16, u32)> = Vec::with_capacity(98);
    for q in boot_e.chunks_exact(4) {
        let base = q[0].1;
        ensure!(
            (base & 3) == 0,
            "unaligned 32-bit HDMI RX write at 0x{base:04X}"
        );
        ensure!(
            q[1].1 == base + 1 && q[2].1 == base + 2 && q[3].1 == base + 3,
            "non-ascending quartet at 0x{base:04X}: [{:04X}, {:04X}, {:04X}, {:04X}]",
            q[0].1,
            q[1].1,
            q[2].1,
            q[3].1
        );
        let val = u32::from_le_bytes([q[0].2, q[1].2, q[2].2, q[3].2]);
        m2_quartets.push((base, val));
    }

    let e2_bytes = boot_e
        .iter()
        .filter(|&&(_, ad, _)| (0xE2C0..=0xE2DF).contains(&ad))
        .count();
    ensure!(
        e2_bytes == 232,
        "expected 232 bytes in 0xE2C0..0xE2DF, got {e2_bytes}"
    );
    ensure!(
        m.ireg_log.len() == 20,
        "expected 20 IREG transactions at boot, got {}",
        m.ireg_log.len()
    );
    let n_reads = m.ireg_log.iter().filter(|&&(op, _, _)| op == 'R').count();
    let n_writes = m.ireg_log.iter().filter(|&&(op, _, _)| op == 'W').count();
    ensure!(
        n_reads == 4 && n_writes == 16,
        "expected 4R+16W IREG ops, got {n_reads}R+{n_writes}W"
    );
    let iclr_writes = m2_quartets
        .iter()
        .filter(|&&q| q == (0xEFE8, 0x7000_0000))
        .count();
    ensure!(
        iclr_writes == 20,
        "expected 20 HDMI_ICLR=0x70000000, got {iclr_writes}"
    );

    let hdcp_writes: Vec<_> = m
        .hdmi_writes
        .iter()
        .filter(|&&(_, ad, _)| ad == 0xE0C0 || (0xE0CC..=0xE0DF).contains(&ad))
        .collect();
    ensure!(
        hdcp_writes.is_empty(),
        "strict zero-HDCP violated: {hdcp_writes:?}"
    );

    let expected_taps: Vec<u8> = (0u8..32u8).collect();
    ensure!(
        m.eq_sweep_taps.len() >= 34 && m.eq_sweep_taps[..32] == expected_taps[..],
        "sdram_tap_train taps={:?}",
        &m.eq_sweep_taps[..m.eq_sweep_taps.len().min(32)]
    );
    ensure!(
        m.eq_sweep_taps[32..] == [14, 14],
        "post-train 0xF5C0 kicks={:?}",
        &m.eq_sweep_taps[32..]
    );
    let snap = &res.snapshot("post_boot")?.x[..];
    ensure!(
        (snap[0xF5C1] & 0x1F) == 14,
        "sdram_tap_train settled tap={}, want 14",
        snap[0xF5C1] & 0x1F
    );
    ensure!(
        m.eq_reset_pulses == 33,
        "expected 33 sdram_tap_reset_pulse calls (32+1), got {}",
        m.eq_reset_pulses
    );

    let edid_ref = load_edid_ref(fw_dir)?;
    ensure!(
        m.edid_writes.len() == 256,
        "expected 256 EDID writes, got {}",
        m.edid_writes.len()
    );
    ensure!(
        m.edid_ram[..] == edid_ref[..],
        "EDID_RAM capture mismatch vs src/edid.c fallback_edid"
    );
    ensure!(
        snap[0x2000..0x2100] == edid_ref[..],
        "XRAM_EDID_SHADOW 0x2000..0x20FF mismatch"
    );
    ensure!(
        (snap[0xF062] & 0x80) == 0,
        "EDID_GATE left open after edid_init"
    );
    ensure!(
        (snap[0xF063] & 0x08) == 0,
        "HPD pin 0xF063[3] high with SRC_DETECT==0: 0x{:02X}",
        snap[0xF063]
    );
    ensure!(
        (get_le32(snap, 0xE000) & 1) == 0,
        "HDMI_SETUP_CTRL[0] high with SRC_DETECT==0"
    );

    println!(
        "PASS M2 Suite 1 (Boot + 232B IREG + SDRAM tap + EDID): 98/98 W32 (392B, 232B IREG, 4R+16W, 20 ICLR), hdcp_wr=0, sdram_tap=14, edid=256/256 OK"
    );
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn suite2_edid_extract_and_decode(
    v2_path: &Path,
    no_ms213x: bool,
    fw_dir: Option<&Path>,
) -> Result<(), EmuError> {
    let edid_ref = load_edid_ref(fw_dir)?;
    let extracted = if no_ms213x {
        let v2_bytes = fs::read(v2_path).map_err(|source| EmuError::IoPath {
            path: v2_path.to_path_buf(),
            source,
        })?;
        let idx = find_subslice(&v2_bytes, &EDID_HEADER).ok_or_else(|| {
            EmuError::Assertion("embedded EDID header not found in V2 image".into())
        })?;
        ensure!(
            find_subslice(&v2_bytes[idx + 1..], &EDID_HEADER).is_none(),
            "expected unique embedded EDID in V2 image"
        );
        let slice = v2_bytes
            .get(idx..idx + 256)
            .ok_or_else(|| EmuError::Assertion("embedded EDID truncated in V2 image".into()))?;
        ensure!(
            slice == edid_ref.as_slice(),
            "embedded EDID bytes differ from src/edid.c fallback_edid"
        );
        slice.to_vec()
    } else {
        let ms213x = find_ms213x(fw_dir).ok_or_else(|| {
            EmuError::Assertion("ms213x binary not found (build host/ or set MS213X)".into())
        })?;
        let parent = v2_path.parent().unwrap_or_else(|| Path::new("."));
        let out_edid = parent.join(format!(".m2_suite2_edid_{}.bin", std::process::id()));
        let output = Command::new(&ms213x)
            .args(["--json", "image", "inspect"])
            .arg(v2_path)
            .arg("--extract-edid")
            .arg(&out_edid)
            .output();
        let read_res = output.map(|out| {
            let bytes = if out.status.success() {
                fs::read(&out_edid).ok()
            } else {
                None
            };
            (out, bytes)
        });
        let _ = fs::remove_file(&out_edid);
        let (out, maybe_bytes) = read_res?;
        if !out.status.success() {
            return Err(EmuError::Tool {
                code: out.status.code().unwrap_or(-1),
                cmd: format!(
                    "{} --json image inspect {}",
                    ms213x.display(),
                    v2_path.display()
                ),
            });
        }
        let rep: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        let edids = rep["edids"]
            .as_array()
            .ok_or_else(|| EmuError::Assertion("missing edids array in ms213x inspect".into()))?;
        ensure!(
            edids.len() == 1,
            "expected 1 embedded EDID, got {}",
            edids.len()
        );
        let es = &edids[0]["summary"];
        ensure!(
            es["checksums_valid"] == true,
            "EDID checksums_valid != true"
        );
        ensure!(es["manufacturer"] == "OMS", "EDID manufacturer != OMS");
        ensure!(es["product_code"] == 8497, "EDID product_code != 8497");
        ensure!(
            es["monitor_name"] == "MS2131 Open",
            "EDID monitor_name != MS2131 Open"
        );
        ensure!(
            es["cta861"]["max_tmds_mhz"] == 300,
            "EDID max_tmds_mhz != 300"
        );
        let vics = es["cta861"]["vics"]
            .as_array()
            .ok_or_else(|| EmuError::Assertion("missing cta861.vics".into()))?;
        ensure!(vics.len() == 22, "expected 22 VICs, got {}", vics.len());
        let extracted = maybe_bytes.ok_or_else(|| {
            EmuError::Assertion("ms213x inspect did not write extracted EDID file".into())
        })?;
        ensure!(
            extracted == edid_ref,
            "extracted EDID bytes differ from src/edid.c fallback_edid"
        );
        extracted
    };

    run_edid_decode_check(&extracted, "m2_embedded_edid", true)?;

    println!(
        "PASS M2 Suite 2 (Embedded EDID + edid-decode --check): OMS/0x2131 'MS2131 Open', 300MHz, 22 VICs, 0 Warnings, 0 Failures"
    );
    Ok(())
}

fn suite3_four_mode_matrix(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<BTreeMap<String, Box<[u8; 65536]>>, EmuError> {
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
    let in_timing_addr = *syms
        .get("_in_timing")
        .ok_or_else(|| EmuError::Assertion("missing _in_timing".into()))?
        as usize;

    let is_locked_unmuted = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let is_unplugged =
        WaitCond::new(move |c: &C51, _m: &ChipModel| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("commit_1080p60", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_1080p60", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("m_1080p60_rgb"),
        uvc_set_step("pu_brt_75", 0x02, 2, 0, &75u16.to_le_bytes()),
        HostStep::wait(20_000),
        HostStep::snapshot("m_1080p60_pu75"),
        uvc_set_step("pu_brt_50", 0x02, 2, 0, &50u16.to_le_bytes()),
        HostStep::wait(20_000),
        HostStep::snapshot("m_1080p60_pu50"),
        HostStep::poke_xram(raw_addr, 3),
        HostStep::wait(60_000),
        HostStep::snapshot("m_1080p60_raw"),
        HostStep::poke_xram(raw_addr, 0),
        HostStep::wait(60_000),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_1", is_unplugged.clone(), 1_000_000),
        uvc_set_step("commit_720p60", 2, 0, 1, &make_vs_probe(1, 2, 166_666, 0)),
        HostStep::wait(100_000),
        HostStep::hdmi_mode("720p60_dvi", false),
        HostStep::hdmi_wait_cond("lock_720p60_dvi", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("m_720p60_dvi"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_2", is_unplugged.clone(), 1_000_000),
        uvc_set_step("commit_1080p30", 2, 0, 1, &make_vs_probe(1, 1, 333_333, 0)),
        HostStep::wait(100_000),
        HostStep::hdmi_mode("4k30_y444", false),
        HostStep::hdmi_wait_cond("lock_4k30_y444", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("m_4k30_y444"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_3", is_unplugged, 1_000_000),
        uvc_set_step(
            "commit_1080p60_b",
            2,
            0,
            1,
            &make_vs_probe(1, 1, 166_666, 0),
        ),
        HostStep::wait(100_000),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("lock_4k60_y420", is_locked_unmuted, 2_000_000),
        HostStep::snapshot("m_4k60_y420"),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(25_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let x = &res.snapshot("m_1080p60_rgb")?.x[..];
    ensure!(x[sig_addr] == 1, "1080p60 sig_addr != 1");
    ensure!(
        ((get_le32(x, 0xE090) >> 28) & 3) == 1,
        "1080p60 E090 range != 1"
    );
    ensure!(
        get_le32(x, 0xE0B0) == 0 && get_le32(x, 0xE0B4) == 0,
        "1080p60 VM_CFG non-zero"
    );
    ensure!(
        x[0xF038] == 0x00 && x[0xF039] == 0xB4 && x[0xF030] == 0x10,
        "1080p60 F030/F038/F039 mismatch (F039=0x{:02X})",
        x[0xF039]
    );
    ensure!((x[0xF007] & 0x73) == 0x03, "1080p60 F007 mismatch");
    ensure!(
        r16(x, 0xF604) == 1920 && r16(x, 0xF606) == 1920 && r16(x, 0xF660) == 1920,
        "1080p60 width mismatch"
    );
    ensure!(
        r16(x, 0xF60C) == 1080 && r16(x, 0xF60E) == 1080 && r16(x, 0xF662) == 1080,
        "1080p60 height mismatch"
    );
    ensure!(
        r16(x, 0xF65B) == 0x1000 && x[0xF65C] == 0x10,
        "1080p60 HSCALE mismatch"
    );
    ensure!(
        r16(x, 0xF65D) == 0x1000 && x[0xF65E] == 0x10,
        "1080p60 VSCALE mismatch"
    );
    ensure!(
        x[0xF6B0] == 0x00 && x[0xF6BE] == 0x11 && x[0xF6BF] == 0x11 && x[0xF6E9] == 0x00,
        "1080p60 VEHC/mute mismatch"
    );

    let x75 = &res.snapshot("m_1080p60_pu75")?.x[..];
    ensure!(
        x75[0xF6BE] == 0x00 && x75[0xF6BF] == 0x00 && x75[0xF6C0] == 0x40,
        "PU75 VEHC did not auto-engage"
    );
    let x50 = &res.snapshot("m_1080p60_pu50")?.x[..];
    ensure!(
        x50[0xF6BE] == 0x11 && x50[0xF6BF] == 0x11 && x50[0xF6C0] == 0x00,
        "PU50 VEHC did not auto-bypass"
    );

    let xr = &res.snapshot("m_1080p60_raw")?.x[..];
    ensure!(
        xr[0xF6B0] == 0x00 && xr[0xF6BE] == 0x11 && xr[0xF6BF] == 0x11,
        "raw mode VEHC mismatch"
    );
    ensure!((xr[0xF600] & 0x80) == 0x80, "raw mode F600[7] not set");
    ensure!(
        xr[0xF65C] == 0x10 && xr[0xF65E] == 0x10,
        "raw mode scale != 1:1"
    );
    ensure!(
        xr[0xF030] == 0x02 && xr[0xF039] == 0x00,
        "raw mode F030/F039 mismatch"
    );

    let xd = &res.snapshot("m_720p60_dvi")?.x[..];
    ensure!(
        (xd[0xF038] & 0x02) == 0 && xd[0xF039] == 0xB4,
        "720p60 DVI not forced Full RGB (F039=0x{:02X})",
        xd[0xF039]
    );
    ensure!(
        get_le32(xd, 0xE0B0) == 0 && get_le32(xd, 0xE0B4) == 0,
        "720p60 DVI VM_CFG non-zero"
    );
    ensure!(
        r16(xd, 0xF604) == 1280 && r16(xd, 0xF606) == 1280 && r16(xd, 0xF660) == 1280,
        "720p60 DVI width mismatch"
    );
    ensure!(
        r16(xd, 0xF60C) == 720 && r16(xd, 0xF60E) == 720 && r16(xd, 0xF662) == 720,
        "720p60 DVI height mismatch"
    );
    ensure!(
        r16(xd, 0xF65B) == 0x1000 && r16(xd, 0xF65D) == 0x1000,
        "720p60 DVI scale mismatch"
    );
    ensure!(
        xd[0xF6BE] == 0x11 && xd[0xF6BF] == 0x11 && xd[0xF6E9] == 0x00,
        "720p60 DVI VEHC/mute mismatch"
    );

    let x4k30 = &res.snapshot("m_4k30_y444")?.x[..];
    ensure!(
        x4k30[0xF030] == 0x11 && x4k30[0xF038] == 0x02 && x4k30[0xF039] == 0xA5,
        "4K30 Y444 F030/F038/F039 mismatch"
    );
    ensure!((x4k30[0xF007] & 0x70) == 0x70, "4K30 Y444 F007 mismatch");
    ensure!(
        get_le32(x4k30, 0xE0B0) == 0x8000 && get_le32(x4k30, 0xE0B4) == 0x8000,
        "4K30 Y444 VM_CFG mismatch"
    );
    ensure!(
        r16(x4k30, 0xF604) == 1920 && r16(x4k30, 0xF60C) == 1080,
        "4K30 Y444 scaler input mismatch"
    );
    ensure!(
        r16(x4k30, 0xF65B) == 0x1000 && r16(x4k30, 0xF65D) == 0x1000,
        "4K30 Y444 scale mismatch"
    );
    ensure!(
        x4k30[0xF6BE] == 0x11 && x4k30[0xF6BF] == 0x11 && x4k30[0xF6E9] == 0x00,
        "4K30 Y444 VEHC/mute mismatch"
    );

    let x4k60 = &res.snapshot("m_4k60_y420")?.x[..];
    ensure!(
        x4k60[0xF030] == 0x31 && x4k60[0xF038] == 0x22 && x4k60[0xF039] == 0xA5,
        "4K60 Y420 F030/F038/F039 mismatch"
    );
    ensure!((x4k60[0xF007] & 0x70) == 0x20, "4K60 Y420 F007 mismatch");
    ensure!(
        get_le32(x4k60, 0xE0B0) == 0x8000 && get_le32(x4k60, 0xE0B4) == 0x0000,
        "4K60 Y420 VM_CFG mismatch"
    );
    ensure!(
        r16(x4k60, 0xF604) == 1920 && r16(x4k60, 0xF60C) == 1080,
        "4K60 Y420 scaler input mismatch"
    );
    ensure!(
        r16(x4k60, 0xF65B) == 0x1000 && r16(x4k60, 0xF65D) == 0x1000,
        "4K60 Y420 scale mismatch"
    );
    ensure!(x4k60[0xF6E9] == 0x00, "4K60 Y420 video still muted");
    let pix_1080 = r16(x, in_timing_addr + 9);
    let pix_4k30 = r16(x4k30, in_timing_addr + 9);
    let pix_4k60 = r16(x4k60, in_timing_addr + 9);
    ensure!(
        (14700..=15000).contains(&pix_1080)
            && (7350..=7500).contains(&pix_4k30)
            && (14700..=15000).contains(&pix_4k60),
        "4K predec pixclk >>= 2 mismatch: 1080p={pix_1080}, 4k30={pix_4k30}, 4k60={pix_4k60}"
    );

    println!(
        "PASS M2 Suite 3 (4-mode matrix + DVI RGB fix + PU VEHC + Raw/Bypass): 1080p60/720p60-DVI/4K30-444/4K60-420/Raw=OK, max_SP=0x{:02X}",
        res.max_sp
    );

    let mut out = BTreeMap::new();
    out.insert(
        "1080p60_rgb".into(),
        res.snapshot("m_1080p60_rgb")?.x.clone(),
    );
    out.insert("720p60_dvi".into(), res.snapshot("m_720p60_dvi")?.x.clone());
    out.insert("4k30_y444".into(), res.snapshot("m_4k30_y444")?.x.clone());
    out.insert("4k60_y420".into(), res.snapshot("m_4k60_y420")?.x.clone());
    Ok(out)
}

fn suite4_50x_plug_glitch_stress(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;
    let modes = ["1080p60_rgb", "720p60_dvi", "4k30_y444", "4k60_y420"];

    let is_locked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1
            && c.x[rx_st_addr] == 4
            && (c.x[0xF6E9] & 1) == 0
            && (c.x[0xF063] & 0x08) == 0x08
            && (get_le32(&c.x[..], 0xE000) & 1) == 1
    });
    let is_unplugged = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 0
            && c.x[rx_st_addr] == 0
            && (c.x[0xF063] & 0x08) == 0
            && (get_le32(&c.x[..], 0xE000) & 1) == 0
    });

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ];
    for i in 0..50usize {
        let mode = modes[i % 4];
        let scdc_fault = (i % 10) == 9;
        if (i % 5) == 4 {
            script.push(HostStep::hdmi_glitch(mode, scdc_fault));
        } else {
            script.push(HostStep::hdmi_mode(mode, scdc_fault));
        }
        script.push(HostStep::hdmi_wait_cond(
            format!("c{i}_lock"),
            is_locked.clone(),
            2_500_000,
        ));
        script.push(HostStep::hdmi_unplug());
        script.push(HostStep::hdmi_wait_cond(
            format!("c{i}_unplug"),
            is_unplugged.clone(),
            1_000_000,
        ));
    }

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(60_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;
    ensure!(
        m.hpd_scdc_resets >= 50,
        "expected >= 50 HPD SCDC reset pulses, got {}",
        m.hpd_scdc_resets
    );
    ensure!(
        m.rx_phy_default_count >= 50,
        "expected >= 50 rx_phy_default calls, got {}",
        m.rx_phy_default_count
    );
    ensure!(
        m.phy_reinit_count >= 2,
        "expected >= 2 HDMI rx_phy_reinit escalations, got {}",
        m.phy_reinit_count
    );

    println!(
        "PASS M2 Suite 4 (50x unplug/replug + tiliqua #180 glitch + SCDC stress): 50/50 locks+unplugs, phy_reinit={}, phy_def={}, scdc_rst={}, max_SP=0x{:02X}, max_EA0={}",
        m.phy_reinit_count,
        m.rx_phy_default_count,
        m.hpd_scdc_resets,
        res.max_sp,
        res.max_ea0_insns
    );
    Ok(())
}

fn suite5_hold_stream_active_hdmi(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    let nosig_addr = *syms
        .get("_nosig_mode")
        .ok_or_else(|| EmuError::Assertion("missing _nosig_mode".into()))?
        as u16;
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;

    let is_locked_ep7_started = |min_starts: usize| {
        WaitCond::new(move |c: &C51, m: &ChipModel| {
            c.x[sig_addr] == 1
                && c.x[rx_st_addr] == 4
                && (c.x[0xF063] & 0x08) == 0x08
                && m.ep7_cmds.iter().filter(|cmd| cmd.op == 6).count() >= min_starts
        })
    };
    let is_unmuted = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && (c.x[0xF6E9] & 1) == 0 && c.x[0xF007] == 0x03
    });
    let is_parked = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 0
            && c.x[rx_st_addr] == 0
            && c.x[0xF007] == 0x00
            && c.x[0xF120] == 0x80
            && c.x[0xF12A] == 0x80
    });

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::poke_xram(nosig_addr, 1),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("commit_1080p60", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::wait(80_000),
        HostStep::snapshot("parked_init"),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("lock_arm", is_locked_ep7_started(1), 2_000_000),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_wait_cond("unmuted_live", is_unmuted.clone(), 500_000),
        HostStep::snapshot("live_1"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("parked_after_unplug", is_parked, 1_000_000),
        HostStep::snapshot("parked_unplug"),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond("relock_arm", is_locked_ep7_started(2), 2_000_000),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_wait_cond("unmuted_live2", is_unmuted, 500_000),
        HostStep::snapshot("live_2"),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(20_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let p0 = res.snapshot("parked_init")?;
    ensure!(
        p0.x[0xF007] == 0x00 && p0.x[0xF120] == 0x80 && p0.x[0xF12A] == 0x80,
        "parked_init not parked"
    );
    ensure!(
        res.model.ep7_cmds[..p0.ep7_cmd_count]
            .iter()
            .all(|c| c.op != 6),
        "parked_init queued STARTTRANSFER"
    );

    let l1 = res.snapshot("live_1")?;
    ensure!(
        l1.x[sig_addr] == 1 && l1.x[0xF120] == 0x89 && l1.x[0xF007] == 0x03 && l1.x[0xF6E9] == 0x00,
        "live_1 not streaming"
    );

    let pu = res.snapshot("parked_unplug")?;
    ensure!(
        pu.x[sig_addr] == 0 && pu.x[0xF007] == 0x00 && pu.x[0xF120] == 0x80 && pu.x[0xF12A] == 0x80,
        "parked_unplug not parked"
    );
    let ends = res.model.ep7_cmds[l1.ep7_cmd_count..pu.ep7_cmd_count]
        .iter()
        .filter(|c| c.op == 8)
        .count();
    ensure!(
        ends >= 1,
        "missing EP 7 ENDTRANSFER on HDMI unplug in HOLD_STREAM"
    );

    let l2 = res.snapshot("live_2")?;
    ensure!(
        l2.x[sig_addr] == 1 && l2.x[0xF120] == 0x89 && l2.x[0xF007] == 0x03 && l2.x[0xF6E9] == 0x00,
        "live_2 did not resume"
    );

    println!(
        "PASS M2 Suite 5 (MS_NOSIG_HOLD_STREAM active-HDMI): parked -> plug live -> unplug parked (ENDTRANSFER) -> replug live OK"
    );
    Ok(())
}

fn suite6_ms213x_decoder_compat(
    mode_snaps: &BTreeMap<String, Box<[u8; 65536]>>,
) -> Result<(), EmuError> {
    struct Exp<'a> {
        name: &'a str,
        h: u16,
        v: u16,
        tmds: u16,
        dvi: bool,
        y420: bool,
        vf: u32,
        sc_in: (u16, u16),
        sc_out: (u16, u16),
        proc: u8,
    }

    let expected = [
        Exp {
            name: "1080p60_rgb",
            h: 1920,
            v: 1080,
            tmds: 14854,
            dvi: false,
            y420: false,
            vf: 60000,
            sc_in: (1920, 1080),
            sc_out: (1920, 1080),
            proc: 0x11,
        },
        Exp {
            name: "720p60_dvi",
            h: 1280,
            v: 720,
            tmds: 7427,
            dvi: true,
            y420: false,
            vf: 60000,
            sc_in: (1280, 720),
            sc_out: (1280, 720),
            proc: 0x11,
        },
        Exp {
            name: "4k30_y444",
            h: 3840,
            v: 2160,
            tmds: 29708,
            dvi: false,
            y420: false,
            vf: 30000,
            sc_in: (1920, 1080),
            sc_out: (1920, 1080),
            proc: 0x11,
        },
        Exp {
            name: "4k60_y420",
            h: 3840,
            v: 2160,
            tmds: 29708,
            dvi: false,
            y420: true,
            vf: 60000,
            sc_in: (1920, 1080),
            sc_out: (1920, 1080),
            proc: 0x11,
        },
    ];

    for exp in &expected {
        let x = &mode_snaps
            .get(exp.name)
            .ok_or_else(|| EmuError::Assertion(format!("missing snapshot {}", exp.name)))?[..];
        let regs = HdmiRxRegs::from_xdata_slice(0x0000, x, Some(x[0xF024])).ok_or_else(|| {
            EmuError::Assertion(format!("{}: HdmiRxRegs::from_xdata_slice failed", exp.name))
        })?;
        ensure!(
            regs.timing_is_coherent(),
            "{}: HdmiRxRegs::timing_is_coherent() failed",
            exp.name
        );
        let hd = decode_hdmi_rx(&regs);
        let sc = decode_scaler(ChipFamily::V2, 0x0000, x)
            .ok_or_else(|| EmuError::Assertion(format!("{}: decode_scaler failed", exp.name)))?;
        let pic = decode_picture_controls(ChipFamily::V2, 0x0000, x).ok_or_else(|| {
            EmuError::Assertion(format!("{}: decode_picture_controls failed", exp.name))
        })?;

        ensure!(hd.timing_locked, "{}: timing_locked=false", exp.name);
        let timing = hd
            .timing
            .ok_or_else(|| EmuError::Assertion(format!("{}: timing=None", exp.name)))?;
        ensure!(
            hd.tmds_clock_10khz == exp.tmds,
            "{}: tmds={} want {}",
            exp.name,
            hd.tmds_clock_10khz,
            exp.tmds
        );
        ensure!(hd.dvi_mode == exp.dvi, "{}: dvi={}", exp.name, hd.dvi_mode);
        ensure!(
            hd.color_depth_bpc == 8,
            "{}: color_depth_bpc != 8",
            exp.name
        );
        ensure!(
            timing.yuv420_doubled == exp.y420,
            "{}: yuv420_doubled={}",
            exp.name,
            timing.yuv420_doubled
        );
        ensure!(
            (timing.h_active, timing.v_active) == (exp.h, exp.v),
            "{}: active={}x{} want {}x{}",
            exp.name,
            timing.h_active,
            timing.v_active,
            exp.h,
            exp.v
        );
        ensure!(
            timing.v_freq_mhz == exp.vf,
            "{}: v_freq_mhz={} want {}",
            exp.name,
            timing.v_freq_mhz,
            exp.vf
        );
        ensure!(
            (sc.in_width, sc.in_height) == exp.sc_in,
            "{}: scaler in mismatch",
            exp.name
        );
        ensure!(
            (sc.out_width, sc.out_height) == exp.sc_out,
            "{}: scaler out mismatch",
            exp.name
        );
        ensure!(
            (sc.win_width, sc.win_height) == exp.sc_out,
            "{}: scaler win mismatch",
            exp.name
        );
        ensure!(
            sc.hscale_q12 == 0x1000 && sc.vscale_q12 == 0x1000,
            "{}: scaler ratio != 0x1000",
            exp.name
        );
        ensure!(!pic.sharpness_enabled, "{}: sharpness enabled", exp.name);
        ensure!(
            pic.luma_proc == exp.proc && pic.chroma_proc == exp.proc,
            "{}: luma/chroma proc mismatch",
            exp.name
        );
        ensure!(!pic.video_muted, "{}: video muted", exp.name);
    }

    println!(
        "PASS M2 Suite 6 (ms213x decode_hdmi_rx/decode_scaler/decode_picture_controls): 4/4 modes coherent"
    );
    Ok(())
}

fn suite7_recovery_zero_hdmi(code: &[u8], flash_bytes: &[u8]) -> Result<(), EmuError> {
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
    let vid = u16::from_le_bytes([dev_boot[8], dev_boot[9]]);
    let pid = u16::from_le_bytes([dev_boot[10], dev_boot[11]]);
    ensure!(
        (vid, pid) == (0x345F, 0x2131),
        "P2.1==0 cold boot VID:PID={vid:04X}:{pid:04X}"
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
        expect_data(&res, "hid_rdesc")? == HID_REPORT_VS,
        "recovery hid_rdesc mismatch"
    );

    let forbidden: Vec<_> = res
        .model
        .xdata_writes
        .iter()
        .filter(|&&(ic, ad, _)| {
            ic > ic_rec
                && ((0xE000..=0xEFFF).contains(&ad)
                    || (0xF900..=0xF9FF).contains(&ad)
                    || (0xF030..=0xF03A).contains(&ad)
                    || (0xF060..=0xF065).contains(&ad)
                    || (0xF500..=0xF6FF).contains(&ad)
                    || (0xD120..=0xD156).contains(&ad)
                    || ((0xF120..=0xF12F).contains(&ad) && ad != 0xF12A))
        })
        .take(10)
        .collect();
    ensure!(
        forbidden.is_empty(),
        "HID-only mode touched forbidden HDMI/video regs: {forbidden:?}"
    );

    println!(
        "PASS M2 Suite 7 (P2.1==0 normal + 0xFC->345f:0001 isolation): 0 HDMI/PHY/EDID/F030/F060/F500-F6FF writes, max_SP=0x{:02X}",
        res.max_sp
    );
    Ok(())
}

fn make_corrupt_mode(overrides: &[(u16, u32)]) -> Result<HdmiModeSpec, EmuError> {
    let mut spec = hdmi_mode("1080p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1080p60_rgb fixture".into()))?;
    for &(addr, val) in overrides {
        if let Some(entry) = spec.regs.iter_mut().find(|(a, _)| *a == addr) {
            entry.1 = val;
        } else {
            spec.regs.push((addr, val));
        }
    }
    Ok(spec)
}

fn suite8_verifier_regressions(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    map_text: &str,
) -> Result<(), EmuError> {
    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;

    let raw_ranges = parse_code_fn_ranges(map_text);
    ensure!(
        raw_ranges.contains_key("_hdmi_rx_read32") && raw_ranges.contains_key("__divulong"),
        "missing _hdmi_rx_read32 or __divulong in map"
    );
    let mut fn_ranges = BTreeMap::new();
    for key in ["_hdmi_rx_read32", "__divulong"] {
        let &(lo, hi) = &raw_ranges[key];
        fn_ranges.insert(key.to_string(), (lo as u16, hi as u16));
    }

    let is_locked_unmuted = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let is_unplugged =
        WaitCond::new(move |c: &C51, _m: &ChipModel| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);

    let corrupt_2e = make_corrupt_mode(&[
        (0xE180, 0x0000_110F),
        (0xE170, 0x0000_8465),
        (0xE168, 0x0000_8000),
        (0xE18C, 0x0465_8000),
    ])?;
    let corrupt_2f = make_corrupt_mode(&[
        (0xE148, 0x0008_0000),
        (0xE170, 22000),
        (0xE168, 1080),
        (0xE18C, (20920u32 << 16) | 1080),
    ])?;
    let corrupt_2g = make_corrupt_mode(&[
        (0xE3A4, 0x6100_A860),
        (0xE184, 0x0100_8000),
        (0xE198, 0x0100_8000),
        (0xE14C, 0x8100_0000),
    ])?;
    let corrupt_2h = make_corrupt_mode(&[
        (0xE184, 0x0100_EA60),
        (0xE198, 0x0100_EA60),
        (0xE14C, 0xEB60_0000),
    ])?;
    let mode_1080i60 = make_corrupt_mode(&[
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
    ])?;

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("commit_1080p60", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_preempt(
            "preempt_rd32",
            PreemptKind::Rd32,
            gd(1, 0, 18, 0),
            None,
            2_000_000,
        ),
        HostStep::hdmi_preempt(
            "preempt_div",
            PreemptKind::DivUlong,
            gd(1, 0, 18, 0),
            None,
            2_000_000,
        ),
        HostStep::hdmi_wait_cond("lock_8a", is_locked_unmuted.clone(), 2_500_000),
        HostStep::snapshot("locked_8a"),
        HostStep::arm_quartet_hid(BusOp::Read),
        hid_set_step("s_b5_r", 0x0300, 4, &[0xB5, 0xE0, 0x90, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5_r", hid_get(0x0300, 4, 8)),
        HostStep::arm_quartet_hid(BusOp::Write),
        hid_set_step("s_b5_w", 0x0300, 4, &[0xB5, 0xE0, 0x90, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_b5_w", hid_get(0x0300, 4, 8)),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_8b", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("2E", corrupt_2e),
        HostStep::wait(400_000),
        HostStep::snapshot("rej_2e"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_2e", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("2F", corrupt_2f),
        HostStep::wait(400_000),
        HostStep::snapshot("rej_2f"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_2f", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("2G", corrupt_2g),
        HostStep::wait(400_000),
        HostStep::snapshot("rej_2g"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_2g", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("2H", corrupt_2h),
        HostStep::wait(400_000),
        HostStep::snapshot("rej_2h"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("unplug_2h", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_mode("720p60_dvi", false),
        HostStep::hdmi_wait_cond("lock_720p_cb", is_locked_unmuted.clone(), 2_000_000),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("cb_after_720p", is_unplugged.clone(), 1_000_000),
        HostStep::snapshot("cb_720p"),
        HostStep::hdmi_mode("4k60_y420", false),
        HostStep::hdmi_wait_cond("lock_4k60_cb", is_locked_unmuted.clone(), 2_000_000),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("cb_after_4k60", is_unplugged.clone(), 1_000_000),
        HostStep::snapshot("cb_4k60"),
        HostStep::hdmi_raw_mode("1080i60", mode_1080i60),
        HostStep::hdmi_wait_cond("lock_1080i", is_locked_unmuted, 2_000_000),
        HostStep::snapshot("locked_1080i"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("cb_after_1080i", is_unplugged, 1_000_000),
        HostStep::snapshot("cb_1080i"),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.cfg.preempt_fn_ranges = fn_ranges;
    opts.cfg.track_hdmi_bus_always = true;
    opts.max_insns = Some(35_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    ensure!(
        m.preempt_hits.len() == 2,
        "expected 2 preempt hits, got {:?}",
        m.preempt_hits
    );
    ensure!(
        expect_data(&res, "preempt_rd32")? == DEV_DESC_M1_SS,
        "GET_DESCRIPTOR corrupted during _hdmi_rx_read32 preempt"
    );
    ensure!(
        expect_data(&res, "preempt_div")? == DEV_DESC_M1_SS,
        "GET_DESCRIPTOR corrupted during __divulong preempt"
    );
    let x8a = &res.snapshot("locked_8a")?.x[..];
    ensure!(
        r16(x8a, 0xF604) == 1920
            && r16(x8a, 0xF60C) == 1080
            && r16(x8a, 0xF65B) == 0x1000
            && r16(x8a, 0xF65D) == 0x1000,
        "8A scaler mismatch"
    );

    ensure!(
        m.quartet_irq_hits.len() == 2,
        "expected 2 mid-quartet IRQ hits, got {:?}",
        m.quartet_irq_hits
    );
    let expected_e090 = &x8a[0xE090..0xE094];
    ensure!(
        &expect_data(&res, "g_b5_r")?[3..7] == expected_e090,
        "g_b5_r mismatch"
    );
    ensure!(
        &expect_data(&res, "g_b5_w")?[3..7] == expected_e090,
        "g_b5_w mismatch"
    );

    let mut in_main_q: Option<(BusOp, u16, u16)> = None;
    let mut main_quartets: usize = 0;
    let mut isr_accesses: usize = 0;
    for &(is_isr, op, addr, _val) in &m.hdmi_bus_log {
        if is_isr {
            isr_accesses += 1;
            ensure!(
                in_main_q.is_none(),
                "ISR {op:?}@0x{addr:04X} interleaved inside MAIN quartet {in_main_q:?}!"
            );
        } else if let Some((q_op, q_base, q_off)) = in_main_q {
            ensure!(
                op == q_op && addr == q_base + q_off,
                "broken MAIN quartet: expected {q_op:?}@0x{:04X}, got {op:?}@0x{addr:04X}",
                q_base + q_off
            );
            if q_off == 3 {
                in_main_q = None;
                main_quartets += 1;
            } else {
                in_main_q = Some((q_op, q_base, q_off + 1));
            }
        } else {
            ensure!((addr & 3) == 0, "unaligned MAIN {op:?}@0x{addr:04X}");
            in_main_q = Some((op, addr & !3, 1));
        }
    }
    ensure!(
        in_main_q.is_none(),
        "unterminated MAIN quartet: {in_main_q:?}"
    );
    ensure!(
        isr_accesses >= 10,
        "expected >= 10 ISR 0xE000..0xEFFF accesses, got {isr_accesses}"
    );

    for tag in ["rej_2e", "rej_2f", "rej_2g", "rej_2h"] {
        let xc = &res.snapshot(tag)?.x[..];
        ensure!(
            xc[sig_addr] == 0 && xc[rx_st_addr] != 4,
            "{tag} erroneously locked: sig={}, rx_state={}",
            xc[sig_addr],
            xc[rx_st_addr]
        );
        ensure!(
            r16(xc, 0xF604) == 1920 && r16(xc, 0xF60C) == 1080,
            "{tag} corrupted scaler: {}x{}",
            r16(xc, 0xF604),
            r16(xc, 0xF60C)
        );
    }

    let x1080i = &res.snapshot("locked_1080i")?.x[..];
    ensure!(
        (x1080i[0xF582] & 0x40) == 0x40 && (x1080i[0xF5A4] & 0x04) == 0x04,
        "1080i60 did not set interlace bits: F582=0x{:02X} F5A4=0x{:02X}",
        x1080i[0xF582],
        x1080i[0xF5A4]
    );
    for tag in ["cb_720p", "cb_4k60", "cb_1080i"] {
        let xb = &res.snapshot(tag)?.x[..];
        ensure!(
            xb[sig_addr] == 0 && xb[rx_st_addr] == 0 && xb[0xF6E9] == 1,
            "{tag} did not return to colorbar"
        );
        ensure!(
            xb[0xF030] == 0x10 && (xb[0xF031] & 0x80) == 0,
            "{tag} F030/F031 mismatch"
        );
        ensure!(
            xb[0xF038] == 0x00 && xb[0xF039] == 0xA4 && xb[0xF007] == 0x03,
            "{tag} F038/F039/F007 mismatch"
        );
        ensure!(
            (xb[0xF582] & 0x40) == 0 && (xb[0xF5A4] & 0x04) == 0,
            "{tag} interlace bits left set"
        );
        ensure!(
            r16(xb, 0xF604) == 1920
                && r16(xb, 0xF60C) == 1080
                && r16(xb, 0xF606) == 1920
                && r16(xb, 0xF60E) == 1080
                && r16(xb, 0xF65B) == 0x1000
                && r16(xb, 0xF65D) == 0x1000,
            "{tag} colorbar scaler mismatch"
        );
    }

    println!(
        "PASS M2 Suite 8 (Verifier regressions): OSEG preempt=2/2, atomic quartets={main_quartets} (0 splits, {isr_accesses} ISR peeks), corrupt timing=4/4 rejected, colorbar teardown=3/3 OK, max_EA0={}",
        res.max_ea0_insns
    );
    Ok(())
}

fn suite9_rgb_csc_deep_color_and_afifo_wedge(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    use std::sync::{Arc, Mutex};

    let sig_addr = *syms
        .get("_signal_present")
        .ok_or_else(|| EmuError::Assertion("missing _signal_present".into()))?
        as usize;
    let rx_st_addr = *syms
        .get("_rx_state")
        .ok_or_else(|| EmuError::Assertion("missing _rx_state".into()))?
        as usize;
    let in_timing_addr = *syms
        .get("_in_timing")
        .ok_or_else(|| EmuError::Assertion("missing _in_timing".into()))?
        as usize;
    let locked_tmds_addr = *syms
        .get("_locked_tmds")
        .ok_or_else(|| EmuError::Assertion("missing _locked_tmds".into()))?
        as usize;
    let rx_info_addr = *syms
        .get("_rx_info")
        .ok_or_else(|| EmuError::Assertion("missing _rx_info".into()))?
        as usize;

    let is_locked_unmuted = WaitCond::new(move |c: &C51, _m: &ChipModel| {
        c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && (c.x[0xF6E9] & 1) == 0
    });
    let is_unplugged =
        WaitCond::new(move |c: &C51, _m: &ChipModel| c.x[sig_addr] == 0 && c.x[rx_st_addr] == 0);

    let mode_rgb_q1 = make_corrupt_mode(&[(0xE3A4, 0x1004_A800)])?;
    let mode_rgb_ce_q0 = make_corrupt_mode(&[(0xE3A4, 0x1000_A800)])?;
    let mode_rgb_it_q0 = make_corrupt_mode(&[(0xE3A4, 0x0000_A800)])?;
    let mode_y422_10b = make_corrupt_mode(&[
        (0xE0BC, 0x5000_0300),
        (0xE380, 0x0000_0050),
        (0xE3A4, 0x1000_A820),
    ])?;

    let mode_1080p_10b = make_corrupt_mode(&[
        (0xE09C, 0x0002_7BC2),
        (0xE0BC, 0x5000_0300),
        (0xE380, 0x0000_0050),
    ])?;

    let mode_4k30_10b_pre = hdmi_mode("4k30_y444")
        .ok_or_else(|| EmuError::Assertion("missing 4k30_y444 fixture".into()))?
        .with_overrides(
            true,
            &[
                (0xE0BC, 0x5000_0300),
                (0xE380, 0x0000_0050),
                (0xE184, 0x0230_12C0),
                (0xE198, 0x0230_12C0),
                (0xE14C, 0x14F0_0000),
            ],
        );

    let marks: Arc<Mutex<BTreeMap<&'static str, (usize, usize)>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let mark_aud = |tag: &'static str| {
        let marks = Arc::clone(&marks);
        WaitCond::new(move |_c: &C51, m: &ChipModel| {
            marks
                .lock()
                .expect("lock")
                .insert(tag, (m.aud_fifo_resets, m.ireg_log.len()));
            true
        })
    };
    let wait_aud_reset = {
        let marks = Arc::clone(&marks);
        WaitCond::new(move |_c: &C51, m: &ChipModel| {
            let prev = marks
                .lock()
                .expect("lock")
                .get("before_wedge")
                .map_or(usize::MAX, |v| v.0);
            m.aud_fifo_resets > prev
        })
    };

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        uvc_set_step("commit_1080p60", 2, 0, 1, &make_vs_probe(1, 1, 166_666, 0)),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_raw_mode("rgb_q1", mode_rgb_q1),
        HostStep::hdmi_wait_cond("lock_rgb_q1", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("rgb_q1"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_q1", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("rgb_ce_q0", mode_rgb_ce_q0),
        HostStep::hdmi_wait_cond("lock_rgb_ce_q0", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("rgb_ce_q0"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_ce", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("rgb_it_q0", mode_rgb_it_q0),
        HostStep::hdmi_wait_cond("lock_rgb_it_q0", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("rgb_it_q0"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_it", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("y422_10b", mode_y422_10b),
        HostStep::hdmi_wait_cond("lock_y422_10b", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("y422_10b"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_y422", is_unplugged.clone(), 1_000_000),
        HostStep::hdmi_raw_mode("1080p_10b", mode_1080p_10b),
        HostStep::hdmi_wait_cond("lock_1080p_10b", is_locked_unmuted.clone(), 2_000_000),
        HostStep::snapshot("dc_1080p_10b"),
        // Pure-GCP transition to 12-bit (no RX_IRQ_PKT_AVI_CHG / no RX_IRQ_LINK_TMDS_CHG)
        HostStep::poke_xram(0xE0BF, 0x60),
        HostStep::poke_xram(0xE380, 0x60),
        HostStep::hdmi_wait_cond(
            "gcp_12b_phy",
            WaitCond::new(move |c: &C51, m: &ChipModel| {
                c.x[rx_info_addr + 8] == 2
                    && (m.ireg.get(&0x03).copied().unwrap_or(0) & 0x0060) == 0x0040
            }),
            2_500_000,
        ),
        HostStep::snapshot("dc_gcp_12b"),
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond("u_dc10", is_unplugged, 1_000_000),
        HostStep::hdmi_raw_mode("4k30_10b_pre", mode_4k30_10b_pre),
        HostStep::hdmi_wait_cond(
            "phy_cd1_before_timing",
            WaitCond::new(|_c: &C51, m: &ChipModel| {
                (m.ireg.get(&0x03).copied().unwrap_or(0) & 0x0060) == 0x0020
            }),
            2_000_000,
        ),
        // Simulate hardware PHY 5:4 divider taking effect: Hact 4800 -> 3840, Htot 5360 -> 4400
        HostStep::poke_xram(0xE184, 0x00),
        HostStep::poke_xram(0xE185, 0x0F),
        HostStep::poke_xram(0xE198, 0x00),
        HostStep::poke_xram(0xE199, 0x0F),
        HostStep::poke_xram(0xE14E, 0x30),
        HostStep::poke_xram(0xE14F, 0x11),
        HostStep::hdmi_wait_cond("lock_4k30_10b", is_locked_unmuted, 2_500_000),
        HostStep::snapshot("dc_4k30_10b"),
        HostStep::hdmi_wait_cond("mark_zero_acr", mark_aud("before_zero_acr"), 50_000),
        HostStep::hdmi_acr(0x00, 0x1D, 0, 0, 0),
        HostStep::wait(400_000),
        HostStep::hdmi_wait_cond("mark_before_wedge", mark_aud("before_wedge"), 50_000),
        HostStep::hdmi_acr(0x00, 0x1D, 148_500, 6_144, 0),
        HostStep::hdmi_wait_cond("afifo_wedge_recov", wait_aud_reset, 2_000_000),
        HostStep::hdmi_wait_cond("mark_after_wedge", mark_aud("after_wedge"), 50_000),
        HostStep::wait(400_000),
        HostStep::hdmi_wait_cond("mark_after_cd", mark_aud("after_cd"), 50_000),
    ];

    let mut opts = ProfileOptions::v2(4);
    opts.max_insns = Some(30_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;
    let m = &res.model;

    let x_q1 = &res.snapshot("rgb_q1")?.x[..];
    ensure!(
        x_q1[0xF038] == 0x00 && x_q1[0xF039] == 0xA4 && x_q1[0xF030] == 0x10,
        "Limited RGB (Q=1) F039=0x{:02X} want 0xA4",
        x_q1[0xF039]
    );
    let x_ce = &res.snapshot("rgb_ce_q0")?.x[..];
    ensure!(
        x_ce[0xF038] == 0x00 && x_ce[0xF039] == 0xA4 && x_ce[0xF030] == 0x10,
        "CE default RGB (Q=0, VIC=16) F039=0x{:02X} want 0xA4",
        x_ce[0xF039]
    );
    let x_it = &res.snapshot("rgb_it_q0")?.x[..];
    ensure!(
        x_it[0xF038] == 0x00 && x_it[0xF039] == 0xB4 && x_it[0xF030] == 0x10,
        "IT default RGB (Q=0, VIC=0) F039=0x{:02X} want 0xB4",
        x_it[0xF039]
    );

    let xy422 = &res.snapshot("y422_10b")?.x[..];
    let pclk_y422 = r16(xy422, in_timing_addr + 9);
    ensure!(
        xy422[sig_addr] == 1 && xy422[rx_info_addr + 7] == 1 && xy422[rx_info_addr + 8] == 0,
        "YCbCr422 nonzero GCP mismatch: sig={} cs={} cd={}",
        xy422[sig_addr],
        xy422[rx_info_addr + 7],
        xy422[rx_info_addr + 8]
    );
    ensure!(
        (14845..=14860).contains(&pclk_y422),
        "YCbCr422 nonzero GCP scaled pixclk={pclk_y422} want unscaled 14845..=14860"
    );

    let x10 = &res.snapshot("dc_1080p_10b")?.x[..];
    let pclk_10b = r16(x10, in_timing_addr + 9);
    let tmds_10b = r16(x10, locked_tmds_addr);
    ensure!(
        x10[rx_info_addr + 8] == 1,
        "1080p 10b color_depth={} want 1",
        x10[rx_info_addr + 8]
    );
    ensure!(
        tmds_10b == 18568 && (14850..=14856).contains(&pclk_10b),
        "1080p 10b pixclk scaling mismatch: locked_tmds={tmds_10b}, in_timing.pixclk={pclk_10b}"
    );
    ensure!(
        r16(x10, 0xF606) == 1920 && r16(x10, 0xF65B) == 0x1000,
        "1080p 10b falsely halved sc_win_w={} hscale=0x{:04X}",
        r16(x10, 0xF606),
        r16(x10, 0xF65B)
    );

    let x12 = &res.snapshot("dc_gcp_12b")?.x[..];
    let pclk_12b = r16(x12, in_timing_addr + 9);
    ensure!(
        x12[rx_info_addr + 8] == 2 && (12375..=12382).contains(&pclk_12b),
        "pure-GCP 12b transition mismatch: cd={}, pixclk={pclk_12b}",
        x12[rx_info_addr + 8]
    );

    let x4k10 = &res.snapshot("dc_4k30_10b")?.x[..];
    ensure!(
        x4k10[sig_addr] == 1
            && x4k10[rx_info_addr + 8] == 1
            && r16(x4k10, 0xF604) == 1920
            && r16(x4k10, 0xF60C) == 1080,
        "4K30 10b lock mismatch: sig={} cd={} sc_in={}x{}",
        x4k10[sig_addr],
        x4k10[rx_info_addr + 8],
        r16(x4k10, 0xF604),
        r16(x4k10, 0xF60C)
    );

    let mk = marks.lock().expect("lock");
    let (rst0, ireg0) = mk["before_zero_acr"];
    let (rst1, ireg1) = mk["before_wedge"];
    let (rst2, ireg2) = mk["after_wedge"];
    let (rst3, _ireg3) = mk["after_cd"];
    ensure!(
        rst1 == rst0 && ireg1 == ireg0,
        "spurious AFIFO recovery with zero CTS/N: rst {rst0}->{rst1}, ireg {ireg0}->{ireg1}"
    );
    ensure!(
        rst2 == rst1 + 1,
        "expected 1 AFIFO wedge reset, got {} -> {}",
        rst1,
        rst2
    );
    ensure!(
        rst3 == rst2,
        "AFIFO wedge recovery re-triggered inside cooldown: {} -> {}",
        rst2,
        rst3
    );
    let wedge_iregs = &m.ireg_log[ireg1..ireg2];
    ensure!(
        wedge_iregs.contains(&('W', 0x08, 0x0020))
            && wedge_iregs
                .iter()
                .any(|&(op, idx, _)| op == 'W' && idx == 0x31)
            && wedge_iregs
                .iter()
                .any(|&(op, idx, _)| op == 'W' && idx == 0x51)
            && wedge_iregs
                .iter()
                .any(|&(op, idx, _)| op == 'W' && idx == 0x71),
        "AFIFO wedge recovery missing PHY CDR writes (0x08/0x31/0x51/0x71): {wedge_iregs:?}"
    );

    println!(
        "PASS M2 Suite 9 (RGB Full/Limited CSC + Deep Color 10b/4K10b/GCP + AFIFO 0x1D wedge): Q1/CE=0xA4, IT=0xB4, 10b_pclk={pclk_10b}, 12b_gcp={pclk_12b}, 4K10b=OK, afifo_wedge_recov=1/1 (cooldown OK)"
    );
    Ok(())
}

pub fn run(args: &M2Args) -> Result<(), EmuError> {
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

    suite1_boot_ireg_parity(&code, &flash_bytes, fw_dir)?;
    suite2_edid_extract_and_decode(&args.bin, args.no_ms213x, fw_dir)?;
    let mode_snaps = suite3_four_mode_matrix(&code, &flash_bytes, &syms)?;
    suite4_50x_plug_glitch_stress(&code, &flash_bytes, &syms)?;
    suite5_hold_stream_active_hdmi(&code, &flash_bytes, &syms)?;
    suite6_ms213x_decoder_compat(&mode_snaps)?;
    suite7_recovery_zero_hdmi(&code, &flash_bytes)?;
    suite8_verifier_regressions(&code, &flash_bytes, &syms, &map_text)?;
    suite9_rgb_csc_deep_color_and_afifo_wedge(&code, &flash_bytes, &syms)?;

    println!("PASS ms2131 HDMI RX/EDID emulator suite (all 9 suites)");
    Ok(())
}
