// SPDX-License-Identifier: GPL-2.0-only
// WebHID transport, collection-based framing detection, cross-OS receiveFeatureReport
// normalization, SPI wedge preflight guard, and exact MS213x wire helpers.

import {
  BULK_CHUNK_MAX,
  BULK_REPORT2_ID,
  BULK_REPORT2_PAYLOAD_LEN,
  BULK_REPORT_ID,
  ChipFamily,
  EDID_GATE_OPEN_BIT,
  EDID_HPD_HOLD_DEFAULT_MS,
  EDID_XDATA_SCAN_END,
  EDID_XDATA_SCAN_START,
  EdidAction,
  FLASH_BURST_MAX,
  Framing,
  INFO_BLOCK_ADDR,
  INFO_BLOCK_LEN,
  MACROSILICON_ROM_VID,
  MACROSILICON_VID,
  MSCF_BODY_LEN,
  MSCF_SCHEMA_VER,
  MixerParam,
  NvsAction,
  OP_OPEN_CFG,
  OP_READ_FLASH_8,
  OP_READ_FLASH_BURST,
  OPEN_CFG_ACK_MASK,
  OPEN_CFG_SUB_NVS_CMD,
  OSD_LIVE_RAW_MAX,
  OsdLiveAction,
  PAYLOAD_LEN,
  PIN_MUX_ALT_BIT,
  PIN_MUX_SPI_BIT,
  REG_CHIP_ID_2109,
  REG_CHIP_ID_213X,
  REG_EDID_GATE,
  REG_EDID_RAM,
  REG_PIN_MUX,
  SFR_P2,
  SFR_P3,
  SFR_SPIM_CFG,
  SFR_SPIM_CMD,
  SFR_SPIM_CTRL,
  SPI_IN_GPIOS,
  SPI_OUT_GPIOS,
  SPIM_CFG_ENABLE_MASK,
  SPIM_CMD_NEXT,
  SPIM_CTRL_BURST_MASK,
  TX_BLANK_OPT_P21_BTN,
  TxParam,
  XRAM_EDID_SHADOW,
  XRAM_EDID_STAGE,
  XRAM_EDID_STAGE_LEN,
  XRAM_TELEMETRY_BASE,
  XRAM_TELEMETRY_EXT_LEN,
  XRAM_TELEMETRY_LEN,
  classifyChipId,
  decodeCfgEdidCmd,
  decodeCfgGetDefault,
  decodeCfgGetInfo,
  decodeCfgGetInfo2,
  decodeCfgGetLive,
  decodeCfgMixerGet,
  decodeCfgMixerSet,
  decodeCfgNvsCmd,
  decodeCfgOsdCmd,
  decodeCfgResetRam,
  decodeCfgSetKey,
  decodeCfgTestgen,
  decodeCfgTxGet,
  decodeCfgTxSetBlank,
  decodeCfgTxSetParam,
  decodeErasePending,
  decodeFlashSizeCompat,
  decodeInfoBlock,
  decodeMixerPages,
  decodeMscfBody,
  decodeReadData,
  decodeReadSfr,
  decodeTelemetryExt,
  decodeTelemetryMirror,
  decodeTxCtrlPages,
  edidHoldMsToTicks,
  encodeBulkFlashArm,
  encodeColdReset,
  encodeEdidStageWrite,
  encodeErasePendingGet,
  encodeEraseSector,
  encodeFlashBurstDrain,
  encodeFlashBurstFill,
  encodeFlashSize,
  encodeHidOnlySet,
  encodeOpenCfgEdidCmd,
  encodeOpenCfgGetDefault,
  encodeOpenCfgGetInfo,
  encodeOpenCfgGetInfo2,
  encodeOpenCfgGetLive,
  encodeOpenCfgMixerGet,
  encodeOpenCfgMixerSet,
  encodeOpenCfgNvsCmd,
  encodeOpenCfgOsdCmd,
  encodeOpenCfgResetRam,
  encodeOpenCfgSetKey,
  encodeOpenCfgTestgenGet,
  encodeOpenCfgTestgenSet,
  encodeOpenCfgTxGet,
  encodeOpenCfgTxSetBlank,
  encodeOpenCfgTxSetParam,
  encodeReadData,
  encodeReadFlash8,
  encodeReadSfr,
  encodeSoftReenum,
  encodeWriteData,
  encodeWriteFlash1,
  encodeWriteFlash4,
  encodeWriteSfr,
  framingReportId,
  isHidOnlyPid,
  isSSeriesPid,
  isSfrReadable,
  isSfrWritable,
  prepareRuntimeEdid,
  refineModel,
  scanEdids,
  supportedReport3PayloadLen,
  toHex,
  validateBulkArmReport,
  validateCfgKeyValue,
  validateFlashReport,
  validateMixerParamValue,
  validateTxParamValue,
  validateXfer8Report,
  xdataReadStride,
} from './proto.js';
import { parseHeader } from './image.js';

// WebHID device picker filters for MacroSilicon MS213x normal and recovery modes.
export const WEBHID_FILTERS = Object.freeze([
  { vendorId: MACROSILICON_VID, productId: 0x2130 },
  { vendorId: MACROSILICON_VID, productId: 0x2131 },
  { vendorId: MACROSILICON_VID, productId: 0x2132 },
  { vendorId: MACROSILICON_VID, productId: 0x2133 },
  { vendorId: MACROSILICON_VID, productId: 0x0001 },
  { vendorId: MACROSILICON_ROM_VID, productId: 0x2130 },
  { vendorId: MACROSILICON_ROM_VID, productId: 0x2131 },
  { vendorId: 0x2B89, productId: 0x5348 },
]);

export const WEBHID_RECOVERY_FILTERS = Object.freeze([
  { vendorId: MACROSILICON_VID, productId: 0x0001 },
  { vendorId: MACROSILICON_ROM_VID, productId: 0x2130 },
  { vendorId: MACROSILICON_ROM_VID, productId: 0x2131 },
]);

export function isWebHidSupported(nav = globalThis.navigator) {
  return Boolean(nav && nav.hid && typeof nav.hid.requestDevice === 'function');
}

// Compute byte size of a single WebHID HIDReportInfo from its items.
function reportInfoByteLength(reportInfo) {
  if (!reportInfo || !Array.isArray(reportInfo.items)) return 0;
  let totalBits = 0;
  for (const item of reportInfo.items) {
    const size = Number(item.reportSize || 0);
    const count = Number(item.reportCount || 0);
    totalBits += size * count;
  }
  if (totalBits % 8 !== 0) return -1;
  return totalBits / 8;
}

// Auto-detect unnumbered Report 0 vs numbered Report 1 (+ Report 2/3) strictly from
// device.collections feature reports on vendor usage pages (>= 0xFF00).
// Never assumes framing from PID alone.
export function inspectDeviceCollections(device) {
  const vid = device.vendorId;
  const pid = device.productId;
  const collections = Array.isArray(device.collections) ? device.collections : [];

  const vendorCollections = collections.filter(
    (c) => typeof c.usagePage === 'number' && c.usagePage >= 0xFF00
  );
  if (vendorCollections.length === 0) {
    throw new Error(
      `No vendor HID collection (usagePage >= 0xFF00) on ${toHex(vid, 4)}:${toHex(pid, 4)}`
    );
  }

  // Prefer usagePage === 0xFF00 if multiple vendor collections exist.
  const primary = vendorCollections.filter((c) => c.usagePage === 0xFF00);
  const chosen = primary.length > 0 ? primary : vendorCollections;
  const usagePage = chosen[0].usagePage;
  const usage = chosen[0].usage ?? 0;

  // Sum feature report byte counts per reportId across chosen vendor collections.
  const featureById = new Map();
  let featureReportEntries = 0;
  for (const col of chosen) {
    const reports = Array.isArray(col.featureReports) ? col.featureReports : [];
    for (const rep of reports) {
      const bytes = reportInfoByteLength(rep);
      if (bytes < 0) continue;
      const rid = Number(rep.reportId || 0);
      featureById.set(rid, (featureById.get(rid) || 0) + bytes);
      featureReportEntries++;
    }
  }

  const r1Len = featureById.get(1) || 0;
  const r2Len = featureById.get(BULK_REPORT2_ID) || 0;
  const r3Bytes = featureById.get(BULK_REPORT_ID) || 0;
  const report3PayloadLen = supportedReport3PayloadLen(r3Bytes);
  const hasId1Len8 = r1Len === PAYLOAD_LEN;
  // Accept padded Report ID 1 (4095/4096 B) ONLY when IDs 2 and 3 are also
  // present on this vendor collection (stock 345f:0001 / shared-Usage OS
  // stacks reporting collection max length on all Feature report IDs).
  const hasPaddedId1 =
    (r1Len === 4095 || r1Len === 4096) &&
    featureById.has(BULK_REPORT2_ID) &&
    report3PayloadLen !== null;
  if (hasId1Len8 || hasPaddedId1) {
    return {
      usagePage,
      usage,
      framing: Framing.NUMBERED_REPORT1,
      report1PayloadLen: r1Len,
      hasReport2: r2Len === BULK_REPORT2_PAYLOAD_LEN,
      hasBulkReport3: report3PayloadLen !== null,
      report3PayloadLen,
    };
  }

  const isSingleUnnumbered8 =
    featureReportEntries === 1 &&
    featureById.size === 1 &&
    featureById.get(0) === PAYLOAD_LEN;

  if (isSingleUnnumbered8) {
    if (isSSeriesPid(vid, pid)) {
      throw new Error(
        `Refusing unnumbered Report 0 descriptor on S-series/recovery device ${toHex(vid, 4)}:${toHex(pid, 4)} (Report 0 corrupts flash on stock V3)`
      );
    }
    return {
      usagePage,
      usage,
      framing: Framing.UNNUMBERED_REPORT0,
      report1PayloadLen: PAYLOAD_LEN,
      hasReport2: false,
      hasBulkReport3: false,
      report3PayloadLen: null,
    };
  }

  throw new Error(
    `Unsupported HID feature report layout on ${toHex(vid, 4)}:${toHex(pid, 4)} (ids=${Array.from(featureById.entries()).map(([k, v]) => `${k}:${v}B`).join(',') || 'none'})`
  );
}

// Cross-OS WebHID receiveFeatureReport DataView normalization:
// Strip leading reportId byte ONLY when prefixed by reportId; also accept
// OS-padded feature reports matching declaredReportLen (> expectedLen).
export function extractFeaturePayload(dv, reportId, expectedLen, declaredReportLen = expectedLen) {
  if (!dv || typeof dv.byteLength !== 'number') {
    throw new Error('Invalid DataView from receiveFeatureReport');
  }
  if (declaredReportLen > expectedLen) {
    if (dv.byteLength === declaredReportLen + 1 && dv.getUint8(0) === reportId) {
      return new Uint8Array(dv.buffer, dv.byteOffset + 1, expectedLen).slice();
    }
    if (dv.byteLength === declaredReportLen) {
      return new Uint8Array(dv.buffer, dv.byteOffset, expectedLen).slice();
    }
  }
  if (dv.byteLength === expectedLen + 1 && dv.getUint8(0) === reportId) {
    return new Uint8Array(dv.buffer, dv.byteOffset + 1, expectedLen).slice();
  }
  if (dv.byteLength === expectedLen) {
    return new Uint8Array(dv.buffer, dv.byteOffset, expectedLen).slice();
  }
  if (dv.byteLength > expectedLen + 1 && dv.getUint8(0) === reportId) {
    return new Uint8Array(dv.buffer, dv.byteOffset + 1, expectedLen).slice();
  }
  if (dv.byteLength > expectedLen && reportId === 0) {
    return new Uint8Array(dv.buffer, dv.byteOffset, expectedLen).slice();
  }
  throw new Error(
    `Short or misaligned HID feature report (reportId=${reportId}): expected ${expectedLen} (or ${expectedLen + 1} prefixed) bytes, got ${dv.byteLength}`
  );
}

// Reconstruct logical 8-byte payload for stock non-S 345f:0001 unshifted Report 1 replies,
// where firmware overwrote cmd_buf[0] with 0x01 without shifting.
export function normalizeUnshiftedReply(reqOp, payload8) {
  const out = new Uint8Array(PAYLOAD_LEN);
  out[0] = reqOp & 0xFF;
  out.set(payload8.subarray(0, PAYLOAD_LEN - 1), 1);
  return out;
}

export async function requestMs213xDevice(filters = WEBHID_FILTERS, nav = globalThis.navigator) {
  if (!isWebHidSupported(nav)) {
    throw new Error('Browser HID is not available here (requires HTTPS or localhost).');
  }
  const devices = await nav.hid.requestDevice({ filters });
  if (!devices || devices.length === 0) {
    return null;
  }
  // Prefer a device with a vendor usagePage >= 0xFF00 collection.
  for (const d of devices) {
    const hasVendor = Array.isArray(d.collections) &&
      d.collections.some((c) => c.usagePage >= 0xFF00);
    if (hasVendor) return d;
  }
  return devices[0];
}

export class WebHidTransport {
  constructor(hidDevice, descriptorInfo = null) {
    this.device = hidDevice;
    this.vid = hidDevice.vendorId;
    this.pid = hidDevice.productId;
    this.productName = hidDevice.productName || 'MacroSilicon MS213x';
    this.desc = descriptorInfo || inspectDeviceCollections(hidDevice);
    this.framing = this.desc.framing;
    this.reportId = framingReportId(this.framing);
    this.report1PayloadLen = this.desc.report1PayloadLen || PAYLOAD_LEN;
    this.hasReport2 = this.desc.hasReport2;
    this.hasBulkReport3 = this.desc.hasBulkReport3;
    this.report3PayloadLen = this.desc.report3PayloadLen;
    this.unshiftedReport1 = false;
    this._queue = Promise.resolve();
  }

  // Pad numbered Report 1 command payloads to the OS-reported feature report
  // length (4095/4096 B on stock 345f:0001 / shared-Usage OS stacks) with the
  // 8-byte command in bytes 0..8 and zero trailing bytes. Only activates when
  // inspectDeviceCollections verified IDs 1, 2, and 3 on a vendor collection.
  _formatCmdPayload(payload8) {
    if (
      this.framing === Framing.NUMBERED_REPORT1 &&
      this.report1PayloadLen > PAYLOAD_LEN
    ) {
      const padded = new Uint8Array(this.report1PayloadLen);
      padded.set(payload8, 0);
      return padded;
    }
    return payload8;
  }

  async open() {
    if (!this.device.opened) {
      await this.device.open();
    }
  }

  async close() {
    if (this.device.opened) {
      await this.device.close();
    }
  }

  // Serialize all SET_REPORT/GET_REPORT transactions so two commands never interleave.
  _enqueue(fn) {
    const next = this._queue.then(fn, fn);
    this._queue = next.then(() => {}, () => {});
    return next;
  }

  async _sendAndRecv8Unlocked(payload8, allowUnshiftedTransform = true) {
    await this.device.sendFeatureReport(this.reportId, this._formatCmdPayload(payload8));
    const dv = await this.device.receiveFeatureReport(this.reportId);
    const rx = extractFeaturePayload(dv, this.reportId, PAYLOAD_LEN, this.report1PayloadLen);
    if (
      allowUnshiftedTransform &&
      this.framing === Framing.NUMBERED_REPORT1 &&
      this.unshiftedReport1
    ) {
      return normalizeUnshiftedReply(payload8[0], rx);
    }
    return rx;
  }

  async _disarmBulkUnlocked() {
    try {
      await this._sendAndRecv8Unlocked(encodeErasePendingGet());
    } catch {
      // Best-effort disarm after error
    }
  }

  async xfer8(payload8, { rawUnshiftedProbe = false } = {}) {
    validateXfer8Report(this.reportId, payload8, this.vid, this.pid, this.framing);
    if (
      this.unshiftedReport1 &&
      (payload8[0] === OP_READ_FLASH_8 || payload8[0] === OP_READ_FLASH_BURST)
    ) {
      throw new Error(
        '0xF5/0xF7 clobber byte 0 on unshifted Report 1 firmware, use readFlash8Unshifted'
      );
    }
    return this._enqueue(() => this._sendAndRecv8Unlocked(payload8, !rawUnshiftedProbe));
  }

  async sendFlashCmd(payload8, family = null) {
    validateFlashReport(this.reportId, payload8, this.vid, this.pid, this.framing, family);
    return this._enqueue(async () => {
      await this.device.sendFeatureReport(this.reportId, this._formatCmdPayload(payload8));
    });
  }

  // Atomic 0xE7 arm + GET_REPORT(3) bulk flash read.
  async bulkReadFlashChunk(offset, len) {
    if (this.framing !== Framing.NUMBERED_REPORT1 || !this.hasBulkReport3 || !this.report3PayloadLen) {
      throw new Error('Report ID 3 bulk flash read is not supported on this device/framing');
    }
    const arm = encodeBulkFlashArm(offset, len);
    const verifiedLen = validateBulkArmReport(this.reportId, arm, this.vid, this.pid, this.framing);
    return this._enqueue(async () => {
      await this.device.sendFeatureReport(this.reportId, this._formatCmdPayload(arm));
      try {
        const dv = await this.device.receiveFeatureReport(BULK_REPORT_ID);
        let raw;
        if (dv.byteLength >= this.report3PayloadLen) {
          raw = extractFeaturePayload(dv, BULK_REPORT_ID, this.report3PayloadLen);
        } else if (dv.byteLength === verifiedLen + 1 && dv.getUint8(0) === BULK_REPORT_ID) {
          raw = new Uint8Array(dv.buffer, dv.byteOffset + 1, verifiedLen).slice();
        } else if (dv.byteLength === verifiedLen) {
          raw = new Uint8Array(dv.buffer, dv.byteOffset, verifiedLen).slice();
        } else {
          raw = extractFeaturePayload(dv, BULK_REPORT_ID, this.report3PayloadLen);
        }
        return raw.slice(0, verifiedLen);
      } catch (err) {
        await this._disarmBulkUnlocked();
        throw err;
      }
    });
  }

  // Atomic 0xE7 arm + SET_REPORT(3) bulk flash write.
  async bulkWriteFlashChunk(offset, chunk, family = null) {
    if (this.framing !== Framing.NUMBERED_REPORT1 || !this.hasBulkReport3 || !this.report3PayloadLen) {
      throw new Error('Report ID 3 bulk flash write is not supported on this device/framing');
    }
    if (!chunk || chunk.length === 0 || chunk.length > BULK_CHUNK_MAX) {
      throw new Error(`Invalid bulk write chunk length: ${chunk ? chunk.length : 0}`);
    }
    const arm = encodeBulkFlashArm(offset, chunk.length);
    validateFlashReport(this.reportId, arm, this.vid, this.pid, this.framing, family);
    const wirePayload = new Uint8Array(this.report3PayloadLen);
    wirePayload.fill(0xFF);
    wirePayload.set(chunk, 0);

    return this._enqueue(async () => {
      await this.device.sendFeatureReport(this.reportId, this._formatCmdPayload(arm));
      try {
        await this.device.sendFeatureReport(BULK_REPORT_ID, wirePayload);
      } catch (err) {
        await this._disarmBulkUnlocked();
        throw err;
      }
    });
  }

  // Atomic 0xE7 arm + SET_REPORT(2/3) bulk flash write.
  async bulkWriteReport(reportId, offset, chunk, family = null) {
    if (reportId === BULK_REPORT_ID) {
      return this.bulkWriteFlashChunk(offset, chunk, family);
    }
    if (this.framing !== Framing.NUMBERED_REPORT1) {
      throw new Error('Bulk Report 2/3 requires numbered Report 1 framing');
    }
    if (reportId !== BULK_REPORT2_ID) {
      throw new Error(`Unsupported bulk report ID ${reportId}`);
    }
    if (!this.hasReport2) {
      throw new Error('Device does not expose Report ID 2');
    }
    if (!chunk || chunk.length === 0 || chunk.length > BULK_REPORT2_PAYLOAD_LEN) {
      throw new Error(`Report 2 chunk must be 1..${BULK_REPORT2_PAYLOAD_LEN} bytes`);
    }
    const arm = encodeBulkFlashArm(offset, chunk.length);
    validateFlashReport(this.reportId, arm, this.vid, this.pid, this.framing, family);
    const pkt = new Uint8Array(BULK_REPORT2_PAYLOAD_LEN);
    pkt.fill(0xFF);
    pkt.set(chunk, 0);
    return this._enqueue(async () => {
      await this.device.sendFeatureReport(this.reportId, this._formatCmdPayload(arm));
      try {
        await this.device.sendFeatureReport(BULK_REPORT2_ID, pkt);
      } catch (err) {
        await this._disarmBulkUnlocked();
        throw err;
      }
    });
  }

  // Send bulk Report 2 (63 B) or Report 3 (4095/4096 B) payload directly after arming.
  async sendBulkReport(reportId, chunk) {
    if (this.framing !== Framing.NUMBERED_REPORT1) {
      throw new Error('Bulk Report 2/3 requires numbered Report 1 framing');
    }
    if (reportId === BULK_REPORT2_ID) {
      if (!this.hasReport2) throw new Error('Device does not expose Report ID 2');
      if (chunk.length > BULK_REPORT2_PAYLOAD_LEN) {
        throw new Error(`Report 2 chunk exceeds ${BULK_REPORT2_PAYLOAD_LEN} bytes`);
      }
      const pkt = new Uint8Array(BULK_REPORT2_PAYLOAD_LEN);
      pkt.fill(0xFF);
      pkt.set(chunk, 0);
      return this._enqueue(() => this.device.sendFeatureReport(BULK_REPORT2_ID, pkt));
    }
    if (reportId === BULK_REPORT_ID) {
      if (!this.hasBulkReport3 || !this.report3PayloadLen) {
        throw new Error('Device does not expose Report ID 3');
      }
      if (chunk.length > this.report3PayloadLen) {
        throw new Error(`Report 3 chunk exceeds ${this.report3PayloadLen} bytes`);
      }
      const pkt = new Uint8Array(this.report3PayloadLen);
      pkt.fill(0xFF);
      pkt.set(chunk, 0);
      return this._enqueue(() => this.device.sendFeatureReport(BULK_REPORT_ID, pkt));
    }
    throw new Error(`Unsupported bulk report ID ${reportId}`);
  }

  // Atomic 0xE7 (len=8) + GET_REPORT(1) for stock non-S V2 345f:0001 unshifted firmware.
  async readFlash8Unshifted(offset) {
    if (this.framing !== Framing.NUMBERED_REPORT1) {
      throw new Error('Unshifted Report 1 read requires numbered Report 1 framing');
    }
    const arm = encodeBulkFlashArm(offset, PAYLOAD_LEN);
    validateBulkArmReport(this.reportId, arm, this.vid, this.pid, this.framing);
    return this._enqueue(async () => {
      await this.device.sendFeatureReport(this.reportId, this._formatCmdPayload(arm));
      try {
        const dv = await this.device.receiveFeatureReport(this.reportId);
        return extractFeaturePayload(dv, this.reportId, PAYLOAD_LEN, this.report1PayloadLen);
      } catch (err) {
        await this._disarmBulkUnlocked();
        throw err;
      }
    });
  }
}

// High-level MS213x device handle built on WebHidTransport.
export class Ms213xDevice {
  constructor(transport, info) {
    this.transport = transport;
    this.info = info;
    this.liveCfgCache = null;
  }

  static async openAndProbe(hidDevice) {
    const transport = new WebHidTransport(hidDevice);
    await transport.open();
    try {
      return await Ms213xDevice.probe(transport);
    } catch (err) {
      await transport.close().catch(() => {});
      throw err;
    }
  }

  static async probe(transport) {
    const vid = transport.vid;
    const pid = transport.pid;
    let idFf00;

    if (transport.framing === Framing.NUMBERED_REPORT1 && !transport.unshiftedReport1) {
      const req = encodeReadData(REG_CHIP_ID_213X);
      const rx = await transport.xfer8(req, { rawUnshiftedProbe: true });
      // Detect stock non-S V2 345f:0001 unshifted Report 1:
      // rx[0]=0xFF, rx[1]=0x00, rx[2]=0xA7|0xB7, rx[3]=0x13, rx[4]=0x0A
      if (
        rx[0] === 0xFF &&
        rx[1] === 0x00 &&
        (rx[2] === 0xA7 || rx[2] === 0xB7) &&
        rx[3] === 0x13 &&
        rx[4] === 0x0A
      ) {
        transport.unshiftedReport1 = true;
        idFf00 = [rx[2], rx[3], rx[4]];
      } else {
        const d = decodeReadData(REG_CHIP_ID_213X, rx);
        idFf00 = [d[0], d[1], d[2]];
      }
    } else {
      const rx = await transport.xfer8(encodeReadData(REG_CHIP_ID_213X));
      const d = decodeReadData(REG_CHIP_ID_213X, rx);
      idFf00 = [d[0], d[1], d[2]];
    }

    let idF800 = [0, 0, 0];
    let chipId = classifyChipId(idFf00, idF800);
    if (!chipId) {
      const rx2 = await transport.xfer8(encodeReadData(REG_CHIP_ID_2109));
      const d2 = decodeReadData(REG_CHIP_ID_2109, rx2);
      idF800 = [d2[0], d2[1], d2[2]];
      chipId = classifyChipId(idFf00, idF800);
    }
    if (!chipId) {
      throw new Error(
        `Unrecognized silicon chip ID (0xFF00=${idFf00.map((b) => toHex(b, 2)).join(' ')}, 0xF800=${idF800.map((b) => toHex(b, 2)).join(' ')})`
      );
    }

    const family = chipId.family;
    const dev = new Ms213xDevice(transport, {
      vid,
      pid,
      productName: transport.productName,
      isHidOnly: isHidOnlyPid(vid, pid),
      isSSeriesPid: isSSeriesPid(vid, pid),
      chipId,
      family,
      model: family === ChipFamily.V3 ? 'MS213xS (V3)' : 'MS213x (V2)',
      pidAgrees: false,
      framing: transport.framing,
      usagePage: transport.desc.usagePage,
      hasReport2: transport.hasReport2,
      hasBulkReport3: transport.hasBulkReport3,
      report3PayloadLen: transport.report3PayloadLen,
      unshiftedReport1: transport.unshiftedReport1,
      infoBlock: null,
      pinMux: null,
      spimCfg: null,
      edidGate: null,
      openCfg: null,
      openCfg2: null,
    });

    if (family === ChipFamily.V2 || family === ChipFamily.V3) {
      try {
        const ibBytes = await dev.readData(INFO_BLOCK_ADDR, INFO_BLOCK_LEN);
        const ib = decodeInfoBlock(ibBytes);
        if (ib) {
          try {
            ib.mirroredHeader = parseHeader(ib.mirroredHeaderBytes);
          } catch {
            ib.mirroredHeader = null;
          }
          dev.info.infoBlock = ib;
        }
      } catch {
        // Optional info block read
      }
      try {
        dev.info.pinMux = await dev.readDataU8(REG_PIN_MUX);
      } catch {
        dev.info.pinMux = null;
      }
      try {
        dev.info.spimCfg = await dev.readSfr(SFR_SPIM_CFG);
      } catch {
        dev.info.spimCfg = null;
      }
      try {
        dev.info.edidGate = await dev.readDataU8(REG_EDID_GATE);
      } catch {
        dev.info.edidGate = null;
      }

      const fwdateMark = dev.info.infoBlock ? dev.info.infoBlock.fwdateMark : null;
      const refined = refineModel(family, vid, pid, fwdateMark);
      dev.info.model = refined.model;
      dev.info.pidAgrees = refined.pidAgrees;

      dev.info.openCfg = await dev.probeOpenCfg();
      if (dev.info.openCfg) {
        dev.info.openCfg2 = await dev.probeOpenCfg2();
      }
    } else {
      const refined = refineModel(family, vid, pid, null);
      dev.info.model = refined.model;
      dev.info.pidAgrees = refined.pidAgrees;
    }

    return dev;
  }

  async close() {
    await this.transport.close();
  }

  supportsColdReset() {
    return (
      (this.info.family === ChipFamily.V2 || this.info.family === ChipFamily.V3) &&
      Boolean(this.info.openCfg2 && this.info.openCfg2.caps2.coldReset)
    );
  }

  isRecoveryMode() {
    return this.info.isHidOnly || isHidOnlyPid(this.info.vid, this.info.pid);
  }

  // =========================================================================
  // Exact wire helpers
  // =========================================================================

  async _readData4Raw(addr) {
    const rx = await this.transport.xfer8(encodeReadData(addr));
    return decodeReadData(addr, rx);
  }

  // 0xB5 READ_DATA over XDATA (honoring double-read windows and 0xE000 32-bit alignment)
  async readData(addr, len = 1) {
    if (addr < 0x0100 || addr + len > 0x10000) {
      throw new Error(`XDATA read out of range: 0x${toHex(addr, 4)} + ${len}`);
    }
    const out = new Uint8Array(len);
    const family = this.info.family;
    let cur = addr;
    let written = 0;

    while (written < len) {
      const rem = len - written;
      if (cur >= 0xE000 && cur <= 0xEFFF) {
        const aligned = cur & ~3;
        const lane = cur & 3;
        const word = await this._readData4Raw(aligned);
        const take = Math.min(4 - lane, rem);
        out.set(word.subarray(lane, lane + take), written);
        cur += take;
        written += take;
        continue;
      }

      const stride = xdataReadStride(family, cur);
      let take = Math.min(stride, rem);
      if (stride === 4 && take > 1) {
        for (let off = 1; off < take; off++) {
          const nextAddr = cur + off;
          if (
            xdataReadStride(family, nextAddr) === 1 ||
            (nextAddr >= 0xE000 && nextAddr <= 0xEFFF)
          ) {
            take = off;
            break;
          }
        }
      }

      let chunk;
      if (family === ChipFamily.V2 && cur >= 0xF800 && cur <= 0xF83F) {
        await this._readData4Raw(cur);
        chunk = await this._readData4Raw(cur);
      } else {
        chunk = await this._readData4Raw(cur);
      }
      out.set(chunk.subarray(0, take), written);
      cur += take;
      written += take;
    }
    return out;
  }

  async readDataU8(addr) {
    const b = await this.readData(addr, 1);
    return b[0];
  }

  async readIdata(addr, len = 1) {
    if (addr < 0 || addr + len > 256) {
      throw new Error(`IDATA read out of range: 0x${toHex(addr, 2)} + ${len}`);
    }
    const out = new Uint8Array(len);
    let cur = addr;
    let written = 0;
    while (written < len) {
      const take = Math.min(4, len - written);
      const chunk = await this._readData4Raw(cur);
      out.set(chunk.subarray(0, take), written);
      cur += take;
      written += take;
    }
    return out;
  }

  // 0xB6 WRITE_ONE_BYTE
  async writeData(addr, value) {
    await this.transport.sendFlashCmd(encodeWriteData(addr, value), this.info.family);
  }

  // 0xB6 DD FF 5A soft USB re-enumeration
  async softReenum() {
    await this.transport.sendFlashCmd(encodeSoftReenum(), this.info.family);
  }

  // 0xC5 READ_SFR_DATA
  async readSfr(sfr) {
    if (!isSfrReadable(this.info.family, sfr)) {
      throw new Error(`Unreadable SFR 0x${toHex(sfr, 2)} on family ${this.info.family}`);
    }
    const rx = await this.transport.xfer8(encodeReadSfr(sfr));
    return decodeReadSfr(sfr, rx);
  }

  // 0xC6 WRITE_SFR_DATA
  async writeSfr(sfr, value) {
    if (!isSfrWritable(this.info.family, sfr)) {
      throw new Error(`Unwritable SFR 0x${toHex(sfr, 2)} on family ${this.info.family}`);
    }
    await this.transport.sendFlashCmd(
      encodeWriteSfr(sfr, value, this.info.family),
      this.info.family
    );
  }

  // Stock MS2130S 0xF4 SPI wedge preflight guard:
  // Refuses BEFORE issuing ANY SPI opcode unless (SFR 0xC7 & 0xD0) == 0xD0 && (XDATA 0xF01F & 0x10) != 0.
  async checkSpiReady() {
    if (this.info.family === ChipFamily.V1) {
      throw new Error('SPI flash access is only supported on V2/V3 MS213x devices');
    }
    const pinMux = await this.readDataU8(REG_PIN_MUX);
    const spimCfg = await this.readSfr(SFR_SPIM_CFG);
    this.info.pinMux = pinMux;
    this.info.spimCfg = spimCfg;

    const spimEnabled = (spimCfg & SPIM_CFG_ENABLE_MASK) === SPIM_CFG_ENABLE_MASK;
    const spiMuxEnabled = (pinMux & PIN_MUX_SPI_BIT) !== 0;
    if (!spimEnabled || !spiMuxEnabled) {
      const err = new Error(
        `SPI flash gated (PIN_MUX=0x${toHex(pinMux, 2)}, SPIM_CFG=0x${toHex(spimCfg, 2)}): refusing SPI opcode. Enter recovery mode (345f:0001) first.`
      );
      err.code = 'SPI_GATED';
      err.pinMux = pinMux;
      err.spimCfg = spimCfg;
      throw err;
    }
    return { pinMux, spimCfg };
  }

  // Configure and verify SPI pads/master SFRs (recovery mode / explicit setup).
  async ensureSpiReady() {
    if (this.info.family === ChipFamily.V1) {
      throw new Error('SPI flash access is only supported on V2/V3 MS213x devices');
    }
    const pinMuxInit = await this.readDataU8(REG_PIN_MUX);
    const spimCfgInit = await this.readSfr(SFR_SPIM_CFG);
    const p3Init = await this.readSfr(SFR_P3);

    try {
      const p2 = await this.readSfr(SFR_P2);
      const spimCtrl = await this.readSfr(SFR_SPIM_CTRL);
      await this.writeSfr(SFR_P2, p2 | SPI_OUT_GPIOS);
      await this.writeSfr(SFR_P3, (p3Init | SPI_IN_GPIOS) & (~SPI_OUT_GPIOS & 0xFF));
      await this.writeSfr(SFR_SPIM_CFG, spimCfgInit | SPIM_CFG_ENABLE_MASK);
      await this.writeSfr(SFR_SPIM_CTRL, spimCtrl & (~SPIM_CTRL_BURST_MASK & 0xFF));
      await this.writeSfr(SFR_SPIM_CMD, SPIM_CMD_NEXT);
      await this.writeData(REG_PIN_MUX, (pinMuxInit & (~PIN_MUX_ALT_BIT & 0xFF)) | PIN_MUX_SPI_BIT);
    } catch {
      // Verification readback below catches any failure
    }

    const pinMux = await this.readDataU8(REG_PIN_MUX);
    const spimCfg = await this.readSfr(SFR_SPIM_CFG);
    const p3 = await this.readSfr(SFR_P3);
    if (
      (pinMux & PIN_MUX_SPI_BIT) === 0 ||
      (spimCfg & SPIM_CFG_ENABLE_MASK) !== SPIM_CFG_ENABLE_MASK ||
      (p3 & 0x04) !== 0
    ) {
      throw new Error(
        `SPI controller setup verification failed (PIN_MUX=0x${toHex(pinMux, 2)}, SPIM_CFG=0x${toHex(spimCfg, 2)}, P3=0x${toHex(p3, 2)})`
      );
    }
    this.info.pinMux = pinMux;
    this.info.spimCfg = spimCfg;
    return { pinMux, spimCfg };
  }

  // 0xF4 FLASH_SIZE (preflight guarded)
  async flashSizeUnchecked() {
    const rx = await this.transport.xfer8(encodeFlashSize());
    return decodeFlashSizeCompat(this.info.family, this.info.unshiftedReport1, rx);
  }

  async flashSize() {
    await this.checkSpiReady();
    return this.flashSizeUnchecked();
  }

  // 0xFD ERASE_PENDING_GET / bulk disarm
  async disarmBulkRead() {
    const rx = await this.transport.xfer8(encodeErasePendingGet());
    return decodeErasePending(rx);
  }

  // 0xF5 READ_FLASH_8 (preflight guarded; uses 0xE7+Report1 on unshifted V2 recovery)
  async readFlash8Unchecked(offset) {
    if (this.info.unshiftedReport1) {
      return this.transport.readFlash8Unshifted(offset);
    }
    return this.transport.xfer8(encodeReadFlash8(offset));
  }

  async readFlash8(offset) {
    await this.checkSpiReady();
    return this.readFlash8Unchecked(offset);
  }

  // 0xF7 4 KiB burst read chunk
  async readFlashF7ChunkUnchecked(offset, len) {
    await this.transport.xfer8(encodeFlashBurstFill(offset, len));
    const out = new Uint8Array(len);
    let ofs = 0;
    while (ofs < len) {
      const drainOfs = ofs + 8 <= FLASH_BURST_MAX ? ofs : FLASH_BURST_MAX - 8;
      const rx = await this.transport.xfer8(encodeFlashBurstDrain(drainOfs));
      const startLane = ofs - drainOfs;
      const take = Math.min(len - ofs, 8 - startLane);
      out.set(rx.subarray(startLane, startLane + take), ofs);
      ofs += take;
    }
    return out;
  }

  // 0xE7 + Report 2/3 bulk helpers
  async bulkArm(offset, len, { writeData = null, reportId = BULK_REPORT_ID } = {}) {
    await this.checkSpiReady();
    if (writeData !== null) {
      return this.transport.bulkWriteReport(reportId, offset, writeData, this.info.family);
    }
    return this.transport.bulkReadFlashChunk(offset, len);
  }

  async bulkReadFlashChunkUnchecked(offset, len) {
    return this.transport.bulkReadFlashChunk(offset, len);
  }

  async bulkWriteFlashChunkUnchecked(offset, chunk) {
    return this.transport.bulkWriteFlashChunk(offset, chunk, this.info.family);
  }

  // 0xFB ERASE_SECTOR (4 KiB sector erase, never chip erase)
  async eraseSector(offset) {
    await this.transport.sendFlashCmd(encodeEraseSector(offset), this.info.family);
  }

  // 0x34 WRITE_FLASH_4 (4-byte SPI program; never 0xFF)
  async writeFlash4(offset, data4) {
    await this.transport.sendFlashCmd(encodeWriteFlash4(offset, data4), this.info.family);
  }

  // 0xF6 WRITE_FLASH_1 (1-byte SPI program)
  async writeFlash1(offset, value) {
    await this.transport.sendFlashCmd(encodeWriteFlash1(offset, value), this.info.family);
  }

  async _hasStockV3DescLayout() {
    for (const [hsAddr, ssAddr] of [[0x1050, 0x1062], [0x104F, 0x1061]]) {
      try {
        const hs = await this.readData(hsAddr, 4);
        const ss = await this.readData(ssAddr, 4);
        if (
          hs[0] === 0x12 && hs[1] === 0x01 && hs[2] === 0x00 && hs[3] === 0x02 &&
          ss[0] === 0x12 && ss[1] === 0x01 && ss[2] === 0x20 && ss[3] === 0x03
        ) {
          return true;
        }
      } catch {
        // Ignore probe failures
      }
    }
    return false;
  }

  // 0xFC 01 / 0xFC 00 HID-only recovery switch
  async hidOnlyRecovery(enabled = true) {
    const stockV3 =
      enabled &&
      !this.info.openCfg &&
      this.info.family === ChipFamily.V3 &&
      (await this._hasStockV3DescLayout());

    await this.transport.sendFlashCmd(encodeHidOnlySet(enabled), this.info.family);

    // Stock V3 firmware can spin waiting for stream_live != 0 after a UVC probe.
    if (stockV3) {
      try {
        const idata33 = await this.readIdata(0x33, 4);
        const flag3f02 = await this.readDataU8(0x3F02);
        const streamLive = await this.readDataU8(0x12B2);
        if (flag3f02 === 1 && streamLive === 0 && idata33[0] !== 0 && idata33[3] !== 0) {
          await this.writeData(0x12B2, 1);
        }
      } catch {
        // Expected if device already disconnected on 0xFC 01
      }
    }
  }

  // 0xFC 5A A5 3C atomic Mask ROM cold reset (V2/V3 recovery mode + CAP2_COLD_RESET only)
  async coldReset() {
    if (this.info.family !== ChipFamily.V2 && this.info.family !== ChipFamily.V3) {
      throw new Error('Atomic cold reset is only supported on V2/V3 MS213x devices');
    }
    if (!this.supportsColdReset()) {
      throw new Error('Running firmware does not advertise CAP2_COLD_RESET via 0xA0 0x06');
    }
    if (!this.isRecoveryMode()) {
      throw new Error('Atomic cold reset is only permitted in 345f:0001 recovery mode');
    }
    await this.transport.sendFlashCmd(encodeColdReset(), this.info.family);
  }

  // =========================================================================
  // 0xA0 Open-Firmware Configuration helpers
  // =========================================================================

  async openCfg(payload8) {
    if (payload8[0] !== OP_OPEN_CFG) {
      throw new Error('openCfg requires opcode 0xA0');
    }
    return this.transport.xfer8(payload8);
  }

  async probeOpenCfg() {
    if (this.info.family === ChipFamily.V1) {
      this.info.openCfg = null;
      return null;
    }
    try {
      const rx = await this.transport.xfer8(encodeOpenCfgGetInfo());
      const parsed = decodeCfgGetInfo(rx);
      this.info.openCfg = parsed;
      return parsed;
    } catch {
      this.info.openCfg = null;
      return null;
    }
  }

  async probeOpenCfg2() {
    if (this.info.family === ChipFamily.V1) {
      this.info.openCfg2 = null;
      return null;
    }
    try {
      const rx = await this.transport.xfer8(encodeOpenCfgGetInfo2());
      const parsed = decodeCfgGetInfo2(rx);
      this.info.openCfg2 = parsed;
      return parsed;
    } catch {
      this.info.openCfg2 = null;
      return null;
    }
  }

  _requireOpenCfgReadable() {
    const info = this.info.openCfg;
    if (!info) {
      throw new Error('Connected device is not running libre213x firmware (0xA0 unsupported)');
    }
    if (info.schemaVer !== MSCF_SCHEMA_VER) {
      throw new Error(`Unsupported open-cfg schema version ${info.schemaVer}`);
    }
    return info;
  }

  _requireOpenCfgWritable() {
    const info = this._requireOpenCfgReadable();
    if (info.cfgSource === 'recovery' || info.cfgSourceRaw === 3) {
      throw new Error('Live config writes are refused in recovery mode (345f:0001)');
    }
    return info;
  }

  async _readCfgBody(live) {
    this._requireOpenCfgReadable();
    const raw = new Uint8Array(MSCF_BODY_LEN);
    for (let ofs = 0; ofs < MSCF_BODY_LEN; ofs += 4) {
      const req = live ? encodeOpenCfgGetLive(ofs) : encodeOpenCfgGetDefault(ofs);
      const rx = await this.transport.xfer8(req);
      const chunk = live ? decodeCfgGetLive(ofs, rx) : decodeCfgGetDefault(ofs, rx);
      raw.set(chunk, ofs);
    }
    return decodeMscfBody(raw);
  }

  async readLiveCfg() {
    const body = await this._readCfgBody(true);
    this.liveCfgCache = body;
    return body;
  }

  async readDefaultCfg() {
    return this._readCfgBody(false);
  }

  async setCfgKey(keyId, val) {
    const key = validateCfgKeyValue(keyId, val);
    const info = this._requireOpenCfgWritable();
    if (key.capRequired && val !== 0 && !info.caps[key.capRequired]) {
      throw new Error(
        `${key.name}=${val} requires firmware capability ${key.capRequired}`
      );
    }
    const rx = await this.transport.xfer8(encodeOpenCfgSetKey(keyId, val));
    const applied = decodeCfgSetKey(keyId, rx);
    if (this.liveCfgCache) {
      this.liveCfgCache[key.name] = applied;
    }
    if (this.info.openCfg) {
      this.info.openCfg.cfgSourceRaw = 1;
      this.info.openCfg.cfgSource = 'ram_override';
    }
    return applied;
  }

  async resetRamCfg() {
    this._requireOpenCfgWritable();
    const rx = await this.transport.xfer8(encodeOpenCfgResetRam());
    decodeCfgResetRam(rx);
    this.liveCfgCache = null;
    if (this.info.openCfg && this.info.openCfg.cfgSource !== 'hard_fallback') {
      this.info.openCfg.cfgSourceRaw = 0;
      this.info.openCfg.cfgSource = 'code_default';
    }
  }

  _requireNvsCap(writable) {
    const info = writable ? this._requireOpenCfgWritable() : this._requireOpenCfgReadable();
    if (!info.caps.flashSave) {
      throw new Error('SPI NVS persistence requires CAP_FLASH_SAVE (0x10) in firmware build');
    }
    return info;
  }

  async readNvsStatus() {
    this._requireNvsCap(false);
    const rx = await this.transport.xfer8(encodeOpenCfgNvsCmd(NvsAction.STATUS));
    return decodeCfgNvsCmd(rx);
  }

  async _runNvsOp(action, opName, { pollDelayMs = 10, maxPolls = 200 } = {}) {
    this._requireNvsCap(true);
    const rx = await this.transport.xfer8(encodeOpenCfgNvsCmd(action));
    const ack = OPEN_CFG_SUB_NVS_CMD | OPEN_CFG_ACK_MASK;
    if (rx[0] !== OP_OPEN_CFG || rx[1] !== ack) {
      throw new Error(`NVS ${opName} reply mismatch`);
    }
    if (rx[7] !== 0) {
      if (rx[7] === 4) throw new Error('NVS operation refused in recovery mode');
      if (rx[7] === 3 && rx[3] === 2) {
        throw new Error('SPI flash capacity is too small for NVS (requires >= 128 KiB V2 / >= 256 KiB V3)');
      }
      decodeCfgNvsCmd(rx); // throws formatted open-cfg error
    }

    const statusReq = encodeOpenCfgNvsCmd(NvsAction.STATUS);
    for (let i = 0; i < maxPolls; i++) {
      if (i > 0 && pollDelayMs > 0) {
        await new Promise((r) => setTimeout(r, pollDelayMs));
      }
      const stRx = await this.transport.xfer8(statusReq);
      const status = decodeCfgNvsCmd(stRx);
      if (status.state === 'idle') {
        if (status.lastErr !== 'ok') {
          const detail = {
            recovery: 'device is in recovery mode',
            flash_size: 'SPI flash capacity is too small for NVS (>= 128 KiB V2 / >= 256 KiB V3)',
            codec_busy: 'CJC8988 audio codec I2C bus remained busy (> 500 ms)',
            spi_fail: 'SPI NOR flash write/erase/verify failed',
            bad_arg: 'invalid NVS subcommand argument',
          }[status.lastErr] || `NVS error: ${status.lastErr}`;
          throw new Error(`NVS ${opName} failed: ${detail}`);
        }
        if (action === NvsAction.SAVE && this.info.openCfg) {
          this.info.openCfg.cfgSourceRaw = 4;
          this.info.openCfg.cfgSource = 'flash_nvs';
        } else if (action === NvsAction.RESET) {
          this.liveCfgCache = null;
          if (this.info.openCfg && this.info.openCfg.cfgSource !== 'hard_fallback') {
            this.info.openCfg.cfgSourceRaw = 0;
            this.info.openCfg.cfgSource = 'code_default';
          }
        }
        return status;
      }
    }
    throw new Error(`Timed out waiting for NVS ${opName} operation to complete`);
  }

  async saveCfgNvs(opts) {
    return this._runNvsOp(NvsAction.SAVE, 'save', opts);
  }

  async resetSavedNvs(opts) {
    return this._runNvsOp(NvsAction.RESET, 'reset', opts);
  }

  // =========================================================================
  // Live XRAM Telemetry (0x1F20 "TM" + 0x1F40 "T2")
  // =========================================================================

  async readTelemetry() {
    if (this.info.family === ChipFamily.V1) {
      throw new Error('Live telemetry is only supported on V2/V3 MS213x devices');
    }
    const totalLen = XRAM_TELEMETRY_LEN + XRAM_TELEMETRY_EXT_LEN;
    const raw = await this.readData(XRAM_TELEMETRY_BASE, totalLen);
    const mirror = decodeTelemetryMirror(raw.subarray(0, XRAM_TELEMETRY_LEN));
    if (!mirror) {
      throw new Error(
        'Open-firmware 0x1F20 telemetry mirror not present (stock or older firmware)'
      );
    }
    const ext = decodeTelemetryExt(raw.subarray(XRAM_TELEMETRY_LEN, totalLen));
    return { mirror, ext };
  }

  // =========================================================================
  // Audio Mixer (0xA0 0x07 GET / 0xA0 0x08 SET)
  // =========================================================================

  _requireAudioMixerCaps(writable) {
    const info = writable ? this._requireOpenCfgWritable() : this._requireOpenCfgReadable();
    const info2 = this.info.openCfg2;
    if (!info2 || !info.caps.extCodec || !info2.caps2.audioMixer) {
      throw new Error(
        'Audio mixer requires MS2131S open firmware with CJC8988 codec (CAP2_AUDIO_MIXER)'
      );
    }
    return { info, info2 };
  }

  async readMixer() {
    this._requireAudioMixerCaps(false);
    const rx0 = await this.transport.xfer8(encodeOpenCfgMixerGet(0));
    const page0 = decodeCfgMixerGet(0, rx0);
    const rx1 = await this.transport.xfer8(encodeOpenCfgMixerGet(1));
    const page1 = decodeCfgMixerGet(1, rx1);
    return decodeMixerPages(page0, page1);
  }

  async setMixerParam(paramId, val) {
    validateMixerParamValue(paramId, val);
    const { info2 } = this._requireAudioMixerCaps(true);
    if (paramId === MixerParam.MONITOR && val >= 2 && !info2.caps2.uacOut) {
      throw new Error(
        'monitor=usb_out/mix_usb requires firmware built with UAC OUT (CAP2_UAC_OUT)'
      );
    }
    const rx = await this.transport.xfer8(encodeOpenCfgMixerSet(paramId, val));
    return decodeCfgMixerSet(paramId, rx);
  }

  async resetMixer() {
    await this.setMixerParam(MixerParam.RESET, 0);
  }

  // =========================================================================
  // EDID Read / Stage / Commit / Restore / HPD Pulse (0xB5/0xB6 + 0xA0 0x05)
  // =========================================================================

  async readActiveEdid() {
    if (this.info.family === ChipFamily.V1) {
      throw new Error('Live EDID reading is only supported on V2/V3 MS213x devices');
    }
    let edidGate = 0;
    try {
      edidGate = await this.readDataU8(REG_EDID_GATE);
    } catch {
      edidGate = 0;
    }

    const hasLoopOut = this.info.openCfg
      ? Boolean(this.info.openCfg.caps.hdmiTx)
      : ((this.info.vid === MACROSILICON_VID || this.info.vid === MACROSILICON_ROM_VID) &&
         (this.info.pid === 0x2131 || this.info.pid === 0x2133));

    if (this.info.openCfg) {
      const shadow = await this.readData(XRAM_EDID_SHADOW, XRAM_EDID_STAGE_LEN);
      const shadowMatches = scanEdids(shadow);
      if (shadowMatches.length > 0) {
        const best = shadowMatches.reduce((a, b) => (b.raw.length > a.raw.length ? b : a));
        return {
          found: true,
          source: 'xram_shadow',
          xdataOffset: XRAM_EDID_SHADOW + best.offset,
          raw: best.raw,
          summary: best.summary,
        };
      }
    }

    if (hasLoopOut) {
      const scanLen = EDID_XDATA_SCAN_END - EDID_XDATA_SCAN_START;
      const ram = await this.readData(EDID_XDATA_SCAN_START, scanLen);
      const matches = scanEdids(ram);
      if (matches.length > 0) {
        const best = matches.reduce((a, b) => (b.raw.length > a.raw.length ? b : a));
        return {
          found: true,
          source: 'xdata_ram',
          xdataOffset: EDID_XDATA_SCAN_START + best.offset,
          raw: best.raw,
          summary: best.summary,
        };
      }
    }

    if ((edidGate & EDID_GATE_OPEN_BIT) !== 0) {
      const hw = await this.readData(REG_EDID_RAM, 512);
      const matches = scanEdids(hw);
      if (matches.length > 0) {
        return {
          found: true,
          source: 'edid_ram_hw',
          xdataOffset: REG_EDID_RAM + matches[0].offset,
          raw: matches[0].raw,
          summary: matches[0].summary,
        };
      }
    }

    return {
      found: false,
      edidGate,
      reason: `No in-RAM EDID found and EDID_GATE (0xF062=0x${toHex(edidGate, 2)}) is closed`,
    };
  }

  async uploadRuntimeEdid(edidBytes, holdMs = EDID_HPD_HOLD_DEFAULT_MS) {
    const holdTicks = edidHoldMsToTicks(holdMs);
    const { staged, summary } = prepareRuntimeEdid(edidBytes);
    this._requireOpenCfgWritable();
    for (let ofs = 0; ofs < XRAM_EDID_STAGE_LEN; ofs++) {
      await this.transport.sendFlashCmd(encodeEdidStageWrite(ofs, staged[ofs]), this.info.family);
    }
    const rx = await this.transport.xfer8(encodeOpenCfgEdidCmd(EdidAction.COMMIT, holdTicks));
    const ackTicks = decodeCfgEdidCmd(EdidAction.COMMIT, rx);
    return {
      action: 'commit',
      holdMs,
      holdTicks: ackTicks,
      bytesStaged: staged.length,
      summary,
    };
  }

  async restoreRuntimeEdid(holdMs = EDID_HPD_HOLD_DEFAULT_MS) {
    const holdTicks = edidHoldMsToTicks(holdMs);
    this._requireOpenCfgWritable();
    const rx = await this.transport.xfer8(encodeOpenCfgEdidCmd(EdidAction.RESTORE, holdTicks));
    const ackTicks = decodeCfgEdidCmd(EdidAction.RESTORE, rx);
    return {
      action: 'restore',
      holdMs,
      holdTicks: ackTicks,
    };
  }

  async pulseHpd(holdMs = EDID_HPD_HOLD_DEFAULT_MS) {
    const holdTicks = edidHoldMsToTicks(holdMs);
    this._requireOpenCfgWritable();
    const rx = await this.transport.xfer8(encodeOpenCfgEdidCmd(EdidAction.HPD_PULSE, holdTicks));
    const ackTicks = decodeCfgEdidCmd(EdidAction.HPD_PULSE, rx);
    return {
      action: 'hpd_pulse',
      holdMs,
      holdTicks: ackTicks,
    };
  }

  // =========================================================================
  // Hardware Test Pattern Generator (0xA0 0x09)
  // =========================================================================

  _requireTestgenCap(writable) {
    if (writable) {
      this._requireOpenCfgWritable();
    } else {
      this._requireOpenCfgReadable();
    }
    if (!this.info.openCfg2 || !this.info.openCfg2.caps2.testgen) {
      throw new Error(
        'Hardware test pattern generator requires CAP2_TESTGEN (S-series V3 open firmware)'
      );
    }
  }

  async getTestgen() {
    this._requireTestgenCap(false);
    const rx = await this.transport.xfer8(encodeOpenCfgTestgenGet());
    return decodeCfgTestgen(rx);
  }

  async setTestgen(mode, force = false) {
    this._requireTestgenCap(true);
    const rx = await this.transport.xfer8(encodeOpenCfgTestgenSet(mode, force));
    return decodeCfgTestgen(rx);
  }

  // =========================================================================
  // Live SDRAM OSD Banner (0xA0 0x0A + Report 2/3)
  // =========================================================================

  _requireLiveOsdCap(writable) {
    if (writable) {
      this._requireOpenCfgWritable();
    } else {
      this._requireOpenCfgReadable();
    }
    if (!this.info.openCfg2 || !this.info.openCfg2.caps2.liveOsd) {
      throw new Error(
        'Live SDRAM OSD banner requires CAP2_LIVE_OSD (S-series V3 open firmware)'
      );
    }
  }

  async _sendOsdCmd(action, argBe16 = 0) {
    const rx = await this.transport.xfer8(encodeOpenCfgOsdCmd(action, argBe16));
    return decodeCfgOsdCmd(rx);
  }

  async _waitOsdSdramReady(state, { pollDelayMs = 10, maxPolls = 30 } = {}) {
    let cur = state;
    for (let i = 0; i < maxPolls; i++) {
      if (cur.sdramReady) return cur;
      if (pollDelayMs > 0) {
        await new Promise((r) => setTimeout(r, pollDelayMs));
      }
      cur = await this._sendOsdCmd(OsdLiveAction.STATUS, 0);
    }
    if (cur.sdramReady) return cur;
    throw new Error('SDRAM did not become ready for live OSD upload within timeout');
  }

  async _streamOsdChunks(raw4bpp, reportId, chunkMax) {
    for (let ofs = 0; ofs < raw4bpp.length; ofs += chunkMax) {
      const chunk = raw4bpp.subarray(ofs, Math.min(raw4bpp.length, ofs + chunkMax));
      await this.transport.sendBulkReport(reportId, chunk);
    }
  }

  async getLiveOsdStatus() {
    this._requireLiveOsdCap(false);
    return this._sendOsdCmd(OsdLiveAction.STATUS, 0);
  }

  async uploadLiveOsd(raw4bpp, { force = false, pollDelayMs = 10, maxPolls = 30 } = {}) {
    const data = raw4bpp instanceof Uint8Array ? raw4bpp : new Uint8Array(raw4bpp);
    if (data.length === 0 || data.length > OSD_LIVE_RAW_MAX) {
      throw new Error(`Live OSD payload must be 1..=${OSD_LIVE_RAW_MAX} bytes (got ${data.length})`);
    }
    this._requireLiveOsdCap(true);

    let begin = await this._sendOsdCmd(OsdLiveAction.BEGIN, data.length);
    begin = await this._waitOsdSdramReady(begin, { pollDelayMs, maxPolls });

    const useReport3 = !begin.streamBusy && this.info.hasBulkReport3;
    let method = useReport3 ? 'report3' : 'report2';

    try {
      if (useReport3) {
        await this._streamOsdChunks(data, BULK_REPORT_ID, BULK_CHUNK_MAX);
      } else {
        await this._streamOsdChunks(data, BULK_REPORT2_ID, BULK_REPORT2_PAYLOAD_LEN);
      }
    } catch (err) {
      if (useReport3 && this.info.hasReport2) {
        let rearm = await this._sendOsdCmd(OsdLiveAction.BEGIN, data.length);
        await this._waitOsdSdramReady(rearm, { pollDelayMs, maxPolls });
        await this._streamOsdChunks(data, BULK_REPORT2_ID, BULK_REPORT2_PAYLOAD_LEN);
        method = 'report2';
      } else {
        throw err;
      }
    }

    const committed = await this._sendOsdCmd(OsdLiveAction.COMMIT, force ? 1 : 0);
    return {
      ...committed,
      bytesUploaded: data.length,
      method,
    };
  }

  async clearLiveOsd() {
    this._requireLiveOsdCap(true);
    return this._sendOsdCmd(OsdLiveAction.CLEAR, 0);
  }

  // =========================================================================
  // HDMI TX Loop-Out & Privacy Control (0xA0 0x0C)
  // =========================================================================

  _requireTxCtrlCaps(writable) {
    const info = writable ? this._requireOpenCfgWritable() : this._requireOpenCfgReadable();
    const info2 = this.info.openCfg2;
    if (!info2 || !info2.caps2.txCtrl) {
      throw new Error(
        'HDMI TX / privacy control requires open firmware advertising CAP2_TX_CTRL'
      );
    }
    return { info, info2 };
  }

  async readTxCtrl() {
    this._requireTxCtrlCaps(false);
    const rx0 = await this.transport.xfer8(encodeOpenCfgTxGet(0));
    const page0 = decodeCfgTxGet(0, rx0);
    const rx1 = await this.transport.xfer8(encodeOpenCfgTxGet(1));
    const page1 = decodeCfgTxGet(1, rx1);
    return decodeTxCtrlPages(page0, page1);
  }

  async setTxParam(paramId, val) {
    validateTxParamValue(paramId, val);
    const { info } = this._requireTxCtrlCaps(true);
    const capOnlyOk =
      paramId === TxParam.BLANK_OPTS ||
      paramId === TxParam.CAP_PATTERN ||
      paramId === TxParam.CAP_BLANK_EN ||
      paramId === TxParam.RESET;
    if (!info.caps.hdmiTx && !capOnlyOk) {
      throw new Error('HDMI loop-out parameter requires HDMI TX hardware (CAP_HDMI_TX)');
    }
    if (!info.caps.sSeries && paramId === TxParam.BLANK_OPTS && (val & TX_BLANK_OPT_P21_BTN) !== 0) {
      throw new Error('P2.1 privacy button requires S-series hardware');
    }
    if (info.caps.hdmiTx && !info.caps.sSeries) {
      if (paramId === TxParam.AUD_SRC) {
        throw new Error('TX audio source replacement requires MS2131S S-series hardware');
      }
    }
    const rx = await this.transport.xfer8(encodeOpenCfgTxSetParam(paramId, val));
    return decodeCfgTxSetParam(paramId, rx);
  }

  async setTxBlank(opts) {
    const { info } = this._requireTxCtrlCaps(true);
    if (!info.caps.hdmiTx && opts && opts.txBlankEn && !opts.capBlankEn) {
      throw new Error('Loopout-only blanking requires HDMI TX hardware (CAP_HDMI_TX)');
    }
    const rx = await this.transport.xfer8(encodeOpenCfgTxSetBlank(opts));
    decodeCfgTxSetBlank(rx);
    return this.readTxCtrl();
  }

  async resetTxCtrl() {
    await this.setTxParam(TxParam.RESET, 0);
    return this.readTxCtrl();
  }
}
