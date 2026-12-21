// SPDX-License-Identifier: GPL-2.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use crate::fwtool::map::parse_map_symbols_file;
use clap::Args;
use ms213xtool::proto::cfg::crc16_ccitt_false;

use crate::EmuError;
use crate::fixtures::{
    CFG_DESC_RECOVERY_HS, CFG_DESC_RECOVERY_SS, HID_REPORT_VS, gd, hid_get, hid_set, r16,
    set_if_req, utf16_desc, uvc_get,
};
use crate::periph::{ChipModelConfig, ColdResetEventKind, HostStep, StepOutcome, WaitCond};
use crate::runner::{ProfileOptions, ProfileResult, run_flash_profile, run_profile_with_hook};

#[derive(Debug, Clone, Args)]
pub struct FlashArgs {
    #[arg(long)]
    pub v3: bool,
    #[arg(long, value_parser = ["ms2130", "ms2131", "ms2130s", "ms2131s"])]
    pub target: String,
    pub code: PathBuf,
    pub map: PathBuf,
    pub bin: PathBuf,
}

#[derive(Debug, Clone, Copy)]
struct TargetSpec {
    v3: bool,
    pid: u16,
    rec_prod: &'static str,
    reenum_addr: u16,
    norm_hid_if: u8,
    norm_num_if: u8,
}

fn target_spec(target: &str) -> Result<TargetSpec, EmuError> {
    match target {
        "ms2130" => Ok(TargetSpec {
            v3: false,
            pid: 0x2130,
            rec_prod: "MS2130 Recovery",
            reenum_addr: 0x7F02,
            norm_hid_if: 4,
            norm_num_if: 5,
        }),
        "ms2131" => Ok(TargetSpec {
            v3: false,
            pid: 0x2131,
            rec_prod: "MS2131 Recovery",
            reenum_addr: 0x7F02,
            norm_hid_if: 4,
            norm_num_if: 5,
        }),
        "ms2130s" => Ok(TargetSpec {
            v3: true,
            pid: 0x2132,
            rec_prod: "MS2130S Recovery",
            reenum_addr: 0x3F02,
            norm_hid_if: 4,
            norm_num_if: 5,
        }),
        "ms2131s" => Ok(TargetSpec {
            v3: true,
            pid: 0x2133,
            rec_prod: "MS2131S Recovery",
            reenum_addr: 0x3F02,
            norm_hid_if: 4,
            norm_num_if: 5,
        }),
        other => Err(EmuError::Assertion(format!("unknown target '{other}'"))),
    }
}

fn cmd_pkt(v3_or_rec: bool, payload8: [u8; 8]) -> Vec<u8> {
    if v3_or_rec {
        let mut out = Vec::with_capacity(9);
        out.push(0x01);
        out.extend_from_slice(&payload8);
        out
    } else {
        payload8.to_vec()
    }
}

const V2_SERIAL_OFFSET: usize = 0x00_FC40;
const V2_SERIAL_BYTES: [u8; 8] = [2, 0, 2, 6, 0, 4, 0, 1];
const V2_NVS_OFFSET: usize = 0x01_0000;
const V3_SERIAL_OFFSET: usize = 0x01_8040;
const V3_SERIAL_BYTES: [u8; 16] = *b"2026040199887766";
const V3_OSD_SENTINEL_OFFSET: usize = 0x01_A000;
const V3_NVS_OFFSET: usize = 0x01_D000;
const NVS_PAIR_LEN: usize = 0x2000;

fn make_seed_flash(bin_bytes: &[u8], v3: bool) -> Vec<u8> {
    let mut buf = vec![0xFFu8; 0x10_0000];
    let n = bin_bytes.len().min(buf.len());
    buf[..n].copy_from_slice(&bin_bytes[..n]);
    if v3 {
        buf[V3_SERIAL_OFFSET..V3_SERIAL_OFFSET + V3_SERIAL_BYTES.len()]
            .copy_from_slice(&V3_SERIAL_BYTES);
        if n <= V3_OSD_SENTINEL_OFFSET {
            for i in 0..0x1000usize {
                buf[V3_OSD_SENTINEL_OFFSET + i] = (((i * 41) ^ 0x6D) & 0xFF) as u8;
            }
        }
    } else {
        buf[V2_SERIAL_OFFSET..V2_SERIAL_OFFSET + V2_SERIAL_BYTES.len()]
            .copy_from_slice(&V2_SERIAL_BYTES);
    }
    // Seed non-"NV" sentinel bytes in both NVS sectors (0x10000..0x11FFF V2 / 0x1D000..0x1EFFF V3).
    let nvs_base = if v3 { V3_NVS_OFFSET } else { V2_NVS_OFFSET };
    for i in 0..NVS_PAIR_LEN {
        let b = (((i * 53) ^ (i >> 5) ^ 0xA5) & 0xFF) as u8;
        buf[nvs_base + i] = if (i & 0x1F) == 0 && b == b'N' {
            0xA5
        } else {
            b
        };
    }
    for i in 0..0x1000usize {
        buf[0x02_0000 + i] = (((i * 73) ^ (i >> 4) ^ 0x5A) & 0xFF) as u8;
        buf[0x03_0000 + i] = (((i * 37) ^ 0xA5) & 0xFF) as u8;
        buf[0x03_1000 + i] = (((i * 19) ^ 0x33) & 0xFF) as u8;
        buf[0x03_2000 + i] = (((i * 29) ^ 0xCC) & 0xFF) as u8;
    }
    buf
}

fn pattern_bytes(n: usize, seed: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(n);
    let mut x = seed;
    for _ in 0..n {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7FFF_FFFF;
        out.push(((x >> 16) & 0xFF) as u8);
    }
    out
}

fn hid_set_step(name: impl Into<String>, wval: u16, iface: u8, payload: &[u8]) -> HostStep {
    let (setup, data) = hid_set(wval, iface, payload);
    HostStep::control_out(name, setup, data)
}

fn assert_stall(res: &ProfileResult, name: &str, ctx: &str) -> Result<(), EmuError> {
    let st = res.first(name)?;
    if st.outcome != StepOutcome::Stall {
        return Err(EmuError::Assertion(format!(
            "{ctx} {name} got {:?}, want STALL",
            st.outcome
        )));
    }
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for blk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, chunk) in blk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(out, "{word:08x}");
    }
    out
}

fn hex_str(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for &byte in b {
        use std::fmt::Write as _;
        let _ = write!(s, "{byte:02x}");
    }
    s
}

fn test1_p21_boot_normal(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    spec: TargetSpec,
) -> Result<(), EmuError> {
    let v3 = spec.v3;
    let hid_if = spec.norm_hid_if;
    let mut bad_r2 = vec![0x02];
    bad_r2.extend(std::iter::repeat_n(0xAA, 63));
    let mut bad_r3 = vec![0x03];
    bad_r3.extend(std::iter::repeat_n(0x55, 63));

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("cfg9", gd(2, 0, 9, 0)),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("uvc_probe", uvc_get(0x81, 1, 0, 1, 26, 0)),
        hid_set_step("bad_0302_set", 0x0302, hid_if, &bad_r2),
        hid_set_step("bad_0303_set", 0x0303, hid_if, &bad_r3),
        HostStep::control_in("bad_0302_get", hid_get(0x0302, hid_if, 64)),
        HostStep::control_in("bad_0303_get", hid_get(0x0303, hid_if, 64)),
    ];
    if v3 {
        script.push(hid_set_step(
            "s_bad_0300_set",
            0x0300,
            hid_if,
            &[0xF4, 0, 0, 0, 0, 0, 0, 0],
        ));
        script.push(HostStep::control_in(
            "s_bad_0300_get",
            hid_get(0x0300, hid_if, 8),
        ));
        script.push(hid_set_step(
            "s_bad_op_f0",
            0x0301,
            hid_if,
            &[1, 0xF0, 0, 0, 0, 0, 0, 0, 0],
        ));
    } else {
        script.push(hid_set_step(
            "ns_bad_0301_9b",
            0x0301,
            hid_if,
            &[1, 0xF4, 0, 0, 0, 0, 0, 0, 0],
        ));
    }

    let res = run_flash_profile(
        code,
        flash_bytes,
        script,
        v3,
        spec.reenum_addr,
        4,
        0xFD,
        60_000_000,
    )?;

    let dev = res.first_bytes("dev")?;
    let got_vid = r16(dev, 8);
    let got_pid = r16(dev, 10);
    if (got_vid, got_pid) != (0x345F, spec.pid) {
        return Err(EmuError::Assertion(format!(
            "{target} P2.1==0 booted VID:PID={got_vid:04X}:{got_pid:04X}, want 345F:{:04X}",
            spec.pid
        )));
    }
    let cfg9 = res.first_bytes("cfg9")?;
    if cfg9[4] != spec.norm_num_if {
        return Err(EmuError::Assertion(format!(
            "{target} expected {} interfaces in normal mode, got {}",
            spec.norm_num_if, cfg9[4]
        )));
    }
    let uvc_probe = res.first_bytes("uvc_probe")?;
    if uvc_probe.len() != 26 {
        return Err(EmuError::Assertion(format!(
            "{target} uvc_probe len {}, want 26",
            uvc_probe.len()
        )));
    }
    for k in [
        "bad_0302_set",
        "bad_0303_set",
        "bad_0302_get",
        "bad_0303_get",
    ] {
        assert_stall(&res, k, target)?;
    }
    if v3 {
        for k in ["s_bad_0300_set", "s_bad_0300_get", "s_bad_op_f0"] {
            assert_stall(&res, k, target)?;
        }
        let f005 = res.cpu.x[0xF005];
        if (f005 & 0x40) != 0 {
            return Err(EmuError::Assertion(format!(
                "{target} S REG_SYS_GATE 0xF005=0x{f005:02X} bit 6 should be 0"
            )));
        }
    } else {
        assert_stall(&res, "ns_bad_0301_9b", target)?;
        let f005 = res.cpu.x[0xF005];
        if (f005 & 0x40) != 0x40 {
            return Err(EmuError::Assertion(format!(
                "{target} non-S REG_SYS_GATE 0xF005=0x{f005:02X} bit 6 should be 1"
            )));
        }
    }

    if res.model.pp_count != 0 || res.model.se_count != 0 || res.model.ce_count != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} unexpected flash mutations: pp={} se={} ce={}",
            res.model.pp_count, res.model.se_count, res.model.ce_count
        )));
    }
    if res.model.flash.as_slice() != flash_bytes {
        return Err(EmuError::Assertion(format!(
            "{target} flash image modified unexpectedly in Test 1"
        )));
    }
    println!(
        "PASS Flash Test 1 ({target} P2.1==0 normal boot + safety + F005): PID=0x{got_pid:04X}, 0 flash writes"
    );
    Ok(())
}

fn test2_ms213x_flash_normal(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    spec: TargetSpec,
) -> Result<(), EmuError> {
    let v3 = spec.v3;
    let hid_if = spec.norm_hid_if;
    let norm_wval: u16 = if v3 { 0x0301 } else { 0x0300 };
    let norm_get_len: u16 = if v3 { 64 } else { 8 };
    let page_data = pattern_bytes(512, 0x1234_5678);

    let norm_set = |name: String, p8: [u8; 8]| -> HostStep {
        let pkt = cmd_pkt(v3, p8);
        hid_set_step(name, 0x0301, hid_if, &pkt)
    };
    let norm_get = |name: String| -> HostStep {
        HostStep::control_in(name, hid_get(0x0301, hid_if, norm_get_len))
    };
    let rec_set = |name: String, p8: [u8; 8]| -> HostStep {
        let pkt = cmd_pkt(true, p8);
        hid_set_step(name, 0x0301, 0, &pkt)
    };
    let rec_get = |name: String| -> HostStep { HostStep::control_in(name, hid_get(0x0301, 0, 9)) };

    let mut norm_r3_out = vec![0x03];
    norm_r3_out.extend(std::iter::repeat_n(0x55, 63));

    let mut script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        norm_set("s_pinmux0".into(), [0xB6, 0xF0, 0x1F, 0x00, 0, 0, 0, 0]),
        norm_set("s_c5_p3".into(), [0xC5, 0xB0, 0, 0, 0, 0, 0, 0]),
        norm_get("g_c5_p3".into()),
        norm_set("s_c6_p3".into(), [0xC6, 0xB0, 0xFB, 0, 0, 0, 0, 0]),
        norm_set("s_c5_p2".into(), [0xC5, 0xA0, 0, 0, 0, 0, 0, 0]),
        norm_get("g_c5_p2".into()),
        norm_set("s_c6_p2".into(), [0xC6, 0xA0, 0xFF, 0, 0, 0, 0, 0]),
        norm_set("s_pinmux1".into(), [0xB6, 0xF0, 0x1F, 0x10, 0, 0, 0, 0]),
        norm_set(
            "s_f7_arm0".into(),
            [0xF7, 0x01, 0x02, 0x00, 0x00, 0x01, 0x00, 0],
        ),
        norm_set("s_f7_r0".into(), [0xF7, 0x00, 0, 0, 0, 0x00, 0x00, 0]),
        norm_get("g_f7_r0".into()),
        norm_set("s_f7_r1".into(), [0xF7, 0x00, 0, 0, 0, 0x00, 0x08, 0]),
        norm_get("g_f7_r1".into()),
        norm_set("norm_fe_stall".into(), [0xFE, 0, 0, 0, 0, 0, 0, 0]),
        norm_set("norm_fb_stall".into(), [0xFB, 0x00, 0x10, 0x00, 0, 0, 0, 0]),
        norm_set(
            "norm_f8_stall".into(),
            [0xF8, 0x01, 0x00, 0x10, 0x00, 0x01, 0x00, 0],
        ),
        norm_set(
            "norm_34_stall".into(),
            [0x34, 0x00, 0x10, 0x00, 0x11, 0x22, 0x33, 0x44],
        ),
        norm_set(
            "norm_f6_stall".into(),
            [0xF6, 0x00, 0x10, 0x00, 0x5A, 0, 0, 0],
        ),
        norm_set("norm_ff_stall".into(), [0xFF, 0, 0, 0, 0, 0, 0, 0]),
        norm_set(
            "norm_e7_arm".into(),
            [0xE7, 0x00, 0x00, 0x10, 0x00, 0x00, 0x40, 0],
        ),
        hid_set_step("norm_r3_out_stall", 0x0303, hid_if, &norm_r3_out),
        hid_set_step(
            "fc_enter_t2",
            norm_wval,
            hid_if,
            &cmd_pkt(v3, [0xFC, 0x01, 0, 0, 0, 0, 0, 0]),
        ),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev_rec_t2", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_rec_t2",
            [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_rec_t2",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        rec_set("s_fe".into(), [0xFE, 0, 0, 0, 0, 0, 0, 0]),
    ];

    for pg in 0..2usize {
        let addr = 0x00_1000usize + pg * 256;
        script.push(rec_set(
            format!("f8_open_{pg}"),
            [
                0xF8,
                0x01,
                ((addr >> 16) & 0xFF) as u8,
                ((addr >> 8) & 0xFF) as u8,
                (addr & 0xFF) as u8,
                0x01,
                0x00,
                0,
            ],
        ));
        let chunk_src = &page_data[pg * 256..(pg + 1) * 256];
        for off in (0..256).step_by(6) {
            let mut p8 = [0u8; 8];
            p8[0] = 0xF8;
            p8[1] = 0x00;
            let end = (off + 6).min(256);
            let len = end - off;
            p8[2..2 + len].copy_from_slice(&chunk_src[off..end]);
            script.push(rec_set(format!("f8_d_{pg}_{off}"), p8));
        }
    }

    script.push(rec_set(
        "s_f7_arm_v".into(),
        [0xF7, 0x01, 0x00, 0x10, 0x00, 0x02, 0x00, 0],
    ));
    for off in (0..512usize).step_by(8) {
        script.push(rec_set(
            format!("f7_sv_{off}"),
            [
                0xF7,
                0x00,
                0,
                0,
                0,
                ((off >> 8) & 0xFF) as u8,
                (off & 0xFF) as u8,
                0,
            ],
        ));
        script.push(rec_get(format!("f7_gv_{off}")));
    }

    let res = run_flash_profile(
        code,
        flash_bytes,
        script,
        v3,
        spec.reenum_addr,
        4,
        0xFF,
        140_000_000,
    )?;

    fn unwrap_reply(rep: &[u8], v3: bool) -> Result<&[u8], EmuError> {
        if v3 {
            if rep.len() != 9 || rep[0] != 0x01 {
                return Err(EmuError::Assertion(format!(
                    "bad S reply: {}",
                    hex_str(rep)
                )));
            }
            Ok(&rep[1..9])
        } else {
            if rep.len() != 8 {
                return Err(EmuError::Assertion(format!(
                    "bad non-S reply: {}",
                    hex_str(rep)
                )));
            }
            Ok(rep)
        }
    }

    if unwrap_reply(res.first_bytes("g_f7_r0")?, v3)? != &flash_bytes[0x02_0000..0x02_0008] {
        return Err(EmuError::Assertion("g_f7_r0 mismatch".into()));
    }
    if unwrap_reply(res.first_bytes("g_f7_r1")?, v3)? != &flash_bytes[0x02_0008..0x02_0010] {
        return Err(EmuError::Assertion("g_f7_r1 mismatch".into()));
    }
    for k in [
        "norm_fe_stall",
        "norm_fb_stall",
        "norm_f8_stall",
        "norm_34_stall",
        "norm_f6_stall",
        "norm_ff_stall",
        "norm_r3_out_stall",
    ] {
        assert_stall(&res, k, target)?;
    }
    let dev_rec = res.first_bytes("dev_rec_t2")?;
    if (r16(dev_rec, 8), r16(dev_rec, 10)) != (0x345F, 0x0001) {
        return Err(EmuError::Assertion(format!(
            "{target} Test 2 failed to enter 345f:0001 recovery mode"
        )));
    }
    if res.model.ce_count != 0 {
        return Err(EmuError::Assertion(format!(
            "0xFE must not execute full-chip erase (ce_count={}, want 0)",
            res.model.ce_count
        )));
    }
    let exp_se = if v3 { 25 } else { 16 };
    if res.model.se_count != exp_se {
        return Err(EmuError::Assertion(format!(
            "0xFE expected {exp_se} sector erases, got {}",
            res.model.se_count
        )));
    }
    if !res.model.flash[0..0x1000].iter().all(|&b| b == 0xFF) {
        return Err(EmuError::Assertion(
            "0xFE erase did not clear sector 0".into(),
        ));
    }
    if v3 {
        if !res.model.flash[0x00_1200..V3_SERIAL_OFFSET]
            .iter()
            .all(|&b| b == 0xFF)
            || !res.model.flash[V3_SERIAL_OFFSET + V3_SERIAL_BYTES.len()..0x01_9000]
                .iter()
                .all(|&b| b == 0xFF)
        {
            return Err(EmuError::Assertion(
                "V3 0xFE did not erase 0x001200..0x01803F / 0x018050..0x018FFF to 0xFF".into(),
            ));
        }
        if res.model.flash[V3_SERIAL_OFFSET..V3_SERIAL_OFFSET + V3_SERIAL_BYTES.len()]
            != V3_SERIAL_BYTES
        {
            return Err(EmuError::Assertion(
                "V3 0xFE corrupted factory serial at 0x018040".into(),
            ));
        }
        if res.model.flash[V3_OSD_SENTINEL_OFFSET..V3_OSD_SENTINEL_OFFSET + 0x1000]
            != flash_bytes[V3_OSD_SENTINEL_OFFSET..V3_OSD_SENTINEL_OFFSET + 0x1000]
        {
            return Err(EmuError::Assertion(
                "V3 0xFE corrupted V3b OSD region at 0x01A000".into(),
            ));
        }
        if res.model.flash[V3_NVS_OFFSET..V3_NVS_OFFSET + NVS_PAIR_LEN]
            != flash_bytes[V3_NVS_OFFSET..V3_NVS_OFFSET + NVS_PAIR_LEN]
        {
            return Err(EmuError::Assertion(
                "V3 0xFE corrupted NVS sectors at 0x01D000..0x01EFFF".into(),
            ));
        }
    } else {
        if !res.model.flash[0x00_1200..V2_SERIAL_OFFSET]
            .iter()
            .all(|&b| b == 0xFF)
            || !res.model.flash[V2_SERIAL_OFFSET + V2_SERIAL_BYTES.len()..0x01_0000]
                .iter()
                .all(|&b| b == 0xFF)
        {
            return Err(EmuError::Assertion(
                "V2 0xFE did not erase 0x001200..0x00FC3F / 0x00FC48..0x00FFFF to 0xFF".into(),
            ));
        }
        if res.model.flash[V2_SERIAL_OFFSET..V2_SERIAL_OFFSET + V2_SERIAL_BYTES.len()]
            != V2_SERIAL_BYTES
        {
            return Err(EmuError::Assertion(
                "V2 0xFE corrupted factory serial at 0x00FC40".into(),
            ));
        }
        if res.model.flash[V2_NVS_OFFSET..V2_NVS_OFFSET + NVS_PAIR_LEN]
            != flash_bytes[V2_NVS_OFFSET..V2_NVS_OFFSET + NVS_PAIR_LEN]
        {
            return Err(EmuError::Assertion(
                "V2 0xFE corrupted NVS sectors at 0x010000..0x011FFF".into(),
            ));
        }
    }
    if res.model.flash[0x02_0000..0x02_1000] != flash_bytes[0x02_0000..0x02_1000] {
        return Err(EmuError::Assertion(
            "0xFE corrupted upper flash sentinel at 0x020000".into(),
        ));
    }

    let mut readback = Vec::with_capacity(512);
    for off in (0..512usize).step_by(8) {
        readback.extend_from_slice(unwrap_reply(
            res.first_bytes(&format!("f7_gv_{off}"))?,
            true,
        )?);
    }
    if readback != page_data {
        return Err(EmuError::Assertion("0xF8->0xF7 readback mismatch!".into()));
    }
    if &res.model.flash[0x00_1000..0x00_1200] != page_data.as_slice() {
        return Err(EmuError::Assertion("virtual SPI flash mismatch!".into()));
    }
    let sha = sha256_hex(&page_data);
    if sha256_hex(&readback) != sha {
        return Err(EmuError::Assertion("SHA-256 mismatch".into()));
    }
    println!(
        "PASS Flash Test 2 ({target} normal write-refuse + 345f:0001 0xFE/0xF8/0xF7): 7x normal STALL + 0xFE(se={exp_se},ce=0,serial+0x20000_preserved)+0xF8(512B@0x1000)+0xF7 SHA-256={} OK",
        &sha[..12]
    );
    Ok(())
}

fn test3_fc_hid_only_bulk_and_exit(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    spec: TargetSpec,
) -> Result<(), EmuError> {
    let v3 = spec.v3;
    let bulk_4k = pattern_bytes(4096, 0xCAFE_BABE);
    let w4_data: [u8; 4] = [0x11, 0x22, 0x33, 0x44];
    let w1_byte: u8 = 0x5A;
    let norm_wval: u16 = if v3 { 0x0301 } else { 0x0300 };

    let mut rec_unarmed = vec![0x03];
    rec_unarmed.extend(std::iter::repeat_n(0xAA, 63));
    let mut bad_rid = vec![0x09];
    bad_rid.extend(std::iter::repeat_n(0x11, 63));
    let mut bulk_r3 = Vec::with_capacity(4096);
    bulk_r3.push(0x03);
    bulk_r3.extend_from_slice(&bulk_4k[..4095]);
    let bulk_r2 = [0x02, bulk_4k[4095]];

    let mut w4_pkt = [1, 0x34, 0x03, 0x20, 0xFE, 0, 0, 0, 0];
    w4_pkt[5..9].copy_from_slice(&w4_data);

    let mut padded_f4 = vec![0u8; 4096];
    padded_f4[0] = 0x01;
    padded_f4[1] = 0xF4;

    let script = vec![
        HostStep::control_in("dev_norm0", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr0",
            [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("set_cfg0", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        hid_set_step(
            "fc_enter",
            norm_wval,
            spec.norm_hid_if,
            &cmd_pkt(v3, [0xFC, 0x01, 0, 0, 0, 0, 0, 0]),
        ),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev_rec", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_rec",
            [0x00, 0x05, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("cfg_rec", gd(2, 0, 64, 0)),
        HostStep::control_in("str2_rec", gd(3, 2, 255, 0x0409)),
        HostStep::control_in(
            "set_cfg_rec",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("rdesc_rec", [0x81, 0x06, 0x00, 0x22, 0x00, 0x00, 54, 0x00]),
        HostStep::control_in("uvc_rec_stall", uvc_get(0x81, 1, 0, 1, 26, 0)),
        hid_set_step("rec_bad_0300", 0x0300, 0, &[0xF4, 0, 0, 0, 0, 0, 0, 0]),
        hid_set_step("rec_unarmed_0303", 0x0303, 0, &rec_unarmed),
        hid_set_step("s_f4", 0x0301, 0, &[1, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_f4", hid_get(0x0301, 0, 9)),
        hid_set_step("s_f4_pad4096", 0x0301, 0, &padded_f4),
        HostStep::control_in("g_f4_pad4096", hid_get(0x0301, 0, 9)),
        hid_set_step(
            "e7_zlp_ss_arm",
            0x0301,
            0,
            &[1, 0xE7, 0x00, 0x00, 0x00, 0x00, 0x01, 0xFF, 0],
        ),
        HostStep::control_in("bulk_r_zlp_ss", hid_get(0x0303, 0, 4096)),
        hid_set_step(
            "e7_nozlp_ss_arm",
            0x0301,
            0,
            &[1, 0xE7, 0x00, 0x00, 0x00, 0x00, 0x01, 0xFF, 0],
        ),
        HostStep::control_in("bulk_r_nozlp_ss", hid_get(0x0303, 0, 512)),
        hid_set_step(
            "fb_30000",
            0x0301,
            0,
            &[1, 0xFB, 0x03, 0x00, 0x00, 0, 0, 0, 0],
        ),
        hid_set_step(
            "fb_32000",
            0x0301,
            0,
            &[1, 0xFB, 0x03, 0x20, 0x00, 0, 0, 0, 0],
        ),
        hid_set_step(
            "e7_w_arm",
            0x0301,
            0,
            &[1, 0xE7, 0x00, 0x03, 0x00, 0x00, 0x10, 0x00, 0],
        ),
        hid_set_step("bad_rid_bulk", 0x0302, 0, &bad_rid),
        hid_set_step("bulk_w_r3", 0x0303, 0, &bulk_r3),
        hid_set_step("bulk_w_r2", 0x0302, 0, &bulk_r2),
        hid_set_step("bulk_w_over", 0x0302, 0, &[0x02, 0x99]),
        hid_set_step("w4_cross", 0x0301, 0, &w4_pkt),
        hid_set_step(
            "w1_single",
            0x0301,
            0,
            &[1, 0xF6, 0x03, 0x21, 0x05, w1_byte, 0, 0, 0],
        ),
        hid_set_step("f5_s0", 0x0301, 0, &[1, 0xF5, 0x03, 0x20, 0xFC, 0, 0, 0, 0]),
        HostStep::control_in("f5_g0", hid_get(0x0301, 0, 9)),
        hid_set_step("f5_s1", 0x0301, 0, &[1, 0xF5, 0x03, 0x21, 0x04, 0, 0, 0, 0]),
        HostStep::control_in("f5_g1", hid_get(0x0301, 0, 9)),
        hid_set_step(
            "e7_r_arm",
            0x0301,
            0,
            &[1, 0xE7, 0x00, 0x03, 0x00, 0x00, 0x10, 0x00, 0],
        ),
        HostStep::control_in("bulk_r_r3", hid_get(0x0303, 0, 4096)),
        HostStep::control_in("bulk_r_r2", hid_get(0x0302, 0, 64)),
        HostStep::disable_erase(vec![0x20]),
        hid_set_step(
            "fb_fallback",
            0x0301,
            0,
            &[1, 0xFB, 0x03, 0x10, 0x00, 0, 0, 0, 0],
        ),
        HostStep::disable_erase(Vec::new()),
        hid_set_step("ff_defer", 0x0301, 0, &[1, 0xFF, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::wait(1_200_000),
        hid_set_step("fd_s", 0x0301, 0, &[1, 0xFD, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("fd_g", hid_get(0x0301, 0, 9)),
        hid_set_step(
            "b6_exit",
            0x0301,
            0,
            &[1, 0xB6, 0xDD, 0xFF, 0x5A, 0, 0, 0, 0],
        ),
        HostStep::wait_reenum(3),
        HostStep::control_in("dev_norm1", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr1",
            [0x00, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        hid_set_step(
            "fc_enter2",
            norm_wval,
            spec.norm_hid_if,
            &cmd_pkt(v3, [0xFC, 0x01, 0, 0, 0, 0, 0, 0]),
        ),
        HostStep::wait_reenum(4),
        HostStep::control_in("dev_rec2", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_rec2",
            [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_rec2",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        hid_set_step("fc_exit0", 0x0301, 0, &[1, 0xFC, 0x00, 0, 0, 0, 0, 0, 0]),
        HostStep::wait_reenum(5),
        HostStep::control_in("dev_norm2", gd(1, 0, 18, 0)),
    ];

    let res = run_flash_profile(
        code,
        flash_bytes,
        script,
        v3,
        spec.reenum_addr,
        4,
        0xFF,
        160_000_000,
    )?;

    let check_vid_pid = |step: &str, want_pid: u16| -> Result<(), EmuError> {
        let d = res.first_bytes(step)?;
        let (v, p) = (r16(d, 8), r16(d, 10));
        if (v, p) != (0x345F, want_pid) {
            return Err(EmuError::Assertion(format!(
                "{target} {step}: VID:PID={v:04X}:{p:04X}, want 345F:{want_pid:04X}"
            )));
        }
        Ok(())
    };

    check_vid_pid("dev_norm0", spec.pid)?;
    check_vid_pid("dev_rec", 0x0001)?;
    if res.first_bytes("cfg_rec")? != CFG_DESC_RECOVERY_SS {
        return Err(EmuError::Assertion(format!("{target} cfg_rec mismatch")));
    }
    if res.first_bytes("str2_rec")? != utf16_desc(spec.rec_prod).as_slice() {
        return Err(EmuError::Assertion(format!("{target} str2_rec mismatch")));
    }
    if res.first_bytes("rdesc_rec")? != HID_REPORT_VS {
        return Err(EmuError::Assertion(format!("{target} rdesc_rec mismatch")));
    }
    for k in [
        "uvc_rec_stall",
        "rec_bad_0300",
        "rec_unarmed_0303",
        "bad_rid_bulk",
        "bulk_w_over",
    ] {
        assert_stall(&res, k, target)?;
    }

    let exp_f4: [u8; 9] = if v3 {
        [0x01, 0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00]
    } else {
        [0x01, 0xF4, 0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00]
    };
    let got_f4 = res.first_bytes("g_f4")?;
    if got_f4 != exp_f4 {
        return Err(EmuError::Assertion(format!(
            "{target} 0xF4={} want {}",
            hex_str(got_f4),
            hex_str(&exp_f4)
        )));
    }
    if res.first_bytes("g_f4_pad4096")? != exp_f4 {
        return Err(EmuError::Assertion(format!(
            "{target} recovery padded 4096B SET_REPORT(0x0301) failed"
        )));
    }
    if res.first_bytes("bulk_r_zlp_ss")?.len() != 512
        || res.first_bytes("bulk_r_nozlp_ss")?.len() != 512
    {
        return Err(EmuError::Assertion(format!(
            "{target} exact-MPS bulk_r_zlp_ss/nozlp_ss length mismatch"
        )));
    }
    if !res
        .model
        .ep0_in_zlp_steps
        .iter()
        .any(|s| s == "bulk_r_zlp_ss")
        || res
            .model
            .ep0_in_zlp_steps
            .iter()
            .any(|s| s == "bulk_r_nozlp_ss")
    {
        return Err(EmuError::Assertion(format!(
            "{target} EP0 IN ZLP mismatch: zlp_steps={:?}",
            res.model.ep0_in_zlp_steps
        )));
    }

    let mut exp_f5_0 = [0x01, 0xFF, 0xFF, 0, 0, 0, 0, 0xFF, 0xFF];
    exp_f5_0[3..7].copy_from_slice(&w4_data);
    let got_f5_0 = res.first_bytes("f5_g0")?;
    if got_f5_0 != exp_f5_0 {
        return Err(EmuError::Assertion(format!(
            "{target} f5_g0={}",
            hex_str(got_f5_0)
        )));
    }
    let exp_f5_1 = [0x01, 0xFF, w1_byte, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    let got_f5_1 = res.first_bytes("f5_g1")?;
    if got_f5_1 != exp_f5_1 {
        return Err(EmuError::Assertion(format!(
            "{target} f5_g1={}",
            hex_str(got_f5_1)
        )));
    }

    let r3 = res.first_bytes("bulk_r_r3")?;
    let r2 = res.first_bytes("bulk_r_r2")?;
    if r3.len() != 4096 || r3[0] != 0x03 || r2.len() != 2 || r2[0] != 0x02 {
        return Err(EmuError::Assertion(format!(
            "{target} bad bulk readback lengths: r3={} r2={}",
            r3.len(),
            r2.len()
        )));
    }
    let mut got_4k = Vec::with_capacity(4096);
    got_4k.extend_from_slice(&r3[1..]);
    got_4k.extend_from_slice(&r2[1..]);
    let bulk_sha = sha256_hex(&bulk_4k);
    if got_4k != bulk_4k || sha256_hex(&got_4k) != bulk_sha {
        return Err(EmuError::Assertion("4K bulk SHA-256 mismatch!".into()));
    }

    let bulk_out_trbs: Vec<u32> = res
        .model
        .ep0_out_trbs
        .iter()
        .filter(|&&(bpl, _)| bpl == 0x0000)
        .map(|&(_, sz)| sz)
        .collect();
    if bulk_out_trbs.len() < 2 || !bulk_out_trbs.iter().all(|&sz| sz % 512 == 0) {
        return Err(EmuError::Assertion(format!(
            "EP0 OUT bulk TRB sizes not MPS-aligned: {bulk_out_trbs:?}"
        )));
    }

    if !res.model.spi_ops.iter().any(|&(op, _)| op == 0xD8) {
        return Err(EmuError::Assertion(
            "0xFB did not fall back to 0xD8 when 0x20 failed!".into(),
        ));
    }

    let fd_g = res.first_bytes("fd_g")?;
    if fd_g.len() < 4 || fd_g[..4] != [0x01, 0xFD, 0xFD, 0x00] {
        return Err(EmuError::Assertion(format!(
            "0xFD after 0xFF: {}",
            hex_str(fd_g)
        )));
    }
    let exp_t3_se = 3 + if v3 { 25 } else { 16 };
    if res.model.ce_count != 0 || res.model.se_count != exp_t3_se {
        return Err(EmuError::Assertion(format!(
            "0xFF FW-region erase counts mismatch: ce_count={} (want 0), se_count={} (want {exp_t3_se})",
            res.model.ce_count, res.model.se_count
        )));
    }
    if v3 {
        if !res.model.flash[..V3_SERIAL_OFFSET]
            .iter()
            .all(|&b| b == 0xFF)
            || !res.model.flash[V3_SERIAL_OFFSET + V3_SERIAL_BYTES.len()..0x01_9000]
                .iter()
                .all(|&b| b == 0xFF)
            || res.model.flash[V3_SERIAL_OFFSET..V3_SERIAL_OFFSET + V3_SERIAL_BYTES.len()]
                != V3_SERIAL_BYTES
            || res.model.flash[V3_OSD_SENTINEL_OFFSET..V3_OSD_SENTINEL_OFFSET + 0x1000]
                != flash_bytes[V3_OSD_SENTINEL_OFFSET..V3_OSD_SENTINEL_OFFSET + 0x1000]
            || res.model.flash[V3_NVS_OFFSET..V3_NVS_OFFSET + NVS_PAIR_LEN]
                != flash_bytes[V3_NVS_OFFSET..V3_NVS_OFFSET + NVS_PAIR_LEN]
        {
            return Err(EmuError::Assertion(
                "V3 0xFF FW-region erase or serial/OSD/NVS preservation failed".into(),
            ));
        }
    } else if !res.model.flash[..V2_SERIAL_OFFSET]
        .iter()
        .all(|&b| b == 0xFF)
        || !res.model.flash[V2_SERIAL_OFFSET + V2_SERIAL_BYTES.len()..0x01_0000]
            .iter()
            .all(|&b| b == 0xFF)
        || res.model.flash[V2_SERIAL_OFFSET..V2_SERIAL_OFFSET + V2_SERIAL_BYTES.len()]
            != V2_SERIAL_BYTES
        || res.model.flash[V2_NVS_OFFSET..V2_NVS_OFFSET + NVS_PAIR_LEN]
            != flash_bytes[V2_NVS_OFFSET..V2_NVS_OFFSET + NVS_PAIR_LEN]
    {
        return Err(EmuError::Assertion(
            "V2 0xFF FW-region erase or serial/NVS preservation failed".into(),
        ));
    }
    if res.model.flash[0x02_0000..0x02_1000] != flash_bytes[0x02_0000..0x02_1000] {
        return Err(EmuError::Assertion(
            "0xFF corrupted upper flash sentinel at 0x020000".into(),
        ));
    }

    if res.model.disconnect_count != 4 || res.model.reconnect_count != 5 {
        return Err(EmuError::Assertion(format!(
            "unexpected disconnect/reconnect counts: {}/{}",
            res.model.disconnect_count, res.model.reconnect_count
        )));
    }
    let exp_f21e: &[u8] = if v3 { &[0x58, 0x58, 0x58, 0x58] } else { &[] };
    if res.model.f21e_writes.as_slice() != exp_f21e {
        return Err(EmuError::Assertion(format!(
            "unexpected f21e_writes: {:02X?} (want {exp_f21e:02X?})",
            res.model.f21e_writes
        )));
    }
    let reenum_val = res.cpu.x[usize::from(spec.reenum_addr)];
    if reenum_val != 0 {
        return Err(EmuError::Assertion(format!(
            "reenum flag at 0x{:04X} not cleared: 0x{reenum_val:02X}",
            spec.reenum_addr
        )));
    }
    check_vid_pid("dev_norm1", spec.pid)?;
    check_vid_pid("dev_rec2", 0x0001)?;
    check_vid_pid("dev_norm2", spec.pid)?;

    println!(
        "PASS Flash Test 3 ({target} 0xFC->345f:0001 bulk reflash + fallback + exit): 4K SHA-256={}, 0xD8 fallback=OK, 0xFF+0xFD=OK, 4x reenum=OK, max_SP=0x{:02X}",
        &bulk_sha[..12],
        res.max_sp
    );
    Ok(())
}

fn find_mscf_cap_and_patch(code: &[u8], v3: bool) -> Result<(u8, u8), EmuError> {
    let search = if v3 {
        &code[..code.len().min(0x8000)]
    } else {
        code
    };
    let pos = search
        .windows(4)
        .position(|w| w == b"MSCF")
        .ok_or_else(|| EmuError::Assertion("MSCF header not found in CODE".into()))?;
    let cap_flags = code
        .get(pos + 7)
        .copied()
        .ok_or_else(|| EmuError::Assertion("MSCF header truncated".into()))?;
    let fw_patch = code
        .get(pos + 10)
        .copied()
        .ok_or_else(|| EmuError::Assertion("MSCF header truncated".into()))?;
    Ok((cap_flags, fw_patch))
}

fn unwrap_hid_reply<'a>(rep: &'a [u8], numbered: bool, ctx: &str) -> Result<&'a [u8], EmuError> {
    if numbered {
        if rep.len() != 9 || rep[0] != 0x01 {
            return Err(EmuError::Assertion(format!(
                "{ctx}: bad numbered reply {}",
                hex_str(rep)
            )));
        }
        Ok(&rep[1..9])
    } else {
        if rep.len() != 8 {
            return Err(EmuError::Assertion(format!(
                "{ctx}: bad unnumbered reply {}",
                hex_str(rep)
            )));
        }
        Ok(rep)
    }
}

fn test4_cold_reset_gating_and_sequence(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    spec: TargetSpec,
) -> Result<(), EmuError> {
    let v3 = spec.v3;
    let norm_wval: u16 = if v3 { 0x0301 } else { 0x0300 };
    let norm_get_len: u16 = if v3 { 9 } else { 8 };
    let (cap_flags, fw_patch) = find_mscf_cap_and_patch(code, v3)?;
    let has_uac_out = syms.contains_key("_alt_aud_out");
    let has_mixer = v3 && (cap_flags & 0x04) != 0;
    let exp_cap2: u8 = if v3 { 0x39 } else { 0x21 }
        | if has_mixer { 0x02 } else { 0 }
        | if has_uac_out { 0x04 } else { 0 };
    let norm_hid_if: u8 = if has_uac_out { 5 } else { 4 };
    let exp_info2 = [0xA0, 0x86, exp_cap2, fw_patch, 0, 0, 0, 0x00];
    let exp_f4: [u8; 8] = if v3 {
        [0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00]
    } else {
        [0xF4, 0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00]
    };

    let mut padded_f4 = vec![0u8; 4096];
    padded_f4[0] = 0x01;
    padded_f4[1] = 0xF4;

    let script = vec![
        HostStep::control_in("dev_norm", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_norm",
            [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_norm",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        hid_set_step(
            "s_info2_norm",
            norm_wval,
            norm_hid_if,
            &cmd_pkt(v3, [0xA0, 0x06, 0, 0, 0, 0, 0, 0]),
        ),
        HostStep::control_in(
            "g_info2_norm",
            hid_get(norm_wval, norm_hid_if, norm_get_len),
        ),
        HostStep::snapshot("pre_norm_cold"),
        hid_set_step(
            "cold_in_norm",
            norm_wval,
            norm_hid_if,
            &cmd_pkt(v3, [0xFC, 0x5A, 0xA5, 0x3C, 0, 0, 0, 0]),
        ),
        HostStep::wait(120_000),
        hid_set_step(
            "s_f4_norm",
            norm_wval,
            norm_hid_if,
            &cmd_pkt(v3, [0xF4, 0, 0, 0, 0, 0, 0, 0]),
        ),
        HostStep::control_in("g_f4_norm", hid_get(norm_wval, norm_hid_if, norm_get_len)),
        HostStep::snapshot("post_norm_cold"),
        hid_set_step(
            "fc_enter",
            norm_wval,
            norm_hid_if,
            &cmd_pkt(v3, [0xFC, 0x01, 0, 0, 0, 0, 0, 0]),
        ),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev_rec", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_rec",
            [0x00, 0x05, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_rec",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        hid_set_step("s_info2_rec", 0x0301, 0, &[1, 0xA0, 0x06, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_info2_rec", hid_get(0x0301, 0, 9)),
        HostStep::snapshot("pre_bad_magic"),
        hid_set_step(
            "cold_bad_magic_00",
            0x0301,
            0,
            &[1, 0xFC, 0x5A, 0xA5, 0x00, 0, 0, 0, 0],
        ),
        HostStep::wait(80_000),
        hid_set_step(
            "cold_bad_magic_b2",
            0x0301,
            0,
            &[1, 0xFC, 0x5A, 0x00, 0x3C, 0, 0, 0, 0],
        ),
        HostStep::wait(80_000),
        hid_set_step("s_f4_rec", 0x0301, 0, &[1, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_f4_rec", hid_get(0x0301, 0, 9)),
        HostStep::snapshot("pre_cold_reset"),
        hid_set_step(
            "cold_reset_trigger",
            0x0301,
            0,
            &[1, 0xFC, 0x5A, 0xA5, 0x3C, 0, 0, 0, 0],
        ),
        HostStep::wait_cold_reset(),
    ];

    let res = run_flash_profile(
        code,
        flash_bytes,
        script,
        v3,
        spec.reenum_addr,
        4,
        0xFF,
        40_000_000,
    )?;

    let info2_norm = unwrap_hid_reply(res.first_bytes("g_info2_norm")?, v3, "g_info2_norm")?;
    if info2_norm != exp_info2 {
        return Err(EmuError::Assertion(format!(
            "{target} normal 0xA0 0x06 got {}, want {}",
            hex_str(info2_norm),
            hex_str(&exp_info2)
        )));
    }
    let info2_rec = unwrap_hid_reply(res.first_bytes("g_info2_rec")?, true, "g_info2_rec")?;
    if info2_rec != exp_info2 {
        return Err(EmuError::Assertion(format!(
            "{target} recovery 0xA0 0x06 got {}, want {}",
            hex_str(info2_rec),
            hex_str(&exp_info2)
        )));
    }

    if unwrap_hid_reply(res.first_bytes("g_f4_norm")?, v3, "g_f4_norm")? != exp_f4 {
        return Err(EmuError::Assertion(format!(
            "{target} normal mode 0xF4 failed after ignored 0xFC 5A A5 3C"
        )));
    }
    if unwrap_hid_reply(res.first_bytes("g_f4_rec")?, true, "g_f4_rec")? != exp_f4 {
        return Err(EmuError::Assertion(format!(
            "{target} recovery mode 0xF4 failed after ignored wrong-magic 0xFC"
        )));
    }

    let ic_pre_norm = res.snapshot("pre_norm_cold")?.ic;
    let ic_post_norm = res.snapshot("post_norm_cold")?.ic;
    let ic_pre_bad = res.snapshot("pre_bad_magic")?.ic;
    let ic_pre_cold = res.snapshot("pre_cold_reset")?.ic;

    let check_no_reset_window = |lo: u64, hi: u64, label: &str| -> Result<(), EmuError> {
        for ev in res
            .model
            .cold_reset_events
            .iter()
            .filter(|e| e.icount >= lo && e.icount <= hi)
        {
            match ev.kind {
                ColdResetEventKind::Dwc3Disconnect => {
                    return Err(EmuError::Assertion(format!(
                        "{target} unexpected dwc3_disconnect during {label} at ic={}",
                        ev.icount
                    )));
                }
                ColdResetEventKind::SfrWrite { addr: 0xFA, val: 0 }
                | ColdResetEventKind::SfrWrite { addr: 0xFE, .. }
                | ColdResetEventKind::SfrWrite { addr: 0xFC, val: 0 }
                | ColdResetEventKind::XdataWrite {
                    addr: 0xFF11..=0xFF13 | 0xFFFF,
                    ..
                } => {
                    return Err(EmuError::Assertion(format!(
                        "{target} unexpected reset register write {:?} during {label} at ic={}",
                        ev.kind, ev.icount
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    };

    check_no_reset_window(ic_pre_norm, ic_post_norm, "normal-mode 0xFC 5A A5 3C")?;
    check_no_reset_window(ic_pre_bad, ic_pre_cold, "recovery wrong-magic 0xFC")?;

    let trig_ic = res.model.cold_reset_triggered.ok_or_else(|| {
        EmuError::Assertion(format!(
            "{target} recovery 0xFC 5A A5 3C did not trigger atomic cold reset"
        ))
    })?;
    if res.model.disconnect_count != 2 || res.model.reconnect_count != 2 {
        return Err(EmuError::Assertion(format!(
            "{target} expected 2 disconnects / 2 reconnects (no reconnect after cold reset), got {}/{}",
            res.model.disconnect_count, res.model.reconnect_count
        )));
    }

    let tail: Vec<_> = res
        .model
        .cold_reset_events
        .iter()
        .copied()
        .filter(|e| e.icount >= ic_pre_cold)
        .collect();

    // Verify D1-02 on boot (both V2 and V3): EP0 config, SETUP TRB, DALEPENA=0x03,
    // and DEVTEN=0x0C56 all precede DCTL.RUN_STOP=1, and DALEPENA=0xFFFF is never written.
    let run_stop_pos = res
        .model
        .wlog
        .iter()
        .position(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC704 && (val & 0x8000_0000) != 0)
        .ok_or_else(|| {
            EmuError::Assertion(format!("{target} missing DCTL.RUN_STOP=1 in dwc3_init()"))
        })?;
    let pre_run = &res.model.wlog[..run_stop_pos];
    let has_depstartcfg = pre_run
        .iter()
        .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC80C && (val & 0x40F) == 0x409);
    let has_ep0_cfg = pre_run
        .iter()
        .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC80C && (val & 0x40F) == 0x401);
    let has_ep1_cfg = pre_run
        .iter()
        .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC81C && (val & 0x40F) == 0x401);
    let has_ep0_dalepena = pre_run
        .iter()
        .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC720 && val == 0x0000_0003);
    let has_ep0_start = pre_run
        .iter()
        .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC80C && (val & 0x40F) == 0x406);
    let has_devten = pre_run
        .iter()
        .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC708 && val == 0x0000_0C56);
    let has_dalepena_ffff = res
        .model
        .wlog
        .iter()
        .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC720 && val == 0x0000_FFFF);
    if !has_depstartcfg
        || !has_ep0_cfg
        || !has_ep1_cfg
        || !has_ep0_dalepena
        || !has_ep0_start
        || !has_devten
        || has_dalepena_ffff
    {
        return Err(EmuError::Assertion(format!(
            "{target} dwc3_init() pre-RUN_STOP ordering violation: depstartcfg={has_depstartcfg} ep0_cfg={has_ep0_cfg} ep1_cfg={has_ep1_cfg} dalepena03={has_ep0_dalepena} ep0_start={has_ep0_start} devten={has_devten} dalepena_ffff={has_dalepena_ffff}"
        )));
    }

    if !v3 {
        // Verify Fix 2 on boot: board_init_usb_pll() cleared 0xF00B[1:0] before PLL1 re-lock.
        let saw_boot_f00b_clear = res
            .model
            .cold_reset_events
            .iter()
            .filter(|e| e.icount < ic_pre_norm)
            .any(|e| matches!(e.kind, ColdResetEventKind::XdataWrite { addr: 0xF00B, val } if (val & 0x03) == 0));
        if !saw_boot_f00b_clear {
            return Err(EmuError::Assertion(format!(
                "{target} V2 boot missing REG_USB_RST_CTL 0xF00B[1:0]=0 clear in board_init_usb_pll()"
            )));
        }

        // Verify Fix 3: dwc3_init() cleared both SUSPHY bits before DCTL.CSFTRST.
        let csft_pos = res
            .model
            .wlog
            .iter()
            .position(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC704 && (val & (1 << 30)) != 0)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} missing DCTL.CSFTRST write in dwc3_init()"
                ))
            })?;
        let pre_csft = &res.model.wlog[..csft_pos];
        let cleared_u3_susphy = pre_csft
            .iter()
            .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC2C0 && (val & (1 << 17)) == 0);
        let cleared_u2_susphy = pre_csft
            .iter()
            .any(|&(_, _, bus, ad, val)| bus == 'A' && ad == 0xC200 && (val & (1 << 6)) == 0);
        if !cleared_u3_susphy || !cleared_u2_susphy {
            return Err(EmuError::Assertion(format!(
                "{target} dwc3_init() did not clear SUSPHY before CSFTRST (u3={cleared_u3_susphy}, u2={cleared_u2_susphy})"
            )));
        }

        let idx_disc = tail
            .iter()
            .position(|e| e.kind == ColdResetEventKind::Dwc3Disconnect)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing dwc3_disconnect() in cold-reset sequence"
                ))
            })?;
        let idx_ffff = tail
            .iter()
            .position(|e| {
                e.kind
                    == ColdResetEventKind::XdataWrite {
                        addr: 0xFFFF,
                        val: 0x01,
                    }
            })
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing XDATA 0xFFFF=0x01 in cold-reset sequence"
                ))
            })?;
        let idx_ea0 = tail[..idx_ffff]
            .iter()
            .rposition(|e| e.kind == ColdResetEventKind::EaDisabled)
            .ok_or_else(|| {
                EmuError::Assertion(format!("{target} V2 missing EA=0 before 0xFFFF=1"))
            })?;
        if idx_ea0 >= idx_disc {
            return Err(EmuError::Assertion(format!(
                "{target} V2 EA=0 ({idx_ea0}) must occur before dwc3_disconnect ({idx_disc}) and stay off"
            )));
        }
        if tail[idx_ea0 + 1..=idx_ffff]
            .iter()
            .any(|e| e.kind == ColdResetEventKind::EaEnabled || e.ea)
        {
            return Err(EmuError::Assertion(format!(
                "{target} V2 EA was re-enabled during atomic cold-reset teardown: {:?}",
                &tail[idx_ea0..=idx_ffff]
            )));
        }

        // Fix 1: PIN_MUX[4]=1 & [7]=0, SPIM_CTRL burst clear, SPIM_CFG bit 6 toggle, 4x SPIM_DATA drain.
        let idx_pinmux = tail[idx_disc + 1..idx_ffff]
            .iter()
            .position(|e| matches!(e.kind, ColdResetEventKind::PinMux(v) if (v & 0x90) == 0x10))
            .map(|i| idx_disc + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing PIN_MUX[4]=1/[7]=0 after dwc3_disconnect"
                ))
            })?;
        let idx_spim_ctrl = tail[idx_pinmux + 1..idx_ffff]
            .iter()
            .position(|e| {
                matches!(e.kind, ColdResetEventKind::SfrWrite { addr: 0xCA, val } if (val & 0xC0) == 0)
            })
            .map(|i| idx_pinmux + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing SPIM_CTRL[7:6]=0 clear after PIN_MUX"
                ))
            })?;
        let idx_spim_cfg_lo = tail[idx_spim_ctrl + 1..idx_ffff]
            .iter()
            .position(|e| {
                matches!(e.kind, ColdResetEventKind::SfrWrite { addr: 0xC7, val } if (val & 0x40) == 0)
            })
            .map(|i| idx_spim_ctrl + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing SPIM_CFG bit 6 clear (FIFO reset)"
                ))
            })?;
        let idx_spim_cfg_hi = tail[idx_spim_cfg_lo + 1..idx_ffff]
            .iter()
            .position(|e| {
                matches!(e.kind, ColdResetEventKind::SfrWrite { addr: 0xC7, val } if (val & 0xD0) == 0xD0)
            })
            .map(|i| idx_spim_cfg_lo + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing SPIM_CFG |= 0xD0 after bit 6 clear"
                ))
            })?;
        let drain_count = tail[idx_spim_cfg_hi + 1..idx_ffff]
            .iter()
            .filter(|e| e.kind == ColdResetEventKind::SpimDataDrain)
            .count();
        if drain_count < 4 {
            return Err(EmuError::Assertion(format!(
                "{target} V2 expected >= 4 SPIM_DATA drains after SPIM_CFG toggle, got {drain_count}"
            )));
        }

        // Fix 2: hold REG_USB_RST_CTL 0xF00B[1:0]=0 after POR teardown, before Mask ROM handoff.
        let idx_f00b = tail[idx_spim_cfg_hi + 1..idx_ffff]
            .iter()
            .position(|e| {
                matches!(e.kind, ColdResetEventKind::XdataWrite { addr: 0xF00B, val } if (val & 0x03) == 0)
            })
            .map(|i| idx_spim_cfg_hi + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing REG_USB_RST_CTL 0xF00B[1:0]=0 before 0xFFFF=1"
                ))
            })?;

        // Verify DWC3/PHY teardown (SUSPHY=0 -> DCTL.CSFTRST) runs after disconnect
        // and before 0xF00B[1:0]=0 drops DWC3 clocks.
        let ic_disc = tail[idx_disc].icount;
        let ic_f00b = tail[idx_f00b].icount;
        let cold_wlog: Vec<_> = res
            .model
            .wlog
            .iter()
            .copied()
            .filter(|&(ic, _, bus, _, _)| ic > ic_disc && ic < ic_f00b && bus == 'A')
            .collect();
        let pos_u3_clr = cold_wlog
            .iter()
            .position(|&(_, _, _, ad, val)| ad == 0xC2C0 && (val & (1 << 17)) == 0)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing GUSB3PIPECTL0.SUSPHY=0 in cold-reset teardown"
                ))
            })?;
        let pos_u2_clr = cold_wlog
            .iter()
            .position(|&(_, _, _, ad, val)| ad == 0xC200 && (val & (1 << 6)) == 0)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing GUSB2PHYCFG0.SUSPHY=0 in cold-reset teardown"
                ))
            })?;
        let pos_csft = cold_wlog
            .iter()
            .position(|&(_, _, _, ad, val)| ad == 0xC704 && (val & (1 << 30)) != 0)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing DCTL.CSFTRST=1 in cold-reset teardown"
                ))
            })?;
        if pos_csft <= pos_u3_clr || pos_csft <= pos_u2_clr {
            return Err(EmuError::Assertion(format!(
                "{target} V2 DCTL.CSFTRST ({pos_csft}) must follow SUSPHY=0 (u3={pos_u3_clr}, u2={pos_u2_clr})"
            )));
        }

        // Verify PLL1 power-down and 0xF2xx POR wrapper restore precede 0xF00B[1:0]=0.
        let pre_f00b = &tail[idx_spim_cfg_hi + 1..idx_f00b];
        for (addr, mask, want_nonzero, desc) in [
            (0xF005u16, 0x40u8, false, "SYS_GATE[6]=0"),
            (0xF00Eu16, 0x04u8, false, "CLK_GATE[2]=0"),
            (0xD110u16, 0x01u8, false, "PLL1_CTL[0]=0"),
            (0xF028u16, 0x01u8, true, "SLOT_HOLD[0]=1"),
            (0xF027u16, 0x01u8, false, "SLOT_PWR2[0]=0"),
            (0xF026u16, 0x01u8, false, "SLOT_PWR1[0]=0"),
        ] {
            let ok = pre_f00b.iter().any(|e| match e.kind {
                ColdResetEventKind::XdataWrite { addr: a, val } if a == addr => {
                    ((val & mask) != 0) == want_nonzero
                }
                _ => false,
            });
            if !ok {
                return Err(EmuError::Assertion(format!(
                    "{target} V2 missing {desc} before 0xF00B[1:0]=0"
                )));
            }
        }
        for (addr, want_val) in [
            (0xF215u16, 0x00u8),
            (0xF21Bu16, 0x00u8),
            (0xF20Eu16, 0x18u8),
        ] {
            let ok = pre_f00b.iter().any(|e| {
                e.kind
                    == ColdResetEventKind::XdataWrite {
                        addr,
                        val: want_val,
                    }
            });
            if !ok {
                return Err(EmuError::Assertion(format!(
                    "{target} V2 missing 0x{addr:04X}=0x{want_val:02X} POR restore before 0xF00B[1:0]=0"
                )));
            }
        }

        // Mask ROM handoff: 0xFF13=0 -> 0xFF12=0 -> 0xFF11=0 -> 0xFFFF=1.
        let idx_ff13 = tail[idx_f00b + 1..idx_ffff]
            .iter()
            .position(|e| {
                e.kind
                    == ColdResetEventKind::XdataWrite {
                        addr: 0xFF13,
                        val: 0x00,
                    }
            })
            .map(|i| idx_f00b + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!(
                    "{target} V2 missing XDATA 0xFF13=0 after 0xF00B[1:0]=0"
                ))
            })?;
        let idx_ff12 = tail[idx_ff13 + 1..idx_ffff]
            .iter()
            .position(|e| {
                e.kind
                    == ColdResetEventKind::XdataWrite {
                        addr: 0xFF12,
                        val: 0x00,
                    }
            })
            .map(|i| idx_ff13 + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!("{target} V2 missing XDATA 0xFF12=0 after 0xFF13=0"))
            })?;
        let idx_ff11 = tail[idx_ff12 + 1..idx_ffff]
            .iter()
            .position(|e| {
                e.kind
                    == ColdResetEventKind::XdataWrite {
                        addr: 0xFF11,
                        val: 0x00,
                    }
            })
            .map(|i| idx_ff12 + 1 + i)
            .ok_or_else(|| {
                EmuError::Assertion(format!("{target} V2 missing XDATA 0xFF11=0 after 0xFF12=0"))
            })?;
        if idx_ff11 >= idx_ffff {
            return Err(EmuError::Assertion(format!(
                "{target} V2 0xFF11=0 must precede 0xFFFF=1"
            )));
        }
        if !res.model.f21e_writes.is_empty() {
            return Err(EmuError::Assertion(format!(
                "{target} V2 must not write 0xF21E before cold reset: {:02X?}",
                res.model.f21e_writes
            )));
        }
        for &idx in &[idx_ff11, idx_ffff] {
            let ev = tail[idx];
            if ev.pc < 0x4000 {
                return Err(EmuError::Assertion(format!(
                    "{target} V2 cold-reset handoff {:?} executed inside low Mask ROM window (pc=0x{:04X})",
                    ev.kind, ev.pc
                )));
            }
        }

        if res.cpu.sfr[0xA8] != 0x00 {
            return Err(EmuError::Assertion(format!(
                "{target} V2 IE=0x{:02X} != 0x00 at cold reset",
                res.cpu.sfr[0xA8]
            )));
        }
        if (res.cpu.sfr[0x88] & 0x50) != 0 {
            return Err(EmuError::Assertion(format!(
                "{target} V2 TCON=0x{:02X} still has TR0/TR1 active at cold reset",
                res.cpu.sfr[0x88]
            )));
        }
        if (res.cpu.x[0xF00B] & 0x03) != 0 || (res.cpu.x[0xF01F] & 0x90) != 0x10 {
            return Err(EmuError::Assertion(format!(
                "{target} V2 dirty USB/SPI state at cold reset: F00B=0x{:02X} F01F=0x{:02X}",
                res.cpu.x[0xF00B], res.cpu.x[0xF01F]
            )));
        }
        if res.cpu.x[0xF051] != 0x00
            || res.cpu.x[0xF058] != 0x00
            || res.cpu.x[0x7F02] != 0x00
            || res.cpu.x[0x7F04] != 0x00
        {
            return Err(EmuError::Assertion(format!(
                "{target} V2 dirty XDATA state at cold reset: F051=0x{:02X} F058=0x{:02X} 7F02=0x{:02X} 7F04=0x{:02X}",
                res.cpu.x[0xF051], res.cpu.x[0xF058], res.cpu.x[0x7F02], res.cpu.x[0x7F04]
            )));
        }
        if (res.cpu.x[0xF581] & 0x01) != 0
            || (res.cpu.x[0xF58B] & 0x80) != 0
            || (res.cpu.x[0xF050] & 0x01) == 0
        {
            return Err(EmuError::Assertion(format!(
                "{target} V2 video/capture not quiesced at cold reset: F581=0x{:02X} F58B=0x{:02X} F050=0x{:02X}",
                res.cpu.x[0xF581], res.cpu.x[0xF58B], res.cpu.x[0xF050]
            )));
        }

        println!(
            "PASS Flash Test 4 ({target} V2 GET_INFO2=0x01 + recovery-only atomic cold reset): EA=0/IE=0->disc->quiesce->SPI_drain({drain_count}x)->F00B[1:0]=0->FF13=0->FF12=0->FF11=0->FFFF=1 (ic={trig_ic})"
        );
        return Ok(());
    }

    let idx_disc = tail
        .iter()
        .position(|e| e.kind == ColdResetEventKind::Dwc3Disconnect)
        .ok_or_else(|| {
            EmuError::Assertion(format!(
                "{target} missing dwc3_disconnect() in cold-reset sequence"
            ))
        })?;
    let idx_fe = tail
        .iter()
        .position(|e| {
            e.kind
                == ColdResetEventKind::SfrWrite {
                    addr: 0xFE,
                    val: 0x01,
                }
        })
        .ok_or_else(|| {
            EmuError::Assertion(format!(
                "{target} missing SFR 0xFE=1 in cold-reset sequence"
            ))
        })?;
    let idx_ea0 = tail[..idx_fe]
        .iter()
        .rposition(|e| e.kind == ColdResetEventKind::EaDisabled)
        .ok_or_else(|| EmuError::Assertion(format!("{target} missing EA=0 before SFR 0xFE=1")))?;
    if idx_ea0 >= idx_disc {
        return Err(EmuError::Assertion(format!(
            "{target} EA=0 ({idx_ea0}) must occur before dwc3_disconnect ({idx_disc}) and stay off"
        )));
    }
    if tail[idx_ea0 + 1..=idx_fe]
        .iter()
        .any(|e| e.kind == ColdResetEventKind::EaEnabled || e.ea)
    {
        return Err(EmuError::Assertion(format!(
            "{target} EA was re-enabled during atomic cold-reset teardown: {:?}",
            &tail[idx_ea0..=idx_fe]
        )));
    }

    let idx_pinmux = tail[idx_disc + 1..idx_fe]
        .iter()
        .position(|e| matches!(e.kind, ColdResetEventKind::PinMux(v) if (v & 0x10) != 0))
        .map(|i| idx_disc + 1 + i)
        .ok_or_else(|| {
            EmuError::Assertion(format!(
                "{target} missing PIN_MUX[4]=1 (spi_init) with EA=0 after dwc3_disconnect"
            ))
        })?;
    let idx_fc = tail[idx_pinmux + 1..idx_fe]
        .iter()
        .position(|e| {
            e.kind
                == ColdResetEventKind::SfrWrite {
                    addr: 0xFC,
                    val: 0x00,
                }
        })
        .map(|i| idx_pinmux + 1 + i)
        .ok_or_else(|| {
            EmuError::Assertion(format!(
                "{target} missing SFR 0xFC=0 after PIN_MUX[4]=1 in cold-reset sequence"
            ))
        })?;
    let idx_fa = tail[idx_fc + 1..idx_fe]
        .iter()
        .position(|e| {
            e.kind
                == ColdResetEventKind::SfrWrite {
                    addr: 0xFA,
                    val: 0x00,
                }
        })
        .map(|i| idx_fc + 1 + i)
        .ok_or_else(|| {
            EmuError::Assertion(format!(
                "{target} missing SFR 0xFA=0 after SFR 0xFC=0 in cold-reset sequence"
            ))
        })?;

    if tail[idx_fe].icount != tail[idx_fa].icount + 1 {
        return Err(EmuError::Assertion(format!(
            "{target} SFR 0xFA=0 (ic={}) and SFR 0xFE=1 (ic={}) must be back-to-back with 0 NOPs",
            tail[idx_fa].icount, tail[idx_fe].icount
        )));
    }

    for &idx in &[idx_ea0, idx_disc, idx_pinmux, idx_fc, idx_fa, idx_fe] {
        let ev = tail[idx];
        if ev.pc >= 0x8000 {
            return Err(EmuError::Assertion(format!(
                "{target} cold-reset event {:?} executed outside Bank 0 (pc=0x{:04X})",
                ev.kind, ev.pc
            )));
        }
        if idx >= idx_pinmux && (ev.pin_mux & 0x10) == 0 {
            return Err(EmuError::Assertion(format!(
                "{target} PIN_MUX[4] cleared during cold-reset event {:?} (pin_mux=0x{:02X})",
                ev.kind, ev.pin_mux
            )));
        }
        if idx >= idx_fa && ev.pc < 0x4000 {
            return Err(EmuError::Assertion(format!(
                "{target} cold-reset handoff {:?} executed inside low Mask ROM window (pc=0x{:04X})",
                ev.kind, ev.pc
            )));
        }
        if idx >= idx_fc && ev.bank != 0 {
            return Err(EmuError::Assertion(format!(
                "{target} cold-reset event {:?} executed with bank={} != 0",
                ev.kind, ev.bank
            )));
        }
    }

    if res.cpu.sfr[0xA8] != 0x00 {
        return Err(EmuError::Assertion(format!(
            "{target} IE=0x{:02X} != 0x00 at cold reset",
            res.cpu.sfr[0xA8]
        )));
    }
    if (res.cpu.sfr[0x88] & 0x50) != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} TCON=0x{:02X} still has TR0/TR1 active at cold reset",
            res.cpu.sfr[0x88]
        )));
    }
    if res.cpu.x[0xF21E] != 0x58 {
        return Err(EmuError::Assertion(format!(
            "{target} REG_USB_REENUM_F21E=0x{:02X} != 0x58 at cold reset",
            res.cpu.x[0xF21E]
        )));
    }
    if res.cpu.x[0xF051] != 0x00
        || res.cpu.x[0xF058] != 0x00
        || res.cpu.x[0x3F02] != 0x00
        || res.cpu.x[0x3F04] != 0x00
    {
        return Err(EmuError::Assertion(format!(
            "{target} dirty XDATA state at cold reset: F051=0x{:02X} F058=0x{:02X} 3F02=0x{:02X} 3F04=0x{:02X}",
            res.cpu.x[0xF051], res.cpu.x[0xF058], res.cpu.x[0x3F02], res.cpu.x[0x3F04]
        )));
    }
    if (res.cpu.x[0xF581] & 0x01) != 0
        || (res.cpu.x[0xF58B] & 0x80) != 0
        || (res.cpu.x[0xF050] & 0x01) == 0
    {
        return Err(EmuError::Assertion(format!(
            "{target} video/capture not quiesced at cold reset: F581=0x{:02X} F58B=0x{:02X} F050=0x{:02X}",
            res.cpu.x[0xF581], res.cpu.x[0xF58B], res.cpu.x[0xF050]
        )));
    }

    println!(
        "PASS Flash Test 4 ({target} V3 GET_INFO2=0x01 + recovery-only atomic cold reset): EA=0/IE=0->disc->F21E=0x58->quiesce->PIN_MUX[4]=1->B0->FC=0->FA=0->FE=1 (0-gap) in HOME (ic={trig_ic})"
    );
    Ok(())
}

fn sym_u16(syms: &BTreeMap<String, u32>, name: &str) -> Result<usize, EmuError> {
    syms.get(name)
        .map(|&v| (v & 0xFFFF) as usize)
        .ok_or_else(|| EmuError::Assertion(format!("missing symbol '{name}' in .map")))
}

fn test5_active_stream_fc_recovery(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    target: &str,
    spec: TargetSpec,
) -> Result<(), EmuError> {
    let v3 = spec.v3;
    let norm_wval: u16 = if v3 { 0x0301 } else { 0x0300 };
    let iso_ctl_addr: usize = if v3 { 0xF720 } else { 0xF120 };
    let aud_sblk_addr: usize = if v3 { 0xF700 } else { 0xF100 };

    let sig_addr = sym_u16(syms, "_signal_present")?;
    let vrun_addr = sym_u16(syms, "_video_running")?;
    let slive_addr = sym_u16(syms, "_stream_live")?;
    let alt_aud_addr = sym_u16(syms, "_alt_aud")?;

    let mut padded_f4 = vec![0u8; 4096];
    padded_f4[0] = 0x01;
    padded_f4[1] = 0xF4;

    let script = vec![
        HostStep::control_in("dev_norm0", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr0",
            [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("set_cfg0", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond(
            "wait_hdmi_lock",
            WaitCond::new(move |c, _m| c.x[sig_addr] == 1),
            10_000_000,
        ),
        HostStep::ep7_in(700_000),
        HostStep::hdmi_wait_cond(
            "wait_video_live",
            WaitCond::new(move |c, _m| {
                c.x[vrun_addr] == 1
                    && c.x[slive_addr] == 1
                    && c.x[iso_ctl_addr] == 0x89
                    && (c.x[0xF04C] & 0x01) == 0x01
                    && (c.x[0xF007] & 0x03) != 0
            }),
            10_000_000,
        ),
        HostStep::control_in("uac_alt_on", set_if_req(3, 1)),
        HostStep::ep5_nrdy(0x1000, 0),
        HostStep::hdmi_wait_cond(
            "wait_audio_live",
            WaitCond::new(move |c, _m| {
                c.x[alt_aud_addr] == 1
                    && c.x[aud_sblk_addr] == 0x05
                    && c.x[0xD09D] == 0
                    && (c.x[0xF0B0] & 0x04) == 0
                    && (!v3 || (c.x[0xF0B0] & 0x01) == 0x01)
            }),
            5_000_000,
        ),
        HostStep::snapshot("streaming_active"),
        // Report-3 IN must STALL while UVC video is active because DMA_HID_BULK_IN aliases DMA_VIDEO_A.
        hid_set_step(
            "e7_live_arm",
            norm_wval,
            spec.norm_hid_if,
            &cmd_pkt(v3, [0xE7, 0x00, 0x02, 0x00, 0x00, 0x0F, 0xFF, 0]),
        ),
        HostStep::control_in("r3_live_stall", hid_get(0x0303, spec.norm_hid_if, 4096)),
        hid_set_step(
            "fd_live_disarm",
            norm_wval,
            spec.norm_hid_if,
            &cmd_pkt(v3, [0xFD, 0, 0, 0, 0, 0, 0, 0]),
        ),
        hid_set_step(
            "fc_enter_live",
            norm_wval,
            spec.norm_hid_if,
            &cmd_pkt(v3, [0xFC, 0x01, 0, 0, 0, 0, 0, 0]),
        ),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev_rec", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_rec",
            [0x00, 0x05, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("cfg_rec", gd(2, 0, 64, 0)),
        HostStep::control_in(
            "set_cfg_rec",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        hid_set_step("s_f4_rec", 0x0301, 0, &[1, 0xF4, 0, 0, 0, 0, 0, 0, 0]),
        HostStep::control_in("g_f4_rec", hid_get(0x0301, 0, 9)),
        HostStep::snapshot("in_recovery"),
        hid_set_step("fc_exit0", 0x0301, 0, &[1, 0xFC, 0x00, 0, 0, 0, 0, 0, 0]),
        HostStep::wait_reenum(3),
        HostStep::control_in("dev_norm1", gd(1, 0, 18, 0)),
    ];

    let res = run_flash_profile(
        code,
        flash_bytes,
        script,
        v3,
        spec.reenum_addr,
        4,
        0xFF,
        80_000_000,
    )?;

    assert_stall(&res, "r3_live_stall", target)?;
    let snap_live = res.snapshot("streaming_active")?;
    let ic_stream = snap_live.ic;
    if snap_live.x[vrun_addr] != 1
        || snap_live.x[slive_addr] != 1
        || snap_live.x[iso_ctl_addr] != 0x89
        || (snap_live.x[0xF04C] & 0x01) != 0x01
        || (snap_live.x[0xF007] & 0x03) == 0
        || !snap_live.ep7_xfer_active
    {
        return Err(EmuError::Assertion(format!(
            "{target} video stream not active before 0xFC 0x01: vrun={} slive={} iso_ctl=0x{:02X} f04c=0x{:02X} f007=0x{:02X} ep7_active={}",
            snap_live.x[vrun_addr],
            snap_live.x[slive_addr],
            snap_live.x[iso_ctl_addr],
            snap_live.x[0xF04C],
            snap_live.x[0xF007],
            snap_live.ep7_xfer_active
        )));
    }
    if snap_live.x[alt_aud_addr] != 1
        || snap_live.x[aud_sblk_addr] != 0x05
        || snap_live.x[0xD09D] != 0
        || (snap_live.x[0xF0B0] & 0x04) != 0
        || (v3 && (snap_live.x[0xF0B0] & 0x01) != 0x01)
    {
        return Err(EmuError::Assertion(format!(
            "{target} audio stream not active before 0xFC 0x01: alt={} aud_sblk=0x{:02X} mute=0x{:02X} f0b0=0x{:02X}",
            snap_live.x[alt_aud_addr],
            snap_live.x[aud_sblk_addr],
            snap_live.x[0xD09D],
            snap_live.x[0xF0B0]
        )));
    }
    if !res
        .model
        .ep5_cmds
        .iter()
        .any(|c| c.ic < ic_stream && c.op == 6 && c.status == 0)
    {
        return Err(EmuError::Assertion(format!(
            "{target} missing EP5 STARTTRANSFER before 0xFC 0x01"
        )));
    }

    let disc = *res.model.disconnect_snapshots.first().ok_or_else(|| {
        EmuError::Assertion(format!(
            "{target} missing DCTL.RUN_STOP=0 disconnect snapshot"
        ))
    })?;
    if disc.icount <= ic_stream {
        return Err(EmuError::Assertion(format!(
            "{target} disconnect ic={} did not occur after streaming_active ic={ic_stream}",
            disc.icount
        )));
    }
    if disc.iso_ctl != 0x80 || disc.iso_pkt != 0x80 || disc.sblk_fifo_dirty {
        return Err(EmuError::Assertion(format!(
            "{target} video USB streamer still active at DCTL.RUN_STOP=0: iso_ctl=0x{:02X} iso_pkt=0x{:02X} dirty={}",
            disc.iso_ctl, disc.iso_pkt, disc.sblk_fifo_dirty
        )));
    }
    if disc.aud_sblk_ctl != 0x00 {
        return Err(EmuError::Assertion(format!(
            "{target} audio USB streamer still active at DCTL.RUN_STOP=0: aud_sblk_ctl=0x{:02X}",
            disc.aud_sblk_ctl
        )));
    }
    let cap_ctl_mask = if v3 { 0xF3 } else { 0x03 };
    if (disc.cap_path & 0x01) != 0 || (disc.cap_ctl & cap_ctl_mask) != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} video capture path still active at DCTL.RUN_STOP=0: f04c=0x{:02X} f007=0x{:02X}",
            disc.cap_path, disc.cap_ctl
        )));
    }
    if disc.uac_mute != 1 || (disc.aud_ctrl & 0x04) == 0 || (v3 && (disc.aud_ctrl & 0x01) != 0) {
        return Err(EmuError::Assertion(format!(
            "{target} hardware audio not muted/stopped at DCTL.RUN_STOP=0: uac_mute=0x{:02X} f0b0=0x{:02X}",
            disc.uac_mute, disc.aud_ctrl
        )));
    }
    if disc.ep7_xfer_active || (disc.dalepena & ((1 << 5) | (1 << 7) | (1 << 9))) != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} active DWC3 endpoints not disabled before DCTL.RUN_STOP=0: ep7_active={} dalepena=0x{:08X}",
            disc.ep7_xfer_active, disc.dalepena
        )));
    }
    if (disc.gevntcount & 0xFFFC) != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} DWC3 event ring not drained before DCTL.RUN_STOP=0: gevntcount=0x{:08X}",
            disc.gevntcount
        )));
    }

    let ep7_end_ic = res
        .model
        .ep7_cmds
        .iter()
        .find(|c| c.ic > ic_stream && c.ic < disc.icount && c.op == 8)
        .map(|c| c.ic)
        .ok_or_else(|| {
            EmuError::Assertion(format!(
                "{target} missing EP7 ENDTRANSFER between streaming_active and DCTL.RUN_STOP=0"
            ))
        })?;
    let ep5_end_ic = res
        .model
        .ep5_cmds
        .iter()
        .find(|c| c.ic > ic_stream && c.ic < disc.icount && c.op == 8)
        .map(|c| c.ic)
        .ok_or_else(|| {
            EmuError::Assertion(format!(
                "{target} missing EP5 ENDTRANSFER between streaming_active and DCTL.RUN_STOP=0"
            ))
        })?;

    let dev_rec = res.first_bytes("dev_rec")?;
    let (rec_vid, rec_pid) = (r16(dev_rec, 8), r16(dev_rec, 10));
    if (rec_vid, rec_pid) != (0x345F, 0x0001) {
        return Err(EmuError::Assertion(format!(
            "{target} dev_rec VID:PID={rec_vid:04X}:{rec_pid:04X}, want 345F:0001"
        )));
    }
    if res.first_bytes("cfg_rec")? != CFG_DESC_RECOVERY_SS {
        return Err(EmuError::Assertion(format!(
            "{target} recovery cfg descriptor mismatch after active-stream 0xFC 0x01"
        )));
    }
    let exp_f4: [u8; 9] = if v3 {
        [0x01, 0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00]
    } else {
        [0x01, 0xF4, 0xF4, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00]
    };
    if res.first_bytes("g_f4_rec")? != exp_f4 {
        return Err(EmuError::Assertion(format!(
            "{target} 0xF4 in recovery mode failed after active-stream 0xFC 0x01"
        )));
    }
    let snap_rec = res.snapshot("in_recovery")?;
    if snap_rec.x[vrun_addr] != 0 || snap_rec.x[slive_addr] != 0 || snap_rec.x[alt_aud_addr] != 0 {
        return Err(EmuError::Assertion(format!(
            "{target} stream state not reset in recovery: vrun={} slive={} alt_aud={}",
            snap_rec.x[vrun_addr], snap_rec.x[slive_addr], snap_rec.x[alt_aud_addr]
        )));
    }
    let dev_norm1 = res.first_bytes("dev_norm1")?;
    let (norm_vid, norm_pid) = (r16(dev_norm1, 8), r16(dev_norm1, 10));
    if (norm_vid, norm_pid) != (0x345F, spec.pid) {
        return Err(EmuError::Assertion(format!(
            "{target} dev_norm1 VID:PID={norm_vid:04X}:{norm_pid:04X}, want 345F:{:04X}",
            spec.pid
        )));
    }

    println!(
        "PASS Flash Test 5 ({target} active UVC+UAC stream -> 0xFC 0x01 -> 345f:0001): EP5/EP7 ENDTRANSFER ({ep5_end_ic}/{ep7_end_ic}) + video_path_stop + streamers parked < RUN_STOP=0 ({}), 0 DWC3 violations",
        disc.icount
    );
    Ok(())
}

fn test6_boot_loop_recovery_guard(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    spec: TargetSpec,
) -> Result<(), EmuError> {
    let v3 = spec.v3;
    let guard_addr = usize::from(spec.reenum_addr) + 2;
    let boot_with_seed = |seed: Option<[u8; 6]>| -> Result<ProfileResult, EmuError> {
        let mut cfg = if v3 {
            ChipModelConfig::v3(4)
        } else {
            ChipModelConfig::v2(4)
        };
        cfg.reenum_flag_addr = Some(spec.reenum_addr);
        let opts = ProfileOptions {
            cfg,
            max_insns: Some(25_000_000),
            poison_xram: true,
            check_invariants: true,
            check_forbidden_spi: false,
            check_pin_mux: false,
            check_canaries: true,
            check_dwc3_protocol: true,
            done_grace_insns: 15_000,
            x3f02_canary: v3,
            audit_ea0_and_banks: false,
            bank_shadow_addr: None,
            max_ea0_limit: None,
            wait_for_idle_ring: true,
        };
        let script = vec![
            HostStep::control_in("dev", gd(1, 0, 18, 0)),
            HostStep::control_in("set_addr", [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00]),
            HostStep::control_in("cfg", gd(2, 0, 64, 0)),
        ];
        run_profile_with_hook(code, flash_bytes, script, opts, move |cpu, _model| {
            if let Some(bytes) = seed {
                cpu.x[guard_addr..guard_addr + 6].copy_from_slice(&bytes);
            }
        })
    };

    // 1. Cold boot (poisoned 0xA5 XRAM): boots normal mode, stamps BGRD with strikes=1.
    let res1 = boot_with_seed(None)?;
    let d1 = res1.first_bytes("dev")?;
    if (r16(d1, 8), r16(d1, 10)) != (0x345F, spec.pid) {
        return Err(EmuError::Assertion(format!(
            "{target} cold boot VID:PID={:04X}:{:04X}, want 345F:{:04X}",
            r16(d1, 8),
            r16(d1, 10),
            spec.pid
        )));
    }
    let g1: [u8; 6] = res1.cpu.x[guard_addr..guard_addr + 6]
        .try_into()
        .expect("6-byte boot guard");
    if g1 != [b'B', b'G', b'R', b'D', 1, 1 ^ 0xA5] {
        return Err(EmuError::Assertion(format!(
            "{target} cold boot guard={g1:02X?}, want BGRD strikes=1"
        )));
    }

    // 2. First warm crash reset (strikes=1 preserved): still boots normal, increments strikes=2.
    let res2 = boot_with_seed(Some(g1))?;
    let d2 = res2.first_bytes("dev")?;
    if (r16(d2, 8), r16(d2, 10)) != (0x345F, spec.pid) {
        return Err(EmuError::Assertion(format!(
            "{target} warm boot #2 VID:PID={:04X}:{:04X}, want 345F:{:04X}",
            r16(d2, 8),
            r16(d2, 10),
            spec.pid
        )));
    }
    let g2: [u8; 6] = res2.cpu.x[guard_addr..guard_addr + 6]
        .try_into()
        .expect("6-byte boot guard");
    if g2 != [b'B', b'G', b'R', b'D', 2, 2 ^ 0xA5] {
        return Err(EmuError::Assertion(format!(
            "{target} warm boot #2 guard={g2:02X?}, want BGRD strikes=2"
        )));
    }

    // 3. Second consecutive warm crash reset (strikes=2 preserved): auto-enters 345f:0001 recovery
    //    and disarms strikes=0 so subsequent boots start clean.
    let res3 = boot_with_seed(Some(g2))?;
    let d3 = res3.first_bytes("dev")?;
    if (r16(d3, 8), r16(d3, 10)) != (0x345F, 0x0001) {
        return Err(EmuError::Assertion(format!(
            "{target} boot-loop guard did not enter 345f:0001 recovery: got {:04X}:{:04X}",
            r16(d3, 8),
            r16(d3, 10)
        )));
    }
    if res3.first_bytes("cfg")? != CFG_DESC_RECOVERY_SS {
        return Err(EmuError::Assertion(format!(
            "{target} boot-loop guard recovery cfg descriptor mismatch"
        )));
    }

    // Verify High-Speed recovery config descriptor (34 B, EP 0x84 without SS Companion),
    // EP9 configuration without STARTTRANSFER, and HS 64 B exact-MPS short EP0 IN ZLP.
    let mut hs_cfg = if v3 {
        ChipModelConfig::v3(0)
    } else {
        ChipModelConfig::v2(0)
    };
    hs_cfg.reenum_flag_addr = Some(spec.reenum_addr);
    let hs_opts = ProfileOptions {
        cfg: hs_cfg,
        max_insns: Some(25_000_000),
        poison_xram: true,
        check_invariants: true,
        check_forbidden_spi: false,
        check_pin_mux: false,
        check_canaries: true,
        check_dwc3_protocol: true,
        done_grace_insns: 15_000,
        x3f02_canary: v3,
        audit_ea0_and_banks: false,
        bank_shadow_addr: None,
        max_ea0_limit: None,
        wait_for_idle_ring: true,
    };
    let hs_script = vec![
        HostStep::control_in("dev_hs_rec", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_hs_rec",
            [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("cfg_hs_rec", gd(2, 0, 64, 0)),
        HostStep::control_in(
            "set_cfg_hs_rec",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        hid_set_step(
            "e7_zlp_hs_arm",
            0x0301,
            0,
            &[1, 0xE7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3F, 0],
        ),
        HostStep::control_in("bulk_r_zlp_hs", hid_get(0x0303, 0, 4096)),
    ];
    let hs_res = run_profile_with_hook(code, flash_bytes, hs_script, hs_opts, move |cpu, _m| {
        cpu.x[guard_addr..guard_addr + 6].copy_from_slice(&g2);
    })?;
    if hs_res.first_bytes("cfg_hs_rec")? != CFG_DESC_RECOVERY_HS {
        return Err(EmuError::Assertion(format!(
            "{target} HS recovery cfg descriptor mismatch (got {} B)",
            hs_res.first_bytes("cfg_hs_rec")?.len()
        )));
    }
    if hs_res.first_bytes("bulk_r_zlp_hs")?.len() != 64
        || !hs_res
            .model
            .ep0_in_zlp_steps
            .iter()
            .any(|s| s == "bulk_r_zlp_hs")
    {
        return Err(EmuError::Assertion(format!(
            "{target} HS exact-MPS 64B EP0 IN ZLP failed: len={}, zlps={:?}",
            hs_res.first_bytes("bulk_r_zlp_hs")?.len(),
            hs_res.model.ep0_in_zlp_steps
        )));
    }
    if !hs_res
        .model
        .ep9_cmds
        .iter()
        .any(|c| c.op == 1 && ((c.par1 >> 16) & 0xFF) == 7)
        || hs_res.model.ep9_cmds.iter().any(|c| c.op == 6 || c.op == 7)
        || (hs_res.model.rega_c720_dalepena & (1 << 9)) == 0
    {
        return Err(EmuError::Assertion(format!(
            "{target} HS recovery EP9 must be configured without STARTTRANSFER"
        )));
    }
    let g3: [u8; 6] = res3.cpu.x[guard_addr..guard_addr + 6]
        .try_into()
        .expect("6-byte boot guard");
    if g3 != [b'B', b'G', b'R', b'D', 0, 0xA5] {
        return Err(EmuError::Assertion(format!(
            "{target} boot-loop recovery guard={g3:02X?}, want BGRD strikes=0"
        )));
    }

    // 4. Healthy/disarmed warm reset (strikes=0 preserved): boots normal mode with strikes=1.
    let res4 = boot_with_seed(Some(g3))?;
    let d4 = res4.first_bytes("dev")?;
    if (r16(d4, 8), r16(d4, 10)) != (0x345F, spec.pid) {
        return Err(EmuError::Assertion(format!(
            "{target} post-healthy boot VID:PID={:04X}:{:04X}, want 345F:{:04X}",
            r16(d4, 8),
            r16(d4, 10),
            spec.pid
        )));
    }

    println!(
        "PASS Flash Test 6 ({target} warm-XRAM boot-loop guard @ 0x{guard_addr:04X}): cold->strikes=1 -> warm#1->strikes=2 -> warm#2->345f:0001 recovery (strikes=0) -> normal"
    );
    Ok(())
}

fn test7_nvs_preserved_across_fw_erase(
    code: &[u8],
    flash_bytes: &[u8],
    target: &str,
    spec: TargetSpec,
) -> Result<(), EmuError> {
    let v3 = spec.v3;
    let hid_if = spec.norm_hid_if;
    let norm_wval: u16 = if v3 { 0x0301 } else { 0x0300 };
    let nvs_base = if v3 { V3_NVS_OFFSET } else { V2_NVS_OFFSET };

    let mut flash = flash_bytes.to_vec();
    flash[nvs_base..nvs_base + NVS_PAIR_LEN].fill(0xFF);
    let mut rec = [0u8; 32];
    rec[0] = b'N';
    rec[1] = b'V';
    rec[2] = 1;
    rec[3] = 0x01;
    rec[4..8].copy_from_slice(&1u32.to_le_bytes());
    let policy: [u8; 13] = [1, 2, 1, 3, 1, 0, 1, 66, 44, 58, 42, 0, 1];
    rec[8..21].copy_from_slice(&policy);
    let crc = crc16_ccitt_false(&rec[..30]);
    rec[30..32].copy_from_slice(&crc.to_le_bytes());
    flash[nvs_base..nvs_base + 32].copy_from_slice(&rec);

    let norm_cfg_set = |name: &str, p8: [u8; 8]| -> HostStep {
        hid_set_step(name, norm_wval, hid_if, &cmd_pkt(v3, p8))
    };
    let norm_cfg_get = |name: &str| -> HostStep {
        HostStep::control_in(name, hid_get(norm_wval, hid_if, if v3 { 9 } else { 8 }))
    };
    let norm_spi_set = |name: &str, p8: [u8; 8]| -> HostStep {
        hid_set_step(name, 0x0301, hid_if, &cmd_pkt(v3, p8))
    };
    let rec_set =
        |name: &str, p8: [u8; 8]| -> HostStep { hid_set_step(name, 0x0301, 0, &cmd_pkt(true, p8)) };

    let mut padded_f4 = vec![0u8; 4096];
    padded_f4[0] = 0x01;
    padded_f4[1] = 0xF4;

    let script = vec![
        HostStep::control_in("dev0", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr0",
            [0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("set_cfg0", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        norm_cfg_set("info0_s", [0xA0, 0x00, 0, 0, 0, 0, 0, 0]),
        norm_cfg_get("info0_g"),
        norm_spi_set("stall_34", [0x34, 0x00, 0x10, 0x00, 0x11, 0x22, 0x33, 0x44]),
        norm_spi_set("stall_f6", [0xF6, 0x00, 0x10, 0x00, 0x5A, 0, 0, 0]),
        norm_spi_set("stall_fb", [0xFB, 0x00, 0x10, 0x00, 0, 0, 0, 0]),
        norm_spi_set("stall_fe", [0xFE, 0, 0, 0, 0, 0, 0, 0]),
        norm_spi_set("stall_ff", [0xFF, 0, 0, 0, 0, 0, 0, 0]),
        norm_cfg_set("fc_enter", [0xFC, 0x01, 0, 0, 0, 0, 0, 0]),
        HostStep::wait_reenum(2),
        HostStep::control_in("dev_rec", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr_rec",
            [0x00, 0x05, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in(
            "set_cfg_rec",
            [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        rec_set("s_fe", [0xFE, 0, 0, 0, 0, 0, 0, 0]),
        rec_set("fc_exit", [0xFC, 0x00, 0, 0, 0, 0, 0, 0]),
        HostStep::wait_reenum(3),
        HostStep::control_in("dev1", gd(1, 0, 18, 0)),
        HostStep::control_in(
            "set_addr1",
            [0x00, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        norm_cfg_set("info1_s", [0xA0, 0x00, 0, 0, 0, 0, 0, 0]),
        norm_cfg_get("info1_g"),
        norm_cfg_set("live0_s", [0xA0, 0x01, 0, 0, 0, 0, 0, 0]),
        norm_cfg_get("live0_g"),
        norm_cfg_set("live7_s", [0xA0, 0x01, 7, 0, 0, 0, 0, 0]),
        norm_cfg_get("live7_g"),
        norm_cfg_set("live19_s", [0xA0, 0x01, 19, 0, 0, 0, 0, 0]),
        norm_cfg_get("live19_g"),
    ];

    let res = run_flash_profile(
        code,
        &flash,
        script,
        v3,
        spec.reenum_addr,
        4,
        0xFF,
        100_000_000,
    )?;

    for k in ["stall_34", "stall_f6", "stall_fb", "stall_fe", "stall_ff"] {
        assert_stall(&res, k, target)?;
    }

    let info0 = unwrap_hid_reply(res.first_bytes("info0_g")?, v3, "info0")?;
    let info1 = unwrap_hid_reply(res.first_bytes("info1_g")?, v3, "info1")?;
    if info0[5] != 4 || info1[5] != 4 {
        return Err(EmuError::Assertion(format!(
            "{target} NVS cfg_source across 0xFE/reenum mismatch: before={} after={} (want 4)",
            info0[5], info1[5]
        )));
    }
    let live0 = unwrap_hid_reply(res.first_bytes("live0_g")?, v3, "live0")?;
    let live7 = unwrap_hid_reply(res.first_bytes("live7_g")?, v3, "live7")?;
    let live19 = unwrap_hid_reply(res.first_bytes("live19_g")?, v3, "live19")?;
    if live0[3..7] != [1, 2, 1, 3]
        || live7[3..7] != [66, 44, 58, 42]
        || [live19[3], live19[4]] != [0, 1]
    {
        return Err(EmuError::Assertion(format!(
            "{target} NVS payload mismatch after 0xFE + 0xFC 0x00: {:02X?} / {:02X?} / {:02X?}",
            live0, live7, live19
        )));
    }

    let exp_se = if v3 { 25 } else { 16 };
    if res.model.ce_count != 0 || res.model.se_count != exp_se {
        return Err(EmuError::Assertion(format!(
            "{target} Test 7 0xFE counts mismatch: ce={} se={} (want 0/{exp_se})",
            res.model.ce_count, res.model.se_count
        )));
    }
    if res.model.flash[nvs_base..nvs_base + NVS_PAIR_LEN]
        != flash[nvs_base..nvs_base + NVS_PAIR_LEN]
    {
        return Err(EmuError::Assertion(format!(
            "{target} 0xFE corrupted NVS sector pair @ 0x{nvs_base:05X}"
        )));
    }

    println!(
        "PASS Flash Test 7 ({target} NVS preservation across 0xFE + normal SPI STALLs + 0xFC exit): src=4->4, 5x STALL=OK, NVS @ 0x{nvs_base:05X} intact"
    );
    Ok(())
}

pub fn run(args: &FlashArgs) -> Result<(), EmuError> {
    let spec = target_spec(&args.target)?;
    if args.v3 != spec.v3 {
        return Err(EmuError::Assertion(format!(
            "--v3 mismatch for target {}",
            args.target
        )));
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
    let mut spec = spec;
    if spec.v3 && syms.contains_key("_alt_aud_out") {
        spec.norm_hid_if = 5;
        spec.norm_num_if = 6;
    }
    let flash_bytes = make_seed_flash(&bin_bytes, spec.v3);

    test1_p21_boot_normal(&code, &flash_bytes, &args.target, spec)?;
    test2_ms213x_flash_normal(&code, &flash_bytes, &args.target, spec)?;
    test3_fc_hid_only_bulk_and_exit(&code, &flash_bytes, &args.target, spec)?;
    test4_cold_reset_gating_and_sequence(&code, &flash_bytes, &syms, &args.target, spec)?;
    test5_active_stream_fc_recovery(&code, &flash_bytes, &syms, &args.target, spec)?;
    test6_boot_loop_recovery_guard(&code, &flash_bytes, &args.target, spec)?;
    test7_nvs_preserved_across_fw_erase(&code, &flash_bytes, &args.target, spec)?;
    println!("ALL FLASH CHECKS PASSED ({})", args.target);
    Ok(())
}
