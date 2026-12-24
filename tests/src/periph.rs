// SPDX-License-Identifier: GPL-2.0-only

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use crate::cpu::{Bus, C51};
use crate::fixtures::{HdmiModeSpec, JEDEC_1M, SplitMix64, get_le32, hdmi_mode, put_le32};

pub const EVBUF: usize = 0xFA00;
pub const EVLEN: usize = 0x100;

pub const GHWPARAMS3: u32 = 0x0514_A085;

pub const CJC8988_WR_ADDR: u8 = 0x34;
pub const CJC8988_RD_ADDR: u8 = 0x35;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelLevel {
    Model1,
    Model2,
    Model3,
    Model4,
    #[default]
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusOp {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreemptKind {
    Rd32,
    DivUlong,
}

pub type WaitCondFn = dyn Fn(&C51, &ChipModel) -> bool + Send + Sync;

#[derive(Clone)]
pub struct WaitCond(pub Arc<WaitCondFn>);

impl WaitCond {
    pub fn new<F>(f: F) -> Self
    where
        F: Fn(&C51, &ChipModel) -> bool + Send + Sync + 'static,
    {
        Self(Arc::new(f))
    }
}

impl fmt::Debug for WaitCond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WaitCond(<fn>)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    Ok,
    Stall,
    Data(Vec<u8>),
    Note(String),
}

impl StepOutcome {
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Data(b) => Some(b),
            _ => None,
        }
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }

    pub fn is_stall(&self) -> bool {
        matches!(self, Self::Stall)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepResult {
    pub name: String,
    pub setup: Vec<u8>,
    pub outcome: StepOutcome,
    pub icount: u64,
}

#[derive(Debug, Clone)]
pub enum HostAction {
    Control {
        setup: [u8; 8],
        out_data: Option<Vec<u8>>,
    },
    Wait(u64),
    Snapshot(String),
    Ep7In(u64),
    UsbReset {
        wait_after: u64,
    },
    UsbResetSpeed {
        speed: u8,
        wait_after: u64,
    },
    PokeXram {
        addr: u16,
        val: u8,
    },
    PokeXramSlice {
        addr: u16,
        data: Vec<u8>,
    },
    HdmiMode {
        mode: String,
        sticky_scdc_err: bool,
    },
    HdmiRawMode {
        label: String,
        spec: HdmiModeSpec,
    },
    HdmiGlitch {
        mode: String,
        sticky_scdc_err: bool,
    },
    HdmiUnplug,
    HdmiWaitCond {
        label: String,
        cond: WaitCond,
        timeout: u64,
    },
    HdmiPreempt {
        label: String,
        kind: PreemptKind,
        setup: [u8; 8],
        out_data: Option<Vec<u8>>,
        timeout: u64,
    },
    ArmQuartetHid(BusOp),
    Ep4Nrdy {
        cur_uframe: u16,
    },
    Ep5Nrdy {
        cur_uframe: u16,
        expiry_cnt: u32,
    },
    Ep5DeferEnd(bool),
    Ep5EndCmplt,
    HdmiAcr {
        aud_sts: u32,
        fifo_sts: u32,
        cts: u32,
        n_val: u32,
        trig_mask: u32,
    },
    HdmiDrm {
        raw: [u8; 32],
        trig_mask: u32,
    },
    HdmiAfifoErr(u32),
    AupllLock(u8),
    SinkHpd {
        connected: bool,
        edid: Option<Vec<u8>>,
    },
    OsdAudit(bool),
    M4AuditStart,
    M4IrqRand(Option<u64>),
    WaitReenum(usize),
    WaitColdReset,
    DisableErase(Vec<u8>),
    SetSoffn(u16),
    PulseAvi,
    PulseInt1,
    SetOtgStall(bool),
    ArmEventTrigger {
        label: String,
        cond: WaitCond,
        events: Vec<u32>,
        timeout: u64,
    },
}

#[derive(Debug, Clone)]
pub struct HostStep {
    pub name: String,
    pub action: HostAction,
}

impl HostStep {
    pub fn control(name: impl Into<String>, setup: [u8; 8], out_data: Option<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            action: HostAction::Control { setup, out_data },
        }
    }

    pub fn control_in(name: impl Into<String>, setup: [u8; 8]) -> Self {
        Self::control(name, setup, None)
    }

    pub fn control_out(name: impl Into<String>, setup: [u8; 8], out_data: Vec<u8>) -> Self {
        Self::control(name, setup, Some(out_data))
    }

    pub fn wait(insns: u64) -> Self {
        Self {
            name: "__wait__".into(),
            action: HostAction::Wait(insns),
        }
    }

    pub fn snapshot(label: impl Into<String>) -> Self {
        Self {
            name: "__snapshot__".into(),
            action: HostAction::Snapshot(label.into()),
        }
    }

    pub fn ep7_in(wait_after: u64) -> Self {
        Self {
            name: "__ep7_in__".into(),
            action: HostAction::Ep7In(wait_after),
        }
    }

    pub fn usbrst(wait_after: u64) -> Self {
        Self {
            name: "__usbrst__".into(),
            action: HostAction::UsbReset { wait_after },
        }
    }

    pub fn usbrst_speed(speed: u8, wait_after: u64) -> Self {
        Self {
            name: "__usbrst_speed__".into(),
            action: HostAction::UsbResetSpeed { speed, wait_after },
        }
    }

    pub fn poke_xram(addr: u16, val: u8) -> Self {
        Self {
            name: "__poke_xram__".into(),
            action: HostAction::PokeXram { addr, val },
        }
    }

    pub fn poke_xram_slice(addr: u16, data: Vec<u8>) -> Self {
        Self {
            name: "__poke_xram_slice__".into(),
            action: HostAction::PokeXramSlice { addr, data },
        }
    }

    pub fn hdmi_mode(mode: impl Into<String>, sticky_scdc_err: bool) -> Self {
        Self {
            name: "__hdmi_mode__".into(),
            action: HostAction::HdmiMode {
                mode: mode.into(),
                sticky_scdc_err,
            },
        }
    }

    pub fn hdmi_raw_mode(label: impl Into<String>, spec: HdmiModeSpec) -> Self {
        Self {
            name: "__hdmi_raw_mode__".into(),
            action: HostAction::HdmiRawMode {
                label: label.into(),
                spec,
            },
        }
    }

    pub fn hdmi_glitch(mode: impl Into<String>, sticky_scdc_err: bool) -> Self {
        Self {
            name: "__hdmi_glitch__".into(),
            action: HostAction::HdmiGlitch {
                mode: mode.into(),
                sticky_scdc_err,
            },
        }
    }

    pub fn hdmi_unplug() -> Self {
        Self {
            name: "__hdmi_unplug__".into(),
            action: HostAction::HdmiUnplug,
        }
    }

    pub fn hdmi_wait_cond(label: impl Into<String>, cond: WaitCond, timeout: u64) -> Self {
        Self {
            name: "__hdmi_wait_cond__".into(),
            action: HostAction::HdmiWaitCond {
                label: label.into(),
                cond,
                timeout,
            },
        }
    }

    pub fn hdmi_preempt(
        label: impl Into<String>,
        kind: PreemptKind,
        setup: [u8; 8],
        out_data: Option<Vec<u8>>,
        timeout: u64,
    ) -> Self {
        Self {
            name: "__hdmi_preempt__".into(),
            action: HostAction::HdmiPreempt {
                label: label.into(),
                kind,
                setup,
                out_data,
                timeout,
            },
        }
    }

    pub fn arm_quartet_hid(op: BusOp) -> Self {
        Self {
            name: "__hdmi_arm_quartet_hid__".into(),
            action: HostAction::ArmQuartetHid(op),
        }
    }

    pub fn ep4_nrdy(cur_uframe: u16) -> Self {
        Self {
            name: "__ep4_nrdy__".into(),
            action: HostAction::Ep4Nrdy { cur_uframe },
        }
    }

    pub fn ep5_nrdy(cur_uframe: u16, expiry_cnt: u32) -> Self {
        Self {
            name: "__ep5_nrdy__".into(),
            action: HostAction::Ep5Nrdy {
                cur_uframe,
                expiry_cnt,
            },
        }
    }

    pub fn ep5_defer_end(defer: bool) -> Self {
        Self {
            name: "__ep5_defer_end__".into(),
            action: HostAction::Ep5DeferEnd(defer),
        }
    }

    pub fn ep5_end_cmplt() -> Self {
        Self {
            name: "__ep5_end_cmplt__".into(),
            action: HostAction::Ep5EndCmplt,
        }
    }

    pub fn arm_event_trigger(
        label: impl Into<String>,
        cond: WaitCond,
        events: Vec<u32>,
        timeout: u64,
    ) -> Self {
        let label = label.into();
        Self {
            name: format!("__arm_ev_{label}__"),
            action: HostAction::ArmEventTrigger {
                label,
                cond,
                events,
                timeout,
            },
        }
    }

    pub fn hdmi_acr(aud_sts: u32, fifo_sts: u32, cts: u32, n_val: u32, trig_mask: u32) -> Self {
        Self {
            name: "__hdmi_acr__".into(),
            action: HostAction::HdmiAcr {
                aud_sts,
                fifo_sts,
                cts,
                n_val,
                trig_mask,
            },
        }
    }

    pub fn hdmi_afifo_err(mask: u32) -> Self {
        Self {
            name: "__hdmi_afifo_err__".into(),
            action: HostAction::HdmiAfifoErr(mask),
        }
    }

    pub fn hdmi_drm(raw: [u8; 32], trig_mask: u32) -> Self {
        Self {
            name: "__hdmi_drm__".into(),
            action: HostAction::HdmiDrm { raw, trig_mask },
        }
    }

    pub fn aupll_lock(val: u8) -> Self {
        Self {
            name: "__aupll_lock__".into(),
            action: HostAction::AupllLock(val),
        }
    }

    pub fn sink_hpd(connected: bool, edid: Option<Vec<u8>>) -> Self {
        Self {
            name: "__sink_hpd__".into(),
            action: HostAction::SinkHpd { connected, edid },
        }
    }

    pub fn osd_audit(active: bool) -> Self {
        Self {
            name: "__osd_audit__".into(),
            action: HostAction::OsdAudit(active),
        }
    }

    pub fn m4_audit_start() -> Self {
        Self {
            name: "__m4_audit_start__".into(),
            action: HostAction::M4AuditStart,
        }
    }

    pub fn m4_irq_rand(seed: Option<u64>) -> Self {
        Self {
            name: "__m4_irq_rand__".into(),
            action: HostAction::M4IrqRand(seed),
        }
    }

    pub fn wait_reenum(target_reconnects: usize) -> Self {
        Self {
            name: "__wait_reenum__".into(),
            action: HostAction::WaitReenum(target_reconnects),
        }
    }

    pub fn wait_cold_reset() -> Self {
        Self {
            name: "__wait_cold_reset__".into(),
            action: HostAction::WaitColdReset,
        }
    }

    pub fn disable_erase(ops: Vec<u8>) -> Self {
        Self {
            name: "__disable_erase__".into(),
            action: HostAction::DisableErase(ops),
        }
    }

    pub fn set_soffn(uf: u16) -> Self {
        Self {
            name: "__set_soffn__".into(),
            action: HostAction::SetSoffn(uf),
        }
    }

    pub fn pulse_avi() -> Self {
        Self {
            name: "__pulse_avi__".into(),
            action: HostAction::PulseAvi,
        }
    }

    pub fn pulse_int1() -> Self {
        Self {
            name: "__pulse_int1__".into(),
            action: HostAction::PulseInt1,
        }
    }

    pub fn set_otg_stall(on: bool) -> Self {
        Self {
            name: "__set_otg_stall__".into(),
            action: HostAction::SetOtgStall(on),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColdResetEventKind {
    Dwc3Disconnect,
    EaDisabled,
    EaEnabled,
    PinMux(u8),
    SfrWrite { addr: u8, val: u8 },
    SpimDataDrain,
    XdataWrite { addr: u16, val: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColdResetEvent {
    pub icount: u64,
    pub pc: u16,
    pub bank: u8,
    pub ea: bool,
    pub pin_mux: u8,
    pub kind: ColdResetEventKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisconnectSnapshot {
    pub icount: u64,
    pub iso_ctl: u8,
    pub iso_pkt: u8,
    pub aud_sblk_ctl: u8,
    pub cap_ctl: u8,
    pub cap_path: u8,
    pub aud_ctrl: u8,
    pub uac_mute: u8,
    pub dalepena: u32,
    pub gevntcount: u32,
    pub ep7_xfer_active: bool,
    pub sblk_fifo_dirty: bool,
}

#[derive(Debug, Clone)]
pub struct Ep7CmdRec {
    pub ic: u64,
    pub cmd: u32,
    pub op: u8,
    pub param: u8,
    pub par0: u32,
    pub par1: u32,
    pub par2: u32,
    pub trb0: [u8; 16],
    pub trb1: [u8; 16],
    pub link: [u8; 16],
    pub hdr_a: u32,
    pub hdr_b: u32,
    pub hdr_b_s: u32,
    pub iso_ctl: u8,
    pub iso_pkt: u8,
    pub iso_ctl_s: u8,
    pub iso_pkt_s: u8,
}

#[derive(Debug, Clone)]
pub struct Ep5CmdRec {
    pub ic: u64,
    pub cmd: u32,
    pub op: u8,
    pub param: u16,
    pub par0: u32,
    pub par1: u32,
    pub par2: u32,
    pub trb0: [u8; 16],
    pub trb1: [u8; 16],
    pub link: [u8; 16],
    pub sblk: [u8; 14],
    pub sblk_s: [u8; 14],
    pub status: u8,
}

#[derive(Debug, Clone)]
pub struct Ep9CmdRec {
    pub ic: u64,
    pub cmd: u32,
    pub op: u8,
    pub par0: u32,
    pub par1: u32,
    pub trb0: [u8; 16],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdramFillRec {
    pub ic: u64,
    pub base: u32,
    pub cnt: u32,
    pub word: u32,
    pub bytes: [u8; 4],
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub ic: u64,
    pub x: Box<[u8; 65536]>,
    pub sfr: [u8; 256],
    pub bm_hdr_a: u32,
    pub bm_hdr_b: u32,
    pub bm_video_a_head: Vec<u8>,
    pub trb0: [u8; 16],
    pub trb1: [u8; 16],
    pub link: [u8; 16],
    pub dalepena: u32,
    pub ep7_cmd_count: usize,
    pub ep7_xfer_active: bool,
    pub ep7_nrdy_pending: bool,
    pub ep7_wedged: bool,
    pub ep7_erdy_count: usize,
    pub sblk_fifo_dirty: bool,
    pub iso_ctl_writes: Vec<(u64, u8)>,
    pub iso_pkt_writes: Vec<(u64, u8)>,
    pub s_iso_ctl_writes: Vec<(u64, u8)>,
    pub sdram_fills: Vec<SdramFillRec>,
    pub sdram_words: BTreeMap<u32, [u8; 4]>,
    pub sdram_win_closes: usize,
    pub cap_disables: usize,
    pub cap_enables: usize,
    pub m4_f620_strobes: usize,
    pub bank_writes: BTreeMap<u8, u64>,
}

#[derive(Debug, Clone, Copy)]
pub struct CodecI2cConfig {
    pub respond: bool,
    pub stuck_scl_low: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum I2cState {
    Idle,
    Addr,
    Write,
    Read,
    WaitAckFall,
    Ack,
    WaitMackFall,
    Mack,
    Nacked,
}

#[derive(Debug, Clone)]
pub struct Cjc8988I2cSlave {
    pub respond: bool,
    pub stuck_scl_low: bool,
    prev_msda: u8,
    prev_mscl: u8,
    slave_sda: u8,
    state: I2cState,
    next_state: I2cState,
    bit_cnt: u8,
    shift: u8,
    pending_ack: u8,
    addr_byte: u8,
    cur_reg: u8,
    rd_byte: u8,
    tx_bytes: Vec<u8>,
    pub writes: Vec<(u8, u8)>,
    pub reads: Vec<(u8, u8)>,
    pub regs: BTreeMap<u8, u16>,
    pub seen_codec_addr: bool,
    pub bus_clear_clocks: usize,
    pub bus_transitions: usize,
    pub bad_pin_mux: Vec<(u64, u8)>,
    pub unexpected_addrs: Vec<u8>,
}

impl Cjc8988I2cSlave {
    pub fn new(respond: bool, stuck_scl_low: bool) -> Self {
        Self {
            respond,
            stuck_scl_low,
            prev_msda: 1,
            prev_mscl: 1,
            slave_sda: 1,
            state: I2cState::Idle,
            next_state: I2cState::Idle,
            bit_cnt: 0,
            shift: 0,
            pending_ack: 1,
            addr_byte: 0,
            cur_reg: 0,
            rd_byte: 0,
            tx_bytes: Vec::new(),
            writes: Vec::new(),
            reads: Vec::new(),
            regs: BTreeMap::new(),
            seen_codec_addr: false,
            bus_clear_clocks: 0,
            bus_transitions: 0,
            bad_pin_mux: Vec::new(),
            unexpected_addrs: Vec::new(),
        }
    }

    pub fn master_lines(p2: u8, p3: u8) -> (u8, u8) {
        let msda = if (p3 & 0x08) == 0 && (p2 & 0x08) == 0 {
            0
        } else {
            1
        };
        let mscl = if (p3 & 0x10) == 0 && (p2 & 0x10) == 0 {
            0
        } else {
            1
        };
        (msda, mscl)
    }

    pub fn wire_lines(&self, p2: u8, p3: u8) -> (u8, u8) {
        let (msda, mscl) = Self::master_lines(p2, p3);
        let sda = msda & self.slave_sda;
        let scl = if self.stuck_scl_low { 0 } else { mscl };
        (sda, scl)
    }

    pub fn on_bus_update(&mut self, p2: u8, p3: u8, pin_mux: u8, icount: u64) {
        let (msda, mscl) = Self::master_lines(p2, p3);
        if msda == self.prev_msda && mscl == self.prev_mscl {
            return;
        }
        self.bus_transitions += 1;
        if (pin_mux & 0x90) != 0 {
            self.bad_pin_mux.push((icount, pin_mux));
        }

        let (p_sda, p_scl) = (self.prev_msda, self.prev_mscl);
        self.prev_msda = msda;
        self.prev_mscl = mscl;

        if self.stuck_scl_low {
            return;
        }

        if p_scl == 1 && mscl == 1 && p_sda == 1 && msda == 0 {
            self.state = I2cState::Addr;
            self.bit_cnt = 0;
            self.shift = 0;
            self.slave_sda = 1;
            self.tx_bytes.clear();
            return;
        }

        if p_scl == 1 && mscl == 1 && p_sda == 0 && msda == 1 {
            self.state = I2cState::Idle;
            self.slave_sda = 1;
            self.tx_bytes.clear();
            return;
        }

        if p_scl == 0 && mscl == 1 {
            if !self.seen_codec_addr && msda == 1 {
                self.bus_clear_clocks += 1;
            }
            match self.state {
                I2cState::Addr | I2cState::Write => {
                    self.shift = (self.shift << 1) | msda;
                    self.bit_cnt += 1;
                    if self.bit_cnt == 8 {
                        if self.state == I2cState::Addr {
                            self.addr_byte = self.shift;
                            if self.respond && self.addr_byte == CJC8988_WR_ADDR {
                                self.seen_codec_addr = true;
                                self.pending_ack = 0;
                                self.next_state = I2cState::Write;
                            } else if self.respond && self.addr_byte == CJC8988_RD_ADDR {
                                self.seen_codec_addr = true;
                                self.pending_ack = 0;
                                self.next_state = I2cState::Read;
                            } else {
                                if self.seen_codec_addr
                                    && self.addr_byte != CJC8988_WR_ADDR
                                    && self.addr_byte != CJC8988_RD_ADDR
                                {
                                    self.unexpected_addrs.push(self.addr_byte);
                                }
                                self.pending_ack = 1;
                                self.next_state = I2cState::Nacked;
                            }
                            self.state = I2cState::WaitAckFall;
                        } else {
                            self.tx_bytes.push(self.shift);
                            self.pending_ack = 0;
                            if self.tx_bytes.len() == 1 {
                                self.cur_reg = self.shift;
                            } else if self.tx_bytes.len() == 2 {
                                let (reg_b, val_b) = (self.tx_bytes[0], self.tx_bytes[1]);
                                self.writes.push((reg_b, val_b));
                                let r7 = reg_b >> 1;
                                let v9 = (u16::from(reg_b & 1) << 8) | u16::from(val_b);
                                if r7 == 15 {
                                    self.regs.clear();
                                }
                                self.regs.insert(r7, v9);
                            }
                            self.next_state = I2cState::Write;
                            self.state = I2cState::WaitAckFall;
                        }
                    }
                }
                I2cState::Read => {
                    self.bit_cnt += 1;
                    if self.bit_cnt == 8 {
                        self.reads.push((self.cur_reg, self.rd_byte));
                        self.state = I2cState::WaitMackFall;
                    }
                }
                _ => {}
            }
            return;
        }

        if p_scl == 1 && mscl == 0 {
            match self.state {
                I2cState::WaitAckFall => {
                    self.slave_sda = self.pending_ack;
                    self.state = I2cState::Ack;
                }
                I2cState::Ack => match self.next_state {
                    I2cState::Read => {
                        let r7 = self.cur_reg >> 1;
                        self.rd_byte = (*self.regs.get(&r7).unwrap_or(&0) & 0xFF) as u8;
                        self.bit_cnt = 0;
                        self.slave_sda = (self.rd_byte >> 7) & 1;
                        self.state = I2cState::Read;
                    }
                    I2cState::Write => {
                        self.slave_sda = 1;
                        self.bit_cnt = 0;
                        self.shift = 0;
                        self.state = I2cState::Write;
                    }
                    _ => {
                        self.slave_sda = 1;
                        self.state = I2cState::Idle;
                    }
                },
                I2cState::Read => {
                    self.slave_sda = (self.rd_byte >> (7 - self.bit_cnt)) & 1;
                }
                I2cState::WaitMackFall => {
                    self.slave_sda = 1;
                    self.state = I2cState::Mack;
                }
                I2cState::Mack => {
                    self.slave_sda = 1;
                    self.state = I2cState::Idle;
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChipModelConfig {
    pub level: ModelLevel,
    pub is_s_series: bool,
    pub f620_self_clear: bool,
    pub speed: u8,
    pub unarmed_setup: Option<u16>,
    pub ring_restart: bool,
    pub gap: u64,
    pub p2_pin_mask: u8,
    pub pin_masks: BTreeMap<u8, u8>,
    pub p0_val: Option<u8>,
    pub regbase: u16,
    pub writable_flash: bool,
    pub reenum_flag_addr: Option<u16>,
    pub codec_i2c: Option<CodecI2cConfig>,
    pub force_otg_stall: bool,
    pub irq_stress_period: u64,
    pub oob_watch: Option<(u16, u16, u16, u16)>,
    pub ep9_poison_ec00: bool,
    pub ep9_stale_on_step: Option<String>,
    pub mid_data_reset_step: Option<String>,
    pub preempt_fn_ranges: BTreeMap<String, (u16, u16)>,
    pub trampoline_ranges: Vec<(u16, u16)>,
    pub track_xdata_writes: bool,
    pub track_sfr_writes: bool,
    pub track_hdmi_bus_always: bool,
    /// Passing SDRAM read-capture delay taps (0xF5C1[4:0]) when PLL2 runs at 210 MHz.
    pub eq_pass_taps_210m: Option<BTreeSet<u8>>,
    pub spi_uid: Option<[u8; 16]>,
    pub spi_uid_zbit_strict: bool,
    pub soffn_drift_ppm: Option<i32>,
    pub soffn_tick_24m_x4: Option<u32>,
    pub watch_xram_addrs: Vec<u16>,
}

impl Default for ChipModelConfig {
    fn default() -> Self {
        Self {
            level: ModelLevel::Full,
            is_s_series: false,
            f620_self_clear: false,
            speed: 4,
            unarmed_setup: None,
            ring_restart: false,
            gap: 8_000,
            p2_pin_mask: 0xFF,
            pin_masks: BTreeMap::new(),
            p0_val: None,
            regbase: 0x8000,
            writable_flash: false,
            reenum_flag_addr: None,
            codec_i2c: None,
            force_otg_stall: false,
            irq_stress_period: 0,
            oob_watch: None,
            ep9_poison_ec00: false,
            ep9_stale_on_step: None,
            mid_data_reset_step: None,
            preempt_fn_ranges: BTreeMap::new(),
            trampoline_ranges: Vec::new(),
            track_xdata_writes: false,
            track_sfr_writes: false,
            track_hdmi_bus_always: false,
            eq_pass_taps_210m: None,
            spi_uid: None,
            spi_uid_zbit_strict: false,
            soffn_drift_ppm: None,
            soffn_tick_24m_x4: None,
            watch_xram_addrs: Vec::new(),
        }
    }
}

impl ChipModelConfig {
    pub fn v2(speed: u8) -> Self {
        Self {
            speed,
            ..Self::default()
        }
    }

    pub fn v3(speed: u8) -> Self {
        Self {
            is_s_series: true,
            f620_self_clear: true,
            unarmed_setup: Some(0xFB00),
            codec_i2c: Some(CodecI2cConfig {
                respond: true,
                stuck_scl_low: false,
            }),
            speed,
            ..Self::default()
        }
    }

    pub fn host1() -> Self {
        Self {
            level: ModelLevel::Model4,
            speed: 4,
            gap: 30_000,
            ..Self::default()
        }
    }

    pub fn host_s() -> Self {
        Self {
            level: ModelLevel::Model4,
            f620_self_clear: true,
            unarmed_setup: Some(0xFB00),
            speed: 4,
            gap: 30_000,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveTransfer {
    name: String,
    setup: [u8; 8],
    out_data: Option<Vec<u8>>,
    res: StepOutcome,
    stalled: bool,
}

#[derive(Debug, Clone)]
struct PreemptTarget {
    label: String,
    kind: PreemptKind,
    setup: [u8; 8],
    out_data: Option<Vec<u8>>,
    deadline: u64,
}

#[derive(Debug, Clone)]
struct EventTrigger {
    label: String,
    cond: WaitCond,
    events: Vec<u32>,
    deadline: u64,
}

#[derive(Debug, Clone)]
pub struct ChipModel {
    pub cfg: ChipModelConfig,
    pub error: Option<String>,

    pub ireg: BTreeMap<u8, u16>,
    pub ireg_log: Vec<(char, u8, u16)>,

    pub flash: Vec<u8>,
    spi_rxq: VecDeque<u8>,
    spi_cmd: Vec<u8>,
    spi_cs: u8,
    pub flash_log: Vec<(Vec<u8>, usize)>,
    pub wel: bool,
    pub wip_polls: u32,
    pub disabled_erase_ops: BTreeSet<u8>,
    pub pp_count: usize,
    pub se_count: usize,
    pub ce_count: usize,
    pub spi_ops: Vec<(u8, usize)>,
    pub jedec_id: Option<[u8; 3]>,
    pub power_cut_on_spi_op: Option<(u8, usize)>,
    pub power_cut_triggered: bool,
    power_cut_op_hits: usize,
    pub pdec_avi_acks: usize,
    soffn_frac_num: u64,
    soffn_uf: u16,
    force_otg_stall: bool,

    pub rega: BTreeMap<u16, u32>,
    pub rega_c40c_gevntcount: u32,
    pub rega_c704_dctl: u32,
    pub rega_c70c_dsts: u32,
    pub rega_c720_dalepena: u32,
    pub memb: BTreeMap<u16, u32>,
    pub wlog: Vec<(u64, u16, char, u16, u32)>,
    a_wr: [u8; 4],
    b_wr: [u8; 4],
    b_rd: [u8; 4],

    pub depcmd: Vec<(u64, u8, u32, u32, u32, u32)>,
    csft: bool,

    pub bm: Box<[u8; 65536]>,
    pub script: Vec<HostStep>,
    pub evq: VecDeque<Vec<u32>>,
    pub wpos: usize,
    pub results: Vec<StepResult>,
    cur: Option<ActiveTransfer>,
    pub setup_trb: Option<usize>,
    pub next_at: Option<u64>,
    pub started: bool,
    pub idx: usize,
    pub idle: bool,
    pub unarmed: usize,
    pub pending_nrdy: bool,

    pub ep7_cmds: Vec<Ep7CmdRec>,
    pub ep7_xfer_active: bool,
    pub ep7_nrdy_pending: bool,
    pub ep7_wedged: bool,
    pub ep7_erdy_count: usize,
    pub sblk_fifo_dirty: bool,
    pub dwc3_clearstall_while_active: usize,
    pub dwc3_end_while_streamer_on: usize,
    pub dwc3_clearstall_while_nrdy: usize,
    pub dwc3_sblk_flush_violations: usize,
    pub dwc3_violations: Vec<String>,
    pub snapshots: BTreeMap<String, Snapshot>,
    pub irq_stress_active: bool,
    pub irq_stress_period: u64,
    irq_next: u64,
    irq_phase: u64,
    pub irq_injected: [usize; 3], // [t0, int1, t1]
    pub iso_ctl_writes: Vec<(u64, u8)>,
    pub iso_pkt_writes: Vec<(u64, u8)>,
    pub f600_writes: Vec<(u64, u8, u8, u8, u8, u8)>,
    pub f620_writes: Vec<(u64, u8, u8, u8, u8, u8)>,
    pub f041_reads: Vec<u64>,
    pub gusb2phycfg_writes: Vec<(u64, u32)>,
    pub dctl_writes: Vec<(u64, u32)>,
    pub ep9_buf_on_start: Vec<Vec<u8>>,
    pub aborted_once: bool,

    pub edid_ram: [u8; 256],
    pub edid_writes: Vec<(u64, u16, u8)>,
    /// SDRAM read-capture delay tap calibration state (0xF5C0/0xF5C1/0xF5CF).
    pub eq_pass_taps: BTreeSet<u8>,
    pub eq_sweep_taps: Vec<u8>,
    pub eq_reset_pulses: usize,
    pub hdmi_writes: Vec<(u64, u16, u8)>,
    pub hpd_scdc_resets: usize,
    pub phy_reinit_count: usize,
    pub rx_phy_default_count: usize,
    pub scdc_sticky_err: bool,
    glitch_target_mode: Option<String>,
    glitch_switch_at: Option<u64>,
    wait_cond: Option<(String, WaitCond)>,
    wait_deadline: Option<u64>,
    last_scdc_cfg_bit1: u8,

    pub hdmi_bus_log: Vec<(bool, BusOp, u16, u8)>,
    last_main_rd32_b3_ic: i64,
    preempt_target: Option<PreemptTarget>,
    pub preempt_hits: Vec<(String, u16, u64)>,
    event_trigger: Option<EventTrigger>,
    pub event_trigger_hits: Vec<(String, u64)>,
    pub hold_out_op: Option<BusOp>,
    pub out_stage_armed: bool,
    pub quartet_irq_hits: Vec<(BusOp, u16, u64)>,

    qtab_cur: Vec<u8>,
    pub mjpeg_qtabs: Vec<Vec<u8>>,
    pub mjpeg_qtab_ics: Vec<u64>,
    pub mjpeg_ctrl_writes: Vec<(u64, u8)>,
    pub mjpeg_head_writes: Vec<(u64, u16, u8)>,
    pub ep5_cmds: Vec<Ep5CmdRec>,
    pub ep5_bus_expiry_budget: u32,
    pub ep5_defer_end_cmplt: bool,
    pub aud_fifo_resets: usize,
    pub aud_fifo_reset_ics: Vec<u64>,
    last_aud_fifo_rst: u8,
    pub fc10_writes: usize,
    pub fc10_write_ics: Vec<u64>,
    pub aupll_rst_pulses: usize,
    last_f063_bit4: u8,
    pub f062_writes: Vec<(u64, u8)>,
    pub asp_d097_writes: Vec<(u16, u8)>,
    pub pin_mux_writes: Vec<(u64, u8)>,
    pub pin_mux_writes_detailed: Vec<(u64, u8, u16, u8)>,
    pub fc01_bit4_writes: Vec<(u64, u8)>,
    pub tx_writes: Vec<(u64, u16, u8)>,
    pub fracpll_writes: Vec<(u64, u16, u8)>,
    pub serm_writes: Vec<(u64, u8, u16)>,
    pub serm_regs: BTreeMap<u8, u16>,
    pub tx_infoframes: Vec<(u8, u8, u8, Vec<u8>)>,
    pub tx_last_if: BTreeMap<u8, (u8, u8, Vec<u8>)>,
    if_cur: Option<(u8, u8, u8, Vec<u8>)>,
    pub sink_edid: Option<Vec<u8>>,
    pub ddc_bursts: usize,
    pub ddc_seg_bursts: usize,
    pub ddc_nacks: usize,
    pub oob_hits: Vec<(u64, u16, u16, u8)>,

    pub f620_strobes: usize,
    pub s_mjpeg_qtabs: Vec<Vec<u8>>,
    pub s_mjpeg_qtab_ics: Vec<u64>,
    s_qtab_cur: Vec<u8>,
    pub s_mjpeg_ctrl_writes: Vec<(u64, u8)>,
    pub s_mjpeg_head_writes: Vec<(u64, u16, u8)>,
    pub s_mjpeg_reads: Vec<(u64, u16)>,
    pub s_iso_ctl_writes: Vec<(u64, u8)>,
    pub s_iso_pkt_writes: Vec<(u64, u8)>,
    pub f007_bit3_cleared: Vec<(u64, u8)>,
    pub s_bogus_tick_writes: Vec<(u64, u16, u8)>,
    pub asp_non_mute_writes: Vec<(u64, u16, u8)>,
    pub sao_writes: Vec<(u64, u16, u8)>,
    pub ep9_cmds: Vec<Ep9CmdRec>,
    pub ep0_in_trbs: Vec<(u32, u32)>,
    pub ep0_in_zlp_steps: Vec<String>,
    pub stuck_pll_status: Option<u8>,
    pub sdram_fills: Vec<SdramFillRec>,
    pub sdram_fill_disables: usize,
    pub sdram_fill_disable_ics: Vec<u64>,
    pub sdram_fill_busy_reads: usize,
    sdram_fill_rem: usize,
    pub sdram_words: BTreeMap<u32, [u8; 4]>,
    pub sdram_win_closes: usize,
    pub sdram_win_bad_writes: Vec<(u64, u16)>,
    pub sdram_win_f008_violations: Vec<(u64, u8)>,
    pub sdram_win_cap_violations: Vec<(u64, u8, u8, u8)>,
    pub sdram_win_high_pll3_violations: Vec<(u64, u16)>,
    pub pll3_cur_addr: Option<u16>,
    pub f04c_edges: Vec<(u64, u8, u8, u8, usize)>,
    pub osd_audit_active: bool,
    pub osd_bank_shadow_addr: Option<u8>,
    pub osd_cur_ea0: u64,
    pub osd_max_ea0: u64,
    pub osd_bank_mismatches: usize,
    pub osd_isr_banked_hits: usize,
    pub osd_last_p2: u8,
    pub osd_bad_p2_writes: Vec<(u64, u16, u8, u8)>,

    pub cap_disables: Vec<u64>,
    pub cap_enables: Vec<u64>,
    cap_path_on: bool,
    pub m4_f620_strobes: usize,
    pub audit_bus: bool,
    pub ea_seen: bool,
    pub f0b0_events: Vec<(u64, bool, BusOp, u8)>,
    pub p2_writes_post_ea1: Vec<(u64, u16, u8)>,
    rand_irq_rng: Option<SplitMix64>,
    rand_irq_next: u64,
    pub rand_irq_counts: [usize; 4], // [t0, int1, t1, ie0]

    pub disconnect_count: usize,
    pub disconnect_snapshots: Vec<DisconnectSnapshot>,
    pub reconnect_count: usize,
    pub ep0_out_trbs: Vec<(u16, u32)>,
    pub wait_reenum_target: Option<usize>,
    pub wait_cold_reset: bool,
    pub cold_reset_triggered: Option<u64>,
    pub v2_maskrom_remap_hazard: Option<u16>,
    pub cold_reset_events: Vec<ColdResetEvent>,
    last_ea_state: bool,
    pub f21e_writes: Vec<u8>,
    pub reenum_flag_writes: Vec<u8>,

    pub codec_slave: Option<Cjc8988I2cSlave>,
    pub audio_reg_writes: Vec<(u64, u16, u8)>,
    pub p0_reads: Vec<(u64, u16)>,
    pub p0_writes: Vec<(u64, u16, u8)>,

    pub xdata_writes: Vec<(u64, u16, u8)>,
    pub sfr_writes: Vec<(u64, u8, u8)>,
    pub spim_data_writes: Vec<(u64, u8)>,
    has_pin_masks: bool,
    has_xram_watch: bool,
    pub xram_watch_log: Vec<(u64, u16, u8)>,
    fast_until: u64,
    t1_accum: u64,
    t1_last_ic: u64,
    t1_was_running: bool,
}

impl ChipModel {
    pub fn new(cpu: &mut C51, cfg: ChipModelConfig, flash: Vec<u8>, script: Vec<HostStep>) -> Self {
        let mut ireg = BTreeMap::new();
        ireg.insert(0x72, 0x4440);

        cpu.x[0xF054] = 0x01;
        cpu.x[0xF900..0xFA00].fill(0x00);
        cpu.x[0xE0D8..0xE0E0].fill(0x00);
        if cfg.f620_self_clear || cfg.is_s_series {
            cpu.x[0xF620] &= 0xFE;
        }

        if cfg.level != ModelLevel::Model1 {
            cpu.sfr[0xC8] = 0x80;
        }

        let mut rega = BTreeMap::new();
        let mut rega_c70c_dsts = 0u32;
        if matches!(
            cfg.level,
            ModelLevel::Model3 | ModelLevel::Model4 | ModelLevel::Full
        ) {
            rega.insert(0xC14C, GHWPARAMS3);
        }
        if matches!(cfg.level, ModelLevel::Model4 | ModelLevel::Full) {
            rega_c70c_dsts = u32::from(cfg.speed);
            rega.insert(0xC70C, rega_c70c_dsts);
            let mirror_n = flash.len().min(0x30);
            cpu.x[0x1FD0..0x1FD0 + mirror_n].copy_from_slice(&flash[..mirror_n]);
        }

        if cfg.level == ModelLevel::Full {
            // AUPLL silicon reset and lock defaults.
            cpu.x[0xFC01] = 0x44;
            cpu.x[0xFC16] = 0x03;
            if cfg.is_s_series {
                // Power-on 0xF007[3] high, 0xF5C2 = 0x30, and V3 Mask ROM boot SFR defaults.
                cpu.x[0xF007] = 0x08;
                cpu.x[0xF5C2] = 0x30;
                cpu.sfr[0xFA] = 0x01;
                cpu.sfr[0xFC] = 0x00;
                cpu.sfr[0xFD] = 0x02;
                cpu.sfr[0xFE] = 0x00;
            }
        }

        let mut bm = Box::new([0u8; 65536]);
        if cfg.ep9_poison_ec00 {
            bm[0xEC00..0xEC40].fill(0xDE);
        }

        let codec_slave = cfg
            .codec_i2c
            .map(|cc| Cjc8988I2cSlave::new(cc.respond, cc.stuck_scl_low));

        let irq_stress_period = cfg.irq_stress_period;
        let irq_stress_active = irq_stress_period > 0;
        let eq_pass_taps: BTreeSet<u8> = (8..=20).collect();
        let force_otg_stall = cfg.force_otg_stall;
        let has_pin_masks = !cfg.pin_masks.is_empty();
        let has_xram_watch = !cfg.watch_xram_addrs.is_empty();

        let mut model = Self {
            cfg,
            error: None,
            ireg,
            ireg_log: Vec::new(),
            flash,
            spi_rxq: VecDeque::new(),
            spi_cmd: Vec::new(),
            spi_cs: 1,
            flash_log: Vec::new(),
            wel: false,
            wip_polls: 0,
            disabled_erase_ops: BTreeSet::new(),
            pp_count: 0,
            se_count: 0,
            ce_count: 0,
            spi_ops: Vec::new(),
            jedec_id: None,
            power_cut_on_spi_op: None,
            power_cut_triggered: false,
            power_cut_op_hits: 0,
            pdec_avi_acks: 0,
            soffn_frac_num: 0,
            soffn_uf: 0,
            force_otg_stall,
            rega,
            rega_c40c_gevntcount: 0,
            rega_c704_dctl: 0,
            rega_c70c_dsts,
            rega_c720_dalepena: 0,
            memb: BTreeMap::new(),
            wlog: Vec::new(),
            a_wr: [0; 4],
            b_wr: [0; 4],
            b_rd: [0; 4],
            depcmd: Vec::new(),
            csft: false,
            bm,
            script,
            evq: VecDeque::new(),
            wpos: 0,
            results: Vec::new(),
            cur: None,
            setup_trb: None,
            next_at: None,
            started: false,
            idx: 0,
            idle: false,
            unarmed: 0,
            pending_nrdy: false,
            ep7_cmds: Vec::new(),
            ep7_xfer_active: false,
            ep7_nrdy_pending: false,
            ep7_wedged: false,
            ep7_erdy_count: 0,
            sblk_fifo_dirty: false,
            dwc3_clearstall_while_active: 0,
            dwc3_end_while_streamer_on: 0,
            dwc3_clearstall_while_nrdy: 0,
            dwc3_sblk_flush_violations: 0,
            dwc3_violations: Vec::new(),
            snapshots: BTreeMap::new(),
            irq_stress_active,
            irq_stress_period,
            irq_next: 0,
            irq_phase: 0,
            irq_injected: [0; 3],
            iso_ctl_writes: Vec::new(),
            iso_pkt_writes: Vec::new(),
            f600_writes: Vec::new(),
            f620_writes: Vec::new(),
            f041_reads: Vec::new(),
            gusb2phycfg_writes: Vec::new(),
            dctl_writes: Vec::new(),
            ep9_buf_on_start: Vec::new(),
            aborted_once: false,
            edid_ram: [0u8; 256],
            edid_writes: Vec::new(),
            eq_pass_taps,
            eq_sweep_taps: Vec::new(),
            eq_reset_pulses: 0,
            hdmi_writes: Vec::new(),
            hpd_scdc_resets: 0,
            phy_reinit_count: 0,
            rx_phy_default_count: 0,
            scdc_sticky_err: false,
            glitch_target_mode: None,
            glitch_switch_at: None,
            wait_cond: None,
            wait_deadline: None,
            last_scdc_cfg_bit1: 0,
            hdmi_bus_log: Vec::new(),
            last_main_rd32_b3_ic: -1000,
            preempt_target: None,
            preempt_hits: Vec::new(),
            event_trigger: None,
            event_trigger_hits: Vec::new(),
            hold_out_op: None,
            out_stage_armed: false,
            quartet_irq_hits: Vec::new(),
            qtab_cur: Vec::new(),
            mjpeg_qtabs: Vec::new(),
            mjpeg_qtab_ics: Vec::new(),
            mjpeg_ctrl_writes: Vec::new(),
            mjpeg_head_writes: Vec::new(),
            ep5_cmds: Vec::new(),
            ep5_bus_expiry_budget: 0,
            ep5_defer_end_cmplt: false,
            aud_fifo_resets: 0,
            aud_fifo_reset_ics: Vec::new(),
            last_aud_fifo_rst: 0,
            fc10_writes: 0,
            fc10_write_ics: Vec::new(),
            aupll_rst_pulses: 0,
            last_f063_bit4: 0,
            f062_writes: Vec::new(),
            asp_d097_writes: Vec::new(),
            pin_mux_writes: Vec::new(),
            pin_mux_writes_detailed: Vec::new(),
            fc01_bit4_writes: Vec::new(),
            tx_writes: Vec::new(),
            fracpll_writes: Vec::new(),
            serm_writes: Vec::new(),
            serm_regs: BTreeMap::new(),
            tx_infoframes: Vec::new(),
            tx_last_if: BTreeMap::new(),
            if_cur: None,
            sink_edid: None,
            ddc_bursts: 0,
            ddc_seg_bursts: 0,
            ddc_nacks: 0,
            oob_hits: Vec::new(),
            f620_strobes: 0,
            s_mjpeg_qtabs: Vec::new(),
            s_mjpeg_qtab_ics: Vec::new(),
            s_qtab_cur: Vec::new(),
            s_mjpeg_ctrl_writes: Vec::new(),
            s_mjpeg_head_writes: Vec::new(),
            s_mjpeg_reads: Vec::new(),
            s_iso_ctl_writes: Vec::new(),
            s_iso_pkt_writes: Vec::new(),
            f007_bit3_cleared: Vec::new(),
            s_bogus_tick_writes: Vec::new(),
            asp_non_mute_writes: Vec::new(),
            sao_writes: Vec::new(),
            ep9_cmds: Vec::new(),
            ep0_in_trbs: Vec::new(),
            ep0_in_zlp_steps: Vec::new(),
            stuck_pll_status: None,
            sdram_fills: Vec::new(),
            sdram_fill_disables: 0,
            sdram_fill_disable_ics: Vec::new(),
            sdram_fill_busy_reads: 0,
            sdram_fill_rem: 0,
            sdram_words: BTreeMap::new(),
            sdram_win_closes: 0,
            sdram_win_bad_writes: Vec::new(),
            sdram_win_f008_violations: Vec::new(),
            sdram_win_cap_violations: Vec::new(),
            sdram_win_high_pll3_violations: Vec::new(),
            pll3_cur_addr: None,
            f04c_edges: Vec::new(),
            osd_audit_active: false,
            osd_bank_shadow_addr: None,
            osd_cur_ea0: 0,
            osd_max_ea0: 0,
            osd_bank_mismatches: 0,
            osd_isr_banked_hits: 0,
            osd_last_p2: 0xFF,
            osd_bad_p2_writes: Vec::new(),
            cap_disables: Vec::new(),
            cap_enables: Vec::new(),
            cap_path_on: false,
            m4_f620_strobes: 0,
            audit_bus: false,
            ea_seen: false,
            f0b0_events: Vec::new(),
            p2_writes_post_ea1: Vec::new(),
            rand_irq_rng: None,
            rand_irq_next: 0,
            rand_irq_counts: [0; 4],
            disconnect_count: 0,
            disconnect_snapshots: Vec::new(),
            reconnect_count: 0,
            ep0_out_trbs: Vec::new(),
            wait_reenum_target: None,
            wait_cold_reset: false,
            cold_reset_triggered: None,
            v2_maskrom_remap_hazard: None,
            cold_reset_events: Vec::new(),
            last_ea_state: false,
            f21e_writes: Vec::new(),
            reenum_flag_writes: Vec::new(),
            codec_slave,
            audio_reg_writes: Vec::new(),
            p0_reads: Vec::new(),
            p0_writes: Vec::new(),
            xdata_writes: Vec::new(),
            sfr_writes: Vec::new(),
            spim_data_writes: Vec::new(),
            has_pin_masks,
            has_xram_watch,
            xram_watch_log: Vec::new(),
            fast_until: 0,
            t1_accum: 0,
            t1_last_ic: 0,
            t1_was_running: false,
        };
        model.recompute_fast_until();
        model
    }

    #[inline]
    fn recompute_fast_until(&mut self) {
        if !matches!(self.cfg.level, ModelLevel::Model4 | ModelLevel::Full) {
            self.fast_until = u64::MAX;
            return;
        }
        if self.cfg.level == ModelLevel::Full
            && (self.osd_audit_active
                || (self.started && self.rand_irq_rng.is_some())
                || self.wait_reenum_target.is_some()
                || self.wait_cold_reset
                || self.preempt_target.is_some()
                || self.event_trigger.is_some()
                || self.wait_cond.is_some())
        {
            self.fast_until = 0;
            return;
        }
        if (self.rega_c40c_gevntcount & 0xFFFC) != 0 {
            self.fast_until = 0;
            return;
        }
        let mut until = if !self.started {
            if (self.rega_c704_dctl & 0x8000_0000) != 0 {
                0
            } else {
                u64::MAX
            }
        } else {
            self.next_at.unwrap_or(u64::MAX)
        };
        if self.cfg.level == ModelLevel::Full {
            if self.irq_stress_active && self.started {
                until = until.min(self.irq_next);
            }
            if let Some(at) = self.glitch_switch_at {
                until = until.min(at);
            }
        }
        self.fast_until = until;
    }

    fn record_error(&mut self, msg: String) {
        if self.error.is_none() {
            self.error = Some(msg);
        }
    }

    fn record_cold_reset_event(&mut self, cpu: &C51, kind: ColdResetEventKind) {
        if self.cfg.writable_flash || self.cfg.track_sfr_writes {
            self.cold_reset_events.push(ColdResetEvent {
                icount: cpu.icount,
                pc: cpu.cur_pc,
                bank: cpu.bank,
                ea: (cpu.sfr[0xA8] & 0x80) != 0,
                pin_mux: cpu.x[0xF01F],
                kind,
            });
        }
    }

    pub fn push_events(&mut self, evs: Vec<u32>) {
        self.evq.push_back(evs);
    }

    pub fn deliver_events_now(&mut self, cpu: &C51, evs: &[u32], wait_after: u64) {
        for &e in evs {
            put_le32(&mut *self.bm, EVBUF + self.wpos, e);
            self.wpos = (self.wpos + 4) % EVLEN;
            let cur = self.rega_c40c_gevntcount & 0xFFFF;
            self.set_rega(0xC40C, cur + 4);
        }
        self.next_at = Some(cpu.icount + wait_after);
        self.recompute_fast_until();
    }

    fn fire_out_stage_now(&mut self, cpu: &mut C51, op: BusOp, addr: u16) {
        if let Some(evs) = self.evq.pop_front() {
            for e in evs {
                put_le32(&mut *self.bm, EVBUF + self.wpos, e);
                self.wpos = (self.wpos + 4) % EVLEN;
                let cur = self.rega_c40c_gevntcount & 0xFFFF;
                self.set_rega(0xC40C, cur + 4);
            }
            cpu.sfr[0x88] |= 0x02;
            self.quartet_irq_hits.push((op, addr, cpu.icount));
            self.rand_irq_counts[3] += 1;
            self.out_stage_armed = false;
            self.hold_out_op = None;
            self.next_at = Some(cpu.icount + 2_000);
            self.recompute_fast_until();
        }
    }

    fn trb_done(&mut self, t: usize, remain: u32) {
        self.bm[t + 8] = (remain & 0xFF) as u8;
        self.bm[t + 9] = ((remain >> 8) & 0xFF) as u8;
        self.bm[t + 10] = ((remain >> 16) & 0xFF) as u8;
        self.bm[t + 12] &= 0xFE;
    }

    fn finish_transfer(&mut self, cpu: &C51, outcome: StepOutcome) {
        if let Some(cur) = self.cur.take() {
            let name = cur.name.clone();
            self.results.push(StepResult {
                name: cur.name,
                setup: cur.setup.to_vec(),
                outcome,
                icount: cpu.icount,
            });
            self.idle = true;
            if self.cfg.ep9_stale_on_step.as_deref() == Some(name.as_str()) {
                self.push_events(vec![(9 << 1) | (2 << 6)]);
                self.push_events(vec![(9 << 1) | (7 << 6) | (8 << 24)]);
                self.bm[0xEC00..0xEC40].fill(0xEE);
            }
        }
    }

    pub fn inject_raw_mode(
        &mut self,
        cpu: &mut C51,
        spec: &HdmiModeSpec,
        assert_clk_change: bool,
        sticky_scdc_err: bool,
    ) {
        cpu.x[0xF024] = spec.src_detect;
        let pdec_pre = get_le32(&*cpu.x, 0xEF80) & !((1 << 15) | (1 << 27));
        put_le32(&mut *cpu.x, 0xEF80, pdec_pre);
        for &(addr, val) in &spec.regs {
            put_le32(&mut *cpu.x, usize::from(addr), val);
        }
        if sticky_scdc_err {
            self.scdc_sticky_err = true;
            put_le32(&mut *cpu.x, 0xE824, 0x8005_0000);
            put_le32(&mut *cpu.x, 0xE828, 0x8003_8002);
        } else {
            self.scdc_sticky_err = false;
        }
        if assert_clk_change {
            let v = get_le32(&*cpu.x, 0xEFE0) | (1 << 6);
            put_le32(&mut *cpu.x, 0xEFE0, v);
        }
        let pdec = get_le32(&*cpu.x, 0xEF80);
        if spec.avi_rcv {
            put_le32(&mut *cpu.x, 0xEF80, pdec | (1 << 18));
        } else {
            put_le32(&mut *cpu.x, 0xEF80, pdec & !(1 << 18));
        }
    }

    pub fn inject_hdmi_mode(
        &mut self,
        cpu: &mut C51,
        mode_name: &str,
        assert_clk_change: bool,
        sticky_scdc_err: bool,
    ) {
        if let Some(spec) = hdmi_mode(mode_name) {
            self.inject_raw_mode(cpu, &spec, assert_clk_change, sticky_scdc_err);
        } else {
            self.record_error(format!("unknown HDMI mode '{mode_name}'"));
        }
    }

    pub fn inject_clock_glitch(&mut self, cpu: &mut C51, mode_name: &str, sticky_scdc_err: bool) {
        cpu.x[0xF024] = 0x01;
        put_le32(&mut *cpu.x, 0xE09C, 0x0002_4000);
        put_le32(&mut *cpu.x, 0xE180, 0x0000_0000);
        let v = get_le32(&*cpu.x, 0xEFE0) | (1 << 6);
        put_le32(&mut *cpu.x, 0xEFE0, v);
        self.scdc_sticky_err = sticky_scdc_err;
        self.glitch_target_mode = Some(mode_name.to_string());
        self.glitch_switch_at = Some(cpu.icount + 18_000);
        self.recompute_fast_until();
    }

    pub fn unplug(&mut self, cpu: &mut C51) {
        self.scdc_sticky_err = false;
        self.glitch_target_mode = None;
        self.glitch_switch_at = None;
        self.recompute_fast_until();
        cpu.x[0xF024] = 0x00;
        put_le32(&mut *cpu.x, 0xE09C, 0x0001_0000);
        put_le32(&mut *cpu.x, 0xE180, 0x0000_0000);
        put_le32(&mut *cpu.x, 0xE360, 0x1000_0001);
        cpu.x[0xE4C0..0xE4E0].fill(0);
        let pdec = get_le32(&*cpu.x, 0xEF80) & !(0xC000_0000u32 | (1 << 15) | (1 << 27));
        put_le32(&mut *cpu.x, 0xEF80, pdec);
        let v = get_le32(&*cpu.x, 0xEFE0) | (1 << 6);
        put_le32(&mut *cpu.x, 0xEFE0, v);
    }

    pub fn snapshot_now(&mut self, cpu: &C51, label: String) {
        let mut trb0 = [0u8; 16];
        let mut trb1 = [0u8; 16];
        let mut link = [0u8; 16];
        trb0.copy_from_slice(&self.bm[0xF920..0xF930]);
        trb1.copy_from_slice(&self.bm[0xF930..0xF940]);
        link.copy_from_slice(&self.bm[0xF940..0xF950]);
        self.snapshots.insert(
            label,
            Snapshot {
                ic: cpu.icount,
                x: cpu.x.clone(),
                sfr: cpu.sfr,
                bm_hdr_a: get_le32(&*self.bm, 0x0000),
                bm_hdr_b: get_le32(&*self.bm, 0x7800),
                bm_video_a_head: self.bm[0x0000..0x0200].to_vec(),
                trb0,
                trb1,
                link,
                dalepena: self.rega_c720_dalepena,
                ep7_cmd_count: self.ep7_cmds.len(),
                ep7_xfer_active: self.ep7_xfer_active,
                ep7_nrdy_pending: self.ep7_nrdy_pending,
                ep7_wedged: self.ep7_wedged,
                ep7_erdy_count: self.ep7_erdy_count,
                sblk_fifo_dirty: self.sblk_fifo_dirty,
                iso_ctl_writes: self.iso_ctl_writes.clone(),
                iso_pkt_writes: self.iso_pkt_writes.clone(),
                s_iso_ctl_writes: self.s_iso_ctl_writes.clone(),
                sdram_fills: self.sdram_fills.clone(),
                sdram_words: self.sdram_words.clone(),
                sdram_win_closes: self.sdram_win_closes,
                cap_disables: self.cap_disables.len(),
                cap_enables: self.cap_enables.len(),
                m4_f620_strobes: self.m4_f620_strobes,
                bank_writes: cpu.bank_writes_map(),
            },
        );
    }

    fn spi_miso(&mut self, mosi: u8) -> u8 {
        self.spi_cmd.push(mosi);
        let n = self.spi_cmd.len();
        let op = self.spi_cmd[0];
        if op == 0x03 && n > 4 {
            if self.cfg.writable_flash && self.wip_polls > 0 {
                return 0xFF;
            }
            let a = ((usize::from(self.spi_cmd[1]) << 16)
                | (usize::from(self.spi_cmd[2]) << 8)
                | usize::from(self.spi_cmd[3]))
                + (n - 5);
            return self.flash.get(a).copied().unwrap_or(0xFF);
        }
        if op == 0x9F && (2..=4).contains(&n) {
            let id = self.jedec_id.unwrap_or(JEDEC_1M);
            return id[n - 2];
        }
        if op == 0x4B && n > 5 {
            if let Some(uid) = self.cfg.spi_uid {
                if self.cfg.spi_uid_zbit_strict
                    && (self.spi_cmd[1] != 0x00
                        || self.spi_cmd[2] != 0x00
                        || self.spi_cmd[3] != 0x00)
                {
                    return 0x00;
                }
                return uid.get(n - 6).copied().unwrap_or(0xFF);
            }
            return 0xFF;
        }
        if op == 0x05 && n >= 2 {
            if self.cfg.writable_flash {
                if self.wip_polls > 0 {
                    self.wip_polls -= 1;
                    return 0x01 | if self.wel { 0x02 } else { 0x00 };
                }
                return if self.wel { 0x02 } else { 0x00 };
            }
            return 0x00;
        }
        if matches!(op, 0x35 | 0x15) && n >= 2 {
            return 0x00;
        }
        0xFF
    }

    fn apply_power_cut_corruption(&mut self, op: u8) {
        const GARBAGE: [u8; 8] = [0xAA, 0x55, 0x00, 0xFF, 0xA5, 0x3C, 0xF0, 0x0F];
        match op {
            0x02 => {
                let base = (usize::from(self.spi_cmd[1]) << 16)
                    | (usize::from(self.spi_cmd[2]) << 8)
                    | usize::from(self.spi_cmd[3]);
                let page_base = base & !0xFF;
                let mut ofs = base & 0xFF;
                let payload = &self.spi_cmd[4..];
                let prefix_len = (payload.len() / 2).max(1);
                for (i, &b) in payload[..prefix_len].iter().enumerate() {
                    let ad = page_base | ofs;
                    if ad < self.flash.len() {
                        let prog_byte = if i + 1 == prefix_len { b & 0x5A } else { b };
                        self.flash[ad] &= prog_byte;
                    }
                    ofs = (ofs + 1) & 0xFF;
                }
                self.wel = false;
                self.wip_polls = 0;
            }
            0x20 | 0x52 | 0xD8 => {
                let mask = match op {
                    0x20 => 0xFFFusize,
                    0x52 => 0x7FFFusize,
                    _ => 0xFFFFusize,
                };
                let span = mask + 1;
                let a = ((usize::from(self.spi_cmd[1]) << 16)
                    | (usize::from(self.spi_cmd[2]) << 8)
                    | usize::from(self.spi_cmd[3]))
                    & !mask;
                let end = self.flash.len().min(a + span);
                if a < end {
                    let p1 = end.min(a + 0x400);
                    self.flash[a..p1].fill(0xFF);
                    let p2 = end.min(a + 0x800);
                    for (i, byte) in self.flash[p1..p2].iter_mut().enumerate() {
                        *byte = GARBAGE[i & 7];
                    }
                }
                self.wel = false;
                self.wip_polls = 0;
            }
            0xC7 | 0x60 => {
                let p1 = self.flash.len().min(0x400);
                self.flash[..p1].fill(0xFF);
                let p2 = self.flash.len().min(0x800);
                for (i, byte) in self.flash[p1..p2].iter_mut().enumerate() {
                    *byte = GARBAGE[i & 7];
                }
                self.wel = false;
                self.wip_polls = 0;
            }
            _ => {}
        }
    }

    fn commit_spi_frame(&mut self) {
        if self.spi_cmd.is_empty() {
            return;
        }
        let op = self.spi_cmd[0];
        let len = self.spi_cmd.len();
        self.spi_ops.push((op, len));

        if let Some((cut_op, nth)) = self.power_cut_on_spi_op {
            if op == cut_op && nth > 0 && !self.power_cut_triggered {
                let active_op = match op {
                    0x02 => len >= 5 && self.wel,
                    0x20 | 0x52 | 0xD8 => {
                        len == 4 && self.wel && !self.disabled_erase_ops.contains(&op)
                    }
                    0xC7 | 0x60 => len == 1 && self.wel && !self.disabled_erase_ops.contains(&op),
                    _ => true,
                };
                if active_op {
                    self.power_cut_op_hits += 1;
                    if self.power_cut_op_hits == nth {
                        self.apply_power_cut_corruption(op);
                        self.power_cut_triggered = true;
                        return;
                    }
                }
            }
        }
        if op == 0x06 && len == 1 {
            self.wel = true;
        } else if op == 0x04 && len == 1 {
            self.wel = false;
        } else if op == 0x02 && len >= 5 && self.wel {
            let base = (usize::from(self.spi_cmd[1]) << 16)
                | (usize::from(self.spi_cmd[2]) << 8)
                | usize::from(self.spi_cmd[3]);
            let page_base = base & !0xFF;
            let mut ofs = base & 0xFF;
            for &b in &self.spi_cmd[4..] {
                let ad = page_base | ofs;
                if ad < self.flash.len() {
                    self.flash[ad] &= b;
                }
                ofs = (ofs + 1) & 0xFF;
            }
            self.wel = false;
            self.wip_polls = 2;
            self.pp_count += 1;
        } else if op == 0x20 && len == 4 && self.wel {
            self.wel = false;
            if !self.disabled_erase_ops.contains(&op) {
                let a = ((usize::from(self.spi_cmd[1]) << 16)
                    | (usize::from(self.spi_cmd[2]) << 8)
                    | usize::from(self.spi_cmd[3]))
                    & !0xFFF;
                let end = self.flash.len().min(a + 0x1000);
                if a < end {
                    self.flash[a..end].fill(0xFF);
                }
                self.wip_polls = 2;
                self.se_count += 1;
            }
        } else if op == 0x52 && len == 4 && self.wel {
            self.wel = false;
            if !self.disabled_erase_ops.contains(&op) {
                let a = ((usize::from(self.spi_cmd[1]) << 16)
                    | (usize::from(self.spi_cmd[2]) << 8)
                    | usize::from(self.spi_cmd[3]))
                    & !0x7FFF;
                let end = self.flash.len().min(a + 0x8000);
                if a < end {
                    self.flash[a..end].fill(0xFF);
                }
                self.wip_polls = 2;
                self.se_count += 1;
            }
        } else if op == 0xD8 && len == 4 && self.wel {
            self.wel = false;
            if !self.disabled_erase_ops.contains(&op) {
                let a = ((usize::from(self.spi_cmd[1]) << 16)
                    | (usize::from(self.spi_cmd[2]) << 8)
                    | usize::from(self.spi_cmd[3]))
                    & !0xFFFF;
                let end = self.flash.len().min(a + 0x10000);
                if a < end {
                    self.flash[a..end].fill(0xFF);
                }
                self.wip_polls = 2;
                self.se_count += 1;
            }
        } else if matches!(op, 0xC7 | 0x60) && len == 1 && self.wel {
            self.wel = false;
            if !self.disabled_erase_ops.contains(&op) {
                self.flash.fill(0xFF);
                self.wip_polls = 3;
                self.ce_count += 1;
            }
        }
    }

    #[inline]
    fn set_rega(&mut self, ad: u16, val: u32) {
        match ad {
            0xC40C => {
                self.rega_c40c_gevntcount = val;
                self.rega.insert(ad, val);
                self.recompute_fast_until();
                return;
            }
            0xC704 => {
                self.rega_c704_dctl = val;
                self.rega.insert(ad, val);
                self.recompute_fast_until();
                return;
            }
            0xC70C => self.rega_c70c_dsts = val,
            0xC720 => self.rega_c720_dalepena = val,
            _ => {}
        }
        self.rega.insert(ad, val);
    }

    #[inline]
    fn rega_read(&self, ad: u16) -> u32 {
        match ad {
            0xC40C => self.rega_c40c_gevntcount,
            0xC704 => self.rega_c704_dctl,
            0xC70C => self.rega_c70c_dsts,
            0xC720 => self.rega_c720_dalepena,
            _ => self.rega.get(&ad).copied().unwrap_or(0),
        }
    }

    fn rega_write(&mut self, cpu: &mut C51, ad: u16, mut val: u32) {
        if self.cfg.level == ModelLevel::Model2 {
            self.set_rega(ad, val);
            return;
        }

        let mut is_ep0_out_data = false;
        if self.cfg.level == ModelLevel::Full {
            if ad == 0xC704 {
                self.dctl_writes.push((cpu.icount, val));
            }
            if ad == 0xC200 {
                self.gusb2phycfg_writes.push((cpu.icount, val));
            }
            if self.cfg.ep9_poison_ec00 && ad == 0xC89C && (val & 0x400) != 0 && (val & 0xF) == 6 {
                self.ep9_buf_on_start.push(self.bm[0xEC00..0xEC40].to_vec());
            }
            if !self.aborted_once && ad == 0xC81C && (val & 0x400) != 0 && (val & 0xF) == 6 {
                if let Some(ref step_name) = self.cfg.mid_data_reset_step {
                    if self.cur.as_ref().is_some_and(|c| c.name == *step_name) {
                        self.aborted_once = true;
                        self.rega_write_model3(cpu, ad, val);
                        self.finish_transfer(cpu, StepOutcome::Note("ABORTED_BY_RST".into()));
                        self.pending_nrdy = false;
                        self.setup_trb = None;
                        self.ep7_xfer_active = false;
                        self.ep7_nrdy_pending = false;
                        self.ep7_wedged = false;
                        self.push_events(vec![0x101]);
                        self.push_events(vec![0x201]);
                        self.next_at = Some(cpu.icount + self.cfg.gap);
                        self.recompute_fast_until();
                        return;
                    }
                }
            }

            if self.cfg.writable_flash {
                if ad == 0xC704 {
                    let prev_run = (self.rega_c704_dctl & 0x8000_0000) != 0;
                    if (val & (1 << 30)) != 0 {
                        self.wpos = 0;
                        self.set_rega(0xC40C, 0);
                        self.evq.clear();
                        self.setup_trb = None;
                        self.pending_nrdy = false;
                        self.cur = None;
                        self.ep7_xfer_active = false;
                        self.ep7_nrdy_pending = false;
                        self.ep7_wedged = false;
                        val &= !(1 << 30);
                    }
                    let new_run = (val & 0x8000_0000) != 0;
                    let spd = u32::from(self.cfg.speed);
                    if prev_run && !new_run {
                        let (iso_ctl, iso_pkt, aud_sblk_ctl) = if self.cfg.is_s_series {
                            (cpu.x[0xF720], cpu.x[0xF72A], cpu.x[0xF700])
                        } else {
                            (cpu.x[0xF120], cpu.x[0xF12A], cpu.x[0xF100])
                        };
                        self.disconnect_snapshots.push(DisconnectSnapshot {
                            icount: cpu.icount,
                            iso_ctl,
                            iso_pkt,
                            aud_sblk_ctl,
                            cap_ctl: cpu.x[0xF007],
                            cap_path: cpu.x[0xF04C],
                            aud_ctrl: cpu.x[0xF0B0],
                            uac_mute: cpu.x[0xD09D],
                            dalepena: self.rega_c720_dalepena,
                            gevntcount: self.rega_c40c_gevntcount,
                            ep7_xfer_active: self.ep7_xfer_active,
                            sblk_fifo_dirty: self.sblk_fifo_dirty,
                        });
                        self.disconnect_count += 1;
                        self.record_cold_reset_event(cpu, ColdResetEventKind::Dwc3Disconnect);
                        let dsts = (self.rega_c70c_dsts & !7) | spd | (1 << 22);
                        self.set_rega(0xC70C, dsts);
                        self.started = false;
                        self.next_at = None;
                        self.setup_trb = None;
                        self.evq.clear();
                        self.pending_nrdy = false;
                        self.cur = None;
                        self.ep7_xfer_active = false;
                        self.ep7_nrdy_pending = false;
                        self.ep7_wedged = false;
                    } else if !prev_run && new_run {
                        self.reconnect_count += 1;
                        let dsts = (self.rega_c70c_dsts & !(7 | (1 << 22))) | spd;
                        self.set_rega(0xC70C, dsts);
                    }
                }
                if ad == 0xC80C && (val & 0x400) != 0 && (val & 0x0F) == 6 {
                    let trb_ad = (self.rega_read(0xC804) & 0xFFFF) as usize;
                    let bpl = (get_le32(&*self.bm, trb_ad) & 0xFFFF) as u16;
                    let sz = get_le32(&*self.bm, trb_ad + 8) & 0xFF_FFFF;
                    let ctl = (self.bm[trb_ad + 12] >> 4) | ((self.bm[trb_ad + 13] & 3) << 4);
                    if ctl == 5 {
                        self.ep0_out_trbs.push((bpl, sz));
                    }
                }
            }

            if self.hold_out_op.is_some()
                && ad == 0xC80C
                && (val & 0x400) != 0
                && (val & 0x0F) == 6
                && self.cur.is_some()
            {
                let t = (self.rega_read(0xC804) & 0xFFFF) as usize;
                let ctl = (self.bm[t + 12] >> 4) | ((self.bm[t + 13] & 3) << 4);
                is_ep0_out_data = ctl == 5;
            }

            if ad == 0xC81C && (val & 0x400) != 0 && (val & 0x0F) == 6 {
                let trb_ad = (self.rega_read(0xC814) & 0xFFFF) as usize;
                let bpl = get_le32(&*self.bm, trb_ad);
                let sz = get_le32(&*self.bm, trb_ad + 8) & 0xFF_FFFF;
                let ctl = (self.bm[trb_ad + 12] >> 4) | ((self.bm[trb_ad + 13] & 3) << 4);
                if sz > 0 {
                    self.ep0_in_trbs.push((bpl, sz));
                } else if ctl == 5 {
                    self.ep0_in_zlp_steps.push(
                        self.cur
                            .as_ref()
                            .map(|c| c.name.clone())
                            .unwrap_or_default(),
                    );
                }
            }

            if ad == 0xC89C {
                let mut trb0 = [0u8; 16];
                trb0.copy_from_slice(&self.bm[0xF950..0xF960]);
                self.ep9_cmds.push(Ep9CmdRec {
                    ic: cpu.icount,
                    cmd: val,
                    op: (val & 0x0F) as u8,
                    par0: self.rega_read(0xC898),
                    par1: self.rega_read(0xC894),
                    trb0,
                });
            }

            if ad == 0xC84C {
                self.rega_write_model3(cpu, ad, val);
                if (val & 0x400) != 0 && (val & 0x0F) == 8 {
                    let out_sblk_ctl = cpu.x[0xF740];
                    if self.cfg.is_s_series && out_sblk_ctl != 0x00 {
                        self.dwc3_end_while_streamer_on += 1;
                        self.dwc3_violations.push(format!(
                            "ic={}: EP4 ENDTRANSFER while REG_AUD_OUT_SBLK_CTL=0x{out_sblk_ctl:02X} != 0x00",
                            cpu.icount
                        ));
                    }
                    if (val & 0x100) != 0 {
                        self.push_events(vec![(4 << 1) | (7 << 6) | (8 << 24)]);
                    }
                }
                return;
            }

            if ad == 0xC85C {
                let mut trb0 = [0u8; 16];
                let mut trb1 = [0u8; 16];
                let mut link = [0u8; 16];
                let mut sblk = [0u8; 14];
                let mut sblk_s = [0u8; 14];
                trb0.copy_from_slice(&self.bm[0xF8C0..0xF8D0]);
                trb1.copy_from_slice(&self.bm[0xF8D0..0xF8E0]);
                link.copy_from_slice(&self.bm[0xF8E0..0xF8F0]);
                sblk.copy_from_slice(&cpu.x[0xF100..0xF10E]);
                sblk_s.copy_from_slice(&cpu.x[0xF700..0xF70E]);
                let mut rec = Ep5CmdRec {
                    ic: cpu.icount,
                    cmd: val,
                    op: (val & 0x0F) as u8,
                    param: ((val >> 16) & 0xFFFF) as u16,
                    par0: self.rega_read(0xC858),
                    par1: self.rega_read(0xC854),
                    par2: self.rega_read(0xC850),
                    trb0,
                    trb1,
                    link,
                    sblk,
                    sblk_s,
                    status: 0,
                };
                self.rega_write_model3(cpu, ad, val);
                if (val & 0x400) != 0 && (val & 0x0F) == 6 {
                    if self.ep5_bus_expiry_budget > 0 {
                        self.ep5_bus_expiry_budget -= 1;
                        rec.status = 2;
                        let v = (self.rega_read(0xC85C) & !0x007F_F400) | (2 << 12);
                        self.set_rega(0xC85C, v);
                    } else {
                        rec.status = 0;
                        let v = (self.rega_read(0xC85C) & !0x007F_F400) | (5 << 16);
                        self.set_rega(0xC85C, v);
                    }
                } else if (val & 0x400) != 0 && (val & 0x0F) == 8 {
                    let aud_sblk_ctl = if self.cfg.is_s_series {
                        cpu.x[0xF700]
                    } else {
                        cpu.x[0xF100]
                    };
                    if aud_sblk_ctl != 0x00 {
                        self.dwc3_end_while_streamer_on += 1;
                        self.dwc3_violations.push(format!(
                            "ic={}: EP5 ENDTRANSFER while REG_AUD_SBLK_CTL=0x{aud_sblk_ctl:02X} != 0x00",
                            cpu.icount
                        ));
                    }
                    if (val & 0x100) != 0 && !self.ep5_defer_end_cmplt {
                        self.push_events(vec![(5 << 1) | (7 << 6) | (8 << 24)]);
                    }
                }
                self.ep5_cmds.push(rec);
                return;
            }

            if ad == 0xC87C {
                let mut trb0 = [0u8; 16];
                let mut trb1 = [0u8; 16];
                let mut link = [0u8; 16];
                trb0.copy_from_slice(&self.bm[0xF920..0xF930]);
                trb1.copy_from_slice(&self.bm[0xF930..0xF940]);
                link.copy_from_slice(&self.bm[0xF940..0xF950]);
                let op = (val & 0x0F) as u8;
                if (val & 0x400) != 0 {
                    match op {
                        6 => {
                            if self.sblk_fifo_dirty {
                                self.dwc3_sblk_flush_violations += 1;
                                self.dwc3_violations.push(format!(
                                    "ic={}: EP7 STARTTRANSFER while sblk_fifo_dirty=true (unflushed SBLK FIFO)",
                                    cpu.icount
                                ));
                            }
                            if self.ep7_nrdy_pending && !self.ep7_wedged {
                                self.ep7_nrdy_pending = false;
                                self.ep7_erdy_count += 1;
                            }
                            self.ep7_xfer_active = true;
                        }
                        8 => {
                            self.ep7_xfer_active = false;
                        }
                        5 => {
                            let iso_ctl = if self.cfg.is_s_series {
                                cpu.x[0xF720]
                            } else {
                                cpu.x[0xF120]
                            };
                            if self.ep7_xfer_active {
                                self.dwc3_clearstall_while_active += 1;
                                self.dwc3_violations.push(format!(
                                    "ic={}: EP7 CLEARSTALL while ep7_xfer_active=true (DWC3 6.3.2.5.4 violation)",
                                    cpu.icount
                                ));
                            }
                            if iso_ctl != 0x80 {
                                self.dwc3_clearstall_while_active += 1;
                                self.dwc3_violations.push(format!(
                                    "ic={}: EP7 CLEARSTALL while REG_ISO_CTL=0x{iso_ctl:02X} != 0x80",
                                    cpu.icount
                                ));
                            }
                            let host_ep7_reset_req = self.cur.as_ref().is_some_and(|c| {
                                (c.setup[0] == 0x02
                                    && c.setup[1] == 0x01
                                    && c.setup[2] == 0x00
                                    && c.setup[3] == 0x00
                                    && c.setup[4] == 0x83
                                    && c.setup[5] == 0x00)
                                    || (c.setup[0] == 0x00 && c.setup[1] == 0x09)
                            });
                            if host_ep7_reset_req {
                                self.ep7_nrdy_pending = false;
                                self.ep7_wedged = false;
                            } else if self.ep7_nrdy_pending {
                                self.dwc3_clearstall_while_nrdy += 1;
                                self.dwc3_violations.push(format!(
                                    "ic={}: EP7 CLEARSTALL while ep7_nrdy_pending=true without host CLEAR_FEATURE(HALT) (lost ERDY TP wedge)",
                                    cpu.icount
                                ));
                                self.ep7_nrdy_pending = false;
                                self.ep7_wedged = true;
                            }
                        }
                        _ => {}
                    }
                }
                self.ep7_cmds.push(Ep7CmdRec {
                    ic: cpu.icount,
                    cmd: val,
                    op,
                    param: ((val >> 16) & 0x7F) as u8,
                    par0: self.rega_read(0xC878),
                    par1: self.rega_read(0xC874),
                    par2: self.rega_read(0xC870),
                    trb0,
                    trb1,
                    link,
                    hdr_a: get_le32(&*self.bm, 0x0000),
                    hdr_b: get_le32(&*self.bm, 0x7800),
                    hdr_b_s: get_le32(&*self.bm, 0x7400),
                    iso_ctl: cpu.x[0xF120],
                    iso_pkt: cpu.x[0xF12A],
                    iso_ctl_s: cpu.x[0xF720],
                    iso_pkt_s: cpu.x[0xF72A],
                });
            }
        }

        if matches!(self.cfg.level, ModelLevel::Model4 | ModelLevel::Full) {
            if (0xC800..0xC820).contains(&ad) && (ad & 0xF) == 0xC && (val & 0x400) != 0 {
                let ep = ((ad - 0xC800) >> 4) as u32;
                let cmd = val & 0xF;
                if cmd == 6 {
                    let t = (self.rega_read((ad & !0xF) + 4) & 0xFFFF) as usize;
                    let bpl = (get_le32(&*self.bm, t) & 0xFFFF) as usize;
                    let size = (get_le32(&*self.bm, t + 8) & 0xFF_FFFF) as usize;
                    let ctl = (self.bm[t + 12] >> 4) | ((self.bm[t + 13] & 3) << 4);
                    if ctl == 2 {
                        self.setup_trb = Some(t);
                        if self.cur.as_ref().is_some_and(|c| c.stalled) {
                            self.finish_transfer(cpu, StepOutcome::Stall);
                        }
                    } else if ctl == 3 || ctl == 4 {
                        self.trb_done(t, 0);
                        self.push_events(vec![0x40 | (ep << 1)]);
                        if let Some(res) = self.cur.as_ref().map(|c| c.res.clone()) {
                            self.finish_transfer(cpu, res);
                        }
                    } else if ctl == 5 && self.cur.is_some() {
                        if ep == 1 {
                            let wlen = {
                                let c = self.cur.as_ref().unwrap();
                                usize::from(u16::from_le_bytes([c.setup[6], c.setup[7]]))
                            };
                            let n = size.min(wlen);
                            let mut chunk = Vec::with_capacity(n);
                            for k in 0..n {
                                chunk.push(self.bm[(bpl + k) & 0xFFFF]);
                            }
                            if let Some(cur) = self.cur.as_mut() {
                                match &mut cur.res {
                                    StepOutcome::Data(existing) => {
                                        existing.extend_from_slice(&chunk)
                                    }
                                    other => *other = StepOutcome::Data(chunk),
                                }
                            }
                            self.trb_done(t, 0);
                            self.push_events(vec![0x42]);
                            self.pending_nrdy = true;
                        } else {
                            let out_bytes = self
                                .cur
                                .as_ref()
                                .and_then(|c| c.out_data.clone())
                                .unwrap_or_default();
                            for (k, &b) in out_bytes.iter().enumerate() {
                                self.bm[(bpl + k) & 0xFFFF] = b;
                            }
                            if let Some(cur) = self.cur.as_mut() {
                                cur.res = StepOutcome::Ok;
                            }
                            let rem = size.saturating_sub(out_bytes.len()) as u32;
                            self.trb_done(t, rem);
                            self.push_events(vec![0x40]);
                            self.push_events(vec![0x20C2]);
                        }
                    }
                    self.next_at = Some(cpu.icount + self.cfg.gap);
                } else if cmd == 4 {
                    if let Some(cur) = self.cur.as_mut() {
                        cur.stalled = true;
                    }
                }
            } else if ad == 0xC400 && self.cfg.ring_restart {
                self.wpos = 0;
                self.set_rega(0xC40C, 0);
            }
        }

        self.rega_write_model3(cpu, ad, val);

        // EP7 STARTTRANSFER returns resource index 1.
        if self.cfg.level == ModelLevel::Full
            && ad == 0xC87C
            && (val & 0x400) != 0
            && (val & 0xF) == 6
        {
            let v = (self.rega_read(0xC87C) & !0x007F_0000) | (1 << 16);
            self.set_rega(0xC87C, v);
        }

        if is_ep0_out_data {
            self.out_stage_armed = true;
            self.next_at = Some(cpu.icount + 4_000_000);
            if self.hold_out_op == Some(BusOp::Write) {
                let v = get_le32(&*cpu.x, 0xEF80) | (1 << 24);
                put_le32(&mut *cpu.x, 0xEF80, v);
            }
        }
        self.recompute_fast_until();
    }

    fn rega_write_model3(&mut self, cpu: &C51, ad: u16, mut val: u32) {
        if ad == 0xC704 {
            if (val & 0x4000_0000) != 0 {
                self.csft = true;
                self.ep7_xfer_active = false;
                self.ep7_nrdy_pending = false;
                self.ep7_wedged = false;
            }
            val &= !0x4000_0000;
        } else if ad == 0xC714 {
            val &= !0x400;
        } else if (0xC800..0xCA00).contains(&ad) && (ad & 0xF) == 0xC {
            if (val & 0x400) != 0 {
                let b = ad & !0xF;
                let ep = ((ad - 0xC800) >> 4) as u8;
                self.depcmd.push((
                    cpu.icount,
                    ep,
                    val,
                    self.rega_read(b + 8),
                    self.rega_read(b + 4),
                    self.rega_read(b),
                ));
                if (val & 0xF) == 6 {
                    val = (val & !0x007F_0000) | (u32::from(ep) << 16);
                }
            }
            val &= !0x400;
        } else if ad == 0xC40C {
            let prev = self.rega_c40c_gevntcount & 0xFFFF;
            val = prev.saturating_sub(val & 0xFFFF);
        }
        self.set_rega(ad, val);
    }

    fn pc_matches_preempt(&self, cpu: &C51, kind: PreemptKind) -> bool {
        if !cpu.insvc.is_empty() || (cpu.sfr[0xA8] & 0x80) == 0 {
            return false;
        }
        match kind {
            PreemptKind::Rd32 => {
                if let Some(&(lo, hi)) = self.cfg.preempt_fn_ranges.get("_hdmi_rx_read32") {
                    cpu.pc >= lo
                        && cpu.pc < hi
                        && (cpu.icount as i64 - self.last_main_rd32_b3_ic) <= 40
                } else {
                    false
                }
            }
            PreemptKind::DivUlong => {
                if let Some(&(lo, hi)) = self.cfg.preempt_fn_ranges.get("__divulong") {
                    let start = lo.saturating_add(0x20);
                    let end = hi.saturating_sub(0x10).max(start.saturating_add(1));
                    cpu.pc >= start && cpu.pc < end
                } else {
                    false
                }
            }
        }
    }

    #[inline]
    pub fn tick(&mut self, cpu: &mut C51) {
        if cpu.icount < self.fast_until && (cpu.sfr[0x88] & 0x02) == 0 {
            return;
        }
        self.tick_slow(cpu);
    }

    fn tick_slow(&mut self, cpu: &mut C51) {
        if !matches!(self.cfg.level, ModelLevel::Model4 | ModelLevel::Full) {
            self.fast_until = u64::MAX;
            return;
        }

        if self.cfg.level == ModelLevel::Full {
            if self.osd_audit_active {
                if !cpu.insvc.is_empty() && cpu.pc >= 0x8000 {
                    self.osd_isr_banked_hits += 1;
                }
                if let Some(sh) = self.osd_bank_shadow_addr {
                    if cpu.pc >= 0x8000 && cpu.bank != cpu.ram[usize::from(sh)] {
                        self.osd_bank_mismatches += 1;
                    }
                }
                if (cpu.sfr[0xA8] & 0x80) != 0 {
                    self.osd_cur_ea0 = 0;
                } else if cpu.insvc.is_empty() {
                    self.osd_cur_ea0 += 1;
                    if self.osd_cur_ea0 > self.osd_max_ea0 {
                        self.osd_max_ea0 = self.osd_cur_ea0;
                    }
                }
            }

            if self.started {
                if let Some(ref mut rng) = self.rand_irq_rng {
                    let in_tramp = self
                        .cfg
                        .trampoline_ranges
                        .iter()
                        .any(|&(lo, hi)| cpu.pc >= lo && cpu.pc < hi);
                    if in_tramp && cpu.insvc.is_empty() && (cpu.sfr[0xA8] & 0x80) != 0 {
                        let vec = rng.choice3();
                        match vec {
                            0 if (cpu.sfr[0xA8] & 0x02) != 0 => {
                                cpu.sfr[0x88] |= 0x20;
                                self.rand_irq_counts[0] += 1;
                            }
                            1 if (cpu.sfr[0xA8] & 0x04) != 0 => {
                                cpu.sfr[0x88] |= 0x08;
                                self.rand_irq_counts[1] += 1;
                            }
                            2 if (cpu.sfr[0xA8] & 0x08) != 0 => {
                                cpu.sfr[0x88] |= 0x80;
                                self.rand_irq_counts[2] += 1;
                            }
                            _ => {}
                        }
                    } else if cpu.icount >= self.rand_irq_next {
                        self.rand_irq_next = cpu.icount + rng.range_u64(190, 590);
                        let vec = rng.choice3();
                        match vec {
                            0 if (cpu.sfr[0xA8] & 0x02) != 0 => {
                                cpu.sfr[0x88] |= 0x20;
                                self.rand_irq_counts[0] += 1;
                            }
                            1 if (cpu.sfr[0xA8] & 0x04) != 0 => {
                                cpu.sfr[0x88] |= 0x08;
                                self.rand_irq_counts[1] += 1;
                            }
                            2 if (cpu.sfr[0xA8] & 0x08) != 0 => {
                                cpu.sfr[0x88] |= 0x80;
                                self.rand_irq_counts[2] += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }

            if self.irq_stress_active && self.started && cpu.icount >= self.irq_next {
                self.irq_next = cpu.icount + self.irq_stress_period;
                let phase = (self.irq_phase % 3) as usize;
                self.irq_phase += 1;
                match phase {
                    0 if (cpu.sfr[0xA8] & 0x02) != 0 => {
                        cpu.sfr[0x88] |= 0x20;
                        self.irq_injected[0] += 1;
                    }
                    1 if (cpu.sfr[0xA8] & 0x04) != 0 => {
                        cpu.sfr[0x88] |= 0x08;
                        self.irq_injected[1] += 1;
                    }
                    2 if (cpu.sfr[0xA8] & 0x08) != 0 => {
                        cpu.sfr[0x88] |= 0x80;
                        self.irq_injected[2] += 1;
                    }
                    _ => {}
                }
            }

            if let Some(at) = self.glitch_switch_at {
                if cpu.icount >= at {
                    let target = self.glitch_target_mode.take().unwrap();
                    let sticky = self.scdc_sticky_err;
                    self.glitch_switch_at = None;
                    self.inject_hdmi_mode(cpu, &target, false, sticky);
                }
            }

            if let Some(target_reconn) = self.wait_reenum_target {
                let cnt = self.rega_c40c_gevntcount & 0xFFFC;
                if self.reconnect_count >= target_reconn
                    && self.started
                    && self.setup_trb.is_some()
                    && self.evq.is_empty()
                    && cnt == 0
                {
                    self.wait_reenum_target = None;
                    self.next_at = Some(cpu.icount + self.cfg.gap);
                } else {
                    let saved_idx = self.idx;
                    self.idx = self.script.len();
                    self.tick_model4(cpu);
                    self.idx = saved_idx;
                    return;
                }
            }

            if self.wait_cold_reset {
                if self.cold_reset_triggered.is_some() {
                    self.wait_cold_reset = false;
                } else {
                    let saved_idx = self.idx;
                    self.idx = self.script.len();
                    self.tick_model4(cpu);
                    self.idx = saved_idx;
                    return;
                }
            }

            if self.preempt_target.is_some() {
                let cnt = self.rega_c40c_gevntcount & 0xFFFC;
                if cnt != 0 {
                    cpu.sfr[0x88] |= 0x02;
                    return;
                }
                cpu.sfr[0x88] &= 0xFD;
                let deadline = self.preempt_target.as_ref().unwrap().deadline;
                let kind = self.preempt_target.as_ref().unwrap().kind;
                if cpu.icount >= deadline {
                    let label = self.preempt_target.as_ref().unwrap().label.clone();
                    self.preempt_target = None;
                    self.record_error(format!(
                        "timed out waiting to preempt '{label}' ({kind:?}) at ic={}",
                        cpu.icount
                    ));
                    self.recompute_fast_until();
                    return;
                }
                if self.cur.is_none() && self.evq.is_empty() && !self.pending_nrdy {
                    if let Some(t) = self.setup_trb {
                        if self.pc_matches_preempt(cpu, kind) {
                            let pt = self.preempt_target.take().unwrap();
                            self.setup_trb = None;
                            self.idle = false;
                            let bpl = (get_le32(&*self.bm, t) & 0xFFFF) as usize;
                            self.trb_done(t, 0);
                            self.bm[bpl..bpl + 8].copy_from_slice(&pt.setup);
                            let wlen = u16::from_le_bytes([pt.setup[6], pt.setup[7]]);
                            self.cur = Some(ActiveTransfer {
                                name: pt.label.clone(),
                                setup: pt.setup,
                                out_data: pt.out_data,
                                res: StepOutcome::Ok,
                                stalled: false,
                            });
                            self.preempt_hits.push((pt.label, cpu.pc, cpu.icount));
                            self.deliver_events_now(cpu, &[0x40], 2_000);
                            if wlen == 0 {
                                self.push_events(vec![0x20C2]);
                            }
                            cpu.sfr[0x88] |= 0x02;
                            self.recompute_fast_until();
                            return;
                        }
                    }
                }
                return;
            }

            if self.event_trigger.is_some() {
                let deadline = self.event_trigger.as_ref().unwrap().deadline;
                if cpu.icount >= deadline {
                    let label = self.event_trigger.take().unwrap().label;
                    self.record_error(format!(
                        "timed out waiting for event trigger '{label}' at ic={}",
                        cpu.icount
                    ));
                    self.recompute_fast_until();
                } else if (self.rega_c40c_gevntcount & 0xFFFC) == 0 {
                    let matched = {
                        let cond = self.event_trigger.as_ref().unwrap().cond.clone();
                        (cond.0)(cpu, self)
                    };
                    if matched {
                        let trig = self.event_trigger.take().unwrap();
                        for &e in &trig.events {
                            put_le32(&mut *self.bm, EVBUF + self.wpos, e);
                            self.wpos = (self.wpos + 4) % EVLEN;
                            let cur = self.rega_c40c_gevntcount & 0xFFFF;
                            self.set_rega(0xC40C, cur + 4);
                        }
                        cpu.sfr[0x88] |= 0x02;
                        self.event_trigger_hits.push((trig.label, cpu.icount));
                        self.recompute_fast_until();
                    }
                }
            }

            if let Some((ref label, ref cond)) = self.wait_cond {
                if (cond.0)(cpu, self) {
                    self.wait_cond = None;
                    self.wait_deadline = None;
                    self.next_at = Some(cpu.icount + 2_000);
                } else if self.wait_deadline.is_some_and(|dl| cpu.icount >= dl) {
                    let msg = format!(
                        "timed out waiting for condition '{label}' at ic={} (0xF024=0x{:02X}, 0xF6E9=0x{:02X})",
                        cpu.icount, cpu.x[0xF024], cpu.x[0xF6E9]
                    );
                    self.wait_cond = None;
                    self.wait_deadline = None;
                    self.record_error(msg);
                } else {
                    self.next_at = Some(cpu.icount + 10_000);
                    return;
                }
            }
        }

        self.tick_model4(cpu);
        self.recompute_fast_until();
    }

    #[inline]
    fn tick_model4(&mut self, cpu: &mut C51) {
        let cnt = self.rega_c40c_gevntcount & 0xFFFC;
        if cnt != 0 {
            cpu.sfr[0x88] |= 0x02;
            return;
        }
        cpu.sfr[0x88] &= 0xFD;
        if !cpu.insvc.is_empty() {
            return;
        }
        if !self.started {
            if (self.rega_c704_dctl & 0x8000_0000) != 0 {
                self.started = true;
                self.next_at = Some(cpu.icount + 200_000);
                self.push_events(vec![0x101]);
                self.push_events(vec![0x201]);
            }
            return;
        }
        let Some(next_at) = self.next_at else {
            return;
        };
        if cpu.icount < next_at {
            return;
        }
        if let Some(batch) = self.evq.pop_front() {
            for e in batch {
                put_le32(&mut *self.bm, EVBUF + self.wpos, e);
                self.wpos = (self.wpos + 4) % EVLEN;
                let cur = self.rega_c40c_gevntcount & 0xFFFF;
                self.set_rega(0xC40C, cur + 4);
            }
            self.next_at = Some(cpu.icount + self.cfg.gap);
            return;
        }
        if self.pending_nrdy {
            self.pending_nrdy = false;
            self.push_events(vec![0x20C0]);
            return;
        }
        if self.cur.is_some() || self.idx >= self.script.len() {
            return;
        }

        if !matches!(self.script[self.idx].action, HostAction::Control { .. }) {
            let step = self.script[self.idx].clone();
            self.idx += 1;
            self.dispatch_synthetic(cpu, step);
            return;
        }

        let can_send = self.setup_trb.is_some() || (self.idle && self.cfg.unarmed_setup.is_some());
        if !can_send {
            return;
        }

        let step = self.script[self.idx].clone();
        self.idx += 1;
        let HostAction::Control { setup, out_data } = step.action else {
            unreachable!();
        };
        self.idle = false;
        let bpl = if let Some(t) = self.setup_trb.take() {
            let b = (get_le32(&*self.bm, t) & 0xFFFF) as usize;
            self.trb_done(t, 0);
            b
        } else {
            self.unarmed += 1;
            usize::from(self.cfg.unarmed_setup.unwrap())
        };
        self.bm[bpl..bpl + 8].copy_from_slice(&setup);
        let wlen = u16::from_le_bytes([setup[6], setup[7]]);
        self.cur = Some(ActiveTransfer {
            name: step.name,
            setup,
            out_data,
            res: StepOutcome::Ok,
            stalled: false,
        });
        self.push_events(vec![0x40]);
        if wlen == 0 {
            self.push_events(vec![0x20C2]);
        }
        self.next_at = Some(cpu.icount + self.cfg.gap);
    }

    fn dispatch_synthetic(&mut self, cpu: &mut C51, step: HostStep) {
        let name = step.name;
        let push_note = |results: &mut Vec<StepResult>, ic: u64, note: String| {
            results.push(StepResult {
                name,
                setup: Vec::new(),
                outcome: StepOutcome::Note(note),
                icount: ic,
            });
        };

        match step.action {
            HostAction::Wait(insns) => {
                push_note(&mut self.results, cpu.icount, "WAIT".into());
                self.next_at = Some(cpu.icount + insns);
            }
            HostAction::Snapshot(label) => {
                self.snapshot_now(cpu, label.clone());
                push_note(&mut self.results, cpu.icount, format!("SNAP:{label}"));
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::Ep7In(wait_after) => {
                let wait = if wait_after == 0 { 600_000 } else { wait_after };
                if self.ep7_wedged {
                    self.next_at = Some(cpu.icount + wait);
                    push_note(&mut self.results, cpu.icount, "EP7_IN_WEDGED".into());
                } else if !self.ep7_xfer_active {
                    self.ep7_nrdy_pending = true;
                    self.next_at = Some(cpu.icount + wait);
                    push_note(&mut self.results, cpu.icount, "EP7_IN_NRDY".into());
                } else {
                    let trb1_ctrl = get_le32(&*self.bm, 0xF93C);
                    if (trb1_ctrl & 0x0801) != 0x0801 {
                        self.record_error(format!(
                            "__ep7_in__: TRB1 missing IOC|HWO before XferInProgress: 0x{trb1_ctrl:08X}"
                        ));
                        return;
                    }
                    self.deliver_events_now(cpu, &[(7 << 1) | (2 << 6)], wait);
                    push_note(&mut self.results, cpu.icount, "EP7_IN".into());
                }
            }
            HostAction::UsbReset { wait_after } => {
                let wait = if wait_after == 0 { 150_000 } else { wait_after };
                self.ep7_xfer_active = false;
                self.ep7_nrdy_pending = false;
                self.ep7_wedged = false;
                self.deliver_events_now(cpu, &[0x0000_0101, 0x0000_0201], wait);
                push_note(&mut self.results, cpu.icount, "USBRST".into());
            }
            HostAction::UsbResetSpeed { speed, wait_after } => {
                self.cfg.speed = speed;
                self.set_rega(0xC70C, u32::from(speed));
                self.ep7_xfer_active = false;
                self.ep7_nrdy_pending = false;
                self.ep7_wedged = false;
                self.deliver_events_now(cpu, &[0x0000_0101, 0x0000_0201], wait_after);
                push_note(&mut self.results, cpu.icount, format!("USBRST_SPD:{speed}"));
            }
            HostAction::PokeXram { addr, val } => {
                cpu.x[usize::from(addr)] = val;
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("POKE:0x{addr:04X}=0x{val:02X}"),
                );
                self.next_at = Some(cpu.icount + 150_000);
            }
            HostAction::PokeXramSlice { addr, data } => {
                let start = usize::from(addr);
                let end = start + data.len();
                cpu.x[start..end].copy_from_slice(&data);
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("POKE_SLICE:0x{addr:04X}+{}", data.len()),
                );
                self.next_at = Some(cpu.icount + 2_000);
            }
            HostAction::HdmiMode {
                mode,
                sticky_scdc_err,
            } => {
                self.inject_hdmi_mode(cpu, &mode, true, sticky_scdc_err);
                push_note(&mut self.results, cpu.icount, format!("MODE:{mode}"));
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::HdmiRawMode { label, spec } => {
                self.inject_raw_mode(cpu, &spec, true, false);
                push_note(&mut self.results, cpu.icount, format!("RAW_MODE:{label}"));
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::HdmiGlitch {
                mode,
                sticky_scdc_err,
            } => {
                self.inject_clock_glitch(cpu, &mode, sticky_scdc_err);
                push_note(&mut self.results, cpu.icount, format!("GLITCH:{mode}"));
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::HdmiUnplug => {
                self.unplug(cpu);
                push_note(&mut self.results, cpu.icount, "UNPLUG".into());
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::HdmiWaitCond {
                label,
                cond,
                timeout,
            } => {
                self.wait_cond = Some((label.clone(), cond));
                self.wait_deadline = Some(cpu.icount + timeout);
                push_note(&mut self.results, cpu.icount, format!("WAIT_COND:{label}"));
                self.next_at = Some(cpu.icount + 2_000);
            }
            HostAction::HdmiPreempt {
                label,
                kind,
                setup,
                out_data,
                timeout,
            } => {
                self.preempt_target = Some(PreemptTarget {
                    label,
                    kind,
                    setup,
                    out_data,
                    deadline: cpu.icount + timeout,
                });
            }
            HostAction::ArmQuartetHid(op) => {
                self.hold_out_op = Some(op);
                self.out_stage_armed = false;
                let tag = match op {
                    BusOp::Read => "R",
                    BusOp::Write => "W",
                };
                push_note(&mut self.results, cpu.icount, format!("ARM_QUARTET:{tag}"));
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::Ep4Nrdy { cur_uframe } => {
                let ev = (4 << 1) | (3 << 6) | (u32::from(cur_uframe) << 16);
                self.deliver_events_now(cpu, &[ev], 20_000);
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("EP4_NRDY:0x{cur_uframe:04X}"),
                );
            }
            HostAction::Ep5Nrdy {
                cur_uframe,
                expiry_cnt,
            } => {
                self.ep5_bus_expiry_budget = expiry_cnt;
                let ev = (5 << 1) | (3 << 6) | (u32::from(cur_uframe) << 16);
                self.deliver_events_now(cpu, &[ev], 20_000);
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("EP5_NRDY:0x{cur_uframe:04X}"),
                );
            }
            HostAction::Ep5DeferEnd(defer) => {
                self.ep5_defer_end_cmplt = defer;
                push_note(&mut self.results, cpu.icount, format!("EP5_DEFER:{defer}"));
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::Ep5EndCmplt => {
                let ev = (5 << 1) | (7 << 6) | (8 << 24);
                self.deliver_events_now(cpu, &[ev], 20_000);
                push_note(&mut self.results, cpu.icount, "EP5_END_CMPLT".into());
            }
            HostAction::HdmiAcr {
                aud_sts,
                fifo_sts,
                cts,
                n_val,
                trig_mask,
            } => {
                put_le32(&mut *cpu.x, 0xE364, aud_sts);
                put_le32(&mut *cpu.x, 0xE27C, fifo_sts);
                put_le32(&mut *cpu.x, 0xE390, cts);
                put_le32(&mut *cpu.x, 0xE394, n_val);
                if trig_mask != 0 {
                    let v = get_le32(&*cpu.x, 0xEF80) | trig_mask;
                    put_le32(&mut *cpu.x, 0xEF80, v);
                }
                push_note(&mut self.results, cpu.icount, format!("ACR:{n_val}/{cts}"));
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::HdmiDrm { raw, trig_mask } => {
                cpu.x[0xE4C0..0xE4E0].copy_from_slice(&raw);
                if trig_mask != 0 {
                    let v = get_le32(&*cpu.x, 0xEF80) | trig_mask;
                    put_le32(&mut *cpu.x, 0xEF80, v);
                }
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("DRM:0x{trig_mask:08X}"),
                );
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::HdmiAfifoErr(mask) => {
                let v = get_le32(&*cpu.x, 0xEFB0) | mask;
                put_le32(&mut *cpu.x, 0xEFB0, v);
                push_note(&mut self.results, cpu.icount, format!("AFIFO:0x{mask:X}"));
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::AupllLock(val) => {
                cpu.x[0xFC16] = val;
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("AUPLL_LOCK:0x{val:02X}"),
                );
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::SinkHpd { connected, edid } => {
                self.sink_edid = edid;
                if connected {
                    cpu.x[0xFB02] |= 0x01;
                } else {
                    cpu.x[0xFB02] &= !0x01;
                }
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("SINK_HPD:{}", usize::from(connected)),
                );
                self.next_at = Some(cpu.icount + 1_000);
            }
            HostAction::OsdAudit(active) => {
                self.osd_audit_active = active;
                self.osd_cur_ea0 = 0;
                self.osd_last_p2 = cpu.sfr[0xA0];
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("OSD_AUDIT:{}", usize::from(active)),
                );
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::M4AuditStart => {
                self.audit_bus = true;
                push_note(&mut self.results, cpu.icount, "AUDIT_ON".into());
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::M4IrqRand(seed) => {
                if let Some(s) = seed {
                    self.rand_irq_rng = Some(SplitMix64::new(s));
                    self.rand_irq_next = cpu.icount + 200;
                } else {
                    self.rand_irq_rng = None;
                }
                push_note(&mut self.results, cpu.icount, format!("IRQ_RAND:{seed:?}"));
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::WaitReenum(target) => {
                self.wait_reenum_target = Some(target);
                push_note(&mut self.results, cpu.icount, format!("REENUM:{target}"));
            }
            HostAction::WaitColdReset => {
                self.wait_cold_reset = true;
                push_note(&mut self.results, cpu.icount, "COLD_RESET".into());
            }
            HostAction::DisableErase(ops) => {
                self.disabled_erase_ops = ops.into_iter().collect();
                push_note(&mut self.results, cpu.icount, "DIS_ERASE".into());
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::SetSoffn(uf) => {
                self.t1_sync(cpu);
                let next_uf = uf & 0x3FFF;
                if self.t1_was_running {
                    let duf = u64::from(next_uf.wrapping_sub(self.soffn_uf) & 0x3FFF);
                    let (_, mhz) = self.t1_span_and_mhz(cpu);
                    self.t1_accum = self.t1_accum.wrapping_add(duf.saturating_mul(125 * mhz));
                }
                self.soffn_uf = next_uf;
                let dsts = (self.rega_c70c_dsts & !(0x3FFF << 3)) | (u32::from(self.soffn_uf) << 3);
                self.set_rega(0xC70C, dsts);
                push_note(
                    &mut self.results,
                    cpu.icount,
                    format!("SOFFN:{}", self.soffn_uf),
                );
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::PulseAvi => {
                let v = get_le32(&*cpu.x, 0xEF80) | (1 << 18);
                put_le32(&mut *cpu.x, 0xEF80, v);
                push_note(&mut self.results, cpu.icount, "PULSE_AVI".into());
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::PulseInt1 => {
                cpu.sfr[0x88] |= 0x08;
                if !self.cfg.is_s_series {
                    cpu.x[0xF620] &= !0x01;
                }
                push_note(&mut self.results, cpu.icount, "PULSE_INT1".into());
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::SetOtgStall(on) => {
                self.force_otg_stall = on;
                push_note(&mut self.results, cpu.icount, format!("OTG_STALL:{on}"));
                self.next_at = Some(cpu.icount + 500);
            }
            HostAction::ArmEventTrigger {
                label,
                cond,
                events,
                timeout,
            } => {
                self.event_trigger = Some(EventTrigger {
                    label: label.clone(),
                    cond,
                    events,
                    deadline: cpu.icount + timeout,
                });
                push_note(&mut self.results, cpu.icount, format!("ARM_EV:{label}"));
                self.next_at = Some(cpu.icount + 1);
                self.recompute_fast_until();
            }
            HostAction::Control { .. } => unreachable!(),
        }
    }

    pub fn is_script_idle(&self) -> bool {
        self.idx >= self.script.len()
            && self.cur.is_none()
            && self.wait_cond.is_none()
            && self.preempt_target.is_none()
            && self.wait_reenum_target.is_none()
            && !self.wait_cold_reset
            && self.evq.is_empty()
            && !self.pending_nrdy
            && (self.rega_c40c_gevntcount & 0xFFFC) == 0
    }

    fn xread_reg(&mut self, cpu: &mut C51, addr: u16) -> u8 {
        let page = (addr >> 8) as u8;
        let is_full = self.cfg.level == ModelLevel::Full;
        let is_s = self.cfg.is_s_series;
        let mut override_val: Option<u8> = None;

        if is_full {
            match page {
                0xD1 => match addr {
                    0xD116 | 0xD156 | 0xD196 | 0xD1D6 if is_s => {
                        override_val = Some(if let Some(stuck) = self.stuck_pll_status {
                            stuck
                        } else if (cpu.x[usize::from(addr - 0x16)] & 0x07) == 0 {
                            0x07
                        } else {
                            0x00
                        });
                    }
                    0xD10B | 0xD11B | 0xD12B | 0xD18B => {
                        let ctl = cpu.x[usize::from(addr - 0x0B)];
                        override_val = Some(if (ctl & 0x11) == 0x11 { 0x03 } else { 0x00 });
                    }
                    0xD156 if !is_s => {
                        override_val = Some(if (cpu.x[0xD140] & 0x07) == 0 {
                            0x07
                        } else {
                            0x00
                        });
                    }
                    _ => {}
                },
                0xD2 if is_s && matches!(addr, 0xD216 | 0xD256) => {
                    override_val = Some(if let Some(stuck) = self.stuck_pll_status {
                        stuck
                    } else if (cpu.x[usize::from(addr - 0x16)] & 0x07) == 0 {
                        0x07
                    } else {
                        0x00
                    });
                }
                0xF0 if addr == 0xF041 => {
                    self.f041_reads.push(cpu.icount);
                }
                0xF1 if is_s && addr == 0xF120 && self.sdram_fill_rem > 0 => {
                    self.sdram_fill_rem -= 1;
                    if self.sdram_fill_rem == 0 {
                        cpu.x[0xF120] &= !0x02;
                    }
                    override_val = Some(cpu.x[0xF120]);
                }
                0xFE if is_s && (0xFE00..=0xFE6F).contains(&addr) => {
                    self.s_mjpeg_reads.push((cpu.icount, addr));
                }
                _ => {}
            }
        }

        let actual = override_val.unwrap_or(cpu.x[usize::from(addr)]);

        if is_full && (self.audit_bus || self.cfg.track_hdmi_bus_always) {
            match page {
                0xE0..=0xEF => {
                    let in_isr = !cpu.insvc.is_empty();
                    self.hdmi_bus_log.push((in_isr, BusOp::Read, addr, actual));
                    if !in_isr {
                        if (addr & 3) == 3 {
                            self.last_main_rd32_b3_ic = cpu.icount as i64;
                        }
                        if self.out_stage_armed
                            && self.hold_out_op == Some(BusOp::Read)
                            && (addr & 3) == 1
                            && !self.evq.is_empty()
                        {
                            self.fire_out_stage_now(cpu, BusOp::Read, addr);
                        }
                    }
                }
                0xF0 if self.audit_bus && addr == 0xF0B0 => {
                    let in_isr = !cpu.insvc.is_empty();
                    self.f0b0_events
                        .push((cpu.icount, in_isr, BusOp::Read, actual));
                }
                _ => {}
            }
        }

        actual
    }

    fn xwrite_reg(&mut self, cpu: &mut C51, addr: u16, val: u8) {
        if self.cfg.track_xdata_writes {
            self.xdata_writes.push((cpu.icount, addr, val));
        }

        let pc = cpu.cur_pc;
        let page = (addr >> 8) as u8;
        let is_full = self.cfg.level == ModelLevel::Full;
        let is_s = self.cfg.is_s_series;
        let mut handled = false;

        if is_full {
            if let Some((pc_lo, pc_hi, x_lo, x_hi)) = self.cfg.oob_watch {
                if !(is_s && addr == 0xF120 && (val & 0x03) == 0x03)
                    && pc >= pc_lo
                    && pc < pc_hi
                    && addr >= x_lo
                    && addr < x_hi
                {
                    self.oob_hits.push((cpu.icount, pc, addr, val));
                }
            }
        }

        match page {
            0x80..=0x8F if is_full && is_s => {
                let hi = cpu.x[0xF058];
                if (hi & 0x80) == 0 {
                    self.sdram_win_bad_writes.push((cpu.icount, addr));
                } else {
                    let sram_page = u32::from(cpu.x[0xF057]) | (u32::from(hi & 0x7F) << 8);
                    let ofs = u32::from(addr - 0x8000);
                    let waddr = (sram_page << 10) + (ofs >> 2);
                    let lane = (ofs & 3) as usize;
                    let entry = self.sdram_words.entry(waddr).or_insert([0; 4]);
                    entry[lane] = val;
                    if (cpu.x[0xF008] & 0x04) != 0 {
                        self.sdram_win_f008_violations
                            .push((cpu.icount, cpu.x[0xF008]));
                    }
                    if (cpu.x[0xF04C] & 0x01) != 0
                        || (cpu.x[0xF007] & 0x83) != 0
                        || (cpu.x[0xFE20] & 0x01) != 0
                    {
                        self.sdram_win_cap_violations.push((
                            cpu.icount,
                            cpu.x[0xF04C],
                            cpu.x[0xF007],
                            cpu.x[0xFE20],
                        ));
                    }
                    if let Some(p3a) = self.pll3_cur_addr {
                        let p3 = u16::from_le_bytes([
                            cpu.x[usize::from(p3a)],
                            cpu.x[usize::from(p3a + 1)],
                        ]);
                        if p3 >= 30000 {
                            self.sdram_win_high_pll3_violations.push((cpu.icount, p3));
                        }
                    }
                }
            }
            0xD0 if is_full => {
                if is_s && (0xD090..=0xD0AC).contains(&addr) && addr != 0xD09D {
                    self.asp_non_mute_writes.push((cpu.icount, addr, val));
                }
                if (0xD097..=0xD09A).contains(&addr) {
                    self.asp_d097_writes.push((addr, val));
                }
            }
            0xD1 if is_full => {
                if matches!(addr, 0xD140 | 0xD141) {
                    self.fracpll_writes.push((cpu.icount, addr, val));
                } else if !is_s && addr == 0xD110 {
                    self.record_cold_reset_event(cpu, ColdResetEventKind::XdataWrite { addr, val });
                } else if is_s && addr == 0xD180 && (val & 0x07) == 0x07 {
                    // Powering down PLL2 drops the SDRAM PHY out of calibrated state.
                    cpu.x[0xF5C0] = 0x00;
                    cpu.x[0xF5C1] = 0x00;
                    cpu.x[0xF5C2] = 0x30;
                }
            }
            0xD2 if is_full
                && self.cfg.codec_i2c.is_some()
                && (0xD280..=0xD2A6).contains(&addr) =>
            {
                self.audio_reg_writes.push((cpu.icount, addr, val));
            }
            0xE0..=0xEF => {
                if is_full {
                    if is_s && page == 0xE2 && (0xE260..=0xE263).contains(&addr) {
                        self.sao_writes.push((cpu.icount, addr, val));
                    }
                    if addr == 0xE240 {
                        let b0 = val & 0x01;
                        if b0 == 0 && self.last_aud_fifo_rst == 1 {
                            self.aud_fifo_resets += 1;
                            self.aud_fifo_reset_ics.push(cpu.icount);
                        }
                        self.last_aud_fifo_rst = b0;
                    } else if (0xEFB8..=0xEFBB).contains(&addr) {
                        cpu.x[usize::from(addr - 8)] &= !val;
                        handled = true;
                    }

                    if !handled {
                        self.hdmi_writes.push((cpu.icount, addr, val));
                        match addr {
                            0xE808 => {
                                let b1 = u8::from((val & 0x02) != 0);
                                if b1 == 1 && self.last_scdc_cfg_bit1 == 0 {
                                    self.hpd_scdc_resets += 1;
                                }
                                self.last_scdc_cfg_bit1 = b1;
                            }
                            0xEF88..=0xEF8B => {
                                if addr == 0xEF8A && (val & 0x04) != 0 {
                                    self.pdec_avi_acks += 1;
                                }
                                cpu.x[usize::from(addr - 8)] &= !val;
                                handled = true;
                            }
                            0xEFD0..=0xEFD3 => {
                                cpu.x[usize::from(addr - 8)] &= !val;
                                handled = true;
                            }
                            0xE801 if (val & 0x80) != 0 && !self.scdc_sticky_err => {
                                put_le32(&mut *cpu.x, 0xE824, 0x8000_0000);
                                put_le32(&mut *cpu.x, 0xE828, 0x8000_8000);
                            }
                            0xE2D7 if self.started => {
                                let cmd = cpu.x[0xE2D4];
                                let idx = cpu.x[0xE2C8];
                                let wval = (get_le32(&*cpu.x, 0xE2CC) & 0xFFFF) as u16;
                                if cmd == 1 && idx == 0x02 && wval == 0x2260 {
                                    self.phy_reinit_count += 1;
                                    if self.scdc_sticky_err {
                                        self.scdc_sticky_err = false;
                                        put_le32(&mut *cpu.x, 0xE824, 0x8000_0000);
                                        put_le32(&mut *cpu.x, 0xE828, 0x8000_8000);
                                    }
                                } else if cmd == 1 && idx == 0x03 {
                                    self.rx_phy_default_count += 1;
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if !handled {
                    if addr == 0xE2D7 {
                        let cmd = cpu.x[0xE2D4];
                        let idx = cpu.x[0xE2C8];
                        if cmd == 1 {
                            let v16 = (get_le32(&*cpu.x, 0xE2CC) & 0xFFFF) as u16;
                            self.ireg.insert(idx, v16);
                            self.ireg_log.push(('W', idx, v16));
                        } else if cmd == 2 {
                            let v16 = self.ireg.get(&idx).copied().unwrap_or(0);
                            cpu.x[0xE2D0] = (v16 & 0xFF) as u8;
                            cpu.x[0xE2D1] = (v16 >> 8) as u8;
                            cpu.x[0xE2D2] = 0;
                            cpu.x[0xE2D3] = 0;
                            self.ireg_log.push(('R', idx, v16));
                        }
                        cpu.x[0xEFE3] = (cpu.x[0xEFE3] & 0x8F) | 0x10;
                        cpu.x[0xE2D4] = 0;
                        handled = true;
                    } else if (0xEFE8..=0xEFEB).contains(&addr) {
                        cpu.x[usize::from(addr - 8)] &= !val;
                        handled = true;
                    } else if (0xE0D8..0xE0E0).contains(&addr) {
                        cpu.x[usize::from(addr)] = 0x00;
                        handled = true;
                    }
                }
            }
            0xF0 => {
                if is_full {
                    match addr {
                        0xF04C => {
                            let now_on = (val & 0x01) != 0;
                            if self.cap_path_on && !now_on {
                                self.cap_disables.push(cpu.icount);
                            } else if !self.cap_path_on && now_on {
                                self.cap_enables.push(cpu.icount);
                            }
                            self.cap_path_on = now_on;
                            if is_s {
                                let old_v = cpu.x[0xF04C];
                                if ((old_v ^ val) & 0x01) != 0 {
                                    self.f04c_edges.push((
                                        cpu.icount,
                                        old_v,
                                        val,
                                        cpu.x[0xFCB9],
                                        self.sdram_words.len(),
                                    ));
                                }
                            }
                        }
                        0xF007 if is_s && (val & 0x08) == 0 => {
                            self.f007_bit3_cleared.push((cpu.icount, val));
                        }
                        0xF058 if is_s && val == 0x00 => {
                            self.sdram_win_closes += 1;
                        }
                        0xF01F => {
                            if self.cfg.codec_i2c.is_some() {
                                self.pin_mux_writes_detailed
                                    .push((cpu.icount, cpu.bank, pc, val));
                            }
                            self.pin_mux_writes.push((cpu.icount, val));
                            self.record_cold_reset_event(cpu, ColdResetEventKind::PinMux(val));
                        }
                        0xF00B => {
                            self.record_cold_reset_event(
                                cpu,
                                ColdResetEventKind::XdataWrite { addr, val },
                            );
                        }
                        0xF062 => {
                            self.f062_writes.push((cpu.icount, val));
                        }
                        0xF063 => {
                            let b4 = u8::from((val & 0x10) != 0);
                            if b4 == 1 && self.last_f063_bit4 == 0 {
                                self.aupll_rst_pulses += 1;
                            }
                            self.last_f063_bit4 = b4;
                        }
                        0xF00E => {
                            self.fracpll_writes.push((cpu.icount, addr, val));
                            if !is_s {
                                self.record_cold_reset_event(
                                    cpu,
                                    ColdResetEventKind::XdataWrite { addr, val },
                                );
                            }
                        }
                        0xF005 | 0xF026..=0xF028 if !is_s => {
                            self.record_cold_reset_event(
                                cpu,
                                ColdResetEventKind::XdataWrite { addr, val },
                            );
                        }
                        0xF054 => {
                            cpu.sfr[0x88] &= !0x20;
                            if let Some(ppm) = self.cfg.soffn_drift_ppm {
                                let tick_x4 =
                                    u64::from(self.cfg.soffn_tick_24m_x4.unwrap_or(483_332));
                                let denom = 12_000u64 * (1_000_000i64 + i64::from(ppm)) as u64;
                                self.soffn_frac_num += tick_x4 * 1_000_000u64;
                                let step = self.soffn_frac_num / denom;
                                self.soffn_frac_num %= denom;
                                self.soffn_uf = self.soffn_uf.wrapping_add(step as u16) & 0x3FFF;
                                let dsts = (self.rega_c70c_dsts & !(0x3FFF << 3))
                                    | (u32::from(self.soffn_uf) << 3);
                                self.set_rega(0xC70C, dsts);
                            }
                        }
                        0xF055 => {
                            cpu.sfr[0x88] &= !0x08;
                        }
                        _ => {}
                    }
                }
                if addr == 0xF054 {
                    cpu.x[0xF054] = 0x01;
                    handled = true;
                }
            }
            0xF1 if is_full => {
                if is_s {
                    if matches!(addr, 0xF14D | 0xF14E | 0xF152 | 0xF153) {
                        self.s_bogus_tick_writes.push((cpu.icount, addr, val));
                    } else if addr == 0xF120 {
                        if (val & 0x03) == 0x03 {
                            let cnt = u32::from(cpu.x[0xF121])
                                | (u32::from(cpu.x[0xF122]) << 8)
                                | (u32::from(cpu.x[0xF123]) << 16);
                            let base = u32::from(cpu.x[0xF124])
                                | (u32::from(cpu.x[0xF125]) << 8)
                                | (u32::from(cpu.x[0xF126]) << 16);
                            let bytes =
                                [cpu.x[0xF127], cpu.x[0xF128], cpu.x[0xF129], cpu.x[0xF12A]];
                            self.sdram_fills.push(SdramFillRec {
                                ic: cpu.icount,
                                base,
                                cnt,
                                word: u32::from_le_bytes(bytes),
                                bytes,
                            });
                            if base == 0 {
                                self.sdram_words.clear();
                            }
                            if self.sdram_fill_busy_reads > 0 {
                                self.sdram_fill_rem = self.sdram_fill_busy_reads + 1;
                                cpu.x[0xF120] = val;
                            } else {
                                cpu.x[0xF120] = val & !0x02;
                            }
                            handled = true;
                        } else if val == 0x00 {
                            self.sdram_fill_disables += 1;
                            self.sdram_fill_disable_ics.push(cpu.icount);
                        }
                    }
                }
                if !handled {
                    if addr == 0xF120 {
                        self.iso_ctl_writes.push((cpu.icount, val));
                        if !is_s && val == 0x89 {
                            self.sblk_fifo_dirty = true;
                        }
                    } else if addr == 0xF12A {
                        self.iso_pkt_writes.push((cpu.icount, val));
                        if !is_s && (val & 0x80) != 0 {
                            if cpu.x[0xF120] != 0x80 {
                                self.sblk_fifo_dirty = false;
                            } else if self.sblk_fifo_dirty {
                                self.dwc3_sblk_flush_violations += 1;
                                self.dwc3_violations.push(format!(
                                    "ic={}: V2 REG_ISO_PKT_SIZE16=0x{val:02X} flush while REG_ISO_CTL==0x80 && sblk_fifo_dirty=true",
                                    cpu.icount
                                ));
                            }
                        }
                    }
                }
            }
            0xF2 if is_full && self.cfg.writable_flash => {
                if addr == 0xF21E {
                    self.f21e_writes.push(val);
                } else if !is_s && matches!(addr, 0xF20E | 0xF215 | 0xF21B) {
                    self.record_cold_reset_event(cpu, ColdResetEventKind::XdataWrite { addr, val });
                }
            }
            0xF5 if is_full => {
                // 0xF5CF[7]: SDRAM read-capture tap load pulse, 0xF5C0[0]: tap self-test,
                // 0xF500[0]: S-series SDRAM controller init trigger (self-clears on completion).
                if addr == 0xF5CF && (val & 0x80) != 0 {
                    self.eq_reset_pulses += 1;
                } else if is_s && addr == 0xF500 && (val & 0x01) != 0 {
                    cpu.x[0xF500] = val & !0x01;
                    handled = true;
                } else if addr == 0xF5C0 && (val & 0x01) != 0 {
                    let tap = cpu.x[0xF5C1] & 0x1F;
                    self.eq_sweep_taps.push(tap);
                    let pass = match &self.cfg.eq_pass_taps_210m {
                        Some(taps_210m)
                            if !is_s && cpu.x[0xD123] == 69 && (cpu.x[0xD124] & 0x07) == 3 =>
                        {
                            taps_210m.contains(&tap)
                        }
                        _ => self.eq_pass_taps.contains(&tap),
                    };
                    cpu.x[0xF5C0] = (val & !0x01) | u8::from(pass);
                    handled = true;
                }
            }
            0xF6 => {
                if is_full {
                    if addr == 0xF600 && (val & 0x01) != 0 {
                        self.f600_writes.push((
                            cpu.icount,
                            val,
                            cpu.x[0xF003],
                            cpu.x[0xF004],
                            cpu.x[0xF00B],
                            cpu.x[0xF00C],
                        ));
                    } else if addr == 0xF620 {
                        if (val & 0x01) != 0 {
                            self.m4_f620_strobes += 1;
                            if is_s {
                                self.f620_strobes += 1;
                            }
                        }
                        self.f620_writes.push((
                            cpu.icount,
                            val,
                            cpu.x[0xF003],
                            cpu.x[0xF004],
                            cpu.x[0xF00B],
                            cpu.x[0xF00C],
                        ));
                        if !is_s
                            && (val & 0x01) != 0
                            && !self.force_otg_stall
                            && (cpu.x[0xF003] & 0xFC) == 0xFC
                            && (cpu.x[0xF004] & 0x01) == 0x01
                            && (cpu.x[0xF00B] & 0xFC) == 0xFC
                            && (cpu.x[0xF00C] & 0x01) == 0x01
                        {
                            cpu.x[0xF620] = val & !0x01;
                            handled = true;
                        }
                    }
                }
                if !handled && addr == 0xF620 && (self.cfg.f620_self_clear || is_s) {
                    cpu.x[0xF620] = val & 0xFE;
                    handled = true;
                }
            }
            0xF7 if is_full && is_s => {
                if addr == 0xF720 {
                    self.s_iso_ctl_writes.push((cpu.icount, val));
                    if val == 0x89 {
                        self.sblk_fifo_dirty = true;
                    }
                } else if addr == 0xF72A {
                    self.s_iso_pkt_writes.push((cpu.icount, val));
                    if (val & 0x80) != 0 {
                        if cpu.x[0xF720] != 0x80 {
                            self.sblk_fifo_dirty = false;
                        } else if self.sblk_fifo_dirty {
                            self.dwc3_sblk_flush_violations += 1;
                            self.dwc3_violations.push(format!(
                                "ic={}: S REG_ISO_PKT_SIZE16=0x{val:02X} flush while REG_ISO_CTL==0x80 && sblk_fifo_dirty=true",
                                cpu.icount
                            ));
                        }
                    }
                }
            }
            0xF8 if is_full => {
                if addr == 0xF826 {
                    if val == 0 {
                        self.qtab_cur.clear();
                    }
                } else if addr == 0xF827 {
                    self.qtab_cur.push(val);
                    if self.qtab_cur.len() == 128 {
                        self.mjpeg_qtabs.push(std::mem::take(&mut self.qtab_cur));
                        self.mjpeg_qtab_ics.push(cpu.icount);
                    }
                } else if addr == 0xF820 {
                    self.mjpeg_ctrl_writes.push((cpu.icount, val));
                } else if (0xF800..=0xF803).contains(&addr) {
                    self.mjpeg_head_writes.push((cpu.icount, addr, val));
                }
            }
            0xF9 => {
                if is_full {
                    if (cpu.x[0xF062] & 0x80) == 0 {
                        self.record_error(format!(
                            "EDID write to 0x{addr:04X} while EDID_GATE 0xF062=0x{:02X} closed",
                            cpu.x[0xF062]
                        ));
                    }
                    self.edid_ram[usize::from(addr - 0xF900)] = val;
                    self.edid_writes.push((cpu.icount, addr, val));
                }
                cpu.x[usize::from(addr)] = 0x00;
                handled = true;
            }
            0xFB if is_full => {
                if addr <= 0xFB7F {
                    self.tx_writes.push((cpu.icount, addr, val));
                }
                if addr == 0xFB0B {
                    self.if_cur = Some((cpu.x[0xFB0A], cpu.x[0xFB09], val, Vec::new()));
                } else if addr == 0xFB0D {
                    if let Some((itype, ver, ilen, mut buf)) = self.if_cur.take() {
                        buf.push(val);
                        if buf.len() == usize::from(ilen) + 1 {
                            self.tx_infoframes.push((itype, ver, ilen, buf.clone()));
                            self.tx_last_if.insert(itype, (ver, ilen, buf));
                        } else {
                            self.if_cur = Some((itype, ver, ilen, buf));
                        }
                    }
                }
            }
            0xFC if is_full => {
                if addr == 0xFC01 && (val & 0x10) != 0 {
                    self.fc01_bit4_writes.push((cpu.icount, val));
                } else if addr == 0xFC10 {
                    self.fc10_writes += 1;
                    self.fc10_write_ics.push(cpu.icount);
                }
            }
            0xFD if is_full => {
                self.tx_writes.push((cpu.icount, addr, val));
                if addr == 0xFDE6 && val == 0x10 {
                    let reg = cpu.x[0xFDE1];
                    let val16 = u16::from_be_bytes([cpu.x[0xFDE2], cpu.x[0xFDE3]]);
                    self.serm_writes.push((cpu.icount, reg, val16));
                    self.serm_regs.insert(reg, val16);
                    cpu.x[0xFD1C] = 0x02;
                } else if addr == 0xFD20 {
                    if (val & 0x03) != 0 {
                        cpu.x[0xFD1C] &= !0x03;
                    }
                    if (val & 0x0C) != 0 {
                        cpu.x[0xFD17] &= !0x03;
                    }
                } else if addr == 0xFD84 && (val == 0x04 || val == 0x08) {
                    let slave = cpu.x[0xFD80];
                    let mut off = usize::from(cpu.x[0xFD81]);
                    if val == 0x08 {
                        if cpu.x[0xFD88] != 0x30 {
                            self.record_error(format!(
                                "bad DDC_SEG_POINTER 0x{:02X}",
                                cpu.x[0xFD88]
                            ));
                        }
                        off += 256 * usize::from(cpu.x[0xFD8A]);
                        self.ddc_seg_bursts += 1;
                    }
                    match &self.sink_edid {
                        Some(edid) if slave == 0x50 && off + 8 <= edid.len() => {
                            cpu.x[0xFDA0..0xFDA8].copy_from_slice(&edid[off..off + 8]);
                            cpu.x[0xFD17] = 0x02;
                            self.ddc_bursts += 1;
                        }
                        _ => {
                            cpu.x[0xFD17] = 0x01;
                            self.ddc_nacks += 1;
                        }
                    }
                }
            }
            0xFE if is_full && is_s => {
                if addr == 0xFE26 {
                    if val == 0 {
                        self.s_qtab_cur.clear();
                    }
                } else if addr == 0xFE27 {
                    self.s_qtab_cur.push(val);
                    if self.s_qtab_cur.len() == 128 {
                        self.s_mjpeg_qtabs
                            .push(std::mem::take(&mut self.s_qtab_cur));
                        self.s_mjpeg_qtab_ics.push(cpu.icount);
                    }
                } else if addr == 0xFE20 {
                    self.s_mjpeg_ctrl_writes.push((cpu.icount, val));
                } else if (0xFE00..=0xFE03).contains(&addr) {
                    self.s_mjpeg_head_writes.push((cpu.icount, addr, val));
                }
            }
            0xFF if is_full && matches!(addr, 0xFF11 | 0xFF12 | 0xFF13 | 0xFFFF) => {
                self.record_cold_reset_event(cpu, ColdResetEventKind::XdataWrite { addr, val });
                if !is_s
                    && addr == 0xFF11
                    && (val & 0x01) == 0
                    && cpu.cur_pc < 0xFB00
                    && self.v2_maskrom_remap_hazard.is_none()
                {
                    self.v2_maskrom_remap_hazard = Some(cpu.cur_pc);
                }
                if !is_s
                    && addr == 0xFFFF
                    && (val & 0x01) != 0
                    && self.v2_maskrom_remap_hazard.is_none()
                    && self.cold_reset_triggered.is_none()
                {
                    self.cold_reset_triggered = Some(cpu.icount);
                }
            }
            _ => {}
        }

        if !handled {
            cpu.x[usize::from(addr)] = val;
        }

        if is_full && (self.audit_bus || self.cfg.track_hdmi_bus_always) {
            match page {
                0xE0..=0xEF => {
                    let in_isr = !cpu.insvc.is_empty();
                    self.hdmi_bus_log.push((in_isr, BusOp::Write, addr, val));
                    if !in_isr
                        && self.out_stage_armed
                        && self.hold_out_op == Some(BusOp::Write)
                        && (addr & 3) == 1
                        && !self.evq.is_empty()
                    {
                        self.fire_out_stage_now(cpu, BusOp::Write, addr);
                    }
                }
                0xF0 if self.audit_bus && addr == 0xF0B0 => {
                    let in_isr = !cpu.insvc.is_empty();
                    self.f0b0_events
                        .push((cpu.icount, in_isr, BusOp::Write, val));
                }
                _ => {}
            }
        }
    }
}

impl Bus for ChipModel {
    #[inline]
    fn xread(&mut self, cpu: &mut C51, addr: u16) -> u8 {
        if addr < self.cfg.regbase {
            return cpu.x[usize::from(addr)];
        }
        self.xread_reg(cpu, addr)
    }

    #[inline]
    fn xwrite(&mut self, cpu: &mut C51, addr: u16, val: u8) {
        if let Some(ra) = self.cfg.reenum_flag_addr {
            if addr == ra {
                self.reenum_flag_writes.push(val);
            }
        }

        if addr < self.cfg.regbase {
            if self.has_xram_watch && self.cfg.watch_xram_addrs.contains(&addr) {
                self.xram_watch_log.push((cpu.icount, addr, val));
            }
            cpu.x[usize::from(addr)] = val;
            return;
        }
        self.xwrite_reg(cpu, addr, val);
    }

    #[inline]
    fn sfr_read(&mut self, cpu: &mut C51, a: u8) -> Option<u8> {
        if !self.has_pin_masks
            && self.codec_slave.is_none()
            && (a != 0xA0 || self.cfg.p2_pin_mask == 0xFF)
            && !(0xBC..=0xBF).contains(&a)
            && !(0xC9..=0xDE).contains(&a)
        {
            return Some(cpu.sfr[usize::from(a)]);
        }
        self.sfr_read_slow(cpu, a)
    }

    #[inline]
    fn sfr_write(&mut self, cpu: &mut C51, a: u8, v: u8) {
        if !self.cfg.track_sfr_writes
            && self.codec_slave.is_none()
            && !self.ea_seen
            && !self.osd_audit_active
            && !matches!(
                a,
                0x88 | 0xA0
                    | 0xA8
                    | 0xBC..=0xBF
                    | 0xC7..=0xCA
                    | 0xD1..=0xD4
                    | 0xD9..=0xDC
                    | 0xFA
                    | 0xFC..=0xFE
            )
        {
            return;
        }
        self.sfr_write_slow(cpu, a, v);
    }
}

impl ChipModel {
    fn t1_sync(&mut self, cpu: &C51) {
        if self.t1_was_running {
            let di = cpu.icount.saturating_sub(self.t1_last_ic);
            self.t1_accum = self.t1_accum.wrapping_add(di.saturating_mul(2));
        }
        self.t1_last_ic = cpu.icount;
    }

    fn t1_span_and_mhz(&self, cpu: &C51) -> (u64, u64) {
        let seed = u32::from_le_bytes([cpu.sfr[0xBC], cpu.sfr[0xBD], cpu.sfr[0xBE], cpu.sfr[0xBF]]);
        let span = u64::from(u32::MAX - seed) + 1;
        let mhz = if seed == 0xFD23_93FF { 48 } else { 24 };
        (span, mhz)
    }

    fn t1_live_u32(&mut self, cpu: &C51) -> u32 {
        self.t1_sync(cpu);
        let seed = u32::from_le_bytes([cpu.sfr[0xBC], cpu.sfr[0xBD], cpu.sfr[0xBE], cpu.sfr[0xBF]]);
        let (span, _) = self.t1_span_and_mhz(cpu);
        let rem = self.t1_accum % span;
        seed.wrapping_add(rem as u32)
    }

    fn sfr_read_slow(&mut self, cpu: &mut C51, a: u8) -> Option<u8> {
        let pin_mask = if self.cfg.pin_masks.is_empty() {
            if a == 0xA0 {
                self.cfg.p2_pin_mask
            } else {
                0xFF
            }
        } else if a == 0xA0 {
            self.cfg
                .pin_masks
                .get(&0xA0)
                .copied()
                .unwrap_or(self.cfg.p2_pin_mask)
        } else {
            self.cfg.pin_masks.get(&a).copied().unwrap_or(0xFF)
        };

        if a == 0x80 {
            self.p0_reads.push((cpu.icount, cpu.cur_pc));
        }
        if let Some(ref slave) = self.codec_slave {
            if a == 0x80 {
                if let Some(p0) = self.cfg.p0_val {
                    return Some(p0 & pin_mask);
                }
            }
            if a == 0xA0 {
                let (sda, scl) = slave.wire_lines(cpu.sfr[0xA0], cpu.sfr[0xB0]);
                let base = (cpu.sfr[0xA0] & !0x18) | (sda << 3) | (scl << 4);
                return Some(base & pin_mask);
            }
        }

        if self.cfg.level == ModelLevel::Model1 {
            return Some(cpu.sfr[usize::from(a)] & pin_mask);
        }

        let val: Option<u8> = match a {
            0xBC..=0xBF => {
                let v32 = self.t1_live_u32(cpu);
                Some(((v32 >> (8 * u32::from(a - 0xBC))) & 0xFF) as u8)
            }
            0xC9 => {
                if self.spi_cs != 0 {
                    self.record_cold_reset_event(cpu, ColdResetEventKind::SpimDataDrain);
                }
                Some(self.spi_rxq.pop_front().unwrap_or(0xFF))
            }
            0xD1..=0xD4 => {
                let ad = u16::from_le_bytes([cpu.sfr[0xD5], cpu.sfr[0xD6]]);
                let v32 = self.rega_read(ad);
                if a == 0xD1 {
                    self.wlog.push((cpu.icount, cpu.cur_pc, 'a', ad, v32));
                }
                let mut byte = ((v32 >> (8 * u32::from(a - 0xD1))) & 0xFF) as u8;
                if a == 0xD4
                    && self.csft
                    && ad == 0xC704
                    && matches!(
                        self.cfg.level,
                        ModelLevel::Model3 | ModelLevel::Model4 | ModelLevel::Full
                    )
                {
                    self.csft = false;
                    byte |= 0x40;
                }
                Some(byte)
            }
            0xD9..=0xDC => {
                if matches!(self.cfg.level, ModelLevel::Model4 | ModelLevel::Full) {
                    if a == 0xD9 {
                        let ad = u16::from_le_bytes([cpu.sfr[0xDD], cpu.sfr[0xDE]]);
                        let ad_u = usize::from(ad);
                        for k in 0..4 {
                            self.b_rd[k] = if ad_u + k < 65536 {
                                self.bm[ad_u + k]
                            } else {
                                0
                            };
                        }
                        self.wlog.push((
                            cpu.icount,
                            cpu.cur_pc,
                            'b',
                            ad,
                            u32::from_le_bytes(self.b_rd),
                        ));
                        let next = ad.wrapping_add(4);
                        cpu.sfr[0xDD] = (next & 0xFF) as u8;
                        cpu.sfr[0xDE] = (next >> 8) as u8;
                    }
                    Some(self.b_rd[usize::from(a - 0xD9)])
                } else {
                    let ad = u16::from_le_bytes([cpu.sfr[0xDD], cpu.sfr[0xDE]]);
                    let v32 = self.memb.get(&ad).copied().unwrap_or(0);
                    if a == 0xD9 {
                        self.wlog.push((cpu.icount, cpu.cur_pc, 'b', ad, v32));
                    }
                    let r = ((v32 >> (8 * u32::from(a - 0xD9))) & 0xFF) as u8;
                    if a == 0xDC {
                        let next = ad.wrapping_add(4);
                        cpu.sfr[0xDD] = (next & 0xFF) as u8;
                        cpu.sfr[0xDE] = (next >> 8) as u8;
                    }
                    Some(r)
                }
            }
            _ => None,
        };

        Some(val.unwrap_or(cpu.sfr[usize::from(a)]) & pin_mask)
    }

    fn sfr_write_slow(&mut self, cpu: &mut C51, a: u8, v: u8) {
        if self.cfg.track_sfr_writes {
            self.sfr_writes.push((cpu.icount, a, v));
            if a == 0xC9 {
                self.spim_data_writes.push((cpu.icount, v));
            }
        }

        match a {
            0x80 => {
                self.p0_writes.push((cpu.icount, cpu.cur_pc, v));
            }
            0x88 => {
                self.t1_sync(cpu);
                self.t1_was_running = (v & 0x40) != 0;
            }
            0xBC..=0xBF => {
                self.t1_accum = 0;
                self.t1_last_ic = cpu.icount;
            }
            0xFD if self.cfg.is_s_series => {
                // SFR 0xFD is read-only boot status (0x02) on V3 silicon.
                cpu.sfr[0xFD] = 0x02;
            }
            0xA8 => {
                let ea_now = (v & 0x80) != 0;
                if ea_now != self.last_ea_state {
                    self.last_ea_state = ea_now;
                    self.record_cold_reset_event(
                        cpu,
                        if ea_now {
                            ColdResetEventKind::EaEnabled
                        } else {
                            ColdResetEventKind::EaDisabled
                        },
                    );
                }
            }
            0xC7 | 0xCA | 0xFA | 0xFC | 0xFE => {
                self.record_cold_reset_event(cpu, ColdResetEventKind::SfrWrite { addr: a, val: v });
                if self.cfg.is_s_series
                    && a == 0xFE
                    && (v & 0x01) != 0
                    && self.cold_reset_triggered.is_none()
                {
                    self.cold_reset_triggered = Some(cpu.icount);
                }
            }
            0xA0 => {
                if self.ea_seen {
                    self.p2_writes_post_ea1.push((cpu.icount, cpu.cur_pc, v));
                }
                if self.osd_audit_active && ((self.osd_last_p2 ^ v) & !0x04) != 0 {
                    self.osd_bad_p2_writes
                        .push((cpu.icount, cpu.cur_pc, self.osd_last_p2, v));
                }
                self.osd_last_p2 = v;
            }
            _ => {}
        }

        if self.cfg.level != ModelLevel::Model1 {
            match a {
                0xA0 => {
                    let cs = (v >> 2) & 1;
                    if cs != self.spi_cs {
                        if cs != 0 && !self.spi_cmd.is_empty() {
                            if self.cfg.writable_flash {
                                self.commit_spi_frame();
                            }
                            let prefix_len = self.spi_cmd.len().min(5);
                            self.flash_log
                                .push((self.spi_cmd[..prefix_len].to_vec(), self.spi_cmd.len()));
                        }
                        self.spi_cmd.clear();
                        self.spi_rxq.clear();
                        self.spi_cs = cs;
                    }
                }
                0xC9 => {
                    let m = if self.spi_cs == 0 {
                        self.spi_miso(v)
                    } else {
                        0xFF
                    };
                    self.spi_rxq.push_back(m);
                }
                0xC8 => {
                    cpu.sfr[0xC8] = 0x80 | (v & 0x7F);
                }
                0xD1..=0xD4 => {
                    self.a_wr[usize::from(a - 0xD1)] = v;
                    if a == 0xD4 {
                        let ad = u16::from_le_bytes([cpu.sfr[0xD5], cpu.sfr[0xD6]]);
                        let val = u32::from_le_bytes(self.a_wr);
                        self.wlog.push((cpu.icount, cpu.cur_pc, 'A', ad, val));
                        self.rega_write(cpu, ad, val);
                    }
                }
                0xD9..=0xDC => {
                    self.b_wr[usize::from(a - 0xD9)] = v;
                    if a == 0xDC {
                        let ad = u16::from_le_bytes([cpu.sfr[0xDD], cpu.sfr[0xDE]]);
                        let val = u32::from_le_bytes(self.b_wr);
                        if matches!(self.cfg.level, ModelLevel::Model4 | ModelLevel::Full) {
                            let ad_u = usize::from(ad);
                            for k in 0..4 {
                                if ad_u + k < 65536 {
                                    self.bm[ad_u + k] = self.b_wr[k];
                                }
                            }
                        } else {
                            self.memb.insert(ad, val);
                        }
                        self.wlog.push((cpu.icount, cpu.cur_pc, 'B', ad, val));
                        let next = ad.wrapping_add(4);
                        cpu.sfr[0xDD] = (next & 0xFF) as u8;
                        cpu.sfr[0xDE] = (next >> 8) as u8;
                    }
                }
                _ => {}
            }
        }

        if a == 0xA0 || a == 0xB0 {
            if let Some(ref mut slave) = self.codec_slave {
                slave.on_bus_update(cpu.sfr[0xA0], cpu.sfr[0xB0], cpu.x[0xF01F], cpu.icount);
            }
        }
    }
}

impl ChipModel {
    pub fn has_active_transfer(&self) -> bool {
        self.cur.is_some()
    }

    pub fn allow_poll(&self, _pc: u16, _addr: u16) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spi_frame(m: &mut ChipModel, cpu: &mut C51, bytes: &[u8]) -> Vec<u8> {
        m.sfr_write(cpu, 0xA0, 0xFB); // CS low (P2.2=0)
        let mut rx = Vec::with_capacity(bytes.len());
        for &b in bytes {
            m.sfr_write(cpu, 0xC9, b);
            rx.push(m.sfr_read(cpu, 0xC9).unwrap());
        }
        m.sfr_write(cpu, 0xA0, 0xFF); // CS high
        rx
    }

    #[test]
    fn writable_spi_nor_enforces_wel_and_mask_and_sector_erase() {
        let mut cpu = C51::new(&[0x00]);
        let mut cfg = ChipModelConfig::v2(4);
        cfg.writable_flash = true;
        let flash = vec![0xFFu8; 0x2000];
        let mut m = ChipModel::new(&mut cpu, cfg, flash, Vec::new());

        let id = spi_frame(&mut m, &mut cpu, &[0x9F, 0, 0, 0]);
        assert_eq!(&id[1..4], &JEDEC_1M);

        spi_frame(&mut m, &mut cpu, &[0x06]);
        spi_frame(&mut m, &mut cpu, &[0x02, 0x00, 0x10, 0x00, 0xAA, 0x55]);
        assert_eq!(m.pp_count, 1);
        assert_eq!(&m.flash[0x1000..0x1002], &[0xAA, 0x55]);

        assert_eq!(spi_frame(&mut m, &mut cpu, &[0x05, 0x00])[1] & 1, 1);
        assert_eq!(spi_frame(&mut m, &mut cpu, &[0x05, 0x00])[1] & 1, 1);
        assert_eq!(spi_frame(&mut m, &mut cpu, &[0x05, 0x00])[1] & 1, 0);

        spi_frame(&mut m, &mut cpu, &[0x06]);
        spi_frame(&mut m, &mut cpu, &[0x02, 0x00, 0x10, 0x00, 0x0F, 0xF0]);
        assert_eq!(&m.flash[0x1000..0x1002], &[0x0A, 0x50]);

        for _ in 0..3 {
            spi_frame(&mut m, &mut cpu, &[0x05, 0x00]);
        }
        spi_frame(&mut m, &mut cpu, &[0x06]);
        spi_frame(&mut m, &mut cpu, &[0x20, 0x00, 0x10, 0x00]);
        assert_eq!(m.se_count, 1);
        assert_eq!(&m.flash[0x1000..0x1002], &[0xFF, 0xFF]);
    }

    #[test]
    fn v3_cold_reset_sfrs_and_event_log_record_sequence() {
        let mut cpu = C51::new(&[0x00]);
        let mut cfg = ChipModelConfig::v3(4);
        cfg.writable_flash = true;
        cfg.track_sfr_writes = true;
        let mut m = ChipModel::new(&mut cpu, cfg, vec![0xFFu8; 0x100], Vec::new());

        assert_eq!(cpu.sfr[0xFA], 0x01);
        assert_eq!(cpu.sfr[0xFC], 0x00);
        assert_eq!(cpu.sfr[0xFD], 0x02);
        assert_eq!(cpu.sfr[0xFE], 0x00);

        cpu.sfr[0xFD] = 0x55;
        m.sfr_write(&mut cpu, 0xFD, 0x55);
        assert_eq!(cpu.sfr[0xFD], 0x02);

        cpu.sfr[0xA8] = 0x80;
        m.sfr_write(&mut cpu, 0xA8, 0x80);
        m.rega_write(&mut cpu, 0xC704, 0x8000_0000);
        m.rega_write(&mut cpu, 0xC704, 0x0000_0000);
        cpu.sfr[0xA8] = 0x00;
        m.sfr_write(&mut cpu, 0xA8, 0x00);
        m.xwrite(&mut cpu, 0xF01F, 0x10);
        m.sfr_write(&mut cpu, 0xFC, 0x00);
        m.sfr_write(&mut cpu, 0xFA, 0x00);
        assert!(m.cold_reset_triggered.is_none());
        m.sfr_write(&mut cpu, 0xFE, 0x01);
        assert!(m.cold_reset_triggered.is_some());

        let kinds: Vec<_> = m.cold_reset_events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ColdResetEventKind::EaEnabled,
                ColdResetEventKind::Dwc3Disconnect,
                ColdResetEventKind::EaDisabled,
                ColdResetEventKind::PinMux(0x10),
                ColdResetEventKind::SfrWrite {
                    addr: 0xFC,
                    val: 0x00
                },
                ColdResetEventKind::SfrWrite {
                    addr: 0xFA,
                    val: 0x00
                },
                ColdResetEventKind::SfrWrite {
                    addr: 0xFE,
                    val: 0x01
                },
            ]
        );
        assert!(!m.cold_reset_events.last().unwrap().ea);
        assert_eq!(m.cold_reset_events.last().unwrap().pin_mux & 0x10, 0x10);
    }

    #[test]
    fn v2_cold_reset_xdata_and_spi_drain_event_log_record_sequence() {
        let mut cpu = C51::new(&[0x00]);
        let mut cfg = ChipModelConfig::v2(4);
        cfg.writable_flash = true;
        cfg.track_sfr_writes = true;
        let mut m = ChipModel::new(&mut cpu, cfg, vec![0xFFu8; 0x100], Vec::new());

        cpu.sfr[0xA8] = 0x80;
        m.sfr_write(&mut cpu, 0xA8, 0x80);
        cpu.sfr[0xA8] = 0x00;
        m.sfr_write(&mut cpu, 0xA8, 0x00);
        m.rega_write(&mut cpu, 0xC704, 0x8000_0000);
        m.rega_write(&mut cpu, 0xC704, 0x0000_0000);
        m.xwrite(&mut cpu, 0xF01F, 0x10);
        m.sfr_write(&mut cpu, 0xA0, 0xFF);
        m.sfr_write(&mut cpu, 0xCA, 0x00);
        m.sfr_write(&mut cpu, 0xC7, 0x90);
        m.sfr_write(&mut cpu, 0xC7, 0xD0);
        for _ in 0..4 {
            let _ = m.sfr_read(&mut cpu, 0xC9);
        }
        m.xwrite(&mut cpu, 0xD110, 0x10);
        m.xwrite(&mut cpu, 0xF005, 0x18);
        m.xwrite(&mut cpu, 0xF00E, 0x00);
        m.xwrite(&mut cpu, 0xF028, 0x1F);
        m.xwrite(&mut cpu, 0xF027, 0x00);
        m.xwrite(&mut cpu, 0xF026, 0x00);
        m.xwrite(&mut cpu, 0xF215, 0x00);
        m.xwrite(&mut cpu, 0xF21B, 0x00);
        m.xwrite(&mut cpu, 0xF20E, 0x18);
        m.xwrite(&mut cpu, 0xF00B, 0xFC);
        cpu.cur_pc = 0xFBE9;
        m.xwrite(&mut cpu, 0xFF13, 0x00);
        cpu.cur_pc = 0xFBF4;
        m.xwrite(&mut cpu, 0xFF12, 0x00);
        cpu.cur_pc = 0xFBF7;
        m.xwrite(&mut cpu, 0xFF11, 0x00);
        assert!(m.v2_maskrom_remap_hazard.is_none());
        assert!(m.cold_reset_triggered.is_none());
        cpu.cur_pc = 0xFBFC;
        m.xwrite(&mut cpu, 0xFFFF, 0x01);
        assert!(m.cold_reset_triggered.is_some());

        let kinds: Vec<_> = m.cold_reset_events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ColdResetEventKind::EaEnabled,
                ColdResetEventKind::EaDisabled,
                ColdResetEventKind::Dwc3Disconnect,
                ColdResetEventKind::PinMux(0x10),
                ColdResetEventKind::SfrWrite {
                    addr: 0xCA,
                    val: 0x00,
                },
                ColdResetEventKind::SfrWrite {
                    addr: 0xC7,
                    val: 0x90,
                },
                ColdResetEventKind::SfrWrite {
                    addr: 0xC7,
                    val: 0xD0,
                },
                ColdResetEventKind::SpimDataDrain,
                ColdResetEventKind::SpimDataDrain,
                ColdResetEventKind::SpimDataDrain,
                ColdResetEventKind::SpimDataDrain,
                ColdResetEventKind::XdataWrite {
                    addr: 0xD110,
                    val: 0x10,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF005,
                    val: 0x18,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF00E,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF028,
                    val: 0x1F,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF027,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF026,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF215,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF21B,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF20E,
                    val: 0x18,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xF00B,
                    val: 0xFC,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xFF13,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xFF12,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xFF11,
                    val: 0x00,
                },
                ColdResetEventKind::XdataWrite {
                    addr: 0xFFFF,
                    val: 0x01,
                },
            ]
        );
        assert!(!m.cold_reset_events.last().unwrap().ea);

        // Clearing 0xFF11 below 0xFB00 remaps V2 Mask ROM over the PC before 0xFFFF=1 fetches.
        let mut cpu_bad = C51::new(&[0x00]);
        let mut cfg_bad = ChipModelConfig::v2(4);
        cfg_bad.writable_flash = true;
        let mut m_bad = ChipModel::new(&mut cpu_bad, cfg_bad, vec![0xFFu8; 0x100], Vec::new());
        cpu_bad.cur_pc = 0xDA85;
        m_bad.xwrite(&mut cpu_bad, 0xFF11, 0x00);
        cpu_bad.cur_pc = 0xDA8C;
        m_bad.xwrite(&mut cpu_bad, 0xFFFF, 0x01);
        assert_eq!(m_bad.v2_maskrom_remap_hazard, Some(0xDA85));
        assert!(m_bad.cold_reset_triggered.is_none());
    }

    #[test]
    fn jedec_id_override_and_power_cut_hooks() {
        let mut cpu = C51::new(&[0x00]);
        let mut cfg = ChipModelConfig::v2(4);
        cfg.writable_flash = true;
        let flash = vec![0xFFu8; 0x3000];
        let mut m = ChipModel::new(&mut cpu, cfg, flash, Vec::new());

        // Custom 64 KiB JEDEC ID override.
        m.jedec_id = Some([0xEF, 0x40, 0x10]);
        let id = spi_frame(&mut m, &mut cpu, &[0x9F, 0, 0, 0]);
        assert_eq!(&id[1..4], &[0xEF, 0x40, 0x10]);

        // Program a 32-byte record normally at 0x0000.
        let rec = [0x4Eu8, 0x56, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00];
        let mut cmd = vec![0x02, 0x00, 0x00, 0x00];
        cmd.extend_from_slice(&rec);
        cmd.extend(std::iter::repeat_n(0x11, 24));
        spi_frame(&mut m, &mut cpu, &[0x06]);
        spi_frame(&mut m, &mut cpu, &cmd);
        assert_eq!(m.pp_count, 1);
        assert!(!m.power_cut_triggered);

        // Power cut on 1st 0x02 after arming: partial/corrupt prefix only.
        m.power_cut_on_spi_op = Some((0x02, 1));
        let mut cmd2 = vec![0x02, 0x00, 0x00, 0x20];
        cmd2.extend(std::iter::repeat_n(0xAA, 32));
        spi_frame(&mut m, &mut cpu, &[0x06]);
        spi_frame(&mut m, &mut cpu, &cmd2);
        assert!(m.power_cut_triggered);
        assert_eq!(m.pp_count, 1);
        assert_eq!(&m.flash[0x20..0x2F], &[0xAA; 15]);
        assert_eq!(m.flash[0x2F], 0xAA & 0x5A);
        assert_eq!(&m.flash[0x30..0x40], &[0xFF; 16]);

        // Power cut on 1st 0x20 sector erase: partial erase + non-0xFF garbage.
        m.power_cut_triggered = false;
        m.power_cut_op_hits = 0;
        m.power_cut_on_spi_op = Some((0x20, 1));
        m.flash[0x1000..0x2000].fill(0x33);
        spi_frame(&mut m, &mut cpu, &[0x06]);
        spi_frame(&mut m, &mut cpu, &[0x20, 0x00, 0x10, 0x00]);
        assert!(m.power_cut_triggered);
        assert_eq!(m.se_count, 0);
        assert!(m.flash[0x1000..0x1400].iter().all(|&b| b == 0xFF));
        assert!(m.flash[0x1400..0x1800].iter().any(|&b| b != 0xFF));
        assert!(m.flash[0x1800..0x2000].iter().all(|&b| b == 0x33));
        // Sector 2 untouched.
        assert!(m.flash[0x2000..0x3000].iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn cached_dwc3_registers_stay_synced_with_rega() {
        let mut cpu = C51::new(&[0x00]);
        let mut cfg = ChipModelConfig::v3(4);
        cfg.writable_flash = true;
        let mut m = ChipModel::new(&mut cpu, cfg, vec![0xFFu8; 0x100], Vec::new());

        assert_eq!(m.rega_c70c_dsts, m.rega.get(&0xC70C).copied().unwrap_or(0));
        m.deliver_events_now(&cpu, &[0x101, 0x201], 100);
        assert_eq!(m.rega_c40c_gevntcount, 8);
        assert_eq!(m.rega.get(&0xC40C).copied(), Some(8));

        m.rega_write(&mut cpu, 0xC40C, 4);
        assert_eq!(m.rega_c40c_gevntcount, 4);
        assert_eq!(m.rega.get(&0xC40C).copied(), Some(4));

        m.rega_write(&mut cpu, 0xC704, 0x8000_0000);
        assert_eq!(m.rega_c704_dctl, 0x8000_0000);
        assert_eq!(m.rega.get(&0xC704).copied(), Some(0x8000_0000));

        m.rega_write(&mut cpu, 0xC720, 0x0000_00AB);
        assert_eq!(m.rega_c720_dalepena, 0x0000_00AB);
        assert_eq!(m.rega.get(&0xC720).copied(), Some(0x0000_00AB));

        m.rega_write(&mut cpu, 0xC704, 0x0000_0000);
        assert_eq!(m.rega_c70c_dsts, m.rega.get(&0xC70C).copied().unwrap_or(0));
        assert_ne!(m.rega_c70c_dsts & (1 << 22), 0);
    }

    #[test]
    fn fast_tick_skip_wakes_on_dctl_gevntcount_and_wait_cond() {
        let mut cpu = C51::new(&[0x00]);
        let cfg = ChipModelConfig::v3(4);
        let script = vec![
            HostStep::control_in("dev", [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 18, 0]),
            HostStep::hdmi_wait_cond(
                "flag_set",
                WaitCond::new(|c, _m| c.x[0x1F00] == 0x42),
                5_000,
            ),
        ];
        let mut m = ChipModel::new(&mut cpu, cfg, vec![0xFFu8; 0x100], script);

        // Before DCTL.RUN (bit 31), tick() fast-skips until u64::MAX without starting enumeration.
        assert_eq!(m.fast_until, u64::MAX);
        m.tick(&mut cpu);
        assert!(!m.started);

        // Setting DCTL.RUN invalidates fast_until so next tick() starts USB event delivery.
        m.rega_write(&mut cpu, 0xC704, 0x8000_0000);
        assert_eq!(m.fast_until, 0);
        m.tick(&mut cpu);
        assert!(m.started);
        assert!(m.fast_until > cpu.icount);

        // Delivering an event sets IE0 (TCON bit 1) on tick(), and draining C40C clears it.
        m.deliver_events_now(&cpu, &[0x101], 1000);
        m.tick(&mut cpu);
        assert_ne!(cpu.sfr[0x88] & 0x02, 0);
        m.rega_write(&mut cpu, 0xC40C, 4);
        m.tick(&mut cpu);
        assert_eq!(cpu.sfr[0x88] & 0x02, 0);

        // Armed WaitCond disables fast-skip and resolves as soon as XRAM changes.
        m.wait_cond = Some((
            "flag_set".into(),
            WaitCond::new(|c, _m| c.x[0x1F00] == 0x42),
        ));
        m.wait_deadline = Some(cpu.icount + 5_000);
        m.recompute_fast_until();
        assert_eq!(m.fast_until, 0);
        m.tick(&mut cpu);
        assert!(m.wait_cond.is_some());
        cpu.x[0x1F00] = 0x42;
        m.tick(&mut cpu);
        assert!(m.wait_cond.is_none());
        assert!(m.error.is_none());
    }

    #[test]
    fn t1_counter_runs_only_with_tr1_and_wraps_seed() {
        let mut cpu = C51::new(&[0x00]);
        let cfg = ChipModelConfig::v2(4);
        let mut m = ChipModel::new(&mut cpu, cfg, vec![0xFFu8; 0x100], Vec::new());

        // Write 24 MHz 1-second reload seed (0xFE91C9FF) with TR1 stopped.
        let seed: u32 = 0xFE91_C9FF;
        for (i, b) in seed.to_le_bytes().into_iter().enumerate() {
            let a = 0xBC + i as u8;
            cpu.sfr[usize::from(a)] = b;
            m.sfr_write(&mut cpu, a, b);
        }
        cpu.icount = 5_000;
        let r0 = u32::from_le_bytes([
            m.sfr_read(&mut cpu, 0xBC).unwrap(),
            m.sfr_read(&mut cpu, 0xBD).unwrap(),
            m.sfr_read(&mut cpu, 0xBE).unwrap(),
            m.sfr_read(&mut cpu, 0xBF).unwrap(),
        ]);
        assert_eq!(r0, seed);

        // Start TR1 (TCON bit 6) and advance icount.
        cpu.sfr[0x88] = 0x40;
        m.sfr_write(&mut cpu, 0x88, 0x40);
        cpu.icount = 6_000;
        let r1 = u32::from_le_bytes([
            m.sfr_read(&mut cpu, 0xBC).unwrap(),
            m.sfr_read(&mut cpu, 0xBD).unwrap(),
            m.sfr_read(&mut cpu, 0xBE).unwrap(),
            m.sfr_read(&mut cpu, 0xBF).unwrap(),
        ]);
        assert_eq!(r1, seed + 2_000);
        // Raw seed in cpu.sfr stays preserved for boot-state checks.
        assert_eq!(
            u32::from_le_bytes([cpu.sfr[0xBC], cpu.sfr[0xBD], cpu.sfr[0xBE], cpu.sfr[0xBF]]),
            seed
        );

        // Wrap around 0xFFFFFFFF -> 0xFE91C9FF after 24,000,001 ticks (12,000,000.5 insns).
        cpu.icount = 5_000 + 12_000_000;
        let r_max = u32::from_le_bytes([
            m.sfr_read(&mut cpu, 0xBC).unwrap(),
            m.sfr_read(&mut cpu, 0xBD).unwrap(),
            m.sfr_read(&mut cpu, 0xBE).unwrap(),
            m.sfr_read(&mut cpu, 0xBF).unwrap(),
        ]);
        assert_eq!(r_max, 0xFFFF_FFFF);

        cpu.icount = 5_000 + 12_000_001;
        let r_wrap = u32::from_le_bytes([
            m.sfr_read(&mut cpu, 0xBC).unwrap(),
            m.sfr_read(&mut cpu, 0xBD).unwrap(),
            m.sfr_read(&mut cpu, 0xBE).unwrap(),
            m.sfr_read(&mut cpu, 0xBF).unwrap(),
        ]);
        assert_eq!(r_wrap, seed + 1);
    }
}
