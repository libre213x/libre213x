// SPDX-License-Identifier: GPL-2.0-only

use std::path::{Path, PathBuf};

use ms213xtool::proto::cfg::{
    AspectMode, CfgKey, DeinterlaceMode, EdidMode, LowLatencyMode, MjpegQDefault, MjpegVehcMode,
    MscfBody, MscfProfile, NosigMode, PatchChange, PatchOutput, PatchRequest, RgbLimitMode,
    config_preset_names_csv, find_config_preset, patch_firmware_image,
};
use ms213xtool::proto::edid_presets::{find_preset, preset_names_csv};
use ms213xtool::proto::image::{
    OSD_LOGO_RAW_LEN, OSD_SLOT0_OFFSET, OsdFit, encode_osd_4bpp_from_png, parse_image,
    patch_v3b_osd_slot0, sha256_hex,
};
use serde::Serialize;

use crate::cli::config::ResolvedSetOp;
use crate::output::OsdPatchInfo;
use crate::{CliError, output};

#[derive(Debug, Clone)]
pub struct PatchFwOptions {
    pub input: PathBuf,
    pub out: PathBuf,
    pub force: bool,
    pub preset: Option<String>,
    pub profile: Option<PathBuf>,
    pub edid: Option<PathBuf>,
    pub edid_preset: Option<String>,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub video: Option<String>,
    pub audio: Option<String>,
    pub serial: Option<String>,
    pub sets: Vec<ResolvedSetOp>,
    pub osd_png: Option<PathBuf>,
    pub osd_fit: OsdFit,
    pub osd_dither: bool,
    pub osd_raw: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct PatchJsonSummary<'a> {
    input: String,
    output: String,
    container_kind: ms213xtool::proto::image::ContainerKind,
    file_size: usize,
    code_len: usize,
    v3_mirror_synced: bool,
    edid_patched: bool,
    edid_file_offset: Option<usize>,
    osd_patched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    osd_file_offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    osd_sha256: Option<&'a str>,
    changes: &'a [PatchChange],
    mscf_crc16: u16,
    header_sum: u16,
    code_sum: u16,
    full_sha256: &'a str,
    code_sha256: &'a str,
    mscf: Option<&'a ms213xtool::proto::cfg::MscfBlob>,
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn load_osd_slot0(
    opts: &PatchFwOptions,
) -> Result<Option<([u8; OSD_LOGO_RAW_LEN], String)>, CliError> {
    if opts.osd_png.is_some() && opts.osd_raw.is_some() {
        return Err(CliError::usage(
            "--splash and --splash-raw cannot be used together",
        ));
    }
    if let Some(ref png_path) = opts.osd_png {
        let png_bytes = std::fs::read(png_path).map_err(|e| {
            CliError::operational(format!(
                "failed to read OSD PNG {}: {e}",
                png_path.display()
            ))
        })?;
        let (width, height, slot0) =
            encode_osd_4bpp_from_png(&png_bytes, opts.osd_fit, opts.osd_dither).map_err(|e| {
                CliError::operational(format!("OSD PNG {}: {e}", png_path.display()))
            })?;
        let source = format!(
            "png {}x{}, fit={}, dither={}",
            width, height, opts.osd_fit, opts.osd_dither
        );
        return Ok(Some((slot0, source)));
    }
    if let Some(ref raw_path) = opts.osd_raw {
        let bytes = std::fs::read(raw_path).map_err(|e| {
            CliError::operational(format!(
                "failed to read OSD raw bitmap {}: {e}",
                raw_path.display()
            ))
        })?;
        let slot0: [u8; OSD_LOGO_RAW_LEN] = bytes.try_into().map_err(|v: Vec<u8>| {
            CliError::operational(format!(
                "OSD raw bitmap {} must be exactly {OSD_LOGO_RAW_LEN} bytes, got {}",
                raw_path.display(),
                v.len()
            ))
        })?;
        return Ok(Some((slot0, "raw".to_string())));
    }
    Ok(None)
}

fn short_hash(hex: &str) -> &str {
    hex.get(..12).unwrap_or(hex)
}

fn apply_osd_slot0_and_record(
    bytes: &mut [u8],
    slot0: &[u8; OSD_LOGO_RAW_LEN],
    source: String,
    changes: &mut Vec<PatchChange>,
) -> Result<OsdPatchInfo, CliError> {
    let before_slice = bytes
        .get(OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN)
        .map(|s| s.to_vec());

    patch_v3b_osd_slot0(bytes, slot0).map_err(|e| CliError::operational(e.to_string()))?;

    let new_sha = sha256_hex(slot0);
    if let Some(before) = before_slice {
        if before.as_slice() != slot0.as_slice() {
            let before_desc = if before.iter().all(|&b| b == 0xFF) {
                "blank".to_string()
            } else {
                format!("sha256:{}", short_hash(&sha256_hex(&before)))
            };
            changes.push(PatchChange {
                field: "osd_slot0".into(),
                before: before_desc,
                after: format!("sha256:{} ({source})", short_hash(&new_sha)),
            });
        }
    }

    Ok(OsdPatchInfo {
        file_offset: OSD_SLOT0_OFFSET,
        byte_len: OSD_LOGO_RAW_LEN,
        sha256: new_sha,
        source,
    })
}

pub fn run(opts: PatchFwOptions, json: bool) -> Result<(), CliError> {
    if !opts.force && is_same_file(&opts.input, &opts.out) {
        return Err(CliError::usage(format!(
            "refusing to overwrite input file {} in place (use a distinct <OUT> path or pass --force)",
            opts.input.display()
        )));
    }

    let osd_input = load_osd_slot0(&opts)?;

    let mut profile = if let Some(ref preset_name) = opts.preset {
        let preset = find_config_preset(preset_name).ok_or_else(|| {
            CliError::usage(format!(
                "unknown config preset '{preset_name}' (available: {})",
                config_preset_names_csv()
            ))
        })?;
        preset.profile()
    } else {
        MscfProfile::default()
    };

    let mut explicit_edid = false;
    if let Some(ref prof_path) = opts.profile {
        let text = std::fs::read_to_string(prof_path).map_err(|e| {
            CliError::operational(format!(
                "failed to read profile {}: {e}",
                prof_path.display()
            ))
        })?;
        let ext = prof_path.extension().and_then(|s| s.to_str());
        let file_prof = MscfProfile::parse_auto(&text, ext)
            .map_err(|e| CliError::operational(e.to_string()))?;
        if file_prof.edid_mode.is_some() {
            explicit_edid = true;
        }
        profile.merge_override(&file_prof);
    }

    let mut cli_overrides = MscfProfile {
        vid: opts.vid,
        pid: opts.pid,
        video_name: opts.video,
        audio_name: opts.audio,
        serial: opts.serial,
        ..Default::default()
    };
    let mut pu_overrides: [Option<u8>; 4] = [None; 4];
    for op in &opts.sets {
        match *op {
            ResolvedSetOp::PuDef(vals) => {
                cli_overrides.pu_def = Some(vals);
                pu_overrides = [None; 4];
            }
            ResolvedSetOp::Single(key, raw) => match key {
                CfgKey::NosigMode => {
                    cli_overrides.nosig_mode =
                        Some(NosigMode::from_raw(raw).map_err(|e| CliError::usage(e.to_string()))?);
                }
                CfgKey::RawBypassMode => cli_overrides.raw_bypass_mode = Some(raw),
                CfgKey::Sharpness => cli_overrides.sharpness = Some(raw != 0),
                CfgKey::MjpegQDefault => {
                    cli_overrides.mjpeg_q_default = Some(
                        MjpegQDefault::from_raw(raw).map_err(|e| CliError::usage(e.to_string()))?,
                    );
                }
                CfgKey::MjpegVehcMode => {
                    cli_overrides.mjpeg_vehc_mode = Some(
                        MjpegVehcMode::from_raw(raw).map_err(|e| CliError::usage(e.to_string()))?,
                    );
                }
                CfgKey::SpdifOutMode => cli_overrides.spdif_out_mode = Some(raw != 0),
                CfgKey::EdidMode => {
                    explicit_edid = true;
                    cli_overrides.edid_mode =
                        Some(EdidMode::from_raw(raw).map_err(|e| CliError::usage(e.to_string()))?);
                }
                CfgKey::PuBrightness => pu_overrides[0] = Some(raw),
                CfgKey::PuContrast => pu_overrides[1] = Some(raw),
                CfgKey::PuHue => pu_overrides[2] = Some(raw),
                CfgKey::PuSaturation => pu_overrides[3] = Some(raw),
                CfgKey::AspectMode => {
                    cli_overrides.aspect_mode = Some(
                        AspectMode::from_raw(raw).map_err(|e| CliError::usage(e.to_string()))?,
                    );
                }
                CfgKey::Deinterlace => {
                    cli_overrides.deinterlace = Some(
                        DeinterlaceMode::from_raw(raw)
                            .map_err(|e| CliError::usage(e.to_string()))?,
                    );
                }
                CfgKey::RgbLimit => {
                    cli_overrides.rgb_limit = Some(
                        RgbLimitMode::from_raw(raw).map_err(|e| CliError::usage(e.to_string()))?,
                    );
                }
                CfgKey::LowLatency => {
                    cli_overrides.low_latency = Some(
                        LowLatencyMode::from_raw(raw)
                            .map_err(|e| CliError::usage(e.to_string()))?,
                    );
                }
            },
        }
    }
    profile.merge_override(&cli_overrides);
    profile
        .validate()
        .map_err(|e| CliError::usage(e.to_string()))?;

    let edid = if opts.edid.is_some() && opts.edid_preset.is_some() {
        return Err(CliError::usage(
            "--edid and --edid-preset cannot be used together",
        ));
    } else if let Some(ref preset_name) = opts.edid_preset {
        let preset = find_preset(preset_name).ok_or_else(|| {
            CliError::usage(format!(
                "unknown EDID preset '{preset_name}' (available: {})",
                preset_names_csv()
            ))
        })?;
        Some(preset.bytes.to_vec())
    } else if let Some(ref edid_path) = opts.edid {
        let bytes = std::fs::read(edid_path).map_err(|e| {
            CliError::operational(format!("failed to read EDID {}: {e}", edid_path.display()))
        })?;
        Some(bytes)
    } else {
        None
    };

    let input_bytes = std::fs::read(&opts.input).map_err(|e| {
        CliError::operational(format!(
            "failed to read input {}: {e}",
            opts.input.display()
        ))
    })?;

    if opts.preset.is_some()
        && !explicit_edid
        && parse_image(&input_bytes)
            .ok()
            .and_then(|r| r.mscf)
            .is_some_and(|m| !m.caps.hdmi_tx)
    {
        profile.edid_mode = None;
    }

    if pu_overrides.iter().any(Option::is_some) {
        let mut base = profile
            .pu_def
            .or_else(|| {
                parse_image(&input_bytes)
                    .ok()
                    .and_then(|r| r.mscf)
                    .map(|m| m.body.pu_def)
            })
            .unwrap_or(MscfBody::default().pu_def);
        for (idx, val) in pu_overrides.into_iter().enumerate() {
            if let Some(v) = val {
                base[idx] = v;
            }
        }
        profile.pu_def = Some(base);
    }

    let has_mscf_or_edid =
        opts.preset.is_some() || opts.profile.is_some() || !profile.is_empty() || edid.is_some();

    let (patched, osd_info) = if let (Some((slot0, source)), false) = (&osd_input, has_mscf_or_edid)
    {
        let mut out_bytes = input_bytes;
        let mut changes = Vec::new();
        let osd_info =
            apply_osd_slot0_and_record(&mut out_bytes, slot0, source.clone(), &mut changes)?;
        let report = parse_image(&out_bytes).map_err(|e| CliError::operational(e.to_string()))?;
        let patched = PatchOutput {
            container_kind: report.container_kind,
            file_size: out_bytes.len(),
            code_len: report.code_len,
            v3_mirror_synced: false,
            edid_patched: false,
            edid_file_offset: None,
            changes,
            mscf_crc16: report.mscf.as_ref().map_or(0, |m| m.computed_crc16),
            header_sum: report.computed_header_sum,
            code_sum: report.computed_code_sum,
            report,
            bytes: out_bytes,
        };
        (patched, Some(osd_info))
    } else {
        let mut patched = patch_firmware_image(&input_bytes, &PatchRequest { profile, edid })
            .map_err(|e| CliError::operational(e.to_string()))?;
        let osd_info = if let Some((slot0, source)) = osd_input {
            let info = apply_osd_slot0_and_record(
                &mut patched.bytes,
                &slot0,
                source,
                &mut patched.changes,
            )?;
            let report =
                parse_image(&patched.bytes).map_err(|e| CliError::operational(e.to_string()))?;
            patched.container_kind = report.container_kind;
            patched.file_size = patched.bytes.len();
            patched.report = report;
            Some(info)
        } else {
            None
        };
        (patched, osd_info)
    };

    std::fs::write(&opts.out, &patched.bytes).map_err(|e| {
        CliError::operational(format!(
            "failed to write output {}: {e}",
            opts.out.display()
        ))
    })?;

    if json {
        let summary = PatchJsonSummary {
            input: opts.input.display().to_string(),
            output: opts.out.display().to_string(),
            container_kind: patched.container_kind,
            file_size: patched.file_size,
            code_len: patched.code_len,
            v3_mirror_synced: patched.v3_mirror_synced,
            edid_patched: patched.edid_patched,
            edid_file_offset: patched.edid_file_offset,
            osd_patched: osd_info.is_some(),
            osd_file_offset: osd_info.as_ref().map(|o| o.file_offset),
            osd_sha256: osd_info.as_ref().map(|o| o.sha256.as_str()),
            changes: &patched.changes,
            mscf_crc16: patched.mscf_crc16,
            header_sum: patched.header_sum,
            code_sum: patched.code_sum,
            full_sha256: &patched.report.full_sha256,
            code_sha256: &patched.report.code_sha256,
            mscf: patched.report.mscf.as_ref(),
        };
        output::print_json(&summary)?;
    } else {
        output::print_patch_summary(
            &opts.input.display().to_string(),
            &opts.out.display().to_string(),
            &patched,
            osd_info.as_ref(),
        );
    }

    Ok(())
}
