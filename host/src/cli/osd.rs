// SPDX-License-Identifier: GPL-2.0-only

use std::path::PathBuf;

use ms213xtool::chip::{Device, OsdLiveReport};
use ms213xtool::hid::{DeviceSelector, HidTransport, Transport};
use ms213xtool::proto::image::{OSD_LOGO_RAW_LEN, OsdFit, encode_osd_4bpp_from_png};

use crate::{CliError, output};

#[derive(Debug, Clone)]
pub enum OsdCliAction {
    Status,
    Upload {
        file: PathBuf,
        fit: OsdFit,
        dither: bool,
        raw: bool,
        force: bool,
    },
    Clear,
}

pub fn prepare_osd_upload_bytes(
    file: &std::path::Path,
    fit: OsdFit,
    dither: bool,
    raw: bool,
) -> Result<(Vec<u8>, String), CliError> {
    let bytes = std::fs::read(file).map_err(|e| {
        CliError::operational(format!("failed to read OSD file {}: {e}", file.display()))
    })?;
    if raw {
        if bytes.is_empty() || bytes.len() > OSD_LOGO_RAW_LEN {
            return Err(CliError::operational(format!(
                "raw 4bpp OSD file {} must be 1..={OSD_LOGO_RAW_LEN} bytes (got {})",
                file.display(),
                bytes.len()
            )));
        }
        let desc = format!("raw 4bpp ({} bytes)", bytes.len());
        return Ok((bytes, desc));
    }
    let (w, h, encoded) = encode_osd_4bpp_from_png(&bytes, fit, dither)
        .map_err(|e| CliError::operational(format!("OSD PNG {}: {e}", file.display())))?;
    let desc = format!("png {w}x{h} -> 260x77 4bpp (fit={fit}, dither={dither})");
    Ok((encoded.to_vec(), desc))
}

fn format_output(
    rep: &OsdLiveReport,
    source: Option<&str>,
    json: bool,
) -> Result<String, CliError> {
    if json {
        serde_json::to_string_pretty(rep)
            .map_err(|e| CliError::operational(format!("JSON serialization failed: {e}")))
    } else {
        Ok(output::format_osd_live_report(rep, source))
    }
}

pub fn run_with_device<T: Transport>(
    dev: &mut Device<T>,
    action: &OsdCliAction,
    staged: Option<(&[u8], &str)>,
    json: bool,
) -> Result<OsdLiveReport, CliError> {
    let (rep, src) = match action {
        OsdCliAction::Status => (dev.get_live_osd_status()?, None),
        OsdCliAction::Upload { force, .. } => {
            let (raw_4bpp, desc) = staged.ok_or_else(|| {
                CliError::operational("internal error: missing staged OSD payload")
            })?;
            (dev.upload_live_osd(raw_4bpp, *force)?, Some(desc))
        }
        OsdCliAction::Clear => (dev.clear_live_osd()?, None),
    };
    let text = format_output(&rep, src, json)?;
    if json {
        println!("{text}");
    } else {
        print!("{text}");
    }
    Ok(rep)
}

pub fn run(selector: &DeviceSelector, action: OsdCliAction, json: bool) -> Result<(), CliError> {
    // Decode and validate local PNG/raw file BEFORE touching USB.
    let staged = match &action {
        OsdCliAction::Upload {
            file,
            fit,
            dither,
            raw,
            ..
        } => Some(prepare_osd_upload_bytes(file, *fit, *dither, *raw)?),
        OsdCliAction::Status | OsdCliAction::Clear => None,
    };

    let transport = HidTransport::open(selector)?;
    let mut dev = Device::probe(transport)?;
    let staged_ref = staged.as_ref().map(|(b, s)| (b.as_slice(), s.as_str()));
    let _ = run_with_device(&mut dev, &action, staged_ref, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ms213xtool::chip::{ChipError, OsdUploadMethod};
    use ms213xtool::hid::{MockOpenCfg, MockTransport, TransportKind};
    use ms213xtool::proto::cfg::{CAP2_COLD_RESET, CAP2_LIVE_OSD, CAP2_TESTGEN, MscfBody};
    use ms213xtool::proto::chip::ChipModel;
    use ms213xtool::proto::wire::{BULK_REPORT_ID, OSD_LIVE_REPORT2_ID};

    fn mock_s_open() -> MockTransport {
        let cfg = MockOpenCfg::new(0x33, 0x6F, 0, 4, &MscfBody::default())
            .with_cap2_flags(CAP2_COLD_RESET | CAP2_TESTGEN | CAP2_LIVE_OSD);
        MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg)
    }

    fn make_test_png() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 8, 4);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("png hdr");
        let pixels = vec![0xFFu8; 8 * 4];
        writer.write_image_data(&pixels).expect("png data");
        drop(writer);
        out
    }

    #[test]
    fn osd_upload_idle_uses_report3_and_clear_works() {
        let mut dev = Device::probe(mock_s_open()).expect("probe");
        let payload: Vec<u8> = (0..OSD_LOGO_RAW_LEN)
            .map(|i| ((i * 7) & 0xFF) as u8)
            .collect();
        let action = OsdCliAction::Upload {
            file: PathBuf::from("test.bin"),
            fit: OsdFit::Contain,
            dither: false,
            raw: true,
            force: true,
        };
        let rep = run_with_device(&mut dev, &action, Some((&payload, "raw")), false)
            .expect("upload idle");
        assert!(rep.valid);
        assert!(!rep.armed);
        assert!(rep.force);
        assert_eq!(rep.remaining_bytes, 0);
        assert_eq!(rep.bytes_uploaded, Some(OSD_LOGO_RAW_LEN));
        assert_eq!(rep.method, Some(OsdUploadMethod::Report3));

        let cfg = dev.transport().open_cfg().expect("open_cfg");
        assert_eq!(cfg.osd_live_buf, payload);
        assert!(
            cfg.osd_bulk_reports
                .iter()
                .all(|(id, _)| *id == BULK_REPORT_ID)
        );
        assert_eq!(cfg.osd_bulk_reports.len(), 3); // 4095 + 4095 + 1820

        let cleared = run_with_device(&mut dev, &OsdCliAction::Clear, None, true).expect("clear");
        assert!(!cleared.valid);
        assert!(!cleared.force);
        assert!(
            dev.transport()
                .open_cfg()
                .expect("cfg")
                .osd_live_buf
                .is_empty()
        );
    }

    #[test]
    fn osd_upload_streaming_uses_report2_and_report3_fallback_works() {
        // Streaming over Hidraw/Mock -> Report 2 (63 B chunks)
        let cfg = MockOpenCfg::new(0x33, 0x6F, 0, 4, &MscfBody::default())
            .with_cap2_flags(CAP2_COLD_RESET | CAP2_TESTGEN | CAP2_LIVE_OSD)
            .with_osd_stream_busy(true);
        let mut dev = Device::probe(
            MockTransport::for_model(ChipModel::Ms2131s)
                .with_transport_kind(TransportKind::Hidraw)
                .with_open_cfg(cfg),
        )
        .expect("probe");
        let payload = vec![0xA5u8; 512];
        let rep = dev.upload_live_osd(&payload, false).expect("stream upload");
        assert_eq!(rep.method, Some(OsdUploadMethod::Report2));
        assert!(rep.valid);
        assert_eq!(
            dev.transport().open_cfg().expect("cfg").osd_live_buf,
            payload
        );
        assert!(
            dev.transport()
                .open_cfg()
                .expect("cfg")
                .osd_bulk_reports
                .iter()
                .all(|(id, _)| *id == OSD_LIVE_REPORT2_ID)
        );

        // Idle with Report 3 STALL -> automatic fallback to Report 2
        let mut fb = Device::probe(mock_s_open().with_fail_bulk_write(true)).expect("probe");
        let rep2 = fb
            .upload_live_osd(&payload, false)
            .expect("fallback upload");
        assert_eq!(rep2.method, Some(OsdUploadMethod::Report2));
        assert!(rep2.valid);
        assert_eq!(
            fb.transport().open_cfg().expect("cfg").osd_live_buf,
            payload
        );
    }

    #[test]
    fn osd_upload_png_encoding_and_refusals() {
        let png_bytes = make_test_png();
        let (w, h, encoded) =
            encode_osd_4bpp_from_png(&png_bytes, OsdFit::Contain, true).expect("encode png");
        assert_eq!((w, h), (8, 4));
        assert_eq!(encoded.len(), OSD_LOGO_RAW_LEN);
        assert!(encoded.iter().any(|&b| b != 0));

        // Refused on stock firmware
        let mut stock = Device::probe(MockTransport::for_model(ChipModel::Ms2131s)).expect("probe");
        assert!(matches!(
            stock.upload_live_osd(&encoded, false),
            Err(ChipError::StockFirmwareConfigRefused)
        ));

        // Refused on V2 open firmware
        let v2_cfg = MockOpenCfg::new(0x31, 0x81, 0, 4, &MscfBody::default()).with_cap2_flags(0);
        let mut v2 =
            Device::probe(MockTransport::for_model(ChipModel::Ms2131).with_open_cfg(v2_cfg))
                .expect("probe");
        assert!(matches!(
            v2.upload_live_osd(&encoded, false),
            Err(ChipError::OpenCfgUnsupportedFeature(_))
        ));

        let mut s_dev = Device::probe(mock_s_open()).expect("probe");
        let missing_staged = run_with_device(
            &mut s_dev,
            &OsdCliAction::Upload {
                file: std::path::PathBuf::from("dummy.png"),
                fit: OsdFit::Contain,
                dither: true,
                raw: false,
                force: false,
            },
            None,
            true,
        );
        let err = missing_staged.unwrap_err();
        assert_eq!(err.code, 1);
        assert!(err.message.contains("missing staged OSD payload"));
    }
}
