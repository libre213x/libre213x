// SPDX-License-Identifier: GPL-2.0-only
// MS213x HID wire protocol constants, framing rules, encoders, decoders,
// safety validators, and 48-byte MSCF configuration schema.

export const MACROSILICON_VID = 0x345F;
export const MACROSILICON_ROM_VID = 0x534D;

export const PAYLOAD_LEN = 8;
export const BULK_REPORT_ID = 0x03;
export const BULK_REPORT2_ID = 0x02;
export const BULK_REPORT2_PAYLOAD_LEN = 63;
export const BULK_CHUNK_MAX = 4095;
export const BULK_REPORT3_PAYLOAD_LEN_4095 = 4095;
export const BULK_REPORT3_PAYLOAD_LEN_4096 = 4096;
export const FLASH_BURST_MAX = 4096;
export const SECTOR_SIZE = 4096;

// Chip family identifiers
export const ChipFamily = Object.freeze({
  V1: 'v1',
  V2: 'v2',
  V3: 'v3',
});

// HID Feature Report framing modes
export const Framing = Object.freeze({
  UNNUMBERED_REPORT0: 'unnumbered-report-0',
  NUMBERED_REPORT1: 'numbered-report-1',
});

export function framingReportId(framing) {
  if (framing === Framing.UNNUMBERED_REPORT0) return 0x00;
  if (framing === Framing.NUMBERED_REPORT1) return 0x01;
  throw new Error(`Unknown framing: ${framing}`);
}

// Read-only + open-config opcodes
export const OP_OPEN_CFG = 0xA0;
export const OP_READ_DATA = 0xB5;
export const OP_READ_SFR = 0xC5;
export const OP_BULK_FLASH_ARM = 0xE7;
export const OP_FLASH_SIZE = 0xF4;
export const OP_READ_FLASH_8 = 0xF5;
export const OP_READ_FLASH_BURST = 0xF7;
export const OP_ERASE_PENDING_GET = 0xFD;

// Type-isolated flash and setup opcodes
export const OP_WRITE_FLASH_4 = 0x34;
export const OP_WRITE_DATA = 0xB6;
export const OP_WRITE_SFR = 0xC6;
export const OP_WRITE_FLASH_1 = 0xF6;
export const OP_ERASE_SECTOR = 0xFB;
export const OP_HID_ONLY_SET = 0xFC;

// Permanently banned chip-erase opcodes; always use 4 KiB sector erase (0xFB)
export const OP_ERASE_CHIP = 0xFE;
export const OP_ERASE_DEFER = 0xFF;

// Atomic Mask ROM cold reset magic (V2/V3 recovery mode only)
export const COLD_RESET_MAGIC = Object.freeze([0xFC, 0x5A, 0xA5, 0x3C]);

// Open-firmware 0xA0 subcommands
export const OPEN_CFG_SUB_GET_INFO = 0x00;
export const OPEN_CFG_SUB_GET_LIVE = 0x01;
export const OPEN_CFG_SUB_GET_DEFAULT = 0x02;
export const OPEN_CFG_SUB_SET_KEY = 0x03;
export const OPEN_CFG_SUB_RESET_RAM = 0x04;
export const OPEN_CFG_SUB_EDID_CMD = 0x05;
export const OPEN_CFG_SUB_GET_INFO2 = 0x06;
export const OPEN_CFG_SUB_MIXER_GET = 0x07;
export const OPEN_CFG_SUB_MIXER_SET = 0x08;
export const OPEN_CFG_SUB_TESTGEN = 0x09;
export const OPEN_CFG_SUB_OSD_CMD = 0x0A;
export const OPEN_CFG_SUB_NVS_CMD = 0x0B;
export const OPEN_CFG_SUB_TX_CTRL = 0x0C;
export const OPEN_CFG_ACK_MASK = 0x80;

// XDATA and SFR register addresses
export const REG_CHIP_ID_213X = 0xFF00;
export const REG_CHIP_ID_2109 = 0xF800;
export const INFO_BLOCK_ADDR = 0x1FC0;
export const INFO_BLOCK_LEN = 64;
export const XRAM_TELEMETRY_BASE = 0x1F20;
export const XRAM_TELEMETRY_LEN = 32;
export const XRAM_TELEMETRY_EXT_BASE = 0x1F40;
export const XRAM_TELEMETRY_EXT_LEN = 32;
export const XRAM_EDID_SHADOW = 0x2000;
export const XRAM_EDID_STAGE = 0x2100;
export const XRAM_EDID_STAGE_LEN = 256;
export const EDID_XDATA_SCAN_START = 0x2000;
export const EDID_XDATA_SCAN_END = 0x2900;
export const REG_EDID_RAM = 0xF900;
export const EDID_GATE_OPEN_BIT = 0x80;
export const REG_PIN_MUX = 0xF01F;
export const PIN_MUX_SPI_BIT = 0x10;
export const PIN_MUX_ALT_BIT = 0x80;
export const REG_EDID_GATE = 0xF062;
export const SFR_P2 = 0xA0;
export const SFR_P3 = 0xB0;
export const SPI_OUT_GPIOS = 0x1C;
export const SPI_IN_GPIOS = 0x20;
export const SFR_SPIM_CFG = 0xC7;
export const SFR_SPIM_CMD = 0xC8;
export const SFR_SPIM_CTRL = 0xCA;
export const SPIM_CFG_ENABLE_MASK = 0xD0;
export const SPIM_CTRL_BURST_MASK = 0xC0;
export const SPIM_CMD_NEXT = 0xC0;

// MSCF schema constants
export const MSCF_MAGIC = Object.freeze([0x4D, 0x53, 0x43, 0x46]); // "MSCF"
export const MSCF_SCHEMA_VER = 1;
export const MSCF_BLOB_LEN = 48;
export const MSCF_POLICY_OFFSET = 22;
export const MSCF_BODY_LEN = 24;
export const MSCF_EDID_LEN = 256;

// Runtime EDID HPD low hold limits (ms and 10 ms firmware ticks)
export const EDID_HPD_HOLD_DEFAULT_MS = 300;
export const EDID_HPD_HOLD_MIN_MS = 100;
export const EDID_HPD_HOLD_MAX_MS = 1000;
export const EDID_HPD_HOLD_DEFAULT_TICKS = 30;
export const EDID_HPD_HOLD_MIN_TICKS = 10;
export const EDID_HPD_HOLD_MAX_TICKS = 100;

export const TESTGEN_FLAG_FORCE = 0x01;
export const OSD_LIVE_RAW_MAX = 10010;

export const TARGET_MS2130 = 0x30;
export const TARGET_MS2131 = 0x31;
export const TARGET_MS2130S = 0x32;
export const TARGET_MS2131S = 0x33;

export const CAP_HDMI_TX = 0x01;
export const CAP_SPDIF_OUT = 0x02;
export const CAP_EXT_CODEC = 0x04;
export const CAP_UVC_XU = 0x08;
export const CAP_FLASH_SAVE = 0x10;
export const CAP_S_SERIES = 0x20;
export const CAP_OSD = 0x40;
export const CAP_ASPECT_MODE = 0x80;

export const CAP2_COLD_RESET = 0x01;
export const CAP2_AUDIO_MIXER = 0x02;
export const CAP2_UAC_OUT = 0x04;
export const CAP2_TESTGEN = 0x08;
export const CAP2_LIVE_OSD = 0x10;
export const CAP2_TX_CTRL = 0x20;

export const NVS_FLAG_HAS_SAVED = 0x01;
export const NVS_FLAG_FLASH_OK = 0x02;
export const NVS_FLAG_ACTIVE_SEC = 0x04;
export const NVS_FLAG_MIXER_SAVED = 0x08;
export const NVS_FLAG_TX_SAVED = 0x10;

export const TxAct = Object.freeze({
  GET: 0,
  SET_PARAM: 1,
  SET_BLANK: 2,
});

export const TxParam = Object.freeze({
  TX_BLANK_EN: 0,
  BLANK_OPTS: 1,
  AVMUTE: 2,
  OUT_MODE: 3,
  HDR_MODE: 4,
  VSIF_MODE: 5,
  AUD_SRC: 6,
  AUD_VOL: 7,
  AUD_FLAGS: 8,
  AUTO_AVMUTE: 9,
  CAP_PATTERN: 10,
  CAP_BLANK_EN: 11,
  RESET: 0xFF,
});

export const TX_CAP_PAT_DEF_HW = 0x04;
export const TX_CAP_PAT_BLACK_HW = 0x11;
export const TX_CAP_PAT_MAX = 0x11;
export const TX_BLANK_OPT_MUTE_AUD = 0x01;
export const TX_BLANK_OPT_GCP_AVMUTE = 0x02;
export const TX_BLANK_OPT_P21_BTN = 0x04;
export const TX_AUD_F_MUTE = 0x01;
export const TX_AUD_F_LR_SWAP = 0x02;

export const TX_OUT_MODES = Object.freeze(['auto', 'rgb', 'dvi', 'hdmi_rgb']);
export const TX_HDR_MODES = Object.freeze(['auto', 'strip']);
export const TX_VSIF_MODES = Object.freeze(['auto', 'passthrough', 'strip']);
export const TX_AUD_SRCS = Object.freeze(['hdmi', 'mic', 'line', 'i2s2']);

export const TX_CAP_PATTERNS = Object.freeze([
  { value: 0x11, name: 'black', label: 'Solid Black (0x11)' },
  { value: 0x08, name: 'colorbar', label: 'Color Bars 8-Color (0x08)' },
  { value: 0x01, name: 'blue', label: 'Solid Blue (0x01)' },
  { value: 0x02, name: 'green', label: 'Solid Green (0x02)' },
  { value: 0x03, name: 'red', label: 'Solid Red (0x03)' },
  { value: 0x04, name: 'white', label: 'Solid White (0x04 - Default)' },
  { value: 0x05, name: 'grid', label: 'Grid (0x05)' },
  { value: 0x06, name: 'hgrad', label: 'H-Gradient (0x06)' },
  { value: 0x07, name: 'vgrad', label: 'V-Gradient (0x07)' },
  { value: 0x09, name: 'hramp', label: 'H-Gray Ramp (0x09)' },
  { value: 0x0A, name: 'vramp', label: 'V-Gray Ramp (0x0A)' },
  { value: 0x0B, name: 'graybars', label: 'Grayscale Bars (0x0B)' },
  { value: 0x0C, name: 'rgbw', label: 'RGBW Ramps (0x0C)' },
  { value: 0x0D, name: 'stripes', label: 'Vertical Stripes (0x0D)' },
  { value: 0x0E, name: 'redramp', label: 'Red Ramp (0x0E)' },
  { value: 0x0F, name: 'greenramp', label: 'Green Ramp (0x0F)' },
  { value: 0x10, name: 'blueramp', label: 'Blue Ramp (0x10)' },
  { value: 0x00, name: 'black0', label: 'Solid Black Alt (0x00)' },
]);

export function capPatternName(hwPat) {
  const entry = TX_CAP_PATTERNS.find((p) => p.value === hwPat);
  return entry ? entry.name : 'unknown';
}

export function matchingCapPatternForRgb(rgb) {
  let r;
  let g;
  let b;
  if (typeof rgb === 'string') {
    const m = /^#?([0-9a-f]{6})$/i.exec(rgb.trim());
    if (!m) return null;
    const n = parseInt(m[1], 16);
    r = (n >> 16) & 0xFF;
    g = (n >> 8) & 0xFF;
    b = n & 0xFF;
  } else if (rgb && typeof rgb.length === 'number' && rgb.length >= 3) {
    r = rgb[0] & 0xFF;
    g = rgb[1] & 0xFF;
    b = rgb[2] & 0xFF;
  } else {
    return null;
  }
  if (r === 0xFF && g === 0xFF && b === 0xFF) return TX_CAP_PAT_DEF_HW;
  if (r === 0x00 && g === 0x00 && b === 0x00) return TX_CAP_PAT_BLACK_HW;
  if (r === 0x00 && g === 0x00 && b === 0xFF) return 0x01;
  if (r === 0x00 && g === 0xFF && b === 0x00) return 0x02;
  if (r === 0xFF && g === 0x00 && b === 0x00) return 0x03;
  return null;
}

export function validateTxParamValue(paramId, val) {
  if (!Number.isInteger(paramId) || !Number.isInteger(val) || val < 0 || val > 255) {
    throw new Error(`Invalid TX param/value: param=${paramId}, val=${val}`);
  }
  if (paramId === TxParam.RESET) {
    if (val !== 0) throw new Error(`TX RESET value must be 0 (got ${val})`);
    return;
  }
  const maxMap = {
    [TxParam.TX_BLANK_EN]: 1,
    [TxParam.BLANK_OPTS]: 7,
    [TxParam.AVMUTE]: 1,
    [TxParam.OUT_MODE]: 3,
    [TxParam.HDR_MODE]: 1,
    [TxParam.VSIF_MODE]: 2,
    [TxParam.AUD_SRC]: 3,
    [TxParam.AUD_VOL]: 255,
    [TxParam.AUD_FLAGS]: 3,
    [TxParam.AUTO_AVMUTE]: 1,
    [TxParam.CAP_PATTERN]: TX_CAP_PAT_MAX,
    [TxParam.CAP_BLANK_EN]: 1,
  };
  if (!(paramId in maxMap)) {
    throw new Error(`Unknown TX param_id: 0x${toHex(paramId, 2)}`);
  }
  if (val > maxMap[paramId]) {
    throw new Error(`TX param ${paramId} value ${val} out of range (0..=${maxMap[paramId]})`);
  }
}

export const NvsAction = Object.freeze({
  STATUS: 0,
  SAVE: 1,
  RESET: 2,
});

export const NVS_STATE_NAMES = Object.freeze({
  0: 'idle',
  1: 'pending',
  2: 'busy',
});

export const NVS_ERR_NAMES = Object.freeze({
  0: 'ok',
  1: 'recovery',
  2: 'flash_size',
  3: 'codec_busy',
  4: 'spi_fail',
  5: 'bad_arg',
});

export const MSCF_SOURCE_NAMES = Object.freeze({
  0: 'code_default',
  1: 'ram_override',
  2: 'hard_fallback',
  3: 'recovery',
  4: 'flash_nvs',
});

export const OPEN_CFG_ERR_MESSAGES = Object.freeze({
  1: 'unknown or read-only key_id (err=1)',
  2: 'value or offset out of range (err=2)',
  3: 'feature unsupported by firmware build capabilities (err=3)',
  4: 'device is in recovery mode (err=4)',
});

export const KNOWN_DEVICES = Object.freeze([
  { vid: 0x345F, pid: 0x2130, model: 'MS2130', familyHint: ChipFamily.V2, isHidOnly: false, isSSeries: false },
  { vid: 0x345F, pid: 0x2131, model: 'MS2131', familyHint: ChipFamily.V2, isHidOnly: false, isSSeries: false },
  { vid: 0x345F, pid: 0x2132, model: 'MS2130S', familyHint: ChipFamily.V3, isHidOnly: false, isSSeries: true },
  { vid: 0x2B89, pid: 0x5348, model: 'MS2130S', familyHint: ChipFamily.V3, isHidOnly: false, isSSeries: true },
  { vid: 0x345F, pid: 0x2133, model: 'MS2131S', familyHint: ChipFamily.V3, isHidOnly: false, isSSeries: true },
  { vid: 0x345F, pid: 0x0001, model: null, familyHint: null, isHidOnly: true, isSSeries: true },
  { vid: 0x534D, pid: 0x2130, model: 'MS213x ROM (V2)', familyHint: ChipFamily.V2, isHidOnly: true, isSSeries: false },
  { vid: 0x534D, pid: 0x2131, model: 'MS213x ROM (V2)', familyHint: ChipFamily.V2, isHidOnly: true, isSSeries: false },
  { vid: 0x534D, pid: 0x2109, model: 'MS2109', familyHint: ChipFamily.V1, isHidOnly: false, isSSeries: false },
]);

export function lookupKnownDevice(vid, pid) {
  return KNOWN_DEVICES.find((d) => d.vid === vid && d.pid === pid) || null;
}

// Returns true for S-series (V3) or shared 345f:0001 where Report ID 0 falls
// through to flash_write() in stock firmware and must NEVER be transmitted.
export function isSSeriesPid(vid, pid) {
  return (
    (vid === 0x345F && (pid === 0x2132 || pid === 0x2133 || pid === 0x0001)) ||
    (vid === 0x2B89 && pid === 0x5348)
  );
}

export function isHidOnlyPid(vid, pid) {
  return (
    (vid === 0x345F && pid === 0x0001) ||
    (vid === 0x534D && (pid === 0x2130 || pid === 0x2131))
  );
}

export function pidToTargetId(vid, pid) {
  if (vid === 0x2B89 && pid === 0x5348) return TARGET_MS2130S;
  if (vid !== 0x345F) return null;
  if (pid === 0x2130) return TARGET_MS2130;
  if (pid === 0x2131) return TARGET_MS2131;
  if (pid === 0x2132) return TARGET_MS2130S;
  if (pid === 0x2133) return TARGET_MS2131S;
  return null;
}

export function targetName(targetId) {
  switch (targetId) {
    case TARGET_MS2130: return 'ms2130';
    case TARGET_MS2131: return 'ms2131';
    case TARGET_MS2130S: return 'ms2130s';
    case TARGET_MS2131S: return 'ms2131s';
    default: return `unknown(0x${toHex(targetId, 2)})`;
  }
}

export function isKnownTargetId(targetId) {
  return (
    targetId === TARGET_MS2130 ||
    targetId === TARGET_MS2131 ||
    targetId === TARGET_MS2130S ||
    targetId === TARGET_MS2131S
  );
}

export function isValid213xTriple(id) {
  return id.length >= 3 && id[1] === 0x13 && id[2] === 0x0A &&
    (id[0] === 0xA7 || id[0] === 0xB7 || id[0] === 0xC7);
}

export function isValid2109Triple(id) {
  return id.length >= 3 && id[1] === 0x10 && id[2] === 0x9A &&
    (id[0] === 0xA7 || id[0] === 0xC7 || id[0] === 0xD7);
}

export function classifyChipId(idFf00, idF800 = [0, 0, 0]) {
  if (isValid213xTriple(idFf00)) {
    const family = idFf00[0] === 0xC7 ? ChipFamily.V3 : ChipFamily.V2;
    return {
      idFf00: [idFf00[0], idFf00[1], idFf00[2]],
      idF800: [idF800[0], idF800[1], idF800[2]],
      family,
      primaryHex: `${toHex(idFf00[0], 2)} ${toHex(idFf00[1], 2)} ${toHex(idFf00[2], 2)}`,
    };
  }
  if (isValid2109Triple(idF800)) {
    return {
      idFf00: [idFf00[0], idFf00[1], idFf00[2]],
      idF800: [idF800[0], idF800[1], idF800[2]],
      family: ChipFamily.V1,
      primaryHex: `${toHex(idF800[0], 2)} ${toHex(idF800[1], 2)} ${toHex(idF800[2], 2)}`,
    };
  }
  return null;
}

export function refineModel(family, vid, pid, fwdateMark = null) {
  const known = lookupKnownDevice(vid, pid);
  let pidAgrees = false;
  if (known) {
    if (known.familyHint !== null) {
      pidAgrees = known.familyHint === family;
    } else {
      pidAgrees = family === ChipFamily.V2 || family === ChipFamily.V3;
    }
  }

  let model;
  if (family === ChipFamily.V1) {
    model = 'MS2109';
  } else if (family === ChipFamily.V2) {
    if (known && known.familyHint === ChipFamily.V2 && known.model) {
      model = known.model;
    } else if (known && known.familyHint === null && known.isHidOnly) {
      model = 'MS213x ROM (V2)';
    } else {
      model = 'MS213x (V2)';
    }
  } else {
    if (known && known.familyHint === ChipFamily.V3 && known.model) {
      model = (known.model === 'MS2131S' && fwdateMark === 0x0B)
        ? 'MS2131S (z6 OSD)'
        : known.model;
    } else if (known && known.familyHint === null && known.isHidOnly) {
      model = 'MS213xS ROM (V3)';
    } else {
      model = 'MS213xS (V3)';
    }
  }

  return { model, pidAgrees };
}

// Exact 23 V2 + 4 V3-only SFRs whitelisted by host_sfr_read()
export const READABLE_SFRS = Object.freeze([
  { addr: 0x80, name: 'P0', v3Only: false },
  { addr: 0x88, name: 'TCON', v3Only: false },
  { addr: 0x89, name: 'TMOD', v3Only: false },
  { addr: 0x8E, name: 'SFR_8E', v3Only: false },
  { addr: 0x90, name: 'P1', v3Only: false },
  { addr: 0x98, name: 'SCON', v3Only: false },
  { addr: 0x99, name: 'SBUF', v3Only: false },
  { addr: 0xA0, name: 'P2', v3Only: false },
  { addr: 0xA1, name: 'P1_CFG', v3Only: false },
  { addr: 0xA2, name: 'SFR_A2', v3Only: false },
  { addr: 0xAA, name: 'SFR_AA', v3Only: false },
  { addr: 0xB0, name: 'P3', v3Only: false },
  { addr: 0xB1, name: 'P3_CFG', v3Only: false },
  { addr: 0xB2, name: 'SFR_B2', v3Only: false },
  { addr: 0xBA, name: 'SFR_BA', v3Only: false },
  { addr: 0xBC, name: 'T1_BC', v3Only: false },
  { addr: 0xBD, name: 'T1_BD', v3Only: false },
  { addr: 0xBE, name: 'T1_BE', v3Only: false },
  { addr: 0xBF, name: 'T1_BF', v3Only: false },
  { addr: 0xC7, name: 'SPIM_CFG', v3Only: false },
  { addr: 0xC8, name: 'SPIM_CMD', v3Only: false },
  { addr: 0xC9, name: 'SPIM_DATA', v3Only: false },
  { addr: 0xCA, name: 'SPIM_CTRL', v3Only: false },
  { addr: 0xFA, name: 'SFR_FA', v3Only: true },
  { addr: 0xFC, name: 'SFR_FC', v3Only: true },
  { addr: 0xFD, name: 'SFR_FD', v3Only: true },
  { addr: 0xFE, name: 'SFR_FE', v3Only: true },
]);

export function isSfrReadable(family, sfr) {
  if (family === ChipFamily.V1) return false;
  const entry = READABLE_SFRS.find((e) => e.addr === sfr);
  if (!entry) return false;
  if (family === ChipFamily.V2) return !entry.v3Only;
  return family === ChipFamily.V3;
}

// Exact 23 V2 / 26 V3 set: excludes 0xFD (RO on V3) and 0xFF (BANK)
export function isSfrWritable(family, sfr) {
  return sfr !== 0xFD && isSfrReadable(family, sfr);
}

export function xdataReadStride(family, addr) {
  if (addr < 0x0100 || addr > 0xFFFF) {
    throw new Error(`XDATA address out of range: 0x${toHex(addr, 4)}`);
  }
  if (addr >= 0xF300 && addr <= 0xF4FF) return 1;
  if (family === ChipFamily.V2 && addr >= 0xF800 && addr <= 0xF83F) return 1;
  if (family === ChipFamily.V3 && addr >= 0xFE00 && addr <= 0xFE6F) return 1;
  if (addr >= 0xE000 && addr <= 0xEFFF) return (addr & 3) === 0 ? 4 : 1;
  return 4;
}

export function supportedReport3PayloadLen(len) {
  if (len === BULK_REPORT3_PAYLOAD_LEN_4095) return BULK_REPORT3_PAYLOAD_LEN_4095;
  if (len === BULK_REPORT3_PAYLOAD_LEN_4096) return BULK_REPORT3_PAYLOAD_LEN_4096;
  return null;
}

// Runtime-mutable MSCF policy keys (matching CfgKey in host/src/proto/cfg.rs)
export const CFG_KEYS = Object.freeze([
  {
    id: 0,
    name: 'nosig_mode',
    label: 'No-Signal Behavior',
    kind: 'enum',
    min: 0,
    max: 1,
    options: [
      { value: 0, name: 'colorbar', label: 'Colorbar / OSD' },
      { value: 1, name: 'hold_stream', label: 'Hold Stream' },
    ],
  },
  {
    id: 1,
    name: 'raw_bypass_mode',
    label: 'Raw Bypass Mode',
    kind: 'enum',
    min: 0,
    max: 3,
    options: [
      { value: 0, name: '0', label: '0 - Disabled (Normal)' },
      { value: 1, name: '1', label: '1 - Bypass Mode 1' },
      { value: 2, name: '2', label: '2 - Bypass Mode 2' },
      { value: 3, name: '3', label: '3 - Bypass Mode 3' },
    ],
  },
  {
    id: 2,
    name: 'sharpness',
    label: 'Sharpness Filter',
    kind: 'bool',
    min: 0,
    max: 1,
    options: [
      { value: 0, name: 'false', label: 'Off (0)' },
      { value: 1, name: 'true', label: 'On (1)' },
    ],
  },
  {
    id: 3,
    name: 'mjpeg_q_default',
    label: 'MJPEG Quantization',
    kind: 'enum',
    min: 0,
    max: 4,
    options: [
      { value: 0, name: 'auto', label: 'Auto' },
      { value: 1, name: 'q75', label: 'Q75 (Highest)' },
      { value: 2, name: 'q55', label: 'Q55 (High)' },
      { value: 3, name: 'q35', label: 'Q35 (Medium)' },
      { value: 4, name: 'q25', label: 'Q25 (Compact)' },
    ],
  },
  {
    id: 4,
    name: 'mjpeg_vehc_mode',
    label: 'MJPEG VEHC Matrix',
    kind: 'enum',
    min: 0,
    max: 1,
    options: [
      { value: 0, name: 'neutral', label: 'Neutral' },
      { value: 1, name: 'stock', label: 'Stock' },
    ],
  },
  {
    id: 5,
    name: 'spdif_out_mode',
    label: 'S/PDIF Output',
    kind: 'bool',
    min: 0,
    max: 1,
    capRequired: 'spdifOut',
    options: [
      { value: 0, name: 'false', label: 'Off (0)' },
      { value: 1, name: 'true', label: 'On (1)' },
    ],
  },
  {
    id: 6,
    name: 'edid_mode',
    label: 'EDID Sourcing',
    kind: 'enum',
    min: 0,
    max: 1,
    capRequired: 'hdmiTx',
    options: [
      { value: 0, name: 'auto', label: 'Auto DDC' },
      { value: 1, name: 'fallback', label: 'Compiled Fallback' },
    ],
  },
  {
    id: 7,
    name: 'pu_brightness',
    label: 'PU Brightness',
    kind: 'range',
    min: 0,
    max: 100,
    group: 'pu',
  },
  {
    id: 8,
    name: 'pu_contrast',
    label: 'PU Contrast',
    kind: 'range',
    min: 0,
    max: 100,
    group: 'pu',
  },
  {
    id: 9,
    name: 'pu_hue',
    label: 'PU Hue',
    kind: 'range',
    min: 0,
    max: 100,
    group: 'pu',
  },
  {
    id: 10,
    name: 'pu_saturation',
    label: 'PU Saturation',
    kind: 'range',
    min: 0,
    max: 100,
    group: 'pu',
  },
  {
    id: 19,
    name: 'aspect_mode',
    label: 'Aspect Ratio Scaling',
    kind: 'enum',
    min: 0,
    max: 2,
    capRequired: 'aspectMode',
    options: [
      { value: 0, name: 'stretch', label: 'Stretch' },
      { value: 1, name: 'aspect', label: 'Preserve Aspect' },
      { value: 2, name: 'native', label: 'Native (1:1, top-left)' },
    ],
  },
  {
    id: 20,
    name: 'deinterlace',
    label: 'Deinterlacer',
    kind: 'enum',
    min: 0,
    max: 1,
    options: [
      { value: 0, name: 'auto', label: 'Auto' },
      { value: 1, name: 'bypass', label: 'Bypass' },
    ],
  },
  {
    id: 21,
    name: 'rgb_limit',
    label: 'RGB Range Limit',
    kind: 'enum',
    min: 0,
    max: 2,
    options: [
      { value: 0, name: 'auto', label: 'Auto' },
      { value: 1, name: 'off', label: 'Off (Full)' },
      { value: 2, name: 'on', label: 'On (Limited)' },
    ],
  },
  {
    id: 22,
    name: 'low_latency',
    label: 'Low Latency',
    kind: 'enum',
    min: 0,
    max: 1,
    options: [
      { value: 0, name: 'auto', label: 'Auto' },
      { value: 1, name: 'genlock', label: 'Genlock' },
    ],
  },
]);

export const CFG_KEY_BY_ID = new Map(CFG_KEYS.map((k) => [k.id, k]));
export const CFG_KEY_BY_NAME = new Map(CFG_KEYS.map((k) => [k.name, k]));

export function validateCfgKeyValue(keyId, val) {
  const key = CFG_KEY_BY_ID.get(keyId);
  if (!key) {
    throw new Error(`Invalid open-cfg key_id: ${keyId}`);
  }
  if (!Number.isInteger(val) || val < key.min || val > key.max) {
    throw new Error(
      `Invalid value ${val} for ${key.name} (expected ${key.min}..=${key.max})`
    );
  }
  return key;
}

export function formatCfgKeyValue(keyId, rawVal) {
  const key = CFG_KEY_BY_ID.get(keyId);
  if (!key) return String(rawVal);
  if (key.options) {
    const opt = key.options.find((o) => o.value === rawVal);
    return opt ? opt.name : `invalid(${rawVal})`;
  }
  return String(rawVal);
}

export function decodeCaps(bits) {
  return {
    raw: bits & 0xFF,
    hdmiTx: (bits & CAP_HDMI_TX) !== 0,
    spdifOut: (bits & CAP_SPDIF_OUT) !== 0,
    extCodec: (bits & CAP_EXT_CODEC) !== 0,
    uvcXu: (bits & CAP_UVC_XU) !== 0,
    flashSave: (bits & CAP_FLASH_SAVE) !== 0,
    sSeries: (bits & CAP_S_SERIES) !== 0,
    osd: (bits & CAP_OSD) !== 0,
    aspectMode: (bits & CAP_ASPECT_MODE) !== 0,
    labels: [
      (bits & CAP_HDMI_TX) ? 'hdmi_tx' : null,
      (bits & CAP_SPDIF_OUT) ? 'spdif_out' : null,
      (bits & CAP_EXT_CODEC) ? 'ext_codec' : null,
      (bits & CAP_UVC_XU) ? 'uvc_xu' : null,
      (bits & CAP_FLASH_SAVE) ? 'flash_save' : null,
      (bits & CAP_S_SERIES) ? 's_series' : null,
      (bits & CAP_OSD) ? 'osd' : null,
      (bits & CAP_ASPECT_MODE) ? 'aspect_mode' : null,
    ].filter(Boolean),
  };
}

export function decodeCaps2(bits) {
  return {
    raw: bits & 0xFF,
    coldReset: (bits & CAP2_COLD_RESET) !== 0,
    audioMixer: (bits & CAP2_AUDIO_MIXER) !== 0,
    uacOut: (bits & CAP2_UAC_OUT) !== 0,
    testgen: (bits & CAP2_TESTGEN) !== 0,
    liveOsd: (bits & CAP2_LIVE_OSD) !== 0,
    txCtrl: (bits & CAP2_TX_CTRL) !== 0,
    labels: [
      (bits & CAP2_COLD_RESET) ? 'cold_reset' : null,
      (bits & CAP2_AUDIO_MIXER) ? 'audio_mixer' : null,
      (bits & CAP2_UAC_OUT) ? 'uac_out' : null,
      (bits & CAP2_TESTGEN) ? 'testgen' : null,
      (bits & CAP2_LIVE_OSD) ? 'live_osd' : null,
      (bits & CAP2_TX_CTRL) ? 'tx_ctrl' : null,
    ].filter(Boolean),
  };
}

// CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF, no reflect, xorout 0x0000)
export function crc16CcittFalse(bytes) {
  let crc = 0xFFFF;
  for (let i = 0; i < bytes.length; i++) {
    crc ^= (bytes[i] & 0xFF) << 8;
    for (let bit = 0; bit < 8; bit++) {
      if ((crc & 0x8000) !== 0) {
        crc = ((crc << 1) ^ 0x1021) & 0xFFFF;
      } else {
        crc = (crc << 1) & 0xFFFF;
      }
    }
  }
  return crc;
}

export function decodeMscfBody(raw) {
  if (raw.length !== MSCF_BODY_LEN) {
    throw new Error(`MSCF body must be ${MSCF_BODY_LEN} bytes, got ${raw.length}`);
  }
  validateCfgKeyValue(0, raw[0]);
  validateCfgKeyValue(1, raw[1]);
  validateCfgKeyValue(2, raw[2]);
  validateCfgKeyValue(3, raw[3]);
  validateCfgKeyValue(4, raw[4]);
  validateCfgKeyValue(5, raw[5]);
  validateCfgKeyValue(6, raw[6]);
  for (let i = 0; i < 4; i++) {
    validateCfgKeyValue(7 + i, raw[7 + i]);
  }

  let serialOverride = null;
  let allFF = true;
  let allDigit = true;
  for (let i = 11; i < 19; i++) {
    if (raw[i] !== 0xFF) allFF = false;
    if (raw[i] < 0x30 || raw[i] > 0x39) allDigit = false;
  }
  if (!allFF) {
    if (!allDigit) {
      throw new Error('Invalid MSCF serial_override bytes (expected 8 ASCII digits or 0xFFx8)');
    }
    serialOverride = String.fromCharCode(...raw.slice(11, 19));
  }

  validateCfgKeyValue(19, raw[19]);
  validateCfgKeyValue(20, raw[20]);
  validateCfgKeyValue(21, raw[21]);
  validateCfgKeyValue(22, raw[22]);

  return {
    nosig_mode: raw[0],
    raw_bypass_mode: raw[1],
    sharpness: raw[2],
    mjpeg_q_default: raw[3],
    mjpeg_vehc_mode: raw[4],
    spdif_out_mode: raw[5],
    edid_mode: raw[6],
    pu_brightness: raw[7],
    pu_contrast: raw[8],
    pu_hue: raw[9],
    pu_saturation: raw[10],
    serial_override: serialOverride,
    aspect_mode: raw[19],
    deinterlace: raw[20],
    rgb_limit: raw[21],
    low_latency: raw[22],
    reserved: [raw[23]],
    raw: new Uint8Array(raw),
  };
}

export function encodeMscfBody(body) {
  const out = new Uint8Array(MSCF_BODY_LEN);
  const fields = [
    [0, body.nosig_mode ?? 0],
    [1, body.raw_bypass_mode ?? 0],
    [2, body.sharpness ?? 0],
    [3, body.mjpeg_q_default ?? 0],
    [4, body.mjpeg_vehc_mode ?? 0],
    [5, body.spdif_out_mode ?? 0],
    [6, body.edid_mode ?? 0],
    [7, body.pu_brightness ?? 50],
    [8, body.pu_contrast ?? 50],
    [9, body.pu_hue ?? 50],
    [10, body.pu_saturation ?? 50],
    [19, body.aspect_mode ?? 0],
    [20, body.deinterlace ?? 0],
    [21, body.rgb_limit ?? 0],
    [22, body.low_latency ?? 0],
  ];
  for (const [id, val] of fields) {
    validateCfgKeyValue(id, val);
    out[id] = val;
  }
  if (body.serial_override !== null && body.serial_override !== undefined) {
    if (!/^[0-9]{8}$/.test(body.serial_override)) {
      throw new Error('serial_override must be exactly 8 ASCII digits');
    }
    for (let i = 0; i < 8; i++) {
      out[11 + i] = body.serial_override.charCodeAt(i);
    }
  } else {
    out.fill(0xFF, 11, 19);
  }
  const res = body.reserved || [0];
  out[23] = (res[0] ?? 0) & 0xFF;
  return out;
}

// =========================================================================
// Read-only & flash command encoders (8-byte payload; reportId passed separately)
// =========================================================================

export function encodeReadData(addr) {
  if (!Number.isInteger(addr) || addr < 0 || addr > 0xFFFF) {
    throw new Error(`Invalid READ_DATA address: ${addr}`);
  }
  return new Uint8Array([OP_READ_DATA, (addr >> 8) & 0xFF, addr & 0xFF, 0, 0, 0, 0, 0]);
}

export function encodeWriteData(addr, value) {
  if (!Number.isInteger(addr) || addr < 0x0100 || addr > 0xFFFF) {
    throw new Error(`Forbidden or invalid XDATA write address: 0x${toHex(addr, 4)} (IDATA < 0x0100 forbidden)`);
  }
  return new Uint8Array([OP_WRITE_DATA, (addr >> 8) & 0xFF, addr & 0xFF, value & 0xFF, 0, 0, 0, 0]);
}

export function encodeSoftReenum() {
  return new Uint8Array([OP_WRITE_DATA, 0xDD, 0xFF, 0x5A, 0, 0, 0, 0]);
}

export function encodeReadSfr(sfr) {
  if (!Number.isInteger(sfr) || sfr < 0 || sfr > 0xFF) {
    throw new Error(`Invalid SFR address: ${sfr}`);
  }
  return new Uint8Array([OP_READ_SFR, sfr & 0xFF, 0, 0, 0, 0, 0, 0]);
}

export function encodeWriteSfr(sfr, value, family = ChipFamily.V3) {
  if (!isSfrWritable(family, sfr)) {
    throw new Error(`Unwritable SFR 0x${toHex(sfr, 2)} for family ${family}`);
  }
  return new Uint8Array([OP_WRITE_SFR, sfr & 0xFF, value & 0xFF, 0, 0, 0, 0, 0]);
}

export function encodeFlashSize() {
  return new Uint8Array([OP_FLASH_SIZE, 0, 0, 0, 0, 0, 0, 0]);
}

export function encodeReadFlash8(offset) {
  if (!Number.isInteger(offset) || offset < 0 || offset > 0x00FFFFFF) {
    throw new Error(`Flash offset out of 24-bit range: ${offset}`);
  }
  return new Uint8Array([
    OP_READ_FLASH_8,
    (offset >> 16) & 0xFF,
    (offset >> 8) & 0xFF,
    offset & 0xFF,
    0, 0, 0, 0,
  ]);
}

export function encodeFlashBurstFill(offset, len) {
  if (!Number.isInteger(offset) || offset < 0 || offset > 0x00FFFFFF) {
    throw new Error(`Flash offset out of 24-bit range: ${offset}`);
  }
  if (!Number.isInteger(len) || len <= 0 || len > FLASH_BURST_MAX) {
    throw new Error(`Invalid 0xF7 burst length: ${len}`);
  }
  return new Uint8Array([
    OP_READ_FLASH_BURST,
    0x01,
    (offset >> 16) & 0xFF,
    (offset >> 8) & 0xFF,
    offset & 0xFF,
    (len >> 8) & 0xFF,
    len & 0xFF,
    0,
  ]);
}

export function encodeFlashBurstDrain(offset) {
  if (!Number.isInteger(offset) || offset < 0 || offset > FLASH_BURST_MAX - 8) {
    throw new Error(`Invalid 0xF7 drain offset: ${offset}`);
  }
  return new Uint8Array([
    OP_READ_FLASH_BURST,
    0x00,
    0, 0, 0,
    (offset >> 8) & 0xFF,
    offset & 0xFF,
    0,
  ]);
}

export function encodeBulkFlashArm(offset, len) {
  if (!Number.isInteger(offset) || offset < 0 || offset > 0x00FFFFFF) {
    throw new Error(`Flash offset out of 24-bit range: ${offset}`);
  }
  if (!Number.isInteger(len) || len <= 0 || len > BULK_CHUNK_MAX) {
    throw new Error(`Invalid 0xE7 bulk chunk length: ${len} (must be 1..=${BULK_CHUNK_MAX})`);
  }
  return new Uint8Array([
    OP_BULK_FLASH_ARM,
    (offset >>> 24) & 0xFF,
    (offset >> 16) & 0xFF,
    (offset >> 8) & 0xFF,
    offset & 0xFF,
    (len >> 8) & 0xFF,
    len & 0xFF,
    0x00, // flash only, never SDRAM
  ]);
}

export function encodeErasePendingGet() {
  return new Uint8Array([OP_ERASE_PENDING_GET, 0, 0, 0, 0, 0, 0, 0]);
}

export function encodeEraseSector(offset) {
  if (!Number.isInteger(offset) || offset < 0 || offset > 0x00FFFFFF) {
    throw new Error(`Flash offset out of 24-bit range: ${offset}`);
  }
  const aligned = offset & ~0xFFF;
  return new Uint8Array([
    OP_ERASE_SECTOR,
    (aligned >> 16) & 0xFF,
    (aligned >> 8) & 0xFF,
    aligned & 0xFF,
    0, 0, 0, 0,
  ]);
}

// 0x34 WRITE_FLASH_4 (never 0xFF, which is banned OP_ERASE_DEFER)
export function encodeWriteFlash4(offset, data4) {
  if (!Number.isInteger(offset) || offset < 0 || offset > 0x00FFFFFF) {
    throw new Error(`Flash offset out of 24-bit range: ${offset}`);
  }
  if (!data4 || data4.length !== 4) {
    throw new Error('encodeWriteFlash4 requires exactly 4 data bytes');
  }
  return new Uint8Array([
    OP_WRITE_FLASH_4,
    (offset >> 16) & 0xFF,
    (offset >> 8) & 0xFF,
    offset & 0xFF,
    data4[0] & 0xFF,
    data4[1] & 0xFF,
    data4[2] & 0xFF,
    data4[3] & 0xFF,
  ]);
}

export function encodeWriteFlash1(offset, value) {
  if (!Number.isInteger(offset) || offset < 0 || offset > 0x00FFFFFF) {
    throw new Error(`Flash offset out of 24-bit range: ${offset}`);
  }
  return new Uint8Array([
    OP_WRITE_FLASH_1,
    (offset >> 16) & 0xFF,
    (offset >> 8) & 0xFF,
    offset & 0xFF,
    value & 0xFF,
    0, 0, 0,
  ]);
}

export function encodeHidOnlySet(enabled) {
  return new Uint8Array([OP_HID_ONLY_SET, enabled ? 0x01 : 0x00, 0, 0, 0, 0, 0, 0]);
}

export function encodeColdReset() {
  return new Uint8Array([
    COLD_RESET_MAGIC[0],
    COLD_RESET_MAGIC[1],
    COLD_RESET_MAGIC[2],
    COLD_RESET_MAGIC[3],
    0, 0, 0, 0,
  ]);
}

export function encodeOpenCfgGetInfo() {
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_GET_INFO, 0, 0, 0, 0, 0, 0]);
}

export function encodeOpenCfgGetInfo2() {
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_GET_INFO2, 0, 0, 0, 0, 0, 0]);
}

export function encodeOpenCfgGetLive(ofs) {
  if (!Number.isInteger(ofs) || ofs < 0 || ofs >= MSCF_BODY_LEN) {
    throw new Error(`Invalid GET_LIVE offset: ${ofs}`);
  }
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_GET_LIVE, ofs, 0, 0, 0, 0, 0]);
}

export function encodeOpenCfgGetDefault(ofs) {
  if (!Number.isInteger(ofs) || ofs < 0 || ofs >= MSCF_BODY_LEN) {
    throw new Error(`Invalid GET_DEFAULT offset: ${ofs}`);
  }
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_GET_DEFAULT, ofs, 0, 0, 0, 0, 0]);
}

export function encodeOpenCfgSetKey(keyId, val) {
  validateCfgKeyValue(keyId, val);
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_SET_KEY, keyId, val, 0, 0, 0, 0]);
}

export function encodeOpenCfgResetRam() {
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_RESET_RAM, 0, 0, 0, 0, 0, 0]);
}

export function encodeOpenCfgNvsCmd(action) {
  if (action !== NvsAction.STATUS && action !== NvsAction.SAVE && action !== NvsAction.RESET) {
    throw new Error(`Invalid NVS action: ${action}`);
  }
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_NVS_CMD, action, 0, 0, 0, 0, 0]);
}

// =========================================================================
// Audio Mixer (0xA0 0x07 / 0x08), EDID (0xA0 0x05), Testgen (0xA0 0x09),
// Live OSD (0xA0 0x0A), and XRAM Telemetry (0x1F20 / 0x1F40)
// =========================================================================

export const MIXER_DEF_BALANCE = 128;
export const MIXER_DEF_MIC_GAIN = 0x23;
export const MIXER_DEF_ADC_VOL = 0xC3;
export const MIXER_DEF_HP_VOL = 0xE8;
export const MIXER_MIC_GAIN_MAX = 63;

export const MIXER_FLAG_MIC_MUTE = 0x01;
export const MIXER_FLAG_HP_MUTE = 0x02;
export const MIXER_FLAG_MIC_PLUGGED = 0x04;
export const MIXER_FLAG_CODEC_INITED = 0x08;
export const MIXER_FLAG_UAC_OUT_ACTIVE = 0x10;

export const MIXER_CAPTURE_SOURCES = Object.freeze([
  { value: 0, name: 'auto', label: 'Auto' },
  { value: 1, name: 'hdmi', label: 'HDMI' },
  { value: 2, name: 'mic', label: 'Mic/Line' },
  { value: 3, name: 'mix', label: 'HDMI + Mic Mix' },
]);

export const MIXER_MONITOR_SOURCES = Object.freeze([
  { value: 0, name: 'hdmi', label: 'HDMI', requiresUacOut: false },
  { value: 1, name: 'mix', label: 'HDMI + Mic Mix', requiresUacOut: false },
  { value: 2, name: 'usb_out', label: 'USB UAC Out', requiresUacOut: true },
  { value: 3, name: 'mix_usb', label: 'Mix + USB Out', requiresUacOut: true },
]);

export const MixerParam = Object.freeze({
  CAPTURE: 0,
  MONITOR: 1,
  BALANCE: 2,
  MIC_GAIN: 3,
  MIC_MUTE: 4,
  ADC_VOL: 5,
  HP_VOL: 6,
  HP_MUTE: 7,
  RESET: 0xFF,
});

export function cjc8988PgaGainDb(raw) {
  return -17.25 + Math.min(raw & 0xFF, MIXER_MIC_GAIN_MAX) * 0.75;
}

export function cjc8988AdcVolDb(raw) {
  return raw === 0 ? null : -97.5 + (raw & 0xFF) * 0.5;
}

export function cjc8988DacVolDb(raw) {
  return raw === 0 ? null : -127.5 + (raw & 0xFF) * 0.5;
}

export function formatBalanceLabel(balance) {
  if (balance === 0) return '100% mic/line';
  if (balance < 128) return 'mic-weighted';
  if (balance === 128) return '50/50 sum';
  if (balance < 255) return 'hdmi-weighted';
  return '100% hdmi';
}

export function validateMixerParamValue(paramId, val) {
  if (!Number.isInteger(val) || val < 0 || val > 255) {
    throw new Error(`Invalid mixer value: ${val}`);
  }
  switch (paramId) {
    case MixerParam.CAPTURE:
      if (val > 3) throw new Error(`Invalid mixer capture source ${val} (expected 0..=3)`);
      return;
    case MixerParam.MONITOR:
      if (val > 3) throw new Error(`Invalid mixer monitor source ${val} (expected 0..=3)`);
      return;
    case MixerParam.BALANCE:
    case MixerParam.ADC_VOL:
    case MixerParam.HP_VOL:
      return;
    case MixerParam.MIC_GAIN:
      if (val > MIXER_MIC_GAIN_MAX) {
        throw new Error(`Invalid mixer mic_gain ${val} (expected 0..=${MIXER_MIC_GAIN_MAX})`);
      }
      return;
    case MixerParam.MIC_MUTE:
    case MixerParam.HP_MUTE:
      if (val > 1) throw new Error(`Invalid mixer mute value ${val} (expected 0 or 1)`);
      return;
    case MixerParam.RESET:
      if (val !== 0) throw new Error(`Invalid mixer reset value ${val} (expected 0)`);
      return;
    default:
      throw new Error(`Invalid mixer param_id: 0x${toHex(paramId, 2)}`);
  }
}

export function encodeOpenCfgMixerGet(page) {
  if (page !== 0 && page !== 1) {
    throw new Error(`Invalid MIXER_GET page: ${page} (expected 0 or 1)`);
  }
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_MIXER_GET, page, 0, 0, 0, 0, 0]);
}

export function encodeOpenCfgMixerSet(paramId, val) {
  validateMixerParamValue(paramId, val);
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_MIXER_SET, paramId, val, 0, 0, 0, 0]);
}

export const EdidAction = Object.freeze({
  RESTORE: 0,
  COMMIT: 1,
  HPD_PULSE: 2,
});

export function edidHoldMsToTicks(holdMs = EDID_HPD_HOLD_DEFAULT_MS) {
  if (!Number.isInteger(holdMs) || holdMs < EDID_HPD_HOLD_MIN_MS || holdMs > EDID_HPD_HOLD_MAX_MS) {
    throw new Error(
      `Invalid EDID HPD hold_ms ${holdMs} (expected ${EDID_HPD_HOLD_MIN_MS}..=${EDID_HPD_HOLD_MAX_MS})`
    );
  }
  const rounded = Math.floor((holdMs + 5) / 10);
  return Math.max(EDID_HPD_HOLD_MIN_TICKS, Math.min(EDID_HPD_HOLD_MAX_TICKS, rounded));
}

export function encodeEdidStageWrite(offset, value) {
  if (!Number.isInteger(offset) || offset < 0 || offset >= XRAM_EDID_STAGE_LEN) {
    throw new Error(`Invalid EDID stage offset: ${offset}`);
  }
  return encodeWriteData(XRAM_EDID_STAGE + offset, value);
}

export function encodeOpenCfgEdidCmd(action, holdTicks = EDID_HPD_HOLD_DEFAULT_TICKS) {
  if (action !== EdidAction.RESTORE && action !== EdidAction.COMMIT && action !== EdidAction.HPD_PULSE) {
    throw new Error(`Invalid EDID action: ${action}`);
  }
  if (!Number.isInteger(holdTicks) || holdTicks < 0 || holdTicks > 255) {
    throw new Error(`Invalid EDID hold_ticks: ${holdTicks}`);
  }
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_EDID_CMD, action, holdTicks, 0, 0, 0, 0]);
}

export const TestgenMode = Object.freeze({
  OFF: 0,
  SMPTE: 1,
  CHECKER: 2,
  RAMP: 3,
  AVSYNC: 4,
});

export const TESTGEN_MODES = Object.freeze([
  { value: 0, name: 'off', label: 'Off' },
  { value: 1, name: 'smpte', label: 'SMPTE Bars' },
  { value: 2, name: 'checker', label: 'Checkerboard' },
  { value: 3, name: 'ramp', label: 'Luma Ramp' },
  { value: 4, name: 'avsync', label: 'AV Sync Flash' },
]);

export function encodeOpenCfgTestgenGet() {
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_TESTGEN, 0, 0, 0, 0, 0, 0]);
}

export function encodeOpenCfgTestgenSet(mode, force = false) {
  if (!Number.isInteger(mode) || mode < 0 || mode > 4) {
    throw new Error(`Invalid testgen mode: ${mode} (expected 0..=4)`);
  }
  const flags = force && mode !== TestgenMode.OFF ? TESTGEN_FLAG_FORCE : 0;
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_TESTGEN, 1, mode, flags, 0, 0, 0]);
}

export const OsdLiveAction = Object.freeze({
  STATUS: 0,
  BEGIN: 1,
  COMMIT: 2,
  CLEAR: 3,
});

export function encodeOpenCfgOsdCmd(action, argBe16 = 0) {
  if (!Number.isInteger(action) || action < 0 || action > 3) {
    throw new Error(`Invalid OSD action: ${action} (expected 0..=3)`);
  }
  if (action === OsdLiveAction.BEGIN) {
    if (!Number.isInteger(argBe16) || argBe16 <= 0 || argBe16 > OSD_LIVE_RAW_MAX) {
      throw new Error(`Invalid OSD BEGIN length: ${argBe16} (expected 1..=${OSD_LIVE_RAW_MAX})`);
    }
  }
  let p3 = 0;
  let p4 = 0;
  if (action === OsdLiveAction.BEGIN) {
    p3 = (argBe16 >> 8) & 0xFF;
    p4 = argBe16 & 0xFF;
  } else if (action === OsdLiveAction.COMMIT) {
    p3 = argBe16 & TESTGEN_FLAG_FORCE;
  }
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_OSD_CMD, action, p3, p4, 0, 0, 0]);
}

export function encodeOpenCfgTxGet(page) {
  if (!Number.isInteger(page) || page < 0 || page > 1) {
    throw new Error(`Invalid TX_CTRL GET page: ${page} (expected 0 or 1)`);
  }
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_TX_CTRL, TxAct.GET, page, 0, 0, 0, 0]);
}

export function encodeOpenCfgTxSetParam(paramId, val) {
  validateTxParamValue(paramId, val);
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_TX_CTRL, TxAct.SET_PARAM, paramId, val, 0, 0, 0]);
}

export function encodeOpenCfgTxSetBlank({
  txBlankEn = false,
  capBlankEn = false,
  rgb = null,
  muteAudio = null,
  gcpAvmute = null,
} = {}) {
  let flags = 0;
  if (txBlankEn) flags |= 0x01;
  let r = 0;
  let g = 0;
  let b = 0;
  if (rgb) {
    flags |= 0x02;
    r = rgb[0] & 0xFF;
    g = rgb[1] & 0xFF;
    b = rgb[2] & 0xFF;
  }
  if (muteAudio !== null || gcpAvmute !== null) {
    flags |= 0x04;
    if (muteAudio) flags |= 0x08;
    if (gcpAvmute) flags |= 0x10;
  }
  if (capBlankEn) flags |= 0x20;
  return new Uint8Array([OP_OPEN_CFG, OPEN_CFG_SUB_TX_CTRL, TxAct.SET_BLANK, flags, r, g, b, 0]);
}

// =========================================================================
// Safety validators (mirroring host/src/proto/wire.rs)
// =========================================================================

const ALLOWED_READONLY_OPCODES = new Set([
  OP_OPEN_CFG,
  OP_READ_DATA,
  OP_READ_SFR,
  OP_BULK_FLASH_ARM,
  OP_FLASH_SIZE,
  OP_READ_FLASH_8,
  OP_READ_FLASH_BURST,
  OP_ERASE_PENDING_GET,
]);

export function isAllowedReadOnlyOpcode(op) {
  return ALLOWED_READONLY_OPCODES.has(op);
}

export function isStrictlyReadOnlyPayload(payload) {
  if (!payload || payload.length !== PAYLOAD_LEN) return false;
  const op = payload[0];
  if (!isAllowedReadOnlyOpcode(op)) return false;
  if (op === OP_OPEN_CFG) {
    const sub = payload[1];
    if (
      sub === OPEN_CFG_SUB_GET_INFO ||
      sub === OPEN_CFG_SUB_GET_LIVE ||
      sub === OPEN_CFG_SUB_GET_DEFAULT ||
      sub === OPEN_CFG_SUB_GET_INFO2 ||
      sub === OPEN_CFG_SUB_MIXER_GET
    ) {
      return true;
    }
    if (
      sub === OPEN_CFG_SUB_TESTGEN ||
      sub === OPEN_CFG_SUB_OSD_CMD ||
      sub === OPEN_CFG_SUB_NVS_CMD ||
      sub === OPEN_CFG_SUB_TX_CTRL
    ) {
      return payload[2] === 0x00;
    }
    return false;
  }
  return true;
}

function checkFramingGuard(reportId, payload, vid, pid, expectedFraming) {
  if (!payload || payload.length !== PAYLOAD_LEN) {
    throw new Error(`Feature report payload must be ${PAYLOAD_LEN} bytes`);
  }
  if (isSSeriesPid(vid, pid) && reportId === 0x00) {
    throw new Error(
      `Refusing Report ID 0 on S-series/recovery device ${toHex(vid, 4)}:${toHex(pid, 4)}`
    );
  }
  const expId = framingReportId(expectedFraming);
  if (reportId !== expId) {
    throw new Error(`Report ID mismatch: expected ${expId}, got ${reportId}`);
  }
}

export function validateReadOnlyReport(reportId, payload, vid, pid, expectedFraming) {
  checkFramingGuard(reportId, payload, vid, pid, expectedFraming);
  const op = payload[0];
  if (!isAllowedReadOnlyOpcode(op)) {
    throw new Error(`Forbidden read-only opcode 0x${toHex(op, 2)}`);
  }
  if (op === OP_OPEN_CFG) {
    const sub = payload[1];
    switch (sub) {
      case OPEN_CFG_SUB_GET_INFO:
      case OPEN_CFG_SUB_RESET_RAM:
      case OPEN_CFG_SUB_GET_INFO2:
        break;
      case OPEN_CFG_SUB_GET_LIVE:
      case OPEN_CFG_SUB_GET_DEFAULT:
        if (payload[2] >= MSCF_BODY_LEN) {
          throw new Error(`Invalid open-cfg offset: ${payload[2]}`);
        }
        break;
      case OPEN_CFG_SUB_SET_KEY:
        validateCfgKeyValue(payload[2], payload[3]);
        break;
      case OPEN_CFG_SUB_EDID_CMD:
        if (payload[2] > 2) {
          throw new Error(`Invalid EDID action: ${payload[2]}`);
        }
        break;
      case OPEN_CFG_SUB_MIXER_GET:
        if (payload[2] > 1) {
          throw new Error(`Invalid MIXER_GET page: ${payload[2]}`);
        }
        break;
      case OPEN_CFG_SUB_MIXER_SET:
        validateMixerParamValue(payload[2], payload[3]);
        break;
      case OPEN_CFG_SUB_TESTGEN:
        if (payload[2] > 1) {
          throw new Error(`Invalid TESTGEN action: ${payload[2]}`);
        }
        if (payload[2] === 1 && payload[3] > 4) {
          throw new Error(`Invalid TESTGEN mode: ${payload[3]}`);
        }
        break;
      case OPEN_CFG_SUB_OSD_CMD:
        if (payload[2] > 3) {
          throw new Error(`Invalid OSD action: ${payload[2]}`);
        }
        if (payload[2] === OsdLiveAction.BEGIN) {
          const osdLen = (payload[3] << 8) | payload[4];
          if (osdLen === 0 || osdLen > OSD_LIVE_RAW_MAX) {
            throw new Error(`Invalid OSD BEGIN length: ${osdLen}`);
          }
        }
        break;
      case OPEN_CFG_SUB_NVS_CMD:
        if (payload[2] > 2) {
          throw new Error(`Invalid NVS action: ${payload[2]}`);
        }
        break;
      case OPEN_CFG_SUB_TX_CTRL:
        if (payload[2] === TxAct.GET) {
          if (payload[3] > 1) {
            throw new Error(`Invalid TX_CTRL GET page: ${payload[3]}`);
          }
        } else if (payload[2] === TxAct.SET_PARAM) {
          validateTxParamValue(payload[3], payload[4]);
        } else if (payload[2] === TxAct.SET_BLANK) {
          if ((payload[3] & 0xC0) !== 0) {
            throw new Error(`Invalid TX_CTRL SET_BLANK flags: 0x${toHex(payload[3], 2)}`);
          }
        } else {
          throw new Error(`Invalid TX_CTRL action: ${payload[2]}`);
        }
        break;
      default:
        throw new Error(`Unsupported or forbidden 0xA0 subcommand 0x${toHex(sub, 2)}`);
    }
  }
  if (op === OP_BULK_FLASH_ARM) {
    if (payload[7] !== 0x00) {
      throw new Error(`Forbidden 0xE7 mem_sel 0x${toHex(payload[7], 2)} (flash-only 0x00 required)`);
    }
    const len = (payload[5] << 8) | payload[6];
    if (len === 0 || len > BULK_CHUNK_MAX) {
      throw new Error(`Invalid 0xE7 bulk length ${len} (must be 1..=${BULK_CHUNK_MAX})`);
    }
  }
}

// Explicitly blocks 0xE7 in xfer8: GET_REPORT(1) while hid_spi_todo > 0 overflows XDATA.
export function validateXfer8Report(reportId, payload, vid, pid, expectedFraming) {
  validateReadOnlyReport(reportId, payload, vid, pid, expectedFraming);
  if (payload[0] === OP_BULK_FLASH_ARM) {
    throw new Error('0xE7 bulk arm is disallowed in xfer8 (use bulkReadFlashChunk)');
  }
}

export function validateBulkArmReport(reportId, payload, vid, pid, expectedFraming) {
  validateReadOnlyReport(reportId, payload, vid, pid, expectedFraming);
  if (payload[0] !== OP_BULK_FLASH_ARM) {
    throw new Error(`Expected 0xE7 bulk arm opcode, got 0x${toHex(payload[0], 2)}`);
  }
  return (payload[5] << 8) | payload[6];
}

export function validateFlashReport(reportId, payload, vid, pid, expectedFraming, family = null) {
  checkFramingGuard(reportId, payload, vid, pid, expectedFraming);
  const op = payload[0];
  if (op === OP_ERASE_CHIP || op === OP_ERASE_DEFER) {
    throw new Error(`Permanently banned chip-erase opcode 0x${toHex(op, 2)}`);
  }
  switch (op) {
    case OP_WRITE_DATA:
      if (payload[1] === 0x00) {
        const addr = (payload[1] << 8) | payload[2];
        throw new Error(`Forbidden IDATA write at 0x${toHex(addr, 4)}`);
      }
      break;
    case OP_WRITE_SFR: {
      const checkFamily = family || ChipFamily.V3;
      if (!isSfrWritable(checkFamily, payload[1])) {
        throw new Error(`Unwritable SFR 0x${toHex(payload[1], 2)} on family ${checkFamily}`);
      }
      break;
    }
    case OP_BULK_FLASH_ARM: {
      if (payload[7] !== 0x00) {
        throw new Error(`Forbidden 0xE7 mem_sel 0x${toHex(payload[7], 2)}`);
      }
      const len = (payload[5] << 8) | payload[6];
      if (len === 0 || len > BULK_CHUNK_MAX) {
        throw new Error(`Invalid 0xE7 bulk length ${len}`);
      }
      break;
    }
    case OP_HID_ONLY_SET: {
      const isCold =
        payload[0] === COLD_RESET_MAGIC[0] &&
        payload[1] === COLD_RESET_MAGIC[1] &&
        payload[2] === COLD_RESET_MAGIC[2] &&
        payload[3] === COLD_RESET_MAGIC[3];
      if (isCold && (reportId !== 0x01 || family === ChipFamily.V1)) {
        throw new Error('Forbidden atomic cold reset on non-Report-1 or V1 device');
      }
      break;
    }
    case OP_ERASE_SECTOR:
    case OP_WRITE_FLASH_4:
    case OP_WRITE_FLASH_1:
      break;
    default:
      throw new Error(`Forbidden flash opcode 0x${toHex(op, 2)}`);
  }
}

// =========================================================================
// Reply decoders
// =========================================================================

export function decodeReadData(addr, payload) {
  const ah = (addr >> 8) & 0xFF;
  const al = addr & 0xFF;
  if (payload[0] !== OP_READ_DATA || payload[1] !== ah || payload[2] !== al) {
    throw new Error(
      `READ_DATA echo mismatch: expected B5 ${toHex(ah, 2)} ${toHex(al, 2)}, got ${bytesToHex(payload.slice(0, 3))}`
    );
  }
  return new Uint8Array([payload[3], payload[4], payload[5], payload[6]]);
}

export function decodeReadSfr(sfr, payload) {
  if (payload[0] !== OP_READ_SFR || payload[1] !== sfr) {
    throw new Error(
      `READ_SFR echo mismatch: expected C5 ${toHex(sfr, 2)}, got ${bytesToHex(payload.slice(0, 2))}`
    );
  }
  return payload[2];
}

export function decodeFlashSizeCompat(family, unshiftedReport1, payload) {
  if (family === ChipFamily.V1) {
    throw new Error('SPI flash size is not supported on V1 devices');
  }
  const readBe32 = (ofs) =>
    (((payload[ofs] << 24) >>> 0) |
      (payload[ofs + 1] << 16) |
      (payload[ofs + 2] << 8) |
      payload[ofs + 3]) >>> 0;

  if (unshiftedReport1) {
    if (payload[1] === OP_FLASH_SIZE) return readBe32(2);
    throw new Error(`FLASH_SIZE echo mismatch (unshifted): expected p[1]=F4, got ${toHex(payload[1], 2)}`);
  }
  if (family === ChipFamily.V3) {
    if (payload[0] === OP_FLASH_SIZE) return readBe32(1);
    if (payload[1] === OP_FLASH_SIZE) return readBe32(2);
  } else {
    if (payload[1] === OP_FLASH_SIZE) return readBe32(2);
    if (payload[0] === OP_FLASH_SIZE) return readBe32(1);
  }
  throw new Error(
    `FLASH_SIZE echo mismatch: p[0]=${toHex(payload[0], 2)}, p[1]=${toHex(payload[1], 2)}`
  );
}

export function decodeErasePending(payload) {
  if (payload[1] !== OP_ERASE_PENDING_GET) {
    throw new Error(
      `ERASE_PENDING echo mismatch: expected p[1]=FD, got ${toHex(payload[1], 2)}`
    );
  }
  return payload[2] !== 0;
}

function checkOpenCfgErr(code) {
  if (code === 0) return;
  const msg = OPEN_CFG_ERR_MESSAGES[code] || `unknown device config error code 0x${toHex(code, 2)}`;
  const err = new Error(msg);
  err.openCfgErrCode = code;
  throw err;
}

export function decodeCfgGetInfo(payload) {
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== (OPEN_CFG_SUB_GET_INFO | OPEN_CFG_ACK_MASK)) {
    return null;
  }
  if (payload[2] === 0) return null;
  const targetId = payload[3];
  const cfgSourceRaw = payload[5];
  return {
    schemaVer: payload[2],
    targetId,
    targetName: targetName(targetId),
    caps: decodeCaps(payload[4]),
    cfgSourceRaw,
    cfgSource: MSCF_SOURCE_NAMES[cfgSourceRaw] || `unknown(0x${toHex(cfgSourceRaw, 2)})`,
    fwMajor: payload[6],
    fwMinor: payload[7],
  };
}

export function decodeCfgGetInfo2(payload) {
  if (
    payload[0] !== OP_OPEN_CFG ||
    payload[1] !== (OPEN_CFG_SUB_GET_INFO2 | OPEN_CFG_ACK_MASK) ||
    payload[7] !== 0
  ) {
    return null;
  }
  return {
    caps2: decodeCaps2(payload[2]),
    fwPatch: payload[3],
  };
}

function decodeCfgChunk(sub, expectedOfs, payload) {
  const ack = sub | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack || payload[2] !== expectedOfs) {
    throw new Error(
      `OpenCfg chunk mismatch: expected A0 ${toHex(ack, 2)} ${toHex(expectedOfs, 2)}, got ${bytesToHex(payload.slice(0, 3))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  return new Uint8Array([payload[3], payload[4], payload[5], payload[6]]);
}

export function decodeCfgGetLive(expectedOfs, payload) {
  return decodeCfgChunk(OPEN_CFG_SUB_GET_LIVE, expectedOfs, payload);
}

export function decodeCfgGetDefault(expectedOfs, payload) {
  return decodeCfgChunk(OPEN_CFG_SUB_GET_DEFAULT, expectedOfs, payload);
}

export function decodeCfgSetKey(expectedKeyId, payload) {
  const ack = OPEN_CFG_SUB_SET_KEY | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack || payload[2] !== expectedKeyId) {
    throw new Error(
      `SET_KEY reply mismatch: expected A0 ${toHex(ack, 2)} ${toHex(expectedKeyId, 2)}, got ${bytesToHex(payload.slice(0, 3))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  return payload[3];
}

export function decodeCfgResetRam(payload) {
  const ack = OPEN_CFG_SUB_RESET_RAM | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack) {
    throw new Error(
      `RESET_RAM reply mismatch: expected A0 ${toHex(ack, 2)}, got ${bytesToHex(payload.slice(0, 2))}`
    );
  }
  checkOpenCfgErr(payload[7]);
}

export function decodeCfgNvsCmd(payload) {
  const ack = OPEN_CFG_SUB_NVS_CMD | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack) {
    throw new Error(
      `NVS_CMD reply mismatch: expected A0 ${toHex(ack, 2)}, got ${bytesToHex(payload.slice(0, 2))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  const stateRaw = payload[2];
  const lastErrRaw = payload[3];
  const flags = payload[4];
  return {
    stateRaw,
    state: NVS_STATE_NAMES[stateRaw] || `unknown(0x${toHex(stateRaw, 2)})`,
    lastErrRaw,
    lastErr: NVS_ERR_NAMES[lastErrRaw] || `unknown(0x${toHex(lastErrRaw, 2)})`,
    hasSaved: (flags & NVS_FLAG_HAS_SAVED) !== 0,
    flashOk: (flags & NVS_FLAG_FLASH_OK) !== 0,
    activeSector: (flags & NVS_FLAG_ACTIVE_SEC) !== 0 ? 1 : 0,
    mixerSaved: (flags & NVS_FLAG_MIXER_SAVED) !== 0,
    txSaved: (flags & NVS_FLAG_TX_SAVED) !== 0,
    activeSlot: payload[5],
    seqLo: payload[6],
  };
}

export function decodeCfgEdidCmd(expectedAction, payload) {
  const ack = OPEN_CFG_SUB_EDID_CMD | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack || payload[2] !== expectedAction) {
    throw new Error(
      `EDID_CMD reply mismatch: expected A0 ${toHex(ack, 2)} ${toHex(expectedAction, 2)}, got ${bytesToHex(payload.slice(0, 3))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  return payload[3];
}

export function decodeCfgMixerGet(expectedPage, payload) {
  return decodeCfgChunk(OPEN_CFG_SUB_MIXER_GET, expectedPage, payload);
}

export function decodeCfgMixerSet(expectedParamId, payload) {
  const ack = OPEN_CFG_SUB_MIXER_SET | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack || payload[2] !== expectedParamId) {
    throw new Error(
      `MIXER_SET reply mismatch: expected A0 ${toHex(ack, 2)} ${toHex(expectedParamId, 2)}, got ${bytesToHex(payload.slice(0, 3))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  return payload[3];
}

export function decodeMixerPages(page0, page1) {
  const captureRaw = page0[0];
  const monitorRaw = page0[1];
  if (captureRaw > 3) {
    throw new Error(`Invalid mixer capture value: ${captureRaw}`);
  }
  if (monitorRaw > 3) {
    throw new Error(`Invalid mixer monitor value: ${monitorRaw}`);
  }
  const balance = page0[2];
  const flags = page0[3];
  const micGain = page1[0];
  if (micGain > MIXER_MIC_GAIN_MAX) {
    throw new Error(`Invalid mixer mic_gain value: ${micGain}`);
  }
  const adcVol = page1[1];
  const hpVol = page1[2];
  return {
    capture: captureRaw,
    captureName: MIXER_CAPTURE_SOURCES[captureRaw].name,
    monitor: monitorRaw,
    monitorName: MIXER_MONITOR_SOURCES[monitorRaw].name,
    balance,
    balanceLabel: formatBalanceLabel(balance),
    micGain,
    micGainDb: cjc8988PgaGainDb(micGain),
    micMute: (flags & MIXER_FLAG_MIC_MUTE) !== 0,
    adcVol,
    adcVolDb: cjc8988AdcVolDb(adcVol),
    hpVol,
    hpVolDb: cjc8988DacVolDb(hpVol),
    hpMute: (flags & MIXER_FLAG_HP_MUTE) !== 0,
    micPlugged: (flags & MIXER_FLAG_MIC_PLUGGED) !== 0,
    codecInited: (flags & MIXER_FLAG_CODEC_INITED) !== 0,
    uacOutActive: (flags & MIXER_FLAG_UAC_OUT_ACTIVE) !== 0,
  };
}

export function decodeCfgTestgen(payload) {
  const ack = OPEN_CFG_SUB_TESTGEN | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack) {
    throw new Error(
      `TESTGEN reply mismatch: expected A0 ${toHex(ack, 2)}, got ${bytesToHex(payload.slice(0, 2))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  const mode = payload[2];
  if (mode > 4) {
    throw new Error(`Invalid testgen mode in reply: ${mode}`);
  }
  return {
    mode,
    modeName: TESTGEN_MODES[mode].name,
    force: (payload[3] & TESTGEN_FLAG_FORCE) !== 0,
    active: payload[4] !== 0,
    curFormat: payload[5],
  };
}

export function decodeCfgOsdCmd(payload) {
  const ack = OPEN_CFG_SUB_OSD_CMD | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack) {
    throw new Error(
      `OSD_CMD reply mismatch: expected A0 ${toHex(ack, 2)}, got ${bytesToHex(payload.slice(0, 2))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  const st = payload[2];
  return {
    valid: (st & 0x01) !== 0,
    armed: (st & 0x02) !== 0,
    force: (st & 0x04) !== 0,
    streamBusy: (st & 0x08) !== 0,
    sdramReady: (st & 0x10) !== 0,
    remainingBytes: (payload[3] << 8) | payload[4],
  };
}

export function decodeCfgTxGet(expectedPage, payload) {
  return decodeCfgChunk(OPEN_CFG_SUB_TX_CTRL, expectedPage, payload);
}

export function decodeCfgTxSetParam(expectedParamId, payload) {
  const ack = OPEN_CFG_SUB_TX_CTRL | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack || payload[2] !== expectedParamId) {
    throw new Error(
      `TX_CTRL SET_PARAM reply mismatch: expected A0 ${toHex(ack, 2)} ${toHex(expectedParamId, 2)}, got ${bytesToHex(payload.slice(0, 3))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  return payload[3];
}

export function decodeCfgTxSetBlank(payload) {
  const ack = OPEN_CFG_SUB_TX_CTRL | OPEN_CFG_ACK_MASK;
  if (payload[0] !== OP_OPEN_CFG || payload[1] !== ack || payload[2] !== TxAct.SET_BLANK) {
    throw new Error(
      `TX_CTRL SET_BLANK reply mismatch: expected A0 ${toHex(ack, 2)} 02, got ${bytesToHex(payload.slice(0, 3))}`
    );
  }
  checkOpenCfgErr(payload[7]);
  return {
    blankStatus: payload[3],
    rgb: [payload[4], payload[5], payload[6]],
  };
}

export function decodeTxCtrlPages(page0, page1) {
  const st = page0[0];
  const mf = page1[0];
  const outMode = mf & 0x03;
  const hdrMode = (mf >> 2) & 0x01;
  const vsifMode = (mf >> 3) & 0x03;
  if (vsifMode > 2) {
    throw new Error(`Invalid TX vsif_mode: ${vsifMode}`);
  }
  const audSrc = page1[1];
  if (audSrc > 3) {
    throw new Error(`Invalid TX aud_src: ${audSrc}`);
  }
  const audVol = page1[2];
  const afPat = page1[3];
  const capPattern = (afPat >> 3) & 0x1F;
  if (capPattern > TX_CAP_PAT_MAX) {
    throw new Error(`Invalid TX cap_pattern: ${capPattern}`);
  }
  return {
    txBlankEn: (st & 0x01) !== 0,
    blankMuteAud: (st & 0x02) !== 0,
    blankGcpAvmute: (st & 0x04) !== 0,
    p21BtnEn: (st & 0x08) !== 0,
    avmuteEn: (st & 0x10) !== 0,
    txActive: (st & 0x20) !== 0,
    txHpd: (st & 0x40) !== 0,
    capBlankEn: (st & 0x80) !== 0,
    blankRgb: [page0[1], page0[2], page0[3]],
    outMode,
    outModeName: TX_OUT_MODES[outMode],
    hdrMode,
    hdrModeName: TX_HDR_MODES[hdrMode],
    vsifMode,
    vsifModeName: TX_VSIF_MODES[vsifMode],
    autoAvmute: (mf & 0x20) !== 0,
    txIsDvi: (mf & 0x40) !== 0,
    freezeFrame: (mf & 0x80) !== 0,
    audSrc,
    audSrcName: TX_AUD_SRCS[audSrc],
    audVol,
    audVolDb: audVol === 0 ? null : -(audVol * 0.5),
    txAudMute: (afPat & TX_AUD_F_MUTE) !== 0,
    audLrSwap: (afPat & TX_AUD_F_LR_SWAP) !== 0,
    capPattern,
    capPatternName: capPatternName(capPattern),
  };
}

export function getPrivacyScope(tx, hasHdmiTx) {
  if (!tx) return 'off';
  if (!hasHdmiTx) return tx.capBlankEn ? 'capture' : 'off';
  if (tx.txBlankEn && tx.capBlankEn) return 'both';
  if (tx.txBlankEn && !tx.capBlankEn) return 'loopout';
  if (!tx.txBlankEn && tx.capBlankEn) return 'capture';
  return 'off';
}

export function getPartialPrivacyWarning(tx, hasHdmiTx) {
  if (!tx || !hasHdmiTx) return null;
  if (tx.txBlankEn && !tx.capBlankEn) {
    return 'WARNING: PARTIAL PRIVACY ACTIVE - HDMI loop-out is blanked, but USB CAPTURE IS STILL LIVE!';
  }
  if (!tx.txBlankEn && tx.capBlankEn) {
    return 'WARNING: PARTIAL PRIVACY ACTIVE - USB capture is blanked, but HDMI LOOP-OUT IS STILL LIVE!';
  }
  return null;
}

// =========================================================================
// XRAM Telemetry Mirror (0x1F20 "TM" v1 & 0x1F40 "T2" v1) decoders
// =========================================================================

export const HDMI_COLOR_SPACE_NAMES = Object.freeze(['RGB', 'YCbCr 4:2:2', 'YCbCr 4:4:4', 'YCbCr 4:2:0']);

export const IEC958_FS_RATE_HZ = Object.freeze({
  0x00: 44100,
  0x02: 48000,
  0x03: 32000,
  0x08: 88200,
  0x0A: 96000,
  0x0C: 176400,
  0x0E: 192000,
});

export function aviColorimetryName(code) {
  switch (code) {
    case 0: return 'none';
    case 1: return 'BT.601';
    case 2: return 'BT.709';
    case 3: return 'xvYCC601';
    case 4: return 'xvYCC709';
    case 5: return 'sYCC601';
    case 6: return 'opYCC601';
    case 7: return 'opRGB';
    case 8: return 'BT.2020cYCC';
    case 9: return 'BT.2020';
    case 10: return 'extended';
    default: return 'unknown';
  }
}

export function aviQuantizationName(csCode, rgbQ, yccQ) {
  if ((csCode & 0x03) === 0) {
    switch (rgbQ & 0x03) {
      case 0: return 'Default';
      case 1: return 'Limited';
      case 2: return 'Full';
      default: return 'Reserved';
    }
  }
  switch (yccQ & 0x03) {
    case 0: return 'Limited';
    case 1: return 'Full';
    default: return 'Reserved';
  }
}

export function hdrEotfName(hdrValid, eotf) {
  if (!hdrValid || eotf === 0xFF) return 'none';
  switch (eotf) {
    case 0: return 'sdr';
    case 1: return 'hdr_gamma';
    case 2: return 'pq_hdr10';
    case 3: return 'hlg';
    default: return 'unknown';
  }
}

export function decodeTelemetryMirror(buf) {
  if (!buf || buf.length < XRAM_TELEMETRY_LEN) return null;
  if (buf[0] !== 0x54 || buf[1] !== 0x4D || buf[2] !== 1) return null; // "TM", ver=1

  const u16le = (ofs) => buf[ofs] | (buf[ofs + 1] << 8);
  const u32le = (ofs) =>
    ((buf[ofs]) | (buf[ofs + 1] << 8) | (buf[ofs + 2] << 16) | ((buf[ofs + 3] << 24) >>> 0)) >>> 0;

  const flagsRaw = buf[0x04];
  const csCd = buf[0x0E];
  const aviQHdcp = buf[0x11];
  const edidState = buf[0x19];

  const colorSpace = csCd & 0x03;
  const colorDepthCode = (csCd >> 2) & 0x03;
  const colorDepthBpc = [8, 10, 12, 16][colorDepthCode] || 8;
  const aviQYq = aviQHdcp & 0x33;
  const hdrValid = (flagsRaw & 0x80) !== 0;
  const hdrEotf = buf[0x18];
  const iec958FsCode = buf[0x1A];

  return {
    ver: buf[0x02],
    seq: buf[0x03],
    flagsRaw,
    signalPresent: (flagsRaw & 0x01) !== 0,
    hdmiFlag: (flagsRaw & 0x02) !== 0,
    avMuted: (flagsRaw & 0x04) !== 0,
    videoRunning: (flagsRaw & 0x08) !== 0,
    interlaced: (flagsRaw & 0x10) !== 0,
    hsyncPos: (flagsRaw & 0x20) !== 0,
    vsyncPos: (flagsRaw & 0x40) !== 0,
    hdrValid,
    rxState: buf[0x05],
    inHactive: u16le(0x06),
    inVactive: u16le(0x08),
    inVfreqX100: u16le(0x0A),
    inPixclk10k: u16le(0x0C),
    colorSpace,
    colorSpaceName: HDMI_COLOR_SPACE_NAMES[colorSpace] || 'RGB',
    colorDepthCode,
    colorDepthBpc,
    pixelRepetition: (csCd >> 4) & 0x0F,
    colorimetry: buf[0x0F],
    colorimetryName: aviColorimetryName(buf[0x0F]),
    vic: buf[0x10],
    aviQYq,
    rgbQuantization: aviQYq & 0x03,
    yccQuantization: (aviQYq >> 4) & 0x03,
    quantizationName: aviQuantizationName(colorSpace, aviQYq & 0x03, (aviQYq >> 4) & 0x03),
    hdcpEncrypted: (aviQHdcp & 0x40) !== 0,
    gcpAvmute: (aviQHdcp & 0x80) !== 0,
    outHactive: u16le(0x12),
    outVactive: u16le(0x14),
    streamFps: buf[0x16],
    curFormat: buf[0x17],
    hdrEotf,
    hdrEotfName: hdrEotfName(hdrValid, hdrEotf),
    edidFsm: edidState & 0x7F,
    edidOverride: (edidState & 0x80) !== 0,
    iec958FsCode,
    iec958RateHz: IEC958_FS_RATE_HZ[iec958FsCode] ?? null,
    vsyncFpsLast: buf[0x1B],
    vsyncCnt: u32le(0x1C),
  };
}

export function decodeTelemetryExt(buf) {
  if (!buf || buf.length < XRAM_TELEMETRY_EXT_LEN) return null;
  if (buf[0] !== 0x54 || buf[1] !== 0x32 || buf[2] !== 1) return null; // "T2", ver=1

  const u16le = (ofs) => buf[ofs] | (buf[ofs + 1] << 8);
  const vsiRaw = buf[0x03];
  const aviExt = buf[0x05];
  const hdrAif = buf[0x16];
  const cfgBits = buf[0x17];
  const dvCapable = (cfgBits & 0x80) !== 0;
  const dvActive = dvCapable && (cfgBits & 0x10) !== 0;
  const dvLowLatency = dvActive && (cfgBits & 0x20) !== 0;
  const cc = (hdrAif >> 4) & 0x07;
  const aifChannels = cc === 0 ? null : cc + 1;
  const acrActive = (hdrAif & 0x80) !== 0;
  const acrN = (buf[0x18] | (buf[0x19] << 8) | (buf[0x1A] << 16)) & 0x0FFFFF;
  const acrCts = (buf[0x1B] | (buf[0x1C] << 8) | (buf[0x1D] << 16)) & 0x0FFFFF;
  const tmdsClk10k = u16le(0x06);

  let measuredAcrRateHz = null;
  if (acrActive && tmdsClk10k > 0 && acrN > 0 && acrCts > 0) {
    const hz = Math.floor((tmdsClk10k * 10000 * acrN) / (128 * acrCts));
    if (hz >= 28000 && hz <= 210000) {
      measuredAcrRateHz = hz;
    }
  }

  return {
    ver: buf[0x02],
    rawBypassMode: vsiRaw & 0x03,
    vsiVideoFormat: (vsiRaw >> 2) & 0x03,
    vsiHdmiVic: buf[0x04],
    vsiStructure3d: (vsiRaw >> 4) & 0x0F,
    aviScanInfo: aviExt & 0x03,
    aviAspectRatio: (aviExt >> 2) & 0x03,
    aviItContent: (aviExt >> 4) & 0x07,
    cablePresent: (aviExt & 0x80) !== 0,
    tmdsClk10k,
    tmdsClockHz: tmdsClk10k * 10000,
    lockAcqCnt: u16le(0x08),
    lockLossCnt: u16le(0x0A),
    sigLossCnt: u16le(0x0C),
    hdrMaxDisplayMasteringLum: u16le(0x0E),
    hdrMinDisplayMasteringLum: u16le(0x10),
    hdrMaxCll: u16le(0x12),
    hdrMaxFall: u16le(0x14),
    hdrMetadataId: hdrAif & 0x07,
    aifChannels,
    acrActive,
    acrN,
    acrCts,
    measuredAcrRateHz,
    cfgNosigHold: (cfgBits & 0x01) !== 0,
    cfgSharpness: (cfgBits & 0x02) !== 0,
    cfgEdidFallback: (cfgBits & 0x04) !== 0,
    cfgDeinterlaceBypass: (cfgBits & 0x08) !== 0,
    dvCapable,
    dvActive,
    dvLowLatency,
    clkChgCnt: u16le(0x1E),
  };
}

// =========================================================================
// EDID 1.3/1.4 + CTA-861 checksum validator, parser, and runtime staging
// =========================================================================

export const EDID_HEADER = Object.freeze([0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
export const EDID_BLOCK_SIZE = 128;

export function edidBlockChecksumValid(block) {
  if (!block || block.length !== EDID_BLOCK_SIZE) return false;
  let sum = 0;
  for (let i = 0; i < EDID_BLOCK_SIZE; i++) {
    sum = (sum + block[i]) & 0xFF;
  }
  return sum === 0;
}

function decodePnpId(b0, b1) {
  const raw = (b0 << 8) | b1;
  const toChar = (code) => {
    const c = (code & 0x1F) + 0x40;
    return c >= 0x41 && c <= 0x5A ? String.fromCharCode(c) : '?';
  };
  return toChar(raw >> 10) + toChar(raw >> 5) + toChar(raw);
}

function parseEdidDtd(dtd) {
  if (!dtd || dtd.length < 18) return null;
  const pix10khz = dtd[0] | (dtd[1] << 8);
  if (pix10khz === 0) return null;
  const pixelClockKhz = pix10khz * 10;
  const hActive = dtd[2] | ((dtd[4] & 0xF0) << 4);
  const hBlank = dtd[3] | ((dtd[4] & 0x0F) << 8);
  const vActive = dtd[5] | ((dtd[7] & 0xF0) << 4);
  const vBlank = dtd[6] | ((dtd[7] & 0x0F) << 8);
  const interlaced = (dtd[17] & 0x80) !== 0;
  const hTotal = hActive + hBlank;
  const vTotal = vActive + vBlank;
  if (hTotal === 0 || vTotal === 0) return null;
  const refreshHz = (pixelClockKhz * 1000) / (hTotal * vTotal);
  return { pixelClockKhz, hActive, hBlank, vActive, vBlank, refreshHz, interlaced };
}

function parseCta861(ext) {
  if (!ext || ext.length !== EDID_BLOCK_SIZE || ext[0] !== 0x02) return null;
  const revision = ext[1];
  const dtdOffset = Math.min(ext[2], 127);
  const flags = ext[3];
  const basicAudio = (flags & 0x40) !== 0;
  const ycbcr444 = (flags & 0x20) !== 0;
  const ycbcr422 = (flags & 0x10) !== 0;
  const vics = [];
  let maxTmdsMhz = null;
  const audioDescriptors = [];

  if (dtdOffset >= 4) {
    let pos = 4;
    while (pos < dtdOffset) {
      const hdr = ext[pos++];
      const tag = (hdr >> 5) & 0x07;
      const len = hdr & 0x1F;
      if (pos + len > dtdOffset) break;
      const body = ext.subarray(pos, pos + len);
      pos += len;

      if (tag === 1) {
        for (let i = 0; i + 3 <= body.length; i += 3) {
          const formatCode = (body[i] >> 3) & 0x0F;
          const maxChannels = (body[i] & 0x07) + 1;
          const formatName = {
            1: 'LPCM', 2: 'AC-3', 3: 'MPEG-1', 4: 'MP3', 5: 'MPEG-2',
            6: 'AAC', 7: 'DTS', 10: 'E-AC-3', 12: 'TrueHD',
          }[formatCode] || 'other';
          const rates = [];
          const table = [32, 44, 48, 88, 96, 176, 192];
          for (let b = 0; b < table.length; b++) {
            if ((body[i + 1] & (1 << b)) !== 0) rates.push(table[b]);
          }
          const bits = [];
          if (formatCode === 1) {
            if (body[i + 2] & 0x01) bits.push(16);
            if (body[i + 2] & 0x02) bits.push(20);
            if (body[i + 2] & 0x04) bits.push(24);
          }
          audioDescriptors.push({ formatCode, formatName, maxChannels, sampleRatesKhz: rates, lpcmBitDepths: bits });
        }
      } else if (tag === 2) {
        for (let i = 0; i < body.length; i++) {
          const svd = body[i];
          const lo = svd & 0x7F;
          const vic = lo >= 1 && lo <= 64 ? lo : svd;
          if (vic !== 0 && vic !== 128 && !vics.includes(vic)) vics.push(vic);
        }
      } else if (tag === 3 && body.length >= 3) {
        if (body[0] === 0x03 && body[1] === 0x0C && body[2] === 0x00 && body.length >= 7 && body[6] > 0) {
          const mhz = body[6] * 5;
          maxTmdsMhz = maxTmdsMhz === null ? mhz : Math.max(maxTmdsMhz, mhz);
        } else if (body[0] === 0xD8 && body[1] === 0x5D && body[2] === 0xC4 && body.length >= 5 && body[4] > 0) {
          const mhz = body[4] * 5;
          maxTmdsMhz = maxTmdsMhz === null ? mhz : Math.max(maxTmdsMhz, mhz);
        }
      } else if (tag === 7 && body.length >= 1 && body[0] === 0x0E) {
        for (let i = 1; i < body.length; i++) {
          if (body[i] !== 0 && !vics.includes(body[i])) vics.push(body[i]);
        }
      }
    }
  }
  return { revision, basicAudio, ycbcr444, ycbcr422, vics, maxTmdsMhz, audioDescriptors };
}

export function parseEdid(data) {
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  if (bytes.length < EDID_BLOCK_SIZE) {
    throw new Error('EDID buffer shorter than 128 bytes');
  }
  for (let i = 0; i < 8; i++) {
    if (bytes[i] !== EDID_HEADER[i]) {
      throw new Error('Missing 8-byte EDID header (00 FF FF FF FF FF FF 00)');
    }
  }
  const base = bytes.subarray(0, EDID_BLOCK_SIZE);
  const declaredExt = base[126];
  const maxAvailExt = Math.min(Math.floor(bytes.length / EDID_BLOCK_SIZE) - 1, declaredExt);
  const sizeBytes = (1 + maxAvailExt) * EDID_BLOCK_SIZE;

  let checksumsValid = edidBlockChecksumValid(base);
  let cta861 = null;
  for (let e = 0; e < maxAvailExt; e++) {
    const start = (1 + e) * EDID_BLOCK_SIZE;
    const blk = bytes.subarray(start, start + EDID_BLOCK_SIZE);
    if (!edidBlockChecksumValid(blk)) checksumsValid = false;
    if (!cta861 && blk[0] === 0x02) cta861 = parseCta861(blk);
  }

  let preferredTiming = null;
  let monitorName = null;
  for (let slot = 0; slot < 4; slot++) {
    const off = 54 + slot * 18;
    const desc = base.subarray(off, off + 18);
    if (desc[0] !== 0 || desc[1] !== 0) {
      if (!preferredTiming) preferredTiming = parseEdidDtd(desc);
    } else if (desc[2] === 0 && desc[3] === 0xFC && monitorName === null) {
      let s = '';
      for (let i = 5; i < 18; i++) {
        if (desc[i] === 0x0A || desc[i] === 0x00) break;
        s += (desc[i] >= 0x20 && desc[i] <= 0x7E) ? String.fromCharCode(desc[i]) : ' ';
      }
      const trimmed = s.trim();
      if (trimmed.length > 0) monitorName = trimmed;
    }
  }

  return {
    sizeBytes,
    extensionCount: declaredExt,
    checksumsValid,
    manufacturer: decodePnpId(base[8], base[9]),
    productCode: base[10] | (base[11] << 8),
    serialNumber: (base[12] | (base[13] << 8) | (base[14] << 16) | ((base[15] << 24) >>> 0)) >>> 0,
    manufactureWeek: base[16],
    manufactureYear: 1990 + base[17],
    version: `${base[18]}.${base[19]}`,
    monitorName,
    preferredTiming,
    cta861,
  };
}

export function scanEdids(haystack) {
  const bytes = haystack instanceof Uint8Array ? haystack : new Uint8Array(haystack);
  const out = [];
  if (bytes.length < EDID_BLOCK_SIZE) return out;
  let i = 0;
  while (i + EDID_BLOCK_SIZE <= bytes.length) {
    let hdrOk = true;
    for (let j = 0; j < 8; j++) {
      if (bytes[i + j] !== EDID_HEADER[j]) {
        hdrOk = false;
        break;
      }
    }
    if (hdrOk) {
      const base = bytes.subarray(i, i + EDID_BLOCK_SIZE);
      if (edidBlockChecksumValid(base)) {
        const declaredExt = Math.min(base[126], 3);
        let validExt = 0;
        for (let e = 0; e < declaredExt; e++) {
          const s = i + (1 + e) * EDID_BLOCK_SIZE;
          if (s + EDID_BLOCK_SIZE <= bytes.length && edidBlockChecksumValid(bytes.subarray(s, s + EDID_BLOCK_SIZE))) {
            validExt++;
          } else {
            break;
          }
        }
        const totalLen = (1 + validExt) * EDID_BLOCK_SIZE;
        const slice = bytes.slice(i, i + totalLen);
        try {
          const summary = parseEdid(slice);
          out.push({ offset: i, summary, raw: slice });
          i += totalLen;
          continue;
        } catch {
          // Ignore malformed candidate
        }
      }
    }
    i++;
  }
  return out;
}

export function prepareRuntimeEdid(edid) {
  const bytes = edid instanceof Uint8Array ? edid : new Uint8Array(edid);
  if (bytes.length !== 128 && bytes.length !== XRAM_EDID_STAGE_LEN) {
    throw new Error(`Runtime EDID must be exactly 128 or 256 bytes (got ${bytes.length})`);
  }
  for (let i = 0; i < 8; i++) {
    if (bytes[i] !== EDID_HEADER[i]) {
      throw new Error('Missing 8-byte EDID header (00 FF FF FF FF FF FF 00)');
    }
  }
  if (!edidBlockChecksumValid(bytes.subarray(0, 128))) {
    throw new Error('EDID base block (bytes 0..128) checksum invalid');
  }
  const extCount = bytes[126];
  if (extCount > 1) {
    throw new Error('Runtime EDID supports at most 1 extension block (256 bytes max)');
  }
  const staged = new Uint8Array(XRAM_EDID_STAGE_LEN);
  staged.set(bytes.subarray(0, 128), 0);
  if (bytes.length === 128) {
    if (extCount !== 0) {
      throw new Error('128-byte EDID declares an extension block, provide a 256-byte EDID');
    }
  } else if (extCount >= 1) {
    if (!edidBlockChecksumValid(bytes.subarray(128, 256))) {
      throw new Error('EDID extension block (bytes 128..256) checksum invalid');
    }
    staged.set(bytes.subarray(128, 256), 128);
  }
  const summary = parseEdid(staged);
  return { staged, summary };
}

export function validateReplacementEdid(edid) {
  const bytes = edid instanceof Uint8Array ? edid : new Uint8Array(edid);
  if (bytes.length !== MSCF_EDID_LEN) {
    throw new Error(`Replacement EDID must be exactly 256 bytes (got ${bytes.length})`);
  }
  for (let i = 0; i < 8; i++) {
    if (bytes[i] !== EDID_HEADER[i]) {
      throw new Error('Missing 8-byte EDID header (00 FF FF FF FF FF FF 00)');
    }
  }
  if (!edidBlockChecksumValid(bytes.subarray(0, 128))) {
    throw new Error('EDID base block (bytes 0..128) checksum invalid');
  }
  const extCount = bytes[126];
  if (extCount > 1) {
    throw new Error('Replacement EDID supports at most 1 extension block (256 bytes max)');
  }
  if (extCount === 1 && !edidBlockChecksumValid(bytes.subarray(128, 256))) {
    throw new Error('EDID CTA-861 extension block (bytes 128..256) checksum invalid');
  }
  if (extCount === 0 && bytes.subarray(128, 256).some((b) => b !== 0)) {
    throw new Error('EDID declares 0 extension blocks but bytes 128..256 are non-zero');
  }
  return parseEdid(bytes);
}

export function decodeInfoBlock(buf) {
  if (!buf || buf.length !== INFO_BLOCK_LEN) return null;
  const fwdateMark = buf[0];
  const year = buf[1];
  const month = buf[2];
  const day = buf[3];
  let fwBuildDate = null;
  if (year !== 99 && year !== 0xFF && month >= 1 && month <= 12 && day >= 1 && day <= 31) {
    fwBuildDate = `${2000 + year}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
  }
  return {
    fwdateMark,
    rawDateBytes: [buf[0], buf[1], buf[2], buf[3]],
    fwBuildDate,
    mirroredHeaderBytes: new Uint8Array(buf.slice(0x10, 0x40)),
  };
}

// =========================================================================
// Formatting & crypto helpers
// =========================================================================

export function toHex(val, width = 2) {
  return (val >>> 0).toString(16).toUpperCase().padStart(width, '0');
}

export function bytesToHex(bytes) {
  return Array.from(bytes, (b) => toHex(b, 2)).join(' ');
}

export async function sha256Hex(bytes) {
  const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const digest = await globalThis.crypto.subtle.digest('SHA-256', u8);
  const arr = new Uint8Array(digest);
  let out = '';
  for (let i = 0; i < arr.length; i++) {
    out += arr[i].toString(16).padStart(2, '0');
  }
  return out;
}
