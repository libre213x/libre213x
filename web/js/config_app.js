// SPDX-License-Identifier: GPL-2.0-only
// Browser HID live controller for libre213x (status, config, NVS,
// MS2131S audio mixer, EDID/HPD, S-series test patterns, live OSD, and raw XDATA/SFR).

import {
  CFG_KEYS,
  ChipFamily,
  MixerParam,
  TX_AUD_F_LR_SWAP,
  TX_AUD_F_MUTE,
  TX_BLANK_OPT_GCP_AVMUTE,
  TX_BLANK_OPT_MUTE_AUD,
  TX_BLANK_OPT_P21_BTN,
  TxParam,
  bytesToHex,
  getPartialPrivacyWarning,
  getPrivacyScope,
  matchingCapPatternForRgb,
  parseEdid,
  prepareRuntimeEdid,
  toHex,
} from './proto.js';
import {
  buildCustomEdid,
  getEdidPresetBytes,
  patchEdidMonitorName,
} from './edid.js';
import {
  computePresetDiff,
  findUseCasePreset,
  formatPresetPreview,
  resolvePresetForCaps,
} from './presets.js';
import {
  Ms213xDevice,
  WEBHID_FILTERS,
  isWebHidSupported,
  requestMs213xDevice,
} from './webhid.js';
import {
  decodeImageFileToOsd4bpp,
  formatDeviceLine,
  logLine,
  triggerDownload,
} from './ui_common.js';
export {
  decodeImageFileToOsd4bpp,
  formatTelemetryLine,
  handleConnect,
  handleEdidFile,
  handlePresetApply,
  handleTxBlank,
  init,
  state,
  updatePresetPreview,
};

const $ = (id) => document.getElementById(id);

const state = {
  device: null,
  busy: false,
  autoTimer: null,
  refreshing: false,
  liveCfg: null,
  txCtrl: null,
  lastEdidRaw: null,
  uploadedEdidBytes: null,
  stagedEdidBytes: null,
  stagedOsdFile: null,
};

function parseHexOrDec(str, maxVal) {
  const trimmed = String(str || '').trim();
  if (!trimmed) throw new Error('Missing numeric value');
  let val;
  if (/^0x[0-9a-f]+$/i.test(trimmed)) {
    val = parseInt(trimmed.slice(2), 16);
  } else if (/^[0-9]+$/.test(trimmed)) {
    val = parseInt(trimmed, 10);
  } else if (/^[0-9a-f]+$/i.test(trimmed)) {
    val = parseInt(trimmed, 16);
  } else {
    throw new Error(`Invalid numeric value: ${str}`);
  }
  if (!Number.isInteger(val) || val < 0 || val > maxVal) {
    throw new Error(`Value out of range (0..0x${toHex(maxVal, 2)}): ${str}`);
  }
  return val;
}

function formatTelemetryLine(snap) {
  const m = snap.mirror;
  const ext = snap.ext;
  const lock = m.signalPresent ? 'LOCK' : 'NO-SIGNAL';
  const mode = m.hdmiFlag ? 'HDMI' : 'DVI';
  const hz = (m.inVfreqX100 / 100).toFixed(2);
  const scan = m.interlaced ? 'i' : 'p';
  const timing = m.signalPresent ? `${m.inHactive}x${m.inVactive}${scan}@${hz}Hz` : 'none';
  const color = `${m.colorSpaceName} ${m.colorDepthBpc}bpc ${m.quantizationName}`;
  const hdr = m.hdrValid ? ` HDR:${m.hdrEotfName}` : '';
  const hdrLum = m.hdrValid && ext && ext.hdrMaxCll ? `(${ext.hdrMaxCll}/${ext.hdrMaxFall}nit)` : '';
  const dv = m.signalPresent && ext && ext.dvCapable && ext.dvActive
    ? ` DV:${ext.dvLowLatency ? 'lldv' : 'standard'}`
    : '';
  const audRate = ext && ext.measuredAcrRateHz
    ? `${Math.round(ext.measuredAcrRateHz / 1000)}kHz`
    : (m.iec958RateHz ? `${(m.iec958RateHz / 1000).toFixed(1)}kHz` : 'none');
  const audCh = ext && ext.aifChannels ? `${ext.aifChannels}ch` : '';
  const vsync = `vsync=${m.vsyncFpsLast}fps (#${m.vsyncCnt})`;
  const cnts = ext
    ? ` acq=${ext.lockAcqCnt} loss=${ext.lockLossCnt}/${ext.sigLossCnt}`
    : '';
  return `${lock} ${mode} ${timing} ${color}${hdr}${hdrLum}${dv} aud=${audRate}${audCh ? '/' + audCh : ''} ${vsync}${cnts}`;
}

function formatEdidSummary(summary) {
  const parts = [
    `${summary.manufacturer} 0x${toHex(summary.productCode, 4)}`,
    `v${summary.version}`,
    `${summary.sizeBytes}B`,
  ];
  if (summary.monitorName) parts.push(`"${summary.monitorName}"`);
  if (summary.preferredTiming) {
    const d = summary.preferredTiming;
    parts.push(`${d.hActive}x${d.vActive}${d.interlaced ? 'i' : 'p'}@${d.refreshHz.toFixed(1)}Hz`);
  }
  if (summary.cta861 && summary.cta861.maxTmdsMhz) {
    parts.push(`TMDS<=${summary.cta861.maxTmdsMhz}MHz`);
  }
  parts.push(summary.checksumsValid ? 'csum OK' : 'csum BAD');
  return parts.join(', ');
}

function formatDb(val) {
  if (val === null || val === undefined) return 'mute';
  return `${val >= 0 ? '+' : ''}${val.toFixed(1)}dB`;
}

function updateUI() {
  const dev = state.device;
  const supported = isWebHidSupported();
  $('btn-connect').disabled = !supported || state.busy;

  if (!supported) {
    $('device-status').textContent = 'Browser HID is not available here (requires HTTPS or localhost).';
  } else if (!dev) {
    $('device-status').textContent = 'Not connected';
  } else {
    $('device-status').textContent = formatDeviceLine(dev, { includeSource: true });
  }

  const hasDev = Boolean(dev && dev.info.family !== ChipFamily.V1);
  const openCfg = dev && dev.info.openCfg ? dev.info.openCfg : null;
  const openCfg2 = dev && dev.info.openCfg2 ? dev.info.openCfg2 : null;
  const writableOpen = Boolean(openCfg && !dev.isRecoveryMode() && openCfg.cfgSource !== 'recovery');

  const fwWarn = $('fw-warning');
  if (fwWarn) {
    fwWarn.textContent = '';
    let warnMsg = '';
    if (dev && dev.info.family === ChipFamily.V1) {
      warnMsg = 'MS2109/V1 devices are not supported by libre213x.';
    } else if (dev && !openCfg) {
      warnMsg = 'Stock firmware detected. Flash libre213x first for live settings (only Read Active EDID and Raw XDATA / SFR work on stock).';
    } else if (dev && (dev.isRecoveryMode() || openCfg.cfgSource === 'recovery')) {
      warnMsg = 'Device is in 345f:0001 recovery mode. Reboot to normal mode to change live settings.';
    }
    if (warnMsg) {
      const b = document.createElement('b');
      b.textContent = 'Warning: ';
      fwWarn.appendChild(b);
      fwWarn.appendChild(document.createTextNode(warnMsg));
      fwWarn.hidden = false;
    } else {
      fwWarn.hidden = true;
    }
  }

  $('btn-refresh-status').disabled = !hasDev || !openCfg || state.busy;
  $('auto-refresh').disabled = !hasDev || !openCfg;

  // Quick Presets section
  const secPresets = $('sec-presets');
  if (secPresets) {
    secPresets.disabled = !writableOpen || state.busy;
    const presetSel = $('cfg-preset');
    const presetId = presetSel ? presetSel.value : '';
    const preset = findUseCasePreset(presetId);
    const resolved = preset ? resolvePresetForCaps(preset, openCfg ? openCfg.caps : null) : null;
    const edidCb = $('cfg-preset-edid');
    if (edidCb) {
      edidCb.disabled = !writableOpen || state.busy || !(resolved && resolved.edidPreset);
    }
    const btnPreset = $('btn-preset-apply');
    if (btnPreset) {
      btnPreset.disabled = !writableOpen || state.busy || !preset;
    }
  }

  // Config section
  const secCfg = $('sec-config');
  secCfg.disabled = !writableOpen || state.busy;
  if (openCfg) {
    $('cfg-spdif_out_mode').disabled = !openCfg.caps.spdifOut || !writableOpen || state.busy;
    $('cfg-edid_mode').disabled = !openCfg.caps.hdmiTx || !writableOpen || state.busy;
    $('cfg-aspect_mode').disabled = !openCfg.caps.aspectMode || !writableOpen || state.busy;
    $('cfg-rgb_limit').disabled = !writableOpen || state.busy;
    $('btn-nvs-save').disabled = !openCfg.caps.flashSave || !writableOpen || state.busy;
    $('btn-nvs-reset').disabled = !openCfg.caps.flashSave || !writableOpen || state.busy;
  }

  // Mixer section
  const hasMixer = Boolean(openCfg && openCfg2 && openCfg.caps.extCodec && openCfg2.caps2.audioMixer);
  const secMixer = $('sec-mixer');
  secMixer.hidden = !hasMixer;
  secMixer.disabled = !hasMixer || !writableOpen || state.busy;
  if (hasMixer) {
    const monSel = $('mix-monitor');
    const allowUac = Boolean(openCfg2.caps2.uacOut);
    for (const opt of monSel.options) {
      const v = Number(opt.value);
      opt.disabled = v >= 2 && !allowUac;
    }
  }

  // Privacy & HDMI Loop-Out section
  const hasTxCtrl = Boolean(openCfg && openCfg2 && openCfg2.caps2.txCtrl);
  const hasHdmiTx = Boolean(openCfg && openCfg.caps.hdmiTx);
  const isSSeries = Boolean(openCfg && openCfg.caps.sSeries);
  const secTx = $('sec-tx');
  if (secTx) {
    secTx.hidden = !hasTxCtrl;
    secTx.disabled = !hasTxCtrl || !writableOpen || state.busy;
    const subHdmi = $('sub-tx-hdmi');
    if (subHdmi) subHdmi.hidden = !hasHdmiTx;
    const colorWrap = $('tx-blank-color-wrap');
    if (colorWrap) colorWrap.hidden = !hasHdmiTx;
    const scopeSel = $('tx-scope');
    if (scopeSel) {
      for (const opt of scopeSel.options) {
        opt.disabled = opt.value === 'loopout' && !hasHdmiTx;
      }
      if (!hasHdmiTx && scopeSel.value === 'loopout') {
        scopeSel.value = 'both';
      }
    }
    const audSrcSel = $('tx-aud-src');
    if (audSrcSel) audSrcSel.disabled = !hasHdmiTx || !isSSeries || !writableOpen || state.busy;
    const p21BtnEl = $('tx-p21-btn');
    if (p21BtnEl) {
      p21BtnEl.disabled = !hasTxCtrl || !isSSeries || !writableOpen || state.busy;
      if (openCfg && !isSSeries) p21BtnEl.checked = false;
    }
    const vsifSel = $('tx-vsif-mode');
    if (vsifSel) {
      vsifSel.disabled = !hasHdmiTx || !writableOpen || state.busy;
      for (const opt of vsifSel.options) {
        opt.disabled = false;
      }
    }
  }
  updatePrivacyBanners(hasTxCtrl ? state.txCtrl : null, hasHdmiTx);

  // EDID section
  const secEdid = $('sec-edid');
  secEdid.hidden = !hasDev;
  secEdid.disabled = !hasDev || state.busy;
  $('btn-edid-download').disabled = !(state.stagedEdidBytes || state.lastEdidRaw) || state.busy;
  $('btn-edid-upload').disabled = !writableOpen || !state.stagedEdidBytes || state.busy;
  $('btn-edid-restore').disabled = !writableOpen || state.busy;
  $('btn-edid-hpd').disabled = !writableOpen || state.busy;

  // Testgen & Live OSD section
  const hasTg = Boolean(openCfg2 && openCfg2.caps2.testgen);
  const hasOsd = Boolean(openCfg2 && openCfg2.caps2.liveOsd);
  const secTg = $('sec-testgen');
  secTg.hidden = !hasTg && !hasOsd;
  secTg.disabled = (!hasTg && !hasOsd) || !writableOpen || state.busy;
  $('sub-testgen').hidden = !hasTg;
  $('sub-osd').hidden = !hasOsd;
  $('btn-osd-upload').disabled = !hasOsd || !writableOpen || !state.stagedOsdFile || state.busy;

  // Raw XDATA/SFR
  $('btn-xdata-read').disabled = !hasDev || state.busy;
  $('btn-xdata-write').disabled = !hasDev || state.busy;
  $('btn-sfr-read').disabled = !hasDev || state.busy;
  $('btn-sfr-write').disabled = !hasDev || state.busy;
}

function populateCfgForm(body) {
  state.liveCfg = body;
  for (const key of CFG_KEYS) {
    const el = $(`cfg-${key.name}`);
    if (el) el.value = String(body[key.name]);
  }
}

function populateMixerForm(mix) {
  $('mix-capture').value = String(mix.capture);
  $('mix-monitor').value = String(mix.monitor);
  $('mix-balance').value = String(mix.balance);
  $('mix-mic-gain').value = String(mix.micGain);
  $('mix-mic-mute').checked = mix.micMute;
  $('mix-adc-vol').value = String(mix.adcVol);
  $('mix-hp-vol').value = String(mix.hpVol);
  $('mix-hp-mute').checked = mix.hpMute;
  const flags = [
    mix.micPlugged ? 'mic_plugged' : 'mic_unplugged',
    mix.codecInited ? 'codec_inited' : 'codec_off',
    mix.uacOutActive ? 'uac_out_active' : 'uac_out_idle',
  ].join(', ');
  $('mixer-status').textContent =
    `bal=${mix.balanceLabel}, mic=${mix.micGainDb.toFixed(2)}dB, adc=${formatDb(mix.adcVolDb)}, hp=${formatDb(mix.hpVolDb)} [${flags}]`;
}

function rgbToHex(rgb) {
  return `#${toHex(rgb[0], 2)}${toHex(rgb[1], 2)}${toHex(rgb[2], 2)}`;
}

function hexToRgb(hex) {
  const m = /^#?([0-9a-f]{6})$/i.exec(String(hex || '').trim());
  if (!m) return [0, 0, 0];
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 0xFF, (n >> 8) & 0xFF, n & 0xFF];
}

function formatTxVolDb(vol) {
  return vol === 0 ? 'bypass' : `-${(vol * 0.5).toFixed(1)}dB`;
}

function updatePrivacyBanners(tx, hasHdmiTx) {
  const warn = getPartialPrivacyWarning(tx, hasHdmiTx);
  for (const id of ['privacy-warning-top', 'tx-privacy-warning']) {
    const el = $(id);
    if (!el) continue;
    if (warn) {
      el.textContent = warn;
      el.hidden = false;
    } else {
      el.textContent = '';
      el.hidden = true;
    }
  }
}

function populateTxForm(tx) {
  state.txCtrl = tx;
  const hasHdmiTx = Boolean(state.device && state.device.info.openCfg && state.device.info.openCfg.caps.hdmiTx);
  const scope = getPrivacyScope(tx, hasHdmiTx);
  const scopeSel = $('tx-scope');
  if (scopeSel && scope !== 'off') {
    scopeSel.value = scope;
  }
  const colorEl = $('tx-blank-color');
  if (colorEl) colorEl.value = rgbToHex(tx.blankRgb);
  const patEl = $('tx-cap-pattern');
  if (patEl) patEl.value = String(tx.capPattern);
  const muteAudEl = $('tx-blank-mute-aud');
  if (muteAudEl) muteAudEl.checked = tx.blankMuteAud;
  const gcpEl = $('tx-blank-gcp-avmute');
  if (gcpEl) gcpEl.checked = tx.blankGcpAvmute;
  const btnEl = $('tx-p21-btn');
  if (btnEl) btnEl.checked = tx.p21BtnEn;

  const outEl = $('tx-out-mode');
  if (outEl) outEl.value = String(tx.outMode);
  const hdrEl = $('tx-hdr-mode');
  if (hdrEl) hdrEl.value = String(tx.hdrMode);
  const vsifEl = $('tx-vsif-mode');
  if (vsifEl) vsifEl.value = String(tx.vsifMode);
  const avmEl = $('tx-avmute');
  if (avmEl) avmEl.checked = tx.avmuteEn;
  const autoAvmEl = $('tx-auto-avmute');
  if (autoAvmEl) autoAvmEl.checked = tx.autoAvmute;
  const audSrcEl = $('tx-aud-src');
  if (audSrcEl) audSrcEl.value = String(tx.audSrc);
  const audVolEl = $('tx-aud-vol');
  if (audVolEl) audVolEl.value = String(tx.audVol);
  const audVolDbEl = $('tx-aud-vol-db');
  if (audVolDbEl) audVolDbEl.textContent = formatTxVolDb(tx.audVol);
  const audMuteEl = $('tx-aud-mute');
  if (audMuteEl) audMuteEl.checked = tx.txAudMute;
  const audSwapEl = $('tx-aud-swap');
  if (audSwapEl) audSwapEl.checked = tx.audLrSwap;

  const statusEl = $('tx-status');
  if (statusEl) {
    const parts = [`scope=${scope}`];
    if (hasHdmiTx) {
      parts.push(`loopout=${tx.txBlankEn ? 'BLANK(' + rgbToHex(tx.blankRgb) + ')' : 'LIVE'}`);
      parts.push(`HPD=${tx.txHpd ? 'high' : 'low'}`);
      parts.push(`active=${tx.txActive ? 'yes' : 'no'}`);
      parts.push(tx.txIsDvi ? 'DVI' : 'HDMI');
    }
    parts.push(`capture=${tx.capBlankEn ? 'BLANK(' + tx.capPatternName + ')' : 'LIVE'}`);
    if (tx.avmuteEn) parts.push('AVMUTE=ON');
    if (tx.freezeFrame) parts.push('FREEZE=ON');
    statusEl.textContent = parts.join(', ');
  }
  updatePrivacyBanners(tx, hasHdmiTx);
}

async function refreshTelemetry(quiet = false) {
  const dev = state.device;
  if (!dev || !dev.info.openCfg) return;
  try {
    const snap = await dev.readTelemetry();
    if (state.device !== dev) return;
    $('live-status').textContent = formatTelemetryLine(snap);
  } catch (err) {
    if (state.device !== dev) return;
    $('live-status').textContent = err.message;
    if (!quiet) logLine(`Telemetry read failed: ${err.message}`);
  }
  if (dev.info.openCfg2 && dev.info.openCfg2.caps2.txCtrl) {
    try {
      const tx = await dev.readTxCtrl();
      if (state.device === dev) populateTxForm(tx);
    } catch {
      // Keep last known TX state on transient poll failure
    }
  }
}

async function refreshAllSections() {
  const dev = state.device;
  if (!dev) return;
  const openCfg = dev.info.openCfg;
  const openCfg2 = dev.info.openCfg2;

  if (openCfg) {
    await refreshTelemetry(true);
    try {
      const body = await dev.readLiveCfg();
      populateCfgForm(body);
    } catch (err) {
      logLine(`Config read failed: ${err.message}`);
    }
    if (openCfg.caps.flashSave) {
      try {
        const nvs = await dev.readNvsStatus();
        $('nvs-status').textContent = nvs.hasSaved
          ? `NVS: saved (sec=${nvs.activeSector}, slot=${nvs.activeSlot}, seq=${nvs.seqLo})`
          : `NVS: empty (flash_ok=${nvs.flashOk})`;
      } catch (err) {
        $('nvs-status').textContent = `NVS: ${err.message}`;
      }
    } else {
      $('nvs-status').textContent = '';
    }
  } else {
    $('live-status').textContent = 'stock firmware (0xA0 unavailable)';
  }

  if (openCfg && openCfg2 && openCfg.caps.extCodec && openCfg2.caps2.audioMixer) {
    try {
      const mix = await dev.readMixer();
      populateMixerForm(mix);
    } catch (err) {
      logLine(`Mixer read failed: ${err.message}`);
    }
  }

  if (openCfg && openCfg2 && openCfg2.caps2.txCtrl) {
    try {
      const tx = await dev.readTxCtrl();
      populateTxForm(tx);
    } catch (err) {
      logLine(`TX/Privacy read failed: ${err.message}`);
    }
  } else {
    state.txCtrl = null;
    updatePrivacyBanners(null, false);
  }

  if (openCfg2 && openCfg2.caps2.testgen) {
    try {
      const tg = await dev.getTestgen();
      $('tg-mode').value = String(tg.mode);
      $('tg-force').checked = tg.force;
      $('tg-status').textContent = `active=${tg.active} mode=${tg.modeName}`;
    } catch (err) {
      logLine(`Pattern read failed: ${err.message}`);
    }
  }

  if (openCfg2 && openCfg2.caps2.liveOsd) {
    try {
      const osd = await dev.getLiveOsdStatus();
      $('osd-status').textContent = `valid=${osd.valid} force=${osd.force} sdram=${osd.sdramReady}`;
    } catch (err) {
      logLine(`OSD status read failed: ${err.message}`);
    }
  }
}

async function withBusy(fn) {
  if (state.busy) return;
  state.busy = true;
  updateUI();
  try {
    await fn();
  } finally {
    state.busy = false;
    updateUI();
  }
}

function stopAutoRefresh() {
  if (state.autoTimer !== null) {
    clearInterval(state.autoTimer);
    state.autoTimer = null;
  }
  const cb = $('auto-refresh');
  if (cb) cb.checked = false;
}

async function handleConnect() {
  await withBusy(async () => {
    const hidDev = await requestMs213xDevice(WEBHID_FILTERS);
    if (!hidDev) {
      logLine('Device selection cancelled.');
      return;
    }
    stopAutoRefresh();
    if (state.device) {
      await state.device.close().catch(() => {});
      state.device = null;
    }
    logLine(`Opening ${toHex(hidDev.vendorId, 4)}:${toHex(hidDev.productId, 4)}...`);
    const dev = await Ms213xDevice.openAndProbe(hidDev);
    state.device = dev;
    state.txCtrl = null;
    state.lastEdidRaw = null;
    state.uploadedEdidBytes = null;
    $('edid-summary').textContent = '-';
    rebuildStagedEdid();
    logLine(`Connected: ${formatDeviceLine(dev, { includeSource: true })} [framing=${dev.info.framing}]`);
    await refreshAllSections();
    updatePresetPreview({ syncEdidCheckbox: true });
  });
}

function updatePresetPreview({ syncEdidCheckbox = false } = {}) {
  const sel = $('cfg-preset');
  const summaryEl = $('cfg-preset-summary');
  const edidCb = $('cfg-preset-edid');
  if (!sel || !summaryEl) return;
  const preset = findUseCasePreset(sel.value);
  if (!preset) {
    if (edidCb && syncEdidCheckbox) edidCb.checked = false;
    summaryEl.textContent = 'Select a use-case preset to apply live RAM settings in one click.';
    updateUI();
    return;
  }
  const caps = state.device && state.device.info.openCfg ? state.device.info.openCfg.caps : null;
  const resolved = resolvePresetForCaps(preset, caps);
  if (edidCb && syncEdidCheckbox) {
    edidCb.checked = Boolean(resolved.edidPreset);
  }
  summaryEl.textContent = formatPresetPreview(preset, caps);
  updateUI();
}

async function handlePresetApply() {
  const dev = state.device;
  if (!dev || !dev.info.openCfg) return;
  const sel = $('cfg-preset');
  if (!sel || !sel.value) return;
  await withBusy(async () => {
    const caps = dev.info.openCfg.caps;
    const resolved = resolvePresetForCaps(sel.value, caps);
    const edidCb = $('cfg-preset-edid');
    const includeEdid = Boolean(resolved.edidPreset && edidCb && edidCb.checked);
    const currentEdidSource = $('edid-source') ? $('edid-source').value : 'active';
    const diff = computePresetDiff(state.liveCfg, resolved, {
      currentEdidSource,
      includeEdid,
    });

    let updatedKeys = 0;
    for (const entry of resolved.cfgEntries) {
      if (state.liveCfg && state.liveCfg[entry.key.name] === entry.value) continue;
      await dev.setCfgKey(entry.key.id, entry.value);
      updatedKeys++;
    }
    const fresh = await dev.readLiveCfg();
    populateCfgForm(fresh);

    let edidNote = '';
    if (includeEdid) {
      const presetBytes = getEdidPresetBytes(resolved.edidPreset);
      const holdMs = parseInt($('edid-hold-ms').value, 10);
      const res = await dev.uploadRuntimeEdid(presetBytes, holdMs);
      state.lastEdidRaw = presetBytes.slice();
      state.uploadedEdidBytes = null;
      if ($('edid-file')) $('edid-file').value = '';
      if ($('edid-source')) $('edid-source').value = resolved.edidPreset;
      if ($('edid-name')) $('edid-name').value = res.summary.monitorName || '';
      $('edid-summary').textContent = formatEdidSummary(res.summary);
      edidNote = `, EDID=${resolved.edidPreset} (hold=${res.holdTicks * 10}ms)`;
    }

    rebuildStagedEdid();
    const summaryEl = $('cfg-preset-summary');
    if (summaryEl) {
      summaryEl.textContent =
        `Applied ${resolved.preset.label} (RAM only, click Save NVS to persist): ${diff.summaryText}`;
    }
    logLine(`Applied preset "${resolved.preset.id}" (${updatedKeys} key(s) updated${edidNote}): ${diff.summaryText}`);
  });
}

async function handleCfgApply() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const openCfg = dev.info.openCfg;
    let changed = 0;
    for (const key of CFG_KEYS) {
      if (key.capRequired && !openCfg.caps[key.capRequired]) continue;
      const el = $(`cfg-${key.name}`);
      if (!el) continue;
      const val = parseInt(el.value, 10);
      if (state.liveCfg && state.liveCfg[key.name] === val) continue;
      await dev.setCfgKey(key.id, val);
      changed++;
    }
    const fresh = await dev.readLiveCfg();
    populateCfgForm(fresh);
    logLine(`Applied config (${changed} updated).`);
  });
}

async function handleCfgResetRam() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    await dev.resetRamCfg();
    const fresh = await dev.readLiveCfg();
    populateCfgForm(fresh);
    logLine('RAM config reset to defaults.');
  });
}

async function handleNvsSave() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const st = await dev.saveCfgNvs();
    $('nvs-status').textContent = `NVS: saved (sec=${st.activeSector}, slot=${st.activeSlot}, seq=${st.seqLo})`;
    logLine(`Saved NVS (sector=${st.activeSector}, slot=${st.activeSlot}, seq=${st.seqLo}).`);
  });
}

async function handleNvsReset() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const st = await dev.resetSavedNvs();
    const fresh = await dev.readLiveCfg();
    populateCfgForm(fresh);
    if (dev.info.openCfg2 && dev.info.openCfg2.caps2.txCtrl) {
      populateTxForm(await dev.readTxCtrl());
    }
    $('nvs-status').textContent = `NVS: empty (flash_ok=${st.flashOk})`;
    logLine('Reset NVS to defaults.');
  });
}

async function handleTxBlank(enable) {
  const dev = state.device;
  if (!dev || !dev.info.openCfg) return;
  await withBusy(async () => {
    const hasHdmiTx = Boolean(dev.info.openCfg.caps.hdmiTx);
    const isSSeries = Boolean(dev.info.openCfg.caps.sSeries);
    const scope = $('tx-scope') ? $('tx-scope').value : 'both';
    const capPat = $('tx-cap-pattern') ? parseInt($('tx-cap-pattern').value, 10) : 0x04;
    const muteAud = Boolean($('tx-blank-mute-aud') && $('tx-blank-mute-aud').checked);
    const gcpAvmute = Boolean($('tx-blank-gcp-avmute') && $('tx-blank-gcp-avmute').checked);
    const p21Btn = isSSeries && Boolean($('tx-p21-btn') && $('tx-p21-btn').checked);
    const rgb = $('tx-blank-color') ? hexToRgb($('tx-blank-color').value) : [0xFF, 0xFF, 0xFF];

    await dev.setTxParam(TxParam.CAP_PATTERN, capPat);
    let bo = 0;
    if (muteAud) bo |= TX_BLANK_OPT_MUTE_AUD;
    if (gcpAvmute) bo |= TX_BLANK_OPT_GCP_AVMUTE;
    if (p21Btn) bo |= TX_BLANK_OPT_P21_BTN;
    await dev.setTxParam(TxParam.BLANK_OPTS, bo);

    let txBlankEn = false;
    let capBlankEn = false;
    if (enable) {
      if (scope === 'both') {
        txBlankEn = hasHdmiTx;
        capBlankEn = true;
      } else if (scope === 'loopout') {
        txBlankEn = true;
        capBlankEn = false;
      } else if (scope === 'capture') {
        txBlankEn = false;
        capBlankEn = true;
      }
    }
    const fresh = await dev.setTxBlank({
      txBlankEn,
      capBlankEn,
      rgb: hasHdmiTx ? rgb : null,
      muteAudio: muteAud,
      gcpAvmute,
    });
    populateTxForm(fresh);
    const warn = getPartialPrivacyWarning(fresh, hasHdmiTx);
    if (warn) logLine(warn);
    logLine(enable ? `Privacy blank enabled (scope=${getPrivacyScope(fresh, hasHdmiTx)}).` : 'Privacy blank disabled (all outputs live).');
  });
}

async function handleTxApply() {
  const dev = state.device;
  if (!dev || !dev.info.openCfg) return;
  await withBusy(async () => {
    const hasHdmiTx = Boolean(dev.info.openCfg.caps.hdmiTx);
    const isSSeries = Boolean(dev.info.openCfg.caps.sSeries);
    const capPat = parseInt($('tx-cap-pattern').value, 10);
    await dev.setTxParam(TxParam.CAP_PATTERN, capPat);

    let bo = 0;
    if ($('tx-blank-mute-aud').checked) bo |= TX_BLANK_OPT_MUTE_AUD;
    if ($('tx-blank-gcp-avmute').checked) bo |= TX_BLANK_OPT_GCP_AVMUTE;
    if (isSSeries && $('tx-p21-btn').checked) bo |= TX_BLANK_OPT_P21_BTN;
    await dev.setTxParam(TxParam.BLANK_OPTS, bo);

    if (hasHdmiTx) {
      await dev.setTxParam(TxParam.OUT_MODE, parseInt($('tx-out-mode').value, 10));
      await dev.setTxParam(TxParam.HDR_MODE, parseInt($('tx-hdr-mode').value, 10));
      await dev.setTxParam(TxParam.VSIF_MODE, parseInt($('tx-vsif-mode').value, 10));
      await dev.setTxParam(TxParam.AVMUTE, $('tx-avmute').checked ? 1 : 0);
      await dev.setTxParam(TxParam.AUTO_AVMUTE, $('tx-auto-avmute').checked ? 1 : 0);
      if (isSSeries) {
        await dev.setTxParam(TxParam.AUD_SRC, parseInt($('tx-aud-src').value, 10));
      }
      await dev.setTxParam(TxParam.AUD_VOL, parseInt($('tx-aud-vol').value, 10));
      let af = 0;
      if ($('tx-aud-mute').checked) af |= TX_AUD_F_MUTE;
      if ($('tx-aud-swap').checked) af |= TX_AUD_F_LR_SWAP;
      await dev.setTxParam(TxParam.AUD_FLAGS, af);
    }

    const fresh = await dev.readTxCtrl();
    populateTxForm(fresh);
    logLine('TX / privacy settings applied (volatile RAM, click Save NVS to persist non-transient preferences).');
  });
}

async function handleTxReset() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const fresh = await dev.resetTxCtrl();
    populateTxForm(fresh);
    logLine('TX / privacy settings reset to defaults.');
  });
}

async function handleMixerApply() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const pairs = [
      [MixerParam.CAPTURE, parseInt($('mix-capture').value, 10)],
      [MixerParam.MONITOR, parseInt($('mix-monitor').value, 10)],
      [MixerParam.BALANCE, parseInt($('mix-balance').value, 10)],
      [MixerParam.MIC_GAIN, parseInt($('mix-mic-gain').value, 10)],
      [MixerParam.MIC_MUTE, $('mix-mic-mute').checked ? 1 : 0],
      [MixerParam.ADC_VOL, parseInt($('mix-adc-vol').value, 10)],
      [MixerParam.HP_VOL, parseInt($('mix-hp-vol').value, 10)],
      [MixerParam.HP_MUTE, $('mix-hp-mute').checked ? 1 : 0],
    ];
    for (const [paramId, val] of pairs) {
      await dev.setMixerParam(paramId, val);
    }
    const fresh = await dev.readMixer();
    populateMixerForm(fresh);
    logLine('Audio mixer updated.');
  });
}

async function handleMixerReset() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    await dev.resetMixer();
    const fresh = await dev.readMixer();
    populateMixerForm(fresh);
    logLine('Audio mixer reset to defaults.');
  });
}

function rebuildStagedEdid() {
  const sourceEl = $('edid-source');
  const nameEl = $('edid-name');
  const customBox = $('edid-custom-box');
  const statusEl = $('edid-staged-status');
  if (!sourceEl || !nameEl) return;

  const source = sourceEl.value;
  const name = nameEl.value.trim();
  if (customBox) customBox.hidden = source !== 'custom';

  try {
    let staged = null;
    if (source === 'active') {
      const base = state.uploadedEdidBytes || state.lastEdidRaw;
      if (!base) {
        state.stagedEdidBytes = null;
        if (statusEl) statusEl.textContent = '';
        updateUI();
        return;
      }
      const curName = (parseEdid(base).monitorName || '').trim();
      staged = (name.length > 0 && name !== curName)
        ? patchEdidMonitorName(base, name)
        : base.slice();
    } else if (source === 'custom') {
      const preferredMode = $('edid-preferred').value;
      const audioChannels = parseInt($('edid-audio').value, 10);
      const ycbcr = $('edid-color').value === 'ycbcr';
      const modes = Array.from(document.querySelectorAll('.edid-mode:checked')).map((el) => el.value);
      staged = buildCustomEdid({
        monitorName: name || 'libre213x',
        preferredMode,
        modes,
        audioChannels,
        ycbcr,
      });
    } else {
      const presetBytes = getEdidPresetBytes(source);
      if (!presetBytes) throw new Error(`Unknown EDID preset: ${source}`);
      staged = name.length > 0 ? patchEdidMonitorName(presetBytes, name) : presetBytes;
    }
    const summary = parseEdid(staged);
    state.stagedEdidBytes = staged;
    if (statusEl) statusEl.textContent = `Ready: ${formatEdidSummary(summary)}`;
  } catch (err) {
    state.stagedEdidBytes = null;
    if (statusEl) statusEl.textContent = `EDID error: ${err.message}`;
  }
  updateUI();
}

async function handleEdidRead() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const res = await dev.readActiveEdid();
    if (!res.found) {
      state.lastEdidRaw = null;
      $('edid-summary').textContent = res.reason;
      logLine(`EDID read unavailable: ${res.reason}`);
      rebuildStagedEdid();
      return;
    }
    state.lastEdidRaw = res.raw;
    state.uploadedEdidBytes = null;
    if ($('edid-file')) $('edid-file').value = '';
    if ($('edid-source')) $('edid-source').value = 'active';
    if ($('edid-name')) $('edid-name').value = res.summary.monitorName || '';
    const text = formatEdidSummary(res.summary);
    $('edid-summary').textContent = text;
    logLine(`Active EDID (${res.source} @ 0x${toHex(res.xdataOffset, 4)}): ${text}`);
    rebuildStagedEdid();
  });
}

async function handleEdidUpload() {
  const dev = state.device;
  if (!dev || !state.stagedEdidBytes) return;
  await withBusy(async () => {
    const holdMs = parseInt($('edid-hold-ms').value, 10);
    const res = await dev.uploadRuntimeEdid(state.stagedEdidBytes, holdMs);
    state.lastEdidRaw = state.stagedEdidBytes.slice();
    const text = formatEdidSummary(res.summary);
    $('edid-summary').textContent = text;
    logLine(`Committed runtime EDID (${res.bytesStaged} B, hold=${res.holdTicks * 10}ms): ${text}`);
  });
}

async function handleEdidRestore() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const holdMs = parseInt($('edid-hold-ms').value, 10);
    const res = await dev.restoreRuntimeEdid(holdMs);
    logLine(`Restored default EDID (HPD hold=${res.holdTicks * 10}ms).`);
  });
}

async function handleEdidHpd() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const holdMs = parseInt($('edid-hold-ms').value, 10);
    const res = await dev.pulseHpd(holdMs);
    logLine(`Pulsed HDMI RX HPD (hold=${res.holdTicks * 10}ms).`);
  });
}

async function handleTestgenSet() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const mode = parseInt($('tg-mode').value, 10);
    const force = $('tg-force').checked;
    const res = await dev.setTestgen(mode, force);
    $('tg-status').textContent = `active=${res.active} mode=${res.modeName}`;
    logLine(`Pattern set: mode=${res.modeName}, force=${res.force}, active=${res.active}`);
  });
}

async function handleOsdUpload() {
  const dev = state.device;
  if (!dev || !state.stagedOsdFile) return;
  await withBusy(async () => {
    const fit = $('osd-fit').value;
    const dither = $('osd-dither').checked;
    const force = $('osd-force').checked;
    const { raw4bpp, desc } = await decodeImageFileToOsd4bpp(state.stagedOsdFile, { fit, dither });
    const res = await dev.uploadLiveOsd(raw4bpp, { force });
    $('osd-status').textContent = `valid=${res.valid} force=${res.force} (${res.method})`;
    logLine(`Uploaded live OSD (${desc}, ${res.bytesUploaded} B via ${res.method}, force=${res.force}).`);
  });
}

async function handleOsdClear() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const res = await dev.clearLiveOsd();
    $('osd-status').textContent = `valid=${res.valid} force=${res.force}`;
    logLine('Cleared live OSD.');
  });
}

async function handleRawXdataRead() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const addr = parseHexOrDec($('raw-xdata-addr').value, 0xFFFF);
    const len = parseInt($('raw-xdata-len').value, 10);
    if (!Number.isInteger(len) || len < 1 || len > 64) {
      throw new Error('Length must be 1..64');
    }
    const data = addr < 0x0100
      ? await dev.readIdata(addr, len)
      : await dev.readData(addr, len);
    logLine(`READ ${addr < 0x0100 ? 'IDATA' : 'XDATA'} 0x${toHex(addr, 4)}[${len}]: ${bytesToHex(data)}`);
  });
}

async function handleRawXdataWrite() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const addr = parseHexOrDec($('raw-xdata-addr').value, 0xFFFF);
    const val = parseHexOrDec($('raw-xdata-val').value, 0xFF);
    await dev.writeData(addr, val);
    logLine(`WRITE XDATA 0x${toHex(addr, 4)} = 0x${toHex(val, 2)}`);
  });
}

async function handleRawSfrRead() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const sfr = parseHexOrDec($('raw-sfr-addr').value, 0xFF);
    const val = await dev.readSfr(sfr);
    logLine(`READ SFR 0x${toHex(sfr, 2)} = 0x${toHex(val, 2)}`);
  });
}

async function handleRawSfrWrite() {
  const dev = state.device;
  if (!dev) return;
  await withBusy(async () => {
    const sfr = parseHexOrDec($('raw-sfr-addr').value, 0xFF);
    const val = parseHexOrDec($('raw-sfr-val').value, 0xFF);
    await dev.writeSfr(sfr, val);
    logLine(`WRITE SFR 0x${toHex(sfr, 2)} = 0x${toHex(val, 2)}`);
  });
}

function safeBind(id, ev, fn) {
  const el = $(id);
  if (!el) return;
  el.addEventListener(ev, async (e) => {
    try {
      await fn(e);
    } catch (err) {
      logLine(`Error: ${err.message}`);
    }
  });
}

async function handleEdidFile(file) {
  if (!file) {
    state.uploadedEdidBytes = null;
    rebuildStagedEdid();
    return;
  }
  try {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const { summary } = prepareRuntimeEdid(bytes);
    state.uploadedEdidBytes = bytes;
    if ($('edid-source')) $('edid-source').value = 'active';
    if ($('edid-name')) $('edid-name').value = summary.monitorName || '';
    logLine(`Staged EDID file: ${file.name} (${bytes.length} B, ${formatEdidSummary(summary)})`);
  } catch (err) {
    state.uploadedEdidBytes = null;
    logLine(`EDID file error (${file.name}): ${err.message || err}`);
  }
  rebuildStagedEdid();
}

function init() {
  if (isWebHidSupported()) {
    navigator.hid.addEventListener('disconnect', (ev) => {
      if (state.device && ev.device === state.device.transport.device) {
        stopAutoRefresh();
        logLine(`Device disconnected (${toHex(ev.device.vendorId, 4)}:${toHex(ev.device.productId, 4)}).`);
        state.device = null;
        state.txCtrl = null;
        $('live-status').textContent = '-';
        updatePrivacyBanners(null, false);
        updateUI();
      }
    });
  }

  safeBind('btn-connect', 'click', handleConnect);
  safeBind('btn-refresh-status', 'click', () => withBusy(() => refreshTelemetry(false)));
  safeBind('auto-refresh', 'change', (ev) => {
    if (ev.target.checked) {
      if (state.autoTimer === null) {
        state.autoTimer = setInterval(() => {
          if (!state.busy && !state.refreshing && state.device && state.device.info.openCfg) {
            state.refreshing = true;
            refreshTelemetry(true)
              .finally(() => {
                state.refreshing = false;
              })
              .catch(() => {});
          }
        }, 1000);
      }
    } else {
      stopAutoRefresh();
    }
  });

  safeBind('cfg-preset', 'change', () => updatePresetPreview({ syncEdidCheckbox: true }));
  safeBind('btn-preset-apply', 'click', handlePresetApply);
  safeBind('btn-cfg-apply', 'click', handleCfgApply);
  safeBind('btn-cfg-reset-ram', 'click', handleCfgResetRam);
  safeBind('btn-nvs-save', 'click', handleNvsSave);
  safeBind('btn-nvs-reset', 'click', handleNvsReset);

  safeBind('btn-mixer-apply', 'click', handleMixerApply);
  safeBind('btn-mixer-refresh', 'click', () => withBusy(async () => {
    const dev = state.device;
    if (!dev) return;
    populateMixerForm(await dev.readMixer());
    logLine('Refreshed audio mixer.');
  }));
  safeBind('btn-mixer-reset', 'click', handleMixerReset);

  safeBind('btn-tx-blank', 'click', () => handleTxBlank(true));
  safeBind('btn-tx-unblank', 'click', () => handleTxBlank(false));
  const syncCapPatternFromColor = (hex) => {
    const pat = matchingCapPatternForRgb(hex);
    if (pat !== null && $('tx-cap-pattern')) {
      $('tx-cap-pattern').value = String(pat);
    }
  };
  safeBind('tx-blank-color', 'input', (ev) => syncCapPatternFromColor(ev.target.value));
  safeBind('tx-blank-color', 'change', (ev) => syncCapPatternFromColor(ev.target.value));
  safeBind('btn-tx-color-white', 'click', () => {
    if ($('tx-blank-color')) $('tx-blank-color').value = '#ffffff';
    syncCapPatternFromColor('#ffffff');
  });
  safeBind('btn-tx-color-black', 'click', () => {
    if ($('tx-blank-color')) $('tx-blank-color').value = '#000000';
    syncCapPatternFromColor('#000000');
  });
  safeBind('btn-tx-color-blue', 'click', () => {
    if ($('tx-blank-color')) $('tx-blank-color').value = '#0000ff';
    syncCapPatternFromColor('#0000ff');
  });
  safeBind('btn-tx-color-fosdem', 'click', () => {
    if ($('tx-blank-color')) $('tx-blank-color').value = '#ab1b93';
  });
  safeBind('tx-aud-vol', 'input', (ev) => {
    const el = $('tx-aud-vol-db');
    if (el) el.textContent = formatTxVolDb(parseInt(ev.target.value, 10) || 0);
  });
  safeBind('btn-tx-apply', 'click', handleTxApply);
  safeBind('btn-tx-refresh', 'click', () => withBusy(async () => {
    const dev = state.device;
    if (!dev) return;
    populateTxForm(await dev.readTxCtrl());
    logLine('Refreshed TX / privacy state.');
  }));
  safeBind('btn-tx-reset', 'click', handleTxReset);

  safeBind('btn-edid-read', 'click', handleEdidRead);
  safeBind('btn-edid-download', 'click', () => {
    const raw = state.stagedEdidBytes || state.lastEdidRaw;
    if (raw) triggerDownload(raw, 'ms213x-edid.bin');
  });
  safeBind('edid-source', 'change', () => rebuildStagedEdid());
  safeBind('edid-name', 'input', () => rebuildStagedEdid());
  safeBind('edid-preferred', 'change', (ev) => {
    const prefVal = ev.target.value;
    for (const cb of document.querySelectorAll('.edid-mode')) {
      if (cb.value === prefVal) cb.checked = true;
    }
    rebuildStagedEdid();
  });
  safeBind('edid-audio', 'change', () => rebuildStagedEdid());
  safeBind('edid-color', 'change', () => rebuildStagedEdid());
  for (const cb of document.querySelectorAll('.edid-mode')) {
    cb.addEventListener('change', () => rebuildStagedEdid());
  }
  safeBind('edid-file', 'change', async (ev) => {
    const file = ev.target.files && ev.target.files[0];
    await handleEdidFile(file || null);
  });
  safeBind('btn-edid-upload', 'click', handleEdidUpload);
  safeBind('btn-edid-restore', 'click', handleEdidRestore);
  safeBind('btn-edid-hpd', 'click', handleEdidHpd);

  safeBind('btn-tg-set', 'click', handleTestgenSet);
  safeBind('osd-file', 'change', (ev) => {
    state.stagedOsdFile = (ev.target.files && ev.target.files[0]) || null;
    if (state.stagedOsdFile) logLine(`Selected OSD image: ${state.stagedOsdFile.name}`);
    updateUI();
  });
  safeBind('btn-osd-upload', 'click', handleOsdUpload);
  safeBind('btn-osd-clear', 'click', handleOsdClear);

  safeBind('btn-xdata-read', 'click', handleRawXdataRead);
  safeBind('btn-xdata-write', 'click', handleRawXdataWrite);
  safeBind('btn-sfr-read', 'click', handleRawSfrRead);
  safeBind('btn-sfr-write', 'click', handleRawSfrWrite);

  updateUI();
  if (isWebHidSupported()) logLine('Ready.');
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
}
