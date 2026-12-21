// SPDX-License-Identifier: GPL-2.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::fwtool::map::parse_map_symbols_file;
use clap::Args;

use crate::EmuError;
use crate::cpu::C51;
use crate::fixtures::{gd, hdmi_mode, hid_get, hid_set, make_flash_with_serial, set_if_req};
use crate::periph::{ChipModel, ChipModelConfig, CodecI2cConfig, HostStep, WaitCond};
use crate::runner::{ProfileOptions, run_profile};

#[derive(Debug, Clone, Args)]
pub struct CodecArgs {
    #[arg(long)]
    pub v2: bool,
    pub code: PathBuf,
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

fn sym_addr(syms: &BTreeMap<String, u32>, name: &str) -> Result<u32, EmuError> {
    syms.get(name)
        .copied()
        .ok_or_else(|| EmuError::Assertion(format!("missing symbol '{name}' in .map")))
}

fn create_sim(
    code: &[u8],
    flash_bytes: &[u8],
    v3: bool,
    respond: bool,
    stuck_scl_low: bool,
    p0_val: u8,
    p2_pin_mask: u8,
) -> (C51, ChipModel) {
    let mut cpu = C51::new(code);
    cpu.x[0..0x8000].fill(0xA5);

    let mut cfg = if v3 {
        let mut c = ChipModelConfig::v3(4);
        c.p0_val = Some(p0_val);
        c
    } else {
        ChipModelConfig::v2(4)
    };
    cfg.codec_i2c = Some(CodecI2cConfig {
        respond,
        stuck_scl_low,
    });
    cfg.p2_pin_mask = p2_pin_mask;

    let model = ChipModel::new(&mut cpu, cfg, flash_bytes.to_vec(), Vec::new());
    let mirror_len = flash_bytes.len().min(0x30);
    cpu.x[0x1FD0..0x1FD0 + mirror_len].copy_from_slice(&flash_bytes[..mirror_len]);
    cpu.x[if v3 { 0x3F02 } else { 0x7F02 }] = 0x5A;
    // Seed PIN_MUX[4]=1 (SPI boot ROM state); S-series also seeds 0xD2A1 and 0xD095.
    cpu.x[0xF01F] = 0x10;
    if v3 {
        cpu.x[0xD2A1] = 0x24;
        cpu.x[0xD095] = 0xF2;
    }

    (cpu, model)
}

fn boot_to_main(cpu: &mut C51, model: &mut ChipModel, max_insns: u64) -> Result<u64, EmuError> {
    for _ in 0..max_insns {
        cpu.step(model)?;
        if (cpu.sfr[0xA8] & 0x80) != 0 && cpu.insvc.is_empty() {
            model.ea_seen = true;
            return Ok(cpu.icount);
        }
    }
    Err(EmuError::Assertion(format!(
        "firmware failed to reach EA=1 main loop within {max_insns} insns"
    )))
}

fn run_poll_tick(
    cpu: &mut C51,
    model: &mut ChipModel,
    v3: bool,
    poll_sym_pc: Option<u16>,
    step_budget: usize,
) -> Result<bool, EmuError> {
    // Inject two 5 ms Timer 0 IRQs (10 ms) and step through one main-loop poll pass.
    for _ in 0..2 {
        cpu.sfr[0x88] |= 0x20; // TF0
        cpu.check_irq();
        for _ in 0..200 {
            cpu.step(model)?;
            if cpu.insvc.is_empty() {
                break;
            }
        }
    }

    let expected_bank = u8::from(v3);
    let mut saw_poll = false;
    let mut entry_sp = 0u8;
    for _ in 0..step_budget {
        cpu.step(model)?;
        if !v3 {
            ensure(
                cpu.bank == 0,
                format!("non-banked V2 switched to bank {}", cpu.bank),
            )?;
        }
        if !saw_poll && cpu.bank == expected_bank && poll_sym_pc == Some(cpu.pc) {
            saw_poll = true;
            entry_sp = cpu.sfr[0x81];
        } else if saw_poll
            && (!v3 || cpu.pc < 0x8000)
            && cpu.insvc.is_empty()
            && cpu.sfr[0x81] < entry_sp
        {
            return Ok(true);
        }
    }
    Ok(saw_poll)
}

fn test_normal_boot_and_mic_debounce(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(usize, u64), EmuError> {
    let mscf_off = sym_addr(syms, "_ms_cfg_default")? as usize;
    let cap_flags = code[mscf_off + 7];
    ensure(
        (cap_flags & 0x04) == 0x04,
        format!("MS_CAP_EXT_CODEC (0x04) clear in cap_flags=0x{cap_flags:02X}"),
    )?;

    let (mut cpu, mut model) = create_sim(code, flash_bytes, true, true, false, 0xCB, 0xFF);
    let boot_ic = boot_to_main(&mut cpu, &mut model, 4_000_000)?;

    ensure(
        cpu.x[0xD2A1] == 0x20,
        format!("0xD2A1=0x{:02X}, want 0x20", cpu.x[0xD2A1]),
    )?;

    {
        let slave = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
        ensure(
            slave.bus_clear_clocks >= 9,
            format!(
                "expected >= 9 bus-clear clocks, got {}",
                slave.bus_clear_clocks
            ),
        )?;
        ensure(
            slave.bad_pin_mux.is_empty(),
            format!(
                "I2C toggled with PIN_MUX[4|7] set: {:?}",
                &slave.bad_pin_mux[..slave.bad_pin_mux.len().min(8)]
            ),
        )?;
        ensure(
            slave.unexpected_addrs.is_empty(),
            format!(
                "unexpected I2C slave addrs: {:?}",
                &slave.unexpected_addrs[..slave.unexpected_addrs.len().min(8)]
            ),
        )?;
        ensure(
            (cpu.x[0xF01F] & 0x10) == 0x10,
            format!("PIN_MUX bit 4 not 1 at idle: 0x{:02X}", cpu.x[0xF01F]),
        )?;

        let b1_mux_writes: Vec<u8> = model
            .pin_mux_writes_detailed
            .iter()
            .filter(|&&(_, bank, _, _)| bank == 1)
            .map(|&(_, _, _, v)| v)
            .collect();
        ensure(
            b1_mux_writes.len() >= 2,
            format!(
                "expected >= 2 PIN_MUX writes in BANK1, got {:?}",
                b1_mux_writes
            ),
        )?;
        ensure(
            b1_mux_writes.iter().any(|&v| (v & 0x90) == 0x00),
            format!("codec_init did not clear PIN_MUX[4|7]: {:?}", b1_mux_writes),
        )?;
        let last_mux = *b1_mux_writes.last().unwrap_or(&0);
        ensure(
            (last_mux & 0x10) == 0x10,
            format!("codec_init did not restore PIN_MUX[4]=1: 0x{last_mux:02X}"),
        )?;

        ensure(
            slave.writes.len() >= 32,
            format!("too few CJC8988 writes: {}", slave.writes.len()),
        )?;
        ensure(
            slave.writes[0] == (0x1E, 0x00),
            format!(
                "first codec write must be R15 reset (0x1E, 0x00), got {:?}",
                slave.writes[0]
            ),
        )?;

        let expected_init_pairs: [(u8, u8); 19] = [
            (0x01, 0xA3), // R0  +9 dB PGA muted at boot
            (0x03, 0xA3), // R1  +9 dB PGA muted at boot
            (0x04, 0x80), // R2  LOUT1V analog mute + ZC=1
            (0x07, 0x80), // R3  ROUT1V analog mute + ZC=1 + VU
            (0x0E, 0x0A), // R7  I2S 24-bit slave
            (0x2B, 0x00), // R21 LADC muted at boot
            (0x2D, 0x00), // R22 RADC muted at boot
            (0x2E, 0x01), // R23 ADD1 TOEN=1
            (0x30, 0x00), // R24 ADCDAT driven
            (0x32, 0xC0), // R25 PWR1 VMIDSEL=01 (2x50k) + VREF, AIN/ADC off
            (0x35, 0xF8), // R26 PWR2 DAC/LOUT1/ROUT1/LOUT2/ROUT2 on
            (0x40, 0x50), // R32 LINPUT2 +13 dB mic boost
            (0x42, 0x50), // R33 RINPUT2 +13 dB mic boost
            (0x45, 0x52), // R34 LOUTM1 DAC-only
            (0x46, 0x50), // R35 LOUTM2 bypass off
            (0x48, 0x52), // R36 ROUTM1 bypass off
            (0x4B, 0x50), // R37 ROUTM2 DAC-only
            (0x50, 0x80), // R40 LOUT2V analog mute + ZC=1
            (0x53, 0x80), // R41 ROUT2V analog mute + ZC=1 + VU
        ];
        for pair in expected_init_pairs {
            ensure(
                slave.writes.contains(&pair),
                format!("missing CJC8988 write {pair:?}"),
            )?;
        }

        let r2_vals: Vec<u8> = slave
            .writes
            .iter()
            .filter(|&&(reg, _)| reg == 0x04)
            .map(|&(_, val)| val)
            .collect();
        let r3_vals: Vec<u8> = slave
            .writes
            .iter()
            .filter(|&&(reg, _)| reg == 0x07)
            .map(|&(_, val)| val)
            .collect();
        ensure(
            r2_vals.first() == Some(&0x80) && r3_vals.first() == Some(&0x80),
            format!("R2/R3 ramp must start at analog mute 0x80: {r2_vals:?}"),
        )?;
        ensure(
            r2_vals.last() == Some(&0xEE) && r3_vals.last() == Some(&0xEE),
            format!(
                "final R2/R3={:?}/{:?}, want 0xEE (-11 dB + ZC)",
                r2_vals.last(),
                r3_vals.last()
            ),
        )?;
        let r40_vals: Vec<u8> = slave
            .writes
            .iter()
            .filter(|&&(reg, _)| reg == 0x50)
            .map(|&(_, val)| val)
            .collect();
        let r41_vals: Vec<u8> = slave
            .writes
            .iter()
            .filter(|&&(reg, _)| reg == 0x53)
            .map(|&(_, val)| val)
            .collect();
        ensure(
            r2_vals == r3_vals && r40_vals == r2_vals && r41_vals == r3_vals,
            "R2/R3 and R40/R41 ramp steps diverged",
        )?;
        ensure(
            r2_vals.len() >= 8 && r2_vals.windows(2).all(|w| w[0] < w[1]),
            format!("R2 ramp not strictly monotonic: {r2_vals:?}"),
        )?;
        ensure(
            r2_vals
                .iter()
                .all(|&v| (v & 0x80) == 0x80 && (v & 0x7F) <= 0x79),
            format!("R2/R3 missing ZC or exceeded 0 dB (0x79): {r2_vals:?}"),
        )?;
        ensure(
            slave.regs.get(&2) == Some(&0x0EE)
                && slave.regs.get(&3) == Some(&0x1EE)
                && slave.regs.get(&40) == Some(&0x0EE)
                && slave.regs.get(&41) == Some(&0x1EE),
            format!(
                "CJC8988 R2/R3/R40/R41 final 9-bit register mismatch: {:?}/{:?}/{:?}/{:?}",
                slave.regs.get(&2),
                slave.regs.get(&3),
                slave.regs.get(&40),
                slave.regs.get(&41)
            ),
        )?;
        ensure(
            slave.regs.get(&10) == Some(&0x0FE) && slave.regs.get(&11) == Some(&0x1FE),
            format!(
                "CJC8988 R10/R11 final 9-bit register mismatch: {:?}/{:?}",
                slave.regs.get(&10),
                slave.regs.get(&11)
            ),
        )?;
        ensure(
            slave.regs.get(&0) == Some(&0x1A3) && slave.regs.get(&1) == Some(&0x1A3),
            "CJC8988 R0/R1 final 9-bit register mismatch",
        )?;
        ensure(
            slave.regs.get(&7) == Some(&0x00A)
                && slave.regs.get(&23) == Some(&0x001)
                && slave.regs.get(&25) == Some(&0x0C0)
                && slave.regs.get(&26) == Some(&0x1F8),
            format!(
                "CJC8988 R7/R23/R25/R26 mismatch: R7={:?} R23={:?} R25={:?} R26={:?}",
                slave.regs.get(&7),
                slave.regs.get(&23),
                slave.regs.get(&25),
                slave.regs.get(&26)
            ),
        )?;
    }

    ensure(
        &cpu.x[0xD280..0xD283] == b"\x01\x01\x01",
        "ASRC enable 0xD280..0xD282 mismatch",
    )?;
    ensure(
        &cpu.x[0xD284..0xD28A] == b"\x08\x00\x09\x00\x08\x00",
        format!("route 6 mixer bytes={:02x?}", &cpu.x[0xD284..0xD28A]),
    )?;
    ensure(
        cpu.x[0xD28D] == 0x08,
        format!("route 6 0xD28D=0x{:02X}, want 0x08", cpu.x[0xD28D]),
    )?;
    ensure(
        cpu.x[0xD28E] == 0x21,
        format!("route 6 0xD28E=0x{:02X}, want 0x21", cpu.x[0xD28E]),
    )?;
    ensure(
        (cpu.x[0xD090] & 0x03) == 0x02
            && cpu.x[0xD095] == 0xD2
            && cpu.x[0xD096] == 0x21
            && (cpu.x[0xD09C] & 0x08) == 0x00,
        format!(
            "ASP not active for CJC8988: 0xD090=0x{:02X} 0xD095=0x{:02X} 0xD096=0x{:02X} 0xD09C=0x{:02X}",
            cpu.x[0xD090], cpu.x[0xD095], cpu.x[0xD096], cpu.x[0xD09C]
        ),
    )?;

    let poll_sym_pc = (sym_addr(syms, "_audio_codec_poll")? & 0xFFFF) as u16;

    model.cfg.p0_val = Some(0x8B); // P0.6 = 0
    for tick_i in 1..=10 {
        ensure(
            run_poll_tick(&mut cpu, &mut model, true, Some(poll_sym_pc), 60_000)?,
            format!("glitch poll {tick_i} did not run audio_codec_poll"),
        )?;
        ensure(
            cpu.x[0xD284] == 0x08,
            format!("switched early on glitch poll {tick_i}"),
        )?;
    }
    model.cfg.p0_val = Some(0xCB); // P0.6 = 1
    ensure(
        run_poll_tick(&mut cpu, &mut model, true, Some(poll_sym_pc), 60_000)?,
        "glitch release poll did not run audio_codec_poll",
    )?;
    ensure(
        cpu.x[0xD284] == 0x08,
        "route 6 changed after glitch release",
    )?;

    model.cfg.p0_val = Some(0x8B); // P0.6 = 0
    for tick_i in 1..=25 {
        ensure(
            run_poll_tick(&mut cpu, &mut model, true, Some(poll_sym_pc), 250_000)?,
            format!("low poll {tick_i} did not run audio_codec_poll"),
        )?;
        if tick_i < 20 {
            ensure(
                cpu.x[0xD284] == 0x08,
                format!(
                    "switched to route 11 early at poll {tick_i}: 0xD284=0x{:02X}",
                    cpu.x[0xD284]
                ),
            )?;
            ensure(cpu.x[0xD28E] == 0x21, "0xD28E changed before poll 20")?;
            ensure(
                model.p2_writes_post_ea1.is_empty(),
                format!("P2 written before mic debounce completed at poll {tick_i}"),
            )?;
        } else {
            ensure(
                cpu.x[0xD284] == 0x09,
                format!(
                    "did not switch to route 11 at poll {tick_i}: 0xD284=0x{:02X}",
                    cpu.x[0xD284]
                ),
            )?;
            ensure(cpu.x[0xD286] == 0x09, "route 11 0xD286 mismatch")?;
            ensure(
                cpu.x[0xD28D] == 0x08,
                format!("route 11 0xD28D=0x{:02X}", cpu.x[0xD28D]),
            )?;
            ensure(
                cpu.x[0xD28E] == 0x21,
                format!("route 11 0xD28E=0x{:02X}", cpu.x[0xD28E]),
            )?;
        }
    }
    {
        let slave = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave after mic plug".into()))?;
        ensure(
            slave.regs.get(&25) == Some(&0x0FC)
                && slave.regs.get(&0) == Some(&0x123)
                && slave.regs.get(&21) == Some(&0x1C3),
            format!(
                "mic plug did not power up R25/R0/R21: R25={:?} R0={:?} R21={:?}",
                slave.regs.get(&25),
                slave.regs.get(&0),
                slave.regs.get(&21)
            ),
        )?;
        ensure(
            slave.bad_pin_mux.is_empty() && (cpu.x[0xF01F] & 0x10) == 0x10,
            "I2C PIN_MUX hygiene violation on mic plug",
        )?;
    }

    model.cfg.p0_val = Some(0xCB); // P0.6 = 1
    ensure(
        run_poll_tick(&mut cpu, &mut model, true, Some(poll_sym_pc), 250_000)?,
        "unplug poll did not run audio_codec_poll",
    )?;
    ensure(
        cpu.x[0xD284] == 0x08 && cpu.x[0xD285] == 0x00 && cpu.x[0xD286] == 0x09,
        format!(
            "unplug did not immediately restore route 6: {:02x?}",
            &cpu.x[0xD284..0xD288]
        ),
    )?;
    ensure(
        cpu.x[0xD28D] == 0x08 && cpu.x[0xD28E] == 0x21,
        "unplug 0xD28D/0xD28E mismatch",
    )?;
    // Step one more main-loop poll so audio_mixer_sync() commits MIXER_DIRTY_MIC power-down.
    ensure(
        run_poll_tick(&mut cpu, &mut model, true, Some(poll_sym_pc), 250_000)?,
        "post-unplug sync poll did not run audio_codec_poll",
    )?;
    {
        let slave = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave after mic unplug".into()))?;
        ensure(
            slave.regs.get(&25) == Some(&0x0C0)
                && slave.regs.get(&0) == Some(&0x1A3)
                && slave.regs.get(&21) == Some(&0x100),
            format!(
                "mic unplug did not power down R25/R0/R21: R25={:?} R0={:?} R21={:?}",
                slave.regs.get(&25),
                slave.regs.get(&0),
                slave.regs.get(&21)
            ),
        )?;
        ensure(
            slave.bad_pin_mux.is_empty() && (cpu.x[0xF01F] & 0x10) == 0x10,
            "I2C PIN_MUX hygiene violation on mic unplug",
        )?;
    }
    ensure(
        cpu.movx_ri == 0,
        format!("executed MOVX @Ri: {}", cpu.movx_ri),
    )?;

    let n_writes = model.codec_slave.as_ref().map_or(0, |s| s.writes.len());
    Ok((n_writes, boot_ic))
}

fn test_nack_and_stuck_bus_bounded(
    code: &[u8],
    flash_bytes: &[u8],
) -> Result<(u64, u64), EmuError> {
    let (mut c_nack, mut m_nack) = create_sim(code, flash_bytes, true, false, false, 0xCB, 0xFF);
    let ic_nack = boot_to_main(&mut c_nack, &mut m_nack, 1_500_000)?;
    ensure(
        m_nack
            .codec_slave
            .as_ref()
            .is_some_and(|s| s.writes.is_empty()),
        "NACKed codec unexpectedly recorded writes",
    )?;
    ensure(
        (c_nack.x[0xF01F] & 0x10) == 0x10,
        "NACKed boot did not restore PIN_MUX[4]=1",
    )?;

    let (mut c_scl, mut m_scl) = create_sim(code, flash_bytes, true, false, true, 0xCB, 0xFF);
    let ic_scl = boot_to_main(&mut c_scl, &mut m_scl, 1_500_000)?;
    ensure(
        m_scl
            .codec_slave
            .as_ref()
            .is_some_and(|s| s.writes.is_empty()),
        "stuck-low SCL unexpectedly recorded writes",
    )?;
    ensure(
        (c_scl.x[0xF01F] & 0x10) == 0x10,
        "stuck-low SCL boot did not restore PIN_MUX[4]=1",
    )?;

    Ok((ic_nack, ic_scl))
}

fn parse_rst_sym(rst_path: &Path, sym_name: &str) -> Result<usize, EmuError> {
    let text = fs::read_to_string(rst_path).map_err(|source| EmuError::IoPath {
        path: rst_path.to_path_buf(),
        source,
    })?;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(addr_hex), Some(line_no), Some(sym)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if addr_hex.len() == 6
            && addr_hex.bytes().all(|b| b.is_ascii_hexdigit())
            && line_no.bytes().all(|b| b.is_ascii_digit())
            && sym.trim_end_matches(':') == sym_name
        {
            if let Ok(addr) = usize::from_str_radix(addr_hex, 16) {
                return Ok(addr);
            }
        }
    }
    Err(EmuError::Assertion(format!(
        "{sym_name} symbol missing from {}",
        rst_path.display()
    )))
}

fn test_recovery_isolation(
    code: &[u8],
    flash_bytes: &[u8],
    map_path: &Path,
) -> Result<(), EmuError> {
    let (mut cpu, mut model) = create_sim(code, flash_bytes, true, true, false, 0x8B, 0xFD);
    boot_to_main(&mut cpu, &mut model, 4_000_000)?;
    let wr_init = model.codec_slave.as_ref().map_or(0, |s| s.writes.len());
    ensure(
        wr_init >= 32 && cpu.x[0xD2A1] == 0x20,
        format!(
            "P2.1==0 failed normal codec init: writes={wr_init} D2A1=0x{:02X}",
            cpu.x[0xD2A1]
        ),
    )?;

    let board_rst = super::variant_sibling(map_path, "board.rst");
    let bit_addr = parse_rst_sym(&board_rst, "_recovery_mode")?;
    cpu.ram[0x20 + (bit_addr >> 3)] |= 1 << (bit_addr & 7);

    let (trans0, wr0) = {
        let s = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
        (s.bus_transitions, s.writes.len())
    };
    let reg0 = model.audio_reg_writes.len();
    let bw0 = cpu.bank_counts;

    for _ in 0..25 {
        run_poll_tick(&mut cpu, &mut model, true, None, 2_000)?;
    }

    let (trans1, wr1) = {
        let s = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
        (s.bus_transitions, s.writes.len())
    };
    ensure(
        trans1 == trans0,
        "HID-only mode toggled P2.3/P2.4 during poll",
    )?;
    ensure(wr1 == wr0, "HID-only mode wrote codec I2C during poll")?;
    ensure(
        model.audio_reg_writes.len() == reg0,
        "HID-only mode wrote 0xD280..0xD2A6 during poll",
    )?;
    ensure(
        cpu.bank_counts == bw0,
        format!(
            "HID-only poll switched banks: {:?} -> {:?}",
            bw0,
            cpu.bank_writes_map()
        ),
    )?;
    ensure(
        (cpu.x[0xF01F] & 0x10) == 0x10,
        "HID-only poll cleared PIN_MUX[4]",
    )?;

    Ok(())
}

fn test_delayed_por_retry(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<usize, EmuError> {
    let poll_sym_pc = (sym_addr(syms, "_audio_codec_poll")? & 0xFFFF) as u16;
    let (mut cpu, mut model) = create_sim(code, flash_bytes, true, false, false, 0xCB, 0xFF);
    boot_to_main(&mut cpu, &mut model, 1_500_000)?;
    ensure(
        model
            .codec_slave
            .as_ref()
            .is_some_and(|s| s.writes.is_empty()),
        "delayed-POR codec unexpectedly recorded writes during cold-boot NACK",
    )?;
    ensure(
        (cpu.x[0xF01F] & 0x10) == 0x10,
        "delayed-POR boot did not restore PIN_MUX[4]=1",
    )?;

    // Codec exits POR before the 500 ms retry window (50 x 10 ms polls).
    if let Some(slave) = model.codec_slave.as_mut() {
        slave.respond = true;
    }
    for _ in 0..50 {
        run_poll_tick(&mut cpu, &mut model, true, Some(poll_sym_pc), 4_000_000)?;
    }

    let n_writes = model.codec_slave.as_ref().map_or(0, |s| s.writes.len());
    ensure(
        n_writes >= 32,
        format!("delayed-POR retry expected >= 32 I2C writes, got {n_writes}"),
    )?;
    ensure(
        (cpu.x[0xF01F] & 0x10) == 0x10,
        "delayed-POR retry did not restore PIN_MUX[4]=1",
    )?;
    Ok(n_writes)
}

fn test_v2_caps_via_hid(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    let mscf_off = sym_addr(syms, "_ms_cfg_default")? as usize;
    let cap_flags = code[mscf_off + 7];
    ensure(
        (cap_flags & 0x04) == 0x04,
        format!("MS_CAP_EXT_CODEC (0x04) clear in cap_flags=0x{cap_flags:02X}"),
    )?;
    ensure(
        !syms.contains_key("_mixer_state"),
        "unexpected S-series _mixer_state symbol on ms2131",
    )?;

    let (s_info, d_info) = hid_set(0x0300, 4, &[0xA0, 0x00, 0, 0, 0, 0, 0, 0]);
    let (s_info2, d_info2) = hid_set(0x0300, 4, &[0xA0, 0x06, 0, 0, 0, 0, 0, 0]);
    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_out("s_info", s_info, d_info),
        HostStep::control_in("g_info", hid_get(0x0300, 4, 8)),
        HostStep::control_out("s_info2", s_info2, d_info2),
        HostStep::control_in("g_info2", hid_get(0x0300, 4, 8)),
    ];
    let mut opts = ProfileOptions::v2(4);
    opts.cfg.codec_i2c = Some(CodecI2cConfig {
        respond: true,
        stuck_scl_low: false,
    });
    opts.cfg.p2_pin_mask = 0xFD;
    opts.max_insns = Some(4_000_000);
    let res = run_profile(code, flash_bytes, script, opts)?;

    let info = res.first_bytes("g_info")?;
    ensure(
        info.len() == 8 && info[3] == 0x31 && (info[4] & 0x04) == 0x04,
        format!("V2 GET_INFO cap mismatch: {info:02X?}"),
    )?;
    let info2 = res.first_bytes("g_info2")?;
    ensure(
        info2.len() == 8 && (info2[2] & 0x02) == 0x00,
        format!("V2 GET_INFO2 CAP2_AUDIO_MIXER must be 0: {info2:02X?}"),
    )?;
    ensure(
        res.model.p0_reads.is_empty() && res.model.p0_writes.is_empty(),
        "V2 USB boot accessed P0 (0x80)",
    )?;
    Ok(())
}

fn check_v2_p0_unused(model: &ChipModel, ctx: &str) -> Result<(), EmuError> {
    ensure(
        model.p0_reads.is_empty() && model.p0_writes.is_empty(),
        format!(
            "{ctx}: unexpected P0 (0x80) access (DVSS_6 GND safety): reads={:?} writes={:?}",
            &model.p0_reads[..model.p0_reads.len().min(4)],
            &model.p0_writes[..model.p0_writes.len().min(4)],
        ),
    )
}

fn test_v2_normal_boot_and_mic_debounce(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(usize, u64), EmuError> {
    let (mut cpu, mut model) = create_sim(code, flash_bytes, false, true, false, 0xFF, 0xFD);
    let boot_ic = boot_to_main(&mut cpu, &mut model, 4_000_000)?;
    ensure(
        cpu.bank == 0,
        format!("expected cpu.bank==0, got {}", cpu.bank),
    )?;
    check_v2_p0_unused(&model, "v2_boot")?;

    {
        let slave = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
        ensure(
            slave.bus_clear_clocks >= 9,
            format!(
                "expected >= 9 bus-clear clocks, got {}",
                slave.bus_clear_clocks
            ),
        )?;
        ensure(
            slave.bad_pin_mux.is_empty(),
            format!(
                "I2C toggled with PIN_MUX[4|7] set: {:?}",
                &slave.bad_pin_mux[..slave.bad_pin_mux.len().min(8)]
            ),
        )?;
        ensure(
            slave.unexpected_addrs.is_empty(),
            format!(
                "unexpected I2C slave addrs: {:?}",
                &slave.unexpected_addrs[..slave.unexpected_addrs.len().min(8)]
            ),
        )?;
        ensure(
            (cpu.x[0xF01F] & 0x10) == 0x10,
            format!("PIN_MUX bit 4 not 1 at idle: 0x{:02X}", cpu.x[0xF01F]),
        )?;

        let mux_writes: Vec<u8> = model
            .pin_mux_writes_detailed
            .iter()
            .map(|&(_, _, _, v)| v)
            .collect();
        ensure(
            mux_writes.iter().any(|&v| (v & 0x90) == 0x00),
            format!("codec_init did not clear PIN_MUX[4|7]: {mux_writes:?}"),
        )?;
        let last_mux = *mux_writes.last().unwrap_or(&0);
        ensure(
            (last_mux & 0x10) == 0x10,
            format!("codec_init did not restore PIN_MUX[4]=1: 0x{last_mux:02X}"),
        )?;

        ensure(
            slave.writes.len() >= 32,
            format!("too few CJC8988 writes: {}", slave.writes.len()),
        )?;
        ensure(
            slave.writes[0] == (0x1E, 0x00),
            format!(
                "first codec write must be R15 reset (0x1E, 0x00), got {:?}",
                slave.writes[0]
            ),
        )?;

        let expected_init_pairs: [(u8, u8); 19] = [
            (0x01, 0xA3), // R0  +9 dB PGA muted at boot
            (0x03, 0xA3), // R1  +9 dB PGA muted at boot
            (0x04, 0x80), // R2  LOUT1V analog mute + ZC=1
            (0x07, 0x80), // R3  ROUT1V analog mute + ZC=1 + VU
            (0x0E, 0x0A), // R7  I2S 24-bit slave
            (0x2B, 0x00), // R21 LADC muted at boot
            (0x2D, 0x00), // R22 RADC muted at boot
            (0x2E, 0x01), // R23 ADD1 TOEN=1
            (0x30, 0x00), // R24 ADCDAT driven
            (0x32, 0xC0), // R25 PWR1 VMIDSEL=01 (2x50k) + VREF, AIN/ADC off
            (0x35, 0xF8), // R26 PWR2 DAC/LOUT1/ROUT1/LOUT2/ROUT2 on
            (0x40, 0x50), // R32 LINPUT2 +13 dB mic boost
            (0x42, 0x50), // R33 RINPUT2 +13 dB mic boost
            (0x45, 0x52), // R34 LOUTM1 DAC-only
            (0x46, 0x50), // R35 LOUTM2 analog bypass off
            (0x48, 0x52), // R36 ROUTM1 analog bypass off
            (0x4B, 0x50), // R37 ROUTM2 DAC-only
            (0x50, 0x80), // R40 LOUT2V analog mute + ZC=1
            (0x53, 0x80), // R41 ROUT2V analog mute + ZC=1 + VU
        ];
        for pair in expected_init_pairs {
            ensure(
                slave.writes.contains(&pair),
                format!("missing CJC8988 write {pair:?}"),
            )?;
        }

        ensure(
            slave.regs.get(&2) == Some(&0x0EE)
                && slave.regs.get(&3) == Some(&0x1EE)
                && slave.regs.get(&40) == Some(&0x0EE)
                && slave.regs.get(&41) == Some(&0x1EE),
            format!(
                "CJC8988 R2/R3/R40/R41 final 9-bit register mismatch: {:?}/{:?}/{:?}/{:?}",
                slave.regs.get(&2),
                slave.regs.get(&3),
                slave.regs.get(&40),
                slave.regs.get(&41)
            ),
        )?;
        ensure(
            slave.regs.get(&10) == Some(&0x0FE) && slave.regs.get(&11) == Some(&0x1FE),
            format!(
                "CJC8988 R10/R11 final 9-bit register mismatch: {:?}/{:?}",
                slave.regs.get(&10),
                slave.regs.get(&11)
            ),
        )?;
        ensure(
            slave.regs.get(&0) == Some(&0x1A3) && slave.regs.get(&1) == Some(&0x1A3),
            "CJC8988 R0/R1 final 9-bit register mismatch",
        )?;
        ensure(
            slave.regs.get(&7) == Some(&0x00A)
                && slave.regs.get(&23) == Some(&0x001)
                && slave.regs.get(&25) == Some(&0x0C0)
                && slave.regs.get(&26) == Some(&0x1F8),
            format!(
                "CJC8988 R7/R23/R25/R26 mismatch: R7={:?} R23={:?} R25={:?} R26={:?}",
                slave.regs.get(&7),
                slave.regs.get(&23),
                slave.regs.get(&25),
                slave.regs.get(&26)
            ),
        )?;
    }

    ensure(
        cpu.x[0xD090] == 0x02
            && cpu.x[0xD096] == 0x11
            && cpu.x[0xF0A2] == 0x08
            && cpu.x[0xF0A3] == 0xFF
            && cpu.x[0xF0A4] == 0x00
            && (cpu.x[0xF0A6] & 0x01) == 0x00
            && (cpu.x[0xF015] & 0x10) == 0x00,
        format!(
            "V2 codec audio/ASP init mismatch: D090=0x{:02X} D096=0x{:02X} F0A2=0x{:02X} F0A4=0x{:02X} F0A6=0x{:02X} F015=0x{:02X}",
            cpu.x[0xD090],
            cpu.x[0xD096],
            cpu.x[0xF0A2],
            cpu.x[0xF0A4],
            cpu.x[0xF0A6],
            cpu.x[0xF015],
        ),
    )?;

    let poll_sym_pc = (sym_addr(syms, "_audio_codec_poll")? & 0xFFFF) as u16;

    // Short P2.1 = 1 glitch (< 20 polls) must not enable mic path.
    model.cfg.p2_pin_mask = 0xFF;
    for tick_i in 1..=10 {
        ensure(
            run_poll_tick(&mut cpu, &mut model, false, Some(poll_sym_pc), 60_000)?,
            format!("glitch poll {tick_i} did not run audio_codec_poll"),
        )?;
        ensure(
            cpu.x[0xF0A2] == 0x08,
            format!("switched early on glitch poll {tick_i}"),
        )?;
    }
    model.cfg.p2_pin_mask = 0xFD;
    ensure(
        run_poll_tick(&mut cpu, &mut model, false, Some(poll_sym_pc), 60_000)?,
        "glitch release poll did not run audio_codec_poll",
    )?;
    ensure(cpu.x[0xF0A2] == 0x08, "0xF0A2 changed after glitch release")?;

    // Sustained P2.1 = 1 (0xFF) for 20 polls plugs mic in.
    model.cfg.p2_pin_mask = 0xFF;
    for tick_i in 1..=25 {
        ensure(
            run_poll_tick(&mut cpu, &mut model, false, Some(poll_sym_pc), 250_000)?,
            format!("plug poll {tick_i} did not run audio_codec_poll"),
        )?;
        if tick_i < 20 {
            ensure(
                cpu.x[0xF0A2] == 0x08,
                format!(
                    "switched mic on early at poll {tick_i}: F0A2=0x{:02X}",
                    cpu.x[0xF0A2]
                ),
            )?;
            ensure(
                model.p2_writes_post_ea1.is_empty(),
                format!("P2 written before mic debounce completed at poll {tick_i}"),
            )?;
        } else {
            ensure(
                cpu.x[0xF0A2] == 0x09,
                format!(
                    "did not set 0xF0A2=0x09 at poll {tick_i}: 0x{:02X}",
                    cpu.x[0xF0A2]
                ),
            )?;
        }
    }
    {
        let slave = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave after mic plug".into()))?;
        ensure(
            slave.regs.get(&25) == Some(&0x0FC)
                && slave.regs.get(&0) == Some(&0x123)
                && slave.regs.get(&1) == Some(&0x123)
                && slave.regs.get(&21) == Some(&0x1C3)
                && slave.regs.get(&22) == Some(&0x1C3),
            format!(
                "mic plug did not power up R25/R0/R1/R21/R22: R25={:?} R0={:?} R1={:?} R21={:?} R22={:?}",
                slave.regs.get(&25),
                slave.regs.get(&0),
                slave.regs.get(&1),
                slave.regs.get(&21),
                slave.regs.get(&22),
            ),
        )?;
        ensure(
            slave.bad_pin_mux.is_empty() && (cpu.x[0xF01F] & 0x10) == 0x10,
            "I2C PIN_MUX hygiene violation on mic plug",
        )?;
    }

    // P2.1 = 0 (0xFD) immediately unplugs mic and powers down AIN/ADC.
    model.cfg.p2_pin_mask = 0xFD;
    ensure(
        run_poll_tick(&mut cpu, &mut model, false, Some(poll_sym_pc), 250_000)?,
        "unplug poll did not run audio_codec_poll",
    )?;
    ensure(
        cpu.x[0xF0A2] == 0x08 && cpu.x[0xF0A3] == 0xFF,
        format!(
            "unplug did not restore 0xF0A2/0xF0A3=0x08/0xFF: 0x{:02X}/0x{:02X}",
            cpu.x[0xF0A2], cpu.x[0xF0A3]
        ),
    )?;
    {
        let slave = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave after mic unplug".into()))?;
        ensure(
            slave.regs.get(&25) == Some(&0x0C0)
                && slave.regs.get(&0) == Some(&0x1A3)
                && slave.regs.get(&1) == Some(&0x1A3)
                && slave.regs.get(&21) == Some(&0x100)
                && slave.regs.get(&22) == Some(&0x100),
            format!(
                "mic unplug did not power down R25/R0/R1/R21/R22: R25={:?} R0={:?} R1={:?} R21={:?} R22={:?}",
                slave.regs.get(&25),
                slave.regs.get(&0),
                slave.regs.get(&1),
                slave.regs.get(&21),
                slave.regs.get(&22),
            ),
        )?;
        ensure(
            slave.bad_pin_mux.is_empty() && (cpu.x[0xF01F] & 0x10) == 0x10,
            "I2C PIN_MUX hygiene violation on mic unplug",
        )?;
    }
    check_v2_p0_unused(&model, "v2_mic_debounce")?;
    ensure(
        cpu.movx_ri == 0,
        format!("executed MOVX @Ri: {}", cpu.movx_ri),
    )?;

    let n_writes = model.codec_slave.as_ref().map_or(0, |s| s.writes.len());
    Ok((n_writes, boot_ic))
}

fn test_v2_nack_retry_exhaustion_and_stuck_bus(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
    map_path: &Path,
) -> Result<(u64, u64), EmuError> {
    let poll_sym_pc = (sym_addr(syms, "_audio_codec_poll")? & 0xFFFF) as u16;
    let inited_addr = sym_addr(syms, "_codec_inited")? as usize;
    let codec_rst = super::variant_sibling(map_path, "codec_v2.rst");
    let retry_addr = parse_rst_sym(&codec_rst, "_codec_retry_left")?;

    let (mut c_nack, mut m_nack) = create_sim(code, flash_bytes, false, false, false, 0xFF, 0xFD);
    let ic_nack = boot_to_main(&mut c_nack, &mut m_nack, 1_500_000)?;
    ensure(
        m_nack
            .codec_slave
            .as_ref()
            .is_some_and(|s| s.writes.is_empty()),
        "NACKed codec unexpectedly recorded writes",
    )?;
    ensure(
        (c_nack.x[0xF01F] & 0x10) == 0x10,
        "NACKed boot did not restore PIN_MUX[4]=1",
    )?;
    ensure(
        c_nack.x[inited_addr] == 0 && c_nack.x[retry_addr] == 4,
        format!(
            "unexpected initial NACK state: inited={} retry_left={}",
            c_nack.x[inited_addr], c_nack.x[retry_addr]
        ),
    )?;

    // Run 4 * 50 = 200+ polls to exhaust all 4 retries at 500 ms intervals.
    for _ in 0..205 {
        run_poll_tick(&mut c_nack, &mut m_nack, false, Some(poll_sym_pc), 250_000)?;
    }
    ensure(
        c_nack.x[retry_addr] == 0 && c_nack.x[inited_addr] == 0,
        format!(
            "NACK retry exhaustion failed: retry_left={} inited={}",
            c_nack.x[retry_addr], c_nack.x[inited_addr]
        ),
    )?;
    ensure(
        m_nack
            .codec_slave
            .as_ref()
            .is_some_and(|s| s.writes.is_empty()),
        "NACKed retries unexpectedly recorded writes",
    )?;
    ensure(
        (c_nack.x[0xF01F] & 0x10) == 0x10,
        "NACK retry exhaustion did not restore PIN_MUX[4]=1",
    )?;

    // Once exhausted, subsequent polls must not probe even if a slave appears.
    if let Some(slave) = m_nack.codec_slave.as_mut() {
        slave.respond = true;
    }
    for _ in 0..55 {
        run_poll_tick(&mut c_nack, &mut m_nack, false, Some(poll_sym_pc), 60_000)?;
    }
    ensure(
        c_nack.x[inited_addr] == 0
            && m_nack
                .codec_slave
                .as_ref()
                .is_some_and(|s| s.writes.is_empty()),
        "codec probe continued after retry exhaustion",
    )?;
    check_v2_p0_unused(&m_nack, "v2_nack")?;

    let (mut c_scl, mut m_scl) = create_sim(code, flash_bytes, false, false, true, 0xFF, 0xFD);
    let ic_scl = boot_to_main(&mut c_scl, &mut m_scl, 1_500_000)?;
    ensure(
        m_scl
            .codec_slave
            .as_ref()
            .is_some_and(|s| s.writes.is_empty()),
        "stuck-low SCL unexpectedly recorded writes",
    )?;
    ensure(
        (c_scl.x[0xF01F] & 0x10) == 0x10,
        "stuck-low SCL boot did not restore PIN_MUX[4]=1",
    )?;
    check_v2_p0_unused(&m_scl, "v2_scl")?;

    Ok((ic_nack, ic_scl))
}

fn test_v2_delayed_por_retry(
    code: &[u8],
    flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<usize, EmuError> {
    let poll_sym_pc = (sym_addr(syms, "_audio_codec_poll")? & 0xFFFF) as u16;
    let inited_addr = sym_addr(syms, "_codec_inited")? as usize;
    let (mut cpu, mut model) = create_sim(code, flash_bytes, false, false, false, 0xFF, 0xFD);
    boot_to_main(&mut cpu, &mut model, 1_500_000)?;
    ensure(
        model
            .codec_slave
            .as_ref()
            .is_some_and(|s| s.writes.is_empty()),
        "delayed-POR codec unexpectedly recorded writes during cold-boot NACK",
    )?;
    ensure(
        (cpu.x[0xF01F] & 0x10) == 0x10,
        "delayed-POR boot did not restore PIN_MUX[4]=1",
    )?;

    if let Some(slave) = model.codec_slave.as_mut() {
        slave.respond = true;
    }
    for _ in 0..50 {
        run_poll_tick(&mut cpu, &mut model, false, Some(poll_sym_pc), 4_000_000)?;
    }

    let n_writes = model.codec_slave.as_ref().map_or(0, |s| s.writes.len());
    ensure(
        n_writes >= 32 && cpu.x[inited_addr] == 1,
        format!(
            "delayed-POR retry expected >= 32 I2C writes and inited=1, got writes={n_writes} inited={}",
            cpu.x[inited_addr]
        ),
    )?;
    ensure(
        (cpu.x[0xF01F] & 0x10) == 0x10
            && cpu.x[0xF0A2] == 0x08
            && cpu.x[0xF0A4] == 0x00
            && (cpu.x[0xF0A6] & 0x01) == 0x00,
        "delayed-POR retry did not apply V2 codec routing or restore PIN_MUX[4]=1",
    )?;
    check_v2_p0_unused(&model, "v2_por_retry")?;
    Ok(n_writes)
}

fn test_v2_recovery_isolation(
    code: &[u8],
    flash_bytes: &[u8],
    map_path: &Path,
) -> Result<(), EmuError> {
    let (mut cpu, mut model) = create_sim(code, flash_bytes, false, true, false, 0xFF, 0xFD);
    boot_to_main(&mut cpu, &mut model, 4_000_000)?;
    let wr_init = model.codec_slave.as_ref().map_or(0, |s| s.writes.len());
    ensure(
        wr_init >= 32 && cpu.x[0xF0A4] == 0x00,
        format!(
            "P2.1==0 failed normal codec init: writes={wr_init} F0A4=0x{:02X}",
            cpu.x[0xF0A4]
        ),
    )?;

    let board_rst = super::variant_sibling(map_path, "board.rst");
    let bit_addr = parse_rst_sym(&board_rst, "_recovery_mode")?;
    cpu.ram[0x20 + (bit_addr >> 3)] |= 1 << (bit_addr & 7);

    let (trans0, wr0) = {
        let s = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
        (s.bus_transitions, s.writes.len())
    };
    let mix_before = cpu.x[0xF0A2..=0xF0A6].to_vec();

    for _ in 0..25 {
        run_poll_tick(&mut cpu, &mut model, false, None, 2_000)?;
    }

    let (trans1, wr1) = {
        let s = model
            .codec_slave
            .as_ref()
            .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
        (s.bus_transitions, s.writes.len())
    };
    ensure(
        trans1 == trans0,
        "HID-only mode toggled P2.3/P2.4 during poll",
    )?;
    ensure(wr1 == wr0, "HID-only mode wrote codec I2C during poll")?;
    ensure(
        cpu.x[0xF0A2..=0xF0A6] == mix_before[..],
        "HID-only mode mutated 0xF0A2..0xF0A6 during poll",
    )?;
    ensure(
        (cpu.x[0xF01F] & 0x10) == 0x10,
        "HID-only poll cleared PIN_MUX[4]",
    )?;
    check_v2_p0_unused(&model, "v2_recovery")?;

    Ok(())
}

pub fn run(args: &CodecArgs) -> Result<(), EmuError> {
    let code = fs::read(&args.code).map_err(|source| EmuError::IoPath {
        path: args.code.clone(),
        source,
    })?;
    let flash_bytes = fs::read(&args.bin).map_err(|source| EmuError::IoPath {
        path: args.bin.clone(),
        source,
    })?;
    let syms = parse_map_symbols_file(&args.map)?;

    if args.v2 {
        test_v2_caps_via_hid(&code, &flash_bytes, &syms)?;
        let (n_writes, boot_ic) = test_v2_normal_boot_and_mic_debounce(&code, &flash_bytes, &syms)?;
        let (ic_nack, ic_scl) =
            test_v2_nack_retry_exhaustion_and_stuck_bus(&code, &flash_bytes, &syms, &args.map)?;
        let retry_writes = test_v2_delayed_por_retry(&code, &flash_bytes, &syms)?;
        test_v2_recovery_isolation(&code, &flash_bytes, &args.map)?;

        println!(
            "PASS fw-codec-ms2131: i2c_writes={n_writes} (R15+29+unmute->R2/R3/R40/R41=0xEE/dac=0xFE), retry_writes={retry_writes}, \
CAP_EXT_CODEC=1, CAP2_AUDIO_MIXER=0, P0_access=0, 0xD090=0x02, 0xD096=0x11, 0xF0A2=0x08, 0xF0A4=0x00, 0xF0A6[0]=0, 0xF015[4]=0, \
PIN_MUX[4]=1, P2.1_debounce(glitch+20->0x09/R25=0xFC+unplug->0x08/R25=0xC0)=OK, \
bounded_boot(ack={boot_ic},nack={ic_nack},scl_low={ic_scl}), recovery(0_i2c,0_mix)=OK"
        );
        return Ok(());
    }

    let (n_writes, boot_ic) = test_normal_boot_and_mic_debounce(&code, &flash_bytes, &syms)?;
    let (ic_nack, ic_scl) = test_nack_and_stuck_bus_bounded(&code, &flash_bytes)?;
    let retry_writes = test_delayed_por_retry(&code, &flash_bytes, &syms)?;
    test_recovery_isolation(&code, &flash_bytes, &args.map)?;
    test_v3_non_pcm_and_uac_regs(&code, &flash_bytes, &syms)?;
    test_v3_delayed_init_live_non_pcm(&code, &flash_bytes, &syms)?;

    println!(
        "PASS fw-codec-ms2131s: i2c_writes={n_writes} (R15+29+ana_ramp->0xEE/dac=0xFE), retry_writes={retry_writes}, \
0xD2A1=0x20, 0xD28E=0x21, 0xD090=0x02, 0xD096=0x21, PIN_MUX[4]=1, P0.6_debounce(glitch+20->r11/R25=0xFC+unplug->r6/R25=0xC0)=OK, \
bounded_boot(ack={boot_ic},nack={ic_nack},scl_low={ic_scl}), recovery(0_i2c,0_d28x)=OK, \
non_pcm_hp_dirty=OK, delayed_init_non_pcm=OK, uac_out_mute_0xD09D=OK, f00a_192k_clear=OK"
    );
    Ok(())
}

fn test_v3_non_pcm_and_uac_regs(
    code: &[u8],
    _flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    let sig_addr = (sym_addr(syms, "_signal_present")? & 0xFFFF) as usize;
    let rx_st_addr = (sym_addr(syms, "_rx_state")? & 0xFFFF) as usize;
    let inited_addr = (sym_addr(syms, "_codec_inited")? & 0xFFFF) as usize;
    let non_pcm_addr = (sym_addr(syms, "_aud_non_pcm")? & 0xFFFF) as usize;
    let mix_dirty_addr = (sym_addr(syms, "_mixer_dirty")? & 0xFFFF) as usize;
    let flash = make_flash_with_serial(true);

    let mut opts = ProfileOptions::v3(4);
    opts.cfg.codec_i2c = Some(CodecI2cConfig {
        respond: true,
        stuck_scl_low: false,
    });
    opts.cfg.p0_val = Some(0xCB);
    opts.cfg.p2_pin_mask = 0xFF;
    opts.max_insns = Some(28_000_000);

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_mode("1080p60_rgb", false),
        HostStep::hdmi_wait_cond(
            "wait_lock",
            WaitCond::new(move |c, _| {
                c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && c.x[inited_addr] == 1
            }),
            3_500_000,
        ),
        // UAC IN Alt 1 (96k) with UAC OUT Alt 0 -> 0xD09D == 1, 0xF0B0[2] == 0.
        HostStep::control_in("uac_in_alt1", set_if_req(3, 1)),
        HostStep::wait(40_000),
        HostStep::snapshot("in1_out0"),
        // Simulate prior 192k 0xF00A[1] set, then switch to 48k Alt 2 -> must clear 0xF00A[1].
        HostStep::poke_xram(0xF00A, 0x0A),
        HostStep::control_in("uac_in_alt2", set_if_req(3, 2)),
        HostStep::wait(40_000),
        HostStep::snapshot("after_48k"),
        // UAC OUT Alt 1 -> 0xD09D == 0 while UAC IN Alt 0 sets 0xF0B0[2] == 1 independently.
        HostStep::control_in("uac_out_alt1", set_if_req(4, 1)),
        HostStep::wait(40_000),
        HostStep::snapshot("in2_out1"),
        HostStep::control_in("uac_in_alt0", set_if_req(3, 0)),
        HostStep::wait(40_000),
        HostStep::snapshot("in0_out1"),
        HostStep::control_in("uac_out_alt0", set_if_req(4, 0)),
        HostStep::wait(40_000),
        HostStep::snapshot("in0_out0"),
        // Drive HDMI audio non-PCM (RX_PKT_AUD_STS = 0xE364 bit 3) -> codec HP muted (0x80).
        HostStep::poke_xram_slice(0xE364, vec![0x88, 0x00, 0x00, 0x00]),
        HostStep::hdmi_wait_cond(
            "wait_non_pcm_mute",
            WaitCond::new(move |c, _| c.x[non_pcm_addr] == 1 && c.x[mix_dirty_addr] == 0),
            1_500_000,
        ),
        HostStep::wait(40_000),
        // Drop HDMI lock -> rx_drop_lock sets aud_non_pcm = 0 and MIXER_DIRTY_HP -> HP unmuted (0xEE).
        HostStep::hdmi_unplug(),
        HostStep::hdmi_wait_cond(
            "wait_drop_unmute",
            WaitCond::new(move |c, _| {
                c.x[sig_addr] == 0 && c.x[non_pcm_addr] == 0 && c.x[mix_dirty_addr] == 0
            }),
            2_500_000,
        ),
        HostStep::wait(40_000),
    ];

    let res = run_profile(code, &flash, script, opts)?;

    let s_in1_out0 = &res.snapshot("in1_out0")?.x;
    let s_48k = &res.snapshot("after_48k")?.x;
    let s_in2_out1 = &res.snapshot("in2_out1")?.x;
    let s_in0_out1 = &res.snapshot("in0_out1")?.x;
    let s_in0_out0 = &res.snapshot("in0_out0")?.x;
    ensure(
        s_in1_out0[0xD09D] == 1 && (s_in1_out0[0xF0B0] & 0x04) == 0,
        format!(
            "alt_aud_out==0 mute mismatch: D09D={} F0B0=0x{:02X}",
            s_in1_out0[0xD09D], s_in1_out0[0xF0B0]
        ),
    )?;
    ensure(
        (s_48k[0xF00A] & 0x02) == 0,
        format!("48k did not clear 0xF00A[1]: F00A=0x{:02X}", s_48k[0xF00A]),
    )?;
    ensure(
        s_in2_out1[0xD09D] == 0 && (s_in2_out1[0xF0B0] & 0x04) == 0,
        format!(
            "uac_out=1 uac_in=2 mismatch: D09D={} F0B0=0x{:02X}",
            s_in2_out1[0xD09D], s_in2_out1[0xF0B0]
        ),
    )?;
    ensure(
        s_in0_out1[0xD09D] == 0 && (s_in0_out1[0xF0B0] & 0x04) == 0x04,
        format!(
            "uac_out=1 uac_in=0 mismatch: D09D={} F0B0=0x{:02X}",
            s_in0_out1[0xD09D], s_in0_out1[0xF0B0]
        ),
    )?;
    ensure(
        s_in0_out0[0xD09D] == 1,
        format!(
            "uac_out=0 restore mute mismatch: D09D={}",
            s_in0_out0[0xD09D]
        ),
    )?;

    let slave = res
        .model
        .codec_slave
        .as_ref()
        .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
    let r2_seq: Vec<u8> = slave
        .writes
        .iter()
        .filter(|&&(reg, _)| reg == 0x04)
        .map(|&(_, val)| val)
        .collect();
    let idx_boot = r2_seq.iter().position(|&v| v == 0xEE);
    let idx_mute =
        idx_boot.and_then(|i| r2_seq[i..].iter().position(|&v| v == 0x80).map(|j| i + j));
    let idx_unmute =
        idx_mute.and_then(|i| r2_seq[i..].iter().position(|&v| v == 0xEE).map(|j| i + j));
    ensure(
        idx_unmute.is_some() && slave.regs.get(&2) == Some(&0x0EE),
        format!(
            "rx_drop_lock did not clear non-PCM HP mute via MIXER_DIRTY_HP: R2 seq={r2_seq:02X?}, final R2={:?}",
            slave.regs.get(&2)
        ),
    )?;
    Ok(())
}

fn test_v3_delayed_init_live_non_pcm(
    code: &[u8],
    _flash_bytes: &[u8],
    syms: &BTreeMap<String, u32>,
) -> Result<(), EmuError> {
    let poll_sym_pc = (sym_addr(syms, "_audio_codec_poll")? & 0xFFFF) as u16;
    let sig_addr = (sym_addr(syms, "_signal_present")? & 0xFFFF) as usize;
    let rx_st_addr = (sym_addr(syms, "_rx_state")? & 0xFFFF) as usize;
    let inited_addr = (sym_addr(syms, "_codec_inited")? & 0xFFFF) as usize;
    let non_pcm_addr = (sym_addr(syms, "_aud_non_pcm")? & 0xFFFF) as usize;
    let mix_dirty_addr = (sym_addr(syms, "_mixer_dirty")? & 0xFFFF) as usize;
    let flash = make_flash_with_serial(true);

    let non_pcm_mode = hdmi_mode("1080p60_rgb")
        .ok_or_else(|| EmuError::Assertion("missing 1080p60_rgb".into()))?
        .with_overrides(false, &[(0xE364, 0x0000_0088)]);

    let mut cfg = ChipModelConfig::v3(4);
    cfg.codec_i2c = Some(CodecI2cConfig {
        respond: false,
        stuck_scl_low: false,
    });
    cfg.p0_val = Some(0xCB);
    cfg.p2_pin_mask = 0xFF;

    let script = vec![
        HostStep::control_in("dev", gd(1, 0, 18, 0)),
        HostStep::control_in("set_addr", [0x00, 0x05, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::control_in("set_cfg1", [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
        HostStep::hdmi_raw_mode("1080p60_nonpcm", non_pcm_mode),
        HostStep::hdmi_wait_cond(
            "wait_non_pcm",
            WaitCond::new(move |c, _| {
                c.x[sig_addr] == 1 && c.x[rx_st_addr] == 4 && c.x[non_pcm_addr] == 1
            }),
            3_500_000,
        ),
    ];

    let mut cpu = C51::new(code);
    cpu.x[0..0x8000].fill(0xA5);
    let mut model = ChipModel::new(&mut cpu, cfg, flash.clone(), script);
    let mirror_len = flash.len().min(0x30);
    cpu.x[0x1FD0..0x1FD0 + mirror_len].copy_from_slice(&flash[..mirror_len]);
    cpu.x[0x3F02] = 0x5A;
    cpu.x[0xF01F] = 0x10;
    cpu.x[0xD2A1] = 0x24;
    cpu.x[0xD095] = 0xF2;

    let mut reached_non_pcm = false;
    for _ in 0..8_000_000u64 {
        cpu.step(&mut model)?;
        if (cpu.sfr[0xA8] & 0x80) != 0 && cpu.insvc.is_empty() {
            model.ea_seen = true;
        }
        model.tick(&mut cpu);
        if cpu.x[sig_addr] == 1 && cpu.x[rx_st_addr] == 4 && cpu.x[non_pcm_addr] == 1 {
            reached_non_pcm = true;
            break;
        }
    }
    ensure(
        reached_non_pcm
            && cpu.x[inited_addr] == 0
            && model
                .codec_slave
                .as_ref()
                .is_some_and(|s| s.writes.is_empty()),
        format!(
            "pre-POR live non-PCM state mismatch: reached={reached_non_pcm} inited={}",
            cpu.x[inited_addr]
        ),
    )?;

    if let Some(slave) = model.codec_slave.as_mut() {
        slave.respond = true;
    }
    for _ in 0..55 {
        run_poll_tick(&mut cpu, &mut model, true, Some(poll_sym_pc), 4_000_000)?;
        if cpu.x[inited_addr] == 1 && cpu.x[mix_dirty_addr] == 0 {
            break;
        }
    }
    // Give main loop a couple more iterations to flush audio_mixer_sync() after codec_inited=1.
    for _ in 0..4 {
        run_poll_tick(&mut cpu, &mut model, true, None, 20_000)?;
    }

    let slave = model
        .codec_slave
        .as_ref()
        .ok_or_else(|| EmuError::Assertion("missing codec_slave".into()))?;
    ensure(
        cpu.x[inited_addr] == 1
            && slave.regs.get(&2) == Some(&0x080)
            && slave.regs.get(&3) == Some(&0x180)
            && slave.regs.get(&40) == Some(&0x080)
            && slave.regs.get(&41) == Some(&0x180)
            && slave.regs.get(&5) == Some(&0x008),
        format!(
            "delayed codec init with live aud_non_pcm did not preserve HP mute: inited={} dirty={} R2={:?} R3={:?} R40={:?} R41={:?} R5={:?}",
            cpu.x[inited_addr],
            cpu.x[mix_dirty_addr],
            slave.regs.get(&2),
            slave.regs.get(&3),
            slave.regs.get(&40),
            slave.regs.get(&41),
            slave.regs.get(&5),
        ),
    )?;
    Ok(())
}
