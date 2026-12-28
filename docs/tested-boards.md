# Tested Boards and Hardware Identification

Hardware identification, compatibility, and board submission guide for MacroSilicon MS2130, MS2131, MS2130S, and MS2131S HDMI capture devices supported by `libre213x`.

> [!WARNING]
> Always back up SPI flash with `ms213xtool flash dump backup.bin --recovery` (or via https://libre213x.org) before writing firmware.
> Do not publish raw flash dumps, because full dumps can contain per-unit serial numbers and vendor HDCP data.

## Identifying Your Chip Without Opening the Enclosure

Retail capture cards rarely state the exact MacroSilicon SoC revision on the box or store page.
You can identify the silicon generation, package variant, and USB link behavior before opening the housing using `ms213xtool`, `lsusb`, and external connector inspection.

### 1. Probe with `ms213xtool` (Read-Only)

Connect the capture card directly to a USB 3.0+ port (avoid unpowered hubs or USB 2.0 cables) and run:

```sh
ms213xtool list
ms213xtool status
ms213xtool doctor
```

What each command reveals:

- **`ms213xtool list`**: Prints the USB `vid:pid`, preliminary model guess, USB topology port, operating mode (`normal` vs `hid-only`), and HID report descriptor length (`framing=unnumbered-report-0 (23B)` vs `framing=numbered-report-1 (54B)`).
- **`ms213xtool status`**: Probes the silicon `CHIP_ID` bytes at XDATA `0xFF00..0xFF02`, reads `PIN_MUX`, `SPIM_CFG`, `EDID_GATE`, and the `0x1FC0..0x1FFF` info block, and reports whether `pid_agrees` is true.
  - `A7 13 0A` or `B7 13 0A` identifies **V2** silicon (`MS2130` or `MS2131`).
  - `C7 13 0A` identifies **V3 (S-series)** silicon (`MS2130S` or `MS2131S`).
  - If `libre213x` is already installed, `Open FW Cfg` reports the exact `target` (`MS2130`, `MS2131`, `MS2130S`, or `MS2131S`), `target_id` (`0x30..0x33`), firmware version, and capability flags.
- **`ms213xtool doctor`**: Verifies negotiated USB link speed (`5000 Mbps` SuperSpeed vs `480 Mbps` High-Speed fallback), Linux udev permissions, and mapped `/dev/video*` and ALSA capture nodes.

Note that `CHIP_ID` at `0xFF00..0xFF02` distinguishes V2 from V3 silicon only, not QFN-64 from LQFP-100 packages.
Combine `CHIP_ID` with the USB PID, HID framing, UVC formats, and physical ports below to confirm the exact part.

### 2. Inspect USB IDs, HID Report Framing, and UVC Formats

On Linux, inspect the USB descriptors without sending any vendor HID commands:

```sh
lsusb -d 345f:
lsusb -v -d 345f:2133 | grep -E 'bcdUSB|idVendor|idProduct|iProduct|iSerial|wMaxPacketSize|wDescriptorLength'
v4l2-ctl -d /dev/video0 --list-formats-ext
```

Use this table to match USB descriptors and HID framing to each chip:

| Chip | Default USB ID | Mode | HID Desc Len | HID Report Framing | UVC Formats |
|---|---|---|---|---|---|
| MS2130 | `345f:2130` | Normal | `23 B` | Unnumbered Report 0 (`wValue=0x0300`, 8 B) | YUY2, MJPEG |
| MS2131 | `345f:2131` | Normal | `23 B` | Unnumbered Report 0 (`wValue=0x0300`, 8 B) | YUY2, MJPEG |
| MS2130S | `345f:2132` | Normal | `54 B` | Numbered Report 1 (`wValue=0x0301`, 9 B) + Bulk Report 2/3 | YUY2, MJPEG, NV12, RGB24 |
| MS2131S | `345f:2133` | Normal | `54 B` | Numbered Report 1 (`wValue=0x0301`, 9 B) + Bulk Report 2/3 | YUY2, MJPEG, NV12, RGB24 |
| V2 / V3 | `345f:0001` | Recovery / V3 Mask ROM | `54 B` | Numbered Report 1 (`wValue=0x0301`, 9 B) | None (0 video endpoints) |
| V2 | `534d:2130`, `534d:2131` | V2 Mask ROM | `23 B` / `54 B` | Mask ROM HID recovery | None (0 video endpoints) |

Two important protocol details apply during identification:

- **Never send Report 0 to S-series or `345f:0001` devices**: Stock V3 firmware (`345f:2132`, `345f:2133`) and `345f:0001` recovery route `wValue != 0x0301` directly to `flash_write(0)` and corrupt SPI flash. Both `ms213xtool` and the WebHID interface inspect descriptor length first and refuse Report 0 on S-series and `345f:0001` PIDs.
- **Custom vendor PIDs**: Some boards override the USB VID/PID in the 48-byte `3C C3` flash header (`0x04..0x07`). Known OEM IDs such as UGREEN UG307-95348 (`2b89:5348`, MS2130S) are built into `ms213xtool`, `71-libre213x.rules`, and WebHID. For other custom VID/PIDs, pass `--vid <HEX> --pid <HEX>` to `ms213xtool status`.

### 3. External Connectors (QFN-64 vs LQFP-100)

Physical ports separate the 64-pin capture-only parts from the 100-pin loop-out parts:

- **Capture-only (`MS2130`, `MS2130S`, QFN-64)**: One HDMI IN port and one USB 3.0 host connector (Type-A plug or Type-C receptacle). No HDMI OUT port and no 3.5 mm analog audio jacks.
- **Loop-out + analog audio (`MS2131`, `MS2131S`, LQFP-100)**: One HDMI IN port, one HDMI OUT loop-through port, one USB 3.0 host connector, and typically 3.5 mm microphone/line-in and headphone/line-out jacks driven by an external CJC8988 codec (I2C address `0x1A` / write byte `0x34`). Some MS2131S boards also populate an ES7240 line-in ADC on `I2SIN_SD1`, and LQFP-100 pin 73 provides optional SPDIF/I2S output.

> [!CAUTION]
> **Never flash V2 `MS2131` firmware onto V3 `MS2131S`, or vice versa.**
> Although `MS2131` and `MS2131S` boards look identical from the outside, LQFP-100 pins 56 (`P0.6`) and 99 (`P0.5`) are tied directly to GND on `MS2131` PCBs while `MS2131S` uses them as active GPIOs (`P0.6` mic jack detect).
> `ms213xtool` blocks cross-family flashing automatically.

### 4. Common Traps: USB 2.0-Only Cables and Spoofed `534d:2109` (MS2109)

Before concluding a board is defective or misidentified, check for these two traps:

- **USB 2.0-only cable, adapter, or port**: All four MS213x chips use a Synopsys DWC3 USB 3.0/2.0 controller and fall back to 480 Mbps High-Speed when plugged into a USB 2.0 port, a USB 2.0 hub, or a USB-C charge/2.0-only cable lacking SuperSpeed wires. At 480 Mbps, uncompressed `1920x1080@60` YUY2, NV12, and RGB24 exceed the ~35 MB/s USB 2.0 bulk limit, so UVC descriptors restrict high-resolution modes to MJPEG or lower frame rates. Always verify `5000 Mbps (USB 3.x SuperSpeed)` in `ms213xtool doctor` or `bcdUSB 3.00` / `3.20` in `lsusb -v`.
- **Spoofed `534d:2109` (MS2109 / MS2106) and USB-2.0-only clones**: Many low-cost HDMI capture dongles are sold as "USB 3.0" (sometimes with a blue Type-A insert) while actually containing an MS2109 or MS2106 (`534d:2109`, V1 silicon, `CHIP_ID` `A7`/`C7`/`D7 10 9A` at `0xF800`) or another USB-2.0-only bridge. MS2109 boots from an I2C EEPROM rather than SPI NOR flash, enumerates strictly at 480 Mbps (`bcdUSB 2.00`) even on verified USB 3.0 ports, and is **not supported** by `libre213x`. If `ms213xtool list` reports `534d:2109` or `MS2109`, or `ms213xtool status` reports family `v1`, do not attempt to flash `libre213x` firmware.

### 5. Host Controller Quirks and Manual Recovery Replug

- **Raspberry Pi 3B / Zero 2W (`dwc2` `< 4 B` IN DMA bug)**: On Linux 6.6+, the Broadcom `dwc2` host controller appends garbage bytes up to a 4-byte boundary on 2-byte UVC Processing Unit `GET_DEF`/`GET_MIN`/`GET_MAX` transfers, clamping Brightness/Contrast/Saturation/Hue to extremes and inverting or swapping colors. Reset the controls explicitly with `v4l2-ctl --set-ctrl=brightness=50,contrast=50,saturation=50,hue=50`.
- **Raspberry Pi 4 (VIA VL805 xHCI)**: Update the VL805 EEPROM (`rpi-eeprom-update`), run Linux `>= 5.15.179` or `6.14+` (which includes the `XHCI_TRB_OVERFETCH` fix for VL805 endpoint stalls), and use a powered USB 3.0 hub if 5V rail sag triggers `SET_ADDRESS` `-71` or YUY2 `-75` errors.
- **HDMI 5V back-power during manual recovery replug**: Connected HDMI sources can back-power the MS213x through the HDMI 5V rail and keep internal SRAM alive after USB is unplugged. When performing a manual power-cycle or Mask ROM strap recovery, unplug both USB and HDMI cables for several seconds before reconnecting.

## Verified Board Catalog

All four chips in the MS213x family are verified on real hardware in the `libre213x` test suite.
Because generic enclosures and brand stickers change frequently without notice, always confirm the chip with `ms213xtool status` before flashing.

| Chip | Default USB ID | Package / Form Factor | Connectors | Min SPI Flash (NVS) | Firmware Target | Verified Status and Notes |
|---|---|---|---|---|---|---|
| `MS2130` | `345f:2130` | QFN-64 dongle / stick | HDMI IN, USB 3.0 (Type-A or Type-C) | `>= 128 KiB` (`0x20000`) | `ms2130` (V2 flat, `<= 63 KiB`) | Verified. 24 MHz CPU, YUY2 and MJPEG up to `2560x1440@30` (single-buffer genlock, `low_latency`), `640x360`, V2 HW `aspect_mode`, DV/LLDV telemetry, SPI UID serial, 2-sector NVS, capture privacy blanking, cold reset. |
| `MS2131` | `345f:2131` | LQFP-100 box / dongle | HDMI IN, HDMI OUT loop-through, USB 3.0, 3.5 mm mic/line and headphone (CJC8988), optional SPDIF pin 73 | `>= 128 KiB` (`0x20000`) | `ms2131` (V2 flat, `<= 63 KiB`) | Verified. 24 MHz CPU, adds HDMI TX loop-out with 340 MHz dynamic EDID filter, HDR10/HLG DRM and VSIF forwarding, TX privacy/blanking/vol, HW DDC, CJC8988 (`P2.1` mic detect), 24-bit SPDIF/I2S out, DV/LLDV telemetry, cold reset. Pins 56/99 are GND. |
| `MS2130S` | `345f:2132` | QFN-64 dongle / stick | HDMI IN, USB 3.0 (Type-A or Type-C) | `>= 256 KiB` (`0x40000`) | `ms2130s` (V3b banked, `116,736` B) | Verified. 24 MHz CPU, adds NV12, bit-exact RGB24 bypass (up to `1440p30`), `640x360`, V3 HW `aspect_mode`, DV/LLDV telemetry, HS MJPEG `1440p30`, 6ch UAC, raster MJPEG Q-table, V3b OSD splash, AV pattern gen, capture privacy, `0x018040` serial preservation. Stock boots with `SPIM_CFG=0x10` (use `--recovery`). |
| `MS2131S` | `345f:2133` | LQFP-100 box | HDMI IN, HDMI OUT loop-through, USB 3.0, 3.5 mm mic/headphone/line (CJC8988 + ES7240), optional SPDIF pin 73 | `>= 256 KiB` (`0x40000`) | `ms2131s`, `ms2131s-6ch`, `ms2131s-hud` (V3a `98,356` B / V3b `116,736` B) | Verified. 48 MHz CPU, adds HDMI TX loop-out (HDR10/HLG DRM, VSIF forwarding, TX privacy/audio-src/vol), V3 HW `aspect_mode`, DV/LLDV telemetry, CJC8988 (`P0.6` mic detect), 3-way HW audio mixer, UAC OUT playback (including `ms2131s-6ch`), 4-alt/6ch UAC IN, `640x360`, HS MJPEG `1440p30`, zigzag Q-table, `0x018040` serial preservation. |

### Tested Hardware Photos

| Chip | Device | Photo |
|---|---|---|
| `MS2130` | Hagibis USB 3.0 HDMI capture dongle (`345f:2130`) | <img src="images/boards/ms2130-hagibis-ext.jpg" alt="MS2130 Hagibis dongle" height="220"> |
| `MS2131` | Hagibis USB 3.0 HDMI loop-out capture card (`345f:2131`) | <img src="images/boards/ms2131-hagibis-ext.jpg" alt="MS2131 Hagibis loop-out card" height="220"> |
| `MS2130S` | LANStar 4K 60Hz U3 PLUS capture dongle (`345f:2132`) | <img src="images/boards/ms2130s-lanstar-u3plus-ext.jpg" alt="MS2130S LANStar U3 PLUS dongle" height="220"> |
| `MS2131S` | Generic MS2131S loop-out box (`345f:2133`) | <img src="images/boards/ms2131s-generic-loopout-ext.jpg" alt="MS2131S generic loop-out box" height="220"> <img src="images/boards/ms2131s-generic-loopout-top.jpg" alt="MS2131S V1.2 PCB top" height="220"> <img src="images/boards/ms2131s-generic-loopout-soc.jpg" alt="MS2131S SoC macro" height="220"> |
| All | Verified MS213x hardware lineup | <img src="images/boards/ms213x-tested-family.jpg" alt="Verified MS213x capture boards lineup" height="260"> |

Notes on SPI NOR flash capacity:

- All four chips copy firmware from external SPI NOR into internal code SRAM at reset (`64 KiB` on V2, `96 KiB` on V3) and do not execute in place (no XIP).
- Larger SPI NOR chips (such as `256 KiB`, `512 KiB`, or `1 MiB`) do not expand executable code size. They only provide space for persistent SPI NVS (`>= 128 KiB` on V2 at `0x10000..0x11FFF`, `>= 256 KiB` on V3 at `0x1D000..0x1EFFF`) and V3b OSD splash slots (`0x1A000..0x217FF`).
- Boards with undersized SPI flash run `libre213x` normally, except `config save` refuses to write NVS (`last_err = 2`, `NVS_ERR_FLASH_SIZE`).
- To build firmware images from source for your board, see [README.md](../README.md#build) and [firmware/README.md](../firmware/README.md).

## Photo Checklist for Board Submissions

If you open a board to confirm its SoC, SPI flash IC, SDRAM, or audio codec markings, take clear photos before reassembling the case.
See [docs/images/boards/README.md](images/boards/README.md) for the exact naming convention (`<chip>-<board-slug>-top.jpg`, etc.), lighting, and framing guide.

Required shots:

- [ ] Exterior view showing all HDMI, USB, and 3.5 mm ports (`<chip>-<board-slug>-ext.jpg`)
- [ ] Full top side of PCB, shot straight-on (`<chip>-<board-slug>-top.jpg`)
- [ ] Full bottom side of PCB, shot straight-on (`<chip>-<board-slug>-bottom.jpg`)
- [ ] Macro close-up of the main MacroSilicon SoC markings (`<chip>-<board-slug>-soc.jpg`)
- [ ] Macro close-up of the 8-pin SPI NOR flash IC markings (`<chip>-<board-slug>-flash.jpg`)
- [ ] Macro close-up of audio codec (`CJC8988` / `ES7240`) or auxiliary ICs if present (`<chip>-<board-slug>-codec.jpg`)

## Board Report Template

Copy and fill out this template when reporting a newly tested board or hardware quirk:

````markdown
## Board Report

- **Board name / retail model**:
- **Form factor and ports**: (e.g. aluminum dongle / loop-out box, HDMI IN, HDMI OUT, USB-A/USB-C, 3.5 mm jacks)
- **Detected chip**: (MS2130 / MS2131 / MS2130S / MS2131S)
- **USB VID:PID**: (e.g. `345f:2133`)
- **SPI flash size (`ms213xtool flash dump` reported_size)**: (bytes)
- **SPI flash IC marking (if opened)**: (e.g. W25Q80DV, GD25Q40, etc.)
- **Audio codec / auxiliary ICs (if opened)**: (e.g. CJC8988, ES7240, none)
- **PCB photos**: (filenames following `docs/images/boards/README.md`, do NOT upload raw flash dumps)

### `ms213xtool list`

```text
<paste output>
```

### `ms213xtool status`

```text
<paste output>
```

### `ms213xtool doctor`

```text
<paste output>
```

### `lsusb -v` Summary

```text
<paste bcdUSB, idVendor, idProduct, iProduct, wMaxPacketSize, wDescriptorLength lines>
```

### `ms213xtool image inspect backup.bin`

```text
<paste header/target/container output after verifying your backup locally>
```

### Test Results

- **Firmware built and tested**: (preset or custom options from `meson_options.txt`)
- **USB link speed**: (SuperSpeed 5000M / High-Speed 480M)
- **Video formats tested (`v4l2-ctl --list-formats-ext`)**: (YUY2 / MJPEG / NV12 / RGB24)
- **HDMI loop-out / dynamic EDID (MS2131 / MS2131S)**: (pass / fail / N/A)
- **Audio (HDMI UAC / 3.5 mm codec / SPDIF)**: (pass / fail / N/A)
- **Notes / quirks**: (GPIO differences, thermal behavior, USB-C orientation, etc.)
````
