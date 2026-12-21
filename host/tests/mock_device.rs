// SPDX-License-Identifier: GPL-2.0-only

#![cfg(feature = "hid")]
#![forbid(unsafe_code)]

use ms213xtool::chip::{ChipError, Device, DumpScope, EdidReadResult, FlashReadMethod};
use ms213xtool::hid::{MockOpenCfg, MockTransport, Transport, TransportError};
use ms213xtool::proto::ProtoError;
use ms213xtool::proto::cfg::{
    AspectMode, CAP_ASPECT_MODE, CAP_HDMI_TX, CAP_OSD, CAP_S_SERIES, CAP_SPDIF_OUT, CAP_UVC_XU,
    CfgKey, EdidMode, MSCF_BLOB_LEN, MSCF_EDID_LEN, MSCF_POLICY_OFFSET, MSCF_SCHEMA_VER,
    MjpegQDefault, MjpegVehcMode, MscfBlob, MscfBody, MscfCaps, MscfProfile, MscfSource,
    MscfTarget, NosigMode, TARGET_MS2130, TARGET_MS2130S, TARGET_MS2131, TARGET_MS2131S,
};
use ms213xtool::proto::chip::{ChipFamily, ChipModel};
use ms213xtool::proto::image::{
    ContainerKind, FLASH_SERIAL_LEN, FLASH_SERIAL_OFFSET_V2, HEADER_LEN, MagicClass, OSD_BYTE_LEN,
    OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END, V3_BANKED_CODE_LEN, V3_TRAILER_END, compute_header_sum,
};
use ms213xtool::proto::regs::{
    REG_AUD_CTRL, REG_EDID_GATE, REG_PIN_MUX, REG_SRC_DETECT, REG_TX_STATUS, REG_V3_AUD_MIX_COEFF,
    REG_V3_CLK_EN_1, REG_V3_OTG_HSYNC, REG_V3_OTG_HTOTAL, REG_V3_OTG_VSYNC, REG_V3_OTG_VTOTAL,
    REG_V3_OUT_FMT_0, REG_V3_OUT_FMT_1, REG_V3_PATH_FLAGS, REG_V3_RST_CTRL_0, REG_V3_RST_CTRL_1,
    REG_V3_S2_H_CTRL, REG_V3_S2_OUT_H, REG_V3_S2_OUT_W, REG_V3_S2_V_CTRL, REG_V3_UAC_RATE_BASE,
    RX_CLKMON_VAL, RX_LINK_STS, RX_PKT_AVI_DATA, RX_PKT_AVI_HDR, RX_TIM_HACT_BLK, RX_TIM_HACT_RAW,
    RX_TIM_HFP_RAW, RX_TIM_HFP_SYNC, RX_TIM_HPER, RX_TIM_HTOT, RX_TIM_STS, RX_TIM_VACT,
    RX_TIM_VACT_BLK, RX_TIM_VBACK, RX_TIM_VCNT, RX_TIM_VSYNC, RX_TIM_VTOT, SFR_SPIM_CFG,
    SRC_DETECT_BIT, V3_AUD_COEFF_2CH,
};
use ms213xtool::proto::wire::{
    Framing, OP_BULK_FLASH_ARM, OP_FLASH_SIZE, OP_READ_FLASH_8, OP_READ_FLASH_BURST, ReadOnlyCmd,
    encode_feature_report, is_allowed_readonly_opcode, is_strictly_readonly_report,
};

const HID_REPORT_ALT: [u8; 23] = [
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x19, 0x01, 0x29, 0x02,
    0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0,
];

// Clean open EDID 1.3 + CTA-861 Rev 3 block (PnP ID "OMS", "MS2131 Open", 1920x1080p60).
const OPEN_OMS_EDID: [u8; 256] = [
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x3D, 0xB3, 0x31, 0x21, 0x00, 0x00, 0x00, 0x00,
    0x2F, 0x24, 0x01, 0x03, 0x80, 0x40, 0x24, 0x78, 0x0E, 0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26,
    0x0F, 0x50, 0x54, 0x21, 0x08, 0x00, 0x81, 0x80, 0xA9, 0x40, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3A, 0x80, 0x18, 0x71, 0x38, 0x2D, 0x40, 0x58, 0x2C,
    0x45, 0x00, 0x80, 0x68, 0x21, 0x00, 0x00, 0x1E, 0x00, 0x00, 0x00, 0xFD, 0x00, 0x18, 0x78, 0x0F,
    0x87, 0x1E, 0x00, 0x0A, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xFC, 0x00, 0x4D,
    0x53, 0x32, 0x31, 0x33, 0x31, 0x20, 0x4F, 0x70, 0x65, 0x6E, 0x0A, 0x20, 0x00, 0x00, 0x00, 0x10,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x7B,
    0x02, 0x03, 0x37, 0xF1, 0x53, 0x10, 0x1F, 0x22, 0x20, 0x3F, 0x40, 0x04, 0x13, 0x3E, 0x2F, 0x29,
    0x02, 0x11, 0x01, 0x5F, 0x5E, 0x5D, 0x64, 0x62, 0x23, 0x09, 0x07, 0x07, 0x83, 0x01, 0x00, 0x00,
    0x6E, 0x03, 0x0C, 0x00, 0x10, 0x00, 0x00, 0x3C, 0x20, 0x00, 0x80, 0x01, 0x02, 0x03, 0x04, 0xE2,
    0x00, 0xCA, 0xE4, 0x0E, 0x61, 0x60, 0x66, 0x56, 0x5E, 0x00, 0xA0, 0xA0, 0xA0, 0x29, 0x50, 0x30,
    0x20, 0x35, 0x00, 0x80, 0x68, 0x21, 0x00, 0x00, 0x1A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x44,
];

fn put_u16_le(buf: &mut [u8], addr: u16, val: u16) {
    let off = usize::from(addr);
    buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
}

fn put_u32_le(buf: &mut [u8], addr: u16, val: u32) {
    let off = usize::from(addr);
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn seal_3cc3_container(img: &mut [u8], code_len: usize) {
    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&img[..HEADER_LEN]);
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = img[HEADER_LEN..HEADER_LEN + code_len]
        .iter()
        .fold(0u16, |acc, &b| acc.wrapping_add(u16::from(b)));
    let tr = HEADER_LEN + code_len;
    img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
}

fn make_synth_v3_flash(total_len: usize, with_osd_slot0: bool) -> Vec<u8> {
    let mut img = vec![0xFFu8; total_len];
    img[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 0x14, 0x1A, 0x05,
        0x15,
    ]);
    img[HEADER_LEN + 0x0400..HEADER_LEN + 0x0400 + OPEN_OMS_EDID.len()]
        .copy_from_slice(&OPEN_OMS_EDID);
    let date = b"Dec 02 2026\0";
    img[HEADER_LEN + 0x0800..HEADER_LEN + 0x0800 + date.len()].copy_from_slice(date);
    if with_osd_slot0 {
        let slot0 = &mut img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN];
        slot0.fill(0x00);
        slot0[..2_048].fill(0xA5);
    }
    seal_3cc3_container(&mut img, V3_BANKED_CODE_LEN);
    img
}

fn make_synth_v2_flash_with_serial(serial_digits: [u8; FLASH_SERIAL_LEN]) -> Vec<u8> {
    let code_len = 0xC000usize;
    let mut img = vec![0xFFu8; 0x10000];
    img[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0xC0, 0x00, 0x34, 0x5F, 0x21, 0x31, 0x80, 0x00, 0x00, 0x00, 0x14, 0x1A, 0x05,
        0x15,
    ]);
    img[0x10] = 9;
    img[0x11..0x19].copy_from_slice(b"Open2131");
    img[0x20] = 9;
    img[0x21..0x29].copy_from_slice(b"Open2131");
    img[HEADER_LEN + 0x0400..HEADER_LEN + 0x0400 + OPEN_OMS_EDID.len()]
        .copy_from_slice(&OPEN_OMS_EDID);
    seal_3cc3_container(&mut img, code_len);
    img[FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + FLASH_SERIAL_LEN]
        .copy_from_slice(&serial_digits);
    img
}

fn assert_all_logged_opcodes_readonly(mock: &MockTransport) {
    assert!(!mock.tx_log().is_empty(), "expected at least one transfer");
    for rep in mock.tx_log() {
        let op = rep[1];
        assert!(
            is_allowed_readonly_opcode(op) && is_strictly_readonly_report(rep),
            "forbidden or mutating report {:02X?} logged in read-only path",
            rep
        );
    }
}

#[test]
fn replay_synthetic_ms2130s_xdata_dump() {
    let mut xdata = vec![0u8; 0x10000];
    xdata[0xFF00..0xFF03].copy_from_slice(&[0xC7, 0x13, 0x0A]);
    xdata[usize::from(REG_PIN_MUX)] = 0x00;
    xdata[usize::from(REG_EDID_GATE)] = 0x00;

    // 0x1FC0..0x1FFF InfoBlock: fwdate_mark=0x01, 2025-08-26, mirrored V3 3C C3 header.
    xdata[0x1FC0..0x2000].fill(0xFF);
    xdata[0x1FC0..0x1FC4].copy_from_slice(&[0x01, 0x19, 0x08, 0x1A]);
    xdata[0x1FD0..0x1FE0].copy_from_slice(&[
        0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 0x14, 0x19, 0x08,
        0x1A,
    ]);

    // Idle V3 Stage-2 scaler (640x480 direct-size, single-px 0xF06C=0x06), ungated idle MJPEG.
    put_u16_le(&mut xdata, REG_V3_S2_OUT_W, 640);
    put_u16_le(&mut xdata, REG_V3_S2_OUT_H, 480);
    xdata[usize::from(REG_V3_S2_H_CTRL)] = 0x80;
    xdata[usize::from(REG_V3_S2_V_CTRL)] = 0x80;
    xdata[usize::from(REG_V3_OUT_FMT_0)] = 0x0A;
    xdata[usize::from(REG_V3_OUT_FMT_1)] = 0x04;
    put_u16_le(&mut xdata, REG_V3_OTG_HTOTAL, 800);
    put_u16_le(&mut xdata, REG_V3_OTG_VTOTAL, 525);
    put_u16_le(&mut xdata, REG_V3_OTG_HSYNC, 96);
    put_u16_le(&mut xdata, REG_V3_OTG_VSYNC, 2);
    xdata[usize::from(REG_V3_PATH_FLAGS)] = 0x06;
    xdata[usize::from(REG_V3_CLK_EN_1)] = 0x6F;
    xdata[usize::from(REG_V3_RST_CTRL_0)] = 0xFF;
    xdata[usize::from(REG_V3_RST_CTRL_1)] = 0x7B;

    // Idle V3 UAC state: 96 kHz / 24-bit / 2-ch, 2-ch mixer coeff 0x09.
    xdata[usize::from(REG_AUD_CTRL)] = 0x18;
    xdata[usize::from(REG_V3_UAC_RATE_BASE)..usize::from(REG_V3_UAC_RATE_BASE) + 3]
        .copy_from_slice(&[0x80, 0x71, 0x02]);
    xdata[usize::from(REG_V3_AUD_MIX_COEFF)] = V3_AUD_COEFF_2CH;

    let mock = MockTransport::for_model(ChipModel::Ms2130s).with_xdata_slice(0x0000, &xdata);
    let mut dev = Device::probe(mock).unwrap();

    assert_eq!(dev.info().family, ChipFamily::V3);
    assert_eq!(dev.info().model, ChipModel::Ms2130s);
    assert!(dev.info().pid_agrees);
    assert_eq!(dev.info().chip_id.id_ff00, [0xC7, 0x13, 0x0A]);
    assert_eq!(dev.info().pin_mux, Some(0x00));
    assert_eq!(dev.info().spim_cfg, Some(0x00));
    assert_eq!(dev.info().edid_gate, Some(0x00));

    let ib = dev.info().info_block.as_ref().expect("info block");
    assert_eq!(ib.fwdate_mark, 0x01);
    assert_eq!(ib.fw_build_date.as_deref(), Some("2025-08-26"));
    let mir = ib.mirrored_header.as_ref().expect("mirrored header");
    assert_eq!(mir.code_len_field, 0x8000);
    assert_eq!(mir.build_stamp.to_string(), "2025-08-26");

    let st = dev.read_status().unwrap();
    assert!(!st.hdmi_rx.timing_locked);
    assert_eq!(st.hdmi_rx.source_detected, Some(false));
    assert!(st.hdmi_tx.is_none());
    assert!(st.osd.is_some());
    assert!(st.notes.is_empty());
    let sc = st.scaler.expect("V3 scaler");
    assert!(!sc.dual_pixel);
    assert_eq!(sc.v3_path_flags_f06c, Some(0x06));
    let s2 = sc.v3_stage2.expect("V3 stage-2 scaler");
    assert_eq!(s2.out_width, 640);
    assert_eq!(s2.out_height, 480);
    assert!(s2.h_direct_size && s2.v_direct_size);
    let mj = st.mjpeg.expect("V3 MJPEG");
    assert!(!mj.enabled);
    assert!(!mj.clock_gated);
    assert_eq!(mj.slices, None);
    let uac = st.audio.uac.expect("V3 UAC capture status");
    assert!(!uac.active);
    assert_eq!(uac.sample_rate_hz, Some(96_000));
    assert_eq!(uac.sample_bits, 24);
    assert_eq!(uac.channels, 2);
    assert_eq!(uac.mixer_coeff_d2a2, Some(0x09));
    assert_eq!(uac.mixer_6ch_passthrough, Some(false));

    let edid = dev.read_edid().unwrap();
    assert!(matches!(
        edid,
        EdidReadResult::Unavailable { edid_gate: 0, .. }
    ));

    assert_all_logged_opcodes_readonly(dev.transport());
}

#[test]
fn replay_synthetic_ms2131_1080p60_and_edid_scan() {
    let mut xdata = vec![0u8; 0x10000];
    xdata[0xFF00..0xFF03].copy_from_slice(&[0xA7, 0x13, 0x0A]);
    xdata[usize::from(REG_SRC_DETECT)] = SRC_DETECT_BIT;
    put_u32_le(&mut xdata, RX_CLKMON_VAL, 0x0003_6301);
    put_u32_le(&mut xdata, RX_LINK_STS, 0x0F00_4740);
    put_u32_le(&mut xdata, RX_TIM_HPER, 0x1680_0000);
    put_u32_le(&mut xdata, RX_TIM_HTOT, 2200u32 << 16);
    put_u32_le(&mut xdata, RX_TIM_VCNT, 400_000);
    put_u32_le(&mut xdata, RX_TIM_VACT, 1080);
    put_u32_le(&mut xdata, RX_TIM_VTOT, 1125);
    put_u32_le(&mut xdata, RX_TIM_STS, 0x0000_7F07);
    put_u32_le(&mut xdata, RX_TIM_HACT_RAW, (280u32 << 16) | 1920);
    put_u32_le(&mut xdata, RX_TIM_HFP_RAW, (44u32 << 16) | 88);
    put_u32_le(&mut xdata, RX_TIM_VACT_BLK, (45u32 << 16) | 1080);
    put_u32_le(&mut xdata, RX_TIM_VSYNC, (5u32 << 16) | 4);
    put_u32_le(&mut xdata, RX_TIM_VBACK, 36);
    put_u32_le(&mut xdata, RX_TIM_HACT_BLK, (280u32 << 16) | 1920);
    put_u32_le(&mut xdata, RX_TIM_HFP_SYNC, (44u32 << 16) | 88);
    put_u32_le(&mut xdata, RX_PKT_AVI_HDR, 0x00E5_0D02);
    put_u32_le(&mut xdata, RX_PKT_AVI_DATA, 0x1000_6812);
    // HDMI TX loop-out shell status: sink HPD high (bit 0).
    xdata[usize::from(REG_TX_STATUS)] = 0x01;
    // Loop-out in-RAM EDID buffer inside XDATA 0x2000..0x2900.
    xdata[0x22F0..0x22F0 + OPEN_OMS_EDID.len()].copy_from_slice(&OPEN_OMS_EDID);

    let mock = MockTransport::for_model(ChipModel::Ms2131).with_xdata_slice(0x0000, &xdata);
    let mut dev = Device::probe(mock).unwrap();

    assert_eq!(dev.info().family, ChipFamily::V2);
    assert_eq!(dev.info().model, ChipModel::Ms2131);
    assert!(dev.info().pid_agrees);

    let st = dev.read_status().unwrap();
    assert!(st.hdmi_rx.timing_locked);
    assert_eq!(st.hdmi_rx.avi.vic, 16);
    let t = st.hdmi_rx.timing.expect("locked timing");
    assert_eq!(t.h_active, 1920);
    assert_eq!(t.v_active, 1080);
    assert_eq!(t.h_total, 2200);
    assert_eq!(t.v_total, 1125);
    assert!(t.coherent);
    let tx = st.hdmi_tx.expect("MS2131 loop-out TX");
    assert!(tx.sink_hpd);

    let edid = dev.read_edid().unwrap();
    match edid {
        EdidReadResult::Found {
            summary,
            raw,
            xdata_offset,
            ..
        } => {
            assert!(summary.checksums_valid);
            assert_eq!(summary.manufacturer, "OMS");
            assert_eq!(raw.len(), 256);
            assert!((0x2000..0x2900).contains(&xdata_offset));
        }
        EdidReadResult::Unavailable { reason, .. } => {
            panic!("expected loop-out EDID in XDATA RAM, got unavailable: {reason}");
        }
    }

    assert_all_logged_opcodes_readonly(dev.transport());
}

#[test]
fn replay_synthetic_nosig_ram_dumps() {
    let mut d2130 = vec![0u8; 0x10000];
    d2130[0xFF00..0xFF03].copy_from_slice(&[0xA7, 0x13, 0x0A]);
    d2130[usize::from(REG_EDID_GATE)] = 0x00;
    let mock2130 = MockTransport::for_model(ChipModel::Ms2130).with_xdata_slice(0, &d2130);
    let mut dev2130 = Device::probe(mock2130).unwrap();
    assert_eq!(dev2130.info().model, ChipModel::Ms2130);
    assert!(matches!(
        dev2130.read_edid().unwrap(),
        EdidReadResult::Unavailable { .. }
    ));

    let mut d2131 = vec![0u8; 0x10000];
    d2131[0xFF00..0xFF03].copy_from_slice(&[0xA7, 0x13, 0x0A]);
    d2131[usize::from(REG_PIN_MUX)] = 0x10;
    d2131[0x22F0..0x22F0 + OPEN_OMS_EDID.len()].copy_from_slice(&OPEN_OMS_EDID);
    let mock2131 = MockTransport::for_model(ChipModel::Ms2131).with_xdata_slice(0, &d2131);
    let mut dev2131 = Device::probe(mock2131).unwrap();
    assert_eq!(dev2131.info().model, ChipModel::Ms2131);
    assert_eq!(dev2131.info().pin_mux, Some(0x10));
    match dev2131.read_edid().unwrap() {
        EdidReadResult::Found {
            xdata_offset,
            summary,
            ..
        } => {
            assert_eq!(xdata_offset, 0x22F0);
            assert!(summary.checksums_valid);
            assert_eq!(summary.manufacturer, "OMS");
        }
        other => panic!("expected EDID at 0x22F0, got {other:?}"),
    }
}

#[test]
fn dump_synthetic_v3_bulk_and_fallbacks() {
    let fw = make_synth_v3_flash(0x40000, false);

    let mut mock = MockTransport::for_model(ChipModel::Ms2131s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_enforce_spim_cfg(true)
        .with_flash(fw.clone());
    mock.xdata_mut()[0xF01F] = 0x10;
    let mut dev = Device::probe(mock).unwrap();
    let dump = dev
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap();
    assert_eq!(dump.method_used, FlashReadMethod::BulkReport3);
    assert_eq!(dump.spim_cfg, 0xD0);
    assert_eq!(dump.bytes, fw);
    let img = dump.image.expect("parsed V3 image");
    assert_eq!(img.container_kind, ContainerKind::V3Banked);
    assert!(img.header_checksum_ok && img.code_checksum_ok);
    assert_all_logged_opcodes_readonly(dev.transport());

    let mut mock_fail = MockTransport::for_model(ChipModel::Ms2131s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_enforce_spim_cfg(true)
        .with_flash(fw.clone())
        .with_fail_bulk_report3(true);
    mock_fail.xdata_mut()[0xF01F] = 0x10;
    let mut dev_fail = Device::probe(mock_fail).unwrap();
    let dump_fail = dev_fail
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap();
    assert_eq!(dump_fail.method_used, FlashReadMethod::Burst4kF7);
    assert_eq!(dump_fail.bytes, fw);
    assert!(!dump_fail.warnings.is_empty());
    assert_all_logged_opcodes_readonly(dev_fail.transport());

    let mut mock_corrupt = MockTransport::for_model(ChipModel::Ms2131s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_enforce_spim_cfg(true)
        .with_flash(fw.clone())
        .with_corrupt_bulk_report3(true);
    mock_corrupt.xdata_mut()[0xF01F] = 0x10;
    let mut dev_corrupt = Device::probe(mock_corrupt).unwrap();
    let dump_corrupt = dev_corrupt
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap();
    assert_eq!(dump_corrupt.method_used, FlashReadMethod::Burst4kF7);
    assert_eq!(dump_corrupt.bytes, fw);
    assert_all_logged_opcodes_readonly(dev_corrupt.transport());
}

#[test]
fn dump_synthetic_v3_pin_mux_gate_and_v3b_image_only() {
    let v3_flash = make_synth_v3_flash(0x40000, false);

    let mut closed = MockTransport::for_model(ChipModel::Ms2130s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_flash(v3_flash.clone())
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true);
    closed.xdata_mut()[0xF01F] = 0x00;
    let mut dev_closed = Device::probe(closed).unwrap();
    let err = dev_closed
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap_err();
    assert!(matches!(
        err,
        ChipError::SpiGated {
            pin_mux: 0x00,
            spim_cfg: 0xD0
        }
    ));

    let mut open = MockTransport::for_model(ChipModel::Ms2130s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_flash(v3_flash.clone())
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true);
    open.xdata_mut()[0xF01F] = 0x10;
    let mut dev_open = Device::probe(open).unwrap();
    let dump = dev_open
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap();
    assert_eq!(dump.bytes, v3_flash);
    let img = dump.image.unwrap();
    assert!(img.header_checksum_ok && img.code_checksum_ok);

    // Place a V3b OSD image inside a 512 KiB flash chip and verify DumpScope::ImageOnly
    // detects Slot 0 OSD (0x1C800). SPIM_CFG = 0xD2 still satisfies mask 0xD0.
    let v3b_img = make_synth_v3_flash(OSD_SLOT0_PADDED_END, true);
    let mut full_chip = vec![0xFFu8; 0x80000];
    full_chip[..v3b_img.len()].copy_from_slice(&v3b_img);
    let mut mock = MockTransport::for_model(ChipModel::Ms2131s)
        .with_sfr(SFR_SPIM_CFG, 0xD2)
        .with_enforce_spim_cfg(true)
        .with_flash(full_chip);
    mock.xdata_mut()[0xF01F] = 0x10;
    mock.xdata_mut()[0x1FC0] = 0x0B; // fwdate_mark=0x0B V3b OSD fingerprint
    let mut dev = Device::probe(mock).unwrap();
    assert_eq!(dev.info().model, ChipModel::Ms2131sZ6);

    let dump = dev
        .dump_firmware(DumpScope::ImageOnly, None, None, |_, _| {})
        .unwrap();
    assert_eq!(dump.bytes.len(), v3b_img.len());
    assert_eq!(dump.bytes, v3b_img);
    let img = dump.image.unwrap();
    assert_eq!(img.container_kind, ContainerKind::V3bBankedOsd);
    assert_eq!(img.osd_slots.len(), 1);
}

#[test]
fn dump_synthetic_v2_flash_handles_f4_shift_and_serial() {
    let fw = make_synth_v2_flash_with_serial([1, 2, 3, 4, 5, 6, 7, 8]);
    let mut mock = MockTransport::for_model(ChipModel::Ms2131)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_enforce_spim_cfg(true)
        .with_flash(fw.clone());
    mock.xdata_mut()[0xF01F] = 0x10;
    let mut dev = Device::probe(mock).unwrap();

    let dump = dev
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap();
    assert_eq!(dump.method_used, FlashReadMethod::Burst4kF7);
    assert_eq!(dump.reported_flash_size, 65536);
    assert_eq!(dump.spim_cfg, 0xD0);
    assert_eq!(dump.bytes, fw);
    let img = dump.image.unwrap();
    assert_eq!(img.container_kind, ContainerKind::V2Flat);
    assert!(img.header_checksum_ok && img.code_checksum_ok);
    assert_eq!(
        img.flash_serial.as_ref().map(|s| s.serial.as_str()),
        Some("12345678")
    );
}

#[test]
fn double_read_windows_unaligned_exxx_idata_and_sfr_guards() {
    let mut mock_v2 = MockTransport::for_model(ChipModel::Ms2131)
        .with_idata(&[0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80])
        .with_sfr(0x80, 0xCB)
        .with_sfr(0xFC, 0x55);
    let pattern_f8: Vec<u8> = (0..16u8).map(|i| 0xA0 + i).collect();
    mock_v2.xdata_mut()[0xF7FC..0xF80C].copy_from_slice(&pattern_f8);
    let pattern_e1: Vec<u8> = (0..12u8).map(|i| 0x30 + i).collect();
    mock_v2.xdata_mut()[0xE180..0xE18C].copy_from_slice(&pattern_e1);

    let mut dev_v2 = Device::probe(mock_v2).unwrap();
    assert_eq!(dev_v2.read_xdata(0xF7FC, 16).unwrap(), pattern_f8);
    assert_eq!(dev_v2.read_xdata(0xE181, 7).unwrap(), pattern_e1[1..8]);
    assert!(matches!(
        dev_v2.read_xdata(0x0040, 4),
        Err(ChipError::Proto(ProtoError::XdataLowRange(0x0040)))
    ));
    assert_eq!(
        dev_v2.read_idata(0x00, 8).unwrap(),
        &[0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80]
    );
    assert_eq!(dev_v2.read_sfr(0x80).unwrap(), 0xCB);
    assert!(matches!(
        dev_v2.read_sfr(0xFC),
        Err(ChipError::UnreadableSfr {
            family: ChipFamily::V2,
            sfr: 0xFC
        })
    ));

    let mut mock_v3 = MockTransport::for_model(ChipModel::Ms2131s).with_sfr(0xFC, 0x42);
    let pattern_fe: Vec<u8> = (0..20u8).map(|i| 0x50 + i).collect();
    mock_v3.xdata_mut()[0xFDFE..0xFE12].copy_from_slice(&pattern_fe);
    let mut dev_v3 = Device::probe(mock_v3).unwrap();
    assert_eq!(dev_v3.dump_reg_block(0xFDFE..=0xFE11).unwrap(), pattern_fe);
    assert_eq!(dev_v3.read_sfr(0xFC).unwrap(), 0x42);
    assert!(matches!(
        dev_v3.read_sfr(0xFF),
        Err(ChipError::UnreadableSfr {
            family: ChipFamily::V3,
            sfr: 0xFF
        })
    ));
}

#[test]
fn negative_safety_report_id_0_refused_on_s_series_pids() {
    for pid in [0x2132u16, 0x2133, 0x0001] {
        let desc_err =
            MockTransport::open_with_descriptor(0x345F, pid, ChipFamily::V3, &HID_REPORT_ALT)
                .unwrap_err();
        assert!(matches!(
            desc_err,
            TransportError::Proto(ProtoError::UnsupportedFullSpeedS { vid: 0x345F, pid: p }) if p == pid
        ));

        let mut mock = MockTransport::new(0x345F, pid, ChipFamily::V3, Framing::UnnumberedReport0);
        let rep0 = encode_feature_report(
            ReadOnlyCmd::ReadData { addr: 0xFF00 },
            Framing::UnnumberedReport0,
        )
        .unwrap();
        let xfer_err = mock.xfer8(&rep0).unwrap_err();
        assert!(matches!(
            xfer_err,
            TransportError::Proto(ProtoError::ForbiddenReport0OnS { vid: 0x345F, pid: p }) if p == pid
        ));
        assert!(mock.tx_log().is_empty());
    }

    let mut s_mock = MockTransport::for_model(ChipModel::Ms2131s);
    let arm = encode_feature_report(
        ReadOnlyCmd::BulkFlashArm {
            offset: 0,
            len: 4095,
        },
        Framing::NumberedReport1,
    )
    .unwrap();
    let arm_err = s_mock.xfer8(&arm).unwrap_err();
    assert!(matches!(
        arm_err,
        TransportError::Proto(ProtoError::BulkArmDisallowedInXfer8)
    ));
    assert!(s_mock.tx_log().is_empty());
}

#[test]
fn probe_v2_does_not_read_f800_double_read_window() {
    let mock = MockTransport::for_model(ChipModel::Ms2131);
    let dev = Device::probe(mock).unwrap();
    assert_eq!(dev.info().chip_id.id_ff00, [0xA7, 0x13, 0x0A]);
    assert_eq!(dev.info().chip_id.id_f800, [0, 0, 0]);
    for rep in dev.transport().tx_log() {
        assert!(
            !(rep[1] == 0xB5 && rep[2] == 0xF8 && rep[3] == 0x00),
            "probe must not issue 4-byte 0xB5 read to V2 0xF800 window"
        );
    }
}

fn assert_zero_spi_opcodes_sent(mock: &MockTransport) {
    for rep in mock.tx_log() {
        let op = rep[1];
        assert!(
            !matches!(
                op,
                OP_FLASH_SIZE | OP_READ_FLASH_8 | OP_READ_FLASH_BURST | OP_BULK_FLASH_ARM
            ),
            "SPI opcode 0x{op:02X} was sent before SPIM_CFG/PIN_MUX guard!"
        );
    }
}

#[test]
fn spi_guard_blocks_all_spi_opcodes_when_spim_cfg_disabled() {
    // Regression test for live MS2130S 0xF4 8051 wedge: SPIM_CFG == 0x00 (or missing any
    // bit of 0xD0) must fail fast BEFORE sending 0xF4/0xF5/0xF7/0xE7 on both V3 and V2.
    for (model, bad_cfg) in [
        (ChipModel::Ms2130s, 0x00u8),
        (ChipModel::Ms2130s, 0x90),
        (ChipModel::Ms2130s, 0x50),
        (ChipModel::Ms2130s, 0xC0),
        (ChipModel::Ms2131, 0x00),
    ] {
        let mut mock = MockTransport::for_model(model)
            .with_sfr(SFR_SPIM_CFG, bad_cfg)
            .with_enforce_spim_cfg(true)
            .with_flash(vec![0xAA; 0x10000]);
        mock.xdata_mut()[0xF01F] = 0x10; // PIN_MUX open, SPIM_CFG disabled

        let mut dev = Device::probe(mock).unwrap();
        assert_eq!(dev.info().spim_cfg, Some(bad_cfg));

        assert!(matches!(
            dev.read_flash_size(),
            Err(ChipError::SpiGated {
                pin_mux: 0x10,
                spim_cfg
            }) if spim_cfg == bad_cfg
        ));
        assert!(matches!(
            dev.read_flash_8(0),
            Err(ChipError::SpiGated {
                pin_mux: 0x10,
                spim_cfg
            }) if spim_cfg == bad_cfg
        ));
        assert!(matches!(
            dev.read_flash(0, 4096, |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x10,
                spim_cfg
            }) if spim_cfg == bad_cfg
        ));
        assert!(matches!(
            dev.dump_firmware(DumpScope::FullFlash, None, None, |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x10,
                spim_cfg
            }) if spim_cfg == bad_cfg
        ));
        assert!(matches!(
            dev.dump_firmware(DumpScope::ImageOnly, None, None, |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x10,
                spim_cfg
            }) if spim_cfg == bad_cfg
        ));
        assert!(matches!(
            dev.dump_firmware(DumpScope::FullFlash, Some(0), Some(4095), |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x10,
                spim_cfg
            }) if spim_cfg == bad_cfg
        ));

        assert_zero_spi_opcodes_sent(dev.transport());
        assert_all_logged_opcodes_readonly(dev.transport());
    }
}

#[test]
fn spi_guard_blocks_all_spi_opcodes_when_pin_mux_clear() {
    // PIN_MUX == 0x00 with SPIM_CFG == 0xD0 (fresh-boot MS2131S) must also refuse BEFORE
    // sending any 0xF4/0xF5/0xF7/0xE7 SPI opcode.
    for model in [ChipModel::Ms2131s, ChipModel::Ms2131] {
        let mut mock = MockTransport::for_model(model)
            .with_sfr(SFR_SPIM_CFG, 0xD0)
            .with_enforce_pin_mux(true)
            .with_enforce_spim_cfg(true)
            .with_flash(vec![0xBB; 0x10000]);
        mock.xdata_mut()[0xF01F] = 0x00;

        let mut dev = Device::probe(mock).unwrap();
        assert_eq!(dev.info().pin_mux, Some(0x00));
        assert_eq!(dev.info().spim_cfg, Some(0xD0));

        assert!(matches!(
            dev.read_flash_size(),
            Err(ChipError::SpiGated {
                pin_mux: 0x00,
                spim_cfg: 0xD0
            })
        ));
        assert!(matches!(
            dev.read_flash_8(0),
            Err(ChipError::SpiGated {
                pin_mux: 0x00,
                spim_cfg: 0xD0
            })
        ));
        assert!(matches!(
            dev.read_flash(0, 4096, |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x00,
                spim_cfg: 0xD0
            })
        ));
        assert!(matches!(
            dev.dump_firmware(DumpScope::FullFlash, None, None, |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x00,
                spim_cfg: 0xD0
            })
        ));
        assert!(matches!(
            dev.dump_firmware(DumpScope::ImageOnly, None, None, |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x00,
                spim_cfg: 0xD0
            })
        ));
        assert!(matches!(
            dev.dump_firmware(DumpScope::FullFlash, Some(0), Some(4095), |_, _| {}),
            Err(ChipError::SpiGated {
                pin_mux: 0x00,
                spim_cfg: 0xD0
            })
        ));

        assert_zero_spi_opcodes_sent(dev.transport());
        assert_all_logged_opcodes_readonly(dev.transport());
    }
}

#[test]
fn spi_enabled_and_muxed_zero_jedec_size_returns_flash_unavailable() {
    let mut mock = MockTransport::for_model(ChipModel::Ms2131s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_flash_size(0);
    mock.xdata_mut()[0xF01F] = 0x10;

    let mut dev = Device::probe(mock).unwrap();
    let err = dev
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap_err();
    assert!(matches!(
        err,
        ChipError::FlashUnavailable {
            pin_mux: 0x10,
            spim_cfg: 0xD0,
            reported_size: 0
        }
    ));
}

#[test]
fn v2_mjpeg_f800_pipeline_lag_double_request_decodes_true_enc_size() {
    // Stock V2 silicon/firmware has a 1-transfer pipeline lag across 0xF800..=0xF83F:
    // true idle reset bytes at 0xF820..=0xF825 are [00, D0, 02, F0, 00, 00] (720x240).
    let idle_f820 = [0x00u8, 0xD0, 0x02, 0xF0, 0x00, 0x00];

    // 1. Confirm single raw 0xB5 transfers reproduce the live-silicon +1 shifted bug
    //    (00 00 D0 02 F0 00 -> bogus 53248x61442).
    let mut raw_mock = MockTransport::for_model(ChipModel::Ms2131);
    raw_mock.xdata_mut()[0xF820..0xF826].copy_from_slice(&idle_f820);
    let mut shifted = Vec::new();
    for addr in 0xF820u16..=0xF825 {
        let req = encode_feature_report(ReadOnlyCmd::ReadData { addr }, Framing::UnnumberedReport0)
            .unwrap();
        let rep = raw_mock.xfer8(&req).unwrap();
        shifted.push(rep[4]); // reply_payload[3] == report[4]
    }
    assert_eq!(shifted, [0x00, 0x00, 0xD0, 0x02, 0xF0, 0x00]);
    assert_eq!(u16::from_le_bytes([shifted[1], shifted[2]]), 53248);
    assert_eq!(u16::from_le_bytes([shifted[3], shifted[4]]), 61442);

    // 2. Device::read_xdata and Device::read_status issue two 0xB5 requests per address
    //    in V2 0xF800..=0xF83F and recover the exact unshifted bytes even with a dirty latch.
    let mut mock = MockTransport::for_model(ChipModel::Ms2131);
    mock.xdata_mut()[0xF820..0xF826].copy_from_slice(&idle_f820);
    // Pre-latch 0xD0 into MockTransport::last_f8_byte so even the very first byte (0xF820)
    // would be corrupted if read_xdata only sent one request.
    let prime = encode_feature_report(
        ReadOnlyCmd::ReadData { addr: 0xF821 },
        Framing::UnnumberedReport0,
    )
    .unwrap();
    let _ = mock.xfer8(&prime).unwrap();

    let mut dev = Device::probe(mock).unwrap();
    let before_log = dev.transport().tx_log().len();
    let got = dev.read_xdata(0xF820, 6).unwrap();
    assert_eq!(got, idle_f820);

    let f8_reqs = &dev.transport().tx_log()[before_log..];
    assert_eq!(f8_reqs.len(), 12);
    for (idx, addr) in (0xF820u16..=0xF825).enumerate() {
        let pair = &f8_reqs[idx * 2..idx * 2 + 2];
        for rep in pair {
            assert_eq!(rep[1], 0xB5);
            assert_eq!(u16::from_be_bytes([rep[2], rep[3]]), addr);
        }
    }

    let st = dev.read_status().unwrap();
    let mj = st.mjpeg.expect("V2 MJPEG status");
    assert!(!mj.enabled);
    assert_eq!(mj.ctrl, 0x00);
    assert_eq!(mj.frame_width, 0);
    assert_eq!(mj.frame_height, 0);
    assert_eq!(mj.enc_width, 720);
    assert_eq!(mj.enc_height, 240);

    let mut active_mock = MockTransport::for_model(ChipModel::Ms2130);
    active_mock.xdata_mut()[0xF800..0xF804].copy_from_slice(&[0x00, 0x00, 0x00, 0x01]);
    active_mock.xdata_mut()[0xF804..0xF806].copy_from_slice(&1080u16.to_be_bytes());
    active_mock.xdata_mut()[0xF80C..0xF80E].copy_from_slice(&1920u16.to_be_bytes());
    active_mock.xdata_mut()[0xF820] = 0x01;
    active_mock.xdata_mut()[0xF821..0xF823].copy_from_slice(&1920u16.to_le_bytes());
    active_mock.xdata_mut()[0xF823..0xF825].copy_from_slice(&1080u16.to_le_bytes());
    let mut active_dev = Device::probe(active_mock).unwrap();
    let active_mj = active_dev.read_status().unwrap().mjpeg.expect("V2 MJPEG");
    assert!(active_mj.enabled);
    assert_eq!(active_mj.head, [0, 0, 0, 1]);
    assert_eq!(active_mj.frame_width, 1920);
    assert_eq!(active_mj.frame_height, 1080);
    assert_eq!(active_mj.enc_width, 1920);
    assert_eq!(active_mj.enc_height, 1080);

    let mut f3_mock = MockTransport::for_model(ChipModel::Ms2130);
    f3_mock.xdata_mut()[0xF300..0xF304].copy_from_slice(&[0xCD, 0x64, 0x1D, 0xA2]);
    let mut f3_dev = Device::probe(f3_mock).unwrap();
    let f3_start = f3_dev.transport().tx_log().len();
    assert_eq!(
        f3_dev.read_xdata(0xF300, 4).unwrap(),
        [0xCD, 0x64, 0x1D, 0xA2]
    );
    assert_eq!(f3_dev.transport().tx_log().len() - f3_start, 4);

    let mut v3_mock = MockTransport::for_model(ChipModel::Ms2131s);
    v3_mock.xdata_mut()[0xFE20..0xFE25].copy_from_slice(&[0x01, 0x80, 0x07, 0x38, 0x04]);
    let mut v3_dev = Device::probe(v3_mock).unwrap();
    let v3_start = v3_dev.transport().tx_log().len();
    assert_eq!(
        v3_dev.read_xdata(0xFE20, 5).unwrap(),
        [0x01, 0x80, 0x07, 0x38, 0x04]
    );
    assert_eq!(v3_dev.transport().tx_log().len() - v3_start, 5);
}

#[test]
fn v3_live_hdmi_fixes_clock_gated_mjpeg_stale_acr_dual_pixel_and_uac() {
    use ms213xtool::proto::audio::IEC958_FS_48000;
    use ms213xtool::proto::regs::{
        REG_AUD_CTRL, REG_V3_AUD_MIX_COEFF, REG_V3_CAP_MODE, REG_V3_CLK_EN_1, REG_V3_MJPEG_BASE,
        REG_V3_PATH_FLAGS, REG_V3_RST_CTRL_0, REG_V3_RST_CTRL_1, REG_V3_S1_OUT_H, REG_V3_S1_OUT_W,
        REG_V3_S2_H_CTRL, REG_V3_S2_OUT_H, REG_V3_S2_OUT_W, REG_V3_S2_V_CTRL, REG_V3_SCALE_WIN_H,
        REG_V3_SCALE_WIN_W, REG_V3_SCALER_IN_H, REG_V3_SCALER_IN_W, REG_V3_UAC_RATE_BASE,
        RX_AFIFO_STS, RX_CLKMON_VAL, RX_PKT_ACR_CTS, RX_PKT_ACR_N, RX_PKT_AUD_STS,
    };

    // 1. Stopped V3 with stuck 0x01 and 0xFF in 0xFE00..0xFE6F + stale ACR at 640x480.
    for stuck in [0x01u8, 0xFF] {
        let mut mock = MockTransport::for_model(ChipModel::Ms2131s);
        mock.xdata_mut()[usize::from(REG_V3_CLK_EN_1)] = 0x00;
        mock.xdata_mut()[usize::from(REG_V3_RST_CTRL_0)] = 0x07;
        mock.xdata_mut()[usize::from(REG_V3_RST_CTRL_1)] = 0x00;
        mock.xdata_mut()[usize::from(REG_V3_MJPEG_BASE)..usize::from(REG_V3_MJPEG_BASE) + 0x70]
            .fill(stuck);
        // 640x480 TMDS (0x000310CD -> 25.21 MHz) with stale ACR (N=6144, CTS=148502),
        // E27C=0x00, E364=0x01 (audio inactive).
        mock.xdata_mut()[usize::from(RX_CLKMON_VAL)..usize::from(RX_CLKMON_VAL) + 4]
            .copy_from_slice(&0x0003_10CDu32.to_le_bytes());
        mock.xdata_mut()[usize::from(RX_AFIFO_STS)..usize::from(RX_AFIFO_STS) + 4]
            .copy_from_slice(&0u32.to_le_bytes());
        mock.xdata_mut()[usize::from(RX_PKT_AUD_STS)..usize::from(RX_PKT_AUD_STS) + 4]
            .copy_from_slice(&0x01u32.to_le_bytes());
        mock.xdata_mut()[usize::from(RX_PKT_ACR_CTS)..usize::from(RX_PKT_ACR_CTS) + 4]
            .copy_from_slice(&148_502u32.to_le_bytes());
        mock.xdata_mut()[usize::from(RX_PKT_ACR_N)..usize::from(RX_PKT_ACR_N) + 4]
            .copy_from_slice(&6144u32.to_le_bytes());

        let mut dev = Device::probe(mock).unwrap();
        let st = dev.read_status().unwrap();
        let mj = st.mjpeg.expect("V3 MJPEG");
        assert!(!mj.enabled);
        assert!(mj.clock_gated);
        assert_eq!(mj.frame_width, 0);
        assert_eq!(mj.enc_width, 0);
        assert_eq!(mj.slices, None);
        assert_eq!(mj.frame_bytes, None);

        assert_eq!(st.audio.measured_rate_hz, None);
        assert_eq!(st.audio.snapped_rate_hz, None);
        assert_eq!(st.audio.acr_n, 6144);
        assert_eq!(st.audio.acr_cts, 148_502);
        assert!(st.notes.is_empty());
        assert_all_logged_opcodes_readonly(dev.transport());
    }

    // 2. Active 1080p60 MJPEG (36,145 B), live 48 kHz HDMI PCM, dual-pixel NV12 0xF06C=0x02,
    //    and UAC Alt 3 (48k/16b/6ch, D2A2=0x00).
    let mut mock = MockTransport::for_model(ChipModel::Ms2131s);
    {
        let x = mock.xdata_mut();
        x[usize::from(REG_V3_CLK_EN_1)] = 0x6F;
        x[usize::from(REG_V3_RST_CTRL_0)] = 0xFF;
        x[usize::from(REG_V3_RST_CTRL_1)] = 0x7B;

        // Live 1080p60 TMDS (0x000362FF -> 148.53 MHz) + 48 kHz PCM (E364=0x81, E27C=0x06).
        x[usize::from(RX_CLKMON_VAL)..usize::from(RX_CLKMON_VAL) + 4]
            .copy_from_slice(&0x0003_62FFu32.to_le_bytes());
        x[usize::from(RX_AFIFO_STS)..usize::from(RX_AFIFO_STS) + 4]
            .copy_from_slice(&0x06u32.to_le_bytes());
        x[usize::from(RX_PKT_AUD_STS)..usize::from(RX_PKT_AUD_STS) + 4]
            .copy_from_slice(&0x81u32.to_le_bytes());
        x[usize::from(RX_PKT_ACR_CTS)..usize::from(RX_PKT_ACR_CTS) + 4]
            .copy_from_slice(&148_500u32.to_le_bytes());
        x[usize::from(RX_PKT_ACR_N)..usize::from(RX_PKT_ACR_N) + 4]
            .copy_from_slice(&6144u32.to_le_bytes());

        // UAC Alt 3: 48 kHz / 16-bit / 6-ch.
        x[usize::from(REG_AUD_CTRL)] = 0x49;
        x[usize::from(REG_V3_UAC_RATE_BASE)..usize::from(REG_V3_UAC_RATE_BASE) + 3]
            .copy_from_slice(&[0x40, 0x71, 0x02]);
        x[usize::from(REG_V3_AUD_MIX_COEFF)] = 0x00;

        // Dual-pixel NV12 2560x1440 (halved 1280x1440 raster + 0xF06C=0x02).
        x[usize::from(REG_V3_PATH_FLAGS)] = 0x02;
        x[usize::from(REG_V3_SCALER_IN_W)..usize::from(REG_V3_SCALER_IN_W) + 2]
            .copy_from_slice(&1920u16.to_le_bytes());
        x[usize::from(REG_V3_SCALER_IN_H)..usize::from(REG_V3_SCALER_IN_H) + 2]
            .copy_from_slice(&1080u16.to_le_bytes());
        x[usize::from(REG_V3_S1_OUT_W)..usize::from(REG_V3_S1_OUT_W) + 2]
            .copy_from_slice(&1280u16.to_le_bytes());
        x[usize::from(REG_V3_S1_OUT_H)..usize::from(REG_V3_S1_OUT_H) + 2]
            .copy_from_slice(&1080u16.to_le_bytes());
        x[usize::from(REG_V3_CAP_MODE)] = 0x03;
        x[usize::from(REG_V3_SCALE_WIN_W)..usize::from(REG_V3_SCALE_WIN_W) + 2]
            .copy_from_slice(&1280u16.to_le_bytes());
        x[usize::from(REG_V3_S2_OUT_W)..usize::from(REG_V3_S2_OUT_W) + 2]
            .copy_from_slice(&1280u16.to_le_bytes());
        x[usize::from(REG_V3_SCALE_WIN_H)..usize::from(REG_V3_SCALE_WIN_H) + 2]
            .copy_from_slice(&1080u16.to_le_bytes());
        x[usize::from(REG_V3_S2_OUT_H)..usize::from(REG_V3_S2_OUT_H) + 2]
            .copy_from_slice(&1440u16.to_le_bytes());
        x[usize::from(REG_V3_S2_H_CTRL)] = 0x82;
        x[usize::from(REG_V3_S2_V_CTRL)] = 0x80;

        // Active 1080p60 MJPEG block including 0xFE28..0xFE2A = 31 8D 00 (36,145 B).
        let fe = usize::from(REG_V3_MJPEG_BASE);
        x[fe..fe + 4].copy_from_slice(&[0x00, 0x00, 0x00, 0x01]);
        x[fe + 0x04..fe + 0x06].copy_from_slice(&1080u16.to_be_bytes());
        x[fe + 0x0C..fe + 0x0E].copy_from_slice(&1920u16.to_be_bytes());
        x[fe + 0x20] = 0x01;
        x[fe + 0x21..fe + 0x23].copy_from_slice(&1920u16.to_le_bytes());
        x[fe + 0x23..fe + 0x25].copy_from_slice(&1080u16.to_le_bytes());
        x[fe + 0x28..fe + 0x2B].copy_from_slice(&[0x31, 0x8D, 0x00]);
    }

    let mut dev = Device::probe(mock).unwrap();
    let st = dev.read_status().unwrap();

    assert_eq!(st.audio.snapped_rate_hz, Some(48_000));
    assert_eq!(st.audio.iec958_fs_code, Some(IEC958_FS_48000));
    let uac = st.audio.uac.expect("V3 UAC Alt 3");
    assert!(uac.active);
    assert!(!uac.muted);
    assert_eq!(uac.sample_rate_hz, Some(48_000));
    assert_eq!(uac.sample_bits, 16);
    assert_eq!(uac.channels, 6);
    assert_eq!(uac.mixer_coeff_d2a2, Some(0x00));
    assert_eq!(uac.mixer_6ch_passthrough, Some(true));

    let sc = st.scaler.expect("V3 scaler");
    assert!(sc.dual_pixel);
    assert_eq!(sc.effective_out_width(), 2560);

    let mj = st.mjpeg.expect("V3 active MJPEG");
    assert!(mj.enabled);
    assert!(!mj.clock_gated);
    assert_eq!(mj.frame_width, 1920);
    assert_eq!(mj.frame_height, 1080);
    assert_eq!(mj.slices, Some(8));
    assert_eq!(mj.frame_bytes, Some(36_145));
    assert!(st.notes.is_empty());
    assert_all_logged_opcodes_readonly(dev.transport());
}

#[test]
fn open_cfg_crud_lifecycle_v2_and_v3() {
    for (model, target_id, cap_flags, expected_target) in [
        (
            ChipModel::Ms2131,
            TARGET_MS2131,
            CAP_HDMI_TX | CAP_SPDIF_OUT,
            MscfTarget::Ms2131,
        ),
        (
            ChipModel::Ms2131s,
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES,
            MscfTarget::Ms2131s,
        ),
    ] {
        let def = MscfBody {
            serial_override: Some("20260105".into()),
            ..Default::default()
        };
        let mock = MockTransport::for_model(model)
            .with_open_cfg(MockOpenCfg::new(target_id, cap_flags, 0, 3, &def));

        let mut dev = Device::probe(mock).unwrap();
        let info = dev.info().open_cfg.expect("open_cfg detected during probe");
        assert_eq!(info.schema_ver, 1);
        assert_eq!(info.target, expected_target);
        assert_eq!(info.cfg_source, MscfSource::CodeDefault);
        assert_eq!((info.fw_major, info.fw_minor), (0, 3));

        assert_eq!(dev.read_default_cfg().unwrap(), def);
        assert_eq!(dev.read_live_cfg().unwrap(), def);

        assert_eq!(dev.set_cfg_field(CfgKey::NosigMode, 1).unwrap(), 1);
        assert_eq!(dev.set_cfg_field(CfgKey::RawBypassMode, 3).unwrap(), 3);
        assert_eq!(dev.set_cfg_field(CfgKey::Sharpness, 1).unwrap(), 1);
        assert_eq!(dev.set_cfg_field(CfgKey::MjpegQDefault, 2).unwrap(), 2);
        assert_eq!(dev.set_cfg_field(CfgKey::MjpegVehcMode, 1).unwrap(), 1);
        assert_eq!(dev.set_cfg_field(CfgKey::SpdifOutMode, 1).unwrap(), 1);
        assert_eq!(dev.set_cfg_field(CfgKey::EdidMode, 1).unwrap(), 1);
        assert_eq!(dev.set_cfg_field(CfgKey::PuBrightness, 60).unwrap(), 60);

        let info_after = dev.probe_open_cfg().unwrap().unwrap();
        assert_eq!(info_after.cfg_source, MscfSource::RamOverride);

        let live = dev.read_live_cfg().unwrap();
        assert_eq!(live.nosig_mode, NosigMode::HoldStream);
        assert_eq!(live.raw_bypass_mode, 3);
        assert!(live.sharpness);
        assert_eq!(live.mjpeg_q_default, MjpegQDefault::Q55);
        assert_eq!(live.mjpeg_vehc_mode, MjpegVehcMode::Stock);
        assert!(live.spdif_out_mode);
        assert_eq!(live.edid_mode, EdidMode::Fallback);
        assert_eq!(live.pu_def, [60, 50, 50, 50]);
        assert_eq!(live.serial_override.as_deref(), Some("20260105"));
        assert_eq!(dev.read_default_cfg().unwrap(), def);

        dev.reset_ram_cfg().unwrap();
        assert_eq!(dev.read_live_cfg().unwrap(), def);
        assert_eq!(
            dev.probe_open_cfg().unwrap().unwrap().cfg_source,
            MscfSource::CodeDefault
        );
    }
}

#[test]
fn open_cfg_refuses_stock_echo_stock_stall_and_recovery_before_mutating() {
    for (model, stall) in [
        (ChipModel::Ms2131, false),
        (ChipModel::Ms2131s, false),
        (ChipModel::Ms2131s, true),
        (ChipModel::Ms2130s, true),
    ] {
        let mock = MockTransport::for_model(model).with_stall_unknown_opcode(stall);
        let mut dev = Device::probe(mock).unwrap();
        assert_eq!(dev.info().open_cfg, None);
        assert!(matches!(
            dev.read_live_cfg(),
            Err(ChipError::OpenCfgNotSupported)
        ));
        assert!(matches!(
            dev.read_default_cfg(),
            Err(ChipError::OpenCfgNotSupported)
        ));
        assert!(matches!(
            dev.set_cfg_key(0, 1),
            Err(ChipError::StockFirmwareConfigRefused)
        ));
        assert!(matches!(
            dev.reset_ram_cfg(),
            Err(ChipError::StockFirmwareConfigRefused)
        ));
        let prof = MscfProfile {
            nosig_mode: Some(NosigMode::HoldStream),
            ..Default::default()
        };
        assert!(matches!(
            dev.apply_cfg_profile(&prof),
            Err(ChipError::StockFirmwareConfigRefused)
        ));
        assert_all_logged_opcodes_readonly(dev.transport());
    }

    let rec_cfg = MockOpenCfg::new(TARGET_MS2131S, CAP_S_SERIES, 0, 3, &MscfBody::default())
        .with_recovery(true);
    let mut rec_dev =
        Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(rec_cfg)).unwrap();
    assert_eq!(
        rec_dev.info().open_cfg.unwrap().cfg_source,
        MscfSource::Recovery
    );
    assert!(matches!(
        rec_dev.set_cfg_key(0, 1),
        Err(ChipError::OpenCfgRecoveryMode)
    ));
    assert!(matches!(
        rec_dev.reset_ram_cfg(),
        Err(ChipError::OpenCfgRecoveryMode)
    ));
    assert_all_logged_opcodes_readonly(rec_dev.transport());

    let no_spdif_cfg = MockOpenCfg::new(TARGET_MS2130, 0x00, 0, 3, &MscfBody::default());
    let mut no_spdif_dev =
        Device::probe(MockTransport::for_model(ChipModel::Ms2130).with_open_cfg(no_spdif_cfg))
            .unwrap();
    assert_eq!(
        no_spdif_dev.set_cfg_field(CfgKey::SpdifOutMode, 0).unwrap(),
        0
    );
    assert!(matches!(
        no_spdif_dev.set_cfg_field(CfgKey::SpdifOutMode, 1),
        Err(ChipError::OpenCfgUnsupportedFeature(_))
    ));
    let exported_all = no_spdif_dev.read_live_cfg().unwrap().to_full_profile();
    let rep = no_spdif_dev.apply_cfg_profile(&exported_all).unwrap();
    assert_eq!(rep.skipped_header_fields, vec!["serial"]);
    assert!(
        rep.applied
            .iter()
            .any(|k| k.key == "spdif_out_mode" && k.raw_value == 0)
    );
    assert!(
        rep.applied
            .iter()
            .any(|k| k.key == "aspect_mode" && k.raw_value == 0)
    );

    let v3_no_aspect = MockOpenCfg::new(
        TARGET_MS2131S,
        CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES | CAP_OSD,
        0,
        4,
        &MscfBody::default(),
    );
    let mut v3_dev =
        Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(v3_no_aspect))
            .unwrap();
    assert!(!v3_dev.info().open_cfg.unwrap().caps.aspect_mode);
    assert_eq!(v3_dev.set_cfg_field(CfgKey::AspectMode, 0).unwrap(), 0);
    assert!(matches!(
        v3_dev.set_cfg_field(CfgKey::AspectMode, 1),
        Err(ChipError::OpenCfgUnsupportedFeature(_))
    ));
    assert!(matches!(
        v3_dev.apply_cfg_profile(&MscfProfile {
            aspect_mode: Some(AspectMode::Aspect),
            ..Default::default()
        }),
        Err(ChipError::OpenCfgUnsupportedFeature(_))
    ));

    let v2_aspect = MockOpenCfg::new(
        TARGET_MS2131,
        CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_ASPECT_MODE,
        0,
        4,
        &MscfBody::default(),
    );
    let mut v2_dev =
        Device::probe(MockTransport::for_model(ChipModel::Ms2131).with_open_cfg(v2_aspect))
            .unwrap();
    assert!(v2_dev.info().open_cfg.unwrap().caps.aspect_mode);
    assert_eq!(v2_dev.set_cfg_field(CfgKey::AspectMode, 1).unwrap(), 1);
    assert_eq!(
        v2_dev.read_live_cfg().unwrap().aspect_mode,
        AspectMode::Aspect
    );
    v2_dev.reset_ram_cfg().unwrap();
    assert_eq!(
        v2_dev.read_live_cfg().unwrap().aspect_mode,
        AspectMode::Stretch
    );

    use ms213xtool::proto::cfg::DeinterlaceMode;
    assert_eq!(v3_dev.set_cfg_field(CfgKey::Deinterlace, 1).unwrap(), 1);
    assert_eq!(
        v3_dev.read_live_cfg().unwrap().deinterlace,
        DeinterlaceMode::Bypass
    );
    v3_dev.reset_ram_cfg().unwrap();
    assert_eq!(
        v3_dev.read_live_cfg().unwrap().deinterlace,
        DeinterlaceMode::Auto
    );
    let prof_rep = v2_dev
        .apply_cfg_profile(&MscfProfile {
            deinterlace: Some(DeinterlaceMode::Bypass),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(prof_rep.applied.len(), 1);
    assert_eq!(prof_rep.applied[0].key, "deinterlace");
    assert_eq!(prof_rep.applied[0].value, "bypass");
    assert_eq!(
        v2_dev.read_live_cfg().unwrap().deinterlace,
        DeinterlaceMode::Bypass
    );
}

#[test]
fn open_cfg_reports_cap_uvc_xu_and_cap_osd_and_dumps_v3b_mscf_image_only() {
    let v2_caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU;
    let v2_mock = MockTransport::for_model(ChipModel::Ms2131).with_open_cfg(MockOpenCfg::new(
        TARGET_MS2131,
        v2_caps,
        0,
        4,
        &MscfBody::default(),
    ));
    let v2_dev = Device::probe(v2_mock).unwrap();
    let v2_info = v2_dev.info().open_cfg.expect("V2 open_cfg");
    assert_eq!(v2_info.caps.raw, 0x0B);
    assert!(v2_info.caps.uvc_xu);
    assert!(!v2_info.caps.osd);
    assert_eq!(
        v2_info.caps.labels(),
        vec!["hdmi_tx", "spdif_out", "uvc_xu"]
    );

    let v3_caps = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU | CAP_S_SERIES | CAP_OSD;
    let mscf_blob = MscfBlob {
        schema_ver: MSCF_SCHEMA_VER,
        struct_len: MSCF_BLOB_LEN as u8,
        target_id: TARGET_MS2131S,
        target: MscfTarget::Ms2131s,
        caps: MscfCaps::from_bits(v3_caps),
        fw_ver: [0, 4, 0],
        policy_offset: MSCF_POLICY_OFFSET,
        edid_code_addr: 0x0400,
        edid_len: MSCF_EDID_LEN,
        meta_reserved: [0; 6],
        body: MscfBody::default(),
        stored_crc16: 0,
        computed_crc16: 0,
        crc_ok: true,
        code_offset: None,
    };
    let mut v3b_img = vec![0xFFu8; OSD_SLOT0_PADDED_END];
    v3b_img[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 26, 5, 21, 0,
    ]);
    v3b_img[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN]
        .copy_from_slice(&mscf_blob.to_bytes().unwrap());
    let osd_slot = &mut v3b_img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN];
    osd_slot[0..2_000].fill(0xF0);
    osd_slot[2_000..3_000].fill(0x07);
    osd_slot[3_000..4_005].fill(0xA5);
    osd_slot[4_005..OSD_BYTE_LEN].fill(0x00);

    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&v3b_img[..HEADER_LEN]);
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = v3b_img[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]
        .iter()
        .fold(0u16, |acc, &b| acc.wrapping_add(u16::from(b)));
    let tr = HEADER_LEN + V3_BANKED_CODE_LEN;
    v3b_img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    v3b_img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

    let mut flash = vec![0xFFu8; 512 * 1024];
    flash[..v3b_img.len()].copy_from_slice(&v3b_img);

    let mut v3_mock = MockTransport::for_model(ChipModel::Ms2131s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_open_cfg(MockOpenCfg::new(
            TARGET_MS2131S,
            v3_caps,
            0,
            4,
            &MscfBody::default(),
        ))
        .with_flash(flash);
    v3_mock.xdata_mut()[0xF01F] = 0x10;
    let mut v3_dev = Device::probe(v3_mock).unwrap();
    let v3_info = v3_dev.info().open_cfg.expect("V3 open_cfg");
    assert_eq!(v3_info.caps.raw, 0x6B);
    assert!(v3_info.caps.uvc_xu);
    assert!(v3_info.caps.osd);
    assert_eq!(
        v3_info.caps.labels(),
        vec!["hdmi_tx", "spdif_out", "uvc_xu", "s_series", "osd"]
    );
    assert_eq!(
        v3_info.caps.to_string(),
        "hdmi_tx, spdif_out, uvc_xu, s_series, osd"
    );

    let dump = v3_dev
        .dump_firmware(DumpScope::ImageOnly, None, None, |_, _| {})
        .unwrap();
    assert_eq!(dump.length as usize, OSD_SLOT0_PADDED_END);
    assert_eq!(dump.bytes, v3b_img);
    assert_eq!(
        &dump.bytes[V3_TRAILER_END..OSD_SLOT0_PADDED_END],
        &v3b_img[V3_TRAILER_END..OSD_SLOT0_PADDED_END]
    );
    let img = dump.image.expect("parsed V3b+MSCF dump image");
    assert_eq!(img.container_kind, ContainerKind::V3bBankedOsd);
    assert!(img.header_checksum_ok && img.code_checksum_ok);
    assert_eq!(img.osd_slots.len(), 1);
    assert_eq!(img.osd_slots[0].offset, OSD_SLOT0_OFFSET);
    assert_eq!(img.osd_slots[0].non_blank_pixels, 5_010);
    assert!(img.osd_slots[0].preceding_pad_clean);
    let mscf = img.mscf.expect("MSCF decoded in dumped V3b image");
    assert!(mscf.crc_ok);
    assert_eq!(mscf.caps.raw, 0x6B);
    assert!(mscf.caps.uvc_xu && mscf.caps.osd);
    assert_all_logged_opcodes_readonly(v3_dev.transport());
}

#[test]
fn read_edid_reads_open_fw_xdata_shadow_on_ms2130_and_ms2130s_only() {
    for (model, chip_id, target_id, cap_flags) in [
        (ChipModel::Ms2130, [0xA7, 0x13, 0x0A], TARGET_MS2130, 0x00u8),
        (
            ChipModel::Ms2130s,
            [0xC7, 0x13, 0x0A],
            TARGET_MS2130S,
            CAP_S_SERIES,
        ),
    ] {
        let mut xdata = vec![0u8; 0x10000];
        xdata[0xFF00..0xFF03].copy_from_slice(&chip_id);
        xdata[usize::from(REG_EDID_GATE)] = 0x00;
        xdata[0x2000..0x2000 + OPEN_OMS_EDID.len()].copy_from_slice(&OPEN_OMS_EDID);

        let open_mock = MockTransport::for_model(model)
            .with_xdata_slice(0, &xdata)
            .with_open_cfg(MockOpenCfg::new(
                target_id,
                cap_flags,
                0,
                1,
                &MscfBody::default(),
            ));
        let mut open_dev = Device::probe(open_mock).unwrap();
        assert!(open_dev.info().open_cfg.is_some());
        match open_dev.read_edid().unwrap() {
            EdidReadResult::Found {
                source,
                xdata_offset,
                summary,
                raw,
            } => {
                assert_eq!(source, "xdata_ram");
                assert_eq!(xdata_offset, 0x2000);
                assert!(summary.checksums_valid);
                assert_eq!(summary.manufacturer, "OMS");
                assert_eq!(raw, OPEN_OMS_EDID);
            }
            other => panic!("expected open {model} EDID at 0x2000, got {other:?}"),
        }
        assert_all_logged_opcodes_readonly(open_dev.transport());

        let stock_mock = MockTransport::for_model(model).with_xdata_slice(0, &xdata);
        let mut stock_dev = Device::probe(stock_mock).unwrap();
        assert!(stock_dev.info().open_cfg.is_none());
        assert!(matches!(
            stock_dev.read_edid().unwrap(),
            EdidReadResult::Unavailable { edid_gate: 0, .. }
        ));
        assert_all_logged_opcodes_readonly(stock_dev.transport());
    }
}

#[test]
fn runtime_edid_upload_restore_hpd_pulse_and_guards() {
    use ms213xtool::proto::cfg::EdidRuntimeAction;
    use ms213xtool::proto::regs::{
        REG_EDID_RAM, TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_EDID_SHADOW, XRAM_EDID_STAGE,
        XRAM_TELEMETRY_BASE,
    };
    use ms213xtool::proto::wire::{CFG_SUB_EDID_CMD, OP_OPEN_CFG, OP_WRITE_DATA};

    let mut stock_dev = Device::probe(MockTransport::for_model(ChipModel::Ms2131s)).unwrap();
    assert!(matches!(
        stock_dev.upload_runtime_edid(&OPEN_OMS_EDID, 150),
        Err(ChipError::StockFirmwareConfigRefused)
    ));
    assert!(matches!(
        stock_dev.restore_runtime_edid(150),
        Err(ChipError::StockFirmwareConfigRefused)
    ));
    assert!(matches!(
        stock_dev.pulse_hpd(150),
        Err(ChipError::StockFirmwareConfigRefused)
    ));
    assert_all_logged_opcodes_readonly(stock_dev.transport());

    let rec_cfg = MockOpenCfg::new(TARGET_MS2131S, CAP_S_SERIES, 0, 5, &MscfBody::default())
        .with_recovery(true);
    let mut rec_dev =
        Device::probe(MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(rec_cfg)).unwrap();
    assert!(matches!(
        rec_dev.upload_runtime_edid(&OPEN_OMS_EDID, 150),
        Err(ChipError::OpenCfgRecoveryMode)
    ));
    assert!(matches!(
        rec_dev.restore_runtime_edid(150),
        Err(ChipError::OpenCfgRecoveryMode)
    ));
    assert!(matches!(
        rec_dev.pulse_hpd(150),
        Err(ChipError::OpenCfgRecoveryMode)
    ));
    assert_all_logged_opcodes_readonly(rec_dev.transport());

    let mut fallback = OPEN_OMS_EDID;
    fallback[10] = 0x99;
    let fb_sum = fallback[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    fallback[127] = 0u8.wrapping_sub(fb_sum);

    let open_cfg = MockOpenCfg::new(
        TARGET_MS2131S,
        CAP_HDMI_TX | CAP_S_SERIES,
        0,
        5,
        &MscfBody::default(),
    )
    .with_fallback_edid(fallback);
    let mut mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(open_cfg);
    {
        let x = mock.xdata_mut();
        let tm = usize::from(XRAM_TELEMETRY_BASE);
        x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
        x[tm + 2] = TELEMETRY_VER;
        x[tm + 3] = 11;
        x[tm + 4] = 0x0B; // signal_present | hdmi_flag | video_running
        x[tm + 5] = 4;
        x[tm + 0x18] = 0xFF; // no HDR
        x[tm + 0x19] = 0x02; // edid_fsm=2, edid_override=false
        x[tm + 0x1B] = 60;
        x[tm + 0x1C..tm + 0x20].copy_from_slice(&4200u32.to_le_bytes());
    }
    let mut dev = Device::probe(mock).unwrap();

    assert!(matches!(
        dev.upload_runtime_edid(&[0u8; 64], 150),
        Err(ChipError::Proto(ProtoError::InvalidEdid(_)))
    ));
    assert!(matches!(
        dev.upload_runtime_edid(&OPEN_OMS_EDID, 50),
        Err(ChipError::Proto(ProtoError::InvalidEdidHoldMs(50)))
    ));
    assert!(matches!(
        dev.pulse_hpd(1500),
        Err(ChipError::Proto(ProtoError::InvalidEdidHoldMs(1500)))
    ));
    assert_all_logged_opcodes_readonly(dev.transport());

    let rep256 = dev.upload_runtime_edid(&OPEN_OMS_EDID, 250).unwrap();
    assert_eq!(rep256.action, EdidRuntimeAction::Commit);
    assert_eq!(rep256.hold_ms, 250);
    assert_eq!(rep256.hold_ticks, 25);
    assert_eq!(rep256.bytes_staged, 256);
    assert!(rep256.volatile);
    assert_eq!(rep256.summary.as_ref().unwrap().manufacturer, "OMS");
    assert_eq!(
        &dev.transport().xdata()[usize::from(XRAM_EDID_STAGE)..usize::from(XRAM_EDID_STAGE) + 256],
        &OPEN_OMS_EDID
    );
    assert_eq!(
        &dev.transport().xdata()
            [usize::from(XRAM_EDID_SHADOW)..usize::from(XRAM_EDID_SHADOW) + 256],
        &OPEN_OMS_EDID
    );
    assert_eq!(
        &dev.transport().xdata()[usize::from(REG_EDID_RAM)..usize::from(REG_EDID_RAM) + 256],
        &OPEN_OMS_EDID
    );
    assert!(dev.transport().open_cfg().unwrap().edid_runtime_override);
    assert_eq!(
        dev.transport().open_cfg().unwrap().last_edid_action,
        Some((1, 25))
    );

    let st_after_upload = dev.read_status().unwrap();
    let tm = st_after_upload
        .telemetry
        .expect("telemetry mirror decoded on open FW");
    assert_eq!(tm.vsync_cnt, 4200);
    assert_eq!(tm.vsync_fps_last, 60);
    assert!(tm.edid_override);
    assert_eq!(tm.edid_fsm, 2);
    assert_eq!(tm.hdr_eotf_name(), "none");

    let stage_writes: Vec<u16> = dev
        .transport()
        .tx_log()
        .iter()
        .filter(|r| r[1] == OP_WRITE_DATA)
        .map(|r| u16::from_be_bytes([r[2], r[3]]))
        .collect();
    assert_eq!(stage_writes.len(), 256);
    assert!(stage_writes.iter().all(|&a| (0x2100..=0x21FF).contains(&a)));

    let mut base128 = [0u8; 128];
    base128.copy_from_slice(&OPEN_OMS_EDID[0..128]);
    base128[126] = 0;
    let sum0 = base128[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    base128[127] = 0u8.wrapping_sub(sum0);
    let rep128 = dev.upload_runtime_edid(&base128, 150).unwrap();
    assert_eq!(rep128.bytes_staged, 256);
    assert_eq!(rep128.hold_ticks, 15);
    assert_eq!(
        &dev.transport().xdata()
            [usize::from(XRAM_EDID_SHADOW)..usize::from(XRAM_EDID_SHADOW) + 128],
        &base128
    );
    assert_eq!(
        &dev.transport().xdata()
            [usize::from(XRAM_EDID_SHADOW) + 128..usize::from(XRAM_EDID_SHADOW) + 256],
        &[0u8; 128]
    );

    let rep_pulse = dev.pulse_hpd(300).unwrap();
    assert_eq!(rep_pulse.action, EdidRuntimeAction::HpdPulse);
    assert_eq!(rep_pulse.hold_ticks, 30);
    assert_eq!(rep_pulse.bytes_staged, 0);
    assert!(dev.transport().open_cfg().unwrap().edid_runtime_override);

    let rep_rst = dev.restore_runtime_edid(100).unwrap();
    assert_eq!(rep_rst.action, EdidRuntimeAction::Restore);
    assert_eq!(rep_rst.hold_ticks, 10);
    assert!(!dev.transport().open_cfg().unwrap().edid_runtime_override);
    assert_eq!(
        &dev.transport().xdata()
            [usize::from(XRAM_EDID_SHADOW)..usize::from(XRAM_EDID_SHADOW) + 256],
        &fallback
    );
    let st_after_restore = dev.read_status().unwrap();
    assert!(!st_after_restore.telemetry.unwrap().edid_override);

    let edid_cmds: Vec<(u8, u8)> = dev
        .transport()
        .tx_log()
        .iter()
        .filter(|r| r[1] == OP_OPEN_CFG && r[2] == CFG_SUB_EDID_CMD)
        .map(|r| (r[3], r[4]))
        .collect();
    assert_eq!(edid_cmds, vec![(1, 25), (1, 15), (2, 30), (0, 10)]);
}

#[test]
fn read_status_decodes_telemetry_mirror_and_stays_readonly_on_stock_and_open() {
    use ms213xtool::proto::regs::{TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_TELEMETRY_BASE};

    let mut stock_dev = Device::probe(MockTransport::for_model(ChipModel::Ms2130)).unwrap();
    let stock_st = stock_dev.read_status().unwrap();
    assert_eq!(stock_st.telemetry, None);
    assert_all_logged_opcodes_readonly(stock_dev.transport());

    let mut mock = MockTransport::for_model(ChipModel::Ms2131);
    {
        let x = mock.xdata_mut();
        let tm = usize::from(XRAM_TELEMETRY_BASE);
        x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
        x[tm + 2] = TELEMETRY_VER;
        x[tm + 3] = 99;
        x[tm + 4] = 0x9B; // signal_present | hdmi_flag | video_running | interlaced | hdr_valid
        x[tm + 5] = 4;
        x[tm + 6..tm + 8].copy_from_slice(&720u16.to_le_bytes());
        x[tm + 8..tm + 10].copy_from_slice(&480u16.to_le_bytes());
        x[tm + 10..tm + 12].copy_from_slice(&5994u16.to_le_bytes());
        x[tm + 12..tm + 14].copy_from_slice(&2700u16.to_le_bytes());
        x[tm + 0x0E] = 0x10; // cs=0 (RGB), cd=0 (8-bit), pr=1
        x[tm + 0x10] = 6; // VIC 6
        x[tm + 0x12..tm + 0x14].copy_from_slice(&1920u16.to_le_bytes());
        x[tm + 0x14..tm + 0x16].copy_from_slice(&1080u16.to_le_bytes());
        x[tm + 0x16] = 60;
        x[tm + 0x17] = 1;
        x[tm + 0x18] = 3; // HLG
        x[tm + 0x19] = 0x01; // edid_fsm=1, override=false
        x[tm + 0x1A] = 0x02;
        x[tm + 0x1B] = 59;
        x[tm + 0x1C..tm + 0x20].copy_from_slice(&987_654u32.to_le_bytes());
    }
    let mut open_dev = Device::probe(mock).unwrap();
    let open_st = open_dev.read_status().unwrap();
    let tm = open_st.telemetry.expect("telemetry mirror decoded");
    assert_eq!(tm.seq, 99);
    assert!(tm.signal_present && tm.hdmi_flag && tm.video_running && tm.interlaced && tm.hdr_valid);
    assert_eq!((tm.in_hactive, tm.in_vactive), (720, 480));
    assert_eq!(tm.pixel_repetition, 1);
    assert_eq!(tm.vic, 6);
    assert_eq!((tm.out_hactive, tm.out_vactive), (1920, 1080));
    assert_eq!(tm.hdr_eotf_name(), "hlg");
    assert!(!tm.edid_override);
    assert_eq!(tm.vsync_fps_last, 59);
    assert_eq!(tm.vsync_cnt, 987_654);
    assert_all_logged_opcodes_readonly(open_dev.transport());
}

#[test]
fn read_status_decodes_hdr_drm_infoframe_when_locked_only() {
    use ms213xtool::proto::hdmi::{HdrEotf, MD_STS_SYNC_VALID};
    use ms213xtool::proto::regs::{
        RX_PKT_DRM_HDR, RX_TIM_HACT_BLK, RX_TIM_HACT_RAW, RX_TIM_HFP_RAW, RX_TIM_HFP_SYNC,
        RX_TIM_HTOT, RX_TIM_STS, RX_TIM_VACT, RX_TIM_VACT_BLK, RX_TIM_VTOT,
    };

    let put_u32 = |x: &mut [u8], addr: u16, val: u32| {
        let off = usize::from(addr);
        x[off..off + 4].copy_from_slice(&val.to_le_bytes());
    };

    let mut unlocked = MockTransport::for_model(ChipModel::Ms2130);
    unlocked.xdata_mut()[usize::from(RX_PKT_DRM_HDR)..usize::from(RX_PKT_DRM_HDR) + 6]
        .copy_from_slice(&[0x01, 0x1A, 0x00, 0x00, 0x5C, 0x02]);
    let mut unlocked_dev = Device::probe(unlocked).unwrap();
    let unlocked_st = unlocked_dev.read_status().unwrap();
    assert!(!unlocked_st.hdmi_rx.timing_locked);
    assert_eq!(unlocked_st.hdr, None);
    assert_all_logged_opcodes_readonly(unlocked_dev.transport());

    let mut locked = MockTransport::for_model(ChipModel::Ms2130);
    {
        let x = locked.xdata_mut();
        put_u32(x, RX_TIM_STS, MD_STS_SYNC_VALID);
        put_u32(x, RX_TIM_HTOT, 2200u32 << 16);
        put_u32(x, RX_TIM_HACT_RAW, (280u32 << 16) | 1920);
        put_u32(x, RX_TIM_HACT_BLK, (280u32 << 16) | 1920);
        put_u32(x, RX_TIM_HFP_RAW, (44u32 << 16) | 88);
        put_u32(x, RX_TIM_HFP_SYNC, (44u32 << 16) | 88);
        put_u32(x, RX_TIM_VACT_BLK, (45u32 << 16) | 1080);
        put_u32(x, RX_TIM_VACT, 1080);
        put_u32(x, RX_TIM_VTOT, 1125);
        x[usize::from(RX_PKT_DRM_HDR)..usize::from(RX_PKT_DRM_HDR) + 6]
            .copy_from_slice(&[0x01, 0x1A, 0x00, 0x00, 0x5C, 0x02]);
    }
    let mut locked_dev = Device::probe(locked).unwrap();
    let locked_st = locked_dev.read_status().unwrap();
    assert!(locked_st.hdmi_rx.timing_locked);
    let hdr = locked_st.hdr.expect("decoded HDR DRM InfoFrame");
    assert_eq!(hdr.eotf, HdrEotf::Pq);
    assert_eq!(hdr.metadata_id, 0);
    assert_all_logged_opcodes_readonly(locked_dev.transport());
}

#[test]
fn read_status_gates_stale_hdr_on_open_fw_telemetry_mirror() {
    use ms213xtool::proto::hdmi::{HdrEotf, MD_STS_SYNC_VALID};
    use ms213xtool::proto::regs::{
        RX_PKT_DRM_HDR, RX_TIM_HACT_BLK, RX_TIM_HACT_RAW, RX_TIM_HFP_RAW, RX_TIM_HFP_SYNC,
        RX_TIM_HTOT, RX_TIM_STS, RX_TIM_VACT, RX_TIM_VACT_BLK, RX_TIM_VTOT, TELEMETRY_MAGIC,
        TELEMETRY_VER, XRAM_TELEMETRY_BASE,
    };

    let make_locked_pq_mock = |telemetry_hdr: Option<(bool, u8)>| -> MockTransport {
        let mut mock = MockTransport::for_model(ChipModel::Ms2130);
        let x = mock.xdata_mut();
        put_u32_le(x, RX_TIM_STS, MD_STS_SYNC_VALID);
        put_u32_le(x, RX_TIM_HTOT, 2200u32 << 16);
        put_u32_le(x, RX_TIM_HACT_RAW, (280u32 << 16) | 1920);
        put_u32_le(x, RX_TIM_HACT_BLK, (280u32 << 16) | 1920);
        put_u32_le(x, RX_TIM_HFP_RAW, (44u32 << 16) | 88);
        put_u32_le(x, RX_TIM_HFP_SYNC, (44u32 << 16) | 88);
        put_u32_le(x, RX_TIM_VACT_BLK, (45u32 << 16) | 1080);
        put_u32_le(x, RX_TIM_VACT, 1080);
        put_u32_le(x, RX_TIM_VTOT, 1125);
        // Hardware-latched PQ/HDR10 DRM InfoFrame in 0xE4C0..0xE4DF.
        x[usize::from(RX_PKT_DRM_HDR)..usize::from(RX_PKT_DRM_HDR) + 6]
            .copy_from_slice(&[0x01, 0x1A, 0x00, 0x00, 0x5C, 0x02]);
        if let Some((hdr_valid, hdr_eotf)) = telemetry_hdr {
            let tm = usize::from(XRAM_TELEMETRY_BASE);
            x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
            x[tm + 2] = TELEMETRY_VER;
            x[tm + 3] = 42;
            x[tm + 4] = 0x0B | if hdr_valid { 0x80 } else { 0x00 };
            x[tm + 5] = 4;
            x[tm + 0x18] = hdr_eotf;
        }
        mock
    };

    let mut sdr_open_dev = Device::probe(make_locked_pq_mock(Some((false, 0xFF)))).unwrap();
    let sdr_open_st = sdr_open_dev.read_status().unwrap();
    assert!(sdr_open_st.hdmi_rx.timing_locked);
    let sdr_tm = sdr_open_st.telemetry.expect("open FW telemetry mirror");
    assert!(!sdr_tm.hdr_valid);
    assert_eq!(sdr_tm.hdr_eotf, 0xFF);
    assert_eq!(sdr_open_st.hdr, None);
    assert_all_logged_opcodes_readonly(sdr_open_dev.transport());

    let mut hdr_open_dev = Device::probe(make_locked_pq_mock(Some((true, 2)))).unwrap();
    let hdr_open_st = hdr_open_dev.read_status().unwrap();
    assert!(hdr_open_st.hdmi_rx.timing_locked);
    let hdr_tm = hdr_open_st.telemetry.expect("open FW telemetry mirror");
    assert!(hdr_tm.hdr_valid);
    assert_eq!(hdr_tm.hdr_eotf, 2);
    assert_eq!(
        hdr_open_st.hdr.expect("active open FW HDR").eotf,
        HdrEotf::Pq
    );
    assert_all_logged_opcodes_readonly(hdr_open_dev.transport());

    let mut stock_dev = Device::probe(make_locked_pq_mock(None)).unwrap();
    let stock_st = stock_dev.read_status().unwrap();
    assert!(stock_st.hdmi_rx.timing_locked);
    assert_eq!(stock_st.telemetry, None);
    assert_eq!(stock_st.hdr.expect("stock FW HDR").eotf, HdrEotf::Pq);
    assert_all_logged_opcodes_readonly(stock_dev.transport());
}

#[test]
fn read_telemetry_fast_issues_exact_8_b5_transfers_and_rejects_stock() {
    use ms213xtool::proto::regs::{TELEMETRY_MAGIC, TELEMETRY_VER, XRAM_TELEMETRY_BASE};

    for model in [ChipModel::Ms2130, ChipModel::Ms2131s] {
        let mut mock = MockTransport::for_model(model);
        {
            let x = mock.xdata_mut();
            let tm = usize::from(XRAM_TELEMETRY_BASE);
            x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
            x[tm + 2] = TELEMETRY_VER;
            x[tm + 3] = 77;
            // signal_present | hdmi_flag | video_running | hsync_pos | vsync_pos | hdr_valid
            x[tm + 4] = 0x01 | 0x02 | 0x08 | 0x20 | 0x40 | 0x80;
            x[tm + 5] = 4; // RX_ST_LOCKED
            x[tm + 6..tm + 8].copy_from_slice(&1920u16.to_le_bytes());
            x[tm + 8..tm + 10].copy_from_slice(&1080u16.to_le_bytes());
            x[tm + 10..tm + 12].copy_from_slice(&6000u16.to_le_bytes());
            x[tm + 12..tm + 14].copy_from_slice(&14850u16.to_le_bytes());
            x[tm + 0x0E] = 2 | (1 << 2); // YCbCr444, 10bpc, PR=0
            x[tm + 0x0F] = 9; // BT.2020
            x[tm + 0x10] = 16; // VIC 16
            x[tm + 0x12..tm + 0x14].copy_from_slice(&1920u16.to_le_bytes());
            x[tm + 0x14..tm + 0x16].copy_from_slice(&1080u16.to_le_bytes());
            x[tm + 0x16] = 60;
            x[tm + 0x17] = 1; // YUY2
            x[tm + 0x18] = 2; // PQ/HDR10
            x[tm + 0x19] = 0x83; // edid_override=true, edid_fsm=3
            x[tm + 0x1A] = 0x02; // 48 kHz
            x[tm + 0x1B] = 60;
            x[tm + 0x1C..tm + 0x20].copy_from_slice(&42_000u32.to_le_bytes());
        }

        let mut dev = Device::probe(mock).unwrap();
        let before = dev.transport().tx_log().len();
        let tm = dev.read_telemetry_fast().unwrap();
        let fast_reqs = &dev.transport().tx_log()[before..];

        assert_eq!(
            fast_reqs.len(),
            8,
            "read_telemetry_fast must issue exactly 8 0xB5 transfers on {model}"
        );
        let addrs: Vec<u16> = fast_reqs
            .iter()
            .map(|rep| {
                assert_eq!(rep[1], 0xB5, "expected 0xB5 read-data opcode");
                assert!(is_strictly_readonly_report(rep));
                u16::from_be_bytes([rep[2], rep[3]])
            })
            .collect();
        assert_eq!(
            addrs,
            vec![
                0x1F20, 0x1F24, 0x1F28, 0x1F2C, 0x1F30, 0x1F34, 0x1F38, 0x1F3C
            ]
        );
        for &addr in &addrs {
            assert!((0x1F20..=0x1F3C).contains(&addr));
            assert!(!(0xE000..=0xEFFF).contains(&addr));
            assert!(!(0xF600..=0xF6FF).contains(&addr));
            assert!(!(0xF800..=0xF8FF).contains(&addr));
        }

        assert_eq!(tm.seq, 77);
        assert!(tm.signal_present && tm.hdmi_flag && tm.video_running && tm.hdr_valid);
        assert_eq!((tm.in_hactive, tm.in_vactive), (1920, 1080));
        assert_eq!((tm.out_hactive, tm.out_vactive), (1920, 1080));
        assert_eq!(tm.hdr_eotf_name(), "pq_hdr10");
        assert!(tm.edid_override);
        assert_eq!(tm.edid_fsm, 3);
        assert_eq!(tm.vsync_fps_last, 60);
        assert_eq!(tm.vsync_cnt, 42_000);
        assert_all_logged_opcodes_readonly(dev.transport());
    }

    let mut stock_dev = Device::probe(MockTransport::for_model(ChipModel::Ms2130)).unwrap();
    let before_stock = stock_dev.transport().tx_log().len();
    let err = stock_dev.read_telemetry_fast().unwrap_err();
    assert_eq!(stock_dev.transport().tx_log().len() - before_stock, 8);
    assert!(matches!(err, ChipError::Unsupported(_)));
    let msg = err.to_string();
    assert!(msg.contains("0x1F20"));
    assert!(msg.contains("telemetry mirror"));
    assert_all_logged_opcodes_readonly(stock_dev.transport());

    let mut bad_ver_mock = MockTransport::for_model(ChipModel::Ms2130);
    {
        let x = bad_ver_mock.xdata_mut();
        let tm = usize::from(XRAM_TELEMETRY_BASE);
        x[tm..tm + 2].copy_from_slice(&TELEMETRY_MAGIC);
        x[tm + 2] = 2;
    }
    let mut bad_ver_dev = Device::probe(bad_ver_mock).unwrap();
    assert!(matches!(
        bad_ver_dev.read_telemetry_fast(),
        Err(ChipError::Unsupported(_))
    ));
}

#[test]
fn read_status_reads_v3_path_mode_on_open_fw_only() {
    use ms213xtool::hid::MockOpenCfg;
    use ms213xtool::proto::cfg::{CAP_HDMI_TX, CAP_S_SERIES, MscfBody, TARGET_MS2131S};
    use ms213xtool::proto::video::{V3PathMode, XRAM_V3_PATH_MODE};

    let mut stock_mock = MockTransport::for_model(ChipModel::Ms2131s);
    stock_mock.xdata_mut()[usize::from(XRAM_V3_PATH_MODE)] = 0x48;
    let mut stock_dev = Device::probe(stock_mock).unwrap();
    let stock_st = stock_dev.read_status().unwrap();
    assert_eq!(
        stock_st.scaler.as_ref().and_then(|s| s.v3_path_mode),
        None,
        "stock V3 must not interpret XRAM 0x1F00 as open-FW PATH_MODE"
    );

    let cfg = MockOpenCfg::new(
        TARGET_MS2131S,
        CAP_HDMI_TX | CAP_S_SERIES,
        0,
        6,
        &MscfBody::default(),
    );
    let mut open_mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg.clone());
    open_mock.xdata_mut()[usize::from(XRAM_V3_PATH_MODE)] = 0x48;
    let mut open_dev = Device::probe(open_mock).unwrap();
    let open_st = open_dev.read_status().unwrap();
    assert_eq!(
        open_st.scaler.as_ref().and_then(|s| s.v3_path_mode),
        Some(V3PathMode::ScaledMjpeg1x2m)
    );
    assert_all_logged_opcodes_readonly(open_dev.transport());

    let zero_mock = MockTransport::for_model(ChipModel::Ms2131s).with_open_cfg(cfg);
    let mut zero_dev = Device::probe(zero_mock).unwrap();
    let zero_st = zero_dev.read_status().unwrap();
    assert_eq!(zero_st.scaler.as_ref().and_then(|s| s.v3_path_mode), None);
}

#[test]
fn dump_synthetic_v3_flash_parses_16_byte_ascii_serial_and_txless_rejects_edid_mode() {
    use ms213xtool::proto::image::{FLASH_SERIAL_LEN_V3, FLASH_SERIAL_OFFSET_V3};

    let mut fw = make_synth_v3_flash(0x40000, false);
    fw[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
        .copy_from_slice(b"2026052100001234");

    let mut mock = MockTransport::for_model(ChipModel::Ms2130s)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_open_cfg(MockOpenCfg::new(
            TARGET_MS2130S,
            CAP_S_SERIES,
            0,
            6,
            &MscfBody::default(),
        ))
        .with_flash(fw);
    mock.xdata_mut()[0xF01F] = 0x10;
    let mut dev = Device::probe(mock).unwrap();

    let dump = dev
        .dump_firmware(DumpScope::FullFlash, None, None, |_, _| {})
        .unwrap();
    let img = dump.image.unwrap();
    let ser = img.flash_serial.expect("V3 16-byte ASCII serial");
    assert_eq!(ser.offset, FLASH_SERIAL_OFFSET_V3);
    assert_eq!(ser.serial, "2026052100001234");

    // TX-less MS2130S rejects edid_mode=fallback while allowing edid_mode=auto.
    assert_eq!(dev.set_cfg_field(CfgKey::EdidMode, 0).unwrap(), 0);
    assert!(matches!(
        dev.set_cfg_field(CfgKey::EdidMode, 1),
        Err(ChipError::OpenCfgUnsupportedFeature(_))
    ));
}
