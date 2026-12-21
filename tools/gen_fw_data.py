#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generate C headers from declarative data/*.json specs (stdlib only)."""

from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path
from typing import Any

sys.dont_write_bytecode = True


def _fmt_bytes(data: bytes | list[int], indent: str = "    ", cols: int = 16) -> str:
    lines: list[str] = []
    for i in range(0, len(data), cols):
        chunk = data[i : i + cols]
        lines.append(indent + ", ".join(f"0x{b:02X}U" for b in chunk))
    return ", \\\n".join(lines)


def _utf16le_str_desc(text: str) -> bytes:
    enc = text.encode("utf-16-le")
    return bytes([len(enc) + 2, 0x03]) + enc


def _u16le(val: int) -> bytes:
    return struct.pack("<H", val)


def _u24le(val: int) -> bytes:
    return bytes((val & 0xFF, (val >> 8) & 0xFF, (val >> 16) & 0xFF))


def _u32le(val: int) -> bytes:
    return struct.pack("<I", val)


def _build_dtd(dtd: dict[str, int]) -> bytes:
    hact = dtd["hactive"]
    hblk = dtd["hblank"]
    vact = dtd["vactive"]
    vblk = dtd["vblank"]
    hso = dtd["hsync_ofs"]
    hsw = dtd["hsync_w"]
    vso = dtd["vsync_ofs"]
    vsw = dtd["vsync_w"]
    hsz = dtd["hsize_mm"]
    vsz = dtd["vsize_mm"]
    return bytes((
        dtd["pixclk_10k"] & 0xFF,
        (dtd["pixclk_10k"] >> 8) & 0xFF,
        hact & 0xFF,
        hblk & 0xFF,
        ((hact >> 8) << 4) | ((hblk >> 8) & 0x0F),
        vact & 0xFF,
        vblk & 0xFF,
        ((vact >> 8) << 4) | ((vblk >> 8) & 0x0F),
        hso & 0xFF,
        hsw & 0xFF,
        ((vso & 0x0F) << 4) | (vsw & 0x0F),
        ((hso >> 8) << 6) | (((hsw >> 8) & 0x03) << 4)
        | (((vso >> 4) & 0x03) << 2) | ((vsw >> 4) & 0x03),
        hsz & 0xFF,
        vsz & 0xFF,
        ((hsz >> 8) << 4) | ((vsz >> 8) & 0x0F),
        dtd["hborder"] & 0xFF,
        dtd["vborder"] & 0xFF,
        dtd["flags"] & 0xFF,
    ))


def _encode_pnp_id(mfg: str) -> bytes:
    if len(mfg) != 3 or not mfg.isalpha() or not mfg.isupper():
        raise ValueError(f"invalid 3-letter PNP ID: {mfg!r}")
    c0, c1, c2 = (ord(c) - 0x40 for c in mfg)
    raw = (c0 << 10) | (c1 << 5) | c2
    return bytes(((raw >> 8) & 0xFF, raw & 0xFF))


def _edid_checksum(block127: bytes) -> int:
    if len(block127) != 127:
        raise ValueError(f"expected 127 bytes before checksum, got {len(block127)}")
    return (-sum(block127)) & 0xFF


def build_edid_bytes(spec: dict[str, Any], uac_6ch: bool, s_series: bool = False) -> bytes:
    base = spec["base"]
    blk0 = bytearray()
    blk0 += bytes((0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00))
    blk0 += _encode_pnp_id(base["manufacturer"])
    blk0 += _u16le(base["product_code"])
    blk0 += _u32le(base["serial"])
    blk0 += bytes((base["week"], base["year"] - 1990))
    blk0 += bytes(base["edid_version"])
    blk0 += bytes((
        base["video_input_def"],
        base["max_h_cm"],
        base["max_v_cm"],
        base["gamma_raw"],
        base["feature_support"],
    ))
    blk0 += bytes(base["chromaticity"])
    blk0 += bytes(base["established_timings"])
    std = base["standard_timings"]
    for pair in std:
        blk0 += bytes(pair)
    for _ in range(8 - len(std)):
        blk0 += bytes((0x01, 0x01))
    # Slot 0: 1080p60 DTD
    blk0 += _build_dtd(base["dtd_1080p60"])
    # Slot 1: Display Range Limits (tag 0xFD)
    rl = base["range_limits"]
    blk0 += bytes((
        0x00, 0x00, 0x00, 0xFD, 0x00,
        rl["v_min_hz"], rl["v_max_hz"], rl["h_min_khz"], rl["h_max_khz"],
        rl["max_pixclk_10mhz"], 0x00, 0x0A, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20,
    ))
    # Slot 2: Display Product Name (tag 0xFC)
    name_raw = base["monitor_name"].encode("ascii")
    if len(name_raw) > 13:
        raise ValueError("EDID monitor_name exceeds 13 bytes")
    name_pad = name_raw + (b"\x0A" if len(name_raw) < 13 else b"")
    name_pad = name_pad.ljust(13, b" ")
    blk0 += bytes((0x00, 0x00, 0x00, 0xFC, 0x00)) + name_pad
    # Slot 3: Dummy descriptor (tag 0x10)
    blk0 += bytes((0x00, 0x00, 0x00, 0x10)) + bytes(14)
    blk0.append(base["extensions"])
    blk0.append(_edid_checksum(bytes(blk0)))
    assert len(blk0) == 128

    cta = spec["cta861"]
    aud = cta["lpcm_audio_6ch"] if uac_6ch else cta["lpcm_audio_2ch"]
    vics = bytes(cta["vics"])
    dbc = bytearray()
    # Video Data Block (tag 2)
    dbc.append((2 << 5) | len(vics))
    dbc += vics
    # Audio Data Block (tag 1, 3 bytes LPCM SAD)
    sad_b0 = (1 << 3) | ((aud["max_channels"] - 1) & 0x07)
    sr_mask = aud.get("sample_rates_mask_v3", aud["sample_rates_mask"]) if s_series else aud["sample_rates_mask"]
    dbc += bytes(((1 << 5) | 3, sad_b0, sr_mask, aud["bit_depths_mask"]))
    # Speaker Allocation Data Block (tag 4, 3 bytes)
    dbc += bytes(((4 << 5) | 3, aud["speaker_alloc"], 0x00, 0x00))
    # HDMI 1.4 Vendor-Specific Data Block (tag 3, IEEE 0x000C03)
    vsdb_payload = bytes((0x03,)) + bytes(cta["hdmi14_vsdb"])
    dbc.append((3 << 5) | len(vsdb_payload))
    dbc += vsdb_payload
    # Extra CTA data blocks (colorimetry / Y420CMDB / etc.)
    for raw_blk in cta["extra_data_blocks"]:
        dbc += bytes(raw_blk)

    dtd_ofs = 4 + len(dbc)
    blk1 = bytearray((0x02, cta["revision"], dtd_ofs, cta["flags"]))
    blk1 += dbc
    blk1 += _build_dtd(cta["dtd_1440p60"])
    if "dtd_1440p30" in cta:
        blk1 += _build_dtd(cta["dtd_1440p30"])
    if len(blk1) > 127:
        raise ValueError(f"CTA-861 block overflow: {len(blk1)} > 127")
    blk1 += bytes(127 - len(blk1))
    blk1.append(_edid_checksum(bytes(blk1)))
    assert len(blk1) == 128
    return bytes(blk0 + blk1)


def gen_edid_fallback(data_path: Path, out_path: Path) -> None:
    spec = json.loads(data_path.read_text(encoding="utf-8"))
    edid_v2 = build_edid_bytes(spec, uac_6ch=False, s_series=False)
    edid_v3_2ch = build_edid_bytes(spec, uac_6ch=False, s_series=True)
    edid_v3_6ch = build_edid_bytes(spec, uac_6ch=True, s_series=True)
    text = (
        "/* SPDX-License-Identifier: GPL-2.0-only */\n"
        "/* Generated by tools/gen_fw_data.py from edid_fallback.json. */\n"
        "#ifndef EDID_FALLBACK_GEN_H\n"
        "#define EDID_FALLBACK_GEN_H\n\n"
        "#if MS_IS_S_SERIES && MS_UAC_6CH\n"
        "#define EDID_FALLBACK_BYTES \\\n"
        f"{_fmt_bytes(edid_v3_6ch)}\n"
        "#elif MS_IS_S_SERIES\n"
        "#define EDID_FALLBACK_BYTES \\\n"
        f"{_fmt_bytes(edid_v3_2ch)}\n"
        "#else\n"
        "#define EDID_FALLBACK_BYTES \\\n"
        f"{_fmt_bytes(edid_v2)}\n"
        "#endif\n\n"
        "#endif /* EDID_FALLBACK_GEN_H */\n"
    )
    out_path.write_text(text, encoding="utf-8", newline="\n")


def _ijg_qs(q: int) -> int:
    return (5000 // q) if q < 50 else (200 - 2 * q)


def gen_mjpeg_qtab(data_path: Path, out_path: Path) -> None:
    spec = json.loads(data_path.read_text(encoding="utf-8"))
    luma_r: list[int] = spec["itu_t81_luma_raster"]
    chroma_r: list[int] = spec["itu_t81_chroma_raster"]
    zz: list[int] = spec["zigzag_order"]
    luma_zz = [luma_r[i] for i in zz]
    chroma_zz = [chroma_r[i] for i in zz]

    zz_prof = spec["zigzag_profile"]
    sep = int(zz_prof["separator_byte"])
    zz_base = luma_zz + [0] + chroma_zz[:63]
    zz_qs = [_ijg_qs(int(q)) for q in zz_prof["qualities"]]
    assert len(zz_base) == 128

    r_prof = spec["raster_profile"]
    r_base = luma_r + chroma_r
    r_qs_y = [_ijg_qs(int(e["luma_q"])) for e in r_prof["rows"]]
    r_qs_c = [_ijg_qs(int(e["chroma_q"])) for e in r_prof["rows"]]
    assert len(r_base) == 128

    text = (
        "/* SPDX-License-Identifier: GPL-2.0-only */\n"
        "/* Generated by tools/gen_fw_data.py from mjpeg_qtab.json. */\n"
        "#ifndef MJPEG_QTAB_GEN_H\n"
        "#define MJPEG_QTAB_GEN_H\n\n"
        "#if MS_MJPEG_QTAB_ZIGZAG\n"
        f"#define MJPEG_QTAB_SEP              0x{sep:02X}U\n"
        "#define MJPEG_QTAB_BASE_INIT \\\n"
        f"{_fmt_bytes(zz_base, indent='    ', cols=16)}\n"
        f"#define MJPEG_QTAB_QS_Y_INIT        {', '.join(f'{v}U' for v in zz_qs)}\n"
        "#else\n"
        "#define MJPEG_QTAB_BASE_INIT \\\n"
        f"{_fmt_bytes(r_base, indent='    ', cols=16)}\n"
        f"#define MJPEG_QTAB_QS_Y_INIT        {', '.join(f'{v}U' for v in r_qs_y)}\n"
        f"#define MJPEG_QTAB_QS_C_INIT        {', '.join(f'{v}U' for v in r_qs_c)}\n"
        "#endif\n\n"
        "#endif /* MJPEG_QTAB_GEN_H */\n"
    )
    out_path.write_text(text, encoding="utf-8", newline="\n")


def gen_video_modes(data_path: Path, out_path: Path) -> None:
    spec = json.loads(data_path.read_text(encoding="utf-8"))
    by_id: dict[str, dict[str, Any]] = {m["id"]: m for m in spec["modes"]}

    def _fmt_mode(m: dict[str, int]) -> str:
        return (
            f"    {{ {m['polarity']}U, {m['htotal']}U, {m['vtotal']}U, "
            f"{m['hactive']}U, {m['vactive']}U, {m['pixclk']}U, {m['vfreq']}U, "
            f"{m['hoffset']}U, {m['voffset']}U, {m['hsw']}U, {m['vsw']}U }}"
        )

    v3_ids: list[str] = spec["uvc_frame_modes"]["v3"]
    v2_ids: list[str] = spec["uvc_frame_modes"]["v2"]
    v3_enums = [f"    {mid} = {idx}," for idx, mid in enumerate(v3_ids)]
    v3_enums.append(f"    VIDEO_NUM_MODES = {len(v3_ids)},")
    v2_enums = [f"    {mid} = {idx}," for idx, mid in enumerate(v2_ids)]
    v2_enums.append(f"    VIDEO_NUM_MODES = {len(v2_ids)},")

    v3_lines = [_fmt_mode(by_id[mid].get("s_series_override", by_id[mid])) for mid in v3_ids]
    v2_lines = [_fmt_mode(by_id[mid]) for mid in v2_ids]

    text = (
        "/* SPDX-License-Identifier: GPL-2.0-only */\n"
        "/* Generated by tools/gen_fw_data.py from video_modes.json. */\n"
        "#ifndef VIDEO_MODES_GEN_H\n"
        "#define VIDEO_MODES_GEN_H\n\n"
        "#if MS_IS_S_SERIES\n"
        "enum video_mode_id {\n"
        + "\n".join(v3_enums)
        + "\n};\n"
        "#define VIDEO_MODES_INIT \\\n"
        + ", \\\n".join(v3_lines)
        + "\n"
        "#else\n"
        "enum video_mode_id {\n"
        + "\n".join(v2_enums)
        + "\n};\n"
        "#define VIDEO_MODES_INIT \\\n"
        + ", \\\n".join(v2_lines)
        + "\n"
        "#endif\n\n"
        "#endif /* VIDEO_MODES_GEN_H */\n"
    )
    out_path.write_text(text, encoding="utf-8", newline="\n")


def _validate_config_desc(cfg: bytes, is_ss: bool, hid_report_len: int, label: str) -> None:
    """Enforce USB/HID 1.11, UVC MJPEG, and UAC IAD invariants at build time."""
    if len(cfg) < 9 or cfg[0] != 9 or cfg[1] != 0x02:
        raise ValueError(f"{label}: invalid configuration header")
    w_total = cfg[2] | (cfg[3] << 8)
    if w_total != len(cfg):
        raise ValueError(f"{label}: wTotalLength {w_total} != {len(cfg)}")
    ofs = 0
    cur_if_class = 0
    cur_if_subclass = 0
    in_hid_if = False
    hid_desc_seen = False
    hid_eps_seen = 0
    hid_intr_in_seen = False
    expect_ss_comp = False
    while ofs < len(cfg):
        blen = cfg[ofs]
        if blen < 2 or ofs + blen > len(cfg):
            raise ValueError(f"{label}: truncated descriptor at offset {ofs}")
        dtype = cfg[ofs + 1]
        if expect_ss_comp:
            if dtype != 0x30 or blen != 6:
                raise ValueError(f"{label}: missing SS Endpoint Companion at offset {ofs}")
            expect_ss_comp = False
        if dtype == 0x04 and blen == 9:
            if in_hid_if and (not hid_desc_seen or not hid_intr_in_seen):
                raise ValueError(f"{label}: incomplete HID interface")
            cur_if_class = cfg[ofs + 5]
            cur_if_subclass = cfg[ofs + 6]
            in_hid_if = cur_if_class == 0x03
            hid_desc_seen = False
            hid_eps_seen = 0
            hid_intr_in_seen = False
            if in_hid_if and cfg[ofs + 4] < 1:
                raise ValueError(f"{label}: HID interface bNumEndpoints < 1 (HID 1.11 4.4)")
        elif dtype == 0x05 and blen >= 7:
            if is_ss:
                expect_ss_comp = True
            if in_hid_if:
                hid_eps_seen += 1
                ep_addr = cfg[ofs + 2]
                bm_attr = cfg[ofs + 3]
                b_interval = cfg[ofs + 6]
                if (ep_addr & 0x80) != 0 and (bm_attr & 0x03) == 0x03:
                    hid_intr_in_seen = True
                    if b_interval == 0 or b_interval > 8:
                        raise ValueError(f"{label}: HID Intr IN bInterval {b_interval} > 8")
        elif dtype == 0x0B and blen == 8 and cfg[ofs + 4] == 0x01:
            if cfg[ofs + 5] != 0x01:
                raise ValueError(f"{label}: UAC IAD bFunctionSubClass {cfg[ofs + 5]:#x} != 0x01")
        elif dtype == 0x21 and in_hid_if:
            if blen != 9:
                raise ValueError(f"{label}: HID descriptor length {blen} != 9")
            rep_len = cfg[ofs + 7] | (cfg[ofs + 8] << 8)
            if rep_len != hid_report_len:
                raise ValueError(
                    f"{label}: HID wDescriptorLength {rep_len} != {hid_report_len}"
                )
            hid_desc_seen = True
        elif dtype == 0x24:
            if blen < 3:
                raise ValueError(f"{label}: truncated CS_INTERFACE at offset {ofs}")
            sub = cfg[ofs + 2]
            if sub == 0x01 and (
                (cur_if_class == 0x0E and cur_if_subclass in (0x01, 0x02))
                or (cur_if_class == 0x01 and cur_if_subclass == 0x01)
            ):
                len_ofs = 4 if (cur_if_class == 0x0E and cur_if_subclass == 0x02) else 5
                if blen < len_ofs + 2:
                    raise ValueError(f"{label}: truncated CS header at offset {ofs}")
                hdr_total = cfg[ofs + len_ofs] | (cfg[ofs + len_ofs + 1] << 8)
                blk_total = 0
                scan = ofs
                while scan < len(cfg):
                    slen = cfg[scan]
                    if slen < 2 or scan + slen > len(cfg):
                        raise ValueError(f"{label}: truncated CS_INTERFACE at offset {scan}")
                    if cfg[scan + 1] != 0x24:
                        break
                    blk_total += slen
                    scan += slen
                if hdr_total != blk_total:
                    raise ValueError(
                        f"{label}: CS header ({cur_if_class:#x}/{cur_if_subclass:#x}) "
                        f"wTotalLength {hdr_total} != {blk_total}"
                    )
            if (
                cur_if_class == 0x0E
                and cur_if_subclass == 0x02
                and blen == 11
                and sub == 0x06
            ):
                if cfg[ofs + 5] != 0x00:
                    raise ValueError(f"{label}: VS_FORMAT_MJPEG bmFlags {cfg[ofs + 5]:#x} != 0x00")
        ofs += blen
    if expect_ss_comp:
        raise ValueError(f"{label}: trailing endpoint missing SS Endpoint Companion")
    if in_hid_if and (not hid_desc_seen or hid_eps_seen < 1 or not hid_intr_in_seen):
        raise ValueError(f"{label}: HID interface missing descriptor or Interrupt IN endpoint")


def _build_config_desc(
    spec: dict[str, Any],
    cfg_key: str,
    enable_xu: bool,
    uac_6ch: bool,
    uac_6ch_24bit: bool,
    uac_out: bool = False,
    uac_48k_only: bool = False,
) -> tuple[bytes, int]:
    cfg = spec["configs"][cfg_key]
    is_ss = cfg["speed"] == "ss"
    iv_map: dict[str, int] = spec["fps_intervals_100ns"]
    fmt_defs: dict[str, dict[str, Any]] = spec["uvc_formats"]

    body = bytearray()

    # 1. UVC IAD + IF 0 (VideoControl)
    body += bytes((0x08, 0x0B, 0x00, 0x02, 0x0E, 0x03, 0x00, 0x02))
    body += bytes((0x09, 0x04, 0x00, 0x00, 0x00, 0x0E, 0x01, 0x00, 0x02))

    vc_units = bytearray()
    # Camera Input Terminal ID 1 (18 B)
    vc_units += bytes((
        0x12, 0x24, 0x02, 0x01, 0x01, 0x02, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
    ))
    # Processing Unit ID 2 (11 B); exposes Backlight Comp (bit 8) -> aspect_mode
    pu_bm1 = 0x01 if cfg_key.startswith(("m3_", "m5_")) else 0x00
    vc_units += bytes((0x0B, 0x24, 0x05, 0x02, 0x01, 0x00, 0x00, 0x02, 0x1F, pu_bm1, 0x00))
    if enable_xu:
        xu = spec["uvc_xu"]
        guid_bytes = xu["guid_ascii"].encode("ascii")
        assert len(guid_bytes) == 16
        bm = bytearray(xu["bm_controls"])
        xu_bm_ofs = 9 + len(body) + 13 + len(vc_units) + 24
        assert xu_bm_ofs == 92, f"unexpected VC_XU bmControls offset {xu_bm_ofs}"
        xu_desc = (
            bytes((25 + len(bm), 0x24, 0x06, xu["unit_id"]))
            + guid_bytes
            + bytes((xu["num_controls"], 0x01, xu["source_id"], len(bm)))
            + bytes(bm)
            + bytes((0x00,))
        )
        vc_units += xu_desc
        ot_src = xu["unit_id"]
    else:
        ot_src = 2
    # Output Terminal ID 3 (9 B)
    vc_units += bytes((0x09, 0x24, 0x03, 0x03, 0x01, 0x01, 0x00, ot_src, 0x00))

    vc_hdr_len = 13
    vc_total_len = vc_hdr_len + len(vc_units)
    body += (
        bytes((vc_hdr_len, 0x24, 0x01, 0x00, 0x01))
        + _u16le(vc_total_len)
        + _u32le(cfg["uvc_clock_hz"])
        + bytes((0x01, 0x01))
    )
    body += vc_units

    # 2. IF 1 Standard (VideoStreaming) + VS_INPUT_HEADER + Formats + Frames
    body += bytes((0x09, 0x04, 0x01, 0x00, 0x01, 0x0E, 0x02, 0x00, 0x00))

    vs_formats = bytearray()
    for fentry in cfg["formats"]:
        fdef = fmt_defs[fentry["name"]]
        frames = fentry["frames"]
        bpp = fdef["bpp"]
        if fdef["kind"] == "uncompressed":
            vs_formats += (
                bytes((0x1B, 0x24, 0x04, fdef["format_index"], len(frames)))
                + bytes(fdef["guid"])
                + bytes((bpp, 0x01, 0x00, 0x00, 0x00, 0x00))
            )
            frame_sub = 0x05
        else:
            vs_formats += bytes((0x0B, 0x24, 0x06, fdef["format_index"], len(frames), 0x00, 0x01, 0x00, 0x00, 0x00, 0x00))
            frame_sub = 0x07

        for fidx, fr in enumerate(frames, start=1):
            w = fr["w"]
            h = fr["h"]
            fps_list = fr["fps"]
            def_iv = iv_map[str(fr["def_fps"])]
            min_br = fr.get("min_bitrate", w * h * bpp * min(fps_list))
            max_br = fr.get("max_bitrate", w * h * bpp * max(fps_list))
            max_buf = w * h * bpp // 8
            fr_len = 26 + 4 * len(fps_list)
            vs_formats += bytes((fr_len, 0x24, frame_sub, fidx, 0x00))
            vs_formats += _u16le(w) + _u16le(h)
            vs_formats += _u32le(min_br) + _u32le(max_br) + _u32le(max_buf) + _u32le(def_iv)
            vs_formats.append(len(fps_list))
            for fps in fps_list:
                vs_formats += _u32le(iv_map[str(fps)])

        # VS_COLORFORMAT (BT.709 for YUV/MJPEG, matrix=0 unspecified for RGB24)
        mat = 0x00 if fentry["name"] == "RGB24" else 0x01
        vs_formats += bytes((0x06, 0x24, 0x0D, 0x01, 0x01, mat))

    n_fmts = len(cfg["formats"])
    vs_hdr_len = 13 + n_fmts
    vs_total_len = vs_hdr_len + len(vs_formats)
    body += (
        bytes((vs_hdr_len, 0x24, 0x01, n_fmts))
        + _u16le(vs_total_len)
        + bytes((0x83, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01))
        + bytes(n_fmts)
    )
    body += vs_formats

    # EP 0x83 Bulk IN (+ SS Companion)
    body += bytes((0x07, 0x05, 0x83, 0x02)) + _u16le(cfg["video_ep_mps"]) + bytes((0x00,))
    if is_ss:
        body += bytes((0x06, 0x30, cfg["video_ep_burst"], 0x00, 0x00, 0x00))

    # 3. UAC 1.0 IAD + IF 2 (AC) + IF 3 (AS IN) [+ IF 4 (AS OUT)]
    uac_ch = 2 if uac_48k_only else cfg["uac_channels"]
    uac_ch_cfg = 0x0003 if uac_48k_only else cfg["uac_ch_config"]
    fu_len = 8 + uac_ch
    ac_units = bytearray()
    # Capture path: IT 1 (0x0602) -> FU 2 (Master Mute) -> OT 3 (0x0101 USB Streaming)
    ac_units += (
        bytes((0x0C, 0x24, 0x02, 0x01, 0x02, 0x06, 0x00, uac_ch))
        + _u16le(uac_ch_cfg)
        + bytes((0x00, 0x00))
    )
    ac_units += bytes((fu_len, 0x24, 0x06, 0x02, 0x01, 0x01, 0x01)) + bytes(uac_ch) + bytes((0x00,))
    ac_units += bytes((0x09, 0x24, 0x03, 0x03, 0x01, 0x01, 0x00, 0x02, 0x00))

    if uac_out:
        # Playback path: IT 4 (0x0101 USB Streaming) -> FU 5 (Master Mute) -> OT 6 (0x0302 Headphones)
        ac_units += (
            bytes((0x0C, 0x24, 0x02, 0x04, 0x01, 0x01, 0x00, 0x02))
            + _u16le(0x0003)
            + bytes((0x00, 0x00))
        )
        ac_units += bytes((0x0A, 0x24, 0x06, 0x05, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00))
        ac_units += bytes((0x09, 0x24, 0x03, 0x06, 0x02, 0x03, 0x00, 0x05, 0x00))
        ac_hdr_ifaces = bytes((0x02, 0x03, 0x04))
        ac_hdr_len = 10
        iad_if_cnt = 3
    else:
        ac_hdr_ifaces = bytes((0x01, 0x03))
        ac_hdr_len = 9
        iad_if_cnt = 2

    ac_total_len = ac_hdr_len + len(ac_units)
    body += bytes((0x08, 0x0B, 0x02, iad_if_cnt, 0x01, 0x01, 0x00, 0x04))
    body += bytes((0x09, 0x04, 0x02, 0x00, 0x00, 0x01, 0x01, 0x00, 0x04))
    body += bytes((ac_hdr_len, 0x24, 0x01, 0x00, 0x01)) + _u16le(ac_total_len) + ac_hdr_ifaces
    body += ac_units

    # IF 3 Alt 0 (zero-bandwidth)
    body += bytes((0x09, 0x04, 0x03, 0x00, 0x00, 0x01, 0x02, 0x00, 0x04))

    alts = cfg["uac_alts"]
    if uac_48k_only:
        alt48 = dict(
            next(
                a for a in alts
                if a["channels"] == 2 and a["bit_res"] == 16 and a["rate_hz"] == 48000
            )
        )
        alt48["alt"] = 1
        alts = [alt48]
    elif uac_6ch:
        alt6 = dict(next(a for a in alts if a["channels"] == 6))
        alt6["alt"] = 1
        if uac_6ch_24bit:
            alt6["subframe_sz"] = 3
            alt6["bit_res"] = 24
            alt6["mps"] = 864
        alts = [alt6]

    for a in alts:
        body += bytes((0x09, 0x04, 0x03, a["alt"], 0x01, 0x01, 0x02, 0x00, 0x04))
        body += bytes((0x07, 0x24, 0x01, 0x03, 0x00, 0x01, 0x00))
        body += (
            bytes((0x0B, 0x24, 0x02, 0x01, a["channels"], a["subframe_sz"], a["bit_res"], 0x01))
            + _u24le(a["rate_hz"])
        )
        body += bytes((0x09, 0x05, 0x82, cfg["uac_ep_attr"])) + _u16le(a["mps"]) + bytes((0x04, 0x00, 0x00))
        if is_ss:
            body += bytes((0x06, 0x30, 0x00, 0x00)) + _u16le(a["mps"])
        body += bytes((0x07, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00))

    if uac_out:
        # IF 4 Alt 0 (zero-bandwidth) + AudioStreaming OUT alts (EP 0x02 Iso Adaptive OUT)
        body += bytes((0x09, 0x04, 0x04, 0x00, 0x00, 0x01, 0x02, 0x00, 0x04))
        for a in cfg["uac_out_alts"]:
            body += bytes((0x09, 0x04, 0x04, a["alt"], 0x01, 0x01, 0x02, 0x00, 0x04))
            body += bytes((0x07, 0x24, 0x01, 0x04, 0x01, 0x01, 0x00))
            body += (
                bytes((0x0B, 0x24, 0x02, 0x01, a["channels"], a["subframe_sz"], a["bit_res"], 0x01))
                + _u24le(a["rate_hz"])
            )
            body += (
                bytes((0x09, 0x05, 0x02, cfg["uac_out_ep_attr"]))
                + _u16le(a["mps"])
                + bytes((0x04, 0x00, 0x00))
            )
            if is_ss:
                body += bytes((0x06, 0x30, 0x00, 0x00)) + _u16le(a["mps"])
            body += bytes((0x07, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00))

    # 4. HID Interface (IF 4, or IF 5 when UAC OUT occupies IF 4) + HID descriptor + EP 0x84 Intr IN
    hid_if = 5 if uac_out else 4
    num_if = 6 if uac_out else 5
    body += bytes((0x09, 0x04, hid_if, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00))
    hid_ofs = 9 + len(body)
    body += bytes((0x09, 0x21, 0x10, 0x01, 0x21, 0x01, 0x22)) + _u16le(cfg["hid_report_len"])
    body += bytes((0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x08))
    if is_ss:
        body += bytes((0x06, 0x30, 0x00, 0x00, 0x40, 0x00))

    total_len = 9 + len(body)
    cfg_hdr = bytes((0x09, 0x02)) + _u16le(total_len) + bytes((num_if, 0x01, 0x00, 0x80, cfg["max_power"]))
    out = bytes(cfg_hdr + body)
    _validate_config_desc(out, is_ss, cfg["hid_report_len"], "cfg_ss" if is_ss else "cfg_hs")
    return out, hid_ofs


def gen_usb_desc(data_path: Path, out_desc: Path, out_uvc: Path) -> None:
    spec = json.loads(data_path.read_text(encoding="utf-8"))
    vid = spec["vendor_id"]
    rec_pid = spec["recovery_pid"]

    rec_cfg = spec["recovery_config"]
    rec_if_hid_ep = (
        bytes((0x09, 0x04, 0x00, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00))
        + bytes((0x09, 0x21, 0x10, 0x01, 0x21, 0x01, 0x22))
        + _u16le(rec_cfg["hid_report_len"])
        + bytes((0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x08))
    )
    rec_ss_body = rec_if_hid_ep + bytes((0x06, 0x30, 0x00, 0x00, 0x40, 0x00))
    cfg_recovery_ss = (
        bytes((0x09, 0x02))
        + _u16le(9 + len(rec_ss_body))
        + bytes((0x01, 0x01, 0x00, 0x80, rec_cfg["max_power"]))
        + rec_ss_body
    )
    cfg_recovery_hs = (
        bytes((0x09, 0x02))
        + _u16le(9 + len(rec_if_hid_ep))
        + bytes((0x01, 0x01, 0x00, 0x80, rec_cfg["max_power"]))
        + rec_if_hid_ep
    )
    _validate_config_desc(cfg_recovery_ss, True, rec_cfg["hid_report_len"], "cfg_recovery_ss")
    _validate_config_desc(cfg_recovery_hs, False, rec_cfg["hid_report_len"], "cfg_recovery_hs")

    hid_alt = bytes(spec["hid_reports"]["alt"])
    hid_vs = bytes(spec["hid_reports"]["vs"])
    assert rec_cfg["hid_report_len"] == len(hid_vs)
    for k in ("m5_ss", "m5_hs"):
        assert spec["configs"][k]["hid_report_len"] == len(hid_vs)
    for k in ("m3_ss", "m3_hs"):
        assert spec["configs"][k]["hid_report_len"] == len(hid_alt)

    strs = spec["strings"]
    str_langid = bytes((0x04, 0x03)) + _u16le(strs["langid"])
    str_mfg = _utf16le_str_desc(strs["manufacturer"])
    str_ser_fb = strs["serial_fallback_ascii"].encode("ascii")
    str_ser_rec = _utf16le_str_desc(strs["serial_recovery"])
    str_aud_ss = _utf16le_str_desc(strs["audio_ss"])
    str_aud_hs = _utf16le_str_desc(strs["audio_hs"])

    prod_def = {k: _utf16le_str_desc(v) for k, v in strs["product_default"].items()}
    prod_rec = {k: _utf16le_str_desc(v) for k, v in strs["product_recovery"].items()}

    dev_rec_ss = (
        bytes((0x12, 0x01, 0x20, 0x03, 0x00, 0x00, 0x00, 0x09))
        + _u16le(vid) + _u16le(rec_pid)
        + bytes((0x00, 0x31, 0x01, 0x02, 0x03, 0x01))
    )
    dev_rec_hs = (
        bytes((0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40))
        + _u16le(vid) + _u16le(rec_pid)
        + bytes((0x00, 0x21, 0x01, 0x02, 0x03, 0x01))
    )

    bos_desc = bytes(spec["bos_desc"])
    dev_qual_norm = bytes(spec["dev_qual"]["normal"])
    dev_qual_rec = bytes(spec["dev_qual"]["recovery"])

    # Pack all static descriptors into the shared LZ stream; product '0'->'1'
    # is patched once at runtime in usb_descriptors_init().
    assert prod_def["ms2131s"] == prod_def["ms2130s"][:12] + b"1" + prod_def["ms2130s"][13:]
    assert prod_rec["ms2131s"] == prod_rec["ms2130s"][:12] + b"1" + prod_rec["ms2130s"][13:]
    assert prod_def["ms2131"] == prod_def["ms2130"][:12] + b"1" + prod_def["ms2130"][13:]
    assert prod_rec["ms2131"] == prod_rec["ms2130"][:12] + b"1" + prod_rec["ms2130"][13:]

    tail_common_items: list[tuple[str, bytes]] = [
        ("CFG_RECOVERY_SS", cfg_recovery_ss),
        ("CFG_RECOVERY_HS", cfg_recovery_hs),
        ("HID_VS", hid_vs),
        ("BOS", bos_desc),
        ("DEV_QUAL", dev_qual_norm),
        ("DEV_QUAL_REC", dev_qual_rec),
        ("DEV_REC_SS", dev_rec_ss),
        ("DEV_REC_HS", dev_rec_hs),
        ("STR_LANGID", str_langid),
        ("STR_MFG", str_mfg),
        ("STR_SER_FB", str_ser_fb),
        ("STR_SER_REC", str_ser_rec),
        ("STR_AUD_SS", str_aud_ss),
        ("STR_AUD_HS", str_aud_hs),
    ]
    tail_common = bytearray()
    tail_ofs: dict[str, int] = {}
    for name, blob in tail_common_items:
        tail_ofs[name] = len(tail_common)
        tail_common.extend(blob)

    tail_s = bytearray(tail_common)
    tail_ofs_s_prod = len(tail_s)
    tail_s.extend(prod_def["ms2130s"])
    tail_ofs_s_prod_rec = len(tail_s)
    tail_s.extend(prod_rec["ms2130s"])

    tail_v2 = bytearray(tail_common)
    tail_ofs_v2_prod = len(tail_v2)
    tail_v2.extend(prod_def["ms2130"])
    tail_ofs_v2_prod_rec = len(tail_v2)
    tail_v2.extend(prod_rec["ms2130"])
    tail_ofs_v2_hid_alt = len(tail_v2)
    tail_v2.extend(hid_alt)

    lines: list[str] = [
        "/* SPDX-License-Identifier: GPL-2.0-only */",
        "/* Generated by tools/gen_fw_data.py from usb_descriptors.json. */",
        "#ifndef USB_DESC_GEN_H",
        "#define USB_DESC_GEN_H",
        "",
        f"#define CFG_DESC_RECOVERY_SS_LEN    {len(cfg_recovery_ss)}U",
        f"#define CFG_DESC_RECOVERY_HS_LEN    {len(cfg_recovery_hs)}U",
        "#define CFG_DESC_XU_BM_OFS          92U",
        f"#define HID_REPORT_ALT_LEN          {len(hid_alt)}U",
        f"#define HID_REPORT_VS_LEN           {len(hid_vs)}U",
        f"#define BOS_DESC_LEN                {len(bos_desc)}U",
        f"#define DEV_QUAL_DESC_LEN           {len(dev_qual_norm)}U",
        f"#define STR_LANGID_LEN              {len(str_langid)}U",
        f"#define STR_MFG_LEN                 {len(str_mfg)}U",
        f"#define STR_SERIAL_FALLBACK_LEN     {len(str_ser_fb)}U",
        f"#define STR_SERIAL_RECOVERY_LEN     {len(str_ser_rec)}U",
        f"#define STR_AUDIO_SS_DEFAULT_LEN    {len(str_aud_ss)}U",
        f"#define STR_AUDIO_HS_DEFAULT_LEN    {len(str_aud_hs)}U",
    ]
    for name, ofs in tail_ofs.items():
        lines.append(f"#define USB_TAIL_{name}_OFS    {ofs}U")
    lines.extend([
        "",
        "#if MS_IS_S_SERIES",
        f"#define USB_TAIL_STR_PROD_OFS       {tail_ofs_s_prod}U",
        f"#define USB_TAIL_STR_PROD_REC_OFS   {tail_ofs_s_prod_rec}U",
        f"#define USB_DESC_TAIL_LEN           {len(tail_s)}U",
        f"#define STR_PROD_DEFAULT_LEN        {len(prod_def['ms2130s'])}U",
        f"#define STR_PROD_RECOVERY_LEN       {len(prod_rec['ms2130s'])}U",
    ])

    # S-series combinations: optional 48k/16b/2ch-only hook + (uac_out) x (xu) x (6ch24, 6ch, default)
    m5_cases = [
        ("MS_DEMO_HOOKS && MS_DEMO_UAC_48K_ONLY && MS_ENABLE_UVC_XU", True, False, False, False, True),
        ("MS_DEMO_HOOKS && MS_DEMO_UAC_48K_ONLY", False, False, False, False, True),
        ("MS_UAC_OUT && MS_ENABLE_UVC_XU && MS_UAC_6CH_24BIT", True, True, True, True, False),
        ("MS_UAC_OUT && MS_ENABLE_UVC_XU && MS_UAC_6CH", True, True, False, True, False),
        ("MS_UAC_OUT && MS_ENABLE_UVC_XU", True, False, False, True, False),
        ("MS_UAC_OUT && MS_UAC_6CH_24BIT", False, True, True, True, False),
        ("MS_UAC_OUT && MS_UAC_6CH", False, True, False, True, False),
        ("MS_UAC_OUT", False, False, False, True, False),
        ("MS_ENABLE_UVC_XU && MS_UAC_6CH_24BIT", True, True, True, False, False),
        ("MS_ENABLE_UVC_XU && MS_UAC_6CH", True, True, False, False, False),
        ("MS_ENABLE_UVC_XU", True, False, False, False, False),
        ("MS_UAC_6CH_24BIT", False, True, True, False, False),
        ("MS_UAC_6CH", False, True, False, False, False),
        (None, False, False, False, False, False),
    ]
    def _lz_encode(raw: bytes) -> bytes:
        out = bytearray()
        lit = bytearray()
        i = 0
        n = len(raw)
        assert n <= 4096

        def flush_lit() -> None:
            while lit:
                chunk = bytes(lit[:128])
                del lit[:128]
                out.append(len(chunk) - 1)
                out.extend(chunk)

        while i < n:
            best_l = 0
            best_o = 0
            max_l = min(255, n - i)
            if max_l >= 3:
                needle = raw[i : i + 3]
                pos = raw.find(needle, 0, i)
                while pos != -1:
                    ml = 3
                    while ml < max_l and raw[pos + ml] == raw[i + ml]:
                        ml += 1
                    if ml > best_l:
                        best_l = ml
                        best_o = pos
                    pos = raw.find(needle, pos + 1, i)
            if best_l >= 3:
                flush_lit()
                if best_l <= 9:
                    out.append(0x80 | ((best_l - 3) << 4) | ((best_o >> 8) & 0x0F))
                    out.append(best_o & 0xFF)
                else:
                    out.append(0xF0 | ((best_o >> 8) & 0x0F))
                    out.append(best_o & 0xFF)
                    out.append(best_l - 10)
                i += best_l
            else:
                lit.append(raw[i])
                i += 1
        flush_lit()
        # Self-verify exact roundtrip at build time.
        dec = bytearray()
        p = 0
        while len(dec) < n:
            tok = out[p]
            p += 1
            if (tok & 0x80) == 0:
                cnt = tok + 1
                dec.extend(out[p : p + cnt])
                p += cnt
            else:
                code = (tok >> 4) & 0x07
                off = ((tok & 0x0F) << 8) | out[p]
                p += 1
                if code == 7:
                    cnt = 10 + out[p]
                    p += 1
                else:
                    cnt = code + 3
                for _ in range(cnt):
                    dec.append(dec[off])
                    off += 1
        assert p == len(out) and bytes(dec) == raw
        return bytes(out)

    for idx, (cond, xu, uac6, uac6_24, uac_out, uac_48k) in enumerate(m5_cases):
        ss_bytes, ss_hid = _build_config_desc(spec, "m5_ss", xu, uac6, uac6_24, uac_out, uac_48k)
        hs_bytes, hs_hid = _build_config_desc(spec, "m5_hs", xu, uac6, uac6_24, uac_out, uac_48k)
        lz_bytes = _lz_encode(bytes(ss_bytes) + bytes(hs_bytes) + bytes(tail_s))
        if idx == 0:
            lines.append(f"#if {cond}")
        elif cond is not None:
            lines.append(f"#elif {cond}")
        else:
            lines.append("#else")
        lines.append(f"#define CFG_DESC_SS_LEN             {len(ss_bytes)}U")
        lines.append(f"#define CFG_DESC_HS_LEN             {len(hs_bytes)}U")
        lines.append(f"#define CFG_DESC_SS_HID_OFS         {ss_hid}U")
        lines.append(f"#define CFG_DESC_HS_HID_OFS         {hs_hid}U")
        lines.append(f"#define CFG_DESC_LZ_LEN             {len(lz_bytes)}U")
        lines.append("#ifdef USB_DESC_IMPL")
        lines.append("#define CFG_DESC_LZ_INIT \\\n" + _fmt_bytes(list(lz_bytes)))
        lines.append("#endif")
    lines.append("#endif")

    lines.append("#else")
    lines.append(f"#define USB_TAIL_STR_PROD_OFS       {tail_ofs_v2_prod}U")
    lines.append(f"#define USB_TAIL_STR_PROD_REC_OFS   {tail_ofs_v2_prod_rec}U")
    lines.append(f"#define USB_TAIL_HID_ALT_OFS        {tail_ofs_v2_hid_alt}U")
    lines.append(f"#define USB_DESC_TAIL_LEN           {len(tail_v2)}U")
    lines.append(f"#define STR_PROD_DEFAULT_LEN        {len(prod_def['ms2130'])}U")
    lines.append(f"#define STR_PROD_RECOVERY_LEN       {len(prod_rec['ms2130'])}U")

    # Non-S 2 combinations: (xu in 0,1)
    for idx, (cond, xu) in enumerate([("MS_ENABLE_UVC_XU", True), (None, False)]):
        ss_bytes, ss_hid = _build_config_desc(spec, "m3_ss", xu, False, False)
        hs_bytes, hs_hid = _build_config_desc(spec, "m3_hs", xu, False, False)
        lz_bytes = _lz_encode(bytes(ss_bytes) + bytes(hs_bytes) + bytes(tail_v2))
        lines.append(f"#if {cond}" if idx == 0 else "#else")
        lines.append(f"#define CFG_DESC_SS_LEN             {len(ss_bytes)}U")
        lines.append(f"#define CFG_DESC_HS_LEN             {len(hs_bytes)}U")
        lines.append(f"#define CFG_DESC_SS_HID_OFS         {ss_hid}U")
        lines.append(f"#define CFG_DESC_HS_HID_OFS         {hs_hid}U")
        lines.append(f"#define CFG_DESC_LZ_LEN             {len(lz_bytes)}U")
        lines.append("#ifdef USB_DESC_IMPL")
        lines.append("#define CFG_DESC_LZ_INIT \\\n" + _fmt_bytes(list(lz_bytes)))
        lines.append("#endif")
    lines.append("#endif")
    lines.append("#endif")
    lines.append("")

    vid_lo = vid & 0xFF
    vid_hi = (vid >> 8) & 0xFF
    lines.extend([
        "#ifdef USB_DESC_IMPL",
        "#if MS_UAC_6CH_24BIT",
        "#define USB_BCD_DEV_BASE            0x02U",
        "#elif MS_UAC_6CH",
        "#define USB_BCD_DEV_BASE            0x01U",
        "#else",
        "#define USB_BCD_DEV_BASE            0x00U",
        "#endif",
        "#if MS_UAC_OUT",
        "#define USB_BCD_DEV_LO              (USB_BCD_DEV_BASE | 0x04U)",
        "#else",
        "#define USB_BCD_DEV_LO              USB_BCD_DEV_BASE",
        "#endif",
        "#define DEV_DESC_SS_INIT_BYTES \\",
        "    0x12U, 0x01U, 0x20U, 0x03U, 0xEFU, 0x02U, 0x01U, 0x09U, \\",
        f"    0x{vid_lo:02X}U, 0x{vid_hi:02X}U, (uint8_t)(MS_DEFAULT_PID & 0xFFU), (uint8_t)(MS_DEFAULT_PID >> 8), \\",
        "    USB_BCD_DEV_LO, 0x31U, 0x01U, 0x02U, 0x03U, 0x01U",
        "#define DEV_DESC_HS_INIT_BYTES \\",
        "    0x12U, 0x01U, 0x00U, 0x02U, 0xEFU, 0x02U, 0x01U, 0x40U, \\",
        f"    0x{vid_lo:02X}U, 0x{vid_hi:02X}U, (uint8_t)(MS_DEFAULT_PID & 0xFFU), (uint8_t)(MS_DEFAULT_PID >> 8), \\",
        "    USB_BCD_DEV_LO, 0x21U, 0x01U, 0x02U, 0x03U, 0x01U",
        "#endif /* USB_DESC_IMPL */",
        "",
        "#endif /* USB_DESC_GEN_H */",
        "",
    ])
    out_desc.write_text("\n".join(lines), encoding="utf-8", newline="\n")

    # Emit uvc_tables_gen.h (single source of truth for uvc.c frame sizes & intervals)
    iv_map = spec["fps_intervals_100ns"]
    v3_frames = spec["uvc_frames"]["v3"]
    v2_frames = spec["uvc_frames"]["v2"]
    m5_ss_fmts = {f["name"]: len(f["frames"]) for f in spec["configs"]["m5_ss"]["formats"]}
    v3_16 = [f"    {w * h * 2}UL" for w, h in v3_frames]
    v3_nv12 = [f"    {w * h * 3 // 2}UL" for w, h in v3_frames[: m5_ss_fmts["NV12"]]]
    v3_rgb24 = [f"    {w * h * 3}UL" for w, h in v3_frames[: m5_ss_fmts["RGB24"]]]
    v2_16 = [f"    {w * h * 2}UL" for w, h in v2_frames]

    uvc_lines = [
        "/* SPDX-License-Identifier: GPL-2.0-only */",
        "/* Generated by tools/gen_fw_data.py from usb_descriptors.json. */",
        "#ifndef UVC_TABLES_GEN_H",
        "#define UVC_TABLES_GEN_H",
        "",
        "#if MS_IS_S_SERIES",
        f"#define IV_240FPS               {iv_map['240']}UL",
        f"#define IV_144FPS               {iv_map['144']}UL",
        f"#define IV_120FPS               {iv_map['120']}UL",
        "#endif",
        f"#define IV_60FPS                {iv_map['60']}UL",
        f"#define IV_50FPS                {iv_map['50']}UL",
        f"#define IV_30FPS                {iv_map['30']}UL",
        f"#define IV_25FPS                {iv_map['25']}UL",
        f"#define IV_10FPS                {iv_map['10']}UL",
        f"#define IV_5FPS                 {iv_map['5']}UL",
        "",
        "#if MS_IS_S_SERIES",
        "#define VS_FRAME_SIZE_TBL_INIT \\\n" + ", \\\n".join(v3_16),
        "#define VS_FRAME_SIZE_NV12_INIT \\\n" + ", \\\n".join(v3_nv12),
        "#define VS_FRAME_SIZE_RGB24_INIT \\\n" + ", \\\n".join(v3_rgb24),
        "#else",
        "#define VS_FRAME_SIZE_TBL_INIT \\\n" + ", \\\n".join(v2_16),
        "#endif",
        "",
        "#endif /* UVC_TABLES_GEN_H */",
        "",
    ]
    out_uvc.write_text("\n".join(uvc_lines), encoding="utf-8", newline="\n")


def main() -> int:
    ap = argparse.ArgumentParser(description="Generate firmware C headers from JSON data.")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_usb = sub.add_parser("usb_desc")
    p_usb.add_argument("input", type=Path)
    p_usb.add_argument("out_desc", type=Path)
    p_usb.add_argument("out_uvc", type=Path)

    p_edid = sub.add_parser("edid")
    p_edid.add_argument("input", type=Path)
    p_edid.add_argument("output", type=Path)

    p_mjpeg = sub.add_parser("mjpeg")
    p_mjpeg.add_argument("input", type=Path)
    p_mjpeg.add_argument("output", type=Path)

    p_modes = sub.add_parser("video_modes")
    p_modes.add_argument("input", type=Path)
    p_modes.add_argument("output", type=Path)

    args = ap.parse_args()
    if args.cmd == "usb_desc":
        gen_usb_desc(args.input, args.out_desc, args.out_uvc)
    elif args.cmd == "edid":
        gen_edid_fallback(args.input, args.output)
    elif args.cmd == "mjpeg":
        gen_mjpeg_qtab(args.input, args.output)
    elif args.cmd == "video_modes":
        gen_video_modes(args.input, args.output)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
