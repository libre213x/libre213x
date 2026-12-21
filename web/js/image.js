// SPDX-License-Identifier: GPL-2.0-only
// 3C C3 firmware container parser, checksum verifier, MSCF 48-byte config
// parser + CRC-16/CCITT-FALSE verifier, and strict target-ID chip guard.

import {
  CFG_KEYS,
  ChipFamily,
  MSCF_BLOB_LEN,
  MSCF_BODY_LEN,
  MSCF_EDID_LEN,
  MSCF_MAGIC,
  MSCF_POLICY_OFFSET,
  MSCF_SCHEMA_VER,
  TARGET_MS2130,
  TARGET_MS2130S,
  TARGET_MS2131,
  TARGET_MS2131S,
  crc16CcittFalse,
  decodeCaps,
  decodeMscfBody,
  encodeMscfBody,
  isKnownTargetId,
  parseEdid,
  pidToTargetId,
  scanEdids,
  sha256Hex,
  targetName,
  toHex,
  validateCfgKeyValue,
  validateReplacementEdid,
} from './proto.js';

export const HEADER_LEN = 0x30;
export const TRAILER_LEN = 4;
export const V2_MAX_CODE_LEN = 0xFC00;
export const V3_BANKED_CODE_LEN = 0x18000;
export const V3_TRAILER_END = HEADER_LEN + V3_BANKED_CODE_LEN + TRAILER_LEN; // 98,356 B
export const MAX_SPI_FLASH_LEN = 0x1000000; // 16 MiB

export const V3_HOME_END = 0x8000;
export const V3_COMMON_MIRROR_SRC = 0x7FD0;
export const V3_BANK0_MIRROR_DST = 0xFFD0;
export const V3_MIRROR_LEN = 0x30;

export const OSD_SLOT0_OFFSET = 0x1A000;
export const OSD_SLOT1_OFFSET = 0x1F000;
export const OSD_LOGO_WIDTH = 260;
export const OSD_LOGO_HEIGHT = 77;
export const OSD_LOGO_RAW_LEN = 10010;
export const OSD_SLOT0_PADDED_END = 0x1C800; // 116,736 B
export const OSD_SLOT1_PADDED_END = 0x21800;

export const FLASH_SERIAL_OFFSET_V2 = 0x0FC40;
export const FLASH_SERIAL_OFFSET_V3 = 0x18040;
export const FLASH_SERIAL_LEN = 8;
export const FLASH_SERIAL_LEN_V3 = 16;

export const MagicClass = Object.freeze({
  SPI_FLASH_3CC3: 'spi_flash_3c_c3',
  SPI_FLASH_C33C: 'spi_flash_c3_3c',
  EEPROM_V1: 'eeprom_v1',
});

export const ContainerKind = Object.freeze({
  V1_EEPROM: 'V1 (EEPROM)',
  V2_FLAT: 'V2 (flat SPI flash)',
  V3_BANKED: 'V3 (banked SPI flash)',
  V3B_BANKED_OSD: 'V3b (banked SPI flash + OSD)',
  MS9120_FLASH: 'MS9120 (SPI flash)',
});

export function classifyMagic(b0, b1) {
  if (b0 === 0x3C && b1 === 0xC3) return MagicClass.SPI_FLASH_3CC3;
  if (b0 === 0xC3 && b1 === 0x3C) return MagicClass.SPI_FLASH_C33C;
  if (
    (b0 === 0xA5 && b1 === 0x5A) ||
    (b0 === 0x5A && b1 === 0xA5) ||
    (b0 === 0x96 && b1 === 0x69) ||
    (b0 === 0x69 && b1 === 0x96) ||
    (b0 === 0x08 && b1 === 0x16) ||
    (b0 === 0x32 && b1 === 0x64)
  ) {
    return MagicClass.EEPROM_V1;
  }
  return null;
}

export function isSpiFlashMagic(magicClass) {
  return (
    magicClass === MagicClass.SPI_FLASH_3CC3 ||
    magicClass === MagicClass.SPI_FLASH_C33C
  );
}

export function sum16(bytes, start = 0, end = bytes.length) {
  let total = 0;
  for (let i = start; i < end; i++) {
    total = (total + bytes[i]) & 0xFFFF;
  }
  return total;
}

// Compute 16-bit container header checksum:
// On SPI flash containers: bytes 0x02..0x0C (INCLUDING byte 0x0B!) + 0x10..0x30 (excluding 0x0C..0x0F).
// On V1 EEPROM containers: bytes 0x02..0x30.
export function computeHeaderSum(magicClass, hdr) {
  if (hdr.length < HEADER_LEN) {
    throw new Error(`Header must be at least ${HEADER_LEN} bytes`);
  }
  if (isSpiFlashMagic(magicClass)) {
    return (sum16(hdr, 0x02, 0x0C) + sum16(hdr, 0x10, 0x30)) & 0xFFFF;
  }
  return sum16(hdr, 0x02, 0x30);
}

function bcdByte(b) {
  const hi = (b >> 4) & 0x0F;
  const lo = b & 0x0F;
  if (hi <= 9 && lo <= 9) return hi * 10 + lo;
  return null;
}

function parseBuildStamp(magicClass, raw) {
  if (!isSpiFlashMagic(magicClass)) {
    return `${toHex(raw[0], 2)} ${toHex(raw[1], 2)} ${toHex(raw[2], 2)} ${toHex(raw[3], 2)}`;
  }
  if (raw[0] === 0xFF && raw[1] === 0xFF && raw[2] === 0xFF && raw[3] === 0xFF) {
    return 'unset';
  }
  if (raw[0] === 0x14) {
    return `${2000 + raw[1]}-${String(raw[2]).padStart(2, '0')}-${String(raw[3]).padStart(2, '0')}`;
  }
  if (raw[0] === 0x20) {
    const yy = bcdByte(raw[1]);
    const mm = bcdByte(raw[2]);
    const dd = bcdByte(raw[3]);
    if (yy !== null && mm !== null && dd !== null) {
      return `${2000 + yy}-${String(mm).padStart(2, '0')}-${String(dd).padStart(2, '0')}`;
    }
  }
  return `${2000 + raw[0]}-${String(raw[1]).padStart(2, '0')}-${String(raw[2]).padStart(2, '0')} ${String(raw[3]).padStart(2, '0')}:00`;
}

function parseStringSlot(hdr, start) {
  const lenByte = hdr[start];
  if (lenByte === 0xFF) {
    return { value: null, lengthByte: lenByte };
  }
  const end = Math.max(1, Math.min(16, lenByte));
  let s = '';
  for (let i = 1; i < end; i++) {
    const b = hdr[start + i];
    s += (b >= 0x20 && b <= 0x7E) ? String.fromCharCode(b) : '?';
  }
  return { value: s, lengthByte: lenByte };
}

export function parseHeader(hdr) {
  if (hdr.length < HEADER_LEN) {
    throw new Error(`Header too short: expected ${HEADER_LEN} bytes, got ${hdr.length}`);
  }
  const magic = [hdr[0], hdr[1]];
  const magicClass = classifyMagic(magic[0], magic[1]);
  if (!magicClass) {
    throw new Error(`Unknown container magic: 0x${toHex(magic[0], 2)} 0x${toHex(magic[1], 2)}`);
  }
  const codeLenField = (hdr[2] << 8) | hdr[3];
  let vidRaw, pidRaw, flags, reserved;
  if (isSpiFlashMagic(magicClass)) {
    vidRaw = (hdr[4] << 8) | hdr[5];
    pidRaw = (hdr[6] << 8) | hdr[7];
    flags = hdr[8];
    reserved = [hdr[9], hdr[10], hdr[11]];
  } else {
    vidRaw = (hdr[6] << 8) | hdr[7];
    pidRaw = (hdr[8] << 8) | hdr[9];
    flags = 0;
    reserved = [hdr[5], hdr[10], hdr[11]];
  }
  const rawStamp = [hdr[0x0C], hdr[0x0D], hdr[0x0E], hdr[0x0F]];
  return {
    magic,
    magicClass,
    codeLenField,
    vid: vidRaw === 0xFFFF ? null : vidRaw,
    pid: pidRaw === 0xFFFF ? null : pidRaw,
    flags,
    externalSpiFlash: isSpiFlashMagic(magicClass) && (flags & 0x80) !== 0,
    reserved,
    rawStamp,
    buildStamp: parseBuildStamp(magicClass, rawStamp),
    videoSlot: parseStringSlot(hdr, 0x10),
    audioSlot: parseStringSlot(hdr, 0x20),
  };
}

// =========================================================================
// 48-byte MSCF block parser + CRC-16/CCITT-FALSE verifier
// =========================================================================

export function parseMscfBlob(raw) {
  if (raw.length !== MSCF_BLOB_LEN) {
    throw new Error(`MSCF blob must be ${MSCF_BLOB_LEN} bytes, got ${raw.length}`);
  }
  for (let i = 0; i < 4; i++) {
    if (raw[i] !== MSCF_MAGIC[i]) {
      throw new Error('Missing MSCF magic');
    }
  }
  const schemaVer = raw[4];
  if (schemaVer !== MSCF_SCHEMA_VER) {
    throw new Error(`Unsupported MSCF schema_ver ${schemaVer} (expected ${MSCF_SCHEMA_VER})`);
  }
  const structLen = raw[5];
  if (structLen !== MSCF_BLOB_LEN) {
    throw new Error(`Unexpected MSCF struct_len ${structLen} (expected ${MSCF_BLOB_LEN})`);
  }
  const targetId = raw[6];
  const capFlags = raw[7];
  const fwVer = [raw[8], raw[9], raw[10]];
  const policyOffset = raw[11];
  if (policyOffset !== MSCF_POLICY_OFFSET) {
    throw new Error(`Unexpected MSCF policy_offset ${policyOffset} (expected ${MSCF_POLICY_OFFSET})`);
  }
  const edidCodeAddr = raw[12] | (raw[13] << 8);
  const edidLen = raw[14] | (raw[15] << 8);
  const metaReserved = Array.from(raw.slice(16, 22));
  const body = decodeMscfBody(raw.slice(22, 22 + MSCF_BODY_LEN));
  const storedCrc16 = raw[46] | (raw[47] << 8);
  const computedCrc16 = crc16CcittFalse(raw.subarray(0, 46));

  return {
    schemaVer,
    structLen,
    targetId,
    targetName: targetName(targetId),
    caps: decodeCaps(capFlags),
    fwVer,
    fwVerString: `${fwVer[0]}.${fwVer[1]}.${fwVer[2]}`,
    policyOffset,
    edidCodeAddr,
    edidLen,
    metaReserved,
    body,
    storedCrc16,
    computedCrc16,
    crcOk: storedCrc16 === computedCrc16,
    codeOffset: null,
  };
}

export function findMscfMagicPositions(code) {
  if (code.length < 4) return [];
  const isV3 = code.length === V3_BANKED_CODE_LEN;
  const mirrorEnd = V3_BANK0_MIRROR_DST + V3_MIRROR_LEN;
  const out = [];
  for (let i = 0; i <= code.length - 4; i++) {
    if (
      code[i] === MSCF_MAGIC[0] &&
      code[i + 1] === MSCF_MAGIC[1] &&
      code[i + 2] === MSCF_MAGIC[2] &&
      code[i + 3] === MSCF_MAGIC[3]
    ) {
      if (isV3 && i >= V3_BANK0_MIRROR_DST && i < mirrorEnd) {
        continue;
      }
      out.push(i);
    }
  }
  return out;
}

export function findMscfInCode(code) {
  const positions = findMscfMagicPositions(code);
  if (positions.length === 0) return null;
  if (positions.length > 1) {
    throw new Error(`Duplicate MSCF blocks found in firmware code (count=${positions.length})`);
  }
  const pos = positions[0];
  if (pos + MSCF_BLOB_LEN > code.length) {
    throw new Error('MSCF block extends past end of code');
  }
  const blob = parseMscfBlob(code.subarray(pos, pos + MSCF_BLOB_LEN));
  blob.codeOffset = pos;
  if (!blob.crcOk) {
    throw new Error(
      `MSCF CRC-16 mismatch: stored 0x${toHex(blob.storedCrc16, 4)}, computed 0x${toHex(blob.computedCrc16, 4)}`
    );
  }
  return { offset: pos, blob };
}

function inspectMscfInCode(code) {
  const positions = findMscfMagicPositions(code);
  if (positions.length !== 1) return null;
  const pos = positions[0];
  if (pos + MSCF_BLOB_LEN > code.length) return null;
  try {
    const blob = parseMscfBlob(code.subarray(pos, pos + MSCF_BLOB_LEN));
    blob.codeOffset = pos;
    return blob;
  } catch {
    return null;
  }
}

// =========================================================================
// Container inspection & strict flash validation
// =========================================================================

function resolveCodeLen(magicClass, field, computedHeaderSum, data) {
  const candidates = isSpiFlashMagic(magicClass)
    ? (field === 0x8000 ? [field + 0x10000, field] : [field, field + 0x10000])
    : [field];

  for (const cand of candidates) {
    const end = HEADER_LEN + cand;
    if (end + TRAILER_LEN <= data.length) {
      const storedHdr = (data[end] << 8) | data[end + 1];
      const storedCode = (data[end + 2] << 8) | data[end + 3];
      if (storedHdr === computedHeaderSum && sum16(data, HEADER_LEN, end) === storedCode) {
        return cand;
      }
    }
  }
  for (const cand of candidates) {
    const end = HEADER_LEN + cand;
    if (end + TRAILER_LEN <= data.length) {
      const storedCode = (data[end + 2] << 8) | data[end + 3];
      if (sum16(data, HEADER_LEN, end) === storedCode) {
        return cand;
      }
    }
  }
  for (const cand of candidates) {
    if (HEADER_LEN + cand + TRAILER_LEN === data.length) return cand;
  }
  for (const cand of candidates) {
    if (HEADER_LEN + cand + TRAILER_LEN <= data.length) return cand;
  }
  throw new Error(
    `Invalid container layout: code_len field 0x${toHex(field, 4)} does not fit ${data.length} bytes`
  );
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

function scanCompileDate(code) {
  if (code.length < 12) return null;
  for (let i = 0; i <= code.length - 12; i++) {
    if (code[i + 3] !== 0x20 || code[i + 6] !== 0x20 || code[i + 11] !== 0x00) continue;
    const mon = String.fromCharCode(code[i], code[i + 1], code[i + 2]);
    if (!MONTHS.includes(mon)) continue;
    const d0 = code[i + 4];
    const d1 = code[i + 5];
    if (!((d0 === 0x20 || (d0 >= 0x30 && d0 <= 0x39)) && d1 >= 0x30 && d1 <= 0x39)) continue;
    const y0 = code[i + 7];
    const y1 = code[i + 8];
    const y2 = code[i + 9];
    const y3 = code[i + 10];
    if (
      (y0 !== 0x31 && y0 !== 0x32) ||
      y1 < 0x30 || y1 > 0x39 ||
      y2 < 0x30 || y2 > 0x39 ||
      y3 < 0x30 || y3 > 0x39
    ) {
      continue;
    }
    return {
      offset: i,
      date: String.fromCharCode(...code.subarray(i, i + 11)),
    };
  }
  return null;
}

function scanFlashSerial(data, isV3) {
  if (!isV3) {
    const offset = FLASH_SERIAL_OFFSET_V2;
    if (offset + FLASH_SERIAL_LEN > data.length) return null;
    let serial = '';
    for (let i = 0; i < FLASH_SERIAL_LEN; i++) {
      const b = data[offset + i];
      if (b <= 9) {
        serial += String(b);
      } else {
        return null;
      }
    }
    return { offset, serial };
  }

  const offset = FLASH_SERIAL_OFFSET_V3;
  if (offset + FLASH_SERIAL_LEN_V3 > data.length) return null;
  const slice = data.subarray(offset, offset + FLASH_SERIAL_LEN_V3);
  let allAscii16 = true;
  for (let i = 0; i < FLASH_SERIAL_LEN_V3; i++) {
    if (slice[i] < 0x30 || slice[i] > 0x39) {
      allAscii16 = false;
      break;
    }
  }
  if (allAscii16) {
    return { offset, serial: String.fromCharCode(...slice) };
  }

  let tailFF = true;
  for (let i = 8; i < FLASH_SERIAL_LEN_V3; i++) {
    if (slice[i] !== 0xFF) {
      tailFF = false;
      break;
    }
  }
  if (tailFF) {
    let allAscii8 = true;
    let allBin8 = true;
    for (let i = 0; i < 8; i++) {
      if (slice[i] < 0x30 || slice[i] > 0x39) allAscii8 = false;
      if (slice[i] > 9) allBin8 = false;
    }
    if (allAscii8) {
      return { offset, serial: String.fromCharCode(...slice.subarray(0, 8)) };
    }
    if (allBin8) {
      return { offset, serial: Array.from(slice.subarray(0, 8), (b) => String(b)).join('') };
    }
  }
  return null;
}

function inspectOsdSlot(data, slot, offset, padStart) {
  if (offset + OSD_LOGO_RAW_LEN > data.length) return null;
  const slice = data.subarray(offset, offset + OSD_LOGO_RAW_LEN);
  let present = false;
  let nonBlank = 0;
  for (let i = 0; i < slice.length; i++) {
    const b = slice[i];
    if (b !== 0xFF) present = true;
    if ((b >> 4) !== 0) nonBlank++;
    if ((b & 0x0F) !== 0) nonBlank++;
  }
  if (!present) return null;
  let precedingPadClean = true;
  if (padStart < offset && offset <= data.length) {
    for (let i = padStart; i < offset; i++) {
      if (data[i] !== 0xFF) {
        precedingPadClean = false;
        break;
      }
    }
  }
  const totalPixels = OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT;
  return {
    slot,
    offset,
    byteLen: OSD_LOGO_RAW_LEN,
    width: OSD_LOGO_WIDTH,
    height: OSD_LOGO_HEIGHT,
    nonBlankPixels: nonBlank,
    totalPixels,
    coveragePct: (nonBlank * 100.0) / totalPixels,
    precedingPadClean,
  };
}

function checkV3Mirror(code) {
  if (code.length < V3_BANK0_MIRROR_DST + V3_MIRROR_LEN) return false;
  for (let i = 0; i < V3_MIRROR_LEN; i++) {
    if (code[V3_COMMON_MIRROR_SRC + i] !== code[V3_BANK0_MIRROR_DST + i]) {
      return false;
    }
  }
  return true;
}

export async function parseImage(bytes) {
  const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (data.length < HEADER_LEN + TRAILER_LEN) {
    throw new Error(`Image too short: need at least ${HEADER_LEN + TRAILER_LEN} bytes, got ${data.length}`);
  }
  const hdr = data.subarray(0, HEADER_LEN);
  const header = parseHeader(hdr);
  const computedHeaderSum = computeHeaderSum(header.magicClass, hdr);
  const codeLen = resolveCodeLen(header.magicClass, header.codeLenField, computedHeaderSum, data);
  const trailerOffset = HEADER_LEN + codeLen;
  const code = data.subarray(HEADER_LEN, trailerOffset);
  const storedHeaderSum = (data[trailerOffset] << 8) | data[trailerOffset + 1];
  const storedCodeSum = (data[trailerOffset + 2] << 8) | data[trailerOffset + 3];
  const computedCodeSum = sum16(code);

  const isBankedV3 =
    header.magicClass === MagicClass.SPI_FLASH_3CC3 && codeLen === V3_BANKED_CODE_LEN;

  const osdSlots = [];
  if (isBankedV3) {
    const s0 = inspectOsdSlot(data, 0, OSD_SLOT0_OFFSET, V3_TRAILER_END);
    if (s0) osdSlots.push(s0);
    const s1 = inspectOsdSlot(data, 1, OSD_SLOT1_OFFSET, OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN);
    if (s1) osdSlots.push(s1);
  }

  let containerKind;
  if (header.magicClass === MagicClass.EEPROM_V1) {
    containerKind = ContainerKind.V1_EEPROM;
  } else if (header.magicClass === MagicClass.SPI_FLASH_C33C) {
    containerKind = ContainerKind.MS9120_FLASH;
  } else if (isBankedV3) {
    containerKind = osdSlots.length > 0 ? ContainerKind.V3B_BANKED_OSD : ContainerKind.V3_BANKED;
  } else {
    containerKind = ContainerKind.V2_FLAT;
  }

  const compileDateHit = scanCompileDate(code);
  const edids = scanEdids(code).map((m) => ({
    offset: HEADER_LEN + m.offset,
    summary: m.summary,
    raw: m.raw,
  }));
  const flashSerial = header.magicClass === MagicClass.SPI_FLASH_3CC3
    ? scanFlashSerial(data, isBankedV3)
    : null;
  const mscf = inspectMscfInCode(code);
  const v3MirrorOk = isBankedV3 ? checkV3Mirror(code) : null;

  const [fullSha256, codeSha256] = await Promise.all([
    sha256Hex(data),
    sha256Hex(code),
  ]);

  return {
    fileSize: data.length,
    containerKind,
    header,
    codeOffset: HEADER_LEN,
    codeLen,
    trailerOffset,
    storedHeaderSum,
    computedHeaderSum,
    headerChecksumOk: storedHeaderSum === computedHeaderSum,
    storedCodeSum,
    computedCodeSum,
    codeChecksumOk: storedCodeSum === computedCodeSum,
    v3MirrorOk,
    fullSha256,
    codeSha256,
    compileDate: compileDateHit ? compileDateHit.date : null,
    compileDateOffset: compileDateHit ? HEADER_LEN + compileDateHit.offset : null,
    edids,
    flashSerial,
    osdSlots,
    mscf,
  };
}

// Strictly validate a 3C C3 V2/V3a/V3b SPI NOR firmware image prior to flashing.
export async function validateFlashImage(bytes) {
  const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (data.length < HEADER_LEN + TRAILER_LEN) {
    throw new Error(`Image too short: need >= ${HEADER_LEN + TRAILER_LEN} bytes, got ${data.length}`);
  }
  if (data.length > MAX_SPI_FLASH_LEN) {
    throw new Error(`Image too large: ${data.length} bytes exceeds ${MAX_SPI_FLASH_LEN}`);
  }
  if (data[0] !== 0x3C || data[1] !== 0xC3) {
    throw new Error(`Invalid SPI flash magic: 0x${toHex(data[0], 2)} 0x${toHex(data[1], 2)} (expected 3C C3)`);
  }

  const hdr = data.subarray(0, HEADER_LEN);
  const header = parseHeader(hdr);
  const isV3 = header.codeLenField === 0x8000;

  let family;
  let codeLen;
  if (isV3) {
    family = ChipFamily.V3;
    codeLen = V3_BANKED_CODE_LEN;
  } else {
    if (header.codeLenField === 0 || header.codeLenField > V2_MAX_CODE_LEN) {
      throw new Error(
        `Invalid V2 code_len 0x${toHex(header.codeLenField, 4)} (expected 0x0001..0x${toHex(V2_MAX_CODE_LEN, 4)})`
      );
    }
    family = ChipFamily.V2;
    codeLen = header.codeLenField;
  }

  const trailerOffset = HEADER_LEN + codeLen;
  const minLen = trailerOffset + TRAILER_LEN;
  if (data.length < minLen) {
    throw new Error(`Image truncated: need at least ${minLen} bytes, got ${data.length}`);
  }

  const computedHeaderSum = computeHeaderSum(MagicClass.SPI_FLASH_3CC3, hdr);
  const storedHeaderSum = (data[trailerOffset] << 8) | data[trailerOffset + 1];
  const storedCodeSum = (data[trailerOffset + 2] << 8) | data[trailerOffset + 3];
  const code = data.subarray(HEADER_LEN, trailerOffset);
  const computedCodeSum = sum16(code);

  const headerOk = storedHeaderSum === computedHeaderSum;
  const codeOk = storedCodeSum === computedCodeSum;
  if (!headerOk || !codeOk) {
    throw new Error(
      `Corrupt firmware checksum (header_ok=${headerOk} [stored 0x${toHex(storedHeaderSum, 4)} vs 0x${toHex(computedHeaderSum, 4)}], code_ok=${codeOk} [stored 0x${toHex(storedCodeSum, 4)} vs 0x${toHex(computedCodeSum, 4)}])`
    );
  }

  let hasOsd = false;
  let containerKind;
  if (isV3) {
    if (!checkV3Mirror(code)) {
      throw new Error('V3 banked mirror mismatch: B0:FFD0..FFFF does not equal C:7FD0..7FFF');
    }
    const osdPresent =
      inspectOsdSlot(data, 0, OSD_SLOT0_OFFSET, V3_TRAILER_END) !== null ||
      inspectOsdSlot(data, 1, OSD_SLOT1_OFFSET, OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN) !== null;
    hasOsd =
      osdPresent ||
      data.length === OSD_SLOT0_PADDED_END ||
      data.length === OSD_SLOT1_PADDED_END;
    containerKind = hasOsd ? ContainerKind.V3B_BANKED_OSD : ContainerKind.V3_BANKED;
  } else {
    containerKind = ContainerKind.V2_FLAT;
  }

  const mscfFound = findMscfInCode(code);
  let mscf = null;
  if (mscfFound) {
    const blob = mscfFound.blob;
    if (blob.caps.sSeries !== isV3) {
      throw new Error(
        `MSCF family mismatch: cap_flags 0x${toHex(blob.caps.raw, 2)} disagrees with ${family} container`
      );
    }
    if ((blob.targetId === TARGET_MS2130 || blob.targetId === TARGET_MS2131) && isV3) {
      throw new Error(
        `MSCF family mismatch: target_id 0x${toHex(blob.targetId, 2)} (${blob.targetName}) is non-S (V2) in a V3 banked container`
      );
    }
    if ((blob.targetId === TARGET_MS2130S || blob.targetId === TARGET_MS2131S) && !isV3) {
      throw new Error(
        `MSCF family mismatch: target_id 0x${toHex(blob.targetId, 2)} (${blob.targetName}) is S-series (V3) in a V2 flat container`
      );
    }
    mscf = blob;
  }

  const sha256 = await sha256Hex(data);

  return {
    size: data.length,
    family,
    containerKind,
    codeLenField: header.codeLenField,
    codeLen,
    trailerOffset,
    headerSum: storedHeaderSum,
    codeSum: storedCodeSum,
    vidOverride: header.vid,
    pidOverride: header.pid,
    sha256,
    hasOsd,
    header,
    mscf,
  };
}

// Strict chip-match guard matching check_target_id_match() in host/src/chip/flash_ops.rs:
// - Silicon family (V2 vs V3) mismatch is NEVER overridable.
// - MSCF target_id is checked against normal-mode PID (345f:2130..2133) and live openCfg.targetId.
export function checkTargetIdMatch(imgInfo, chipInfo, allowTargetMismatch = false) {
  if (imgInfo.family !== chipInfo.family) {
    throw new Error(
      `Silicon family mismatch (unoverridable): image is ${imgInfo.family.toUpperCase()} (${imgInfo.containerKind}), connected chip is ${chipInfo.family.toUpperCase()} (0xFF00=${chipInfo.chipId.primaryHex})`
    );
  }

  if (!imgInfo.mscf) {
    return { ok: true, warning: null };
  }

  const imgTid = imgInfo.mscf.targetId;
  const imgName = targetName(imgTid);
  const checks = [];

  const pidTid = pidToTargetId(chipInfo.vid, chipInfo.pid);
  if (pidTid !== null) {
    checks.push({
      source: `PID ${toHex(chipInfo.vid, 4)}:${toHex(chipInfo.pid, 4)}`,
      targetId: pidTid,
    });
  }
  if (chipInfo.openCfg && isKnownTargetId(chipInfo.openCfg.targetId)) {
    checks.push({
      source: `open_cfg 0x${toHex(chipInfo.openCfg.targetId, 2)}`,
      targetId: chipInfo.openCfg.targetId,
    });
  }

  const mismatches = checks
    .filter((c) => c.targetId !== imgTid)
    .map((c) => `${c.source} (${targetName(c.targetId)})`);

  if (mismatches.length === 0) {
    return { ok: true, warning: null };
  }

  const detail = mismatches.join(', ');
  if (allowTargetMismatch) {
    return {
      ok: true,
      warning: `Target ID mismatch overridden: image MSCF is 0x${toHex(imgTid, 2)} (${imgName}) vs device ${detail}`,
    };
  }

  throw new Error(
    `Target chip mismatch: firmware image is for ${imgName} (0x${toHex(imgTid, 2)}) but connected device reports ${detail}`
  );
}

// =========================================================================
// Pure JS 260x77 4bpp RGBA -> grayscale OSD splash encoder (matching host/src/proto/image.rs)
// =========================================================================

function rgbaPixelToLuma(r, g, b, a) {
  const rComp = Math.floor((r * a + 127) / 255);
  const gComp = Math.floor((g * a + 127) / 255);
  const bComp = Math.floor((b * a + 127) / 255);
  return (54 * rComp + 183 * gComp + 19 * bComp + 128) >> 8;
}

function resample1d(srcLen, dstLen, dstIdx, sampleFn) {
  if (srcLen === dstLen) {
    return sampleFn(dstIdx);
  }
  if (srcLen > dstLen) {
    const start = (dstIdx * srcLen) / dstLen;
    const end = ((dstIdx + 1) * srcLen) / dstLen;
    const iStart = Math.floor(start);
    const iEnd = Math.min(Math.ceil(end), srcLen);
    let sum = 0;
    let weight = 0;
    for (let i = iStart; i < iEnd; i++) {
      const lo = Math.max(start, i);
      const hi = Math.min(end, i + 1);
      const w = Math.max(hi - lo, 0);
      sum += sampleFn(i) * w;
      weight += w;
    }
    return weight > 0 ? sum / weight : 0;
  }
  const pos = ((dstIdx + 0.5) * srcLen) / dstLen - 0.5;
  const clamped = Math.max(0, Math.min(srcLen - 1, pos));
  const i0 = Math.floor(clamped);
  const i1 = Math.min(i0 + 1, srcLen - 1);
  const frac = clamped - i0;
  return sampleFn(i0) * (1 - frac) + sampleFn(i1) * frac;
}

function computeOsdRect(width, height, fit) {
  if (fit === 'stretch') {
    return { dstW: OSD_LOGO_WIDTH, dstH: OSD_LOGO_HEIGHT, offX: 0, offY: 0 };
  }
  const cw = OSD_LOGO_WIDTH;
  const ch = OSD_LOGO_HEIGHT;
  let dstW;
  let dstH;
  if (width * ch >= height * cw) {
    dstW = cw;
    dstH = Math.max(1, Math.min(ch, Math.floor((height * cw + Math.floor(width / 2)) / width)));
  } else {
    dstW = Math.max(1, Math.min(cw, Math.floor((width * ch + Math.floor(height / 2)) / height)));
    dstH = ch;
  }
  return {
    dstW,
    dstH,
    offX: Math.floor((cw - dstW) / 2),
    offY: Math.floor((ch - dstH) / 2),
  };
}

export function encodeOsd4bppFromRgba(width, height, rgba, { fit = 'contain', dither = false } = {}) {
  if (!Number.isInteger(width) || !Number.isInteger(height) || width <= 0 || height <= 0) {
    throw new Error('OSD image dimensions must be positive integers');
  }
  if (fit !== 'contain' && fit !== 'stretch') {
    throw new Error(`Invalid OSD fit mode: ${fit} (expected contain or stretch)`);
  }
  const expectedLen = width * height * 4;
  if (!rgba || rgba.length !== expectedLen) {
    throw new Error(`RGBA buffer length mismatch for ${width}x${height}: expected ${expectedLen}, got ${rgba ? rgba.length : 0}`);
  }

  const srcLuma = new Uint8Array(width * height);
  for (let i = 0; i < width * height; i++) {
    const p = i * 4;
    srcLuma[i] = rgbaPixelToLuma(rgba[p], rgba[p + 1], rgba[p + 2], rgba[p + 3]);
  }

  const { dstW, dstH, offX, offY } = computeOsdRect(width, height, fit);
  const horiz = new Float32Array(dstW * height);
  for (let y = 0; y < height; y++) {
    const rowOff = y * width;
    const dstRowOff = y * dstW;
    for (let dx = 0; dx < dstW; dx++) {
      horiz[dstRowOff + dx] = resample1d(width, dstW, dx, (sx) => srcLuma[rowOff + sx]);
    }
  }

  const canvas = new Float32Array(OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT);
  for (let dy = 0; dy < dstH; dy++) {
    const cy = offY + dy;
    for (let dx = 0; dx < dstW; dx++) {
      const cx = offX + dx;
      canvas[cy * OSD_LOGO_WIDTH + cx] = resample1d(height, dstH, dy, (sy) => horiz[sy * dstW + dx]);
    }
  }

  const nibbles = new Uint8Array(OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT);
  if (dither) {
    const xEnd = offX + dstW;
    const yEnd = offY + dstH;
    for (let y = offY; y < yEnd; y++) {
      for (let x = offX; x < xEnd; x++) {
        const idx = y * OSD_LOGO_WIDTH + x;
        const old = Math.max(0, Math.min(255, canvas[idx]));
        const q = Math.max(0, Math.min(15, Math.round(old / 17)));
        nibbles[idx] = q;
        const err = old - q * 17;
        if (x + 1 < xEnd) {
          canvas[idx + 1] += err * (7 / 16);
        }
        if (y + 1 < yEnd) {
          const nextRow = (y + 1) * OSD_LOGO_WIDTH;
          if (x > offX) canvas[nextRow + x - 1] += err * (3 / 16);
          canvas[nextRow + x] += err * (5 / 16);
          if (x + 1 < xEnd) canvas[nextRow + x + 1] += err * (1 / 16);
        }
      }
    }
  } else {
    for (let i = 0; i < canvas.length; i++) {
      const clamped = Math.max(0, Math.min(255, canvas[i]));
      nibbles[i] = Math.max(0, Math.min(15, Math.round(clamped / 17)));
    }
  }

  const out = new Uint8Array(OSD_LOGO_RAW_LEN);
  const rowBytes = OSD_LOGO_WIDTH / 2;
  for (let y = 0; y < OSD_LOGO_HEIGHT; y++) {
    const nibRow = y * OSD_LOGO_WIDTH;
    const outRow = y * rowBytes;
    for (let xPair = 0; xPair < rowBytes; xPair++) {
      const hi = nibbles[nibRow + xPair * 2] & 0x0F;
      const lo = nibbles[nibRow + xPair * 2 + 1] & 0x0F;
      out[outRow + xPair] = (hi << 4) | lo;
    }
  }
  return out;
}

// =========================================================================
// Offline 3C C3 Firmware Image Patcher (matching host/src/proto/cfg.rs + image.rs)
// =========================================================================

export function encodeStringSlot(value) {
  const slot = new Uint8Array(16);
  slot.fill(0xFF);
  if (value === '') return slot;
  if (typeof value !== 'string') {
    throw new Error('USB string slot value must be a string');
  }
  if (value.length > 15) {
    throw new Error(`USB string slot "${value}" exceeds maximum 15 ASCII characters`);
  }
  for (let i = 0; i < value.length; i++) {
    const c = value.charCodeAt(i);
    if (c < 0x20 || c > 0x7E) {
      throw new Error(`USB string slot "${value}" must contain only printable 7-bit ASCII (0x20..=0x7E)`);
    }
    slot[1 + i] = c;
  }
  slot[0] = value.length + 1;
  return slot;
}

export function encodeMscfBlob(blob) {
  if (blob.schemaVer !== MSCF_SCHEMA_VER) {
    throw new Error(`Unsupported MSCF schema_ver ${blob.schemaVer}`);
  }
  if (blob.structLen !== MSCF_BLOB_LEN) {
    throw new Error(`Unexpected MSCF struct_len ${blob.structLen}`);
  }
  if (blob.policyOffset !== MSCF_POLICY_OFFSET) {
    throw new Error(`Unexpected MSCF policy_offset ${blob.policyOffset}`);
  }
  const bodyBytes = encodeMscfBody(blob.body);
  const out = new Uint8Array(MSCF_BLOB_LEN);
  out.set(MSCF_MAGIC, 0);
  out[4] = blob.schemaVer;
  out[5] = blob.structLen;
  out[6] = blob.targetId & 0xFF;
  out[7] = blob.caps.raw & 0xFF;
  out[8] = blob.fwVer[0] & 0xFF;
  out[9] = blob.fwVer[1] & 0xFF;
  out[10] = blob.fwVer[2] & 0xFF;
  out[11] = blob.policyOffset;
  out[12] = blob.edidCodeAddr & 0xFF;
  out[13] = (blob.edidCodeAddr >> 8) & 0xFF;
  out[14] = blob.edidLen & 0xFF;
  out[15] = (blob.edidLen >> 8) & 0xFF;
  for (let i = 0; i < 6; i++) {
    out[16 + i] = (blob.metaReserved[i] ?? 0) & 0xFF;
  }
  out.set(bodyBytes, 22);
  const crc = crc16CcittFalse(out.subarray(0, 46));
  out[46] = crc & 0xFF;
  out[47] = (crc >> 8) & 0xFF;
  return out;
}

function rangesOverlap(aStart, aLen, bStart, bLen) {
  return aStart < bStart + bLen && bStart < aStart + aLen;
}

function formatOptHex16(v) {
  return v === null || v === undefined ? 'default (0xFFFF)' : `0x${toHex(v, 4)}`;
}

function formatOptStr(v) {
  return v === null || v === undefined ? 'unset' : JSON.stringify(v);
}

// Offline patcher for V2/V3a/V3b 3C C3 open-firmware images.
// Patches 3C C3 header (vid, pid, video_name, audio_name), MSCF body (all 14 policy keys +
// serial_override), optional 256 B replacement EDID at edid_code_addr, and optional V3b
// 10,010 B OSD slot 0 at 0x1A000; syncs V3 B0:FFD0..FFFF mirror from C:7FD0..7FFF;
// recomputes MSCF CRC-16, hsum16 (including byte 0x0B), and csum16.
export async function patchFirmwareImage(bytes, opts = {}) {
  const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const before = await parseImage(data);
  if (before.header.magicClass !== MagicClass.SPI_FLASH_3CC3) {
    throw new Error(`Unsupported container for patching: ${before.containerKind} (expected 3C C3)`);
  }
  if (!before.headerChecksumOk || !before.codeChecksumOk) {
    throw new Error(
      `Corrupt input firmware checksum (header_ok=${before.headerChecksumOk}, code_ok=${before.codeChecksumOk})`
    );
  }

  const codeSlice = data.subarray(HEADER_LEN, before.trailerOffset);
  const mscfFound = findMscfInCode(codeSlice);
  if (!mscfFound) {
    throw new Error('No valid MSCF configuration block found in firmware image');
  }
  const mscfCodeOff = mscfFound.offset;
  const mscf = mscfFound.blob;
  const isV3 = before.codeLen === V3_BANKED_CODE_LEN;

  // Validate header fields before mutating
  if (opts.vid !== undefined && opts.vid !== null) {
    if (!Number.isInteger(opts.vid) || opts.vid < 0 || opts.vid > 0xFFFF) {
      throw new Error(`Invalid VID override: ${opts.vid}`);
    }
  }
  if (opts.pid !== undefined && opts.pid !== null) {
    if (!Number.isInteger(opts.pid) || opts.pid < 0 || opts.pid > 0xFFFF) {
      throw new Error(`Invalid PID override: ${opts.pid}`);
    }
  }
  if (opts.video_name !== undefined && opts.video_name !== null) {
    encodeStringSlot(opts.video_name);
  }
  if (opts.audio_name !== undefined && opts.audio_name !== null) {
    encodeStringSlot(opts.audio_name);
  }

  // Validate MSCF policy values and capabilities
  for (const key of CFG_KEYS) {
    const val = opts[key.name];
    if (val === undefined || val === null) continue;
    validateCfgKeyValue(key.id, val);
    if (key.capRequired && val !== 0 && !mscf.caps[key.capRequired]) {
      throw new Error(
        `${key.name}=${val} requires ${key.capRequired} capability in target firmware`
      );
    }
  }

  let parsedSerial = undefined;
  if (opts.serial !== undefined && opts.serial !== null) {
    const trimmed = String(opts.serial).trim();
    if (trimmed.toLowerCase() === 'auto' || trimmed === '') {
      parsedSerial = null;
    } else if (/^[0-9]{8}$/.test(trimmed)) {
      parsedSerial = trimmed;
    } else {
      throw new Error(`serial must be exactly 8 ASCII digits or "auto" (got "${opts.serial}")`);
    }
  }

  let edidSummary = null;
  let edidCodeOff = null;
  let edidRaw = null;
  if (opts.edid !== undefined && opts.edid !== null) {
    edidRaw = opts.edid instanceof Uint8Array ? opts.edid : new Uint8Array(opts.edid);
    edidSummary = validateReplacementEdid(edidRaw);
    if (mscf.edidLen !== MSCF_EDID_LEN) {
      throw new Error(`Firmware MSCF edid_len is ${mscf.edidLen} (expected ${MSCF_EDID_LEN})`);
    }
    const off = mscf.edidCodeAddr;
    const maxEnd = isV3 ? V3_HOME_END : before.codeLen;
    if (off === 0 || off + MSCF_EDID_LEN > maxEnd) {
      throw new Error(
        `MSCF edid_code_addr 0x${toHex(off, 4)}+256 exceeds ${isV3 ? 'V3 HOME' : 'code_len'} bound 0x${toHex(maxEnd, 4)}`
      );
    }
    if (rangesOverlap(off, MSCF_EDID_LEN, mscfCodeOff, MSCF_BLOB_LEN)) {
      throw new Error('MSCF edid_code_addr overlaps MSCF config block');
    }
    edidCodeOff = off;
  }

  let osdRaw = null;
  if (opts.osdSlot0 !== undefined && opts.osdSlot0 !== null) {
    osdRaw = opts.osdSlot0 instanceof Uint8Array ? opts.osdSlot0 : new Uint8Array(opts.osdSlot0);
    if (osdRaw.length !== OSD_LOGO_RAW_LEN) {
      throw new Error(`OSD slot 0 bitmap must be exactly ${OSD_LOGO_RAW_LEN} bytes (got ${osdRaw.length})`);
    }
    if (!mscf.caps.osd) {
      throw new Error('OSD slot 0 patching requires osd capability (CAP_OSD) in target firmware');
    }
    if (!isV3 || data.length < OSD_SLOT0_PADDED_END) {
      throw new Error(
        `OSD slot 0 patching requires a V3 banked image (>= ${OSD_SLOT0_PADDED_END} B), got ${before.containerKind} (${data.length} B)`
      );
    }
  }

  const out = data.slice();
  const changes = [];

  if (opts.vid !== undefined && opts.vid !== null) {
    const newOpt = opts.vid === 0xFFFF ? null : opts.vid;
    if (before.header.vid !== newOpt) {
      changes.push({ field: 'vid', before: formatOptHex16(before.header.vid), after: formatOptHex16(newOpt) });
    }
    out[0x04] = (opts.vid >> 8) & 0xFF;
    out[0x05] = opts.vid & 0xFF;
  }
  if (opts.pid !== undefined && opts.pid !== null) {
    const newOpt = opts.pid === 0xFFFF ? null : opts.pid;
    if (before.header.pid !== newOpt) {
      changes.push({ field: 'pid', before: formatOptHex16(before.header.pid), after: formatOptHex16(newOpt) });
    }
    out[0x06] = (opts.pid >> 8) & 0xFF;
    out[0x07] = opts.pid & 0xFF;
  }
  if (opts.video_name !== undefined && opts.video_name !== null) {
    const slot = encodeStringSlot(opts.video_name);
    const newOpt = opts.video_name.length > 0 ? opts.video_name : null;
    if (before.header.videoSlot.value !== newOpt) {
      changes.push({
        field: 'video_name',
        before: formatOptStr(before.header.videoSlot.value),
        after: formatOptStr(newOpt),
      });
    }
    out.set(slot, 0x10);
  }
  if (opts.audio_name !== undefined && opts.audio_name !== null) {
    const slot = encodeStringSlot(opts.audio_name);
    const newOpt = opts.audio_name.length > 0 ? opts.audio_name : null;
    if (before.header.audioSlot.value !== newOpt) {
      changes.push({
        field: 'audio_name',
        before: formatOptStr(before.header.audioSlot.value),
        after: formatOptStr(newOpt),
      });
    }
    out.set(slot, 0x20);
  }

  const nextBody = {
    ...mscf.body,
    reserved: [...mscf.body.reserved],
  };
  for (const key of CFG_KEYS) {
    const val = opts[key.name];
    if (val === undefined || val === null) continue;
    if (nextBody[key.name] !== val) {
      changes.push({
        field: key.name,
        before: String(nextBody[key.name]),
        after: String(val),
      });
      nextBody[key.name] = val;
    }
  }
  if (parsedSerial !== undefined && nextBody.serial_override !== parsedSerial) {
    changes.push({
      field: 'serial',
      before: nextBody.serial_override ?? 'auto',
      after: parsedSerial ?? 'auto',
    });
    nextBody.serial_override = parsedSerial;
  }

  mscf.body = nextBody;
  const mscfBytes = encodeMscfBlob(mscf);
  const mscfCrc16 = mscfBytes[46] | (mscfBytes[47] << 8);
  out.set(mscfBytes, HEADER_LEN + mscfCodeOff);

  let edidFileOffset = null;
  if (edidRaw && edidCodeOff !== null && edidSummary) {
    const fileOff = HEADER_LEN + edidCodeOff;
    const oldSlice = out.subarray(fileOff, fileOff + MSCF_EDID_LEN);
    let oldDesc = 'raw';
    try {
      const oldEdid = parseEdid(oldSlice);
      oldDesc = `${oldEdid.manufacturer} 0x${toHex(oldEdid.productCode, 4)}`;
    } catch {
      // Keep 'raw'
    }
    let changed = false;
    for (let i = 0; i < MSCF_EDID_LEN; i++) {
      if (oldSlice[i] !== edidRaw[i]) {
        changed = true;
        break;
      }
    }
    if (changed) {
      changes.push({
        field: 'edid',
        before: oldDesc,
        after: `${edidSummary.manufacturer} 0x${toHex(edidSummary.productCode, 4)}`,
      });
    }
    out.set(edidRaw, fileOff);
    edidFileOffset = fileOff;
  }

  if (isV3) {
    const srcStart = HEADER_LEN + V3_COMMON_MIRROR_SRC;
    const dstStart = HEADER_LEN + V3_BANK0_MIRROR_DST;
    const mirror = out.slice(srcStart, srcStart + V3_MIRROR_LEN);
    out.set(mirror, dstStart);
  }

  const headerSum = computeHeaderSum(MagicClass.SPI_FLASH_3CC3, out.subarray(0, HEADER_LEN));
  const trailer = before.trailerOffset;
  const codeSum = sum16(out, HEADER_LEN, trailer);
  out[trailer] = (headerSum >> 8) & 0xFF;
  out[trailer + 1] = headerSum & 0xFF;
  out[trailer + 2] = (codeSum >> 8) & 0xFF;
  out[trailer + 3] = codeSum & 0xFF;

  let osdPatched = false;
  if (osdRaw) {
    const oldOsd = out.subarray(OSD_SLOT0_OFFSET, OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN);
    let diff = false;
    for (let i = 0; i < OSD_LOGO_RAW_LEN; i++) {
      if (oldOsd[i] !== osdRaw[i]) {
        diff = true;
        break;
      }
    }
    out.set(osdRaw, OSD_SLOT0_OFFSET);
    osdPatched = true;
    if (diff) {
      changes.push({
        field: 'osd_slot0',
        before: 'previous',
        after: `patched (${OSD_LOGO_RAW_LEN} B)`,
      });
    }
  }

  const validated = await validateFlashImage(out);
  const report = await parseImage(out);

  return {
    bytes: out,
    containerKind: report.containerKind,
    fileSize: out.length,
    codeLen: report.codeLen,
    v3MirrorSynced: isV3,
    edidPatched: edidFileOffset !== null,
    edidFileOffset,
    osdPatched,
    changes,
    mscfCrc16,
    headerSum,
    codeSum,
    validated,
    report,
  };
}
