// SPDX-License-Identifier: GPL-2.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::fwtool::ihex::write_ihex_file;
use clap::Args;

use crate::EmuError;
use crate::cpu::{Bus, C51, PlainBus, is_std_sfr};
use crate::fixtures::{FORBIDDEN_SPI_OPS, find_s51, gd};
use crate::periph::{
    ChipModel, ChipModelConfig, CodecI2cConfig, HostStep, ModelLevel, Snapshot, StepOutcome,
    StepResult,
};

pub const UCSIM_GUARD_SCR: &str = "\
fill xram 0 0xffff 0xa5
set mem xram 0x1fd0 0x3c 0xc3 0x10 0x11 0x12 0x13 0x14 0x15
set mem xram 0x1ff8 0xe0 0xe1 0xe2 0xe3 0xe4 0xe5 0xe6 0xe7
set mem xram 0x7f02 0x5a
break sfr w 0xa0
break xram w 0x1fd0
break xram w 0x1fff
break xram w 0x7f02
break @MAIN_PC@
run
dump xram 0x1fd0 0x1fff
dump xram 0x7f02 0x7f02
info reg
quit
";

fn parse_hex_u16(s: &str) -> Result<u16, String> {
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u16::from_str_radix(trimmed, 16).map_err(|e| format!("invalid hex u16 '{s}': {e}"))
}

#[derive(Debug, Clone, Args)]
pub struct RunArgs {
    /// Code image (flat `.raw` or banked `.code`).
    pub image: PathBuf,
    /// Optional register/XDATA initialization dump.
    #[arg(long)]
    pub init: Option<PathBuf>,
    /// Maximum instruction budget.
    #[arg(long, default_value_t = 5_000_000)]
    pub n: u64,
    /// Optional symbol table / manifest path.
    #[arg(long)]
    pub sym: Option<PathBuf>,
    /// Peripheral model preset (`none`, `model1`..`model4`, `host1`, `host_s`).
    #[arg(long)]
    pub model: Option<String>,
    /// Output prefix for trace/dump artifacts.
    #[arg(long, default_value = "run")]
    pub out: PathBuf,
    /// Optional SPI NOR flash image path.
    #[arg(long)]
    pub flash: Option<PathBuf>,
    /// Stuck-poll threshold (0 disables).
    #[arg(long, default_value_t = 20_000)]
    pub stuck: u64,
    /// Timer tick multiplier.
    #[arg(long, default_value_t = 1)]
    pub tmul: u64,
    /// Stop when PC reaches this hex address.
    #[arg(long, value_parser = parse_hex_u16)]
    pub until: Option<u16>,
    /// XDATA register base (hex, default 8000).
    #[arg(long, default_value = "8000", value_parser = parse_hex_u16)]
    pub regbase: u16,
    /// Stop after this many main loop passes (`PC == --loop`).
    #[arg(long, default_value_t = 0)]
    pub passes: u64,
    /// Main loop hex PC address for `--passes`.
    #[arg(long = "loop", value_parser = parse_hex_u16)]
    pub loop_pc: Option<u16>,
    /// File of `ADDR=VAL` hex pairs for power-up XDATA.
    #[arg(long)]
    pub raminit: Option<PathBuf>,
    /// Comma list `SFR=VAL` (hex) of port pin masks.
    #[arg(long, default_value = "")]
    pub pins: String,
    /// Comma list of XDATA hex addresses below `--regbase` whose writes are printed.
    #[arg(long, default_value = "")]
    pub watch: String,
    /// `LO:HI` hex XDATA range below `--regbase` whose reads are counted.
    #[arg(long)]
    pub rwatch: Option<String>,
    /// Tally MOVC fetches from 0x8000 and above by bank.
    #[arg(long)]
    pub movc: bool,
    /// Write XDATA >= regbase write trace with call context as TSV.
    #[arg(long)]
    pub wtsv: Option<PathBuf>,
    /// `LO:HI` decimal instruction window for call listing.
    #[arg(long)]
    pub calls: Option<String>,
    /// `LO:HI` decimal instruction window for PC trace.
    #[arg(long)]
    pub pct: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct XcheckBankedArgs {
    /// Banked `.code` image path.
    pub code: PathBuf,
    /// Number of bank-switch pieces to cross-check against `s51`/`ucsim_51`.
    #[arg(default_value_t = 12)]
    pub pieces: usize,
    /// Working directory for temporary flat Intel HEX bank files.
    #[arg(default_value = ".")]
    pub workdir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcheckSummary {
    pub pieces: usize,
    pub differing: usize,
    pub bank_seq: String,
}

pub fn host1_script() -> Vec<HostStep> {
    vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_address", [0, 5, 7, 0, 0, 0, 0, 0]),
        HostStep::control_in("cfg9", gd(2, 0, 9, 0)),
        HostStep::control_in("cfg", gd(2, 0, 1304, 0)),
        HostStep::control_in("bos", gd(15, 0, 22, 0)),
        HostStep::control_in("str0", gd(3, 0, 255, 0)),
        HostStep::control_in("str1", gd(3, 1, 255, 0x0409)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in("set_config", [0, 9, 1, 0, 0, 0, 0, 0]),
        HostStep::control_in("hid_report_desc", [0x81, 6, 0, 0x22, 4, 0, 23, 0]),
        HostStep::control_in("uvc_probe_get_cur", [0xA1, 0x81, 0, 1, 1, 0, 26, 0]),
        HostStep::control_out(
            "hid_set_report_peek_1FC1",
            [0x21, 9, 1, 3, 4, 0, 9, 0],
            vec![1, 0xB5, 0x1F, 0xC1, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("hid_get_report", [0xA1, 1, 1, 3, 4, 0, 9, 0]),
        HostStep::control_out(
            "hid_set_report0_peek_1FC1",
            [0x21, 9, 0, 3, 4, 0, 8, 0],
            vec![0xB5, 0x1F, 0xC1, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("hid_get_report0", [0xA1, 1, 0, 3, 4, 0, 8, 0]),
        HostStep::control_out(
            "hid_set_report0_peek_F007",
            [0x21, 9, 0, 3, 4, 0, 8, 0],
            vec![0xB5, 0xF0, 0x07, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("hid_get_report0", [0xA1, 1, 0, 3, 4, 0, 8, 0]),
        HostStep::control_in("bogus_vendor_req", [0xC0, 0x77, 0, 0, 0, 0, 4, 0]),
    ]
}

pub fn host_s_script_for_hid(hid_if: u8) -> Vec<HostStep> {
    vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_address", [0, 5, 7, 0, 0, 0, 0, 0]),
        HostStep::control_in("cfg9", gd(2, 0, 9, 0)),
        HostStep::control_in("cfg", gd(2, 0, 4096, 0)),
        HostStep::control_in("bos", gd(15, 0, 255, 0)),
        HostStep::control_in("str0", gd(3, 0, 255, 0)),
        HostStep::control_in("str1", gd(3, 1, 255, 0x0409)),
        HostStep::control_in("str2", gd(3, 2, 255, 0x0409)),
        HostStep::control_in("str3", gd(3, 3, 255, 0x0409)),
        HostStep::control_in("set_config", [0, 9, 1, 0, 0, 0, 0, 0]),
        HostStep::control_in("hid_report_desc", [0x81, 6, 0, 0x22, hid_if, 0, 255, 0]),
        HostStep::control_in("uvc_probe_get_cur", [0xA1, 0x81, 0, 1, 1, 0, 26, 0]),
        HostStep::control_out(
            "hid_set_report_peek_1FC1",
            [0x21, 9, 1, 3, hid_if, 0, 9, 0],
            vec![1, 0xB5, 0x1F, 0xC1, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("hid_get_report", [0xA1, 1, 1, 3, hid_if, 0, 9, 0]),
        HostStep::control_out(
            "hid_set_report_peek_F007",
            [0x21, 9, 1, 3, hid_if, 0, 9, 0],
            vec![1, 0xB5, 0xF0, 0x07, 0, 0, 0, 0, 0],
        ),
        HostStep::control_in("hid_get_report", [0xA1, 1, 1, 3, hid_if, 0, 9, 0]),
        HostStep::control_in("bogus_vendor_req", [0xC0, 0x77, 0, 0, 0, 0, 4, 0]),
    ]
}

pub fn host_s_script() -> Vec<HostStep> {
    host_s_script_for_hid(4)
}

#[derive(Debug, Clone)]
pub struct ProfileOptions {
    pub cfg: ChipModelConfig,
    pub max_insns: Option<u64>,
    pub poison_xram: bool,
    pub check_invariants: bool,
    pub check_forbidden_spi: bool,
    pub check_pin_mux: bool,
    pub check_canaries: bool,
    pub check_dwc3_protocol: bool,
    pub done_grace_insns: u64,
    pub x3f02_canary: bool,
    pub audit_ea0_and_banks: bool,
    pub bank_shadow_addr: Option<u8>,
    pub max_ea0_limit: Option<u64>,
    pub wait_for_idle_ring: bool,
}

impl Default for ProfileOptions {
    fn default() -> Self {
        Self {
            cfg: ChipModelConfig::default(),
            max_insns: None,
            poison_xram: true,
            check_invariants: true,
            check_forbidden_spi: true,
            check_pin_mux: true,
            check_canaries: true,
            check_dwc3_protocol: true,
            done_grace_insns: 15_000,
            x3f02_canary: false,
            audit_ea0_and_banks: false,
            bank_shadow_addr: None,
            max_ea0_limit: Some(100_000),
            wait_for_idle_ring: false,
        }
    }
}

impl ProfileOptions {
    pub fn v2(speed: u8) -> Self {
        Self {
            cfg: ChipModelConfig::v2(speed),
            ..Self::default()
        }
    }

    pub fn v3(speed: u8) -> Self {
        Self {
            cfg: ChipModelConfig::v3(speed),
            x3f02_canary: true,
            ..Self::default()
        }
    }
}

#[derive(Debug)]
pub struct ProfileResult {
    pub cpu: C51,
    pub model: ChipModel,
    pub results: Vec<StepResult>,
    pub by_name: BTreeMap<String, Vec<StepResult>>,
    pub max_sp: u8,
    pub max_ea0_insns: u64,
    pub max_ea0_audit: u64,
    pub bank_mismatches: usize,
    pub isr_banked_hits: usize,
}

impl ProfileResult {
    pub fn first(&self, name: &str) -> Result<&StepResult, EmuError> {
        self.by_name
            .get(name)
            .and_then(|v| v.first())
            .ok_or_else(|| EmuError::Assertion(format!("missing host step '{name}'")))
    }

    pub fn first_bytes(&self, name: &str) -> Result<&[u8], EmuError> {
        let step = self.first(name)?;
        step.outcome.as_bytes().ok_or_else(|| {
            EmuError::Assertion(format!(
                "step '{name}' returned {:?}, expected Data bytes",
                step.outcome
            ))
        })
    }

    pub fn all(&self, name: &str) -> &[StepResult] {
        self.by_name.get(name).map_or(&[], Vec::as_slice)
    }

    pub fn snapshot(&self, label: &str) -> Result<&Snapshot, EmuError> {
        self.model
            .snapshots
            .get(label)
            .ok_or_else(|| EmuError::Assertion(format!("missing snapshot '{label}'")))
    }
}

pub fn run_profile_with_hook<F>(
    code: &[u8],
    flash_bytes: &[u8],
    script: Vec<HostStep>,
    opts: ProfileOptions,
    pre_run: F,
) -> Result<ProfileResult, EmuError>
where
    F: FnOnce(&mut C51, &mut ChipModel),
{
    let script_len = script.len();
    let max_insns = opts
        .max_insns
        .unwrap_or_else(|| (1_000_000 + (script_len as u64) * 350_000).max(12_000_000));

    let mut cpu = C51::new(code);
    if opts.poison_xram {
        cpu.x[0..0x8000].fill(0xA5);
    }

    let mut model = ChipModel::new(&mut cpu, opts.cfg, flash_bytes.to_vec(), script);

    let mirror_len = flash_bytes.len().min(0x30);
    cpu.x[0x1FD0..0x1FD0 + mirror_len].copy_from_slice(&flash_bytes[..mirror_len]);
    if opts.check_canaries {
        cpu.x[0x7F02] = 0x5A;
        if opts.x3f02_canary {
            cpu.x[0x3F02] = 0x5A;
        }
    }
    let hdr_before: [u8; 0x30] = cpu.x[0x1FD0..0x2000]
        .try_into()
        .expect("0x1FD0..0x2000 is 48 bytes");

    pre_run(&mut cpu, &mut model);

    let mut max_sp: u8 = 0;
    let mut ea_seen = false;
    let mut cur_ea0: u64 = 0;
    let mut cur_ea0_pc: u16 = 0;
    let mut max_ea0_insns: u64 = 0;
    let mut max_ea0_pc: u16 = 0;
    let mut cur_audit_ea0: u64 = 0;
    let mut max_ea0_audit: u64 = 0;
    let mut bank_mismatches: usize = 0;
    let mut isr_banked_hits: usize = 0;
    let mut done_at: Option<u64> = None;
    let audit_ea0 = opts.audit_ea0_and_banks && cpu.is_banked();

    for _ in 0..max_insns {
        if audit_ea0 {
            let pc = cpu.pc;
            if !cpu.insvc.is_empty() && pc >= 0x8000 {
                isr_banked_hits += 1;
            }
            if pc >= 0x8000 {
                if let Some(bsa) = opts.bank_shadow_addr {
                    if cpu.bank != cpu.ram[usize::from(bsa)] {
                        bank_mismatches += 1;
                    }
                }
            }
        }

        cpu.step(&mut model)?;

        let sp = cpu.sfr[0x81];
        if sp > max_sp {
            max_sp = sp;
        }

        if (cpu.sfr[0xA8] & 0x80) != 0 {
            if !ea_seen {
                ea_seen = true;
                model.ea_seen = true;
            }
            cur_ea0 = 0;
            cur_audit_ea0 = 0;
        } else if ea_seen && cpu.insvc.is_empty() {
            if cur_ea0 == 0 {
                cur_ea0_pc = cpu.pc;
            }
            cur_ea0 += 1;
            if cur_ea0 > max_ea0_insns {
                max_ea0_insns = cur_ea0;
                max_ea0_pc = cur_ea0_pc;
            }
            if model.audit_bus {
                cur_audit_ea0 += 1;
                if cur_audit_ea0 > max_ea0_audit {
                    max_ea0_audit = cur_audit_ea0;
                }
            }
        }

        model.tick(&mut cpu);
        if let Some(err) = model.error.take() {
            return Err(EmuError::Assertion(err));
        }
        if model.power_cut_triggered {
            break;
        }

        if model.results.len() == script_len || (opts.wait_for_idle_ring && model.idx >= script_len)
        {
            if model.cold_reset_triggered.is_some()
                && !model.wait_cold_reset
                && model.idx >= script_len
                && model.results.len() == script_len
            {
                break;
            }

            let finished = if opts.wait_for_idle_ring {
                model.idx >= script_len
                    && !model.has_active_transfer()
                    && model.wait_reenum_target.is_none()
                    && !model.wait_cold_reset
                    && model.evq.is_empty()
                    && !model.pending_nrdy
                    && (model.rega_c40c_gevntcount & 0xFFFC) == 0
            } else {
                model.results.len() == script_len
                    && !model.has_active_transfer()
                    && model.evq.is_empty()
            };

            if finished {
                if let Some(t) = done_at {
                    // Never stop mid-EA=0 critical section (e.g. a 4-byte 0xE000 quartet)
                    // or mid-main-loop CJC8988 bit-banged I2C transfer (PIN_MUX[4] == 0).
                    let ea_enabled = (cpu.sfr[0xA8] & 0x80) != 0;
                    let codec_i2c_inflight = (cpu.x[0xF01F] & 0x10) == 0
                        && cpu.icount < t + opts.done_grace_insns + 600_000;
                    if cpu.icount >= t + opts.done_grace_insns
                        && !codec_i2c_inflight
                        && (ea_enabled || cpu.icount >= t + opts.done_grace_insns + 128)
                    {
                        break;
                    }
                } else {
                    done_at = Some(cpu.icount);
                }
            }
        }
    }

    if opts.check_invariants {
        if !model.power_cut_triggered && model.results.len() != script_len {
            let last = model.results.last().map(|r| r.name.as_str());
            return Err(EmuError::Assertion(format!(
                "only {}/{} steps completed (last={last:?})",
                model.results.len(),
                script_len
            )));
        }
        if model.cfg.unarmed_setup.is_none() && model.unarmed != 0 {
            return Err(EmuError::Assertion(format!(
                "unarmed SETUP count = {}",
                model.unarmed
            )));
        }
        if cpu.movx_ri != 0 {
            return Err(EmuError::Assertion(format!(
                "executed MOVX @Ri: {}",
                cpu.movx_ri
            )));
        }
        if max_sp > 0xF0 {
            return Err(EmuError::Assertion(format!(
                "max SP 0x{max_sp:02X} exceeded 0xF0"
            )));
        }
        if let Some(limit) = opts.max_ea0_limit {
            if max_ea0_insns > limit {
                return Err(EmuError::Assertion(format!(
                    "main-loop EA=0 lockout {max_ea0_insns} insns at pc=0x{max_ea0_pc:04X} exceeded {limit}"
                )));
            }
        }
        if opts.check_canaries {
            if cpu.x[0x1FD0..0x2000] != hdr_before {
                return Err(EmuError::Assertion("X:0x1FD0..0x1FFF was modified!".into()));
            }
            if cpu.x[0x7F02] != 0x5A {
                return Err(EmuError::Assertion(format!(
                    "X:0x7F02 was modified to 0x{:02X}!",
                    cpu.x[0x7F02]
                )));
            }
            if opts.x3f02_canary && cpu.x[0x3F02] != 0x5A {
                return Err(EmuError::Assertion(format!(
                    "X:0x3F02 was modified to 0x{:02X}!",
                    cpu.x[0x3F02]
                )));
            }
        }
        if !model.power_cut_triggered && opts.check_pin_mux && (cpu.x[0xF01F] & 0x10) != 0x10 {
            return Err(EmuError::Assertion(format!(
                "PIN_MUX (0xF01F) bit 4 not high at idle: 0x{:02X}",
                cpu.x[0xF01F]
            )));
        }
        if opts.check_forbidden_spi {
            for (cmd_bytes, _len) in &model.flash_log {
                if let Some(&op) = cmd_bytes.first() {
                    if FORBIDDEN_SPI_OPS.contains(&op) {
                        return Err(EmuError::Assertion(format!(
                            "forbidden SPI opcode 0x{op:02X} observed"
                        )));
                    }
                }
            }
        }
        if opts.check_dwc3_protocol && !model.dwc3_violations.is_empty() {
            return Err(EmuError::Assertion(format!(
                "DWC3 protocol violations ({}): {}",
                model.dwc3_violations.len(),
                model.dwc3_violations.join("; ")
            )));
        }
    }

    let results = model.results.clone();
    let mut by_name: BTreeMap<String, Vec<StepResult>> = BTreeMap::new();
    for step in &results {
        by_name
            .entry(step.name.clone())
            .or_default()
            .push(step.clone());
    }

    Ok(ProfileResult {
        cpu,
        model,
        results,
        by_name,
        max_sp,
        max_ea0_insns,
        max_ea0_audit,
        bank_mismatches,
        isr_banked_hits,
    })
}

pub fn run_profile(
    code: &[u8],
    flash_bytes: &[u8],
    script: Vec<HostStep>,
    opts: ProfileOptions,
) -> Result<ProfileResult, EmuError> {
    run_profile_with_hook(code, flash_bytes, script, opts, |_, _| {})
}

pub fn run_profile_v2(
    code: &[u8],
    flash_bytes: &[u8],
    script: Vec<HostStep>,
    speed: u8,
) -> Result<ProfileResult, EmuError> {
    run_profile(code, flash_bytes, script, ProfileOptions::v2(speed))
}

pub fn run_profile_s(
    code: &[u8],
    flash_bytes: &[u8],
    script: Vec<HostStep>,
    speed: u8,
) -> Result<ProfileResult, EmuError> {
    run_profile(code, flash_bytes, script, ProfileOptions::v3(speed))
}

#[allow(clippy::too_many_arguments)]
pub fn run_flash_profile(
    code: &[u8],
    flash_init: &[u8],
    script: Vec<HostStep>,
    v3: bool,
    reenum_addr: u16,
    speed: u8,
    p2_pin_mask: u8,
    max_insns: u64,
) -> Result<ProfileResult, EmuError> {
    let mut cfg = if v3 {
        ChipModelConfig::v3(speed)
    } else {
        ChipModelConfig::v2(speed)
    };
    cfg.writable_flash = true;
    cfg.reenum_flag_addr = Some(reenum_addr);
    cfg.p2_pin_mask = p2_pin_mask;
    cfg.track_xdata_writes = true;
    cfg.track_sfr_writes = true;

    let opts = ProfileOptions {
        cfg,
        max_insns: Some(max_insns),
        poison_xram: true,
        check_invariants: true,
        check_forbidden_spi: false,
        check_pin_mux: false,
        check_canaries: false,
        check_dwc3_protocol: true,
        done_grace_insns: 30_000,
        x3f02_canary: false,
        audit_ea0_and_banks: false,
        bank_shadow_addr: None,
        max_ea0_limit: None,
        wait_for_idle_ring: true,
    };

    run_profile(code, flash_init, script, opts)
}

#[allow(clippy::too_many_arguments)]
pub fn run_m4_sim(
    code: &[u8],
    flash_bytes: &[u8],
    script: Vec<HostStep>,
    v3: bool,
    syms: &BTreeMap<String, u32>,
    speed: u8,
    max_insns: u64,
    audit_ea0_and_banks: bool,
) -> Result<ProfileResult, EmuError> {
    let mut cfg = if v3 {
        ChipModelConfig::v3(speed)
    } else {
        let mut c = ChipModelConfig::v2(speed);
        if syms.contains_key("_codec_i2c_busy") {
            c.codec_i2c = Some(CodecI2cConfig {
                respond: true,
                stuck_scl_low: false,
            });
            c.p2_pin_mask = 0xFD;
        }
        c
    };
    cfg.gap = 3_000;
    cfg.track_sfr_writes = true;

    let mut bank_shadow_addr = None;
    if v3 {
        if let Some(&bs) = syms.get("__bank_shadow") {
            bank_shadow_addr = Some((bs & 0xFF) as u8);
        }
        if let (Some(&bc), Some(&br)) = (
            syms.get("__sdcc_banked_call"),
            syms.get("__sdcc_banked_ret"),
        ) {
            let bc16 = (bc & 0xFFFF) as u16;
            let br16 = (br & 0xFFFF) as u16;
            cfg.trampoline_ranges = vec![
                (bc16, bc16.saturating_add(20)),
                (br16, br16.saturating_add(8)),
            ];
        }
    }

    let opts = ProfileOptions {
        cfg,
        max_insns: Some(max_insns),
        poison_xram: true,
        check_invariants: true,
        check_forbidden_spi: true,
        check_pin_mux: true,
        check_canaries: true,
        check_dwc3_protocol: true,
        done_grace_insns: 10_000,
        x3f02_canary: v3,
        audit_ea0_and_banks,
        bank_shadow_addr,
        max_ea0_limit: None,
        wait_for_idle_ring: false,
    };

    run_profile(code, flash_bytes, script, opts)
}

pub fn run_ucsim_guard(ihx_path: &Path, main_pc: u16) -> Result<(), EmuError> {
    let s51 =
        find_s51().ok_or_else(|| EmuError::Assertion("s51 / ucsim_51 not found in PATH".into()))?;
    let script_text = UCSIM_GUARD_SCR.replace("@MAIN_PC@", &format!("0x{main_pc:04x}"));

    let mut child = Command::new(&s51)
        .arg("-b")
        .arg("-t")
        .arg("8052")
        .arg(ihx_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdin_pipe = child.stdin.take();
    let output = std::thread::scope(|s| -> std::io::Result<std::process::Output> {
        let writer = s.spawn(move || -> std::io::Result<()> {
            if let Some(mut stdin) = stdin_pipe {
                stdin.write_all(script_text.as_bytes())?;
            }
            Ok(())
        });
        let out = child.wait_with_output()?;
        let _ = writer.join();
        Ok(out)
    })?;

    if !output.status.success() {
        return Err(EmuError::Tool {
            code: output.status.code().unwrap_or(-1),
            cmd: format!("{} -b -t 8052 {}", s51.display(), ihx_path.display()),
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let (stop_pc, stop_reason) = parse_s51_stop_line(&stdout).ok_or_else(|| {
        EmuError::Assertion(format!("could not parse s51 stop reason:\n{stdout}"))
    })?;
    if stop_pc != main_pc || !stop_reason.contains("Breakpoint") {
        return Err(EmuError::Assertion(format!(
            "s51 stopped at 0x{stop_pc:04X} ({stop_reason}) instead of _main 0x{main_pc:04X}"
        )));
    }

    let post = stdout
        .split_once("Simulated ")
        .map_or(stdout.as_ref(), |(_, tail)| tail)
        .to_ascii_lowercase();

    let has_1fd0 = post
        .lines()
        .any(|l| has_hex_dump_prefix(l, "0x1fd0", "3c c3 10 11 12 13 14 15"));
    let has_1ff8 = post
        .lines()
        .any(|l| has_hex_dump_prefix(l, "0x1ff8", "e0 e1 e2 e3 e4 e5 e6 e7"));
    let has_7f02 = post.lines().any(|l| has_hex_dump_prefix(l, "0x7f02", "5a"));

    if !has_1fd0 || !has_1ff8 || !has_7f02 {
        return Err(EmuError::Assertion(format!(
            "s51 CRT guard canary mismatch (1fd0={has_1fd0}, 1ff8={has_1ff8}, 7f02={has_7f02}):\n{post}"
        )));
    }

    Ok(())
}

fn parse_s51_stop_line(stdout: &str) -> Option<(u16, String)> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("Stop at 0x") else {
            continue;
        };
        let Some((hex_pc, after_colon)) = rest.split_once(':') else {
            continue;
        };
        let pc = u16::from_str_radix(hex_pc.trim(), 16).ok()?;
        let after_paren = after_colon
            .split_once(')')
            .map_or(after_colon, |(_, tail)| tail)
            .trim();
        return Some((pc, after_paren.to_string()));
    }
    None
}

fn has_hex_dump_prefix(line: &str, addr_tag: &str, bytes_seq: &str) -> bool {
    let trimmed = line.trim();
    let Some(rest) = trimmed.strip_prefix(addr_tag) else {
        return false;
    };
    let rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix(bytes_seq) {
        after.is_empty() || after.starts_with(' ') || after.starts_with('\t')
    } else {
        false
    }
}

#[derive(Clone)]
struct BankCut {
    icount: u64,
    pc: u16,
    ram: [u8; 256],
    sfr: [u8; 256],
    x: Box<[u8; 65536]>,
    bank: u8,
}

fn snapshot_cut(cpu: &mut C51) -> BankCut {
    cpu.parity();
    BankCut {
        icount: cpu.icount,
        pc: cpu.pc,
        ram: cpu.ram,
        sfr: cpu.sfr,
        x: cpu.x.clone(),
        bank: cpu.bank,
    }
}

pub fn run_xcheck_banked_summary_buffered(
    args: &XcheckBankedArgs,
) -> Result<(XcheckSummary, Vec<String>), EmuError> {
    let mut lines = Vec::new();
    let s51 =
        find_s51().ok_or_else(|| EmuError::Assertion("s51 / ucsim_51 not found in PATH".into()))?;
    let img = fs::read(&args.code).map_err(|source| EmuError::IoPath {
        path: args.code.clone(),
        source,
    })?;
    fs::create_dir_all(&args.workdir).map_err(|source| EmuError::IoPath {
        path: args.workdir.clone(),
        source,
    })?;

    let mut cpu = C51::new(&img);
    let mut bus = PlainBus;
    let mut cuts = vec![snapshot_cut(&mut cpu)];

    while cuts.len() <= args.pieces && cpu.icount < 50_000_000 {
        let prev_bank = cpu.bank;
        cpu.step(&mut bus)?;
        if cpu.bank != prev_bank {
            cuts.push(snapshot_cut(&mut cpu));
        }
        if !cpu.irq_log.is_empty() {
            lines.push(format!(
                "interrupt taken at {}, stopping the cut list",
                cpu.icount
            ));
            break;
        }
    }

    const SFRS: [u8; 12] = [
        0x81, 0x82, 0x83, 0xD0, 0xE0, 0xF0, 0xA0, 0xA8, 0xB8, 0x88, 0x89, 0xC8,
    ];

    let total_pieces = cuts.len().saturating_sub(1);
    for c0 in cuts.iter().take(total_pieces) {
        let hx = args.workdir.join(format!("flat{}.hex", c0.bank));
        if !hx.exists() {
            let mut flat = Vec::with_capacity(0x10000);
            let common_end = img.len().min(0x8000);
            flat.extend_from_slice(&img[..common_end]);
            flat.resize(0x8000, 0xFF);
            let bank_off = 0x8000usize * (usize::from(c0.bank) + 1);
            if bank_off < img.len() {
                let bank_end = (bank_off + 0x8000).min(img.len());
                flat.extend_from_slice(&img[bank_off..bank_end]);
            }
            flat.resize(0x10000, 0xFF);
            write_ihex_file(&flat, &hx)?;
        }
    }

    type PieceResult = Result<(bool, String), EmuError>;
    let mut piece_results: Vec<Option<PieceResult>> = (0..total_pieces).map(|_| None).collect();
    if total_pieces > 0 {
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .min(total_pieces)
            .max(1);
        let slot_mutexes: Vec<std::sync::Mutex<Option<PieceResult>>> = (0..total_pieces)
            .map(|_| std::sync::Mutex::new(None))
            .collect();

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let k = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if k >= total_pieces {
                            break;
                        }
                        let c0 = &cuts[k];
                        let c1 = &cuts[k + 1];
                        let hx = args.workdir.join(format!("flat{}.hex", c0.bank));
                        let res = (|| -> Result<(bool, String), EmuError> {
                            let mut cmds = String::with_capacity(16384);
                            cmds.push_str("fill xram 0 0xffff 0\nfill iram 0 0xff 0\n");
                            for a in (0..256).step_by(16) {
                                let _ = write!(cmds, "set mem iram 0x{a:02x}");
                                for v in &c0.ram[a..a + 16] {
                                    let _ = write!(cmds, " 0x{v:02x}");
                                }
                                cmds.push('\n');
                            }
                            for (a, &v) in c0.x.iter().enumerate() {
                                if v != 0 {
                                    let _ = writeln!(cmds, "set mem xram 0x{a:04x} 0x{v:02x}");
                                }
                            }
                            for &a in &SFRS {
                                let _ = writeln!(
                                    cmds,
                                    "set mem sfr 0x{a:02x} 0x{:02x}",
                                    c0.sfr[usize::from(a)]
                                );
                            }
                            let steps = c1.icount - c0.icount;
                            let _ = writeln!(cmds, "pc 0x{:04x}", c0.pc);
                            let _ = writeln!(cmds, "step {steps}");
                            cmds.push_str(
                                "info reg\ndump iram 0 0xff\ndump xram 0 0xffff\ndump sfr 0x80 0xff\nquit\n",
                            );

                            let mut child = Command::new(&s51)
                                .arg("-b")
                                .arg("-t")
                                .arg("8052")
                                .arg(&hx)
                                .stdin(Stdio::piped())
                                .stdout(Stdio::piped())
                                .stderr(Stdio::piped())
                                .spawn()?;

                            let mut stdin = child.stdin.take();
                            let output = std::thread::scope(
                                |ws| -> Result<std::process::Output, EmuError> {
                                    let writer = ws.spawn(|| -> Result<(), std::io::Error> {
                                        if let Some(mut pipe) = stdin.take() {
                                            pipe.write_all(cmds.as_bytes())?;
                                        }
                                        Ok(())
                                    });
                                    let out = child.wait_with_output();
                                    match writer.join() {
                                        Ok(Ok(())) => {}
                                        Ok(Err(e))
                                            if e.kind() == std::io::ErrorKind::BrokenPipe => {}
                                        Ok(Err(e)) => return Err(e.into()),
                                        Err(_) => {
                                            return Err(EmuError::Assertion(
                                                "s51 stdin writer thread panicked".into(),
                                            ));
                                        }
                                    }
                                    Ok(out?)
                                },
                            )?;
                            let stdout = String::from_utf8_lossy(&output.stdout);
                            let tail = stdout
                                .rfind("F 0x")
                                .map_or(stdout.as_ref(), |pos| &stdout[pos..]);

                            let spc = parse_s51_pc(tail);
                            let dumps = parse_s51_dumps(tail);

                            let di = dumps
                                .iram
                                .iter()
                                .enumerate()
                                .filter(|&(a, v)| v.is_some_and(|b| c1.ram[a] != b))
                                .count();
                            let dx = dumps
                                .xram
                                .iter()
                                .enumerate()
                                .filter(|&(a, v)| v.is_some_and(|b| c1.x[a] != b))
                                .count();

                            let ok = spc == Some(c1.pc)
                                && di == 0
                                && dx == 0
                                && dumps.iram_count == 128
                                && dumps.xram_count == 65536;
                            let spc_str = match spc {
                                Some(v) => format!("{v:04X}"),
                                None => "NONE".to_string(),
                            };
                            let line = format!(
                                "piece {:2} bank {}  icount {:8}..{:8} ({:7} steps)  pc mine {:04X} s51 {}  iram diff {} of {}  xram diff {} of {}  {}",
                                k,
                                c0.bank,
                                c0.icount,
                                c1.icount,
                                steps,
                                c1.pc,
                                spc_str,
                                di,
                                dumps.iram_count,
                                dx,
                                dumps.xram_count,
                                if ok { "OK" } else { "DIFF" }
                            );
                            Ok((ok, line))
                        })();
                        if let Ok(mut slot) = slot_mutexes[k].lock() {
                            *slot = Some(res);
                        }
                    }
                });
            }
        });
        for (dst, mtx) in piece_results.iter_mut().zip(slot_mutexes) {
            *dst = mtx.into_inner().ok().flatten();
        }
    }

    let mut bad = 0usize;
    for item in piece_results {
        let (ok, line) =
            item.ok_or_else(|| EmuError::Assertion("missing xcheck piece".into()))??;
        if !ok {
            bad += 1;
        }
        lines.push(line);
    }

    let bank_seq: String = cuts.iter().map(|c| c.bank.to_string()).collect();
    lines.push(format!(
        "pieces {total_pieces}, differing {bad}, bank sequence {bank_seq}"
    ));

    Ok((
        XcheckSummary {
            pieces: total_pieces,
            differing: bad,
            bank_seq,
        },
        lines,
    ))
}

pub fn run_xcheck_banked_summary(args: &XcheckBankedArgs) -> Result<XcheckSummary, EmuError> {
    let (summary, lines) = run_xcheck_banked_summary_buffered(args)?;
    for line in lines {
        println!("{line}");
    }
    Ok(summary)
}

pub fn run_xcheck_banked(args: &XcheckBankedArgs) -> Result<(), EmuError> {
    let summary = run_xcheck_banked_summary(args)?;
    if summary.pieces == 0 {
        return Err(EmuError::Assertion(
            "xcheck-banked recorded 0 bank-switch pieces".into(),
        ));
    }
    if summary.differing > 0 {
        return Err(EmuError::Assertion(format!(
            "xcheck-banked had {} differing pieces out of {}",
            summary.differing, summary.pieces
        )));
    }
    Ok(())
}

fn parse_s51_pc(text: &str) -> Option<u16> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("F 0x") {
            let hex: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            if !hex.is_empty() {
                return u16::from_str_radix(&hex, 16).ok();
            }
        }
    }
    None
}

struct S51Dumps {
    iram: [Option<u8>; 128],
    iram_count: usize,
    xram: Box<[Option<u8>; 65536]>,
    xram_count: usize,
}

fn parse_s51_dumps(text: &str) -> S51Dumps {
    let mut iram = [None; 128];
    let mut iram_count = 0usize;
    let mut xram: Box<[Option<u8>; 65536]> = vec![None; 65536]
        .into_boxed_slice()
        .try_into()
        .expect("65536 elements");
    let mut xram_count = 0usize;
    let mut seen_dumps = 0u8;
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("0x") else {
            continue;
        };
        let hex_len = rest.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
        if !(2..=4).contains(&hex_len) {
            continue;
        }
        let addr_hex = &rest[..hex_len];
        let after_addr = &rest[hex_len..];
        let spaces = after_addr.bytes().take_while(|&b| b == b' ').count();
        if spaces < 10 {
            continue;
        }
        let Ok(addr) = usize::from_str_radix(addr_hex, 16) else {
            continue;
        };
        let is_iram = hex_len == 2;
        if is_iram {
            if addr >= 0x80 {
                continue;
            }
            seen_dumps |= 1;
        } else {
            seen_dumps |= 2;
        }
        let data_part = &after_addr[spaces..];
        let mut idx = 0usize;
        for tok in data_part.split(' ') {
            if tok.len() != 2 || !tok.bytes().all(|b| b.is_ascii_hexdigit()) {
                break;
            }
            if let Ok(byte) = u8::from_str_radix(tok, 16) {
                let slot = addr + idx;
                if is_iram {
                    if let Some(cell @ None) = iram.get_mut(slot) {
                        *cell = Some(byte);
                        iram_count += 1;
                    }
                } else if let Some(cell @ None) = xram.get_mut(slot) {
                    *cell = Some(byte);
                    xram_count += 1;
                }
                idx += 1;
            } else {
                break;
            }
        }
    }
    let _ = seen_dumps;
    S51Dumps {
        iram,
        iram_count,
        xram,
        xram_count,
    }
}

#[derive(Debug, Clone)]
struct SymEntry {
    lin_addr: usize,
    size: usize,
    label: String,
}

#[derive(Debug, Clone)]
struct StatusEntry {
    addr: u16,
    count: u64,
    first_pc: usize,
    first_ic: u64,
}

#[derive(Debug, Clone)]
struct SfrLogEntry {
    kind: char,
    addr: u8,
    count: u64,
    first_pc: usize,
    first_ic: u64,
    vals: Vec<u8>,
}

#[derive(Debug, Clone)]
struct RwatchEntry {
    addr: u16,
    count: u64,
    first_pc: usize,
    first_ic: u64,
    val: u8,
}

struct TraceBus<'a> {
    model: Option<&'a mut ChipModel>,
    regbase: u16,
    banked: bool,
    dlo: usize,
    dhi: usize,
    pins: BTreeMap<u8, u8>,
    watch: BTreeSet<u16>,
    rwatch_lo: u16,
    rwatch_hi: u16,
    track_movc: bool,

    trace: Vec<(u64, usize, char, u16, u8)>,
    written: BTreeSet<u16>,
    status_order: Vec<u16>,
    status_map: BTreeMap<u16, StatusEntry>,
    rd_site: BTreeMap<(usize, u16), u64>,
    fstack: Vec<(u8, i64, i64)>,
    wctx: Vec<(usize, i64, i64, i64, u8)>,
    watched: Vec<(u64, usize, u16, u8)>,
    rwatched_order: Vec<u16>,
    rwatched_map: BTreeMap<u16, RwatchEntry>,
    sfr_order: Vec<(char, u8)>,
    sfr_map: BTreeMap<(char, u8), SfrLogEntry>,
    movc_counts: BTreeMap<(String, String), u64>,
    movc_sites: BTreeMap<(String, String), (usize, u16)>,
}

impl TraceBus<'_> {
    fn lin_pc(&self, cpu: &C51, pc: u16) -> usize {
        let p = usize::from(pc);
        if p < 0x8000 || !self.banked || (self.dlo <= p && p < self.dhi) {
            p
        } else {
            0x8000 * usize::from(cpu.bank) + p
        }
    }
}

impl Bus for TraceBus<'_> {
    fn xread(&mut self, cpu: &mut C51, addr: u16) -> u8 {
        if addr < self.regbase {
            let v = cpu.x[usize::from(addr)];
            if self.rwatch_lo <= addr && addr <= self.rwatch_hi {
                let pc = self.lin_pc(cpu, cpu.cur_pc);
                if let Some(e) = self.rwatched_map.get_mut(&addr) {
                    e.count += 1;
                } else {
                    self.rwatched_order.push(addr);
                    self.rwatched_map.insert(
                        addr,
                        RwatchEntry {
                            addr,
                            count: 1,
                            first_pc: pc,
                            first_ic: cpu.icount,
                            val: v,
                        },
                    );
                }
            }
            return v;
        }
        let pc = self.lin_pc(cpu, cpu.cur_pc);
        let v = if let Some(m) = self.model.as_deref_mut() {
            m.xread(cpu, addr)
        } else {
            cpu.x[usize::from(addr)]
        };
        self.trace.push((cpu.icount, pc, 'R', addr, v));
        if !self.written.contains(&addr) {
            if let Some(s) = self.status_map.get_mut(&addr) {
                s.count += 1;
            } else {
                self.status_order.push(addr);
                self.status_map.insert(
                    addr,
                    StatusEntry {
                        addr,
                        count: 1,
                        first_pc: pc,
                        first_ic: cpu.icount,
                    },
                );
            }
        }
        *self.rd_site.entry((pc, addr)).or_insert(0) += 1;
        v
    }

    fn xwrite(&mut self, cpu: &mut C51, addr: u16, val: u8) {
        if addr < self.regbase {
            cpu.x[usize::from(addr)] = val;
            if self.watch.contains(&addr) {
                let pc = self.lin_pc(cpu, cpu.cur_pc);
                self.watched.push((cpu.icount, pc, addr, val));
            }
            return;
        }
        let pc = self.lin_pc(cpu, cpu.cur_pc);
        let sp = cpu.sfr[0x81];
        while self.fstack.last().is_some_and(|&(fsp, _, _)| fsp > sp) {
            self.fstack.pop();
        }
        let callee = self.fstack.last().map_or(-1, |f| f.1);
        let callsite = self.fstack.last().map_or(-1, |f| f.2);
        let caller = if self.fstack.len() > 1 {
            self.fstack[self.fstack.len() - 2].1
        } else {
            -1
        };
        let isr = if cpu.insvc.is_empty() { 0 } else { 1 };
        self.wctx
            .push((self.trace.len(), callee, callsite, caller, isr));
        self.trace.push((cpu.icount, pc, 'W', addr, val));
        self.written.insert(addr);
        if let Some(m) = self.model.as_deref_mut() {
            m.xwrite(cpu, addr, val);
        } else {
            cpu.x[usize::from(addr)] = val;
        }
    }

    fn sfr_read(&mut self, cpu: &mut C51, addr: u8) -> Option<u8> {
        if is_std_sfr(addr) {
            return None;
        }
        let pc = self.lin_pc(cpu, cpu.cur_pc);
        let key = ('R', addr);
        if let Some(e) = self.sfr_map.get_mut(&key) {
            e.count += 1;
        } else {
            self.sfr_order.push(key);
            self.sfr_map.insert(
                key,
                SfrLogEntry {
                    kind: 'R',
                    addr,
                    count: 1,
                    first_pc: pc,
                    first_ic: cpu.icount,
                    vals: vec![cpu.sfr[usize::from(addr)]],
                },
            );
        }
        let raw = if let Some(m) = self.model.as_deref_mut() {
            m.sfr_read(cpu, addr).unwrap_or(cpu.sfr[usize::from(addr)])
        } else {
            cpu.sfr[usize::from(addr)]
        };
        let mask = self.pins.get(&addr).copied().unwrap_or(0xFF);
        Some(raw & mask)
    }

    fn sfr_write(&mut self, cpu: &mut C51, addr: u8, val: u8) {
        if is_std_sfr(addr) {
            return;
        }
        let pc = self.lin_pc(cpu, cpu.cur_pc);
        let key = ('W', addr);
        if let Some(e) = self.sfr_map.get_mut(&key) {
            e.count += 1;
            if e.vals.len() < 9 {
                e.vals.push(val);
            }
        } else {
            self.sfr_order.push(key);
            self.sfr_map.insert(
                key,
                SfrLogEntry {
                    kind: 'W',
                    addr,
                    count: 1,
                    first_pc: pc,
                    first_ic: cpu.icount,
                    vals: vec![val],
                },
            );
        }
        self.trace.push((cpu.icount, pc, 'S', u16::from(addr), val));
        if let Some(m) = self.model.as_deref_mut() {
            m.sfr_write(cpu, addr, val);
        }
    }

    fn on_movc(&mut self, cpu: &C51, addr: u16) {
        if !self.track_movc || addr < 0x8000 {
            return;
        }
        let ad = usize::from(addr);
        let cur = usize::from(cpu.cur_pc);
        let tbl_reg = if self.dlo <= ad && ad < self.dhi {
            "D".to_string()
        } else {
            format!("B{}", cpu.bank)
        };
        let code_reg = if self.dlo <= cur && cur < self.dhi {
            "D".to_string()
        } else if cur < 0x8000 {
            "C".to_string()
        } else {
            format!("B{}", cpu.bank)
        };
        let k = (tbl_reg, code_reg);
        *self.movc_counts.entry(k.clone()).or_insert(0) += 1;
        let lin_cur = self.lin_pc(cpu, cpu.cur_pc);
        self.movc_sites.entry(k).or_insert((lin_cur, addr));
    }
}

fn find_dup_window(cpu: &C51) -> (usize, usize, usize) {
    let mut dlo = 0x10000usize;
    let mut dhi = 0x10000usize;
    let mut best = 0usize;
    if cpu.bank_count() > 1 {
        let Some(b0) = cpu.bank_slice(0) else {
            return (dlo, dhi, best);
        };
        let Some(b1) = cpu.bank_slice(1) else {
            return (dlo, dhi, best);
        };
        let mut i = 0usize;
        while i < 0x8000 {
            if b0[i] == b1[i] && b0[i] != 0xFF {
                let mut j = i;
                while j < 0x8000 && b0[j] == b1[j] {
                    j += 1;
                }
                while j > i && b0[j - 1] == 0xFF {
                    j -= 1;
                }
                if j - i >= 256 && j - i > best {
                    dlo = 0x8000 + i;
                    dhi = 0x8000 + j;
                    best = j - i;
                }
                i = j;
            } else {
                i += 1;
            }
        }
    }
    (dlo, dhi, best)
}

fn format_pc(l: usize, banked: bool, dlo: usize, dhi: usize) -> String {
    if !banked {
        return format!("{l:04X}");
    }
    if l < 0x8000 {
        return format!("C:{l:04X}");
    }
    if dlo <= l && l < dhi {
        return format!("D:{l:04X}");
    }
    format!("B{}:{:04X}", (l >> 15) - 1, 0x8000 | (l & 0x7FFF))
}

fn parse_model_preset(spec: &str) -> Result<Option<(ChipModelConfig, Vec<HostStep>)>, EmuError> {
    let name = Path::new(spec)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(spec)
        .to_ascii_lowercase();
    match name.as_str() {
        "none" => Ok(None),
        "model1" => Ok(Some((
            ChipModelConfig {
                level: ModelLevel::Model1,
                ..ChipModelConfig::default()
            },
            Vec::new(),
        ))),
        "model2" => Ok(Some((
            ChipModelConfig {
                level: ModelLevel::Model2,
                ..ChipModelConfig::default()
            },
            Vec::new(),
        ))),
        "model3" => Ok(Some((
            ChipModelConfig {
                level: ModelLevel::Model3,
                ..ChipModelConfig::default()
            },
            Vec::new(),
        ))),
        "model4" => Ok(Some((
            ChipModelConfig {
                level: ModelLevel::Model4,
                gap: 30_000,
                ..ChipModelConfig::default()
            },
            Vec::new(),
        ))),
        "host1" => Ok(Some((ChipModelConfig::host1(), host1_script()))),
        "host_s" | "hosts" => Ok(Some((ChipModelConfig::host_s(), host_s_script()))),
        other => Err(EmuError::Assertion(format!(
            "unknown --model preset '{other}' (expected none, model1..model4, host1, host_s)"
        ))),
    }
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub fn run_cli(args: &RunArgs) -> Result<(), EmuError> {
    let img = fs::read(&args.image).map_err(|source| EmuError::IoPath {
        path: args.image.clone(),
        source,
    })?;
    let mut cpu = C51::new(&img);
    cpu.timer_div = args.tmul.max(1);
    let banked = cpu.is_banked();
    let (dlo, dhi, best) = find_dup_window(&cpu);

    let mut syms: Vec<SymEntry> = Vec::new();
    if let Some(ref sym_path) = args.sym {
        if let Ok(text) = fs::read_to_string(sym_path) {
            let rows: Vec<&str> = text.lines().collect();
            if let Some(first) = rows.first() {
                if first.starts_with("region") {
                    let mut dedup: BTreeMap<usize, SymEntry> = BTreeMap::new();
                    for line in rows.iter().skip(1) {
                        let f: Vec<&str> = line.split('\t').collect();
                        if f.len() < 3 {
                            continue;
                        }
                        let Ok(ad) = usize::from_str_radix(f[1], 16) else {
                            continue;
                        };
                        let Ok(sz) = f[2].parse::<usize>() else {
                            continue;
                        };
                        let la = if f[0] == "C" || (dlo <= ad && ad < dhi) {
                            ad
                        } else if let Some(b_str) = f[0].strip_prefix('B') {
                            let bk = b_str.parse::<usize>().unwrap_or(0);
                            0x8000 * bk + ad
                        } else {
                            ad
                        };
                        let entry = SymEntry {
                            lin_addr: la,
                            size: sz,
                            label: format_pc(la, banked, dlo, dhi),
                        };
                        dedup.entry(la).or_insert(entry);
                    }
                    syms = dedup.into_values().collect();
                } else if !banked {
                    for line in rows.iter().skip(1) {
                        let f: Vec<&str> = line.split('\t').collect();
                        if f.len() < 4 {
                            continue;
                        }
                        if let (Ok(ad), Ok(sz)) =
                            (usize::from_str_radix(f[0], 16), f[1].parse::<usize>())
                        {
                            syms.push(SymEntry {
                                lin_addr: ad,
                                size: sz,
                                label: f[3].to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
    syms.sort_by_key(|s| s.lin_addr);
    let keys: Vec<usize> = syms.iter().map(|s| s.lin_addr).collect();

    let fn_of = |l: usize| -> Option<usize> {
        let i = keys.partition_point(|&k| k <= l);
        if i > 0 {
            let idx = i - 1;
            if l < syms[idx].lin_addr + syms[idx].size {
                return Some(idx);
            }
        }
        None
    };

    let sym_of = |l: usize| -> String {
        if let Some(i) = fn_of(l) {
            let off = l - syms[i].lin_addr;
            if off != 0 {
                format!("{}+{:X}", syms[i].label, off)
            } else {
                syms[i].label.clone()
            }
        } else {
            format_pc(l, banked, dlo, dhi)
        }
    };

    // Cross-bank call thunks (`90 hh ll 21 nn` from 0x0144)
    let mut thunks: BTreeMap<usize, usize> = BTreeMap::new();
    if banked {
        let mut t = 0x0144usize;
        while t + 4 < 0x8000
            && cpu.read_code(t as u16) == 0x90
            && cpu.read_code((t + 3) as u16) == 0x21
        {
            let ad = (usize::from(cpu.read_code((t + 1) as u16)) << 8)
                | usize::from(cpu.read_code((t + 2) as u16));
            let bk = usize::from(cpu.read_code((t + 4) as u16)) / 0x11;
            let dst = if ad < 0x8000 || (dlo <= ad && ad < dhi) {
                ad
            } else {
                0x8000 * bk + ad
            };
            thunks.insert(t, dst);
            t += 5;
        }
    }

    let rb = usize::from(args.regbase);
    if let Some(ref init_path) = args.init {
        let d = fs::read(init_path).map_err(|source| EmuError::IoPath {
            path: init_path.clone(),
            source,
        })?;
        if d.len() == 65536 {
            cpu.x[rb..65536].copy_from_slice(&d[rb..65536]);
            cpu.x[0x1FC4..0x2000].copy_from_slice(&d[0x1FC4..0x2000]);
        } else if d.len() <= 65536 {
            let start = 65536 - d.len();
            cpu.x[start..65536].copy_from_slice(&d);
        }
    }

    if let Some(ref raminit_path) = args.raminit {
        let text = fs::read_to_string(raminit_path).map_err(|source| EmuError::IoPath {
            path: raminit_path.clone(),
            source,
        })?;
        for kv in text.replace(',', " ").split_whitespace() {
            if let Some((k, v)) = kv.split_once('=') {
                if let (Ok(ka), Ok(vb)) = (usize::from_str_radix(k, 16), u8::from_str_radix(v, 16))
                {
                    if ka < 65536 {
                        cpu.x[ka] = vb;
                    }
                }
            }
        }
    }

    let init_x = cpu.x.clone();

    let mut pins: BTreeMap<u8, u8> = BTreeMap::new();
    for item in args.pins.split(',').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = item.split_once('=') {
            if let (Ok(ka), Ok(vb)) = (u8::from_str_radix(k, 16), u8::from_str_radix(v, 16)) {
                pins.insert(ka, vb);
            }
        }
    }

    let mut watch: BTreeSet<u16> = BTreeSet::new();
    for item in args.watch.split(',').filter(|s| !s.is_empty()) {
        if let Ok(a) = u16::from_str_radix(item, 16) {
            watch.insert(a);
        }
    }

    let (rwatch_lo, rwatch_hi) = if let Some(ref rw) = args.rwatch {
        if let Some((a, b)) = rw.split_once(':') {
            (
                u16::from_str_radix(a, 16).unwrap_or(1),
                u16::from_str_radix(b, 16).unwrap_or(0),
            )
        } else {
            (1, 0)
        }
    } else {
        (1, 0)
    };

    let pct_range = args.pct.as_deref().and_then(|s| {
        let (a, b) = s.split_once(':')?;
        Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))
    });

    let flash_bytes = if let Some(ref fl) = args.flash {
        fs::read(fl).map_err(|source| EmuError::IoPath {
            path: fl.clone(),
            source,
        })?
    } else {
        vec![0xFF; 0x10000]
    };

    let mut model_opt = if let Some(ref mspec) = args.model {
        parse_model_preset(mspec)?.map(|(mut cfg, script)| {
            cfg.regbase = args.regbase;
            ChipModel::new(&mut cpu, cfg, flash_bytes, script)
        })
    } else {
        None
    };

    let mut bus = TraceBus {
        model: model_opt.as_mut(),
        regbase: args.regbase,
        banked,
        dlo,
        dhi,
        pins,
        watch,
        rwatch_lo,
        rwatch_hi,
        track_movc: args.movc,
        trace: Vec::new(),
        written: BTreeSet::new(),
        status_order: Vec::new(),
        status_map: BTreeMap::new(),
        rd_site: BTreeMap::new(),
        fstack: Vec::new(),
        wctx: Vec::new(),
        watched: Vec::new(),
        rwatched_order: Vec::new(),
        rwatched_map: BTreeMap::new(),
        sfr_order: Vec::new(),
        sfr_map: BTreeMap::new(),
        movc_counts: BTreeMap::new(),
        movc_sites: BTreeMap::new(),
    };

    let t0 = Instant::now();
    let mut stop = "n".to_string();
    let mut first_loop: Option<u64> = None;
    let mut loop_passes: u64 = 0;
    let mut pcl: Vec<(usize, u8, u16)> = Vec::new();
    let mut calls: Vec<(u64, u8, usize)> = Vec::new();
    let nbanks = if banked { cpu.bank_count().max(1) } else { 1 };
    let mut cov: Vec<Vec<u8>> = (0..nbanks).map(|_| vec![0u8; 65536]).collect();
    let mut bank_sw: usize = 0;
    let mut bank_seen: BTreeSet<u8> = BTreeSet::from([0]);
    let mut last_bank: u8 = 0;
    let mut nirq: usize = 0;
    let mut first_bank1: Option<u64> = None;
    let mut sw_at_loop: Option<usize> = None;

    while cpu.icount < args.n {
        let pc = cpu.pc;
        if args.until == Some(pc) {
            stop = "until".to_string();
            break;
        }
        if args.loop_pc == Some(pc) {
            loop_passes += 1;
            if first_loop.is_none() {
                first_loop = Some(cpu.icount);
                sw_at_loop = Some(bank_sw);
            }
            if args.passes != 0 && loop_passes >= args.passes {
                stop = "passes".to_string();
                break;
            }
        }
        if let Some((plo, phi)) = pct_range {
            if plo <= cpu.icount && cpu.icount <= phi {
                let dptr = u16::from_le_bytes([cpu.sfr[0x82], cpu.sfr[0x83]]);
                pcl.push((bus.lin_pc(&cpu, pc), cpu.sfr[0xE0], dptr));
            }
        }

        let op = cpu.read_code(pc);
        if usize::from(last_bank) < cov.len() {
            cov[usize::from(last_bank)][usize::from(pc)] = 1;
        }

        if op == 0x12 || (op & 0x1F) == 0x11 {
            let sp = cpu.sfr[0x81].wrapping_add(2);
            let l = bus.lin_pc(&cpu, pc);
            calls.push((cpu.icount, sp.wrapping_sub(2), l));
            while bus.fstack.last().is_some_and(|&(fsp, _, _)| fsp >= sp) {
                bus.fstack.pop();
            }
            let raw_t = if op == 0x12 {
                (usize::from(cpu.read_code(pc.wrapping_add(1))) << 8)
                    | usize::from(cpu.read_code(pc.wrapping_add(2)))
            } else {
                ((usize::from(pc.wrapping_add(2))) & 0xF800)
                    | (usize::from(op >> 5) << 8)
                    | usize::from(cpu.read_code(pc.wrapping_add(1)))
            };
            let target = thunks
                .get(&raw_t)
                .copied()
                .unwrap_or_else(|| bus.lin_pc(&cpu, raw_t as u16));
            bus.fstack.push((sp, target as i64, l as i64));
        }

        match cpu.step(&mut bus) {
            Ok(()) => {}
            Err(e) => {
                stop = format!("exception {e} at pc {pc:04X}");
                break;
            }
        }

        if cpu.bank != last_bank {
            last_bank = cpu.bank;
            bank_sw += 1;
            bank_seen.insert(last_bank);
            if first_bank1.is_none() {
                first_bank1 = Some(cpu.icount);
            }
        }

        if cpu.irq_log.len() != nirq {
            nirq = cpu.irq_log.len();
            let sp = cpu.sfr[0x81];
            while bus.fstack.last().is_some_and(|&(fsp, _, _)| fsp >= sp) {
                bus.fstack.pop();
            }
            bus.fstack.push((sp, i64::from(cpu.pc), -2));
        }

        if let Some(m) = bus.model.as_deref_mut() {
            m.tick(&mut cpu);
        }

        if args.stuck != 0 && cpu.icount % 4096 == 0 && !bus.rd_site.is_empty() {
            if let Some((&(spc, sa), &cnt)) = bus.rd_site.iter().max_by_key(|(_, c)| *c) {
                if cnt > args.stuck {
                    let allowed = bus
                        .model
                        .as_deref()
                        .is_some_and(|m| m.allow_poll(spc as u16, sa));
                    if !allowed {
                        stop = format!("stuck: {} polls {:04X} {} times", sym_of(spc), sa, cnt);
                        break;
                    }
                }
            }
        }
    }

    let dt = t0.elapsed().as_secs_f64();
    let final_lin = bus.lin_pc(&cpu, cpu.pc);
    println!(
        "stop={} icount={} cyc={} pc={} {}  {:.1}s {:.0} ins/s",
        stop,
        cpu.icount,
        cpu.cyc,
        format_pc(final_lin, banked, dlo, dhi),
        sym_of(final_lin),
        dt,
        (cpu.icount as f64) / dt.max(1e-9)
    );

    if banked {
        let banks_list: Vec<u8> = bank_seen.iter().copied().collect();
        let dup_str = if best > 0 {
            format!("{:04X}-{:04X}", dlo, dhi - 1)
        } else {
            "none".to_string()
        };
        let bw = cpu.bank_writes_map();
        let bw_pairs: Vec<String> = bw.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        println!(
            "banks: SFR FF writes {{{}}}, switches {}, banks selected {:?}, first switch at icount {}, switches before the main loop {}, duplicated window {}, thunks {}",
            bw_pairs.join(", "),
            bank_sw,
            banks_list,
            first_bank1.map_or_else(|| "None".to_string(), |v| v.to_string()),
            sw_at_loop.map_or_else(|| "None".to_string(), |v| v.to_string()),
            dup_str,
            thunks.len()
        );
    }

    let out_base = args.out.to_string_lossy().to_string();

    if !syms.is_empty() {
        let hit = |la: usize| -> bool {
            if la < 0x8000 || !banked || (dlo <= la && la < dhi) {
                cov.iter().any(|cv| cv[la] != 0)
            } else {
                let bk = (la >> 15) - 1;
                cov.get(bk)
                    .is_some_and(|cv| cv[0x8000 | (la & 0x7FFF)] != 0)
            }
        };
        let ex_cnt = syms.iter().filter(|s| hit(s.lin_addr)).count();
        println!(
            "function coverage: {} of {} inventory entries executed",
            ex_cnt,
            syms.len()
        );
        let mut buf = String::new();
        for s in &syms {
            let _ = writeln!(
                buf,
                "{}\t{}\t{}",
                s.label,
                s.size,
                if hit(s.lin_addr) { 1 } else { 0 }
            );
        }
        fs::write(format!("{out_base}.cov"), buf)?;
    }

    println!(
        "SP={:02X} IE={:02X} TCON={:02X} TMOD={:02X} insvc={:?} irqs={} loop_passes={} movx@Ri={}",
        cpu.sfr[0x81],
        cpu.sfr[0xA8],
        cpu.sfr[0x88],
        cpu.sfr[0x89],
        cpu.insvc,
        cpu.irq_log.len(),
        loop_passes,
        cpu.movx_ri
    );

    let nr = bus.trace.iter().filter(|t| t.2 == 'R').count();
    let nw = bus.trace.iter().filter(|t| t.2 == 'W').count();
    println!(
        "register events: {} reads, {} writes, {} distinct written, {} distinct read-before-write (status candidates)",
        nr,
        nw,
        bus.written.len(),
        bus.status_map.len()
    );

    {
        let mut f = fs::File::create(format!("{out_base}.trace"))?;
        let mut chunk = String::with_capacity(65536);
        for &(i, pc, k, ad, v) in &bus.trace {
            let _ = writeln!(
                chunk,
                "{i} {} {k} {ad:04X} {v:02X} {}",
                format_pc(pc, banked, dlo, dhi),
                sym_of(pc)
            );
            if chunk.len() >= 65536 {
                f.write_all(chunk.as_bytes())?;
                chunk.clear();
            }
        }
        if !chunk.is_empty() {
            f.write_all(chunk.as_bytes())?;
        }
    }

    if let Some(ref wtsv_path) = args.wtsv {
        let fl = first_loop.unwrap_or(u64::MAX);
        let mut f = fs::File::create(wtsv_path)?;
        writeln!(
            f,
            "seq\ticount\tphase\tctx\tbank\tpc\tfunc\tframe\tcallsite\tcaller\taddr\tval"
        )?;
        let fe = |l: i64| -> String {
            if l < 0 {
                "-".to_string()
            } else {
                format_pc(l as usize, banked, dlo, dhi)
            }
        };
        let holder = |l: usize| -> String {
            fn_of(l).map_or_else(
                || "-".to_string(),
                |idx| format_pc(syms[idx].lin_addr, banked, dlo, dhi),
            )
        };
        for (n, &(ti, callee, site, caller, isr)) in bus.wctx.iter().enumerate() {
            let (i, pc, _k, ad, v) = bus.trace[ti];
            let bk = if !banked {
                "-".to_string()
            } else if pc < 0x8000 {
                "C".to_string()
            } else if dlo <= pc && pc < dhi {
                "D".to_string()
            } else {
                ((pc >> 15) - 1).to_string()
            };
            let site_str = if site == -2 {
                "irq".to_string()
            } else {
                fe(site)
            };
            writeln!(
                f,
                "{n}\t{i}\t{}\t{}\t{bk}\t{}\t{}\t{}\t{site_str}\t{}\t{ad:04X}\t{v:02X}",
                if i < fl { "init" } else { "loop" },
                if isr != 0 { "isr" } else { "main" },
                format_pc(pc, banked, dlo, dhi),
                holder(pc),
                fe(callee),
                fe(caller)
            )?;
        }
    }

    {
        let mut buf = String::new();
        for &ad in &bus.status_order {
            if let Some(e) = bus.status_map.get(&ad) {
                let _ = writeln!(
                    buf,
                    "{:04X} reads={} first_pc={} {} icount={} init={:02X}",
                    e.addr,
                    e.count,
                    format_pc(e.first_pc, banked, dlo, dhi),
                    sym_of(e.first_pc),
                    e.first_ic,
                    init_x[usize::from(e.addr)]
                );
            }
        }
        fs::write(format!("{out_base}.status"), buf)?;
    }

    {
        let mut buf = String::new();
        for &k in &bus.sfr_order {
            if let Some(e) = bus.sfr_map.get(&k) {
                let vals: Vec<String> = e.vals.iter().map(|v| format!("{v:02X}")).collect();
                let _ = writeln!(
                    buf,
                    "{} {:02X} n={} first_pc={} {} icount={} vals={}",
                    e.kind,
                    e.addr,
                    e.count,
                    format_pc(e.first_pc, banked, dlo, dhi),
                    sym_of(e.first_pc),
                    e.first_ic,
                    vals.join(" ")
                );
            }
        }
        fs::write(format!("{out_base}.sfr"), buf)?;
    }

    fs::write(format!("{out_base}.x"), &cpu.x[..])?;
    fs::write(format!("{out_base}.iram"), cpu.ram)?;

    {
        let written_vec: Vec<u16> = bus.written.iter().copied().collect();
        let banks_vec: Vec<u8> = bank_seen.iter().copied().collect();
        let irq_head: Vec<(u64, u8, u16)> = cpu.irq_log.iter().take(2000).copied().collect();
        let payload = serde_json::json!({
            "first_loop": first_loop,
            "irq_log": irq_head,
            "stop": stop,
            "icount": cpu.icount,
            "pc": cpu.pc,
            "written": written_vec,
            "status": bus.status_order,
            "irqs": cpu.irq_log.len(),
            "bank_writes": cpu.bank_writes_map(),
            "bank_switches": bank_sw,
            "bank_switches_init": sw_at_loop,
            "banks": banks_vec,
        });
        fs::write(format!("{out_base}.json"), serde_json::to_string(&payload)?)?;
    }

    let watched = bus.watched;
    let rwatched_order = bus.rwatched_order;
    let rwatched_map = bus.rwatched_map;
    let movc_counts = bus.movc_counts;
    let movc_sites = bus.movc_sites;
    let rd_site = bus.rd_site;

    if let Some(ref model) = model_opt {
        if model.cfg.level != ModelLevel::Model1 {
            let mut win_buf = String::new();
            let mut a_wr_set = BTreeSet::new();
            let mut a_rd_set = BTreeSet::new();
            for &(i, pc, k, ad, v) in &model.wlog {
                let pc_u = usize::from(pc);
                let _ = writeln!(
                    win_buf,
                    "{i} {} {k} {ad:04X} {v:08X} {}",
                    format_pc(pc_u, banked, dlo, dhi),
                    sym_of(pc_u)
                );
                if k == 'A' {
                    a_wr_set.insert(ad);
                } else if k == 'a' {
                    a_rd_set.insert(ad);
                }
            }
            fs::write(format!("{out_base}.win"), win_buf)?;
            let fl_preview: Vec<String> = model
                .flash_log
                .iter()
                .take(12)
                .map(|(b, n)| format!("('{}', {})", format_hex_bytes(b), n))
                .collect();
            println!(
                "window events: {}; A regs written {} read {}; flash cmds [{}]",
                model.wlog.len(),
                a_wr_set.len(),
                a_rd_set.len(),
                fl_preview.join(", ")
            );
            if !model.ireg_log.is_empty() {
                println!(
                    "ireg ops: {} {:?}",
                    model.ireg_log.len(),
                    &model.ireg_log[..model.ireg_log.len().min(10)]
                );
            }
        }

        if matches!(model.cfg.level, ModelLevel::Model4 | ModelLevel::Full) {
            let mut usb_buf = String::new();
            for step in &model.results {
                let res_str = match &step.outcome {
                    StepOutcome::Ok => "OK".to_string(),
                    StepOutcome::Stall => "STALL".to_string(),
                    StepOutcome::Data(b) => format_hex_bytes(b),
                    StepOutcome::Note(s) => s.clone(),
                };
                let line = format!(
                    "{} {} -> {}",
                    step.name,
                    format_hex_bytes(&step.setup),
                    res_str
                );
                let _ = writeln!(usb_buf, "{line}");
                let preview = if line.len() > 150 {
                    &line[..150]
                } else {
                    &line
                };
                if let StepOutcome::Data(b) = &step.outcome {
                    println!("  USB {} (len {})", preview, b.len());
                } else {
                    println!("  USB {} ", preview);
                }
            }
            fs::write(format!("{out_base}.usb"), usb_buf)?;
            println!(
                "  host script done {} of {}, SETUPs sent with no TRB armed {}",
                model.results.len(),
                model.script.len(),
                model.unarmed
            );
        }
    }

    for &(i, pc, ad, v) in watched.iter().take(200) {
        println!("  watch i={i} {} {ad:04X} <- {v:02X}", sym_of(pc));
    }
    for &ad in &rwatched_order {
        if let Some(e) = rwatched_map.get(&ad) {
            println!(
                "  rwatch {:04X} reads={} first {} icount={} value {:02X}",
                e.addr,
                e.count,
                sym_of(e.first_pc),
                e.first_ic,
                e.val
            );
        }
    }
    if args.movc {
        println!(
            "MOVC from 0x8000 and above, (table region, code region) -> count, first site, first address:"
        );
        for (k, &n) in &movc_counts {
            if let Some(&(site_pc, site_ad)) = movc_sites.get(k) {
                println!(
                    "  table in {}, code in {}: {}  first {} -> {:04X}",
                    k.0,
                    k.1,
                    n,
                    sym_of(site_pc),
                    site_ad
                );
            }
        }
    }

    println!("top poll sites:");
    let mut top_polls: Vec<((usize, u16), u64)> = rd_site.into_iter().collect();
    top_polls.sort_by_key(|a| std::cmp::Reverse(a.1));
    for ((spc, sa), n) in top_polls.into_iter().take(8) {
        println!("  {:<28} {:04X} x{}", sym_of(spc), sa, n);
    }

    let tgt_of = |l: usize| -> i64 {
        let op = img[l];
        let pc = if l < 0x8000 || !banked {
            l
        } else {
            0x8000 | (l & 0x7FFF)
        };
        let t = if op == 0x12 {
            (usize::from(img[l + 1]) << 8) | usize::from(img[l + 2])
        } else {
            ((pc + 2) & 0xF800) | (usize::from(op >> 5) << 8) | usize::from(img[l + 1])
        };
        if let Some(&th) = thunks.get(&t) {
            return th as i64;
        }
        if t < 0x8000 || !banked || (dlo <= t && t < dhi) {
            t as i64
        } else if l >= 0x8000 {
            ((l & !0x7FFF) + (t & 0x7FFF)) as i64
        } else {
            -1
        }
    };
    let fs_label = |l: i64| -> String {
        if l < 0 {
            "?:bank".to_string()
        } else {
            sym_of(l as usize)
        }
    };

    if let Some(ref c_range) = args.calls {
        if let Some((a, b)) = c_range.split_once(':') {
            if let (Ok(lo), Ok(hi)) = (a.parse::<u64>(), b.parse::<u64>()) {
                for &(i, sp, pc) in &calls {
                    if lo <= i && i <= hi {
                        println!(
                            "  i={} sp={:02X} {} -> {}",
                            i,
                            sp,
                            sym_of(pc),
                            fs_label(tgt_of(pc))
                        );
                    }
                }
            }
        }
    }

    for &(pc, acc, dp) in &pcl {
        println!(
            "  pc {} {:<30} A={:02X} DPTR={:04X} op={:02X}",
            format_pc(pc, banked, dlo, dhi),
            sym_of(pc),
            acc,
            dp,
            img[pc]
        );
    }

    println!("last calls:");
    let start = calls.len().saturating_sub(12);
    for &(i, sp, pc) in &calls[start..] {
        println!(
            "  i={} sp={:02X} {} -> {}",
            i,
            sp,
            sym_of(pc),
            fs_label(tgt_of(pc))
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_scripts_match_expected_lengths() {
        assert_eq!(host1_script().len(), 19);
        assert_eq!(host_s_script().len(), 17);
    }

    #[test]
    fn s51_parsers_handle_ucsim_output() {
        let stop =
            "Stop at 0x0123: (104) Breakpoint\nSimulated 42 ticks\n0x1fd0 3c c3 10 11 12 13 14 15";
        let (pc, reason) = parse_s51_stop_line(stop).expect("stop line");
        assert_eq!(pc, 0x0123);
        assert!(reason.contains("Breakpoint"));

        let dump = "F 0x02a0 00 NOP\n\
0x00          01 02 03 04 05 06 07 08 ........\n\
0x0000          aa bb cc dd ........\n";
        assert_eq!(parse_s51_pc(dump), Some(0x02A0));
        let dumps = parse_s51_dumps(dump);
        assert_eq!(dumps.iram[0], Some(0x01));
        assert_eq!(dumps.iram[7], Some(0x08));
        assert_eq!(dumps.xram[0], Some(0xAA));
        assert_eq!(dumps.xram[3], Some(0xDD));
    }

    #[test]
    fn power_cut_on_spi_op_halts_runner_cleanly_with_flash_preserved() {
        // Minimal 8051 program:
        // MOV P2,#0xFB (CS=0); MOV 0xC9,#0x06; MOV P2,#0xFF (WREN)
        // MOV P2,#0xFB; MOV 0xC9,#0x20; MOV 0xC9,#0x00; MOV 0xC9,#0x10; MOV 0xC9,#0x00; MOV P2,#0xFF (SE 4K @ 0x1000)
        // SJMP $
        let code: &[u8] = &[
            0x75, 0xA0, 0xFB, 0x75, 0xC9, 0x06, 0x75, 0xA0, 0xFF, 0x75, 0xA0, 0xFB, 0x75, 0xC9,
            0x20, 0x75, 0xC9, 0x00, 0x75, 0xC9, 0x10, 0x75, 0xC9, 0x00, 0x75, 0xA0, 0xFF, 0x80,
            0xFE,
        ];
        let mut flash = vec![0xAAu8; 0x2000];
        flash[0x0000..0x0010].fill(0x11);

        let mut opts = ProfileOptions::v2(4);
        opts.cfg.writable_flash = true;
        opts.check_forbidden_spi = false;
        opts.check_pin_mux = false;
        opts.check_canaries = false;
        opts.max_insns = Some(1000);

        let script = vec![HostStep::wait(500_000)];
        let res = run_profile_with_hook(code, &flash, script, opts, |_cpu, model| {
            model.power_cut_on_spi_op = Some((0x20, 1));
        })
        .expect("power cut should return Ok(ProfileResult)");

        assert!(res.model.power_cut_triggered);
        assert!(res.cpu.icount < 50);
        // Sector 0 untouched, sector 1 (0x1000..0x2000) partially erased with non-0xFF garbage.
        assert!(res.model.flash[0x0000..0x0010].iter().all(|&b| b == 0x11));
        assert!(res.model.flash[0x1000..0x2000].iter().any(|&b| b != 0xFF));
        assert!(res.model.flash[0x1000..0x2000].contains(&0xFF));
    }
}
