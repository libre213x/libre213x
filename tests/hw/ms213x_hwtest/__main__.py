# SPDX-License-Identifier: GPL-2.0-only
"""CLI entrypoint for the MS213x hardware test and validation suite."""

from __future__ import annotations

import argparse
import os
import sys
import traceback
from typing import Any

from . import STATUS_FAIL, STATUS_PASS, __version__, make_check
from .display import (
    build_chart_spec,
    create_display_driver,
    decode_stamp_frame_rgb24,
    encode_png_rgb24,
    generate_chart_rgb24,
    generate_stamp_frame_rgb24,
)
from .dut import (
    DutProfile,
    GuardViolationError,
    collect_host_info,
    discover_dut,
    validate_cold_reset_allowed,
    validate_xdata_read,
)
from .report import (
    build_report,
    load_report_json,
    render_comparison_html,
    save_report_json,
    validate_report_schema,
)
from .tier0_usb import parse_spi_header, run_tier0
from .tier1_video import (
    analyze_chart_rgb24,
    analyze_latency_samples,
    decode_frame_to_rgb24,
    encode_rgb24_to_nv12_bt709,
    encode_rgb24_to_yuy2_bt709,
    run_tier1,
    score_format_metrics,
)
from .tier2_modes import run_tier2
from .tier3_audio import (
    TONES_2CH,
    TONES_6CH,
    analyze_2ch_pcm,
    analyze_6ch_matrix,
    decode_wav_bytes,
    encode_wav_bytes,
    generate_multitone_pcm,
    run_tier3,
)
from .tier4_soak import run_tier4_soak


def _parse_tier_list(tier_arg: str | None, profile: str) -> list[int]:
    if tier_arg:
        tiers: list[int] = []
        for tok in tier_arg.split(","):
            tok = tok.strip()
            if not tok:
                continue
            if ".." in tok:
                a, b = tok.split("..", 1)
                tiers.extend(range(int(a), int(b) + 1))
            elif "-" in tok:
                a, b = tok.split("-", 1)
                tiers.extend(range(int(a), int(b) + 1))
            else:
                tiers.append(int(tok))
        return sorted(set(t for t in tiers if 0 <= t <= 4))

    if profile == "quick":
        return [0, 1, 2, 3]
    if profile in ("soak-1h", "overnight"):
        return [0, 4]
    return [0]


def _cmd_run(args: argparse.Namespace) -> int:
    profile, cli = discover_dut(port=args.port, ms213x_bin=args.ms213x_bin)
    host = collect_host_info(profile.port)

    out_path = os.path.abspath(args.output)
    work_dir = os.path.abspath(args.work_dir) if args.work_dir else os.path.join(
        os.path.dirname(out_path), f"hwtest_work_{profile.port or 'dut'}"
    )
    os.makedirs(work_dir, exist_ok=True)

    display = create_display_driver(backend=args.display_backend, output=args.hdmi_out or "")
    tiers_to_run = _parse_tier_list(args.tier, args.profile)
    tiers_out: dict[str, Any] = {}

    if 0 in tiers_to_run:
        tiers_out["tier0_usb"] = run_tier0(
            profile=profile,
            cli=cli,
            work_dir=os.path.join(work_dir, "tier0"),
            audit_flash=args.audit_flash,
            test_cold_reset=args.test_cold_reset,
            cold_reset_cycles=args.cold_reset_cycles,
        )
        if args.test_cold_reset:
            # Cold reset re-enumerates USB; refresh video_devs/alsa_capture_dev in case
            # stale minors remained pinned by another consumer (e.g. OBS/PipeWire).
            profile, cli = discover_dut(
                port=profile.port or args.port,
                ms213x_bin=args.ms213x_bin,
            )

    if 1 in tiers_to_run:
        tiers_out["tier1_video"] = run_tier1(
            profile=profile,
            display=display,
            work_dir=os.path.join(work_dir, "tier1"),
            run_latency=args.latency,
            latency_duration_s=args.latency_duration,
        )

    if 2 in tiers_to_run:
        tiers_out["tier2_modes"] = run_tier2(
            profile=profile,
            cli=cli,
            display=display,
            loopout_vdev=args.loopout_vdev or "",
        )

    if 3 in tiers_to_run:
        tiers_out["tier3_audio"] = run_tier3(
            profile=profile,
            display=display,
            work_dir=os.path.join(work_dir, "tier3"),
            hdmi_alsa=args.hdmi_alsa or "",
            drift_s=args.drift_s,
        )

    if 4 in tiers_to_run:
        soak_dur = args.soak_duration
        if soak_dur is None:
            soak_dur = 28800.0 if args.profile == "overnight" else 3600.0
        tiers_out["tier4_soak"] = run_tier4_soak(
            profile=profile,
            cli=cli,
            display=display,
            work_dir=os.path.join(work_dir, "tier4"),
            duration_s=soak_dur,
        )

    report = build_report(
        dut=profile.to_report_dict(),
        host=host,
        tiers=tiers_out,
        profile_name=args.profile,
    )
    save_report_json(report, out_path)
    summary = report["summary"]
    print(
        f"ms213x-hwtest: {summary['overall']} "
        f"(pass={summary['pass']} fail={summary['fail']} warn={summary['warn']} skip={summary['skip']}) "
        f"-> {out_path}"
    )
    return 0 if summary["fail"] == 0 else 1


def _cmd_compare(args: argparse.Namespace) -> int:
    stock_rep = load_report_json(args.stock_json)
    open_rep = load_report_json(args.open_json)
    for label, rep in (("stock", stock_rep), ("open", open_rep)):
        errs = validate_report_schema(rep)
        if errs:
            print(f"error: invalid {label} report schema: {'; '.join(errs)}", file=sys.stderr)
            return 2

    html_doc = render_comparison_html(stock_rep, open_rep, title=args.title)
    out_path = os.path.abspath(args.output)
    parent = os.path.dirname(out_path)
    if parent:
        os.makedirs(parent, exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as fh:
        fh.write(html_doc)
    print(f"ms213x-hwtest: wrote comparison scorecard -> {out_path} ({len(html_doc)} bytes)")
    return 0


def _inject_synthetic_halo(rgb: bytes, spec: Any) -> bytes:
    buf = bytearray(rgb)
    r = spec.slanted_edge
    stride = spec.width * 3
    for y in range(r.y0, r.y1):
        dy = y - r.y0
        edge_x = int(r.x0 + (r.width / 2.0) + (dy - r.height / 2.0) / float(spec.slanted_slope_inv))
        # Dark undershoot 1-2 px left of edge, bright overshoot 1-2 px right of edge.
        for dx, val in ((-2, 10), (-1, 5), (1, 254), (2, 250)):
            px = edge_x + dx
            if r.x0 <= px < r.x1:
                idx = y * stride + px * 3
                buf[idx] = val
                buf[idx + 1] = val
                buf[idx + 2] = val
    return bytes(buf)


def _flip_rgb24_vertical(rgb: bytes, width: int, height: int) -> bytes:
    stride = width * 3
    rows = [rgb[y * stride : (y + 1) * stride] for y in range(height)]
    rows.reverse()
    return b"".join(rows)


def _swap_rgb24_bgr(rgb: bytes) -> bytes:
    out = bytearray(len(rgb))
    out[0::3] = rgb[2::3]
    out[1::3] = rgb[1::3]
    out[2::3] = rgb[0::3]
    return bytes(out)


def run_self_tests() -> tuple[int, int]:
    passed = 0
    failed = 0

    def test(name: str, fn: Any) -> None:
        nonlocal passed, failed
        try:
            fn()
            print(f"[PASS] {name}")
            passed += 1
        except Exception as exc:
            print(f"[FAIL] {name}: {exc}")
            traceback.print_exc(limit=3)
            failed += 1

    w, h = 640, 360
    chart_rgb, spec = generate_chart_rgb24(w, h)

    def t_chart_identity() -> None:
        rgb_py, spec_py = generate_chart_rgb24(w, h, force_pure_python=True)
        assert len(rgb_py) == w * h * 3
        assert spec_py == spec
        png_bytes = encode_png_rgb24(w, h, chart_rgb)
        assert png_bytes[:8] == b"\x89PNG\r\n\x1a\n"
        assert b"IHDR" in png_bytes and b"IEND" in png_bytes
        m = analyze_chart_rgb24(chart_rgb, spec, include_proof_strips=True)
        assert m["orientation"]["fiducials_detected"] is True
        assert m["flipped_v"] is False
        assert m["flipped_h"] is False
        assert m["bgr_swapped"] is False
        assert m["mean_de76"] == 0.0, f"expected 0.0, got {m['mean_de76']}"
        assert m["overshoot_pct"] == 0.0, f"expected 0.0, got {m['overshoot_pct']}"
        assert m["v1_mod"] == 100.0, f"expected 100.0, got {m['v1_mod']}"
        assert m["rg1_mod"] == 100.0, f"expected 100.0, got {m['rg1_mod']}"
        assert m["range_full_ok"] is True
        assert m["grayscale"]["monotonic"] is True
        assert m["proof_strips"]["text_1px"].startswith("data:image/png;base64,")
        st, _ = score_format_metrics("BGR3", m)
        assert st == STATUS_PASS

    test("chart_identity_and_png_encoding", t_chart_identity)

    def t_upside_down_rgb24() -> None:
        flipped = _flip_rgb24_vertical(chart_rgb, w, h)
        m = analyze_chart_rgb24(flipped, spec)
        assert m["orientation"]["fiducials_detected"] is True
        assert m["flipped_v"] is True, "failed to detect upside-down RGB24"
        assert m["flipped_h"] is False
        assert m["bgr_swapped"] is False
        assert m["mean_de76"] == 0.0
        st, detail = score_format_metrics("BGR3", m)
        assert st == STATUS_FAIL and "upside-down" in detail

    test("upside_down_rgb24_detection", t_upside_down_rgb24)

    def t_bgr_swap_and_halo() -> None:
        swapped = _swap_rgb24_bgr(chart_rgb)
        m_sw = analyze_chart_rgb24(swapped, spec)
        assert m_sw["bgr_swapped"] is True
        assert m_sw["flipped_v"] is False
        assert m_sw["mean_de76"] == 0.0
        st_sw, detail_sw = score_format_metrics("BGR3", m_sw)
        assert st_sw == STATUS_FAIL and "R<->B" in detail_sw

        halo_rgb = _inject_synthetic_halo(chart_rgb, spec)
        m_halo = analyze_chart_rgb24(halo_rgb, spec)
        assert m_halo["overshoot_pct"] > 15.0, f"expected >15%, got {m_halo['overshoot_pct']}"
        assert m_halo["undershoot_pct"] > 15.0, f"expected >15%, got {m_halo['undershoot_pct']}"
        st_h, _ = score_format_metrics("BGR3", m_halo)
        assert st_h == STATUS_FAIL

    test("bgr_swap_and_halo_overshoot_detection", t_bgr_swap_and_halo)

    def t_yuv_roundtrip() -> None:
        yuy2 = encode_rgb24_to_yuy2_bt709(chart_rgb, w, h)
        dec_yuy2 = decode_frame_to_rgb24(yuy2, "YUYV", w, h, matrix="bt709")
        m_yuy2 = analyze_chart_rgb24(dec_yuy2, spec)
        assert m_yuy2["mean_de76"] < 1.5, f"YUY2 dE76 too high: {m_yuy2['mean_de76']}"
        assert m_yuy2["overshoot_pct"] < 1.0

        nv12 = encode_rgb24_to_nv12_bt709(chart_rgb, w, h)
        dec_nv12 = decode_frame_to_rgb24(nv12, "NV12", w, h, matrix="bt709", force_pure_python=True)
        m_nv12 = analyze_chart_rgb24(dec_nv12, spec)
        assert m_nv12["mean_de76"] < 1.5, f"NV12 pure-Python dE76 too high: {m_nv12['mean_de76']}"

    test("yuy2_and_nv12_bt709_roundtrip", t_yuv_roundtrip)

    def t_latency_barcode() -> None:
        clean = generate_stamp_frame_rgb24(1234, 320, 180)
        top_id, bot_id = decode_stamp_frame_rgb24(clean, 320, 180)
        assert top_id == 1234 and bot_id == 1234
        torn = generate_stamp_frame_rgb24(1235, 320, 180, bottom_frame_id=1234)
        t2, b2 = decode_stamp_frame_rgb24(torn, 320, 180)
        assert t2 == 1235 and b2 == 1234
        lat_summary = analyze_latency_samples(
            [
                {"top_id": 10, "bot_id": 10, "latency_ms": 18.5},
                {"top_id": 11, "bot_id": 10, "latency_ms": 22.0},
                {"top_id": 13, "bot_id": 13, "latency_ms": 19.0},
            ]
        )
        assert lat_summary["torn_frames"] == 1
        assert lat_summary["skipped_frames"] == 1

    test("latency_barcode_and_tear_detection", t_latency_barcode)

    def t_audio_2ch_fft() -> None:
        pcm2 = generate_multitone_pcm(TONES_2CH, sample_rate=48000, duration_s=0.6, bit_depth=16)
        wav2 = encode_wav_bytes(pcm2, sample_rate=48000, bit_depth=16)
        sr, bd, chs = decode_wav_bytes(wav2)
        assert sr == 48000 and bd == 16 and len(chs) == 2
        res2 = analyze_2ch_pcm(chs, sr, bd)
        assert res2["status"] == STATUS_PASS, f"2ch FFT failed: {res2}"
        assert res2["min_snr_db"] > 85.0
        assert res2["crosstalk_db"]["worst"] < -90.0
        assert res2["max_freq_err_ppm"] < 50.0

    test("pure_python_fft_2ch_multitone", t_audio_2ch_fft)

    def t_audio_6ch_smpte_vs_cea861() -> None:
        pcm6 = generate_multitone_pcm(TONES_6CH, sample_rate=48000, duration_s=0.6, bit_depth=16)
        res_smpte = analyze_6ch_matrix(pcm6, sample_rate=48000)
        assert res_smpte["status"] == STATUS_PASS
        assert res_smpte["detected_order"] == "SMPTE_5_1"
        assert res_smpte["cea861_lfe_fc_swap"] is False
        assert res_smpte["worst_crosstalk_db"] < -85.0

        # Simulate stock S-series 0xF0BA=0x32 LFE <-> FC swap (slots 2 and 3 swapped).
        swapped6 = [pcm6[0], pcm6[1], pcm6[3], pcm6[2], pcm6[4], pcm6[5]]
        res_cea = analyze_6ch_matrix(swapped6, sample_rate=48000)
        assert res_cea["status"] == STATUS_FAIL
        assert res_cea["detected_order"] == "CEA861_SWAPPED"
        assert res_cea["cea861_lfe_fc_swap"] is True
        assert res_cea["slot_mapping"] == ["FL", "FR", "LFE", "FC", "BL", "BR"]

    test("pure_python_fft_6ch_smpte_vs_cea861", t_audio_6ch_smpte_vs_cea861)

    def t_stock_guards_and_spi_header() -> None:
        stock_v2 = DutProfile(port="1-1", family="v2", model="ms2130", fw_kind="stock", has_tx=False)
        open_v3 = DutProfile(
            port="1-2",
            family="v3",
            model="ms2131s",
            fw_kind="open",
            has_tx=True,
            supports_cold_reset=True,
        )
        for prof, allow in ((stock_v2, True), (open_v3, False)):
            try:
                validate_cold_reset_allowed(prof, allow)
                raise AssertionError("expected GuardViolationError")
            except GuardViolationError:
                pass
        validate_cold_reset_allowed(open_v3, True)

        for addr, ln in ((0xFB02, 1), (0xF800, 4)):
            try:
                validate_xdata_read(stock_v2, addr, ln)
                raise AssertionError(f"expected GuardViolationError for 0x{addr:04X} len={ln}")
            except GuardViolationError:
                pass
        validate_xdata_read(stock_v2, 0xF800, 1)
        validate_xdata_read(open_v3, 0xFB02, 1)

        hdr = bytearray(48)
        hdr[0:2] = b"\x3c\xc3"
        hdr[2:4] = (0x0120).to_bytes(2, "big")
        hdr[4:6] = (0x534D).to_bytes(2, "big")
        hdr[6:8] = (0x2131).to_bytes(2, "big")
        hdr[8] = 0x80
        hdr[12:16] = bytes([26, 11, 24, 0])
        hdr[16:21] = b"\x05Open"
        parsed = parse_spi_header(bytes(hdr))
        assert parsed["valid"] is True and parsed["magic_ok"] is True
        assert parsed["code_len_field"] == 0x0120
        assert parsed["vid"] == 0x534D and parsed["pid"] == 0x2131 and parsed["flags"] == 0x80
        exp_sum16 = (sum(hdr[0x02:0x0C]) + sum(hdr[0x10:0x30])) & 0xFFFF
        assert parsed["header_sum16"] == exp_sum16
        assert parse_spi_header(bytes(hdr[:47]))["valid"] is False

    test("stock_readonly_guards_and_spi_header", t_stock_guards_and_spi_header)

    def t_report_schema_and_html() -> None:
        halo_flipped = _flip_rgb24_vertical(_inject_synthetic_halo(chart_rgb, spec), w, h)
        m_stock = analyze_chart_rgb24(halo_flipped, spec, include_proof_strips=True)
        m_open = analyze_chart_rgb24(chart_rgb, spec, include_proof_strips=True)

        pcm6 = generate_multitone_pcm(TONES_6CH, sample_rate=48000, duration_s=0.5, bit_depth=16)
        aud_stock_6 = analyze_6ch_matrix([pcm6[0], pcm6[1], pcm6[3], pcm6[2], pcm6[4], pcm6[5]], 48000)
        aud_open_6 = analyze_6ch_matrix(pcm6, 48000)

        stock_rep = build_report(
            dut={"port": "8-1.1", "model": "ms2131s", "family": "v3", "fw_kind": "stock", "fw_version": "stock-2023", "usb_speed_mbps": 5000, "edid_sha256": "aaaa1111bbbb"},
            host={"kernel": "6.12", "gpu": "amdgpu", "usb_hc": "xhci_hcd"},
            tiers={
                "tier1_video": {
                    "checks": [make_check("video_rgb24", STATUS_FAIL, "upside-down vertical flip; halo")],
                    "formats": {"rgb24": m_stock},
                },
                "tier2_modes": {"checks": [], "relock_ms": {"p50": 820.0, "p95": 1150.0, "max": 1400.0}, "sd_mute_ok": True, "dmesg_usb_errors": 0},
                "tier3_audio": {
                    "checks": [make_check("audio_6ch_matrix", STATUS_FAIL, "CEA861_SWAPPED")],
                    "pcm_6ch": aud_stock_6,
                    "drift_ppm": -12.4,
                },
            },
            profile_name="quick",
        )
        open_rep = build_report(
            dut={"port": "8-1.1", "model": "ms2131s", "family": "v3", "fw_kind": "open", "fw_version": "0.1.0", "usb_speed_mbps": 5000, "edid_sha256": "cccc2222dddd"},
            host={"kernel": "6.12", "gpu": "amdgpu", "usb_hc": "xhci_hcd"},
            tiers={
                "tier1_video": {
                    "checks": [make_check("video_rgb24", STATUS_PASS, "dE76=0.00 overshoot=0.0%")],
                    "formats": {"rgb24": m_open},
                },
                "tier2_modes": {"checks": [], "relock_ms": {"p50": 610.0, "p95": 890.0, "max": 980.0}, "sd_mute_ok": True, "dmesg_usb_errors": 0},
                "tier3_audio": {
                    "checks": [make_check("audio_6ch_matrix", STATUS_PASS, "SMPTE_5_1")],
                    "pcm_6ch": aud_open_6,
                    "drift_ppm": 2.1,
                },
            },
            profile_name="quick",
        )

        assert validate_report_schema(stock_rep) == []
        assert validate_report_schema(open_rep) == []
        assert stock_rep["summary"]["overall"] == STATUS_FAIL
        assert open_rep["summary"]["overall"] == STATUS_PASS

        html_out = render_comparison_html(stock_rep, open_rep)
        assert "<!DOCTYPE html>" in html_out
        assert "<svg " in html_out
        assert "FLIP-V" in html_out
        assert "CEA861_SWAPPED" in html_out
        assert "SMPTE_5_1" in html_out
        assert "data:image/png;base64," in html_out
        assert "http://" not in html_out and "https://" not in html_out

    test("json_schema_and_offline_html_scorecard", t_report_schema_and_html)

    return passed, failed


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="ms213x-hwtest",
        description="Firmware-agnostic MS213x hardware test and validation suite.",
    )
    parser.add_argument("--version", action="version", version=f"%(prog)s {__version__}")
    sub = parser.add_subparsers(dest="command", required=True)

    p_run = sub.add_parser("run", help="Run hardware validation tiers against a connected MS213x.")
    p_run.add_argument("--port", default=None, help="USB physical port (e.g. 8-1.1).")
    p_run.add_argument("--tier", default=None, help="Tiers to run (e.g. 0, 0,1,2, 0..3).")
    p_run.add_argument(
        "--profile",
        choices=("quick", "soak-1h", "overnight"),
        default="quick",
        help="Preset test profile when --tier is omitted (default: quick).",
    )
    p_run.add_argument("--hdmi-out", default="", help="Local GPU HDMI output name or KMS connector ID.")
    p_run.add_argument(
        "--display-backend",
        choices=("auto", "sway", "xrandr", "kms", "manual"),
        default="auto",
        help="Display output backend (default: auto).",
    )
    p_run.add_argument("--hdmi-alsa", default="", help="GPU HDMI ALSA playback device (e.g. hw:0,9).")
    p_run.add_argument("--loopout-vdev", default="", help="Optional second capture /dev/videoX on HDMI TX loop-out.")
    p_run.add_argument("--test-cold-reset", action="store_true", help="Opt-in Mask ROM cold-reset test (open CAP2_COLD_RESET only).")
    p_run.add_argument("--cold-reset-cycles", type=int, default=5, help="Cold-reset cycle count (default: 5).")
    p_run.add_argument("--audit-flash", action="store_true", help="Include full read-only SPI flash SHA-256 readback.")
    p_run.add_argument("--latency", action="store_true", help="Run optical/barcode frame-stamp latency capture in Tier 1.")
    p_run.add_argument("--latency-duration", type=float, default=180.0, help="Latency capture window in seconds (default: 180).")
    p_run.add_argument("--drift-s", type=float, default=15.0, help="Audio clock drift measurement seconds (default: 15).")
    p_run.add_argument("--soak-duration", type=float, default=None, help="Override Tier 4 soak duration in seconds.")
    p_run.add_argument("--ms213x-bin", default="ms213xtool", help="Path to ms213xtool CLI binary (default: ms213xtool).")
    p_run.add_argument("--work-dir", default="", help="Scratch directory for intermediate files.")
    p_run.add_argument("-o", "--output", required=True, help="Output JSON report path.")
    p_run.set_defaults(func=_cmd_run)

    p_cmp = sub.add_parser("compare", help="Generate offline HTML A/B Stock-vs-Open scorecard.")
    p_cmp.add_argument("stock_json", help="Path to Stock firmware JSON report.")
    p_cmp.add_argument("open_json", help="Path to Open firmware JSON report.")
    p_cmp.add_argument("-o", "--output", required=True, help="Output self-contained HTML scorecard path.")
    p_cmp.add_argument(
        "--title",
        default="MS213x Hardware Validation Scorecard (Stock vs Open)",
        help="Scorecard HTML title.",
    )
    p_cmp.set_defaults(func=_cmd_compare)

    p_self = sub.add_parser("self-test", help="Run offline unit tests (zero hardware required).")
    p_self.set_defaults(func=lambda _a: 0 if run_self_tests()[1] == 0 else 1)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.command == "self-test":
        passed, failed = run_self_tests()
        print(f"self-test summary: {passed} passed, {failed} failed")
        return 0 if failed == 0 else 1
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
