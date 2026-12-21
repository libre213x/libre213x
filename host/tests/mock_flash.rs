// SPDX-License-Identifier: GPL-2.0-only

#![cfg(feature = "hid")]
#![forbid(unsafe_code)]

use ms213xtool::chip::{
    ChipError, Device, DryRunOptions, DumpScope, FlashEvent, FlashOptions, FlashReadMethod,
    FlashWriteMethod, HidOnlyOrigin, WriteMode, dump_firmware_with_hid_only, run_dry_run,
    run_flash,
};
use ms213xtool::hid::{DeviceSelector, MockBackend, MockOpenCfg, MockTransport};
use ms213xtool::proto::cfg::{
    CAP_HDMI_TX, CAP_OSD, CAP_S_SERIES, MSCF_BLOB_LEN, MSCF_EDID_LEN, MSCF_MAGIC,
    MSCF_POLICY_OFFSET, MSCF_SCHEMA_VER, MscfBody, TARGET_MS2130, TARGET_MS2130S, TARGET_MS2131,
    TARGET_MS2131S, V3_BANK0_MIRROR_DST, V3_COMMON_MIRROR_SRC, V3_MIRROR_LEN, crc16_ccitt_false,
};
use ms213xtool::proto::chip::{ChipFamily, ChipModel};
use ms213xtool::proto::image::{
    ContainerKind, FLASH_SERIAL_LEN_V3, FLASH_SERIAL_OFFSET_V2, FLASH_SERIAL_OFFSET_V3, HEADER_LEN,
    MagicClass, OSD_BYTE_LEN, OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END, TRAILER_LEN,
    V3_BANKED_CODE_LEN, V3_TRAILER_END, compute_header_sum, sha256_hex,
};
use ms213xtool::proto::regs::{REG_PIN_MUX, SFR_P3, SFR_SPIM_CFG};
use ms213xtool::proto::wire::{
    Framing, OP_ERASE_CHIP, OP_ERASE_DEFER, OP_HID_ONLY_SET, OP_READ_FLASH_8, OP_READ_FLASH_BURST,
};

fn build_mscf_blob(target_id: u8, cap_flags: u8) -> [u8; MSCF_BLOB_LEN] {
    let mut blob = [0u8; MSCF_BLOB_LEN];
    blob[0..4].copy_from_slice(&MSCF_MAGIC);
    blob[4] = MSCF_SCHEMA_VER;
    blob[5] = MSCF_BLOB_LEN as u8;
    blob[6] = target_id;
    blob[7] = cap_flags;
    blob[8] = 1;
    blob[9] = 0;
    blob[11] = MSCF_POLICY_OFFSET;
    blob[12..14].copy_from_slice(&0x0200u16.to_le_bytes());
    blob[14..16].copy_from_slice(&MSCF_EDID_LEN.to_le_bytes());
    let body = MscfBody::default().to_bytes().unwrap();
    blob[22..46].copy_from_slice(&body);
    let crc = crc16_ccitt_false(&blob[..46]);
    blob[46..48].copy_from_slice(&crc.to_le_bytes());
    blob
}

fn seal_3cc3(img: &mut [u8], code_len: usize) {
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

fn build_v2_image(code_len: usize, seed: u8, mscf: Option<(u8, u8)>) -> Vec<u8> {
    let mut img = vec![0xFFu8; HEADER_LEN + code_len + TRAILER_LEN];
    img[0..2].copy_from_slice(&[0x3C, 0xC3]);
    img[2..4].copy_from_slice(&(code_len as u16).to_be_bytes());
    img[4..8].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    img[8] = 0x80;
    img[9..12].copy_from_slice(&[0x00, 0x00, 0x00]);
    img[0x0C..0x10].copy_from_slice(&[0x1A, 0x0C, 0x02, 0x00]);
    for i in 0..code_len {
        img[HEADER_LEN + i] = seed.wrapping_add((i.wrapping_mul(37)) as u8);
    }
    if let Some((tid, caps)) = mscf {
        let blob = build_mscf_blob(tid, caps);
        img[HEADER_LEN + 0x0100..HEADER_LEN + 0x0100 + MSCF_BLOB_LEN].copy_from_slice(&blob);
    }
    seal_3cc3(&mut img, code_len);
    img
}

fn build_v3_image(seed: u8, with_osd: bool, mscf: Option<(u8, u8)>) -> Vec<u8> {
    let total = if with_osd {
        OSD_SLOT0_PADDED_END
    } else {
        V3_TRAILER_END
    };
    let mut img = vec![0xFFu8; total];
    img[0..12].copy_from_slice(&[
        0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00,
    ]);
    img[0x0C..0x10].copy_from_slice(&[0x1A, 0x0C, 0x02, 0x00]);
    for i in 0..V3_BANKED_CODE_LEN {
        img[HEADER_LEN + i] = seed
            .wrapping_add((i >> 3) as u8)
            .wrapping_add((i & 0x1F) as u8);
    }
    if let Some((tid, caps)) = mscf {
        let blob = build_mscf_blob(tid, caps);
        img[HEADER_LEN + 0x0120..HEADER_LEN + 0x0120 + MSCF_BLOB_LEN].copy_from_slice(&blob);
    }
    // Enforce V3 B0:FFD0..FFFF == C:7FD0..7FFF mirror.
    let mut mirror = [0u8; V3_MIRROR_LEN];
    mirror.copy_from_slice(
        &img[HEADER_LEN + V3_COMMON_MIRROR_SRC..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
    );
    img[HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        .copy_from_slice(&mirror);

    if with_osd {
        for i in 0..OSD_BYTE_LEN {
            img[OSD_SLOT0_OFFSET + i] = 0xA0u8.wrapping_add((i & 0x0F) as u8);
        }
    }

    seal_3cc3(&mut img, V3_BANKED_CODE_LEN);
    img
}

fn assert_no_chip_erase(dev: &MockTransport) {
    for rep in dev.tx_log() {
        assert_ne!(rep[1], OP_ERASE_CHIP, "0xFE chip erase must NEVER be sent");
        assert_ne!(
            rep[1], OP_ERASE_DEFER,
            "0xFF defer erase must NEVER be sent"
        );
    }
}

#[test]
fn dry_run_v3_and_v2_unshifted_report1_with_prefix_backup_and_fallback() {
    let v3_img = build_v3_image(0x33, false, None);
    let mut v3_flash = vec![0xFFu8; 0x20000];
    v3_flash[..v3_img.len()].copy_from_slice(&v3_img);
    let v3_dev = MockTransport::for_model(ChipModel::Ms2130s)
        .with_topology(1, 2, "1-1", "usb-0000:00:14.0-1")
        .with_flash(v3_flash)
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_enforce_p3_cs(true)
        .with_sfr(SFR_SPIM_CFG, 0x10)
        .with_sfr(SFR_P3, 0xFF);
    let backend = MockBackend::new(vec![v3_dev]);

    let report = run_dry_run(
        &backend,
        &DryRunOptions {
            expect_backup_bytes: Some(v3_img.clone()),
            read_len: Some(0x20000),
            exit_hid_only: true,
            ..Default::default()
        },
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(report.matched, Some(true));
    assert_eq!(report.prefix_compared_len, Some(v3_img.len()));
    assert_eq!(report.read_len, 0x20000);
    assert_eq!(report.read_method, FlashReadMethod::BulkReport3);
    assert!(report.image_valid);
    assert!(report.exited_hid_only);
    assert!(
        backend
            .device(0)
            .lock()
            .unwrap()
            .erased_sectors()
            .is_empty()
    );

    let v2_img = build_v2_image(0x4200, 0x21, None);
    let mut v2_flash = vec![0xFFu8; 0x10000];
    v2_flash[..v2_img.len()].copy_from_slice(&v2_img);
    let v2_dev = MockTransport::for_model(ChipModel::Ms2131)
        .with_topology(1, 4, "1-2", "usb-0000:00:14.0-2")
        .with_flash(v2_flash)
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_enforce_p3_cs(true)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_sfr(SFR_P3, 0xFF)
        .with_unshifted_report1_in_hid_only(true)
        .with_fail_bulk_report3(true);
    let v2_backend = MockBackend::new(vec![v2_dev]);

    let v2_report = run_dry_run(
        &v2_backend,
        &DryRunOptions {
            expect_backup_bytes: Some(v2_img.clone()),
            ..Default::default()
        },
        &mut |_| {},
    )
    .unwrap();
    assert!(v2_report.unshifted_report1);
    assert_eq!(v2_report.matched, Some(true));
    assert_eq!(v2_report.read_method, FlashReadMethod::UnshiftedE7Report1);
    assert_eq!(v2_report.bytes, v2_img);

    let dev_guard = v2_backend.device(0);
    let dev = dev_guard.lock().unwrap();
    for rep in dev.tx_log() {
        assert_ne!(
            rep[1], OP_READ_FLASH_8,
            "0xF5 must never be sent on unshifted Report 1"
        );
        assert_ne!(
            rep[1], OP_READ_FLASH_BURST,
            "0xF7 must never be sent on unshifted Report 1"
        );
    }
}

#[test]
fn flash_all_four_chips_and_v3b_116k_osd() {
    let cases = [
        (
            ChipModel::Ms2130,
            0x10000usize,
            build_v2_image(0x4200, 0x11, None),
            build_v2_image(0xB800, 0x41, Some((TARGET_MS2130, 0x00))),
            ContainerKind::V2Flat,
            12usize, // ceil((0x30 + 0xB800 + 4) / 4096) = 12
        ),
        (
            ChipModel::Ms2131,
            0x10000usize,
            build_v2_image(0x5000, 0x22, None),
            build_v2_image(0xC400, 0x52, Some((TARGET_MS2131, CAP_HDMI_TX))),
            ContainerKind::V2Flat,
            13usize,
        ),
        (
            ChipModel::Ms2130s,
            0x40000usize,
            build_v3_image(0x33, false, None),
            build_v3_image(0x63, false, Some((TARGET_MS2130S, CAP_S_SERIES))),
            ContainerKind::V3Banked,
            25usize, // ceil(98356 / 4096) = 25
        ),
        (
            ChipModel::Ms2131s,
            0x80000usize,
            build_v3_image(0x44, false, None),
            build_v3_image(
                0x74,
                true,
                Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES | CAP_OSD)),
            ),
            ContainerKind::V3bBankedOsd,
            29usize, // ceil(116736 / 4096) = 29
        ),
    ];

    for (model, flash_cap, initial_img, target_img, expected_kind, expected_sectors) in cases {
        let mut initial_flash = vec![0xFFu8; flash_cap];
        initial_flash[..initial_img.len()].copy_from_slice(&initial_img);
        let mock = MockTransport::for_model(model)
            .with_topology(1, 3, "1-1", "usb-0000:00:14.0-1")
            .with_flash(initial_flash)
            .with_enforce_pin_mux(true)
            .with_enforce_spim_cfg(true)
            .with_enforce_p3_cs(true)
            .with_sfr(SFR_SPIM_CFG, 0x10)
            .with_sfr(SFR_P3, 0xFF)
            .with_unshifted_report1_in_hid_only(model.family() == ChipFamily::V2);
        let backend = MockBackend::new(vec![mock]);

        let report = run_flash(
            &backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: target_img.clone(),
                image_label: format!("{model}.bin"),
                verify_backup_bytes: Some(initial_img.clone()),
                verify_backup_label: Some("backup.bin".into()),
                force_skip_backup_check: false,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: false,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();

        assert_eq!(report.container_kind, expected_kind);
        assert_eq!(report.sectors_erased, expected_sectors);
        assert_eq!(report.image_sha256, sha256_hex(&target_img));
        assert_eq!(report.readback_sha256, report.image_sha256);
        assert!(report.backup_verified);
        assert!(!report.exited_hid_only);

        let dev_arc = backend.device(0);
        let dev = dev_arc.lock().unwrap();
        assert_eq!(&dev.flash()[..target_img.len()], target_img.as_slice());
        assert_eq!(dev.erased_sectors().len(), expected_sectors);
        assert_no_chip_erase(&dev);
    }
}

#[test]
fn flash_v2_preserves_sector_f000_per_unit_serial_with_64k_backup() {
    let mut backup_64k = vec![0xFFu8; 0x10000];
    let old_v2 = build_v2_image(0x8000, 0x15, None);
    backup_64k[..old_v2.len()].copy_from_slice(&old_v2);
    let serial = [2u8, 0, 2, 6, 0, 1, 0, 5];
    backup_64k[FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + 8].copy_from_slice(&serial);

    // 52 KiB open V2 image: ceil((0x30 + 0xCE00 + 4) / 4096) = 13 sectors (0x0000..0xD000).
    let open_v2 = build_v2_image(0xCE00, 0x77, Some((TARGET_MS2131, CAP_HDMI_TX)));

    let mock = MockTransport::for_model(ChipModel::Ms2131)
        .with_topology(1, 5, "1-3", "usb-0000:00:14.0-3")
        .with_flash(backup_64k.clone())
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_enforce_p3_cs(true)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_sfr(SFR_P3, 0xFF)
        .with_unshifted_report1_in_hid_only(true);
    let backend = MockBackend::new(vec![mock]);

    let report = run_flash(
        &backend,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: open_v2.clone(),
            image_label: "ms2131.bin".into(),
            verify_backup_bytes: Some(backup_64k),
            verify_backup_label: Some("backup64k.bin".into()),
            force_skip_backup_check: false,
            allow_target_mismatch: false,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(report.sectors_erased, 13);
    let dev_arc = backend.device(0);
    let dev = dev_arc.lock().unwrap();
    assert!(
        !dev.erased_sectors().contains(&0xF000),
        "sector 0xF000 must NEVER be erased"
    );
    assert_eq!(
        &dev.flash()[FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + 8],
        &serial
    );
    assert_eq!(&dev.flash()[..open_v2.len()], open_v2.as_slice());
    assert_no_chip_erase(&dev);
}

#[test]
fn flash_v2_64k_sector_f000_read_modify_preserves_00fc40_serial_and_tail() {
    let serial = [9u8, 1, 4, 5, 3, 3, 9, 4];
    let tail_sentinel = [0xA5u8, 0x5A, 0x3C];
    let sentinel_ofs = 0x00FF00usize;

    // 64,563 B V2 image (code_len = 0xFBFF with pinned COLD_RST @ 0xFBE6) reaches sector 0xF000.
    let full_v2 = build_v2_image(0xFBFF, 0x3A, Some((TARGET_MS2130, 0x18)));
    assert_eq!(full_v2.len(), 0x0FC33);

    for (write_mode, want_method) in [
        (WriteMode::Bulk, FlashWriteMethod::BulkReport3),
        (WriteMode::Write4b, FlashWriteMethod::Write4B),
        (WriteMode::Write1b, FlashWriteMethod::Write1B),
    ] {
        let mut init_flash = vec![0xFFu8; 0x40000];
        let old_v2 = build_v2_image(0xDA90, 0x11, None);
        init_flash[..old_v2.len()].copy_from_slice(&old_v2);
        init_flash[FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + 8].copy_from_slice(&serial);
        init_flash[sentinel_ofs..sentinel_ofs + tail_sentinel.len()]
            .copy_from_slice(&tail_sentinel);
        // NVS sector at 0x10000 must stay untouched as well.
        init_flash[0x10000..0x10004].copy_from_slice(b"NV\x01\x01");

        let mock = MockTransport::for_model(ChipModel::Ms2130)
            .with_topology(6, 1, "6-1", "usb-0000:00:14.0-1")
            .with_flash(init_flash)
            .with_enforce_pin_mux(true)
            .with_enforce_spim_cfg(true)
            .with_enforce_p3_cs(true)
            .with_sfr(SFR_SPIM_CFG, 0xD0)
            .with_sfr(SFR_P3, 0xFB);
        let backend = MockBackend::new(vec![mock]);

        let report = run_flash(
            &backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: full_v2.clone(),
                image_label: "ms2130.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: false,
                exit_hid_only: false,
                write_mode,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();

        assert_eq!(report.sectors_erased, 16);
        assert_eq!(report.write_method, want_method);
        let dev_arc = backend.device(0);
        let dev = dev_arc.lock().unwrap();
        assert!(dev.erased_sectors().contains(&0xF000));
        assert_eq!(&dev.flash()[..full_v2.len()], full_v2.as_slice());
        assert_eq!(
            &dev.flash()[FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + 8],
            &serial
        );
        assert_eq!(
            &dev.flash()[sentinel_ofs..sentinel_ofs + tail_sentinel.len()],
            &tail_sentinel
        );
        assert_eq!(&dev.flash()[0x10000..0x10004], b"NV\x01\x01");
        assert_no_chip_erase(&dev);
    }
}

#[test]
fn flash_v3a_and_v3b_preserve_018040_serial_across_sector_18_with_sha256_order() {
    let serial_v3a = *b"2026052100001234";
    let serial_v3b = *b"2026052100009999";
    let tail_sentinel = [0xA5u8, 0x5A, 0x3C];
    let v3a_sentinel_ofs = 0x018200usize;
    let v3b_sentinel_ofs = 0x018F00usize;

    let v3a_img = build_v3_image(
        0x31,
        false,
        Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES)),
    );
    assert_eq!(v3a_img.len(), V3_TRAILER_END);
    let v3b_img = build_v3_image(
        0x52,
        true,
        Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES | CAP_OSD)),
    );
    assert_eq!(v3b_img.len(), OSD_SLOT0_PADDED_END);
    assert!(
        v3b_img[FLASH_SERIAL_OFFSET_V3..0x19000]
            .iter()
            .all(|&b| b == 0xFF)
    );

    let old_v3 = build_v3_image(0x11, false, None);

    for (write_mode, want_method) in [
        (WriteMode::Bulk, FlashWriteMethod::BulkReport3),
        (WriteMode::Write4b, FlashWriteMethod::Write4B),
        (WriteMode::Write1b, FlashWriteMethod::Write1B),
    ] {
        // 1. V3a (98,356 B): sector 0x18000 erased, 0x018040..0x018FFF preserved & readback-verified.
        let mut init_a = vec![0xFFu8; 0x40000];
        init_a[..old_v3.len()].copy_from_slice(&old_v3);
        init_a[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
            .copy_from_slice(&serial_v3a);
        init_a[v3a_sentinel_ofs..v3a_sentinel_ofs + tail_sentinel.len()]
            .copy_from_slice(&tail_sentinel);
        init_a[0x20000..0x20004].copy_from_slice(b"NV\x01\x01");

        let mock_a = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(8, 13, "8-1.3", "usb-0000:00:14.0-1.3")
            .with_flash(init_a)
            .with_enforce_pin_mux(true)
            .with_enforce_spim_cfg(true)
            .with_enforce_p3_cs(true)
            .with_sfr(SFR_SPIM_CFG, 0xD0)
            .with_sfr(SFR_P3, 0xFB);
        let backend_a = MockBackend::new(vec![mock_a]);

        let rep_a = run_flash(
            &backend_a,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: v3a_img.clone(),
                image_label: "ms2131s.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: false,
                exit_hid_only: false,
                write_mode,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();

        assert_eq!(rep_a.sectors_erased, 25);
        assert_eq!(rep_a.write_method, want_method);
        assert_eq!(rep_a.readback_sha256, sha256_hex(&v3a_img));
        {
            let dev_arc = backend_a.device(0);
            let dev = dev_arc.lock().unwrap();
            assert!(dev.erased_sectors().contains(&0x18000));
            assert_eq!(&dev.flash()[..v3a_img.len()], v3a_img.as_slice());
            assert_eq!(
                &dev.flash()[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3],
                &serial_v3a
            );
            assert_eq!(
                &dev.flash()[v3a_sentinel_ofs..v3a_sentinel_ofs + tail_sentinel.len()],
                &tail_sentinel
            );
            assert_eq!(&dev.flash()[0x20000..0x20004], b"NV\x01\x01");
            assert_no_chip_erase(&dev);
        }

        // 2. V3b (116,736 B): image overlaps 0x018040..0x018FFF with 0xFF padding; SHA-256 must
        //    verify BEFORE restoring serial, then readback-verify 0x018040..0x018FFF.
        let mut init_b = vec![0xFFu8; 0x40000];
        init_b[..old_v3.len()].copy_from_slice(&old_v3);
        init_b[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
            .copy_from_slice(&serial_v3b);
        init_b[v3b_sentinel_ofs..v3b_sentinel_ofs + tail_sentinel.len()]
            .copy_from_slice(&tail_sentinel);

        let mock_b = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(8, 13, "8-1.3", "usb-0000:00:14.0-1.3")
            .with_flash(init_b)
            .with_enforce_pin_mux(true)
            .with_enforce_spim_cfg(true)
            .with_enforce_p3_cs(true)
            .with_sfr(SFR_SPIM_CFG, 0xD0)
            .with_sfr(SFR_P3, 0xFB);
        let backend_b = MockBackend::new(vec![mock_b]);

        let rep_b = run_flash(
            &backend_b,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: v3b_img.clone(),
                image_label: "ms2131s_osd.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: false,
                exit_hid_only: false,
                write_mode,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();

        assert_eq!(rep_b.sectors_erased, 29);
        assert_eq!(rep_b.write_method, want_method);
        assert_eq!(rep_b.readback_sha256, sha256_hex(&v3b_img));
        {
            let dev_arc = backend_b.device(0);
            let dev = dev_arc.lock().unwrap();
            assert!(dev.erased_sectors().contains(&0x18000));
            assert_eq!(&dev.flash()[..0x18040], &v3b_img[..0x18040]);
            assert_eq!(
                &dev.flash()[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3],
                &serial_v3b
            );
            assert_eq!(
                &dev.flash()[v3b_sentinel_ofs..v3b_sentinel_ofs + tail_sentinel.len()],
                &tail_sentinel
            );
            assert_eq!(
                &dev.flash()[0x19000..v3b_img.len()],
                &v3b_img[0x19000..v3b_img.len()]
            );
            assert_no_chip_erase(&dev);
        }
    }

    // 3. Full SPI backup image (>=256 KiB) with non-0xFF bytes in 0x018040..0x018FFF must NOT be
    //    rejected; instead preservation is skipped and the backup image is flashed verbatim.
    let mut full_backup = vec![0xFFu8; 0x40000];
    full_backup[..v3b_img.len()].copy_from_slice(&v3b_img);
    let backup_serial = *b"9999888877776666";
    full_backup[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
        .copy_from_slice(&backup_serial);

    let mut init_flash = vec![0xFFu8; 0x40000];
    init_flash[..old_v3.len()].copy_from_slice(&old_v3);
    init_flash[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
        .copy_from_slice(b"1111222233334444");

    let mock_full = MockTransport::for_model(ChipModel::Ms2131s)
        .with_topology(8, 13, "8-1.3", "usb-0000:00:14.0-1.3")
        .with_flash(init_flash)
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_enforce_p3_cs(true)
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_sfr(SFR_P3, 0xFB);
    let backend_full = MockBackend::new(vec![mock_full]);
    let rep_full = run_flash(
        &backend_full,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: full_backup.clone(),
            image_label: "backup_256k.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep_full.readback_sha256, sha256_hex(&full_backup));
    assert_eq!(
        &backend_full.device(0).lock().unwrap().flash()
            [FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3],
        &backup_serial
    );

    // 4. Corrupt write at 0x018040 during V3a serial restore fails readback verify cleanly.
    let mut init_err = vec![0xFFu8; 0x40000];
    init_err[..old_v3.len()].copy_from_slice(&old_v3);
    init_err[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
        .copy_from_slice(&serial_v3a);
    let mock_err = MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
        .with_flash(init_err)
        .with_corrupt_write_offset(Some(FLASH_SERIAL_OFFSET_V3));
    let backend_err = MockBackend::new(vec![mock_err]);
    let err = run_flash(
        &backend_err,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: v3a_img,
            image_label: "ms2131s.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    match err {
        ChipError::FlashOp(msg) => {
            assert!(msg.contains("V3 serial restore verification failed"));
            assert!(msg.contains("0x018040"));
        }
        other => panic!("expected V3 serial restore FlashOp error, got {other:?}"),
    }
    assert!(backend_err.device(0).lock().unwrap().is_hid_only());
}

#[test]
fn flash_multi_device_excludes_preexisting_0001_and_enforces_same_port() {
    let old_v3 = build_v3_image(0x10, false, None);
    let new_v3 = build_v3_image(
        0x88,
        false,
        Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES)),
    );

    let mut target_flash = vec![0xFFu8; 0x40000];
    target_flash[..old_v3.len()].copy_from_slice(&old_v3);
    let target = MockTransport::for_model(ChipModel::Ms2131s)
        .with_topology(1, 4, "1-2.1", "usb-0000:00:14.0-2.1")
        .with_flash(target_flash);

    // Pre-existing sibling already parked in 345f:0001 on a different port.
    let sibling_flash = vec![0x5Au8; 0x40000];
    let sibling = MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
        .with_topology(1, 9, "1-2.2", "usb-0000:00:14.0-2.2")
        .with_flash(sibling_flash.clone());

    let backend = MockBackend::new(vec![target, sibling]);
    let sel_port = DeviceSelector {
        port: Some("1-2.1".into()),
        ..Default::default()
    };

    let report = run_flash(
        &backend,
        &FlashOptions {
            selector: sel_port.clone(),
            image_bytes: new_v3.clone(),
            image_label: "ms2131s.bin".into(),
            verify_backup_bytes: Some(old_v3.clone()),
            verify_backup_label: Some("backup.bin".into()),
            force_skip_backup_check: false,
            allow_target_mismatch: false,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(report.readback_sha256, sha256_hex(&new_v3));

    let sib_arc = backend.device(1);
    let sib = sib_arc.lock().unwrap();
    assert!(sib.erased_sectors().is_empty());
    assert_eq!(sib.flash(), sibling_flash.as_slice());

    let stuck_target = MockTransport::for_model(ChipModel::Ms2131s)
        .with_topology(1, 4, "1-2.1", "usb-0000:00:14.0-2.1")
        .with_flash(vec![0xFFu8; 0x40000])
        .with_ignore_0xfc(true);
    let stuck_sibling =
        MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
            .with_topology(1, 9, "1-2.2", "usb-0000:00:14.0-2.2")
            .with_flash(sibling_flash.clone());
    let stuck_backend = MockBackend::new(vec![stuck_target, stuck_sibling]);

    let err = run_flash(
        &stuck_backend,
        &FlashOptions {
            selector: sel_port,
            image_bytes: new_v3,
            image_label: "ms2131s.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 1.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, ChipError::ReenumTimeout { .. }));
    assert!(
        stuck_backend
            .device(1)
            .lock()
            .unwrap()
            .erased_sectors()
            .is_empty()
    );
}

#[test]
fn flash_family_and_mscf_target_id_guards_refuse_before_0xfc() {
    let v2_img = build_v2_image(0x4200, 0x11, Some((TARGET_MS2131, CAP_HDMI_TX)));
    let v3_30s_img = build_v3_image(0x22, false, Some((TARGET_MS2130S, CAP_S_SERIES)));

    let v3_mock = MockTransport::for_model(ChipModel::Ms2131s).with_flash(vec![0xFF; 0x40000]);
    let backend_v3 = MockBackend::new(vec![v3_mock]);
    let err = run_flash(
        &backend_v3,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: v2_img.clone(),
            image_label: "ms2131.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: true,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, ChipError::FamilyMismatch { .. }));
    assert_eq!(backend_v3.device(0).lock().unwrap().reenum_count(), 0);

    let err_tid = run_flash(
        &backend_v3,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: v3_30s_img.clone(),
            image_label: "ms2130s.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(
        err_tid,
        ChipError::TargetIdMismatch {
            image_target_id: TARGET_MS2130S,
            ..
        }
    ));
    assert_eq!(backend_v3.device(0).lock().unwrap().reenum_count(), 0);

    let ok = run_flash(
        &backend_v3,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: v3_30s_img,
            image_label: "ms2130s.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: true,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap();
    assert!(
        ok.warnings
            .iter()
            .any(|w| w.contains("--allow-target-mismatch"))
    );

    let open_cfg_31 = MockOpenCfg::new(TARGET_MS2131, CAP_HDMI_TX, 1, 0, &MscfBody::default());
    let rec_v2 = MockTransport::new(0x345F, 0x0001, ChipFamily::V2, Framing::NumberedReport1)
        .with_open_cfg(open_cfg_31)
        .with_flash(vec![0xFF; 0x10000]);
    let backend_open = MockBackend::new(vec![rec_v2]);
    let v2_30_img = build_v2_image(0x4200, 0x33, Some((TARGET_MS2130, 0x00)));
    let err_open = run_flash(
        &backend_open,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: v2_30_img,
            image_label: "ms2130.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(
        err_open,
        ChipError::TargetIdMismatch {
            image_target_id: TARGET_MS2130,
            ..
        }
    ));
}

#[test]
fn flash_backup_guards_and_user_abort_never_erase() {
    let old_v3 = build_v3_image(0x10, false, None);
    let new_v3 = build_v3_image(0x20, false, None);
    let wrong_backup = build_v3_image(0x99, false, None);

    let mut flash = vec![0xFFu8; 0x40000];
    flash[..old_v3.len()].copy_from_slice(&old_v3);
    let mock = MockTransport::for_model(ChipModel::Ms2131s).with_flash(flash.clone());
    let backend = MockBackend::new(vec![mock]);

    let err_req = run_flash(
        &backend,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: new_v3.clone(),
            image_label: "new.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: false,
            allow_target_mismatch: false,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err_req, ChipError::BackupRequired));
    assert_eq!(backend.device(0).lock().unwrap().reenum_count(), 0);

    let err_mis = run_flash(
        &backend,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: new_v3.clone(),
            image_label: "new.bin".into(),
            verify_backup_bytes: Some(wrong_backup),
            verify_backup_label: Some("wrong.bin".into()),
            force_skip_backup_check: false,
            allow_target_mismatch: false,
            already_hid_only: false,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err_mis, ChipError::BackupMismatch { .. }));
    assert!(
        backend
            .device(0)
            .lock()
            .unwrap()
            .erased_sectors()
            .is_empty()
    );

    let err_abort = run_flash(
        &backend,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: new_v3,
            image_label: "new.bin".into(),
            verify_backup_bytes: Some(old_v3),
            verify_backup_label: Some("old.bin".into()),
            force_skip_backup_check: false,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(false),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err_abort, ChipError::Aborted(_)));
    assert!(
        backend
            .device(0)
            .lock()
            .unwrap()
            .erased_sectors()
            .is_empty()
    );
    assert_eq!(backend.device(0).lock().unwrap().flash(), flash.as_slice());
}

#[test]
fn flash_write_fallback_chain_report3_to_0x34_to_0xf6() {
    let img = build_v2_image(0x2003, 0x55, None); // non-multiple of 4 tests trailing 1B writes too

    let dev_4b = MockTransport::new(0x345F, 0x0001, ChipFamily::V2, Framing::NumberedReport1)
        .with_flash(vec![0xFF; 0x10000])
        .with_fail_bulk_write(true);
    let backend_4b = MockBackend::new(vec![dev_4b]);
    let rep_4b = run_flash(
        &backend_4b,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: img.clone(),
            image_label: "v2.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep_4b.write_method, FlashWriteMethod::Write4B);
    assert_eq!(rep_4b.readback_sha256, sha256_hex(&img));

    let dev_1b = MockTransport::new(0x345F, 0x0001, ChipFamily::V2, Framing::NumberedReport1)
        .with_flash(vec![0xFF; 0x10000])
        .with_fail_bulk_write(true)
        .with_disable_0x34_write(true);
    let backend_1b = MockBackend::new(vec![dev_1b]);
    let rep_1b = run_flash(
        &backend_1b,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: img.clone(),
            image_label: "v2.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep_1b.write_method, FlashWriteMethod::Write1B);
    assert_eq!(rep_1b.readback_sha256, sha256_hex(&img));

    let dev_bulk_fail =
        MockTransport::new(0x345F, 0x0001, ChipFamily::V2, Framing::NumberedReport1)
            .with_flash(vec![0xFF; 0x10000])
            .with_fail_bulk_write(true);
    let backend_bf = MockBackend::new(vec![dev_bulk_fail]);
    let err_bf = run_flash(
        &backend_bf,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: img,
            image_label: "v2.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Bulk,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err_bf, ChipError::WriteProbeFailed(_)));
}

#[test]
fn flash_bit_flip_readback_mismatch_stays_parked_in_hid_only() {
    let img = build_v3_image(0x42, false, None);
    let dev = MockTransport::for_model(ChipModel::Ms2131s)
        .with_flash(vec![0xFF; 0x40000])
        .with_corrupt_write_offset(Some(0x1234));
    let backend = MockBackend::new(vec![dev]);

    let err = run_flash(
        &backend,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: img,
            image_label: "ms2131s.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: Some("stock_backup.bin".into()),
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: false,
            wait_replug: false,
            reboot: true,
            exit_hid_only: true,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();

    match err {
        ChipError::ReadbackMismatch {
            first_diff_offset,
            ref backup_hint,
            ..
        } => {
            assert_eq!(first_diff_offset, 0x1234);
            assert_eq!(backup_hint.as_deref(), Some("stock_backup.bin"));
            let msg = err.to_string();
            assert!(msg.contains("NOT rebooted"));
            assert!(msg.contains("--in-recovery"));
        }
        other => panic!("expected ReadbackMismatch, got {other:?}"),
    }

    let dev_arc = backend.device(0);
    let d = dev_arc.lock().unwrap();
    assert!(d.is_hid_only());
    assert_eq!(d.reenum_count(), 1);
}

#[test]
fn flash_readonly_stub_fails_spi_setup_or_sector0_witness() {
    let img = build_v2_image(0x2000, 0x11, None);

    let gated = MockTransport::new(0x345F, 0x0001, ChipFamily::V2, Framing::NumberedReport1)
        .with_flash(vec![0xAA; 0x10000])
        .with_readonly_stub(true);
    let backend_gated = MockBackend::new(vec![gated]);
    let err_gated = run_flash(
        &backend_gated,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: img.clone(),
            image_label: "v2.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err_gated, ChipError::SpiSetupFailed { .. }));

    let mut open_ro = MockTransport::new(0x345F, 0x0001, ChipFamily::V2, Framing::NumberedReport1)
        .with_flash(vec![0xAA; 0x10000])
        .with_sfr(SFR_SPIM_CFG, 0xD0)
        .with_sfr(SFR_P3, 0xFA)
        .with_readonly_stub(true);
    open_ro.xdata_mut()[usize::from(REG_PIN_MUX)] = 0x10;
    let backend_ro = MockBackend::new(vec![open_ro]);
    let err_ro = run_flash(
        &backend_ro,
        &FlashOptions {
            selector: DeviceSelector::default(),
            image_bytes: img,
            image_label: "v2.bin".into(),
            verify_backup_bytes: None,
            verify_backup_label: None,
            force_skip_backup_check: true,
            allow_target_mismatch: false,
            already_hid_only: true,
            wait_replug: false,
            reboot: false,
            exit_hid_only: false,
            write_mode: WriteMode::Auto,
            reenum_timeout_secs: 5.0,
        },
        |_| Ok(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err_ro, ChipError::Sector0EraseFailed));
}

#[test]
fn stock_v3_stream_live_unstick_and_stock_ram_exit_restore() {
    // 1. Stock V3 MS2131S with stream_live spin condition + RAM descriptors at 0x1050/0x1062.
    let mut v3 = MockTransport::for_model(ChipModel::Ms2131s)
        .with_topology(1, 2, "1-1", "usb-0000:00:14.0-1")
        .with_flash(build_v3_image(0x31, false, None));
    let mut idata = [0u8; 256];
    idata[0x33] = 1;
    idata[0x36] = 1;
    v3 = v3.with_idata(&idata);
    v3.xdata_mut()[0x1050..0x1054].copy_from_slice(&[0x12, 0x01, 0x00, 0x02]);
    v3.xdata_mut()[0x1062..0x1066].copy_from_slice(&[0x12, 0x01, 0x20, 0x03]);
    v3.xdata_mut()[0x3F02] = 1;
    v3.xdata_mut()[0x12B2] = 0;

    let mut dev = Device::probe(v3).unwrap();
    dev.send_enter_hid_only_cmd().unwrap();
    assert_eq!(
        dev.transport().xdata()[0x12B2],
        1,
        "stock V3 stream_live spin unstick must write 0x12B2 = 1"
    );

    // 1b. Stock V3 MS2131S in 345f:0001 with clobbered RAM descriptors at 0x1050/0x1062 and if_hid=0xFF.
    let mut v3_rec = MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1);
    let expect_hs_v3 = [
        0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x5F, 0x34, 0x01, 0x00,
    ];
    let expect_ss_v3 = [
        0x12, 0x01, 0x20, 0x03, 0x00, 0x00, 0x00, 0x09, 0x5F, 0x34, 0x01, 0x00,
    ];
    v3_rec.xdata_mut()[0x1050..0x1050 + 12].copy_from_slice(&expect_hs_v3);
    v3_rec.xdata_mut()[0x1062..0x1062 + 12].copy_from_slice(&expect_ss_v3);
    v3_rec.xdata_mut()[0x119A] = 0xFF;
    v3_rec.xdata_mut()[usize::from(REG_PIN_MUX)] = 0x10;

    let mut dev_v3_rec = Device::probe(v3_rec).unwrap();
    dev_v3_rec
        .exit_hid_only(Some(HidOnlyOrigin {
            orig_vid: 0x345F,
            orig_pid: 0x2133,
            orig_iface: 4,
            orig_pin_mux: Some(0x00),
        }))
        .unwrap();
    let tv3 = dev_v3_rec.transport();
    assert_eq!(&tv3.xdata()[0x1050 + 4..0x1050 + 7], &[0xEF, 0x02, 0x01]);
    assert_eq!(&tv3.xdata()[0x1050 + 10..0x1050 + 12], &[0x33, 0x21]);
    assert_eq!(&tv3.xdata()[0x1062 + 10..0x1062 + 12], &[0x33, 0x21]);
    assert_eq!(tv3.xdata()[0x119A], 4);
    assert_eq!(tv3.raw_device_writes().len(), 2);
    assert_eq!(tv3.raw_device_writes()[0].0, 0x20);
    assert_eq!(tv3.raw_device_writes()[0].2[0], 0x01); // V3 keeps Report ID 1
    assert_eq!(tv3.raw_device_writes()[1].0, 0x20);
    assert_eq!(tv3.raw_device_writes()[1].2[0], 0x01);
    assert_eq!(
        &tv3.raw_device_writes()[1].2[1..5],
        &[0xB6, 0xDD, 0xFF, 0x5A]
    );
    assert!(!tv3.is_hid_only());

    // 2. Stock V2 MS2131 in 345f:0001 with clobbered RAM descriptors at 0x1BE7/0x1BF9 and if_hid=0xFF.
    let mut v2_rec = MockTransport::new(0x345F, 0x0001, ChipFamily::V2, Framing::NumberedReport1)
        .with_unshifted_report1_in_hid_only(true);
    let expect_hs = [
        0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x5F, 0x34, 0x01, 0x00,
    ];
    let expect_ss = [
        0x12, 0x01, 0x20, 0x03, 0x00, 0x00, 0x00, 0x09, 0x5F, 0x34, 0x01, 0x00,
    ];
    v2_rec.xdata_mut()[0x1BE7..0x1BE7 + 12].copy_from_slice(&expect_hs);
    v2_rec.xdata_mut()[0x1BF9..0x1BF9 + 12].copy_from_slice(&expect_ss);
    v2_rec.xdata_mut()[0x119A] = 0xFF;
    v2_rec.xdata_mut()[usize::from(REG_PIN_MUX)] = 0x10;

    let mut dev_v2 = Device::probe(v2_rec).unwrap();
    assert!(dev_v2.info().unshifted_report1);
    dev_v2
        .exit_hid_only(Some(HidOnlyOrigin {
            orig_vid: 0x345F,
            orig_pid: 0x2131,
            orig_iface: 4,
            orig_pin_mux: Some(0x00),
        }))
        .unwrap();

    let t = dev_v2.transport();
    assert_eq!(&t.xdata()[0x1BE7 + 4..0x1BE7 + 7], &[0xEF, 0x02, 0x01]);
    assert_eq!(&t.xdata()[0x1BE7 + 10..0x1BE7 + 12], &[0x31, 0x21]);
    assert_eq!(&t.xdata()[0x1BF9 + 10..0x1BF9 + 12], &[0x31, 0x21]);
    assert_eq!(t.xdata()[0x119A], 4);
    let raw = t.raw_device_writes();
    assert_eq!(raw.len(), 2);
    assert_eq!(raw[0].0, 0x20);
    assert_eq!(raw[0].1, 4);
    assert_eq!(raw[0].2[0], 0x00); // V2 drops back to unnumbered Report 0 after 0xFC 0x00
    assert_eq!(raw[1].0, 0x20);
    assert_eq!(raw[1].1, 4);
    assert_eq!(raw[1].2[0], 0x00);
    assert_eq!(&raw[1].2[1..5], &[0xB6, 0xDD, 0xFF, 0x5A]);
    assert_eq!(t.xdata()[usize::from(REG_PIN_MUX)], 0x00);
    assert!(!t.is_hid_only());
}

#[test]
fn mask_rom_534d_2130_and_2131_rescue_and_dump_enter_hid_only() {
    let img = build_v2_image(0x3000, 0x66, Some((TARGET_MS2131, CAP_HDMI_TX)));

    for pid in [0x2130u16, 0x2131u16] {
        let rom = MockTransport::new(0x534D, pid, ChipFamily::V2, Framing::UnnumberedReport0)
            .with_flash(vec![0xFF; 0x10000])
            .with_sfr(SFR_SPIM_CFG, 0x10)
            .with_sfr(SFR_P3, 0xFF)
            .with_enforce_pin_mux(true)
            .with_enforce_spim_cfg(true)
            .with_enforce_p3_cs(true);
        let backend = MockBackend::new(vec![rom]);

        let report = run_flash(
            &backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: img.clone(),
                image_label: "rescue.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: false,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();

        assert_eq!(report.write_method, FlashWriteMethod::Write4B);
        assert_eq!(report.readback_sha256, sha256_hex(&img));
        let dev_arc = backend.device(0);
        let dev = dev_arc.lock().unwrap();
        assert!(
            dev.tx_log().iter().all(|r| r[1] != OP_HID_ONLY_SET),
            "Mask ROM 534d:{pid:04x} must not send 0xFC"
        );
        assert_eq!(&dev.flash()[..img.len()], img.as_slice());
    }

    let v3_img = build_v3_image(0x55, false, None);
    let mut v3_flash = vec![0xFFu8; 0x20000];
    v3_flash[..v3_img.len()].copy_from_slice(&v3_img);
    let gated = MockTransport::for_model(ChipModel::Ms2130s)
        .with_topology(1, 7, "1-4", "usb-0000:00:14.0-4")
        .with_flash(v3_flash.clone())
        .with_sfr(SFR_SPIM_CFG, 0x10)
        .with_sfr(SFR_P3, 0xFF)
        .with_enforce_pin_mux(true)
        .with_enforce_spim_cfg(true)
        .with_enforce_p3_cs(true);
    let mut ro_dev = Device::probe(gated.clone()).unwrap();
    assert!(matches!(
        ro_dev.dump_firmware(DumpScope::ImageOnly, None, None, |_, _| {}),
        Err(ChipError::SpiGated { .. })
    ));

    let backend = MockBackend::new(vec![gated]);
    let dump = dump_firmware_with_hid_only(
        &backend,
        &DeviceSelector::default(),
        DumpScope::ImageOnly,
        None,
        None,
        false,
        true,
        5.0,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(dump.bytes, v3_img);
    assert!(dump.image.unwrap().code_checksum_ok);
}

#[test]
fn enter_hid_only_tolerates_immediate_disconnect_eproto_and_preserves_timeout_error() {
    let v2_img = build_v2_image(0x4000, 0x42, None);
    let mut v2_flash = vec![0xFFu8; 0x10000];
    v2_flash[..v2_img.len()].copy_from_slice(&v2_img);
    let fast_drop = MockTransport::for_model(ChipModel::Ms2130)
        .with_topology(8, 34, "8-1.3", "usb-0000:c3:00.4-1.3")
        .with_flash(v2_flash.clone())
        .with_0xfc_disconnect_error(true);
    let backend = MockBackend::new(vec![fast_drop]);
    let mut logs = Vec::new();
    let dry = run_dry_run(
        &backend,
        &DryRunOptions {
            expect_sha256: Some(sha256_hex(&v2_flash)),
            read_len: Some(v2_flash.len() as u32),
            reenum_timeout_secs: 5.0,
            ..DryRunOptions::default()
        },
        &mut |ev| {
            if let FlashEvent::Log(msg) = ev {
                logs.push(msg);
            }
        },
    )
    .unwrap();
    assert_eq!(dry.pid, 0x0001);
    assert_eq!(dry.sha256, sha256_hex(&v2_flash));
    assert_eq!(dry.matched, Some(true));
    assert!(logs.iter().any(|l| l.contains("EPROTO")));

    let stuck = MockTransport::for_model(ChipModel::Ms2130)
        .with_topology(8, 35, "8-1.4", "usb-0000:c3:00.4-1.4")
        .with_flash(v2_flash)
        .with_ignore_0xfc(true)
        .with_0xfc_disconnect_error(true);
    let backend_stuck = MockBackend::new(vec![stuck]);
    let err = run_dry_run(
        &backend_stuck,
        &DryRunOptions {
            reenum_timeout_secs: 0.5,
            ..DryRunOptions::default()
        },
        &mut |_| {},
    )
    .unwrap_err();
    match err {
        ChipError::ReenumTimeout { last_error, .. } => {
            assert!(
                last_error.as_deref().is_some_and(|m| m.contains("EPROTO")),
                "expected EPROTO in timeout last_error, got {last_error:?}"
            );
        }
        other => panic!("expected ReenumTimeout, got {other:?}"),
    }
}

mod cold_reset_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ms213xtool::hid::{DeviceBackend, DeviceInfo, MockHandle, Transport, TransportError};
    use ms213xtool::proto::cfg::CAP2_COLD_RESET;
    use ms213xtool::proto::wire::{
        BULK_REPORT_LEN, CFG_SUB_GET_INFO2, COLD_RESET_MAGIC, FEATURE_REPORT_LEN, OP_OPEN_CFG,
        OP_WRITE_DATA, OPEN_CFG_ACK_MASK, PAYLOAD_LEN, cold_reset_report, validate_flash_report,
        validate_xfer8_report,
    };

    #[derive(Debug, Clone)]
    enum Info2Mode {
        /// Respond with `0xA0 0x86 cap2 fw_patch 0 0 0 0` (open FW >= 0.5).
        Supported { cap2: u8, fw_patch: u8 },
        /// Respond with `0xA0 0x86 0 0 0 0 0 1` (`CFG_ERR_BAD_KEY`, older open FW <= 0.4.x).
        OldOpenFwBadKey,
        /// Echo `[0xA0, 0x06, ...]` unchanged (stock FW / Mask ROM).
        StockEcho,
    }

    #[derive(Debug)]
    struct ColdResetState {
        info2: Info2Mode,
        reenum_on_cold_reset: bool,
        reappear_in_recovery: bool,
        disconnect_err_on_cold_reset: bool,
        cold_reset_cmds: Vec<[u8; FEATURE_REPORT_LEN]>,
        soft_reenum_cmds: Vec<[u8; FEATURE_REPORT_LEN]>,
        /// Simulated ticks after cold reset while device is off the USB bus.
        pending_boot_ticks: Option<u32>,
    }

    #[derive(Debug, Clone)]
    struct ColdResetHandle {
        inner: MockHandle,
        state: Arc<Mutex<ColdResetState>>,
        family: ChipFamily,
    }

    impl Transport for ColdResetHandle {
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
            let info = self.inner.device_info().clone();
            validate_xfer8_report(report, info.vid, info.pid, self.inner.framing())?;
            if report[1] == OP_OPEN_CFG && report[2] == CFG_SUB_GET_INFO2 {
                let st = self.state.lock().unwrap();
                let rid = self.inner.framing().report_id();
                return match st.info2 {
                    Info2Mode::Supported { cap2, fw_patch } => Ok([
                        rid,
                        OP_OPEN_CFG,
                        CFG_SUB_GET_INFO2 | OPEN_CFG_ACK_MASK,
                        cap2,
                        fw_patch,
                        0,
                        0,
                        0,
                        0,
                    ]),
                    Info2Mode::OldOpenFwBadKey => Ok([
                        rid,
                        OP_OPEN_CFG,
                        CFG_SUB_GET_INFO2 | OPEN_CFG_ACK_MASK,
                        0,
                        0,
                        0,
                        0,
                        0,
                        1,
                    ]),
                    Info2Mode::StockEcho => Ok(*report),
                };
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
            let info = self.inner.device_info().clone();
            validate_flash_report(
                report,
                info.vid,
                info.pid,
                self.inner.framing(),
                Some(self.family),
            )?;
            if report[1..5] == COLD_RESET_MAGIC {
                let mut st = self.state.lock().unwrap();
                st.cold_reset_cmds.push(*report);
                let do_reenum = st.reenum_on_cold_reset;
                let do_reappear_rec = st.reappear_in_recovery;
                let do_err = st.disconnect_err_on_cold_reset;
                if do_reenum || do_reappear_rec {
                    // Simulate USB disconnect for 2 poll cycles (~300 ms) before Mask ROM
                    // finishes loading SPI flash (or falls back to 345f:0001).
                    st.pending_boot_ticks = Some(2);
                }
                drop(st);
                if do_err {
                    return Err(TransportError::Hid(
                        "send_feature_report: EIO (device disconnected on dwc3_disconnect)".into(),
                    ));
                }
                return Ok(());
            }
            if report[1] == OP_WRITE_DATA
                && report[2] == 0xDD
                && report[3] == 0xFF
                && report[4] == 0x5A
            {
                self.state.lock().unwrap().soft_reenum_cmds.push(*report);
            }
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

    struct ColdResetBackend {
        inner: MockBackend,
        states: Vec<(ChipFamily, Arc<Mutex<ColdResetState>>)>,
    }

    impl ColdResetBackend {
        fn new(entries: Vec<(MockTransport, ChipFamily, ColdResetState)>) -> Self {
            let mut transports = Vec::new();
            let mut states = Vec::new();
            for (t, fam, st) in entries {
                transports.push(t);
                states.push((fam, Arc::new(Mutex::new(st))));
            }
            Self {
                inner: MockBackend::new(transports),
                states,
            }
        }

        fn state(&self, idx: usize) -> Arc<Mutex<ColdResetState>> {
            Arc::clone(&self.states[idx].1)
        }

        fn device(&self, idx: usize) -> Arc<Mutex<MockTransport>> {
            self.inner.device(idx)
        }

        fn find_idx(&self, node: &DeviceInfo) -> usize {
            for idx in 0..self.inner.device_count() {
                let d = self.inner.device(idx);
                let guard = d.lock().unwrap();
                let cur = guard.device_info();
                if cur.path == node.path && cur.vid == node.vid && cur.pid == node.pid {
                    return idx;
                }
            }
            0
        }

        fn advance_boot_timers(&self) {
            for idx in 0..self.states.len() {
                let mut st = self.states[idx].1.lock().unwrap();
                if let Some(rem) = st.pending_boot_ticks {
                    if rem <= 1 {
                        st.pending_boot_ticks = None;
                        let to_normal = st.reenum_on_cold_reset;
                        drop(st);
                        if to_normal {
                            // Transition the underlying mock from 345f:0001 to normal mode via
                            // 0xFC 0x00 + 0xB6 DD FF 5A internally (simulating Mask ROM boot).
                            let dev_arc = self.inner.device(idx);
                            let mut dev = dev_arc.lock().unwrap();
                            let clear = [0x01, OP_HID_ONLY_SET, 0x00, 0, 0, 0, 0, 0, 0];
                            let reenum = [0x01, OP_WRITE_DATA, 0xDD, 0xFF, 0x5A, 0, 0, 0, 0];
                            let _ = dev.send_flash_cmd(&clear);
                            let _ = dev.send_flash_cmd(&reenum);
                        }
                    } else {
                        st.pending_boot_ticks = Some(rem - 1);
                    }
                }
            }
        }
    }

    impl DeviceBackend for ColdResetBackend {
        type Transport = ColdResetHandle;

        fn discover(
            &self,
            selector: &DeviceSelector,
            hid_only_only: bool,
        ) -> Result<Vec<DeviceInfo>, TransportError> {
            let mut nodes = self.inner.discover(selector, hid_only_only)?;
            // Hide any device currently mid-disconnect (pending Mask ROM boot).
            nodes.retain(|n| {
                let idx = self.find_idx(n);
                self.states[idx]
                    .1
                    .lock()
                    .unwrap()
                    .pending_boot_ticks
                    .is_none()
            });
            Ok(nodes)
        }

        fn open_node(&self, node: &DeviceInfo) -> Result<Self::Transport, TransportError> {
            let idx = self.find_idx(node);
            let inner = self.inner.open_node(node)?;
            Ok(ColdResetHandle {
                inner,
                state: Arc::clone(&self.states[idx].1),
                family: self.states[idx].0,
            })
        }

        fn open_selector(
            &self,
            selector: &DeviceSelector,
        ) -> Result<Self::Transport, TransportError> {
            let nodes = self.discover(selector, false)?;
            if nodes.is_empty() {
                return Err(TransportError::NoDevice);
            }
            if nodes.len() > 1 {
                return Err(TransportError::AmbiguousDevice {
                    count: nodes.len(),
                    candidates: "multiple mock devices".into(),
                });
            }
            self.open_node(&nodes[0])
        }

        fn sleep(&self, dur: Duration) {
            self.inner.sleep(dur);
            self.advance_boot_timers();
        }

        fn monotonic_secs(&self) -> f64 {
            self.inner.monotonic_secs()
        }
    }

    #[test]
    fn flash_v3_with_cap2_cold_reset_sends_magic_handles_disconnect_and_confirms_reenum() {
        let old_v3 = build_v3_image(
            0x11,
            false,
            Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES)),
        );
        let new_v3 = build_v3_image(
            0x77,
            false,
            Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES)),
        );
        let mut flash = vec![0xFFu8; 0x40000];
        flash[..old_v3.len()].copy_from_slice(&old_v3);

        let open_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            5,
            &MscfBody::default(),
        );
        let target = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(1, 4, "1-2.1", "usb-0000:00:14.0-2.1")
            .with_open_cfg(open_cfg)
            .with_flash(flash);
        // Sibling normal-mode MS2131S on another port must never be mistaken for the rebooted target.
        let sibling = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(1, 9, "1-2.2", "usb-0000:00:14.0-2.2")
            .with_flash(vec![0xFFu8; 0x40000]);

        let backend = ColdResetBackend::new(vec![
            (
                target,
                ChipFamily::V3,
                ColdResetState {
                    info2: Info2Mode::Supported {
                        cap2: CAP2_COLD_RESET,
                        fw_patch: 0,
                    },
                    reenum_on_cold_reset: true,
                    reappear_in_recovery: false,
                    disconnect_err_on_cold_reset: true,
                    cold_reset_cmds: Vec::new(),
                    soft_reenum_cmds: Vec::new(),
                    pending_boot_ticks: None,
                },
            ),
            (
                sibling,
                ChipFamily::V3,
                ColdResetState {
                    info2: Info2Mode::StockEcho,
                    reenum_on_cold_reset: false,
                    reappear_in_recovery: false,
                    disconnect_err_on_cold_reset: false,
                    cold_reset_cmds: Vec::new(),
                    soft_reenum_cmds: Vec::new(),
                    pending_boot_ticks: None,
                },
            ),
        ]);

        let mut logs = Vec::new();
        let report = run_flash(
            &backend,
            &FlashOptions {
                selector: DeviceSelector {
                    port: Some("1-2.1".into()),
                    ..Default::default()
                },
                image_bytes: new_v3.clone(),
                image_label: "ms2131s-v0.5.bin".into(),
                verify_backup_bytes: Some(old_v3),
                verify_backup_label: Some("backup.bin".into()),
                force_skip_backup_check: false,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |ev| {
                if let FlashEvent::Log(msg) = ev {
                    logs.push(msg);
                }
            },
        )
        .unwrap();

        assert!(report.cold_reboot_attempted);
        assert!(report.cold_rebooted);
        assert!(report.exited_hid_only);
        assert_eq!(report.cold_reboot_vid, Some(0x345F));
        assert_eq!(report.cold_reboot_pid, Some(0x2133));
        assert!(
            report
                .cold_reboot_device_path
                .as_deref()
                .is_some_and(|p| p.starts_with("/dev/mock_hidraw"))
        );
        assert!(report.warnings.is_empty());

        let st_arc = backend.state(0);
        let st = st_arc.lock().unwrap();
        assert_eq!(st.cold_reset_cmds, vec![cold_reset_report()]);
        assert!(st.soft_reenum_cmds.is_empty());
        assert!(
            logs.iter()
                .any(|l| l.contains("0xFC 0x5A 0xA5 0x3C") && l.contains("Mask ROM"))
        );
        assert!(logs.iter().any(|l| l.contains("expected USB disconnect")));
        assert!(logs.iter().any(|l| {
            l.contains("Cold-booted newly flashed firmware:")
                && l.contains("345f:2133")
                && l.contains("no USB replug needed")
        }));
    }

    #[test]
    fn flash_v3_already_in_recovery_with_cap2_cold_reset_timeout_emits_explicit_warning() {
        let new_v3 = build_v3_image(
            0x66,
            false,
            Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES)),
        );
        let open_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            5,
            &MscfBody::default(),
        )
        .with_recovery(true);
        let rec_dev = MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
            .with_topology(1, 6, "1-3.1", "usb-0000:00:14.0-3.1")
            .with_open_cfg(open_cfg)
            .with_flash(vec![0xFFu8; 0x40000]);

        let backend = ColdResetBackend::new(vec![(
            rec_dev,
            ChipFamily::V3,
            ColdResetState {
                info2: Info2Mode::Supported {
                    cap2: CAP2_COLD_RESET,
                    fw_patch: 0,
                },
                // Simulate stuck device that never leaves 345f:0001.
                reenum_on_cold_reset: false,
                reappear_in_recovery: false,
                disconnect_err_on_cold_reset: false,
                cold_reset_cmds: Vec::new(),
                soft_reenum_cmds: Vec::new(),
                pending_boot_ticks: None,
            },
        )]);

        let mut logs = Vec::new();
        let report = run_flash(
            &backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: new_v3,
                image_label: "ms2131s.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: true,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                // Pass 1.0s to verify the wait floor of max(12.0)s is enforced.
                reenum_timeout_secs: 1.0,
            },
            |_| Ok(true),
            &mut |ev| {
                if let FlashEvent::Log(msg) = ev {
                    logs.push(msg);
                }
            },
        )
        .unwrap();

        assert!(report.cold_reboot_attempted);
        assert!(!report.cold_rebooted);
        assert!(!report.exited_hid_only);
        assert_eq!(report.cold_reboot_device_path, None);
        assert_eq!(
            backend.state(0).lock().unwrap().cold_reset_cmds,
            vec![cold_reset_report()]
        );
        assert!(
            backend.monotonic_secs() >= 12.0,
            "cold reset wait must enforce at least 12.0s floor"
        );
        assert!(report.warnings.iter().any(|w| {
            w.contains("Warning: cold reset did not re-enumerate within 12.0s")
                && w.contains("device remained in recovery mode")
                && w.contains(
                    "flash is 100% verified -- unplug and replug USB to boot the new firmware",
                )
        }));
        assert!(logs.iter().any(|l| {
            l.contains("Warning: cold reset did not re-enumerate within 12.0s")
                && l.contains("unplug and replug USB")
        }));
    }

    #[test]
    fn flash_v3_cold_reset_reappearing_in_345f_0001_reports_mask_rom_fallback() {
        let new_v3 = build_v3_image(
            0x67,
            false,
            Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES)),
        );
        let open_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            5,
            &MscfBody::default(),
        )
        .with_recovery(true);
        let rec_dev = MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
            .with_topology(1, 6, "1-3.2", "usb-0000:00:14.0-3.2")
            .with_open_cfg(open_cfg)
            .with_flash(vec![0xFFu8; 0x40000]);

        let backend = ColdResetBackend::new(vec![(
            rec_dev,
            ChipFamily::V3,
            ColdResetState {
                info2: Info2Mode::Supported {
                    cap2: CAP2_COLD_RESET,
                    fw_patch: 0,
                },
                reenum_on_cold_reset: false,
                reappear_in_recovery: true,
                disconnect_err_on_cold_reset: true,
                cold_reset_cmds: Vec::new(),
                soft_reenum_cmds: Vec::new(),
                pending_boot_ticks: None,
            },
        )]);

        let mut logs = Vec::new();
        let report = run_flash(
            &backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: new_v3,
                image_label: "ms2131s.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: true,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 10.0,
            },
            |_| Ok(true),
            &mut |ev| {
                if let FlashEvent::Log(msg) = ev {
                    logs.push(msg);
                }
            },
        )
        .unwrap();

        assert!(report.cold_reboot_attempted);
        assert!(!report.cold_rebooted);
        assert!(!report.exited_hid_only);
        assert!(backend.monotonic_secs() >= 12.0);
        assert!(logs.iter().any(|l| {
            l.contains("Device re-enumerated in recovery/Mask ROM mode") && l.contains("345f:0001")
        }));
        assert!(report.warnings.iter().any(|w| {
            w.contains("Warning: cold reset did not re-enumerate within 12.0s")
                && w.contains("device re-enumerated in recovery/Mask ROM mode")
                && w.contains("345f:0001")
        }));
    }

    #[test]
    fn flash_v2_with_cap2_cold_reset_sends_magic_handles_disconnect_and_confirms_reenum() {
        let old_v2 = build_v2_image(0x4200, 0x11, Some((TARGET_MS2130, 0x00)));
        let new_v2 = build_v2_image(0x4200, 0x77, Some((TARGET_MS2130, 0x00)));
        let mut flash = vec![0xFFu8; 0x10000];
        flash[..old_v2.len()].copy_from_slice(&old_v2);

        let open_cfg = MockOpenCfg::new(TARGET_MS2130, 0x00, 0, 5, &MscfBody::default());
        let target = MockTransport::for_model(ChipModel::Ms2130)
            .with_topology(8, 13, "8-1.3", "usb-0000:00:14.0-1.3")
            .with_open_cfg(open_cfg)
            .with_flash(flash);
        // Sibling normal-mode MS2130 on another port must never be mistaken for the rebooted target.
        let sibling = MockTransport::for_model(ChipModel::Ms2130)
            .with_topology(8, 14, "8-1.4", "usb-0000:00:14.0-1.4")
            .with_flash(vec![0xFFu8; 0x10000]);

        let backend = ColdResetBackend::new(vec![
            (
                target,
                ChipFamily::V2,
                ColdResetState {
                    info2: Info2Mode::Supported {
                        cap2: CAP2_COLD_RESET,
                        fw_patch: 1,
                    },
                    reenum_on_cold_reset: true,
                    reappear_in_recovery: false,
                    disconnect_err_on_cold_reset: true,
                    cold_reset_cmds: Vec::new(),
                    soft_reenum_cmds: Vec::new(),
                    pending_boot_ticks: None,
                },
            ),
            (
                sibling,
                ChipFamily::V2,
                ColdResetState {
                    info2: Info2Mode::StockEcho,
                    reenum_on_cold_reset: false,
                    reappear_in_recovery: false,
                    disconnect_err_on_cold_reset: false,
                    cold_reset_cmds: Vec::new(),
                    soft_reenum_cmds: Vec::new(),
                    pending_boot_ticks: None,
                },
            ),
        ]);

        let mut logs = Vec::new();
        let report = run_flash(
            &backend,
            &FlashOptions {
                selector: DeviceSelector {
                    port: Some("8-1.3".into()),
                    ..Default::default()
                },
                image_bytes: new_v2,
                image_label: "ms2130.bin".into(),
                verify_backup_bytes: Some(old_v2),
                verify_backup_label: Some("backup.bin".into()),
                force_skip_backup_check: false,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |ev| {
                if let FlashEvent::Log(msg) = ev {
                    logs.push(msg);
                }
            },
        )
        .unwrap();

        assert!(report.cold_reboot_attempted);
        assert!(report.cold_rebooted);
        assert!(report.exited_hid_only);
        assert_eq!(report.cold_reboot_vid, Some(0x345F));
        assert_eq!(report.cold_reboot_pid, Some(0x2130));
        assert!(
            report
                .cold_reboot_device_path
                .as_deref()
                .is_some_and(|p| p.starts_with("/dev/mock_hidraw"))
        );
        assert!(report.warnings.is_empty());

        let st_arc = backend.state(0);
        let st = st_arc.lock().unwrap();
        assert_eq!(st.cold_reset_cmds, vec![cold_reset_report()]);
        assert!(st.soft_reenum_cmds.is_empty());
        assert!(
            logs.iter()
                .any(|l| l.contains("0xFC 0x5A 0xA5 0x3C") && l.contains("Mask ROM"))
        );
        assert!(logs.iter().any(|l| l.contains("345f:2130 / 345f:2131")));
        assert!(logs.iter().any(|l| {
            l.contains("Cold-booted newly flashed firmware:")
                && l.contains("345f:2130")
                && l.contains("no USB replug needed")
        }));
    }

    #[test]
    fn cold_reset_capability_gate_falls_back_on_v2_without_cap2_old_open_fw_stock_and_dump() {
        let v2_img = build_v2_image(0x4200, 0x22, Some((TARGET_MS2131, CAP_HDMI_TX)));
        let v3_img = build_v3_image(
            0x33,
            false,
            Some((TARGET_MS2131S, CAP_HDMI_TX | CAP_S_SERIES)),
        );

        let v2_cfg = MockOpenCfg::new(TARGET_MS2131, CAP_HDMI_TX, 0, 5, &MscfBody::default());
        let v2_dev = MockTransport::for_model(ChipModel::Ms2131)
            .with_topology(1, 2, "1-1", "usb-0000:00:14.0-1")
            .with_open_cfg(v2_cfg)
            .with_flash(vec![0xFFu8; 0x10000]);
        let v2_backend = ColdResetBackend::new(vec![(
            v2_dev,
            ChipFamily::V2,
            ColdResetState {
                info2: Info2Mode::Supported {
                    cap2: 0x00,
                    fw_patch: 0,
                },
                reenum_on_cold_reset: true,
                reappear_in_recovery: false,
                disconnect_err_on_cold_reset: false,
                cold_reset_cmds: Vec::new(),
                soft_reenum_cmds: Vec::new(),
                pending_boot_ticks: None,
            },
        )]);
        let mut v2_logs = Vec::new();
        let v2_rep = run_flash(
            &v2_backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: v2_img,
                image_label: "ms2131.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |ev| {
                if let FlashEvent::Log(msg) = ev {
                    v2_logs.push(msg);
                }
            },
        )
        .unwrap();
        assert!(!v2_rep.cold_reboot_attempted);
        assert!(!v2_rep.cold_rebooted);
        assert!(v2_rep.exited_hid_only);
        assert!(
            v2_backend
                .state(0)
                .lock()
                .unwrap()
                .cold_reset_cmds
                .is_empty()
        );
        assert_eq!(
            v2_backend.state(0).lock().unwrap().soft_reenum_cmds.len(),
            1
        );
        assert!(
            v2_logs
                .iter()
                .any(|l| l.contains("Atomic cold reset unavailable") && l.contains("0xFC 0x00"))
        );

        let v3_old_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            4,
            &MscfBody::default(),
        );
        let v3_old_dev = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(1, 3, "1-2", "usb-0000:00:14.0-2")
            .with_open_cfg(v3_old_cfg)
            .with_flash(vec![0xFFu8; 0x40000]);
        let v3_old_backend = ColdResetBackend::new(vec![(
            v3_old_dev,
            ChipFamily::V3,
            ColdResetState {
                info2: Info2Mode::OldOpenFwBadKey,
                reenum_on_cold_reset: true,
                reappear_in_recovery: false,
                disconnect_err_on_cold_reset: false,
                cold_reset_cmds: Vec::new(),
                soft_reenum_cmds: Vec::new(),
                pending_boot_ticks: None,
            },
        )]);
        let v3_old_rep = run_flash(
            &v3_old_backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: v3_img.clone(),
                image_label: "ms2131s.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();
        assert!(!v3_old_rep.cold_reboot_attempted);
        assert!(!v3_old_rep.cold_rebooted);
        assert!(v3_old_rep.exited_hid_only);
        assert!(
            v3_old_backend
                .state(0)
                .lock()
                .unwrap()
                .cold_reset_cmds
                .is_empty()
        );
        assert_eq!(
            v3_old_backend
                .state(0)
                .lock()
                .unwrap()
                .soft_reenum_cmds
                .len(),
            1
        );

        let v3_stock_rec =
            MockTransport::new(0x345F, 0x0001, ChipFamily::V3, Framing::NumberedReport1)
                .with_topology(1, 5, "1-3", "usb-0000:00:14.0-3")
                .with_flash(vec![0xFFu8; 0x40000]);
        let v3_stock_backend = ColdResetBackend::new(vec![(
            v3_stock_rec,
            ChipFamily::V3,
            ColdResetState {
                info2: Info2Mode::StockEcho,
                reenum_on_cold_reset: true,
                reappear_in_recovery: false,
                disconnect_err_on_cold_reset: false,
                cold_reset_cmds: Vec::new(),
                soft_reenum_cmds: Vec::new(),
                pending_boot_ticks: None,
            },
        )]);
        let v3_stock_rep = run_flash(
            &v3_stock_backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: v3_img.clone(),
                image_label: "ms2131s.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: true,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();
        assert!(!v3_stock_rep.cold_reboot_attempted);
        assert!(!v3_stock_rep.cold_rebooted);
        assert!(v3_stock_rep.exited_hid_only);
        assert!(
            v3_stock_backend
                .state(0)
                .lock()
                .unwrap()
                .cold_reset_cmds
                .is_empty()
        );

        let v3_bad_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            5,
            &MscfBody::default(),
        );
        let v3_bad_dev = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(1, 7, "1-4", "usb-0000:00:14.0-4")
            .with_open_cfg(v3_bad_cfg)
            .with_flash(vec![0xFFu8; 0x40000])
            .with_corrupt_write_offset(Some(0x100));
        let v3_bad_backend = ColdResetBackend::new(vec![(
            v3_bad_dev,
            ChipFamily::V3,
            ColdResetState {
                info2: Info2Mode::Supported {
                    cap2: CAP2_COLD_RESET,
                    fw_patch: 0,
                },
                reenum_on_cold_reset: true,
                reappear_in_recovery: false,
                disconnect_err_on_cold_reset: false,
                cold_reset_cmds: Vec::new(),
                soft_reenum_cmds: Vec::new(),
                pending_boot_ticks: None,
            },
        )]);
        let mismatch_err = run_flash(
            &v3_bad_backend,
            &FlashOptions {
                selector: DeviceSelector::default(),
                image_bytes: v3_img.clone(),
                image_label: "ms2131s.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: false,
                reboot: true,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(mismatch_err, ChipError::ReadbackMismatch { .. }));
        assert!(
            v3_bad_backend
                .state(0)
                .lock()
                .unwrap()
                .cold_reset_cmds
                .is_empty()
        );
        assert!(v3_bad_backend.device(0).lock().unwrap().is_hid_only());

        let mut dump_flash = vec![0xFFu8; 0x40000];
        dump_flash[..v3_img.len()].copy_from_slice(&v3_img);
        let dump_cfg = MockOpenCfg::new(
            TARGET_MS2131S,
            CAP_HDMI_TX | CAP_S_SERIES,
            0,
            5,
            &MscfBody::default(),
        );
        let dump_dev = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(1, 8, "1-5", "usb-0000:00:14.0-5")
            .with_open_cfg(dump_cfg)
            .with_flash(dump_flash);
        let dump_backend = ColdResetBackend::new(vec![(
            dump_dev,
            ChipFamily::V3,
            ColdResetState {
                info2: Info2Mode::Supported {
                    cap2: CAP2_COLD_RESET,
                    fw_patch: 0,
                },
                reenum_on_cold_reset: true,
                reappear_in_recovery: false,
                disconnect_err_on_cold_reset: false,
                cold_reset_cmds: Vec::new(),
                soft_reenum_cmds: Vec::new(),
                pending_boot_ticks: None,
            },
        )]);
        let dump_rep = dump_firmware_with_hid_only(
            &dump_backend,
            &DeviceSelector::default(),
            DumpScope::ImageOnly,
            None,
            None,
            false,
            true,
            5.0,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(dump_rep.bytes, v3_img);
        assert!(
            dump_backend
                .state(0)
                .lock()
                .unwrap()
                .cold_reset_cmds
                .is_empty()
        );
        assert_eq!(
            dump_backend.state(0).lock().unwrap().soft_reenum_cmds.len(),
            1
        );
    }

    #[test]
    fn wait_replug_catches_v3_fast_and_still_enforces_family_guard() {
        let v3_img = build_v3_image(0x31, false, Some((TARGET_MS2131S, CAP_S_SERIES)));
        let v2_img = build_v2_image(0x2000, 0x19, Some((TARGET_MS2131, 0x00)));

        // Wrong family (V2 image onto V3 chip) must still be refused after catching into 345f:0001
        // with ZERO sectors erased.
        let v3_dev_bad = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(4, 2, "4-2", "usb-0000:c3:00.0-2")
            .with_flash(vec![0xFFu8; 0x80000]);
        let backend_bad = MockBackend::new(vec![v3_dev_bad]);
        let err = run_flash(
            &backend_bad,
            &FlashOptions {
                selector: DeviceSelector {
                    port: Some("4-2".into()),
                    ..Default::default()
                },
                image_bytes: v2_img,
                image_label: "v2_wrong.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: true,
                already_hid_only: false,
                wait_replug: true,
                reboot: false,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, ChipError::FamilyMismatch { .. }));
        assert!(
            backend_bad
                .device(0)
                .lock()
                .unwrap()
                .erased_sectors()
                .is_empty()
        );

        // Valid V3 image onto V3 chip with --wait-replug fires 0xFC 0x01 first and flashes cleanly.
        let v3_dev_ok = MockTransport::for_model(ChipModel::Ms2131s)
            .with_topology(4, 2, "4-2", "usb-0000:c3:00.0-2")
            .with_flash(vec![0xFFu8; 0x80000]);
        let backend_ok = MockBackend::new(vec![v3_dev_ok]);
        let rep = run_flash(
            &backend_ok,
            &FlashOptions {
                selector: DeviceSelector {
                    port: Some("4-2".into()),
                    ..Default::default()
                },
                image_bytes: v3_img.clone(),
                image_label: "v3_good.bin".into(),
                verify_backup_bytes: None,
                verify_backup_label: None,
                force_skip_backup_check: true,
                allow_target_mismatch: false,
                already_hid_only: false,
                wait_replug: true,
                reboot: false,
                exit_hid_only: false,
                write_mode: WriteMode::Auto,
                reenum_timeout_secs: 5.0,
            },
            |_| Ok(true),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(rep.image_sha256, rep.readback_sha256);
        let dev_arc = backend_ok.device(0);
        let guard = dev_arc.lock().unwrap();
        let first_tx = guard.tx_log().first().expect("expected 0xFC 0x01 tx");
        assert_eq!(first_tx[1], OP_HID_ONLY_SET);
        assert_eq!(first_tx[2], 0x01);
        assert_eq!(&guard.flash()[..v3_img.len()], v3_img.as_slice());
    }
}
