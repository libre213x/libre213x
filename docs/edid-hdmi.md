# HDMI and EDID

This document covers the DWC HDMI receiver, Gen3 PHY bring-up, deep color and HDR10 metadata handling, HDMI TX loop-out on MS2131 / MS2131S, and upstream/downstream EDID management.

## Architecture

Incoming TMDS video and audio enter the DWC HDMI RX controller while the upstream source reads EDID from the on-chip 256-byte EDID RAM on DDC address `0x50`. On TX-capable chips (MS2131 / MS2131S), a loop-out transmitter forwards the stream to a downstream sink and a hardware DDC master clones and filters the sink EDID into the upstream RAM.

```text
Upstream Source (HDMI IN)
  |  TMDS + DDC (0x50) + HPD (0xF063[3] + 0xE000[0])
  v
+-----------------------------------+      +------------------------------------+
| Upstream EDID RAM (0xF900..0xF9FF)|<-----| XRAM_EDID_SHADOW (0x2000..0x20FF)  |
| gated by REG_EDID_GATE (0xF062[7])|      | XRAM_EDID_STAGE  (0x2100..0x21FF)  |
+-----------------------------------+      | (live host upload via HID 0xA0 05) |
  | TMDS                                   +------------------------------------+
  v
+-----------------------------------+
| DWC HDMI RX + Gen3 PHY (0xE000..) |---> Video Pipeline
| (32-bit LE MMIO, EA=0 bracketed)  |---> Audio Pipeline
+-----------------------------------+
  | (MS2131 / MS2131S loop-out)
  v
+-----------------------------------+      +------------------------------------+
| Loop-out CSC (0xF03C..0xF03D)     |      | Downstream HW DDC (0xFD80..0xFDA7) |
| -> HDMI TX Shell (0xFB02..0xFB70) |      | -> CTA-861 / 340 MHz filter        |
| -> TX PHY Serial Master (0xFDE0..)|      |    writes filtered EDID -> 0xF900  |
+-----------------------------------+      +------------------------------------+
  | TMDS + DDC + Sink HPD (0xFB02[0])
  v
Downstream Sink (HDMI OUT)
```

## DWC HDMI RX and Gen3 PHY

The Synopsys DWC HDMI RX block occupies `0xE000..0xEFFF`. It handles link detection, TMDS equalization over an indirect Gen3 PHY register bus, video timing measurement, and InfoFrame extraction.

### 32-Bit MMIO Latching and Gen3 PHY `IREG` Access

Every register in `0xE000..0xEFFF` is 32-bit little-endian and commits side effects (FIFO pops, IRQ clears, and `IREG` triggers) on byte `+3`. Firmware accesses bytes `+0..+3` in ascending order with `EA = 0` so HID `0xB5` inside `usb_isr` cannot split a 32-bit transaction.

| Register | Address | Purpose |
|---|---|---|
| `RX_PHY_CTRL` | `0xE2C0` | `0x52` reprogram/reset, `0x50` normal |
| `RX_PHY_I2C_ADDR` | `0xE2C8` | 8-bit PHY internal register index |
| `RX_PHY_I2C_WDATA` / `RDATA` | `0xE2CC` / `0xE2D0` | 16-bit write / read payload |
| `RX_PHY_I2C_CMD` | `0xE2D4` | `1` = write, `2` = read |
| `RX_IRQ_LINK_STS` / `ICLR` | `0xEFE0` / `0xEFE8` | `[30:28]` (`0x70000000`) = `1` when done. Clear `0x70000000` before reading `RDATA` |
| `RX_PHY_I2C_TIMING` | `0xE2E0` | Clock-scaled `(rate_a << 16) \| rate_b`: `0x0018001A` at 24 MHz, `0x00300034` at 48 MHz |

### PHY Init and SDRAM Tap Calibration Order

Bringing up the receiver requires initializing the HDMI RX controller and its Gen3 PHY before link tracking begins. Separately, SDRAM read-capture tap calibration sweeps delay taps to center the memory sampling window.

**HDMI RX and Gen3 PHY init sequence:**

1. **Reset controller**: Assert `RX_SW_RST = 1`.
2. **Initialize AUPLL**: Program `0xFC21..0xFC23`.
3. **Enable HDMI 2.0 / SCDC**: Set `RX_SCDC_CFG = 1` and enable `RX_HDMI20_CFG`.
4. **Load 81-entry Gen3 PHY table**: Program the indirect `IREG` sequence, including the key entries below.

| PHY `IREG` | Value / Role |
|---|---|
| `0x0D`, `0x27..0x2D` | Core Gen3 PHY init registers |
| `0x02` | `0x2260` |
| `0x08` | `0x0020` |
| `0x32`, `0x52`, `0x72` | Per-channel TMDS equalizer control |
| `0x31`, `0x51`, `0x71` | `0x111F` (initial TMDS equalizer setting) |

**SDRAM read-capture tap calibration sequence:**

1. **Sweep delay taps**: Step `REG_SDRAM_TAP` (`0xF5C1[4:0]`) across `0..31`.
2. **Load and test each tap**: Pulse `0xF5CF[7]` to load the tap, then kick `REG_SDRAM_TAP_TEST` (`0xF5C0[0]`).
3. **Select midpoint**: Choose the midpoint of the longest circular passing run, or fall back to chip defaults.

> Note: Tap calibration requires an active VPLL output pixel clock. On V3 chips, run SDRAM/DDR PHY init before calibration:
>
> - Set `0xF014` to `0x33`, then `0x23`.
> - Configure `0xF5EA` and set `0xF5E5 = 0x51`.
> - Program `0xF507..0xF514` and call `f5ed_f5cf_enable(1)`.

### 10 ms HDMI RX Lock FSM

A 10 ms state machine tracks TMDS clock lock, tunes Gen3 PHY equalization against SCDC error counters, debounces timing, and monitors active link and audio health.

| State | Val | Behavior |
|---|---|---|
| `RX_ST_NO_SIGNAL` | `0` | Idle while `0xF024[0] == 0`. Enters `CLK_SETTLE` on `RX_IRQ_LINK_TMDS_CHG` or TMDS `>= 5` MHz (`500`) |
| `RX_ST_CLK_SETTLE` | `1` | Waits 4 ticks (40 ms) without `RX_IRQ_LINK_TMDS_CHG` and with TMDS drift `<= +/-2%`, then latches `locked_tmds` |
| `RX_ST_PHY_BRINGUP` | `2` | Sets `PHY_EQCTRL1_CH0..2` (`0x4445` if TMDS `> 200` MHz, else `0x4444`), tests EQ `0x111F` / `0x011F` / `0x211F` via SCDC error counters (`0xE824` / `0xE828`), and enables `RX_SYNC_CTRL` |
| `RX_ST_MDT_DEBOUNCE` | `3` | Steps EQ on errors (PHY reinit after 2 steps, max 3 retries), applies the deep-color divider, and requires 5 identical valid timing reads |
| `RX_ST_LOCKED` | `4` | Monitors `0xF024`, `RX_IRQ_LINK_TMDS_CHG`, `MD_ISTS`, AVI/VSI/DRM/ACR `PDEC_ISTS`, color depth, `AFIFO_ISTS`, AUPLL watchdog, audio FIFO wedge, HDCP AKSV, and GCP `AVMUTE` (5-tick unmute debounce) |

Clock measurements read `RX_CLKMON_VAL` (`0xE09C`, valid when bit `17` is `1`) and `RX_TIM_HPER`:

```text
tmds_10khz = ((ckm_result & 0xFFFF) * 2400) / 4095
hfreq_hz   = (16 * 24000000) / (RX_TIM_HPER >> 16)
```

## Deep Color (10/12 bpc) Timing Rules

Deep color multiplies the TMDS link clock by `bpc / 8` relative to the pixel clock. The Gen3 PHY must divide the link clock down before mode detection, and horizontal timing must be read from post-divider counters rather than raw TMDS counters.

### Detection and PHY Divider

Firmware reads incoming color depth from `RX_LINK_STS` (`0xE0BC[31:28]`), gated on a non-zero General Control Packet depth field in `RX_PKT_GCP` (`0xE380[7:4] != 0`, otherwise treated as 8 bpc).

| `0xE0BC[31:28]` | Color Depth | `in_timing.pixclk` Scale |
|---|---|---|
| `4` | 8 bpc | `1` (`8 / 8`) |
| `5` | 10 bpc | `8 / 10` |
| `6` | 12 bpc | `8 / 12` |
| `7` | 16 bpc | `8 / 16` |

During `RX_ST_MDT_DEBOUNCE`, before evaluating mode widths:

1. **Program PHY divider**: Write `PHY_REG_SYS_CFG` (`IREG 0x03`, `[6:5] = color_depth`) while holding `PHYG3_CTRL_REPROGRAM`.
2. **Scale pixel clock**: Scale `in_timing.pixclk` by `8 / bpc`.
3. **Keep raw TMDS for audio**: Leave `locked_tmds` at the raw TMDS clock rate for HDMI ACR recovery.

### Post-Divider vs Raw TMDS Timing Registers

Raw TMDS counters measure `h * bpc / 8` clocks (for example, `2400..2401` for `1920` pixels at 10 bpc). Always read horizontal active, blank, front porch, and sync width from the post-divider pixel-clock registers.

| Register | Address | Domain | Fields / Notes |
|---|---|---|---|
| `RX_TIM_HACT_RAW` / `2` | `0xE184` / `0xE188` | Raw TMDS | Counts `h * bpc / 8` |
| `0xE14C`, `0xE150` | `0xE14C`, `0xE150` | Raw TMDS | Counts `h * bpc / 8` |
| `RX_TIM_HACT_BLK` | `0xE198` | Post-divider | `[15:0]` `hactive`, `[31:16]` `hblank` |
| `RX_TIM_HFP_SYNC` | `0xE19C` | Post-divider | `[15:0]` `hfront`, `[31:16]` `hsync` |

Host telemetry cross-checks allow `+/-2` px tolerance when comparing `0xE184` against `0xE198 * bpc / 8`.

## HDR10 DRM InfoFrame

Under default `PDEC_CTRL` (`0xE300 = 0x00009000`), the DWC packet decoder automatically captures CTA-861 Dynamic Range and Mastering (DRM) InfoFrames (`0x87`) into dedicated shadow registers.

| Register | Address | Contents |
|---|---|---|
| `RX_PKT_DRM_HDR` | `0xE4C0` | `[7:0]` version (`0x01`), `[15:8]` length (`0x1A`) |
| `RX_PKT_DRM0` | `0xE4C4` | `[7:0]` checksum, `[15:8]` PB1 EOTF (`[2:0]`: `0` SDR, `1` HDR Gamma, `2` PQ/HDR10, `3` HLG), `[23:16]` PB2 metadata ID, `[31:24]` PB3 |
| `RX_PKT_DRM1..6` | `0xE4C8..0xE4DC` | PB4..PB26 (primaries, white point, luminance, MaxCLL, MaxFALL) |
| `RX_IRQ_PKT_STS` | `0xEF80` | `[30]` `RX_IRQ_PKT_DRM_RCV`, `[31]` `RX_IRQ_PKT_DRM_CHG` |

> Note (stale hardware latch): `0xE4C0..0xE4DC` remain latched until unplug even after a source switches back to SDR. Firmware verifies `(0x87 + 0x01 + 0x1A + sum(PB0..PB26)) & 0xFF == 0`, sets `rx_hdr_valid = 1`, and expires it after 50 ticks (500 ms) without a DRM IRQ (or 150 ms after an AVI change without DRM). Always gate host HDR display on `TelemetryMirror.hdr_valid` (`0x1F24[7]`).

### Loop-Out DRM TX Forwarding

On MS2131 / MS2131S, HDMI TX (`0xFB09..0xFB0F`) provides a dedicated per-frame DRM InfoFrame (`0x87`) slot independent of the other packet slots.

| Packet Type | Enable Bit |
|---|---|
| GCP `Set_AVMUTE` | `REG_TX_PKT_CTRL` `0xFB0E[7]` (`0x80`) |
| AVI (`0x82`) | `0xFB0E[6]` |
| Audio (`0x84`) | `0xFB0E[5]` |
| DRM (`0x87`, version `1`, 26 bytes) | `0xFB0E[2]` (`0x04`) |
| VSIF (`0x81`) | `0xFB0F[0]` |

`hdmi_tx.c` forwards validated DRM InfoFrames to the loop-out sink on mode apply and live HDR/SDR transitions, clears `0xFB0E[2]` when HDR expires, and supports stripping DRM packets via `ms213xtool tx hdr strip`. Downstream CTA-861 colorimetry (`0x05`), HDR static metadata (`0x06`) EDID blocks, and AVI BT.2020 colorimetry pass through intact when `edid_mode` is `auto`.

### Controlling HDR and EDID Modes

| Mechanism | Behavior | How to Set |
|---|---|---|
| `edid_mode = auto` (`0`, default) | On TX chips (MS2131 / MS2131S), downstream HW DDC clones the sink EDID through the CTA-861 filter, preserving colorimetry (`0x05`) and HDR static metadata (`0x06`) verbatim | Default |
| `edid_mode = fallback` (`1`) | Disables downstream DDC cloning on TX chips and serves the compiled SDR-only `fallback_edid` (no CTA-861 `0x05` / `0x06` blocks) | `ms213xtool config set edid_mode fallback` (`config save` for NVS), UVC XU CS `6`, or `ms213xtool image patch in.bin out.bin -s edid_mode=fallback` |
| Runtime EDID upload (`HID 0xA0 0x05`, `action = 1`) | Uploads a validated 128 B or 256 B EDID into `0xF900` + `0x2000`, sets `edid_runtime_override = 1` (`0x1F39[7]`), and pulses HPD. Bypasses `auto` DDC and `fallback_edid` on all 4 chips until `ms213xtool edid restore` (`action = 0`) or replug | `ms213xtool edid write <file.edid \| --preset NAME>` (or bake into flash via `ms213xtool image patch --edid` / `--edid-preset`) |

## VSIF Validation and Dolby Vision / LLDV Telemetry

The DWC packet decoder captures Vendor-Specific InfoFrames (`0x81`) into `RX_PKT_VSI_ST0` (`0xE3E0`, OUI + checksum `PB0`), `RX_PKT_VSI_ST1` (`0xE3E4`, payload length `vlen`), and `RX_PKT_VSI0..5` (`0xE368..0xE37C`, `PB4..PB27`), raising `RX_IRQ_PKT_VSI_RCV` (`0xEF80[15]`) and `RX_IRQ_PKT_VSI_CHG` (`0xEF80[27]`).

- **Stale hardware latch & validation**: Like DRM registers, `0xE3E0..0xE37C` stay latched until unplug after a source switches back to SDR/HDR10. Firmware reads VSIF only on `0xEF80[15]` or `0xEF80[27]`, verifies `3 <= vlen <= 27`, non-zero OUI, and CTA-861 checksum `(0x81 + 0x01 + vlen + PB0 + sum(PB1..PB[vlen])) & 0xFF == 0`, and expires stale VSIF/Dolby state after 50 ticks (500 ms) without a fresh VSI IRQ (accelerated to 150 ms on an AVI change without VSIF). On TX chips, `TX_VSIF_PASSTHROUGH` clears `0xFB0F[0]` once the active VSIF expires or signal is lost.
- **Dolby Vision / LLDV telemetry (`0x1F57[7:4]`)**: When a valid Dolby OUI (`0x00D046`) VSIF is received (`PB4[1] = DV_Active`, `PB4[0] = Low_Latency`), firmware publishes state in the upper nibble of `"T2"` `cfg_bits` (`0x1F57`): bit `7` (`0x80`) = DV telemetry capable, bit `4` (`0x10`) = DV active (gated on active signal), bit `5` (`0x20`) = Low-Latency Dolby Vision (LLDV), and bit `6` (`0x40`) = reserved (`0`). Older `"T2" v1` snapshots with bit `7 == 0` decode with DV disabled.

## HDMI TX Loop-Out (MS2131 / MS2131S)

MS2131 and MS2131S include a loop-out HDMI transmitter (`0xFB02..0xFDFF`) made of a color-space converter, an InfoFrame shell, and a serial-master TX PHY.

### Sink Capability Clamp

When downstream `sink_caps` lacks HDMI support, YCbCr 4:4:4 (`0x20`), or YCbCr 4:2:2 (`0x10`), firmware converts the loop-out video stream to RGB before the TX shell.

| Register | Bits | Purpose |
|---|---|---|
| `REG_CSC_CTRL` (`0xF03C`) | `[1:0]` | Loop-out CSC input format |
| `REG_CSC_CTRL` (`0xF03C`) | `[3:2]` | Loop-out CSC output format |
| `0xF03D` | `[7:4]` | Forwarded pixel repetition |

### TX PHY Serial Master (`0xFDE0..0xFDEE`)

The TX PHY is programmed over an internal serial-master bus (`0xFDE0..0xFDEE`) whose bus clock dividers scale with `MS_CPU_MHZ`.

**Serial-master timing dividers (`0xFDEB..0xFDEE`):**

| `MS_CPU_MHZ` | Divider Values (`0xFDEB..0xFDEE`) |
|---|---|
| `24` MHz | `0x0060` / `0x0070` |
| `48` MHz | `0x00C0` / `0x00E0` |

**Single PHY register write sequence:**

1. **Load address and data**: Write the PHY index to `REG_SERM_REG` and the BE16 value to `REG_SERM_ARG`.
2. **Trigger transfer**: Write `REG_SERM_GO = 0x10`.
3. **Wait for completion**: Poll `0xFD1C[1:0]`.
4. **Acknowledge**: Write `0xFD20 = 0x03`.

**TX PHY bring-up sequence:**

1. **Enter configuration mode**: Set `SERM_MODE[1:0] = 1`.
2. **Write fixed PHY init registers**: Program the four constants below.
3. **Select TMDS octave band**: Program PHY registers `0x06`, `0x10`, and `0x15` for the active TMDS frequency band.
4. **Enable output**: Step `SERM_MODE` from `0` to `2`.

| PHY Register | Init Value / Role |
|---|---|
| `0x17` | `0x0006` |
| `0x0E` | `0x018C` |
| `0x09` | `0x8039` |
| `0x19` | `0x0003` |
| `0x06`, `0x10`, `0x15` | TMDS octave band (`<= 46.25`, `<= 92.5`, `< 185`, or `>= 185` MHz) |

### TX Shell (`0xFB02..0xFB75`)

The TX shell formats DVI/HDMI framing, pixel format, solid-color blanking, audio clock ratio, volume/channel remap, and InfoFrames. Firmware always reconfigures mode registers while the shell is held in reset.

**TX shell bring-up and unmute sequence:**

1. **Hold reset**: Set `0xFD01[1:0] = 0`.
2. **Configure mode and audio**: Program DVI/HDMI mode (`0xFB03[0]`), color space and depth (`0xFB08`), one-hot audio rate (`0xFB31[6:0]`), channel mask (`0xFB32[3:0]`), and TX audio attenuation/remap (`0xFB70..0xFB75`, `0xFB37`).
3. **Release reset**: Release `0xFD01[1:0]`.
4. **Load InfoFrames**: Write AVI, Audio, VSIF (4K/3D or S-series raw passthrough), and HDR10/HLG DRM packets through `0xFB09..0xFB0D`, enabling DRM via `0xFB0E[2]`.
5. **Apply blanking before unmute (anti-leak)**: Program `0xFB10..0xFB13` and `0xFB0E[7]` before releasing `0xFB07[2:1]` so active privacy blanking never leaks a live frame on mode change.

**TX shell registers:**

| Register | Bits | Meaning |
|---|---|---|
| `0xFD01` | `[1:0]` | TX shell reset (`0` = held in reset) |
| `0xFB03` | `[0]` | DVI / HDMI mode |
| `0xFB07` | `[2:1]` | `[1]` video mute/blank, `[2]` audio mute (clear with `&= ~0x06` to unmute) |
| `0xFB08` | `[7:0]` | Color space and color depth |
| `0xFB09..0xFB0D` | `[7:0]` | InfoFrame packet write window (AVI `0x82`, Audio `0x84`, VSIF `0x81`, DRM `0x87`) |
| `0xFB0E` | `[7]`, `[6]`, `[5]`, `[2]` | `[7]` GCP `Set_AVMUTE`, `[6]` AVI, `[5]` Audio, `[2]` DRM (`0x87`) transmit enables |
| `0xFB10..0xFB13` | `3 B + [0]` | Arbitrary 24-bit RGB/YCbCr solid-color blanking fill (`0xFB10..0xFB12`) + enable (`0xFB13[0]`) |
| `0xFB31` | `[6:0]` | One-hot audio sample rate selector (see table below) |
| `0xFB37` | `[7:0]` | `REG_TX_AUD_MAP0` L/R channel remap (`0x10` normal, `0x01` L/R swap) |
| `0xFB70..0xFB75` | `[0]` + 5 B | `0xFB70[0]` `BYPASSVOL` (`1` = 0 dB), `0xFB71..0xFB75` `0.5 dB/step` attenuation |

**One-hot audio sample rate mask (`0xFB31[6:0]`):**

| Mask (`0xFB31[6:0]`) | Sample Rate |
|---|---|
| `0x01` | 192 kHz |
| `0x02` | 96 kHz |
| `0x04` | 44.1 / 48 kHz |
| `0x08` | 176.4 kHz |
| `0x10` | 88.2 kHz |
| `0x40` | 32 kHz |

### TX Loop-Out Privacy, Blanking, and Output Control (`ms213xtool tx`)

Firmware, `ms213xtool tx`, and the Web UI expose zero-CPU hardware controls for loop-out privacy, capture privacy, InfoFrame overrides, and TX audio over HID `0xA0 0x0C` (`MS_CAP2_TX_CTRL = 0x20`) and UVC XU CS `12`/`13`:

- **Safe `--scope both` default**: `ms213xtool tx blank` defaults to `--scope both`, atomically blanking **both** HDMI loop-out (`0xFB10..0xFB13` + `0xFB07[1]`) and USB capture (`REG_VIDEO_MUTE` + `REG_TST_PAT_SEL`) in one command.
- **Persistent partial-privacy warnings**: Selecting `--scope loopout` (USB capture remains LIVE) or `--scope capture` (HDMI loop-out remains LIVE) prints an unmistakable warning banner in `ms213xtool tx`, `ms213xtool status`, `status -w`, and the Web UI for as long as the partial state persists.
- **Matched solid-color default (`white`) and arbitrary 24-bit RGB loop-out fill**: Both HDMI loop-out (`#FFFFFF`) and USB capture (`0x04` solid white) default to solid white so both outputs show the exact same blank frame. Passing any of the 5 shared hardware solid colors (`white`, `black`, `blue`, `green`, `red`) to `ms213xtool tx blank <color>` without `--cap-pattern` automatically syncs USB capture to the same color. Arbitrary 24-bit RGB (`#RRGGBB`, `R,G,B`, or `fosdem` `#AB1B93`) programs `0xFB10..0xFB12` directly in RGB mode and uses a shift-only RGB-to-YCbCr conversion in YCbCr mode where `(0, 0, 0)` maps to `0x10, 0x80, 0x80` studio black and `(255, 255, 255)` maps to neutral studio white.
- **Built-in hardware capture privacy patterns (`--cap-pattern`)**: Selects the 5-bit `REG_TST_PAT_SEL` (`0xFCBA[4:0]` on V3, `0xF6EA[4:0]` on V2) pattern displayed on USB capture when blanked: `0x00=black0`, `0x01=blue`, `0x02=green`, `0x03=red`, `0x04=white` (default), `0x05=grid`, `0x06=hgrad`, `0x07=vgrad`, `0x08=colorbar` (8-color SMPTE), `0x09=hramp`, `0x0A=vramp`, `0x0B=graybars`, `0x0C=rgbw` (4-band RGBW ramps), `0x0D=stripes`, `0x0E=redramp`, `0x0F=greenramp`, `0x10=blueramp`, and `0x11=black`.
- **Audio mute, GCP AVMUTE, and P2.1 button**: Pass `--mute-audio` (`0xFB07[2]` + UAC mute), `--gcp-avmute` (`0xFB0E[7]`), or `--button on` (S-series active-low `P2.1` physical toggle button with 50 ms debounce, toggling both outputs together). Manual `ms213xtool tx avmute on|off` and `--auto on|off` (transition AVMUTE during mode changes) control `0xFB0E[7]` independently.
- **Signaling and InfoFrame overrides**: `ms213xtool tx dvi auto|force|rgb|hdmi-rgb` overrides DVI/HDMI signaling and RGB clamp. `ms213xtool tx hdr auto|strip` strips HDR10/HLG DRM (`0x87`) packets. `ms213xtool tx vsif auto|passthrough|strip` controls Vendor-Specific InfoFrames (`passthrough` forwards raw received VSIF on S-series).
- **TX audio volume, mute, swap, and S-series source replacement**: `ms213xtool tx audio-vol [bypass|0..255|-XdB] [--mute on|off] [--swap-lr on|off]` controls `0xFB70..0xFB75`, `0xFB07[2]`, and `0xFB37`. On MS2131S, `ms213xtool tx audio-src hdmi|mic|line|i2s2` replaces loop-out audio via `0xD28E[5:4]` and `0xD28D[2:1]` (see [audio.md](audio.md)).
- **Persistence safety**: `ms213xtool config save` persists blank color, `cap_pattern`, `blank_opts`, output/HDR/VSIF modes, and TX audio settings in the companion SPI NVS record (`NVS_F_TX_CTRL = 0x04`), while transient `tx_blank_en`, `cap_blank_en`, and `avmute_en` always boot cleared (`0`).

```sh
ms213xtool tx                                    # Show live TX and privacy state
ms213xtool tx blank                              # Blank both (matching solid white #FFFFFF / 0x04)
ms213xtool tx blank blue                         # Blank both (matching solid blue #0000FF / 0x01)
ms213xtool tx blank #000040 --mute-audio         # Custom loop-out RGB + mute audio
ms213xtool tx blank --cap-pattern colorbar       # 8-color SMPTE (0x08) on USB capture
ms213xtool tx blank off                          # Unblank both outputs
ms213xtool tx dvi force                          # Force DVI RGB loop-out
ms213xtool tx hdr strip                          # Strip HDR10/HLG DRM InfoFrames on loop-out
ms213xtool tx audio-src mic                      # MS2131S: replace TX audio with 3.5 mm mic
```

### V2 Idle Workaround

> Note (non-S V2 MS2131): Stopping UVC powers off FracPLL (`0xD140`), which stalls the TX shell clock. After TX unmute, if `0xD140[2:0]` is off and `0xF00E[0] == 0`, firmware pulses FracPLL on for 10 ms (`spin2(10)`) and restores idle state so TX latches cleanly.

## Upstream EDID RAM and Live Upload

The upstream DDC slave exposes a 256-byte on-chip EDID RAM to the HDMI source on DDC address `0x50`. Because CPU reads of hardware EDID RAM return garbage while it is gated to the DDC bus, firmware keeps shadow and staging copies in XRAM.

| Region | Address | Access and Role |
|---|---|---|
| Upstream EDID RAM | `0xF900..0xF9FF` | Served on DDC `0x50`. Set `REG_EDID_GATE` (`0xF062[7] = 1`) for CPU writes, then `0` to hand access back to the DDC slave |
| `XRAM_EDID_SHADOW` | `0x2000..0x20FF` | Readable XRAM mirror updated on every EDID write (reading `0xF900` over HID returns garbage while `0xF062[7] == 0`) |
| `XRAM_EDID_STAGE` | `0x2100..0x21FF` | Host upload staging buffer written via HID `0xB6` before committing with `HID 0xA0 0x05` |

### Fallback EDID (`fallback_edid[256]`)

When downstream DDC cloning is disabled or unavailable, firmware serves a compiled SDR-only EDID 1.3 + CTA-861 Rev 3 block (`edid-decode --check` clean, including `720x400@70` VGA text and `1440p30`).

| Build Option | LPCM Audio | Speaker Mask | Block 1 Checksum |
|---|---|---|---|
| Default | 2ch LPCM (`0x09`) | `0x01` | `0x97` |
| `-Duac_6ch=true` | 6ch LPCM (`0x0D`) | 5.1 (`0x0F`) | `0x85` |

### HPD and SCDC Reset

Whenever firmware replaces the upstream EDID, it drops Hot Plug Detect and resets HDMI 2.0 SCDC state so the source re-reads EDID and renegotiates link scrambling cleanly:

1. **Drop HPD**: Clear `0xF063[3]` and `0xE000[0]`.
2. **Reset SCDC**: Pulse `RX_SCDC_CFG[1]` (`0xE808`) to reset upstream HDMI 2.0 scrambling and clock-ratio state.
3. **Hold low on boot**: Boot holds HPD low non-blockingly for 100 ms (10 ticks).

### Live Runtime Upload (`HID 0xA0 0x05`)

To push a custom EDID at runtime, stage 128 or 256 bytes into `XRAM_EDID_STAGE` (`0x2100..0x21FF`) via `0xB6`, then send `A0 05 <action> <hold_ticks>` (`hold_ticks` in 10 ms units, default `30`, clamped `10..100`).

| Action | Behavior |
|---|---|
| `0` | Clear override, reload `fallback_edid` (resuming downstream DDC when `edid_mode == 0`), and pulse HPD |
| `1` | Validate header (`00 FF..FF 00`) and Block 0/1 checksums, drop HPD, copy `0x2100` to `0xF900` + `0x2000`, set `edid_runtime_override = 1` (`0x1F39[7]`), and hold HPD low for `hold_ticks` |
| `2` | Pulse HPD only |

## Downstream HW DDC and CTA-861 Filter

On TX chips, when `cfg_live.edid_mode == 0` and `edid_runtime_override == 0`, a state machine watches downstream sink HPD (`0xFB02[0]`), reads the sink EDID over hardware DDC, filters it to the bridge's 340 MHz and audio limits, and presents it upstream.

| State | Val | Behavior |
|---|---|---|
| `EDID_ST_FALLBACK` | `0` | Serves fallback EDID. 5 ticks (50 ms) sink HPD high (outside 1 s cooldown) transitions to `READ_SINK` |
| `EDID_ST_READ_SINK` | `1` | Reads sink EDID via HW DDC (max 2 tries). On OK, drops HPD, writes filtered EDID to `0xF900` + `0x2000`, and enters `HPD_HOLD` for 150 ms. On fail, backs off 1 s |
| `EDID_ST_HPD_HOLD` | `2` | Holds upstream HPD low for `hpd_hold_cnt` ticks, re-asserts if `0xF024[0] == 1`, and applies TX if locked |
| `EDID_ST_SINK_ACTIVE` | `3` | Serves filtered sink EDID. 20 ticks (200 ms) sink HPD low stops TX, reloads fallback, and pulses upstream HPD |

### Hardware DDC Master (`0xFD80..0xFDA7`)

The downstream DDC master reads each 128-byte EDID block as sixteen 8-byte bursts from `0xFDA0..0xFDA7`. Each burst polls `0xFD17[1:0] == 2` for completion and acknowledges with `0xFD20 = 0x0C`.

| EDID Blocks | `REG_DDC_CMD` | Addressing |
|---|---|---|
| Blocks `0..1` | `0x04` | DDC address `0x50`, offsets `0x00` / `0x80` |
| Blocks `2..3` (if Block `1` is Block Map `0xF0`) | `0x08` (E-DDC) | `REG_DDC_SEG_POINTER = 0x30`, `INDEX = 1` |

### CTA-861 and 340 MHz Filter Rules

The filter rewrites downstream sink EDIDs to fit the bridge's 340 MHz TMDS ceiling and UAC audio capabilities while preserving HDR metadata.

| Block / Field | Filter Behavior |
|---|---|
| 340 MHz pixel clock cap (`34000` in 10 kHz) | Retains DTDs `<= 340` MHz (including `2560x1080@60`, `3440x1440@50/60`), halves clocks `> 340` MHz, and caps Display Range Limits (`0xFD` byte `9`) at `0x22` (340 MHz) |
| 4K60 VIC remap | Remaps 600 MHz VICs (`96, 97, 101, 102, 106, 107`) to 300 MHz (`94, 95, 99, 100, 104, 105`), emits a YCbCr 4:2:0 VDB (ext tag `0x0E`) for 297 MHz 4K60 4:2:0, and drops Y420CMDB (`0x0F`) and HF-VSDB (`D8 5D C4`) |
| HDMI 1.4 VSDB (`03 0C 00`) | Caps `Max_TMDS_Clock` at `0x44` (340 MHz) |
| Audio and Speaker (tags `1`, `4`) | Keeps LPCM (format `1`) only, clamped to 2ch (or 6ch under `-Duac_6ch=true`), deduplicated. Synthesizes missing ADB, Speaker, VSDB, and VCDB (`0xE2 0x00`) |
| Extended blocks (tag `7`) | Preserves colorimetry (`0x05`) and HDR static metadata (`0x06`) verbatim. Sets `QS = 1` on VCDB (`0x00`) |
| DVI sinks | Synthesizes CTA-861 Rev 3 extension and sets `sink_caps.is_hdmi = 0`, `ycc = 0` for DVI RGB loop-out |

## HDMI CEC, ARC, and eARC (Not Supported)

Hardware HDMI CEC, ARC, and eARC are absent across MS2130, MS2131, MS2130S, and MS2131S (see also [hardware.md](hardware.md#hardware-absent-and-silicon-impossible-features)).

**No CEC MMIO aperture (live probe verified on `MS2131` and `MS2131S`):**

| Address Range | Assignment / Probe Result |
|---|---|
| `0xE000..0xEFFF` | 4 KiB HDMI RX aperture only (`0xE600` followed by unallocated `0xE700..0xE7FF`, then `0xE800..0xE828` HDMI 2.0 / SCDC) |
| `0xEFF4` / `0xEFF8` | Reads `0x0000005F` / `0x0000211A` on both `MS2131` and `MS2131S`. Clearing `0xEFF4` to `0x00000000` wedges RX PHY (`0xE2C0 = 0x43`, `0xE824..0xE82B = 0xFFFF`) until cold reset |
| `0xEC00..0xEC5F` | Reads `0x00` and ignores `0xAA`/`0x55` 32-bit writes on both `MS2131` and `MS2131S` even when `0xEFF4 = 0` |
| `0xF000..0xFFFF` | System, video, TX, and chip ID MMIO (including `0xFF00..0xFF02` `REG_CHIP_ID`) |

**No CEC pin:** Neither QFN-64 nor LQFP-100 bonds a CEC pin, and HDMI pin `13` is NC on HDMI IN and OUT on tested boards. Custom PCBs require an external CEC bridge MCU or a 5 V-tolerant open-drain level shifter on a spare GPIO (`GPIO6` / `GPIO7` via `P2` / `P3` SFRs) for software bit-banging.

## Source Files

| File | Scope |
|---|---|
| `firmware/src/hdmi_rx.c` | DWC HDMI RX MMIO, Gen3 PHY sequence, 10 ms lock FSM, deep color, DRM |
| `firmware/src/hdmi_tx.c` | Loop-out CSC, TX PHY serial master, TX shell, V2 idle FracPLL pulse |
| `firmware/src/edid.c` | Upstream EDID RAM/shadow, HPD/SCDC reset, live upload, HW DDC FSM |
| `firmware/src/edid_filter.c` | 340 MHz / CTA-861 / 4K60 VIC / LPCM EDID sanitizer |
| `host/src/proto/hdmi.rs` | Host HDMI timing and deep-color cross-checks |
| `host/src/proto/edid.rs` | Host EDID upload, validation, and preset tooling |
