# SPDX-License-Identifier: GPL-2.0-only
"""Tier 0: Zero-HDMI single-cable USB, V4L2, HID, EDID, and flash integrity tests."""

from __future__ import annotations

from dataclasses import asdict
import hashlib
import json
import os
import re
import shutil
import subprocess
import threading
import time
from typing import Any

from . import STATUS_FAIL, STATUS_PASS, STATUS_SKIP, STATUS_WARN, make_check
from .dut import DutProfile, Ms213xCli, wait_for_usb_port, walk_sysfs_usb
from .v4l2 import V4L2Capture, capture_burst, enumerate_formats, open_close_storm

EXPECTED_FORMATS_V2 = frozenset({"YUYV", "MJPG"})
EXPECTED_FORMATS_V3 = frozenset({"YUYV", "NV12", "BGR3", "MJPG"})

SPI_HEADER_LEN = 64
SPI_CONT_HEADER_LEN = 0x30
SPI_MAGIC = b"\x3c\xc3"


def parse_spi_header(raw: bytes) -> dict[str, Any]:
    if len(raw) < SPI_CONT_HEADER_LEN:
        return {"valid": False, "error": f"header too short ({len(raw)} bytes)"}
    magic = raw[0:2]
    magic_ok = magic == SPI_MAGIC
    code_len_field = (raw[2] << 8) | raw[3]
    vid = (raw[4] << 8) | raw[5]
    pid = (raw[6] << 8) | raw[7]
    flags = raw[8]
    hdr_sum16 = (sum(raw[0x02:0x0C]) + sum(raw[0x10:0x30])) & 0xFFFF
    sha256_hdr = hashlib.sha256(raw[:SPI_CONT_HEADER_LEN]).hexdigest()
    return {
        "valid": magic_ok and code_len_field > 0,
        "magic_hex": magic.hex(),
        "magic_ok": magic_ok,
        "code_len_field": code_len_field,
        "vid": vid,
        "pid": pid,
        "flags": flags,
        "header_sum16": hdr_sum16,
        "header_sha256": sha256_hdr,
    }


def _parse_v4l2_compliance(text: str) -> dict[str, int]:
    res = {"total": 0, "succeeded": 0, "failed": 0, "warnings": 0}
    m = re.search(
        r"Total for .+:\s*(\d+),\s*Succeeded:\s*(\d+),\s*Failed:\s*(\d+),\s*Warnings:\s*(\d+)",
        text,
    )
    if m:
        res["total"] = int(m.group(1))
        res["succeeded"] = int(m.group(2))
        res["failed"] = int(m.group(3))
        res["warnings"] = int(m.group(4))
        return res
    m2 = re.search(
        r"Total:\s*(\d+),\s*Succeeded:\s*(\d+),\s*Failed:\s*(\d+),\s*Warnings:\s*(\d+)",
        text,
    )
    if m2:
        res["total"] = int(m2.group(1))
        res["succeeded"] = int(m2.group(2))
        res["failed"] = int(m2.group(3))
        res["warnings"] = int(m2.group(4))
    return res


def _run_v4l2_compliance(vdev: str) -> dict[str, Any]:
    if not shutil.which("v4l2-compliance"):
        return make_check("v4l2_compliance", STATUS_SKIP, "v4l2-compliance not in PATH")
    try:
        proc = subprocess.run(
            ["v4l2-compliance", "-d", vdev],
            capture_output=True,
            text=True,
            timeout=60.0,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return make_check("v4l2_compliance", STATUS_FAIL, "v4l2-compliance timed out")

    combined = proc.stdout + "\n" + proc.stderr
    counts = _parse_v4l2_compliance(combined)
    status = STATUS_PASS if (counts["failed"] == 0 and counts["total"] > 0) else STATUS_FAIL
    if counts["total"] == 0 and proc.returncode == 0:
        status = STATUS_WARN
    detail = (
        f"total={counts['total']} ok={counts['succeeded']} "
        f"fail={counts['failed']} warn={counts['warnings']}"
    )
    return make_check("v4l2_compliance", status, detail, counts)


def _run_descriptor_audit(
    profile: DutProfile,
    formats: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    checks: list[dict[str, Any]] = []

    speed = profile.usb_speed_mbps
    mps0 = profile.bmaxpacketsize0
    if speed >= 5000:
        spd_status = STATUS_PASS
        spd_detail = f"SuperSpeed {speed} Mbps (bMaxPacketSize0={mps0})"
    elif speed >= 480:
        spd_status = STATUS_WARN
        spd_detail = f"High-Speed USB2 {speed} Mbps (bMaxPacketSize0={mps0})"
    else:
        spd_status = STATUS_FAIL
        spd_detail = f"unexpected USB speed {speed} Mbps (bMaxPacketSize0={mps0})"
    checks.append(
        make_check(
            "usb_link_speed",
            spd_status,
            spd_detail,
            {"speed_mbps": speed, "bmaxpacketsize0": mps0},
        )
    )

    advertised = {f["fourcc"] for f in formats}
    malformed = [fc for fc in advertised if "?" in fc or len(fc) != 4]
    expected = EXPECTED_FORMATS_V3 if profile.family == "v3" else EXPECTED_FORMATS_V2
    missing = sorted(expected - advertised)
    if malformed:
        uvc_status = STATUS_FAIL
        uvc_detail = f"malformed GUID/fourcc: {malformed}"
    elif missing:
        uvc_status = STATUS_WARN if profile.family == "unknown" else STATUS_FAIL
        uvc_detail = f"missing expected formats {missing}; advertised={sorted(advertised)}"
    else:
        uvc_status = STATUS_PASS
        uvc_detail = f"advertised={sorted(advertised)}"
    checks.append(
        make_check(
            "uvc_descriptors",
            uvc_status,
            uvc_detail,
            {"advertised": sorted(advertised), "missing": missing, "malformed": malformed},
        )
    )

    alts = profile.uac_alts
    if alts:
        has_48k = any(48000 in (a.get("sample_rates") or []) for a in alts)
        uac_status = STATUS_PASS if has_48k else STATUS_WARN
        uac_detail = f"{len(alts)} capture alt(s), 6ch={profile.has_6ch_audio}"
    else:
        uac_status = STATUS_WARN
        uac_detail = "no ALSA stream0 capture alt settings found"
    checks.append(
        make_check(
            "uac_descriptors",
            uac_status,
            uac_detail,
            {"alts": alts, "has_6ch": profile.has_6ch_audio},
        )
    )

    hid_ok = profile.hid_if >= 0
    checks.append(
        make_check(
            "hid_interface",
            STATUS_PASS if hid_ok else STATUS_FAIL,
            f"HID interface={profile.hid_if}" if hid_ok else "HID interface not detected",
            {"hid_if": profile.hid_if},
        )
    )
    return checks


def _run_probe_commit_matrix(
    vdev: str,
    formats: list[dict[str, Any]],
    frames_per_mode: int = 10,
) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    mode_results: list[dict[str, Any]] = []
    total_zlen = 0
    total_err = 0
    total_bad_mjpeg = 0
    total_short = 0
    total_fail_modes = 0

    for fmt in formats:
        fc = fmt["fourcc"]
        for sz in fmt.get("sizes") or []:
            w = int(sz["width"])
            h = int(sz["height"])
            fps_list = sz.get("fps") or [30.0]
            # Test highest and 30fps (if distinct) to keep Tier 0 within 15-30s.
            chosen_fps = [fps_list[0]]
            for cand in fps_list[1:]:
                if abs(cand - 30.0) < 0.5 and abs(cand - chosen_fps[0]) > 1.0:
                    chosen_fps.append(cand)
                    break

            for fps in chosen_fps:
                stats, _ = capture_burst(
                    vdev,
                    w,
                    h,
                    fc,
                    fps=fps,
                    num_frames=frames_per_mode,
                    timeout_s=2.0,
                )
                d = asdict(stats)
                mode_results.append(d)
                total_zlen += stats.zero_byte_frames
                total_err += stats.error_flag_frames
                total_bad_mjpeg += stats.mjpeg_invalid_frames
                total_short += stats.short_frames
                if stats.valid_frames == 0 or stats.errors:
                    total_fail_modes += 1

    ok = (
        total_fail_modes == 0
        and total_zlen == 0
        and total_err == 0
        and total_bad_mjpeg == 0
        and total_short == 0
        and len(mode_results) > 0
    )
    status = STATUS_PASS if ok else STATUS_FAIL
    detail = (
        f"modes={len(mode_results)} fail_modes={total_fail_modes} "
        f"zero_byte={total_zlen} err_flag={total_err} "
        f"short={total_short} bad_mjpeg={total_bad_mjpeg}"
    )
    check = make_check(
        "v4l2_probe_commit",
        status,
        detail,
        {
            "modes_tested": len(mode_results),
            "fail_modes": total_fail_modes,
            "zero_byte_frames": total_zlen,
            "error_flag_frames": total_err,
            "short_frames": total_short,
            "mjpeg_invalid_frames": total_bad_mjpeg,
        },
    )
    return check, mode_results


def _run_hid_jitter_under_stream(
    profile: DutProfile,
    cli: Ms213xCli,
    vdev: str,
    duration_s: float = 10.0,
) -> dict[str, Any]:
    fps = 60.0 if profile.usb_speed_mbps >= 5000 else 30.0
    interval_ms = profile.min_poll_ms()

    stop_ev = threading.Event()
    vid_metrics = {"frames": 0, "seq_gaps": 0, "zero_byte": 0, "err_flag": 0, "error": ""}

    def video_worker() -> None:
        last_seq: int | None = None
        try:
            with V4L2Capture(vdev, 1920, 1080, "YUYV", fps=fps) as cap:
                while not stop_ev.is_set():
                    fr = cap.read_frame(timeout_s=1.0)
                    if fr is None:
                        continue
                    if fr.bytesused == 0:
                        vid_metrics["zero_byte"] += 1
                    if fr.flags & 0x40:
                        vid_metrics["err_flag"] += 1
                    if last_seq is not None and fr.sequence > last_seq + 1:
                        vid_metrics["seq_gaps"] += fr.sequence - last_seq - 1
                    last_seq = fr.sequence
                    vid_metrics["frames"] += 1
        except Exception as exc:
            vid_metrics["error"] = str(exc)

    th = threading.Thread(target=video_worker, daemon=True)
    th.start()
    time.sleep(0.5)

    rtts_ms: list[float] = []
    gaps_ms: list[float] = []
    polls_ok = 0
    polls_err = 0
    last_ts: float | None = None

    proc = cli.status_watch_process(profile, interval_ms)
    t_end = time.monotonic() + duration_s
    try:
        assert proc.stdout is not None
        while time.monotonic() < t_end:
            t_req = time.monotonic()
            line = proc.stdout.readline()
            t_done = time.monotonic()
            if not line:
                polls_err += 1
                break
            try:
                json.loads(line)
                polls_ok += 1
            except json.JSONDecodeError:
                polls_err += 1
                continue
            if last_ts is not None:
                gap = (t_done - last_ts) * 1000.0
                gaps_ms.append(gap)
                # Overhead beyond configured sleep interval estimates HID RTT.
                rtts_ms.append(max(0.0, gap - interval_ms))
            else:
                rtts_ms.append((t_done - t_req) * 1000.0)
            last_ts = t_done
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=3.0)
        except subprocess.TimeoutExpired:
            proc.kill()
        stop_ev.set()
        th.join(timeout=3.0)

    rtts_sorted = sorted(rtts_ms)
    p99_rtt = rtts_sorted[min(len(rtts_sorted) - 1, int(len(rtts_sorted) * 0.99))] if rtts_sorted else 0.0
    max_gap = max(gaps_ms) if gaps_ms else 0.0
    max_allowed_gap = max(250.0, interval_ms * 2.0)

    ok = (
        polls_ok > 0
        and polls_err == 0
        and p99_rtt < 25.0
        and max_gap < max_allowed_gap
        and vid_metrics["seq_gaps"] == 0
        and vid_metrics["zero_byte"] == 0
        and not vid_metrics["error"]
    )
    return make_check(
        "hid_jitter_under_stream",
        STATUS_PASS if ok else STATUS_FAIL,
        (
            f"polls_ok={polls_ok} err={polls_err} p99_rtt={p99_rtt:.2f}ms "
            f"max_gap={max_gap:.1f}ms vid_frames={vid_metrics['frames']} "
            f"seq_gaps={vid_metrics['seq_gaps']}"
        ),
        {
            "interval_ms": interval_ms,
            "polls_ok": polls_ok,
            "polls_err": polls_err,
            "p99_rtt_ms": round(p99_rtt, 2),
            "max_gap_ms": round(max_gap, 2),
            "video": vid_metrics,
        },
    )


def _run_edid_audit(
    profile: DutProfile,
    cli: Ms213xCli,
    work_dir: str,
) -> dict[str, Any]:
    edid_path = os.path.join(work_dir, "dut_edid.bin")
    try:
        edid_res = cli.edid_read(raw_out_path=edid_path)
    except Exception as exc:
        return make_check("edid_audit", STATUS_FAIL, f"ms213x edid failed: {exc}")

    if edid_res.get("status") != "found":
        reason = edid_res.get("reason", "unavailable")
        # Stock non-loop-out chips with closed EDID_GATE legitimately return unavailable.
        st = STATUS_SKIP if profile.fw_kind == "stock" and not profile.has_tx else STATUS_WARN
        return make_check("edid_audit", st, f"live EDID unavailable: {reason}", edid_res)

    edid_sha = ""
    if os.path.isfile(edid_path):
        with open(edid_path, "rb") as fh:
            raw_edid = fh.read()
        edid_sha = hashlib.sha256(raw_edid).hexdigest()
        profile.edid_sha256 = edid_sha

    summary = edid_res.get("summary") or {}
    checksums_ok = bool(summary.get("checksums_valid", False))

    edid_decode_failures = -1
    if shutil.which("edid-decode") and os.path.isfile(edid_path):
        proc = subprocess.run(
            ["edid-decode", "--check", edid_path],
            capture_output=True,
            text=True,
            timeout=10.0,
            check=False,
        )
        m = re.search(r"Failures:\s*(\d+)", proc.stdout + "\n" + proc.stderr)
        edid_decode_failures = int(m.group(1)) if m else (0 if proc.returncode == 0 else 1)

    ok = checksums_ok and (edid_decode_failures in (-1, 0))
    detail = (
        f"checksums_ok={checksums_ok} edid_decode_failures={edid_decode_failures} "
        f"sha256={edid_sha[:12]}"
    )
    return make_check(
        "edid_audit",
        STATUS_PASS if ok else STATUS_FAIL,
        detail,
        {
            "checksums_valid": checksums_ok,
            "edid_decode_failures": edid_decode_failures,
            "edid_sha256": edid_sha,
            "source": edid_res.get("source", ""),
        },
    )


def _run_spi_flash_audit(
    profile: DutProfile,
    cli: Ms213xCli,
    work_dir: str,
    audit_full_flash: bool = False,
) -> dict[str, Any]:
    # Respect PIN_MUX bit 4 and SPIM_CFG master enable guard before reading flash.
    if profile.pin_mux is not None and (profile.pin_mux & 0x10) == 0:
        return make_check(
            "spi_flash_header",
            STATUS_SKIP,
            f"PIN_MUX=0x{profile.pin_mux:02X} has SPI mux closed; skipping 0xF5 read",
        )

    hdr_path = os.path.join(work_dir, "spi_header_64b.bin")
    try:
        cli.dump_flash_readonly(hdr_path, offset=0, length=SPI_HEADER_LEN, timeout_s=20.0)
        with open(hdr_path, "rb") as fh:
            hdr_bytes = fh.read()
    except Exception as exc:
        return make_check("spi_flash_header", STATUS_FAIL, f"0xF5 header read failed: {exc}")

    parsed = parse_spi_header(hdr_bytes)
    metrics: dict[str, Any] = dict(parsed)

    if audit_full_flash and parsed.get("valid"):
        full_path = os.path.join(work_dir, "spi_full_audit.bin")
        try:
            cli.dump_flash_readonly(full_path, image_only=True, timeout_s=90.0)
            with open(full_path, "rb") as fh:
                full_bytes = fh.read()
            metrics["full_image_bytes"] = len(full_bytes)
            metrics["full_image_sha256"] = hashlib.sha256(full_bytes).hexdigest()
        except Exception as exc:
            return make_check(
                "spi_flash_header",
                STATUS_FAIL,
                f"full --audit-flash readback failed: {exc}",
                metrics,
            )

    status = STATUS_PASS if parsed.get("valid") else STATUS_FAIL
    detail = (
        f"magic={parsed.get('magic_hex')} code_len_field=0x{parsed.get('code_len_field', 0):04X} "
        f"hdr_sha={str(parsed.get('header_sha256', ''))[:12]}"
    )
    return make_check("spi_flash_header", status, detail, metrics)


def _run_cold_reset_cycles(
    profile: DutProfile,
    cli: Ms213xCli,
    work_dir: str,
    cycles: int = 5,
) -> dict[str, Any]:
    if profile.fw_kind != "open" or not profile.supports_cold_reset:
        return make_check(
            "cold_reset_cycles",
            STATUS_SKIP,
            "not advertised (requires open firmware with CAP2_COLD_RESET=1)",
        )

    cycle_logs: list[dict[str, Any]] = []
    all_ok = True
    for i in range(cycles):
        t0 = time.monotonic()
        try:
            cli.cold_reset_dry_run(profile, allow_cold_reset=True, timeout_s=20.0)
            reenum_s = wait_for_usb_port(profile.port, timeout_s=10.0)
            elapsed_s = round(time.monotonic() - t0, 3)
            if reenum_s is None:
                all_ok = False
                cycle_logs.append({"cycle": i + 1, "ok": False, "error": "port did not re-enumerate"})
                break
            info_after = cli.info()
            serial_after = str((info_after.get("usb") or {}).get("serial") or "")
            reg_ff11 = cli.read_xdata(profile, 0xFF11, 1)
            ff11_val = reg_ff11[0] if reg_ff11 else -1

            hdr_path = os.path.join(work_dir, f"cold_reset_hdr_{i}.bin")
            cli.dump_flash_readonly(hdr_path, offset=0, length=SPI_HEADER_LEN, timeout_s=15.0)
            with open(hdr_path, "rb") as fh:
                hdr_ok = parse_spi_header(fh.read()).get("valid", False)

            c_ok = (
                reenum_s < 3.0
                and (not profile.serial or serial_after == profile.serial)
                and ff11_val == 0x01
                and hdr_ok
            )
            if not c_ok:
                all_ok = False
            cycle_logs.append(
                {
                    "cycle": i + 1,
                    "ok": c_ok,
                    "reenum_s": round(reenum_s, 3),
                    "total_s": elapsed_s,
                    "serial_match": (not profile.serial or serial_after == profile.serial),
                    "reg_ff11": ff11_val,
                    "header_ok": hdr_ok,
                }
            )
        except Exception as exc:
            all_ok = False
            cycle_logs.append({"cycle": i + 1, "ok": False, "error": str(exc)})
            break

    return make_check(
        "cold_reset_cycles",
        STATUS_PASS if all_ok else STATUS_FAIL,
        f"completed {len(cycle_logs)}/{cycles} cold-reset cycles",
        {"cycles": cycle_logs},
    )


def run_tier0(
    profile: DutProfile,
    cli: Ms213xCli,
    work_dir: str,
    audit_flash: bool = False,
    test_cold_reset: bool = False,
    cold_reset_cycles: int = 5,
    hid_jitter_s: float = 10.0,
) -> dict[str, Any]:
    os.makedirs(work_dir, exist_ok=True)
    checks: list[dict[str, Any]] = []
    vdev = profile.primary_video_dev

    formats: list[dict[str, Any]] = []
    if vdev and os.path.exists(vdev):
        try:
            formats = enumerate_formats(vdev)
        except Exception as exc:
            checks.append(make_check("v4l2_enum_formats", STATUS_FAIL, str(exc)))
    else:
        checks.append(make_check("v4l2_device", STATUS_FAIL, f"no V4L2 video device for {profile.port}"))

    checks.extend(_run_descriptor_audit(profile, formats))

    mode_matrix: list[dict[str, Any]] = []
    storm_res: dict[str, Any] = {}

    if vdev and os.path.exists(vdev):
        checks.append(_run_v4l2_compliance(vdev))
        pc_check, mode_matrix = _run_probe_commit_matrix(vdev, formats, frames_per_mode=10)
        checks.append(pc_check)

        storm_res = open_close_storm(vdev, iterations=10)
        sysfs_now = walk_sysfs_usb(profile.port) if profile.port else {}
        storm_res["power_control"] = sysfs_now.get("power_control", "")
        storm_res["runtime_status"] = sysfs_now.get("runtime_status", "")
        storm_ok = (
            storm_res["failed"] == 0
            and storm_res["zero_byte_frames"] == 0
            and storm_res["error_flag_frames"] == 0
        )
        checks.append(
            make_check(
                "open_close_storm",
                STATUS_PASS if storm_ok else STATUS_FAIL,
                (
                    f"ok={storm_res['succeeded']}/{storm_res['iterations']} "
                    f"zlen={storm_res['zero_byte_frames']} err={storm_res['error_flag_frames']}"
                ),
                storm_res,
            )
        )

        checks.append(_run_hid_jitter_under_stream(profile, cli, vdev, duration_s=hid_jitter_s))

    checks.append(_run_edid_audit(profile, cli, work_dir))
    checks.append(_run_spi_flash_audit(profile, cli, work_dir, audit_full_flash=audit_flash))

    if test_cold_reset:
        checks.append(_run_cold_reset_cycles(profile, cli, work_dir, cycles=cold_reset_cycles))
    else:
        checks.append(
            make_check("cold_reset_cycles", STATUS_SKIP, "opt-in (--test-cold-reset not set)")
        )

    return {
        "checks": checks,
        "formats_advertised": formats,
        "probe_commit_modes": mode_matrix,
        "open_close_storm": storm_res,
    }
