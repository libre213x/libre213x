// SPDX-License-Identifier: GPL-2.0-only
// Automated unit and mock-device verification for the libre213x WebHID flasher.
// Run with: node --test web/test_webhid.mjs

import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

import {
  BULK_CHUNK_MAX,
  BULK_REPORT2_ID,
  BULK_REPORT_ID,
  CAP2_AUDIO_MIXER,
  CAP2_COLD_RESET,
  CAP2_LIVE_OSD,
  CAP2_TESTGEN,
  CAP2_TX_CTRL,
  CAP2_UAC_OUT,
  CAP_ASPECT_MODE,
  CAP_EXT_CODEC,
  CAP_FLASH_SAVE,
  CAP_HDMI_TX,
  CAP_OSD,
  CAP_S_SERIES,
  CAP_SPDIF_OUT,
  CAP_UVC_XU,
  ChipFamily,
  COLD_RESET_MAGIC,
  EDID_HEADER,
  Framing,
  MACROSILICON_ROM_VID,
  MACROSILICON_VID,
  MIXER_DEF_ADC_VOL,
  MIXER_DEF_BALANCE,
  MIXER_DEF_HP_VOL,
  MIXER_DEF_MIC_GAIN,
  MIXER_FLAG_CODEC_INITED,
  MIXER_FLAG_HP_MUTE,
  MIXER_FLAG_MIC_MUTE,
  MIXER_FLAG_MIC_PLUGGED,
  MIXER_FLAG_UAC_OUT_ACTIVE,
  MSCF_BLOB_LEN,
  MSCF_BODY_LEN,
  MSCF_MAGIC,
  MSCF_POLICY_OFFSET,
  MSCF_SCHEMA_VER,
  MixerParam,
  OP_BULK_FLASH_ARM,
  OP_ERASE_CHIP,
  OP_ERASE_DEFER,
  OP_ERASE_PENDING_GET,
  OP_ERASE_SECTOR,
  OP_FLASH_SIZE,
  OP_HID_ONLY_SET,
  OP_OPEN_CFG,
  OP_READ_DATA,
  OP_READ_FLASH_8,
  OP_READ_FLASH_BURST,
  OP_READ_SFR,
  OP_WRITE_DATA,
  OP_WRITE_FLASH_1,
  OP_WRITE_FLASH_4,
  OP_WRITE_SFR,
  OPEN_CFG_ACK_MASK,
  OPEN_CFG_SUB_EDID_CMD,
  OPEN_CFG_SUB_GET_DEFAULT,
  OPEN_CFG_SUB_GET_INFO,
  OPEN_CFG_SUB_GET_INFO2,
  OPEN_CFG_SUB_GET_LIVE,
  OPEN_CFG_SUB_MIXER_GET,
  OPEN_CFG_SUB_MIXER_SET,
  OPEN_CFG_SUB_NVS_CMD,
  OPEN_CFG_SUB_OSD_CMD,
  OPEN_CFG_SUB_RESET_RAM,
  OPEN_CFG_SUB_SET_KEY,
  OPEN_CFG_SUB_TESTGEN,
  OPEN_CFG_SUB_TX_CTRL,
  REG_PIN_MUX,
  SECTOR_SIZE,
  SFR_P2,
  SFR_P3,
  SFR_SPIM_CFG,
  SFR_SPIM_CMD,
  SFR_SPIM_CTRL,
  TARGET_MS2130,
  TARGET_MS2130S,
  TARGET_MS2131,
  TARGET_MS2131S,
  TX_BLANK_OPT_P21_BTN,
  TX_CAP_PATTERNS,
  TX_CAP_PAT_BLACK_HW,
  TX_CAP_PAT_DEF_HW,
  TestgenMode,
  TxAct,
  TxParam,
  XRAM_EDID_SHADOW,
  XRAM_EDID_STAGE,
  XRAM_TELEMETRY_BASE,
  XRAM_TELEMETRY_EXT_BASE,
  crc16CcittFalse,
  decodeFlashSizeCompat,
  decodeMscfBody,
  decodeTelemetryExt,
  encodeBulkFlashArm,
  encodeColdReset,
  encodeEraseSector,
  encodeFlashSize,
  encodeHidOnlySet,
  encodeMscfBody,
  encodeOpenCfgTxGet,
  encodeOpenCfgTxSetBlank,
  encodeOpenCfgTxSetParam,
  encodeReadData,
  encodeWriteData,
  encodeWriteFlash1,
  encodeWriteFlash4,
  encodeWriteSfr,
  formatCfgKeyValue,
  getPartialPrivacyWarning,
  getPrivacyScope,
  isSSeriesPid,
  isSfrReadable,
  isSfrWritable,
  isStrictlyReadOnlyPayload,
  matchingCapPatternForRgb,
  parseEdid,
  pidToTargetId,
  prepareRuntimeEdid,
  sha256Hex,
  validateCfgKeyValue,
  validateFlashReport,
  validateReadOnlyReport,
  validateReplacementEdid,
  validateXfer8Report,
  xdataReadStride,
} from './js/proto.js';

import {
  EDID_PREFERRED_MODES,
  EDID_PRESETS,
  EDID_SUPPORTED_MODES,
  buildCustomEdid,
  findEdidPreset,
  getEdidPresetBytes,
  patchEdidMonitorName,
} from './js/edid.js';

import {
  USE_CASE_PRESETS,
  computePresetDiff,
  findUseCasePreset,
  formatPresetPreview,
  resolvePresetForCaps,
} from './js/presets.js';

import {
  formatTelemetryLine as configFormatTelemetryLine,
  handleConnect as configHandleConnect,
  handleEdidFile as configHandleEdidFile,
  handlePresetApply as configHandlePresetApply,
  handleTxBlank as configHandleTxBlank,
  init as configInit,
  state as configState,
  updatePresetPreview as configUpdatePresetPreview,
} from './js/config_app.js';

import {
  handleConnect as flashHandleConnect,
  handleFileChange as flashHandleFileChange,
  handleFlash as flashHandleFlash,
  init as flashInit,
  state as flashState,
} from './js/app.js';

import {
  handleEdidFile as patchHandleEdidFile,
  handlePresetApply as patchHandlePresetApply,
  loadBinBytes as patchLoadBinBytes,
  state as patchState,
} from './js/patch_app.js';

import {
  ContainerKind,
  FLASH_SERIAL_OFFSET_V2,
  FLASH_SERIAL_OFFSET_V3,
  HEADER_LEN,
  MagicClass,
  OSD_LOGO_RAW_LEN,
  OSD_SLOT0_OFFSET,
  OSD_SLOT0_PADDED_END,
  TRAILER_LEN,
  V3_BANK0_MIRROR_DST,
  V3_BANKED_CODE_LEN,
  V3_COMMON_MIRROR_SRC,
  V3_MIRROR_LEN,
  V3_TRAILER_END,
  checkTargetIdMatch,
  computeHeaderSum,
  encodeOsd4bppFromRgba,
  parseImage,
  patchFirmwareImage,
  sum16,
  validateFlashImage,
} from './js/image.js';

import {
  Ms213xDevice,
  WEBHID_FILTERS,
  WEBHID_RECOVERY_FILTERS,
  WebHidTransport,
  extractFeaturePayload,
  inspectDeviceCollections,
  requestMs213xDevice,
} from './js/webhid.js';

import {
  FlashReadMethod,
  FlashWriteMethod,
  WriteMode,
  backupFlash,
  downloadAndVerifyReleaseVariant,
  enterRecovery,
  flashImage,
  loadLocalManifest,
  loadReleaseIndex,
  rebootAfterFlash,
  selectMatchingVariant,
} from './js/flasher.js';

// =========================================================================
// Synthetic firmware image builder (exact match with tools/mkimage.py / host/src/proto/image.rs)
// =========================================================================

function buildMscfBlob({
  targetId,
  capFlags,
  fwVer = [0, 6, 0],
  edidCodeAddr = 0x1000,
  edidLen = 256,
  body = {},
}) {
  const out = new Uint8Array(MSCF_BLOB_LEN);
  out.set(MSCF_MAGIC, 0);
  out[4] = MSCF_SCHEMA_VER;
  out[5] = MSCF_BLOB_LEN;
  out[6] = targetId;
  out[7] = capFlags;
  out[8] = fwVer[0];
  out[9] = fwVer[1];
  out[10] = fwVer[2];
  out[11] = MSCF_POLICY_OFFSET;
  out[12] = edidCodeAddr & 0xFF;
  out[13] = (edidCodeAddr >> 8) & 0xFF;
  out[14] = edidLen & 0xFF;
  out[15] = (edidLen >> 8) & 0xFF;
  out.set(encodeMscfBody(body), 22);
  const crc = crc16CcittFalse(out.subarray(0, 46));
  out[46] = crc & 0xFF;
  out[47] = (crc >> 8) & 0xFF;
  return out;
}

function buildSyntheticImage({
  v3 = false,
  withOsd = false,
  codeLen = v3 ? V3_BANKED_CODE_LEN : 0x4000,
  hdrReservedB = 0x00,
  buildStamp = [0x14, 0x1A, 0x04, 0x0F],
  mscf = null,
}) {
  const totalLen = withOsd ? OSD_SLOT0_PADDED_END : (HEADER_LEN + codeLen + TRAILER_LEN);
  const img = new Uint8Array(totalLen);
  img.fill(0xFF);

  // Header (0x00..0x2F)
  img[0] = 0x3C;
  img[1] = 0xC3;
  const lenField = v3 ? 0x8000 : codeLen;
  img[2] = (lenField >> 8) & 0xFF;
  img[3] = lenField & 0xFF;
  img[4] = 0xFF; img[5] = 0xFF; // VID default
  img[6] = 0xFF; img[7] = 0xFF; // PID default
  img[8] = 0x80; // external SPI flash
  img[9] = 0x00;
  img[10] = 0x00;
  img[11] = hdrReservedB; // byte 0x0B included in hsum16!
  img.set(buildStamp, 0x0C); // 0x0C..0x0F excluded from hsum16

  // Deterministic code body
  const code = img.subarray(HEADER_LEN, HEADER_LEN + codeLen);
  for (let i = 0; i < code.length; i++) {
    code[i] = (i * 37 + 0x13) & 0xFF;
  }

  // Embed MSCF block inside HOME region
  if (mscf) {
    code.set(mscf, 0x0200);
  }

  // V3 mirror: B0:FFD0..FFFF == C:7FD0..7FFF
  if (v3) {
    code.set(
      code.subarray(V3_COMMON_MIRROR_SRC, V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN),
      V3_BANK0_MIRROR_DST
    );
  }

  // Trailer checksums
  const hsum = computeHeaderSum(MagicClass.SPI_FLASH_3CC3, img.subarray(0, HEADER_LEN));
  const csum = sum16(code);
  const trOfs = HEADER_LEN + codeLen;
  img[trOfs] = (hsum >> 8) & 0xFF;
  img[trOfs + 1] = hsum & 0xFF;
  img[trOfs + 2] = (csum >> 8) & 0xFF;
  img[trOfs + 3] = csum & 0xFF;

  // Optional V3b OSD slot 0 (10,010 B at 0x1A000)
  if (withOsd) {
    for (let i = 0; i < OSD_LOGO_RAW_LEN; i++) {
      img[OSD_SLOT0_OFFSET + i] = i % 2 === 0 ? 0x5A : 0x00;
    }
  }

  return img;
}

// =========================================================================
// Mock WebHID HIDDevice implementing exact MS213x firmware behavior
// =========================================================================

function makeCollections({ numbered = true, report3Len = 4095, splitReport3 = false } = {}) {
  if (!numbered) {
    return [
      {
        usagePage: 0xFF00,
        usage: 0x0001,
        featureReports: [
          { reportId: 0, items: [{ reportSize: 8, reportCount: 8 }] },
        ],
      },
    ];
  }
  const featureReports = [
    { reportId: 1, items: [{ reportSize: 8, reportCount: 8 }] },
    { reportId: 2, items: [{ reportSize: 8, reportCount: 63 }] },
  ];
  if (report3Len !== null) {
    if (splitReport3) {
      featureReports.push({
        reportId: 3,
        items: [
          { reportSize: 8, reportCount: 2048 },
          { reportSize: 8, reportCount: 2048 },
        ],
      });
    } else {
      featureReports.push({
        reportId: 3,
        items: [{ reportSize: 8, reportCount: report3Len }],
      });
    }
  }
  return [{ usagePage: 0xFF00, usage: 0x0001, featureReports }];
}

class MockHidDevice {
  constructor({
    vid = MACROSILICON_VID,
    pid = 0x2133,
    productName = 'Mock MS2131S',
    family = ChipFamily.V3,
    numbered = true,
    report3Len = 4095,
    prefixReceiveWithReportId = true,
    unshiftedReport1 = false,
    spiGated = false,
    flashSize = 256 * 1024,
    initialFlash = null,
    openCfg = null,
    openCfg2 = null,
    failBulkRead = false,
    failBulkWrite = false,
    failWrite4 = false,
    corruptReadbackOffset = null,
    disconnectOnRecovery = true,
    disconnectOnColdReset = true,
    nvsBusyPolls = 1,
    nvsFlashOk = true,
    osdStreamBusy = false,
    osdSdramPolls = 0,
    failOsdReport3 = false,
    defaultEdid = null,
  } = {}) {
    this.vendorId = vid;
    this.productId = pid;
    this.productName = productName;
    this.family = family;
    this.opened = false;
    this.collections = makeCollections({ numbered, report3Len });
    this.numbered = numbered;
    this.report3Len = report3Len;
    this.prefixReceiveWithReportId = prefixReceiveWithReportId;
    this.unshiftedReport1 = unshiftedReport1;
    this.failBulkRead = failBulkRead;
    this.failBulkWrite = failBulkWrite;
    this.failWrite4 = failWrite4;
    this.corruptReadbackOffset = corruptReadbackOffset;
    this.disconnectOnRecovery = disconnectOnRecovery;
    this.disconnectOnColdReset = disconnectOnColdReset;

    this.flash = new Uint8Array(flashSize);
    this.flash.fill(0xFF);
    if (initialFlash) {
      this.flash.set(initialFlash.subarray(0, Math.min(initialFlash.length, flashSize)), 0);
    }

    this.xdata = new Uint8Array(0x10000);
    // Chip ID at 0xFF00
    this.xdata[0xFF00] = family === ChipFamily.V3 ? 0xC7 : 0xB7;
    this.xdata[0xFF01] = 0x13;
    this.xdata[0xFF02] = 0x0A;
    // InfoBlock at 0x1FC0
    this.xdata[0x1FC0] = 0x01;
    this.xdata[0x1FC1] = 26;
    this.xdata[0x1FC2] = 4;
    this.xdata[0x1FC3] = 15;
    // PIN_MUX
    this.xdata[REG_PIN_MUX] = spiGated ? 0x00 : 0x10;

    this.sfrs = new Uint8Array(256);
    this.sfrs[SFR_P2] = 0x1C;
    this.sfrs[SFR_P3] = spiGated ? 0x04 : 0x20;
    this.sfrs[SFR_SPIM_CFG] = spiGated ? 0x10 : 0xD0;
    this.sfrs[SFR_SPIM_CMD] = 0x80;
    this.sfrs[SFR_SPIM_CTRL] = 0x00;

    this.openCfg = openCfg
      ? {
          schemaVer: 1,
          targetId: openCfg.targetId,
          capFlags: openCfg.capFlags,
          cfgSource: openCfg.cfgSource ?? 0,
          fwMajor: openCfg.fwMajor ?? 0,
          fwMinor: openCfg.fwMinor ?? 7,
          defaultBody: encodeMscfBody(openCfg.defaultBody || {}),
          liveBody: encodeMscfBody(openCfg.liveBody || openCfg.defaultBody || {}),
        }
      : null;
    this.openCfg2 = openCfg2 ? { cap2Flags: openCfg2.cap2Flags, fwPatch: openCfg2.fwPatch ?? 0 } : null;

    this.nvs = {
      busyLeft: 0,
      busyPollsCfg: nvsBusyPolls,
      flashOk: nvsFlashOk,
      hasSaved: false,
      activeSector: 0,
      activeSlot: 0xFF,
      seqLo: 0,
      lastErr: 0,
      pendingAction: 0,
    };

    this.mixer = {
      capture: 0,
      monitor: 0,
      balance: MIXER_DEF_BALANCE,
      micGain: MIXER_DEF_MIC_GAIN,
      adcVol: MIXER_DEF_ADC_VOL,
      hpVol: MIXER_DEF_HP_VOL,
      micMute: false,
      hpMute: false,
      micPlugged: true,
      codecInited: true,
      uacOutActive: true,
    };

    this.defaultEdid = defaultEdid ? new Uint8Array(defaultEdid) : null;
    if (this.defaultEdid) {
      this.xdata.set(this.defaultEdid.subarray(0, 256), XRAM_EDID_SHADOW);
    }
    this.edidCmdLog = [];

    this.testgen = {
      mode: 0,
      force: false,
      active: false,
      curFormat: 1,
    };

    this.osd = {
      valid: false,
      armed: false,
      force: false,
      streamBusy: osdStreamBusy,
      sdramPollsLeft: osdSdramPolls,
      sdramPollsCfg: osdSdramPolls,
      failReport3: failOsdReport3,
      expectedLen: 0,
      remaining: 0,
      buf: [],
      reportsSeen: [],
    };

    this.txCtrl = {
      txBlankEn: false,
      capBlankEn: false,
      blankOpts: 0,
      blankRgb: [0xFF, 0xFF, 0xFF],
      avmuteEn: false,
      modeFlags: 0,
      audSrc: 0,
      audVol: 0,
      audFlags: 0,
      capPattern: TX_CAP_PAT_DEF_HW,
      txActive: true,
      txHpd: true,
      txIsDvi: false,
      freezeFrame: false,
    };

    this.lastReply = new Uint8Array(8);
    this.burstBuf = new Uint8Array(4096);
    this.bulkArm = null;
    this.txLog = [];
    this.spiOpcodesSeen = [];
    this.coldResetCount = 0;
    this.recoveryEnterCount = 0;
    this.erasedSectors = [];
  }

  async open() {
    this.opened = true;
  }

  async close() {
    this.opened = false;
  }

  _wrapReceive(reportId, payload) {
    if (this.prefixReceiveWithReportId && reportId !== 0) {
      const buf = new Uint8Array(payload.length + 1);
      buf[0] = reportId;
      buf.set(payload, 1);
      return new DataView(buf.buffer);
    }
    return new DataView(payload.slice().buffer);
  }

  _spiIsGated() {
    return (this.sfrs[SFR_SPIM_CFG] & 0xD0) !== 0xD0 || (this.xdata[REG_PIN_MUX] & 0x10) === 0;
  }

  async sendFeatureReport(reportId, data) {
    const bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice();
    this.txLog.push({ reportId, data: bytes });

    if (reportId === BULK_REPORT2_ID || reportId === BULK_REPORT_ID) {
      if (this.osd.armed && this.osd.remaining > 0) {
        if (reportId === BULK_REPORT_ID && this.osd.failReport3) {
          throw new Error('Mock OSD Report 3 STALL');
        }
        const take = Math.min(bytes.length, this.osd.remaining);
        for (let i = 0; i < take; i++) this.osd.buf.push(bytes[i]);
        this.osd.remaining -= take;
        this.osd.reportsSeen.push({ reportId, len: take });
        if (this.osd.remaining === 0) this.osd.armed = false;
        return;
      }
    }

    if (reportId === BULK_REPORT_ID) {
      if (this.failBulkWrite) {
        throw new Error('Mock bulk write failure');
      }
      if (!this.bulkArm) {
        throw new Error('Report 3 write without 0xE7 arm');
      }
      const { offset, len } = this.bulkArm;
      this.bulkArm = null;
      for (let i = 0; i < len; i++) {
        this.flash[offset + i] &= bytes[i];
      }
      return;
    }

    const op = bytes[0];
    const reply = new Uint8Array(8);

    if (
      op === OP_FLASH_SIZE ||
      op === OP_READ_FLASH_8 ||
      op === OP_READ_FLASH_BURST ||
      op === OP_BULK_FLASH_ARM
    ) {
      this.spiOpcodesSeen.push(op);
      if (this._spiIsGated()) {
        throw new Error(`Simulated MS2130S EP0 hang on SPI opcode 0x${op.toString(16)}`);
      }
    }

    switch (op) {
      case OP_READ_DATA: {
        const addr = (bytes[1] << 8) | bytes[2];
        reply[0] = OP_READ_DATA;
        reply[1] = bytes[1];
        reply[2] = bytes[2];
        for (let i = 0; i < 4; i++) {
          reply[3 + i] = this.xdata[(addr + i) & 0xFFFF];
        }
        break;
      }
      case OP_WRITE_DATA: {
        const addr = (bytes[1] << 8) | bytes[2];
        if (addr === 0xDDFF && bytes[3] === 0x5A) {
          return;
        }
        this.xdata[addr] = bytes[3];
        return;
      }
      case OP_READ_SFR: {
        reply[0] = OP_READ_SFR;
        reply[1] = bytes[1];
        reply[2] = this.sfrs[bytes[1]];
        break;
      }
      case OP_WRITE_SFR: {
        this.sfrs[bytes[1]] = bytes[2];
        return;
      }
      case OP_FLASH_SIZE: {
        const sz = this.flash.length;
        if (this.family === ChipFamily.V3) {
          reply[0] = OP_FLASH_SIZE;
          reply[1] = (sz >>> 24) & 0xFF;
          reply[2] = (sz >>> 16) & 0xFF;
          reply[3] = (sz >>> 8) & 0xFF;
          reply[4] = sz & 0xFF;
        } else {
          reply[0] = OP_FLASH_SIZE;
          reply[1] = OP_FLASH_SIZE;
          reply[2] = (sz >>> 24) & 0xFF;
          reply[3] = (sz >>> 16) & 0xFF;
          reply[4] = (sz >>> 8) & 0xFF;
          reply[5] = sz & 0xFF;
        }
        break;
      }
      case OP_READ_FLASH_8: {
        const ofs = (bytes[1] << 16) | (bytes[2] << 8) | bytes[3];
        for (let i = 0; i < 8; i++) {
          let val = this.flash[ofs + i] ?? 0xFF;
          if (this.corruptReadbackOffset !== null && ofs + i === this.corruptReadbackOffset) {
            val ^= 0xFF;
          }
          reply[i] = val;
        }
        break;
      }
      case OP_READ_FLASH_BURST: {
        if (bytes[1] === 0x01) {
          const ofs = (bytes[2] << 16) | (bytes[3] << 8) | bytes[4];
          const len = (bytes[5] << 8) | bytes[6];
          for (let i = 0; i < len; i++) {
            let val = this.flash[ofs + i] ?? 0xFF;
            if (this.corruptReadbackOffset !== null && ofs + i === this.corruptReadbackOffset) {
              val ^= 0xFF;
            }
            this.burstBuf[i] = val;
          }
          reply.set(bytes);
        } else {
          const drainOfs = (bytes[5] << 8) | bytes[6];
          reply.set(this.burstBuf.subarray(drainOfs, drainOfs + 8));
        }
        break;
      }
      case OP_BULK_FLASH_ARM: {
        const ofs = ((bytes[1] << 24) | (bytes[2] << 16) | (bytes[3] << 8) | bytes[4]) >>> 0;
        const len = (bytes[5] << 8) | bytes[6];
        this.bulkArm = { offset: ofs, len };
        return;
      }
      case OP_ERASE_PENDING_GET: {
        this.bulkArm = null;
        reply[0] = OP_ERASE_PENDING_GET;
        reply[1] = OP_ERASE_PENDING_GET;
        reply[2] = 0;
        break;
      }
      case OP_ERASE_SECTOR: {
        const ofs = ((bytes[1] << 16) | (bytes[2] << 8) | bytes[3]) & ~0xFFF;
        this.erasedSectors.push(ofs);
        this.flash.fill(0xFF, ofs, Math.min(ofs + SECTOR_SIZE, this.flash.length));
        return;
      }
      case OP_WRITE_FLASH_4: {
        if (this.failWrite4) {
          // Simulate silent failure leaving flash unchanged (or partial)
          return;
        }
        const ofs = (bytes[1] << 16) | (bytes[2] << 8) | bytes[3];
        for (let i = 0; i < 4; i++) {
          this.flash[ofs + i] &= bytes[4 + i];
        }
        return;
      }
      case OP_WRITE_FLASH_1: {
        const ofs = (bytes[1] << 16) | (bytes[2] << 8) | bytes[3];
        this.flash[ofs] &= bytes[4];
        return;
      }
      case OP_HID_ONLY_SET: {
        const isCold =
          bytes[0] === COLD_RESET_MAGIC[0] &&
          bytes[1] === COLD_RESET_MAGIC[1] &&
          bytes[2] === COLD_RESET_MAGIC[2] &&
          bytes[3] === COLD_RESET_MAGIC[3];
        if (isCold) {
          this.coldResetCount++;
          if (this.disconnectOnColdReset) {
            throw new Error('USB device disconnected during cold reset');
          }
          return;
        }
        if (bytes[1] === 0x01) {
          this.recoveryEnterCount++;
          if (this.disconnectOnRecovery) {
            throw new Error('USB device disconnected for recovery re-enumeration');
          }
        }
        return;
      }
      case OP_OPEN_CFG: {
        this._handleOpenCfg(bytes, reply);
        break;
      }
      default:
        reply.set(bytes);
    }

    this.lastReply = reply;
  }

  _handleOpenCfg(req, reply) {
    if (!this.openCfg) {
      // Stock firmware echoes command unchanged
      reply.set(req);
      return;
    }
    const sub = req[1];
    reply[0] = OP_OPEN_CFG;
    reply[1] = sub | OPEN_CFG_ACK_MASK;

    switch (sub) {
      case OPEN_CFG_SUB_GET_INFO:
        reply[2] = this.openCfg.schemaVer;
        reply[3] = this.openCfg.targetId;
        reply[4] = this.openCfg.capFlags;
        reply[5] = this.openCfg.cfgSource;
        reply[6] = this.openCfg.fwMajor;
        reply[7] = this.openCfg.fwMinor;
        break;
      case OPEN_CFG_SUB_GET_INFO2:
        if (!this.openCfg2) {
          reply[7] = 1; // CFG_ERR_BAD_KEY
        } else {
          reply[2] = this.openCfg2.cap2Flags;
          reply[3] = this.openCfg2.fwPatch;
          reply[7] = 0;
        }
        break;
      case OPEN_CFG_SUB_GET_LIVE:
      case OPEN_CFG_SUB_GET_DEFAULT: {
        const ofs = req[2];
        const src = sub === OPEN_CFG_SUB_GET_LIVE ? this.openCfg.liveBody : this.openCfg.defaultBody;
        reply[2] = ofs;
        reply.set(src.subarray(ofs, ofs + 4), 3);
        reply[7] = 0;
        break;
      }
      case OPEN_CFG_SUB_SET_KEY: {
        const keyId = req[2];
        const val = req[3];
        reply[2] = keyId;
        if (this.openCfg.cfgSource === 3) {
          reply[7] = 4; // recovery
          return;
        }
        this.openCfg.liveBody[keyId] = val;
        this.openCfg.cfgSource = 1; // ram_override
        reply[3] = val;
        reply[7] = 0;
        break;
      }
      case OPEN_CFG_SUB_RESET_RAM:
        if (this.openCfg.cfgSource === 3) {
          reply[7] = 4;
          return;
        }
        this.openCfg.liveBody.set(this.openCfg.defaultBody);
        this.openCfg.cfgSource = 0;
        reply[7] = 0;
        break;
      case OPEN_CFG_SUB_EDID_CMD: {
        const act = req[2];
        const ticks = req[3];
        reply[2] = act;
        reply[3] = ticks;
        if (this.openCfg.cfgSource === 3) {
          reply[7] = 4;
          return;
        }
        this.edidCmdLog.push({ action: act, ticks });
        if (act === 1) {
          this.xdata.set(this.xdata.subarray(XRAM_EDID_STAGE, XRAM_EDID_STAGE + 256), XRAM_EDID_SHADOW);
        } else if (act === 0 && this.defaultEdid) {
          this.xdata.set(this.defaultEdid.subarray(0, 256), XRAM_EDID_SHADOW);
        }
        reply[7] = 0;
        break;
      }
      case OPEN_CFG_SUB_MIXER_GET: {
        const page = req[2];
        reply[2] = page;
        if (page === 0) {
          reply[3] = this.mixer.capture;
          reply[4] = this.mixer.monitor;
          reply[5] = this.mixer.balance;
          reply[6] =
            (this.mixer.micMute ? MIXER_FLAG_MIC_MUTE : 0) |
            (this.mixer.hpMute ? MIXER_FLAG_HP_MUTE : 0) |
            (this.mixer.micPlugged ? MIXER_FLAG_MIC_PLUGGED : 0) |
            (this.mixer.codecInited ? MIXER_FLAG_CODEC_INITED : 0) |
            (this.mixer.uacOutActive ? MIXER_FLAG_UAC_OUT_ACTIVE : 0);
        } else {
          reply[3] = this.mixer.micGain;
          reply[4] = this.mixer.adcVol;
          reply[5] = this.mixer.hpVol;
          reply[6] = 0;
        }
        reply[7] = 0;
        break;
      }
      case OPEN_CFG_SUB_MIXER_SET: {
        const paramId = req[2];
        const val = req[3];
        reply[2] = paramId;
        reply[3] = val;
        if (this.openCfg.cfgSource === 3) {
          reply[7] = 4;
          return;
        }
        switch (paramId) {
          case MixerParam.CAPTURE: this.mixer.capture = val; break;
          case MixerParam.MONITOR: this.mixer.monitor = val; break;
          case MixerParam.BALANCE: this.mixer.balance = val; break;
          case MixerParam.MIC_GAIN: this.mixer.micGain = val; break;
          case MixerParam.MIC_MUTE: this.mixer.micMute = val !== 0; break;
          case MixerParam.ADC_VOL: this.mixer.adcVol = val; break;
          case MixerParam.HP_VOL: this.mixer.hpVol = val; break;
          case MixerParam.HP_MUTE: this.mixer.hpMute = val !== 0; break;
          case MixerParam.RESET:
            this.mixer.capture = 0;
            this.mixer.monitor = 0;
            this.mixer.balance = MIXER_DEF_BALANCE;
            this.mixer.micGain = MIXER_DEF_MIC_GAIN;
            this.mixer.adcVol = MIXER_DEF_ADC_VOL;
            this.mixer.hpVol = MIXER_DEF_HP_VOL;
            this.mixer.micMute = false;
            this.mixer.hpMute = false;
            break;
          default:
            reply[7] = 1;
            return;
        }
        reply[7] = 0;
        break;
      }
      case OPEN_CFG_SUB_TESTGEN: {
        const act = req[2];
        if (act === 1) {
          if (this.openCfg.cfgSource === 3) {
            reply[7] = 4;
            return;
          }
          this.testgen.mode = req[3];
          this.testgen.force = (req[4] & 0x01) !== 0 && req[3] !== 0;
          this.testgen.active = req[3] !== 0;
        }
        reply[2] = this.testgen.mode;
        reply[3] = this.testgen.force ? 0x01 : 0x00;
        reply[4] = this.testgen.active ? 1 : 0;
        reply[5] = this.testgen.curFormat;
        reply[7] = 0;
        break;
      }
      case OPEN_CFG_SUB_OSD_CMD: {
        const act = req[2];
        if (act === 1) {
          this.osd.expectedLen = (req[3] << 8) | req[4];
          this.osd.remaining = this.osd.expectedLen;
          this.osd.armed = true;
          this.osd.buf = [];
          this.osd.reportsSeen = [];
          this.osd.sdramPollsLeft = this.osd.sdramPollsCfg;
        } else if (act === 2) {
          this.osd.armed = false;
          this.osd.valid = true;
          this.osd.force = (req[3] & 0x01) !== 0;
        } else if (act === 3) {
          this.osd.armed = false;
          this.osd.valid = false;
          this.osd.force = false;
          this.osd.remaining = 0;
          this.osd.buf = [];
        } else if (act === 0 && this.osd.sdramPollsLeft > 0) {
          this.osd.sdramPollsLeft--;
        }
        const sdramReady = this.osd.sdramPollsLeft === 0;
        reply[2] =
          (this.osd.valid ? 0x01 : 0) |
          (this.osd.armed ? 0x02 : 0) |
          (this.osd.force ? 0x04 : 0) |
          (this.osd.streamBusy ? 0x08 : 0) |
          (sdramReady ? 0x10 : 0);
        reply[3] = (this.osd.remaining >> 8) & 0xFF;
        reply[4] = this.osd.remaining & 0xFF;
        reply[7] = 0;
        break;
      }
      case OPEN_CFG_SUB_NVS_CMD: {
        const act = req[2];
        if (act === 0) {
          if (this.nvs.busyLeft > 0) {
            this.nvs.busyLeft--;
            if (this.nvs.busyLeft === 0) {
              if (this.nvs.pendingAction === 1) {
                this.nvs.hasSaved = true;
                this.nvs.txSaved = Boolean(this.openCfg2 && (this.openCfg2.cap2Flags & CAP2_TX_CTRL));
                this.nvs.activeSlot = this.nvs.activeSlot === 0xFF ? 0 : (this.nvs.activeSlot + 1) & 0x7F;
                this.nvs.seqLo = (this.nvs.seqLo + 1) & 0xFF;
                this.openCfg.cfgSource = 4;
              } else if (this.nvs.pendingAction === 2) {
                this.nvs.hasSaved = false;
                this.nvs.txSaved = false;
                this.nvs.activeSlot = 0xFF;
                this.openCfg.liveBody.set(this.openCfg.defaultBody);
                this.openCfg.cfgSource = 0;
              }
              this.nvs.pendingAction = 0;
            }
          }
          reply[2] = this.nvs.busyLeft > 0 ? 2 : 0;
          reply[3] = this.nvs.lastErr;
          reply[4] =
            (this.nvs.hasSaved ? 1 : 0) |
            (this.nvs.flashOk ? 2 : 0) |
            (this.nvs.activeSector ? 4 : 0) |
            (this.nvs.txSaved ? 16 : 0);
          reply[5] = this.nvs.activeSlot;
          reply[6] = this.nvs.seqLo;
          reply[7] = 0;
        } else {
          if (!this.nvs.flashOk) {
            reply[2] = 0;
            reply[3] = 2; // flash_size
            reply[7] = 3; // unsupported
            return;
          }
          this.nvs.pendingAction = act;
          this.nvs.busyLeft = this.nvs.busyPollsCfg;
          this.nvs.lastErr = 0;
          reply[2] = 1; // pending
          reply[3] = 0;
          reply[4] = (this.nvs.hasSaved ? 1 : 0) | (this.nvs.flashOk ? 2 : 0);
          reply[5] = this.nvs.activeSlot;
          reply[6] = this.nvs.seqLo;
          reply[7] = 0;
        }
        break;
      }
      case OPEN_CFG_SUB_TX_CTRL: {
        const act = req[2];
        const arg0 = req[3];
        const arg1 = req[4];
        const hasTx = (this.openCfg.capFlags & CAP_HDMI_TX) !== 0;
        const isS = (this.openCfg.capFlags & CAP_S_SERIES) !== 0;
        const buildBlankSt = () =>
          ((this.txCtrl.blankOpts & 0x07) << 1) |
          (this.txCtrl.txBlankEn ? 0x01 : 0) |
          (this.txCtrl.avmuteEn ? 0x10 : 0) |
          (hasTx && this.txCtrl.txActive ? 0x20 : 0) |
          (hasTx && this.txCtrl.txHpd ? 0x40 : 0) |
          (this.txCtrl.capBlankEn ? 0x80 : 0);
        if (act === TxAct.GET) {
          reply[2] = arg0;
          if (arg0 === 0) {
            reply[3] = buildBlankSt();
            reply[4] = this.txCtrl.blankRgb[0];
            reply[5] = this.txCtrl.blankRgb[1];
            reply[6] = this.txCtrl.blankRgb[2];
            reply[7] = 0;
          } else if (arg0 === 1) {
            reply[3] =
              (this.txCtrl.modeFlags & 0x3F) |
              (this.txCtrl.txIsDvi ? 0x40 : 0) |
              (this.txCtrl.freezeFrame ? 0x80 : 0);
            reply[4] = this.txCtrl.audSrc;
            reply[5] = this.txCtrl.audVol;
            reply[6] = (this.txCtrl.audFlags & 0x03) | ((this.txCtrl.capPattern & 0x1F) << 3);
            reply[7] = 0;
          } else {
            reply[7] = 2;
          }
          break;
        }
        if (this.openCfg.cfgSource === 3) {
          reply[7] = 4;
          return;
        }
        if (act === TxAct.SET_PARAM) {
          reply[2] = arg0;
          reply[3] = arg1;
          if (arg0 === TxParam.RESET) {
            this.txCtrl = {
              txBlankEn: false,
              capBlankEn: false,
              blankOpts: 0,
              blankRgb: [0xFF, 0xFF, 0xFF],
              avmuteEn: false,
              modeFlags: 0,
              audSrc: 0,
              audVol: 0,
              audFlags: 0,
              capPattern: TX_CAP_PAT_DEF_HW,
              txActive: true,
              txHpd: true,
              txIsDvi: false,
              freezeFrame: false,
            };
            reply[7] = 0;
            break;
          }
          if (!hasTx && arg0 !== TxParam.BLANK_OPTS && arg0 !== TxParam.CAP_PATTERN && arg0 !== TxParam.CAP_BLANK_EN) {
            reply[7] = 3;
            return;
          }
          if (hasTx && !isS && arg0 === TxParam.AUD_SRC) {
            reply[7] = 3;
            return;
          }
          switch (arg0) {
            case TxParam.TX_BLANK_EN: this.txCtrl.txBlankEn = arg1 !== 0; break;
            case TxParam.BLANK_OPTS: this.txCtrl.blankOpts = arg1 & 0x07; break;
            case TxParam.AVMUTE: this.txCtrl.avmuteEn = arg1 !== 0; break;
            case TxParam.OUT_MODE: this.txCtrl.modeFlags = (this.txCtrl.modeFlags & ~0x03) | (arg1 & 0x03); break;
            case TxParam.HDR_MODE: this.txCtrl.modeFlags = (this.txCtrl.modeFlags & ~0x04) | ((arg1 & 0x01) << 2); break;
            case TxParam.VSIF_MODE: this.txCtrl.modeFlags = (this.txCtrl.modeFlags & ~0x18) | ((arg1 & 0x03) << 3); break;
            case TxParam.AUD_SRC: this.txCtrl.audSrc = arg1 & 0x03; break;
            case TxParam.AUD_VOL: this.txCtrl.audVol = arg1 & 0xFF; break;
            case TxParam.AUD_FLAGS: this.txCtrl.audFlags = arg1 & 0x03; break;
            case TxParam.AUTO_AVMUTE: this.txCtrl.modeFlags = (this.txCtrl.modeFlags & ~0x20) | ((arg1 & 0x01) << 5); break;
            case TxParam.CAP_PATTERN: this.txCtrl.capPattern = arg1; break;
            case TxParam.CAP_BLANK_EN: this.txCtrl.capBlankEn = arg1 !== 0; break;
            default: reply[7] = 1; return;
          }
          reply[7] = 0;
          break;
        }
        if (act === TxAct.SET_BLANK) {
          reply[2] = TxAct.SET_BLANK;
          const txEn = (arg0 & 0x01) !== 0;
          const capEn = (arg0 & 0x20) !== 0;
          if (!hasTx && txEn && !capEn) {
            reply[7] = 3;
            return;
          }
          if ((arg0 & 0x02) !== 0) {
            this.txCtrl.blankRgb = [req[4], req[5], req[6]];
          }
          if ((arg0 & 0x04) !== 0) {
            this.txCtrl.blankOpts = (this.txCtrl.blankOpts & ~0x03) | ((arg0 >> 3) & 0x03);
          }
          this.txCtrl.txBlankEn = hasTx && txEn;
          this.txCtrl.capBlankEn = capEn;
          reply[3] = buildBlankSt() & 0x8F;
          reply[4] = this.txCtrl.blankRgb[0];
          reply[5] = this.txCtrl.blankRgb[1];
          reply[6] = this.txCtrl.blankRgb[2];
          reply[7] = 0;
          break;
        }
        reply[7] = 1;
        break;
      }
      default:
        reply[7] = 1;
    }
  }

  async receiveFeatureReport(reportId) {
    if (reportId === BULK_REPORT_ID) {
      if (this.failBulkRead) {
        throw new Error('Mock bulk read failure');
      }
      if (!this.bulkArm) {
        throw new Error('Report 3 read without 0xE7 arm');
      }
      const { offset, len } = this.bulkArm;
      this.bulkArm = null;
      const out = new Uint8Array(this.report3Len);
      out.fill(0xFF);
      for (let i = 0; i < len; i++) {
        let val = this.flash[offset + i] ?? 0xFF;
        if (this.corruptReadbackOffset !== null && offset + i === this.corruptReadbackOffset) {
          val ^= 0xFF;
        }
        out[i] = val;
      }
      return this._wrapReceive(BULK_REPORT_ID, out);
    }

    // Atomic 0xE7 (len=8) + GET_REPORT(1) for unshifted V2 recovery
    if (this.unshiftedReport1 && this.bulkArm && this.bulkArm.len === 8) {
      const { offset } = this.bulkArm;
      this.bulkArm = null;
      const out = new Uint8Array(8);
      for (let i = 0; i < 8; i++) {
        out[i] = this.flash[offset + i] ?? 0xFF;
      }
      return this._wrapReceive(reportId, out);
    }

    if (this.unshiftedReport1 && reportId === 1) {
      // Stock non-S V2 recovery overwrites cmd_buf[0] with 0x01 without shifting:
      // logical payload[1..7] sit at wire[1..7] (so after stripping reportId 0x01, rx[0..6] = reply[1..7])
      const unshifted = new Uint8Array(8);
      unshifted.set(this.lastReply.subarray(1, 8), 0);
      unshifted[7] = 0xAA;
      return this._wrapReceive(1, unshifted);
    }

    return this._wrapReceive(reportId, this.lastReply);
  }
}

// =========================================================================
// 1. Protocol & Safety Guard Tests (proto.js)
// =========================================================================

test('proto: Report 0 refused on S-series and recovery PIDs, banned opcodes rejected', () => {
  const rd = encodeReadData(0xFF00);
  for (const pid of [0x2132, 0x2133, 0x0001]) {
    assert.throws(
      () => validateReadOnlyReport(0x00, rd, MACROSILICON_VID, pid, Framing.UNNUMBERED_REPORT0),
      /Refusing Report ID 0/
    );
  }

  // Banned chip-erase opcodes 0xFE and 0xFF must always be rejected
  for (const banned of [OP_ERASE_CHIP, OP_ERASE_DEFER]) {
    const pkt = new Uint8Array([banned, 0, 0, 0, 0, 0, 0, 0]);
    assert.throws(
      () => validateFlashReport(0x01, pkt, MACROSILICON_VID, 0x0001, Framing.NUMBERED_REPORT1, ChipFamily.V3),
      /Permanently banned chip-erase/
    );
    assert.throws(
      () => validateReadOnlyReport(0x01, pkt, MACROSILICON_VID, 0x2133, Framing.NUMBERED_REPORT1),
      /Forbidden read-only opcode/
    );
  }

  // writeFlash4 uses exact opcode 0x34 (NOT 0xFF!)
  const wf4 = encodeWriteFlash4(0x001234, new Uint8Array([0xDE, 0xAD, 0xBE, 0xEF]));
  assert.deepEqual(Array.from(wf4), [0x34, 0x00, 0x12, 0x34, 0xDE, 0xAD, 0xBE, 0xEF]);
  validateFlashReport(0x01, wf4, MACROSILICON_VID, 0x0001, Framing.NUMBERED_REPORT1, ChipFamily.V3);

  // writeFlash1 uses 0xF6, eraseSector aligns to 4 KiB and uses 0xFB
  const wf1 = encodeWriteFlash1(0x000055, 0x42);
  assert.deepEqual(Array.from(wf1), [0xF6, 0x00, 0x00, 0x55, 0x42, 0, 0, 0]);
  const er = encodeEraseSector(0x001234);
  assert.deepEqual(Array.from(er), [0xFB, 0x00, 0x10, 0x00, 0, 0, 0, 0]);

  // IDATA write (< 0x0100) forbidden
  assert.throws(() => encodeWriteData(0x0033, 1), /IDATA/);
  assert.throws(
    () => validateFlashReport(0x01, new Uint8Array([OP_WRITE_DATA, 0x00, 0x33, 1, 0, 0, 0, 0]), MACROSILICON_VID, 0x0001, Framing.NUMBERED_REPORT1),
    /Forbidden IDATA write/
  );

  // SFR whitelists: 0xFD is readable on V3 only, NEVER writable; 0xFF NEVER readable/writable
  assert.equal(isSfrReadable(ChipFamily.V3, 0xFD), true);
  assert.equal(isSfrReadable(ChipFamily.V2, 0xFD), false);
  assert.equal(isSfrWritable(ChipFamily.V3, 0xFD), false);
  assert.equal(isSfrReadable(ChipFamily.V3, 0xFF), false);
  assert.equal(isSfrWritable(ChipFamily.V3, 0xFF), false);
  assert.throws(() => encodeWriteSfr(0xFD, 0, ChipFamily.V3), /Unwritable SFR/);
  assert.throws(() => encodeWriteSfr(0xFA, 0, ChipFamily.V2), /Unwritable SFR/);

  // 0xE7 mem_sel != 0 rejected, and 0xE7 rejected in xfer8
  const badSdram = new Uint8Array([OP_BULK_FLASH_ARM, 0, 0, 0, 0, 0x00, 0x10, 0x01]);
  assert.throws(
    () => validateReadOnlyReport(0x01, badSdram, MACROSILICON_VID, 0x2133, Framing.NUMBERED_REPORT1),
    /Forbidden 0xE7 mem_sel/
  );
  const armOk = encodeBulkFlashArm(0, 4095);
  assert.throws(
    () => validateXfer8Report(0x01, armOk, MACROSILICON_VID, 0x2133, Framing.NUMBERED_REPORT1),
    /0xE7 bulk arm is disallowed in xfer8/
  );

  // Cold reset forbidden on Report 0
  assert.throws(
    () => validateFlashReport(0x00, encodeColdReset(), MACROSILICON_VID, 0x2130, Framing.UNNUMBERED_REPORT0, ChipFamily.V2),
    /Forbidden atomic cold reset/
  );
});

test('proto: CRC-16/CCITT-FALSE, xdataReadStride, decodeFlashSizeCompat, MSCF body', () => {
  // Standard CRC-16/CCITT-FALSE check value for "123456789" is 0x29B1
  const vec = new TextEncoder().encode('123456789');
  assert.equal(crc16CcittFalse(vec), 0x29B1);

  assert.equal(xdataReadStride(ChipFamily.V2, 0xF300), 1);
  assert.equal(xdataReadStride(ChipFamily.V2, 0xF810), 1);
  assert.equal(xdataReadStride(ChipFamily.V3, 0xF810), 4);
  assert.equal(xdataReadStride(ChipFamily.V3, 0xFE10), 1);
  assert.equal(xdataReadStride(ChipFamily.V2, 0xE09C), 4);
  assert.equal(xdataReadStride(ChipFamily.V2, 0xE09D), 1);

  // V3 0xF4 reply: [0xF4, sz3, sz2, sz1, sz0, ...]
  assert.equal(
    decodeFlashSizeCompat(ChipFamily.V3, false, new Uint8Array([0xF4, 0x00, 0x04, 0x00, 0x00, 0, 0, 0])),
    256 * 1024
  );
  // V2 0xF4 reply: [0xF4, 0xF4, sz3, sz2, sz1, sz0, ...]
  assert.equal(
    decodeFlashSizeCompat(ChipFamily.V2, false, new Uint8Array([0x00, 0xF4, 0x00, 0x02, 0x00, 0x00, 0, 0])),
    128 * 1024
  );

  // MSCF body roundtrip with serial override
  const bodyBytes = encodeMscfBody({
    nosig_mode: 1,
    raw_bypass_mode: 2,
    sharpness: 1,
    mjpeg_q_default: 3,
    mjpeg_vehc_mode: 1,
    spdif_out_mode: 1,
    edid_mode: 1,
    pu_brightness: 45,
    pu_contrast: 55,
    pu_hue: 50,
    pu_saturation: 60,
    serial_override: '20260415',
    aspect_mode: 1,
    deinterlace: 1,
    rgb_limit: 2,
    low_latency: 1,
  });
  const decoded = decodeMscfBody(bodyBytes);
  assert.equal(decoded.nosig_mode, 1);
  assert.equal(decoded.raw_bypass_mode, 2);
  assert.equal(decoded.serial_override, '20260415');
  assert.equal(decoded.aspect_mode, 1);
  assert.equal(decoded.deinterlace, 1);
  assert.equal(decoded.rgb_limit, 2);
  assert.equal(decoded.low_latency, 1);
});

// =========================================================================
// 2. Container & MSCF Image Validation Tests (image.js)
// =========================================================================

test('image: validates V2, V3a, V3b+OSD, byte 0x0B hsum16, V3 mirror, MSCF CRC, and target match', async () => {
  // V2 image with non-zero byte 0x0B to verify 0x0B is included in hsum16!
  const v2Mscf = buildMscfBlob({
    targetId: TARGET_MS2130,
    capFlags: CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE,
  });
  const v2Img = buildSyntheticImage({ v3: false, codeLen: 0x3800, hdrReservedB: 0x5A, mscf: v2Mscf });
  const v2Info = await validateFlashImage(v2Img);
  assert.equal(v2Info.family, ChipFamily.V2);
  assert.equal(v2Info.containerKind, ContainerKind.V2_FLAT);
  assert.equal(v2Info.mscf.targetId, TARGET_MS2130);
  assert.equal(v2Info.mscf.crcOk, true);

  // Flipping byte 0x0B MUST break hsum16!
  const v2BadB = v2Img.slice();
  v2BadB[0x0B] ^= 0x01;
  await assert.rejects(() => validateFlashImage(v2BadB), /Corrupt firmware checksum/);

  // Changing build stamp 0x0C..0x0F MUST NOT break hsum16!
  const v2NewStamp = v2Img.slice();
  v2NewStamp[0x0C] = 0x20;
  v2NewStamp[0x0D] = 0x26;
  const v2StampInfo = await validateFlashImage(v2NewStamp);
  assert.equal(v2StampInfo.headerSum, v2Info.headerSum);

  // V3a (98,356 B) and V3b+OSD (116,736 B)
  const v3Mscf = buildMscfBlob({
    targetId: TARGET_MS2131S,
    capFlags: CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD,
  });
  const v3aImg = buildSyntheticImage({ v3: true, withOsd: false, mscf: v3Mscf });
  assert.equal(v3aImg.length, V3_TRAILER_END);
  const v3aInfo = await validateFlashImage(v3aImg);
  assert.equal(v3aInfo.containerKind, ContainerKind.V3_BANKED);
  assert.equal(v3aInfo.hasOsd, false);

  const v3bImg = buildSyntheticImage({ v3: true, withOsd: true, mscf: v3Mscf });
  assert.equal(v3bImg.length, OSD_SLOT0_PADDED_END);
  const v3bInfo = await validateFlashImage(v3bImg);
  assert.equal(v3bInfo.containerKind, ContainerKind.V3B_BANKED_OSD);
  assert.equal(v3bInfo.hasOsd, true);

  // Break V3 mirror (recomputing csum16 so mirror check specifically catches it)
  const v3BadMirror = v3aImg.slice();
  v3BadMirror[HEADER_LEN + V3_BANK0_MIRROR_DST + 5] ^= 0xFF;
  const newCsum = sum16(v3BadMirror, HEADER_LEN, HEADER_LEN + V3_BANKED_CODE_LEN);
  v3BadMirror[HEADER_LEN + V3_BANKED_CODE_LEN + 2] = (newCsum >> 8) & 0xFF;
  v3BadMirror[HEADER_LEN + V3_BANKED_CODE_LEN + 3] = newCsum & 0xFF;
  await assert.rejects(() => validateFlashImage(v3BadMirror), /V3 banked mirror mismatch/);

  // Corrupt MSCF CRC (recomputing container csum16)
  const v3BadCrc = v3aImg.slice();
  v3BadCrc[HEADER_LEN + 0x0200 + 47] ^= 0x01;
  const newCsum2 = sum16(v3BadCrc, HEADER_LEN, HEADER_LEN + V3_BANKED_CODE_LEN);
  v3BadCrc[HEADER_LEN + V3_BANKED_CODE_LEN + 2] = (newCsum2 >> 8) & 0xFF;
  v3BadCrc[HEADER_LEN + V3_BANKED_CODE_LEN + 3] = newCsum2 & 0xFF;
  await assert.rejects(() => validateFlashImage(v3BadCrc), /MSCF CRC-16 mismatch/);

  // Strict chip-match guard: family mismatch is unoverridable; target mismatch refused
  const chipV2 = { vid: 0x345F, pid: 0x2130, family: ChipFamily.V2, chipId: { primaryHex: 'B7 13 0A' }, openCfg: null };
  const chipV3_30s = { vid: 0x345F, pid: 0x2132, family: ChipFamily.V3, chipId: { primaryHex: 'C7 13 0A' }, openCfg: { targetId: TARGET_MS2130S } };
  const chipV3_31s = { vid: 0x345F, pid: 0x2133, family: ChipFamily.V3, chipId: { primaryHex: 'C7 13 0A' }, openCfg: { targetId: TARGET_MS2131S } };

  assert.throws(() => checkTargetIdMatch(v3bInfo, chipV2, true), /Silicon family mismatch/);
  assert.throws(() => checkTargetIdMatch(v3bInfo, chipV3_30s, false), /Target chip mismatch/);
  assert.equal(checkTargetIdMatch(v3bInfo, chipV3_31s, false).ok, true);

  // Full flash dump serial extraction (V2 0x0FC40, V3 0x18040)
  const v2Dump = new Uint8Array(128 * 1024);
  v2Dump.fill(0xFF);
  v2Dump.set(v2Img, 0);
  v2Dump.set([2, 0, 2, 1, 0, 6, 2, 3], FLASH_SERIAL_OFFSET_V2);
  const v2Rep = await parseImage(v2Dump);
  assert.equal(v2Rep.flashSerial.serial, '20210623');
  assert.equal(v2Rep.flashSerial.offset, FLASH_SERIAL_OFFSET_V2);

  const v3Dump = new Uint8Array(256 * 1024);
  v3Dump.fill(0xFF);
  v3Dump.set(v3bImg, 0);
  v3Dump.set([9, 8, 7, 6, 5, 4, 3, 2], FLASH_SERIAL_OFFSET_V3);
  const v3Rep = await parseImage(v3Dump);
  assert.equal(v3Rep.flashSerial.serial, '98765432');
  assert.equal(v3Rep.osdSlots.length, 1);

  // V3 16-byte ASCII serial + 8-byte ASCII fallback + invalid/short rejection
  const v3Ascii16Dump = v3Dump.slice();
  const ascii16 = new TextEncoder().encode('2026122100004321');
  v3Ascii16Dump.set(ascii16, FLASH_SERIAL_OFFSET_V3);
  const v3Ascii16Rep = await parseImage(v3Ascii16Dump);
  assert.equal(v3Ascii16Rep.flashSerial.offset, FLASH_SERIAL_OFFSET_V3);
  assert.equal(v3Ascii16Rep.flashSerial.serial, '2026122100004321');

  const v3Ascii8Dump = v3Dump.slice();
  v3Ascii8Dump.fill(0xFF, FLASH_SERIAL_OFFSET_V3, FLASH_SERIAL_OFFSET_V3 + 16);
  v3Ascii8Dump.set(new TextEncoder().encode('20261221'), FLASH_SERIAL_OFFSET_V3);
  const v3Ascii8Rep = await parseImage(v3Ascii8Dump);
  assert.equal(v3Ascii8Rep.flashSerial.serial, '20261221');

  const v3BadSerialDump = v3Dump.slice();
  v3BadSerialDump[FLASH_SERIAL_OFFSET_V3 + 10] = 0x41; // non-digit 'A'
  assert.equal((await parseImage(v3BadSerialDump)).flashSerial, null);
  assert.equal((await parseImage(v3aImg)).flashSerial, null);
});

test('image: cross-checks real built build/artifacts/*.bin if present', async () => {
  const artDir = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../build/artifacts');
  if (!fs.existsSync(artDir)) return;
  const bins = fs.readdirSync(artDir).filter((f) => f.endsWith('.bin'));
  for (const name of bins) {
    const bytes = fs.readFileSync(path.join(artDir, name));
    const info = await validateFlashImage(bytes);
    assert.ok(info.mscf, `${name} should contain valid MSCF`);
    assert.equal(info.mscf.crcOk, true, `${name} MSCF CRC should pass`);
  }
});

// =========================================================================
// 3. WebHID Framing, DataView Quirks, & SPI Wedge Guard Tests (webhid.js)
// =========================================================================

test('webhid: collection framing detection and Report 0 S-series refusal', () => {
  const v2Alt = {
    vendorId: 0x345F,
    productId: 0x2130,
    collections: makeCollections({ numbered: false }),
  };
  const d0 = inspectDeviceCollections(v2Alt);
  assert.equal(d0.framing, Framing.UNNUMBERED_REPORT0);
  assert.equal(d0.hasBulkReport3, false);

  // Report 0 on S-series / 345f:0001 MUST throw
  for (const pid of [0x2132, 0x2133, 0x0001]) {
    assert.throws(
      () => inspectDeviceCollections({ vendorId: 0x345F, productId: pid, collections: makeCollections({ numbered: false }) }),
      /Refusing unnumbered Report 0/
    );
  }

  // Numbered Report 1 + 4095 B Report 3
  const v3_4095 = inspectDeviceCollections({
    vendorId: 0x345F,
    productId: 0x2133,
    collections: makeCollections({ numbered: true, report3Len: 4095 }),
  });
  assert.equal(v3_4095.framing, Framing.NUMBERED_REPORT1);
  assert.equal(v3_4095.hasReport2, true);
  assert.equal(v3_4095.hasBulkReport3, true);
  assert.equal(v3_4095.report3PayloadLen, 4095);

  // Split 2048 + 2048 = 4096 B Report 3 (Windows vendor S-series descriptor)
  const v3_4096 = inspectDeviceCollections({
    vendorId: 0x345F,
    productId: 0x2132,
    collections: makeCollections({ numbered: true, report3Len: 4096, splitReport3: true }),
  });
  assert.equal(v3_4096.hasBulkReport3, true);
  assert.equal(v3_4096.report3PayloadLen, 4096);
});

test('webhid: cross-OS receiveFeatureReport DataView length quirk normalization', () => {
  // Prefixed (9 B with leading reportId=1) -> strip byte 0
  const prefixed = new DataView(new Uint8Array([0x01, 0xB5, 0xFF, 0x00, 0xC7, 0x13, 0x0A, 0x00, 0x00]).buffer);
  assert.deepEqual(
    Array.from(extractFeaturePayload(prefixed, 1, 8)),
    [0xB5, 0xFF, 0x00, 0xC7, 0x13, 0x0A, 0x00, 0x00]
  );

  // Unprefixed (8 B where byte 0 ALSO happens to be 0x01!) -> MUST NOT strip!
  const unprefixedStartsWith1 = new DataView(new Uint8Array([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]).buffer);
  assert.deepEqual(
    Array.from(extractFeaturePayload(unprefixedStartsWith1, 1, 8)),
    [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]
  );

  // Unnumbered Report 0 (8 B)
  const rep0 = new DataView(new Uint8Array([0x00, 0xF4, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00]).buffer);
  assert.deepEqual(
    Array.from(extractFeaturePayload(rep0, 0, 8)),
    [0x00, 0xF4, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00]
  );

  // Short transfer rejected
  const shortDv = new DataView(new Uint8Array([0x01, 0xB5, 0xFF]).buffer);
  assert.throws(() => extractFeaturePayload(shortDv, 1, 8), /Short or misaligned/);
});

test('webhid: stock MS2130S SPI wedge preflight guard blocks SPI opcodes before transmit', async () => {
  const gatedMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2132,
    family: ChipFamily.V3,
    spiGated: true, // PIN_MUX=0x00, SPIM_CFG=0x10
  });
  const dev = await Ms213xDevice.openAndProbe(gatedMock);
  assert.equal(dev.info.family, ChipFamily.V3);
  assert.equal(dev.info.pinMux, 0x00);
  assert.equal(dev.info.spimCfg, 0x10);

  await assert.rejects(() => dev.flashSize(), /SPI flash gated/);
  await assert.rejects(() => dev.readFlash8(0), /SPI flash gated/);
  await assert.rejects(() => backupFlash(dev), /SPI flash gated/);

  // Zero SPI opcodes may ever reach the device when gated!
  assert.equal(gatedMock.spiOpcodesSeen.length, 0);
});

test('webhid: stock non-S V2 345f:0001 unshifted Report 1 uses 0xE7+Report1 (never 0xF5/0xF7)', async () => {
  const v2Img = buildSyntheticImage({ v3: false, codeLen: 0x0200 });
  const mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x0001,
    family: ChipFamily.V2,
    numbered: true,
    report3Len: null,
    unshiftedReport1: true,
    flashSize: 16 * 1024,
    initialFlash: v2Img,
  });
  const dev = await Ms213xDevice.openAndProbe(mock);
  assert.equal(dev.info.unshiftedReport1, true);
  assert.equal(dev.info.family, ChipFamily.V2);

  const bkp = await backupFlash(dev, { scope: 'image' });
  assert.equal(bkp.method, FlashReadMethod.UNSHIFTED_E7_REPORT1);
  assert.equal(bkp.sha256, await sha256Hex(v2Img));
  assert.equal(mock.spiOpcodesSeen.includes(OP_READ_FLASH_8), false);
  assert.equal(mock.spiOpcodesSeen.includes(OP_READ_FLASH_BURST), false);
});

// =========================================================================
// 4. End-to-End Mock Device Backup + Recovery + Flash + Verify + Config Flows
// =========================================================================

test('flasher: full V3b MS2131S backup -> recovery -> flash -> SHA-256 verify -> cold reset', async () => {
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD;
  const oldImg = buildSyntheticImage({
    v3: true,
    withOsd: false,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: v3Caps, fwVer: [0, 6, 0] }),
  });
  const newImg = buildSyntheticImage({
    v3: true,
    withOsd: true,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: v3Caps, fwVer: [0, 7, 0] }),
  });

  // Step 1: Normal mode device (345f:2133) -> Backup
  const normalMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    numbered: true,
    report3Len: 4095,
    flashSize: 256 * 1024,
    initialFlash: oldImg,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, fwMajor: 0, fwMinor: 6 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 0 },
  });
  const normalDev = await Ms213xDevice.openAndProbe(normalMock);
  const backup = await backupFlash(normalDev, { scope: 'full' });
  assert.equal(backup.length, 256 * 1024);
  assert.equal(backup.method, FlashReadMethod.BULK_REPORT3);
  assert.equal(backup.image.containerKind, ContainerKind.V3_BANKED);
  assert.ok(backup.filename.startsWith('ms213x-backup-ms2131s-'));

  // Step 2: Enter recovery (0xFC 01)
  const recStep = await enterRecovery(normalDev);
  assert.equal(recStep.alreadyInRecovery, false);
  assert.equal(normalMock.recoveryEnterCount, 1);

  // Step 3: Reconnect recovery device (345f:0001) sharing the same SPI flash
  const recMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x0001,
    family: ChipFamily.V3,
    numbered: true,
    report3Len: 4095,
    flashSize: 256 * 1024,
    initialFlash: normalMock.flash,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, cfgSource: 3, fwMajor: 0, fwMinor: 6 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 0 },
  });
  const recDev = await Ms213xDevice.openAndProbe(recMock);
  assert.equal(recDev.isRecoveryMode(), true);
  assert.equal(recDev.supportsColdReset(), true);

  // Backup gate enforced when neither completed nor confirmed
  await assert.rejects(
    () => flashImage(recDev, newImg, { backupCompleted: false, backupConfirmed: false }),
    /backup is required/i
  );

  // Step 4: Flash & Verify 100% SHA-256
  const report = await flashImage(recDev, newImg, {
    imageName: 'ms2131s.bin',
    backupCompleted: true,
  });
  assert.equal(report.writeMethod, FlashWriteMethod.BULK_REPORT3);
  assert.equal(report.readbackMethod, FlashReadMethod.BULK_REPORT3);
  assert.equal(report.imageSha256, await sha256Hex(newImg));
  assert.equal(report.readbackSha256, report.imageSha256);
  assert.equal(report.sectorsErased, Math.ceil(newImg.length / SECTOR_SIZE));
  assert.equal(report.supportsColdReset, true);

  // Verify zero chip-erase opcodes (0xFE / 0xFF) were ever transmitted
  assert.equal(
    recMock.txLog.some((t) => t.reportId === 1 && (t.data[0] === OP_ERASE_CHIP || t.data[0] === OP_ERASE_DEFER)),
    false
  );

  // Verify sector 0 (0x000000..0x000FFF) is programmed LAST after all higher sectors
  const bulkWriteOffsets = [];
  for (let i = 0; i + 1 < recMock.txLog.length; i++) {
    const t = recMock.txLog[i];
    const next = recMock.txLog[i + 1];
    if (t.reportId === 1 && t.data[0] === 0xE7 && next.reportId === 3) {
      const ofs = (t.data[2] << 16) | (t.data[3] << 8) | t.data[4];
      bulkWriteOffsets.push(ofs);
    }
  }
  assert.ok(bulkWriteOffsets.length > 2);
  const firstSector0Idx = bulkWriteOffsets.findIndex((o) => o < SECTOR_SIZE);
  const lastUpperIdx = bulkWriteOffsets.findLastIndex((o) => o >= SECTOR_SIZE);
  assert.ok(firstSector0Idx > 0 && lastUpperIdx < firstSector0Idx, `sector 0 not written last: ${bulkWriteOffsets}`);

  // Step 5: Atomic cold reset (0xFC 5A A5 3C)
  const reboot = await rebootAfterFlash(recDev);
  assert.equal(reboot.coldReset, true);
  assert.equal(reboot.replugRequired, false);
  assert.equal(recMock.coldResetCount, 1);
});

test('flasher: V2 MS2130 Report 0 backup + recovery 0x34 4B flash preserves 0x00FC40 serial', async () => {
  const v2Caps = CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE;
  const newV2 = buildSyntheticImage({
    v3: false,
    codeLen: 0x2000, // 8 KiB -> erases only 3 sectors (0x0000..0x2FFF), preserving 0x00FC40!
    mscf: buildMscfBlob({ targetId: TARGET_MS2130, capFlags: v2Caps }),
  });

  // Normal mode V2 (unnumbered Report 0) with per-unit serial at 0x00FC40
  const normalMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2130,
    family: ChipFamily.V2,
    numbered: false,
    report3Len: null,
    flashSize: 128 * 1024,
  });
  normalMock.flash.set([2, 0, 2, 1, 0, 6, 2, 3], FLASH_SERIAL_OFFSET_V2);

  const normalDev = await Ms213xDevice.openAndProbe(normalMock);
  assert.equal(normalDev.info.framing, Framing.UNNUMBERED_REPORT0);
  const bkp = await backupFlash(normalDev, { scope: 'full' });
  assert.equal(bkp.method, FlashReadMethod.BURST_4K_F7);

  // Recovery mode V2 (numbered Report 1, no Report 3 -> uses 0x34 4-byte write)
  const recMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x0001,
    family: ChipFamily.V2,
    numbered: true,
    report3Len: null,
    flashSize: 128 * 1024,
    initialFlash: normalMock.flash,
    openCfg: { targetId: TARGET_MS2130, capFlags: v2Caps, cfgSource: 3 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET },
  });
  const recDev = await Ms213xDevice.openAndProbe(recMock);
  const report = await flashImage(recDev, newV2, {
    imageName: 'ms2130.bin',
    backupConfirmed: true,
  });
  assert.equal(report.writeMethod, FlashWriteMethod.WRITE_4B);
  assert.equal(report.sectorsErased, 3);
  assert.equal(report.readbackSha256, await sha256Hex(newV2));

  // Verify per-unit serial at 0x00FC40 is completely untouched!
  assert.deepEqual(
    Array.from(recMock.flash.subarray(FLASH_SERIAL_OFFSET_V2, FLASH_SERIAL_OFFSET_V2 + 8)),
    [2, 0, 2, 1, 0, 6, 2, 3]
  );

  // Verify 0x34 4-byte write also programs sector 0 LAST after upper sectors
  const w4Offsets = recMock.txLog
    .filter((t) => t.reportId === 1 && t.data[0] === 0x34)
    .map((t) => (t.data[1] << 16) | (t.data[2] << 8) | t.data[3]);
  const w4FirstSec0 = w4Offsets.findIndex((o) => o < SECTOR_SIZE);
  const w4LastUpper = w4Offsets.findLastIndex((o) => o >= SECTOR_SIZE);
  assert.ok(w4FirstSec0 > 0 && w4LastUpper < w4FirstSec0);
});

test('flasher: V2 64563B (codeLen=0xFBFF) read-modify-preserves 0x00FC40 serial and tail across sector 0xF000 erase', async () => {
  const v2Caps = CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE;
  const fullV2 = buildSyntheticImage({
    v3: false,
    codeLen: 0xFBFF, // 64,563 B -> erases 16 sectors (0x00000..0x10000)
    mscf: buildMscfBlob({ targetId: TARGET_MS2130, capFlags: v2Caps }),
  });
  assert.equal(fullV2.length, 0x0FC33);
  const serial = [9, 1, 4, 5, 3, 3, 9, 4];
  const sentinelOfs = 0x00FF00;
  const sentinel = [0xA5, 0x5A, 0x3C];

  for (const [report3Len, wantMethod] of [
    [4095, FlashWriteMethod.BULK_REPORT3],
    [null, FlashWriteMethod.WRITE_4B],
  ]) {
    const initialFlash = new Uint8Array(256 * 1024).fill(0xFF);
    initialFlash.set(serial, FLASH_SERIAL_OFFSET_V2);
    initialFlash.set(sentinel, sentinelOfs);
    initialFlash.set([0x4E, 0x56, 0x01, 0x01], 0x10000);

    const recMock = new MockHidDevice({
      vid: 0x345F,
      pid: 0x0001,
      family: ChipFamily.V2,
      numbered: true,
      report3Len,
      flashSize: 256 * 1024,
      initialFlash,
      openCfg: { targetId: TARGET_MS2130, capFlags: v2Caps, cfgSource: 3 },
      openCfg2: { cap2Flags: CAP2_COLD_RESET },
    });
    const recDev = await Ms213xDevice.openAndProbe(recMock);
    const report = await flashImage(recDev, fullV2, {
      imageName: 'ms2130.bin',
      backupConfirmed: true,
    });
    assert.equal(report.sectorsErased, 16);
    assert.equal(report.writeMethod, wantMethod);
    assert.equal(report.readbackSha256, await sha256Hex(fullV2));
    assert.deepEqual(Array.from(recMock.flash.subarray(0, fullV2.length)), Array.from(fullV2));
    assert.deepEqual(
      Array.from(recMock.flash.subarray(FLASH_SERIAL_OFFSET_V2, FLASH_SERIAL_OFFSET_V2 + 8)),
      serial
    );
    assert.deepEqual(
      Array.from(recMock.flash.subarray(sentinelOfs, sentinelOfs + sentinel.length)),
      sentinel
    );
    assert.deepEqual(Array.from(recMock.flash.subarray(0x10000, 0x10004)), [0x4E, 0x56, 0x01, 0x01]);
  }
});

test('flasher: automatic write fallback (Report 3 fail -> 0x34 fail -> 0xF6 1B) and mismatch parks in recovery', async () => {
  const v2Caps = CAP_UVC_XU | CAP_FLASH_SAVE;
  const img = buildSyntheticImage({
    v3: false,
    codeLen: 0x0400,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131, capFlags: v2Caps }),
  });

  // Fallback to 0xF6 1B when both Report 3 and 0x34 fail
  const fbMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x0001,
    family: ChipFamily.V2,
    numbered: true,
    report3Len: 4095,
    flashSize: 64 * 1024,
    failBulkWrite: true,
    failWrite4: true,
    openCfg: { targetId: TARGET_MS2131, capFlags: v2Caps, cfgSource: 3 },
  });
  const fbDev = await Ms213xDevice.openAndProbe(fbMock);
  const rep = await flashImage(fbDev, img, {
    imageName: 'ms2131.bin',
    backupConfirmed: true,
    writeMode: WriteMode.AUTO,
  });
  assert.equal(rep.writeMethod, FlashWriteMethod.WRITE_1B);
  assert.equal(rep.readbackSha256, await sha256Hex(img));

  // Readback SHA-256 mismatch leaves device parked in recovery (zero cold reset)
  const badMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x0001,
    family: ChipFamily.V2,
    numbered: true,
    report3Len: 4095,
    flashSize: 64 * 1024,
    corruptReadbackOffset: 0x0100,
    openCfg: { targetId: TARGET_MS2131, capFlags: v2Caps, cfgSource: 3 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET },
  });
  const badDev = await Ms213xDevice.openAndProbe(badMock);
  await assert.rejects(
    () => flashImage(badDev, img, { backupConfirmed: true }),
    (err) => err.code === 'READBACK_MISMATCH' && err.firstDiffOffset === 0x0100
  );
  assert.equal(badMock.coldResetCount, 0);
});

test('openCfg (0xA0): live config read/set/NVS save/reset and stock/recovery write refusal', async () => {
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_S_SERIES;
  const openMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 2 },
    nvsBusyPolls: 2,
  });
  const dev = await Ms213xDevice.openAndProbe(openMock);
  assert.equal(dev.info.openCfg.targetName, 'ms2131s');
  assert.equal(dev.info.openCfg.cfgSource, 'code_default');

  const live0 = await dev.readLiveCfg();
  const def0 = await dev.readDefaultCfg();
  assert.equal(live0.nosig_mode, 0);
  assert.equal(def0.deinterlace, 0);

  // Set runtime keys
  assert.equal(await dev.setCfgKey(0, 1), 1); // nosig_mode = hold_stream
  assert.equal(await dev.setCfgKey(1, 2), 2); // raw_bypass_mode = 2
  assert.equal(await dev.setCfgKey(2, 1), 1); // sharpness = on
  assert.equal(await dev.setCfgKey(3, 2), 2); // mjpeg_q_default = q55
  assert.equal(await dev.setCfgKey(4, 1), 1); // mjpeg_vehc_mode = stock
  assert.equal(await dev.setCfgKey(5, 1), 1); // spdif_out_mode = on
  assert.equal(await dev.setCfgKey(6, 1), 1); // edid_mode = fallback
  assert.equal(await dev.setCfgKey(20, 1), 1); // deinterlace = bypass

  // aspect_mode=1/2 refused on V3 lacking CAP_ASPECT_MODE
  await assert.rejects(() => dev.setCfgKey(19, 1), /requires firmware capability aspectMode/);
  await assert.rejects(() => dev.setCfgKey(19, 2), /requires firmware capability aspectMode/);
  assert.equal(validateCfgKeyValue(19, 2).name, 'aspect_mode');
  assert.equal(formatCfgKeyValue(19, 2), 'native');
  assert.throws(() => validateCfgKeyValue(19, 3), /expected 0\.\.=2/);

  // Save to NVS (polls busy -> idle)
  const saved = await dev.saveCfgNvs({ pollDelayMs: 0 });
  assert.equal(saved.state, 'idle');
  assert.equal(saved.hasSaved, true);
  assert.equal(saved.activeSlot, 0);
  assert.equal(saved.seqLo, 1);
  assert.equal(dev.info.openCfg.cfgSource, 'flash_nvs');

  // Reset RAM
  await dev.resetRamCfg();
  const liveAfterReset = await dev.readLiveCfg();
  assert.equal(liveAfterReset.nosig_mode, 0);
  assert.equal(liveAfterReset.deinterlace, 0);

  // Erase NVS & reset
  const nvsCleared = await dev.resetSavedNvs({ pollDelayMs: 0 });
  assert.equal(nvsCleared.hasSaved, false);
  assert.equal(nvsCleared.activeSlot, 0xFF);

  // Stock firmware refuses all mutating 0xA0 calls with zero mutating commands sent
  const stockMock = new MockHidDevice({ vid: 0x345F, pid: 0x2133, family: ChipFamily.V3, openCfg: null });
  const stockDev = await Ms213xDevice.openAndProbe(stockMock);
  await assert.rejects(() => stockDev.setCfgKey(0, 1), /not running libre213x/);
  await assert.rejects(() => stockDev.saveCfgNvs({ pollDelayMs: 0 }), /not running libre213x/);
  assert.ok(stockMock.txLog.every((t) => isStrictlyReadOnlyPayload(t.data)));

  // Recovery mode refuses all mutating 0xA0 calls with zero mutating commands sent
  const recMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x0001,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, cfgSource: 3 },
  });
  const recDev = await Ms213xDevice.openAndProbe(recMock);
  await assert.rejects(() => recDev.setCfgKey(0, 1), /refused in recovery mode/i);
  await assert.rejects(() => recDev.saveCfgNvs({ pollDelayMs: 0 }), /refused in recovery mode/i);
  assert.ok(recMock.txLog.every((t) => isStrictlyReadOnlyPayload(t.data)));
});

test('ui: pure Web 1.0 integrity, ASCII, no dark theme, no browser brands across all 4 pages', async () => {
  await import('./js/app.js');
  await import('./js/config_app.js');
  await import('./js/patch_app.js');

  const webDir = path.dirname(new URL(import.meta.url).pathname);
  const indexHtml = fs.readFileSync(path.join(webDir, 'index.html'), 'utf8');
  const flashHtml = fs.readFileSync(path.join(webDir, 'flash.html'), 'utf8');
  const configHtml = fs.readFileSync(path.join(webDir, 'config.html'), 'utf8');
  const patchHtml = fs.readFileSync(path.join(webDir, 'patch.html'), 'utf8');

  assert.equal(fs.existsSync(path.join(webDir, 'style.css')), false);
  assert.equal(fs.existsSync(path.join(webDir, 'color_comparison_ms2131s.png')), false);
  assert.ok(indexHtml.trimEnd().split('\n').length <= 35, 'index.html too long');
  assert.ok(flashHtml.trimEnd().split('\n').length <= 40, 'flash.html too long');

  // Index links and Bellard-style features order (no "WebHID" wording)
  for (const linkText of [
    '<a href="flash.html">Flasher</a>',
    '<a href="config.html">Config &amp; Mixer</a>',
    '<a href="patch.html">Firmware Patcher</a>',
    'Firmware Releases</a>',
    'Documentation</a>',
    'Source Code</a>',
  ]) {
    assert.ok(indexHtml.includes(linkText), `index.html missing link ${linkText}`);
  }
  const featuresIdx = indexHtml.indexOf('<h2>Features</h2>');
  const fossIdx = indexHtml.indexOf('<li>Free and Open Source Firmware!</li>');
  assert.ok(featuresIdx > 0 && fossIdx > featuresIdx, 'index.html must put Free and Open Source Firmware! first under Features');
  assert.ok(
    indexHtml.includes('<li>Live runtime control from the browser or CLI (EDID, audio mixer, OSD, test patterns)</li>'),
    'index.html missing updated live runtime control feature bullet'
  );
  for (const chip of ['MS2130', 'MS2131', 'MS2130S', 'MS2131S']) {
    assert.ok(indexHtml.includes(chip), `index.html missing ${chip}`);
  }

  // Per-page style, no WebHID wording, no dark theme, no browser brand nagging, no external CDNs, no GPL footer in body
  for (const [name, html] of [
    ['index.html', indexHtml],
    ['flash.html', flashHtml],
    ['config.html', configHtml],
    ['patch.html', patchHtml],
  ]) {
    assert.equal(/webhid/i.test(html), false, `${name} must not contain "WebHID" wording`);
    assert.equal(/style\.css/i.test(html), false, `${name} must not link style.css`);
    assert.equal(/\b(chrome|edge|firefox|safari)\b/i.test(html), false, `${name} must not mention browser brands`);
    assert.equal(/prefers-color-scheme:\s*dark|background(?:-color)?:\s*#[0-3]/i.test(html), false, `${name} must not use dark theme`);
    assert.equal(/box-shadow|linear-gradient|radial-gradient/i.test(html), false, `${name} must not use gradients/shadows`);
    assert.equal(/cdn\.|unpkg\.com|jsdelivr|googleapis\.com/i.test(html), false, `${name} must not reference external CDNs`);
    const body = html.slice(html.indexOf('<body>'));
    assert.equal(/GPL|General Public License/i.test(body), false, `${name} must not have GPL footer in body`);
    const bodyText = body.replace(/<[^>]+>/g, ' ').replace(/&[a-z0-9#]+;/gi, '');
    assert.equal(bodyText.includes(';'), false, `${name} must not contain prose semicolons`);
    const styleMatch = html.match(/<style>([\s\S]*?)<\/style>/);
    assert.ok(styleMatch, `${name} missing inline <style>`);
    const styleLines = styleMatch[1].trim().split('\n').filter((l) => l.trim().length > 0);
    assert.ok(styleLines.length <= 5, `${name} inline <style> exceeds 5 lines (${styleLines.length})`);
  }

  // Concise descriptions right under <hr> on all 3 tool pages (no laundry-list slop)
  for (const [name, html, expectedDesc] of [
    [
      'flash.html',
      flashHtml,
      '<hr>\n<p><b>Experimental:</b> Browser backup and flasher. Use <a href="https://github.com/libre213x/libre213x/releases">ms213xtool</a> (<code>cargo install ms213xtool</code>) on Linux/macOS.</p>',
    ],
    [
      'config.html',
      configHtml,
      '<hr>\n<p>Live device settings. Requires libre213x firmware (raw registers work on stock).</p>',
    ],
    [
      'patch.html',
      patchHtml,
      '<hr>\n<p>Edit a libre213x .bin offline and download a patched file.</p>',
    ],
  ]) {
    assert.ok(html.includes(expectedDesc), `${name} missing concise description right under <hr>`);
    assert.ok(html.includes('id="fw-warning"'), `${name} missing non-libre213x warning slot`);
  }

  // Multi-release + manual image selectors on flash.html and patch.html (no auto-select on connect)
  for (const [name, html] of [
    ['flash.html', flashHtml],
    ['patch.html', patchHtml],
  ]) {
    assert.ok(html.includes('id="release-version"'), `${name} missing release-version selector`);
    assert.ok(html.includes('id="release-select"'), `${name} missing release-select selector`);
  }
  const appJs = fs.readFileSync(path.join(webDir, 'js', 'app.js'), 'utf8');
  assert.equal(appJs.includes('selectMatchingVariant'), false, 'app.js must not auto-select release image on connect');

  // Unified nav bar on tool pages
  for (const [name, html, boldLabel] of [
    ['flash.html', flashHtml, '<b>Flasher</b>'],
    ['config.html', configHtml, '<b>Config</b>'],
    ['patch.html', patchHtml, '<b>Patcher</b>'],
  ]) {
    assert.ok(html.includes(boldLabel), `${name} missing current-page bold nav ${boldLabel}`);
    assert.ok(html.includes('href="index.html">Home</a>'), `${name} missing Home nav link`);
    assert.ok(html.includes('releases">Releases</a>'), `${name} missing Releases nav link`);
    assert.ok(html.includes('libre213x">Source Code</a>'), `${name} missing Source Code nav link`);
  }

  // No browser brand names or user-facing "WebHID" strings in UI JS files
  for (const rel of ['js/app.js', 'js/config_app.js', 'js/patch_app.js', 'js/flasher.js', 'js/webhid.js', 'js/edid.js', 'js/presets.js']) {
    const src = fs.readFileSync(path.join(webDir, rel), 'utf8');
    assert.equal(/\b(chrome|edge|firefox|safari)\b/i.test(src), false, `${rel} must not mention browser brands`);
    // Check all single/double/template string literals (excluding import paths like './webhid.js')
    for (const m of src.matchAll(/(["'`])([^"'`\n]*)\1/g)) {
      const lit = m[2];
      if (lit === './webhid.js') continue;
      assert.equal(/webhid/i.test(lit), false, `${rel} contains user-facing WebHID string literal: "${lit}"`);
    }
  }

  // flash.html DOM checks (release-select placed above file-input)
  assert.ok(flashHtml.includes('href="index.html"'), 'flash.html missing back link to index.html');
  assert.ok(flashHtml.includes('src="js/app.js"'), 'flash.html missing js/app.js');
  assert.ok(
    flashHtml.indexOf('id="release-select"') > 0 &&
    flashHtml.indexOf('id="release-select"') < flashHtml.indexOf('id="file-input"'),
    'flash.html must place #release-select right above #file-input'
  );
  for (const id of [
    'btn-connect',
    'device-status',
    'release-select',
    'file-input',
    'image-status',
    'btn-flash',
    'btn-backup',
    'progress',
    'log',
  ]) {
    assert.ok(flashHtml.includes(`id="${id}"`), `flash.html missing id="${id}"`);
  }

  // config.html DOM checks
  assert.ok(configHtml.includes('src="js/config_app.js"'), 'config.html missing js/config_app.js');
  for (const id of [
    'btn-connect',
    'live-status',
    'auto-refresh',
    'sec-presets',
    'cfg-preset',
    'cfg-preset-edid',
    'btn-preset-apply',
    'cfg-preset-summary',
    'sec-config',
    'cfg-rgb_limit',
    'cfg-low_latency',
    'btn-nvs-save',
    'sec-mixer',
    'sec-edid',
    'edid-source',
    'edid-name',
    'edid-preferred',
    'edid-audio',
    'edid-color',
    'edid-custom-box',
    'sec-testgen',
    'sec-raw',
    'log',
  ]) {
    assert.ok(configHtml.includes(`id="${id}"`), `config.html missing id="${id}"`);
  }

  // patch.html DOM checks
  assert.ok(patchHtml.includes('src="js/patch_app.js"'), 'patch.html missing js/patch_app.js');
  for (const id of [
    'bin-input',
    'sec-inspect',
    'sec-presets',
    'p-preset',
    'btn-preset-apply',
    'p-preset-summary',
    'sec-header',
    'sec-mscf',
    'p-rgb_limit',
    'p-low_latency',
    'sec-edid-patch',
    'p-edid-source',
    'p-edid-name',
    'p-edid-preferred',
    'p-edid-audio',
    'p-edid-color',
    'p-edid-custom-box',
    'sec-osd-patch',
    'btn-patch',
    'log',
  ]) {
    assert.ok(patchHtml.includes(`id="${id}"`), `patch.html missing id="${id}"`);
  }
  for (const p of USE_CASE_PRESETS) {
    assert.ok(configHtml.includes(`value="${p.id}"`), `config.html missing preset option ${p.id}`);
    assert.ok(patchHtml.includes(`value="${p.id}"`), `patch.html missing preset option ${p.id}`);
  }

  // Strict 7-bit ASCII check across all web files
  for (const rel of [
    'index.html',
    'flash.html',
    'config.html',
    'patch.html',
    'js/proto.js',
    'js/edid.js',
    'js/presets.js',
    'js/image.js',
    'js/webhid.js',
    'js/flasher.js',
    'js/app.js',
    'js/config_app.js',
    'js/patch_app.js',
  ]) {
    const buf = fs.readFileSync(path.join(webDir, rel));
    for (let i = 0; i < buf.length; i++) {
      assert.ok(buf[i] <= 0x7f, `${rel} contains non-ASCII byte 0x${buf[i].toString(16)} at offset ${i}`);
    }
  }
});

// =========================================================================
// 5. Release Manifest, Telemetry, Mixer, EDID, Testgen, Live OSD, & Patcher
// =========================================================================

function buildValidEdid256({ mfg0 = 0x3D, mfg1 = 0xB3, productCode = 0x2131, name = 'MS2131 Test' } = {}) {
  const edid = new Uint8Array(256);
  edid.set(EDID_HEADER, 0);
  edid[8] = mfg0;
  edid[9] = mfg1;
  edid[10] = productCode & 0xFF;
  edid[11] = (productCode >> 8) & 0xFF;
  edid[18] = 1;
  edid[19] = 3;
  // Preferred DTD: 1920x1080@60Hz (148.50 MHz -> 14850)
  edid[54] = 0x02;
  edid[55] = 0x3A;
  edid[56] = 0x80;
  edid[57] = 0x18;
  edid[58] = 0x71;
  edid[59] = 0x38;
  edid[60] = 0x2D;
  edid[61] = 0x40;
  // Monitor name descriptor at slot 1 (offset 72)
  edid[72] = 0x00;
  edid[73] = 0x00;
  edid[74] = 0x00;
  edid[75] = 0xFC;
  edid[76] = 0x00;
  const padded = (name + '\n').padEnd(13, ' ').slice(0, 13);
  for (let i = 0; i < 13; i++) edid[77 + i] = padded.charCodeAt(i);
  edid[126] = 1; // 1 CTA-861 extension
  let sum0 = 0;
  for (let i = 0; i < 127; i++) sum0 = (sum0 + edid[i]) & 0xFF;
  edid[127] = (256 - sum0) & 0xFF;

  // Block 1: CTA-861 Rev 3 with basic audio + VIC 16
  edid[128] = 0x02;
  edid[129] = 0x03;
  edid[130] = 0x06;
  edid[131] = 0x40; // basic audio
  edid[132] = 0x41; // video data block len 1
  edid[133] = 0x10; // VIC 16
  let sum1 = 0;
  for (let i = 128; i < 255; i++) sum1 = (sum1 + edid[i]) & 0xFF;
  edid[255] = (256 - sum1) & 0xFF;
  return edid;
}

function buildValidEdid128({ mfg0 = 0x3D, mfg1 = 0xB3, productCode = 0x2130 } = {}) {
  const edid = new Uint8Array(128);
  edid.set(EDID_HEADER, 0);
  edid[8] = mfg0;
  edid[9] = mfg1;
  edid[10] = productCode & 0xFF;
  edid[11] = (productCode >> 8) & 0xFF;
  edid[18] = 1;
  edid[19] = 3;
  edid[126] = 0;
  let sum0 = 0;
  for (let i = 0; i < 127; i++) sum0 = (sum0 + edid[i]) & 0xFF;
  edid[127] = (256 - sum0) & 0xFF;
  return edid;
}

test('flasher: release manifest auto-select, SHA-256 verification, and mismatch rejection', async () => {
  // Missing manifest (404) returns null cleanly
  const missing = await loadLocalManifest({
    fetchImpl: async () => ({ ok: false, status: 404 }),
  });
  assert.equal(missing, null);

  const v2Caps = CAP_UVC_XU | CAP_FLASH_SAVE;
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD;
  const img2130 = buildSyntheticImage({
    v3: false,
    codeLen: 0x2000,
    mscf: buildMscfBlob({ targetId: TARGET_MS2130, capFlags: v2Caps }),
  });
  const img2131s = buildSyntheticImage({
    v3: true,
    withOsd: true,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: v3Caps }),
  });
  const sha2130 = await sha256Hex(img2130);
  const sha2131s = await sha256Hex(img2131s);

  const manifestObj = {
    project: 'libre213x',
    tag: 'v0.6.0',
    commit: 'deadbeef',
    variants: [
      { variant: 'ms2130', file: 'ms2130.bin', size: img2130.length, sha256: sha2130 },
      { variant: 'ms2131', file: 'ms2131.bin', size: img2130.length, sha256: sha2130 },
      { variant: 'ms2130s', file: 'ms2130s.bin', size: img2131s.length, sha256: sha2131s },
      { variant: 'ms2131s', file: 'ms2131s.bin', size: img2131s.length, sha256: sha2131s },
      { variant: 'ms2131s-6ch', file: 'ms2131s-6ch.bin', size: img2131s.length, sha256: sha2131s },
    ],
  };

  const mockFetch = async (url) => {
    if (url.endsWith('MANIFEST.json')) {
      return { ok: true, status: 200, json: async () => manifestObj };
    }
    if (url.endsWith('ms2130.bin')) {
      return { ok: true, status: 200, arrayBuffer: async () => img2130.buffer.slice(0) };
    }
    if (url.endsWith('ms2131s.bin')) {
      return { ok: true, status: 200, arrayBuffer: async () => img2131s.buffer.slice(0) };
    }
    return { ok: false, status: 404 };
  };

  const manifest = await loadLocalManifest({ fetchImpl: mockFetch });
  assert.equal(manifest.tag, 'v0.6.0');
  assert.equal(manifest.variants.length, 5);

  assert.equal(
    selectMatchingVariant(manifest, { vid: 0x345F, pid: 0x2130, model: 'MS2130', openCfg: null }).file,
    'ms2130.bin'
  );
  assert.equal(
    selectMatchingVariant(manifest, { vid: 0x345F, pid: 0x2131, model: 'MS2131', openCfg: null }).file,
    'ms2131.bin'
  );
  assert.equal(
    selectMatchingVariant(manifest, { vid: 0x345F, pid: 0x2132, model: 'MS2130S', openCfg: null }).file,
    'ms2130s.bin'
  );
  assert.equal(
    selectMatchingVariant(manifest, { vid: 0x345F, pid: 0x0001, model: 'MS213xS ROM (V3)', openCfg: { targetName: 'ms2131s' } }).file,
    'ms2131s.bin'
  );

  // Verified download succeeds
  const matched = selectMatchingVariant(manifest, { vid: 0x345F, pid: 0x2133, model: 'MS2131S' });
  const dl = await downloadAndVerifyReleaseVariant(matched, { fetchImpl: mockFetch });
  assert.equal(dl.sha256, sha2131s);
  assert.equal(dl.info.mscf.targetId, TARGET_MS2131S);

  // Corrupted download MUST be rejected on SHA-256 mismatch
  const badBytes = img2131s.slice();
  badBytes[100] ^= 0xFF;
  await assert.rejects(
    () => downloadAndVerifyReleaseVariant(matched, {
      fetchImpl: async () => ({ ok: true, status: 200, arrayBuffer: async () => badBytes.buffer.slice(0) }),
    }),
    (err) => err.code === 'MANIFEST_SHA256_MISMATCH' && /SHA-256 mismatch/.test(err.message)
  );
});

test('telemetry: decodes 0x1F20 TM + 0x1F40 T2 XRAM mirrors and rejects stock firmware', async () => {
  const v3Caps = CAP_HDMI_TX | CAP_S_SERIES;
  const mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps },
  });

  // Populate "TM" mirror (0x1F20..0x1F3F) matching host/src/proto/regs.rs unit test
  const tm = mock.xdata.subarray(XRAM_TELEMETRY_BASE, XRAM_TELEMETRY_BASE + 32);
  tm[0] = 0x54; tm[1] = 0x4D; tm[2] = 1; tm[3] = 42;
  tm[4] = 0x01 | 0x02 | 0x08 | 0x20 | 0x40 | 0x80; // signal|hdmi|running|hsync|vsync|hdr
  tm[5] = 4;
  tm[6] = 1920 & 0xFF; tm[7] = 1920 >> 8;
  tm[8] = 1080 & 0xFF; tm[9] = 1080 >> 8;
  tm[10] = 5994 & 0xFF; tm[11] = 5994 >> 8;
  tm[12] = 14850 & 0xFF; tm[13] = 14850 >> 8;
  tm[14] = 2 | (1 << 2) | (1 << 4); // YCbCr 4:4:4, 10bpc, rep=1
  tm[15] = 6; // opYCC601
  tm[16] = 16; // VIC 16
  tm[17] = 0x21;
  tm[18] = 1280 & 0xFF; tm[19] = 1280 >> 8;
  tm[20] = 720 & 0xFF; tm[21] = 720 >> 8;
  tm[22] = 60;
  tm[23] = 1;
  tm[24] = 2; // pq_hdr10
  tm[25] = 0x80 | 3; // edid_override=true, fsm=3
  tm[26] = 0x02; // 48 kHz
  tm[27] = 60; // vsync_fps_last
  tm[28] = 0x04; tm[29] = 0x03; tm[30] = 0x02; tm[31] = 0x01;

  // Populate "T2" extended mirror (0x1F40..0x1F5F)
  const t2 = mock.xdata.subarray(XRAM_TELEMETRY_EXT_BASE, XRAM_TELEMETRY_EXT_BASE + 32);
  t2[0] = 0x54; t2[1] = 0x32; t2[2] = 1;
  t2[3] = 3 | (1 << 2);
  t2[4] = 1;
  t2[5] = 2 | (2 << 2) | (4 << 4) | 0x80;
  t2[6] = 14850 & 0xFF; t2[7] = 14850 >> 8;
  t2[8] = 5; t2[10] = 2; t2[12] = 1;
  t2[14] = 1000 & 0xFF; t2[15] = 1000 >> 8;
  t2[16] = 50;
  t2[18] = 1000 & 0xFF; t2[19] = 1000 >> 8;
  t2[20] = 400 & 0xFF; t2[21] = 400 >> 8;
  t2[22] = 0x80 | (5 << 4); // acr_active, 6ch
  t2[23] = 0x01 | 0x04 | 0x08;
  const acrN = 6144;
  const acrCts = 148500;
  t2[24] = acrN & 0xFF; t2[25] = (acrN >> 8) & 0xFF; t2[26] = (acrN >> 16) & 0xFF;
  t2[27] = acrCts & 0xFF; t2[28] = (acrCts >> 8) & 0xFF; t2[29] = (acrCts >> 16) & 0xFF;
  t2[30] = 3;

  const dev = await Ms213xDevice.openAndProbe(mock);
  const snap = await dev.readTelemetry();
  assert.equal(snap.mirror.signalPresent, true);
  assert.equal(snap.mirror.inHactive, 1920);
  assert.equal(snap.mirror.inVactive, 1080);
  assert.equal(snap.mirror.inVfreqX100, 5994);
  assert.equal(snap.mirror.colorSpaceName, 'YCbCr 4:4:4');
  assert.equal(snap.mirror.colorDepthBpc, 10);
  assert.equal(snap.mirror.hdrEotfName, 'pq_hdr10');
  assert.equal(snap.mirror.iec958RateHz, 48000);
  assert.equal(snap.mirror.vsyncFpsLast, 60);
  assert.equal(snap.mirror.vsyncCnt, 0x01020304);
  assert.equal(snap.ext.aifChannels, 6);
  assert.equal(snap.ext.measuredAcrRateHz, 48000);
  assert.equal(snap.ext.hdrMaxCll, 1000);
  assert.equal(snap.ext.hdrMaxFall, 400);
  assert.equal(snap.ext.lockAcqCnt, 5);
  assert.equal(snap.ext.lockLossCnt, 2);
  assert.equal(snap.ext.sigLossCnt, 1);
  assert.equal(snap.ext.clkChgCnt, 3);
  assert.equal(snap.ext.dvCapable, false);
  assert.equal(snap.ext.dvActive, false);
  assert.equal(snap.ext.dvLowLatency, false);

  // Legacy 0x1F57 = 0x0F / 0x30 (bit 7 == 0): DV bits ignored for T2 v1 compat
  t2[23] = 0x0F;
  const legacyExt = decodeTelemetryExt(t2);
  assert.equal(legacyExt.cfgNosigHold, true);
  assert.equal(legacyExt.cfgDeinterlaceBypass, true);
  assert.equal(legacyExt.dvCapable, false);
  assert.equal(legacyExt.dvActive, false);
  assert.equal(legacyExt.dvLowLatency, false);

  t2[23] = 0x30;
  const uncapExt = decodeTelemetryExt(t2);
  assert.equal(uncapExt.dvCapable, false);
  assert.equal(uncapExt.dvActive, false);
  assert.equal(uncapExt.dvLowLatency, false);

  // DV capable, inactive (0x80)
  t2[23] = 0x80;
  const capSnap = await dev.readTelemetry();
  assert.equal(capSnap.ext.dvCapable, true);
  assert.equal(capSnap.ext.dvActive, false);
  assert.equal(capSnap.ext.dvLowLatency, false);
  assert.equal(configFormatTelemetryLine(capSnap).includes('DV:'), false);

  // Standard Dolby Vision (0x90)
  t2[23] = 0x90;
  const stdSnap = await dev.readTelemetry();
  assert.equal(stdSnap.ext.dvCapable, true);
  assert.equal(stdSnap.ext.dvActive, true);
  assert.equal(stdSnap.ext.dvLowLatency, false);
  assert.equal(configFormatTelemetryLine(stdSnap).includes('DV:standard'), true);

  // Low-Latency Dolby Vision (0xB0)
  t2[23] = 0xB0;
  const lldvSnap = await dev.readTelemetry();
  assert.equal(lldvSnap.ext.dvCapable, true);
  assert.equal(lldvSnap.ext.dvActive, true);
  assert.equal(lldvSnap.ext.dvLowLatency, true);
  assert.equal(configFormatTelemetryLine(lldvSnap).includes('DV:lldv'), true);

  // No-signal snapshot suppresses DV: in telemetry line
  tm[4] &= ~0x01;
  const nosigSnap = await dev.readTelemetry();
  assert.equal(configFormatTelemetryLine(nosigSnap).includes('DV:'), false);

  // Stock firmware (zeroed 0x1F20) throws clean error
  const stockMock = new MockHidDevice({ vid: 0x345F, pid: 0x2133, family: ChipFamily.V3, openCfg: null });
  const stockDev = await Ms213xDevice.openAndProbe(stockMock);
  await assert.rejects(() => stockDev.readTelemetry(), /telemetry mirror not present/);
});

test('mixer (0xA0 0x07/0x08): get, set, UAC OUT cap guard, reset, and refusal on unsupported chips', async () => {
  const v3Caps = CAP_HDMI_TX | CAP_EXT_CODEC | CAP_S_SERIES;
  const mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps },
    openCfg2: { cap2Flags: CAP2_AUDIO_MIXER | CAP2_UAC_OUT, fwPatch: 0 },
  });
  const dev = await Ms213xDevice.openAndProbe(mock);

  const m0 = await dev.readMixer();
  assert.equal(m0.captureName, 'auto');
  assert.equal(m0.monitorName, 'hdmi');
  assert.equal(m0.balance, 128);
  assert.equal(m0.micGain, 35);
  assert.equal(m0.micPlugged, true);
  assert.equal(m0.codecInited, true);
  assert.equal(m0.uacOutActive, true);

  await dev.setMixerParam(MixerParam.CAPTURE, 3);
  await dev.setMixerParam(MixerParam.MONITOR, 2); // usb_out
  await dev.setMixerParam(MixerParam.BALANCE, 200);
  await dev.setMixerParam(MixerParam.MIC_GAIN, 50);
  await dev.setMixerParam(MixerParam.MIC_MUTE, 1);
  await dev.setMixerParam(MixerParam.ADC_VOL, 180);
  await dev.setMixerParam(MixerParam.HP_VOL, 220);
  await dev.setMixerParam(MixerParam.HP_MUTE, 1);

  const m1 = await dev.readMixer();
  assert.equal(m1.captureName, 'mix');
  assert.equal(m1.monitorName, 'usb_out');
  assert.equal(m1.balance, 200);
  assert.equal(m1.micGain, 50);
  assert.equal(m1.micMute, true);
  assert.equal(m1.adcVol, 180);
  assert.equal(m1.hpVol, 220);
  assert.equal(m1.hpMute, true);

  await dev.resetMixer();
  const m2 = await dev.readMixer();
  assert.equal(m2.captureName, 'auto');
  assert.equal(m2.monitorName, 'hdmi');
  assert.equal(m2.balance, 128);
  assert.equal(m2.micMute, false);
  assert.equal(m2.hpMute, false);

  // Without CAP2_UAC_OUT, monitor=usb_out/mix_usb is refused
  const noUacMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps },
    openCfg2: { cap2Flags: CAP2_AUDIO_MIXER, fwPatch: 0 },
  });
  const noUacDev = await Ms213xDevice.openAndProbe(noUacMock);
  await assert.rejects(() => noUacDev.setMixerParam(MixerParam.MONITOR, 2), /CAP2_UAC_OUT/);
});

test('edid (0xB5/0xB6 + 0xA0 0x05): read active shadow, stage/commit 256B & 128B, restore, HPD pulse', async () => {
  const edidDef = buildValidEdid256({ productCode: 0x2131, name: 'Default EDID' });
  const edidNew = buildValidEdid256({ productCode: 0x9999, name: 'Custom EDID' });
  const edid128 = buildValidEdid128({ productCode: 0x1234 });

  const mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: CAP_HDMI_TX | CAP_S_SERIES },
    defaultEdid: edidDef,
  });
  const dev = await Ms213xDevice.openAndProbe(mock);

  const active0 = await dev.readActiveEdid();
  assert.equal(active0.found, true);
  assert.equal(active0.source, 'xram_shadow');
  assert.equal(active0.summary.manufacturer, 'OMS');
  assert.equal(active0.summary.productCode, 0x2131);
  assert.equal(active0.summary.monitorName, 'Default EDID');
  assert.equal(active0.summary.checksumsValid, true);

  // Stage and commit 256 B EDID
  const up = await dev.uploadRuntimeEdid(edidNew, 400);
  assert.equal(up.holdTicks, 40);
  assert.equal(up.bytesStaged, 256);
  const active1 = await dev.readActiveEdid();
  assert.equal(active1.summary.productCode, 0x9999);
  assert.equal(active1.summary.monitorName, 'Custom EDID');

  // Stage and commit 128 B base-only EDID
  await dev.uploadRuntimeEdid(edid128, 300);
  const active2 = await dev.readActiveEdid();
  assert.equal(active2.summary.productCode, 0x1234);
  assert.equal(active2.summary.sizeBytes, 128);

  // Corrupt EDID checksum rejected before any writes
  const badEdid = edidNew.slice();
  badEdid[127] ^= 0xFF;
  await assert.rejects(() => dev.uploadRuntimeEdid(badEdid, 300), /checksum invalid/);

  // Restore & HPD pulse
  const rest = await dev.restoreRuntimeEdid(300);
  assert.equal(rest.holdTicks, 30);
  const active3 = await dev.readActiveEdid();
  assert.equal(active3.summary.productCode, 0x2131);

  const hpd = await dev.pulseHpd(500);
  assert.equal(hpd.holdTicks, 50);
  assert.equal(mock.edidCmdLog.at(-1).action, 2);
});

test('testgen (0xA0 0x09) and live OSD (0xA0 0x0A + RGBA->4bpp + Report 3/2 fallback)', async () => {
  const v3Caps = CAP_HDMI_TX | CAP_S_SERIES | CAP_OSD;
  const mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps },
    openCfg2: { cap2Flags: CAP2_TESTGEN | CAP2_LIVE_OSD, fwPatch: 0 },
    osdSdramPolls: 2,
  });
  const dev = await Ms213xDevice.openAndProbe(mock);

  // Testgen get/set
  const tg0 = await dev.getTestgen();
  assert.equal(tg0.mode, TestgenMode.OFF);
  assert.equal(tg0.active, false);

  const tg1 = await dev.setTestgen(TestgenMode.SMPTE, true);
  assert.equal(tg1.modeName, 'smpte');
  assert.equal(tg1.force, true);
  assert.equal(tg1.active, true);

  const tg2 = await dev.setTestgen(TestgenMode.AVSYNC, false);
  assert.equal(tg2.modeName, 'avsync');
  assert.equal(tg2.force, false);

  await dev.setTestgen(TestgenMode.OFF, false);
  assert.equal((await dev.getTestgen()).active, false);

  // Pure JS 260x77 4bpp RGBA -> grayscale encoder (synthetic 16x8 solid white + gradient)
  const rgbaWhite = new Uint8Array(16 * 8 * 4).fill(255);
  const encStretch = encodeOsd4bppFromRgba(16, 8, rgbaWhite, { fit: 'stretch', dither: false });
  assert.equal(encStretch.length, OSD_LOGO_RAW_LEN);
  assert.ok(encStretch.every((b) => b === 0xFF));

  const encContain = encodeOsd4bppFromRgba(16, 8, rgbaWhite, { fit: 'contain', dither: true });
  assert.equal(encContain.length, OSD_LOGO_RAW_LEN);
  assert.ok(encContain.some((b) => b === 0x00), 'contain fit should letterbox/pillarbox black');
  assert.ok(encContain.some((b) => b === 0xFF), 'contain fit should preserve white interior');

  // Upload idle via Report 3 (4095 + 4095 + 1820 = 3 chunks)
  const up3 = await dev.uploadLiveOsd(encContain, { force: true, pollDelayMs: 0 });
  assert.equal(up3.valid, true);
  assert.equal(up3.force, true);
  assert.equal(up3.method, 'report3');
  assert.equal(up3.bytesUploaded, OSD_LOGO_RAW_LEN);
  assert.deepEqual(new Uint8Array(mock.osd.buf), encContain);
  assert.equal(mock.osd.reportsSeen.length, 3);
  assert.ok(mock.osd.reportsSeen.every((r) => r.reportId === BULK_REPORT_ID));

  const clr = await dev.clearLiveOsd();
  assert.equal(clr.valid, false);
  assert.equal(clr.force, false);

  // Report 3 failure automatically falls back to Report 2 (63 B chunks)
  const fbMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps },
    openCfg2: { cap2Flags: CAP2_LIVE_OSD, fwPatch: 0 },
    failOsdReport3: true,
  });
  const fbDev = await Ms213xDevice.openAndProbe(fbMock);
  const smallPayload = new Uint8Array(500).map((_, i) => (i * 13) & 0xFF);
  const up2 = await fbDev.uploadLiveOsd(smallPayload, { force: false, pollDelayMs: 0 });
  assert.equal(up2.method, 'report2');
  assert.equal(up2.valid, true);
  assert.deepEqual(new Uint8Array(fbMock.osd.buf), smallPayload);
  assert.ok(fbMock.osd.reportsSeen.every((r) => r.reportId === BULK_REPORT2_ID));

  // V2 device without CAP2_TESTGEN / CAP2_LIVE_OSD refuses both
  const v2Mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2130,
    family: ChipFamily.V2,
    numbered: false,
    openCfg: { targetId: TARGET_MS2130, capFlags: CAP_UVC_XU },
    openCfg2: { cap2Flags: 0 },
  });
  const v2Dev = await Ms213xDevice.openAndProbe(v2Mock);
  await assert.rejects(() => v2Dev.getTestgen(), /CAP2_TESTGEN/);
  await assert.rejects(() => v2Dev.uploadLiveOsd(smallPayload, { pollDelayMs: 0 }), /CAP2_LIVE_OSD/);
});

test('patchFirmwareImage: V2 + V3b offline patching, rgb_limit + low_latency on V2 & V3, EDID, OSD, and checksums', async () => {
  const edidOrig = buildValidEdid256({ productCode: 0x2130, name: 'Orig EDID' });
  const edidRepl = buildValidEdid256({ productCode: 0x7777, name: 'Patched EDID' });

  // 1. V2 image with non-zero byte 0x0B + embedded EDID at code offset 0x1000
  const v2Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE;
  const v2Mscf = buildMscfBlob({
    targetId: TARGET_MS2131,
    capFlags: v2Caps,
    edidCodeAddr: 0x1000,
    edidLen: 256,
  });
  const v2Img = buildSyntheticImage({
    v3: false,
    codeLen: 0x3800,
    hdrReservedB: 0x3A,
    mscf: v2Mscf,
  });
  v2Img.set(edidOrig, HEADER_LEN + 0x1000);
  // Recompute csum16 after placing edidOrig
  const csum0 = sum16(v2Img, HEADER_LEN, HEADER_LEN + 0x3800);
  v2Img[HEADER_LEN + 0x3800 + 2] = (csum0 >> 8) & 0xFF;
  v2Img[HEADER_LEN + 0x3800 + 3] = csum0 & 0xFF;

  const patchedV2 = await patchFirmwareImage(v2Img, {
    vid: 0x1234,
    pid: 0x5678,
    video_name: 'My Capture',
    audio_name: 'My Audio',
    serial: '20261215',
    nosig_mode: 1,
    raw_bypass_mode: 3,
    sharpness: 1,
    mjpeg_q_default: 2,
    mjpeg_vehc_mode: 1,
    spdif_out_mode: 1,
    edid_mode: 1,
    pu_brightness: 44,
    pu_contrast: 56,
    pu_hue: 48,
    pu_saturation: 62,
    aspect_mode: 1,
    deinterlace: 1,
    rgb_limit: 2,
    low_latency: 1,
    edid: edidRepl,
  });

  assert.equal(patchedV2.edidPatched, true);
  assert.equal(patchedV2.v3MirrorSynced, false);
  assert.equal(patchedV2.report.headerChecksumOk, true);
  assert.equal(patchedV2.report.codeChecksumOk, true);
  assert.equal(patchedV2.report.header.vid, 0x1234);
  assert.equal(patchedV2.report.header.pid, 0x5678);
  assert.equal(patchedV2.report.header.videoSlot.value, 'My Capture');
  assert.equal(patchedV2.report.header.audioSlot.value, 'My Audio');
  assert.equal(patchedV2.report.header.reserved[2], 0x3A);
  assert.equal(patchedV2.report.mscf.crcOk, true);
  assert.equal(patchedV2.report.mscf.body.serial_override, '20261215');
  assert.equal(patchedV2.report.mscf.body.rgb_limit, 2);
  assert.equal(patchedV2.report.mscf.body.low_latency, 1);
  assert.equal(patchedV2.report.mscf.body.aspect_mode, 1);
  assert.equal(patchedV2.report.mscf.body.deinterlace, 1);
  const parsedEdid = parseEdid(patchedV2.bytes.subarray(HEADER_LEN + 0x1000, HEADER_LEN + 0x1100));
  assert.equal(parsedEdid.productCode, 0x7777);
  assert.equal(parsedEdid.monitorName, 'Patched EDID');

  // 2. V3b image: patch header + MSCF + EDID + OSD slot 0; verify V3 mirror & V3 rgb_limit/low_latency
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD;
  const v3Mscf = buildMscfBlob({
    targetId: TARGET_MS2131S,
    capFlags: v3Caps,
    edidCodeAddr: 0x1000,
    edidLen: 256,
  });
  const v3bImg = buildSyntheticImage({ v3: true, withOsd: true, mscf: v3Mscf });

  // Verify live setCfgKey(21, ...) and setCfgKey(22, ...) succeed on both V2 and V3 S-series
  const v2OpenMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2130,
    family: ChipFamily.V2,
    numbered: false,
    openCfg: { targetId: TARGET_MS2130, capFlags: v2Caps },
  });
  const v2OpenDev = await Ms213xDevice.openAndProbe(v2OpenMock);
  assert.equal(await v2OpenDev.setCfgKey(21, 1), 1);
  assert.equal(await v2OpenDev.setCfgKey(22, 1), 1);
  const v2LiveAfter = await v2OpenDev.readLiveCfg();
  assert.equal(v2LiveAfter.rgb_limit, 1);
  assert.equal(v2LiveAfter.low_latency, 1);

  const v3OpenMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps },
  });
  const v3OpenDev = await Ms213xDevice.openAndProbe(v3OpenMock);
  assert.equal(await v3OpenDev.setCfgKey(21, 2), 2);
  assert.equal(await v3OpenDev.setCfgKey(22, 1), 1);
  const v3LiveAfter = await v3OpenDev.readLiveCfg();
  assert.equal(v3LiveAfter.rgb_limit, 2);
  assert.equal(v3LiveAfter.low_latency, 1);

  const newOsd = new Uint8Array(OSD_LOGO_RAW_LEN).fill(0xA5);
  const patchedV3b = await patchFirmwareImage(v3bImg, {
    video_name: 'MS2131S Custom',
    nosig_mode: 1,
    deinterlace: 1,
    rgb_limit: 1,
    low_latency: 1,
    edid: edidRepl,
    osdSlot0: newOsd,
  });
  assert.equal(patchedV3b.v3MirrorSynced, true);
  assert.equal(patchedV3b.edidPatched, true);
  assert.equal(patchedV3b.osdPatched, true);
  assert.equal(patchedV3b.report.v3MirrorOk, true);
  assert.equal(patchedV3b.report.mscf.crcOk, true);
  assert.equal(patchedV3b.report.mscf.body.rgb_limit, 1);
  assert.equal(patchedV3b.report.mscf.body.low_latency, 1);
  assert.deepEqual(
    patchedV3b.bytes.subarray(OSD_SLOT0_OFFSET, OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN),
    newOsd
  );

  // Cross-check offline patching on real build/artifacts/*.bin if present
  const artDir = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../build/artifacts');
  if (fs.existsSync(artDir)) {
    const bins = fs.readdirSync(artDir).filter((f) => f.endsWith('.bin'));
    for (const name of bins) {
      const bytes = fs.readFileSync(path.join(artDir, name));
      const patched = await patchFirmwareImage(bytes, {
        nosig_mode: 1,
        deinterlace: 1,
      });
      assert.equal(patched.report.headerChecksumOk, true, `${name} patched hsum`);
      assert.equal(patched.report.codeChecksumOk, true, `${name} patched csum`);
      assert.equal(patched.report.mscf.crcOk, true, `${name} patched MSCF CRC`);
    }
  }
});

// =========================================================================
// 6. EDID Monitor Name (0xFC) Patcher, Presets, Custom Builder, & edid-decode
// =========================================================================

function assertEdidDecodeCheck(edidBytes, label) {
  if (!fs.existsSync('/usr/bin/edid-decode')) return;
  let stdout = '';
  try {
    stdout = execFileSync('/usr/bin/edid-decode', ['--check'], {
      input: Buffer.from(edidBytes),
      encoding: 'utf8',
    });
  } catch (err) {
    assert.fail(`edid-decode --check failed for ${label}: ${err.stdout || err.message}`);
  }
  assert.ok(stdout.includes('EDID conformity: PASS'), `edid-decode did not report PASS for ${label}:\n${stdout}`);
  assert.equal(/Failures:\s*\n/i.test(stdout), false, `edid-decode reported failures for ${label}:\n${stdout}`);
}

test('edid builder: presets, patchEdidMonitorName, buildCustomEdid, and edid-decode --check', async () => {
  assert.equal(EDID_PRESETS.length, 6);
  assert.equal(findEdidPreset('1440p30-2ch').name, '1440p30-2ch');
  assert.equal(findEdidPreset('1080p60-6ch').name, '1080p60-5.1');
  assert.equal(findEdidPreset('FOSDEM-1080P60').name, 'fosdem-1080p60');
  assert.equal(findEdidPreset('unknown-preset'), null);

  // 1. All built-in presets match JS validator, runtime stage prep, and edid-decode --check
  for (const preset of EDID_PRESETS) {
    const bytes = getEdidPresetBytes(preset.name);
    assert.equal(bytes.length, 256);
    const summary = validateReplacementEdid(bytes);
    assert.equal(summary.checksumsValid, true, `${preset.name} checksums`);
    assert.equal(summary.manufacturer, 'OMS', `${preset.name} PnP`);
    assert.equal(summary.cta861.audioDescriptors[0].maxChannels, preset.audioChannels, `${preset.name} audio ch`);
    const { staged } = prepareRuntimeEdid(bytes);
    assert.deepEqual(staged, bytes);
    assertEdidDecodeCheck(bytes, `preset ${preset.name}`);
  }

  // 2. patchEdidMonitorName: in-place edit (<13 and exact 13 chars), preserves timings and Block 1
  const base256 = getEdidPresetBytes('1080p60-2ch');
  const renamedShort = patchEdidMonitorName(base256, 'Studio Cap');
  assert.equal(parseEdid(base256).monitorName, 'MS2131 Open', 'caller buffer must not be mutated');
  const sShort = validateReplacementEdid(renamedShort);
  assert.equal(sShort.monitorName, 'Studio Cap');
  // Verify LF (0x0A) + space (0x20) padding in descriptor slot 2 (offset 90, text at 95..107)
  assert.equal(renamedShort[95 + 10], 0x0A);
  assert.equal(renamedShort[95 + 11], 0x20);
  assert.equal(renamedShort[95 + 12], 0x20);
  // Block 1 and preferred DTD must remain byte-for-byte untouched
  assert.deepEqual(renamedShort.subarray(54, 72), base256.subarray(54, 72));
  assert.deepEqual(renamedShort.subarray(128, 256), base256.subarray(128, 256));
  assertEdidDecodeCheck(renamedShort, 'patchEdidMonitorName short');

  const renamedMax = patchEdidMonitorName(base256, 'libre213x-Pro');
  assert.equal(validateReplacementEdid(renamedMax).monitorName, 'libre213x-Pro');
  // 13-char exact name has no 0x0A terminator
  assert.equal(renamedMax[95 + 12], 'o'.charCodeAt(0));
  assertEdidDecodeCheck(renamedMax, 'patchEdidMonitorName 13 chars');

  // Reusing an empty/dummy (0x10) slot when 0xFC is absent
  const noNameEdid = base256.slice();
  // Replace slot 2 (0xFC) with dummy 0x10 descriptor
  noNameEdid.fill(0, 90, 108);
  noNameEdid[93] = 0x10;
  let s0 = 0;
  for (let i = 0; i < 127; i++) s0 = (s0 + noNameEdid[i]) & 0xFF;
  noNameEdid[127] = (256 - s0) & 0xFF;
  assert.equal(parseEdid(noNameEdid).monitorName, null);
  const recreated = patchEdidMonitorName(noNameEdid, 'Recovered');
  assert.equal(validateReplacementEdid(recreated).monitorName, 'Recovered');
  assertEdidDecodeCheck(recreated, 'patchEdidMonitorName empty slot reuse');

  // Works on 128-byte EDID too
  const base128 = base256.slice(0, 128);
  base128[126] = 0;
  let sum128 = 0;
  for (let i = 0; i < 127; i++) sum128 = (sum128 + base128[i]) & 0xFF;
  base128[127] = (256 - sum128) & 0xFF;
  const renamed128 = patchEdidMonitorName(base128, 'Base128');
  assert.equal(renamed128.length, 128);
  assert.equal(parseEdid(renamed128).monitorName, 'Base128');
  assert.equal(parseEdid(renamed128).checksumsValid, true);

  // Rejects invalid names and full descriptor tables
  assert.throws(() => patchEdidMonitorName(base256, ''), /1\.\.13 printable ASCII/);
  assert.throws(() => patchEdidMonitorName(base256, '12345678901234'), /1\.\.13 printable ASCII/);
  assert.throws(() => patchEdidMonitorName(base256, 'Bad\x07Name'), /non-ASCII or control/);
  const fullEdid = base256.slice();
  for (let slot = 0; slot < 4; slot++) {
    fullEdid[54 + slot * 18] = 0x02;
    fullEdid[55 + slot * 18] = 0x3A;
  }
  assert.throws(() => patchEdidMonitorName(fullEdid, 'NoSlot'), /No 0xFC monitor name or empty descriptor slot/);

  // 2a. parseCta861 skips reserved SVD 0x00 and 0x80 (128) while keeping valid VICs.
  const edidWithReservedSvd = base256.slice();
  // Replace VDB SVDs at 128 + 5..23 cleanly in a minimal CTA-861 extension:
  // header(4) + VDB(tag=2, len=5: 0x00, 0x80, 0x90(native VIC 16), 0x84(native VIC 4), 0x5F(VIC 95))
  const ctaStart = 128;
  edidWithReservedSvd.fill(0, ctaStart, 256);
  edidWithReservedSvd[ctaStart + 0] = 0x02;
  edidWithReservedSvd[ctaStart + 1] = 0x03;
  edidWithReservedSvd[ctaStart + 2] = 10;
  edidWithReservedSvd[ctaStart + 3] = 0xF0;
  edidWithReservedSvd[ctaStart + 4] = (2 << 5) | 5;
  edidWithReservedSvd[ctaStart + 5] = 0x00;
  edidWithReservedSvd[ctaStart + 6] = 0x80;
  edidWithReservedSvd[ctaStart + 7] = 0x90;
  edidWithReservedSvd[ctaStart + 8] = 0x84;
  edidWithReservedSvd[ctaStart + 9] = 0x5F;
  let sumCta = 0;
  for (let i = 0; i < 127; i++) sumCta = (sumCta + edidWithReservedSvd[ctaStart + i]) & 0xFF;
  edidWithReservedSvd[ctaStart + 127] = (256 - sumCta) & 0xFF;
  const parsedReserved = parseEdid(edidWithReservedSvd);
  assert.equal(parsedReserved.checksumsValid, true);
  assert.deepEqual(parsedReserved.cta861.vics, [16, 4, 95]);

  // 3. buildCustomEdid across all preferred modes, mode sets, audio channels, and color modes
  const customCases = [
    {
      label: 'default 1080p60 2ch YCbCr',
      opts: { monitorName: 'libre213x', preferredMode: '1920x1080@60', modes: ['1920x1080@60', '1920x1080@50', '1280x720@60'], audioChannels: 2, ycbcr: true },
      expect: { w: 1920, h: 1080, ch: 2, ycbcr: true },
    },
    {
      label: 'all 7 modes 6ch YCbCr',
      opts: { monitorName: 'AllModes-5.1', preferredMode: '1920x1080@60', modes: [...EDID_SUPPORTED_MODES], audioChannels: 6, ycbcr: true },
      expect: { w: 1920, h: 1080, ch: 6, ycbcr: true },
    },
    {
      label: '1440p60 only 2ch RGB-only',
      opts: { monitorName: 'QHD60 RGB', preferredMode: '2560x1440@60', modes: ['2560x1440@60'], audioChannels: 2, ycbcr: false },
      expect: { w: 2560, h: 1440, ch: 2, ycbcr: false },
    },
    {
      label: '1440p60 + 1080p60 6ch YCbCr',
      opts: { monitorName: 'QHD60+FHD', preferredMode: '2560x1440@60', modes: ['2560x1440@60', '1920x1080@60'], audioChannels: 6, ycbcr: true },
      expect: { w: 2560, h: 1440, ch: 6, ycbcr: true },
    },
    {
      label: '4K30 + 1080p60 2ch YCbCr',
      opts: { monitorName: 'UHD30 Cap', preferredMode: '3840x2160@30', modes: ['3840x2160@30', '1920x1080@60'], audioChannels: 2, ycbcr: true },
      expect: { w: 3840, h: 2160, ch: 2, ycbcr: true },
    },
    {
      label: '4K30 only 2ch RGB-only',
      opts: { monitorName: 'UHD30 RGB', preferredMode: '3840x2160@30', modes: [], audioChannels: 2, ycbcr: false },
      expect: { w: 3840, h: 2160, ch: 2, ycbcr: false },
    },
    {
      label: '1080p120 + 4K30 + 1080p60 2ch RGB-only',
      opts: { monitorName: 'FHD120 Pro', preferredMode: '1920x1080@120', modes: ['1920x1080@120', '3840x2160@30', '1920x1080@60'], audioChannels: 2, ycbcr: false },
      expect: { w: 1920, h: 1080, ch: 2, ycbcr: false },
    },
    {
      label: '1440p30 + 720x400@70 KVM 2ch YCbCr',
      opts: { monitorName: 'QHD30 KVM', preferredMode: '2560x1440@30', modes: ['2560x1440@30', '720x400@70'], audioChannels: 2, ycbcr: true },
      expect: { w: 2560, h: 1440, ch: 2, ycbcr: true, vga70: true },
    },
    {
      label: '1440p30 + 1080p60 + 720x400@70 2ch RGB-only',
      opts: { monitorName: 'QHD30+FHD', preferredMode: '2560x1440@30', modes: ['2560x1440@30', '1920x1080@60', '720x400@70'], audioChannels: 2, ycbcr: false },
      expect: { w: 2560, h: 1440, ch: 2, ycbcr: false, vga70: true },
    },
    {
      label: '720p60 + 480p60 6ch RGB-only max-13-name',
      opts: { monitorName: '1234567890123', preferredMode: '1280x720@60', modes: ['1280x720@60', '720x480@60'], audioChannels: 6, ycbcr: false },
      expect: { w: 1280, h: 720, ch: 6, ycbcr: false },
    },
  ];

  // Ensure every EDID_PREFERRED_MODES value is covered
  for (const pm of EDID_PREFERRED_MODES) {
    assert.ok(customCases.some((c) => c.opts.preferredMode === pm), `preferred mode ${pm} not tested`);
  }

  for (const tc of customCases) {
    const built = buildCustomEdid(tc.opts);
    assert.equal(built.length, 256, tc.label);
    const sum = validateReplacementEdid(built);
    assert.equal(sum.checksumsValid, true, tc.label);
    assert.equal(sum.monitorName, tc.opts.monitorName, tc.label);
    assert.equal(sum.preferredTiming.hActive, tc.expect.w, tc.label);
    assert.equal(sum.preferredTiming.vActive, tc.expect.h, tc.label);
    assert.equal(sum.cta861.audioDescriptors[0].maxChannels, tc.expect.ch, tc.label);
    assert.equal(sum.cta861.ycbcr444, tc.expect.ycbcr, tc.label);
    assert.equal(sum.cta861.ycbcr422, tc.expect.ycbcr, tc.label);
    if (tc.expect.vga70) {
      assert.equal(built[35] & 0x80, 0x80, `${tc.label}: missing 720x400@70 established timing bit`);
    }
    assertEdidDecodeCheck(built, tc.label);
  }

  // Verify custom EDID bakes cleanly into firmware via patchFirmwareImage
  const v2Img = buildSyntheticImage({
    v3: false,
    codeLen: 0x3000,
    mscf: buildMscfBlob({ targetId: TARGET_MS2130, capFlags: CAP_UVC_XU | CAP_FLASH_SAVE, edidAddr: 0x2000 }),
    edid: { codeOff: 0x2000, bytes: base256 },
  });
  const customEdid = buildCustomEdid({
    monitorName: 'Baked Custom',
    preferredMode: '2560x1440@60',
    modes: ['2560x1440@60', '1920x1080@60'],
    audioChannels: 6,
    ycbcr: false,
  });
  const patched = await patchFirmwareImage(v2Img, { edid: customEdid });
  assert.equal(patched.edidPatched, true);
  assert.equal(patched.report.edids[0].summary.monitorName, 'Baked Custom');
  assert.equal(patched.report.edids[0].summary.preferredTiming.hActive, 2560);
  assert.equal(patched.report.edids[0].summary.cta861.audioDescriptors[0].maxChannels, 6);
  assert.equal(patched.report.edids[0].summary.cta861.ycbcr444, false);
  assertEdidDecodeCheck(patched.report.edids[0].raw, 'baked custom EDID in firmware');
});

test('flasher: loadReleaseIndex parses multi-release INDEX.json and falls back to MANIFEST.json', async () => {
  const fakeIndex = {
    latest: 'v0.6.1',
    releases: [
      {
        tag: 'v0.6.1',
        published_at: '2026-12-17T06:00:00Z',
        url: 'https://github.com/libre213x/libre213x/releases/tag/v0.6.1',
        notes: '### Images\n\n| Image | Chip |\n|---|---|\n| `ms2131s.bin` | MS2131S |\n',
        manifest: 'releases/v0.6.1/MANIFEST.json',
        base: 'releases/v0.6.1',
      },
      { tag: 'v0.6.0', published_at: '2026-12-16T00:00:00Z', manifest: 'releases/v0.6.0/MANIFEST.json', base: 'releases/v0.6.0' },
      { tag: '../bad', manifest: 'releases/bad/MANIFEST.json', base: 'releases/bad' },
    ],
  };
  const idx = await loadReleaseIndex({
    fetchImpl: async (url) => {
      if (url === './releases/INDEX.json') {
        return { ok: true, status: 200, json: async () => fakeIndex };
      }
      return { ok: false, status: 404 };
    },
  });
  assert.equal(idx.latest, 'v0.6.1');
  assert.equal(idx.releases.length, 2);
  assert.equal(idx.releases[0].tag, 'v0.6.1');
  assert.equal(idx.releases[0].url, 'https://github.com/libre213x/libre213x/releases/tag/v0.6.1');
  assert.ok(idx.releases[0].notes.includes('ms2131s.bin'));
  assert.equal(idx.releases[0].manifestUrl, './releases/v0.6.1/MANIFEST.json');
  assert.equal(idx.releases[1].baseUrl, './releases/v0.6.0');
  assert.equal(idx.releases[1].notes, null);

  const fakeManifest = {
    project: 'libre213x',
    tag: 'v0.5.4',
    variants: [{ variant: 'ms2130s', file: 'ms2130s.bin', size: 116736, sha256: 'a'.repeat(64) }],
  };
  const fb = await loadReleaseIndex({
    fetchImpl: async (url) => {
      if (url === './releases/MANIFEST.json') {
        return { ok: true, status: 200, json: async () => fakeManifest };
      }
      return { ok: false, status: 404 };
    },
  });
  assert.equal(fb.latest, 'v0.5.4');
  assert.equal(fb.releases.length, 1);
  assert.equal(fb.releases[0].manifest.variants[0].file, 'ms2130s.bin');

  const none = await loadReleaseIndex({ fetchImpl: async () => ({ ok: false, status: 404 }) });
  assert.equal(none, null);
});

test('presets: definitions, cap filtering, diff summary, offline patch, and live apply', async () => {
  assert.equal(USE_CASE_PRESETS.length, 6);
  const ids = USE_CASE_PRESETS.map((p) => p.id);
  assert.deepEqual(ids, ['hyperhdr', 'console', 'kvm', 'surround', 'hsdaoh', 'default']);

  assert.equal(findUseCasePreset('HSDAOH').id, 'hsdaoh');
  assert.equal(findUseCasePreset('  kvm ').id, 'kvm');
  assert.equal(findUseCasePreset('nonexistent'), null);
  assert.throws(() => resolvePresetForCaps('nonexistent'), /Unknown preset/);

  // hsdaoh must match host/src/proto/cfg.rs CONFIG_PRESETS["hsdaoh"] exactly
  const hsdaoh = resolvePresetForCaps('hsdaoh');
  assert.deepEqual(hsdaoh.cfgMap, {
    nosig_mode: 1,
    raw_bypass_mode: 3,
    sharpness: 0,
    edid_mode: 1,
    pu_brightness: 50,
    pu_contrast: 50,
    pu_hue: 50,
    pu_saturation: 50,
    deinterlace: 1,
  });
  assert.equal(hsdaoh.edidPreset, null);

  // Capability filtering: MS2131S (S-series + TX, no aspect_mode, supports rgb_limit and low_latency)
  const capsS1Tx = {
    hdmiTx: true,
    spdifOut: true,
    extCodec: true,
    uvcXu: false,
    flashSave: true,
    sSeries: true,
    osd: true,
    aspectMode: false,
  };
  const consoleTx = resolvePresetForCaps('console', capsS1Tx);
  assert.equal(consoleTx.cfgMap.sharpness, 0);
  assert.equal(consoleTx.cfgMap.edid_mode, 0);
  assert.equal(consoleTx.cfgMap.rgb_limit, 0);
  assert.equal(consoleTx.cfgMap.low_latency, 1);
  assert.equal('aspect_mode' in consoleTx.cfgMap, false);
  assert.deepEqual(consoleTx.skippedKeys, ['aspect_mode']);
  assert.equal(consoleTx.edidPreset, null);
  assert.ok(consoleTx.edidSkippedReason.includes('auto DDC'));

  // Capability filtering: MS2130 (V2 non-TX, has aspect_mode + rgb_limit + low_latency)
  const capsV2NonTx = {
    hdmiTx: false,
    spdifOut: false,
    extCodec: false,
    uvcXu: false,
    flashSave: true,
    sSeries: false,
    osd: false,
    aspectMode: true,
  };
  const consoleV2 = resolvePresetForCaps('console', capsV2NonTx);
  assert.equal(consoleV2.cfgMap.aspect_mode, 1);
  assert.equal(consoleV2.cfgMap.rgb_limit, 0);
  assert.equal(consoleV2.cfgMap.low_latency, 1);
  assert.equal('edid_mode' in consoleV2.cfgMap, false);
  assert.deepEqual(consoleV2.skippedKeys, ['edid_mode']);
  assert.equal(consoleV2.edidPreset, '1080p60-2ch');

  const defaultTx = resolvePresetForCaps('default', capsS1Tx);
  assert.equal(defaultTx.cfgMap.low_latency, 0);
  assert.equal(defaultTx.cfgMap.rgb_limit, 0);

  // Surround preset resolves 1080p60-5.1 on both TX and non-TX
  const surroundTx = resolvePresetForCaps('surround', capsS1Tx);
  assert.equal(surroundTx.cfgMap.edid_mode, 0);
  assert.equal(surroundTx.edidPreset, '1080p60-5.1');

  // Preview and diff summary: non-TX skips edid_mode, TX includes edid_mode
  const kvmPreview = formatPresetPreview('kvm', capsV2NonTx);
  assert.ok(kvmPreview.includes('nosig_mode=hold_stream'));
  assert.equal(kvmPreview.includes('edid_mode=fallback'), false);
  assert.ok(kvmPreview.includes('edid=1080p60-2ch'));

  const kvmTxPreview = formatPresetPreview('kvm', capsS1Tx);
  assert.ok(kvmTxPreview.includes('edid_mode=fallback'));

  const kvmRes = resolvePresetForCaps('kvm', capsV2NonTx);
  assert.deepEqual(kvmRes.skippedKeys, ['edid_mode']);
  const diff1 = computePresetDiff(
    {
      nosig_mode: 0,
      raw_bypass_mode: 0,
      sharpness: 1,
      mjpeg_q_default: 0,
      mjpeg_vehc_mode: 0,
      edid_mode: 0,
      pu_brightness: 50,
      pu_contrast: 50,
      pu_hue: 50,
      pu_saturation: 50,
      aspect_mode: 0,
      deinterlace: 0,
      rgb_limit: 0,
    },
    kvmRes,
    { currentEdidSource: 'embedded', includeEdid: true }
  );
  assert.ok(diff1.summaryText.includes('nosig_mode: colorbar -> hold_stream'));
  assert.ok(diff1.summaryText.includes('sharpness: true -> false'));
  assert.equal(diff1.summaryText.includes('edid_mode:'), false);
  assert.ok(diff1.summaryText.includes('aspect_mode: stretch -> aspect'));
  assert.ok(diff1.summaryText.includes('edid: embedded -> 1080p60-2ch'));

  const diffSame = computePresetDiff(kvmRes.cfgMap, kvmRes, {
    currentEdidSource: '1080p60-2ch',
    includeEdid: true,
  });
  assert.equal(diffSame.changes.length, 0);
  assert.equal(diffSame.summaryText, 'already matches preset');

  // End-to-end offline patchFirmwareImage with KVM preset on V2 MS2130 (edid_mode skipped)
  const baseEdid = getEdidPresetBytes('1080p60-2ch');
  const v2Img = buildSyntheticImage({
    v3: false,
    codeLen: 0x3000,
    mscf: buildMscfBlob({
      targetId: TARGET_MS2130,
      capFlags: CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE,
      edidAddr: 0x2000,
    }),
    edid: { codeOff: 0x2000, bytes: baseEdid },
  });
  const kvmPatch = await patchFirmwareImage(v2Img, {
    ...kvmRes.cfgMap,
    edid: getEdidPresetBytes(kvmRes.edidPreset),
  });
  assert.equal(kvmPatch.report.headerChecksumOk, true);
  assert.equal(kvmPatch.report.codeChecksumOk, true);
  assert.equal(kvmPatch.report.mscf.crcOk, true);
  assert.equal(kvmPatch.report.mscf.body.nosig_mode, 1);
  assert.equal(kvmPatch.report.mscf.body.edid_mode, 0);
  assert.equal(kvmPatch.report.mscf.body.aspect_mode, 1);
  assert.equal(kvmPatch.report.mscf.body.sharpness, 0);
  assert.equal(kvmPatch.report.mscf.body.deinterlace, 0);

  // Explicit edid_mode=fallback on !hdmiTx still errors cleanly
  await assert.rejects(
    () => patchFirmwareImage(v2Img, { edid_mode: 1 }),
    /requires hdmiTx capability/
  );
  const v2NoTxMock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2130,
    family: ChipFamily.V2,
    numbered: false,
    openCfg: { targetId: TARGET_MS2130, capFlags: CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE },
  });
  const v2NoTxDev = await Ms213xDevice.openAndProbe(v2NoTxMock);
  await assert.rejects(() => v2NoTxDev.setCfgKey(6, 1), /requires firmware capability hdmiTx/);
  await v2NoTxDev.close();

  // End-to-end offline patchFirmwareImage with Surround preset on V3b MS2131S
  const v3Img = buildSyntheticImage({
    v3: true,
    v3bOsd: true,
    mscf: buildMscfBlob({
      targetId: TARGET_MS2131S,
      capFlags: CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD,
      edidAddr: 0x2000,
    }),
    edid: { codeOff: 0x2000, bytes: baseEdid },
  });
  const surrPatch = await patchFirmwareImage(v3Img, {
    ...surroundTx.cfgMap,
    edid: getEdidPresetBytes(surroundTx.edidPreset),
  });
  assert.equal(surrPatch.report.headerChecksumOk, true);
  assert.equal(surrPatch.report.codeChecksumOk, true);
  assert.equal(surrPatch.report.mscf.crcOk, true);
  assert.equal(surrPatch.report.edids[0].summary.cta861.audioDescriptors[0].maxChannels, 6);

  // End-to-end live apply on mock MS2131S device (hsdaoh + surround runtime EDID)
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES;
  const mockDev = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 0 },
  });
  const dev = await Ms213xDevice.openAndProbe(mockDev);
  const hsdaohLive = resolvePresetForCaps('hsdaoh', dev.info.openCfg.caps);
  for (const entry of hsdaohLive.cfgEntries) {
    await dev.setCfgKey(entry.key.id, entry.value);
  }
  const liveAfterHsdaoh = await dev.readLiveCfg();
  assert.equal(liveAfterHsdaoh.nosig_mode, 1);
  assert.equal(liveAfterHsdaoh.raw_bypass_mode, 3);
  assert.equal(liveAfterHsdaoh.sharpness, 0);
  assert.equal(liveAfterHsdaoh.edid_mode, 1);
  assert.equal(liveAfterHsdaoh.deinterlace, 1);

  const surroundLive = resolvePresetForCaps('surround', dev.info.openCfg.caps);
  for (const entry of surroundLive.cfgEntries) {
    await dev.setCfgKey(entry.key.id, entry.value);
  }
  await dev.uploadRuntimeEdid(getEdidPresetBytes(surroundLive.edidPreset), 300);
  const liveAfterSurr = await dev.readLiveCfg();
  assert.equal(liveAfterSurr.raw_bypass_mode, 0);
  assert.equal(liveAfterSurr.edid_mode, 0);
  const activeEdid = await dev.readActiveEdid();
  assert.equal(activeEdid.found, true);
  assert.equal(activeEdid.summary.cta861.audioDescriptors[0].maxChannels, 6);
});

function withMockDom(initialValues, fn) {
  const prevDoc = globalThis.document;
  const prevNavDesc = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const elems = new Map();
  const makeEl = (id) => ({
    id,
    value: '',
    checked: false,
    disabled: false,
    hidden: false,
    textContent: '',
    scrollTop: 0,
    scrollHeight: 0,
    options: [],
    children: [],
    appendChild(child) {
      this.children.push(child);
      return child;
    },
  });
  for (const [id, init] of Object.entries(initialValues || {})) {
    const el = makeEl(id);
    Object.assign(el, init);
    elems.set(id, el);
  }
  const getEl = (id) => {
    if (!elems.has(id)) elems.set(id, makeEl(id));
    return elems.get(id);
  };
  globalThis.document = {
    getElementById: getEl,
    querySelectorAll: () => [],
    createElement: (tag) => makeEl(tag),
    createTextNode: (text) => ({ nodeType: 3, textContent: String(text) }),
  };
  const setNavigator = (nav) => {
    Object.defineProperty(globalThis, 'navigator', {
      value: nav,
      configurable: true,
      writable: true,
    });
  };
  return Promise.resolve()
    .then(() => fn({ getEl, elems, setNavigator }))
    .finally(() => {
      globalThis.document = prevDoc;
      if (prevNavDesc) {
        Object.defineProperty(globalThis, 'navigator', prevNavDesc);
      } else {
        delete globalThis.navigator;
      }
    });
}

test('presets: edge cases for resolvePresetForCaps, formatPresetPreview, and computePresetDiff', () => {
  // Missing / invalid preset errors
  assert.throws(() => resolvePresetForCaps(null), /Missing preset/);
  assert.throws(() => resolvePresetForCaps(''), /Missing preset/);
  assert.throws(
    () => resolvePresetForCaps({ id: 'bad', cfg: { nosig_mode: 9 } }),
    /Invalid value 9 for nosig_mode/
  );
  assert.throws(
    () => resolvePresetForCaps({ id: 'bad-edid', cfg: { nosig_mode: 0 }, edidPreset: 'nope' }),
    /unknown EDID preset/
  );

  // All 6 built-in presets resolve cleanly with caps=null
  for (const p of USE_CASE_PRESETS) {
    const r = resolvePresetForCaps(p.id, null);
    assert.equal(r.preset.id, p.id);
    assert.equal(r.skippedKeys.length, 0);
    assert.equal(r.edidSkippedReason, null);
  }

  // formatPresetPreview: non-50 PU values + missing PU key + TX edidSkippedReason
  const customPuPreview = formatPresetPreview({
    id: 'custom-pu',
    description: 'Custom PU test',
    cfg: {
      nosig_mode: 0,
      pu_brightness: 60,
      pu_contrast: 45,
      pu_hue: 50,
    },
    edidPreset: null,
  });
  assert.ok(customPuPreview.includes('pu=60/45/50/-'));

  const consoleTxPreview = formatPresetPreview('console', {
    hdmiTx: true,
    spdifOut: true,
    extCodec: true,
    uvcXu: false,
    flashSave: true,
    sSeries: true,
    osd: true,
    aspectMode: false,
  });
  assert.ok(consoleTxPreview.includes('edid=auto (loop-out TX uses auto DDC)'));

  const hyperPreview = formatPresetPreview('hyperhdr', null);
  assert.ok(hyperPreview.includes('pu=50'));
  assert.equal(hyperPreview.includes('edid='), false);

  // computePresetDiff edge cases: null/undefined/NaN currentCfg, includeEdid=false, null edidPreset
  const kvmRes = resolvePresetForCaps('kvm', null);
  const diffFromNull = computePresetDiff(null, kvmRes, {
    currentEdidSource: null,
    includeEdid: true,
  });
  assert.ok(diffFromNull.summaryText.includes('nosig_mode: (unset) -> hold_stream'));
  assert.ok(diffFromNull.summaryText.includes('edid: embedded -> 1080p60-2ch'));

  const diffWithNaN = computePresetDiff(
    { ...kvmRes.cfgMap, pu_brightness: Number.NaN },
    kvmRes,
    { currentEdidSource: '1080p60-2ch', includeEdid: true }
  );
  assert.equal(diffWithNaN.changes.length, 1);
  assert.equal(diffWithNaN.changes[0].field, 'pu_brightness');
  assert.equal(diffWithNaN.changes[0].before, '(unset)');
  assert.equal(diffWithNaN.changes[0].after, '50');

  const diffNoEdid = computePresetDiff(kvmRes.cfgMap, kvmRes, {
    currentEdidSource: 'embedded',
    includeEdid: false,
  });
  assert.equal(diffNoEdid.summaryText, 'already matches preset');

  const hyperRes = resolvePresetForCaps('hyperhdr', null);
  const diffNullEdid = computePresetDiff(hyperRes.cfgMap, hyperRes, {
    currentEdidSource: '1080p60-2ch',
    includeEdid: true,
  });
  assert.equal(diffNullEdid.summaryText, 'already matches preset');
});

test('patch_app: handlePresetApply resets EDID source, name, and uploaded file deterministically', async () => {
  const baseEdid = getEdidPresetBytes('1080p60-2ch');
  const v2Img = buildSyntheticImage({
    v3: false,
    codeLen: 0x3000,
    mscf: buildMscfBlob({
      targetId: TARGET_MS2130,
      capFlags: CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE,
      edidCodeAddr: 0x2000,
    }),
  });
  v2Img.set(baseEdid, HEADER_LEN + 0x2000);

  const v3Img = buildSyntheticImage({
    v3: true,
    withOsd: true,
    mscf: buildMscfBlob({
      targetId: TARGET_MS2131S,
      capFlags: CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD,
      edidCodeAddr: 0x2000,
    }),
  });
  v3Img.set(baseEdid, HEADER_LEN + 0x2000);

  await withMockDom({}, async ({ getEl }) => {
    await patchLoadBinBytes(v2Img, 'ms2130.bin');
    assert.equal(getEl('p-edid-source').value, 'embedded');
    assert.equal(getEl('p-edid-name').value, 'MS2131 Open');

    // 1. Apply kvm preset -> sets p-edid-source to 1080p60-2ch and stages preset EDID
    getEl('p-preset').value = 'kvm';
    patchHandlePresetApply();
    assert.equal(getEl('p-edid-source').value, '1080p60-2ch');
    assert.equal(getEl('p-edid-name').value, '');
    assert.ok(patchState.edidBytes instanceof Uint8Array);
    assert.equal(getEl('btn-edid-clear').disabled, false);

    // 2. Switch to hyperhdr (edidPreset: null) -> must reset EDID source/name/bytes back to embedded
    getEl('p-preset').value = 'hyperhdr';
    patchHandlePresetApply();
    assert.equal(getEl('p-edid-source').value, 'embedded');
    assert.equal(getEl('p-edid-name').value, '');
    assert.equal(patchState.uploadedEdidBytes, null);
    assert.equal(getEl('p-edid-file').value, '');
    assert.equal(patchState.edidBytes, null);
    assert.equal(patchState.edidError, null);
    assert.equal(getEl('btn-edid-clear').disabled, true);
    assert.equal(getEl('p-nosig_mode').value, '0');
    assert.equal(getEl('p-edid_mode').value, '0');

    // 3. Stage uploaded EDID file with custom monitor name, then apply default (edidPreset: null)
    const customEdid = patchEdidMonitorName(baseEdid, 'UploadedMon');
    getEl('p-edid-file').value = 'custom.edid';
    await patchHandleEdidFile({
      name: 'custom.edid',
      arrayBuffer: async () => customEdid.buffer.slice(0),
    });
    assert.ok(patchState.uploadedEdidBytes instanceof Uint8Array);
    assert.equal(getEl('p-edid-name').value, 'UploadedMon');

    getEl('p-preset').value = 'default';
    patchHandlePresetApply();
    assert.equal(getEl('p-edid-source').value, 'embedded');
    assert.equal(getEl('p-edid-name').value, '');
    assert.equal(patchState.uploadedEdidBytes, null);
    assert.equal(getEl('p-edid-file').value, '');
    assert.equal(patchState.edidBytes, null);
    assert.equal(getEl('p-aspect_mode').value, '0');

    // 4. Switch to surround then hsdaoh -> deterministic reset again
    getEl('p-preset').value = 'surround';
    patchHandlePresetApply();
    assert.equal(getEl('p-edid-source').value, '1080p60-5.1');
    assert.ok(patchState.edidBytes instanceof Uint8Array);

    getEl('p-preset').value = 'hsdaoh';
    patchHandlePresetApply();
    assert.equal(getEl('p-edid-source').value, 'embedded');
    assert.equal(getEl('p-edid-name').value, '');
    assert.equal(patchState.edidBytes, null);
    assert.equal(getEl('p-raw_bypass_mode').value, '3');
    assert.equal(getEl('p-deinterlace').value, '1');

    // 5. On TX image (MS2131S), console has edidPreset: null -> switching from kvm to console resets EDID
    await patchLoadBinBytes(v3Img, 'ms2131s.bin');
    getEl('p-preset').value = 'kvm';
    patchHandlePresetApply();
    assert.equal(getEl('p-edid-source').value, '1080p60-2ch');
    assert.ok(patchState.edidBytes instanceof Uint8Array);

    getEl('p-preset').value = 'console';
    patchHandlePresetApply();
    assert.equal(getEl('p-edid-source').value, 'embedded');
    assert.equal(getEl('p-edid-name').value, '');
    assert.equal(patchState.edidBytes, null);
    assert.equal(getEl('btn-edid-clear').disabled, true);
  });
});

test('config_app: handleConnect syncs cfg-preset-edid and handlePresetApply updates RAM and EDID', async () => {
  const v2Caps = CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE;
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES;

  const v2Mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2130,
    family: ChipFamily.V2,
    numbered: false,
    openCfg: { targetId: TARGET_MS2130, capFlags: v2Caps, fwMajor: 0, fwMinor: 7 },
    defaultEdid: getEdidPresetBytes('1080p60-2ch'),
  });
  const v3Mock = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 0 },
    defaultEdid: getEdidPresetBytes('1080p60-2ch'),
  });

  let nextHid = v2Mock;
  await withMockDom(
    {
      'cfg-preset': { value: 'console' },
      'edid-source': { value: 'active' },
      'edid-hold-ms': { value: '300' },
      'mix-monitor': {
        value: '0',
        options: [{ value: '0' }, { value: '1' }, { value: '2' }, { value: '3' }],
      },
    },
    async ({ getEl, setNavigator }) => {
      setNavigator({
        hid: {
          requestDevice: async () => [nextHid],
        },
      });
      configState.device = null;
      configState.busy = false;

      // Connect non-TX V2 device while 'console' is selected -> cfg-preset-edid must become checked and enabled
      await configHandleConnect();
      assert.equal(getEl('cfg-preset-edid').checked, true);
      assert.equal(getEl('cfg-preset-edid').disabled, false);

      // Uncheck cfg-preset-edid and apply console -> skips EDID upload
      getEl('cfg-preset-edid').checked = false;
      await configHandlePresetApply();
      assert.equal(v2Mock.edidCmdLog.length, 0);
      assert.equal((await configState.device.readLiveCfg()).aspect_mode, 1);

      // Re-sync checkbox and apply console -> uploads 1080p60-2ch runtime EDID
      configUpdatePresetPreview({ syncEdidCheckbox: true });
      assert.equal(getEl('cfg-preset-edid').checked, true);
      await configHandlePresetApply();
      assert.equal(v2Mock.edidCmdLog.length, 1);
      assert.equal(getEl('edid-source').value, '1080p60-2ch');

      // Reconnect to TX V3 device while 'console' is still selected -> cfg-preset-edid must uncheck and disable
      nextHid = v3Mock;
      await configHandleConnect();
      assert.equal(getEl('cfg-preset-edid').checked, false);
      assert.equal(getEl('cfg-preset-edid').disabled, true);

      // Switch to surround on TX V3 -> cfg-preset-edid checks & enables, apply uploads 1080p60-5.1
      getEl('cfg-preset').value = 'surround';
      configUpdatePresetPreview({ syncEdidCheckbox: true });
      assert.equal(getEl('cfg-preset-edid').checked, true);
      assert.equal(getEl('cfg-preset-edid').disabled, false);
      await configHandlePresetApply();
      assert.equal(v3Mock.edidCmdLog.length, 1);
      const active = await configState.device.readActiveEdid();
      assert.equal(active.summary.cta861.audioDescriptors[0].maxChannels, 6);

      await configState.device.close();
      configState.device = null;
    }
  );
});

test('txCtrl (0xA0 0x0C): atomic blank scopes, cap_pattern, NVS txSaved, guards, and persistent partial-privacy DOM banners', async () => {
  // Read-only classification
  assert.equal(isStrictlyReadOnlyPayload(encodeOpenCfgTxGet(0)), true);
  assert.equal(isStrictlyReadOnlyPayload(encodeOpenCfgTxGet(1)), true);
  assert.equal(isStrictlyReadOnlyPayload(encodeOpenCfgTxSetParam(TxParam.CAP_PATTERN, 0)), false);
  assert.equal(isStrictlyReadOnlyPayload(encodeOpenCfgTxSetBlank({ txBlankEn: true, capBlankEn: true })), false);

  const sCaps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES;
  const mockS = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: sCaps, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET | CAP2_AUDIO_MIXER | CAP2_TX_CTRL, fwPatch: 0 },
  });

  const devS = await Ms213xDevice.openAndProbe(mockS);
  const st0 = await devS.readTxCtrl();
  assert.equal(st0.txBlankEn, false);
  assert.equal(st0.capBlankEn, false);
  assert.equal(st0.capPattern, TX_CAP_PAT_DEF_HW);
  assert.equal(st0.capPatternName, 'white');
  assert.deepEqual(st0.blankRgb, [0xFF, 0xFF, 0xFF]);
  assert.equal(getPrivacyScope(st0, true), 'off');
  assert.equal(getPartialPrivacyWarning(st0, true), null);

  await devS.setTxParam(TxParam.CAP_PATTERN, 0x08); // colorbar
  await devS.setTxParam(TxParam.AUD_SRC, 1); // mic
  await devS.setTxParam(TxParam.AUD_VOL, 12); // -6.0 dB
  const both = await devS.setTxBlank({
    txBlankEn: true,
    capBlankEn: true,
    rgb: [0x10, 0x20, 0x30],
    muteAudio: true,
    gcpAvmute: true,
  });
  assert.equal(both.txBlankEn, true);
  assert.equal(both.capBlankEn, true);
  assert.deepEqual(both.blankRgb, [0x10, 0x20, 0x30]);
  assert.equal(both.capPattern, 0x08);
  assert.equal(both.capPatternName, 'colorbar');
  assert.equal(both.audSrcName, 'mic');
  assert.equal(both.audVolDb, -6.0);
  assert.equal(getPrivacyScope(both, true), 'both');
  assert.equal(getPartialPrivacyWarning(both, true), null);

  // NVS save reports txSaved = true
  const nvsSaved = await devS.saveCfgNvs({ pollDelayMs: 0 });
  assert.equal(nvsSaved.hasSaved, true);
  assert.equal(nvsSaved.txSaved, true);

  // Loopout-only triggers loud USB CAPTURE IS STILL LIVE warning
  const lo = await devS.setTxBlank({ txBlankEn: true, capBlankEn: false });
  assert.equal(getPrivacyScope(lo, true), 'loopout');
  assert.match(getPartialPrivacyWarning(lo, true), /USB CAPTURE IS STILL LIVE/);

  // Capture-only triggers loud HDMI LOOP-OUT IS STILL LIVE warning
  const cap = await devS.setTxBlank({ txBlankEn: false, capBlankEn: true });
  assert.equal(getPrivacyScope(cap, true), 'capture');
  assert.match(getPartialPrivacyWarning(cap, true), /HDMI LOOP-OUT IS STILL LIVE/);

  // Reset restores capPattern=0x04 white + #FFFFFF and unblanks both
  const rst = await devS.resetTxCtrl();
  assert.equal(rst.txBlankEn, false);
  assert.equal(rst.capBlankEn, false);
  assert.equal(rst.capPattern, TX_CAP_PAT_DEF_HW);
  assert.deepEqual(rst.blankRgb, [0xFF, 0xFF, 0xFF]);
  await devS.close();

  // V2 non-S MS2131 refuses aud_src, but allows raw VSIF passthrough (VSIF_MODE === 1)
  const mock31 = new MockHidDevice({
    vid: 0x345F,
    pid: 0x2131,
    family: ChipFamily.V2,
    numbered: false,
    openCfg: { targetId: TARGET_MS2131, capFlags: CAP_HDMI_TX | CAP_FLASH_SAVE, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET | CAP2_TX_CTRL, fwPatch: 0 },
  });
  const dev31 = await Ms213xDevice.openAndProbe(mock31);
  await assert.rejects(() => dev31.setTxParam(TxParam.AUD_SRC, 1), /S-series/);
  assert.equal(await dev31.setTxParam(TxParam.VSIF_MODE, 1), 1);
  assert.equal((await dev31.readTxCtrl()).vsifModeName, 'passthrough');
  assert.equal(await dev31.setTxParam(TxParam.VSIF_MODE, 2), 2); // strip allowed on V2
  await dev31.close();

  // TX-less MS2130 and MS2130S refuse VSIF_MODE === 1 (requires CAP_HDMI_TX)
  for (const [vid, pid, family, numbered, targetId, capFlags] of [
    [MACROSILICON_VID, 0x2130, ChipFamily.V2, false, TARGET_MS2130, CAP_FLASH_SAVE],
    [MACROSILICON_VID, 0x2132, ChipFamily.V3, true, TARGET_MS2130S, CAP_FLASH_SAVE | CAP_S_SERIES],
  ]) {
    const noTxMock = new MockHidDevice({
      vid,
      pid,
      family,
      numbered,
      openCfg: { targetId, capFlags, fwMajor: 0, fwMinor: 7 },
      openCfg2: { cap2Flags: CAP2_COLD_RESET | CAP2_TX_CTRL, fwPatch: 0 },
    });
    const noTxDev = await Ms213xDevice.openAndProbe(noTxMock);
    await assert.rejects(() => noTxDev.setTxParam(TxParam.VSIF_MODE, 1), /CAP_HDMI_TX/);
    await noTxDev.close();
  }

  // V2 MS2131 UI keeps #tx-vsif-mode option 1 (passthrough) enabled
  await withMockDom(
    {
      'tx-scope': {
        value: 'both',
        options: [{ value: 'both' }, { value: 'loopout' }, { value: 'capture' }],
      },
      'tx-vsif-mode': {
        value: '0',
        options: [{ value: '0', disabled: true }, { value: '1', disabled: true }, { value: '2', disabled: true }],
      },
      'mix-monitor': {
        value: '0',
        options: [{ value: '0' }, { value: '1' }, { value: '2' }, { value: '3' }],
      },
    },
    async ({ getEl, setNavigator }) => {
      setNavigator({ hid: { requestDevice: async () => [mock31] } });
      configState.device = null;
      configState.busy = false;
      await configHandleConnect();
      assert.equal(getEl('tx-vsif-mode').disabled, false);
      assert.equal(getEl('tx-vsif-mode').options[1].disabled, false);
      await configState.device.close();
      configState.device = null;
    }
  );

  // DOM integration: both #privacy-warning-top and #tx-privacy-warning appear on partial privacy
  await withMockDom(
    {
      'tx-scope': {
        value: 'both',
        options: [{ value: 'both' }, { value: 'loopout' }, { value: 'capture' }],
      },
      'tx-blank-color': { value: '#000040' },
      'tx-cap-pattern': { value: '17' },
      'tx-blank-mute-aud': { checked: true },
      'tx-blank-gcp-avmute': { checked: false },
      'tx-p21-btn': { checked: false },
      'tx-vsif-mode': {
        value: '0',
        options: [{ value: '0' }, { value: '1' }, { value: '2' }],
      },
      'mix-monitor': {
        value: '0',
        options: [{ value: '0' }, { value: '1' }, { value: '2' }, { value: '3' }],
      },
      'privacy-warning-top': { hidden: true, textContent: '' },
      'tx-privacy-warning': { hidden: true, textContent: '' },
    },
    async ({ getEl, setNavigator }) => {
      setNavigator({ hid: { requestDevice: async () => [mockS] } });
      configState.device = null;
      configState.busy = false;
      await configHandleConnect();
      assert.equal(getEl('sec-tx').hidden, false);
      assert.equal(getEl('privacy-warning-top').hidden, true);
      assert.equal(getEl('tx-privacy-warning').hidden, true);

      // Default scope = both -> no partial warning
      await configHandleTxBlank(true);
      assert.equal(getEl('privacy-warning-top').hidden, true);
      assert.equal(getEl('tx-privacy-warning').hidden, true);

      // Partial scope = loopout -> BOTH banners visible with USB CAPTURE IS STILL LIVE
      getEl('tx-scope').value = 'loopout';
      await configHandleTxBlank(true);
      assert.equal(getEl('privacy-warning-top').hidden, false);
      assert.equal(getEl('tx-privacy-warning').hidden, false);
      assert.match(getEl('privacy-warning-top').textContent, /USB CAPTURE IS STILL LIVE/);
      assert.match(getEl('tx-privacy-warning').textContent, /USB CAPTURE IS STILL LIVE/);

      // Partial scope = capture -> BOTH banners visible with HDMI LOOP-OUT IS STILL LIVE
      getEl('tx-scope').value = 'capture';
      await configHandleTxBlank(true);
      assert.equal(getEl('privacy-warning-top').hidden, false);
      assert.equal(getEl('tx-privacy-warning').hidden, false);
      assert.match(getEl('privacy-warning-top').textContent, /HDMI LOOP-OUT IS STILL LIVE/);
      assert.match(getEl('tx-privacy-warning').textContent, /HDMI LOOP-OUT IS STILL LIVE/);

      // Unblank -> BOTH banners hide
      await configHandleTxBlank(false);
      assert.equal(getEl('privacy-warning-top').hidden, true);
      assert.equal(getEl('tx-privacy-warning').hidden, true);

      await configState.device.close();
      configState.device = null;
    }
  );
});

test('proto & config.html: TX_CAP_PATTERNS default label parity (0x04 Default vs 0x11)', () => {
  const pat04 = TX_CAP_PATTERNS.find((p) => p.value === 0x04);
  const pat11 = TX_CAP_PATTERNS.find((p) => p.value === 0x11);
  assert.equal(pat04?.label, 'Solid White (0x04 - Default)');
  assert.equal(pat11?.label, 'Solid Black (0x11)');

  const configHtml = fs.readFileSync(path.join(path.dirname(new URL(import.meta.url).pathname), 'config.html'), 'utf8');
  const selMatch = configHtml.match(/<select id="tx-cap-pattern">([\s\S]*?)<\/select>/);
  assert.ok(selMatch, 'config.html missing #tx-cap-pattern select');
  const htmlOpts = [];
  for (const m of selMatch[1].matchAll(/<option value="(\d+)"[^>]*>([^<]+)<\/option>/g)) {
    htmlOpts.push({ value: Number(m[1]), label: m[2] });
  }
  assert.equal(htmlOpts.length, TX_CAP_PATTERNS.length);
  for (const opt of htmlOpts) {
    const protoEntry = TX_CAP_PATTERNS.find((p) => p.value === opt.value);
    assert.ok(protoEntry, `TX_CAP_PATTERNS missing value ${opt.value}`);
    assert.equal(protoEntry.label, opt.label);
  }
});

test('app & config_app: handleFileChange and handleEdidFile catch file read and validation errors', async () => {
  await withMockDom({}, async ({ getEl, setNavigator }) => {
    setNavigator({ hid: { requestDevice: async () => [] } });
    flashState.device = null;
    flashState.imageBytes = null;
    flashState.imageError = null;

    await flashHandleFileChange({
      name: 'unreadable.bin',
      arrayBuffer: async () => {
        throw new Error('disk read failure');
      },
    });
    assert.equal(flashState.imageBytes, null);
    assert.equal(flashState.imageError, 'disk read failure');
    assert.match(getEl('image-status').textContent, /disk read failure/);
    assert.match(getEl('log').textContent, /Image check failed \(unreadable\.bin\): disk read failure/);
  });

  await withMockDom({}, async ({ getEl }) => {
    configState.uploadedEdidBytes = new Uint8Array(128);

    await configHandleEdidFile({
      name: 'bad-read.edid',
      arrayBuffer: async () => {
        throw new Error('permission denied');
      },
    });
    assert.equal(configState.uploadedEdidBytes, null);
    assert.match(getEl('log').textContent, /EDID file error \(bad-read\.edid\): permission denied/);

    await configHandleEdidFile({
      name: 'corrupt.edid',
      arrayBuffer: async () => new Uint8Array(16).buffer,
    });
    assert.equal(configState.uploadedEdidBytes, null);
    assert.match(getEl('log').textContent, /EDID file error \(corrupt\.edid\):/);
  });
});

test('webhid & app: stock 345f:0001 4095B Report 1 padding and empty recovery picker CLI fallback', async () => {
  const paddedDev = {
    vendorId: MACROSILICON_VID,
    productId: 0x0001,
    opened: false,
    collections: [
      {
        usagePage: 0xFF00,
        usage: 0x0001,
        featureReports: [
          { reportId: 1, items: [{ reportSize: 8, reportCount: 4095 }] },
          { reportId: 2, items: [{ reportSize: 8, reportCount: 4095 }] },
          { reportId: 3, items: [{ reportSize: 8, reportCount: 4095 }] },
        ],
      },
    ],
    sent: [],
    async open() {
      this.opened = true;
    },
    async close() {
      this.opened = false;
    },
    async sendFeatureReport(rid, data) {
      this.sent.push({ rid, data: new Uint8Array(data) });
    },
    async receiveFeatureReport(rid) {
      assert.equal(rid, 1);
      const out = new Uint8Array(4096);
      out[0] = 0x01;
      out.set([0xF4, 0x00, 0x00, 0x00, 0x00, 0xEF, 0x40, 0x14], 1);
      return new DataView(out.buffer);
    },
  };

  const info = inspectDeviceCollections(paddedDev);
  assert.equal(info.framing, Framing.NUMBERED_REPORT1);
  assert.equal(info.report1PayloadLen, 4095);
  assert.equal(info.hasBulkReport3, true);
  assert.equal(info.report3PayloadLen, 4095);

  const tr = new WebHidTransport(paddedDev, info);
  await tr.open();
  const cmd = new Uint8Array([0xF4, 0, 0, 0, 0, 0, 0, 0]);
  const rx = await tr.xfer8(cmd);
  assert.equal(paddedDev.sent.length, 1);
  assert.equal(paddedDev.sent[0].rid, 1);
  assert.equal(paddedDev.sent[0].data.length, 4095);
  assert.deepEqual(Array.from(paddedDev.sent[0].data.subarray(0, 8)), Array.from(cmd));
  assert.ok(paddedDev.sent[0].data.subarray(8).every((b) => b === 0));
  assert.deepEqual(Array.from(rx), [0xF4, 0x00, 0x00, 0x00, 0x00, 0xEF, 0x40, 0x14]);

  // Also accept unprefixed 4095 B padded reply.
  const unprefixed = new Uint8Array(4095);
  unprefixed.set([0xB5, 0x1F, 0xC0, 0x34, 0x5F, 0x21, 0x31, 0x00], 0);
  const rxUnprefixed = extractFeaturePayload(new DataView(unprefixed.buffer), 1, 8, 4095);
  assert.deepEqual(Array.from(rxUnprefixed), [0xB5, 0x1F, 0xC0, 0x34, 0x5F, 0x21, 0x31, 0x00]);

  // Windows Chrome WebHID unprefixed 4095 B reply whose payload byte 0 is 0x01 MUST NOT strip byte 0!
  const unprefixedStartsWith1 = new Uint8Array(4095);
  unprefixedStartsWith1.set([0x01, 0xB5, 0x1F, 0xC0, 0x34, 0x5F, 0x21, 0x31], 0);
  const rxStartsWith1 = extractFeaturePayload(new DataView(unprefixedStartsWith1.buffer), 1, 8, 4095);
  assert.deepEqual(Array.from(rxStartsWith1), [0x01, 0xB5, 0x1F, 0xC0, 0x34, 0x5F, 0x21, 0x31]);

  // Prefixed 4096 B reply (declaredReportLen + 1 with leading reportId=1) DOES strip byte 0.
  const prefixed4096 = new Uint8Array(4096);
  prefixed4096.set([0x01, 0xB5, 0xFF, 0x00, 0xA7, 0x13, 0x0A, 0x00, 0x00], 0);
  const rxPrefixed4096 = extractFeaturePayload(new DataView(prefixed4096.buffer), 1, 8, 4095);
  assert.deepEqual(Array.from(rxPrefixed4096), [0xB5, 0xFF, 0x00, 0xA7, 0x13, 0x0A, 0x00, 0x00]);

  // UGREEN UG307-95348 (2b89:5348) is recognized as S-series MS2130S (Report 0 refused).
  assert.equal(isSSeriesPid(0x2B89, 0x5348), true);
  assert.equal(pidToTargetId(0x2B89, 0x5348), TARGET_MS2130S);
  await tr.close();

  // Reject 4095 B Report 1 if IDs 2 and 3 are not both present.
  assert.throws(
    () =>
      inspectDeviceCollections({
        vendorId: MACROSILICON_VID,
        productId: 0x0001,
        collections: [
          {
            usagePage: 0xFF00,
            usage: 0x0001,
            featureReports: [
              { reportId: 1, items: [{ reportSize: 8, reportCount: 4095 }] },
              { reportId: 3, items: [{ reportSize: 8, reportCount: 4095 }] },
            ],
          },
        ],
      }),
    /Unsupported HID feature report layout/
  );

  // Empty recovery picker shows actionable CLI fallback for < v0.7.2 firmware.
  await withMockDom({}, async ({ getEl, setNavigator }) => {
    setNavigator({ hid: { requestDevice: async () => [] } });
    flashState.device = null;
    flashState.busy = false;
    flashState.awaitingRecoveryReconnect = true;
    flashState.recoveryPickerEmpty = false;
    await flashHandleConnect();
    assert.equal(flashState.recoveryPickerEmpty, true);
    assert.match(getEl('device-status').textContent, /ms213xtool flash write --in-recovery --no-backup-check --reboot/);
    assert.match(getEl('log').textContent, /ms213xtool flash write --in-recovery --no-backup-check --reboot/);
    flashState.awaitingRecoveryReconnect = false;
    flashState.recoveryPickerEmpty = false;
  });
});

// =========================================================================
// 7. OS-Specific Edge Cases, 4096 B Framing, V2/V3 Cold Reset, & App Flow
// =========================================================================

test('webhid linux: composite hidraw collection priority, missing vendor error, and device filters', async () => {
  // Composite descriptor: standard HID (0x0001/0x000C) + secondary vendor (0xFF01) before 0xFF00.
  const compositeDev = {
    vendorId: MACROSILICON_VID,
    productId: 0x0001,
    collections: [
      { usagePage: 0x0001, usage: 0x0006, featureReports: [{ reportId: 0, items: [{ reportSize: 8, reportCount: 8 }] }] },
      { usagePage: 0x000C, usage: 0x0001, featureReports: [{ reportId: 0, items: [{ reportSize: 8, reportCount: 4 }] }] },
      {
        usagePage: 0xFF01,
        usage: 0x0002,
        featureReports: [{ reportId: 0, items: [{ reportSize: 8, reportCount: 8 }] }],
      },
      ...makeCollections({ numbered: true, report3Len: 4095 }),
    ],
  };
  const info = inspectDeviceCollections(compositeDev);
  assert.equal(info.usagePage, 0xFF00);
  assert.equal(info.framing, Framing.NUMBERED_REPORT1);
  assert.equal(info.hasReport2, true);
  assert.equal(info.hasBulkReport3, true);
  assert.equal(info.report3PayloadLen, 4095);

  // Vendor usagePage 0xFF01 still accepted when 0xFF00 is absent.
  const ff01Only = {
    vendorId: MACROSILICON_VID,
    productId: 0x2130,
    collections: [
      { usagePage: 0x0001, usage: 0x0002, featureReports: [] },
      {
        usagePage: 0xFF01,
        usage: 0x0001,
        featureReports: [{ reportId: 0, items: [{ reportSize: 8, reportCount: 8 }] }],
      },
    ],
  };
  const infoFf01 = inspectDeviceCollections(ff01Only);
  assert.equal(infoFf01.usagePage, 0xFF01);
  assert.equal(infoFf01.framing, Framing.UNNUMBERED_REPORT0);

  // Missing vendor collection (>= 0xFF00) throws cleanly.
  assert.throws(
    () =>
      inspectDeviceCollections({
        vendorId: MACROSILICON_VID,
        productId: 0x2133,
        collections: [
          { usagePage: 0x0001, usage: 0x0006, featureReports: [{ reportId: 1, items: [{ reportSize: 8, reportCount: 8 }] }] },
          { usagePage: 0x000C, usage: 0x0001, featureReports: [] },
        ],
      }),
    /No vendor HID collection/
  );

  // requestMs213xDevice prioritizes vendor collection (>= 0xFF00) over non-vendor interfaces.
  const nonVendorEntry = {
    vendorId: MACROSILICON_VID,
    productId: 0x2133,
    collections: [{ usagePage: 0x0001, usage: 0x0006, featureReports: [] }],
  };
  const vendorEntry = {
    vendorId: MACROSILICON_VID,
    productId: 0x2133,
    collections: [
      { usagePage: 0x0001, usage: 0x0006, featureReports: [] },
      { usagePage: 0xFF00, usage: 0x0001, featureReports: [] },
    ],
  };
  let seenFilters = null;
  const picked = await requestMs213xDevice(WEBHID_FILTERS, {
    hid: {
      requestDevice: async ({ filters }) => {
        seenFilters = filters;
        return [nonVendorEntry, vendorEntry];
      },
    },
  });
  assert.equal(picked, vendorEntry);
  assert.equal(seenFilters, WEBHID_FILTERS);

  // Empty picker returns null, missing navigator.hid throws cleanly.
  const none = await requestMs213xDevice(WEBHID_RECOVERY_FILTERS, {
    hid: { requestDevice: async () => [] },
  });
  assert.equal(none, null);
  await assert.rejects(() => requestMs213xDevice(WEBHID_FILTERS, {}), /Browser HID is not available/);

  // Filter table coverage for normal, clone, recovery, and ROM VID:PIDs.
  const hasPair = (list, vid, pid) => list.some((f) => f.vendorId === vid && f.productId === pid);
  for (const [vid, pid] of [
    [MACROSILICON_VID, 0x2130],
    [MACROSILICON_VID, 0x2131],
    [MACROSILICON_VID, 0x2132],
    [MACROSILICON_VID, 0x2133],
    [0x2B89, 0x5348],
    [MACROSILICON_VID, 0x0001],
    [MACROSILICON_ROM_VID, 0x2130],
    [MACROSILICON_ROM_VID, 0x2131],
  ]) {
    assert.equal(hasPair(WEBHID_FILTERS, vid, pid), true, `WEBHID_FILTERS missing ${vid.toString(16)}:${pid.toString(16)}`);
  }
  for (const [vid, pid] of [
    [MACROSILICON_VID, 0x0001],
    [MACROSILICON_ROM_VID, 0x2130],
    [MACROSILICON_ROM_VID, 0x2131],
  ]) {
    assert.equal(
      hasPair(WEBHID_RECOVERY_FILTERS, vid, pid),
      true,
      `WEBHID_RECOVERY_FILTERS missing ${vid.toString(16)}:${pid.toString(16)}`
    );
  }
  assert.equal(hasPair(WEBHID_RECOVERY_FILTERS, MACROSILICON_VID, 0x2133), false);
});

test('webhid macos: split 0xFF00 collections, non-byte-aligned items, and IOHIDDataView lengths', () => {
  // Split vendor collections where Reports 1, 2, 3 live in separate 0xFF00 entries,
  // with non-byte-aligned items (totalBits % 8 !== 0) ignored cleanly.
  const macSplitDev = {
    vendorId: MACROSILICON_VID,
    productId: 0x2133,
    collections: [
      {
        usagePage: 0xFF00,
        usage: 0x0001,
        featureReports: [
          { reportId: 1, items: [{ reportSize: 8, reportCount: 8 }] },
          { reportId: 9, items: [{ reportSize: 1, reportCount: 3 }] },
        ],
      },
      {
        usagePage: 0xFF00,
        usage: 0x0001,
        featureReports: [
          { reportId: 2, items: [{ reportSize: 8, reportCount: 63 }] },
        ],
      },
      {
        usagePage: 0xFF00,
        usage: 0x0001,
        featureReports: [
          { reportId: 3, items: [{ reportSize: 8, reportCount: 4095 }] },
          { reportId: 10, items: [{ reportSize: 3, reportCount: 5 }] },
        ],
      },
    ],
  };
  const splitInfo = inspectDeviceCollections(macSplitDev);
  assert.equal(splitInfo.framing, Framing.NUMBERED_REPORT1);
  assert.equal(splitInfo.report1PayloadLen, 8);
  assert.equal(splitInfo.hasReport2, true);
  assert.equal(splitInfo.hasBulkReport3, true);
  assert.equal(splitInfo.report3PayloadLen, 4095);

  // Unnumbered Report 0 also ignores non-byte-aligned sibling items.
  const macRep0 = inspectDeviceCollections({
    vendorId: MACROSILICON_VID,
    productId: 0x2130,
    collections: [
      {
        usagePage: 0xFF00,
        usage: 0x0001,
        featureReports: [
          { reportId: 0, items: [{ reportSize: 8, reportCount: 8 }] },
          { reportId: 7, items: [{ reportSize: 5, reportCount: 3 }] },
        ],
      },
    ],
  });
  assert.equal(macRep0.framing, Framing.UNNUMBERED_REPORT0);

  // extractFeaturePayload across 8 B, 4095 B, and 4096 B declared lengths (prefixed, unprefixed, byte0=0x01, byteOffset).
  for (const declaredLen of [8, 4095, 4096]) {
    const prefixedBuf = new Uint8Array(declaredLen + 1);
    prefixedBuf[0] = 0x01;
    prefixedBuf.set([0xB5, 0x1F, 0xC0, 0xAA, 0xBB, 0xCC, 0xDD, 0x00], 1);
    const rxPref = extractFeaturePayload(new DataView(prefixedBuf.buffer), 1, 8, declaredLen);
    assert.deepEqual(Array.from(rxPref), [0xB5, 0x1F, 0xC0, 0xAA, 0xBB, 0xCC, 0xDD, 0x00]);

    const backing = new Uint8Array(declaredLen + 16);
    backing[4] = 0x01; // payload byte 0 === 0x01 must NOT be stripped when unprefixed!
    backing.set([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08], 4);
    const unprefDv = new DataView(backing.buffer, 4, declaredLen);
    const rxUnpref = extractFeaturePayload(unprefDv, 1, 8, declaredLen);
    assert.deepEqual(Array.from(rxUnpref), [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
  }

  // Truncated and misaligned buffers must throw explicitly.
  assert.throws(() => extractFeaturePayload(null, 1, 8, 8), /Invalid DataView/);
  assert.throws(
    () => extractFeaturePayload(new DataView(new Uint8Array(7).buffer), 1, 8, 8),
    /Short or misaligned/
  );
  assert.throws(
    () => extractFeaturePayload(new DataView(new Uint8Array([0x02, 1, 2, 3, 4, 5, 6, 7, 8]).buffer), 1, 8, 8),
    /Short or misaligned/
  );
  assert.throws(
    () => extractFeaturePayload(new DataView(new Uint8Array(4094).buffer), 3, 4095, 4095),
    /Short or misaligned/
  );
  assert.throws(
    () => extractFeaturePayload(new DataView(new Uint8Array(4095).buffer), 3, 4096, 4096),
    /Short or misaligned/
  );
});

test('webhid windows: 4096 B Report Count padding, prefixed/unprefixed bulk R/W, and Report 0 refusal', async () => {
  const win4096Dev = {
    vendorId: MACROSILICON_VID,
    productId: 0x0001,
    opened: false,
    collections: [
      {
        usagePage: 0xFF00,
        usage: 0x0001,
        featureReports: [
          { reportId: 1, items: [{ reportSize: 8, reportCount: 4096 }] },
          { reportId: 2, items: [{ reportSize: 8, reportCount: 63 }] },
          { reportId: 3, items: [{ reportSize: 8, reportCount: 4096 }] },
        ],
      },
    ],
    sent: [],
    nextReplyMode: 'prefixed4097',
    bulkReadMode: 'unprefixed4096',
    bulkBacking: new Uint8Array(4096).fill(0xFF),
    async open() {
      this.opened = true;
    },
    async close() {
      this.opened = false;
    },
    async sendFeatureReport(rid, data) {
      const copy = new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice();
      this.sent.push({ rid, data: copy });
      if (rid === BULK_REPORT_ID) {
        this.bulkBacking.set(copy.subarray(0, 4096), 0);
      }
    },
    async receiveFeatureReport(rid) {
      if (rid === 1) {
        if (this.nextReplyMode === 'prefixed4097') {
          const buf = new Uint8Array(4097);
          buf[0] = 0x01;
          buf.set([0xF4, 0x00, 0x04, 0x00, 0x00, 0, 0, 0], 1);
          return new DataView(buf.buffer);
        }
        const buf = new Uint8Array(4096);
        buf.set([0x01, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77], 0);
        return new DataView(buf.buffer);
      }
      if (rid === BULK_REPORT_ID) {
        if (this.bulkReadMode === 'prefixed4097') {
          const buf = new Uint8Array(4097);
          buf[0] = BULK_REPORT_ID;
          buf.set(this.bulkBacking, 1);
          return new DataView(buf.buffer);
        }
        return new DataView(this.bulkBacking.slice().buffer);
      }
      throw new Error(`Unexpected rid ${rid}`);
    },
  };

  const info4096 = inspectDeviceCollections(win4096Dev);
  assert.equal(info4096.framing, Framing.NUMBERED_REPORT1);
  assert.equal(info4096.report1PayloadLen, 4096);
  assert.equal(info4096.hasReport2, true);
  assert.equal(info4096.hasBulkReport3, true);
  assert.equal(info4096.report3PayloadLen, 4096);

  const tr = new WebHidTransport(win4096Dev, info4096);
  await tr.open();

  // 0xF4 padded to 4096 B, reply 4097 B prefixed strips leading 0x01.
  const f4 = encodeFlashSize();
  const f4Rx = await tr.xfer8(f4);
  assert.deepEqual(Array.from(f4Rx), [0xF4, 0x00, 0x04, 0x00, 0x00, 0, 0, 0]);
  assert.equal(win4096Dev.sent[0].rid, 1);
  assert.equal(win4096Dev.sent[0].data.length, 4096);
  assert.deepEqual(Array.from(win4096Dev.sent[0].data.subarray(0, 8)), Array.from(f4));
  assert.ok(win4096Dev.sent[0].data.subarray(8).every((b) => b === 0));

  // Unprefixed 4096 B reply preserves byte 0 === 0x01.
  win4096Dev.nextReplyMode = 'unprefixed4096';
  const rxKeep01 = extractFeaturePayload(await win4096Dev.receiveFeatureReport(1), 1, 8, 4096);
  assert.deepEqual(Array.from(rxKeep01), [0x01, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77]);

  // 0xFC 0x01 and 0xFC 0x5A 0xA5 0x3C zero-padded to 4096 B.
  const fcRec = encodeHidOnlySet(true);
  await tr.sendFlashCmd(fcRec, ChipFamily.V3);
  const fcSent = win4096Dev.sent.at(-1);
  assert.equal(fcSent.data.length, 4096);
  assert.deepEqual(Array.from(fcSent.data.subarray(0, 8)), Array.from(fcRec));
  assert.ok(fcSent.data.subarray(8).every((b) => b === 0));

  const fcCold = encodeColdReset();
  await tr.sendFlashCmd(fcCold, ChipFamily.V3);
  const coldSent = win4096Dev.sent.at(-1);
  assert.equal(coldSent.data.length, 4096);
  assert.deepEqual(Array.from(coldSent.data.subarray(0, 8)), Array.from(fcCold));
  assert.ok(coldSent.data.subarray(8).every((b) => b === 0));

  // bulkWriteFlashChunk pads 4095 B payload to 4096 B (byte 4095 === 0xFF) and pads 0xE7 arm to 4096 B.
  const chunk4095 = new Uint8Array(BULK_CHUNK_MAX);
  for (let i = 0; i < chunk4095.length; i++) {
    chunk4095[i] = (i * 29 + 3) & 0xFF;
  }
  // Ensure byte 0 is 0x03 (=== BULK_REPORT_ID) to verify unprefixed 4096 B read does NOT strip it!
  assert.equal(chunk4095[0], BULK_REPORT_ID);
  await tr.bulkWriteFlashChunk(0x001000, chunk4095, ChipFamily.V3);
  const armSent = win4096Dev.sent.at(-2);
  const bulkSent = win4096Dev.sent.at(-1);
  assert.equal(armSent.rid, 1);
  assert.equal(armSent.data.length, 4096);
  assert.equal(armSent.data[0], OP_BULK_FLASH_ARM);
  assert.ok(armSent.data.subarray(8).every((b) => b === 0));
  assert.equal(bulkSent.rid, BULK_REPORT_ID);
  assert.equal(bulkSent.data.length, 4096);
  assert.deepEqual(bulkSent.data.subarray(0, BULK_CHUNK_MAX), chunk4095);
  assert.equal(bulkSent.data[BULK_CHUNK_MAX], 0xFF);

  // bulkReadFlashChunk succeeds for both unprefixed 4096 B (with byte 0 === 0x03) and prefixed 4097 B.
  win4096Dev.bulkReadMode = 'unprefixed4096';
  const rbUnpref = await tr.bulkReadFlashChunk(0x001000, BULK_CHUNK_MAX);
  assert.equal(rbUnpref.length, BULK_CHUNK_MAX);
  assert.deepEqual(rbUnpref, chunk4095);

  win4096Dev.bulkReadMode = 'prefixed4097';
  const rbPref = await tr.bulkReadFlashChunk(0x001000, BULK_CHUNK_MAX);
  assert.equal(rbPref.length, BULK_CHUNK_MAX);
  assert.deepEqual(rbPref, chunk4095);
  await tr.close();

  // Report 0 strictly refused on V3 (345f:2132, 345f:2133, 2b89:5348) and 345f:0001 recovery.
  const rd = encodeReadData(0xFF00);
  const wr = encodeWriteData(0x2000, 0x00);
  for (const [vid, pid] of [
    [MACROSILICON_VID, 0x2132],
    [MACROSILICON_VID, 0x2133],
    [0x2B89, 0x5348],
    [MACROSILICON_VID, 0x0001],
  ]) {
    assert.equal(isSSeriesPid(vid, pid), true);
    assert.throws(
      () => inspectDeviceCollections({ vendorId: vid, productId: pid, collections: makeCollections({ numbered: false }) }),
      /Refusing unnumbered Report 0/
    );
    assert.throws(
      () => validateReadOnlyReport(0x00, rd, vid, pid, Framing.UNNUMBERED_REPORT0),
      /Refusing Report ID 0/
    );
    assert.throws(
      () => validateFlashReport(0x00, wr, vid, pid, Framing.UNNUMBERED_REPORT0, ChipFamily.V3),
      /Refusing Report ID 0/
    );
  }

  // V2 Mask ROM PIDs (534d:2130, 534d:2131) work on numbered Report 1 and forbid cold reset on Report 0.
  for (const pid of [0x2130, 0x2131]) {
    const romInfo = inspectDeviceCollections({
      vendorId: MACROSILICON_ROM_VID,
      productId: pid,
      collections: makeCollections({ numbered: true, report3Len: null }),
    });
    assert.equal(romInfo.framing, Framing.NUMBERED_REPORT1);
    assert.throws(
      () => validateFlashReport(0x00, encodeColdReset(), MACROSILICON_ROM_VID, pid, Framing.UNNUMBERED_REPORT0, ChipFamily.V2),
      /Forbidden atomic cold reset/
    );
  }
});

test('flasher & app: V2/V3 coldReset guardrails, rebootAfterFlash fallback, and end-to-end reconnect UI flow', async () => {
  const v2Caps = CAP_UVC_XU | CAP_FLASH_SAVE | CAP_ASPECT_MODE;
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD;

  // 1. V2 recovery WITH CAP2_COLD_RESET -> rebootAfterFlash sends 0xFC 5A A5 3C, catches disconnect, closes.
  const v2ColdMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x0001,
    family: ChipFamily.V2,
    numbered: true,
    report3Len: null,
    openCfg: { targetId: TARGET_MS2130, capFlags: v2Caps, cfgSource: 3, fwMajor: 0, fwMinor: 8 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 0 },
    disconnectOnColdReset: true,
  });
  const v2ColdDev = await Ms213xDevice.openAndProbe(v2ColdMock);
  assert.equal(v2ColdDev.supportsColdReset(), true);
  const v2ColdRes = await rebootAfterFlash(v2ColdDev);
  assert.equal(v2ColdRes.coldReset, true);
  assert.equal(v2ColdRes.replugRequired, false);
  assert.equal(v2ColdMock.coldResetCount, 1);
  assert.equal(v2ColdMock.opened, false);

  // 2. V2 recovery WITHOUT CAP2_COLD_RESET -> rebootAfterFlash falls back to 0xFC 00 + 0xB6 DD FF 5A.
  const v2SoftMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x0001,
    family: ChipFamily.V2,
    numbered: true,
    report3Len: null,
    openCfg: { targetId: TARGET_MS2130, capFlags: v2Caps, cfgSource: 3, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: 0, fwPatch: 3 },
  });
  const v2SoftDev = await Ms213xDevice.openAndProbe(v2SoftMock);
  assert.equal(v2SoftDev.supportsColdReset(), false);
  const v2SoftRes = await rebootAfterFlash(v2SoftDev);
  assert.equal(v2SoftRes.coldReset, false);
  assert.equal(v2SoftRes.replugRequired, true);
  assert.equal(v2SoftMock.coldResetCount, 0);
  assert.equal(v2SoftMock.opened, false);
  assert.equal(
    v2SoftMock.txLog.some((t) => t.data[0] === OP_HID_ONLY_SET && t.data[1] === 0x00),
    true
  );
  assert.equal(
    v2SoftMock.txLog.some((t) => t.data[0] === OP_WRITE_DATA && t.data[1] === 0xDD && t.data[2] === 0xFF && t.data[3] === 0x5A),
    true
  );

  // 3. coldReset() guardrails: non-recovery, V1, and Report 0 framing.
  const v3NormalMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x2133,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps },
    openCfg2: { cap2Flags: CAP2_COLD_RESET },
  });
  const v3NormalDev = await Ms213xDevice.openAndProbe(v3NormalMock);
  await assert.rejects(() => v3NormalDev.coldReset(), /only permitted in 345f:0001 recovery mode/);
  await v3NormalDev.close();

  const v1Mock = new MockHidDevice({
    vid: MACROSILICON_ROM_VID,
    pid: 0x2109,
    family: ChipFamily.V1,
    numbered: false,
    report3Len: null,
  });
  v1Mock.xdata[0xFF00] = 0x00;
  v1Mock.xdata[0xF800] = 0xA7;
  v1Mock.xdata[0xF801] = 0x10;
  v1Mock.xdata[0xF802] = 0x9A;
  const v1Dev = await Ms213xDevice.openAndProbe(v1Mock);
  await assert.rejects(() => v1Dev.coldReset(), /only supported on V2\/V3/);
  await v1Dev.close();

  const rep0RecMock = new MockHidDevice({
    vid: MACROSILICON_ROM_VID,
    pid: 0x2130,
    family: ChipFamily.V2,
    numbered: false,
    report3Len: null,
    openCfg: { targetId: TARGET_MS2130, capFlags: v2Caps, cfgSource: 3 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET },
  });
  const rep0RecDev = await Ms213xDevice.openAndProbe(rep0RecMock);
  await assert.rejects(() => rep0RecDev.coldReset(), /Forbidden atomic cold reset/);
  await rep0RecDev.close();

  // 4. End-to-end app.js state-machine flow driven via init() + DOM click handlers:
  //    normal 0.7.3 -> backup + enterRecovery -> recovery 345f:0001 -> flash + cold reset -> normal 0.8.0.
  const img073 = buildSyntheticImage({
    v3: true,
    withOsd: false,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: v3Caps, fwVer: [0, 7, 3] }),
  });
  const img080 = buildSyntheticImage({
    v3: true,
    withOsd: true,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: v3Caps, fwVer: [0, 8, 0] }),
  });

  const normal073 = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x2133,
    family: ChipFamily.V3,
    flashSize: 256 * 1024,
    initialFlash: img073,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 3 },
  });
  const rec073 = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x0001,
    family: ChipFamily.V3,
    flashSize: 256 * 1024,
    initialFlash: normal073.flash,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, cfgSource: 3, fwMajor: 0, fwMinor: 7 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 3 },
  });
  const normal080 = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x2133,
    family: ChipFamily.V3,
    flashSize: 256 * 1024,
    initialFlash: img080,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, fwMajor: 0, fwMinor: 8 },
    openCfg2: { cap2Flags: CAP2_COLD_RESET, fwPatch: 0 },
  });

  const pickerQueue = [normal073, rec073, normal080];
  const filterLog = [];
  const downloads = [];
  const prevDoc = globalThis.document;
  const prevNavDesc = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const prevFetch = globalThis.fetch;
  const prevCreateUrl = URL.createObjectURL;
  const prevRevokeUrl = URL.revokeObjectURL;

  const elems = new Map();
  const makeDomEl = (id) => ({
    id,
    value: '',
    max: 100,
    checked: false,
    disabled: false,
    hidden: false,
    textContent: '',
    scrollTop: 0,
    scrollHeight: 0,
    options: [],
    children: [],
    listeners: new Map(),
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    },
    async dispatch(type, ev = {}) {
      for (const fn of this.listeners.get(type) || []) {
        await fn(ev);
      }
    },
    appendChild(child) {
      this.children.push(child);
      return child;
    },
    click() {
      if (id === 'a' && this.download) downloads.push(this.download);
    },
    remove() {},
  });
  const getEl = (id) => {
    if (!elems.has(id)) elems.set(id, makeDomEl(id));
    return elems.get(id);
  };

  const hidListeners = new Map();
  try {
    globalThis.document = {
      body: makeDomEl('body'),
      getElementById: getEl,
      querySelectorAll: () => [],
      createElement: (tag) => makeDomEl(tag),
      createTextNode: (text) => ({ nodeType: 3, textContent: String(text) }),
    };
    globalThis.fetch = async () => ({ ok: false, status: 404 });
    URL.createObjectURL = () => 'blob:mock';
    URL.revokeObjectURL = () => {};
    Object.defineProperty(globalThis, 'navigator', {
      value: {
        userAgent: 'Linux x86_64',
        hid: {
          addEventListener(type, fn) {
            hidListeners.set(type, fn);
          },
          async requestDevice({ filters }) {
            filterLog.push(filters);
            return [pickerQueue.shift()];
          },
        },
      },
      configurable: true,
      writable: true,
    });

    flashState.device = null;
    flashState.disconnectedDevice = null;
    flashState.busy = false;
    flashState.imageBytes = null;
    flashState.imageName = null;
    flashState.imageInfo = null;
    flashState.imageError = null;
    flashState.imageSource = null;
    flashState.releaseIndex = null;
    flashState.selectedRelease = null;
    flashState.manifest = null;
    flashState.loadingRelease = false;
    flashState.awaitingRecoveryReconnect = false;
    flashState.recoveryPickerEmpty = false;
    flashState.pendingFlashAfterRecovery = false;
    flashState.backupKey = null;

    flashInit();
    await new Promise((r) => setTimeout(r, 5));

    // Step A: Connect normal 0.7.3 device via #btn-connect.
    await getEl('btn-connect').dispatch('click');
    assert.equal(filterLog[0], WEBHID_FILTERS);
    assert.ok(flashState.device);
    assert.match(getEl('device-status').textContent, /libre213x v0\.7\.3/);
    assert.equal(flashState.awaitingRecoveryReconnect, false);

    // Step B: Select 0.8.0 image via #file-input (handler triggers async handleFileChange).
    await getEl('file-input').dispatch('change', {
      target: {
        files: [{ name: 'ms2131s-0.8.0.bin', arrayBuffer: async () => img080.buffer.slice(0) }],
      },
    });
    for (let i = 0; i < 20 && !flashState.imageInfo; i++) {
      await new Promise((r) => setTimeout(r, 5));
    }
    assert.ok(flashState.imageInfo);
    assert.equal(getEl('btn-flash').disabled, false);

    // Step C: Click #btn-flash -> backup + 0xFC 0x01 -> awaitingRecoveryReconnect = true.
    await getEl('btn-flash').dispatch('click');
    assert.equal(downloads.length, 1);
    assert.equal(normal073.recoveryEnterCount, 1);
    assert.equal(flashState.device, null);
    assert.equal(flashState.awaitingRecoveryReconnect, true);
    assert.equal(flashState.pendingFlashAfterRecovery, true);
    assert.equal(getEl('btn-connect').textContent, 'Reconnect recovery device');
    assert.match(getEl('device-status').textContent, /Waiting for recovery device/);

    // Step D: Click #btn-connect -> connects 345f:0001 -> auto-flashes + SHA-256 verifies + cold reset.
    await getEl('btn-connect').dispatch('click');
    assert.equal(filterLog[1], WEBHID_RECOVERY_FILTERS);
    assert.equal(rec073.coldResetCount, 1);
    assert.equal(flashState.device, null);
    assert.equal(flashState.awaitingRecoveryReconnect, false);
    assert.equal(flashState.pendingFlashAfterRecovery, false);
    assert.equal(flashState.backupKey, null);
    assert.equal(getEl('btn-connect').textContent, 'Connect');
    assert.match(getEl('log').textContent, /Cold reset sent, booting new firmware/);

    // Step E: Click #btn-connect -> reconnects normal 0.8.0 device cleanly.
    await getEl('btn-connect').dispatch('click');
    assert.equal(filterLog[2], WEBHID_FILTERS);
    assert.ok(flashState.device);
    assert.equal(flashState.awaitingRecoveryReconnect, false);
    assert.equal(flashState.pendingFlashAfterRecovery, false);
    assert.match(getEl('device-status').textContent, /libre213x v0\.8\.0/);

    await flashState.device.close();
    flashState.device = null;
  } finally {
    globalThis.document = prevDoc;
    globalThis.fetch = prevFetch;
    URL.createObjectURL = prevCreateUrl;
    URL.revokeObjectURL = prevRevokeUrl;
    if (prevNavDesc) {
      Object.defineProperty(globalThis, 'navigator', prevNavDesc);
    } else {
      delete globalThis.navigator;
    }
  }
});

// =========================================================================
// 8. M2 Parity Tests: V3 Serial Preservation, OSD Cap Gate, hasLoopOut, RGB Sync, P2.1 Guard
// =========================================================================

test('flasher: V3a and V3b preserve 0x018040..0x018FFF serial with SHA-256 verification before restore', async () => {
  const v3Caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_UVC_XU | CAP_FLASH_SAVE | CAP_S_SERIES | CAP_OSD;
  const v3aImg = buildSyntheticImage({
    v3: true,
    withOsd: false,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: v3Caps }),
  });
  const v3bImg = buildSyntheticImage({
    v3: true,
    withOsd: true,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: v3Caps }),
  });
  const serial16 = new TextEncoder().encode('2026122100009876');
  const tailSentinelOfs = 0x018A00;
  const tailSentinel = [0xDE, 0xAD, 0xBE, 0xEF];
  const nvsSentinel = [0x4E, 0x56, 0x02, 0x03];

  // 1. V3a & V3b across both BULK_REPORT3 and WRITE_4B
  for (const [img, label] of [
    [v3aImg, 'V3a'],
    [v3bImg, 'V3b'],
  ]) {
    for (const [report3Len, wantMethod] of [
      [4095, FlashWriteMethod.BULK_REPORT3],
      [null, FlashWriteMethod.WRITE_4B],
    ]) {
      const initialFlash = new Uint8Array(256 * 1024).fill(0xFF);
      initialFlash.set(serial16, FLASH_SERIAL_OFFSET_V3);
      initialFlash.set(tailSentinel, tailSentinelOfs);
      initialFlash.set(nvsSentinel, 0x1D000);

      const recMock = new MockHidDevice({
        vid: MACROSILICON_VID,
        pid: 0x0001,
        family: ChipFamily.V3,
        numbered: true,
        report3Len,
        flashSize: 256 * 1024,
        initialFlash,
        openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, cfgSource: 3 },
        openCfg2: { cap2Flags: CAP2_COLD_RESET },
      });
      const recDev = await Ms213xDevice.openAndProbe(recMock);
      const report = await flashImage(recDev, img, {
        imageName: `${label}.bin`,
        backupConfirmed: true,
      });
      assert.equal(report.writeMethod, wantMethod, `${label} ${wantMethod}`);
      assert.equal(report.readbackSha256, await sha256Hex(img));
      assert.deepEqual(
        Array.from(recMock.flash.subarray(0, V3_TRAILER_END)),
        Array.from(img.subarray(0, V3_TRAILER_END)),
        `${label} code/trailer mismatch`
      );
      assert.deepEqual(
        Array.from(recMock.flash.subarray(FLASH_SERIAL_OFFSET_V3, FLASH_SERIAL_OFFSET_V3 + 16)),
        Array.from(serial16),
        `${label} serial not preserved`
      );
      assert.deepEqual(
        Array.from(recMock.flash.subarray(tailSentinelOfs, tailSentinelOfs + 4)),
        tailSentinel,
        `${label} sector 0x18 tail sentinel not preserved`
      );
      assert.deepEqual(
        Array.from(recMock.flash.subarray(0x1D000, 0x1D004)),
        nvsSentinel,
        `${label} NVS untouched`
      );
      if (img === v3bImg) {
        assert.deepEqual(
          Array.from(recMock.flash.subarray(OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END)),
          Array.from(img.subarray(OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END)),
          'V3b OSD slot 0 mismatch'
        );
      }

      // Verify SHA-256 full-image readback happened BEFORE restoring 0x018040..0x018FFF
      const writeOffsets = [];
      const readOffsets = [];
      for (let i = 0; i < recMock.txLog.length; i++) {
        const t = recMock.txLog[i];
        if (t.reportId !== 1) continue;
        if (t.data[0] === OP_BULK_FLASH_ARM) {
          const ofs = ((t.data[1] << 24) | (t.data[2] << 16) | (t.data[3] << 8) | t.data[4]) >>> 0;
          const next = recMock.txLog[i + 1];
          if (next && next.reportId === BULK_REPORT_ID) {
            writeOffsets.push({ idx: i, ofs });
          } else {
            readOffsets.push({ idx: i, ofs });
          }
        } else if (t.data[0] === OP_WRITE_FLASH_4 || t.data[0] === OP_WRITE_FLASH_1) {
          const ofs = (t.data[1] << 16) | (t.data[2] << 8) | t.data[3];
          writeOffsets.push({ idx: i, ofs });
        } else if (t.data[0] === OP_READ_FLASH_BURST && t.data[1] === 0x01) {
          const ofs = (t.data[2] << 16) | (t.data[3] << 8) | t.data[4];
          readOffsets.push({ idx: i, ofs });
        }
      }
      const tailWrite = writeOffsets.findLast((w) => w.ofs === FLASH_SERIAL_OFFSET_V3);
      assert.ok(tailWrite, `${label} ${wantMethod} must write restored V3 tail`);
      const mainReads = readOffsets.filter((r) => r.idx < tailWrite.idx && r.ofs < FLASH_SERIAL_OFFSET_V3);
      assert.ok(mainReads.length > 0, `${label} SHA-256 readback must precede V3 tail restore`);
      const lastMainRead = readOffsets.filter((r) => r.idx < tailWrite.idx).at(-1);
      assert.ok(lastMainRead && tailWrite.idx > lastMainRead.idx, `${label} SHA-256 readback must precede V3 tail restore`);
      const tailVerifyRead = readOffsets.find((r) => r.idx > tailWrite.idx && r.ofs === FLASH_SERIAL_OFFSET_V3);
      assert.ok(tailVerifyRead, `${label} ${wantMethod} must readback-verify V3 tail after restore`);
    }
  }

  // 2. V3b SHA-256 mismatch aborts BEFORE restoring 0x018040..0x018FFF
  const badShaFlash = new Uint8Array(256 * 1024).fill(0xFF);
  badShaFlash.set(serial16, FLASH_SERIAL_OFFSET_V3);
  const badShaMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x0001,
    family: ChipFamily.V3,
    flashSize: 256 * 1024,
    initialFlash: badShaFlash,
    corruptReadbackOffset: 0x0200,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, cfgSource: 3 },
  });
  const badShaDev = await Ms213xDevice.openAndProbe(badShaMock);
  await assert.rejects(
    () => flashImage(badShaDev, v3bImg, { backupConfirmed: true }),
    (err) => err.code === 'READBACK_MISMATCH'
  );
  assert.ok(
    badShaMock.flash.subarray(FLASH_SERIAL_OFFSET_V3, 0x019000).every((b) => b === 0xFF),
    'V3b tail must not be written when SHA-256 verification fails'
  );

  // 3. V3 tail restore readback failure throws READBACK_MISMATCH
  const badTailFlash = new Uint8Array(256 * 1024).fill(0xFF);
  badTailFlash.set(serial16, FLASH_SERIAL_OFFSET_V3);
  const badTailMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x0001,
    family: ChipFamily.V3,
    flashSize: 256 * 1024,
    initialFlash: badTailFlash,
    corruptReadbackOffset: FLASH_SERIAL_OFFSET_V3 + 4,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, cfgSource: 3 },
  });
  const badTailDev = await Ms213xDevice.openAndProbe(badTailMock);
  await assert.rejects(
    () => flashImage(badTailDev, v3aImg, { backupConfirmed: true }),
    (err) => err.code === 'READBACK_MISMATCH' && /V3 tail restore verification failed/.test(err.message)
  );

  // 4. Full 256 KiB V3 SPI backup already containing serial bytes flashes verbatim without rejection
  const fullBackup = new Uint8Array(256 * 1024).fill(0xFF);
  fullBackup.set(v3bImg, 0);
  const backupSerial = new TextEncoder().encode('1111222233334444');
  fullBackup.set(backupSerial, FLASH_SERIAL_OFFSET_V3);
  fullBackup.set([0x4E, 0x56, 0xAA, 0x55], 0x1D000);
  const existingFlash = new Uint8Array(256 * 1024).fill(0xFF);
  existingFlash.set(serial16, FLASH_SERIAL_OFFSET_V3);

  const bkpRestoreMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x0001,
    family: ChipFamily.V3,
    flashSize: 256 * 1024,
    initialFlash: existingFlash,
    openCfg: { targetId: TARGET_MS2131S, capFlags: v3Caps, cfgSource: 3 },
  });
  const bkpRestoreDev = await Ms213xDevice.openAndProbe(bkpRestoreMock);
  const bkpReport = await flashImage(bkpRestoreDev, fullBackup, {
    imageName: 'full-backup.bin',
    backupConfirmed: true,
  });
  assert.equal(bkpReport.readbackSha256, await sha256Hex(fullBackup));
  assert.deepEqual(
    Array.from(bkpRestoreMock.flash.subarray(FLASH_SERIAL_OFFSET_V3, FLASH_SERIAL_OFFSET_V3 + 16)),
    Array.from(backupSerial)
  );
  assert.deepEqual(Array.from(bkpRestoreMock.flash.subarray(0x1D000, 0x1D004)), [0x4E, 0x56, 0xAA, 0x55]);
});

test('image & patch_app: V3b OSD patching requires mscf.caps.osd', async () => {
  const noOsdCaps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES;
  const v3NoOsd = buildSyntheticImage({
    v3: true,
    withOsd: true,
    mscf: buildMscfBlob({ targetId: TARGET_MS2131S, capFlags: noOsdCaps }),
  });
  const newOsd = new Uint8Array(OSD_LOGO_RAW_LEN).fill(0x55);

  await assert.rejects(
    () => patchFirmwareImage(v3NoOsd, { osdSlot0: newOsd }),
    /CAP_OSD/
  );

  await withMockDom({}, async ({ getEl }) => {
    await patchLoadBinBytes(v3NoOsd, 'ms2131s-no-osd.bin');
    assert.equal(getEl('sec-osd-patch').disabled, true);
  });
});

test('webhid: readActiveEdid hasLoopOut covers 345f:2131/2133, 534d:2131, and prioritizes openCfg.caps.hdmiTx', async () => {
  const edid = getEdidPresetBytes('1080p60-2ch');

  // Stock 345f:2131, 345f:2133, and 534d:2131 scan XDATA EDID window
  for (const [vid, pid, family, numbered] of [
    [MACROSILICON_VID, 0x2131, ChipFamily.V2, false],
    [MACROSILICON_VID, 0x2133, ChipFamily.V3, true],
    [MACROSILICON_ROM_VID, 0x2131, ChipFamily.V2, true],
  ]) {
    const mock = new MockHidDevice({
      vid,
      pid,
      family,
      numbered,
      openCfg: null,
    });
    mock.xdata.set(edid, 0x2400);
    const dev = await Ms213xDevice.openAndProbe(mock);
    const active = await dev.readActiveEdid();
    assert.equal(active.found, true, `${vid.toString(16)}:${pid.toString(16)} should scan XDATA EDID`);
    assert.equal(active.source, 'xdata_ram');
    await dev.close();
  }

  // openCfg.caps.hdmiTx === false suppresses XDATA scan even on 345f:2131
  const noTxMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x2131,
    family: ChipFamily.V2,
    numbered: false,
    openCfg: { targetId: TARGET_MS2130, capFlags: CAP_UVC_XU },
  });
  noTxMock.xdata.set(edid, 0x2400);
  const noTxDev = await Ms213xDevice.openAndProbe(noTxMock);
  const noTxActive = await noTxDev.readActiveEdid();
  assert.equal(noTxActive.found, false);
  await noTxDev.close();

  // openCfg.caps.hdmiTx === true enables XDATA scan even on 345f:0001
  const recTxMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x0001,
    family: ChipFamily.V3,
    openCfg: { targetId: TARGET_MS2131S, capFlags: CAP_HDMI_TX | CAP_S_SERIES, cfgSource: 3 },
  });
  recTxMock.xdata.set(edid, 0x2400);
  const recTxDev = await Ms213xDevice.openAndProbe(recTxMock);
  const recTxActive = await recTxDev.readActiveEdid();
  assert.equal(recTxActive.found, true);
  assert.equal(recTxActive.source, 'xdata_ram');
  await recTxDev.close();
});

test('proto & config_app: matchingCapPatternForRgb color sync and TX_BLANK_OPT_P21_BTN V2 guard', async () => {
  assert.equal(matchingCapPatternForRgb('#ffffff'), 0x04);
  assert.equal(matchingCapPatternForRgb('#FFFFFF'), 0x04);
  assert.equal(matchingCapPatternForRgb('#000000'), TX_CAP_PAT_BLACK_HW);
  assert.equal(matchingCapPatternForRgb('#0000ff'), 0x01);
  assert.equal(matchingCapPatternForRgb('#00ff00'), 0x02);
  assert.equal(matchingCapPatternForRgb('#00FF00'), 0x02);
  assert.equal(matchingCapPatternForRgb('#ff0000'), 0x03);
  assert.equal(matchingCapPatternForRgb('#FF0000'), 0x03);
  assert.equal(matchingCapPatternForRgb('#ab1b93'), null);
  assert.equal(matchingCapPatternForRgb([0, 255, 0]), 0x02);
  assert.equal(matchingCapPatternForRgb('bad'), null);

  // V2 device refuses TX_BLANK_OPT_P21_BTN in webhid.js
  const v2TxMock = new MockHidDevice({
    vid: MACROSILICON_VID,
    pid: 0x2131,
    family: ChipFamily.V2,
    numbered: false,
    openCfg: { targetId: TARGET_MS2131, capFlags: CAP_HDMI_TX | CAP_FLASH_SAVE },
    openCfg2: { cap2Flags: CAP2_COLD_RESET | CAP2_TX_CTRL },
  });
  const v2TxDev = await Ms213xDevice.openAndProbe(v2TxMock);
  await assert.rejects(
    () => v2TxDev.setTxParam(TxParam.BLANK_OPTS, TX_BLANK_OPT_P21_BTN),
    /S-series/
  );
  await v2TxDev.close();

  // DOM integration: #tx-blank-color syncs #tx-cap-pattern on input/change; V2 disables #tx-p21-btn and #cfg-edid_mode
  const prevDoc = globalThis.document;
  const prevNavDesc = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const elems = new Map();
  const makeDomEl = (id) => ({
    id,
    value: '',
    checked: false,
    disabled: false,
    hidden: false,
    textContent: '',
    scrollTop: 0,
    scrollHeight: 0,
    options: [],
    children: [],
    listeners: new Map(),
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    },
    async dispatch(type, ev = {}) {
      for (const fn of this.listeners.get(type) || []) {
        await fn(ev);
      }
    },
    appendChild(child) {
      this.children.push(child);
      return child;
    },
  });
  const getEl = (id) => {
    if (!elems.has(id)) elems.set(id, makeDomEl(id));
    return elems.get(id);
  };

  try {
    getEl('tx-cap-pattern').value = '4';
    getEl('tx-blank-color').value = '#ffffff';
    getEl('tx-p21-btn').checked = true;
    getEl('tx-scope').value = 'both';
    getEl('tx-scope').options = [{ value: 'both' }, { value: 'loopout' }, { value: 'capture' }];
    getEl('tx-vsif-mode').options = [{ value: '0' }, { value: '1' }, { value: '2' }];
    getEl('mix-monitor').options = [{ value: '0' }, { value: '1' }, { value: '2' }, { value: '3' }];

    globalThis.document = {
      getElementById: getEl,
      querySelectorAll: () => [],
      createElement: (tag) => makeDomEl(tag),
      createTextNode: (text) => ({ nodeType: 3, textContent: String(text) }),
    };

    const v2NonTxMock = new MockHidDevice({
      vid: MACROSILICON_VID,
      pid: 0x2130,
      family: ChipFamily.V2,
      numbered: false,
      openCfg: { targetId: TARGET_MS2130, capFlags: CAP_FLASH_SAVE },
      openCfg2: { cap2Flags: CAP2_COLD_RESET | CAP2_TX_CTRL },
    });

    Object.defineProperty(globalThis, 'navigator', {
      value: {
        hid: {
          addEventListener() {},
          async requestDevice() {
            return [v2NonTxMock];
          },
        },
      },
      configurable: true,
      writable: true,
    });

    configState.device = null;
    configState.busy = false;
    configInit();

    await getEl('tx-blank-color').dispatch('input', { target: { value: '#00ff00' } });
    assert.equal(getEl('tx-cap-pattern').value, '2');
    await getEl('tx-blank-color').dispatch('change', { target: { value: '#FF0000' } });
    assert.equal(getEl('tx-cap-pattern').value, '3');
    await getEl('tx-blank-color').dispatch('input', { target: { value: '#ab1b93' } });
    assert.equal(getEl('tx-cap-pattern').value, '3');

    await configHandleConnect();
    assert.equal(getEl('cfg-edid_mode').disabled, true);
    assert.equal(getEl('tx-p21-btn').disabled, true);
    assert.equal(getEl('tx-p21-btn').checked, false);

    // Even if DOM checkbox were forced true, handleTxBlank on V2 never transmits TX_BLANK_OPT_P21_BTN
    getEl('tx-p21-btn').checked = true;
    await configHandleTxBlank(true);
    assert.equal(v2NonTxMock.txCtrl.blankOpts & TX_BLANK_OPT_P21_BTN, 0);

    await configState.device.close();
    configState.device = null;
  } finally {
    globalThis.document = prevDoc;
    if (prevNavDesc) {
      Object.defineProperty(globalThis, 'navigator', prevNavDesc);
    } else {
      delete globalThis.navigator;
    }
  }
});
