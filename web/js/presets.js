// SPDX-License-Identifier: GPL-2.0-only
// Shared one-click use-case presets for libre213x browser config and offline patcher.
// Policy values match MSCF fields in host/src/proto/cfg.rs and EDID presets in edid.js.

import {
  CFG_KEY_BY_NAME,
  CFG_KEYS,
  formatCfgKeyValue,
  validateCfgKeyValue,
} from './proto.js';
import { findEdidPreset } from './edid.js';

export const USE_CASE_PRESETS = Object.freeze([
  Object.freeze({
    id: 'hyperhdr',
    label: 'HyperHDR (HDR10 loop-out)',
    description: 'Neutral color, sharpness off, auto DDC EDID for HDR10 loop-out',
    cfg: Object.freeze({
      nosig_mode: 0,
      raw_bypass_mode: 0,
      sharpness: 0,
      mjpeg_q_default: 0,
      mjpeg_vehc_mode: 0,
      edid_mode: 0,
      pu_brightness: 50,
      pu_contrast: 50,
      pu_hue: 50,
      pu_saturation: 50,
      deinterlace: 0,
      rgb_limit: 0,
    }),
    edidPreset: null,
    edidNonTxOnly: false,
  }),
  Object.freeze({
    id: 'console',
    label: 'Console Gaming (1080p60 RGB24)',
    description: 'Sharpness off, aspect preserved on V2, auto DDC (1080p60-2ch EDID on non-TX)',
    cfg: Object.freeze({
      nosig_mode: 0,
      raw_bypass_mode: 0,
      sharpness: 0,
      mjpeg_q_default: 0,
      mjpeg_vehc_mode: 0,
      edid_mode: 0,
      pu_brightness: 50,
      pu_contrast: 50,
      pu_hue: 50,
      pu_saturation: 50,
      aspect_mode: 1,
      deinterlace: 0,
      rgb_limit: 0,
      low_latency: 1,
    }),
    edidPreset: '1080p60-2ch',
    edidNonTxOnly: true,
  }),
  Object.freeze({
    id: 'kvm',
    label: 'KVM / BIOS',
    description: 'Fallback EDID with 720x400@70 VGA text, hold stream across mode switches',
    cfg: Object.freeze({
      nosig_mode: 1,
      raw_bypass_mode: 0,
      sharpness: 0,
      mjpeg_q_default: 0,
      mjpeg_vehc_mode: 0,
      edid_mode: 1,
      pu_brightness: 50,
      pu_contrast: 50,
      pu_hue: 50,
      pu_saturation: 50,
      aspect_mode: 1,
      deinterlace: 0,
      rgb_limit: 0,
      low_latency: 1,
    }),
    edidPreset: '1080p60-2ch',
    edidNonTxOnly: false,
  }),
  Object.freeze({
    id: 'surround',
    label: '5.1 Surround (6ch LPCM)',
    description: 'Auto DDC EDID with 1080p60-5.1 (6ch LPCM) fallback/runtime EDID preset',
    cfg: Object.freeze({
      nosig_mode: 0,
      raw_bypass_mode: 0,
      sharpness: 0,
      mjpeg_q_default: 0,
      mjpeg_vehc_mode: 0,
      edid_mode: 0,
      pu_brightness: 50,
      pu_contrast: 50,
      pu_hue: 50,
      pu_saturation: 50,
      deinterlace: 0,
    }),
    edidPreset: '1080p60-5.1',
    edidNonTxOnly: false,
  }),
  Object.freeze({
    id: 'hsdaoh',
    label: 'hsdaoh Raw (Bit-Exact Data)',
    description: 'Bit-exact raw HDMI data streaming (matches CLI hsdaoh preset)',
    cfg: Object.freeze({
      nosig_mode: 1,
      raw_bypass_mode: 3,
      sharpness: 0,
      edid_mode: 1,
      pu_brightness: 50,
      pu_contrast: 50,
      pu_hue: 50,
      pu_saturation: 50,
      deinterlace: 1,
    }),
    edidPreset: null,
    edidNonTxOnly: false,
  }),
  Object.freeze({
    id: 'default',
    label: 'Default (Open Firmware)',
    description: 'Standard open-firmware capture defaults (matches CLI default preset)',
    cfg: Object.freeze({
      nosig_mode: 0,
      raw_bypass_mode: 0,
      sharpness: 0,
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
      low_latency: 0,
    }),
    edidPreset: null,
    edidNonTxOnly: false,
  }),
]);

export function findUseCasePreset(id) {
  const needle = String(id || '').trim().toLowerCase();
  if (!needle) return null;
  return USE_CASE_PRESETS.find((p) => p.id === needle) || null;
}

function resolvePresetObj(presetOrId) {
  if (!presetOrId) throw new Error('Missing preset');
  if (typeof presetOrId === 'string') {
    const found = findUseCasePreset(presetOrId);
    if (!found) throw new Error(`Unknown preset: ${presetOrId}`);
    return found;
  }
  return presetOrId;
}

// Resolve a use-case preset against target firmware capabilities (caps).
// Validates every MSCF key value and filters out unsupported target-specific keys.
export function resolvePresetForCaps(presetOrId, caps = null) {
  const preset = resolvePresetObj(presetOrId);
  const cfgEntries = [];
  const cfgMap = {};
  const skippedKeys = [];

  for (const key of CFG_KEYS) {
    if (!Object.prototype.hasOwnProperty.call(preset.cfg, key.name)) continue;
    const value = preset.cfg[key.name];
    validateCfgKeyValue(key.id, value);
    if (caps && key.capRequired && !caps[key.capRequired]) {
      skippedKeys.push(key.name);
      continue;
    }
    cfgEntries.push({
      key,
      value,
      formatted: formatCfgKeyValue(key.id, value),
    });
    cfgMap[key.name] = value;
  }

  let edidPreset = preset.edidPreset || null;
  let edidSkippedReason = null;
  if (edidPreset) {
    const foundEdid = findEdidPreset(edidPreset);
    if (!foundEdid) {
      throw new Error(`Preset "${preset.id}" references unknown EDID preset "${edidPreset}"`);
    }
    edidPreset = foundEdid.name;
    if (preset.edidNonTxOnly && caps && caps.hdmiTx) {
      edidPreset = null;
      edidSkippedReason = 'loop-out TX uses auto DDC';
    }
  }

  return {
    preset,
    cfgEntries,
    cfgMap,
    skippedKeys,
    edidPreset,
    edidSkippedReason,
  };
}

// Format a concise one-line preview of what a preset will configure for the given caps.
export function formatPresetPreview(presetOrId, caps = null) {
  const resolved = resolvePresetForCaps(presetOrId, caps);
  const parts = [];
  let puAll50 = true;
  let hasPu = false;
  for (const entry of resolved.cfgEntries) {
    if (entry.key.group === 'pu') {
      hasPu = true;
      if (entry.value !== 50) puAll50 = false;
      continue;
    }
    parts.push(`${entry.key.name}=${entry.formatted}`);
  }
  if (hasPu) {
    if (puAll50) {
      parts.push('pu=50');
    } else {
      const puVals = ['pu_brightness', 'pu_contrast', 'pu_hue', 'pu_saturation']
        .map((n) => resolved.cfgMap[n] ?? '-');
      parts.push(`pu=${puVals.join('/')}`);
    }
  }
  if (resolved.edidPreset) {
    parts.push(`edid=${resolved.edidPreset}`);
  } else if (resolved.edidSkippedReason) {
    parts.push(`edid=auto (${resolved.edidSkippedReason})`);
  }
  return `${resolved.preset.description}: ${parts.join(', ')}`;
}

// Compare current config + EDID state against a resolved preset and return human-readable diff.
export function computePresetDiff(
  currentCfg,
  resolved,
  { currentEdidSource = null, includeEdid = true } = {}
) {
  const changes = [];
  for (const entry of resolved.cfgEntries) {
    const curVal = currentCfg ? currentCfg[entry.key.name] : undefined;
    if (curVal === entry.value) continue;
    const before = (curVal === undefined || Number.isNaN(curVal))
      ? '(unset)'
      : formatCfgKeyValue(entry.key.id, curVal);
    changes.push({
      field: entry.key.name,
      before,
      after: entry.formatted,
      keyId: entry.key.id,
      value: entry.value,
    });
  }
  if (includeEdid && resolved.edidPreset && currentEdidSource !== resolved.edidPreset) {
    changes.push({
      field: 'edid',
      before: currentEdidSource || 'embedded',
      after: resolved.edidPreset,
      keyId: null,
      value: resolved.edidPreset,
    });
  }
  const summaryText = changes.length > 0
    ? changes.map((c) => `${c.field}: ${c.before} -> ${c.after}`).join(', ')
    : 'already matches preset';
  return { changes, summaryText };
}

// Validate every built-in preset definition at module load time (fail-fast for typos).
for (const p of USE_CASE_PRESETS) {
  for (const [k, v] of Object.entries(p.cfg)) {
    const key = CFG_KEY_BY_NAME.get(k);
    if (!key) throw new Error(`Preset "${p.id}" contains unknown MSCF key "${k}"`);
    validateCfgKeyValue(key.id, v);
  }
  if (p.edidPreset && !findEdidPreset(p.edidPreset)) {
    throw new Error(`Preset "${p.id}" contains unknown EDID preset "${p.edidPreset}"`);
  }
}
