// SPDX-License-Identifier: GPL-2.0-only
// Minimal Browser HID UI controller for the libre213x flasher.

import { ChipFamily, toHex } from './proto.js';
import { checkTargetIdMatch, validateFlashImage } from './image.js';
import {
  Ms213xDevice,
  WEBHID_FILTERS,
  WEBHID_RECOVERY_FILTERS,
  isWebHidSupported,
  requestMs213xDevice,
} from './webhid.js';
import {
  backupFlash,
  downloadAndVerifyReleaseVariant,
  enterRecovery,
  flashImage,
  rebootAfterFlash,
} from './flasher.js';
import {
  createReleasePicker,
  formatDeviceLine,
  logLine,
  triggerDownload,
} from './ui_common.js';

export { handleConnect, handleFileChange, handleFlash, init, state };

const $ = (id) => document.getElementById(id);

const state = {
  device: null,
  disconnectedDevice: null,
  busy: false,
  imageBytes: null,
  imageName: null,
  imageInfo: null,
  imageError: null,
  imageSource: null, // 'local' | 'release' | null
  releaseIndex: null,
  selectedRelease: null,
  manifest: null,
  loadingRelease: false,
  awaitingRecoveryReconnect: false,
  recoveryPickerEmpty: false,
  pendingFlashAfterRecovery: false,
  backupKey: null,
};

function setProgress(done, total) {
  const el = $('progress');
  if (!el) return;
  el.max = total > 0 ? total : 100;
  el.value = total > 0 ? Math.min(total, done) : 0;
}

function chipKey(info) {
  return `${info.family}:${info.chipId.primaryHex}`;
}

function checkCompat(imgInfo, devInfo) {
  try {
    checkTargetIdMatch(imgInfo, devInfo, false);
    return { ok: true, error: null };
  } catch (err) {
    return { ok: false, error: err.message };
  }
}

function hasLegacyRecoveryOnUnix(device) {
  if (!device || device.isRecoveryMode()) return false;
  const ua = (globalThis.navigator && globalThis.navigator.userAgent) || '';
  if (/Windows/i.test(ua)) return false;
  const cfg = device.info && device.info.openCfg;
  if (!cfg) return true;
  const major = Number(cfg.fwMajor || 0);
  const minor = Number(cfg.fwMinor || 0);
  const patch = Number((device.info.openCfg2 && device.info.openCfg2.fwPatch) || 0);
  return major === 0 && (minor < 7 || (minor === 7 && patch < 2));
}

function updateUI() {
  const btnConnect = $('btn-connect');
  const devStatus = $('device-status');
  const imgStatus = $('image-status');
  const btnFlash = $('btn-flash');
  const btnBackup = $('btn-backup');

  if (!isWebHidSupported()) {
    btnConnect.disabled = true;
    btnFlash.disabled = true;
    btnBackup.disabled = true;
    devStatus.textContent = 'Browser HID is not available here (requires HTTPS or localhost).';
    return;
  }

  btnConnect.disabled = state.busy;
  $('file-input').disabled = state.busy;
  const relRow = $('release-row');
  const relVer = $('release-version');
  const relSelect = $('release-select');
  if (relRow && relVer && relSelect) {
    const hasReleases = Boolean(state.releaseIndex && state.releaseIndex.releases.length > 0);
    relRow.hidden = !hasReleases;
    relVer.disabled = !hasReleases || state.busy || state.loadingRelease;
    relSelect.disabled = !hasReleases || !state.manifest || state.busy || state.loadingRelease;
  }

  if (!state.device) {
    if (state.awaitingRecoveryReconnect) {
      btnConnect.textContent = 'Reconnect recovery device';
      devStatus.textContent = state.recoveryPickerEmpty
        ? 'Recovery device not listed in Browser HID (< v0.7.2 firmware). Use CLI: ms213xtool flash write --in-recovery --no-backup-check --reboot <firmware.bin>'
        : 'Waiting for recovery device (345f:0001)';
    } else {
      btnConnect.textContent = 'Connect';
      devStatus.textContent = 'Not connected';
    }
  } else {
    btnConnect.textContent = 'Connect';
    devStatus.textContent = formatDeviceLine(state.device);
  }

  let compat = { ok: false, error: null };
  if (state.imageError) {
    imgStatus.textContent = `checksum/image FAIL: ${state.imageError}`;
  } else if (!state.imageBytes) {
    imgStatus.textContent = '';
  } else {
    const img = state.imageInfo;
    const chip = img.mscf ? img.mscf.targetName : img.family.toUpperCase();
    let line = `${chip}, ${img.size} B, checksum OK`;
    if (state.device) {
      compat = checkCompat(img, state.device.info);
      if (!compat.ok) {
        line += ` - MISMATCH: ${compat.error}`;
      }
    }
    imgStatus.textContent = line;
  }

  const fwWarn = $('fw-warning');
  if (fwWarn) {
    fwWarn.textContent = '';
    const notes = [];
    if (state.imageInfo && !state.imageError && !state.imageInfo.mscf) {
      notes.push('Not a libre213x image (no MSCF block). Fine if restoring a stock backup.');
    }
    if (hasLegacyRecoveryOnUnix(state.device)) {
      notes.push(
        'Stock and libre213x < v0.7.2 recovery mode (345f:0001) lacks a HID Interrupt IN endpoint, so Linux/macOS browsers cannot reconnect after entering recovery. Backup works here, or use ms213xtool CLI for the first flash to v0.7.2 (Browser HID works on Windows from stock, and on all OSes from v0.7.2+).'
      );
    }
    if (notes.length > 0) {
      const b = document.createElement('b');
      b.textContent = 'Warning: ';
      fwWarn.appendChild(b);
      fwWarn.appendChild(document.createTextNode(notes.join(' ')));
      fwWarn.hidden = false;
    } else {
      fwWarn.hidden = true;
    }
  }

  const supportedChip = Boolean(state.device && state.device.info.family !== ChipFamily.V1);
  btnBackup.disabled = state.busy || !supportedChip;
  btnFlash.disabled = state.busy || !supportedChip || !state.imageInfo || Boolean(state.imageError) || !compat.ok;
}

async function runAutoBackup(device) {
  const res = await backupFlash(device, {
    scope: 'full',
    onProgress: (_phase, done, total) => setProgress(done, total),
    onLog: logLine,
  });
  triggerDownload(res.bytes, res.filename);
  state.backupKey = chipKey(device.info);
  logLine(`Saved backup: ${res.filename} (${res.length} B, SHA-256 ${res.sha256})`);
  return res;
}

async function runRecoveryFlash(device) {
  checkTargetIdMatch(state.imageInfo, device.info, false);

  if (state.backupKey !== chipKey(device.info)) {
    logLine('Backing up full SPI flash before erasing...');
    await runAutoBackup(device);
  }

  const report = await flashImage(device, state.imageBytes, {
    imageName: state.imageName,
    backupCompleted: true,
    onProgress: (_phase, done, total) => setProgress(done, total),
    onLog: logLine,
  });
  setProgress(100, 100);
  logLine(
    `Verified ${report.imageSize} B (${report.sectorsErased} sectors, write=${report.writeMethod}, read=${report.readbackMethod}).`
  );

  state.backupKey = null;
  state.pendingFlashAfterRecovery = false;

  const reboot = await rebootAfterFlash(device, { onLog: logLine });
  state.device = null;
  state.awaitingRecoveryReconnect = false;
  if (reboot.coldReset) {
    logLine('Done. Cold reset sent, booting new firmware.');
  } else {
    logLine('Done. Unplug and replug USB to boot new firmware.');
  }
}

async function handleConnect() {
  if (state.busy || !isWebHidSupported()) return;
  const isRecoveryReconnect = state.awaitingRecoveryReconnect;
  state.busy = true;
  updateUI();

  try {
    let dev = null;
    try {
      const filters = isRecoveryReconnect ? WEBHID_RECOVERY_FILTERS : WEBHID_FILTERS;
      const hidDev = await requestMs213xDevice(filters);
      if (!hidDev) {
        if (isRecoveryReconnect) {
          state.recoveryPickerEmpty = true;
          logLine(
            'No recovery device selected. On macOS/Linux, < v0.7.2 recovery mode lacks HID Interrupt IN EP 0x84 and is hidden from Browser HID until updated. Flash via CLI instead: ms213xtool flash write --in-recovery --no-backup-check --reboot <firmware.bin> (or replug USB to exit recovery).'
          );
        } else {
          logLine('Device selection cancelled.');
        }
        return;
      }

      if (state.device) {
        await state.device.close().catch(() => {});
        state.device = null;
      }

      logLine(`Opening ${toHex(hidDev.vendorId, 4)}:${toHex(hidDev.productId, 4)}...`);
      dev = await Ms213xDevice.openAndProbe(hidDev);
      if (!dev.isRecoveryMode() || state.backupKey !== chipKey(dev.info)) {
        state.backupKey = null;
      }
      state.device = dev;
      state.awaitingRecoveryReconnect = false;
      state.recoveryPickerEmpty = false;
      logLine(
        `Connected: ${formatDeviceLine(dev)} [chip_id=${dev.info.chipId.primaryHex}, framing=${dev.info.framing}]`
      );
      updateUI();
    } catch (err) {
      logLine(`Connection failed: ${err.message}`);
      state.pendingFlashAfterRecovery = false;
      return;
    }

    if (
      state.pendingFlashAfterRecovery &&
      dev.isRecoveryMode() &&
      state.imageBytes &&
      state.imageInfo &&
      !state.imageError
    ) {
      try {
        setProgress(0, 100);
        logLine('Resuming flash in recovery mode...');
        await runRecoveryFlash(dev);
      } catch (err) {
        logLine(`Flash failed: ${err.message}`);
        state.pendingFlashAfterRecovery = false;
      }
    } else {
      state.pendingFlashAfterRecovery = false;
    }
  } finally {
    state.busy = false;
    updateUI();
  }
}

async function loadReleaseVariant(variant) {
  if (!variant || !state.selectedRelease) return;
  const relSelect = $('release-select');
  const relStatus = $('release-status');
  if (relSelect) relSelect.value = variant.file;
  state.loadingRelease = true;
  if (relStatus) relStatus.textContent = `loading ${variant.file}...`;
  updateUI();

  try {
    const res = await downloadAndVerifyReleaseVariant(variant, {
      baseUrl: state.selectedRelease.baseUrl,
    });
    state.imageBytes = res.bytes;
    state.imageName = variant.file;
    state.imageInfo = res.info;
    state.imageError = null;
    state.imageSource = 'release';
    state.pendingFlashAfterRecovery = false;
    if (relStatus) relStatus.textContent = `SHA-256 OK (${state.selectedRelease.tag})`;
    logLine(
      `Loaded release ${state.selectedRelease.tag}/${variant.file}: ${res.info.size} B, SHA-256 verified (${res.sha256})`
    );
  } catch (err) {
    state.imageBytes = null;
    state.imageName = variant.file;
    state.imageInfo = null;
    state.imageError = err.message;
    state.imageSource = 'release';
    if (relStatus) relStatus.textContent = 'verify failed';
    logLine(`Release load failed (${state.selectedRelease.tag}/${variant.file}): ${err.message}`);
  } finally {
    state.loadingRelease = false;
    updateUI();
  }
}

const { selectReleaseEntry, initReleases } = createReleasePicker({
  state,
  updateUI,
  onClearLoaded: () => {
    if (state.imageSource === 'release') {
      state.imageBytes = null;
      state.imageName = null;
      state.imageInfo = null;
      state.imageError = null;
      state.imageSource = null;
      state.pendingFlashAfterRecovery = false;
    }
  },
});

async function handleFileChange(file) {
  if (!file) return;
  const relSelect = $('release-select');
  const relStatus = $('release-status');
  if (relSelect) relSelect.value = '';
  if (relStatus && state.manifest) relStatus.textContent = `${state.manifest.tag} (local file override)`;
  state.imageBytes = null;
  state.imageName = file.name;
  state.imageInfo = null;
  state.imageError = null;
  state.imageSource = 'local';
  state.pendingFlashAfterRecovery = false;

  try {
    state.imageBytes = new Uint8Array(await file.arrayBuffer());
    state.imageInfo = await validateFlashImage(state.imageBytes);
    const chip = state.imageInfo.mscf ? state.imageInfo.mscf.targetName : state.imageInfo.family.toUpperCase();
    logLine(
      `Loaded ${file.name}: ${chip}, ${state.imageInfo.size} B (${state.imageInfo.containerKind}), checksum OK, SHA-256=${state.imageInfo.sha256}`
    );
  } catch (err) {
    state.imageError = err.message || String(err);
    logLine(`Image check failed (${file.name}): ${state.imageError}`);
  }
  updateUI();
}

async function handleFlash() {
  if (!state.device || !state.imageBytes || !state.imageInfo || state.imageError || state.busy) {
    return;
  }
  state.busy = true;
  setProgress(0, 100);
  updateUI();

  try {
    const dev = state.device;
    checkTargetIdMatch(state.imageInfo, dev.info, false);

    if (!dev.isRecoveryMode()) {
      if (state.backupKey !== chipKey(dev.info)) {
        try {
          logLine('Backing up full SPI flash before entering recovery...');
          await runAutoBackup(dev);
        } catch (err) {
          if (err.code === 'SPI_GATED') {
            logLine('SPI gated in normal mode, backup will run in recovery mode.');
          } else {
            throw err;
          }
        }
      }

      await enterRecovery(dev, { onLog: logLine });
      state.device = null;
      state.awaitingRecoveryReconnect = true;
      state.recoveryPickerEmpty = false;
      state.pendingFlashAfterRecovery = true;
      logLine('Wait ~1s, then click "Reconnect recovery device".');
      return;
    }

    await runRecoveryFlash(dev);
  } catch (err) {
    logLine(`Flash failed: ${err.message}`);
    state.pendingFlashAfterRecovery = false;
  } finally {
    state.busy = false;
    if (state.device && state.disconnectedDevice === state.device.transport.device) {
      state.device = null;
      state.disconnectedDevice = null;
    }
    updateUI();
  }
}

async function handleBackupOnly() {
  const dev = state.device;
  if (!dev || state.busy) return;
  state.busy = true;
  setProgress(0, 100);
  updateUI();

  try {
    await runAutoBackup(dev);
    setProgress(100, 100);
  } catch (err) {
    logLine(`Backup failed: ${err.message}`);
  } finally {
    state.busy = false;
    if (state.device && state.disconnectedDevice === state.device.transport.device) {
      state.device = null;
      state.disconnectedDevice = null;
    }
    updateUI();
  }
}

function init() {
  if (isWebHidSupported()) {
    navigator.hid.addEventListener('disconnect', (ev) => {
      if (state.device && ev.device === state.device.transport.device) {
        logLine(`Device disconnected (${toHex(ev.device.vendorId, 4)}:${toHex(ev.device.productId, 4)}).`);
        if (state.busy) {
          state.disconnectedDevice = ev.device;
        } else {
          state.device = null;
          state.pendingFlashAfterRecovery = false;
          updateUI();
        }
      }
    });
  }

  $('btn-connect').addEventListener('click', handleConnect);
  $('btn-flash').addEventListener('click', handleFlash);
  $('btn-backup').addEventListener('click', handleBackupOnly);
  $('file-input').addEventListener('change', (ev) => {
    const file = ev.target.files && ev.target.files[0];
    if (file) handleFileChange(file);
  });
  const relVer = $('release-version');
  if (relVer) {
    relVer.addEventListener('change', (ev) => {
      const tag = ev.target.value;
      if (!state.releaseIndex) return;
      const entry = state.releaseIndex.releases.find((r) => r.tag === tag) || null;
      selectReleaseEntry(entry, true);
    });
  }
  const relSelect = $('release-select');
  if (relSelect) {
    relSelect.addEventListener('change', (ev) => {
      const file = ev.target.value;
      if (!file) {
        if (state.imageSource === 'release') {
          state.imageBytes = null;
          state.imageName = null;
          state.imageInfo = null;
          state.imageError = null;
          state.imageSource = null;
          updateUI();
        }
        return;
      }
      if (!state.manifest) return;
      const v = state.manifest.variants.find((x) => x.file === file);
      if (v) loadReleaseVariant(v);
    });
  }

  updateUI();
  initReleases();
  if (isWebHidSupported()) {
    logLine('Ready.');
  }
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
}
