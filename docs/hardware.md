# Hardware Architecture

Hardware architecture reference for the MacroSilicon MS2130 and MS2131 (V2), and MS2130S and MS2131S (V3) USB 3.0 HDMI capture SoCs.
This guide covers packaging, board GPIOs, 8051 memory and banking, indirect bus bridges, clock PLLs, hardware timers, and MMIO shifts between generations.

## Related Documentation

Use these companion references for register bitfields, pipeline programming, and host tooling.

| Document | Scope |
|---|---|
| [registers.md](registers.md) | 8051 SFRs, XDATA MMIO, DWC3 Window A, USB DMA RAM Window B, telemetry mirrors |
| [video-pipeline.md](video-pipeline.md) | Input staging, CSC/VEHC, scalers, SDRAM FRC, MJPEG, OSD/HUD |
| [audio.md](audio.md) | ACR, AUPLL, ASP, ASRC/mixer, UAC 2ch/6ch, SPDIF, CJC8988 codec |
| [edid-hdmi.md](edid-hdmi.md) | DWC HDMI RX, Gen3 PHY, deep color, HDR10, HDMI TX, EDID/DDC |
| [usb-hid-flash.md](usb-hid-flash.md) | DWC3 USB, UVC/UAC, HID protocol, `MSCF`, SPI flash, recovery |
| [development.md](development.md) | Build and test workflow, static audits, `ms213xtool` debugging, triage |

## System Block Diagram

All four chips combine a 24 MHz crystal clock root, an 8051 control MCU booting from external SPI NOR into internal code SRAM, a Synopsys DWC HDMI RX front-end, an external SDRAM framebuffer, and a Synopsys DWC3 USB 3.0/2.0 device controller.
The 100-pin variants (MS2131 and MS2131S) add an HDMI TX loop-out path, hardware DDC master, SPDIF/I2S outputs, and I2C control for an external CJC8988 audio codec.

```text
                       +-----------------------+
                       |   24 MHz XTAL Input   |
                       +-----------+-----------+
                                   |
        +--------------------------+--------------------------+
        |                          |                          |
        v                          v                          v
+---------------+        +-------------------+      +-------------------+
| V2 Int/Frac   |        |  8051 MCU Core    |      | DWC HDMI RX       |
| or V3 6x Frac |------->|  V2: 24 MHz       |      | (0xE000..0xEFFF,  |
| PLLs (0xD1xx) |        |  V3: 24 or 48 MHz |      |  24/384 MHz base) |
+---------------+        +----+----+----+----+      +---------+---------+
                              |    |    |                     |
         +--------------------+    |    +-----------+         | Video + Audio
         |                         |                |         v
         v                         v                |  +--------------+
+-----------------+     +--------------------+      |  | Input Stage  |
| Code SRAM       |     | XDATA Bus          |      |  | Scaler / OTG |
| V2: 64 KiB flat |     | 0x0000..0x7FFF RAM |      |  | VEHC / MJPEG |
| V3: 96 KiB bank |     | 0x8000..0x8FFF WIN |<-----+--+------+-------+
| (RAM-copy boot  |     | 0xD000..0xFFFF REG |      |         |
|  from SPI NOR)  |     +---------+----------+      |         v
+--------+--------+               |                 |  +--------------+
         ^                        |                 |  | External     |
         | SPI Master             | Window A/B      |  | SDRAM (FRC,  |
         | SFR 0xC7..0xCA         | SFR 0xD1..0xDE  |  | OSD, MJPEG)  |
+--------+--------+               v                 |  +------+-------+
| External        |     +--------------------+      |         |
| SPI NOR Flash   |     | Synopsys DWC3 USB  |<-----+---------+
| (P2.2 = CS#)    |     | + 64 KiB DMA RAM   |      |  USB Streamer
+-----------------+     +---------+----------+      |  (0xF100 / 0xF700)
                                  |                 |
                           USB 3.0 / 2.0            +-> HDMI TX Loop-Out
                                                    |   (MS2131 / MS2131S)
                                                    +-> ASP / SPDIF / I2S
                                                        + Ext Codec (I2C)
```

## Chip Matrix and Packaging

The MS213x family spans two silicon generations (V2 non-S and V3 S-series) and two packages (QFN-64 capture-only and LQFP-100 with HDMI loop-out and analog audio).

| Chip | USB ID | Chip ID (`0xFF00..0xFF02`) | CPU Clock | Code SRAM and Flash Layout | Key Hardware Features | Package |
|---|---|---|---|---|---|---|
| MS2130 | `345f:2130` | `A7`/`B7 13 0A` | 24 MHz | 64 KiB flat, V2 (`<= 0xFC00` B code) | YUY2, MJPEG, V2 HW aspect borders | QFN-64 |
| MS2131 | `345f:2131` | `A7`/`B7 13 0A` | 24 MHz | 64 KiB flat, V2 (`<= 0xFC00` B code) | +HDMI TX loop-out, HW DDC, SPDIF/I2S, CJC8988, 8 GPIO | LQFP-100 |
| MS2130S | `345f:2132` | `C7 13 0A` | 24 MHz | 96 KiB banked, V3a (98,356 B) / V3b (116,736 B) | +NV12, RGB24, 6ch UAC, raster Q-table, V3b OSD, V3 HW aspect (`stretch`/`aspect`/`native 1:1`) | QFN-64 |
| MS2131S | `345f:2133` | `C7 13 0A` | 48 MHz | 96 KiB banked, V3a (98,356 B) / V3b (116,736 B) | +NV12, RGB24, 6ch UAC, V3 HW aspect (`stretch`/`aspect`/`native 1:1`), HDMI TX, CJC8988, 10 GPIO | LQFP-100 |

### Die Identification

The `CHIP_ID` bytes at `0xFF00..0xFF02` identify only the silicon generation (`A7`/`B7 13 0A` on V2, `C7 13 0A` on V3) and do not distinguish QFN-64 from LQFP-100 packages.
The range `0xDF00..0xDF0F` floats `0xFF` on all four chips.

Boot status, code remap, reset control, and CPU clock selection move from XDATA on V2 to 8051 SFRs on V3 (where `0xFF10..0xFF13` is undecoded and reads `FF FF FF FF`):

| Function | V2 XDATA (`0xFF10..0xFF13`) | V3 SFR | Values |
|---|---|---|---|
| Boot status (read-only) | `0xFF10` (`0x02`) | `SFR 0xFD` (`0x02`) | `0x02` after Mask ROM boot |
| Boot remap latch | `0xFF11` (`0x01`) | `SFR 0xFA` (`0x01`) | `0` = Mask ROM at `0x0000`, `1` = `CODE` SRAM |
| Reset control | `0xFF12` (`0x00`) | `SFR 0xFE` (`0x00`) | V3 `SFR 0xFE[0] = 1` triggers cold reset (V2 uses `0xFFFF = 0x01`) |
| CPU clock select (`CPU_CLK_SEL`) | `0xFF13` (`0x00`) | `SFR 0xFC` | `0` = 24 MHz XTAL, `1` = 48 MHz PLL0 (V3) |

### Boot Model and Package Constraints

All four chips share the same RAM-copy boot model and package limits:

- **RAM-copy boot (no XIP)**: At reset, the Mask ROM copies the firmware payload from external SPI NOR into internal code SRAM (64 KiB flat on V2, 96 KiB banked on V3) before jumping to `CODE 0x0000`.
- **Flash capacity limit**: Larger external SPI NOR chips expand only auxiliary asset storage (such as V3b OSD splash slots and 2-sector SPI NVS) and never increase executable code size.
- **Cold-reset reload**: Both V2 and V3 support atomic Mask ROM cold reset over USB without unplugging. On V2, Mask ROM is a full UVC/UAC/HID image extending past `0xE5B7` (unlike V3's small low-`HOME` Mask ROM), so V2 links the 22-byte `.area COLD_RST` pinned at `0xFBE9..0xFBFE` (`-Wl-bCOLD_RST=0xFBE9`, `< 0xFC00`) so `0xFF11 = 0` never remaps Mask ROM over the running PC before `0xFFFF = 1` fetches.

### Hardware-Absent and Silicon-Impossible Features

The following capabilities are physically absent from MS2130, MS2131, MS2130S, and MS2131S silicon or board interfaces and cannot be enabled in firmware:

| Feature / Limit | Silicon / Hardware Constraint | Workaround / Alternative |
|---|---|---|
| **HDMI CEC, ARC, and eARC** | No CEC MMIO block (`0xEC00..0xEC5F` RO0), HDMI pin 13 is NC on all packages, and neither ARC nor eARC exists in RX or TX | External CEC bridge MCU or 5 V-tolerant open-drain level shifter on spare GPIO (`GPIO6`/`GPIO7`) |
| **> 340 MHz HDMI TX (HDMI 2.0 600 MHz)** | HDMI TX loop-out PHY and shell cap at HDMI 1.4b 340 MHz TMDS | Filter downstream EDIDs to `<= 340` MHz and remap 4K60 to 297 MHz YCbCr 4:2:0 ([edid-hdmi.md](edid-hdmi.md)) |
| **> 3.3 Gbps USB 3.0 Gen 1 UVC** | 5 Gbps USB 3.0 Gen 1 PHY caps effective UVC bulk throughput at ~3.0-3.3 Gbps | Use NV12 or 8-slice MJPEG for `1080p120/240`, `1440p144`, or `4K60` ([video-pipeline.md](video-pipeline.md)) |
| **Native S/PDIF IN** | Only `SPDIFOUT` exists (LQFP-100 pin 73). No S/PDIF receiver block exists on-die | Feed an external S/PDIF-to-I2S receiver into `I2SIN` |
| **Hardware audio delay line** | HDMI TX video loop-out is wire-speed (~0.1 ms) and no programmable audio delay buffer exists on-die | Apply A/V lip-sync delay upstream in an audio mixer/DSP or on the host |
| **Hardware H/V flip/mirror and loop-out alpha OSD** | Scaler/OTG lack mirror/flip addressing, and HDMI TX loop-out has no alpha-blended OSD overlay plane (only full-frame solid-color blanking via `0xFB10..0xFB13`) | Perform rotation/mirroring or overlay compositing upstream or on the host GPU |
| **MJPEG 4:4:4 hardware DCT** | Changing `0xFE12` (`REG_MJPEG_BLK0`) alters SOF0 header bytes only. The hardware DCT engine remains fixed 4:2:2 | Capture uncompressed RGB24 (`PATH_MODE = 0x20`) on S-series for 4:4:4 chroma |
| **CJC8988 hardware notch filter** | The external CJC8988 (WM8988-compatible) analog codec lacks a programmable notch filter | Filter hum/narrowband tones upstream or on the host |
| **Independent `I2SIN` clock domains (`MS2131S`)** | All three `I2SIN_SD0..2` lanes share a single `I2SIN_WS` (pin 63) and `I2SIN_SCLK` (pin 64) clock pair | Keep all active `I2SIN` sources synchronous to one shared clock pair |

### LQFP-100 Pinout Delta (MS2131 to MS2131S)

Two ground pins on MS2131 become active GPIOs on MS2131S.
Never read or drive Port 0 (`P0` / `P1`) on MS2131 PCBs because pins 56 and 99 are tied directly to ground.

| LQFP-100 Pin | MS2131 | MS2131S | Hardware Impact |
|---|---|---|---|
| 56 | `DVSS_6` (GND) | `GPIO14` / `PWM2` (`P0.6`) | MS2131S 3.5 mm mic jack detect (MS2131 uses `P2.1`). GND short hazard on MS2131 PCBs |
| 76 | `GPIO0` | `GPIO0` / `I2SIN_SD2` / `PWM0` | Adds alternate I2S input and PWM |
| 77 | `GPIO1` | `GPIO1` / `I2SOUT_SD2` / `PWM1` | Adds alternate I2S output and PWM |
| 99 | `DVSS_9` (GND) | `GPIO13` (`P0.5`) | Strapped on MS2131S. GND short hazard on MS2131 PCBs |

### Board GPIO and Strap Map

Each GPIO port pairs a data SFR with a direction SFR (`1` = input/release, `0` = output) and a pad configuration SFR.
Firmware references live in `board.c`, `spi.c`, `audio_v2.c`, `audio_v3.c`, `codec_v2.c`, and `codec_cjc8988.c`.

| Port | Data SFR | Direction SFR | Pad Config SFR |
|---|---|---|---|
| Port 0 / 1 | `P0` (`0x80`) | `P1` (`0x90`) | `P1_CFG` (`0xA1`) |
| Port 2 / 3 | `P2` (`0xA0`) | `P3` (`0xB0`) | `P3_CFG` (`0xB1`) |

Board-level pin assignments across MS2130/MS2131 and S-series PCBs:

| Pin | Dir Bit | Role |
|---|---|---|
| `P0.6` | `P1.6` | MS2131S mic jack detect input (active-low, 20-tick debounce in `audio_codec_poll()`). Never touch `P0` on MS2131 |
| `P2.0` | `P3.0` | Output driven high at boot (`P3.0 = 0`). `MS2131` only: active-low USB streaming status LED; idle output high on `MS2130`, `MS2130S`, and `MS2131S` |
| `P2.1` | `P3.1` | Pull-up input (`P3_CFG[1] = 1`). MS2131 active-high mic jack detect (when CJC8988 `0x34` ACKs). Optional active-low privacy blanking toggle button on S-series (`tx blank --button on`, 50 ms debounce). Also tied low as HDCP strap on many V2 and MS2130S boards (ignored at cold boot, `345f:0001` entered only via HID `0xFC`) |
| `P2.2` | `P3.2` | SPI NOR CS# (active-low, `P3.2 = 0` output, `P2.2 = 1` idle high) |
| `P2.3` | `P3.3` | CJC8988 bit-banged I2C SDA (`P2.3` `SDA_IN`, `P3.3` open-drain `SDA`, MS2131 and MS2131S, shared with SPI bus pins) |
| `P2.4` | `P3.4` | CJC8988 bit-banged I2C SCL (`P2.4` `SCL_IN`, `P3.4` open-drain `SCL`, MS2131 and MS2131S, shared with SPI bus pins) |
| `P2.6`, `P2.7` | `P3.6`, `P3.7` | `MS2131` only: outputs (`P3.6 = 0`, `P3.7 = 0`, driven high at boot) for active-low status LEDs (`P2.6` = HDMI OUT HPD, `P2.7` = HDMI IN signal). Released as inputs (`P3.6 = 1`, `P3.7 = 1`) and never driven on `MS2130`, `MS2130S`, and `MS2131S` |

## 8051 Memory Architecture and Code Banking

The 8051 core uses separate `DATA`/`IDATA`, `SFR`, `CODE`, and `XDATA` address spaces.
V2 executes from a flat 64 KiB `CODE` space, while V3 executes from a 96 KiB banked `CODE` space split into a fixed 32 KiB `HOME` region and two 32 KiB upper banks selected by write-only `SFR 0xFF`.

### Address Spaces

The table below summarizes every CPU-accessible memory space, bus window, and static budget constraint.

| Space | Address Range | Size | Access Mechanism | Notes |
|---|---|---|---|---|
| `DATA` / `IDATA` | `0x00..0xFF` | 256 B | Direct (`0x00..0x7F`), `@Ri` (`0x00..0xFF`), bit (`0x20..0x2F`) | Stack grows up from `__start__stack`. Static audit enforces `MIN_FREE_STACK_BYTES = 80` and `l_BSEG <= 16` bits (`<= 2` B) |
| `SFR` | `0x80..0xFF` | 128 B | Direct only | Core 8051 SFRs, GPIO, 32-bit Timer 1, SPI master, Window A/B, V3 `0xFA`/`0xFC..0xFF` |
| `CODE` (V2) | `0x0000..0xFFFF` | 64 KiB | Fetch, `MOVC` | Flat image loaded from flash `0x0030` (`<= 0xFC00` B) |
| `CODE` (V3) | `0x0000..0x7FFF` + 2 x `0x8000..0xFFFF` | 96 KiB | Fetch, `MOVC` (banked via `SFR 0xFF`) | 32 KiB always-mapped `HOME` plus `BANK0` and `BANK1` |
| `XDATA` SRAM | `0x0000..0x7FFF` | 32 KiB | `MOVX @DPTR` only | Linker owns `0x0000..0x1EFF`. Fixed mirrors live at `0x1F00..0x21FF` and `0x3F02`/`0x7F02` |
| `XDATA` SDRAM Window | `0x8000..0x8FFF` | 4 KiB page | `MOVX @DPTR` when `0xF058[7] = 1` | 1,024 x 32-bit words of external SDRAM per page (see silicon law below) |
| `XDATA` MMIO | `0xD000..0xFFFF` | 12 KiB | `MOVX @DPTR` (`0xE000..0xEFFF` 32-bit LE) | Peripheral registers ([registers.md](registers.md)) |
| DWC3 Regs (`WinA`) | `0xC110..0xC89F` | 32-bit LE | Indirect via `SFR 0xD1..0xD6` | Synopsys DWC3 global, event, device, and endpoint registers |
| USB DMA RAM (`WinB`) | `0x0000..0xFFFF` | 64 KiB | Indirect auto-inc via `SFR 0xD9..0xDE` | Separate controller-local RAM (not `XDATA`) for TRBs, events, and EP buffers |

### Flash-to-CODE Mapping

Mask ROM loads code sequentially from SPI flash offset `0x00030` after verifying the 48-byte header and 4-byte trailer.
Container header fields and checksums are documented in [usb-hid-flash.md](usb-hid-flash.md#v2-v3a-and-v3b-flash-container-layouts-and-checksums).

```text
V2 Flat (MS2130 / MS2131):
  0x00000..0x0002F    48 B        Header (mirrored to XDATA 0x1FD0..0x1FFF)
  0x00030..+N-1       <= 63 KiB   CODE 0x0000..N-1 (flat, COLD_RST pinned at 0xFBE9..0xFBFE)
  +0x0000..+0x0003    4 B         Trailer (BE16 hsum16, BE16 csum16)
  0x0FC40..0x0FC47    8 B         Factory binary USB serial (0..9; 0x00FC40..0x00FFFF preserved on erase)

V3 Banked (MS2130S / MS2131S):
  0x00000..0x0002F    48 B        Header (mirrored to XDATA 0x1FD0..0x1FFF)
  0x00030..0x0802F    32 KiB      HOME  0x0000..0x7FFF (always visible)
  0x08030..0x0FFFF    32 KiB-48B  BANK0 0x8000..0xFFCF (SFR 0xFF == 0)
  0x10000..0x1002F    48 B        BANK0 0xFFD0..0xFFFF (MUST mirror HOME 0x7FD0..0x7FFF)
  0x10030..0x1802F    32 KiB      BANK1 0x8000..0xFFFF (SFR 0xFF == 1)
  0x18030..0x18033    4 B         Trailer (V3a = 98,356 B)
  0x18040..0x1804F    16 B        Open-FW ASCII USB serial ('0'..'9', or 8 B fallback; 0x018040..0x018FFF preserved across V3a/V3b erase)
  0x1A000..0x1C719    10,010 B    V3b OSD splash slot 0 (260x77 4bpp, V3b = 116,736 B)
```

### S-Series Code Banking Invariants

V3 targets compile with SDCC `--model-huge` and custom banking trampolines in [crt_ms213xs.asm](../firmware/src/crt/crt_ms213xs.asm).
Five invariants keep cross-bank calls, interrupts, and constant reads safe:

- **`SFR 0xFF` is write-only**: Never read or write `SFR 0xFF` in C. `crt_ms213xs.asm` keeps a 1-byte `DATA` shadow (`__bank_shadow`) initialized to `0` alongside `CODEBANK` (`0xFF`) in `GSINIT1` (after `GSINIT0` initializes `SP`).
- **Shadow-first trampolines**: `__sdcc_banked_call` updates `__bank_shadow` before writing `SFR 0xFF`, and `__sdcc_banked_ret` pops `__bank_shadow` before writing `SFR 0xFF`. Because every ISR lives in `HOME` and never switches banks, preemption between the two writes is idempotent.
- **`MOVC` follows `SFR 0xFF`**: `MOVC A, @A+DPTR` reads from whichever upper bank is currently mapped. In [meson.build](../meson.build), `BANK0` and `BANK1` modules place local tables in `BANK0_CONST` and `BANK1_CONST`, while `edid.c` compiles with `--constseg CONST` so `_fallback_edid` stays in `HOME` (`< 0x8000`) for the `MSCF` pointer.
- **Bank boundaries**: `HOME + GSINIT* + CSEG + CONST + XINIT <= 0x8000`, `BANK0 <= 0x0FFD0` (reserving 48 B for the `B0:FFD0..FFFF` mirror of `C:7FD0..7FFF`), and `BANK1 <= 0x20000`.
- **Link order**: `main.rel` must precede `crt_ms213xs.rel` on the `sdld` command line so `__interrupt_vect` stays pinned at `0x0000..0x001D`.

### Startup, P2 Hazard, and Interrupts

Custom startup routines protect shared GPIO pins on Port `P2` and keep all interrupt handlers safe under SDCC 4.6.0.

- **No paged XDATA (`MOVX @Ri`)**: Opcodes `0xE2`, `0xE3`, `0xF2`, and `0xF3` are strictly forbidden (`l_PSEG == 0`). Those instructions drive the upper address byte onto `P2` (`SFR 0xA0`), toggling SPI CS# (`P2.2`) and codec I2C (`P2.3`/`P2.4`).
- **DPTR-only startup**: Both [crt_ms213x.asm](../firmware/src/crt/crt_ms213x.asm) and [crt_ms213xs.asm](../firmware/src/crt/crt_ms213xs.asm) override `__mcs51_genXINIT` and `__mcs51_genXRAMCLEAR` with DPTR-only loops that zero only linker `XSEG` below `0x1F00`.
- **ISR atomic stub**: Both CRT files define `sdcc_atomic_maybe_rollback:: reti` in `HOME` so SDCC 4.6.0 does not pull library atomic helpers into ISRs under `--norestartseqatomics`.

All four interrupt vectors reside in `HOME` ([irq.c](../firmware/src/irq.c)):

| Vector | Source | Handler | Constraints |
|---|---|---|---|
| `0x0003` | `INT0` (`EX0`, level) | `usb_isr` | Calls `dwc3_poll_events()`. Full call tree in `HOME`, `--nooverlay`, 0 `OSEG`, 0 `__*` helpers |
| `0x000B` | Timer 0 (`ET0`, 5 ms XDATA) | `timer0_isr` | Leaf ISR (0 calls, 0 `OSEG`), clears `0xF054` |
| `0x0013` | `INT1` (`EX1`, VSYNC) | `int1_isr` | Leaf ISR (0 calls, 0 `OSEG`), clears `0xF055`, increments 32-bit VSYNC count |
| `0x001B` | Timer 1 (`ET1`, 1 s SFR) | `fps_lock_irq` | Leaf ISR (0 calls, 0 `OSEG`), clears `TF1`, publishes VSYNC fps |

### Reserved XDATA Map

The linker caps normal globals at `--xram-loc 0x0000 --xram-size 0x1F00` so firmware never collides with Mask ROM mirrors, telemetry blocks, or EDID buffers.

| XDATA Range | Symbol (`ms213x.h`) | Purpose |
|---|---|---|
| `0x0000..0x1EFF` | `XSEG` / `XISEG` | Linker globals (7,936 B max) |
| `0x1F00` | `XRAM_PATH_MODE` | V3 active video path mode bitmask (`0x01`, `0x02`, `0x04`, `0x08`, `0x10`, `0x20`, `0x40`) |
| `0x1F20..0x1F3F` | `XRAM_TELEMETRY_BASE` | 32 B LE telemetry mirror (`+0x00..0x1A` `hdmi_rx_poll()`, `+0x1B` fps, `+0x1C..0x1F` VSYNC count, HDCP/AVMUTE) |
| `0x1F40..0x1F5F` | `XRAM_TELEMETRY_EXT_BASE` | 32 B extended LE telemetry mirror (`"T2"`, TMDS/VSI/AVI/HDR/ACR/lock counters) |
| `0x1FC0..0x1FC3` | `XRAM_FW_DATE_*` | Build date stamp (`0x22`, `YY`, `MM`, `DD`) |
| `0x1FD0..0x1FFF` | `XRAM_BOOT_HDR_BASE` | 48 B flash header mirror copied by Mask ROM (never overwrite) |
| `0x2000..0x20FF` | `XRAM_EDID_SHADOW` | Active upstream EDID mirror (`0xF900` is unreadable when `EDID_GATE[7] = 0`) |
| `0x2100..0x21FF` | `XRAM_EDID_STAGE` | Host staging buffer for live EDID upload (`0xA0 0x05`) |
| `0x7F02` (V2) / `0x3F02` (V3) | `XRAM_REENUM_FLAG` | Soft USB re-enumeration flag preserved across reset |
| `0x7F04..0x7F09` (V2) / `0x3F04..0x3F09` (V3) | `XRAM_BOOT_GUARD` | 6 B warm-reset boot-loop guard (`"BGRD"`, strike count, `strikes ^ 0xA5`) |
| `0x8000..0x8FFF` | `XRAM_SDRAM_WIN_BASE` | 4 KiB paged SDRAM word window when `0xF058[7] = 1` |
| `0xD000..0xFFFF` | MMIO | Peripheral registers ([registers.md](registers.md)) |

## Indirect Bus Bridges

Four internal buses sit behind indirect address windows or 32-bit byte-serial bridges.
Every multi-byte access must run in ascending byte order with `EA = 0` so an interrupt cannot interleave mid-transaction.

### SFR Window A: DWC3 MMIO (`0xC110..0xC89F`)

SFR Window A (`SFR 0xD1..0xD6`) exposes non-incrementing 32-bit LE access to Synopsys DWC3 registers ([sfr_win.c](../firmware/src/sfr_win.c)).

1. Disable interrupts (`EA = 0`).
2. Write the target address to `REGA_ADDR_L` (`0xD5`) and `REGA_ADDR_H` (`0xD6`).
3. Read or write `REGA_D0..D3` (`0xD1..0xD4`) in ascending order (the transaction commits on `REGA_D3`).
4. Restore interrupts.

### SFR Window B: USB DMA RAM (`0x0000..0xFFFF`)

SFR Window B (`SFR 0xD9..0xDE`) provides auto-incrementing 32-bit LE access to the private 64 KiB USB DMA RAM.

1. Disable interrupts (`EA = 0`).
2. Write the starting offset once to `REGB_ADDR_L` (`0xDD`) and `REGB_ADDR_H` (`0xDE`).
3. Stream `REGB_D0..D3` (`0xD9..0xDC`) in ascending order (each `REGB_D3` access commits and advances the address by 4 bytes).
4. Restore interrupts.

### Paged SDRAM Word Window (`0x8000..0x8FFF`)

`REG_WIN_PAGE_LO` (`0xF057`) and `REG_WIN_PAGE_HI` (`0xF058`) map a 4 KiB page of external SDRAM (1,024 x 32-bit words) into `XDATA` `0x8000..0x8FFF`.
For a 24-bit SDRAM word index `w`:

1. Compute `page = w >> 10` and byte offset `(w & 0x3FF) << 2`.
2. Write `REG_WIN_PAGE_LO` (`0xF057`) `= page & 0xFF`.
3. Open the aperture with `REG_WIN_PAGE_HI` (`0xF058`) `= 0x80 | ((page >> 8) & 0x7F)`.
4. Perform the word reads or writes inside `0x8000..0x8FFF`.
5. Close the aperture immediately with `REG_WIN_PAGE_HI = 0x00`.

> [!CAUTION]
> **Silicon law**: Zero XRAM accesses are allowed while `0xF058[7] == 1`.
> Stage the page number, address, and data bytes in `__data` registers and bracket the open-transfer-close sequence with `EA = 0` so no ISR can touch XRAM while the aperture is open.

### 32-Bit HDMI RX MMIO (`0xE000..0xEFFF`)

DWC HDMI RX registers are 32-bit little-endian words that latch reads and commit write side effects on byte `+3`.
Always access bytes `+0..+3` in ascending order under `EA = 0` ([hdmi_rx.c](../firmware/src/hdmi_rx.c)) so HID `0xB5` inside `usb_isr` cannot split a transaction.

## Clock Tree, PLLs, and Hardware Timers

Both generations derive all system, video, USB, and audio clocks from a single 24 MHz crystal.
V2 uses two integer PLLs plus one fractional-N PLL, whereas V3 replaces them with six uniform fractional-N PLL instances (with instance 4 unpopulated).

| Clock Domain | Non-S (V2) | S-Series (V3) |
|---|---|---|
| 8051 CPU | 24 MHz XTAL (`0xFF13 = 0x00`) | MS2130S: 24 MHz XTAL (`SFR 0xFC = 0x00`). MS2131S: 48 MHz PLL0 (`SFR 0xFC = 0x01`) |
| USB / system | Int PLL slot 1 (`0xD110`): 250 MHz (752 MHz / 3) | Frac PLL1 (`0xD140`): 150 MHz (also MJPEG tick ref) |
| Video pipeline | Int PLL slot 2 (`0xD120`): 180 MHz (900 MHz / 5) | Frac PLL2 (`0xD180`): 200 MHz |
| Output pixel / OTG | Frac PLL slot 4 (`0xD140`, 4..340 MHz) + `0xF006` div | Frac PLL3 (`0xD1C0`, 4..600 MHz, direct `htotal * vtotal * fps`) |
| YUV420 helper | Input pre-decimation (`0xF030`/`0xF038`) | Frac PLL5 (`0xD240`, 31-byte preset + `0xF006[2] = 1`, `0xF007[4] = 1`) |
| HDMI RX counters | 24 MHz XTAL / 384 MHz (`0xE09C`, `0xE148`, `0xE15C`, `0xE160`) | Strictly 24 MHz XTAL / 384 MHz even at 48 MHz CPU |
| HDMI RX PHY I2CM | `0xE2E0 = 0x0018001A` (24 MHz) | `0x0018001A` (24 MHz) or `0x00300034` (48 MHz) |
| Audio PLL (AUPLL) | `0xFC00..0xFC3B` (keep `0xFC01[4] = 0`) | `0xFC00..0xFC3B` (keep `0xFC01[4] = 0`, clear `0xFC07[5]`) |

### V2 Integer PLLs (`0xD110`, `0xD120`)

V2 integer PLLs occupy `0xD100 + (slot << 4)`, with slot 1 at `0xD110` (250 MHz USB) and slot 2 at `0xD120` (180 MHz video).
Bring-up follows a fixed sequence:

1. Toggle the slot mask in `SLOT_HOLD` (`0xF028`), `SLOT_PWR1` (`0xF026`), and `SLOT_PWR2` (`0xF027`).
2. Enable the PLL bias (`+0x00 |= 0x10`).
3. Write the analog seeds (`+0x07 = 0x2C`, `+0x08 = 0x90`).
4. Clear the slot gate in `CLK_GATE` (`0xF00E`: bit 2 for slot 1, bit 1 for slot 2).
5. Program pre-divider, feedback multiplier, VCO profile, and post-divider.
6. Re-enable the slot and poll `+0x0B[0]` for lock.

### Fractional-N PLLs (V2 Slot 4 and V3 PLL0..5)

Both V2 slot 4 (`0xD140..0xD156`) and V3 instances `n = 0..5` share the same fractional divider ([video_v2.c](../firmware/src/video_v2.c), [video_v3.c](../firmware/src/video_v3.c)).
On V3, each instance sits at `0xD100 + 0x40 * n`, where `n = 4` is unpopulated and reads `0x00`:

```text
f_out = 24 MHz * (NINT + FRAC_EN * FRAC / 2^20) / 2^(SEL + 1)
```

Given target frequency `clk_10k` in 10 kHz units (`REF = 2400`):

1. Pick the largest `SEL` in `7..0` (`post_div = {2, 4, 8, 16, 32, 64, 128, 256}`) where `VCO = clk_10k * post_div < 250000` (2.5 GHz).
2. Compute `NINT = VCO / 2400`, `rem = VCO % 2400`, and 20-bit LE `FRAC = (rem << 20) / 2400` at `+0x09..+0x0B`.
3. Set `+0x07[0]` if and only if `FRAC != 0`. On V3, also clear `+0x07[5]` after writing `+0x05 = SEL`.
4. Set VCO band `+0x00[7:4]` (`0x10` for `VCO <= 1.48 GHz`, `0x20` above) and clear `+0x00[2:0]`.
5. Write `+0x03 = 0x20` and `+0x0F = 0x00`.
6. Enable `CLK_GATE` (`0xF00E`: bit 0 on V2, bit `n` on V3), set `+0x01[1] = 1`, and strobe `+0x10 = 0x01`.
7. Poll `+0x16[2:0]` with a bounded timeout until locked:

| `+0x16[2:0]` | Meaning |
|---|---|
| `0x07` | High-VCO lock (~2.0..2.4 GHz) |
| `0x03` | Lower-VCO lock (~1.28..1.61 GHz) |
| `0x02` | PLL off |
| `0x00` | Unpopulated (`PLL4` on V3) |

### 144 MHz `PLL0` Split-CKCON Overclock Reference (Standalone Demos Only)

Mainline `libre213x` capture images always run the 8051 core at stock clocks (24 MHz XTAL on V2 / MS2130S, 48 MHz `PLL0` on MS2131S) for thermal and stability margin.
Opt-in `MS_DEMO_HOOKS` builds (`demo_cpu_boost_144mhz()` in [video_v3.c](../firmware/src/video_v3.c) and [sfr_win_asm.asm](../firmware/src/sfr_win_asm.asm)) expose a silicon-proven 144 MHz `PLL0` boost on V3 for CPU-heavy standalone demos:

- **PLL0 parameters**: Park `CPU_CLK_SFR = 0x00` (24 MHz XTAL) with `SFR_8E = 0x02`, program `PLL0` (`0xD100`) to `NINT = 96`, `FRAC = 0`, `POSTDIV_SEL = 3` (`VCO / 16`: `2304 MHz / 16 = 144 MHz`), VCO band `0x20`, wait for lock (`(status & 0x03) == 0x03`), and switch `CPU_CLK_SFR = 0x01`.
- **Split-CKCON wait-state discipline**: Keep `SFR_8E = 0x01` (`CKCON = 1`) for fast internal code and XRAM execution, and temporarily raise `SFR_8E = 0x02` (`CKCON = 2`) strictly inside short `EA = 0` paged SDRAM window (`0x8000..0x8FFF`) brackets (`< 0.3 us` per word).
- **Timer and SPI rescaling**: Reload Timer 0 to `703` (`0x02BF`, `(144 * 5000) / 1024`), reload 32-bit Timer 1 to `0xF76ABBFF` (`0xFFFFFFFF - 144000000`), and re-run `spi_init()`. Entering recovery mode restores 48 MHz via `demo_cpu_restore_48mhz()`.

### Hardware Timers and Delay Scaling

Both hardware timers ([board.c](../firmware/src/board.c)) bypass standard 8051 `TL0`/`TH0`/`TL1`/`TH1` registers and scale with `cpu_mhz`.

| Timer / Helper | Registers / Vector | Period / Behavior |
|---|---|---|
| XDATA Timer 0 | `0xF051..0xF054`, vector `0x000B` | 5 ms tick, LE16 reload `(cpu_mhz * 5000) / 1024` (`0x0075` at 24 MHz, `0x00EA` at 48 MHz). Clear in `timer0_isr` with `REG_TIMER0_PEND_CLR` (`0xF054`) `= 0x00` |
| 32-bit SFR Timer 1 | `SFR 0xBC..0xBF`, vector `0x001B` | 1 s up-counter loaded with `0xFFFFFFFF - cpu_mhz * 1000000` (`0xFE91C9FF` at 24 MHz, `0xFD2393FF` at 48 MHz). Reads return the live running counter, not the reload value |
| Busy-wait helpers | `delay_units(n)`, `spin2(n)` | `delay_units(n)` loops `((cpu_mhz + 6) / 12) * n` iterations (8-bit `DIV AB`, zero runtime helpers). `spin2(n)` runs `1000 * n` units (~1 ms per unit) |

## Non-S to S-Series MMIO Block Shifts

S-series silicon relocates the PLL bank, audio mixer, input staging, USB streamer, VEHC, MJPEG encoder, and boot/clock control blocks while keeping core HDMI, SDRAM, and DWC3 peripherals at their original offsets.

### Relocated Blocks

Compare V2 and V3 base addresses below before porting or auditing register accesses across generations.

| Peripheral Block | Non-S (V2) | S-Series (V3) | Notes |
|---|---|---|---|
| PLL bank | `0xD100..0xD156` (int + frac4) | `0xD100..0xD25E` (6 x frac) | Stride `0x40`, `n = 4` unpopulated |
| Audio mixer / ASRC | `0xF0A0..0xF0A6` | `0xD280..0xD2A7` | `AUD_MIX1..3` move `-0x1E1C` to `0xD284..0xD289` |
| Input format staging | `0xF030..0xF03A` | `0xF130..0xF136` | `0xF03C`/`0xF03D` remain shared |
| USB audio/video streamer | `0xF100..0xF16F` | `0xF700..0xF76F` | Shifted `+0x600`. `0xF120..0xF12A` becomes SDRAM fill DMA and `0xF160..0xF16F` is an identity LUT on V3 (V2 `0xF700..0xF7EF` is an idle SVGA block) |
| Scaler and OTG | `0xF601..0xF66B` (1-stage) | `0xF604..0xF665` (2-stage) | Overlapping addresses (`0xF622..0xF628`, `0xF660`) change meaning |
| VEHC picture controls | `0xF6B0..0xF6EA` | `0xFC80..0xFCDF` | Shifted `+0x5D0`, V3 adds RO live measured raster `0xFCBF..0xFCC2` and post-VEHC 3x3 + offset CSC matrix `0xFCC7..0xFCDF` (`0xFCC7[1]` bypass) |
| MJPEG encoder | `0xF800..0xF82B` (1-slice) | `0xFE00..0xFE67` (8-slice) | Shifted `+0x600`, adds slice banks `0xFE30..0xFE67` |
| SDRAM windows 2 and 3 | Unused | `0xF860..0xF89F`, `0xFE80..0xFEBF` | Direct MJPEG ring (Win 2) and NV12 UV plane (Win 3) |
| Boot, reset, and CPU clock | `0xFF10..0xFF13`, `0xFFFF` | `SFR 0xFD`, `0xFA`, `0xFE`, `0xFC` | `0xFF10..0xFF13` undecoded (`0xFF`) on V3 |
| Window B DMA RAM | Video B `0x7800`, Aud `0xF000` | Video B `0x7400`, Aud IN `0xE800` | Separate 64 KiB DMA space. V3 EP0 IN at `0xF000` (2 KiB), or `0xDC00` when `MS_UAC_OUT` uses `0xF000..0xF7FF` |

### Unchanged Blocks Across V2 and V3

These peripheral ranges remain at the same offsets on all four chips.

| Address Range | Block |
|---|---|
| `0xD090..0xD0AC` | Audio Serial Port (ASP) and UAC mute mirror |
| `0xC110..0xC89F` | Synopsys DWC3 registers (via SFR Window A) |
| `0xE000..0xEFFF` | Synopsys DWC HDMI RX (32-bit LE) |
| `0xF003..0xF024`, `0xF050..0xF065`, `0xF0B0..0xF0B8` | Core system gates, pads, timers, SDRAM window, and audio control |
| `0xF209..0xF221` | USB PHY and bring-up glue |
| `0xF500..0xF5FF` | RX front-end, SDRAM Window 0, and read-capture delay tap |
| `0xF900..0xFAFF` | Upstream EDID RAM |
| `0xFB02..0xFB75` | HDMI TX shell, blanking, and audio vol/remap (MS2131 / MS2131S) |
| `0xFC00..0xFC3B` | Audio PLL (AUPLL) |
| `0xFD00..0xFDEE` | HDMI TX misc, hardware DDC master, and TX serial master (SERM) |
| `0xFF00..0xFF02` | `CHIP_ID` generation bytes |
