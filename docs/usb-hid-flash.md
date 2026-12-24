# USB, HID, and Flash

This document covers the Synopsys DWC3 USB device controller, composite UVC/UAC/HID interfaces, vendor HID transport and safety gates, `MSCF` configuration with 2-sector SPI NVS persistence, and SPI NOR flash container layouts and recovery paths.

## DWC3 Endpoints and Silicon Errata

The 8051 accesses DWC3 MMIO (`0xC110..0xC89F`) through SFR Window A (`0xD1..0xD6`). It accesses the private 64 KiB USB DMA RAM through SFR Window B (`0xD9..0xDE`). Both windows use 32-bit little-endian transfers bracketed with `EA = 0`. See [registers.md](registers.md#usb-controller-dma-ram-map-via-sfr-window-b-0x00000xffff) for the Window B memory map.

| Phys EP | USB Addr | Class / Type | TX FIFO | Max Packet (SS / HS / FS) |
|---|---|---|---|---|
| `0` / `1` | `0x00` / `0x80` | Control EP0 | `0` | 512 / 64 / 64 B |
| `4` | `0x02` | UAC 1.0 Adaptive Iso OUT (`MS_UAC_OUT=1`) | - (OUT) | 192 B (MS2131S, 48 kHz 16-bit 2ch) |
| `5` | `0x82` | UAC 1.0 Sync Iso IN | `2` | 192 B (V2 / V3 Alt 2), 288 B (V3 Alt 4), 576 B (V3 Alt 1/3 / 6ch), 864 B (`-Duac_6ch_24bit`) |
| `7` | `0x83` | UVC Bulk IN | `3` | 1024 B (burst 16) / 512 B / 64 B |
| `9` | `0x84` | HID Intr IN | `4` | 64 B |

### Controller Errata

Three DWC3 silicon quirks require explicit guards in the endpoint command path:

| Erratum | Rule |
|---|---|
| `DCTL.ULSTCHNGREQ` (`[8:5]`) | Always mask `[8:5]` before writing `DWC3_DCTL` (`0xC704`) to prevent spurious link state transitions |
| USB 2.0 PHY suspend guard | At `speed <= HS`, clear `GUSB2PHYCFG0` (`0xC200`) `SUSPHY \| ENBLSLPM` (`(1<<6) \| (1<<8)`) around `DEPCMD` so `CMDACT` never hangs on a suspended UTMI clock |
| ISOC `UPDATETRANSFER` `CMDACT` | Clear `CMDACT \| CMDIOC` on `UPDATETRANSFER` only for non-isochronous endpoints (`type != 1`). Isochronous endpoints (`type == 1`) must keep `CMDACT` set |

### EP5 Isochronous Audio (`0x82`)

Isochronous audio streaming enforces stall rejection, ordered teardown, and frame-shifted retries on bus expiry:

- **Reject stall commands**: Reject `SETSTALL` and `CLEARSTALL` on isochronous endpoints (`type == 1`).
- **Ordered stop teardown**: Write `REG_AUD_SBLK_CTL = 0x00` before issuing `ENDTRANSFER | HIPRI_FORCERM | CMDIOC`, and hold `TRANSFER_STARTED | END_TRANSFER_PENDING` until `EPCmdCmplt`. On V3, re-enable defers reconfiguration via `aud_reconfig_pending` until `EPCmdCmplt` completes teardown.
- **Start and retry on `XferNotReady`**: Arm `REG_AUD_SBLK_CTL = 0x05` and retry `STARTTRANSFER` in 8-uframe shift-only steps on `BUS_EXPIRY` (`status == 2`).

### EP7 Bulk Video (`0x83`)

Active UVC payload headers use `UVC_HDR_ACTIVE = 0x00008C0C` (`bHeaderLength=12`, `EOH | SCR | PTS`, `ERR=0`). Stock `0xCC` causes Linux `uvcvideo` to flag frame 0 with `V4L2_BUF_FLAG_ERROR`.

`VC_HEADER.dwClockFrequency` matches the hardware `PTS`/`SCR.stc` PLL counter so Linux `uvcvideo.hwtimestamps=1` can recover pre-packet-0 SOE latency instead of stamping packet-0 USB arrival time:

| Silicon | `VC_HEADER.dwClockFrequency` | Clock Source |
|---|---|---|
| V3 (S-series) | `150000000` Hz | Frac PLL1 |
| V2 (Non-S) | `125333333` Hz | Integer PLL1/2 (`24 MHz / 3 * 94 / 3 / 2`) |

Stopping EP7 must execute in strict order:

1. **End active transfer**: Issue `ENDTRANSFER | HIPRI_FORCERM` (`CMDIOC = 0`).
2. **Flush streamer FIFO**: Write `REG_ISO_PKT_SIZE16 = 0x80` while `REG_ISO_CTL` is still active (`0x89`). Flushing after `REG_ISO_CTL = 0x80` is a silicon no-op that leaves FIFOs wedged full.
3. **Park streamer**: Write `REG_ISO_CTL = 0x80`.
4. **Wait for DWC3 settle**: Spin ~200 us in an ISR-local NOP loop (`t = 800` at 48 MHz, `400` at 24 MHz) to satisfy the DWC3 `>= 100` us settle requirement.

Additional EP7 rules:

- **Link TRB reload**: Unconditionally rewrite `DMA_EP7_LINK_TRB` on stream start.
- **V3 clear-halt park**: On V3, EP7 clear-halt calls `HOME`-resident `uvc_s_video_park_isr()` before clearing halt.
- **`CLEARSTALL` guard**: Never issue `CLEARSTALL` while `TRANSFER_STARTED == 1` or `ISO_CTL != 0x80`, and never on `hold_stream` resume (preserves USB 3.0 `tSeq` for clean `ERDY TP`).

## UVC and UAC Class Topology

Normal mode exposes 5 composite interfaces under IAD `EF/02/01`, expanding to 6 when `MS_UAC_OUT=1` (`ms2131s`, `ms2131s-hud`, or `-Duac_out=true`).
Descriptors are generated from `firmware/data/usb_descriptors.json` by `tools/gen_fw_data.py`.

- **`bcdUVC = 0x0100` (UVC 1.0) rationale**: All targets advertise `bcdUVC = 0x0100` with the compact 26-byte `VS_PROBE` / `VS_COMMIT` structure (`UVC_PROBE_LEN = 26`). Staying on UVC 1.0 avoids 34/48-byte UVC 1.1/1.5 negotiation incompatibilities across Linux `uvcvideo`, Windows `usbvideo.sys` (including Win11 24H2/25H2 Code 10 issues on stock builds), and macOS while retaining full hardware `PTS`/`SCR` timestamps and XU support.
- **`VS_COLORFORMAT` matrix coefficients**: YUY2, MJPEG, and NV12 emit BT.709 (`bColorPrimaries = 0x01`, `bTransferCharacteristics = 0x01`, `bMatrixCoefficients = 0x01`), whereas RGB24 emits `bMatrixCoefficients = 0x00` (unspecified / no YCbCr matrix) so hosts never apply a spurious YUV matrix to RGB24 frames.

| Interface(s) | Function / Endpoint | Topology / Notes |
|---|---|---|
| IF 0 (VC) + IF 1 (VS) | UVC Bulk IN (`0x83`) | `IT(1) -> PU(2) -> [optional XU(4)] -> OT(3)` |
| IF 2 (AC) + IF 3 (AS IN) | UAC Sync Iso IN (`0x82`, `bmAttributes = 0x0D`) | `IT(1, 0x0602) -> FU(2, Master Mute) -> OT(3, 0x0101)` (see [audio.md](audio.md)) |
| IF 4 (AS OUT, `MS_UAC_OUT=1`) | UAC Adaptive Iso OUT (`0x02`, `bmAttributes = 0x09`) | Headphone DAC playback via `FU(5, Master Mute)` |
| IF 4 (or IF 5 with `MS_UAC_OUT=1`) | HID Intr IN (`0x84`) | Vendor command channel |

UVC video formats (`bFormatIndex`) exposed on IF 1 (`640x360` added on both V2 and V3, `1440p30` RGB24, V2 `1440p30` YUY2/MJPEG, V3 HS `1440p30` MJPEG):

| `bFormatIndex` | Format | V2 Frame Caps | V3 (SS) Frame Caps |
|---|---|---|---|
| `1` | YUY2 | 7 frames (`+640x360`), `<= 2560x1440@30` | 8 frames (`+640x360`), `<= 4K25 / 1440p50` |
| `2` | MJPEG | 7 frames (`+640x360`), `<= 2560x1440@30` | 9 frames (`+640x360`), `<= 1080p240 / 1440p144 / DCI 4K60` |
| `3` | NV12 | - | 8 frames (`+640x360`), `<= 1080p120 / 1440p60 / 4K30` |
| `4` | RGB24 | - | 7 frames (`+640x360`), `<= 2560x1440@30 / 1080p60` |

UVC Processing Unit (`PU(2)`) controls:

| Control | Selector | Range / Default | Notes |
|---|---|---|---|
| Brightness | `0x02` | `0..100` (default `50`) | All targets |
| Contrast | `0x03` | `0..100` (default `50`) | All targets |
| Hue | `0x06` | `0..100` (default `50`) | All targets |
| Saturation | `0x07` | `0..100` (default `50`) | All targets |
| Sharpness | `0x08` | `0..1` | All targets |
| Backlight Compensation | `0x01` | `0..2` | V2 and V3 non-demo (`bmControls = [0x1F, 0x01]`), mapped to `cfg_live.aspect_mode` |

### Optional UVC Extension Unit (`XU(4)`)

Enabled with `-Dxu=true` (on by default in all 6 release presets, GUID ASCII `"MS213XCFGXU00001"`), `XU(4)` uses `bControlSize = 2` to expose up to 16 controls (`CS 1..8` original `MSCF` keys, expanded with `CS 9..16` and `UVC_ERR_NOT_READY = 0x01`). `tools/gen_fw_data.py` enables all 16 bits in `bm_controls` (`0xFF, 0xFF`), and `usb_desc_unpack()` in `firmware/src/usb.c` masks `bmControls` per build (`CS 5` SPDIF bit `0x10` and `CS 7` `aspect_mode` bit `0x40` in byte 0, `CS 12` `tx_privacy` bit `0x08` and `CS 13` `tx_audio_src` bit `0x10` in byte 1):

| XU `CS` | `MSCF` Key / Kind | Field | Len / Access | Range / Encoding |
|---|---|---|---|---|
| `1` | Key `0` | `nosig_mode` | 1 B R/W | `0` colorbar, `1` `hold_stream` |
| `2` | Key `1` | `raw_bypass_mode` | 1 B R/W | `0..3` |
| `3` | Key `2` | `sharpness` | 1 B R/W | `0..1` |
| `4` | Key `3` | `mjpeg_q_default` | 1 B R/W | `0` auto, `1..4` Q0..Q3 |
| `5` | Key `5` | `spdif_out_mode` | 1 B R/W | `0..1` (`0` max if unsupported) |
| `6` | Key `6` | `edid_mode` | 1 B R/W | `0` auto DDC, `1` fallback (TX-only `MS2131`/`MS2131S`; `CFG_ERR_UNSUPPORTED` on `MS2130`/`MS2130S`) |
| `7` | Key `19` | `aspect_mode` | 1 B R/W | `0` stretch, `1` aspect, `2` native (V2 and V3 non-demo; `0` max if `!MS_ASPECT_CAPABLE`) |
| `8` | Key `20` | `deinterlace` | 1 B R/W | `0` auto, `1` bypass |
| `9` | Key `4` | `mjpeg_vehc_mode` | 1 B R/W | `0` neutral desktop, `1` stock midpoint |
| `10` | Key `21` | `rgb_limit` | 1 B R/W | `0` auto, `1` off (full), `2` on (limited) |
| `11` | Key `22` | `low_latency` | 1 B R/W | `0` auto, `1` genlock |
| `12` | Live ctrl | `tx_privacy` | 1 B R/W | Bitmask: `b0` TX blank, `b1` TX audio mute, `b2` capture blank, `b3` GCP AVMUTE (`max = 0x0F` TX chips, `0x04` capture-only) |
| `13` | Live ctrl | `tx_audio_src` | 1 B R/W | `0` hdmi, `1` mic, `2` line, `3` i2s2 (S-series TX only, `max = 0` elsewhere) |
| `14` | Live ctrl | `freeze_frame` | 1 B R/W | `0` live, `1` freeze SDRAM capture writes (`0xF582[3]` + V3 NV12 `0xFE82[3]` + V3 ring MJPEG `0xF862[3]`, no-op in zero-SDRAM RGB24 `PATH_MODE = 0x20`) |
| `15` | Telemetry | `rx_telemetry` | 8 B R/O | `GET_LEN = 8`, `GET_INFO = 0x01`, `GET_CUR` returns compact snapshot: `[0]` `0x1F24` flags, `[1]` `0x1F38` `hdr_eotf`, `[2]` `cs_cd[3:0] \| avi_q<<4 \| avi_yq<<2`, `[3]` `colorimetry[3:0] \| hdcp/avmute[7:6]`, `[4..5]` LE16 `hactive`, `[6..7]` LE16 `vactive` |
| `16` | NVS ctrl | `nvs_cmd` | 1 B R/W | `GET_CUR`: `[1:0]` `nvs_state`, `[2]` `flash_ok`, `[3]` `has_saved`, `[7:4]` `last_err`. `SET_CUR`: `1` save, `2` reset (stalls `UVC_ERR_NOT_READY = 0x01` while `nvs_pending_op != 0`, `UVC_ERR_INVALID_REQUEST` if `!nvs_flash_ok`) |

UVC VC request error codes returned by `VC_REQUEST_ERROR_CODE_CONTROL` (`CS = 0x02`): `0x00` `NO_ERROR`, `0x01` `NOT_READY`, `0x04` `OUT_OF_RANGE`, `0x05` `INVALID_UNIT`, `0x06` `INVALID_CONTROL`, `0x07` `INVALID_REQUEST`.

## HID Vendor Transport and Opcodes

Every vendor command transmits an 8-byte payload over HID Feature `SET_REPORT` and `GET_REPORT` on EP0. Hosts must inspect the HID report descriptor length first to pick the correct framing.

### Framing and Stock Firmware Hazards

Descriptor length selects between unnumbered 8-byte reports (V2 normal mode) and numbered 9-byte reports (V3 normal mode and all recovery modes):

| Desc Len | Framing | `wValue` | Wire Len | Targets |
|---|---|---|---|---|
| 23 B | Unnumbered Report 0 | `0x0300` (accepts `0x03xx`) | 8 B (`payload[0..8]`) | V2 normal mode only |
| 54 B | Numbered Report 1 (+ Bulk 2/3) | `0x0301` (`0x0302` 64 B, `0x0303` 4096/4097 B) | 9 B (`[0x01, payload[0..8]]`) | V3 normal mode and all `345f:0001` recovery modes |

Host tools must account for five stock-firmware and platform hazards:

| Hazard | Behavior / Impact | Mitigation |
|---|---|---|
| Report 0 on stock V3 and recovery | Stock V3 routes `wValue != 0x0301` directly to `flash_write(0)` and corrupts flash | Open V3 STALLs `0x0300` and malformed reports. Open V2 normal accepts `wValue_hi == 0x03`, `wLength == 8` (Report 0 `0x0300` and `0x0300 \| opcode`) for stock/`libhsdaoh` compatibility, while V2 recovery strictly enforces `0x0301` / 9 B. |
| V2 `0xF4` reply shift, `0xC5`, and unknown opcodes | Stock V2 places `0xF4` at `[1]` (V3 at `[0]`), leaves `cmd_buf[2]` intact on non-whitelisted `0xC5`, and ignores unknown opcodes without STALLing EP0 | Preserved as stock/`libhsdaoh` compatibility invariants on V2 (V3 returns `0x00` for non-whitelisted `0xC5` and STALLs unknown opcodes). |
| Multi-interface V3 discovery and Report 3 size | Windows and composite hosts expose multiple HID interfaces or 4096-byte Report 3 counts | Prefer `usagePage == 0xFF00` over `0`, and parse Report 3 count from the descriptor (`4095` -> 4096 B wire, `4096` -> 4097 B on Windows). |
| Stock / `< v0.7.2` recovery (`345f:0001`) lacks EP `0x84` | Stock and `< v0.7.2` recovery omit Interrupt IN EP `0x84` (0 endpoints), causing Linux `usbhid` and macOS to hide it, and oversized descriptor reads leak DMA RAM on stock V2 | `libre213x >= v0.7.2` recovery includes Interrupt IN EP `0x84` (`40 B` SS / `34 B` HS, `bInterval = 8`, left unarmed with zero Input reports). For older recovery firmware, `ms213xtool` falls back to raw USB EP0 (`nusb`) and reads exact `wDescriptorLength` from the config descriptor. |
| Stock V2 recovery unshifted Report 1 | Stock V2 `345f:0001` overwrites byte 0 with `0x01` without shifting | Avoid `0xF5`/`0xF7` on stock V2 recovery and use `0xE7` + Report 3 instead. Open firmware stages replies cleanly in `hid_tx[9]`. |
| Stock MS2130S SPI hang | Boots with `PIN_MUX = 0x00`, `SPIM_CFG = 0x10`, `P3.2 = 1`, so any SPI opcode hangs EP0 until power cycle | `ms213xtool` checks `0xF01F` and `SFR 0xC7` first. Open firmware initializes SPI at boot and uses bounded polls. |

#### Normal-Mode SPI Write Gate and DMA Alias

Because `DMA_HID_BULK_OUT` (`0x0000`) and `DMA_HID_BULK_IN` (`0x4000`) alias `DMA_VIDEO_A`, open firmware enforces strict flash and bus guards during normal operation:

- **Block general flash writes in normal mode**: When `recovery_mode == 0`, open firmware STALLs general SPI flash write opcodes (`0x34`, `0xF6`, `0xF8`) and bulk OUT Reports 2/3. It also STALLs general erase opcodes (`0xFB`, `0xFE`, `0xFF`).
- **Single normal-mode persistence path**: Only `0xA0 0x0B` (`NVS_CMD`) can write or erase flash in normal mode. It is hardcoded to the 2-sector NVS pair, deferred from `usb_isr` to main-loop `nvs_poll()`, and guarded by `spi_flash_size_bytes()` and `codec_i2c_busy == 0` on MS2131S.
- **Protect active video and shared I2C**: Reject bulk IN Reports 2/3 while UVC is active, and block SPI, `P2`, `SPIM_*`, and `PIN_MUX` writes while `codec_i2c_busy != 0`.

### HID Vendor Opcodes

All vendor commands share an 8-byte `cmd_buf[0..7]` request and reply buffer. Flash programming and erase opcodes require recovery mode (`recovery_mode != 0`).

| Op | Name | Request (`cmd_buf[0..7]`) | Behavior / Reply |
|---|---|---|---|
| `0x34` | `WRITE_FLASH_4` | `34 A2 A1 A0 D0..D3` | Program 4 B to 24-bit SPI addr (recovery only) |
| `0xA0` | `OPEN_CFG` | `A0 sub arg0 arg1 ...` | Open config, caps, live EDID, mixer, pattern generator, live OSD, NVS, TX/privacy control (`0x00..0x0C`) |
| `0xB5` | `READ_DATA` | `B5 aH aL 00 ...` | Read 4 B IDATA (`aH==0`) or XDATA (`aH!=0`) into `[3..6]`. Double-read windows (`0xF800..0xF83F`, `0xFE00..0xFE6F`, `0xF300..0xF4FF`) return 1 B in `[3]`. `0xE000..0xEFFF` pre-reads word base |
| `0xB6` | `WRITE_ONE_BYTE` | `B6 aH aL val ...` | Write 1 B XDATA (`0xF202` -> `0xD002`). `B6 DD FF 5A` or non-zero to `XRAM_REENUM_FLAG` soft-reenumerates |
| `0xC5` | `READ_SFR_DATA` | `C5 sfr 00 ...` | Read whitelisted SFR (23 V2 / 27 V3, never `0xFF`) into `[2]` |
| `0xC6` | `WRITE_SFR_DATA` | `C6 sfr val ...` | Write whitelisted SFR (23 V2 / 26 V3, `0xFD` RO, never `0xFF`) |
| `0xE7` | `BULK_ARM` | `E7 00 A2 A1 A0 lenH lenL sel` | Arm SPI bulk Report 2 (63 B) or 3 (4095 B). `sel != 0` ignored on V3 |
| `0xF4` | `FLASH_SIZE` | `F4 00 ...` | JEDEC `0x9F` size (BE32): `[1..4]` V3 (`[0]=0xF4`), `[2..5]` V2 (`[1]=0xF4`) |
| `0xF5` | `READ_FLASH_8` | `F5 A2 A1 A0 ...` | Read 8 B from SPI into `cmd_buf[0..7]` |
| `0xF6` | `WRITE_FLASH_1` | `F6 A2 A1 A0 D0 ...` | Program 1 B to SPI (recovery only) |
| `0xF7` | `READ_FLASH_BURST` | `F7 01 A2 A1 A0` / `F7 00 ... oH oL` | Set base or read 8 B at `base + ofs` (`<= 4088`) |
| `0xF8` | `WRITE_FLASH_BRST` | `F8 01 A2 A1 A0 lH lL` / `F8 00 D0..D5` | Set base/len (`<= 4096`) or stream up to 6 B (recovery only) |
| `0xFB` | `ERASE_SECTOR` | `FB A2 A1 A0 ...` | Erase 4 KiB sector (`0x20`, fallback `0xD8`/`0x52`, recovery only) |
| `0xFC` | `HID_ONLY_SET` | `FC flag ...` | `0x00` exit recovery, `0x01` enter `345f:0001`. Recovery only: exact `FC 5A A5 3C` triggers atomic Mask ROM cold reset |
| `0xFD` | `ERASE_PENDING` | `FD 00 ...` | Clears `hid_spi_todo`, reports `erase_pending` in `[2]` |
| `0xFE` | `ERASE_CHIP` | `FE 00 ...` | Trapped into safe `spi_erase_fw_region()` (recovery only, never full chip erase) |
| `0xFF` | `ERASE_DEFER` | `FF 00 ...` | Arms deferred `spi_erase_fw_region()` in main loop (recovery only) |

Live CLI register peeking (`ms213xtool reg read` / `reg write`) is documented in [development.md](development.md#telemetry-and-register-peeking-status-reg).

## `MSCF` Config Block, `0xA0` Protocol, and SPI NVS

Compile-time defaults live in a 48-byte `MSCF` block (`struct ms_cfg_blob`) in `__code`, read through a `volatile __code` pointer so offline `ms213xtool image patch` edits are never constant-folded. `tools/mkimage.py` stamps `edid_code_addr` and `crc16` at build time, while runtime overrides travel over HID opcode `0xA0` and can persist to a 2-sector SPI NVS pair.

| Ofs | Len | Field | Value / Description |
|---|---|---|---|
| `0x00` | 4 B | `magic` | `"MSCF"` (`4D 53 43 46`) |
| `0x04` | 1 B | `schema_ver` | `1` |
| `0x05` | 1 B | `struct_len` | `48` (`0x30`) |
| `0x06` | 1 B | `target_id` | `0x30` MS2130, `0x31` MS2131, `0x32` MS2130S, `0x33` MS2131S |
| `0x07` | 1 B | `cap_flags` | `b0` `HDMI_TX`, `b1` `SPDIF_OUT`, `b2` `EXT_CODEC`, `b3` `UVC_XU`, `b4` `FLASH_SAVE` (`0x10`, all 4 chips), `b5` `S_SERIES`, `b6` `OSD`, `b7` `ASPECT_MODE` |
| `0x08` | 3 B | `fw_ver` | `{major, minor, patch}` |
| `0x0B` | 1 B | `policy_offset` | `22` (`0x16`) |
| `0x0C` | 2 B | `edid_code_addr` | LE16 CODE address of `fallback_edid` |
| `0x0E` | 2 B | `edid_len` | LE16 `256` |
| `0x10` | 6 B | `meta_reserved` | `0x00` |
| `0x16` | 24 B | `body` | Mutable `cfg_live` policy block (see table below) |
| `0x2E` | 2 B | `crc16` | LE16 CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`) over `[0..45]` |

Mutable `body` (`cfg_live`, 24 B at offset `0x16`):

| Index | Len | Field | Value / Notes |
|---|---|---|---|
| `[0]` | 1 B | `nosig_mode` | Policy key `0` |
| `[1]` | 1 B | `raw_bypass_mode` | Policy key `1` |
| `[2]` | 1 B | `sharpness` | Policy key `2` |
| `[3]` | 1 B | `mjpeg_q_default` | Policy key `3` |
| `[4]` | 1 B | `mjpeg_vehc_mode` | Policy key `4` |
| `[5]` | 1 B | `spdif_out_mode` | Policy key `5` |
| `[6]` | 1 B | `edid_mode` | Policy key `6` (TX-only `MS2131`/`MS2131S`; `CFG_ERR_UNSUPPORTED` and clamped to `0` on `MS2130`/`MS2130S`) |
| `[7..10]` | 4 B | `pu_def[4]` | Default `B/C/H/S` |
| `[11..18]` | 8 B | `serial_override[8]` | 8 ASCII digits or `0xFF` x 8 |
| `[19]` | 1 B | `aspect_mode` | Policy key `19` (V2 and V3 when `MS_ASPECT_CAPABLE=1`) |
| `[20]` | 1 B | `deinterlace` | Policy key `20` |
| `[21]` | 1 B | `rgb_limit` | Policy key `21` (`0` auto, `1` off, `2` on, V2 and V3) |
| `[22]` | 1 B | `low_latency` | Policy key `22` (`0` auto, `1` genlock) |
| `[23]` | 1 B | `reserved` | Reserved |

### `0xA0` Subcommands (`0x00..0x0C`)

Replies echo `0xA0` in `[0]` and `sub | 0x80` in `[1]`. Subcommands `0x00..0x0A` and `0x0C` never touch SPI flash (`cfg_live`, `mixer_state`, `tx_ctrl`, and status stay in RAM), while `0x0B` (`NVS_CMD`) reads status (`act=0`) or arms deferred main-loop NVS save or reset (`act=1..2`).

| Sub | Name | Request `[0..3]` | Reply `[2..7]` |
|---|---|---|---|
| `0x00` | `GET_INFO` | `A0 00 ...` | `schema_ver, target_id, cap_flags, cfg_source, fw_major, fw_minor` (`cfg_source`: `0`=code, `1`=ram, `2`=fallback, `3`=recovery, `4`=flash_nvs) |
| `0x01` | `GET_LIVE` | `A0 01 ofs ...` | `ofs, live[ofs..ofs+3], err` |
| `0x02` | `GET_DEFAULT` | `A0 02 ofs ...` | `ofs, default[ofs..ofs+3], err` |
| `0x03` | `SET_KEY` | `A0 03 key val` | `key, val_or_0, 0, 0, 0, err` (`0` OK, `1` bad key, `2` range, `3` unsupported, `4` recovery) |
| `0x04` | `RESET_RAM` | `A0 04 ...` | `0, 0, 0, 0, 0, err` (reloads `ms_cfg_default` and resets EDID override) |
| `0x05` | `EDID_CMD` | `A0 05 act hold` | `act, hold, 0, 0, 0, err` (`0` restore, `1` apply `0x2100`, `2` HPD pulse, `hold` in 10 ms ticks) |
| `0x06` | `GET_INFO2` | `A0 06 ...` | `cap2_flags, fw_patch, 0, 0, 0, err` (works in normal + recovery, see `cap2_flags` below) |
| `0x07` | `MIXER_GET` | `A0 07 page ...` | `page=0`: `0, capture, monitor, balance, flags, err`. `page=1`: `1, mic_gain, adc_vol, hp_vol, 0, err` (MS2131S, `err=3` elsewhere) |
| `0x08` | `MIXER_SET` | `A0 08 param val` | `param, val_or_0, 0, 0, 0, err` (`param 0..7`, or `0xFF` reset with `val=0`, sets `mixer_dirty`) |
| `0x09` | `TESTGEN` | `A0 09 act [mode flags]` | `act=0` status, `act=1` set (`mode 0..4`, `flags b0=force`), reply `mode, flags, active, cur_format, 0, err` (S-series V3, `err=3` on V2) |
| `0x0A` | `OSD_CMD` | `A0 0A act [arg0 arg1]` | `act=0` status, `act=1` begin (`len` BE16 `1..10010`), `act=2` commit (`arg0 b0=force`), `act=3` clear, reply `state_flags, rem_hi, rem_lo, 0, 0, err` (S-series V3, `err=3` on V2) |
| `0x0B` | `NVS_CMD` | `A0 0B act ...` | `act=0` status (read-only), `act=1` save, `act=2` reset, reply `state, last_err, flags, active_slot (0..127 or 0xFF), seq_lo, err` |
| `0x0C` | `TX_CTRL` | `A0 0C act arg0 [arg1..]` | HDMI TX loop-out and capture privacy control (`MS_CAP2_TX_CTRL = 0x20`, see layout below) |

Subcommand bitfields and status codes:

| Field | Values / Bit Definitions |
|---|---|
| `GET_INFO2` `cap2_flags` | `b0` `COLD_RESET` (`0x01`), `b1` `AUDIO_MIXER` (`0x02`), `b2` `UAC_OUT` (`0x04`), `b3` `TESTGEN` (`0x08`), `b4` `LIVE_OSD` (`0x10`), `b5` `TX_CTRL` (`0x20`) |
| `MIXER_GET` `page=0` `flags` | `b0` `mic_mute`, `b1` `hp_mute`, `b2` `mic_plugged`, `b3` `codec_inited`, `b4` `uac_out_active` |
| `NVS_CMD` `state` | `0` idle, `1` pending, `2` busy |
| `NVS_CMD` `last_err` | `0` ok, `1` recovery, `2` flash_size, `3` codec_busy, `4` spi_fail, `5` bad_arg |
| `NVS_CMD` `flags` | `b0` `has_saved` (`0x01`), `b1` `flash_ok` (`0x02`), `b2` `active_sec` (`0x04`), `b3` `mixer_saved` (`0x08`), `b4` `tx_saved` (`0x10`) |

#### `CFG_SUB_TX_CTRL` (`0xA0 0x0C`)

All non-demo firmware images advertise `MS_CAP2_TX_CTRL = 0x20`. Capture-only targets (`MS2130`, `MS2130S`) support capture blanking (`cap_blank`, `cap_pattern`, `blank_opts`) and return `CFG_ERR_UNSUPPORTED` (`3`) for TX-only parameters.

| Action (`cmd_buf[2]`) | Request `[3..6]` | Reply `[2..7]` |
|---|---|---|
| `0x00` `TX_ACT_GET` | `page = 0` | `0, blank_st, blank_r, blank_g, blank_b, err` (`blank_st`: `b0` `tx_blank_en`, `b[3:1]` `blank_opts[2:0]`, `b4` `avmute_en`, `b5` `tx_active`, `b6` `tx_hpd`, `b7` `cap_blank_en`, default `blank_r/g/b = 0xFF, 0xFF, 0xFF` solid white matching capture `0x04`) |
| `0x00` `TX_ACT_GET` | `page = 1` | `1, mode_st, aud_src, aud_vol, af_pat, err` (`mode_st`: `b[5:0]` `mode_flags`, `b6` `tx_is_dvi`, `b7` `capture_freeze_en`. `af_pat`: `b[1:0]` `aud_flags`, `b[7:3]` HW `cap_pattern` `0..17`) |
| `0x01` `TX_ACT_SET_PARAM` | `param, val` | `param, val, 0, 0, 0, err` (`param 0..11`: `0` `blank_en`, `1` `blank_opts`, `2` `avmute`, `3` `out_mode 0..3`, `4` `hdr_mode 0..1`, `5` `vsif_mode 0..2`, `6` `aud_src 0..3`, `7` `aud_vol 0..255`, `8` `aud_flags 0..3`, `9` `auto_avmute 0..1`, `10` `cap_pattern 0..17`, `11` `cap_blank 0..1`. `param = 0xFF, val = 0` resets `tx_ctrl` defaults) |
| `0x02` `TX_ACT_SET_BLANK` | `flags, [r, g, b]` | `0x02, blank_st & 0x8F, r, g, b, err` (`flags`: `b0` `tx_blank_en`, `b1` update RGB `[4..6]`, `b2` update `blank_opts[1:0]` from `flags[4:3]`, `b5` `cap_blank_en`, `b[7:6]` must be `0`) |

Bit definitions inside `tx_ctrl`:

- `blank_opts`: `b0` `TX_BLANK_OPT_MUTE_AUD` (`0x01`), `b1` `TX_BLANK_OPT_GCP_AVMUTE` (`0x02`), `b2` `TX_BLANK_OPT_P21_BTN` (`0x04`, S-series `P2.1` button toggle only; rejected with `CFG_ERR_UNSUPPORTED` (`3`) on V2 where `P2.1` is mic detect/HDCP strap, and NVS clamped to `nvs_tx_max[0] = 3` on V2 vs `7` on V3).
- `mode_flags`: `[1:0]` `out_mode` (`0` auto, `1` force RGB, `2` force DVI, `3` force HDMI RGB), `[2]` `hdr_strip`, `[4:3]` `vsif_mode` (`0` auto, `1` `TX_VSIF_PASSTHROUGH` on V2 `MS2131` and V3 `MS2131S`, `2` strip), `[5]` `auto_avmute`.
- `aud_flags`: `b0` `TX_AUD_F_MUTE` (`0x01`), `b1` `TX_AUD_F_LR_SWAP` (`0x02`).
- `cap_pattern`: stored zero-default encoded in RAM/NVS via self-inverse bijection `tx_cap_pat_xlat()` (`0 <-> 0x04` solid white, all other indices identity) so zero-initialized structs default to HW `0x04` (solid white).

### 2-Sector Ping-Pong SPI NVS (`MS_CAP_FLASH_SAVE = 0x10`)

Runtime configuration, MS2131S mixer state, and persistent TX/privacy defaults persist across power cycles in a dedicated 2-sector ping-pong log in external SPI flash. Undersized flash (`0`, `< 128 KiB` on V2, or `< 256 KiB` on V3) skips NVS at boot (`nvs_flash_ok = 0`) and rejects `Save` and `Reset` with `last_err = 2` (`NVS_ERR_FLASH_SIZE`) and `CFG_ERR_UNSUPPORTED` (`3`), issuing zero SPI write or erase commands.

| Family | Sector 0 | Sector 1 | Min JEDEC Flash Size |
|---|---|---|---|
| V2 (`ms2130`, `ms2131`) | `0x10000..0x10FFF` | `0x11000..0x11FFF` | `>= 128 KiB` (`0x20000`) |
| V3 (`ms2130s`, `ms2131s`) | `0x1D000..0x1DFFF` | `0x1E000..0x1EFFF` (between OSD slot 0 `0x1A000..0x1C7FF` and slot 1 `0x1F000..0x217FF`) | `>= 256 KiB` (`0x40000`) |

Each 4 KiB sector holds 128 append-only 32-byte slots. Policy/mixer records (`flags[0] == 1`) and companion TX/privacy records (`flags == NVS_F_TX_CTRL = 0x04`, `flags[0] == 0`) share the same sequence stream and CRC-16:

| Offset | Field | Format / Notes |
|---|---|---|
| `[0..1]` | `magic` | `"NV"` |
| `[2]` | `version` | `1` |
| `[3]` | `flags` | Policy record (`b0 = 1`): `b0` `NVS_F_POLICY` (`0x01`), `b1` `NVS_F_MIXER` (`0x02`), `b2` `NVS_F_LOW_LATENCY` (`0x04`), `b[4:3]` V3 `rgb_limit` (`0..2`, backward-compatible with `v0.6.5` where `[4:2] == 0`). Companion TX record (`b0 = 0`): `flags == NVS_F_TX_CTRL` (`0x04`, sets `NVS_STAT_TX_SAVED = 0x10`) |
| `[4..7]` | `seq` | LE32 sequence number (`1..0xFFFFFFFE`) |
| `[8..29]` | `payload` | Policy record: V3 stores 13 policy bytes `[8..20]` + 9 MS2131S mixer bytes `[21..29]` (`rgb_limit` in `flags[4:3]`), V2 stores 14 policy bytes `[8..21]` (including `rgb_limit`), `low_latency` in `flags[2]`, `serial_override` never stored. Companion TX record (`flags == 0x04`): 9 persistent `tx_ctrl` bytes `[8..16]` (`blank_opts`, `blank_r/g/b`, `mode_flags`, `aud_src`, `aud_vol`, `aud_flags`, `cap_pattern`). Transient `tx_blank_en`, `cap_blank_en`, and `avmute_en` always boot cleared (`0`) |
| `[30..31]` | `crc16` | LE16 CRC-16/CCITT-FALSE over `[0..29]` |

NVS writes and sector rollover are deferred from ISR context and power-fail safe:

1. **Queue from USB ISR**: `usb_isr` sets `nvs_pending_op` without issuing SPI commands.
2. **Gate execution in main loop**: `nvs_poll()` runs when `recovery_mode == 0`, `spi_flash_size_bytes()` passes, and `codec_i2c_busy == 0` (on `MS_HAS_EXT_CODEC=1`, waiting up to 500 ms for I2C idle before returning `NVS_ERR_CODEC_BUSY = 3`).
3. **Rollover atomically after slot 127**: Erase the alternate sector if dirty, then write and readback-verify `seq + 1` at alternate sector slot `0` before erasing the full previous sector with `spi_erase_4k_only()`.
4. **Reload on recovery exit**: Exiting recovery reloads NVS via `nvs_boot_load()`.

The live telemetry mirror (`XRAM_TELEMETRY_BASE`, `0x1F20..0x1F3F`) is documented in [registers.md](registers.md#live-telemetry-mirror-0x1f200x1f3f).

## SPI NOR Master, Flash Containers, and Recovery

The Mask ROM loads firmware from external SPI NOR flash at boot using a 48-byte container header with dual checksums. Open firmware enforces sector-bounded erases and supports atomic Mask ROM cold resets so flashing completes without a physical USB replug.

### SPI Master (`SFR 0xC7..0xCA`)

The 8051 drives external SPI NOR flash through four SFRs and an active-low chip select on `P2.2`:

| Register / Pin | Config / Role |
|---|---|
| `P2.2` / `P3.2` | Active-low `CS#` (`P3.2 = 0` output) |
| `REG_PIN_MUX` (`0xF01F`) | `0xF01F[4] = 1` (SPI mux on), `0xF01F[7] = 0` |
| `SPIM_CFG` (`0xC7`) | `0xC7 \|= 0xD0` |
| `SPIM_CMD` (`0xC8`) | `b7` `SPIM_DONE`, `0xC0` arm |
| `SPIM_DATA` (`0xC9`) | SPI transfer data byte |
| `SPIM_CTRL` (`0xCA`) | `0xCA &= ~0xC0` (single-byte mode) |

Flash write and erase paths obey these rules:

- **Page programming**: Splits transfers on 256-byte boundaries (`0x06` WREN, `0x02` PP, poll `0x05` WIP).
- **General sector erase (`spi_erase_sector_cur()`)**: Tries 4 KiB `0x20` first (writing witness `0x55` if byte 0 is already `0xFF`). Falls back to 64 KiB `0xD8` or 32 KiB `0x52`.
- **NVS sector erase (`spi_erase_4k_only()`)**: Executes strictly `0x20` with full-sector `0xFF` verification. Never falls back to `0xD8`/`0x52` or writes a `0x55` witness byte.

### V2, V3a, and V3b Flash Container Layouts and Checksums

Mask ROM mirrors the 48-byte (`0x30`) container header to XDATA `0x1FD0..0x1FFF` and verifies dual 16-bit checksums before booting firmware.

| Offset | Len | Field | Notes |
|---|---|---|---|
| `0x00..0x01` | 2 B | `magic` | `0x3C 0xC3` |
| `0x02..0x03` | 2 B | `code_len` | BE16 (`<= 0xFC00` V2, `0x8000` V3 signaling 3 x 32 KiB = `0x18000` banked) |
| `0x04..0x07` | 4 B | `vid`, `pid` | BE16 overrides (`0xFFFF` = firmware default) |
| `0x08` | 1 B | `flags` | `b7` (`0x80`) = external SPI flash |
| `0x0C..0x0F` | 4 B | `build_stamp` | Excluded from `hsum16` |
| `0x10..0x1F` | 16 B | `video_slot` | Length-prefixed ASCII video name (`0xFF` unused) |
| `0x20..0x2F` | 16 B | `audio_slot` | Length-prefixed ASCII audio name (`0xFF` unused) |

Container checksums stored in the 4-byte trailer:

- **`hsum16`**: BE16 wrapping byte sum over `hdr[0x02..0x0B]` + `hdr[0x10..0x2F]`.
- **`csum16`**: BE16 wrapping byte sum over all code bytes.

| Layout | Targets | Flash Map | Trailer | Serial Offset |
|---|---|---|---|---|
| **V2 Flat** | MS2130/31 | `0x00000..0x0002F` hdr, `0x00030..+len-1` flat code (`<= 63 KiB`), 4 B trailer | `0x30 + code_len` | `0x00FC40` (8 B binary `0..9`) |
| **V3a Banked** | MS2130S/31S | `0x00000..0x0002F` hdr, `0x00030..0x1802F` 96 KiB (`HOME` + `BANK0` with `0xFFD0..0xFFFF` mirroring `HOME` `0x7FD0..0x7FFF` + `BANK1`), 4 B trailer (98,356 B) | `0x18030..0x18033` | `0x018040` (16 B ASCII `'0'..'9'`, 8 B fallback) |
| **V3b + OSD** | MS2130S/31S (`-Dosd`) | V3a + `0xFF` pad (`0x18034..0x19FFF`) + OSD slot 0 (`0x1A000..0x1C719`, 260x77 4 bpp, 10,010 B, unchecksummed) + pad to `0x1C800` (116,736 B) | `0x18030..0x18033` | `0x018040` (16 B ASCII `'0'..'9'`, 8 B fallback) |

USB `iSerial` (`str3`) resolves in strict priority order:

1. **`MSCF` `serial_override`**: 8 ASCII digits from the config block.
2. **Explicit flash serial**: `0x00FC40` (8 B binary `0..9` on V2, formatted to ASCII) or `0x018040` (16 ASCII digits `'0'..'9'` on V3; host image parsers also accept an 8-byte fallback `[0..8]` when `[8..16]` are all `0xFF`).
3. **JEDEC `0x4B` 128-bit SPI UID fallback**: Sends `8x 0xFF` mode-bit reset, then `0x4B 00 00 00 FF` + 16 B to produce 32 uppercase hex chars (or 16 uppercase hex chars for 64-bit UIDs). Rejects all-`0x00` and all-`0xFF`. Enabled on all 4 chips via `MS_ENABLE_SPI_UID=1`, with `MS_UAC_6CH` incrementing the last hex nibble `+1`/`+2` mod 16.
4. **Fixed fallback**: `"20210623"` (`"32601202"` on HS).

### Safe Erase (`0xFE`) and Recovery Paths

Flash updates protect board serials, NVS sectors, and OSD slots by bounding erases to the firmware region, verifying backups with two independent reads, writing sector 0 last, and offering both software and hardware recovery paths.

#### Sector-Only Erase and `0xFE` Trap

`ms213xtool flash write` and WebHID `flashFirmware()` erase only needed 4 KiB sectors via `0xFB` and preserve per-unit serial regions across erases:

- **V2 (`0x00FC40..0x00FFFF`)**: When a V2 image reaches sector `0xF000` (`<= 0x00FC40`), any non-`0xFF` bytes in `0x00FC40..0x00FFFF` are captured before erasing and restored + verified.
- **V3 (`0x018040..0x018FFF`)**: Across both V3a (`98,356 B`) and V3b (`116,736 B`, whose `0xFF` padding spans `0x018034..0x019FFF`), when the image ends `<= 0x018040` or `image[0x018040..min(size, 0x019000)]` is all `0xFF`, host flashers capture `0x018040..0x018FFF` before erasing sector `0x18`, flash `0..size`, **verify SHA-256 of `0..size` first** (while V3b `0x018040..0x018FFF` still matches the `.bin` payload's `0xFF` padding), and **only after SHA-256 passes** write the preserved non-`0xFF` bytes back to `0x018040..0x018FFF` and readback-verify them byte-for-byte. If an image already supplies non-`0xFF` bytes in `0x018040..0x019000` (such as a full SPI flash backup), preservation is skipped and the image is written verbatim.

Open firmware also traps `0xFE` and `0xFF` into `spi_erase_fw_region()`, which saves the serial, erases only the firmware region, and restores the serial:

| Family | `spi_erase_fw_region()` Range | Sectors | Preserved Regions |
|---|---|---|---|
| V2 (`ms2130`, `ms2131`) | `0x0000..0xFFFF` | 16 | Serial (`0x00FC40`, 8 B binary `0..9`), V2 NVS (`0x10000..0x11FFF`) |
| V3 (`ms2130s`, `ms2131s`) | `0x00000..0x18FFF` | 25 | Serial (`0x018040`, 16 B ASCII `'0'..'9'`), V3 NVS (`0x1D000..0x1EFFF`), OSD slots (`>= 0x019000`) |

#### Software Recovery (`345f:0001`) and Reboot

Sending `0xFC 0x01` soft-reenumerates the device into recovery mode (`345f:0001`):

```sh
ms213xtool flash write --in-recovery --no-backup-check --reboot <img.bin>
```

`ms213xtool flash write --reboot` issues `0xFC 0x5A 0xA5 0x3C` only after 100% SHA-256 readback passes when `MS_CAP2_COLD_RESET` is advertised (both V2 and V3, ~1.0-1.3 s Mask ROM reload, no replug). Otherwise it runs soft `exit_hid_only()` and prompts for a USB replug. `ms213xtool flash dump` always uses soft `exit_hid_only()`.

> Note (WebHID `exit_hid_only` browser limitation): On stock firmware, `exit_hid_only()` in `host/src/chip/flash_ops.rs` restores volatile USB descriptors in RAM and sends the final `REG_PIN_MUX` restore and `0xB6 DD FF 5A` soft re-enumeration over raw USB control transfers (`bmRequestType = 0x20`, `Recipient::Device`, `wIndex = orig_iface`). Browser WebHID blocks raw USB `bmRequestType = 0x20` class/control writes, so WebHID `rebootAfterFlash()` supports atomic Mask ROM cold reset (`0xFC 0x5A 0xA5 0x3C`) on open firmware or soft exit (`0xFC 0x00` + `0xB6 DD FF 5A`) with a manual USB replug, without stock RAM descriptor restoration.

#### Hard-Brick Rescue

If bad flash prevents USB enumeration, recover the board with either method:

1. **Mask ROM strap rescue**: Short SPI NOR pin 1 (`CS#`) or pin 2 (`SO`) to GND while plugging USB in to force Mask ROM (`534d:2130/2131` V2, `345f:0001` V3). Release the short once enumerated and flash with `--in-recovery --no-backup-check --reboot`.
2. **External SPI programmer**: Disconnect USB power completely and flash the SOIC-8 chip with a 3.3 V external SPI programmer (`flashrom`).

#### S-Series Atomic Mask ROM Cold Reset (`0xFC 0x5A 0xA5 0x3C`)

Advertised via `GET_INFO2` (`MS_CAP2_COLD_RESET = 0x01`), this sequence is accepted only in V3 recovery mode (`recovery_mode != 0`) and runs from `HOME` (`MS_NONBANKED`):

1. **Mask interrupts and disconnect USB**: Wait for EP0 status plus `spin2(5)`, permanently mask interrupts (`EA = 0`, `IE = 0x00`), and disconnect DWC3.
2. **Hold USB pull-off**: Wait 400 ms (`spin2(200)` twice) with `XBYTE[0xF21E] = 0x58` so host xHCI sees a clean SS disconnect without `error -71`.
3. **Quiesce peripherals surviving `SFR_FE = 0x01`**:
   - Stop Timer 0/1: `TR0 = 0`, `TR1 = 0`, `0xF051 = 0`, `0xF054 = 0`.
   - Close SDRAM and video windows: `0xF058 = 0`, `0xF581 &= ~0x01`, `0xF58B &= ~0x80`.
   - Hold capture and clear re-enumeration flag: `0xF050 |= 0x01`, `XRAM_REENUM_FLAG = 0`.
4. **Prepare SPI flash**: Run `spi_init()`, set `P2_2 = 1`, and wait `delay_units(5)` before Mask ROM `0x03` read.
5. **Execute zero-gap Bank 0 handoff**: Run from high `HOME` (`COLD_RST` after `XINIT`, `>= 0x4000` and `< 0x7FD0`, outside the low Mask ROM window). Select Bank 0 (`crt_bank0_select()`, `SFR 0xFF = 0`) and set `CPU_CLK_SFR = 0x00` (24 MHz), followed by 4x `NOP()`. Execute `SFR_FA = 0x00` (Mask ROM remap) -> `SFR_FE = 0x01` (0 NOPs between `SFR_FA` and `SFR_FE`) -> infinite `NOP()` loop. Executing `SFR_FA = 0x00` inside low `CSEG` risks remapping Mask ROM under the running PC before `SFR_FE = 0x01` fetches.

#### Non-S V2 Atomic Mask ROM Cold Reset (`0xFC 0x5A 0xA5 0x3C`)

Advertised via `GET_INFO2` (`MS_CAP2_COLD_RESET = 0x01`) and accepted only in V2 recovery mode (`recovery_mode != 0`):

1. **Mask interrupts, disconnect USB, and quiesce peripherals**: Wait for EP0 idle, disable `EA = 0` and `IE = 0x00`, disconnect DWC3, wait 400 ms (`spin2(200)` twice, no `0xF21E` write), stop Timer 0/1, apply `cold_quiesce_seq`, run `spi_init()`, set `P2_2 = 1`, wait `delay_units(5)`, run `dwc3_core_soft_reset()` (`SUSPHY = 0` on `GUSB3PIPECTL0`/`GUSB2PHYCFG0`, then bounded `DCTL.CSFTRST`), and clear `REG_USB_RST_CTL` (`0xF00B[1:0] = 0`).
2. **Execute high-CODE handoff above V2 Mask ROM**: Unlike V3 (small low-`HOME` Mask ROM), V2 Mask ROM is a full UVC/UAC/HID firmware extending past `0xE5B7`. Clearing `0xFF11 = 0` below `0xFB00` remaps Mask ROM over the running PC before `0xFFFF = 1` fetches, trapping the MCU in `534d:2130` without running the SPI loader. V2 builds pin the 22-byte `_crt_cold_reset_handoff` (`0xFF13 = 0` -> `0xFF12 = 0` -> `0xFF11 = 0` -> `0xFFFF = 1`, 3-byte post-`0xFF11=0` gap) in `.area COLD_RST` at `0xFBE9..0xFBFE` (`-Wl-bCOLD_RST=0xFBE9`, `< 0xFC00`). Static and emulator checks enforce `COLD_RST == 0xFBE9`, `COLD_RST end <= 0xFC00`, and `XINIT end <= 0xFBE9` (zero overlap).

## Source Files

| File | Scope |
|---|---|
| `firmware/src/dwc3.c` | DWC3 MMIO/DMA windows, endpoint commands, EP5 isoc audio |
| `firmware/src/uvc.c` | EP7 bulk video, UVC headers/timestamps, PU/XU controls |
| `firmware/src/usb_desc.c` | Composite descriptors, format tables, `iSerial` priority |
| `firmware/src/hid.c` | HID framing, opcode dispatch, normal-mode SPI gate, cold reset |
| `firmware/src/cfg.c` | `MSCF` validation and `0xA0` runtime config handler |
| `firmware/src/cfg_blob.c` | 48-byte `MSCF` default config block in `__code` |
| `firmware/src/cfg_nvs.c` | 2-sector ping-pong SPI NVS persistence and deferred poll |
| `firmware/src/spi.c` | SPI master driver, safe erase, JEDEC size and UID read |
| `host/src/proto/{wire,cfg,image}.rs` | Host HID transport, `MSCF` patching, and container checksums |
| `host/src/chip/{flash,flash_ops,status}.rs` | Host flash write/dump, recovery detection, and cold reboot |
