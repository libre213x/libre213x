// SPDX-License-Identifier: GPL-2.0-only

//! Static binary, `.map`, `.mem`, `.asm`, MSCF, EDID, and `3C C3` container verification.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::Args;
use ms213xtool::proto::cfg::{
    MSCF_BLOB_LEN, MSCF_EDID_LEN, MSCF_MAGIC, MSCF_POLICY_OFFSET, MSCF_SCHEMA_VER, TARGET_MS2130,
    TARGET_MS2130S, TARGET_MS2131, TARGET_MS2131S, V3_BANK0_MIRROR_DST, V3_COMMON_MIRROR_SRC,
    V3_HOME_END, V3_MIRROR_LEN, crc16_ccitt_false,
};
use ms213xtool::proto::edid::{EDID_HEADER, block_checksum_valid};
use ms213xtool::proto::image::{
    ContainerKind, HEADER_LEN, OSD_BYTE_LEN, OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END,
    V2_MAX_CODE_LEN, V3_BANKED_CODE_LEN, V3_TRAILER_END, extract_image_edids, parse_image,
    roundtrip_verify,
};

use crate::fwtool::FwtoolError;
use crate::fwtool::map::{parse_map_areas, parse_map_symbols, parse_mem_free_stack};

fn find_in_path(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
        #[cfg(windows)]
        {
            let cand_exe = dir.join(format!("{name}.exe"));
            if cand_exe.is_file() {
                return Some(cand_exe);
            }
        }
    }
    None
}

/// CLI arguments for `ms213x-fwtool check-static`.
#[derive(Debug, Clone, Args)]
pub struct CheckStaticArgs {
    /// Verify a banked V3/V3b build (`CODE MAP BIN` instead of `RAW MAP MEM BIN`).
    #[arg(long)]
    pub v3: bool,
    /// Optional filename prefix filtering `.asm`/`.rst` files in the build directory.
    #[arg(long)]
    pub asm_prefix: Option<String>,
    /// Allow `__reentrant` / `_bp` software-stack frames (forbidden by default).
    #[arg(long)]
    pub allow_reentrant: bool,
    /// Minimum required free IDATA stack bytes (default: 80).
    #[arg(long, default_value_t = MIN_FREE_STACK_BYTES)]
    pub min_free_stack: usize,
    /// Positional artifact paths: V2 `[RAW, MAP, MEM, BIN]` or V3 `[CODE, MAP, BIN]`.
    pub paths: Vec<PathBuf>,
}

/// MCS-51 instruction byte length table for opcodes `0x00..=0xFF`.
pub const INSN_LEN: [u8; 256] = [
    1, 2, 3, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 2, 3, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    3, 2, 1, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 2, 1, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 3, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 3, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 3, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 2, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 1, 1, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 2, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
    2, 2, 2, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 3, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2,
    1, 2, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
];

const FORBIDDEN_SYMBOLS: &[&str] = &[
    "crtpagesfr",
    "crtxinit",
    "crtxclear",
    "crtxstack",
    "crtbank",
    "__XPAGE",
    "_gptrget",
    "_gptrgetc",
    "_gptrput",
    "sdcc_atomic_exchange",
];
const FORBIDDEN_USB_ISR_NVS_CALLS: &[&str] = &[
    "_spi_erase_4k_only",
    "_nvs_do_save",
    "_nvs_do_reset",
    "_nvs_boot_load",
    "_nvs_poll",
];
const FORBIDDEN_CFG_HID_SPI_CALLS: &[&str] = &[
    "_spi_write_cur",
    "_spi_erase_sector_cur",
    "_spi_erase_4k_only",
    "_spi_erase_fw_region",
    "_spi_read_cur",
    "_spi_flash_size_bytes",
    "_nvs_do_save",
    "_nvs_do_reset",
    "_nvs_boot_load",
    "_nvs_poll",
];

const ISR_BASE_MODULES: &[&str] = &[
    "irq", "sfr_win", "spi", "dwc3", "usb", "usb_desc", "cfg_blob", "cfg", "hid", "uvc", "uac",
];
const ISR_V3_EXTRA_MODULES: &[&str] = &["testgen_isr", "testgen_isr_asm"];

// Audited EA=0 / boot / teardown / SPI-mutex boundary primitives where main-loop
// traversal stops instead of descending into internal ISR-module helpers.
// Non-reentrant helpers such as _cfg_init, _tx_cap_pat_xlat, _uvc_want_stream,
// and all reg_ops functions must NEVER be added here.
const MAIN_ISR_BOUNDARY_CALLS: &[&str] = &[
    "_cfg_reload_defaults",
    "_cfg_reset_ram_live",
    "_cfg_tx_ctrl_load_defaults",
    "_cfg_mixer_load_defaults",
    "_dwc3_init",
    "_dwc3_disconnect",
    "_dwc3_read32",
    "_dwc3_write32",
    "_dwc3_dctl_clr",
    "_dwc3_disable_all_eps",
    "_dwc3_audio_in_disable",
    "_dwc3_video_in_disable",
    "_dwc3_hid_in_disable",
    "_dwc3_audio_in_start",
    "_dwc3_audio_in_enable",
    "_hid_init",
    "_hid_reset_xfer",
    "_testgen_isr_reset",
    "_uac_on_reset",
    "_uvc_init",
    "_uvc_on_reset",
    "_vs_load_defaults",
    "_uvc_stream_start",
    "_uvc_stream_stop_ep7",
    "_uvc_stream_arm_hw",
    "_spi_init",
    "_spi_ensure_ready",
    "_spi_set_addr24",
    "_spi_xfer_byte",
    "_spi_cmd_addr",
    "_spi_erase_cmd_wait",
    "_spi_read_cur",
    "_spi_write_cur",
    "_spi_erase_fw_region",
    "_spi_flash_size_bytes",
];

const BANKED_BRANCH_STOP_OPS: &[&str] = &[
    "sjmp", "jc", "jnc", "jz", "jnz", "jb", "jnb", "jbc", "cjne", "djnz", "ret", "reti",
];

const EXPECTED_VECTORS: &[(usize, &str)] = &[
    (0x0003, "_usb_isr"),
    (0x000B, "_timer0_isr"),
    (0x0013, "_int1_isr"),
    (0x001B, "_fps_lock_irq"),
];

const XU_GUID: &[u8] = b"MS213XCFGXU00001";
const V2_COLD_RST_MIN: u32 = 0xFB00;
const V2_COLD_RST_ADDR: u32 = 0xFBE6;
const MAX_BSEG_BITS: u32 = 0x10;
const MAX_BSEG_BYTES: u32 = 2;
const MIN_FREE_STACK_BYTES: usize = 80;
const REENTRANT_OPTS: &[&str] = &[
    "--stack-auto",
    "--int-long-reent",
    "--float-reent",
    "--xstack",
];
const REENTRANT_MAP_SYMS: &[&str] = &["_bp", "_spx"];

#[derive(Debug, Clone, Copy)]
struct MscfSummary {
    offset: usize,
    target_id: u8,
    cap_flags: u8,
    edid_addr: usize,
    crc16: u16,
}

fn check_err(msg: impl Into<String>) -> FwtoolError {
    FwtoolError::Check(msg.into())
}

fn check_bseg(
    syms: &BTreeMap<String, u32>,
    areas: &BTreeMap<String, (u32, u32)>,
) -> Result<(u32, u32), FwtoolError> {
    let l_bseg = syms
        .get("l_BSEG")
        .copied()
        .unwrap_or_else(|| areas.get("BSEG").map_or(0, |a| a.1));
    if l_bseg > MAX_BSEG_BITS {
        return Err(check_err(format!(
            "l_BSEG 0x{l_bseg:X} ({l_bseg} bits) exceeds 0x{MAX_BSEG_BITS:X} (16-bit) limit"
        )));
    }
    let l_bseg_bytes = syms
        .get("l_BSEG_BYTES")
        .copied()
        .unwrap_or_else(|| areas.get("BSEG_BYTES").map_or(0, |a| a.1));
    if l_bseg_bytes > MAX_BSEG_BYTES {
        return Err(check_err(format!(
            "l_BSEG_BYTES {l_bseg_bytes} B exceeds {MAX_BSEG_BYTES} B limit"
        )));
    }
    Ok((l_bseg, l_bseg_bytes))
}

fn check_v2_cold_rst(
    syms: &BTreeMap<String, u32>,
    areas: &BTreeMap<String, (u32, u32)>,
) -> Result<(u32, u32, u32), FwtoolError> {
    let &(cold_start, cold_len) = areas
        .get("COLD_RST")
        .ok_or_else(|| check_err("V2 COLD_RST area missing from .map"))?;
    if cold_len == 0 {
        return Err(check_err("V2 COLD_RST area is empty"));
    }
    let cold_end = cold_start + cold_len;
    if cold_start < V2_COLD_RST_MIN {
        return Err(check_err(format!(
            "V2 COLD_RST at 0x{cold_start:04X} is below 0x{V2_COLD_RST_MIN:04X} (overlaps V2 Mask ROM)"
        )));
    }
    if cold_start != V2_COLD_RST_ADDR {
        return Err(check_err(format!(
            "V2 COLD_RST at 0x{cold_start:04X}, expected pinned 0x{V2_COLD_RST_ADDR:04X}"
        )));
    }
    if cold_end > V2_MAX_CODE_LEN as u32 {
        return Err(check_err(format!(
            "V2 COLD_RST end 0x{cold_end:04X} exceeds 0x{V2_MAX_CODE_LEN:04X} limit"
        )));
    }
    let &handoff = syms
        .get("_crt_cold_reset_handoff")
        .ok_or_else(|| check_err("V2 _crt_cold_reset_handoff symbol missing from .map"))?;
    if handoff != cold_start {
        return Err(check_err(format!(
            "V2 _crt_cold_reset_handoff at 0x{handoff:04X} != COLD_RST start 0x{cold_start:04X}"
        )));
    }

    let mut body_end = 0u32;
    for area_name in [
        "HOME", "GSINIT0", "GSINIT1", "GSINIT2", "GSINIT3", "GSINIT4", "GSINIT5", "GSINIT",
        "GSFINAL", "CSEG", "CONST", "XINIT",
    ] {
        if let Some(&(lo, ln)) = areas.get(area_name) {
            if ln > 0 {
                let end = lo + ln;
                if end > cold_start {
                    return Err(check_err(format!(
                        "V2 area {area_name} end 0x{end:04X} overlaps COLD_RST at 0x{cold_start:04X}"
                    )));
                }
                if end > body_end {
                    body_end = end;
                }
            }
        }
    }

    Ok((cold_start, cold_end, cold_start - body_end))
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, FwtoolError> {
    fs::read(path).map_err(|source| FwtoolError::IoPath {
        path: path.to_path_buf(),
        source,
    })
}

fn read_text(path: &Path) -> Result<String, FwtoolError> {
    fs::read_to_string(path).map_err(|source| FwtoolError::IoPath {
        path: path.to_path_buf(),
        source,
    })
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn check_mscf(
    code: &[u8],
    bin_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    v3: bool,
) -> Result<MscfSummary, FwtoolError> {
    if crc16_ccitt_false(b"123456789") != 0x29B1 {
        return Err(check_err("CRC-16/CCITT-FALSE self-test failed"));
    }

    for req in ["_ms_cfg_default", "_fallback_edid", "_cfg_hid_cmd"] {
        if !syms.contains_key(req) {
            return Err(check_err(format!(
                "required MSCF symbol '{req}' missing from .map"
            )));
        }
    }

    let mscf_sym = syms["_ms_cfg_default"] as usize;
    let edid_sym = syms["_fallback_edid"] as usize;
    let limit = if v3 { V3_HOME_END } else { code.len() };
    if mscf_sym + MSCF_BLOB_LEN > limit {
        return Err(check_err(format!(
            "_ms_cfg_default 0x{mscf_sym:04X}+{MSCF_BLOB_LEN} exceeds limit 0x{limit:04X}"
        )));
    }
    if edid_sym + usize::from(MSCF_EDID_LEN) > limit {
        return Err(check_err(format!(
            "_fallback_edid 0x{edid_sym:04X}+{MSCF_EDID_LEN} exceeds limit 0x{limit:04X}"
        )));
    }

    let matches: Vec<usize> = code
        .windows(MSCF_MAGIC.len())
        .enumerate()
        .filter_map(|(i, w)| (w == MSCF_MAGIC).then_some(i))
        .collect();

    if v3 && mscf_sym + MSCF_BLOB_LEN > V3_COMMON_MIRROR_SRC {
        let non_mirror: Vec<usize> = matches
            .iter()
            .copied()
            .filter(|x| !(V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN).contains(x))
            .collect();
        if non_mirror != [mscf_sym] {
            return Err(check_err(format!(
                "unexpected MSCF matches (excluding B0 mirror): {non_mirror:X?}"
            )));
        }
    } else if matches != [mscf_sym] {
        return Err(check_err(format!(
            "MSCF must appear strictly once at 0x{mscf_sym:04X}, found {matches:X?}"
        )));
    }

    let blob = &code[mscf_sym..mscf_sym + MSCF_BLOB_LEN];
    if blob[0..4] != MSCF_MAGIC {
        return Err(check_err("MSCF magic mismatch"));
    }
    if blob[4] != MSCF_SCHEMA_VER
        || usize::from(blob[5]) != MSCF_BLOB_LEN
        || blob[11] != MSCF_POLICY_OFFSET
    {
        return Err(check_err(format!(
            "bad MSCF header: schema={} len={} policy_ofs={}",
            blob[4], blob[5], blob[11]
        )));
    }
    let target_id = blob[6];
    let cap_flags = blob[7];
    if !matches!(
        target_id,
        TARGET_MS2130 | TARGET_MS2131 | TARGET_MS2130S | TARGET_MS2131S
    ) {
        return Err(check_err(format!(
            "invalid MSCF target_id 0x{target_id:02X}"
        )));
    }
    if (cap_flags & 0x10) == 0 {
        return Err(check_err(format!(
            "missing MS_CAP_FLASH_SAVE (0x10) in cap_flags 0x{cap_flags:02X}"
        )));
    }
    if !v3 && (cap_flags & 0x40) != 0 {
        return Err(check_err(format!(
            "MS_CAP_OSD set in flat V2 cap_flags 0x{cap_flags:02X}"
        )));
    }

    let has_xu_guid = contains_subslice(code, XU_GUID);
    if (cap_flags & 0x08) != 0 {
        if !has_xu_guid {
            return Err(check_err(
                "MS_CAP_UVC_XU set in cap_flags but XU GUID missing from CODE",
            ));
        }
    } else if has_xu_guid {
        return Err(check_err(
            "XU GUID present in CODE but MS_CAP_UVC_XU clear in cap_flags",
        ));
    }

    let edid_addr = usize::from(u16::from_le_bytes([blob[12], blob[13]]));
    let edid_len = u16::from_le_bytes([blob[14], blob[15]]);
    if edid_addr != edid_sym || edid_len != MSCF_EDID_LEN {
        return Err(check_err(format!(
            "MSCF edid pointer mismatch: addr=0x{edid_addr:04X}(sym=0x{edid_sym:04X}) len={edid_len}"
        )));
    }
    let edid_bytes = &code[edid_addr..edid_addr + usize::from(MSCF_EDID_LEN)];
    if edid_bytes[0..8] != EDID_HEADER {
        return Err(check_err(format!("bad EDID header at 0x{edid_addr:04X}")));
    }
    if !block_checksum_valid(&edid_bytes[0..128]) || !block_checksum_valid(&edid_bytes[128..256]) {
        return Err(check_err("fallback_edid block checksum invalid"));
    }

    let stored_crc = u16::from_le_bytes([blob[46], blob[47]]);
    let calc_crc = crc16_ccitt_false(&blob[0..46]);
    if stored_crc != calc_crc {
        return Err(check_err(format!(
            "MSCF crc16 mismatch: stored=0x{stored_crc:04X} calc=0x{calc_crc:04X}"
        )));
    }

    let payload_end = HEADER_LEN + code.len();
    if bin_bytes.len() < payload_end || &bin_bytes[HEADER_LEN..payload_end] != code {
        return Err(check_err(
            "packed .bin code payload diverges from raw/code file",
        ));
    }

    Ok(MscfSummary {
        offset: mscf_sym,
        target_id,
        cap_flags,
        edid_addr,
        crc16: stored_crc,
    })
}

fn phys_of_a24(a24: usize) -> Result<usize, FwtoolError> {
    if a24 < 0x10000 {
        Ok(a24)
    } else if (0x18000..0x20000).contains(&a24) {
        Ok(0x10000 + (a24 - 0x18000))
    } else {
        Err(check_err(format!(
            "unexpected 24-bit code address 0x{a24:06X}"
        )))
    }
}

type InsnScanResult = (Vec<(usize, u8)>, Vec<(usize, u8)>, Vec<(usize, u8)>);

fn scan_instructions(
    code: &[u8],
    areas: &BTreeMap<String, (u32, u32)>,
    v3: bool,
) -> Result<InsnScanResult, FwtoolError> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    if let Some(&(h_start_u32, h_len_u32)) = areas.get("HOME") {
        let h_start = h_start_u32 as usize;
        let h_len = h_len_u32 as usize;
        let h_end = h_start + h_len;
        if h_start == 0 {
            for (lo, hi) in [
                (0x0000usize, 0x0003usize),
                (0x0003, 0x0006),
                (0x000B, 0x000E),
                (0x0013, 0x0016),
            ] {
                if hi <= h_end {
                    ranges.push((lo, hi));
                }
            }
            if h_end > 0x001B {
                ranges.push((0x001B, h_end));
            }
        } else if h_len > 0 {
            ranges.push((h_start, h_end));
        }
    }

    let mut exec_areas = vec![
        "GSINIT0", "GSINIT1", "GSINIT2", "GSINIT3", "GSINIT4", "GSINIT5", "GSINIT", "GSFINAL",
        "CSEG", "COLD_RST",
    ];
    if v3 {
        exec_areas.push("BANK0");
        exec_areas.push("BANK1");
    }

    for area in exec_areas {
        if let Some(&(start, length)) = areas.get(area) {
            if length > 0 {
                ranges.push((start as usize, (start + length) as usize));
            }
        }
    }

    let mut movx_ri: Vec<(usize, u8)> = Vec::new();
    let mut sfr_ff_w: Vec<(usize, u8)> = Vec::new();
    let mut sfr_ff_r: Vec<(usize, u8)> = Vec::new();

    for (lo24, hi24) in ranges {
        let p_lo = if v3 { phys_of_a24(lo24)? } else { lo24 };
        let p_hi = if v3 { phys_of_a24(hi24 - 1)? + 1 } else { hi24 };
        let mut pc = p_lo;
        while pc < p_hi && pc < code.len() {
            let op = code[pc];
            let ln = usize::from(INSN_LEN[usize::from(op)]);
            let a24 = lo24 + (pc - p_lo);
            if matches!(op, 0xE2 | 0xE3 | 0xF2 | 0xF3) {
                movx_ri.push((a24, op));
            }
            if v3 && ln >= 2 && pc + ln <= code.len() {
                let b1 = code[pc + 1];
                let b2 = if ln == 3 { Some(code[pc + 2]) } else { None };
                match op {
                    0x85 => {
                        if b1 == 0xFF {
                            sfr_ff_r.push((a24, op));
                        }
                        if b2 == Some(0xFF) {
                            sfr_ff_w.push((a24, op));
                        }
                    }
                    0x75 | 0xF5 | 0xD0 | 0x86..=0x8F if b1 == 0xFF => {
                        sfr_ff_w.push((a24, op));
                    }
                    0x05 | 0x15 | 0x42 | 0x43 | 0x52 | 0x53 | 0x62 | 0x63 | 0xC5 | 0xD5
                        if b1 == 0xFF =>
                    {
                        sfr_ff_r.push((a24, op));
                        sfr_ff_w.push((a24, op));
                    }
                    0x25 | 0x35 | 0x45 | 0x55 | 0x65 | 0x95 | 0xB5 | 0xC0 | 0xE5 | 0xA6..=0xAF
                        if b1 == 0xFF =>
                    {
                        sfr_ff_r.push((a24, op));
                    }
                    _ => {}
                }
            }
            if op == 0x73 && pc >= p_lo + 12 {
                // SDCC 4.6 --opt-code-size split lo/hi .db jump table immediately after:
                //   add a,#off_lo; movc a,@a+pc; mov dpl,a; <reload>;
                //   add a,#off_hi; movc a,@a+pc; mov dph,a; clr a; jmp @a+dptr
                if code[pc - 1] == 0xE4
                    && code[pc - 3] == 0xF5
                    && code[pc - 2] == 0x83
                    && code[pc - 4] == 0x83
                    && code[pc - 6] == 0x24
                {
                    let hi_start = (pc - 6) + 3 + usize::from(code[pc - 5]);
                    let mut skipped = false;
                    let k_lo = p_lo.max(pc - 16);
                    for k in k_lo..(pc - 10) {
                        if code[k] == 0x24
                            && code[k + 2] == 0x83
                            && code[k + 3] == 0xF5
                            && code[k + 4] == 0x82
                        {
                            let lo_start = k + 3 + usize::from(code[k + 1]);
                            if lo_start == pc + 1 && hi_start > lo_start {
                                let n_ent = hi_start - lo_start;
                                let tbl_end = hi_start + n_ent;
                                if n_ent <= 128 && tbl_end <= p_hi {
                                    pc = tbl_end;
                                    skipped = true;
                                    break;
                                }
                            }
                        }
                    }
                    if skipped {
                        continue;
                    }
                }
            }
            pc += ln;
        }
    }

    Ok((movx_ri, sfr_ff_w, sfr_ff_r))
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn parse_label_symbol(line: &str) -> Option<&str> {
    let body = line.strip_suffix("::").or_else(|| line.strip_suffix(':'))?;
    if body.len() >= 2 && body.starts_with('_') && body.bytes().all(is_ident_char) {
        Some(body)
    } else {
        None
    }
}

fn parse_call_target(line: &str) -> Option<&str> {
    let mut parts = line.split_whitespace();
    let op = parts.next()?;
    if !matches!(
        op.to_ascii_lowercase().as_str(),
        "lcall" | "ljmp" | "acall" | "ajmp"
    ) {
        return None;
    }
    let arg = parts.next()?;
    let end = arg
        .bytes()
        .position(|b| !is_ident_char(b))
        .unwrap_or(arg.len());
    let sym = &arg[..end];
    if sym.len() >= 2 && sym.starts_with('_') {
        Some(sym)
    } else {
        None
    }
}

fn parse_banked_target_load(line: &str) -> Option<&str> {
    let mut parts = line.splitn(2, char::is_whitespace);
    let op = parts.next()?;
    if !op.eq_ignore_ascii_case("mov") {
        return None;
    }
    let rest = parts.next()?.trim_start();
    if rest.len() < 2 || !rest[..2].eq_ignore_ascii_case("r0") {
        return None;
    }
    let after_r0 = rest[2..].trim_start();
    let after_comma = after_r0.strip_prefix(',')?.trim_start();
    let sym = after_comma.strip_prefix('#')?;
    if sym.len() >= 2 && sym.starts_with('_') && sym.bytes().all(is_ident_char) {
        Some(sym)
    } else {
        None
    }
}

fn line_touches_r0(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if is_ident_char(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            let tok = &line[start..i];
            if tok.eq_ignore_ascii_case("r0") || tok.eq_ignore_ascii_case("ar0") {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn is_allowed_isr_module(module: Option<&str>, v3: bool) -> bool {
    let Some(m) = module else {
        return false;
    };
    ISR_BASE_MODULES.contains(&m) || (v3 && ISR_V3_EXTRA_MODULES.contains(&m))
}

fn check_isr_oseg_and_calls(
    build_dir: &Path,
    v3: bool,
    syms: &BTreeMap<String, u32>,
    asm_prefix: Option<&str>,
) -> Result<usize, FwtoolError> {
    let mut asm_files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(build_dir).map_err(|source| FwtoolError::IoPath {
        path: build_dir.to_path_buf(),
        source,
    })? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("asm") {
            if let Some(pfx) = asm_prefix {
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !name.starts_with(pfx) {
                    continue;
                }
            }
            asm_files.push(path);
        }
    }
    asm_files.sort();
    if asm_files.is_empty() {
        return Err(check_err(format!(
            "no .asm files found in {} for ISR/OSEG audit",
            build_dir.display()
        )));
    }

    let mut asm_texts: Vec<String> = Vec::with_capacity(asm_files.len());
    for p in &asm_files {
        asm_texts.push(read_text(p)?);
    }

    let mut oseg_syms: BTreeSet<String> = BTreeSet::new();
    let mut fn_calls: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut fn_oseg_refs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut fn_area: BTreeMap<String, String> = BTreeMap::new();
    let mut fn_module: BTreeMap<String, String> = BTreeMap::new();

    for text in &asm_texts {
        let mut in_oseg = false;
        let mut cur_module: Option<String> = None;
        let mut cur_area: Option<&str> = None;
        let mut cur_fn: Option<String> = None;
        let mut last_banked_sym: Option<String> = None;
        for raw_line in text.lines() {
            let line = raw_line.split(';').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(directive) = parts.next() else {
                continue;
            };
            if directive == ".module" {
                if let Some(mod_name) = parts.next() {
                    cur_module = Some(mod_name.to_string());
                }
                last_banked_sym = None;
                continue;
            }
            if directive == ".area" {
                let area_tok = parts.next().unwrap_or("");
                let area_name = area_tok.split('(').next().unwrap_or(area_tok);
                in_oseg = area_name == "OSEG";
                cur_area = match area_name {
                    "CSEG" | "HOME" | "COLD_RST" | "BANK0" | "BANK1" => Some(area_name),
                    _ => None,
                };
                cur_fn = None;
                last_banked_sym = None;
                continue;
            }
            if in_oseg {
                if let Some(lbl) = parse_label_symbol(line) {
                    oseg_syms.insert(lbl.to_string());
                }
                continue;
            }
            let Some(area) = cur_area else {
                continue;
            };
            if let Some(lbl) = parse_label_symbol(line) {
                let name = lbl.to_string();
                fn_area.insert(name.clone(), area.to_string());
                if let Some(ref mod_name) = cur_module {
                    fn_module.insert(name.clone(), mod_name.clone());
                }
                fn_calls.entry(name.clone()).or_default();
                fn_oseg_refs.entry(name.clone()).or_default();
                cur_fn = Some(name);
                last_banked_sym = None;
                continue;
            }
            if line.ends_with(':') {
                last_banked_sym = None;
                continue;
            }
            if let Some(ref f) = cur_fn {
                let op_lower = directive.to_ascii_lowercase();
                if matches!(op_lower.as_str(), "lcall" | "ljmp" | "acall" | "ajmp") {
                    if let Some(callee) = parse_call_target(line) {
                        if matches!(op_lower.as_str(), "lcall" | "ljmp")
                            && callee == "__sdcc_banked_call"
                        {
                            let target = last_banked_sym.as_deref().unwrap_or("__sdcc_banked_call");
                            fn_calls
                                .entry(f.clone())
                                .or_default()
                                .insert(target.to_string());
                        } else {
                            fn_calls
                                .entry(f.clone())
                                .or_default()
                                .insert(callee.to_string());
                        }
                    }
                    last_banked_sym = None;
                } else if let Some(banked_sym) = parse_banked_target_load(line) {
                    last_banked_sym = Some(banked_sym.to_string());
                } else if BANKED_BRANCH_STOP_OPS.contains(&op_lower.as_str())
                    || line_touches_r0(line)
                {
                    last_banked_sym = None;
                }
            }
        }
    }

    if !oseg_syms.is_empty() {
        for text in &asm_texts {
            let mut in_code = false;
            let mut cur_fn: Option<String> = None;
            for raw_line in text.lines() {
                let line = raw_line.split(';').next().unwrap_or("").trim();
                if line.is_empty() {
                    continue;
                }
                let mut parts = line.split_whitespace();
                if parts.next() == Some(".area") {
                    let area_tok = parts.next().unwrap_or("");
                    let area_name = area_tok.split('(').next().unwrap_or(area_tok);
                    in_code = matches!(area_name, "CSEG" | "HOME" | "COLD_RST" | "BANK0" | "BANK1");
                    cur_fn = None;
                    continue;
                }
                if !in_code {
                    continue;
                }
                if let Some(lbl) = parse_label_symbol(line) {
                    cur_fn = Some(lbl.to_string());
                    continue;
                }
                let Some(ref f) = cur_fn else {
                    continue;
                };
                let bytes = line.as_bytes();
                let mut i = 0usize;
                while i < bytes.len() {
                    if is_ident_char(bytes[i]) {
                        let start = i;
                        while i < bytes.len() && is_ident_char(bytes[i]) {
                            i += 1;
                        }
                        if bytes[start] == b'_' && i - start >= 2 {
                            let tok = &line[start..i];
                            if oseg_syms.contains(tok) {
                                fn_oseg_refs
                                    .entry(f.clone())
                                    .or_default()
                                    .insert(tok.to_string());
                            }
                        }
                    } else {
                        i += 1;
                    }
                }
            }
        }
    }

    for simple_isr in ["_timer0_isr", "_int1_isr", "_fps_lock_irq"] {
        let Some(calls) = fn_calls.get(simple_isr) else {
            return Err(check_err(format!(
                "ISR '{simple_isr}' not found in {}/*.asm",
                build_dir.display()
            )));
        };
        if !calls.is_empty() {
            return Err(check_err(format!(
                "ISR {simple_isr} must make 0 calls, found {calls:?}"
            )));
        }
        if let Some(refs) = fn_oseg_refs.get(simple_isr) {
            if !refs.is_empty() {
                return Err(check_err(format!("ISR {simple_isr} uses OSEG: {refs:?}")));
            }
        }
        if v3 {
            let addr = syms.get(simple_isr).copied().unwrap_or(0xFFFF);
            if addr >= 0x8000 {
                return Err(check_err(format!(
                    "ISR {simple_isr} at 0x{addr:X} not in HOME"
                )));
            }
        }
    }

    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = vec!["_usb_isr".into()];
    while let Some(fn_name) = stack.pop() {
        if !visited.insert(fn_name.clone()) {
            continue;
        }
        if fn_name.starts_with("__") {
            return Err(check_err(format!(
                "SDCC runtime helper '{fn_name}' reachable from _usb_isr"
            )));
        }
        if FORBIDDEN_USB_ISR_NVS_CALLS.contains(&fn_name.as_str()) {
            return Err(check_err(format!(
                "forbidden NVS/4K flash function '{fn_name}' reachable from _usb_isr"
            )));
        }
        let mod_name = fn_module.get(&fn_name).map(String::as_str);
        if !is_allowed_isr_module(mod_name, v3) {
            return Err(check_err(format!(
                "non-ISR module function '{fn_name}' (module={}) reachable from _usb_isr",
                mod_name.unwrap_or("unknown")
            )));
        }
        if let Some(refs) = fn_oseg_refs.get(&fn_name) {
            if !refs.is_empty() {
                return Err(check_err(format!(
                    "OSEG symbol(s) {refs:?} used by '{fn_name}' reachable from _usb_isr"
                )));
            }
        }
        if v3 {
            if let Some(area) = fn_area.get(&fn_name) {
                if matches!(area.as_str(), "BANK0" | "BANK1") {
                    return Err(check_err(format!(
                        "banked function '{fn_name}' ({area}) reachable from _usb_isr"
                    )));
                }
            }
            if let Some(&addr) = syms.get(&fn_name) {
                if addr >= 0x8000 {
                    return Err(check_err(format!(
                        "function '{fn_name}' at 0x{addr:X} reachable from _usb_isr is not in HOME"
                    )));
                }
            }
        }
        if let Some(callees) = fn_calls.get(&fn_name) {
            for callee in callees {
                if !visited.contains(callee) {
                    stack.push(callee.clone());
                }
            }
        }
    }

    if visited.len() < 20
        || !visited.contains("_dma_read_xdata")
        || !visited.contains("_cfg_hid_cmd")
    {
        return Err(check_err(format!(
            "_usb_isr call-graph parse incomplete: {} fns",
            visited.len()
        )));
    }

    let mut main_reach: BTreeSet<String> = BTreeSet::new();
    let mut main_stack: Vec<String> = vec!["_main".into()];
    while let Some(fn_name) = main_stack.pop() {
        if !main_reach.insert(fn_name.clone()) {
            continue;
        }
        if MAIN_ISR_BOUNDARY_CALLS.contains(&fn_name.as_str()) {
            continue;
        }
        if let Some(callees) = fn_calls.get(&fn_name) {
            for callee in callees {
                if !main_reach.contains(callee) {
                    main_stack.push(callee.clone());
                }
            }
        }
    }

    if !fn_calls.contains_key("_main")
        || !main_reach.contains("_main")
        || !main_reach.contains("_video_init")
        || !main_reach.contains("_hdmi_rx_poll")
    {
        return Err(check_err(format!(
            "_main call-graph parse incomplete: {} fns",
            main_reach.len()
        )));
    }

    let shared_non_boundary: Vec<&str> = visited
        .intersection(&main_reach)
        .map(String::as_str)
        .filter(|fn_name| !MAIN_ISR_BOUNDARY_CALLS.contains(fn_name))
        .collect();
    if !shared_non_boundary.is_empty() {
        return Err(check_err(format!(
            "non-reentrant function(s) reachable from both _usb_isr and _main: {}",
            shared_non_boundary.join(", ")
        )));
    }

    let mut cfg_visited: BTreeSet<String> = BTreeSet::new();
    let mut cfg_stack: Vec<String> = vec!["_cfg_hid_cmd".into()];
    while let Some(fn_name) = cfg_stack.pop() {
        if !cfg_visited.insert(fn_name.clone()) {
            continue;
        }
        if FORBIDDEN_CFG_HID_SPI_CALLS.contains(&fn_name.as_str()) {
            return Err(check_err(format!(
                "forbidden SPI/NVS function '{fn_name}' reachable from _cfg_hid_cmd"
            )));
        }
        if let Some(callees) = fn_calls.get(&fn_name) {
            for callee in callees {
                if !cfg_visited.contains(callee) {
                    cfg_stack.push(callee.clone());
                }
            }
        }
    }

    Ok(visited.len())
}

fn check_free_stack(
    syms: &BTreeMap<String, u32>,
    mem_text: Option<&str>,
    min_free_stack: usize,
) -> Result<(u32, usize), FwtoolError> {
    let stack_start = syms
        .get("__start__stack")
        .copied()
        .ok_or_else(|| check_err("__start__stack missing from .map"))?;
    let free_stack = 0x100usize.saturating_sub(stack_start as usize);
    if free_stack < min_free_stack {
        return Err(check_err(format!(
            "free stack {free_stack} B (< {min_free_stack} B), __start__stack=0x{stack_start:02X}"
        )));
    }
    if let Some(mem) = mem_text {
        if let Some(mem_avail) = parse_mem_free_stack(mem) {
            if mem_avail < min_free_stack {
                return Err(check_err(format!(
                    ".mem reports only {mem_avail} B stack available (< {min_free_stack} B)"
                )));
            }
        }
    }
    Ok((stack_start, free_stack))
}

fn contains_ident_token(line: &str, needle: &str) -> bool {
    let bytes = line.as_bytes();
    let nbytes = needle.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if is_ident_char(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            if &bytes[start..i] == nbytes {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn has_sp_frame_op(code_part: &str) -> bool {
    let lower = code_part.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    for (idx, &tok) in tokens.iter().enumerate() {
        if matches!(tok, "inc" | "dec") && tokens.get(idx + 1).copied() == Some("sp") {
            return true;
        }
        if matches!(tok, "mov" | "add" | "xch") {
            if let Some(rest) = tokens.get(idx + 1..) {
                let joined: String = rest
                    .concat()
                    .chars()
                    .filter(|c| !c.is_ascii_whitespace())
                    .collect();
                if joined.starts_with("a,sp")
                    && joined.as_bytes().get(4).is_none_or(|&b| !is_ident_char(b))
                {
                    return true;
                }
                if tok == "mov"
                    && joined.starts_with("sp,a")
                    && joined.as_bytes().get(4).is_none_or(|&b| !is_ident_char(b))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn check_no_reentrant(
    build_dir: &Path,
    map_path: &Path,
    map_text: &str,
    syms: &BTreeMap<String, u32>,
    asm_prefix: Option<&str>,
) -> Result<(), FwtoolError> {
    for &sym in REENTRANT_MAP_SYMS {
        if syms.contains_key(sym) {
            return Err(check_err(format!(
                "forbidden __reentrant software-stack symbol '{sym}' present in {} (pass --allow-reentrant to override)",
                map_path.display()
            )));
        }
    }
    if map_text.contains("_bp.rel") {
        return Err(check_err(format!(
            "forbidden __reentrant runtime module '_bp.rel' linked in {} (pass --allow-reentrant to override)",
            map_path.display()
        )));
    }

    let mut listing_files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(build_dir).map_err(|source| FwtoolError::IoPath {
        path: build_dir.to_path_buf(),
        source,
    })? {
        let entry = entry?;
        let path = entry.path();
        if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("asm" | "rst")
        ) {
            if let Some(pfx) = asm_prefix {
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !name.starts_with(pfx) {
                    continue;
                }
            }
            listing_files.push(path);
        }
    }
    listing_files.sort();

    for path in &listing_files {
        let text = read_text(path)?;
        let is_rst = path.extension().and_then(|e| e.to_str()) == Some("rst");
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("listing");
        let mut cur_fn: Option<String> = None;
        for (idx, raw_line) in text.lines().enumerate() {
            let lineno = idx + 1;
            if raw_line.contains("Allocated to stack - _bp") {
                return Err(check_err(format!(
                    "forbidden __reentrant stack frame in {file_name}:{lineno} ({}): {} (pass --allow-reentrant to override)",
                    cur_fn.as_deref().unwrap_or("module"),
                    raw_line.trim()
                )));
            }
            let code_part = raw_line.split(';').next().unwrap_or("").trim();
            if code_part.is_empty() {
                continue;
            }
            if code_part.contains(".optsdcc") {
                for opt in REENTRANT_OPTS {
                    if code_part.contains(opt) {
                        return Err(check_err(format!(
                            "forbidden reentrant compiler option '{opt}' in {file_name}:{lineno} (pass --allow-reentrant to override)"
                        )));
                    }
                }
            }
            let lbl_tok = if is_rst {
                code_part.split_whitespace().last().unwrap_or(code_part)
            } else {
                code_part
            };
            if let Some(lbl) = parse_label_symbol(lbl_tok) {
                cur_fn = Some(lbl.to_string());
            }
            if contains_ident_token(code_part, "_bp") {
                return Err(check_err(format!(
                    "forbidden __reentrant / _bp frame reference in {file_name}:{lineno} ({}): {code_part} (pass --allow-reentrant to override)",
                    cur_fn.as_deref().unwrap_or("module")
                )));
            }
            if has_sp_frame_op(code_part) {
                return Err(check_err(format!(
                    "forbidden __reentrant SP frame adjustment in {file_name}:{lineno} ({}): {code_part} (pass --allow-reentrant to override)",
                    cur_fn.as_deref().unwrap_or("module")
                )));
            }
        }
    }

    Ok(())
}

/// Pipe an EDID block to `edid-decode --check` and enforce PASS with 0 Warnings / 0 Failures.
pub fn run_edid_decode_bytes(edid_bytes: &[u8]) -> Result<(), FwtoolError> {
    let edid_decode = find_in_path("edid-decode")
        .ok_or_else(|| check_err("edid-decode binary not found in PATH"))?;
    let mut child = Command::new(&edid_decode)
        .arg("--check")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| FwtoolError::IoPath {
            path: edid_decode,
            source,
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(edid_bytes)?;
    }
    let output = child.wait_with_output()?;
    let ed_out = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() || !ed_out.contains("EDID conformity: PASS") {
        return Err(check_err(format!(
            "edid-decode --check failed (rc={}):\n{ed_out}",
            output.status.code().unwrap_or(1)
        )));
    }
    if ed_out.contains("Warnings:") || ed_out.contains("Failures:") {
        return Err(check_err(format!(
            "edid-decode --check reported warnings/failures:\n{ed_out}"
        )));
    }
    Ok(())
}

fn extract_single_edid(bin_bytes: &[u8], expected_edid: &[u8]) -> Result<Vec<u8>, FwtoolError> {
    let edids = extract_image_edids(bin_bytes)?;
    if edids.len() != 1 {
        return Err(check_err(format!(
            "expected exactly 1 extracted EDID, found {}",
            edids.len()
        )));
    }
    let (_, edid_bytes) = edids.into_iter().next().unwrap();
    if edid_bytes.len() != 256 {
        return Err(check_err(format!(
            "extracted EDID wrong size ({} B)",
            edid_bytes.len()
        )));
    }
    if edid_bytes.as_slice() != expected_edid {
        return Err(check_err(
            "extracted EDID bytes differ from _fallback_edid in CODE",
        ));
    }
    Ok(edid_bytes)
}

fn check_proto_container(
    bin_bytes: &[u8],
    expected_kind: ContainerKind,
    expected_code_len: usize,
    v3_expect: Option<(usize, bool)>,
) -> Result<ms213xtool::proto::image::ImageReport, FwtoolError> {
    let report = parse_image(bin_bytes)?;
    if report.container_kind != expected_kind {
        return Err(check_err(format!(
            "unexpected container_kind: {} != {}",
            report.container_kind, expected_kind
        )));
    }
    if !report.header_checksum_ok {
        return Err(check_err("header_checksum_ok is false"));
    }
    if !report.code_checksum_ok {
        return Err(check_err("code_checksum_ok is false"));
    }
    if report.code_len != expected_code_len {
        return Err(check_err(format!(
            "container code_len {} != expected {expected_code_len}",
            report.code_len
        )));
    }
    if report.edids.len() != 1 {
        return Err(check_err(format!(
            "expected exactly 1 embedded EDID, found {}",
            report.edids.len()
        )));
    }
    let edid_sum = &report.edids[0].summary;
    if !edid_sum.checksums_valid {
        return Err(check_err("embedded EDID checksums_valid is false"));
    }
    if edid_sum.size_bytes != 256 {
        return Err(check_err(format!(
            "unexpected embedded EDID size: {}",
            edid_sum.size_bytes
        )));
    }
    if let Some((expected_file_size, has_osd)) = v3_expect {
        if report.file_size != expected_file_size {
            return Err(check_err(format!(
                "unexpected V3 file_size: {} != {expected_file_size}",
                report.file_size
            )));
        }
        if report.header.code_len_field != 0x8000 {
            return Err(check_err(format!(
                "unexpected V3 code_len_field: 0x{:04X}",
                report.header.code_len_field
            )));
        }
        let rep_osd = report.mscf.as_ref().is_some_and(|m| m.caps.osd);
        if rep_osd != has_osd {
            return Err(check_err(format!(
                "parse_image mscf.caps.osd={rep_osd} != {has_osd}"
            )));
        }
        if has_osd {
            if report.osd_slots.len() != 1 || !report.osd_slots[0].present {
                return Err(check_err("expected present osd_slots[0] in V3b report"));
            }
            let s0 = &report.osd_slots[0];
            if s0.offset != OSD_SLOT0_OFFSET
                || s0.byte_len != OSD_BYTE_LEN
                || !s0.preceding_pad_clean
            {
                return Err(check_err(format!("unexpected V3b osd_slots[0]: {s0:?}")));
            }
        } else if !report.osd_slots.is_empty() {
            return Err(check_err("unexpected osd_slots in V3a report"));
        }
    }
    Ok(report)
}

fn run_v2(
    raw_path: &Path,
    map_path: &Path,
    mem_path: &Path,
    v2_path: &Path,
    asm_prefix: Option<&str>,
    allow_reentrant: bool,
    min_free_stack: usize,
) -> Result<(), FwtoolError> {
    let code = read_bytes(raw_path)?;
    let v2_bytes = read_bytes(v2_path)?;
    let map_text = read_text(map_path)?;
    let mem_text = read_text(mem_path)?;

    let syms = parse_map_symbols(&map_text);
    let areas = parse_map_areas(&map_text);

    for sym in FORBIDDEN_SYMBOLS {
        if map_text.contains(sym) {
            return Err(check_err(format!(
                "forbidden symbol/module '{sym}' present in {}",
                map_path.display()
            )));
        }
    }
    for req in ["__mcs51_genXINIT", "__mcs51_genXRAMCLEAR"] {
        if !syms.contains_key(req) {
            return Err(check_err(format!(
                "required CRT symbol '{req}' missing from {}",
                map_path.display()
            )));
        }
    }

    let l_pseg = syms
        .get("l_PSEG")
        .copied()
        .unwrap_or_else(|| areas.get("PSEG").map_or(0, |a| a.1));
    if l_pseg != 0 {
        return Err(check_err(format!("l_PSEG must be 0, got {l_pseg}")));
    }
    let (l_bseg, l_bseg_bytes) = check_bseg(&syms, &areas)?;

    let s_xseg = syms
        .get("s_XSEG")
        .copied()
        .unwrap_or_else(|| areas.get("XSEG").map_or(0, |a| a.0));
    let l_xseg = syms
        .get("l_XSEG")
        .copied()
        .unwrap_or_else(|| areas.get("XSEG").map_or(0, |a| a.1));
    let l_xiseg = syms
        .get("l_XISEG")
        .copied()
        .unwrap_or_else(|| areas.get("XISEG").map_or(0, |a| a.1));
    let xram_end = s_xseg + l_xseg + l_xiseg;
    if xram_end > 0x1F00 {
        return Err(check_err(format!(
            "XSEG+XISEG end 0x{xram_end:04X} exceeds 0x1F00 limit"
        )));
    }

    let (stack_start, free_stack) = check_free_stack(&syms, Some(&mem_text), min_free_stack)?;

    let code_len = code.len();
    if code_len == 0 || code_len > V2_MAX_CODE_LEN || code_len == 0x8000 {
        return Err(check_err(format!(
            "invalid code_len {code_len} (0x{code_len:04X})"
        )));
    }
    let (cold_start, cold_end, cold_gap) = check_v2_cold_rst(&syms, &areas)?;

    for &(vec, name) in EXPECTED_VECTORS {
        let &sym_addr = syms.get(name).ok_or_else(|| {
            check_err(format!(
                "ISR symbol '{name}' missing from {}",
                map_path.display()
            ))
        })?;
        let op = code[vec];
        let tgt = u32::from(u16::from_be_bytes([code[vec + 1], code[vec + 2]]));
        if op != 0x02 || tgt != sym_addr {
            return Err(check_err(format!(
                "vector 0x{vec:04X}: got {op:02X} {tgt:04X}, expected 02 {sym_addr:04X} ({name})"
            )));
        }
    }

    let (movx_sites, _, _) = scan_instructions(&code, &areas, false)?;
    if !movx_sites.is_empty() {
        let fmt: Vec<String> = movx_sites
            .iter()
            .map(|(pc, op)| format!("0x{pc:04X}:0x{op:02X}"))
            .collect();
        return Err(check_err(format!(
            "MOVX @Ri instructions found in executable code: {}",
            fmt.join(", ")
        )));
    }

    let build_dir = raw_path.parent().unwrap_or_else(|| Path::new("."));
    if !allow_reentrant {
        check_no_reentrant(build_dir, map_path, &map_text, &syms, asm_prefix)?;
    }
    let usb_isr_reach = check_isr_oseg_and_calls(build_dir, false, &syms, asm_prefix)?;
    let mscf = check_mscf(&code, &v2_bytes, &syms, false)?;
    let _ = roundtrip_verify(&v2_bytes)?;
    let proto_rep = check_proto_container(&v2_bytes, ContainerKind::V2Flat, code_len, None)?;
    let edid_bytes = extract_single_edid(&v2_bytes, &code[mscf.edid_addr..mscf.edid_addr + 256])?;
    run_edid_decode_bytes(&edid_bytes)?;
    let edid_sum = &proto_rep.edids[0].summary;
    let mon = edid_sum.monitor_name.as_deref().unwrap_or("None");
    let cdate = proto_rep.compile_date.as_deref().unwrap_or("None");
    let inspect_note = format!(
        "v2_inspect=OK hsum=0x{:04X} csum=0x{:04X} roundtrip=OK edid={}/{}(edid-decode=PASS) compile_date={cdate}",
        proto_rep.stored_header_sum, proto_rep.stored_code_sum, edid_sum.manufacturer, mon
    );

    println!(
        "PASS static checks: code={code_len}B (0x{code_len:04X}) COLD_RST=0x{cold_start:04X}..0x{cold_end:04X}(gap={cold_gap}B) \
         XSEG={l_xseg}B XISEG={l_xiseg}B \
         XRAM_end=0x{xram_end:04X} PSEG={l_pseg}B BSEG={l_bseg}b({l_bseg_bytes}B) stack_start=0x{stack_start:02X} free_stack={free_stack}B \
         movx_ri=0 isr_vecs=4/4 usb_isr_fns={usb_isr_reach}(oseg=0,lib=0) \
         mscf=0x{:04X}(tgt=0x{:02X},cap=0x{:02X},edid=0x{:04X},crc=0x{:04X}) {inspect_note}",
        mscf.offset, mscf.target_id, mscf.cap_flags, mscf.edid_addr, mscf.crc16
    );
    Ok(())
}

fn run_v3(
    code_path: &Path,
    map_path: &Path,
    v3_path: &Path,
    asm_prefix: Option<&str>,
    allow_reentrant: bool,
    min_free_stack: usize,
) -> Result<(), FwtoolError> {
    let code = read_bytes(code_path)?;
    let v3_bytes = read_bytes(v3_path)?;
    let map_text = read_text(map_path)?;

    if code.len() != V3_BANKED_CODE_LEN {
        return Err(check_err(format!(
            "V3 banked .code must be {V3_BANKED_CODE_LEN} B, got {}",
            code.len()
        )));
    }
    if v3_bytes.len() != V3_TRAILER_END && v3_bytes.len() != OSD_SLOT0_PADDED_END {
        return Err(check_err(format!(
            "V3 packed .bin must be {V3_TRAILER_END} B (V3a) or {OSD_SLOT0_PADDED_END} B (V3b), got {}",
            v3_bytes.len()
        )));
    }

    let syms = parse_map_symbols(&map_text);
    let areas = parse_map_areas(&map_text);

    for sym in FORBIDDEN_SYMBOLS {
        if map_text.contains(sym) {
            return Err(check_err(format!(
                "forbidden symbol/module '{sym}' present in {}",
                map_path.display()
            )));
        }
    }

    for req in [
        "__sdcc_gsinit_startup",
        "__ms213xs_bank_init",
        "__mcs51_genXINIT",
        "__mcs51_genXRAMCLEAR",
        "__sdcc_banked_call",
        "__sdcc_banked_ret",
        "__bank_shadow",
        "sdcc_atomic_maybe_rollback",
    ] {
        if !syms.contains_key(req) {
            return Err(check_err(format!(
                "required banked CRT symbol '{req}' missing from {}",
                map_path.display()
            )));
        }
    }

    if syms["__ms213xs_bank_init"] <= syms["__sdcc_gsinit_startup"] {
        return Err(check_err(format!(
            "GSINIT0/GSINIT1 ordering error: __ms213xs_bank_init=0x{:04X} <= __sdcc_gsinit_startup=0x{:04X}",
            syms["__ms213xs_bank_init"], syms["__sdcc_gsinit_startup"]
        )));
    }

    let mut home_end = 0u32;
    for area_name in [
        "HOME", "GSINIT0", "GSINIT1", "GSINIT2", "GSINIT3", "GSINIT4", "GSINIT5", "GSINIT",
        "GSFINAL", "CSEG", "CONST", "XINIT", "COLD_RST",
    ] {
        if let Some(&(lo, ln)) = areas.get(area_name) {
            let end = lo + ln;
            if end > V3_COMMON_MIRROR_SRC as u32 {
                return Err(check_err(format!(
                    "HOME-resident area {area_name} 0x{lo:X}+0x{ln:X} exceeds 0x{V3_COMMON_MIRROR_SRC:X}"
                )));
            }
            if end > home_end {
                home_end = end;
            }
        }
    }

    for sym_name in [
        "_main",
        "_usb_isr",
        "_timer0_isr",
        "_int1_isr",
        "_fps_lock_irq",
        "__sdcc_banked_call",
        "__sdcc_banked_ret",
        "sdcc_atomic_maybe_rollback",
    ] {
        let &addr = syms.get(sym_name).ok_or_else(|| {
            check_err(format!(
                "missing symbol '{sym_name}' in {}",
                map_path.display()
            ))
        })?;
        if addr >= 0x8000 {
            return Err(check_err(format!(
                "symbol '{sym_name}' at 0x{addr:X} is not in HOME (< 0x8000)"
            )));
        }
    }

    let rst_tgt = u32::from(u16::from_be_bytes([code[1], code[2]]));
    if code[0] != 0x02 || rst_tgt != syms["__sdcc_gsinit_startup"] {
        return Err(check_err(format!(
            "reset vector 0x0000: got {:02X} {rst_tgt:04X}, expected 02 {:04X}",
            code[0], syms["__sdcc_gsinit_startup"]
        )));
    }
    for &(vec, name) in EXPECTED_VECTORS {
        let op = code[vec];
        let tgt = u32::from(u16::from_be_bytes([code[vec + 1], code[vec + 2]]));
        if op != 0x02 || tgt != syms[name] {
            return Err(check_err(format!(
                "vector 0x{vec:04X}: got {op:02X} {tgt:04X}, expected 02 {:04X} ({name})",
                syms[name]
            )));
        }
    }

    let (b0_lo, b0_len) = areas.get("BANK0").copied().unwrap_or((0, 0));
    let (b1_lo, b1_len) = areas.get("BANK1").copied().unwrap_or((0, 0));
    if b0_lo != 0x08000 || b0_len == 0 || (b0_lo + b0_len) > 0xFFD0 {
        return Err(check_err(format!(
            "BANK0 out of bounds [0x08000, 0x0FFD0): 0x{b0_lo:05X}+0x{b0_len:X}"
        )));
    }
    if b1_lo != 0x18000 || b1_len == 0 || (b1_lo + b1_len) > 0x20000 {
        return Err(check_err(format!(
            "BANK1 out of bounds [0x18000, 0x20000): 0x{b1_lo:05X}+0x{b1_len:X}"
        )));
    }
    if code[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        != code[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]
    {
        return Err(check_err(
            "B0:FFD0..FFFF mirror does not match C:7FD0..7FFF",
        ));
    }

    let l_pseg = syms
        .get("l_PSEG")
        .copied()
        .unwrap_or_else(|| areas.get("PSEG").map_or(0, |a| a.1));
    if l_pseg != 0 {
        return Err(check_err(format!("l_PSEG must be 0, got {l_pseg}")));
    }
    let (l_bseg, l_bseg_bytes) = check_bseg(&syms, &areas)?;

    let s_xseg = syms
        .get("s_XSEG")
        .copied()
        .unwrap_or_else(|| areas.get("XSEG").map_or(0, |a| a.0));
    let l_xseg = syms
        .get("l_XSEG")
        .copied()
        .unwrap_or_else(|| areas.get("XSEG").map_or(0, |a| a.1));
    let l_xiseg = syms
        .get("l_XISEG")
        .copied()
        .unwrap_or_else(|| areas.get("XISEG").map_or(0, |a| a.1));
    let xram_end = s_xseg + l_xseg + l_xiseg;
    if xram_end > 0x1F00 {
        return Err(check_err(format!(
            "XSEG+XISEG end 0x{xram_end:04X} exceeds 0x1F00 limit"
        )));
    }

    let (stack_start, free_stack) = check_free_stack(&syms, None, min_free_stack)?;

    let (movx_sites, sfr_ff_w, sfr_ff_r) = scan_instructions(&code, &areas, true)?;
    if !movx_sites.is_empty() {
        let fmt: Vec<String> = movx_sites
            .iter()
            .map(|(pc, op)| format!("0x{pc:05X}:0x{op:02X}"))
            .collect();
        return Err(check_err(format!(
            "MOVX @Ri instructions found across banks: {}",
            fmt.join(", ")
        )));
    }
    if !sfr_ff_r.is_empty() {
        let fmt: Vec<String> = sfr_ff_r
            .iter()
            .map(|(pc, op)| format!("0x{pc:05X}:0x{op:02X}"))
            .collect();
        return Err(check_err(format!(
            "reads of write-only SFR 0xFF found: {}",
            fmt.join(", ")
        )));
    }
    if sfr_ff_w.len() != 4 {
        let fmt: Vec<String> = sfr_ff_w
            .iter()
            .map(|(pc, op)| format!("0x{pc:05X}:0x{op:02X}"))
            .collect();
        return Err(check_err(format!(
            "expected exactly 4 SFR 0xFF write sites (CRT), got {}: {}",
            sfr_ff_w.len(),
            fmt.join(", ")
        )));
    }

    let build_dir = code_path.parent().unwrap_or_else(|| Path::new("."));
    if !allow_reentrant {
        check_no_reentrant(build_dir, map_path, &map_text, &syms, asm_prefix)?;
    }
    let usb_isr_reach = check_isr_oseg_and_calls(build_dir, true, &syms, asm_prefix)?;
    let mscf = check_mscf(&code, &v3_bytes, &syms, true)?;
    let has_osd = (mscf.cap_flags & 0x40) != 0;

    let (expected_kind, expected_file_size) = if has_osd {
        if v3_bytes.len() != OSD_SLOT0_PADDED_END {
            return Err(check_err(format!(
                "MS_CAP_OSD requires {OSD_SLOT0_PADDED_END} B V3b container, got {} B",
                v3_bytes.len()
            )));
        }
        if v3_bytes[V3_TRAILER_END..OSD_SLOT0_OFFSET]
            .iter()
            .any(|&b| b != 0xFF)
        {
            return Err(check_err(
                "V3b inter-section pad 0x18034..0x19FFF is not all 0xFF",
            ));
        }
        if v3_bytes[OSD_SLOT0_OFFSET + OSD_BYTE_LEN..OSD_SLOT0_PADDED_END]
            .iter()
            .any(|&b| b != 0xFF)
        {
            return Err(check_err(
                "V3b trailing page pad 0x1C71A..0x1C7FF is not all 0xFF",
            ));
        }
        if v3_bytes[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN]
            .iter()
            .all(|&b| b == 0xFF)
        {
            return Err(check_err(
                "V3b OSD slot 0 at 0x1A000..0x1C719 is blank 0xFF",
            ));
        }
        (ContainerKind::V3bBankedOsd, OSD_SLOT0_PADDED_END)
    } else {
        if v3_bytes.len() != V3_TRAILER_END {
            return Err(check_err(format!(
                "non-OSD V3 build must be {V3_TRAILER_END} B V3a container, got {} B",
                v3_bytes.len()
            )));
        }
        (ContainerKind::V3Banked, V3_TRAILER_END)
    };

    let _ = roundtrip_verify(&v3_bytes)?;
    let proto_rep = check_proto_container(
        &v3_bytes,
        expected_kind,
        V3_BANKED_CODE_LEN,
        Some((expected_file_size, has_osd)),
    )?;
    let edid_bytes = extract_single_edid(&v3_bytes, &code[mscf.edid_addr..mscf.edid_addr + 256])?;
    run_edid_decode_bytes(&edid_bytes)?;
    let edid_sum = &proto_rep.edids[0].summary;
    let mon = edid_sum.monitor_name.as_deref().unwrap_or("None");
    let cdate = proto_rep.compile_date.as_deref().unwrap_or("None");
    let v3_tag = if has_osd {
        "v3b_inspect=OK(116736B,osd_slot0=present)"
    } else {
        "v3_inspect=OK"
    };
    let inspect_note = format!(
        "{v3_tag} hsum=0x{:04X} csum=0x{:04X} roundtrip=OK edid={}/{}(edid-decode=PASS) compile_date={cdate}",
        proto_rep.stored_header_sum, proto_rep.stored_code_sum, edid_sum.manufacturer, mon
    );

    let cseg_len = areas.get("CSEG").map_or(0, |a| a.1);
    let const_len = areas.get("CONST").map_or(0, |a| a.1);
    let xinit_len = areas.get("XINIT").map_or(0, |a| a.1);
    println!(
        "PASS V3 static checks: HOME_end=0x{home_end:04X} \
         (CSEG={cseg_len}B CONST={const_len}B XINIT={xinit_len}B) \
         BANK0={b0_len}B(end=0x{:05X}) BANK1={b1_len}B(end=0x{:05X}) \
         XRAM_end=0x{xram_end:04X}(XSEG={l_xseg}B,XISEG={l_xiseg}B) PSEG={l_pseg}B \
         BSEG={l_bseg}b({l_bseg_bytes}B) stack_start=0x{stack_start:02X} free_stack={free_stack}B \
         movx_ri=0 sfr_ff=(r:0,w:{}) isr_vecs=4/4 \
         usb_isr_fns={usb_isr_reach}(HOME,oseg=0,lib=0) \
         mscf=0x{:04X}(tgt=0x{:02X},cap=0x{:02X},edid=0x{:04X},crc=0x{:04X}) {inspect_note}",
        b0_lo + b0_len,
        b1_lo + b1_len,
        sfr_ff_w.len(),
        mscf.offset,
        mscf.target_id,
        mscf.cap_flags,
        mscf.edid_addr,
        mscf.crc16
    );
    Ok(())
}

pub fn run_cli(args: CheckStaticArgs) -> Result<(), FwtoolError> {
    if args.min_free_stack > 256 {
        return Err(check_err(format!(
            "invalid --min-free-stack {} (expected 0..=256)",
            args.min_free_stack
        )));
    }
    let asm_prefix = args.asm_prefix.as_deref();
    if args.v3 && args.paths.len() == 3 {
        return run_v3(
            &args.paths[0],
            &args.paths[1],
            &args.paths[2],
            asm_prefix,
            args.allow_reentrant,
            args.min_free_stack,
        );
    }
    if !args.v3 && args.paths.len() == 4 {
        return run_v2(
            &args.paths[0],
            &args.paths[1],
            &args.paths[2],
            &args.paths[3],
            asm_prefix,
            args.allow_reentrant,
            args.min_free_stack,
        );
    }
    Err(check_err(
        "usage: ms213x-fwtool check-static [--asm-prefix PFX] RAW MAP MEM V2BIN | --v3 [--asm-prefix PFX] CODE MAP V3BIN",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_movx_ri_and_sfr_ff_sites() {
        let mut code = vec![0x00u8; 0x20];
        // MOVX A,@R0 at 0x001B
        code[0x1B] = 0xE2;
        // MOV 0xFF, A at 0x001C (2 bytes: F5 FF)
        code[0x1C] = 0xF5;
        code[0x1D] = 0xFF;
        // MOV A, 0xFF at 0x001E (2 bytes: E5 FF)
        code[0x1E] = 0xE5;
        code[0x1F] = 0xFF;

        let mut areas = BTreeMap::new();
        areas.insert("HOME".to_string(), (0x0000, 0x0020));

        let (movx, ffw, ffr) = scan_instructions(&code, &areas, true).unwrap();
        assert_eq!(movx, vec![(0x1B, 0xE2)]);
        assert_eq!(ffw, vec![(0x1C, 0xF5)]);
        assert_eq!(ffr, vec![(0x1E, 0xE5)]);
    }

    #[test]
    fn parses_asm_labels_and_calls() {
        assert_eq!(parse_label_symbol("_usb_isr:"), Some("_usb_isr"));
        assert_eq!(parse_label_symbol("_foo::"), Some("_foo"));
        assert_eq!(parse_label_symbol("00101$:"), None);
        assert_eq!(
            parse_call_target("lcall _dma_read_xdata"),
            Some("_dma_read_xdata")
        );
        assert_eq!(parse_call_target("ljmp _cfg_hid_cmd"), Some("_cfg_hid_cmd"));
        assert_eq!(parse_call_target("mov a, r7"), None);
        assert_eq!(
            parse_banked_target_load("mov\tr0,#_video_init"),
            Some("_video_init")
        );
        assert_eq!(
            parse_banked_target_load("mov r0, #_hdmi_rx_poll"),
            Some("_hdmi_rx_poll")
        );
        assert_eq!(
            parse_banked_target_load("mov\tr1,#(_video_init >> 8)"),
            None
        );
    }

    #[test]
    fn enforces_bseg_16_bit_and_2_byte_limits() {
        let ok_map = "\
C:   00000000  s_BSEG
C:   00000002  l_BSEG_BYTES
C:   0000000E  l_BSEG
C:   00000020  s_BSEG_BYTES
BSEG_BYTES                         00000020    00000002 =           2. bytes (REL,CON)
";
        assert_eq!(
            check_bseg(&parse_map_symbols(ok_map), &parse_map_areas(ok_map)).unwrap(),
            (0x0E, 2)
        );

        let max_map = "\
C:   00000002  l_BSEG_BYTES
C:   00000010  l_BSEG
BSEG_BYTES                         00000020    00000002 =           2. bytes (REL,CON)
";
        assert_eq!(
            check_bseg(&parse_map_symbols(max_map), &parse_map_areas(max_map)).unwrap(),
            (0x10, 2)
        );

        let over_bits_map = "\
C:   00000003  l_BSEG_BYTES
C:   00000011  l_BSEG
BSEG_BYTES                         00000020    00000003 =           3. bytes (REL,CON)
";
        let err = check_bseg(
            &parse_map_symbols(over_bits_map),
            &parse_map_areas(over_bits_map),
        )
        .unwrap_err();
        assert!(err.to_string().contains("l_BSEG 0x11"));

        let over_bytes_map = "\
C:   00000010  l_BSEG
BSEG_BYTES                         00000020    00000003 =           3. bytes (REL,CON)
";
        let err = check_bseg(
            &parse_map_symbols(over_bytes_map),
            &parse_map_areas(over_bytes_map),
        )
        .unwrap_err();
        assert!(err.to_string().contains("l_BSEG_BYTES 3 B"));
    }

    #[test]
    fn enforces_min_free_stack_80_bytes() {
        let ok_map = "     000000B0  __start__stack                     main\n";
        assert_eq!(
            check_free_stack(&parse_map_symbols(ok_map), None, MIN_FREE_STACK_BYTES).unwrap(),
            (0xB0, 80)
        );

        let low_map = "     000000B1  __start__stack                     main\n";
        let err =
            check_free_stack(&parse_map_symbols(low_map), None, MIN_FREE_STACK_BYTES).unwrap_err();
        assert!(err.to_string().contains("< 80 B"));

        let mem_low = "Stack starts at: 0xB0 (sp set to 0xAF) with 79 bytes available.\n";
        let err_mem = check_free_stack(
            &parse_map_symbols(ok_map),
            Some(mem_low),
            MIN_FREE_STACK_BYTES,
        )
        .unwrap_err();
        assert!(err_mem.to_string().contains("< 80 B"));
    }

    #[test]
    fn rejects_reentrant_bp_in_map_and_listings() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/test_tmp")
            .join(format!("check_static_reent_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let map_path = base.join("fw.map");
        let clean_asm = base.join("pfx__main.asm");
        fs::write(
            &clean_asm,
            "\t.area CSEG (CODE)\n_main:\n\tmov a, r7\n\tret\n",
        )
        .unwrap();

        let clean_map = "     00000070  __start__stack                     main\n";
        check_no_reentrant(
            &base,
            &map_path,
            clean_map,
            &parse_map_symbols(clean_map),
            Some("pfx__"),
        )
        .unwrap();

        let bp_map = "     00000008  _bp                                _bp\n";
        let err_map = check_no_reentrant(
            &base,
            &map_path,
            bp_map,
            &parse_map_symbols(bp_map),
            Some("pfx__"),
        )
        .unwrap_err();
        assert!(err_map.to_string().contains("_bp"));

        let bad_rst = base.join("pfx__bad.rst");
        fs::write(
            &bad_rst,
            "      0000AA C0 08            [24]  197 \tpush\t_bp\n",
        )
        .unwrap();
        let err_rst = check_no_reentrant(
            &base,
            &map_path,
            clean_map,
            &parse_map_symbols(clean_map),
            Some("pfx__"),
        )
        .unwrap_err();
        assert!(err_rst.to_string().contains("_bp"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn mscf_requires_flash_save_cap_flag() {
        let mut edid = [0u8; 256];
        edid[0..8].copy_from_slice(&EDID_HEADER);
        edid[126] = 1;
        let sum0: u8 = edid[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[127] = 0u8.wrapping_sub(sum0);
        edid[128] = 0x02;
        edid[129] = 0x03;
        let sum1: u8 = edid[128..255].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[255] = 0u8.wrapping_sub(sum1);

        let build = |cap_flags: u8| {
            let mut code = vec![0u8; 512];
            let edid_addr = 0x0040usize;
            let mscf_addr = 0x0160usize;
            code[edid_addr..edid_addr + 256].copy_from_slice(&edid);
            let mut blob = [0u8; MSCF_BLOB_LEN];
            blob[0..4].copy_from_slice(&MSCF_MAGIC);
            blob[4] = MSCF_SCHEMA_VER;
            blob[5] = MSCF_BLOB_LEN as u8;
            blob[6] = TARGET_MS2131;
            blob[7] = cap_flags;
            blob[11] = MSCF_POLICY_OFFSET;
            blob[12..14].copy_from_slice(&(edid_addr as u16).to_le_bytes());
            blob[14..16].copy_from_slice(&MSCF_EDID_LEN.to_le_bytes());
            let crc = crc16_ccitt_false(&blob[0..46]);
            blob[46..48].copy_from_slice(&crc.to_le_bytes());
            code[mscf_addr..mscf_addr + MSCF_BLOB_LEN].copy_from_slice(&blob);
            let mut bin = vec![0u8; HEADER_LEN + code.len()];
            bin[HEADER_LEN..].copy_from_slice(&code);
            let mut syms = BTreeMap::new();
            syms.insert("_ms_cfg_default".to_string(), mscf_addr as u32);
            syms.insert("_fallback_edid".to_string(), edid_addr as u32);
            syms.insert("_cfg_hid_cmd".to_string(), 0x0010u32);
            (code, bin, syms)
        };

        let (code_ok, bin_ok, syms_ok) = build(0x91);
        let summary = check_mscf(&code_ok, &bin_ok, &syms_ok, false).unwrap();
        assert_eq!(summary.cap_flags, 0x91);

        let (code_bad, bin_bad, syms_bad) = build(0x81);
        let err = check_mscf(&code_bad, &bin_bad, &syms_bad, false).unwrap_err();
        assert!(err.to_string().contains("MS_CAP_FLASH_SAVE"));
    }

    #[test]
    fn enforces_v2_cold_rst_bounds_and_no_overlap() {
        let mut syms = BTreeMap::new();
        syms.insert("_crt_cold_reset_handoff".to_string(), 0xFBE6);
        let mut areas = BTreeMap::new();
        areas.insert("CSEG".to_string(), (0x009F, 0xEDEF));
        areas.insert("CONST".to_string(), (0xEE8E, 0x0CCF));
        areas.insert("XINIT".to_string(), (0xFB5D, 0x0001));
        areas.insert("COLD_RST".to_string(), (0xFBE6, 0x0019));
        assert_eq!(
            check_v2_cold_rst(&syms, &areas).unwrap(),
            (0xFBE6, 0xFBFF, 136)
        );

        let mut low_areas = areas.clone();
        low_areas.insert("COLD_RST".to_string(), (0xDA77, 0x0019));
        let mut low_syms = BTreeMap::new();
        low_syms.insert("_crt_cold_reset_handoff".to_string(), 0xDA77);
        assert!(
            check_v2_cold_rst(&low_syms, &low_areas)
                .unwrap_err()
                .to_string()
                .contains("below 0xFB00")
        );

        let mut unpinned_areas = areas.clone();
        unpinned_areas.insert("COLD_RST".to_string(), (0xFB80, 0x0019));
        let mut unpinned_syms = BTreeMap::new();
        unpinned_syms.insert("_crt_cold_reset_handoff".to_string(), 0xFB80);
        assert!(
            check_v2_cold_rst(&unpinned_syms, &unpinned_areas)
                .unwrap_err()
                .to_string()
                .contains("expected pinned 0xFBE6")
        );

        let mut over_areas = areas.clone();
        over_areas.insert("COLD_RST".to_string(), (0xFBE6, 0x001B));
        assert!(
            check_v2_cold_rst(&syms, &over_areas)
                .unwrap_err()
                .to_string()
                .contains("exceeds 0xFC00")
        );

        let mut overlap_areas = areas;
        overlap_areas.insert("XINIT".to_string(), (0xFBE6, 0x0001));
        assert!(
            check_v2_cold_rst(&syms, &overlap_areas)
                .unwrap_err()
                .to_string()
                .contains("overlaps COLD_RST")
        );
    }

    fn build_isr_fixture_asm(helper0_body: &str, extra: &str, module: &str, area: &str) -> String {
        let mut lines = vec![
            format!("\t.module {module}"),
            format!("\t.area {area} (CODE)"),
            "_timer0_isr:\n\treti".to_string(),
            "_int1_isr:\n\treti".to_string(),
            "_fps_lock_irq:\n\treti".to_string(),
            "_usb_isr:".to_string(),
            "\tlcall\t_dma_read_xdata".to_string(),
            "\tlcall\t_cfg_hid_cmd".to_string(),
        ];
        for i in 0..22 {
            lines.push(format!("\tlcall\t_helper_{i}"));
        }
        lines.push("\treti".to_string());
        lines.push("_dma_read_xdata:\n\tret".to_string());
        lines.push(format!("_helper_0:\n{helper0_body}"));
        for i in 1..22 {
            lines.push(format!("_helper_{i}:\n\tret"));
        }
        if !extra.is_empty() {
            lines.push(extra.to_string());
        }
        lines.join("\n") + "\n"
    }

    fn build_main_stub_asm(v3: bool, extra_main_body: &str) -> String {
        if !v3 {
            format!(
                "\t.module main\n\
                 \t.area CSEG (CODE)\n\
                 _main:\n\
                 \tlcall\t_video_init\n\
                 \tlcall\t_hdmi_rx_poll\n\
                 {extra_main_body}\
                 \tret\n\
                 _video_init:\n\tret\n\
                 _hdmi_rx_poll:\n\tret\n"
            )
        } else {
            format!(
                "\t.module main\n\
                 \t.area HOME (CODE)\n\
                 _main:\n\
                 \tmov\tr0,#_video_init\n\
                 \tmov\tr1,#(_video_init >> 8)\n\
                 \tmov\tr2,#(_video_init >> 16)\n\
                 \tlcall\t__sdcc_banked_call\n\
                 \tmov\tr0,#_hdmi_rx_poll\n\
                 \tmov\tr1,#(_hdmi_rx_poll >> 8)\n\
                 \tmov\tr2,#(_hdmi_rx_poll >> 16)\n\
                 \tlcall\t__sdcc_banked_call\n\
                 {extra_main_body}\
                 \tret\n"
            )
        }
    }

    #[test]
    fn isr_and_cfg_hid_cmd_reject_nvs_flash_write_reachability() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/test_tmp")
            .join(format!("check_static_nvs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let syms = BTreeMap::new();
        fs::write(base.join("pfx__main.asm"), build_main_stub_asm(false, "")).unwrap();
        let base_asm = build_isr_fixture_asm("\tret", "", "irq", "CSEG");

        let asm_path = base.join("pfx__isr.asm");
        fs::write(&asm_path, format!("{base_asm}_cfg_hid_cmd:\n\tret\n")).unwrap();
        assert!(check_isr_oseg_and_calls(&base, false, &syms, Some("pfx__")).unwrap() >= 20);

        for bad_sym in ["_nvs_do_save", "_nvs_do_reset", "_spi_erase_4k_only"] {
            let bad_usb = build_isr_fixture_asm(
                &format!("\tlcall\t{bad_sym}\n\tret"),
                &format!("_cfg_hid_cmd:\n\tret\n{bad_sym}:\n\tret"),
                "irq",
                "CSEG",
            );
            fs::write(&asm_path, bad_usb).unwrap();
            let err = check_isr_oseg_and_calls(&base, false, &syms, Some("pfx__")).unwrap_err();
            assert!(err.to_string().contains("forbidden NVS/4K flash function"));
        }

        for bad_cfg in [
            "_spi_write_cur",
            "_spi_erase_sector_cur",
            "_spi_erase_fw_region",
            "_spi_read_cur",
            "_spi_flash_size_bytes",
        ] {
            fs::write(
                &asm_path,
                format!("{base_asm}_cfg_hid_cmd:\n\tlcall\t{bad_cfg}\n\tret\n{bad_cfg}:\n\tret\n"),
            )
            .unwrap();
            let err = check_isr_oseg_and_calls(&base, false, &syms, Some("pfx__")).unwrap_err();
            assert!(err.to_string().contains("_cfg_hid_cmd"));
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn isr_rejects_non_isr_module_callee() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/test_tmp")
            .join(format!("check_static_non_isr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let syms = BTreeMap::new();
        fs::write(base.join("pfx__main.asm"), build_main_stub_asm(false, "")).unwrap();
        fs::write(
            base.join("pfx__reg_ops.asm"),
            "\t.module reg_ops\n\t.area CSEG (CODE)\n_xcopy:\n\tret\n",
        )
        .unwrap();
        fs::write(
            base.join("pfx__isr.asm"),
            build_isr_fixture_asm(
                "\tlcall\t_xcopy\n\tret",
                "_cfg_hid_cmd:\n\tret",
                "irq",
                "CSEG",
            ),
        )
        .unwrap();

        let err = check_isr_oseg_and_calls(&base, false, &syms, Some("pfx__")).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("non-ISR module function '_xcopy'"));
        assert!(msg.contains("module=reg_ops"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn isr_rejects_shared_helper_with_main_direct_and_banked() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/test_tmp")
            .join(format!("check_static_shared_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let syms = BTreeMap::new();
        fs::write(
            base.join("pfx__isr.asm"),
            build_isr_fixture_asm(
                "\tlcall\t_tx_cap_pat_xlat\n\tret",
                "_cfg_hid_cmd:\n\tret\n_tx_cap_pat_xlat:\n\tret",
                "irq",
                "CSEG",
            ),
        )
        .unwrap();
        fs::write(
            base.join("pfx__main.asm"),
            build_main_stub_asm(false, "\tlcall\t_tx_cap_pat_xlat\n"),
        )
        .unwrap();
        let err_v2 = check_isr_oseg_and_calls(&base, false, &syms, Some("pfx__")).unwrap_err();
        assert!(err_v2.to_string().contains(
            "non-reentrant function(s) reachable from both _usb_isr and _main: _tx_cap_pat_xlat"
        ));

        let mut v3_syms = BTreeMap::new();
        v3_syms.insert("_timer0_isr".to_string(), 0x0100u32);
        v3_syms.insert("_int1_isr".to_string(), 0x0110u32);
        v3_syms.insert("_fps_lock_irq".to_string(), 0x0120u32);

        fs::write(
            base.join("pfx__isr.asm"),
            build_isr_fixture_asm(
                "\tlcall\t_uvc_want_stream\n\tret",
                "_cfg_hid_cmd:\n\tret\n_uvc_want_stream:\n\tret\n\
                 _uvc_stream_start:\n\tlcall\t_uvc_internal\n\tret\n_uvc_internal:\n\tret",
                "irq",
                "HOME",
            ),
        )
        .unwrap();
        fs::write(base.join("pfx__main.asm"), build_main_stub_asm(true, "")).unwrap();
        fs::write(
            base.join("pfx__hdmi_rx.asm"),
            "\t.module hdmi_rx\n\t.area BANK1 (CODE)\n_hdmi_rx_poll:\n\tret\n",
        )
        .unwrap();
        fs::write(
            base.join("pfx__video_v3.asm"),
            "\t.module video_v3\n\t.area BANK0 (CODE)\n\
             _video_init:\n\
             \tmov\tr0,#_uvc_want_stream\n\
             \tmov\tr1,#(_uvc_want_stream >> 8)\n\
             \tmov\tr2,#(_uvc_want_stream >> 16)\n\
             \tlcall\t__sdcc_banked_call\n\
             \tret\n",
        )
        .unwrap();
        let err_lcall = check_isr_oseg_and_calls(&base, true, &v3_syms, Some("pfx__")).unwrap_err();
        assert!(err_lcall.to_string().contains(
            "non-reentrant function(s) reachable from both _usb_isr and _main: _uvc_want_stream"
        ));

        fs::write(
            base.join("pfx__video_v3.asm"),
            "\t.module video_v3\n\t.area BANK0 (CODE)\n\
             _video_init:\n\
             \tmov\tr0,#_uvc_want_stream\n\
             \tmov\tr1,#(_uvc_want_stream >> 8)\n\
             \tmov\tr2,#(_uvc_want_stream >> 16)\n\
             \tljmp\t__sdcc_banked_call\n",
        )
        .unwrap();
        let err_ljmp = check_isr_oseg_and_calls(&base, true, &v3_syms, Some("pfx__")).unwrap_err();
        assert!(err_ljmp.to_string().contains(
            "non-reentrant function(s) reachable from both _usb_isr and _main: _uvc_want_stream"
        ));

        fs::write(
            base.join("pfx__isr.asm"),
            build_isr_fixture_asm(
                "\tlcall\t_uvc_internal\n\tret",
                "_cfg_hid_cmd:\n\tret\n\
                 _uvc_stream_start:\n\tlcall\t_uvc_internal\n\tret\n_uvc_internal:\n\tret",
                "irq",
                "HOME",
            ),
        )
        .unwrap();
        fs::write(
            base.join("pfx__video_v3.asm"),
            "\t.module video_v3\n\t.area BANK0 (CODE)\n\
             _video_init:\n\
             \tmov\tr0,#_uvc_stream_start\n\
             \tmov\tr1,#(_uvc_stream_start >> 8)\n\
             \tmov\tr2,#(_uvc_stream_start >> 16)\n\
             \tljmp\t__sdcc_banked_call\n",
        )
        .unwrap();
        assert!(check_isr_oseg_and_calls(&base, true, &v3_syms, Some("pfx__")).unwrap() >= 20);

        fs::write(
            base.join("pfx__main.asm"),
            "\t.module main\n\t.area HOME (CODE)\n_main:\n\tlcall\t_video_init\n\tret\n",
        )
        .unwrap();
        let err_floor = check_isr_oseg_and_calls(&base, true, &v3_syms, Some("pfx__")).unwrap_err();
        assert!(
            err_floor
                .to_string()
                .contains("_main call-graph parse incomplete")
        );

        let _ = fs::remove_dir_all(&base);
    }
}
