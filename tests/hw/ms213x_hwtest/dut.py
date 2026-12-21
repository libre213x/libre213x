# SPDX-License-Identifier: GPL-2.0-only
"""Firmware-agnostic DUT discovery, sysfs walk, and strict read-only guard."""

from __future__ import annotations

from dataclasses import asdict, dataclass, field
import glob
import json
import os
import platform
import re
import shutil
import subprocess
import time
from typing import Any

MACROSILICON_VIDS = frozenset({0x534D, 0x345F})
TX_MODELS = frozenset({"ms2131", "ms2131s"})
V3_MODELS = frozenset({"ms2130s", "ms2131s"})

# Safe polling floors (ms) to avoid starving the 8051 main loop.
MIN_OPEN_POLL_MS = 100
MIN_STOCK_POLL_MS = 200

# Register regions with hardware hazards on specific chips/firmwares.
TX_MMIO_RANGES = ((0xFB00, 0xFBFF), (0xFD00, 0xFDFF))
V2_SINGLE_BYTE_START = 0xF800
V2_SINGLE_BYTE_END = 0xF83F


class GuardViolationError(RuntimeError):
    """Raised when an operation violates stock read-only or register safety rules."""


class Ms213xCliError(RuntimeError):
    """Raised when the ms213x CLI returns an error or malformed JSON."""


@dataclass
class UacAltSetting:
    alt: int
    channels: int
    bit_depth: int
    sample_rates: list[int] = field(default_factory=list)


@dataclass
class DutProfile:
    port: str
    usb_sysfs_path: str = ""
    vid: int = 0
    pid: int = 0
    serial: str = ""
    manufacturer: str = ""
    product: str = ""
    family: str = "unknown"
    model: str = "unknown"
    fw_kind: str = "stock"
    fw_version: str = ""
    fw_date: str = ""
    caps: int = 0
    caps2: int = 0
    supports_cold_reset: bool = False
    has_tx: bool = False
    has_rgb24: bool = False
    has_nv12: bool = False
    has_6ch_audio: bool = False
    uac_alts: list[dict[str, Any]] = field(default_factory=list)
    usb_speed_mbps: int = 0
    bmaxpacketsize0: int = 0
    hid_if: int = -1
    video_devices: list[str] = field(default_factory=list)
    primary_video_dev: str = ""
    alsa_cards: list[dict[str, Any]] = field(default_factory=list)
    alsa_capture_dev: str = ""
    pin_mux: int | None = None
    spim_cfg: int | None = None
    edid_gate: int | None = None
    edid_sha256: str = ""
    raw_info: dict[str, Any] = field(default_factory=dict)

    def to_report_dict(self) -> dict[str, Any]:
        data = asdict(self)
        data.pop("raw_info", None)
        data["vid_hex"] = f"0x{self.vid:04x}" if self.vid else ""
        data["pid_hex"] = f"0x{self.pid:04x}" if self.pid else ""
        return data

    def min_poll_ms(self) -> int:
        return MIN_OPEN_POLL_MS if self.fw_kind == "open" else MIN_STOCK_POLL_MS


def _read_text(path: str) -> str:
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as fh:
            return fh.read().strip()
    except OSError:
        return ""


def _parse_int(val: str, default: int = 0) -> int:
    if not val:
        return default
    try:
        return int(val, 0)
    except ValueError:
        return default


def _parse_hex_u16(val: str) -> int:
    if not val:
        return 0
    try:
        return int(val, 16)
    except ValueError:
        return 0


def parse_alsa_stream_file(text: str) -> list[UacAltSetting]:
    alts: list[UacAltSetting] = []
    cur: UacAltSetting | None = None
    in_capture = False

    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line.startswith("Capture:"):
            in_capture = True
            continue
        if line.startswith("Playback:"):
            in_capture = False
            continue
        if not in_capture:
            continue

        m_alt = re.match(r"Altset\s+(\d+)", line)
        if m_alt:
            cur = UacAltSetting(alt=int(m_alt.group(1)), channels=0, bit_depth=0)
            alts.append(cur)
            continue

        if cur is None:
            continue

        m_fmt = re.match(r"Format:\s*(\S+)", line)
        if m_fmt:
            fmt_s = m_fmt.group(1).upper()
            if "24" in fmt_s:
                cur.bit_depth = 24
            elif "16" in fmt_s:
                cur.bit_depth = 16
            elif "32" in fmt_s:
                cur.bit_depth = 32
            continue

        m_ch = re.match(r"Channels:\s*(\d+)", line)
        if m_ch:
            cur.channels = int(m_ch.group(1))
            continue

        m_rates = re.match(r"Rates:\s*(.+)", line)
        if m_rates:
            rates = []
            for tok in re.findall(r"\d+", m_rates.group(1)):
                r = int(tok)
                if r >= 8000:
                    rates.append(r)
            cur.sample_rates = sorted(set(rates))

    return alts


def _normalize_port(port: str) -> str:
    return port.strip()


def walk_sysfs_usb(port: str, sysfs_root: str = "/sys/bus/usb/devices") -> dict[str, Any]:
    info: dict[str, Any] = {
        "usb_sysfs_path": "",
        "vid": 0,
        "pid": 0,
        "speed_mbps": 0,
        "bmaxpacketsize0": 0,
        "manufacturer": "",
        "product": "",
        "serial": "",
        "hid_if": -1,
        "video_devices": [],
        "alsa_cards": [],
        "uac_alts": [],
        "power_control": "",
        "runtime_status": "",
    }
    dev_dir = os.path.join(sysfs_root, _normalize_port(port))
    if not os.path.isdir(dev_dir):
        return info

    info["usb_sysfs_path"] = os.path.realpath(dev_dir)
    info["vid"] = _parse_hex_u16(_read_text(os.path.join(dev_dir, "idVendor")))
    info["pid"] = _parse_hex_u16(_read_text(os.path.join(dev_dir, "idProduct")))
    speed_s = _read_text(os.path.join(dev_dir, "speed"))
    try:
        info["speed_mbps"] = int(float(speed_s)) if speed_s else 0
    except ValueError:
        info["speed_mbps"] = 0
    info["bmaxpacketsize0"] = _parse_int(_read_text(os.path.join(dev_dir, "bMaxPacketSize0")))
    info["manufacturer"] = _read_text(os.path.join(dev_dir, "manufacturer"))
    info["product"] = _read_text(os.path.join(dev_dir, "product"))
    info["serial"] = _read_text(os.path.join(dev_dir, "serial"))
    info["power_control"] = _read_text(os.path.join(dev_dir, "power", "control"))
    info["runtime_status"] = _read_text(os.path.join(dev_dir, "power", "runtime_status"))

    video_devs: list[str] = []
    alsa_cards: list[dict[str, Any]] = []
    seen_cards: set[int] = set()
    uac_alts: list[dict[str, Any]] = []

    for if_dir in sorted(glob.glob(os.path.join(dev_dir, f"{_normalize_port(port)}:*"))):
        if not os.path.isdir(if_dir):
            continue
        if_class = _parse_hex_u16(_read_text(os.path.join(if_dir, "bInterfaceClass")))
        if_num = _parse_int(_read_text(os.path.join(if_dir, "bInterfaceNumber")), -1)
        if if_class == 0x03 and info["hid_if"] < 0:
            info["hid_if"] = if_num

        v4l_dir = os.path.join(if_dir, "video4linux")
        if os.path.isdir(v4l_dir):
            for entry in sorted(os.listdir(v4l_dir)):
                if entry.startswith("video"):
                    idx_s = _read_text(os.path.join(v4l_dir, entry, "index"))
                    dev_node = f"/dev/{entry}"
                    # Keep video index 0 (capture) before metadata nodes.
                    if idx_s == "0":
                        video_devs.insert(0, dev_node)
                    else:
                        video_devs.append(dev_node)

        snd_dir = os.path.join(if_dir, "sound")
        if os.path.isdir(snd_dir):
            for entry in sorted(os.listdir(snd_dir)):
                m = re.match(r"card(\d+)$", entry)
                if not m:
                    continue
                card_num = int(m.group(1))
                if card_num in seen_cards:
                    continue
                seen_cards.add(card_num)
                card_id = _read_text(os.path.join(snd_dir, entry, "id"))
                alsa_cards.append(
                    {
                        "card": card_num,
                        "id": card_id,
                        "hw": f"hw:{card_num},0",
                    }
                )
                stream0 = _read_text(f"/proc/asound/card{card_num}/stream0")
                if stream0:
                    for alt in parse_alsa_stream_file(stream0):
                        uac_alts.append(asdict(alt))

    info["video_devices"] = list(dict.fromkeys(video_devs))
    info["alsa_cards"] = alsa_cards
    info["uac_alts"] = uac_alts
    return info


class Ms213xCli:
    """Guarded wrapper around the ms213xtool CLI enforcing read-only rules on stock FW."""

    def __init__(self, binary: str = "ms213xtool", port: str | None = None) -> None:
        self.binary = self._resolve_binary(binary)
        self.port = port

    @staticmethod
    def _resolve_binary(binary: str) -> str:
        found = shutil.which(binary)
        if found:
            return found
        # Also check workspace cargo build paths relative to this package.
        here = os.path.dirname(os.path.abspath(__file__))
        repo_root = os.path.abspath(os.path.join(here, "..", "..", ".."))
        for rel in (
            os.path.join("host", "target", "release", "ms213xtool"),
            os.path.join("host", "target", "debug", "ms213xtool"),
            os.path.join("build", "ms213xtool"),
            os.path.join("build", "host", "ms213xtool"),
        ):
            cand = os.path.join(repo_root, rel)
            if os.path.isfile(cand) and os.access(cand, os.X_OK):
                return cand
        return binary

    def _base_cmd(self, subcmd: str, extra: list[str] | None = None) -> list[str]:
        cmd = [self.binary, "--json", subcmd]
        if self.port:
            cmd.extend(["--port", self.port])
        if extra:
            cmd.extend(extra)
        return cmd

    def _run_json(self, cmd: list[str], timeout_s: float = 15.0) -> Any:
        try:
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=timeout_s,
                check=False,
            )
        except FileNotFoundError as exc:
            raise Ms213xCliError(f"ms213x binary not found: {self.binary}") from exc
        except subprocess.TimeoutExpired as exc:
            raise Ms213xCliError(f"ms213x command timed out: {' '.join(cmd)}") from exc

        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout).strip()
            raise Ms213xCliError(f"ms213x exited {proc.returncode}: {err}")
        out = proc.stdout.strip()
        if not out:
            return {}
        try:
            return json.loads(out)
        except json.JSONDecodeError as exc:
            raise Ms213xCliError(f"invalid JSON from ms213x: {exc}") from exc

    def list_devices(self) -> list[dict[str, Any]]:
        cmd = [self.binary, "--json", "list"]
        if self.port:
            cmd.extend(["--port", self.port])
        res = self._run_json(cmd, timeout_s=10.0)
        return res if isinstance(res, list) else []

    def info(self) -> dict[str, Any]:
        res = self._run_json(self._base_cmd("status"), timeout_s=10.0)
        if isinstance(res, dict):
            nested = res.get("info")
            return nested if isinstance(nested, dict) else res
        return {}

    def status(self, full: bool = False) -> dict[str, Any]:
        extra = ["--full"] if full else []
        res = self._run_json(self._base_cmd("status", extra), timeout_s=10.0)
        return res if isinstance(res, dict) else {}

    def edid_read(self, raw_out_path: str | None = None) -> dict[str, Any]:
        extra = ["read"]
        if raw_out_path:
            extra.append(raw_out_path)
        res = self._run_json(self._base_cmd("edid", extra), timeout_s=10.0)
        return res if isinstance(res, dict) else {}

    def read_xdata(
        self,
        profile: DutProfile,
        addr: int,
        length: int = 1,
    ) -> list[int]:
        validate_xdata_read(profile, addr, length)
        extra = ["read", "xdata", f"0x{addr:04x}", str(length)]
        res = self._run_json(self._base_cmd("reg", extra), timeout_s=10.0)
        raw_bytes = res.get("bytes", []) if isinstance(res, dict) else []
        return [int(b) & 0xFF for b in raw_bytes]

    def dump_flash_readonly(
        self,
        out_path: str,
        offset: int = 0,
        length: int | None = None,
        image_only: bool = False,
        timeout_s: float = 60.0,
    ) -> dict[str, Any]:
        extra = ["dump", out_path]
        if image_only:
            extra.append("--image-only")
        else:
            extra.extend(["--offset", f"0x{offset:x}"])
            if length is not None:
                extra.extend(["--len", f"0x{length:x}"])
        res = self._run_json(self._base_cmd("flash", extra), timeout_s=timeout_s)
        return res if isinstance(res, dict) else {}

    def cold_reset_dry_run(
        self,
        profile: DutProfile,
        allow_cold_reset: bool = False,
        timeout_s: float = 20.0,
    ) -> dict[str, Any]:
        """Opt-in Mask ROM cold-reset cycle via dry-run flash (zero flash writes).

        Refuses to run unless allow_cold_reset is True, firmware is open,
        and CAP2_COLD_RESET is advertised.
        """
        validate_cold_reset_allowed(profile, allow_cold_reset)
        extra = ["write", "--dry-run", "--reboot", "--timeout", "10"]
        res = self._run_json(self._base_cmd("flash", extra), timeout_s=timeout_s)
        return res if isinstance(res, dict) else {}

    def status_watch_process(
        self,
        profile: DutProfile,
        interval_ms: int,
    ) -> subprocess.Popen[str]:
        safe_ms = max(interval_ms, profile.min_poll_ms())
        cmd = self._base_cmd("status", ["--watch", str(safe_ms)])
        return subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )


def validate_xdata_read(profile: DutProfile, addr: int, length: int) -> None:
    if length < 1:
        raise GuardViolationError("read length must be >= 1")
    end = addr + length - 1
    if addr < 0x0100 or end > 0xFFFF:
        raise GuardViolationError(f"XDATA read out of range: 0x{addr:04X}..0x{end:04X}")

    # Never touch HDMI TX MMIO (0xFB00..0xFBFF, 0xFD00..0xFDFF) on non-TX chips.
    if not profile.has_tx:
        for start, stop in TX_MMIO_RANGES:
            if not (end < start or addr > stop):
                raise GuardViolationError(
                    f"blocked TX MMIO read 0x{addr:04X}..0x{end:04X} on non-TX chip {profile.model}"
                )

    # On V2 chips, 0xF800..0xF83F must only be accessed single-byte at a time.
    if (
        profile.family == "v2"
        and length > 1
        and not (end < V2_SINGLE_BYTE_START or addr > V2_SINGLE_BYTE_END)
    ):
        raise GuardViolationError(
            f"blocked multi-byte read ({length}B) in V2 0xF800..0xF83F at 0x{addr:04X}"
        )


def validate_cold_reset_allowed(profile: DutProfile, allow_cold_reset: bool) -> None:
    if not allow_cold_reset:
        raise GuardViolationError("cold-reset test requires explicit --test-cold-reset")
    if profile.fw_kind != "open":
        raise GuardViolationError("strict read-only guard: 0xFC cold-reset blocked on stock firmware")
    if not profile.supports_cold_reset:
        raise GuardViolationError("device does not advertise CAP2_COLD_RESET")


def profile_from_info_and_sysfs(
    port: str,
    info: dict[str, Any],
    sysfs_info: dict[str, Any],
) -> DutProfile:
    usb = info.get("usb") or {}
    family = str(info.get("family") or usb.get("family_guess") or "unknown").lower()
    model = str(info.get("model") or usb.get("model_guess") or "unknown").lower()

    open_cfg = info.get("open_cfg")
    open_cfg2 = info.get("open_cfg2")
    fw_kind = "open" if open_cfg is not None else "stock"

    fw_version = ""
    caps_raw = 0
    caps2_raw = 0
    supports_cold_reset = False

    if isinstance(open_cfg, dict):
        maj = open_cfg.get("fw_major", 0)
        min_v = open_cfg.get("fw_minor", 0)
        if isinstance(open_cfg2, dict) and "fw_patch" in open_cfg2:
            fw_version = f"{maj}.{min_v}.{open_cfg2['fw_patch']}"
        else:
            fw_version = f"{maj}.{min_v}"
        caps_obj = open_cfg.get("caps")
        if isinstance(caps_obj, dict):
            caps_raw = int(caps_obj.get("raw", 0))
        elif isinstance(caps_obj, int):
            caps_raw = caps_obj

    if isinstance(open_cfg2, dict):
        caps2_obj = open_cfg2.get("caps2")
        if isinstance(caps2_obj, dict):
            caps2_raw = int(caps2_obj.get("raw", 0))
            supports_cold_reset = bool(caps2_obj.get("cold_reset", False))
        elif isinstance(caps2_obj, int):
            caps2_raw = caps2_obj
            supports_cold_reset = bool(caps2_raw & 0x01)

    info_block = info.get("info_block") or {}
    fw_date = str(info_block.get("fw_build_date") or "")
    if not fw_version and fw_date:
        fw_version = f"stock-{fw_date}"

    has_tx = model in TX_MODELS
    has_rgb24 = family == "v3" or model in V3_MODELS
    has_nv12 = family == "v3" or model in V3_MODELS

    uac_alts = list(sysfs_info.get("uac_alts") or [])
    has_6ch = any(int(a.get("channels", 0)) >= 6 for a in uac_alts)

    video_devices = list(sysfs_info.get("video_devices") or [])
    alsa_cards = list(sysfs_info.get("alsa_cards") or [])
    alsa_cap = alsa_cards[0]["hw"] if alsa_cards else ""

    resolved_port = str(usb.get("usb_port") or port or "")

    return DutProfile(
        port=resolved_port,
        usb_sysfs_path=str(sysfs_info.get("usb_sysfs_path") or ""),
        vid=int(usb.get("vid") or sysfs_info.get("vid") or 0),
        pid=int(usb.get("pid") or sysfs_info.get("pid") or 0),
        serial=str(usb.get("serial") or sysfs_info.get("serial") or ""),
        manufacturer=str(usb.get("manufacturer") or sysfs_info.get("manufacturer") or ""),
        product=str(usb.get("product") or sysfs_info.get("product") or ""),
        family=family,
        model=model,
        fw_kind=fw_kind,
        fw_version=fw_version,
        fw_date=fw_date,
        caps=caps_raw,
        caps2=caps2_raw,
        supports_cold_reset=supports_cold_reset,
        has_tx=has_tx,
        has_rgb24=has_rgb24,
        has_nv12=has_nv12,
        has_6ch_audio=has_6ch,
        uac_alts=uac_alts,
        usb_speed_mbps=int(sysfs_info.get("speed_mbps") or 0),
        bmaxpacketsize0=int(sysfs_info.get("bmaxpacketsize0") or 0),
        hid_if=int(usb.get("interface_number", sysfs_info.get("hid_if", -1))),
        video_devices=video_devices,
        primary_video_dev=video_devices[0] if video_devices else "",
        alsa_cards=alsa_cards,
        alsa_capture_dev=alsa_cap,
        pin_mux=info.get("pin_mux"),
        spim_cfg=info.get("spim_cfg"),
        edid_gate=info.get("edid_gate"),
        raw_info=info,
    )


def discover_dut(
    port: str | None = None,
    ms213x_bin: str = "ms213xtool",
) -> tuple[DutProfile, Ms213xCli]:
    cli = Ms213xCli(binary=ms213x_bin, port=port)
    resolved_port = port or ""

    if not resolved_port:
        devices = cli.list_devices()
        if not devices:
            raise Ms213xCliError("no MacroSilicon MS213x devices detected")
        if len(devices) > 1:
            ports = [str(d.get("usb_port") or d.get("path") or "?") for d in devices]
            raise Ms213xCliError(
                f"multiple MS213x devices found ({', '.join(ports)}); pass --port"
            )
        resolved_port = str(devices[0].get("usb_port") or "")
        if resolved_port:
            cli.port = resolved_port

    info = cli.info()
    usb = info.get("usb") or {}
    if not resolved_port:
        resolved_port = str(usb.get("usb_port") or "")
        if resolved_port:
            cli.port = resolved_port

    sysfs_info = walk_sysfs_usb(resolved_port) if resolved_port else {}
    profile = profile_from_info_and_sysfs(resolved_port, info, sysfs_info)
    return profile, cli


def collect_host_info(port: str = "") -> dict[str, Any]:
    host: dict[str, Any] = {
        "hostname": platform.node(),
        "kernel": platform.release(),
        "arch": platform.machine(),
        "python": platform.python_version(),
        "gpu": "unknown",
        "usb_hc": "unknown",
    }

    gpus: list[str] = []
    for card in sorted(glob.glob("/sys/class/drm/card[0-9]")):
        dev_link = os.path.join(card, "device")
        uevent = _read_text(os.path.join(dev_link, "uevent"))
        drv = ""
        pci_id = ""
        for line in uevent.splitlines():
            if line.startswith("DRIVER="):
                drv = line.split("=", 1)[1]
            elif line.startswith("PCI_ID="):
                pci_id = line.split("=", 1)[1]
        if drv or pci_id:
            gpus.append(f"{os.path.basename(card)}:{drv}({pci_id})")
    if gpus:
        host["gpu"] = ", ".join(gpus)

    if port:
        bus_num = port.split("-", 1)[0]
        usb_bus = f"/sys/bus/usb/devices/usb{bus_num}"
        if os.path.isdir(usb_bus):
            prod = _read_text(os.path.join(usb_bus, "product"))
            real = os.path.realpath(usb_bus)
            parent_uevent = _read_text(os.path.join(os.path.dirname(real), "uevent"))
            drv = ""
            for line in parent_uevent.splitlines():
                if line.startswith("DRIVER="):
                    drv = line.split("=", 1)[1]
            host["usb_hc"] = f"{drv} ({prod})" if prod else (drv or "unknown")

    return host


def wait_for_usb_port(port: str, timeout_s: float = 10.0) -> float | None:
    target = os.path.join("/sys/bus/usb/devices", _normalize_port(port))
    t0 = time.monotonic()
    while time.monotonic() - t0 < timeout_s:
        if os.path.isdir(target):
            return time.monotonic() - t0
        time.sleep(0.05)
    return None
