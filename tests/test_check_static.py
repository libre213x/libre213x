#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Unit and negative regression tests for tools/check_static.py."""

from __future__ import annotations

import json
import os
import shutil
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
_TOOLS_DIR = str(Path(__file__).resolve().parent.parent / "tools")
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

import check_static  # noqa: E402
import gen_fw_data  # noqa: E402
from mkimage import (  # noqa: E402
    EDID_HEADER,
    HEADER_LEN,
    MSCF_BLOB_LEN,
    MSCF_MAGIC,
    MSCF_POLICY_OFFSET,
    MSCF_SCHEMA_VER,
    FwtoolError,
    crc16_ccitt_false,
    parse_map_symbols,
)


class CheckStaticHardeningTests(unittest.TestCase):
    def setUp(self) -> None:
        base = Path(os.environ.get("MESON_BUILD_ROOT") or Path.cwd())
        self._tmp = base / f".check_static_test_{os.getpid()}_{self._testMethodName}"
        if self._tmp.exists():
            shutil.rmtree(self._tmp)
        self._tmp.mkdir(parents=True, exist_ok=True)

    def tearDown(self) -> None:
        if self._tmp.exists():
            shutil.rmtree(self._tmp)

    def test_free_stack_floor_80_bytes(self) -> None:
        ok_map = "     000000B0  __start__stack                     main\n"
        self.assertEqual(check_static.check_free_stack(parse_map_symbols(ok_map)), (0xB0, 80))

        # 79 B free stack must fail under the 80 B floor.
        low_79 = "     000000B1  __start__stack                     main\n"
        with self.assertRaisesRegex(FwtoolError, r"< 80 B"):
            check_static.check_free_stack(parse_map_symbols(low_79))

        # 55 B free stack (the LLM v1 crash case) must fail.
        low_55 = "     000000C9  __start__stack                     main\n"
        with self.assertRaisesRegex(FwtoolError, r"free stack 55 B \(< 80 B\)"):
            check_static.check_free_stack(parse_map_symbols(low_55))

        # .mem reporting < 80 B must also fail.
        mem_low = "Stack starts at: 0xB0 (sp set to 0xAF) with 79 bytes available.\n"
        with self.assertRaisesRegex(FwtoolError, r"79 B stack available \(< 80 B\)"):
            check_static.check_free_stack(parse_map_symbols(ok_map), mem_low)

        # Explicit --min-free-stack override still works when requested.
        self.assertEqual(
            check_static.check_free_stack(parse_map_symbols(low_55), None, 48),
            (0xC9, 55),
        )

    def test_clean_asm_and_map_pass_reentrant_check(self) -> None:
        map_path = self._tmp / "fw.map"
        map_text = (
            "     00000070  __start__stack                     main\n"
            "     00000080  _want_bp                           video_v3\n"
        )
        (self._tmp / "t__main.asm").write_text(
            "\t.optsdcc -mmcs51 --model-huge\n"
            "\t.area CSEG (CODE)\n"
            ";want_bp Allocated with name '_want_bp'\n"
            "_main:\n"
            "\tmov sp,#__start__stack - 1\n"
            "\tmov a, r7\n"
            "\tret\n",
            encoding="utf-8",
        )
        check_static.check_no_reentrant(
            self._tmp, map_path, map_text, parse_map_symbols(map_text), "t__"
        )

    def test_rejects_bp_symbol_and_module_in_map(self) -> None:
        map_path = self._tmp / "fw.map"
        bp_sym_map = "     00000008  _bp                                _bp\n"
        with self.assertRaisesRegex(FwtoolError, r"forbidden __reentrant.*'_bp'"):
            check_static.check_no_reentrant(
                self._tmp, map_path, bp_sym_map, parse_map_symbols(bp_sym_map), "t__"
            )

        bp_rel_map = "                                          [ _bp.rel ]\n"
        with self.assertRaisesRegex(FwtoolError, r"_bp\.rel"):
            check_static.check_no_reentrant(
                self._tmp, map_path, bp_rel_map, parse_map_symbols(bp_rel_map), "t__"
            )

    def test_rejects_reentrant_in_asm_and_rst(self) -> None:
        map_path = self._tmp / "fw.map"
        clean_map = "     00000070  __start__stack                     main\n"
        syms = parse_map_symbols(clean_map)

        cases = [
            ("t__bad_bp.asm", "_foo:\n\tpush\t_bp\n\tmov\t_bp,sp\n\tpop\t_bp\n\tret\n", r"_bp"),
            (
                "t__bad_rst.rst",
                "      0000AA C0 08            [24]  197 \tpush\t_bp\n",
                r"_bp",
            ),
            (
                "t__bad_alloc.asm",
                ";x             Allocated to stack - _bp +1 +1\n_foo:\n\tret\n",
                r"Allocated to stack - _bp",
            ),
            ("t__bad_sp.asm", "_foo:\n\tdec\tsp\n\tret\n", r"SP frame adjustment"),
            (
                "t__bad_opt.asm",
                "\t.optsdcc -mmcs51 --model-huge --stack-auto\n_foo:\n\tret\n",
                r"--stack-auto",
            ),
        ]
        for fname, content, pattern in cases:
            p = self._tmp / fname
            p.write_text(content, encoding="utf-8")
            try:
                with self.assertRaisesRegex(FwtoolError, pattern):
                    check_static.check_no_reentrant(self._tmp, map_path, clean_map, syms, "t__")
            finally:
                p.unlink()

    def test_cli_flags_default_forbid_reentrant_and_80b_stack(self) -> None:
        parser = check_static.build_parser()
        args_def = parser.parse_args(["--v3", "a.code", "a.map", "a.bin"])
        self.assertFalse(args_def.allow_reentrant)
        self.assertEqual(args_def.min_free_stack, 80)

        args_ov = parser.parse_args(
            ["--v3", "--allow-reentrant", "--min-free-stack", "64", "a.code", "a.map", "a.bin"]
        )
        self.assertTrue(args_ov.allow_reentrant)
        self.assertEqual(args_ov.min_free_stack, 64)

    def test_mscf_requires_flash_save_cap_flag(self) -> None:
        edid = bytearray(256)
        edid[0:8] = EDID_HEADER
        edid[126] = 1
        edid[127] = (256 - (sum(edid[0:127]) & 0xFF)) & 0xFF
        edid[128] = 0x02
        edid[129] = 0x03
        edid[255] = (256 - (sum(edid[128:255]) & 0xFF)) & 0xFF

        def make_code_and_bin(cap_flags: int) -> tuple[bytes, bytes, dict[str, int]]:
            code = bytearray(b"\x00" * 512)
            edid_addr = 0x0040
            mscf_addr = 0x0160
            code[edid_addr : edid_addr + 256] = edid
            blob = bytearray(MSCF_BLOB_LEN)
            blob[0:4] = MSCF_MAGIC
            blob[4] = MSCF_SCHEMA_VER
            blob[5] = MSCF_BLOB_LEN
            blob[6] = check_static.TARGET_MS2131
            blob[7] = cap_flags
            blob[11] = MSCF_POLICY_OFFSET
            blob[12] = edid_addr & 0xFF
            blob[13] = (edid_addr >> 8) & 0xFF
            blob[14] = 0x00
            blob[15] = 0x01
            crc = crc16_ccitt_false(blob[0:46])
            blob[46] = crc & 0xFF
            blob[47] = (crc >> 8) & 0xFF
            code[mscf_addr : mscf_addr + MSCF_BLOB_LEN] = blob
            bin_bytes = (b"\x00" * HEADER_LEN) + bytes(code)
            syms = {
                "_ms_cfg_default": mscf_addr,
                "_fallback_edid": edid_addr,
                "_cfg_hid_cmd": 0x0010,
            }
            return bytes(code), bin_bytes, syms

        code_ok, bin_ok, syms_ok = make_code_and_bin(0x91)
        summary = check_static.check_mscf(code_ok, bin_ok, syms_ok, False)
        self.assertEqual(summary.cap_flags, 0x91)

        code_bad, bin_bad, syms_bad = make_code_and_bin(0x81)
        with self.assertRaisesRegex(FwtoolError, r"MS_CAP_FLASH_SAVE"):
            check_static.check_mscf(code_bad, bin_bad, syms_bad, False)

    def test_v2_cold_rst_bounds_and_overlap(self) -> None:
        ok_syms = {"_crt_cold_reset_handoff": 0xFBE9}
        ok_areas = {
            "CSEG": (0x009F, 0xEDEF),
            "CONST": (0xEE8E, 0x0CCF),
            "XINIT": (0xFB5D, 0x0001),
            "COLD_RST": (0xFBE9, 0x0016),
        }
        self.assertEqual(check_static.check_v2_cold_rst(ok_syms, ok_areas), (0xFBE9, 0xFBFF, 139))

        low_areas = dict(ok_areas, COLD_RST=(0xDA77, 0x0016))
        with self.assertRaisesRegex(FwtoolError, r"below 0xFB00"):
            check_static.check_v2_cold_rst({"_crt_cold_reset_handoff": 0xDA77}, low_areas)

        unpinned_areas = dict(ok_areas, COLD_RST=(0xFB80, 0x0016))
        with self.assertRaisesRegex(FwtoolError, r"expected pinned 0xFBE9"):
            check_static.check_v2_cold_rst({"_crt_cold_reset_handoff": 0xFB80}, unpinned_areas)

        over_limit_areas = dict(ok_areas, COLD_RST=(0xFBE9, 0x0018))
        with self.assertRaisesRegex(FwtoolError, r"exceeds 0xFC00"):
            check_static.check_v2_cold_rst(ok_syms, over_limit_areas)

        overlap_areas = dict(ok_areas, XINIT=(0xFBE9, 0x0001))
        with self.assertRaisesRegex(FwtoolError, r"overlaps COLD_RST"):
            check_static.check_v2_cold_rst(ok_syms, overlap_areas)

    @staticmethod
    def _build_isr_fixture_asm(
        helper0_body: str = "\tret",
        extra: str = "",
        module: str = "irq",
        area: str = "CSEG",
    ) -> str:
        lines = [
            f"\t.module {module}",
            f"\t.area {area} (CODE)",
            "_timer0_isr:",
            "\treti",
            "_int1_isr:",
            "\treti",
            "_fps_lock_irq:",
            "\treti",
            "_usb_isr:",
            "\tlcall\t_dma_read_xdata",
            "\tlcall\t_cfg_hid_cmd",
        ]
        for idx in range(22):
            lines.append(f"\tlcall\t_helper_{idx}")
        lines.append("\treti")
        lines.append("_dma_read_xdata:\n\tret")
        lines.append(f"_helper_0:\n{helper0_body}")
        for idx in range(1, 22):
            lines.append(f"_helper_{idx}:\n\tret")
        if extra:
            lines.append(extra)
        return "\n".join(lines) + "\n"

    @staticmethod
    def _build_main_stub_asm(v3: bool = False, extra_main_body: str = "") -> str:
        if not v3:
            return (
                "\t.module main\n"
                "\t.area CSEG (CODE)\n"
                "_main:\n"
                "\tlcall\t_video_init\n"
                "\tlcall\t_hdmi_rx_poll\n"
                f"{extra_main_body}"
                "\tret\n"
                "_video_init:\n\tret\n"
                "_hdmi_rx_poll:\n\tret\n"
            )
        return (
            "\t.module main\n"
            "\t.area HOME (CODE)\n"
            "_main:\n"
            "\tmov\tr0,#_video_init\n"
            "\tmov\tr1,#(_video_init >> 8)\n"
            "\tmov\tr2,#(_video_init >> 16)\n"
            "\tlcall\t__sdcc_banked_call\n"
            "\tmov\tr0,#_hdmi_rx_poll\n"
            "\tmov\tr1,#(_hdmi_rx_poll >> 8)\n"
            "\tmov\tr2,#(_hdmi_rx_poll >> 16)\n"
            "\tlcall\t__sdcc_banked_call\n"
            f"{extra_main_body}"
            "\tret\n"
        )

    def test_isr_and_cfg_hid_cmd_reject_nvs_flash_write_reachability(self) -> None:
        (self._tmp / "t__main.asm").write_text(
            self._build_main_stub_asm(v3=False), encoding="utf-8"
        )
        base_asm = self._build_isr_fixture_asm()

        (self._tmp / "t__isr.asm").write_text(
            base_asm + "_cfg_hid_cmd:\n\tret\n", encoding="utf-8"
        )
        self.assertGreaterEqual(check_static.check_isr_oseg_and_calls(self._tmp, False, {}, "t__"), 20)

        for bad_sym in ("_nvs_do_save", "_nvs_do_reset", "_spi_erase_4k_only"):
            bad_usb = self._build_isr_fixture_asm(helper0_body=f"\tlcall\t{bad_sym}\n\tret")
            (self._tmp / "t__isr.asm").write_text(
                bad_usb + f"_cfg_hid_cmd:\n\tret\n{bad_sym}:\n\tret\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(FwtoolError, r"forbidden NVS/4K flash function"):
                check_static.check_isr_oseg_and_calls(self._tmp, False, {}, "t__")

        for bad_cfg_sym in (
            "_spi_write_cur",
            "_spi_erase_sector_cur",
            "_spi_erase_fw_region",
            "_spi_read_cur",
            "_spi_flash_size_bytes",
        ):
            (self._tmp / "t__isr.asm").write_text(
                base_asm + f"_cfg_hid_cmd:\n\tlcall\t{bad_cfg_sym}\n\tret\n{bad_cfg_sym}:\n\tret\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(FwtoolError, r"forbidden.*_cfg_hid_cmd"):
                check_static.check_isr_oseg_and_calls(self._tmp, False, {}, "t__")

    def test_isr_rejects_non_isr_module_callee(self) -> None:
        (self._tmp / "t__main.asm").write_text(
            self._build_main_stub_asm(v3=False), encoding="utf-8"
        )
        (self._tmp / "t__reg_ops.asm").write_text(
            "\t.module reg_ops\n\t.area CSEG (CODE)\n_xcopy:\n\tret\n",
            encoding="utf-8",
        )
        (self._tmp / "t__isr.asm").write_text(
            self._build_isr_fixture_asm(
                helper0_body="\tlcall\t_xcopy\n\tret",
                extra="_cfg_hid_cmd:\n\tret",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(FwtoolError, r"non-ISR module function '_xcopy' \(module=reg_ops\)"):
            check_static.check_isr_oseg_and_calls(self._tmp, False, {}, "t__")

    def test_isr_rejects_shared_helper_with_main_direct_and_banked(self) -> None:
        # 1. V2 direct call from _main to non-allowlisted ISR-module helper.
        (self._tmp / "t__isr.asm").write_text(
            self._build_isr_fixture_asm(
                helper0_body="\tlcall\t_tx_cap_pat_xlat\n\tret",
                extra="_cfg_hid_cmd:\n\tret\n_tx_cap_pat_xlat:\n\tret",
            ),
            encoding="utf-8",
        )
        (self._tmp / "t__main.asm").write_text(
            self._build_main_stub_asm(v3=False, extra_main_body="\tlcall\t_tx_cap_pat_xlat\n"),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            FwtoolError, r"non-reentrant function\(s\) reachable from both _usb_isr and _main: _tx_cap_pat_xlat"
        ):
            check_static.check_isr_oseg_and_calls(self._tmp, False, {}, "t__")

        # 2. V3 banked call (lcall __sdcc_banked_call) from BANK0 _video_init to shared helper.
        v3_syms = {
            "_timer0_isr": 0x0100,
            "_int1_isr": 0x0110,
            "_fps_lock_irq": 0x0120,
        }
        (self._tmp / "t__isr.asm").write_text(
            self._build_isr_fixture_asm(
                helper0_body="\tlcall\t_uvc_want_stream\n\tret",
                extra="_cfg_hid_cmd:\n\tret\n_uvc_want_stream:\n\tret\n"
                "_uvc_stream_start:\n\tlcall\t_uvc_internal\n\tret\n_uvc_internal:\n\tret",
                area="HOME",
            ),
            encoding="utf-8",
        )
        (self._tmp / "t__main.asm").write_text(
            self._build_main_stub_asm(v3=True), encoding="utf-8"
        )
        (self._tmp / "t__hdmi_rx.asm").write_text(
            "\t.module hdmi_rx\n\t.area BANK1 (CODE)\n_hdmi_rx_poll:\n\tret\n",
            encoding="utf-8",
        )
        (self._tmp / "t__video_v3.asm").write_text(
            "\t.module video_v3\n\t.area BANK0 (CODE)\n"
            "_video_init:\n"
            "\tmov\tr0,#_uvc_want_stream\n"
            "\tmov\tr1,#(_uvc_want_stream >> 8)\n"
            "\tmov\tr2,#(_uvc_want_stream >> 16)\n"
            "\tlcall\t__sdcc_banked_call\n"
            "\tret\n",
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            FwtoolError, r"non-reentrant function\(s\) reachable from both _usb_isr and _main: _uvc_want_stream"
        ):
            check_static.check_isr_oseg_and_calls(self._tmp, True, v3_syms, "t__")

        # 3. V3 tail-call banked call (ljmp __sdcc_banked_call) from BANK0 _video_init to shared helper.
        (self._tmp / "t__video_v3.asm").write_text(
            "\t.module video_v3\n\t.area BANK0 (CODE)\n"
            "_video_init:\n"
            "\tmov\tr0,#_uvc_want_stream\n"
            "\tmov\tr1,#(_uvc_want_stream >> 8)\n"
            "\tmov\tr2,#(_uvc_want_stream >> 16)\n"
            "\tljmp\t__sdcc_banked_call\n",
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            FwtoolError, r"non-reentrant function\(s\) reachable from both _usb_isr and _main: _uvc_want_stream"
        ):
            check_static.check_isr_oseg_and_calls(self._tmp, True, v3_syms, "t__")

        # 4. Positive control: boundary primitive _uvc_stream_start stops main_reach traversal
        # before internal _uvc_internal, so sharing _uvc_stream_start passes cleanly.
        (self._tmp / "t__isr.asm").write_text(
            self._build_isr_fixture_asm(
                helper0_body="\tlcall\t_uvc_internal\n\tret",
                extra="_cfg_hid_cmd:\n\tret\n"
                "_uvc_stream_start:\n\tlcall\t_uvc_internal\n\tret\n_uvc_internal:\n\tret",
                area="HOME",
            ),
            encoding="utf-8",
        )
        (self._tmp / "t__video_v3.asm").write_text(
            "\t.module video_v3\n\t.area BANK0 (CODE)\n"
            "_video_init:\n"
            "\tmov\tr0,#_uvc_stream_start\n"
            "\tmov\tr1,#(_uvc_stream_start >> 8)\n"
            "\tmov\tr2,#(_uvc_stream_start >> 16)\n"
            "\tljmp\t__sdcc_banked_call\n",
            encoding="utf-8",
        )
        self.assertGreaterEqual(
            check_static.check_isr_oseg_and_calls(self._tmp, True, v3_syms, "t__"), 20
        )

        # 5. Main sanity floor rejects incomplete main call graph (missing _hdmi_rx_poll).
        (self._tmp / "t__main.asm").write_text(
            "\t.module main\n\t.area HOME (CODE)\n_main:\n\tlcall\t_video_init\n\tret\n",
            encoding="utf-8",
        )
        with self.assertRaisesRegex(FwtoolError, r"_main call-graph parse incomplete"):
            check_static.check_isr_oseg_and_calls(self._tmp, True, v3_syms, "t__")

    def test_validate_config_desc_catches_header_and_hid_mismatches(self) -> None:
        spec_path = Path(__file__).resolve().parent.parent / "firmware" / "data" / "usb_descriptors.json"
        spec = json.loads(spec_path.read_text(encoding="utf-8"))
        hid_len = spec["configs"]["m5_ss"]["hid_report_len"]
        cfg, _ = gen_fw_data._build_config_desc(spec, "m5_ss", True, False, False)
        gen_fw_data._validate_config_desc(cfg, True, hid_len, "m5_ss_valid")

        offsets: dict[str, tuple[int, str]] = {}
        ofs = 0
        cur_cls = 0
        cur_sub = 0
        while ofs < len(cfg):
            blen = cfg[ofs]
            dtype = cfg[ofs + 1]
            if dtype == 0x04 and blen == 9:
                cur_cls = cfg[ofs + 5]
                cur_sub = cfg[ofs + 6]
            elif dtype == 0x24 and cfg[ofs + 2] == 0x01:
                if (cur_cls, cur_sub) == (0x0E, 0x01):
                    offsets["vc_header"] = (ofs + 5, r"CS header \(0xe/0x1\) wTotalLength")
                elif (cur_cls, cur_sub) == (0x0E, 0x02):
                    offsets["vs_input_header"] = (ofs + 4, r"CS header \(0xe/0x2\) wTotalLength")
                elif (cur_cls, cur_sub) == (0x01, 0x01):
                    offsets["ac_header"] = (ofs + 5, r"CS header \(0x1/0x1\) wTotalLength")
            elif dtype == 0x21 and cur_cls == 0x03:
                offsets["hid_desc"] = (ofs + 7, r"HID wDescriptorLength")
            ofs += blen

        self.assertEqual(
            set(offsets.keys()),
            {"vc_header", "vs_input_header", "ac_header", "hid_desc"},
        )
        for name, (mut_ofs, pattern) in offsets.items():
            mut = bytearray(cfg)
            mut[mut_ofs] ^= 0x01
            with self.subTest(case=name):
                with self.assertRaisesRegex(ValueError, pattern):
                    gen_fw_data._validate_config_desc(bytes(mut), True, hid_len, name)

        with self.assertRaisesRegex(ValueError, r"HID wDescriptorLength"):
            gen_fw_data._validate_config_desc(cfg, True, hid_len + 1, "hid_len_mismatch")

        # 1-byte truncated CS_INTERFACE trailer after VC_HEADER must raise ValueError, not IndexError.
        vc_hdr_end = offsets["vc_header"][0] + 2
        vc_hdr_ofs = vc_hdr_end - 7
        vc_hdr_len = cfg[vc_hdr_ofs]
        trunc_trailer = bytearray(cfg[: vc_hdr_ofs + vc_hdr_len] + b"\x02")
        trunc_trailer[2] = len(trunc_trailer) & 0xFF
        trunc_trailer[3] = (len(trunc_trailer) >> 8) & 0xFF
        with self.assertRaisesRegex(ValueError, r"truncated CS_INTERFACE"):
            gen_fw_data._validate_config_desc(bytes(trunc_trailer), False, hid_len, "cs_trunc_1b")

        # CS_INTERFACE descriptor with blen < 3 must raise ValueError, not IndexError.
        short_cs = bytearray(cfg[:vc_hdr_ofs] + b"\x02\x24")
        short_cs[2] = len(short_cs) & 0xFF
        short_cs[3] = (len(short_cs) >> 8) & 0xFF
        with self.assertRaisesRegex(ValueError, r"truncated CS_INTERFACE"):
            gen_fw_data._validate_config_desc(bytes(short_cs), False, hid_len, "cs_blen_2")


if __name__ == "__main__":
    unittest.main()
