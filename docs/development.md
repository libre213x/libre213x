# Development

Developer workflow for building `libre213x` firmware and `ms213xtool`, enforcing SDCC static audits, running offline tests, debugging live hardware, and triaging regressions.
See [hardware.md](hardware.md) and [registers.md](registers.md) for silicon architecture and register definitions.

## Toolchain and Repository Layout

Meson drives the full build, combining SDCC 4.6.0 for 8051 firmware targets, Cargo for `ms213xtool` and the firmware test runner, and Python 3 for image packing and static audits.

### Dependencies

Install these required and optional tools before configuring a build directory:

- **8051 firmware**: SDCC 4.6.0 (`sdcc`, `sdas8051`, `sdld`, `sdobjcopy`, and `lib/huge`)
- **Build system**: Meson >= 1.1, Ninja, Python 3 (standard library only)
- **Host CLI and tests**: Rust / Cargo (`Cargo.toml` workspace) and Linux `libudev-dev` (skipped with `-Dhost=disabled`)
- **Optional verification tools**: `edid-decode` (`v4l-utils`, used by static checks when present), `v4l2-ctl`, `v4l2-compliance`, `ffmpeg`, `arecord`, `alsabat`, `flashrom`, `uhubctl`

### Directory Layout

Firmware sources, the Rust host CLI, offline 8051 emulation tests, and packaging scripts live in separate top-level directories:

```text
libre213x/
  Cargo.toml                   Rust workspace (host, tests)
  meson.build                  Top-level build (firmware, host, udev, tests)
  meson_options.txt            6 presets and single-image compose options
  firmware/
    src/                       8051 C/ASM modules (HOME, BANK0, BANK1)
      crt/crt_ms213x*.asm      DPTR-only startup (V2 flat / V3 banked SFR 0xFF)
    include/*.h                Chip, DWC3, and policy headers
    data/                      Declarative JSON specs and no-signal.png splash
  host/
    Cargo.toml                 Single ms213xtool crate (proto, hid, chip, cli)
    src/                       Rust library and ms213xtool CLI binary
    udev/71-libre213x.rules    Linux udev rules for non-root USB/HID access
  tests/
    Cargo.toml                 Offline firmware test runner (ms213x-test, publish = false)
    src/                       8051 CPU/peripheral models, suites, and fwtool
    gate2_probes.rs            Integration probes
    hw/                        Hardware verification runner (suite: tools)
    test_check_static.py       Unit tests for tools/check_static.py
  tools/
    mkimage.py                 Build-time 3C C3 V2/V3a/V3b packer and MSCF stamper
    check_static.py            Build-time binary, map, ISR, BSEG, and EDID auditor
    gen_fw_data.py             JSON-to-C header generator
    iq_verify.py               Zero-dependency image quality and A/V sync verifier
  web/                         Static browser flasher, config, patcher, and test-pattern.html (libre213x.org)
  docs/                        Hardware, register, pipeline, and developer docs
```

## Build and Test Workflow

A default Meson build compiles `ms213xtool` (Rust 1.85 MSRV), builds all 6 firmware presets into `build/artifacts/`, runs static checks, and executes the 8051 emulator suite.
GitHub Releases also attach prebuilt `ms213xtool` binaries for 6 OS/arch targets (`x86_64`/`aarch64` Linux, `aarch64`/`x86_64` macOS, `x86_64`/`aarch64` Windows).

### Common Build Commands

Choose a full preset build, a subset build, a custom single-image composition, or a host/firmware-only build:

```sh
# Full build (host CLI + 6 firmware presets)
meson setup build && meson compile -C build && meson test -C build
cargo install --path host

# Subset of presets
meson setup build-fast -Dpresets=ms2131,ms2131s && meson compile -C build-fast && meson test -C build-fast

# Custom single image (see meson_options.txt)
meson setup build-custom -Dchip=ms2131s -Dxu=true -Dspdif=true \
  -Dnosig=hold_stream -Dsplash=path/to/splash.png -Dname=my-ms2131s
meson compile -C build-custom && meson test -C build-custom

# 6ch S-series image (16-bit: -Duac_6ch=true, 24-bit: -Duac_6ch_24bit=true)
meson setup build-6ch -Dchip=ms2131s -Duac_6ch=true && meson compile -C build-6ch && meson test -C build-6ch

# Firmware-only (no Rust/Cargo) / Host-only (no SDCC)
meson setup build-fw -Dhost=disabled && meson compile -C build-fw && meson test -C build-fw
meson setup build-host -Dfirmware=disabled && meson compile -C build-host && meson test -C build-host

# Direct Cargo unit tests
cargo test
cargo test -p libre213x-tests
```

### Build Options

All Meson options are declared in [meson_options.txt](../meson_options.txt).
Global options control which components and presets are built:

| Option | Values / Default | Purpose |
|---|---|---|
| `-Dhost` / `-Dfirmware` | `auto`, `enabled`, `disabled` | Toggle Rust `ms213xtool` or SDCC 8051 firmware builds |
| `-Dpresets` | Array of the 6 preset names | Select presets built when `-Dchip=none` |
| `-Dcargo_profile` | `release` (default), `debug` | Cargo build profile for `ms213xtool` |
| `-Dcargo_offline` | `false` / `true` | Pass `--frozen` to Cargo |
| `-Dsdcc_lib_huge` | Path (auto-detected if empty) | Override SDCC huge-model library directory |
| `-Dinstall_firmware` | `false` / `true` | Install `.bin` images into `datadir/libre213x/firmware` |

Set `-Dchip` to a chip name to compose a single custom firmware image using these feature flags:

| Option | Values / Default | Purpose |
|---|---|---|
| `-Dchip` | `none`, `ms2130`, `ms2131`, `ms2130s`, `ms2131s` | Compose a single custom image using the options below |
| `-Dxu` | `false` / `true` | Enable UVC Extension Unit (with `-Dchip`) |
| `-Dosd` / `-Dsplash` | `false` / `<file>` | Enable V3b flash OSD splash or embed a custom PNG/4bpp file (S-series only) |
| `-Dspdif` | `false` / `true` | Enable SPDIF/I2S digital audio output by default |
| `-Duac_6ch` / `-Duac_6ch_24bit` | `false` / `true` | Expose 6ch (5.1) 16-bit or 24-bit UAC Alt 1 + 6ch EDID (S-series only) |
| `-Duac_out` | `false` / `true` | Expose UAC 1.0 Audio OUT to CJC8988 headphone DAC (`ms2131s` only) |
| `-Dnosig` | `colorbar`, `hold_stream`, `hud` | No-signal policy (`hud` is V3-only and mutually exclusive with `-Dosd`/`-Dsplash`) |
| `-Draw_bypass` | `0..3` | Raw bypass bitmask (`bit 0` = VEHC / 1:1 bypass, `bit 1` = raw 4:2:2 / RGB24, `3` = both) |
| `-Dname` | String | Override composed firmware artifact basename (without `.bin`) |

### Built-In Presets

Default builds generate 6 firmware images in `build/artifacts/`.
Custom combinations (such as `-Duac_6ch_24bit=true`, `-Dnosig=hold_stream`, `-Dspdif=true`, `-Draw_bypass=3`, or `-Dsplash=<file>`) are composed with `-Dchip=<ms2130|ms2131|ms2130s|ms2131s>`.

| Image | Chip | Layout | Features |
|---|---|---|---|
| `ms2130.bin` | MS2130 | V2 flat | YUY2/MJPEG, `640x360`, V2 HW aspect, UVC XU, runtime config/EDID/nosig, SPI UID, NVS, boot-loop guard |
| `ms2131.bin` | MS2131 | V2 flat | +HDMI TX, `TX_VSIF_PASSTHROUGH`, CJC8988, runtime SPDIF, `640x360`, UVC XU, SPI UID, NVS |
| `ms2130s.bin` | MS2130S | V3b (+OSD) | +NV12/RGB24, V3 HW aspect, raster Q-table, UVC XU, V3b OSD splash, AV pattern gen, live OSD, NVS |
| `ms2131s.bin` | MS2131S | V3b (+OSD) | +HDMI TX, CJC8988, 48 MHz CPU, runtime SPDIF, V3 HW aspect, UVC XU, V3b OSD splash, UAC OUT, mixer, AV pattern gen, live OSD, NVS |
| `ms2131s-6ch.bin` | MS2131S | V3b (+OSD) | 6ch (5.1) 16-bit UAC IN Alt 1 + 6ch EDID, UAC OUT, V3 HW aspect, UVC XU, V3b OSD splash, NVS |
| `ms2131s-hud.bin` | MS2131S | V3a | Live no-signal diagnostic HUD overlay (mutually exclusive with OSD), UVC XU, UAC OUT, NVS |

### Test Suites and Emulator Subcommands

`meson test` registers three suites (`host`, `firmware`, and `tools`) that can be filtered by suite or test name:

```sh
meson test -C build --suite host --suite tools
meson test -C build fw-static-ms2131s fw-m5-ms2131s
meson test -C build fw-m1-ms2131 fw-m2-ms2131 fw-m3-ms2131
meson test -C build fw-cfg-ms2131s fw-flash-ms2131s fw-codec-ms2131s
```

The built-in 8051 test runner (`build/ms213x-test`) exposes nine verification modes:

| Subcommand | Coverage |
|---|---|
| `m1` | V2 boot, USB enumeration, HID, colorbar streaming, CRT guards |
| `m2` | V2 HDMI RX, PHY IREG, EDID, telemetry, preemption |
| `m3` | V2 MJPEG, scaler, UAC/ACR/AUPLL, HDMI TX/DDC |
| `m4` | Cross-target stress (lock, format switches, zlen bursts, hotplug, loop EDID, 4-vector IRQ HID) |
| `m5` | V3 banked core, banking IRQ fault injection, negative Report-0 flash safety, 2-stage scaler, V3 HW aspect, NV12/RGB24, 4-alt UAC, V3b OSD |
| `cfg` | `MSCF` patching, `0xA0` config/NVS, raw bypass, UVC XU CS 1..16, TX/privacy E2E |
| `flash` | USB reflashing, `0xFC` recovery, `P2.1` cold-boot, NVS rollover and power-cut |
| `codec` | MS2131 (`--v2`, `P2.1`) and MS2131S (`P0.6`) CJC8988 bit-banged I2C and mic-jack debounce |
| `xcheck-banked` | Cross-checks the banked 8051 CPU core against `ucsim_51` (`s51`) |

Emulator regression tests and TX/privacy end-to-end tests run automatically under `cargo test -p libre213x-tests` and `meson test`.

## Segment Placement and Static Audits

Every firmware target is compiled with `--opt-code-size --norestartseqatomics --Werror` (zero warnings) and audited by [check_static.py](../tools/check_static.py) before packaging.

### Code Segment Placement

Modules are partitioned across `HOME` (always-mapped and ISR-reachable code) and upper banks `BANK0` / `BANK1` on V3 targets.

| Segment | Compiler Flags | Modules (`meson.build`) |
|---|---|---|
| `HOME` (startup / main) | `--model-large` (V2) / `--model-huge` (V3) | `crt_ms213x*.asm`, `main.c`, `board.c`, `reg_ops.c`, plus `board_init.c`, `mjpeg.c`, and `edid.c` (`CONST` in `HOME`) on V3 |
| `HOME` (ISR-reachable) | `--nooverlay` (0 `OSEG`, `MS_NONBANKED`) | `irq.c`, `sfr_win.c`, `spi.c`, `dwc3.c`, `usb.c`, `usb_desc.c`, `cfg_blob.c`, `cfg.c`, `hid.c`, `uvc.c`, `uac.c`, `testgen_isr.c` and `testgen_isr_asm.asm` (V3) |
| `BANK0` (V3) / flat (V2) | V3: `--codeseg BANK0 --constseg BANK0_CONST` | `video_v2.c`/`video_v3.c`, `scaler_v2.c`/`scaler_v3.c`, plus `board_init.c`, `video_common.c`, `mjpeg.c`, `cfg_nvs.c` (V2), `dwc3_init.c`, `audio_v3.c` (V3), `osd.c` (V3b) or `hud.c` (`-Dnosig=hud`), `edid_filter.c` (TX) |
| `BANK1` (V3) / flat (V2) | V3: `--codeseg BANK1 --constseg BANK1_CONST` | `hdmi_rx.c`, `edid.c` (`CONST` in `HOME` on V2), `audio_common.c`, `audio_v2.c`, `codec_v2.c` (MS2131), plus `video_common.c`, `cfg_nvs.c`, `testgen.c` and `testgen_asm.asm` (V3), `codec_cjc8988.c` (MS2131S), `hdmi_tx.c` (TX) |

### Memory and Bank Budgets

[check_static.py](../tools/check_static.py) fails the build if any binary, bank, or RAM segment exceeds these limits.

| Metric | Limit | Notes |
|---|---|---|
| V2 code size | `0 < code_len <= 0xFC00` | Must also satisfy `code_len != 0x8000` |
| V3 `HOME` | `HOME + GSINIT* + CSEG + CONST + XINIT <= 0x8000` | Must fit inside lower 32 KiB common bank |
| V3 `BANK0` | `[0x08000, 0x0FFD0)` | Reserves 48 B for `B0:FFD0..FFFF` mirror of `C:7FD0..7FFF` |
| V3 `BANK1` | `[0x18000, 0x20000)` | Upper 32 KiB bank 1 |
| V3 `.bin` size | Exact `98,356` B (V3a) or `116,736` B (V3b) | Verified against `3C C3` container geometry |
| XDATA globals | `s_XSEG + l_XSEG + l_XISEG <= 0x1F00` | Protects fixed XRAM mirrors at `0x1F00..0x21FF` |
| Paged XDATA | `l_PSEG == 0` | Prevents `MOVX @Ri` from toggling `P2` SPI/I2C pins |
| Bit segment | `l_BSEG <= 16` bits (`l_BSEG_BYTES <= 2` B) | Bounds `DATA` bit-addressable consumption |
| Free IRAM stack | `0x100 - __start__stack >= 80` B | Enforced by `MIN_FREE_STACK_BYTES = 80` |

### ABI, Instruction, and ISR Rules

Static audits enforce instruction, linker-symbol, pointer, and interrupt-safety invariants on every image:

- **Zero `MOVX @Ri` instructions**: Opcodes `0xE2`, `0xE3`, `0xF2`, and `0xF3` are forbidden across all code to protect `P2` SPI CS# and codec I2C lines.
- **V3 `SFR 0xFF` discipline**: Zero reads and exactly 4 CRT writes to write-only `SFR 0xFF`.
- **Pointer and endianness discipline**: Always qualify pointers (`__xdata`, `__code`, `__idata`). Never cast byte buffers to `uint16_t *` or `uint32_t *` (use `get_le16_x`, `put_le16_x`, and helpers from [ms213x.h](../firmware/include/ms213x.h)).
- **ISR vector residency**: All 4 vectors (`0x0003` `_usb_isr`, `0x000B` `_timer0_isr`, `0x0013` `_int1_isr`, `0x001B` `_fps_lock_irq`) must live in `HOME`.
- **Leaf ISRs**: `_timer0_isr`, `_int1_isr`, and `_fps_lock_irq` must have 0 function calls and 0 `OSEG`.
- **`_usb_isr` call tree**: Every reachable function must reside in `HOME`, compile with `--nooverlay` (`fw_isr_srcs`, `MS_NONBANKED`), use 0 `OSEG`, call 0 `__*` SDCC helpers, and never call NVS or 4 KiB flash write/erase routines (`_nvs_do_save`, `_nvs_do_reset`, `_spi_erase_4k_only`, etc.).
- **Config, EDID, and container checks**: `_ms_cfg_default` CRC-16 matches, `MS_CAP_FLASH_SAVE` (`0x10`) is set in `cap_flags`, `_fallback_edid` passes `edid-decode --check` with 0 warnings/failures, and `3C C3` container sums roundtrip.

The linker and assembly audit also forbids these SDCC symbols:

| Category | Forbidden Symbols |
|---|---|
| Stock CRT and banking | `crtpagesfr`, `crtxinit`, `crtxclear`, `crtxstack`, `crtbank`, `__XPAGE` |
| Generic pointer helpers | `_gptrget`, `_gptrgetc`, `_gptrput` |
| Atomics and software stack | `sdcc_atomic_exchange`, `__reentrant`, `_bp`, `_spx` |

Inspect linker memory usage directly from `.mem` and `.map` outputs:

```sh
cat build/ms2131.mem
rg '^(HOME|CSEG|CONST|XINIT|BANK0|BANK1|XSEG|XISEG|PSEG|BSEG|DSEG|ISEG|OSEG)\b' \
  build/ms2131s.map
```

## Live Debugging with `ms213xtool`

Install Linux udev rules per [README.md](../README.md#usage) for non-root USB and HID access.
Use global selection flags on multi-device hosts and check exit codes in scripts:

| Global Flag | Purpose |
|---|---|
| `--port <PORT>` / `--path <DEV>` | Select unit by USB port topology or OS device path |
| `--index <N>` | Select unit by zero-based enumeration index |
| `--vid <HEX>` / `--pid <HEX>` | Filter by USB vendor or product ID |
| `--serial <STR>` | Match exact USB serial string |
| `--json` | Emit JSON (`status -w --json` streams NDJSON) |

| Exit Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Device or operation error |
| `2` | CLI usage error |
| `3` | Missing or ambiguous device |

### Telemetry and Register Peeking (`status`, `reg`)

Use `status` to inspect device metadata and live telemetry (reads the safe 64 B `0x1F20..0x1F5F` mirror on open firmware, or static info on stock and recovery devices).
Use `reg read` to inspect raw `xdata`, `idata`, and whitelisted `sfr` addresses:

```sh
ms213xtool list
ms213xtool doctor

# Device info + safe live telemetry (reads 64 B 0x1F20..0x1F5F mirror on open FW, static info on stock/recovery)
ms213xtool status
ms213xtool status -w 100 --json
ms213xtool status --changes --json      # Emit only on initial sample + state change

# Read-only telemetry event watcher with optional hook command
ms213xtool watch --interval 100 --json
ms213xtool watch --exec 'echo "$MS213X_EVENT"' --count 5

# Full MMIO dump (refused during active capture unless --force, warns if -w < 200 ms on stock)
ms213xtool status --full
ms213xtool status --full --force -w 500

# Raw XDATA, IDATA, and whitelisted SFR reads
ms213xtool reg read xdata 0xFF00 4      # CHIP_ID (A7/B7 13 0A or C7 13 0A)
ms213xtool reg read xdata 0xE0BC 4      # HDMI_STS (LE32)
ms213xtool reg read xdata 0xFC80 20     # V3 VEHC
ms213xtool reg read sfr 0xC7            # SPIM_CFG (0xD0 ready)
ms213xtool reg read sfr 0xFC            # V3 CPU_CLK_SFR (0=24MHz, 1=48MHz)
ms213xtool reg read idata 0x00 32
```

`ms213xtool reg write` runs in **dry-run mode by default** (pass `--apply` to commit and `--mask <HEX>` for read-modify-write).
Write guards enforce two safety tiers:

| Guard Level | Protected Targets |
|---|---|
| Rejected unconditionally | `idata`, non-writable SFRs (such as `0xFF`) |
| Requires `--force` | `0xE000..0xEFFF`, clearing `PIN_MUX[4]` (`0xF01F`), `0x1FD0..0x1FFF`, `XRAM_REENUM_FLAG`, `0xDDFF = 0x5A`, `P2`/`P3`/`SPIM_*`, recovery mode |

```sh
ms213xtool reg write xdata 0xF01D 0x00 --mask 0x0F          # dry-run preview
ms213xtool reg write xdata 0xF01D 0x00 --mask 0x0F --apply  # commit + readback
```

### Runtime Config, TX/Privacy, Mixer, Pattern, OSD, and Live EDID

Live settings take effect immediately in RAM and revert on replug unless persisted to SPI NVS with `config save` (open firmware only). Transient TX/capture blanking and AVMUTE flags always boot cleared.

```sh
# Runtime config and persistent SPI NVS
ms213xtool config get
ms213xtool config set nosig_mode hold_stream
ms213xtool config set deinterlace bypass
ms213xtool config set low_latency genlock       # Low-latency genlock
ms213xtool config preset hsdaoh
ms213xtool config save
ms213xtool config reset-saved
ms213xtool config diff
ms213xtool config export profile.toml
ms213xtool config import profile.toml
ms213xtool config reset

# HDMI TX loop-out and capture privacy controls
ms213xtool tx                                    # Read-only live TX/privacy state
ms213xtool tx blank                              # Blank both (matching solid white #FFFFFF / 0x04)
ms213xtool tx blank blue                         # Blank both (matching solid blue #0000FF / 0x01)
ms213xtool tx blank #000040 --mute-audio         # Custom loop-out RGB + audio mute
ms213xtool tx blank --cap-pattern colorbar       # 8-color SMPTE (0x08) on USB capture
ms213xtool tx blank off                          # Unblank both outputs
ms213xtool tx audio-src mic                      # MS2131S: replace TX audio with 3.5 mm mic
ms213xtool tx audio-vol -6dB --swap-lr off       # TX audio attenuation / mute / swap
ms213xtool tx hdr strip                          # Strip HDR10/HLG DRM on loop-out
ms213xtool tx dvi force                          # Force DVI RGB loop-out

# Audio mixer, test patterns, and live OSD
ms213xtool mixer set capture mix
ms213xtool config save
ms213xtool pattern smpte
ms213xtool osd upload brb.png --dither

# Live EDID (stages 0x2100..0x21FF + 0xA0 0x05 + HPD pulse)
ms213xtool edid presets
ms213xtool edid read live_edid.bin && edid-decode --check live_edid.bin
ms213xtool edid write --preset 1080p60-2ch --hold-ms 200
ms213xtool edid write custom_edid.bin --hold-ms 200
ms213xtool edid pulse --hold-ms 250
ms213xtool edid restore
```

### Offline Image Inspection and Patching

`image inspect` and `image patch` operate purely on local `.bin` files with zero USB access.

```sh
ms213xtool image inspect build/artifacts/ms2131s.bin --extract-edid fw_edid.bin
ms213xtool image patch build/artifacts/ms2131s.bin custom.bin \
  -s nosig_mode=hold_stream -s deinterlace=bypass --edid custom_edid.bin \
  --splash logo.png --splash-fit contain --splash-dither
```

## Backup, Flashing, and Recovery

Always capture and hash a full SPI flash backup before writing new firmware.
`ms213xtool flash write` performs 4 KiB sector-only erases (preserving V2 `0x00FC40..0x00FFFF` 8-byte binary `0..9` serials, V3 `0x018040..0x018FFF` 16-byte ASCII `'0'..'9'` serials across V3a and V3b after SHA-256 verification, and OSD slots) and verifies 100% SHA-256 readback.

1. **Back up SPI flash via recovery mode** (preserves serials and OSD slots):

   ```sh
   ms213xtool flash dump backup.bin --recovery
   sha256sum backup.bin > backup.sha256
   ```

2. **Preview and flash** with backup verification and cold reboot:

   ```sh
   ms213xtool flash write --dry-run --backup backup.bin --reboot build/artifacts/ms2131s.bin
   ms213xtool flash write --backup backup.bin --reboot build/artifacts/ms2131s.bin
   ```

3. **Recover a parked `345f:0001` or bricked board** (if bricked, hold SPI pin 2 `SO` to GND on plug-in, then release):

   ```sh
   ms213xtool flash write --in-recovery --no-backup-check --reboot backup.bin
   ```

4. **Restore with an external 3.3 V SPI programmer** (disconnect USB completely first, never use 5 V logic):

   ```sh
   flashrom -p ft2232_spi:type=2232H,port=B,divisor=4 -w backup.bin
   flashrom -p ft2232_spi:type=2232H,port=B,divisor=4 -v backup.bin
   ```

## Linux Hardware Verification

Use standard Linux V4L2, DRM/I2C, and ALSA tools to validate capture stability, pixel fidelity, EDID reliability, and audio quality on real hardware.
When measuring video color accuracy or full/limited quantization range, discard at least 45 settling frames after `STREAMON`.

### USB Enumeration and Kernel Logs

Verify USB speed, descriptors, endpoints, and kernel warnings after enumeration:

```sh
lsusb -v -d 345f:2133 | rg 'bcdUSB|idVendor|idProduct|iProduct|iSerial|bEndpointAddress|wMaxPacketSize'
dmesg -T --level=err,warn | rg -i 'usb|xhci|uvcvideo|hid|snd-usb-audio|345f|534d' || true
```

### V4L2 Compliance, Cadence, Raw YUYV, and MJPEG

Run `v4l2-compliance`, frame-delta soak tests, raw `YUYV` signal-stats capture, and `MJPEG` decode checks:

```sh
v4l2-ctl -d /dev/video0 --list-formats-ext
v4l2-compliance -d /dev/video0 -v -E
v4l2-compliance -d /dev/video0 -s 60 -E
v4l2-compliance -d /dev/video0 -f 30 -E
v4l2-ctl -d /dev/video0 --stream-mmap=4 --stream-count=600 --verbose --stream-show-delta-now
v4l2-ctl -d /dev/video0 --set-fmt-video=width=1920,height=1080,pixelformat=YUYV \
  --set-parm=60 --stream-mmap=4 --stream-skip=45 --stream-count=60 --stream-to=cap.yuyv
ffmpeg -f rawvideo -pix_fmt yuyv422 -s 1920x1080 -r 60 -i cap.yuyv -vf signalstats -f null -
ffmpeg -v error -f v4l2 -input_format mjpeg -video_size 1920x1080 -framerate 60 \
  -i /dev/video0 -frames:v 120 -c:v copy cap.mjpeg && ffmpeg -v error -i cap.mjpeg -f null -
```

### Precision Image Quality and A/V Sync Verification (`iq_verify.py`)

Pair `web/test-pattern.html` (fullscreen on the HDMI source) with `tools/iq_verify.py` (zero third-party Python dependencies) to measure quantization crush/clip, BT.601/BT.709 matrix drift, hidden downscaling, edge ringing, frame drops/tearing, bit-exact `hsdaoh` PRNG, and A/V sync offset:

```sh
python3 tools/iq_verify.py --help
python3 tools/iq_verify.py self-test
```

### EDID and DDC Reliability Soak

Validate the exposed HDMI EDID and soak DDC reads over I2C:

```sh
edid-decode --check /sys/class/drm/card1-HDMI-A-1/edid
edid-decode -a /dev/i2c-X --i2c-test-reliability duration=60,sleep=50
```

### UAC / ALSA Capture and Loopback SNR

Record 2ch/6ch PCM formats and measure analog/HDMI loopback SNR and latency with `alsabat`:

```sh
arecord -l
arecord -D hw:CARD=MS213x,DEV=0 -f S16_LE  -r 48000 -c 2 -d 5 aud_48k_2ch.wav
arecord -D hw:CARD=MS213x,DEV=0 -f S24_3LE -r 96000 -c 2 -d 5 aud_96k_2ch.wav
arecord -D hw:CARD=MS213x,DEV=0 -f S16_LE  -r 48000 -c 6 -d 5 aud_48k_6ch.wav
alsabat -P plughw:HDMI,0 -C plughw:MS213x,0 -f dat -F 997 -n 3s -k 3.0 --snr-db=60
alsabat -P plughw:HDMI,0 -C plughw:MS213x,0 -f dat --roundtriplatency
```

## Failure Triage

Match observed build, USB, video, or audio symptoms to their root cause and remediation below.

### Build and Static Audit Failures

Use these checks when `meson compile` or `check_static.py` rejects a firmware build.

| Failure Signature | Likely Root Cause | Check | Fix |
|---|---|---|---|
| `MOVX @Ri` or `l_PSEG != 0` | `__pdata` or stock SDCC `crtxinit` pulled in (toggles `P2` SPI/I2C) | Check `.map` for `PSEG`, `crtpagesfr`, or `crtxinit` | Use `__xdata` only and keep `crt_ms213x*.rel` overriding startup |
| `_gptr*`, ISR `OSEG`, or `__*` helper | Unqualified pointer or missing `--nooverlay` / runtime math in `_usb_isr` | Grep `.asm` for reported function | Qualify pointers (`__xdata`/`__code`/`__idata`), add TU to `fw_isr_srcs`, avoid div/mul in ISRs |
| V3 `SFR 0xFF` or `BANK0 > 0x0FFD0` | C code touched `0xFF`, or `BANK0` spilled into 48 B `B0:FFD0..FFFF` mirror | Inspect `BANK0` end in `.map` | Never touch `0xFF` in C and keep `BANK0 <= 0x0FFD0` |
| `free_stack < 80`, `l_BSEG > 16`, or `XRAM > 0x1F00` | Too many `DATA`, `IDATA`, `__bit`, or `XSEG` symbols | Inspect `.mem` and `.map` | Move buffers to `static __xdata`, tables to `const __code`, flags to `uint8_t` bitmasks |

### USB, Flash, and Telemetry Issues

Diagnose recovery-mode access, stock SPI lockups, and host polling overhead.

| Failure Signature | Likely Root Cause | Check | Fix |
|---|---|---|---|
| No `/dev/hidraw*` in `345f:0001` recovery | Stock or `< v0.7.2` recovery has `bNumEndpoints = 0` (`libre213x >= v0.7.2` adds EP `0x84`) | `lsusb -d 345f:0001` | Expected on stock / `< v0.7.2`. Install udev rules so `ms213xtool` uses raw USB EP0 |
| Stock MS2130S wedges on SPI read | Boots with `PIN_MUX = 0x00`, `SPIM_CFG = 0x10`, `P3.2 = 1` | Read `0xF01F` and `SFR 0xC7` | Power-cycle, then run `ms213xtool flash dump backup.bin --recovery` or use `flashrom` |
| Frame drops on V2 during `ms213xtool status` | `--full` MMIO polling saturates 24 MHz CPU | Check if `--full` was passed | Use default `ms213xtool status` (reads 64 B `0x1F20..0x1F5F` mirror) |

### Video Pipeline and HDMI TX Issues

Isolate HDMI lock, UVC framing, SDRAM bandwidth, deep-color timing, color range, and loop-out TX faults.

| Failure Signature | Likely Root Cause | Check | Fix |
|---|---|---|---|
| Colorbars / no HDMI lock | 5 V missing, HPD low, or EDID mismatch | Read `0xF024` (5 V) and `0xE000` (HPD) | Confirm `0xF024 == 1`, pulse HPD (`ms213xtool edid pulse`), validate EDID |
| Frame 0 has `V4L2_BUF_FLAG_ERROR` | UVC header ERR bit set (`0xCC` vs `0x8C`) | `v4l2-ctl --verbose` | Verify `UVC_HDR_ACTIVE = 0x00008C0C` in `uvc.h` |
| Black screen after UVC format switch | `ISO_PKT_SIZE16 = 0x80` written after `ISO_CTL = 0x80` or stale `LINK_TRB` | Read `0xF120..2B` (V2) / `0xF720..2B` (V3) | Enforce stop order: `ENDTRANSFER` -> `ISO_PKT_SIZE16 = 0x80` -> `ISO_CTL = 0x80` -> rewrite `LINK_TRB` |
| V3 NV12 stalls at 0 fps on no-signal | Window 0 left in dual-buffer (`0xF5BF = 0x07`) without live HDMI | Read `0xF5BF` and `0xF06F` | Switch to single-buffer (`0xF5BF = 0x00`, `0x23`/`0x80`) |
| V2 horizontal tearing on ultrawide | Post-Stage-A SDRAM write rate `(in_pclk * win_w) / src_w > 170` Mpx/s | Check `in_pixclk` and `0xF606` | Clamp `sc_win_w` below 170 Mpx/s (e.g. 1280 for 3440x1440@60) |
| Wrong width on 10/12 bpc deep color | Reading raw TMDS `0xE184` instead of `0xE198` (`HTIMING1_LL`), or `IREG 0x03[6:5]` unset | Compare `0xE184` vs `0xE198` and `0xE0BC[31:28]` | Use `0xE198`/`0xE19C` and scale `in_timing.pixclk` by `8 / bpc` |
| Washed-out blacks or -1 LSB chroma | V2 `0xF039[4]` Full/Limited mismatch or neutral VEHC active (`0x00`) | Read `0xF039` and `0xF6BE..BF` / `0xFC8E..8F` | Verify `0xF039` (`0xB4` Full vs `0xA4` Limited) and `0x11` VEHC bypass |
| MS2131 HDMI TX blank when UVC idle | V2 FracPLL powered off while UVC stopped | Read `0xFB02..07` | Call `fracpll_pulse_on()` after TX unmute in `hdmi_tx.c` |

### Audio and SPDIF Issues

Debug high-sample-rate HDMI audio dropouts, 5.1 channel mapping, and SPDIF output gating.

| Failure Signature | Likely Root Cause | Check | Fix |
|---|---|---|---|
| Silent HDMI audio at 88.2..192 kHz | RX audio FIFO wedge (`0xE27C == 0x1D`) or AUPLL unlock (`0xFC01[4] = 1`) | Read `0xE27C`, `0xE364`, `0xFC01`, `0xFC16` | Keep `0xFC01[4] = 0` (`0x06`), kick PHY CDR `0x08`/`0x31`/`0x51`/`0x71` + pulse `0xE240[0]` |
| 6ch UAC missing on Windows or FC/LFE swapped | `usbaudio.sys` latches Alt 1, `dshow` forces 2ch, silicon default `0xF0BA = 0x32` is CEA-861 (`LFE, FC`) | `arecord -l`, read `0xF0B0` (`0x49`/`0x59`), `0xF0B9..BB` (`10 23 54`), `0xD2A2..A6` (`00`) | Flash `-6ch` or `-6ch24` build and use WASAPI (`libre213x` sets `0xF0BA = 0x23` SMPTE 5.1 by default) |
| No SPDIF on MS2131 pin 73 | `0xF01D[3:0] != 0`, `PIN_MUX[6:5]` set, or `0xD090 == 0x01` | Read `0xD090`, `0xF015`, `0xF01D..1F`, `0xE260` | Enable `spdif_out_mode = true` (or `-Dspdif=true` default) and verify `0xD090 = 0x02`, `0xF01D[3:0] = 0`, `0xE260[10:1] = 0` |
