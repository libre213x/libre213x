// SPDX-License-Identifier: GPL-2.0-only

#![cfg(feature = "cli")]
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;

use ms213xtool::proto::cfg::{
    AspectMode, CAP_ASPECT_MODE, CAP_HDMI_TX, CAP_OSD, CAP_S_SERIES, CAP_SPDIF_OUT, CAP_UVC_XU,
    DeinterlaceMode, EdidMode, LowLatencyMode, MSCF_BLOB_LEN, MSCF_EDID_LEN, MSCF_POLICY_OFFSET,
    MSCF_SCHEMA_VER, MscfBlob, MscfBody, MscfCaps, MscfTarget, RgbLimitMode, TARGET_MS2130S,
    TARGET_MS2131, TARGET_MS2131S, V3_BANK0_MIRROR_DST, V3_COMMON_MIRROR_SRC, V3_MIRROR_LEN,
};
use ms213xtool::proto::edid::EDID_HEADER;
use ms213xtool::proto::image::{
    HEADER_LEN, MagicClass, OSD_BYTE_LEN, OSD_SLOT0_OFFSET, OSD_SLOT0_PADDED_END, TRAILER_LEN,
    V3_BANKED_CODE_LEN, V3_TRAILER_END, compute_header_sum, parse_image,
};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_ms213xtool")
}

fn tmp_dir(subdir: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("ms213x_cli_cfg_tests")
        .join(subdir);
    std::fs::create_dir_all(&dir).expect("create test output dir");
    dir
}

fn make_edid_256(mfg_b0: u8, mfg_b1: u8, product_code: u16) -> Vec<u8> {
    let mut edid = vec![0u8; 256];
    edid[0..8].copy_from_slice(&EDID_HEADER);
    edid[8] = mfg_b0;
    edid[9] = mfg_b1;
    edid[10..12].copy_from_slice(&product_code.to_le_bytes());
    edid[18] = 1;
    edid[19] = 3;
    edid[126] = 1;
    let sum0: u8 = edid[0..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    edid[127] = 0u8.wrapping_sub(sum0);

    edid[128] = 0x02;
    edid[129] = 0x03;
    edid[130] = 0x04;
    edid[131] = 0x40;
    edid[0xD8] = product_code as u8;
    let sum1: u8 = edid[128..255].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    edid[255] = 0u8.wrapping_sub(sum1);
    edid
}

fn make_mscf_bytes(target_id: u8, cap_flags: u8, edid_code_addr: u16) -> [u8; MSCF_BLOB_LEN] {
    let blob = MscfBlob {
        schema_ver: MSCF_SCHEMA_VER,
        struct_len: MSCF_BLOB_LEN as u8,
        target_id,
        target: MscfTarget::from_raw(target_id),
        caps: MscfCaps::from_bits(cap_flags),
        fw_ver: [0, 3, 1],
        policy_offset: MSCF_POLICY_OFFSET,
        edid_code_addr,
        edid_len: MSCF_EDID_LEN,
        meta_reserved: [0; 6],
        body: MscfBody::default(),
        stored_crc16: 0,
        computed_crc16: 0,
        crc_ok: true,
        code_offset: None,
    };
    blob.to_bytes().unwrap()
}

fn sum16(bytes: &[u8]) -> u16 {
    let total: u32 = bytes.iter().map(|&b| u32::from(b)).sum();
    (total & 0xFFFF) as u16
}

fn build_v2_image(edid: &[u8]) -> Vec<u8> {
    let code_len = 0x1000usize;
    let mut img = vec![0xFFu8; HEADER_LEN + code_len + TRAILER_LEN];
    img[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0x10, 0x00, 0x34, 0x5F, 0x21, 0x31, 0x80, 0x00, 0x00, 0x09, 26, 11, 25, 0,
    ]);
    let mscf = make_mscf_bytes(TARGET_MS2131, CAP_HDMI_TX | CAP_SPDIF_OUT, 0x0400);
    img[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN].copy_from_slice(&mscf);
    img[HEADER_LEN + 0x0400..HEADER_LEN + 0x0400 + edid.len()].copy_from_slice(edid);

    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&img[..HEADER_LEN]);
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = sum16(&img[HEADER_LEN..HEADER_LEN + code_len]);
    let tr = HEADER_LEN + code_len;
    img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
    img
}

fn build_v3b_image(edid: &[u8]) -> Vec<u8> {
    let mut img = vec![0xFFu8; OSD_SLOT0_OFFSET + OSD_BYTE_LEN + 64];
    img[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x03, 26, 11, 25, 0,
    ]);
    let mscf = make_mscf_bytes(
        TARGET_MS2131S,
        CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_S_SERIES,
        0x7F00,
    );
    img[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN].copy_from_slice(&mscf);
    img[HEADER_LEN + 0x7F00..HEADER_LEN + 0x7F00 + edid.len()].copy_from_slice(edid);

    let mut mirror = [0u8; V3_MIRROR_LEN];
    mirror.copy_from_slice(
        &img[HEADER_LEN + V3_COMMON_MIRROR_SRC..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
    );
    img[HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        .copy_from_slice(&mirror);

    for (i, b) in img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN]
        .iter_mut()
        .enumerate()
    {
        *b = ((i % 200) as u8).wrapping_add(1);
    }

    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&img[..HEADER_LEN]);
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = sum16(&img[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]);
    let tr = HEADER_LEN + V3_BANKED_CODE_LEN;
    img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
    img
}

#[test]
fn cli_patch_fw_v2_with_toml_json_edid_and_inspect_roundtrip() {
    let dir = tmp_dir("v2_roundtrip");
    let orig_edid = make_edid_256(0x21, 0x57, 0x1001);
    let new_edid = make_edid_256(0x38, 0xA3, 0x2002);
    let in_path = dir.join("ms2131_in.bin");
    let out_path = dir.join("ms2131_out.bin");
    let edid_path = dir.join("custom_edid.bin");
    let toml_path = dir.join("fosdem.toml");
    let json_path = dir.join("override.json");

    std::fs::write(&in_path, build_v2_image(&orig_edid)).unwrap();
    std::fs::write(&edid_path, &new_edid).unwrap();
    std::fs::write(
        &toml_path,
        concat!(
            "vid = 0x1234\n",
            "pid = \"0x5678\"\n",
            "video_name = \"FOSDEM Cam 1\"\n",
            "audio_name = \"FOSDEM Aud 1\"\n",
            "nosig_mode = \"hold_stream\"\n",
            "raw_bypass_mode = 3\n",
            "sharpness = false\n",
            "mjpeg_q_default = \"q75\"\n",
            "mjpeg_vehc_mode = \"neutral\"\n",
            "spdif_out_mode = true\n",
            "edid_mode = \"fallback\"\n",
            "pu_def = [48, 52, 50, 56]\n",
        ),
    )
    .unwrap();

    let patch_out = Command::new(bin_path())
        .args(["--json", "image", "patch"])
        .arg(&in_path)
        .arg(&out_path)
        .arg("--profile")
        .arg(&toml_path)
        .arg("--serial")
        .arg("20260105")
        .arg("--edid")
        .arg(&edid_path)
        .output()
        .expect("run ms213x image patch");
    assert!(
        patch_out.status.success(),
        "patch-fw failed: stderr={}",
        String::from_utf8_lossy(&patch_out.stderr)
    );
    let patch_json: serde_json::Value =
        serde_json::from_slice(&patch_out.stdout).expect("valid patch-fw JSON");
    assert_eq!(patch_json["container_kind"], "v2_flat");
    assert_eq!(patch_json["edid_patched"], true);
    assert_eq!(patch_json["mscf"]["body"]["nosig_mode"], "hold_stream");
    assert_eq!(patch_json["mscf"]["body"]["serial_override"], "20260105");

    let inspect_human = Command::new(bin_path())
        .args(["image", "inspect"])
        .arg(&out_path)
        .output()
        .expect("run ms213x image inspect");
    assert!(inspect_human.status.success());
    let stdout = String::from_utf8(inspect_human.stdout).unwrap();
    assert!(stdout.contains("MSCF Config:  schema=v1 len=48 target=ms2131 (0x31) fw=0.3.1"));
    assert!(stdout.contains("[OK]"));
    assert!(stdout.contains("Serial Ovr: 20260105"));
    assert!(stdout.contains("Video Slot:   \"FOSDEM Cam 1\""));

    let out2_path = dir.join("ms2131_out2.bin");
    std::fs::write(
        &json_path,
        r#"{"serial": "auto", "mjpeg_q_default": "q25", "mjpeg_vehc_mode": "stock"}"#,
    )
    .unwrap();
    let patch2 = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&out_path)
        .arg(&out2_path)
        .args(["--profile"])
        .arg(&json_path)
        .output()
        .expect("run ms213x image patch json");
    assert!(patch2.status.success());
    let rep2 = parse_image(&std::fs::read(&out2_path).unwrap()).unwrap();
    let m2 = rep2.mscf.expect("MSCF present");
    assert!(m2.crc_ok);
    assert_eq!(m2.body.serial_override, None);
    assert_eq!(
        m2.body.mjpeg_q_default,
        ms213xtool::proto::cfg::MjpegQDefault::Q25
    );
    assert_eq!(
        m2.body.mjpeg_vehc_mode,
        ms213xtool::proto::cfg::MjpegVehcMode::Stock
    );
}

#[test]
fn cli_patch_fw_v3b_syncs_mirror_preserves_osd_and_guards_overwrite_and_bad_edid() {
    let dir = tmp_dir("v3b_guards");
    let orig_edid = make_edid_256(0x21, 0x57, 0x3001);
    let new_edid = make_edid_256(0x38, 0xA3, 0x3002);
    let mut bad_edid = new_edid.clone();
    bad_edid[255] ^= 0x01; // corrupt CTA-861 checksum

    let orig_img = build_v3b_image(&orig_edid);
    let in_path = dir.join("ms2131s_v3b.bin");
    let out_path = dir.join("ms2131s_v3b_patched.bin");
    let bad_out = dir.join("should_not_exist.bin");
    let edid_ok = dir.join("edid_ok.bin");
    let edid_bad = dir.join("edid_bad.bin");

    std::fs::write(&in_path, &orig_img).unwrap();
    std::fs::write(&edid_ok, &new_edid).unwrap();
    std::fs::write(&edid_bad, &bad_edid).unwrap();

    let no_force = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&in_path)
        .arg(&in_path)
        .args(["-s", "nosig_mode=hold_stream"])
        .output()
        .expect("run in-place without --force");
    assert_eq!(no_force.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&no_force.stderr).contains("--force"));

    let _ = std::fs::remove_file(&bad_out);
    let bad_edid_res = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&in_path)
        .arg(&bad_out)
        .arg("--edid")
        .arg(&edid_bad)
        .output()
        .expect("run bad EDID");
    assert_eq!(bad_edid_res.status.code(), Some(1));
    assert!(!bad_out.exists(), "output must not be created on bad EDID");

    let offline_guard = Command::new(bin_path())
        .args(["image", "patch", "--path", "/dev/hidraw0"])
        .arg(&in_path)
        .arg(&out_path)
        .output()
        .expect("run image patch with --path");
    assert_eq!(offline_guard.status.code(), Some(2));

    let ok = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&in_path)
        .arg(&out_path)
        .arg("--edid")
        .arg(&edid_ok)
        .args(["-s", "nosig_mode=hold_stream", "-s", "pu_def=45,55,50,60"])
        .output()
        .expect("run valid V3b image patch");
    assert!(
        ok.status.success(),
        "V3b patch failed: stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let patched = std::fs::read(&out_path).unwrap();
    assert_eq!(
        &patched
            [HEADER_LEN + V3_COMMON_MIRROR_SRC..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
        &patched
            [HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
    );
    assert_eq!(&patched[V3_TRAILER_END..], &orig_img[V3_TRAILER_END..]);

    let forced = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&out_path)
        .arg(&out_path)
        .args(["--force", "-s", "sharpness=true"])
        .output()
        .expect("run in-place with --force");
    assert!(forced.status.success());
    let rep = parse_image(&std::fs::read(&out_path).unwrap()).unwrap();
    assert!(rep.mscf.unwrap().body.sharpness);
}

#[test]
fn cli_inspect_corrupt_mscf_crc_and_config_local_validation() {
    let dir = tmp_dir("corrupt_and_local_val");
    let edid = make_edid_256(0x21, 0x57, 0x1001);
    let mut bad_mscf_img = build_v2_image(&edid);
    // Flip a policy byte inside MSCF, recompute container csum16 so container passes
    // while MSCF CRC-16 fails.
    bad_mscf_img[HEADER_LEN + 0x0200 + 22] ^= 0x01;
    let csum = sum16(&bad_mscf_img[HEADER_LEN..HEADER_LEN + 0x1000]);
    bad_mscf_img[HEADER_LEN + 0x1002..HEADER_LEN + 0x1004].copy_from_slice(&csum.to_be_bytes());
    let corrupt_path = dir.join("bad_mscf.bin");
    std::fs::write(&corrupt_path, &bad_mscf_img).unwrap();

    let out = Command::new(bin_path())
        .args(["--json", "image", "inspect"])
        .arg(&corrupt_path)
        .output()
        .expect("inspect bad MSCF");
    assert_eq!(out.status.code(), Some(1));
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val["header_checksum_ok"], true);
    assert_eq!(val["code_checksum_ok"], true);
    assert_eq!(val["mscf"]["crc_ok"], false);

    let bad_key = Command::new(bin_path())
        .args(["config", "set", "nonexistent_key", "1"])
        .output()
        .expect("config set bad key");
    assert_eq!(bad_key.status.code(), Some(2));

    let bad_serial = Command::new(bin_path())
        .args(["config", "set", "serial", "20260105"])
        .output()
        .expect("config set serial");
    assert_eq!(bad_serial.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_serial.stderr).contains("patch"));

    let bad_range = Command::new(bin_path())
        .args(["config", "set", "raw_bypass_mode", "9"])
        .output()
        .expect("config set out of range");
    assert_eq!(bad_range.status.code(), Some(2));

    let bad_prof = dir.join("invalid.toml");
    std::fs::write(&bad_prof, "unknown_key = 123\n").unwrap();
    let bad_imp = Command::new(bin_path())
        .args(["config", "import"])
        .arg(&bad_prof)
        .output()
        .expect("config import invalid profile");
    assert_eq!(bad_imp.status.code(), Some(1));
}

#[test]
fn cli_v3b_116736_mscf_cap_osd_and_uvc_xu_inspect_and_patch_fw() {
    let dir = tmp_dir("v3b_116736_cap_osd");
    let orig_edid = make_edid_256(0x21, 0x57, 0x6001);
    let new_edid = make_edid_256(0x38, 0xA3, 0x6002);
    let cap_flags = CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_UVC_XU | CAP_S_SERIES | CAP_OSD;

    let mut orig_img = vec![0xFFu8; OSD_SLOT0_PADDED_END];
    assert_eq!(orig_img.len(), 116_736);
    orig_img[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x05, 26, 5, 21, 0,
    ]);
    let mscf = make_mscf_bytes(TARGET_MS2131S, cap_flags, 0x7F00);
    orig_img[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN].copy_from_slice(&mscf);
    orig_img[HEADER_LEN + 0x7F00..HEADER_LEN + 0x7F00 + orig_edid.len()]
        .copy_from_slice(&orig_edid);

    let mut mirror = [0u8; V3_MIRROR_LEN];
    mirror.copy_from_slice(
        &orig_img
            [HEADER_LEN + V3_COMMON_MIRROR_SRC..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
    );
    orig_img[HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        .copy_from_slice(&mirror);

    // 4bpp OSD slot 0: 5,010 non-blank pixels out of 20,020 (25.0%), clean 0xFF pads on both sides.
    let osd_slot = &mut orig_img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN];
    osd_slot[0..2_000].fill(0xF0);
    osd_slot[2_000..3_000].fill(0x07);
    osd_slot[3_000..4_005].fill(0xA5);
    osd_slot[4_005..OSD_BYTE_LEN].fill(0x00);

    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&orig_img[..HEADER_LEN]);
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = sum16(&orig_img[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]);
    let tr = HEADER_LEN + V3_BANKED_CODE_LEN;
    orig_img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    orig_img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

    let in_path = dir.join("ms2131s_v3b_osd.bin");
    let out_path = dir.join("ms2131s_v3b_osd_patched.bin");
    let out2_path = dir.join("ms2131s_v3b_osd_patched2.bin");
    let edid_path = dir.join("edid_v3b.bin");
    std::fs::write(&in_path, &orig_img).unwrap();
    std::fs::write(&edid_path, &new_edid).unwrap();

    let inspect_human = Command::new(bin_path())
        .args(["image", "inspect"])
        .arg(&in_path)
        .output()
        .expect("run ms213x image inspect on V3b+MSCF");
    assert!(
        inspect_human.status.success(),
        "inspect failed: stderr={}",
        String::from_utf8_lossy(&inspect_human.stderr)
    );
    let human_stdout = String::from_utf8(inspect_human.stdout).unwrap();
    assert!(human_stdout.contains("Container:    V3b (banked SPI flash + OSD) (magic 3C C3)"));
    assert!(
        human_stdout.contains("  Caps:       0x6B (hdmi_tx, spdif_out, uvc_xu, s_series, osd)")
    );
    assert!(human_stdout.contains(
        "OSD Slot 0:   0x1A000..0x1C71A (260x77 4bpp, 10010 B, 25.0% non-blank, pad_clean=true,"
    ));

    let inspect_json = Command::new(bin_path())
        .args(["--json", "image", "inspect"])
        .arg(&in_path)
        .output()
        .expect("run ms213x --json inspect on V3b+MSCF");
    assert!(inspect_json.status.success());
    let before_val: serde_json::Value =
        serde_json::from_slice(&inspect_json.stdout).expect("valid inspect JSON");
    assert_eq!(before_val["file_size"], 116_736);
    assert_eq!(before_val["container_kind"], "v3b_banked_osd");
    assert_eq!(before_val["header_checksum_ok"], true);
    assert_eq!(before_val["code_checksum_ok"], true);
    assert_eq!(before_val["mscf"]["crc_ok"], true);
    assert_eq!(before_val["mscf"]["caps"]["raw"], 0x6B);
    assert_eq!(before_val["mscf"]["caps"]["uvc_xu"], true);
    assert_eq!(before_val["mscf"]["caps"]["osd"], true);
    assert_eq!(before_val["osd_slots"].as_array().unwrap().len(), 1);
    assert_eq!(before_val["osd_slots"][0]["offset"], OSD_SLOT0_OFFSET);
    assert_eq!(before_val["osd_slots"][0]["byte_len"], OSD_BYTE_LEN);
    assert_eq!(before_val["osd_slots"][0]["non_blank_pixels"], 5_010);
    assert_eq!(before_val["osd_slots"][0]["preceding_pad_clean"], true);
    assert_eq!(
        before_val["osd_slots"][0]["sha256"].as_str().unwrap().len(),
        64
    );

    let patch_json_out = Command::new(bin_path())
        .args(["--json", "image", "patch"])
        .arg(&in_path)
        .arg(&out_path)
        .args([
            "--vid",
            "0x345F",
            "--pid",
            "0x2133",
            "--video",
            "Open2131S OSD",
            "--audio",
            "Open2131S Aud",
            "--serial",
            "20260521",
            "-s",
            "nosig_mode=hold_stream",
            "-s",
            "raw_bypass_mode=3",
            "-s",
            "sharpness=true",
            "-s",
            "mjpeg_q_default=q75",
            "-s",
            "mjpeg_vehc_mode=stock",
            "-s",
            "spdif_out_mode=true",
            "-s",
            "edid_mode=fallback",
            "-s",
            "pu_def=48,52,50,56",
        ])
        .arg("--edid")
        .arg(&edid_path)
        .output()
        .expect("run ms213x --json image patch on V3b+MSCF");
    assert!(
        patch_json_out.status.success(),
        "V3b+MSCF patch-fw failed: stderr={}",
        String::from_utf8_lossy(&patch_json_out.stderr)
    );
    let patch_val: serde_json::Value =
        serde_json::from_slice(&patch_json_out.stdout).expect("valid patch-fw JSON");
    assert_eq!(patch_val["container_kind"], "v3b_banked_osd");
    assert_eq!(patch_val["file_size"], 116_736);
    assert_eq!(patch_val["v3_mirror_synced"], true);
    assert_eq!(patch_val["edid_patched"], true);
    assert_eq!(patch_val["mscf"]["caps"]["raw"], 0x6B);
    assert_eq!(patch_val["mscf"]["caps"]["uvc_xu"], true);
    assert_eq!(patch_val["mscf"]["caps"]["osd"], true);

    let patched_bytes = std::fs::read(&out_path).unwrap();
    assert_eq!(patched_bytes.len(), 116_736);
    assert_eq!(
        &patched_bytes
            [HEADER_LEN + V3_COMMON_MIRROR_SRC..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
        &patched_bytes
            [HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
    );
    assert_eq!(
        &patched_bytes
            [HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN],
        &new_edid[0xD0..0x100]
    );
    assert_eq!(
        &patched_bytes[V3_TRAILER_END..OSD_SLOT0_PADDED_END],
        &orig_img[V3_TRAILER_END..OSD_SLOT0_PADDED_END]
    );

    let inspect_after = Command::new(bin_path())
        .args(["--json", "image", "inspect"])
        .arg(&out_path)
        .output()
        .expect("run ms213x --json image inspect after patch");
    assert!(inspect_after.status.success());
    let after_val: serde_json::Value = serde_json::from_slice(&inspect_after.stdout).unwrap();
    assert_eq!(after_val["container_kind"], "v3b_banked_osd");
    assert_eq!(after_val["header_checksum_ok"], true);
    assert_eq!(after_val["code_checksum_ok"], true);
    assert_eq!(after_val["mscf"]["crc_ok"], true);
    assert_eq!(after_val["mscf"]["caps"], before_val["mscf"]["caps"]);
    assert_eq!(after_val["osd_slots"], before_val["osd_slots"]);

    let patch_human = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&out_path)
        .arg(&out2_path)
        .args(["-s", "nosig_mode=colorbar"])
        .output()
        .expect("run human ms213x image patch on V3b+MSCF");
    assert!(patch_human.status.success());
    let patch_stdout = String::from_utf8(patch_human.stdout).unwrap();
    assert!(patch_stdout.contains("(116736 bytes, V3b (banked SPI flash + OSD))"));
    assert!(patch_stdout.contains(
        "Target FW:    ms2131s (0x33) v0.3.1 caps=0x6B (hdmi_tx, spdif_out, uvc_xu, s_series, osd)"
    ));
    let patched2_bytes = std::fs::read(&out2_path).unwrap();
    assert_eq!(
        &patched2_bytes[V3_TRAILER_END..OSD_SLOT0_PADDED_END],
        &orig_img[V3_TRAILER_END..OSD_SLOT0_PADDED_END]
    );
}

#[test]
fn cli_patch_fw_aspect_mode_v2_roundtrip_and_v3_cap_rejection() {
    let dir = tmp_dir("aspect_mode");
    let edid = make_edid_256(0x21, 0x57, 0x7001);

    let code_len = 0x1000usize;
    let mut v2_img = vec![0xFFu8; HEADER_LEN + code_len + TRAILER_LEN];
    v2_img[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0x10, 0x00, 0x34, 0x5F, 0x21, 0x31, 0x80, 0x00, 0x00, 0x00, 26, 12, 10, 0,
    ]);
    let mscf = make_mscf_bytes(
        TARGET_MS2131,
        CAP_HDMI_TX | CAP_SPDIF_OUT | CAP_ASPECT_MODE,
        0x0400,
    );
    v2_img[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN].copy_from_slice(&mscf);
    v2_img[HEADER_LEN + 0x0400..HEADER_LEN + 0x0400 + edid.len()].copy_from_slice(&edid);
    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&v2_img[..HEADER_LEN]);
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = sum16(&v2_img[HEADER_LEN..HEADER_LEN + code_len]);
    let tr = HEADER_LEN + code_len;
    v2_img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    v2_img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

    let v2_in = dir.join("v2_aspect_in.bin");
    let v2_out = dir.join("v2_aspect_out.bin");
    let v3_in = dir.join("v3_no_aspect_in.bin");
    let v3_out = dir.join("v3_no_aspect_out.bin");
    std::fs::write(&v2_in, &v2_img).unwrap();
    std::fs::write(&v3_in, build_v3b_image(&edid)).unwrap();
    let _ = std::fs::remove_file(&v3_out);

    let patch_v2 = Command::new(bin_path())
        .args(["--json", "image", "patch"])
        .arg(&v2_in)
        .arg(&v2_out)
        .args(["-s", "aspect_mode=aspect"])
        .output()
        .expect("run ms213x image patch -s aspect_mode=aspect");
    assert!(
        patch_v2.status.success(),
        "patch-fw failed: stderr={}",
        String::from_utf8_lossy(&patch_v2.stderr)
    );
    let patch_val: serde_json::Value = serde_json::from_slice(&patch_v2.stdout).unwrap();
    assert_eq!(patch_val["mscf"]["caps"]["aspect_mode"], true);
    assert_eq!(patch_val["mscf"]["body"]["aspect_mode"], "aspect");
    assert_eq!(patch_val["changes"][0]["field"], "aspect_mode");
    assert_eq!(patch_val["changes"][0]["before"], "stretch");
    assert_eq!(patch_val["changes"][0]["after"], "aspect");

    let rep = parse_image(&std::fs::read(&v2_out).unwrap()).unwrap();
    assert_eq!(rep.mscf.unwrap().body.aspect_mode, AspectMode::Aspect);

    let inspect_v2 = Command::new(bin_path())
        .args(["image", "inspect"])
        .arg(&v2_out)
        .output()
        .expect("run ms213x image inspect");
    assert!(inspect_v2.status.success());
    let inspect_stdout = String::from_utf8(inspect_v2.stdout).unwrap();
    assert!(inspect_stdout.contains("  Caps:       0x83 (hdmi_tx, spdif_out, aspect_mode)"));
    assert!(inspect_stdout.contains("aspect_mode=aspect"));

    let reject_v3 = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&v3_in)
        .arg(&v3_out)
        .args(["-s", "aspect_mode=aspect"])
        .output()
        .expect("run ms213x image patch -s aspect_mode=aspect on V3");
    assert_eq!(reject_v3.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&reject_v3.stderr).contains("CAP_ASPECT_MODE"));
    assert!(
        !v3_out.exists(),
        "output must not be created when CAP_ASPECT_MODE is missing"
    );

    let bad_val = Command::new(bin_path())
        .args(["config", "set", "aspect_mode", "bogus"])
        .output()
        .expect("run config set aspect_mode bogus");
    assert_eq!(bad_val.status.code(), Some(2));

    let v2_deint_out = dir.join("v2_deint_out.bin");
    let v3_deint_out = dir.join("v3_deint_out.bin");
    for (in_path, out_path) in [(&v2_in, &v2_deint_out), (&v3_in, &v3_deint_out)] {
        let p = Command::new(bin_path())
            .args(["--json", "image", "patch"])
            .arg(in_path)
            .arg(out_path)
            .args(["-s", "deinterlace=bypass"])
            .output()
            .expect("run ms213x image patch -s deinterlace=bypass");
        assert!(
            p.status.success(),
            "image patch -s deinterlace failed: stderr={}",
            String::from_utf8_lossy(&p.stderr)
        );
        let val: serde_json::Value = serde_json::from_slice(&p.stdout).unwrap();
        assert_eq!(val["mscf"]["body"]["deinterlace"], "bypass");
        assert_eq!(val["changes"][0]["field"], "deinterlace");
        assert_eq!(val["changes"][0]["before"], "auto");
        assert_eq!(val["changes"][0]["after"], "bypass");

        let parsed = parse_image(&std::fs::read(out_path).unwrap()).unwrap();
        assert_eq!(
            parsed.mscf.unwrap().body.deinterlace,
            DeinterlaceMode::Bypass
        );

        let insp = Command::new(bin_path())
            .args(["image", "inspect"])
            .arg(out_path)
            .output()
            .expect("run ms213x image inspect");
        assert!(insp.status.success());
        assert!(
            String::from_utf8(insp.stdout)
                .unwrap()
                .contains("deinterlace=bypass")
        );
    }

    let bad_deint = Command::new(bin_path())
        .args(["config", "set", "deinterlace", "bogus"])
        .output()
        .expect("run config set deinterlace bogus");
    assert_eq!(bad_deint.status.code(), Some(2));
}

#[test]
fn cli_patch_fw_rgb_limit_and_low_latency_v2_v3_roundtrip() {
    let dir = tmp_dir("rgb_limit");
    let edid = make_edid_256(0x21, 0x57, 0x7002);

    let v2_in = dir.join("v2_rgblim_in.bin");
    let v2_out_off = dir.join("v2_rgblim_off.bin");
    let v2_out_on = dir.join("v2_rgblim_on.bin");
    let v3_in = dir.join("v3_rgblim_in.bin");
    let v3_out = dir.join("v3_rgblim_out.bin");
    std::fs::write(&v2_in, build_v2_image(&edid)).unwrap();
    std::fs::write(&v3_in, build_v3b_image(&edid)).unwrap();
    let _ = std::fs::remove_file(&v3_out);

    let patch_v2 = Command::new(bin_path())
        .args(["--json", "image", "patch"])
        .arg(&v2_in)
        .arg(&v2_out_off)
        .args(["-s", "rgb_limit=off", "-s", "low_latency=genlock"])
        .output()
        .expect("run ms213x image patch -s rgb_limit=off -s low_latency=genlock");
    assert!(
        patch_v2.status.success(),
        "image patch -s rgb_limit=off failed: stderr={}",
        String::from_utf8_lossy(&patch_v2.stderr)
    );
    let patch_val: serde_json::Value = serde_json::from_slice(&patch_v2.stdout).unwrap();
    assert_eq!(patch_val["mscf"]["body"]["rgb_limit"], "off");
    assert_eq!(patch_val["mscf"]["body"]["low_latency"], "genlock");
    assert_eq!(patch_val["changes"][0]["field"], "rgb_limit");
    assert_eq!(patch_val["changes"][0]["before"], "auto");
    assert_eq!(patch_val["changes"][0]["after"], "off");
    assert_eq!(patch_val["changes"][1]["field"], "low_latency");
    assert_eq!(patch_val["changes"][1]["after"], "genlock");

    let rep_off = parse_image(&std::fs::read(&v2_out_off).unwrap()).unwrap();
    assert!(rep_off.header_checksum_ok);
    assert!(rep_off.code_checksum_ok);
    let b_off = rep_off.mscf.unwrap().body;
    assert_eq!(b_off.rgb_limit, RgbLimitMode::Off);
    assert_eq!(b_off.low_latency, LowLatencyMode::Genlock);

    let inspect_v2 = Command::new(bin_path())
        .args(["image", "inspect"])
        .arg(&v2_out_off)
        .output()
        .expect("run ms213x image inspect");
    assert!(inspect_v2.status.success());
    let inspect_stdout = String::from_utf8(inspect_v2.stdout).unwrap();
    assert!(inspect_stdout.contains("rgb_limit=off low_latency=genlock"));

    let patch_v2_on = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&v2_in)
        .arg(&v2_out_on)
        .args(["-s", "rgb_limit=on"])
        .output()
        .expect("run ms213x image patch -s rgb_limit=on");
    assert!(
        patch_v2_on.status.success(),
        "image patch -s rgb_limit=on failed: stderr={}",
        String::from_utf8_lossy(&patch_v2_on.stderr)
    );
    let rep_on = parse_image(&std::fs::read(&v2_out_on).unwrap()).unwrap();
    assert_eq!(rep_on.mscf.unwrap().body.rgb_limit, RgbLimitMode::On);

    for mode in ["off", "on"] {
        let patch_v3 = Command::new(bin_path())
            .args(["image", "patch"])
            .arg(&v3_in)
            .arg(&v3_out)
            .args([
                "-s",
                &format!("rgb_limit={mode}"),
                "-s",
                "low_latency=genlock",
            ])
            .output()
            .expect("run ms213x image patch -s rgb_limit -s low_latency on V3");
        assert!(
            patch_v3.status.success(),
            "image patch rgb_limit={mode} on V3 failed: stderr={}",
            String::from_utf8_lossy(&patch_v3.stderr)
        );
        let rep_v3 = parse_image(&std::fs::read(&v3_out).unwrap()).unwrap();
        assert!(rep_v3.header_checksum_ok);
        assert!(rep_v3.code_checksum_ok);
        let b3 = rep_v3.mscf.unwrap().body;
        assert_eq!(b3.low_latency, LowLatencyMode::Genlock);
        assert_eq!(
            b3.rgb_limit,
            if mode == "off" {
                RgbLimitMode::Off
            } else {
                RgbLimitMode::On
            }
        );
    }

    let bad_set = Command::new(bin_path())
        .args(["config", "set", "rgb_limit", "bogus"])
        .output()
        .expect("run config set rgb_limit bogus");
    assert_eq!(bad_set.status.code(), Some(2));

    let bad_ll = Command::new(bin_path())
        .args(["config", "set", "low_latency", "bogus"])
        .output()
        .expect("run config set low_latency bogus");
    assert_eq!(bad_ll.status.code(), Some(2));

    let bad_patch = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&v2_in)
        .arg(&v3_out)
        .args(["-s", "rgb_limit=bogus"])
        .output()
        .expect("run image patch -s rgb_limit=bogus");
    assert_eq!(bad_patch.status.code(), Some(2));
}

#[test]
fn cli_edid_write_validates_file_and_flags_before_usb() {
    let dir = tmp_dir("edid_write_validation");
    let bad_edid_path = dir.join("bad_edid.bin");
    std::fs::write(&bad_edid_path, [0xAAu8; 128]).unwrap();

    let bad_edid = Command::new(bin_path())
        .args(["edid", "write"])
        .arg(&bad_edid_path)
        .output()
        .expect("run ms213x edid write bad_edid.bin");
    assert_eq!(bad_edid.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad_edid.stderr).contains("EDID"));

    let bad_hold = Command::new(bin_path())
        .args(["edid", "pulse", "--hold-ms", "50"])
        .output()
        .expect("run ms213x edid pulse --hold-ms 50");
    assert_eq!(bad_hold.status.code(), Some(2));

    let bad_flag = Command::new(bin_path())
        .args(["edid", "restore", "--bad-flag"])
        .output()
        .expect("run ms213x edid restore --bad-flag");
    assert_eq!(bad_flag.status.code(), Some(2));
}

#[test]
fn cli_edid_presets_patch_preset_and_status_watch_bounds() {
    let presets_out = Command::new(bin_path())
        .args(["edid", "presets", "--json"])
        .output()
        .expect("run ms213x edid presets --json");
    assert_eq!(presets_out.status.code(), Some(0));
    let presets_json: serde_json::Value =
        serde_json::from_slice(&presets_out.stdout).expect("valid JSON");
    let arr = presets_json.as_array().expect("JSON array");
    assert_eq!(arr.len(), 6);
    assert_eq!(arr[3]["name"], "1440p30-2ch");
    assert_eq!(arr[5]["name"], "fosdem-1080p60");
    assert_eq!(arr[5]["size_bytes"], 256);

    let bad_preset = Command::new(bin_path())
        .args(["edid", "write", "--preset", "bogus"])
        .output()
        .expect("run ms213x edid write --preset bogus");
    assert_eq!(bad_preset.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bad_preset.stderr).contains("unknown EDID preset"),
        "stderr={}",
        String::from_utf8_lossy(&bad_preset.stderr)
    );

    let dir = tmp_dir("edid_preset_patch");
    let input = dir.join("in_v2.bin");
    let output_path = dir.join("out_fosdem.bin");
    let orig_edid = ms213xtool::proto::edid_presets::EDID_1080P60_2CH;
    let img = build_v2_image(&orig_edid);
    std::fs::write(&input, &img).unwrap();

    let patch_out = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&input)
        .arg(&output_path)
        .args(["--edid-preset", "fosdem-1080p60", "--json"])
        .output()
        .expect("run ms213x image patch --edid-preset fosdem-1080p60");
    assert_eq!(
        patch_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&patch_out.stderr)
    );
    let patched_bytes = std::fs::read(&output_path).unwrap();
    let parsed =
        ms213xtool::proto::image::parse_image(&patched_bytes).expect("valid patched image");
    assert!(parsed.header_checksum_ok);
    assert!(parsed.code_checksum_ok);
    assert_eq!(parsed.edids.len(), 1);
    let edid_off = parsed.edids[0].offset;
    assert_eq!(
        &patched_bytes[edid_off..edid_off + 256],
        ms213xtool::proto::edid_presets::EDID_FOSDEM_1080P60.as_slice()
    );

    for bad in ["0", "19", "60001"] {
        let out = Command::new(bin_path())
            .args(["status", "--watch", bad])
            .output()
            .expect("run ms213x status --watch <bad>");
        assert_eq!(out.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--watch interval must be between 20 and 60000 ms (default: 100 ms)"),
            "bad={bad} stderr={stderr}"
        );
    }
}

#[test]
fn cli_config_preset_offline_and_patch_preset_hsdaoh() {
    let list_out = Command::new(bin_path())
        .args(["--json", "config", "preset"])
        .output()
        .expect("run ms213x --json config preset");
    assert_eq!(
        list_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let presets: serde_json::Value = serde_json::from_slice(&list_out.stdout).expect("valid JSON");
    let arr = presets.as_array().expect("preset array");
    assert!(arr.iter().any(|p| p["name"] == "hsdaoh"));

    let show_out = Command::new(bin_path())
        .args(["config", "preset", "--show", "hsdaoh"])
        .output()
        .expect("run ms213x config preset --show hsdaoh");
    assert_eq!(show_out.status.code(), Some(0));
    let show_txt = String::from_utf8(show_out.stdout).unwrap();
    assert!(show_txt.contains("raw_bypass_mode = 3"));
    assert!(show_txt.contains("nosig_mode = \"hold_stream\""));

    let bad_out = Command::new(bin_path())
        .args(["config", "preset", "--show", "does-not-exist"])
        .output()
        .expect("run unknown preset");
    assert_eq!(bad_out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_out.stderr).contains("unknown config preset"));

    let dir = tmp_dir("patch_preset_hsdaoh");
    let input = dir.join("in_v2.bin");
    let out_hsdaoh = dir.join("out_hsdaoh.bin");
    let out_override = dir.join("out_override.bin");
    let orig_edid = ms213xtool::proto::edid_presets::EDID_1080P60_2CH;
    std::fs::write(&input, build_v2_image(&orig_edid)).unwrap();

    let patch_ok = Command::new(bin_path())
        .args(["--json", "image", "patch"])
        .arg(&input)
        .arg(&out_hsdaoh)
        .args(["--preset", "hsdaoh"])
        .output()
        .expect("run ms213x image patch --preset hsdaoh");
    assert_eq!(
        patch_ok.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&patch_ok.stderr)
    );
    let rep = parse_image(&std::fs::read(&out_hsdaoh).unwrap()).unwrap();
    let mscf = rep.mscf.expect("MSCF present");
    assert!(mscf.crc_ok);
    assert_eq!(mscf.body.raw_bypass_mode, 3);
    assert!(!mscf.body.sharpness);
    assert_eq!(mscf.body.pu_def, [50, 50, 50, 50]);
    assert_eq!(
        mscf.body.nosig_mode,
        ms213xtool::proto::cfg::NosigMode::HoldStream
    );
    assert_eq!(
        mscf.body.edid_mode,
        ms213xtool::proto::cfg::EdidMode::Fallback
    );
    assert_eq!(
        mscf.body.deinterlace,
        ms213xtool::proto::cfg::DeinterlaceMode::Bypass
    );

    // Explicit -s flag overrides --preset base.
    let patch_ovr = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&input)
        .arg(&out_override)
        .args(["--preset", "hsdaoh", "-s", "nosig_mode=colorbar"])
        .output()
        .expect("run ms213x image patch --preset hsdaoh -s nosig_mode=colorbar");
    assert_eq!(patch_ovr.status.code(), Some(0));
    let rep2 = parse_image(&std::fs::read(&out_override).unwrap()).unwrap();
    let mscf2 = rep2.mscf.expect("MSCF present");
    assert_eq!(mscf2.body.raw_bypass_mode, 3);
    assert_eq!(
        mscf2.body.nosig_mode,
        ms213xtool::proto::cfg::NosigMode::Colorbar
    );
}

#[test]
fn cli_config_and_mixer_nvs_grammar_rejects_invalid_flag_combinations_with_code_2() {
    let bare = Command::new(bin_path())
        .args(["config"])
        .output()
        .expect("run bare ms213x config");
    assert_eq!(bare.status.code(), Some(2));

    let conflict = Command::new(bin_path())
        .args(["config", "--save", "--reset-saved"])
        .output()
        .expect("run ms213x config --save --reset-saved");
    assert_eq!(conflict.status.code(), Some(2));

    for bad_args in [
        &["config", "--save"][..],
        &["config", "--reset-saved"][..],
        &["config", "set", "nosig_mode", "colorbar", "--save"][..],
        &["mixer", "--save"][..],
        &["mixer", "set", "capture", "mix", "--save"][..],
    ] {
        let out = Command::new(bin_path())
            .args(bad_args)
            .output()
            .expect("run invalid config/mixer nvs CLI args");
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit code 2 for {:?}, stderr={}",
            bad_args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Valid offline preset --show still works cleanly (exit 0) without --save.
    let show_ok = Command::new(bin_path())
        .args(["config", "preset", "hsdaoh", "--show"])
        .output()
        .expect("run ms213x config preset hsdaoh --show");
    assert_eq!(show_ok.status.code(), Some(0));
}

#[test]
fn cli_patch_fw_preset_skips_edid_mode_on_txless_and_rejects_explicit_fallback() {
    let dir = tmp_dir("txless_preset_edid");
    let edid = make_edid_256(0x21, 0x57, 0x3001);

    let mut img_30s = vec![0xFFu8; V3_TRAILER_END];
    img_30s[0..16].copy_from_slice(&[
        0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 26, 11, 25, 0,
    ]);
    let mscf = make_mscf_bytes(TARGET_MS2130S, CAP_S_SERIES, 0x7F00);
    img_30s[HEADER_LEN + 0x0200..HEADER_LEN + 0x0200 + MSCF_BLOB_LEN].copy_from_slice(&mscf);
    img_30s[HEADER_LEN + 0x7F00..HEADER_LEN + 0x7F00 + edid.len()].copy_from_slice(&edid);
    let mut mirror = [0u8; V3_MIRROR_LEN];
    mirror.copy_from_slice(
        &img_30s
            [HEADER_LEN + V3_COMMON_MIRROR_SRC..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
    );
    img_30s[HEADER_LEN + V3_BANK0_MIRROR_DST..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        .copy_from_slice(&mirror);
    let mut hdr = [0u8; HEADER_LEN];
    hdr.copy_from_slice(&img_30s[..HEADER_LEN]);
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = sum16(&img_30s[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]);
    let tr = HEADER_LEN + V3_BANKED_CODE_LEN;
    img_30s[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
    img_30s[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());

    let in_path = dir.join("ms2130s_in.bin");
    let out_ok = dir.join("ms2130s_hsdaoh.bin");
    let out_err = dir.join("ms2130s_err.bin");
    std::fs::write(&in_path, &img_30s).unwrap();
    let _ = std::fs::remove_file(&out_err);

    // `--preset hsdaoh` on TX-less MS2130S skips `edid_mode` cleanly.
    let ok = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&in_path)
        .arg(&out_ok)
        .args(["--preset", "hsdaoh"])
        .output()
        .expect("run image patch --preset hsdaoh on MS2130S");
    assert!(
        ok.status.success(),
        "preset hsdaoh on MS2130S failed: stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let rep = parse_image(&std::fs::read(&out_ok).unwrap()).unwrap();
    let mscf_after = rep.mscf.unwrap();
    assert_eq!(mscf_after.body.raw_bypass_mode, 3);
    assert_eq!(mscf_after.body.edid_mode, EdidMode::Auto);

    // Explicit `-s edid_mode=fallback` still errors cleanly.
    let bad = Command::new(bin_path())
        .args(["image", "patch"])
        .arg(&in_path)
        .arg(&out_err)
        .args(["-s", "edid_mode=fallback"])
        .output()
        .expect("run image patch -s edid_mode=fallback on MS2130S");
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("CAP_HDMI_TX"));
    assert!(!out_err.exists());
}
