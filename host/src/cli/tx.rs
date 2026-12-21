// SPDX-License-Identifier: GPL-2.0-only

use serde::Serialize;

use ms213xtool::chip::Device;
use ms213xtool::hid::{DeviceSelector, HidTransport, Transport};
use ms213xtool::proto::cfg::{
    TX_AUD_F_LR_SWAP, TX_AUD_F_MUTE, TX_BLANK_OPT_GCP_AVMUTE, TX_BLANK_OPT_MUTE_AUD,
    TX_BLANK_OPT_P21_BTN, TxAudSrc, TxBlankRequest, TxBlankScope, TxCtrlState, TxHdrMode,
    TxOutMode, TxParam, TxVsifMode, matching_cap_pattern_for_rgb, parse_bool_str,
    parse_cap_pattern, parse_rgb_color,
};

use crate::{CliError, TxCommand, TxScopeArg, output};

#[derive(Debug, Clone, Serialize)]
struct TxStatusOutput {
    scope: TxBlankScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    privacy_warning: Option<String>,
    state: TxCtrlState,
}

#[derive(Debug, Clone, Serialize)]
struct TxBlankOutput {
    scope: TxBlankScope,
    volatile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    privacy_warning: Option<String>,
    state: TxCtrlState,
}

#[derive(Debug, Clone, Serialize)]
struct TxUpdateOutput {
    action: &'static str,
    volatile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    privacy_warning: Option<String>,
    state: TxCtrlState,
}

/// Format an unmistakable persistent multi-line ASCII warning banner for partial privacy states.
pub fn format_privacy_warning_banner(warning: &str) -> String {
    format!(
        "======================================================================\n\
         !!! {warning} !!!\n\
         ======================================================================"
    )
}

/// Parse TX audio volume: `bypass`, `0..=255` / `0x..`, or `-XdB` (`0.5 dB/step`).
pub fn parse_tx_vol(raw: &str) -> Result<u8, CliError> {
    let s = raw.trim();
    let lower = s.to_ascii_lowercase();
    if lower == "bypass" || lower == "unity" || lower == "0db" || lower == "0.0db" {
        return Ok(0);
    }
    if let Some(db_str) = lower.strip_suffix("db") {
        let db: f32 = db_str.trim().parse().map_err(|_| {
            CliError::usage(format!(
                "invalid TX volume '{raw}' (expected bypass, 0..=255, or -XdB such as -6dB / -12.5dB)"
            ))
        })?;
        if !db.is_finite() || !(-127.5..=0.0).contains(&db) {
            return Err(CliError::usage(format!(
                "TX volume '{raw}' out of range (expected -127.5dB..=0dB)"
            )));
        }
        let steps = (-db * 2.0).round();
        if !(0.0..=255.0).contains(&steps) {
            return Err(CliError::usage(format!(
                "TX volume '{raw}' out of range (expected 0..=255)"
            )));
        }
        return Ok(steps as u8);
    }
    let val = if let Some(hex) = lower.strip_prefix("0x") {
        u8::from_str_radix(hex, 16)
    } else {
        lower.parse::<u8>()
    }
    .map_err(|_| {
        CliError::usage(format!(
            "invalid TX volume '{raw}' (expected bypass, 0..=255, 0x00..=0xFF, or -XdB)"
        ))
    })?;
    Ok(val)
}

/// Format a one-line summary suitable for `ms213xtool status` and `status -w`.
pub fn format_tx_compact_line(st: &TxCtrlState, has_hdmi_tx: bool) -> String {
    let scope = st.privacy_scope(has_hdmi_tx);
    let mut parts = vec![format!("scope={scope}")];
    if has_hdmi_tx {
        parts.push(format!(
            "loopout={}",
            if st.tx_blank_en {
                format!(
                    "BLANK(#{:02X}{:02X}{:02X})",
                    st.blank_rgb[0], st.blank_rgb[1], st.blank_rgb[2]
                )
            } else {
                "LIVE".to_string()
            }
        ));
    }
    parts.push(format!(
        "capture={}",
        if st.cap_blank_en {
            format!("BLANK({},0x{:02X})", st.cap_pattern_name, st.cap_pattern)
        } else {
            "LIVE".to_string()
        }
    ));
    if has_hdmi_tx && st.avmute_en {
        parts.push("avmute=ON".to_string());
    }
    if st.freeze_frame {
        parts.push("freeze=ON".to_string());
    }
    parts.join(", ")
}

/// Format full human-readable TX loop-out and privacy control state.
pub fn format_tx_state(st: &TxCtrlState, has_hdmi_tx: bool, is_s_series: bool) -> String {
    let scope = st.privacy_scope(has_hdmi_tx);
    let mut out = String::new();
    if let Some(warn) = st.partial_privacy_warning(has_hdmi_tx) {
        out.push_str(&format_privacy_warning_banner(&warn));
        out.push('\n');
    }
    out.push_str(&format!("Privacy Scope:   {scope}\n"));
    if has_hdmi_tx {
        out.push_str(&format!(
            "HDMI Loop-Out:   {} (HPD={}, active={}, mode={}{})\n",
            if st.tx_blank_en { "BLANKED" } else { "LIVE" },
            if st.tx_hpd { "high" } else { "low" },
            if st.tx_active { "yes" } else { "no" },
            st.out_mode,
            if st.tx_is_dvi { ", DVI" } else { ", HDMI" }
        ));
        out.push_str(&format!(
            "Blank Color:     #{:02X}{:02X}{:02X} (R={}, G={}, B={})\n",
            st.blank_rgb[0],
            st.blank_rgb[1],
            st.blank_rgb[2],
            st.blank_rgb[0],
            st.blank_rgb[1],
            st.blank_rgb[2]
        ));
    }
    out.push_str(&format!(
        "USB Capture:     {} (pattern={} / 0x{:02X})\n",
        if st.cap_blank_en { "BLANKED" } else { "LIVE" },
        st.cap_pattern_name,
        st.cap_pattern
    ));
    out.push_str(&format!(
        "Blank Options:   mute_audio={}, gcp_avmute={}, p21_button={}\n",
        if st.blank_mute_aud { "on" } else { "off" },
        if st.blank_gcp_avmute { "on" } else { "off" },
        if st.p21_btn_en { "on" } else { "off" }
    ));
    if has_hdmi_tx {
        out.push_str(&format!(
            "AVMUTE / Info:   avmute={}, auto_avmute={}, hdr={}, vsif={}\n",
            if st.avmute_en { "on" } else { "off" },
            if st.auto_avmute { "on" } else { "off" },
            st.hdr_mode,
            st.vsif_mode
        ));
        let vol_desc = match st.aud_vol_db {
            Some(db) => format!("{} ({db:+.1} dB)", st.aud_vol),
            None => "0 (bypass / 0.0 dB)".to_string(),
        };
        if is_s_series {
            out.push_str(&format!(
                "TX Audio:        src={}, vol={}, mute={}, lr_swap={}\n",
                st.aud_src,
                vol_desc,
                if st.tx_aud_mute { "muted" } else { "unmuted" },
                if st.aud_lr_swap { "swapped" } else { "normal" }
            ));
        } else {
            out.push_str(&format!(
                "TX Audio:        vol={}, mute={}, lr_swap={}\n",
                vol_desc,
                if st.tx_aud_mute { "muted" } else { "unmuted" },
                if st.aud_lr_swap { "swapped" } else { "normal" }
            ));
        }
    }
    out.push_str(&format!(
        "Freeze Frame:    {}\n",
        if st.freeze_frame { "frozen" } else { "off" }
    ));
    out
}

fn validate_command_offline(action: &TxCommand) -> Result<(), CliError> {
    match action {
        TxCommand::Status | TxCommand::Reset => Ok(()),
        TxCommand::Blank {
            color,
            scope,
            cap_pattern,
            button,
            ..
        } => {
            let is_off_color = color.as_deref().is_some_and(|c| {
                let l = c.trim().to_ascii_lowercase();
                l == "off" || l == "none"
            });
            if is_off_color {
                if let Some(sc) = scope {
                    if *sc != TxScopeArg::Off {
                        return Err(CliError::usage(
                            "cannot combine 'off' with a non-off --scope",
                        ));
                    }
                }
            } else if let Some(c) = color {
                let _ = parse_rgb_color(c).map_err(CliError::usage)?;
            }
            if let Some(p) = cap_pattern {
                let _ = parse_cap_pattern(p).map_err(CliError::usage)?;
            }
            if let Some(b) = button {
                let _ = parse_bool_str("button", b).map_err(|e| CliError::usage(e.to_string()))?;
            }
            Ok(())
        }
        TxCommand::AudioSrc { src } => {
            let _: TxAudSrc = src.parse().map_err(CliError::usage)?;
            Ok(())
        }
        TxCommand::AudioVol { vol, mute, swap_lr } => {
            if vol.is_none() && mute.is_none() && swap_lr.is_none() {
                return Err(CliError::usage(
                    "tx audio-vol requires <VOL>, --mute <on|off>, or --swap-lr <on|off>",
                ));
            }
            if let Some(v) = vol {
                let _ = parse_tx_vol(v)?;
            }
            if let Some(m) = mute {
                let _ = parse_bool_str("mute", m).map_err(|e| CliError::usage(e.to_string()))?;
            }
            if let Some(sw) = swap_lr {
                let _ =
                    parse_bool_str("swap-lr", sw).map_err(|e| CliError::usage(e.to_string()))?;
            }
            Ok(())
        }
        TxCommand::Avmute { state, auto } => {
            if state.is_none() && auto.is_none() {
                return Err(CliError::usage(
                    "tx avmute requires <on|off> and/or --auto <on|off>",
                ));
            }
            if let Some(s) = state {
                let _ = parse_bool_str("avmute", s).map_err(|e| CliError::usage(e.to_string()))?;
            }
            if let Some(a) = auto {
                let _ = parse_bool_str("auto", a).map_err(|e| CliError::usage(e.to_string()))?;
            }
            Ok(())
        }
        TxCommand::Hdr { mode } => {
            let _: TxHdrMode = mode.parse().map_err(CliError::usage)?;
            Ok(())
        }
        TxCommand::Vsif { mode } => {
            let _: TxVsifMode = mode.parse().map_err(CliError::usage)?;
            Ok(())
        }
        TxCommand::Dvi { mode } => {
            let _: TxOutMode = mode.parse().map_err(CliError::usage)?;
            Ok(())
        }
    }
}

pub fn run_with_device<T: Transport>(
    dev: &mut Device<T>,
    action: TxCommand,
    json: bool,
) -> Result<(), CliError> {
    validate_command_offline(&action)?;

    let has_hdmi_tx = dev.info().open_cfg.as_ref().is_some_and(|c| c.caps.hdmi_tx);
    let is_s_series = dev
        .info()
        .open_cfg
        .as_ref()
        .is_some_and(|c| c.caps.s_series);

    match action {
        TxCommand::Status => {
            let st = dev.read_tx_ctrl()?;
            let scope = st.privacy_scope(has_hdmi_tx);
            let privacy_warning = st.partial_privacy_warning(has_hdmi_tx);
            if json {
                output::print_json(&TxStatusOutput {
                    scope,
                    privacy_warning,
                    state: st,
                })?;
            } else {
                print!("{}", format_tx_state(&st, has_hdmi_tx, is_s_series));
            }
            Ok(())
        }
        TxCommand::Blank {
            color,
            scope,
            cap_pattern,
            mute_audio,
            no_mute_audio,
            gcp_avmute,
            no_gcp_avmute,
            button,
        } => {
            let is_off_color = color.as_deref().is_some_and(|c| {
                let l = c.trim().to_ascii_lowercase();
                l == "off" || l == "none"
            });
            let eff_scope = if is_off_color {
                TxBlankScope::Off
            } else {
                match scope.unwrap_or(TxScopeArg::Both) {
                    TxScopeArg::Both => TxBlankScope::Both,
                    TxScopeArg::Loopout => TxBlankScope::Loopout,
                    TxScopeArg::Capture => TxBlankScope::Capture,
                    TxScopeArg::Off => TxBlankScope::Off,
                }
            };
            let rgb = if is_off_color {
                None
            } else {
                match color {
                    Some(ref c) => Some(parse_rgb_color(c).map_err(CliError::usage)?),
                    None => None,
                }
            };

            let parsed_button = if let Some(ref btn_str) = button {
                let btn_en = parse_bool_str("button", btn_str)
                    .map_err(|e| CliError::usage(e.to_string()))?;
                if btn_en && !is_s_series {
                    return Err(CliError::operational(
                        "P2.1 privacy button (--button on) requires S-series hardware (MS2130S/MS2131S)",
                    ));
                }
                Some(btn_en)
            } else {
                None
            };

            let need_opts = mute_audio || no_mute_audio || gcp_avmute || no_gcp_avmute;
            let need_cur = need_opts || parsed_button.is_some();
            let cur = if need_cur {
                Some(dev.read_tx_ctrl()?)
            } else {
                None
            };

            // Apply capture pattern BEFORE atomic SET_BLANK to avoid flashing a stale pattern.
            // If no explicit --cap-pattern is passed and the requested RGB matches one of the 5
            // shared HW solid colors (white/black/blue/green/red), sync USB capture automatically
            // so loop-out and capture display the exact same solid screen.
            if let Some(ref pat_str) = cap_pattern {
                let pat = parse_cap_pattern(pat_str).map_err(CliError::usage)?;
                let _ = dev.set_tx_param(TxParam::CapPattern, pat)?;
            } else if let Some(pat) = rgb.and_then(matching_cap_pattern_for_rgb) {
                let _ = dev.set_tx_param(TxParam::CapPattern, pat)?;
            }

            let opts = if need_opts {
                let c = cur.as_ref().ok_or_else(|| {
                    CliError::operational("internal error: missing TX control state")
                })?;
                let mute = if mute_audio {
                    true
                } else if no_mute_audio {
                    false
                } else {
                    c.blank_mute_aud
                };
                let gcp = if gcp_avmute {
                    true
                } else if no_gcp_avmute {
                    false
                } else {
                    c.blank_gcp_avmute
                };
                Some((mute, gcp))
            } else {
                None
            };

            if let Some(btn_en) = parsed_button {
                let c = cur.as_ref().ok_or_else(|| {
                    CliError::operational("internal error: missing TX control state")
                })?;
                let (mute, gcp) = opts.unwrap_or((c.blank_mute_aud, c.blank_gcp_avmute));
                let mut bo = 0u8;
                if mute {
                    bo |= TX_BLANK_OPT_MUTE_AUD;
                }
                if gcp {
                    bo |= TX_BLANK_OPT_GCP_AVMUTE;
                }
                if btn_en {
                    bo |= TX_BLANK_OPT_P21_BTN;
                }
                let _ = dev.set_tx_param(TxParam::BlankOpts, bo)?;
            }

            let (tx_blank_en, cap_blank_en) = match eff_scope {
                TxBlankScope::Both => (has_hdmi_tx, true),
                TxBlankScope::Loopout => (true, false),
                TxBlankScope::Capture => (false, true),
                TxBlankScope::Off => (false, false),
            };

            let req = TxBlankRequest {
                tx_blank_en,
                cap_blank_en,
                rgb,
                opts,
            };
            let st = dev.set_tx_blank(&req)?;
            let actual_scope = st.privacy_scope(has_hdmi_tx);
            let privacy_warning = st.partial_privacy_warning(has_hdmi_tx);

            if json {
                output::print_json(&TxBlankOutput {
                    scope: actual_scope,
                    volatile: true,
                    privacy_warning,
                    state: st,
                })?;
            } else {
                print!("{}", format_tx_state(&st, has_hdmi_tx, is_s_series));
            }
            Ok(())
        }
        TxCommand::AudioSrc { src } => {
            let parsed: TxAudSrc = src.parse().map_err(CliError::usage)?;
            let _ = dev.set_tx_param(TxParam::AudSrc, parsed.to_raw())?;
            emit_tx_update(dev, "audio_src", has_hdmi_tx, is_s_series, json)
        }
        TxCommand::AudioVol { vol, mute, swap_lr } => {
            if let Some(ref v) = vol {
                let raw = parse_tx_vol(v)?;
                let _ = dev.set_tx_param(TxParam::AudVol, raw)?;
            }
            if mute.is_some() || swap_lr.is_some() {
                let cur = dev.read_tx_ctrl()?;
                let new_mute = match mute {
                    Some(ref m) => {
                        parse_bool_str("mute", m).map_err(|e| CliError::usage(e.to_string()))?
                    }
                    None => cur.tx_aud_mute,
                };
                let new_swap = match swap_lr {
                    Some(ref sw) => {
                        parse_bool_str("swap-lr", sw).map_err(|e| CliError::usage(e.to_string()))?
                    }
                    None => cur.aud_lr_swap,
                };
                let mut flags = 0u8;
                if new_mute {
                    flags |= TX_AUD_F_MUTE;
                }
                if new_swap {
                    flags |= TX_AUD_F_LR_SWAP;
                }
                let _ = dev.set_tx_param(TxParam::AudFlags, flags)?;
            }
            emit_tx_update(dev, "audio_vol", has_hdmi_tx, is_s_series, json)
        }
        TxCommand::Avmute { state, auto } => {
            if let Some(ref s) = state {
                let on = parse_bool_str("avmute", s).map_err(|e| CliError::usage(e.to_string()))?;
                let _ = dev.set_tx_param(TxParam::Avmute, u8::from(on))?;
            }
            if let Some(ref a) = auto {
                let on = parse_bool_str("auto", a).map_err(|e| CliError::usage(e.to_string()))?;
                let _ = dev.set_tx_param(TxParam::AutoAvmute, u8::from(on))?;
            }
            emit_tx_update(dev, "avmute", has_hdmi_tx, is_s_series, json)
        }
        TxCommand::Hdr { mode } => {
            let parsed: TxHdrMode = mode.parse().map_err(CliError::usage)?;
            let _ = dev.set_tx_param(TxParam::HdrMode, parsed.to_raw())?;
            emit_tx_update(dev, "hdr", has_hdmi_tx, is_s_series, json)
        }
        TxCommand::Vsif { mode } => {
            let parsed: TxVsifMode = mode.parse().map_err(CliError::usage)?;
            let _ = dev.set_tx_param(TxParam::VsifMode, parsed.to_raw())?;
            emit_tx_update(dev, "vsif", has_hdmi_tx, is_s_series, json)
        }
        TxCommand::Dvi { mode } => {
            let parsed: TxOutMode = mode.parse().map_err(CliError::usage)?;
            let _ = dev.set_tx_param(TxParam::OutMode, parsed.to_raw())?;
            emit_tx_update(dev, "dvi", has_hdmi_tx, is_s_series, json)
        }
        TxCommand::Reset => {
            let st = dev.reset_tx_ctrl()?;
            let privacy_warning = st.partial_privacy_warning(has_hdmi_tx);
            if json {
                output::print_json(&TxUpdateOutput {
                    action: "reset",
                    volatile: true,
                    privacy_warning,
                    state: st,
                })?;
            } else {
                println!("Reset TX loop-out and privacy settings to defaults (volatile RAM).");
                print!("{}", format_tx_state(&st, has_hdmi_tx, is_s_series));
            }
            Ok(())
        }
    }
}

fn emit_tx_update<T: Transport>(
    dev: &mut Device<T>,
    action: &'static str,
    has_hdmi_tx: bool,
    is_s_series: bool,
    json: bool,
) -> Result<(), CliError> {
    let st = dev.read_tx_ctrl()?;
    let privacy_warning = st.partial_privacy_warning(has_hdmi_tx);
    if json {
        output::print_json(&TxUpdateOutput {
            action,
            volatile: true,
            privacy_warning,
            state: st,
        })?;
    } else {
        print!("{}", format_tx_state(&st, has_hdmi_tx, is_s_series));
    }
    Ok(())
}

pub fn run(
    selector: &DeviceSelector,
    action: Option<TxCommand>,
    json: bool,
) -> Result<(), CliError> {
    let action = action.unwrap_or(TxCommand::Status);
    validate_command_offline(&action)?;

    let transport = HidTransport::open(selector)?;
    let mut dev = Device::probe(transport)?;
    run_with_device(&mut dev, action, json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ms213xtool::hid::{MockOpenCfg, MockTransport};
    use ms213xtool::proto::cfg::{
        CAP_EXT_CODEC, CAP_FLASH_SAVE, CAP_HDMI_TX, CAP_S_SERIES, CAP_SPDIF_OUT, CAP2_AUDIO_MIXER,
        CAP2_COLD_RESET, CAP2_TX_CTRL, MscfBody, TARGET_MS2130S, TARGET_MS2131, TARGET_MS2131S,
        TX_CAP_PAT_BLACK_HW, TX_CAP_PAT_DEF_HW,
    };
    use ms213xtool::proto::chip::ChipModel;

    fn mock_ms2131s() -> Device<MockTransport> {
        let caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_EXT_CODEC | CAP_FLASH_SAVE | CAP_S_SERIES;
        let cap2 = CAP2_COLD_RESET | CAP2_AUDIO_MIXER | CAP2_TX_CTRL;
        let cfg =
            MockOpenCfg::new(TARGET_MS2131S, caps, 0, 6, &MscfBody::default()).with_cap2(cap2);
        Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg)).unwrap()
    }

    fn mock_ms2131() -> Device<MockTransport> {
        let caps = CAP_HDMI_TX | CAP_FLASH_SAVE;
        let cap2 = CAP2_COLD_RESET | CAP2_TX_CTRL;
        let cfg = MockOpenCfg::new(TARGET_MS2131, caps, 0, 6, &MscfBody::default()).with_cap2(cap2);
        Device::probe(MockTransport::for_model(ChipModel::Ms2131).with_open_cfg(cfg)).unwrap()
    }

    fn mock_ms2130s() -> Device<MockTransport> {
        let caps = CAP_FLASH_SAVE | CAP_S_SERIES;
        let cap2 = CAP2_COLD_RESET | CAP2_TX_CTRL;
        let cfg =
            MockOpenCfg::new(TARGET_MS2130S, caps, 0, 6, &MscfBody::default()).with_cap2(cap2);
        Device::probe(MockTransport::for_model(ChipModel::Ms2130s).with_open_cfg(cfg)).unwrap()
    }

    #[test]
    fn parse_tx_vol_accepts_bypass_raw_and_db() {
        assert_eq!(parse_tx_vol("bypass").unwrap(), 0);
        assert_eq!(parse_tx_vol("0").unwrap(), 0);
        assert_eq!(parse_tx_vol("0dB").unwrap(), 0);
        assert_eq!(parse_tx_vol("-6dB").unwrap(), 12);
        assert_eq!(parse_tx_vol("-12.5dB").unwrap(), 25);
        assert_eq!(parse_tx_vol("-127.5dB").unwrap(), 255);
        assert_eq!(parse_tx_vol("0x18").unwrap(), 24);
        assert_eq!(parse_tx_vol("200").unwrap(), 200);
        assert!(parse_tx_vol("+3dB").is_err());
        assert!(parse_tx_vol("-130dB").is_err());
        assert!(parse_tx_vol("256").is_err());
    }

    #[test]
    fn blank_default_scope_is_both_and_partial_scopes_emit_loud_warnings() {
        let mut dev = mock_ms2131s();

        // Default scope = both: blanks both loop-out and capture, zero partial warning.
        run_with_device(
            &mut dev,
            TxCommand::Blank {
                color: Some("#112233".into()),
                scope: None,
                cap_pattern: Some("grid".into()),
                mute_audio: true,
                no_mute_audio: false,
                gcp_avmute: true,
                no_gcp_avmute: false,
                button: Some("off".into()),
            },
            true,
        )
        .unwrap();
        let st = dev.read_tx_ctrl().unwrap();
        assert!(st.tx_blank_en);
        assert!(st.cap_blank_en);
        assert_eq!(st.blank_rgb, [0x11, 0x22, 0x33]);
        assert_eq!(st.cap_pattern, 0x05);
        assert_eq!(st.cap_pattern_name, "grid");
        assert!(st.blank_mute_aud);
        assert!(st.blank_gcp_avmute);
        assert!(!st.p21_btn_en);
        assert_eq!(st.privacy_scope(true), TxBlankScope::Both);
        assert!(st.partial_privacy_warning(true).is_none());

        // Loopout-only triggers loud USB CAPTURE IS STILL LIVE warning.
        run_with_device(
            &mut dev,
            TxCommand::Blank {
                color: Some("blue".into()),
                scope: Some(TxScopeArg::Loopout),
                cap_pattern: None,
                mute_audio: false,
                no_mute_audio: false,
                gcp_avmute: false,
                no_gcp_avmute: false,
                button: None,
            },
            false,
        )
        .unwrap();
        let st_lo = dev.read_tx_ctrl().unwrap();
        assert!(st_lo.tx_blank_en);
        assert!(!st_lo.cap_blank_en);
        assert_eq!(st_lo.blank_rgb, [0, 0, 255]);
        assert_eq!(st_lo.cap_pattern, 0x01); // auto-synced to solid blue
        let warn_lo = st_lo.partial_privacy_warning(true).unwrap();
        assert!(warn_lo.contains("USB CAPTURE IS STILL LIVE"));
        let txt_lo = format_tx_state(&st_lo, true, true);
        assert!(
            txt_lo
                .contains("======================================================================")
        );
        assert!(txt_lo.contains("USB CAPTURE IS STILL LIVE"));

        // Capture-only triggers loud HDMI LOOP-OUT IS STILL LIVE warning.
        run_with_device(
            &mut dev,
            TxCommand::Blank {
                color: None,
                scope: Some(TxScopeArg::Capture),
                cap_pattern: Some("black".into()),
                mute_audio: false,
                no_mute_audio: false,
                gcp_avmute: false,
                no_gcp_avmute: false,
                button: None,
            },
            false,
        )
        .unwrap();
        let st_cap = dev.read_tx_ctrl().unwrap();
        assert!(!st_cap.tx_blank_en);
        assert!(st_cap.cap_blank_en);
        assert_eq!(st_cap.cap_pattern, TX_CAP_PAT_BLACK_HW);
        let warn_cap = st_cap.partial_privacy_warning(true).unwrap();
        assert!(warn_cap.contains("HDMI LOOP-OUT IS STILL LIVE"));
        let txt_cap = format_tx_state(&st_cap, true, true);
        assert!(txt_cap.contains("HDMI LOOP-OUT IS STILL LIVE"));

        // Off clears both cleanly.
        run_with_device(
            &mut dev,
            TxCommand::Blank {
                color: Some("off".into()),
                scope: None,
                cap_pattern: None,
                mute_audio: false,
                no_mute_audio: false,
                gcp_avmute: false,
                no_gcp_avmute: false,
                button: None,
            },
            true,
        )
        .unwrap();
        let st_off = dev.read_tx_ctrl().unwrap();
        assert!(!st_off.tx_blank_en);
        assert!(!st_off.cap_blank_en);
        assert_eq!(st_off.privacy_scope(true), TxBlankScope::Off);
        assert!(st_off.partial_privacy_warning(true).is_none());
    }

    #[test]
    fn tx_subcommands_apply_audio_hdr_vsif_dvi_avmute_and_reset() {
        let mut dev = mock_ms2131s();
        run_with_device(&mut dev, TxCommand::AudioSrc { src: "mic".into() }, true).unwrap();
        run_with_device(
            &mut dev,
            TxCommand::AudioVol {
                vol: Some("-6dB".into()),
                mute: Some("on".into()),
                swap_lr: Some("on".into()),
            },
            true,
        )
        .unwrap();
        run_with_device(
            &mut dev,
            TxCommand::Avmute {
                state: Some("on".into()),
                auto: Some("off".into()),
            },
            true,
        )
        .unwrap();
        run_with_device(
            &mut dev,
            TxCommand::Hdr {
                mode: "strip".into(),
            },
            true,
        )
        .unwrap();
        run_with_device(
            &mut dev,
            TxCommand::Vsif {
                mode: "passthrough".into(),
            },
            true,
        )
        .unwrap();
        run_with_device(
            &mut dev,
            TxCommand::Dvi {
                mode: "force".into(),
            },
            true,
        )
        .unwrap();

        let st = dev.read_tx_ctrl().unwrap();
        assert_eq!(st.aud_src, TxAudSrc::Mic);
        assert_eq!(st.aud_vol, 12);
        assert!(st.tx_aud_mute);
        assert!(st.aud_lr_swap);
        assert!(st.avmute_en);
        assert!(!st.auto_avmute);
        assert_eq!(st.hdr_mode, TxHdrMode::Strip);
        assert_eq!(st.vsif_mode, TxVsifMode::Passthrough);
        assert_eq!(st.out_mode, TxOutMode::ForceDvi);

        run_with_device(&mut dev, TxCommand::Reset, true).unwrap();
        let rst = dev.read_tx_ctrl().unwrap();
        assert_eq!(rst.aud_src, TxAudSrc::Hdmi);
        assert_eq!(rst.aud_vol, 0);
        assert!(!rst.tx_aud_mute);
        assert!(!rst.avmute_en);
        assert!(!rst.auto_avmute);
        assert_eq!(rst.hdr_mode, TxHdrMode::Auto);
        assert_eq!(rst.vsif_mode, TxVsifMode::Auto);
        assert_eq!(rst.out_mode, TxOutMode::Auto);
        assert_eq!(rst.cap_pattern, TX_CAP_PAT_DEF_HW);
    }

    #[test]
    fn non_tx_and_v2_capability_guards() {
        // Non-TX board (MS2130S): default scope=both blanks capture without error, loopout-only refused.
        let mut dev30s = mock_ms2130s();
        run_with_device(
            &mut dev30s,
            TxCommand::Blank {
                color: None,
                scope: None,
                cap_pattern: Some("colorbar".into()),
                mute_audio: false,
                no_mute_audio: false,
                gcp_avmute: false,
                no_gcp_avmute: false,
                button: None,
            },
            true,
        )
        .unwrap();
        let st30s = dev30s.read_tx_ctrl().unwrap();
        assert!(st30s.cap_blank_en);
        assert!(!st30s.tx_blank_en);
        assert_eq!(st30s.cap_pattern, 0x08);
        assert!(st30s.partial_privacy_warning(false).is_none());

        assert!(
            run_with_device(
                &mut dev30s,
                TxCommand::Blank {
                    color: None,
                    scope: Some(TxScopeArg::Loopout),
                    cap_pattern: None,
                    mute_audio: false,
                    no_mute_audio: false,
                    gcp_avmute: false,
                    no_gcp_avmute: false,
                    button: None,
                },
                true,
            )
            .is_err()
        );

        // TX-less MS2130S rejects VSIF passthrough while V2 MS2131 allows VSIF passthrough
        // and strip (and refuses S-series audio-src replacement).
        assert!(
            run_with_device(
                &mut dev30s,
                TxCommand::Vsif {
                    mode: "passthrough".into()
                },
                true
            )
            .is_err()
        );

        let mut dev31 = mock_ms2131();
        assert!(
            run_with_device(&mut dev31, TxCommand::AudioSrc { src: "mic".into() }, true).is_err()
        );
        run_with_device(
            &mut dev31,
            TxCommand::Vsif {
                mode: "passthrough".into(),
            },
            true,
        )
        .unwrap();
        assert_eq!(
            dev31.read_tx_ctrl().unwrap().vsif_mode,
            TxVsifMode::Passthrough
        );
        // V2 MS2131 also allows VSIF strip and HDR strip.
        run_with_device(
            &mut dev31,
            TxCommand::Vsif {
                mode: "strip".into(),
            },
            true,
        )
        .unwrap();
        run_with_device(
            &mut dev31,
            TxCommand::Hdr {
                mode: "strip".into(),
            },
            true,
        )
        .unwrap();

        // V2 MS2131 refuses P2.1 privacy button (--button on / TX_BLANK_OPT_P21_BTN)
        // while allowing --button off; S-series allows --button on.
        let err_btn = run_with_device(
            &mut dev31,
            TxCommand::Blank {
                color: None,
                scope: None,
                cap_pattern: None,
                mute_audio: false,
                no_mute_audio: false,
                gcp_avmute: false,
                no_gcp_avmute: false,
                button: Some("on".into()),
            },
            true,
        )
        .unwrap_err();
        assert!(err_btn.message.contains("S-series"));
        assert!(
            dev31
                .set_tx_param(TxParam::BlankOpts, TX_BLANK_OPT_P21_BTN)
                .is_err()
        );
        run_with_device(
            &mut dev31,
            TxCommand::Blank {
                color: None,
                scope: None,
                cap_pattern: None,
                mute_audio: false,
                no_mute_audio: false,
                gcp_avmute: false,
                no_gcp_avmute: false,
                button: Some("off".into()),
            },
            true,
        )
        .unwrap();

        let mut dev31s = mock_ms2131s();
        run_with_device(
            &mut dev31s,
            TxCommand::Blank {
                color: None,
                scope: None,
                cap_pattern: None,
                mute_audio: false,
                no_mute_audio: false,
                gcp_avmute: false,
                no_gcp_avmute: false,
                button: Some("on".into()),
            },
            true,
        )
        .unwrap();
        assert!(dev31s.read_tx_ctrl().unwrap().p21_btn_en);
    }
}
