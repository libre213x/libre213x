#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Static binary, .map, .mem, .asm, MSCF, EDID, and 3C C3 container verification."""

from __future__ import annotations

import argparse
import re
import shutil
import struct
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

sys.dont_write_bytecode = True
_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from mkimage import (  # noqa: E402
    EDID_HEADER,
    HEADER_LEN,
    MSCF_BLOB_LEN,
    MSCF_EDID_LEN,
    MSCF_MAGIC,
    MSCF_POLICY_OFFSET,
    MSCF_SCHEMA_VER,
    OSD_BYTE_LEN,
    OSD_LOGO_HEIGHT,
    OSD_LOGO_WIDTH,
    OSD_SLOT0_OFFSET,
    OSD_SLOT0_PADDED_END,
    OSD_SLOT1_OFFSET,
    TRAILER_LEN,
    V2_MAX_CODE_LEN,
    V3_BANK0_MIRROR_DST,
    V3_BANKED_CODE_LEN,
    V3_COMMON_MIRROR_SRC,
    V3_HOME_END,
    V3_MIRROR_LEN,
    V3_TRAILER_END,
    FwtoolError,
    compute_header_sum,
    crc16_ccitt_false,
    find_mscf_magic_positions,
    parse_map_areas,
    parse_map_symbols,
    roundtrip_verify,
    sha256_hex,
    sum16,
)

# MCS-51 instruction byte length table for opcodes 0x00..=0xFF.
INSN_LEN: tuple[int, ...] = (
    1, 2, 3, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    3, 2, 3, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    3, 2, 1, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    3, 2, 1, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 3, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 3, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 3, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 1, 2, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 1, 1, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    3, 2, 2, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 1, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
    2, 2, 2, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 1, 1, 3, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2,
    1, 2, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 2, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
)

FORBIDDEN_SYMBOLS: tuple[str, ...] = (
    "crtpagesfr",
    "crtxinit",
    "crtxclear",
    "crtxstack",
    "crtbank",
    "__XPAGE",
    "_gptrget",
    "_gptrgetc",
    "_gptrput",
    "sdcc_atomic_exchange",
)

FORBIDDEN_USB_ISR_NVS_CALLS: tuple[str, ...] = (
    "_spi_erase_4k_only",
    "_nvs_do_save",
    "_nvs_do_reset",
    "_nvs_boot_load",
    "_nvs_poll",
)

FORBIDDEN_CFG_HID_SPI_CALLS: tuple[str, ...] = (
    "_spi_write_cur",
    "_spi_erase_sector_cur",
    "_spi_erase_4k_only",
    "_spi_erase_fw_region",
    "_spi_read_cur",
    "_spi_flash_size_bytes",
    "_nvs_do_save",
    "_nvs_do_reset",
    "_nvs_boot_load",
    "_nvs_poll",
)

ISR_BASE_MODULES: frozenset[str] = frozenset((
    "irq",
    "sfr_win",
    "spi",
    "dwc3",
    "usb",
    "usb_desc",
    "cfg_blob",
    "cfg",
    "hid",
    "uvc",
    "uac",
))
ISR_V3_EXTRA_MODULES: frozenset[str] = frozenset(("testgen_isr", "testgen_isr_asm"))

# Audited EA=0 / boot / teardown / SPI-mutex boundary primitives where main-loop
# traversal stops instead of descending into internal ISR-module helpers.
# Non-reentrant helpers such as _cfg_init, _tx_cap_pat_xlat, _uvc_want_stream,
# and all reg_ops functions must NEVER be added here.
MAIN_ISR_BOUNDARY_CALLS: frozenset[str] = frozenset((
    "_cfg_reload_defaults",
    "_cfg_reset_ram_live",
    "_cfg_tx_ctrl_load_defaults",
    "_cfg_mixer_load_defaults",
    "_dwc3_init",
    "_dwc3_disconnect",
    "_dwc3_read32",
    "_dwc3_write32",
    "_dwc3_dctl_clr",
    "_dwc3_disable_all_eps",
    "_dwc3_audio_in_disable",
    "_dwc3_video_in_disable",
    "_dwc3_hid_in_disable",
    "_dwc3_audio_in_start",
    "_dwc3_audio_in_enable",
    "_hid_init",
    "_hid_reset_xfer",
    "_testgen_isr_reset",
    "_uac_on_reset",
    "_uvc_init",
    "_uvc_on_reset",
    "_vs_load_defaults",
    "_uvc_stream_start",
    "_uvc_stream_stop_ep7",
    "_uvc_stream_arm_hw",
    "_spi_init",
    "_spi_ensure_ready",
    "_spi_set_addr24",
    "_spi_xfer_byte",
    "_spi_cmd_addr",
    "_spi_erase_cmd_wait",
    "_spi_read_cur",
    "_spi_write_cur",
    "_spi_erase_fw_region",
    "_spi_flash_size_bytes",
))

BANKED_BRANCH_STOP_OPS: frozenset[str] = frozenset((
    "sjmp",
    "jc",
    "jnc",
    "jz",
    "jnz",
    "jb",
    "jnb",
    "jbc",
    "cjne",
    "djnz",
    "ret",
    "reti",
))

EXPECTED_VECTORS: tuple[tuple[int, str], ...] = (
    (0x0003, "_usb_isr"),
    (0x000B, "_timer0_isr"),
    (0x0013, "_int1_isr"),
    (0x001B, "_fps_lock_irq"),
)

TARGET_MS2130 = 0x30
TARGET_MS2131 = 0x31
TARGET_MS2130S = 0x32
TARGET_MS2131S = 0x33
VALID_TARGETS = frozenset((TARGET_MS2130, TARGET_MS2131, TARGET_MS2130S, TARGET_MS2131S))

XU_GUID = b"MS213XCFGXU00001"
MAX_BSEG_BITS = 0x10
MAX_BSEG_BYTES = 2
MIN_FREE_STACK_BYTES = 80
EDID_BLOCK_SIZE = 128

REENTRANT_OPTS: tuple[str, ...] = (
    "--stack-auto",
    "--int-long-reent",
    "--float-reent",
    "--xstack",
)
REENTRANT_MAP_SYMS: tuple[str, ...] = ("_bp", "_spx")
RE_BP_REL = re.compile(r"\[\s*_bp\.rel\s*\]")
RE_IDENT_BP = re.compile(r"(?<![A-Za-z0-9_])_bp(?![A-Za-z0-9_])")
RE_SP_FRAME_OP = re.compile(
    r"(?<![A-Za-z0-9_])(?:(?:inc|dec)\s+sp|mov\s+a\s*,\s*sp|mov\s+sp\s*,\s*a|add\s+a\s*,\s*sp|xch\s+a\s*,\s*sp)(?![A-Za-z0-9_])",
    re.IGNORECASE,
)

MONTHS = (
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun",
    b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
)

SFR_FF_W_OPS = frozenset((0x75, 0xF5, 0xD0) + tuple(range(0x86, 0x90)))
SFR_FF_RW_OPS = frozenset((0x05, 0x15, 0x42, 0x43, 0x52, 0x53, 0x62, 0x63, 0xC5, 0xD5))
SFR_FF_R_OPS = frozenset((0x25, 0x35, 0x45, 0x55, 0x65, 0x95, 0xB5, 0xC0, 0xE5) + tuple(range(0xA6, 0xB0)))
IDENT_CHARS = frozenset("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_")
V2_COLD_RST_MIN = 0xFB00
V2_COLD_RST_ADDR = 0xFBE9
CODE_AREAS = frozenset(("CSEG", "HOME", "COLD_RST", "BANK0", "BANK1"))


@dataclass(frozen=True)
class MscfSummary:
    offset: int
    target_id: int
    cap_flags: int
    edid_addr: int
    crc16: int


@dataclass(frozen=True)
class EdidSummary:
    size_bytes: int
    extension_count: int
    checksums_valid: bool
    manufacturer: str
    monitor_name: str | None


@dataclass(frozen=True)
class EdidMatch:
    offset: int
    summary: EdidSummary
    raw: bytes


@dataclass(frozen=True)
class OsdSlotInfo:
    slot: int
    offset: int
    byte_len: int
    width: int
    height: int
    present: bool
    non_blank_pixels: int
    total_pixels: int
    sha256: str
    preceding_pad_clean: bool


@dataclass(frozen=True)
class ImageReport:
    file_size: int
    container_kind: str
    code_len_field: int
    code_offset: int
    code_len: int
    trailer_offset: int
    stored_header_sum: int
    computed_header_sum: int
    header_checksum_ok: bool
    stored_code_sum: int
    computed_code_sum: int
    code_checksum_ok: bool
    compile_date: str | None
    edids: list[EdidMatch]
    osd_slots: list[OsdSlotInfo]
    mscf_cap_osd: bool


def block_checksum_valid(block: bytes) -> bool:
    return len(block) == EDID_BLOCK_SIZE and (sum(block) & 0xFF) == 0


def _decode_pnp_id(b0: int, b1: int) -> str:
    raw = (b0 << 8) | b1
    chars = []
    for shift in (10, 5, 0):
        c = ((raw >> shift) & 0x1F) + 0x40
        chars.append(chr(c) if 0x41 <= c <= 0x5A else "?")
    return "".join(chars)


def parse_edid(data: bytes) -> EdidSummary:
    if len(data) < EDID_BLOCK_SIZE:
        raise FwtoolError("EDID buffer shorter than 128 bytes")
    if data[0:8] != EDID_HEADER:
        raise FwtoolError("missing 8-byte EDID header")
    base = data[0:EDID_BLOCK_SIZE]
    declared_ext = base[126]
    max_avail_ext = min((len(data) // EDID_BLOCK_SIZE) - 1, declared_ext)
    total_bytes = (1 + max_avail_ext) * EDID_BLOCK_SIZE

    checksums_valid = block_checksum_valid(base)
    for ext_idx in range(max_avail_ext):
        start = (1 + ext_idx) * EDID_BLOCK_SIZE
        if not block_checksum_valid(data[start : start + EDID_BLOCK_SIZE]):
            checksums_valid = False

    manufacturer = _decode_pnp_id(base[8], base[9])
    monitor_name: str | None = None
    for slot in range(4):
        off = 54 + slot * 18
        desc = base[off : off + 18]
        if desc[0] == 0 and desc[1] == 0 and desc[2] == 0 and desc[3] == 0xFC and monitor_name is None:
            text_bytes = desc[5:18]
            end = len(text_bytes)
            for idx, b in enumerate(text_bytes):
                if b in (0x0A, 0x00):
                    end = idx
                    break
            name = "".join(chr(b) if 0x20 <= b <= 0x7E else " " for b in text_bytes[:end]).strip()
            if name:
                monitor_name = name

    return EdidSummary(
        size_bytes=total_bytes,
        extension_count=declared_ext,
        checksums_valid=checksums_valid,
        manufacturer=manufacturer,
        monitor_name=monitor_name,
    )


def scan_edids(haystack: bytes) -> list[EdidMatch]:
    out: list[EdidMatch] = []
    if len(haystack) < EDID_BLOCK_SIZE:
        return out
    i = 0
    limit = len(haystack)
    while i + EDID_BLOCK_SIZE <= limit:
        if haystack[i : i + 8] == EDID_HEADER:
            base = haystack[i : i + EDID_BLOCK_SIZE]
            if block_checksum_valid(base):
                declared_ext = min(base[126], 3)
                valid_ext = 0
                for e in range(declared_ext):
                    s = i + (1 + e) * EDID_BLOCK_SIZE
                    if s + EDID_BLOCK_SIZE <= limit and block_checksum_valid(haystack[s : s + EDID_BLOCK_SIZE]):
                        valid_ext += 1
                    else:
                        break
                total_len = (1 + valid_ext) * EDID_BLOCK_SIZE
                raw = haystack[i : i + total_len]
                summary = parse_edid(raw)
                out.append(EdidMatch(offset=i, summary=summary, raw=raw))
                i += total_len
                continue
        i += 1
    return out


def scan_compile_date(code: bytes) -> tuple[int, str] | None:
    if len(code) < 12:
        return None
    for i in range(0, len(code) - 11):
        w = code[i : i + 12]
        if w[3] != 0x20 or w[6] != 0x20 or w[11] != 0:
            continue
        if w[0:3] not in MONTHS:
            continue
        if not (w[4] == 0x20 or (0x30 <= w[4] <= 0x39)) or not (0x30 <= w[5] <= 0x39):
            continue
        if w[7] not in (0x31, 0x32):
            continue
        if not all(0x30 <= b <= 0x39 for b in w[8:11]):
            continue
        return i, w[0:11].decode("ascii")
    return None


def _inspect_osd_slot(data: bytes, slot: int, offset: int, pad_start: int) -> OsdSlotInfo | None:
    if offset + OSD_BYTE_LEN > len(data):
        return None
    chunk = data[offset : offset + OSD_BYTE_LEN]
    if all(b == 0xFF for b in chunk):
        return None
    non_blank = 0
    for byte in chunk:
        if byte >> 4:
            non_blank += 1
        if byte & 0x0F:
            non_blank += 1
    preceding_pad_clean = (
        pad_start <= offset <= len(data)
        and all(b == 0xFF for b in data[pad_start:offset])
    )
    return OsdSlotInfo(
        slot=slot,
        offset=offset,
        byte_len=OSD_BYTE_LEN,
        width=OSD_LOGO_WIDTH,
        height=OSD_LOGO_HEIGHT,
        present=True,
        non_blank_pixels=non_blank,
        total_pixels=OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT,
        sha256=sha256_hex(chunk),
        preceding_pad_clean=preceding_pad_clean,
    )


def _resolve_code_len(field: int, computed_header_sum: int, data: bytes) -> int:
    candidates = (field + 0x10000, field) if field == 0x8000 else (field, field + 0x10000)

    for cand in candidates:
        end = HEADER_LEN + cand
        if end + TRAILER_LEN <= len(data):
            stored_hdr, stored_code = struct.unpack_from(">HH", data, end)
            if stored_hdr == computed_header_sum and sum16(data[HEADER_LEN:end]) == stored_code:
                return cand

    for cand in candidates:
        end = HEADER_LEN + cand
        if end + TRAILER_LEN <= len(data):
            stored_code = struct.unpack_from(">H", data, end + 2)[0]
            if sum16(data[HEADER_LEN:end]) == stored_code:
                return cand

    for cand in candidates:
        end = HEADER_LEN + cand
        if end + TRAILER_LEN == len(data):
            return cand

    for cand in candidates:
        end = HEADER_LEN + cand
        if end + TRAILER_LEN <= len(data):
            return cand

    raise FwtoolError(f"invalid container layout: len_field=0x{field:04X}, file_size={len(data)}")


def parse_image(data: bytes) -> ImageReport:
    if len(data) < HEADER_LEN + TRAILER_LEN:
        raise FwtoolError(f"image too short: {len(data)} B < {HEADER_LEN + TRAILER_LEN} B")
    if data[0:2] != b"\x3C\xC3":
        raise FwtoolError(f"unknown container magic {data[0]:02X} {data[1]:02X}")

    hdr = data[0:HEADER_LEN]
    code_len_field = struct.unpack_from(">H", hdr, 2)[0]
    computed_header_sum = compute_header_sum(hdr, True)
    code_len = _resolve_code_len(code_len_field, computed_header_sum, data)
    trailer_offset = HEADER_LEN + code_len
    code = data[HEADER_LEN:trailer_offset]
    stored_header_sum, stored_code_sum = struct.unpack_from(">HH", data, trailer_offset)
    computed_code_sum = sum16(code)

    is_banked_v3 = code_len == V3_BANKED_CODE_LEN
    osd_slots: list[OsdSlotInfo] = []
    if is_banked_v3:
        s0 = _inspect_osd_slot(data, 0, OSD_SLOT0_OFFSET, V3_TRAILER_END)
        if s0 is not None:
            osd_slots.append(s0)
        s1 = _inspect_osd_slot(data, 1, OSD_SLOT1_OFFSET, OSD_SLOT0_OFFSET + OSD_BYTE_LEN)
        if s1 is not None:
            osd_slots.append(s1)

    if is_banked_v3:
        container_kind = "V3b (banked SPI flash + OSD)" if osd_slots else "V3 (banked SPI flash)"
    else:
        container_kind = "V2 (flat SPI flash)"

    cdate = scan_compile_date(code)
    compile_date = cdate[1] if cdate is not None else None
    edids = [
        EdidMatch(offset=HEADER_LEN + m.offset, summary=m.summary, raw=m.raw)
        for m in scan_edids(code)
    ]

    mscf_cap_osd = False
    mscf_pos = find_mscf_magic_positions(code)
    if len(mscf_pos) == 1 and mscf_pos[0] + MSCF_BLOB_LEN <= len(code):
        blob = code[mscf_pos[0] : mscf_pos[0] + MSCF_BLOB_LEN]
        if blob[4] == MSCF_SCHEMA_VER and blob[5] == MSCF_BLOB_LEN and blob[11] == MSCF_POLICY_OFFSET:
            mscf_cap_osd = (blob[7] & 0x40) != 0

    return ImageReport(
        file_size=len(data),
        container_kind=container_kind,
        code_len_field=code_len_field,
        code_offset=HEADER_LEN,
        code_len=code_len,
        trailer_offset=trailer_offset,
        stored_header_sum=stored_header_sum,
        computed_header_sum=computed_header_sum,
        header_checksum_ok=(stored_header_sum == computed_header_sum),
        stored_code_sum=stored_code_sum,
        computed_code_sum=computed_code_sum,
        code_checksum_ok=(stored_code_sum == computed_code_sum),
        compile_date=compile_date,
        edids=edids,
        osd_slots=osd_slots,
        mscf_cap_osd=mscf_cap_osd,
    )


def parse_mem_free_stack(mem_text: str) -> int | None:
    for line in mem_text.splitlines():
        if "Stack starts at:" in line and "with " in line and " bytes available" in line:
            after = line.split("with ", 1)[1]
            num_str = after.split(" bytes available", 1)[0].strip()
            if num_str.isdigit():
                return int(num_str)
    return None


def check_bseg(syms: dict[str, int], areas: dict[str, tuple[int, int]]) -> tuple[int, int]:
    l_bseg = syms.get("l_BSEG", areas.get("BSEG", (0, 0))[1])
    if l_bseg > MAX_BSEG_BITS:
        raise FwtoolError(
            f"l_BSEG 0x{l_bseg:X} ({l_bseg} bits) exceeds 0x{MAX_BSEG_BITS:X} (16-bit) limit"
        )
    l_bseg_bytes = syms.get("l_BSEG_BYTES", areas.get("BSEG_BYTES", (0, 0))[1])
    if l_bseg_bytes > MAX_BSEG_BYTES:
        raise FwtoolError(f"l_BSEG_BYTES {l_bseg_bytes} B exceeds {MAX_BSEG_BYTES} B limit")
    return l_bseg, l_bseg_bytes


def check_v2_cold_rst(
    syms: dict[str, int], areas: dict[str, tuple[int, int]]
) -> tuple[int, int, int]:
    if "COLD_RST" not in areas:
        raise FwtoolError("V2 COLD_RST area missing from .map")
    cold_start, cold_len = areas["COLD_RST"]
    if cold_len == 0:
        raise FwtoolError("V2 COLD_RST area is empty")
    cold_end = cold_start + cold_len
    if cold_start < V2_COLD_RST_MIN:
        raise FwtoolError(
            f"V2 COLD_RST at 0x{cold_start:04X} is below 0x{V2_COLD_RST_MIN:04X} "
            "(overlaps V2 Mask ROM)"
        )
    if cold_start != V2_COLD_RST_ADDR:
        raise FwtoolError(
            f"V2 COLD_RST at 0x{cold_start:04X}, expected pinned 0x{V2_COLD_RST_ADDR:04X}"
        )
    if cold_end > V2_MAX_CODE_LEN:
        raise FwtoolError(
            f"V2 COLD_RST end 0x{cold_end:04X} exceeds 0x{V2_MAX_CODE_LEN:04X} limit"
        )
    handoff = syms.get("_crt_cold_reset_handoff")
    if handoff is None:
        raise FwtoolError("V2 _crt_cold_reset_handoff symbol missing from .map")
    if handoff != cold_start:
        raise FwtoolError(
            f"V2 _crt_cold_reset_handoff at 0x{handoff:04X} != COLD_RST start 0x{cold_start:04X}"
        )

    body_end = 0
    for area_name in (
        "HOME", "GSINIT0", "GSINIT1", "GSINIT2", "GSINIT3", "GSINIT4", "GSINIT5",
        "GSINIT", "GSFINAL", "CSEG", "CONST", "XINIT",
    ):
        if area_name in areas:
            lo, ln = areas[area_name]
            if ln > 0:
                end = lo + ln
                if end > cold_start:
                    raise FwtoolError(
                        f"V2 area {area_name} end 0x{end:04X} overlaps COLD_RST at 0x{cold_start:04X}"
                    )
                if end > body_end:
                    body_end = end

    return cold_start, cold_end, cold_start - body_end


def check_mscf(code: bytes, bin_bytes: bytes, syms: dict[str, int], v3: bool) -> MscfSummary:
    if crc16_ccitt_false(b"123456789") != 0x29B1:
        raise FwtoolError("CRC-16/CCITT-FALSE self-test failed")

    for req in ("_ms_cfg_default", "_fallback_edid", "_cfg_hid_cmd"):
        if req not in syms:
            raise FwtoolError(f"required MSCF symbol '{req}' missing from .map")

    mscf_sym = syms["_ms_cfg_default"]
    edid_sym = syms["_fallback_edid"]
    limit = V3_HOME_END if v3 else len(code)
    if mscf_sym + MSCF_BLOB_LEN > limit:
        raise FwtoolError(
            f"_ms_cfg_default 0x{mscf_sym:04X}+{MSCF_BLOB_LEN} exceeds limit 0x{limit:04X}"
        )
    if edid_sym + MSCF_EDID_LEN > limit:
        raise FwtoolError(
            f"_fallback_edid 0x{edid_sym:04X}+{MSCF_EDID_LEN} exceeds limit 0x{limit:04X}"
        )

    matches: list[int] = []
    start = 0
    while True:
        pos = code.find(MSCF_MAGIC, start)
        if pos < 0:
            break
        matches.append(pos)
        start = pos + 1

    if v3 and mscf_sym + MSCF_BLOB_LEN > V3_COMMON_MIRROR_SRC:
        mirror_end = V3_BANK0_MIRROR_DST + V3_MIRROR_LEN
        non_mirror = [x for x in matches if not (V3_BANK0_MIRROR_DST <= x < mirror_end)]
        if non_mirror != [mscf_sym]:
            raise FwtoolError(f"unexpected MSCF matches (excluding B0 mirror): {non_mirror}")
    elif matches != [mscf_sym]:
        raise FwtoolError(f"MSCF must appear strictly once at 0x{mscf_sym:04X}, found {matches}")

    blob = code[mscf_sym : mscf_sym + MSCF_BLOB_LEN]
    if blob[0:4] != MSCF_MAGIC:
        raise FwtoolError("MSCF magic mismatch")
    if blob[4] != MSCF_SCHEMA_VER or blob[5] != MSCF_BLOB_LEN or blob[11] != MSCF_POLICY_OFFSET:
        raise FwtoolError(
            f"bad MSCF header: schema={blob[4]} len={blob[5]} policy_ofs={blob[11]}"
        )
    target_id = blob[6]
    cap_flags = blob[7]
    if target_id not in VALID_TARGETS:
        raise FwtoolError(f"invalid MSCF target_id 0x{target_id:02X}")
    if (cap_flags & 0x10) == 0:
        raise FwtoolError(f"missing MS_CAP_FLASH_SAVE (0x10) in cap_flags 0x{cap_flags:02X}")
    if not v3 and (cap_flags & 0x40):
        raise FwtoolError(f"MS_CAP_OSD set in flat V2 cap_flags 0x{cap_flags:02X}")

    has_xu_guid = XU_GUID in code
    if cap_flags & 0x08:
        if not has_xu_guid:
            raise FwtoolError("MS_CAP_UVC_XU set in cap_flags but XU GUID missing from CODE")
    elif has_xu_guid:
        raise FwtoolError("XU GUID present in CODE but MS_CAP_UVC_XU clear in cap_flags")

    edid_addr, edid_len = struct.unpack_from("<HH", blob, 12)
    if edid_addr != edid_sym or edid_len != MSCF_EDID_LEN:
        raise FwtoolError(
            f"MSCF edid pointer mismatch: addr=0x{edid_addr:04X}(sym=0x{edid_sym:04X}) len={edid_len}"
        )
    edid_bytes = code[edid_addr : edid_addr + MSCF_EDID_LEN]
    if edid_bytes[0:8] != EDID_HEADER:
        raise FwtoolError(f"bad EDID header at 0x{edid_addr:04X}")
    if not block_checksum_valid(edid_bytes[0:128]) or not block_checksum_valid(edid_bytes[128:256]):
        raise FwtoolError("fallback_edid block checksum invalid")

    stored_crc = struct.unpack_from("<H", blob, 46)[0]
    calc_crc = crc16_ccitt_false(blob[0:46])
    if stored_crc != calc_crc:
        raise FwtoolError(
            f"MSCF crc16 mismatch: stored=0x{stored_crc:04X} calc=0x{calc_crc:04X}"
        )

    payload_end = HEADER_LEN + len(code)
    if len(bin_bytes) < payload_end or bin_bytes[HEADER_LEN:payload_end] != code:
        raise FwtoolError("packed .bin code payload diverges from raw/code file")

    return MscfSummary(
        offset=mscf_sym,
        target_id=target_id,
        cap_flags=cap_flags,
        edid_addr=edid_addr,
        crc16=stored_crc,
    )


def _phys_of_a24(a24: int) -> int:
    if a24 < 0x10000:
        return a24
    if 0x18000 <= a24 < 0x20000:
        return 0x10000 + (a24 - 0x18000)
    raise FwtoolError(f"unexpected 24-bit code address 0x{a24:06X}")


def scan_instructions(
    code: bytes, areas: dict[str, tuple[int, int]], v3: bool
) -> tuple[list[tuple[int, int]], list[tuple[int, int]], list[tuple[int, int]]]:
    ranges: list[tuple[int, int]] = []
    if "HOME" in areas:
        h_start, h_len = areas["HOME"]
        h_end = h_start + h_len
        if h_start == 0:
            for lo, hi in ((0x0000, 0x0003), (0x0003, 0x0006), (0x000B, 0x000E), (0x0013, 0x0016)):
                if hi <= h_end:
                    ranges.append((lo, hi))
            if h_end > 0x001B:
                ranges.append((0x001B, h_end))
        elif h_len > 0:
            ranges.append((h_start, h_end))

    exec_areas = [
        "GSINIT0", "GSINIT1", "GSINIT2", "GSINIT3", "GSINIT4", "GSINIT5",
        "GSINIT", "GSFINAL", "CSEG", "COLD_RST",
    ]
    if v3:
        exec_areas.extend(("BANK0", "BANK1"))

    for area in exec_areas:
        if area in areas:
            start, length = areas[area]
            if length > 0:
                ranges.append((start, start + length))

    movx_ri: list[tuple[int, int]] = []
    sfr_ff_w: list[tuple[int, int]] = []
    sfr_ff_r: list[tuple[int, int]] = []

    code_len = len(code)
    for lo24, hi24 in ranges:
        p_lo = _phys_of_a24(lo24) if v3 else lo24
        p_hi = (_phys_of_a24(hi24 - 1) + 1) if v3 else hi24
        pc = p_lo
        while pc < p_hi and pc < code_len:
            op = code[pc]
            ln = INSN_LEN[op]
            a24 = lo24 + (pc - p_lo)
            if op in (0xE2, 0xE3, 0xF2, 0xF3):
                movx_ri.append((a24, op))
            if v3 and ln >= 2 and pc + ln <= code_len:
                b1 = code[pc + 1]
                b2 = code[pc + 2] if ln == 3 else None
                if op == 0x85:
                    if b1 == 0xFF:
                        sfr_ff_r.append((a24, op))
                    if b2 == 0xFF:
                        sfr_ff_w.append((a24, op))
                elif b1 == 0xFF:
                    if op in SFR_FF_W_OPS:
                        sfr_ff_w.append((a24, op))
                    elif op in SFR_FF_RW_OPS:
                        sfr_ff_r.append((a24, op))
                        sfr_ff_w.append((a24, op))
                    elif op in SFR_FF_R_OPS:
                        sfr_ff_r.append((a24, op))

            if op == 0x73 and pc >= p_lo + 12:
                # SDCC 4.6 --opt-code-size split lo/hi .db jump table immediately after:
                #   add a,#off_lo; movc a,@a+pc; mov dpl,a; <reload>;
                #   add a,#off_hi; movc a,@a+pc; mov dph,a; clr a; jmp @a+dptr
                if (
                    code[pc - 1] == 0xE4
                    and code[pc - 3] == 0xF5
                    and code[pc - 2] == 0x83
                    and code[pc - 4] == 0x83
                    and code[pc - 6] == 0x24
                ):
                    hi_start = (pc - 6) + 3 + code[pc - 5]
                    skipped = False
                    k_lo = max(p_lo, pc - 16)
                    for k in range(k_lo, pc - 10):
                        if (
                            code[k] == 0x24
                            and code[k + 2] == 0x83
                            and code[k + 3] == 0xF5
                            and code[k + 4] == 0x82
                        ):
                            lo_start = k + 3 + code[k + 1]
                            if lo_start == pc + 1 and hi_start > lo_start:
                                n_ent = hi_start - lo_start
                                tbl_end = hi_start + n_ent
                                if n_ent <= 128 and tbl_end <= p_hi:
                                    pc = tbl_end
                                    skipped = True
                                    break
                    if skipped:
                        continue
            pc += ln

    return movx_ri, sfr_ff_w, sfr_ff_r


def _parse_label_symbol(line: str) -> str | None:
    if line.endswith("::"):
        body = line[:-2]
    elif line.endswith(":"):
        body = line[:-1]
    else:
        return None
    if len(body) >= 2 and body.startswith("_") and all(ch in IDENT_CHARS for ch in body):
        return body
    return None


def _parse_call_target(line: str) -> str | None:
    parts = line.split()
    if len(parts) < 2 or parts[0].lower() not in ("lcall", "ljmp", "acall", "ajmp"):
        return None
    arg = parts[1]
    end = 0
    while end < len(arg) and arg[end] in IDENT_CHARS:
        end += 1
    sym = arg[:end]
    if len(sym) >= 2 and sym.startswith("_"):
        return sym
    return None


def _parse_banked_target_load(line: str) -> str | None:
    parts = line.split(None, 1)
    if len(parts) != 2 or parts[0].lower() != "mov":
        return None
    compact = "".join(parts[1].split())
    if not compact.lower().startswith("r0,#"):
        return None
    sym = compact[4:]
    if len(sym) >= 2 and sym.startswith("_") and all(ch in IDENT_CHARS for ch in sym):
        return sym
    return None


def _line_touches_r0(line: str) -> bool:
    n = len(line)
    i = 0
    while i < n:
        if line[i] in IDENT_CHARS:
            start = i
            while i < n and line[i] in IDENT_CHARS:
                i += 1
            if line[start:i].lower() in ("r0", "ar0"):
                return True
        else:
            i += 1
    return False


def check_isr_oseg_and_calls(
    build_dir: Path,
    v3: bool,
    syms: dict[str, int],
    asm_prefix: str | None,
) -> int:
    asm_files = sorted(
        p for p in build_dir.iterdir()
        if p.suffix == ".asm" and (asm_prefix is None or p.name.startswith(asm_prefix))
    )
    if not asm_files:
        raise FwtoolError(f"no .asm files found in {build_dir} for ISR/OSEG audit")

    asm_texts = [p.read_text(encoding="utf-8", errors="replace") for p in asm_files]

    oseg_syms: set[str] = set()
    fn_calls: dict[str, set[str]] = {}
    fn_oseg_refs: dict[str, set[str]] = {}
    fn_area: dict[str, str] = {}
    fn_module: dict[str, str] = {}

    for text in asm_texts:
        in_oseg = False
        cur_module: str | None = None
        cur_area: str | None = None
        cur_fn: str | None = None
        last_banked_sym: str | None = None
        for raw_line in text.splitlines():
            line = raw_line.split(";", 1)[0].strip()
            if not line:
                continue
            parts = line.split()
            directive = parts[0]
            if directive == ".module":
                if len(parts) >= 2:
                    cur_module = parts[1]
                last_banked_sym = None
                continue
            if directive == ".area":
                area_tok = parts[1] if len(parts) >= 2 else ""
                area_name = area_tok.split("(", 1)[0]
                in_oseg = area_name == "OSEG"
                cur_area = area_name if area_name in CODE_AREAS else None
                cur_fn = None
                last_banked_sym = None
                continue
            if in_oseg:
                lbl = _parse_label_symbol(line)
                if lbl is not None:
                    oseg_syms.add(lbl)
                continue
            if cur_area is None:
                continue
            lbl = _parse_label_symbol(line)
            if lbl is not None:
                fn_area[lbl] = cur_area
                if cur_module is not None:
                    fn_module[lbl] = cur_module
                fn_calls.setdefault(lbl, set())
                fn_oseg_refs.setdefault(lbl, set())
                cur_fn = lbl
                last_banked_sym = None
                continue
            if line.endswith(":"):
                last_banked_sym = None
                continue
            if cur_fn is not None:
                op = parts[0].lower()
                if op in ("lcall", "ljmp", "acall", "ajmp"):
                    callee = _parse_call_target(line)
                    if op in ("lcall", "ljmp") and callee == "__sdcc_banked_call":
                        target = last_banked_sym if last_banked_sym is not None else "__sdcc_banked_call"
                        fn_calls.setdefault(cur_fn, set()).add(target)
                    elif callee is not None:
                        fn_calls.setdefault(cur_fn, set()).add(callee)
                    last_banked_sym = None
                else:
                    banked_sym = _parse_banked_target_load(line)
                    if banked_sym is not None:
                        last_banked_sym = banked_sym
                    elif op in BANKED_BRANCH_STOP_OPS or _line_touches_r0(line):
                        last_banked_sym = None

    if oseg_syms:
        for text in asm_texts:
            in_code = False
            cur_fn = None
            for raw_line in text.splitlines():
                line = raw_line.split(";", 1)[0].strip()
                if not line:
                    continue
                parts = line.split()
                if parts[0] == ".area":
                    area_tok = parts[1] if len(parts) >= 2 else ""
                    area_name = area_tok.split("(", 1)[0]
                    in_code = area_name in CODE_AREAS
                    cur_fn = None
                    continue
                if not in_code:
                    continue
                lbl = _parse_label_symbol(line)
                if lbl is not None:
                    cur_fn = lbl
                    continue
                if cur_fn is None:
                    continue
                n = len(line)
                i = 0
                while i < n:
                    if line[i] in IDENT_CHARS:
                        start = i
                        while i < n and line[i] in IDENT_CHARS:
                            i += 1
                        if line[start] == "_" and i - start >= 2:
                            tok = line[start:i]
                            if tok in oseg_syms:
                                fn_oseg_refs.setdefault(cur_fn, set()).add(tok)
                    else:
                        i += 1

    for simple_isr in ("_timer0_isr", "_int1_isr", "_fps_lock_irq"):
        if simple_isr not in fn_calls:
            raise FwtoolError(f"ISR '{simple_isr}' not found in {build_dir}/*.asm")
        if fn_calls[simple_isr]:
            raise FwtoolError(
                f"ISR {simple_isr} must make 0 calls, found {sorted(fn_calls[simple_isr])}"
            )
        if fn_oseg_refs.get(simple_isr):
            raise FwtoolError(
                f"ISR {simple_isr} uses OSEG: {sorted(fn_oseg_refs[simple_isr])}"
            )
        if v3 and syms.get(simple_isr, 0xFFFF) >= 0x8000:
            raise FwtoolError(
                f"ISR {simple_isr} at 0x{syms.get(simple_isr, 0xFFFF):X} not in HOME"
            )

    allowed_isr_modules = ISR_BASE_MODULES | (ISR_V3_EXTRA_MODULES if v3 else frozenset())

    visited: set[str] = set()
    stack = ["_usb_isr"]
    while stack:
        fn_name = stack.pop()
        if fn_name in visited:
            continue
        visited.add(fn_name)
        if fn_name.startswith("__"):
            raise FwtoolError(f"SDCC runtime helper '{fn_name}' reachable from _usb_isr")
        if fn_name in FORBIDDEN_USB_ISR_NVS_CALLS:
            raise FwtoolError(f"forbidden NVS/4K flash function '{fn_name}' reachable from _usb_isr")
        mod = fn_module.get(fn_name)
        if mod is None or mod not in allowed_isr_modules:
            raise FwtoolError(
                f"non-ISR module function '{fn_name}' (module={mod or 'unknown'}) "
                "reachable from _usb_isr"
            )
        if fn_oseg_refs.get(fn_name):
            raise FwtoolError(
                f"OSEG symbol(s) {sorted(fn_oseg_refs[fn_name])} used by '{fn_name}' "
                "reachable from _usb_isr"
            )
        if v3:
            area = fn_area.get(fn_name)
            if area in ("BANK0", "BANK1"):
                raise FwtoolError(f"banked function '{fn_name}' ({area}) reachable from _usb_isr")
            if fn_name in syms and syms[fn_name] >= 0x8000:
                raise FwtoolError(
                    f"function '{fn_name}' at 0x{syms[fn_name]:X} reachable from _usb_isr is not in HOME"
                )
        for callee in sorted(fn_calls.get(fn_name, ())):
            if callee not in visited:
                stack.append(callee)

    if len(visited) < 20 or "_dma_read_xdata" not in visited or "_cfg_hid_cmd" not in visited:
        raise FwtoolError(f"_usb_isr call-graph parse incomplete: {len(visited)} fns")

    main_reach: set[str] = set()
    main_stack = ["_main"]
    while main_stack:
        fn_name = main_stack.pop()
        if fn_name in main_reach:
            continue
        main_reach.add(fn_name)
        if fn_name in MAIN_ISR_BOUNDARY_CALLS:
            continue
        for callee in sorted(fn_calls.get(fn_name, ())):
            if callee not in main_reach:
                main_stack.append(callee)

    if (
        "_main" not in fn_calls
        or "_main" not in main_reach
        or "_video_init" not in main_reach
        or "_hdmi_rx_poll" not in main_reach
    ):
        raise FwtoolError(f"_main call-graph parse incomplete: {len(main_reach)} fns")

    shared_non_boundary = sorted((visited & main_reach) - MAIN_ISR_BOUNDARY_CALLS)
    if shared_non_boundary:
        raise FwtoolError(
            "non-reentrant function(s) reachable from both _usb_isr and _main: "
            + ", ".join(shared_non_boundary)
        )

    cfg_visited: set[str] = set()
    cfg_stack = ["_cfg_hid_cmd"]
    while cfg_stack:
        fn_name = cfg_stack.pop()
        if fn_name in cfg_visited:
            continue
        cfg_visited.add(fn_name)
        if fn_name in FORBIDDEN_CFG_HID_SPI_CALLS:
            raise FwtoolError(
                f"forbidden SPI/NVS function '{fn_name}' reachable from _cfg_hid_cmd"
            )
        for callee in sorted(fn_calls.get(fn_name, ())):
            if callee not in cfg_visited:
                cfg_stack.append(callee)

    return len(visited)


def check_free_stack(
    syms: dict[str, int],
    mem_text: str | None = None,
    min_free_stack: int = MIN_FREE_STACK_BYTES,
) -> tuple[int, int]:
    if "__start__stack" not in syms:
        raise FwtoolError("__start__stack missing from .map")
    stack_start = syms["__start__stack"]
    free_stack = max(0, 0x100 - stack_start)
    if free_stack < min_free_stack:
        raise FwtoolError(
            f"free stack {free_stack} B (< {min_free_stack} B), __start__stack=0x{stack_start:02X}"
        )
    if mem_text is not None:
        mem_avail = parse_mem_free_stack(mem_text)
        if mem_avail is not None and mem_avail < min_free_stack:
            raise FwtoolError(
                f".mem reports only {mem_avail} B stack available (< {min_free_stack} B)"
            )
    return stack_start, free_stack


def check_no_reentrant(
    build_dir: Path,
    map_path: Path,
    map_text: str,
    syms: dict[str, int],
    asm_prefix: str | None,
) -> None:
    for sym in REENTRANT_MAP_SYMS:
        if sym in syms:
            raise FwtoolError(
                f"forbidden __reentrant software-stack symbol '{sym}' present in {map_path} "
                "(pass --allow-reentrant to override)"
            )
    if RE_BP_REL.search(map_text):
        raise FwtoolError(
            f"forbidden __reentrant runtime module '_bp.rel' linked in {map_path} "
            "(pass --allow-reentrant to override)"
        )

    listing_files = sorted(
        p for p in build_dir.iterdir()
        if p.suffix in (".asm", ".rst")
        and (asm_prefix is None or p.name.startswith(asm_prefix))
    )
    for path in listing_files:
        text = path.read_text(encoding="utf-8", errors="replace")
        cur_fn: str | None = None
        for lineno, raw_line in enumerate(text.splitlines(), start=1):
            if "Allocated to stack - _bp" in raw_line:
                raise FwtoolError(
                    f"forbidden __reentrant stack frame in {path.name}:{lineno} "
                    f"({cur_fn or 'module'}): {raw_line.strip()} "
                    "(pass --allow-reentrant to override)"
                )
            code_part = raw_line.split(";", 1)[0].strip()
            if not code_part:
                continue
            if ".optsdcc" in code_part:
                for opt in REENTRANT_OPTS:
                    if opt in code_part:
                        raise FwtoolError(
                            f"forbidden reentrant compiler option '{opt}' in {path.name}:{lineno} "
                            "(pass --allow-reentrant to override)"
                        )
            # In .rst files, the label/instruction follows the line number column after whitespace.
            lbl_tok = code_part.split()[-1] if path.suffix == ".rst" else code_part
            lbl = _parse_label_symbol(lbl_tok)
            if lbl is not None:
                cur_fn = lbl
            if RE_IDENT_BP.search(code_part):
                raise FwtoolError(
                    f"forbidden __reentrant / _bp frame reference in {path.name}:{lineno} "
                    f"({cur_fn or 'module'}): {code_part} "
                    "(pass --allow-reentrant to override)"
                )
            if RE_SP_FRAME_OP.search(code_part):
                raise FwtoolError(
                    f"forbidden __reentrant SP frame adjustment in {path.name}:{lineno} "
                    f"({cur_fn or 'module'}): {code_part} "
                    "(pass --allow-reentrant to override)"
                )


def run_edid_decode_bytes(edid_bytes: bytes, require_edid_decode: bool) -> str:
    edid_decode = shutil.which("edid-decode")
    if edid_decode is None:
        if require_edid_decode:
            raise FwtoolError("edid-decode binary not found in PATH")
        return "skipped"

    proc = subprocess.run(
        [edid_decode, "--check"],
        input=edid_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    ed_out = proc.stdout.decode("utf-8", errors="replace") + "\n" + proc.stderr.decode("utf-8", errors="replace")
    if proc.returncode != 0 or "EDID conformity: PASS" not in ed_out:
        raise FwtoolError(f"edid-decode --check failed (rc={proc.returncode}):\n{ed_out}")
    if "Warnings:" in ed_out or "Failures:" in ed_out:
        raise FwtoolError(f"edid-decode --check reported warnings/failures:\n{ed_out}")
    return "PASS"


def extract_single_edid(report: ImageReport, expected_edid: bytes) -> bytes:
    if len(report.edids) != 1:
        raise FwtoolError(f"expected exactly 1 extracted EDID, found {len(report.edids)}")
    edid_bytes = report.edids[0].raw
    if len(edid_bytes) != 256:
        raise FwtoolError(f"extracted EDID wrong size ({len(edid_bytes)} B)")
    if edid_bytes != expected_edid:
        raise FwtoolError("extracted EDID bytes differ from _fallback_edid in CODE")
    return edid_bytes


def check_proto_container(
    bin_bytes: bytes,
    expected_kind: str,
    expected_code_len: int,
    v3_expect: tuple[int, bool] | None,
) -> ImageReport:
    report = parse_image(bin_bytes)
    if report.container_kind != expected_kind:
        raise FwtoolError(f"unexpected container_kind: {report.container_kind} != {expected_kind}")
    if not report.header_checksum_ok:
        raise FwtoolError("header_checksum_ok is false")
    if not report.code_checksum_ok:
        raise FwtoolError("code_checksum_ok is false")
    if report.code_len != expected_code_len:
        raise FwtoolError(f"container code_len {report.code_len} != expected {expected_code_len}")
    if len(report.edids) != 1:
        raise FwtoolError(f"expected exactly 1 embedded EDID, found {len(report.edids)}")
    edid_sum = report.edids[0].summary
    if not edid_sum.checksums_valid:
        raise FwtoolError("embedded EDID checksums_valid is false")
    if edid_sum.size_bytes != 256:
        raise FwtoolError(f"unexpected embedded EDID size: {edid_sum.size_bytes}")

    if v3_expect is not None:
        expected_file_size, has_osd = v3_expect
        if report.file_size != expected_file_size:
            raise FwtoolError(
                f"unexpected V3 file_size: {report.file_size} != {expected_file_size}"
            )
        if report.code_len_field != 0x8000:
            raise FwtoolError(f"unexpected V3 code_len_field: 0x{report.code_len_field:04X}")
        if report.mscf_cap_osd != has_osd:
            raise FwtoolError(f"parse_image mscf.caps.osd={report.mscf_cap_osd} != {has_osd}")
        if has_osd:
            if len(report.osd_slots) != 1 or not report.osd_slots[0].present:
                raise FwtoolError("expected present osd_slots[0] in V3b report")
            s0 = report.osd_slots[0]
            if (
                s0.offset != OSD_SLOT0_OFFSET
                or s0.byte_len != OSD_BYTE_LEN
                or not s0.preceding_pad_clean
            ):
                raise FwtoolError(f"unexpected V3b osd_slots[0]: {s0}")
        elif report.osd_slots:
            raise FwtoolError("unexpected osd_slots in V3a report")
    return report


def run_v2(
    raw_path: Path,
    map_path: Path,
    mem_path: Path,
    v2_path: Path,
    asm_prefix: str | None,
    require_edid_decode: bool,
    allow_reentrant: bool = False,
    min_free_stack: int = MIN_FREE_STACK_BYTES,
) -> None:
    code = raw_path.read_bytes()
    v2_bytes = v2_path.read_bytes()
    map_text = map_path.read_text(encoding="utf-8", errors="replace")
    mem_text = mem_path.read_text(encoding="utf-8", errors="replace")

    syms = parse_map_symbols(map_text)
    areas = parse_map_areas(map_text)

    for sym in FORBIDDEN_SYMBOLS:
        if sym in map_text:
            raise FwtoolError(f"forbidden symbol/module '{sym}' present in {map_path}")
    for req in ("__mcs51_genXINIT", "__mcs51_genXRAMCLEAR"):
        if req not in syms:
            raise FwtoolError(f"required CRT symbol '{req}' missing from {map_path}")

    l_pseg = syms.get("l_PSEG", areas.get("PSEG", (0, 0))[1])
    if l_pseg != 0:
        raise FwtoolError(f"l_PSEG must be 0, got {l_pseg}")
    l_bseg, l_bseg_bytes = check_bseg(syms, areas)

    s_xseg = syms.get("s_XSEG", areas.get("XSEG", (0, 0))[0])
    l_xseg = syms.get("l_XSEG", areas.get("XSEG", (0, 0))[1])
    l_xiseg = syms.get("l_XISEG", areas.get("XISEG", (0, 0))[1])
    xram_end = s_xseg + l_xseg + l_xiseg
    if xram_end > 0x1F00:
        raise FwtoolError(f"XSEG+XISEG end 0x{xram_end:04X} exceeds 0x1F00 limit")

    stack_start, free_stack = check_free_stack(syms, mem_text, min_free_stack)

    code_len = len(code)
    if code_len == 0 or code_len > V2_MAX_CODE_LEN or code_len == 0x8000:
        raise FwtoolError(f"invalid code_len {code_len} (0x{code_len:04X})")
    cold_start, cold_end, cold_gap = check_v2_cold_rst(syms, areas)

    for vec, name in EXPECTED_VECTORS:
        if name not in syms:
            raise FwtoolError(f"ISR symbol '{name}' missing from {map_path}")
        sym_addr = syms[name]
        op = code[vec]
        tgt = (code[vec + 1] << 8) | code[vec + 2]
        if op != 0x02 or tgt != sym_addr:
            raise FwtoolError(
                f"vector 0x{vec:04X}: got {op:02X} {tgt:04X}, expected 02 {sym_addr:04X} ({name})"
            )

    movx_sites, _, _ = scan_instructions(code, areas, False)
    if movx_sites:
        fmt = ", ".join(f"0x{pc:04X}:0x{op:02X}" for pc, op in movx_sites)
        raise FwtoolError(f"MOVX @Ri instructions found in executable code: {fmt}")

    build_dir = raw_path.parent if str(raw_path.parent) else Path(".")
    if not allow_reentrant:
        check_no_reentrant(build_dir, map_path, map_text, syms, asm_prefix)
    usb_isr_reach = check_isr_oseg_and_calls(build_dir, False, syms, asm_prefix)
    mscf = check_mscf(code, v2_bytes, syms, False)
    roundtrip_verify(v2_bytes)
    proto_rep = check_proto_container(v2_bytes, "V2 (flat SPI flash)", code_len, None)
    edid_bytes = extract_single_edid(proto_rep, code[mscf.edid_addr : mscf.edid_addr + 256])
    edid_status = run_edid_decode_bytes(edid_bytes, require_edid_decode)
    edid_sum = proto_rep.edids[0].summary
    mon = edid_sum.monitor_name or "None"
    cdate = proto_rep.compile_date or "None"
    inspect_note = (
        f"v2_inspect=OK hsum=0x{proto_rep.stored_header_sum:04X} "
        f"csum=0x{proto_rep.stored_code_sum:04X} roundtrip=OK "
        f"edid={edid_sum.manufacturer}/{mon}(edid-decode={edid_status}) compile_date={cdate}"
    )

    print(
        f"PASS static checks: code={code_len}B (0x{code_len:04X}) "
        f"COLD_RST=0x{cold_start:04X}..0x{cold_end:04X}(gap={cold_gap}B) "
        f"XSEG={l_xseg}B XISEG={l_xiseg}B "
        f"XRAM_end=0x{xram_end:04X} PSEG={l_pseg}B BSEG={l_bseg}b({l_bseg_bytes}B) "
        f"stack_start=0x{stack_start:02X} free_stack={free_stack}B "
        f"movx_ri=0 isr_vecs=4/4 usb_isr_fns={usb_isr_reach}(oseg=0,lib=0) "
        f"mscf=0x{mscf.offset:04X}(tgt=0x{mscf.target_id:02X},cap=0x{mscf.cap_flags:02X},"
        f"edid=0x{mscf.edid_addr:04X},crc=0x{mscf.crc16:04X}) {inspect_note}"
    )


def run_v3(
    code_path: Path,
    map_path: Path,
    v3_path: Path,
    asm_prefix: str | None,
    require_edid_decode: bool,
    allow_reentrant: bool = False,
    min_free_stack: int = MIN_FREE_STACK_BYTES,
) -> None:
    code = code_path.read_bytes()
    v3_bytes = v3_path.read_bytes()
    map_text = map_path.read_text(encoding="utf-8", errors="replace")

    if len(code) != V3_BANKED_CODE_LEN:
        raise FwtoolError(f"V3 banked .code must be {V3_BANKED_CODE_LEN} B, got {len(code)}")
    if len(v3_bytes) not in (V3_TRAILER_END, OSD_SLOT0_PADDED_END):
        raise FwtoolError(
            f"V3 packed .bin must be {V3_TRAILER_END} B (V3a) or "
            f"{OSD_SLOT0_PADDED_END} B (V3b), got {len(v3_bytes)}"
        )

    syms = parse_map_symbols(map_text)
    areas = parse_map_areas(map_text)

    for sym in FORBIDDEN_SYMBOLS:
        if sym in map_text:
            raise FwtoolError(f"forbidden symbol/module '{sym}' present in {map_path}")

    for req in (
        "__sdcc_gsinit_startup",
        "__ms213xs_bank_init",
        "__mcs51_genXINIT",
        "__mcs51_genXRAMCLEAR",
        "__sdcc_banked_call",
        "__sdcc_banked_ret",
        "__bank_shadow",
        "sdcc_atomic_maybe_rollback",
    ):
        if req not in syms:
            raise FwtoolError(f"required banked CRT symbol '{req}' missing from {map_path}")

    if syms["__ms213xs_bank_init"] <= syms["__sdcc_gsinit_startup"]:
        raise FwtoolError(
            f"GSINIT0/GSINIT1 ordering error: __ms213xs_bank_init=0x{syms['__ms213xs_bank_init']:04X} "
            f"<= __sdcc_gsinit_startup=0x{syms['__sdcc_gsinit_startup']:04X}"
        )

    home_end = 0
    for area_name in (
        "HOME", "GSINIT0", "GSINIT1", "GSINIT2", "GSINIT3", "GSINIT4", "GSINIT5",
        "GSINIT", "GSFINAL", "CSEG", "CONST", "XINIT", "COLD_RST",
    ):
        if area_name in areas:
            lo, ln = areas[area_name]
            end = lo + ln
            if end > V3_COMMON_MIRROR_SRC:
                raise FwtoolError(
                    f"HOME-resident area {area_name} 0x{lo:X}+0x{ln:X} exceeds 0x{V3_COMMON_MIRROR_SRC:X}"
                )
            if end > home_end:
                home_end = end

    for sym_name in (
        "_main",
        "_usb_isr",
        "_timer0_isr",
        "_int1_isr",
        "_fps_lock_irq",
        "__sdcc_banked_call",
        "__sdcc_banked_ret",
        "sdcc_atomic_maybe_rollback",
    ):
        if sym_name not in syms:
            raise FwtoolError(f"missing symbol '{sym_name}' in {map_path}")
        addr = syms[sym_name]
        if addr >= 0x8000:
            raise FwtoolError(f"symbol '{sym_name}' at 0x{addr:X} is not in HOME (< 0x8000)")

    rst_tgt = (code[1] << 8) | code[2]
    if code[0] != 0x02 or rst_tgt != syms["__sdcc_gsinit_startup"]:
        raise FwtoolError(
            f"reset vector 0x0000: got {code[0]:02X} {rst_tgt:04X}, "
            f"expected 02 {syms['__sdcc_gsinit_startup']:04X}"
        )
    for vec, name in EXPECTED_VECTORS:
        op = code[vec]
        tgt = (code[vec + 1] << 8) | code[vec + 2]
        if op != 0x02 or tgt != syms[name]:
            raise FwtoolError(
                f"vector 0x{vec:04X}: got {op:02X} {tgt:04X}, expected 02 {syms[name]:04X} ({name})"
            )

    b0_lo, b0_len = areas.get("BANK0", (0, 0))
    b0c_lo, b0c_len = areas.get("BANK0_CONST", (0, 0))
    b0_end = max(b0_lo + b0_len, (b0c_lo + b0c_len) if b0c_len else 0)
    b1_lo, b1_len = areas.get("BANK1", (0, 0))
    b1c_lo, b1c_len = areas.get("BANK1_CONST", (0, 0))
    b1_end = max(b1_lo + b1_len, (b1c_lo + b1c_len) if b1c_len else 0)
    if b0_lo != 0x08000 or b0_len == 0 or b0_end > 0xFFD0:
        raise FwtoolError(f"BANK0 out of bounds [0x08000, 0x0FFD0): 0x{b0_lo:05X}..0x{b0_end:05X}")
    if b1_lo != 0x18000 or b1_len == 0 or b1_end > 0x20000:
        raise FwtoolError(f"BANK1 out of bounds [0x18000, 0x20000): 0x{b1_lo:05X}..0x{b1_end:05X}")
    if (
        code[V3_BANK0_MIRROR_DST : V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
        != code[V3_COMMON_MIRROR_SRC : V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]
    ):
        raise FwtoolError("B0:FFD0..FFFF mirror does not match C:7FD0..7FFF")

    l_pseg = syms.get("l_PSEG", areas.get("PSEG", (0, 0))[1])
    if l_pseg != 0:
        raise FwtoolError(f"l_PSEG must be 0, got {l_pseg}")
    l_bseg, l_bseg_bytes = check_bseg(syms, areas)

    s_xseg = syms.get("s_XSEG", areas.get("XSEG", (0, 0))[0])
    l_xseg = syms.get("l_XSEG", areas.get("XSEG", (0, 0))[1])
    l_xiseg = syms.get("l_XISEG", areas.get("XISEG", (0, 0))[1])
    xram_end = s_xseg + l_xseg + l_xiseg
    if xram_end > 0x1F00:
        raise FwtoolError(f"XSEG+XISEG end 0x{xram_end:04X} exceeds 0x1F00 limit")

    stack_start, free_stack = check_free_stack(syms, None, min_free_stack)

    movx_sites, sfr_ff_w, sfr_ff_r = scan_instructions(code, areas, True)
    if movx_sites:
        fmt = ", ".join(f"0x{pc:05X}:0x{op:02X}" for pc, op in movx_sites)
        raise FwtoolError(f"MOVX @Ri instructions found across banks: {fmt}")
    if sfr_ff_r:
        fmt = ", ".join(f"0x{pc:05X}:0x{op:02X}" for pc, op in sfr_ff_r)
        raise FwtoolError(f"reads of write-only SFR 0xFF found: {fmt}")
    if len(sfr_ff_w) != 4:
        fmt = ", ".join(f"0x{pc:05X}:0x{op:02X}" for pc, op in sfr_ff_w)
        raise FwtoolError(f"expected exactly 4 SFR 0xFF write sites (CRT), got {len(sfr_ff_w)}: {fmt}")

    build_dir = code_path.parent if str(code_path.parent) else Path(".")
    if not allow_reentrant:
        check_no_reentrant(build_dir, map_path, map_text, syms, asm_prefix)
    usb_isr_reach = check_isr_oseg_and_calls(build_dir, True, syms, asm_prefix)
    mscf = check_mscf(code, v3_bytes, syms, True)
    has_osd = (mscf.cap_flags & 0x40) != 0

    if has_osd:
        if len(v3_bytes) != OSD_SLOT0_PADDED_END:
            raise FwtoolError(
                f"MS_CAP_OSD requires {OSD_SLOT0_PADDED_END} B V3b container, got {len(v3_bytes)} B"
            )
        if any(b != 0xFF for b in v3_bytes[V3_TRAILER_END:OSD_SLOT0_OFFSET]):
            raise FwtoolError("V3b inter-section pad 0x18034..0x19FFF is not all 0xFF")
        if any(b != 0xFF for b in v3_bytes[OSD_SLOT0_OFFSET + OSD_BYTE_LEN : OSD_SLOT0_PADDED_END]):
            raise FwtoolError("V3b trailing page pad 0x1C71A..0x1C7FF is not all 0xFF")
        if all(b == 0xFF for b in v3_bytes[OSD_SLOT0_OFFSET : OSD_SLOT0_OFFSET + OSD_BYTE_LEN]):
            raise FwtoolError("V3b OSD slot 0 at 0x1A000..0x1C719 is blank 0xFF")
        expected_kind = "V3b (banked SPI flash + OSD)"
        expected_file_size = OSD_SLOT0_PADDED_END
    else:
        if len(v3_bytes) != V3_TRAILER_END:
            raise FwtoolError(
                f"non-OSD V3 build must be {V3_TRAILER_END} B V3a container, got {len(v3_bytes)} B"
            )
        expected_kind = "V3 (banked SPI flash)"
        expected_file_size = V3_TRAILER_END

    roundtrip_verify(v3_bytes)
    proto_rep = check_proto_container(
        v3_bytes, expected_kind, V3_BANKED_CODE_LEN, (expected_file_size, has_osd)
    )
    edid_bytes = extract_single_edid(proto_rep, code[mscf.edid_addr : mscf.edid_addr + 256])
    edid_status = run_edid_decode_bytes(edid_bytes, require_edid_decode)
    edid_sum = proto_rep.edids[0].summary
    mon = edid_sum.monitor_name or "None"
    cdate = proto_rep.compile_date or "None"
    v3_tag = "v3b_inspect=OK(116736B,osd_slot0=present)" if has_osd else "v3_inspect=OK"
    inspect_note = (
        f"{v3_tag} hsum=0x{proto_rep.stored_header_sum:04X} "
        f"csum=0x{proto_rep.stored_code_sum:04X} roundtrip=OK "
        f"edid={edid_sum.manufacturer}/{mon}(edid-decode={edid_status}) compile_date={cdate}"
    )

    cseg_len = areas.get("CSEG", (0, 0))[1]
    const_len = areas.get("CONST", (0, 0))[1]
    xinit_len = areas.get("XINIT", (0, 0))[1]
    print(
        f"PASS V3 static checks: HOME_end=0x{home_end:04X} "
        f"(CSEG={cseg_len}B CONST={const_len}B XINIT={xinit_len}B) "
        f"BANK0={b0_len}+{b0c_len}B(end=0x{b0_end:05X}) "
        f"BANK1={b1_len}+{b1c_len}B(end=0x{b1_end:05X}) "
        f"XRAM_end=0x{xram_end:04X}(XSEG={l_xseg}B,XISEG={l_xiseg}B) PSEG={l_pseg}B "
        f"BSEG={l_bseg}b({l_bseg_bytes}B) stack_start=0x{stack_start:02X} free_stack={free_stack}B "
        f"movx_ri=0 sfr_ff=(r:0,w:{len(sfr_ff_w)}) isr_vecs=4/4 "
        f"usb_isr_fns={usb_isr_reach}(HOME,oseg=0,lib=0) "
        f"mscf=0x{mscf.offset:04X}(tgt=0x{mscf.target_id:02X},cap=0x{mscf.cap_flags:02X},"
        f"edid=0x{mscf.edid_addr:04X},crc=0x{mscf.crc16:04X}) {inspect_note}"
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Run static binary, map, ISR/OSEG, MSCF, EDID, and 3C C3 container checks."
    )
    parser.add_argument("--v3", action="store_true", help="Verify banked V3/V3b build (CODE MAP BIN)")
    parser.add_argument("--asm-prefix", help="Optional filename prefix filtering .asm files")
    parser.add_argument(
        "--require-edid-decode",
        action="store_true",
        help="Fail if edid-decode is not found in PATH",
    )
    parser.add_argument(
        "--allow-reentrant",
        action="store_true",
        help="Allow __reentrant / _bp software-stack frames (forbidden by default)",
    )
    parser.add_argument(
        "--min-free-stack",
        type=int,
        default=MIN_FREE_STACK_BYTES,
        help=f"Minimum required free IDATA stack bytes (default: {MIN_FREE_STACK_BYTES})",
    )
    parser.add_argument("paths", nargs="+", type=Path, help="V2 [RAW MAP MEM BIN] or V3 [CODE MAP BIN]")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        if args.min_free_stack < 0 or args.min_free_stack > 256:
            raise FwtoolError(f"invalid --min-free-stack {args.min_free_stack} (expected 0..256)")
        if args.v3 and len(args.paths) == 3:
            run_v3(
                args.paths[0],
                args.paths[1],
                args.paths[2],
                args.asm_prefix,
                args.require_edid_decode,
                args.allow_reentrant,
                args.min_free_stack,
            )
            return 0
        if not args.v3 and len(args.paths) == 4:
            run_v2(
                args.paths[0],
                args.paths[1],
                args.paths[2],
                args.paths[3],
                args.asm_prefix,
                args.require_edid_decode,
                args.allow_reentrant,
                args.min_free_stack,
            )
            return 0
        raise FwtoolError(
            "usage: check_static.py [--asm-prefix PFX] RAW MAP MEM V2BIN | "
            "--v3 [--asm-prefix PFX] CODE MAP V3BIN"
        )
    except (FwtoolError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
