// SPDX-License-Identifier: GPL-2.0-only
// Offline firmware inspector and patcher controller for libre213x.

import {
  CFG_KEYS,
  MSCF_EDID_LEN,
  parseEdid,
  toHex,
  validateReplacementEdid,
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
  ContainerKind,
  HEADER_LEN,
  OSD_SLOT0_PADDED_END,
  V3_BANKED_CODE_LEN,
  parseImage,
  patchFirmwareImage,
} from './image.js';
import { downloadAndVerifyReleaseVariant } from './flasher.js';
import {
  createReleasePicker,
  decodeImageFileToOsd4bpp,
  logLine,
  triggerDownload,
} from './ui_common.js';

const $ = (id) => document.getElementById(id);

const state = {
  bytes: null,
  filename: null,
  report: null,
  releaseIndex: null,
  selectedRelease: null,
  manifest: null,
  loadingRelease: false,
  embeddedEdidBytes: null,
  embeddedEdidName: '',
  uploadedEdidBytes: null,
  edidBytes: null,
  edidError: null,
  osdFile: null,
};

function parseOptionalHex16(str) {
  const trimmed = String(str || '').trim();
  if (!trimmed || trimmed.toLowerCase() === 'default' || trimmed.toLowerCase() === '0xffff') {
    return 0xFFFF;
  }
  const hex = trimmed.replace(/^0x/i, '');
  if (!/^[0-9a-fA-F]{1,4}$/.test(hex)) {
    throw new Error(`Invalid 16-bit hex value: "${str}"`);
  }
  return parseInt(hex, 16);
}

function formatSummaryText(rep) {
  const lines = [
    `Container: ${rep.containerKind}, ${rep.fileSize} B (code=${rep.codeLen} B)`,
    `Checksums: hsum=0x${toHex(rep.storedHeaderSum, 4)} (${rep.headerChecksumOk ? 'OK' : 'FAIL'}), csum=0x${toHex(rep.storedCodeSum, 4)} (${rep.codeChecksumOk ? 'OK' : 'FAIL'})`,
    `SHA-256: ${rep.fullSha256}`,
  ];
  const vid = rep.header.vid === null ? 'default' : `0x${toHex(rep.header.vid, 4)}`;
  const pid = rep.header.pid === null ? 'default' : `0x${toHex(rep.header.pid, 4)}`;
  lines.push(
    `USB Header: VID=${vid}, PID=${pid}, video=${rep.header.videoSlot.value ?? '(default)'}, audio=${rep.header.audioSlot.value ?? '(default)'}`
  );
  if (rep.mscf) {
    lines.push(
      `MSCF: target=${rep.mscf.targetName}, fw=${rep.mscf.fwVerString}, caps=[${rep.mscf.caps.labels.join(', ') || 'none'}], crc=0x${toHex(rep.mscf.storedCrc16, 4)} (${rep.mscf.crcOk ? 'OK' : 'FAIL'})`
    );
  } else {
    lines.push('MSCF: none (patching requires libre213x image)');
  }
  if (rep.edids && rep.edids.length > 0) {
    const e = rep.edids[0].summary;
    const dtd = e.preferredTiming
      ? ` ${e.preferredTiming.hActive}x${e.preferredTiming.vActive}@${e.preferredTiming.refreshHz.toFixed(1)}Hz`
      : '';
    lines.push(
      `Embedded EDID: ${e.manufacturer} 0x${toHex(e.productCode, 4)} "${e.monitorName || ''}"${dtd} (${e.sizeBytes} B)`
    );
  }
  if (rep.osdSlots && rep.osdSlots.length > 0) {
    const s = rep.osdSlots[0];
    lines.push(`OSD Slot 0: ${s.width}x${s.height} 4bpp @ 0x${toHex(s.offset, 5)} (${s.coveragePct.toFixed(1)}% non-blank)`);
  }
  return lines;
}

function renderInspectSummary(rep) {
  const container = $('inspect-summary');
  container.textContent = '';
  for (const line of formatSummaryText(rep)) {
    const p = document.createElement('p');
    p.textContent = line;
    container.appendChild(p);
  }
}

function populatePatchForm(rep) {
  $('p-vid').value = rep.header.vid === null ? '' : `0x${toHex(rep.header.vid, 4)}`;
  $('p-pid').value = rep.header.pid === null ? '' : `0x${toHex(rep.header.pid, 4)}`;
  $('p-video-name').value = rep.header.videoSlot.value ?? '';
  $('p-audio-name').value = rep.header.audioSlot.value ?? '';

  if (rep.mscf) {
    const body = rep.mscf.body;
    $('p-serial').value = body.serial_override ?? 'auto';
    for (const key of CFG_KEYS) {
      const el = $(`p-${key.name}`);
      if (el) el.value = String(body[key.name]);
    }
    $('p-spdif_out_mode').disabled = !rep.mscf.caps.spdifOut;
    $('p-edid_mode').disabled = !rep.mscf.caps.hdmiTx;
    $('p-aspect_mode').disabled = !rep.mscf.caps.aspectMode;
    $('p-rgb_limit').disabled = false;
  }
}

function updateUI() {
  const rep = state.report;
  const canPatch = Boolean(
    rep &&
    rep.headerChecksumOk &&
    rep.codeChecksumOk &&
    rep.mscf &&
    rep.mscf.crcOk
  );
  const canOsd = Boolean(
    canPatch &&
    rep.mscf.caps.osd &&
    rep.codeLen === V3_BANKED_CODE_LEN &&
    state.bytes &&
    state.bytes.length >= OSD_SLOT0_PADDED_END
  );

  const relRow = $('release-row');
  const relVer = $('release-version');
  const relSelect = $('release-select');
  if (relRow && relVer && relSelect) {
    const hasReleases = Boolean(state.releaseIndex && state.releaseIndex.releases.length > 0);
    relRow.hidden = !hasReleases;
    relVer.disabled = !hasReleases || state.loadingRelease;
    relSelect.disabled = !hasReleases || !state.manifest || state.loadingRelease;
  }

  const fwWarn = $('fw-warning');
  if (fwWarn) {
    fwWarn.textContent = '';
    let warnMsg = '';
    if (rep && (!rep.headerChecksumOk || !rep.codeChecksumOk)) {
      warnMsg = 'Header or code checksum failed. Cannot patch this image.';
    } else if (rep && !rep.mscf) {
      warnMsg = 'Not a libre213x image (no MSCF block). Patcher only supports libre213x .bin files.';
    } else if (rep && !rep.mscf.crcOk) {
      warnMsg = 'MSCF CRC failed. Cannot patch this image.';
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

  $('sec-inspect').hidden = !rep;
  $('sec-presets').disabled = !canPatch;
  const presetSel = $('p-preset');
  const btnPreset = $('btn-preset-apply');
  if (btnPreset) {
    btnPreset.disabled = !canPatch || !(presetSel && presetSel.value);
  }
  $('sec-header').disabled = !canPatch;
  $('sec-mscf').disabled = !canPatch;
  $('sec-edid-patch').disabled = !canPatch;
  $('sec-osd-patch').disabled = !canOsd;
  $('btn-patch').disabled = !canPatch || Boolean(state.edidError);
  const edidSourceVal = $('p-edid-source') ? $('p-edid-source').value : 'embedded';
  const edidModified = Boolean(
    state.edidBytes ||
    state.uploadedEdidBytes ||
    state.edidError ||
    edidSourceVal !== 'embedded'
  );
  $('btn-edid-clear').disabled = !edidModified;
  $('btn-osd-clear').disabled = !state.osdFile;
}

function formatEdidLabel(summary) {
  const dtd = summary.preferredTiming
    ? ` ${summary.preferredTiming.hActive}x${summary.preferredTiming.vActive}@${summary.preferredTiming.refreshHz.toFixed(1)}Hz`
    : '';
  return `${summary.manufacturer} 0x${toHex(summary.productCode, 4)} "${summary.monitorName || ''}"${dtd} (256 B, valid)`;
}

function extractEmbeddedEdid(bytes, rep) {
  if (rep && rep.mscf && rep.mscf.edidLen === MSCF_EDID_LEN && rep.mscf.edidCodeAddr > 0) {
    const start = HEADER_LEN + rep.mscf.edidCodeAddr;
    if (start + MSCF_EDID_LEN <= bytes.length) {
      const slice = bytes.slice(start, start + MSCF_EDID_LEN);
      try {
        const summary = validateReplacementEdid(slice);
        return { bytes: slice, summary };
      } catch {
        // Fall through to scan result
      }
    }
  }
  if (rep && rep.edids && rep.edids.length > 0 && rep.edids[0].raw.length === MSCF_EDID_LEN) {
    return { bytes: rep.edids[0].raw.slice(), summary: rep.edids[0].summary };
  }
  return null;
}

function rebuildPatchEdid() {
  const sourceEl = $('p-edid-source');
  const nameEl = $('p-edid-name');
  const customBox = $('p-edid-custom-box');
  const statusEl = $('p-edid-status');
  if (!sourceEl || !nameEl) return;

  const source = sourceEl.value;
  const name = nameEl.value.trim();
  if (customBox) customBox.hidden = source !== 'custom';
  state.edidError = null;

  try {
    let nextBytes = null;
    if (source === 'embedded') {
      if (state.uploadedEdidBytes) {
        const curName = (parseEdid(state.uploadedEdidBytes).monitorName || '').trim();
        nextBytes = (name.length > 0 && name !== curName)
          ? patchEdidMonitorName(state.uploadedEdidBytes, name)
          : state.uploadedEdidBytes.slice();
      } else if (state.embeddedEdidBytes && name.length > 0 && name !== state.embeddedEdidName) {
        nextBytes = patchEdidMonitorName(state.embeddedEdidBytes, name);
      } else {
        nextBytes = null;
      }
    } else if (source === 'custom') {
      const preferredMode = $('p-edid-preferred').value;
      const audioChannels = parseInt($('p-edid-audio').value, 10);
      const ycbcr = $('p-edid-color').value === 'ycbcr';
      const modes = Array.from(document.querySelectorAll('.p-edid-mode:checked')).map((el) => el.value);
      nextBytes = buildCustomEdid({
        monitorName: name || 'libre213x',
        preferredMode,
        modes,
        audioChannels,
        ycbcr,
      });
    } else {
      const presetBytes = getEdidPresetBytes(source);
      if (!presetBytes) throw new Error(`Unknown EDID preset: ${source}`);
      nextBytes = name.length > 0 ? patchEdidMonitorName(presetBytes, name) : presetBytes;
    }

    if (nextBytes) {
      const summary = validateReplacementEdid(nextBytes);
      state.edidBytes = nextBytes;
      if (statusEl) statusEl.textContent = `Will bake: ${formatEdidLabel(summary)}`;
    } else {
      state.edidBytes = null;
      if (statusEl) {
        statusEl.textContent = state.embeddedEdidName
          ? `Keep embedded EDID ("${state.embeddedEdidName}")`
          : 'Keep embedded EDID';
      }
    }
  } catch (err) {
    state.edidBytes = null;
    state.edidError = err.message;
    if (statusEl) statusEl.textContent = `EDID error: ${err.message}`;
  }
  updateUI();
}

async function loadBinBytes(bytes, filename) {
  state.bytes = bytes;
  state.filename = filename;
  state.report = null;
  state.embeddedEdidBytes = null;
  state.embeddedEdidName = '';
  state.uploadedEdidBytes = null;
  state.edidBytes = null;
  state.edidError = null;
  state.osdFile = null;
  $('p-edid-file').value = '';
  $('p-osd-file').value = '';
  if ($('p-edid-source')) $('p-edid-source').value = 'embedded';
  if ($('p-edid-name')) $('p-edid-name').value = '';
  $('p-edid-status').textContent = 'Keep embedded EDID';
  $('p-osd-status').textContent = 'Keep existing splash';
  if ($('p-preset')) $('p-preset').value = '';
  if ($('p-preset-summary')) {
    $('p-preset-summary').textContent = 'Select a use-case preset to configure boot defaults and EDID in one click.';
  }

  try {
    const rep = await parseImage(state.bytes);
    state.report = rep;
    const emb = extractEmbeddedEdid(state.bytes, rep);
    if (emb) {
      state.embeddedEdidBytes = emb.bytes;
      state.embeddedEdidName = (emb.summary.monitorName || '').trim();
      if ($('p-edid-name')) $('p-edid-name').value = state.embeddedEdidName;
    }
    const chip = rep.mscf ? rep.mscf.targetName : rep.containerKind;
    $('bin-status').textContent = `${filename} (${chip}, ${rep.fileSize} B)`;
    renderInspectSummary(rep);
    populatePatchForm(rep);
    rebuildPatchEdid();
    logLine(`Loaded ${filename}: ${rep.containerKind}, ${rep.fileSize} B, SHA-256=${rep.fullSha256}`);
  } catch (err) {
    $('bin-status').textContent = `Parse failed: ${err.message}`;
    logLine(`Failed to parse ${filename}: ${err.message}`);
  }
  updateUI();
}

async function handleBinLoad(file) {
  if (!file) return;
  const relSelect = $('release-select');
  if (relSelect) relSelect.value = '';
  const relStatus = $('release-status');
  if (relStatus && state.selectedRelease) relStatus.textContent = 'local file';
  const bytes = new Uint8Array(await file.arrayBuffer());
  await loadBinBytes(bytes, file.name);
}

const { selectReleaseEntry, initReleases } = createReleasePicker({
  state,
  updateUI,
});

async function loadReleaseVariant(variant) {
  if (!variant || !state.selectedRelease) return;
  const relStatus = $('release-status');
  state.loadingRelease = true;
  if (relStatus) relStatus.textContent = `loading ${variant.file}...`;
  updateUI();
  try {
    const res = await downloadAndVerifyReleaseVariant(variant, {
      baseUrl: state.selectedRelease.baseUrl,
    });
    if ($('bin-input')) $('bin-input').value = '';
    if (relStatus) relStatus.textContent = `SHA-256 OK (${state.selectedRelease.tag})`;
    await loadBinBytes(res.bytes, variant.file);
  } catch (err) {
    if (relStatus) relStatus.textContent = 'load failed';
    logLine(`Release load failed (${state.selectedRelease.tag}/${variant.file}): ${err.message}`);
  } finally {
    state.loadingRelease = false;
    updateUI();
  }
}

async function handleEdidFile(file) {
  if (!file) {
    state.uploadedEdidBytes = null;
    rebuildPatchEdid();
    return;
  }
  try {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const summary = validateReplacementEdid(bytes);
    state.uploadedEdidBytes = bytes;
    if ($('p-edid-source')) $('p-edid-source').value = 'embedded';
    if ($('p-edid-name')) $('p-edid-name').value = (summary.monitorName || '').trim();
    const label = formatEdidLabel(summary);
    logLine(`Staged replacement EDID ${file.name}: ${label}`);
    rebuildPatchEdid();
  } catch (err) {
    state.uploadedEdidBytes = null;
    state.edidBytes = null;
    $('p-edid-file').value = '';
    $('p-edid-status').textContent = `Invalid EDID: ${err.message}`;
    logLine(`Invalid EDID ${file.name}: ${err.message}`);
    updateUI();
  }
}

function updatePresetPreview() {
  const sel = $('p-preset');
  const summaryEl = $('p-preset-summary');
  if (!sel || !summaryEl) return;
  const preset = findUseCasePreset(sel.value);
  if (!preset) {
    summaryEl.textContent = 'Select a use-case preset to configure boot defaults and EDID in one click.';
    updateUI();
    return;
  }
  const caps = state.report && state.report.mscf ? state.report.mscf.caps : null;
  summaryEl.textContent = formatPresetPreview(preset, caps);
  updateUI();
}

function handlePresetApply() {
  if (!state.report || !state.report.mscf) return;
  const sel = $('p-preset');
  if (!sel || !sel.value) return;
  const caps = state.report.mscf.caps;
  const resolved = resolvePresetForCaps(sel.value, caps);

  const currentCfg = {};
  for (const key of CFG_KEYS) {
    const el = $(`p-${key.name}`);
    if (el) currentCfg[key.name] = parseInt(el.value, 10);
  }
  const currentEdidSource = $('p-edid-source') ? $('p-edid-source').value : 'embedded';
  const diff = computePresetDiff(currentCfg, resolved, {
    currentEdidSource,
    includeEdid: true,
  });

  for (const entry of resolved.cfgEntries) {
    const el = $(`p-${entry.key.name}`);
    if (el) el.value = String(entry.value);
  }

  state.uploadedEdidBytes = null;
  if ($('p-edid-file')) $('p-edid-file').value = '';
  if ($('p-edid-name')) $('p-edid-name').value = '';
  if ($('p-edid-source')) $('p-edid-source').value = resolved.edidPreset || 'embedded';
  rebuildPatchEdid();

  const summaryEl = $('p-preset-summary');
  if (summaryEl) {
    summaryEl.textContent = `Applied ${resolved.preset.label}: ${diff.summaryText}. Click Patch & Download .bin to save.`;
  }
  logLine(`Applied preset "${resolved.preset.id}": ${diff.summaryText}`);
  updateUI();
}

async function handlePatchDownload() {
  if (!state.bytes || !state.report || !state.report.mscf) return;
  try {
    const caps = state.report.mscf.caps;
    const opts = {
      vid: parseOptionalHex16($('p-vid').value),
      pid: parseOptionalHex16($('p-pid').value),
      video_name: $('p-video-name').value,
      audio_name: $('p-audio-name').value,
      serial: $('p-serial').value,
    };
    for (const key of CFG_KEYS) {
      if (key.capRequired && !caps[key.capRequired]) continue;
      const el = $(`p-${key.name}`);
      if (el) opts[key.name] = parseInt(el.value, 10);
    }
    if (state.edidBytes) {
      opts.edid = state.edidBytes;
    }
    if (state.osdFile) {
      const fit = $('p-osd-fit').value;
      const dither = $('p-osd-dither').checked;
      opts.osdSlot0 = (await decodeImageFileToOsd4bpp(state.osdFile, { fit, dither, exactRawLen: true })).raw4bpp;
    }

    const res = await patchFirmwareImage(state.bytes, opts);
    const outName = state.filename
      ? state.filename.replace(/\.bin$/i, '-patched.bin')
      : 'libre213x-patched.bin';
    triggerDownload(res.bytes, outName);

    const changeStr = res.changes.length > 0
      ? res.changes.map((c) => `${c.field}: ${c.before} -> ${c.after}`).join(', ')
      : 'no fields changed';
    logLine(
      `Patched ${outName} (${res.fileSize} B, hsum=0x${toHex(res.headerSum, 4)}, csum=0x${toHex(res.codeSum, 4)}, mscf_crc=0x${toHex(res.mscfCrc16, 4)}, SHA-256=${res.report.fullSha256})`
    );
    logLine(`Changes: ${changeStr}`);
  } catch (err) {
    logLine(`Patch failed: ${err.message}`);
  }
}

function init() {
  const relVer = $('release-version');
  if (relVer) {
    relVer.addEventListener('change', (ev) => {
      const tag = ev.target.value;
      if (!state.releaseIndex) return;
      const entry = state.releaseIndex.releases.find((r) => r.tag === tag) || null;
      selectReleaseEntry(entry);
    });
  }
  const relSelect = $('release-select');
  if (relSelect) {
    relSelect.addEventListener('change', (ev) => {
      const file = ev.target.value;
      if (!file || !state.manifest) return;
      const v = state.manifest.variants.find((x) => x.file === file);
      if (v) loadReleaseVariant(v);
    });
  }
  $('bin-input').addEventListener('change', (ev) => {
    const file = ev.target.files && ev.target.files[0];
    if (file) handleBinLoad(file);
  });
  $('p-edid-source').addEventListener('change', () => rebuildPatchEdid());
  $('p-edid-name').addEventListener('input', () => rebuildPatchEdid());
  $('p-edid-preferred').addEventListener('change', (ev) => {
    const prefVal = ev.target.value;
    for (const cb of document.querySelectorAll('.p-edid-mode')) {
      if (cb.value === prefVal) cb.checked = true;
    }
    rebuildPatchEdid();
  });
  $('p-edid-audio').addEventListener('change', () => rebuildPatchEdid());
  $('p-edid-color').addEventListener('change', () => rebuildPatchEdid());
  for (const cb of document.querySelectorAll('.p-edid-mode')) {
    cb.addEventListener('change', () => rebuildPatchEdid());
  }
  $('p-edid-file').addEventListener('change', (ev) => {
    const file = ev.target.files && ev.target.files[0];
    handleEdidFile(file || null);
  });
  $('btn-edid-clear').addEventListener('click', () => {
    state.uploadedEdidBytes = null;
    state.edidBytes = null;
    state.edidError = null;
    $('p-edid-file').value = '';
    $('p-edid-source').value = 'embedded';
    $('p-edid-name').value = state.embeddedEdidName || '';
    rebuildPatchEdid();
  });
  $('p-osd-file').addEventListener('change', (ev) => {
    const file = ev.target.files && ev.target.files[0];
    state.osdFile = file || null;
    $('p-osd-status').textContent = file ? `Selected: ${file.name}` : 'Keep existing splash';
    if (file) logLine(`Selected OSD image: ${file.name}`);
    updateUI();
  });
  $('btn-osd-clear').addEventListener('click', () => {
    state.osdFile = null;
    $('p-osd-file').value = '';
    $('p-osd-status').textContent = 'Keep existing splash';
    updateUI();
  });
  $('p-preset').addEventListener('change', updatePresetPreview);
  $('btn-preset-apply').addEventListener('click', handlePresetApply);
  $('btn-patch').addEventListener('click', handlePatchDownload);
  updateUI();
  initReleases();
  logLine('Ready.');
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
}

export {
  handleEdidFile,
  handlePresetApply,
  loadBinBytes,
  rebuildPatchEdid,
  state,
  updatePresetPreview,
};
