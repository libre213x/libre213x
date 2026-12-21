// SPDX-License-Identifier: GPL-2.0-only

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use ms213xtool::chip::{ChipError, Device};
use ms213xtool::hid::{DeviceSelector, HidTransport, Transport};
use ms213xtool::proto::cfg::{
    CONFIG_PRESETS, CfgDiffEntry, CfgKey, ConfigPreset, ConfigPresetInfo, MscfBody, MscfProfile,
    MscfSource, ProfileFormat, config_preset_names_csv, find_config_preset,
};
use ms213xtool::proto::wire::{NvsStatus, OpenCfgInfo, OpenCfgInfo2};

use crate::{CliError, ConfigCommand, ExportFormat};

#[derive(Debug, Clone)]
enum ResolvedGetKey {
    Policy(CfgKey),
    PuDef,
    Serial,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedSetOp {
    Single(CfgKey, u8),
    PuDef([u8; 4]),
}

fn parse_pu_def_list(s: &str) -> Result<[u8; 4], CliError> {
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(CliError::usage(format!(
            "invalid pu_def '{s}' (expected 4 comma-separated values B,C,H,S in 0..=100)"
        )));
    }
    let mut vals = [0u8; 4];
    for (idx, part) in parts.iter().enumerate() {
        let v = part.parse::<u8>().map_err(|_| {
            CliError::usage(format!(
                "invalid pu_def component '{part}' (expected 0..=100)"
            ))
        })?;
        let key = CfgKey::from_id(7 + idx as u8).expect("PU key id");
        key.validate_raw_value(v)
            .map_err(|e| CliError::usage(e.to_string()))?;
        vals[idx] = v;
    }
    Ok(vals)
}

fn resolve_get_key(name: &str) -> Result<ResolvedGetKey, CliError> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(k) = CfgKey::parse_name(&lower) {
        return Ok(ResolvedGetKey::Policy(k));
    }
    match lower.as_str() {
        "pu_def" | "pu-def" => Ok(ResolvedGetKey::PuDef),
        "serial" | "serial_override" | "serial-override" => Ok(ResolvedGetKey::Serial),
        _ => Err(CliError::usage(format!(
            "unknown config key '{name}' (valid keys: nosig_mode, raw_bypass_mode, sharpness, mjpeg_q_default, mjpeg_vehc_mode, spdif_out_mode, edid_mode, pu_brightness, pu_contrast, pu_hue, pu_saturation, aspect_mode, deinterlace, rgb_limit, low_latency, pu_def, serial)"
        ))),
    }
}

pub(crate) fn resolve_set_op(key: &str, value: &str) -> Result<ResolvedSetOp, CliError> {
    let lower = key.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "serial" | "serial_override" | "serial-override"
    ) {
        return Err(CliError::usage(
            "serial cannot be modified with set, patch it offline with `ms213xtool image patch --serial`",
        ));
    }
    if matches!(lower.as_str(), "pu_def" | "pu-def") {
        return Ok(ResolvedSetOp::PuDef(parse_pu_def_list(value)?));
    }
    let k = CfgKey::parse_name(&lower).ok_or_else(|| {
        CliError::usage(format!(
            "unknown writable config key '{key}' (valid keys: nosig_mode, raw_bypass_mode, sharpness, mjpeg_q_default, mjpeg_vehc_mode, spdif_out_mode, edid_mode, pu_brightness, pu_contrast, pu_hue, pu_saturation, aspect_mode, deinterlace, rgb_limit, low_latency, pu_def)"
        ))
    })?;
    let raw = k
        .parse_value(value)
        .map_err(|e| CliError::usage(e.to_string()))?;
    Ok(ResolvedSetOp::Single(k, raw))
}

pub(crate) fn parse_set_kv(raw: &str) -> Result<ResolvedSetOp, CliError> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err(CliError::usage(format!(
            "invalid --set '{raw}' (expected KEY=VAL, e.g. nosig_mode=hold_stream)"
        )));
    };
    let key = key.trim();
    let value = value.trim();
    if key.is_empty() || value.is_empty() {
        return Err(CliError::usage(format!(
            "invalid --set '{raw}' (expected non-empty KEY=VAL)"
        )));
    }
    resolve_set_op(key, value)
}

fn load_and_validate_profile(file: &Path) -> Result<MscfProfile, CliError> {
    let text = std::fs::read_to_string(file).map_err(|e| {
        CliError::operational(format!("failed to read profile {}: {e}", file.display()))
    })?;
    let ext = file.extension().and_then(|s| s.to_str());
    MscfProfile::parse_auto(&text, ext).map_err(|e| CliError::operational(e.to_string()))
}

fn resolve_export_format(
    explicit: Option<ExportFormat>,
    out_path: Option<&Path>,
    global_json: bool,
) -> ProfileFormat {
    if let Some(fmt) = explicit {
        return match fmt {
            ExportFormat::Json => ProfileFormat::Json,
            ExportFormat::Toml => ProfileFormat::Toml,
        };
    }
    if let Some(ext) = out_path
        .and_then(|p| p.extension())
        .and_then(|s| s.to_str())
    {
        if let Some(fmt) = ProfileFormat::from_extension(ext) {
            return fmt;
        }
    }
    if global_json {
        ProfileFormat::Json
    } else {
        ProfileFormat::Toml
    }
}

fn write_json_to<W: Write, T: Serialize>(w: &mut W, value: &T) -> Result<(), CliError> {
    let s = serde_json::to_string_pretty(value)
        .map_err(|e| CliError::operational(format!("JSON serialization failed: {e}")))?;
    writeln!(w, "{s}")?;
    Ok(())
}

#[derive(Debug, Serialize)]
struct ConfigGetAllJson<'a> {
    info: OpenCfgInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    info2: Option<OpenCfgInfo2>,
    live: &'a MscfBody,
}

#[derive(Debug, Serialize)]
struct ConfigGetOneJson {
    key: String,
    value: serde_json::Value,
}

#[derive(Debug, Serialize)]
struct ConfigSetOneJson {
    key: String,
    key_id: u8,
    raw_value: u8,
    applied_value: String,
    volatile: bool,
}

#[derive(Debug, Serialize)]
struct ConfigNvsJson {
    action: &'static str,
    saved: bool,
    volatile: bool,
    nvs: NvsStatus,
}

#[derive(Debug, Serialize)]
struct ConfigDiffJson {
    source: MscfSource,
    diffs: Vec<CfgDiffEntry>,
    profile: MscfProfile,
}

#[derive(Debug, Serialize)]
struct ConfigExportFileJson {
    output: String,
    format: &'static str,
    all: bool,
    profile: MscfProfile,
}

#[derive(Debug, Serialize)]
struct ConfigResetJson {
    reset: bool,
    volatile: bool,
}

fn resolve_preset(name: &str) -> Result<&'static ConfigPreset, CliError> {
    find_config_preset(name).ok_or_else(|| {
        CliError::usage(format!(
            "unknown config preset '{name}' (available: {})",
            config_preset_names_csv()
        ))
    })
}

fn format_config_presets_table() -> String {
    let mut out = String::new();
    let _ = std::fmt::Write::write_fmt(
        &mut out,
        format_args!("{:<12}  {}\n", "Preset", "Description"),
    );
    for p in CONFIG_PRESETS {
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "{:<12}  {}\n              ({})\n",
                p.name, p.description, p.summary
            ),
        );
    }
    out
}

fn write_preset_list<W: Write>(w: &mut W, json: bool) -> Result<(), CliError> {
    if json {
        let infos: Vec<ConfigPresetInfo> = CONFIG_PRESETS.iter().map(ConfigPreset::info).collect();
        write_json_to(w, &infos)
    } else {
        write!(w, "{}", format_config_presets_table())?;
        Ok(())
    }
}

fn write_preset_show<W: Write>(
    w: &mut W,
    preset: &'static ConfigPreset,
    json: bool,
) -> Result<(), CliError> {
    if json {
        write_json_to(w, &preset.info())
    } else {
        let toml = preset
            .profile()
            .to_toml_string()
            .map_err(|e| CliError::operational(e.to_string()))?;
        writeln!(w, "# Preset: {} - {}", preset.name, preset.description)?;
        write!(w, "{toml}")?;
        if !toml.ends_with('\n') {
            writeln!(w)?;
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
struct ConfigPresetApplyJson<'a> {
    preset: &'static str,
    description: &'static str,
    #[serde(flatten)]
    report: &'a ms213xtool::chip::ApplyProfileReport,
}

pub fn run(selector: &DeviceSelector, action: ConfigCommand, json: bool) -> Result<(), CliError> {
    // Handle strictly offline preset list/show without opening USB hardware.
    if let ConfigCommand::Preset {
        name: None,
        show: _,
    } = &action
    {
        let mut stdout = io::stdout().lock();
        return write_preset_list(&mut stdout, json);
    }
    if let ConfigCommand::Preset {
        name: Some(name),
        show: true,
    } = &action
    {
        let preset = resolve_preset(name)?;
        let mut stdout = io::stdout().lock();
        return write_preset_show(&mut stdout, preset, json);
    }

    // Fail fast on local argument/file validation before opening USB hardware.
    match &action {
        ConfigCommand::Get { key: Some(k) } => {
            let _ = resolve_get_key(k)?;
        }
        ConfigCommand::Set { key, value } => {
            let _ = resolve_set_op(key, value)?;
        }
        ConfigCommand::Import { file } => {
            let _ = load_and_validate_profile(file)?;
        }
        ConfigCommand::Preset {
            name: Some(name),
            show: false,
        } => {
            let _ = resolve_preset(name)?;
        }
        ConfigCommand::Get { key: None }
        | ConfigCommand::Diff
        | ConfigCommand::Export { .. }
        | ConfigCommand::Preset { .. }
        | ConfigCommand::Reset
        | ConfigCommand::Save
        | ConfigCommand::ResetSaved => {}
    }

    let transport = HidTransport::open(selector)?;
    let mut dev = Device::probe(transport)?;
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_with_device(&mut dev, action, json, &mut stdout, &mut stderr)
}

pub fn run_with_device<T: Transport, W1: Write, W2: Write>(
    dev: &mut Device<T>,
    action: ConfigCommand,
    json: bool,
    out: &mut W1,
    err: &mut W2,
) -> Result<(), CliError> {
    match action {
        ConfigCommand::Get { key } => {
            let resolved = key.as_deref().map(resolve_get_key).transpose()?;
            let info = dev
                .probe_open_cfg()?
                .ok_or(ChipError::OpenCfgNotSupported)?;
            let info2 = dev.info().open_cfg2;
            let live = dev.read_live_cfg()?;

            match resolved {
                None => {
                    if json {
                        write_json_to(
                            out,
                            &ConfigGetAllJson {
                                info,
                                info2,
                                live: &live,
                            },
                        )?;
                    } else {
                        let fw_ver = match info2 {
                            Some(i2) => {
                                format!("{}.{}.{}", info.fw_major, info.fw_minor, i2.fw_patch)
                            }
                            None => format!("{}.{}", info.fw_major, info.fw_minor),
                        };
                        let mut cap_names = info.caps.active_names();
                        if let Some(i2) = info2 {
                            cap_names.extend(i2.caps2.active_names());
                        }
                        let caps_str = if cap_names.is_empty() {
                            "none".to_string()
                        } else {
                            cap_names.join(", ")
                        };
                        writeln!(
                            out,
                            "Open FW:      target={} (0x{:02X}) fw={} schema=v{} source={} caps={}",
                            info.target,
                            info.target_id,
                            fw_ver,
                            info.schema_ver,
                            info.cfg_source,
                            caps_str
                        )?;
                        for k in CfgKey::ALL {
                            let raw = k.get_raw(&live);
                            writeln!(out, "{:<18} = {}", k.name(), k.format_raw_value(raw))?;
                        }
                        writeln!(
                            out,
                            "{:<18} = {}",
                            "serial",
                            live.serial_override.as_deref().unwrap_or("auto")
                        )?;
                    }
                }
                Some(ResolvedGetKey::Policy(k)) => {
                    let raw = k.get_raw(&live);
                    let formatted = k.format_raw_value(raw);
                    if json {
                        let value = match k {
                            CfgKey::Sharpness | CfgKey::SpdifOutMode => {
                                serde_json::Value::Bool(raw != 0)
                            }
                            CfgKey::RawBypassMode
                            | CfgKey::PuBrightness
                            | CfgKey::PuContrast
                            | CfgKey::PuHue
                            | CfgKey::PuSaturation => serde_json::Value::from(raw),
                            _ => serde_json::Value::String(formatted),
                        };
                        write_json_to(
                            out,
                            &ConfigGetOneJson {
                                key: k.name().to_string(),
                                value,
                            },
                        )?;
                    } else {
                        writeln!(out, "{} = {formatted}", k.name())?;
                    }
                }
                Some(ResolvedGetKey::PuDef) => {
                    if json {
                        write_json_to(
                            out,
                            &ConfigGetOneJson {
                                key: "pu_def".into(),
                                value: serde_json::json!(live.pu_def),
                            },
                        )?;
                    } else {
                        writeln!(out, "pu_def = {:?}", live.pu_def)?;
                    }
                }
                Some(ResolvedGetKey::Serial) => {
                    let s = live.serial_override.unwrap_or_else(|| "auto".into());
                    if json {
                        write_json_to(
                            out,
                            &ConfigGetOneJson {
                                key: "serial".into(),
                                value: serde_json::Value::String(s),
                            },
                        )?;
                    } else {
                        writeln!(out, "serial = {s}")?;
                    }
                }
            }
        }

        ConfigCommand::Set { key, value } => {
            let op = resolve_set_op(&key, &value)?;
            match op {
                ResolvedSetOp::Single(k, raw_val) => {
                    let applied = dev.set_cfg_key(k.id(), raw_val)?;
                    let formatted = k.format_raw_value(applied);
                    if json {
                        write_json_to(
                            out,
                            &ConfigSetOneJson {
                                key: k.name().to_string(),
                                key_id: k.id(),
                                raw_value: applied,
                                applied_value: formatted,
                                volatile: true,
                            },
                        )?;
                    } else {
                        writeln!(
                            out,
                            "Set {} = {formatted} (volatile RAM, reverts on replug)",
                            k.name()
                        )?;
                    }
                }
                ResolvedSetOp::PuDef(vals) => {
                    let profile = MscfProfile {
                        pu_def: Some(vals),
                        ..Default::default()
                    };
                    let report = dev.apply_cfg_profile(&profile)?;
                    if json {
                        write_json_to(out, &report)?;
                    } else {
                        writeln!(
                            out,
                            "Set pu_def = {:?} (volatile RAM, reverts on replug)",
                            vals
                        )?;
                    }
                }
            }
        }

        ConfigCommand::Diff => {
            let info = dev
                .probe_open_cfg()?
                .ok_or(ChipError::OpenCfgNotSupported)?;
            let live = dev.read_live_cfg()?;
            let default = dev.read_default_cfg()?;
            let diffs = live.diff_entries(&default);
            let profile = live.diff_profile(&default);

            if json {
                write_json_to(
                    out,
                    &ConfigDiffJson {
                        source: info.cfg_source,
                        diffs,
                        profile,
                    },
                )?;
            } else if diffs.is_empty() {
                writeln!(out, "No differences from compiled MSCF defaults.")?;
            } else {
                for d in &diffs {
                    writeln!(out, "{}: {} (default {})", d.key, d.live, d.default)?;
                }
            }
        }

        ConfigCommand::Export {
            out: out_path,
            format,
            all,
        } => {
            let live = dev.read_live_cfg()?;
            let profile = if all {
                live.to_full_profile()
            } else {
                let default = dev.read_default_cfg()?;
                live.diff_profile(&default)
            };

            let fmt = resolve_export_format(format, out_path.as_deref(), json);
            let rendered = match fmt {
                ProfileFormat::Json => profile
                    .to_json_pretty()
                    .map_err(|e| CliError::operational(e.to_string()))?,
                ProfileFormat::Toml => profile
                    .to_toml_string()
                    .map_err(|e| CliError::operational(e.to_string()))?,
            };
            let fmt_name = match fmt {
                ProfileFormat::Json => "json",
                ProfileFormat::Toml => "toml",
            };

            if let Some(path) = out_path {
                write_profile_file(&path, &rendered)?;
                if json {
                    write_json_to(
                        out,
                        &ConfigExportFileJson {
                            output: path.display().to_string(),
                            format: fmt_name,
                            all,
                            profile,
                        },
                    )?;
                } else {
                    writeln!(
                        out,
                        "Exported {} config ({fmt_name}) -> {}",
                        if all { "full" } else { "diff" },
                        path.display()
                    )?;
                }
            } else {
                write!(out, "{rendered}")?;
                if !rendered.ends_with('\n') {
                    writeln!(out)?;
                }
            }
        }

        ConfigCommand::Import { file } => {
            let profile = load_and_validate_profile(&file)?;
            let source_label = file.display().to_string();
            let report = dev.apply_cfg_profile(&profile)?;
            if !report.skipped_header_fields.is_empty() {
                writeln!(
                    err,
                    "warning: ignoring offline-only header/serial fields in runtime import (use `ms213xtool image patch`): {}",
                    report.skipped_header_fields.join(", ")
                )?;
            }
            if json {
                write_json_to(out, &report)?;
            } else if report.applied.is_empty() {
                writeln!(
                    out,
                    "No volatile RAM policy keys in {source_label} to apply."
                )?;
            } else {
                writeln!(
                    out,
                    "Applied {} key(s) from {source_label} to volatile RAM (reverts on replug):",
                    report.applied.len(),
                )?;
                for item in &report.applied {
                    writeln!(out, "  {} = {}", item.key, item.value)?;
                }
            }
        }

        ConfigCommand::Preset { name, show } => match name {
            None => write_preset_list(out, json)?,
            Some(name) => {
                let preset = resolve_preset(&name)?;
                if show {
                    write_preset_show(out, preset, json)?;
                } else {
                    let mut profile = preset.profile();
                    if dev
                        .info()
                        .open_cfg
                        .as_ref()
                        .is_some_and(|c| !c.caps.hdmi_tx)
                    {
                        profile.edid_mode = None;
                    }
                    let report = dev.apply_cfg_profile(&profile)?;
                    if json {
                        write_json_to(
                            out,
                            &ConfigPresetApplyJson {
                                preset: preset.name,
                                description: preset.description,
                                report: &report,
                            },
                        )?;
                    } else {
                        writeln!(
                            out,
                            "Applied preset '{}' ({}) to volatile RAM (reverts on replug):",
                            preset.name, preset.description
                        )?;
                        for item in &report.applied {
                            writeln!(out, "  {} = {}", item.key, item.value)?;
                        }
                        writeln!(
                            out,
                            "Tip: run `ms213xtool image patch <fw.bin> custom.bin --preset {}` to make permanent.",
                            preset.name
                        )?;
                    }
                }
            }
        },

        ConfigCommand::Reset => {
            dev.reset_ram_cfg()?;
            if json {
                write_json_to(
                    out,
                    &ConfigResetJson {
                        reset: true,
                        volatile: true,
                    },
                )?;
            } else {
                writeln!(out, "Volatile RAM config reset to compiled MSCF defaults.")?;
            }
        }

        ConfigCommand::Save => {
            let nvs = dev.save_cfg_nvs()?;
            if json {
                write_json_to(
                    out,
                    &ConfigNvsJson {
                        action: "save",
                        saved: true,
                        volatile: false,
                        nvs,
                    },
                )?;
            } else {
                let extras = match (nvs.mixer_saved, nvs.tx_saved) {
                    (true, true) => ", mixer, and TX settings",
                    (true, false) => " and mixer",
                    (false, true) => " and TX settings",
                    (false, false) => "",
                };
                writeln!(
                    out,
                    "Saved live config{extras} to SPI flash NVS (sector={}, slot={}, seq_lo={}).",
                    nvs.active_sector, nvs.active_slot, nvs.seq_lo
                )?;
            }
        }

        ConfigCommand::ResetSaved => {
            let nvs = dev.reset_saved_nvs()?;
            if json {
                write_json_to(
                    out,
                    &ConfigNvsJson {
                        action: "reset_saved",
                        saved: false,
                        volatile: false,
                        nvs,
                    },
                )?;
            } else {
                writeln!(
                    out,
                    "Erased saved SPI flash NVS and restored factory defaults."
                )?;
            }
        }
    }
    Ok(())
}

fn write_profile_file(path: &PathBuf, content: &str) -> Result<(), CliError> {
    let mut text = content.to_string();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    std::fs::write(path, text)
        .map_err(|e| CliError::operational(format!("failed to write {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ms213xtool::hid::{MockOpenCfg, MockTransport};
    use ms213xtool::proto::cfg::{
        AspectMode, CAP_ASPECT_MODE, CAP_HDMI_TX, CAP_S_SERIES, CAP_SPDIF_OUT, TARGET_MS2131,
        TARGET_MS2131S,
    };
    use ms213xtool::proto::chip::ChipModel;
    use ms213xtool::proto::wire::is_strictly_readonly_report;

    fn open_fw_device(cap_flags: u8, recovery: bool) -> Device<MockTransport> {
        let def = MscfBody {
            serial_override: Some("20260105".into()),
            ..Default::default()
        };
        let open_cfg =
            MockOpenCfg::new(TARGET_MS2131S, cap_flags, 0, 3, &def).with_recovery(recovery);
        let mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(open_cfg);
        Device::probe(mock).unwrap()
    }

    #[test]
    fn config_crud_diff_export_import_reset_roundtrip() {
        let mut dev = open_fw_device(CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES, false);
        let mut out = Vec::new();
        let mut err = Vec::new();

        run_with_device(&mut dev, ConfigCommand::Diff, false, &mut out, &mut err).unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("No differences")
        );
        assert!(err.is_empty());

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Set {
                key: "nosig_mode".into(),
                value: "hold_stream".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("Set nosig_mode = hold_stream")
        );

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Set {
                key: "raw_bypass_mode".into(),
                value: "3".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Set {
                key: "pu_brightness".into(),
                value: "62".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Get {
                key: Some("nosig_mode".into()),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out.clone()).unwrap().trim(),
            "nosig_mode = hold_stream"
        );

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Get { key: None },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let got_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(got_json["info"]["cfg_source"], "ram_override");
        assert_eq!(got_json["live"]["nosig_mode"], "hold_stream");
        assert_eq!(got_json["live"]["raw_bypass_mode"], 3);
        assert_eq!(got_json["live"]["pu_def"][0], 62);

        out.clear();
        run_with_device(&mut dev, ConfigCommand::Diff, false, &mut out, &mut err).unwrap();
        let diff_txt = String::from_utf8(out.clone()).unwrap();
        assert!(diff_txt.contains("nosig_mode: hold_stream (default colorbar)"));
        assert!(diff_txt.contains("raw_bypass_mode: 3 (default 0)"));
        assert!(diff_txt.contains("pu_brightness: 62 (default 50)"));
        assert!(!diff_txt.contains("sharpness:"));

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Export {
                out: None,
                format: Some(ExportFormat::Toml),
                all: false,
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let exported_toml = String::from_utf8(out.clone()).unwrap();
        let parsed_toml = MscfProfile::from_toml_str(&exported_toml).unwrap();
        assert_eq!(
            parsed_toml.nosig_mode,
            Some(ms213xtool::proto::cfg::NosigMode::HoldStream)
        );
        assert_eq!(parsed_toml.raw_bypass_mode, Some(3));
        assert_eq!(parsed_toml.pu_def, Some([62, 50, 50, 50]));
        assert_eq!(parsed_toml.sharpness, None);

        out.clear();
        run_with_device(&mut dev, ConfigCommand::Reset, false, &mut out, &mut err).unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("reset to compiled MSCF defaults")
        );
        out.clear();
        run_with_device(&mut dev, ConfigCommand::Diff, false, &mut out, &mut err).unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("No differences")
        );

        let dir = std::env::var_os("CARGO_TARGET_DIR")
            .filter(|p| !p.is_empty())
            .map(|p| PathBuf::from(p).join("unit_cfg_tmp"))
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("unit_cfg_tmp")))
            })
            .expect("resolve unit test target output directory");
        std::fs::create_dir_all(&dir).unwrap();
        let prof_path = dir.join("test_import_profile.toml");
        std::fs::write(
            &prof_path,
            "vid = \"0x345F\"\nserial = \"20269999\"\nnosig_mode = \"hold_stream\"\nmjpeg_q_default = \"q55\"\nspdif_out_mode = true\n",
        )
        .unwrap();
        out.clear();
        err.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Import {
                file: prof_path.clone(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let _ = std::fs::remove_file(&prof_path);
        let _ = std::fs::remove_dir(&dir);
        let warn_txt = String::from_utf8(err.clone()).unwrap();
        assert!(warn_txt.contains("warning:"));
        assert!(warn_txt.contains("vid"));
        assert!(warn_txt.contains("serial"));
        let live = dev.read_live_cfg().unwrap();
        assert_eq!(
            live.nosig_mode,
            ms213xtool::proto::cfg::NosigMode::HoldStream
        );
        assert_eq!(
            live.mjpeg_q_default,
            ms213xtool::proto::cfg::MjpegQDefault::Q55
        );
        assert!(live.spdif_out_mode);
    }

    #[test]
    fn config_refuses_stock_chip_and_recovery_mode_with_zero_writes() {
        for stall in [false, true] {
            let mock =
                MockTransport::for_model(ChipModel::Ms2131s).with_stall_unknown_opcode(stall);
            let mut dev = Device::probe(mock).unwrap();
            assert!(dev.info().open_cfg.is_none());

            let mut out = Vec::new();
            let mut err = Vec::new();
            let set_err = run_with_device(
                &mut dev,
                ConfigCommand::Set {
                    key: "nosig_mode".into(),
                    value: "hold_stream".into(),
                },
                false,
                &mut out,
                &mut err,
            )
            .unwrap_err();
            assert_eq!(set_err.code, 1);
            assert!(set_err.message.contains("stock firmware"));

            let reset_err =
                run_with_device(&mut dev, ConfigCommand::Reset, false, &mut out, &mut err)
                    .unwrap_err();
            assert_eq!(reset_err.code, 1);

            for rep in dev.transport().tx_log() {
                assert!(
                    is_strictly_readonly_report(rep),
                    "mutating report {:02X?} sent to stock chip!",
                    rep
                );
            }
        }

        let mut rec_dev = open_fw_device(CAP_HDMI_TX | CAP_S_SERIES, true);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let rec_err = run_with_device(
            &mut rec_dev,
            ConfigCommand::Set {
                key: "raw_bypass_mode".into(),
                value: "1".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap_err();
        assert_eq!(rec_err.code, 1);
        assert!(rec_err.message.contains("recovery"));
        for rep in rec_dev.transport().tx_log() {
            assert!(
                is_strictly_readonly_report(rep),
                "mutating report {:02X?} sent during recovery mode!",
                rep
            );
        }
    }

    #[test]
    fn config_aspect_mode_get_set_diff_and_cap_gate() {
        let mut v3_dev = open_fw_device(CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES, false);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let v3_err = run_with_device(
            &mut v3_dev,
            ConfigCommand::Set {
                key: "aspect_mode".into(),
                value: "aspect".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap_err();
        assert_eq!(v3_err.code, 1);
        assert!(v3_err.message.contains("CAP_ASPECT_MODE"));

        let v2_cfg = MockOpenCfg::new(
            TARGET_MS2131,
            CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_ASPECT_MODE,
            0,
            4,
            &MscfBody::default(),
        );
        let mut v2_dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131).with_open_cfg(v2_cfg))
                .unwrap();

        out.clear();
        run_with_device(
            &mut v2_dev,
            ConfigCommand::Set {
                key: "aspect_mode".into(),
                value: "aspect".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("Set aspect_mode = aspect")
        );

        out.clear();
        run_with_device(
            &mut v2_dev,
            ConfigCommand::Get {
                key: Some("aspect_mode".into()),
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let got: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(got["key"], "aspect_mode");
        assert_eq!(got["value"], "aspect");

        out.clear();
        run_with_device(&mut v2_dev, ConfigCommand::Diff, false, &mut out, &mut err).unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("aspect_mode: aspect (default stretch)")
        );

        out.clear();
        run_with_device(
            &mut v2_dev,
            ConfigCommand::Export {
                out: None,
                format: Some(ExportFormat::Toml),
                all: false,
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let parsed = MscfProfile::from_toml_str(&String::from_utf8(out).unwrap()).unwrap();
        assert_eq!(parsed.aspect_mode, Some(AspectMode::Aspect));
    }

    #[test]
    fn config_deinterlace_get_set_diff_export_works_on_v3_without_extra_caps() {
        use ms213xtool::proto::cfg::DeinterlaceMode;

        let mut dev = open_fw_device(CAP_HDMI_TX | CAP_S_SERIES, false);
        let mut out = Vec::new();
        let mut err = Vec::new();

        run_with_device(
            &mut dev,
            ConfigCommand::Set {
                key: "deinterlace".into(),
                value: "bypass".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("Set deinterlace = bypass")
        );

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Get {
                key: Some("deinterlace".into()),
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let got: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(got["key"], "deinterlace");
        assert_eq!(got["value"], "bypass");

        out.clear();
        run_with_device(&mut dev, ConfigCommand::Diff, false, &mut out, &mut err).unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("deinterlace: bypass (default auto)")
        );

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Export {
                out: None,
                format: Some(ExportFormat::Toml),
                all: false,
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let parsed = MscfProfile::from_toml_str(&String::from_utf8(out).unwrap()).unwrap();
        assert_eq!(parsed.deinterlace, Some(DeinterlaceMode::Bypass));
    }

    #[test]
    fn config_rgb_limit_and_low_latency_roundtrip_on_v2_and_v3() {
        use ms213xtool::proto::cfg::{LowLatencyMode, RgbLimitMode};

        let mut v3_dev = open_fw_device(CAP_HDMI_TX | CAP_S_SERIES, false);
        let mut out = Vec::new();
        let mut err = Vec::new();
        run_with_device(
            &mut v3_dev,
            ConfigCommand::Set {
                key: "rgb_limit".into(),
                value: "on".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("Set rgb_limit = on")
        );

        out.clear();
        run_with_device(
            &mut v3_dev,
            ConfigCommand::Set {
                key: "low_latency".into(),
                value: "genlock".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("Set low_latency = genlock")
        );

        out.clear();
        run_with_device(
            &mut v3_dev,
            ConfigCommand::Get {
                key: Some("low_latency".into()),
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let v3_got: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v3_got["key"], "low_latency");
        assert_eq!(v3_got["value"], "genlock");

        let mut v2_dev = open_fw_device(CAP_HDMI_TX | CAP_ASPECT_MODE, false);
        out.clear();
        run_with_device(
            &mut v2_dev,
            ConfigCommand::Set {
                key: "rgb_limit".into(),
                value: "off".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("Set rgb_limit = off")
        );

        out.clear();
        run_with_device(
            &mut v2_dev,
            ConfigCommand::Set {
                key: "low_latency".into(),
                value: "genlock".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();

        out.clear();
        run_with_device(
            &mut v2_dev,
            ConfigCommand::Get {
                key: Some("rgb_limit".into()),
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let got: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(got["key"], "rgb_limit");
        assert_eq!(got["value"], "off");

        out.clear();
        run_with_device(&mut v2_dev, ConfigCommand::Diff, false, &mut out, &mut err).unwrap();
        let diff_txt = String::from_utf8(out.clone()).unwrap();
        assert!(diff_txt.contains("rgb_limit: off (default auto)"));
        assert!(diff_txt.contains("low_latency: genlock (default auto)"));

        out.clear();
        run_with_device(
            &mut v2_dev,
            ConfigCommand::Export {
                out: None,
                format: Some(ExportFormat::Toml),
                all: false,
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let parsed = MscfProfile::from_toml_str(&String::from_utf8(out).unwrap()).unwrap();
        assert_eq!(parsed.rgb_limit, Some(RgbLimitMode::Off));
        assert_eq!(parsed.low_latency, Some(LowLatencyMode::Genlock));
    }

    #[test]
    fn config_get_displays_cold_reset_cap2_in_text_and_json() {
        use ms213xtool::hid::{DeviceInfo, TransportError};
        use ms213xtool::proto::cfg::CAP2_COLD_RESET;
        use ms213xtool::proto::wire::{
            BULK_REPORT_LEN, CFG_SUB_GET_INFO2, FEATURE_REPORT_LEN, Framing, OP_OPEN_CFG,
            OPEN_CFG_ACK_MASK, PAYLOAD_LEN,
        };

        struct Info2Transport {
            inner: MockTransport,
            cap2: u8,
            fw_patch: u8,
        }

        impl Transport for Info2Transport {
            fn framing(&self) -> Framing {
                self.inner.framing()
            }
            fn has_bulk_report3(&self) -> bool {
                self.inner.has_bulk_report3()
            }
            fn device_info(&self) -> &DeviceInfo {
                self.inner.device_info()
            }
            fn unshifted_report1(&self) -> bool {
                self.inner.unshifted_report1()
            }
            fn set_unshifted_report1(&mut self, enabled: bool) {
                self.inner.set_unshifted_report1(enabled);
            }
            fn xfer8(
                &mut self,
                report: &[u8; FEATURE_REPORT_LEN],
            ) -> Result<[u8; FEATURE_REPORT_LEN], TransportError> {
                if report[1] == OP_OPEN_CFG && report[2] == CFG_SUB_GET_INFO2 {
                    return Ok([
                        self.inner.framing().report_id(),
                        OP_OPEN_CFG,
                        CFG_SUB_GET_INFO2 | OPEN_CFG_ACK_MASK,
                        self.cap2,
                        self.fw_patch,
                        0,
                        0,
                        0,
                        0,
                    ]);
                }
                self.inner.xfer8(report)
            }
            fn bulk_read_flash_chunk(
                &mut self,
                arm_report: &[u8; FEATURE_REPORT_LEN],
                buf: &mut [u8; BULK_REPORT_LEN],
            ) -> Result<usize, TransportError> {
                self.inner.bulk_read_flash_chunk(arm_report, buf)
            }
            fn send_flash_cmd(
                &mut self,
                report: &[u8; FEATURE_REPORT_LEN],
            ) -> Result<(), TransportError> {
                self.inner.send_flash_cmd(report)
            }
            fn bulk_write_flash_chunk(
                &mut self,
                arm_report: &[u8; FEATURE_REPORT_LEN],
                payload_report: &[u8; BULK_REPORT_LEN],
            ) -> Result<(), TransportError> {
                self.inner
                    .bulk_write_flash_chunk(arm_report, payload_report)
            }
            fn read_flash_8_unshifted(
                &mut self,
                offset: u32,
            ) -> Result<[u8; PAYLOAD_LEN], TransportError> {
                self.inner.read_flash_8_unshifted(offset)
            }
            fn send_raw_device_feature(
                &mut self,
                req_type: u8,
                w_index: u16,
                report: &[u8; FEATURE_REPORT_LEN],
            ) -> Result<(), TransportError> {
                self.inner
                    .send_raw_device_feature(req_type, w_index, report)
            }
        }

        let open_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES,
            0,
            5,
            &MscfBody::default(),
        );
        let transport = Info2Transport {
            inner: MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(open_cfg),
            cap2: CAP2_COLD_RESET,
            fw_patch: 1,
        };
        let mut dev = Device::probe(transport).unwrap();
        assert!(dev.info().supports_cold_reset());

        let mut out = Vec::new();
        let mut err = Vec::new();
        run_with_device(
            &mut dev,
            ConfigCommand::Get { key: None },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let txt = String::from_utf8(out.clone()).unwrap();
        assert!(txt.contains(
            "Open FW:      target=ms2131s (0x33) fw=0.5.1 schema=v1 source=code_default caps=hdmi_tx, spdif_out, s_series, cold_reset"
        ));

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Get { key: None },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let json_val: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(json_val["info2"]["caps2"]["raw"], 0x01);
        assert_eq!(json_val["info2"]["caps2"]["cold_reset"], true);
        assert_eq!(json_val["info2"]["fw_patch"], 1);
    }

    #[test]
    fn config_preset_hsdaoh_applies_in_one_command_and_lists_offline() {
        let mut dev = open_fw_device(CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES, false);
        let mut out = Vec::new();
        let mut err = Vec::new();

        run_with_device(
            &mut dev,
            ConfigCommand::Preset {
                name: None,
                show: false,
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let list_txt = String::from_utf8(out.clone()).unwrap();
        assert!(list_txt.contains("hsdaoh"));
        assert!(list_txt.contains("raw_bypass=3"));

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Preset {
                name: Some("hsdaoh".into()),
                show: true,
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let show_txt = String::from_utf8(out.clone()).unwrap();
        assert!(show_txt.contains("raw_bypass_mode = 3"));
        assert!(show_txt.contains("nosig_mode = \"hold_stream\""));

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Preset {
                name: Some("hsdaoh".into()),
                show: false,
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let apply_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(apply_json["preset"], "hsdaoh");
        assert_eq!(apply_json["volatile"], true);

        let live = dev.read_live_cfg().unwrap();
        assert_eq!(live.raw_bypass_mode, 3);
        assert!(!live.sharpness);
        assert_eq!(live.pu_def, [50, 50, 50, 50]);
        assert_eq!(
            live.nosig_mode,
            ms213xtool::proto::cfg::NosigMode::HoldStream
        );
        assert_eq!(live.edid_mode, ms213xtool::proto::cfg::EdidMode::Fallback);
        assert_eq!(
            live.deinterlace,
            ms213xtool::proto::cfg::DeinterlaceMode::Bypass
        );

        // Also test `config preset default` round-trip back to defaults.
        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Preset {
                name: Some("default".into()),
                show: false,
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let live_def = dev.read_live_cfg().unwrap();
        assert_eq!(live_def.raw_bypass_mode, 0);
        assert_eq!(
            live_def.nosig_mode,
            ms213xtool::proto::cfg::NosigMode::Colorbar
        );
        assert_eq!(live_def.edid_mode, ms213xtool::proto::cfg::EdidMode::Auto);
        assert_eq!(
            live_def.deinterlace,
            ms213xtool::proto::cfg::DeinterlaceMode::Auto
        );

        // TX-less MS2130S (!CAP_HDMI_TX) skips edid_mode in preset hsdaoh while still
        // rejecting explicit `config set edid_mode fallback`.
        use ms213xtool::proto::cfg::{EdidMode, TARGET_MS2130S};
        let cfg_30s = MockOpenCfg::new(TARGET_MS2130S, CAP_S_SERIES, 0, 6, &MscfBody::default());
        let mut dev_30s =
            Device::probe(MockTransport::for_model(ChipModel::Ms2130s).with_open_cfg(cfg_30s))
                .unwrap();
        out.clear();
        run_with_device(
            &mut dev_30s,
            ConfigCommand::Preset {
                name: Some("hsdaoh".into()),
                show: false,
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let val_30s: serde_json::Value = serde_json::from_slice(&out).unwrap();
        let applied_keys: Vec<&str> = val_30s["applied"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["key"].as_str())
            .collect();
        assert!(!applied_keys.contains(&"edid_mode"));
        let live_30s = dev_30s.read_live_cfg().unwrap();
        assert_eq!(live_30s.raw_bypass_mode, 3);
        assert_eq!(live_30s.edid_mode, EdidMode::Auto);

        let err_edid = run_with_device(
            &mut dev_30s,
            ConfigCommand::Set {
                key: "edid_mode".into(),
                value: "fallback".into(),
            },
            false,
            &mut out,
            &mut err,
        )
        .unwrap_err();
        assert_eq!(err_edid.code, 1);
    }

    #[test]
    fn config_nvs_save_reset_saved_and_flash_nvs_reporting() {
        use ms213xtool::proto::cfg::{CAP_FLASH_SAVE, NvsErr};

        let caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_FLASH_SAVE | CAP_S_SERIES;
        let mut dev = open_fw_device(caps, false);
        let mut out = Vec::new();
        let mut err = Vec::new();

        // config set then config save
        run_with_device(
            &mut dev,
            ConfigCommand::Set {
                key: "nosig_mode".into(),
                value: "hold_stream".into(),
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let set_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(set_json["volatile"], true);

        out.clear();
        run_with_device(&mut dev, ConfigCommand::Save, true, &mut out, &mut err).unwrap();
        let save_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(save_json["action"], "save");
        assert_eq!(save_json["saved"], true);
        assert_eq!(save_json["volatile"], false);
        assert_eq!(save_json["nvs"]["has_saved"], true);
        assert_eq!(save_json["nvs"]["active_slot"], 0);
        assert_eq!(save_json["nvs"]["seq_lo"], 1);

        // config get reports source=flash_nvs and flash_save cap in text & JSON
        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Get { key: None },
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let get_txt = String::from_utf8(out.clone()).unwrap();
        assert!(get_txt.contains("source=flash_nvs"));
        assert!(get_txt.contains("flash_save"));

        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Get { key: None },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let get_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(get_json["info"]["cfg_source"], "flash_nvs");
        assert_eq!(get_json["info"]["caps"]["flash_save"], true);

        // config preset hsdaoh then config save
        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::Preset {
                name: Some("hsdaoh".into()),
                show: false,
            },
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let preset_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(preset_json["preset"], "hsdaoh");
        assert_eq!(preset_json["volatile"], true);

        out.clear();
        run_with_device(&mut dev, ConfigCommand::Save, false, &mut out, &mut err).unwrap();
        assert!(
            String::from_utf8(out.clone())
                .unwrap()
                .contains("Saved live config")
        );
        assert_eq!(dev.read_nvs_status().unwrap().seq_lo, 2);

        // config reset-saved
        out.clear();
        run_with_device(
            &mut dev,
            ConfigCommand::ResetSaved,
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        let rst_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(rst_json["action"], "reset_saved");
        assert_eq!(rst_json["saved"], false);
        assert_eq!(rst_json["nvs"]["has_saved"], false);
        assert_eq!(
            dev.probe_open_cfg().unwrap().unwrap().cfg_source,
            MscfSource::CodeDefault
        );

        // Undersized flash returns operational error (code 1)
        let small_cfg = MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default())
            .with_nvs_flash_ok(false);
        let mut small_dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(small_cfg))
                .unwrap();
        let err_sz = run_with_device(
            &mut small_dev,
            ConfigCommand::Save,
            false,
            &mut out,
            &mut err,
        )
        .unwrap_err();
        assert_eq!(err_sz.code, 1);

        let busy_cfg = MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default())
            .with_nvs_forced_last_err(NvsErr::CodecBusy.to_raw());
        let mut busy_dev =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(busy_cfg))
                .unwrap();
        let err_busy = run_with_device(
            &mut busy_dev,
            ConfigCommand::Save,
            false,
            &mut out,
            &mut err,
        )
        .unwrap_err();
        assert_eq!(err_busy.code, 1);
    }
}
