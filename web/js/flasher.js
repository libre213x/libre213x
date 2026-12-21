// SPDX-License-Identifier: GPL-2.0-only
// High-level guarded SPI flash backup, guided 2-step recovery, sector-only
// erase/program with fallback, 100% SHA-256 readback verification, and
// release manifest loader.

import {
  BULK_CHUNK_MAX,
  ChipFamily,
  FLASH_BURST_MAX,
  Framing,
  SECTOR_SIZE,
  pidToTargetId,
  sha256Hex,
  targetName,
  toHex,
} from './proto.js';
import {
  FLASH_SERIAL_OFFSET_V2,
  FLASH_SERIAL_OFFSET_V3,
  HEADER_LEN,
  MagicClass,
  OSD_SLOT0_OFFSET,
  OSD_SLOT0_PADDED_END,
  OSD_SLOT1_OFFSET,
  OSD_SLOT1_PADDED_END,
  TRAILER_LEN,
  V2_MAX_CODE_LEN,
  V3_TRAILER_END,
  checkTargetIdMatch,
  parseHeader,
  parseImage,
  validateFlashImage,
} from './image.js';

export const FlashReadMethod = Object.freeze({
  BULK_REPORT3: '0xE7+Report3',
  BURST_4K_F7: '0xF7-burst',
  DIRECT_8_F5: '0xF5-8byte',
  UNSHIFTED_E7_REPORT1: '0xE7+Report1-8byte',
});

export const FlashWriteMethod = Object.freeze({
  BULK_REPORT3: '0xE7+Report3',
  WRITE_4B: '0x34-4B',
  WRITE_1B: '0xF6-1B',
  NONE: 'none',
});

export const WriteMode = Object.freeze({
  AUTO: 'auto',
  BULK: 'bulk',
  WRITE_4B: '4b',
  WRITE_1B: '1b',
});

function bytesEqual(a, b, len = a.length) {
  for (let i = 0; i < len; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function allFF(bytes, start = 0, end = bytes.length) {
  for (let i = start; i < end; i++) {
    if (bytes[i] !== 0xFF) return false;
  }
  return true;
}

// Read `len` bytes from SPI flash starting at `offset` (assumes SPI preflight already passed).
// Auto-probes 0xE7 + Report 3 against head & tail 8-byte reference reads, falling back
// cleanly to 0xF7 4 KiB burst -> 0xF5 8-byte (or 0xE7+Report1 on unshifted V2 recovery).
export async function readFlashChecked(device, offset, len, { onProgress = null } = {}) {
  if (offset < 0 || len < 0 || offset + len > 0x01000000) {
    throw new Error(`SPI flash range overflow: offset=0x${toHex(offset, 6)} len=${len}`);
  }
  const fallbackMethod = device.info.unshiftedReport1
    ? FlashReadMethod.UNSHIFTED_E7_REPORT1
    : FlashReadMethod.DIRECT_8_F5;

  if (len === 0) {
    return { bytes: new Uint8Array(0), method: fallbackMethod, warnings: [] };
  }

  const warnings = [];
  const out = new Uint8Array(len);
  let done = 0;
  let method = fallbackMethod;

  const canProbeBulk =
    device.info.framing === Framing.NUMBERED_REPORT1 &&
    device.info.hasBulkReport3 &&
    len >= 8;

  let useBulk = false;

  if (canProbeBulk) {
    const firstLen = Math.min(len, BULK_CHUNK_MAX);
    try {
      const chunk = await device.bulkReadFlashChunkUnchecked(offset, firstLen);
      const headRef = await device.readFlash8Unchecked(offset);
      const headOk = chunk.length >= 8 && bytesEqual(chunk, headRef, 8);
      let tailOk = headOk;
      if (headOk && chunk.length >= 16) {
        const tailOfs = offset + chunk.length - 8;
        const tailRef = await device.readFlash8Unchecked(tailOfs);
        tailOk = bytesEqual(chunk.subarray(chunk.length - 8), tailRef, 8);
      }
      if (headOk && tailOk) {
        out.set(chunk, 0);
        done += chunk.length;
        if (onProgress) onProgress(done, len);
        useBulk = true;
        method = FlashReadMethod.BULK_REPORT3;
      } else {
        warnings.push(
          device.info.unshiftedReport1
            ? 'Report 3 bulk probe mismatch, falling back to 0xE7+Report1'
            : 'Report 3 bulk probe mismatch, falling back to 0xF7/0xF5'
        );
      }
    } catch {
      warnings.push(
        device.info.unshiftedReport1
          ? 'Report 3 bulk read unavailable, falling back to 0xE7+Report1'
          : 'Report 3 bulk read unavailable, falling back to 0xF7/0xF5'
      );
    }
  }

  if (useBulk) {
    while (done < len) {
      const chunkLen = Math.min(len - done, BULK_CHUNK_MAX);
      try {
        const chunk = await device.bulkReadFlashChunkUnchecked(offset + done, chunkLen);
        out.set(chunk, done);
        done += chunk.length;
        if (onProgress) onProgress(done, len);
      } catch {
        warnings.push(
          device.info.unshiftedReport1
            ? 'Report 3 interrupted mid-read, finishing with 0xE7+Report1'
            : 'Report 3 interrupted mid-read, finishing with 0xF7/0xF5'
        );
        break;
      }
    }
  }

  while (done < len) {
    const rem = len - done;
    if (device.info.unshiftedReport1) {
      const blk = await device.readFlash8Unchecked(offset + done);
      const take = Math.min(rem, 8);
      out.set(blk.subarray(0, take), done);
      done += take;
    } else if (rem >= 16) {
      const chunkLen = Math.min(rem, FLASH_BURST_MAX);
      const chunk = await device.readFlashF7ChunkUnchecked(offset + done, chunkLen);
      out.set(chunk, done);
      done += chunk.length;
      if (method === FlashReadMethod.DIRECT_8_F5) {
        method = FlashReadMethod.BURST_4K_F7;
      }
    } else {
      const blk = await device.readFlash8Unchecked(offset + done);
      const take = Math.min(rem, 8);
      out.set(blk.subarray(0, take), done);
      done += take;
    }
    if (onProgress) onProgress(done, len);
  }

  return { bytes: out, method, warnings };
}

async function resolveImageOnlyLen(device, reportedSize) {
  const { bytes: hdrBytes } = await readFlashChecked(device, 0, HEADER_LEN);
  const hdr = parseHeader(hdrBytes);
  if (hdr.magicClass === MagicClass.SPI_FLASH_3CC3 && hdr.codeLenField === 0x8000) {
    let end = V3_TRAILER_END;
    if (reportedSize === 0 || reportedSize >= OSD_SLOT0_PADDED_END) {
      const s0 = await device.readFlash8Unchecked(OSD_SLOT0_OFFSET);
      if (!allFF(s0)) end = OSD_SLOT0_PADDED_END;
    }
    if (reportedSize === 0 || reportedSize >= OSD_SLOT1_PADDED_END) {
      const s1 = await device.readFlash8Unchecked(OSD_SLOT1_OFFSET);
      if (!allFF(s1)) end = OSD_SLOT1_PADDED_END;
    }
    return end;
  }
  if (hdr.codeLenField >= 1 && hdr.codeLenField <= V2_MAX_CODE_LEN) {
    return HEADER_LEN + hdr.codeLenField + TRAILER_LEN;
  }
  return Math.min(reportedSize, 0x10000);
}

export function formatBackupFilename(chipInfo, date = new Date()) {
  const chip = (chipInfo.openCfg?.targetName || chipInfo.model || chipInfo.family || 'ms213x')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
  const pad = (n) => String(n).padStart(2, '0');
  const ts = `${date.getUTCFullYear()}${pad(date.getUTCMonth() + 1)}${pad(date.getUTCDate())}-${pad(date.getUTCHours())}${pad(date.getUTCMinutes())}${pad(date.getUTCSeconds())}Z`;
  return `ms213x-backup-${chip}-${ts}.bin`;
}

// Safe SPI flash backup (strictly zero-write in normal mode; initializes SPI only if in recovery).
export async function backupFlash(
  device,
  { scope = 'full', onProgress = null, onLog = null } = {}
) {
  const log = (msg) => { if (onLog) onLog(msg); };
  if (device.info.family === ChipFamily.V1) {
    throw new Error('SPI flash backup is only supported on V2/V3 MS213x devices');
  }

  let spiState;
  if (device.isRecoveryMode()) {
    spiState = await device.ensureSpiReady();
    log(`SPI ready in recovery mode (PIN_MUX=0x${toHex(spiState.pinMux, 2)}, SPIM_CFG=0x${toHex(spiState.spimCfg, 2)})`);
  } else {
    spiState = await device.checkSpiReady();
    log(`SPI preflight OK (PIN_MUX=0x${toHex(spiState.pinMux, 2)}, SPIM_CFG=0x${toHex(spiState.spimCfg, 2)})`);
  }

  const flashSize = await device.flashSizeUnchecked();
  if (flashSize === 0) {
    throw new Error(
      `SPI flash reported size 0 bytes (PIN_MUX=0x${toHex(spiState.pinMux, 2)}, SPIM_CFG=0x${toHex(spiState.spimCfg, 2)})`
    );
  }
  log(`Detected SPI flash size: ${flashSize} bytes (${Math.round(flashSize / 1024)} KiB)`);

  const readLen = scope === 'image'
    ? await resolveImageOnlyLen(device, flashSize)
    : flashSize;

  log(`Reading ${readLen} bytes (${scope === 'image' ? 'image only' : 'full SPI flash'})...`);
  const { bytes, method, warnings } = await readFlashChecked(device, 0, readLen, {
    onProgress: (done, total) => {
      if (onProgress) onProgress('Reading', done, total);
    },
  });
  log(`Verifying backup with second read (${readLen} bytes)...`);
  const { bytes: verifyBytes, warnings: verifyWarnings } = await readFlashChecked(
    device,
    0,
    readLen,
    {
      onProgress: (done, total) => {
        if (onProgress) onProgress('Verifying', done, total);
      },
    }
  );
  for (const w of verifyWarnings) {
    if (!warnings.includes(w)) warnings.push(w);
  }
  for (const w of warnings) log(`Warning: ${w}`);

  for (let i = 0; i < bytes.length; i++) {
    if (bytes[i] !== verifyBytes[i]) {
      throw new Error(
        `Dual-read backup mismatch at 0x${toHex(i, 6)} (pass1=0x${toHex(bytes[i], 2)}, pass2=0x${toHex(verifyBytes[i], 2)}), retry backup in recovery mode`
      );
    }
  }

  const sha256 = await sha256Hex(bytes);
  let image = null;
  try {
    image = await parseImage(bytes);
  } catch {
    image = null;
  }

  const filename = formatBackupFilename(device.info);
  log(`Backup verified (2/2 identical reads): ${bytes.length} bytes via ${method}, SHA-256=${sha256}`);

  return {
    bytes,
    length: bytes.length,
    reportedFlashSize: flashSize,
    pinMux: spiState.pinMux,
    spimCfg: spiState.spimCfg,
    method,
    warnings,
    sha256,
    image,
    filename,
  };
}

// Step 1 of guided 2-step recovery: send 0xFC 01 so the chip re-enumerates as 345f:0001.
// WebHID requires a user gesture to pick the new 345f:0001 device afterwards.
export async function enterRecovery(device, { onLog = null } = {}) {
  const log = (msg) => { if (onLog) onLog(msg); };
  if (device.isRecoveryMode()) {
    log(`Device is already in recovery mode (${toHex(device.info.vid, 4)}:${toHex(device.info.pid, 4)})`);
    return { alreadyInRecovery: true, disconnected: false };
  }

  log(
    `Sending 0xFC 0x01 to ${toHex(device.info.vid, 4)}:${toHex(device.info.pid, 4)} to enter 345f:0001 recovery mode...`
  );
  let disconnected = false;
  try {
    await device.hidOnlyRecovery(true);
  } catch (err) {
    // Stock V2 and open firmware drop USB before the SET_REPORT status stage completes.
    disconnected = true;
    log(`0xFC 0x01 disconnected USB (${err.message}), re-enumerating as 345f:0001.`);
  }
  await device.close().catch(() => {});
  return { alreadyInRecovery: false, disconnected };
}

// Program `data` starting at SPI offset 0x000000 using Report 3 bulk write with
// verified automatic fallback to 0x34 4-byte write and 0xF6 1-byte write.
// For multi-sector images (> 4096 B), sector 0 (0x000000..0x000FFF, holding the
// 3C C3 boot header) is programmed LAST so an interrupted flash leaves sector 0
// blank (0xFF) for immediate Mask ROM fallback.
export async function writeFlashData(
  device,
  data,
  { writeMode = WriteMode.AUTO, onProgress = null, onLog = null } = {}
) {
  const log = (msg) => { if (onLog) onLog(msg); };
  const total = data.length;
  if (total === 0) return FlashWriteMethod.NONE;

  const segments = total > SECTOR_SIZE
    ? [[SECTOR_SIZE, total], [0, SECTOR_SIZE]]
    : [[0, total]];

  const canBulk =
    (writeMode === WriteMode.AUTO || writeMode === WriteMode.BULK) &&
    device.info.framing === Framing.NUMBERED_REPORT1 &&
    device.info.hasBulkReport3;

  if (writeMode === WriteMode.BULK && !canBulk) {
    throw new Error('Requested bulk write mode but device does not expose Report ID 3');
  }

  if (canBulk) {
    const [firstStart, firstEnd] = segments[0];
    const firstLen = Math.min(firstEnd - firstStart, BULK_CHUNK_MAX);
    const firstChunk = data.subarray(firstStart, firstStart + firstLen);
    let witnessRel = -1;
    for (let i = 0; i < firstLen; i++) {
      if (firstChunk[i] !== 0xFF) {
        witnessRel = i;
        break;
      }
    }
    let bulkOk = false;
    if (witnessRel >= 0) {
      try {
        await device.bulkWriteFlashChunkUnchecked(firstStart, firstChunk);
        const chkLen = Math.min(firstLen, 8);
        const wRel = Math.min(witnessRel, firstLen - chkLen);
        const wOfs = firstStart + wRel;
        const check8 = await device.readFlash8Unchecked(wOfs);
        if (bytesEqual(check8, data.subarray(wOfs, wOfs + chkLen), chkLen)) {
          bulkOk = true;
        }
      } catch {
        await device.disarmBulkRead().catch(() => {});
      }
    }

    if (bulkOk) {
      let written = firstLen;
      if (onProgress) onProgress('Writing', written, total);
      let ofs = firstStart + firstLen;
      while (ofs < firstEnd) {
        const chunkLen = Math.min(firstEnd - ofs, BULK_CHUNK_MAX);
        await device.bulkWriteFlashChunkUnchecked(ofs, data.subarray(ofs, ofs + chunkLen));
        ofs += chunkLen;
        written += chunkLen;
        if (onProgress) onProgress('Writing', written, total);
      }
      for (let s = 1; s < segments.length; s++) {
        const [segStart, segEnd] = segments[s];
        let segOfs = segStart;
        while (segOfs < segEnd) {
          const chunkLen = Math.min(segEnd - segOfs, BULK_CHUNK_MAX);
          await device.bulkWriteFlashChunkUnchecked(segOfs, data.subarray(segOfs, segOfs + chunkLen));
          segOfs += chunkLen;
          written += chunkLen;
          if (onProgress) onProgress('Writing', written, total);
        }
      }
      return FlashWriteMethod.BULK_REPORT3;
    }

    if (writeMode === WriteMode.BULK) {
      throw new Error('Report 3 bulk write probe failed');
    }
    log('Report 3 bulk write probe failed, falling back to 0x34 4-byte write...');
    if (witnessRel >= 0) {
      await device.eraseSector(firstStart);
    }
  }

  if ((writeMode === WriteMode.AUTO || writeMode === WriteMode.WRITE_4B) && total >= 4) {
    let probeOfs = -1;
    for (const [segStart, segEnd] of segments) {
      let ofs = segStart;
      while (ofs + 4 <= segEnd) {
        if (!allFF(data, ofs, ofs + 4)) {
          probeOfs = ofs;
          break;
        }
        ofs += 4;
      }
      if (probeOfs >= 0) break;
    }
    if (probeOfs < 0) {
      for (const [segStart, segEnd] of segments) {
        const tailStart = segStart + ((segEnd - segStart) & ~3);
        for (let ofs = tailStart; ofs < segEnd; ofs++) {
          if (data[ofs] !== 0xFF) {
            await device.writeFlash1(ofs, data[ofs]);
          }
        }
      }
      if (onProgress) onProgress('Writing', total, total);
      return FlashWriteMethod.WRITE_4B;
    }

    const word = data.subarray(probeOfs, probeOfs + 4);
    let w4Ok = false;
    try {
      await device.writeFlash4(probeOfs, word);
      const check8 = await device.readFlash8Unchecked(probeOfs);
      if (bytesEqual(check8, word, 4)) {
        w4Ok = true;
      }
    } catch {
      w4Ok = false;
    }

    if (w4Ok) {
      let written = 0;
      for (const [segStart, segEnd] of segments) {
        let ofs = segStart;
        while (ofs + 4 <= segEnd) {
          if (ofs !== probeOfs && !allFF(data, ofs, ofs + 4)) {
            await device.writeFlash4(ofs, data.subarray(ofs, ofs + 4));
          }
          ofs += 4;
          written += 4;
          if (written % 256 === 0 || written >= total) {
            if (onProgress) onProgress('Writing', written, total);
          }
        }
        while (ofs < segEnd) {
          if (data[ofs] !== 0xFF) {
            await device.writeFlash1(ofs, data[ofs]);
          }
          ofs += 1;
          written += 1;
        }
      }
      if (onProgress) onProgress('Writing', total, total);
      return FlashWriteMethod.WRITE_4B;
    }

    if (writeMode === WriteMode.WRITE_4B) {
      throw new Error('0x34 4-byte flash write probe failed');
    }
    log('0x34 4-byte write probe failed, falling back to 0xF6 1-byte write...');
    const probeCheck = await device.readFlash8Unchecked(probeOfs);
    if (!allFF(probeCheck, 0, 4)) {
      await device.eraseSector(probeOfs & ~0xFFF);
    }
  }

  let written = 0;
  for (const [segStart, segEnd] of segments) {
    for (let ofs = segStart; ofs < segEnd; ofs++) {
      if (data[ofs] !== 0xFF) {
        await device.writeFlash1(ofs, data[ofs]);
      }
      written += 1;
      if (written % 256 === 0 || written === total) {
        if (onProgress) onProgress('Writing', written, total);
      }
    }
  }
  return FlashWriteMethod.WRITE_1B;
}

// Program `data` starting at `baseOffset` using an already-verified write method.
async function writeFlashRangeWithMethod(device, baseOffset, data, writeMethod) {
  let firstNonFF = -1;
  let lastNonFF = -1;
  for (let i = 0; i < data.length; i++) {
    if (data[i] !== 0xFF) {
      if (firstNonFF < 0) firstNonFF = i;
      lastNonFF = i;
    }
  }
  if (firstNonFF < 0 || writeMethod === FlashWriteMethod.NONE) return;

  const span = data.subarray(firstNonFF, lastNonFF + 1);
  const spanBase = baseOffset + firstNonFF;

  if (writeMethod === FlashWriteMethod.BULK_REPORT3) {
    let ofs = 0;
    while (ofs < span.length) {
      const chunkLen = Math.min(span.length - ofs, BULK_CHUNK_MAX);
      await device.bulkWriteFlashChunkUnchecked(spanBase + ofs, span.subarray(ofs, ofs + chunkLen));
      ofs += chunkLen;
    }
    return;
  }

  if (writeMethod === FlashWriteMethod.WRITE_4B) {
    let ofs = 0;
    while (ofs + 4 <= span.length) {
      if (!allFF(span, ofs, ofs + 4)) {
        await device.writeFlash4(spanBase + ofs, span.subarray(ofs, ofs + 4));
      }
      ofs += 4;
    }
    while (ofs < span.length) {
      if (span[ofs] !== 0xFF) {
        await device.writeFlash1(spanBase + ofs, span[ofs]);
      }
      ofs += 1;
    }
    return;
  }

  for (let rel = 0; rel < span.length; rel++) {
    if (span[rel] !== 0xFF) {
      await device.writeFlash1(spanBase + rel, span[rel]);
    }
  }
}

// Full guarded flash workflow (requires recovery mode + completed/confirmed backup).
export async function flashImage(
  device,
  imageBytes,
  {
    imageName = 'firmware.bin',
    backupCompleted = false,
    backupConfirmed = false,
    writeMode = WriteMode.AUTO,
    allowTargetMismatch = false,
    onProgress = null,
    onLog = null,
  } = {}
) {
  const log = (msg) => { if (onLog) onLog(msg); };
  const data = imageBytes instanceof Uint8Array ? imageBytes : new Uint8Array(imageBytes);

  if (!backupCompleted && !backupConfirmed) {
    throw new Error('SPI flash backup is required before flashing');
  }
  if (device.info.family === ChipFamily.V1) {
    throw new Error('SPI flash programming is only supported on V2/V3 MS213x devices');
  }
  if (!device.isRecoveryMode()) {
    throw new Error(
      `Refusing to flash in normal mode (${toHex(device.info.vid, 4)}:${toHex(device.info.pid, 4)}). Enter recovery mode (345f:0001) first.`
    );
  }

  const imgInfo = await validateFlashImage(data);
  log(
    `Validated ${imageName}: ${imgInfo.size} B, ${imgInfo.containerKind}, hsum=0x${toHex(imgInfo.headerSum, 4)}, csum=0x${toHex(imgInfo.codeSum, 4)}, SHA-256=${imgInfo.sha256}`
  );

  const matchRes = checkTargetIdMatch(imgInfo, device.info, allowTargetMismatch);
  const warnings = [];
  if (matchRes.warning) {
    log(`Warning: ${matchRes.warning}`);
    warnings.push(matchRes.warning);
  }

  const { pinMux, spimCfg } = await device.ensureSpiReady();
  const flashSize = await device.flashSizeUnchecked();
  log(
    `SPI ready (PIN_MUX=0x${toHex(pinMux, 2)}, SPIM_CFG=0x${toHex(spimCfg, 2)}), flash_size=${flashSize} B (${Math.round(flashSize / 1024)} KiB)`
  );
  if (flashSize === 0) {
    throw new Error('SPI flash reported capacity 0 bytes');
  }
  if (imgInfo.size > flashSize) {
    throw new Error(`Image size (${imgInfo.size} B) exceeds SPI flash capacity (${flashSize} B)`);
  }

  // Erase strictly ceil(len / 4096) sectors.
  // - V2: when an image reaches sector 0xF000 (0x00F000..0x00FFFF) while staying <= 0x00FC40,
  //   preserve non-0xFF bytes in 0x00FC40..0x00FFFF across the erase.
  // - V3: when an image reaches sector 0x18 (0x018000..0x018FFF) and either ends <= 0x018040
  //   or has all-0xFF padding across 0x018040..min(len, 0x019000), capture 0x018040..0x018FFF
  //   before erase, SHA-256 verify 0..len FIRST, then restore non-0xFF tail and readback-verify.
  const maxSectors = Math.floor(flashSize / SECTOR_SIZE);
  const numSectors = Math.min(Math.ceil(imgInfo.size / SECTOR_SIZE), maxSectors);
  const eraseEnd = numSectors * SECTOR_SIZE;
  const preserveV2Tail =
    device.info.family === ChipFamily.V2 &&
    eraseEnd >= 0x10000 &&
    flashSize >= 0x10000 &&
    imgInfo.size <= FLASH_SERIAL_OFFSET_V2;
  const v2TailLen = 0x10000 - FLASH_SERIAL_OFFSET_V2;

  let preservedV2Tail = null;
  if (preserveV2Tail) {
    const { bytes: tailBytes, warnings: tailWarnings } = await readFlashChecked(
      device,
      FLASH_SERIAL_OFFSET_V2,
      v2TailLen
    );
    warnings.push(...tailWarnings);
    let nonFF = 0;
    for (let i = 0; i < tailBytes.length; i++) {
      if (tailBytes[i] !== 0xFF) nonFF += 1;
    }
    if (nonFF > 0) {
      preservedV2Tail = tailBytes;
      log(
        `Preserving ${nonFF} non-0xFF byte(s) in V2 tail 0x${toHex(FLASH_SERIAL_OFFSET_V2, 6)}..0x00FFFF across sector 0xF000 erase.`
      );
    }
  }

  const v3Sector18End = 0x019000;
  const v3TailLen = v3Sector18End - FLASH_SERIAL_OFFSET_V3;
  const preserveV3Tail =
    device.info.family === ChipFamily.V3 &&
    eraseEnd >= v3Sector18End &&
    flashSize >= v3Sector18End &&
    (imgInfo.size <= FLASH_SERIAL_OFFSET_V3 ||
      allFF(data, FLASH_SERIAL_OFFSET_V3, Math.min(imgInfo.size, v3Sector18End)));

  let preservedV3Tail = null;
  if (preserveV3Tail) {
    const { bytes: tailBytes, warnings: tailWarnings } = await readFlashChecked(
      device,
      FLASH_SERIAL_OFFSET_V3,
      v3TailLen
    );
    warnings.push(...tailWarnings);
    let nonFF = 0;
    for (let i = 0; i < tailBytes.length; i++) {
      if (tailBytes[i] !== 0xFF) nonFF += 1;
    }
    if (nonFF > 0) {
      preservedV3Tail = tailBytes;
      log(
        `Preserving ${nonFF} non-0xFF byte(s) in V3 tail 0x${toHex(FLASH_SERIAL_OFFSET_V3, 6)}..0x018FFF across sector 0x18 erase.`
      );
    }
  }

  log(
    `Erasing ${numSectors} x 4 KiB sectors (0x000000..0x${toHex(eraseEnd, 6)}) via 0xFB...`
  );

  for (let idx = 0; idx < numSectors; idx++) {
    await device.eraseSector(idx * SECTOR_SIZE);
    if (onProgress) onProgress('Erasing', idx + 1, numSectors);
  }

  const sector0Head = await device.readFlash8Unchecked(0);
  if (!allFF(sector0Head)) {
    throw new Error(
      'Sector 0 erase verification failed: bytes 0x00..0x07 are not 0xFF after 0xFB erase'
    );
  }
  log(`Erased ${numSectors} sector(s) and verified sector 0 blank.`);

  const writeMethod = await writeFlashData(device, data, { writeMode, onProgress, onLog });
  log(`Programmed ${imgInfo.size} bytes via ${writeMethod}.`);

  if (preservedV2Tail) {
    await writeFlashRangeWithMethod(device, FLASH_SERIAL_OFFSET_V2, preservedV2Tail, writeMethod);
  }

  log(`Verifying ${imgInfo.size} bytes via full readback SHA-256...`);
  const { bytes: readback, method: readbackMethod, warnings: rbWarnings } = await readFlashChecked(
    device,
    0,
    imgInfo.size,
    {
      onProgress: (done, total) => {
        if (onProgress) onProgress('Verifying', done, total);
      },
    }
  );
  warnings.push(...rbWarnings);

  const readbackSha = await sha256Hex(readback);
  if (readbackSha !== imgInfo.sha256) {
    let firstDiff = 0;
    for (let i = 0; i < imgInfo.size; i++) {
      if (readback[i] !== data[i]) {
        firstDiff = i;
        break;
      }
    }
    // Intentionally stay parked in recovery mode so user can retry or restore backup.
    const err = new Error(
      `Readback SHA-256 mismatch (expected ${imgInfo.sha256}, got ${readbackSha}). First diff at 0x${toHex(firstDiff, 6)} (expected 0x${toHex(data[firstDiff], 2)}, got 0x${toHex(readback[firstDiff], 2)}). Device left in recovery mode.`
    );
    err.code = 'READBACK_MISMATCH';
    err.expectedSha256 = imgInfo.sha256;
    err.actualSha256 = readbackSha;
    err.firstDiffOffset = firstDiff;
    throw err;
  }

  if (preservedV2Tail) {
    const { bytes: tailRb, warnings: tailRbWarnings } = await readFlashChecked(
      device,
      FLASH_SERIAL_OFFSET_V2,
      v2TailLen
    );
    warnings.push(...tailRbWarnings);
    if (!bytesEqual(tailRb, preservedV2Tail, preservedV2Tail.length)) {
      let diffRel = 0;
      for (let i = 0; i < preservedV2Tail.length; i++) {
        if (tailRb[i] !== preservedV2Tail[i]) {
          diffRel = i;
          break;
        }
      }
      const err = new Error(
        `V2 tail restore verification failed at 0x${toHex(FLASH_SERIAL_OFFSET_V2 + diffRel, 6)} (expected 0x${toHex(preservedV2Tail[diffRel], 2)}, got 0x${toHex(tailRb[diffRel], 2)}). Device left in recovery mode.`
      );
      err.code = 'READBACK_MISMATCH';
      throw err;
    }
    log(`Restored and verified V2 tail at 0x${toHex(FLASH_SERIAL_OFFSET_V2, 6)}..0x00FFFF.`);
  }

  if (preservedV3Tail) {
    await writeFlashRangeWithMethod(device, FLASH_SERIAL_OFFSET_V3, preservedV3Tail, writeMethod);
    const { bytes: tailRb, warnings: tailRbWarnings } = await readFlashChecked(
      device,
      FLASH_SERIAL_OFFSET_V3,
      v3TailLen
    );
    warnings.push(...tailRbWarnings);
    if (!bytesEqual(tailRb, preservedV3Tail, preservedV3Tail.length)) {
      let diffRel = 0;
      for (let i = 0; i < preservedV3Tail.length; i++) {
        if (tailRb[i] !== preservedV3Tail[i]) {
          diffRel = i;
          break;
        }
      }
      const err = new Error(
        `V3 tail restore verification failed at 0x${toHex(FLASH_SERIAL_OFFSET_V3 + diffRel, 6)} (expected 0x${toHex(preservedV3Tail[diffRel], 2)}, got 0x${toHex(tailRb[diffRel], 2)}). Device left in recovery mode.`
      );
      err.code = 'READBACK_MISMATCH';
      throw err;
    }
    log(`Restored and verified V3 tail at 0x${toHex(FLASH_SERIAL_OFFSET_V3, 6)}..0x018FFF.`);
  }

  log(`FLASH VERIFIED: 100% SHA-256 match (${readbackSha}) via ${readbackMethod}.`);

  return {
    vid: device.info.vid,
    pid: device.info.pid,
    family: device.info.family,
    model: device.info.model,
    imageName,
    imageSize: imgInfo.size,
    containerKind: imgInfo.containerKind,
    imageSha256: imgInfo.sha256,
    readbackSha256: readbackSha,
    reportedFlashSize: flashSize,
    sectorsErased: numSectors,
    eraseEndOffset: eraseEnd,
    writeMethod,
    readbackMethod,
    supportsColdReset: device.supportsColdReset(),
    warnings,
  };
}

// Post-verify reboot helper: sends atomic Mask ROM cold reset (0xFC 5A A5 3C) when
// advertised, otherwise sends soft exit (0xFC 00 + 0xB6 DD FF 5A) and prompts replug.
export async function rebootAfterFlash(device, { onLog = null } = {}) {
  const log = (msg) => { if (onLog) onLog(msg); };
  if (device.supportsColdReset() && device.isRecoveryMode()) {
    log('Sending atomic Mask ROM cold reset (0xFC 0x5A 0xA5 0x3C)...');
    try {
      await device.coldReset();
    } catch (err) {
      log(`Cold reset triggered expected USB disconnect (${err.message}).`);
    }
    await device.close().catch(() => {});
    return { coldReset: true, replugRequired: false };
  }

  log('Cold reset unavailable, sending soft exit (0xFC 00 + 0xB6 DD FF 5A)...');
  try {
    await device.hidOnlyRecovery(false);
    await device.softReenum();
  } catch {
    // Ignore expected disconnect errors
  }
  await device.close().catch(() => {});
  return { coldReset: false, replugRequired: true };
}

// Local release manifest loader (./releases/MANIFEST.json staged by GitHub Pages).
// Returns null cleanly when the manifest is absent (e.g. HTTP 404 or offline preview).
export async function loadLocalManifest({
  url = './releases/MANIFEST.json',
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') return null;
  let resp;
  try {
    resp = await fetchImpl(url, { cache: 'no-cache' });
  } catch {
    return null;
  }
  if (!resp || !resp.ok) {
    return null;
  }
  const data = await resp.json();
  if (!data || !Array.isArray(data.variants)) {
    throw new Error('Invalid MANIFEST.json: missing variants array');
  }
  const variants = [];
  for (const v of data.variants) {
    if (
      !v ||
      typeof v.file !== 'string' ||
      !/^[A-Za-z0-9._-]+\.bin$/.test(v.file) ||
      typeof v.sha256 !== 'string' ||
      !/^[0-9a-fA-F]{64}$/.test(v.sha256)
    ) {
      throw new Error(`Invalid MANIFEST.json variant entry: ${JSON.stringify(v && v.file)}`);
    }
    variants.push({
      variant: typeof v.variant === 'string' ? v.variant : v.file.replace(/\.bin$/, ''),
      file: v.file,
      size: typeof v.size === 'number' ? v.size : null,
      sha256: v.sha256.toLowerCase(),
      inspect: v.inspect || null,
    });
  }
  return {
    project: data.project || 'libre213x',
    tag: data.tag || 'unknown',
    commit: data.commit || null,
    variants,
  };
}

// Multi-release index loader (./releases/INDEX.json staged by GitHub Pages).
// Falls back to single-release ./releases/MANIFEST.json when INDEX.json is absent.
export async function loadReleaseIndex({
  indexUrl = './releases/INDEX.json',
  fallbackManifestUrl = './releases/MANIFEST.json',
  fetchImpl = globalThis.fetch,
} = {}) {
  if (typeof fetchImpl !== 'function') return null;

  let resp = null;
  try {
    resp = await fetchImpl(indexUrl, { cache: 'no-cache' });
  } catch {
    resp = null;
  }

  if (resp && resp.ok) {
    const data = await resp.json();
    if (data && Array.isArray(data.releases) && data.releases.length > 0) {
      const releases = [];
      for (const r of data.releases) {
        if (
          !r ||
          typeof r.tag !== 'string' ||
          !/^[A-Za-z0-9._-]+$/.test(r.tag) ||
          typeof r.manifest !== 'string' ||
          typeof r.base !== 'string'
        ) {
          continue;
        }
        releases.push({
          tag: r.tag,
          publishedAt: typeof r.published_at === 'string' ? r.published_at : null,
          url: typeof r.url === 'string' && r.url ? r.url : null,
          notes: typeof r.notes === 'string' && r.notes ? r.notes : null,
          manifestUrl: r.manifest.startsWith('./') || r.manifest.startsWith('/') ? r.manifest : `./${r.manifest}`,
          baseUrl: r.base.startsWith('./') || r.base.startsWith('/') ? r.base : `./${r.base}`,
          manifest: null,
        });
      }
      if (releases.length > 0) {
        return {
          latest: typeof data.latest === 'string' ? data.latest : releases[0].tag,
          releases,
        };
      }
    }
  }

  const single = await loadLocalManifest({ url: fallbackManifestUrl, fetchImpl });
  if (!single || single.variants.length === 0) return null;
  return {
    latest: single.tag,
    releases: [
      {
        tag: single.tag,
        publishedAt: null,
        url: null,
        notes: null,
        manifestUrl: fallbackManifestUrl,
        baseUrl: './releases',
        manifest: single,
      },
    ],
  };
}

const CANONICAL_CHIP_SLUGS = new Set(['ms2130', 'ms2131', 'ms2130s', 'ms2131s']);

export function detectChipSlug(chipInfo) {
  if (!chipInfo) return null;
  if (chipInfo.openCfg && CANONICAL_CHIP_SLUGS.has(chipInfo.openCfg.targetName)) {
    return chipInfo.openCfg.targetName;
  }
  const pidTid = pidToTargetId(chipInfo.vid, chipInfo.pid);
  if (pidTid !== null) {
    const slug = targetName(pidTid);
    if (CANONICAL_CHIP_SLUGS.has(slug)) return slug;
  }
  if (typeof chipInfo.model === 'string') {
    const m = chipInfo.model.toLowerCase().match(/\b(ms213[01]s?)\b/);
    if (m && CANONICAL_CHIP_SLUGS.has(m[1])) return m[1];
  }
  return null;
}

export function selectMatchingVariant(manifest, chipInfo) {
  if (!manifest || !Array.isArray(manifest.variants)) return null;
  const slug = detectChipSlug(chipInfo);
  if (!slug) return null;
  const exactFile = `${slug}.bin`;
  return (
    manifest.variants.find((v) => v.file === exactFile || v.variant === slug) || null
  );
}

export async function downloadAndVerifyReleaseVariant(
  variant,
  { baseUrl = './releases/', fetchImpl = globalThis.fetch } = {}
) {
  if (!variant || typeof variant.file !== 'string' || !/^[A-Za-z0-9._-]+\.bin$/.test(variant.file)) {
    throw new Error('Invalid release variant filename');
  }
  if (typeof variant.sha256 !== 'string' || !/^[0-9a-fA-F]{64}$/.test(variant.sha256)) {
    throw new Error(`Release variant ${variant.file} is missing a valid SHA-256 digest`);
  }
  if (typeof fetchImpl !== 'function') {
    throw new Error('fetch API unavailable');
  }
  const normBase = baseUrl.endsWith('/') ? baseUrl : `${baseUrl}/`;
  const resp = await fetchImpl(`${normBase}${variant.file}`, { cache: 'no-cache' });
  if (!resp || !resp.ok) {
    throw new Error(`Failed to download ${variant.file}: HTTP ${resp ? resp.status : 'network error'}`);
  }
  const bytes = new Uint8Array(await resp.arrayBuffer());
  const actualSha = await sha256Hex(bytes);
  const expectedSha = variant.sha256.toLowerCase();
  if (actualSha !== expectedSha) {
    const err = new Error(
      `Release SHA-256 mismatch for ${variant.file}: expected ${expectedSha}, got ${actualSha}`
    );
    err.code = 'MANIFEST_SHA256_MISMATCH';
    throw err;
  }
  const info = await validateFlashImage(bytes);
  return { bytes, info, sha256: actualSha, variant };
}
