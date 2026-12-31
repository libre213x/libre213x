# Audio

This document covers the audio subsystem across the non-S (MS2130 / MS2131, V2) and S-series (MS2130S / MS2131S, V3) MacroSilicon capture bridges. It details HDMI audio clock recovery, sample-rate conversion and mixing, USB Audio Class 1.0 capture and playback, S/PDIF output, and external CJC8988 analog codec control.

## Signal Flow

Incoming HDMI audio packets enter the DWC HDMI RX audio FIFO and feed the AUPLL clock generator. From there, audio routes to the USB Audio Class (UAC) streamer, the Audio Serial Port (ASP) for S/PDIF or external DAC output, and the HDMI TX loop-out shell on MS2131 and MS2131S.

### Non-S (MS2130 / MS2131, V2)

```text
HDMI RX Audio Packets -> DWC RX ACR + FIFO (0xE240..0xE394)
                         |
                         +--> AUPLL (0xFC00..0xFC3B) [256*fs / 128*fs recovery]
                         |
                         +--> V2 Audio Mixer (0xF0A0..0xF0A6)
                         |      -> Audio Clock/ASRC (0xF0B0..0xF0B8)
                         |      -> USB Audio Streamer (0xF100..0xF10D)
                         |      -> EP5 Isochronous IN (0x82, 48 kHz 16-bit 2ch)
                         |
                         +--> Audio Serial Port (0xD090..0xD0AC, MS2131)
                         |      -> Pin 73 SPDIFOUT / I2S Out (CJC8988 DAC)
                         |
                         +--> HDMI TX Audio Shell (0xFB30..0xFB35, MS2131)

External CJC8988 (I2C 0x34, MS2131) I2S Mic In (P2.1 detect) -> MIX2 (0xF0A2)
```

### S-Series (MS2130S / MS2131S, V3)

```text
I2SIN1 (SD0, CJC8988 mic) --+-> MUX1 (0xD28D[2:1]) -> ASRC1 -> ChConv -> MUX4[0]
I2SIN2 (SD1, line in)     --+-> MUX2 (0xD28D[4:3]) -> ASRC2 -> MIX1 A (0xD284)
I2SIN3 (SD2)              --+-> MUX3 (0xD28D[6:5]) -> ASRC3 -> MIX1 B
                                                               |
HDMI RX Audio ----+--> SPDIFOUT (pin 73 via ASP 0xD090..0xD0AC) |
                  +--> HDMI TX Audio Selector (0xD28E[5:4]=2)   |
                  +--> ASRC(HD) --+--> MIX2 B (0xD286) <--------+
                                  |      |
                                  |      +--> MUX4[1] (mixed 2ch capture)
                                  +---------> MUX4[2] (HDMI RX direct: 6ch / MS2130S)
                                  +---------> MUX5[0] (HDMI RX to I2S OUT)

MUX4 (0xD28E[1:0]) -> AUD_CTRL (0xF0B0) -> USB Audio Streamer (0xF700..0xF70D)
                                        -> EP5 Isochronous IN (0x82)
                   -> MIX3 A (0xD288) -> MUX5[1] (0xD28E[3:2]) -> I2SOUT (CJC8988 DAC)
```

### S-Series Routing Constraints and HDMI TX Audio Control

The V3 mixer matrix enforces fixed datapath rules alongside runtime HDMI TX audio controls:

- **`MIX1` inputs**: Accepts only `ASRC2` and `ASRC3` (`ASRC1` feeds channel conversion and HDMI TX input `0`).
- **HDMI TX audio replacement (`MS2131S`)**: `MIX2` feeds only `MUX4` (USB capture and `MIX3`), so external inputs cannot be additively mixed with HDMI RX on HDMI TX. Instead, `ms213xtool tx audio-src hdmi|mic|line|i2s2` (or UVC XU CS `13`) replaces loop-out audio via `0xD28E[5:4]` (`0x20` HDMI RX, `0x00` `ASRC1` with `0xD28D[2:1]` selecting `0x00` `SD0` mic or `0x04` `SD2` `i2s2`, `0x10` `ASRC2` `SD1` line) and `0xF065[3] = 1`. When replaced, firmware forces `0xFB31` to 48 kHz (`0x04`) and emits a 2ch LPCM Audio InfoFrame.
- **Standalone 5 V CJC8988 activation**: Selecting `tx audio-src mic` powers on CJC8988 `AINL/R` and `ADCL/R` (`R25 = 0x0FC`) and unmutes the mic PGA/ADC even when no USB host is attached or `P0.6` mic-jack detect is high, enabling standalone 5 V HDMI audio injection after `ms213xtool config save`.
- **TX audio attenuation, mute, and L/R swap (`MS2131` / `MS2131S`)**: `ms213xtool tx audio-vol [bypass|0..255|-XdB] [--mute on|off] [--swap-lr on|off]` controls `0xFB70[0]` (`BYPASSVOL`), `0xFB71..0xFB75` (`0.5 dB/step` attenuation up to `-127.5 dB`), `0xFB07[2]` (TX audio mute), and `0xFB37` (`REG_TX_AUD_MAP0`: `0x10` normal, `0x01` L/R swap).
- **Stereo-only `MIX2`**: 6-channel (5.1) UAC must bypass `MIX2` by setting `MUX4 = 2` (`0xD28E[1:0] = 2`). Clear channel packing (`0xD2A2 = 0`, `0xD2A4 = 0`, `0xD2A6 = 0x00`).
- **Absent audio silicon features**: No native S/PDIF IN (only pin 73 `SPDIFOUT`), no hardware audio delay line, no CJC8988 notch filter, and all three `I2SIN_SD0..2` inputs share a single `I2SIN_WS`/`I2SIN_SCLK` clock pair (see [hardware.md](hardware.md#hardware-absent-and-silicon-impossible-features)).

## HDMI RX ACR Recovery

The HDMI receiver recovers the incoming audio sample rate from 20-bit Audio Clock Regeneration (ACR) packets in `RX_PKT_ACR_CTS` (`0xE390`) and `RX_PKT_ACR_N` (`0xE394`). Rate calculation always uses raw `locked_tmds` in 10 kHz units, never the deep-color-divided pixel clock.

```text
fs_100hz = (((tmds_10khz * 100) >> 7) * N) / CTS
```

Measured `fs_100hz` snaps to the nearest standard IEC 60958-3 sample rate:

| Measured `fs_100hz` | Snapped Rate | `iec958_fs_code` |
|---|---|---|
| `< 376` | 32,000 Hz | `0x03` |
| `376..459` | 44,100 Hz | `0x00` |
| `460..621` | 48,000 Hz | `0x02` |
| `622..918` | 88,200 Hz | `0x08` |
| `919..1242` | 96,000 Hz | `0x0A` |
| `1243..1838` | 176,400 Hz | `0x0C` |
| `>= 1839` | 192,000 Hz | `0x0E` |

### ACR Hardware Errata

Three DWC HDMI RX audio quirks require explicit firmware guards to prevent silent drops or lock glitches:

| Erratum | Symptom | Workaround |
|---|---|---|
| Stale latched ACR across silence | `PDEC_ACR_N` and `CTS` stay latched after audio stops or video mode changes | Gate ACR validity on `(RX_PKT_AUD_STS & 0x80) != 0 \|\| (RX_AFIFO_STS & 0x1F) != 0` (`0xE364` / `0xE27C`). When invalid, program fallback 48 kHz AUPLL (`AUDIO_RATE_FALLBACK = 4800`) while keeping `locked_audio_fs_100hz = 0` so the first real packet forces reconfiguration. |
| CTS jitter hysteresis (+/-2%) | Minor +/-1..2 CTS drift raises `RX_IRQ_PKT_CTS_CHG` (`RX_IRQ_PKT_STS[22]`), causing glitches | When `RX_IRQ_PKT_N_CHG` is clear, suppress AUPLL and FIFO resets while `aud_fs_100hz` stays within `+/- ref / 50` of `locked_audio_fs_100hz`. The locked poll loop still monitors `RX_IRQ_AFIFO_STS` (`0xEFB0`, mask `0x18`) and resets the FIFO on overflow or underflow. |
| High-rate (`88.2..192 kHz`) FIFO wedge | `RX_AFIFO_STS[4:0]` (`0xE27C`) latches `0x1D` (zero fill, permanently wedged) while video and ACR stay valid | Trigger the non-disruptive PHY CDR kick sequence below once `0x1D` persists for 5 ticks (50 ms). |

When the high-rate FIFO wedge persists for 5 ticks (50 ms), run the following recovery sequence:

1. **Kick PHY CDR**: Write `PHY_REG_FSM_OVR2` (`0x08`) `= 0x0020`. Rewrite the active EQ preset to channels `0..2` (`0x31`, `0x51`, `0x71`).
2. **Clear FIFO status flags**: Clear `RX_IRQ_AFIFO_CLR` with mask `0x18`.
3. **Pulse audio FIFO reset**: Set `AUD_FIFO_CTRL[0] = 1` with `REG_AUPLL_FIFO_EN[0] = 0`, wait `delay_units(100)`, then release reset.
4. **Enforce cooldown**: Wait 100 ticks (1 s) before allowing another kick.

### Channel Layout Changes (S-Series)

A source switching between 2ch and multichannel PCM at an unchanged sample rate leaves ACR locked, so `hdmi_rx_audio_config()` does not reset anything and the 6ch UAC channel mapping can end up wrong. When the Audio InfoFrame `CC` or `CA` changes, `rx_aud_resync_poll()` pulses the RX audio FIFO reset (`0xE240[0]`) and re-applies the active UAC alt setting about 50 ms and 200 ms later.

## AUPLL Clock Generator

The AUPLL block (`0xFC00..0xFC3B`) synthesizes the recovered `256*fs` or `128*fs` audio clock from HDMI ACR data. It clocks the RX audio FIFO, the Audio Serial Port, and the HDMI TX audio shell.

| Register | Name | Purpose |
|---|---|---|
| `0xFC00` | `REG_AUPLL_FC00` | `[7:4]` `burst_sel` (`1`, `3`, `6`), `[2:0]` hold/reset (`0x07` held, `0x00` run) |
| `0xFC01` | `REG_AUPLL_FC01` | `b1` run (`0x02`), `b4` must stay `0` (live `0x06`) |
| `0xFC03` | `REG_AUPLL_FC03` | Fixed `0x20` |
| `0xFC05` | `REG_AUPLL_FC05` | `fifo_sel` (`4`, `5`, `6`) |
| `0xFC07` | `REG_AUPLL_FC07` | V3 clears bit 5 (`0x20`) during divider programming |
| `0xFC08` | `REG_AUPLL_FC08` | Low byte of `pkt_size` (`0x40`, `0x80`, or `0x100` -> `0x00`) |
| `0xFC0F` / `0xFC10` | `REG_AUPLL_FC0F/10` | Write `0x00`, then `0x01` commit strobe |
| `0xFC16` | `REG_AUPLL_LOCK` | Read-only lock (`0x07` locked, watchdog checks `(val & 0x03) == 0x03`) |
| `0xFC21..0xFC23` | `REG_AUPLL_COEF`, `REG_AUPLL_STEP_LO/HI` | Loop filter `0x0A`, update timer `0x0300` |
| `0xFC3B` | `REG_AUPLL_FIFO_EN` | `b0` tracks `!fifo_reset` (`0` reset, `1` active) |

### AUPLL Programming Rules

Follow these four constraints whenever programming or monitoring the AUPLL:

- **Never set `0xFC01[4]`**: Setting bit 4 unlocks the AUPLL (`0xFC16` drops to `0x01`), breaking RX FIFO clocking and HDMI TX CTS. Always mask `0xFC01 &= ~0x50` (live value `0x06`).
- **Use 16-bit quotient and clamp `pkt_size`**: Compute `rate = (aud_fs_100hz * 256) / 100` (`400..34000`). Keep `n16 = 200000 / rate` 16-bit to avoid mod-256 wrap across `400..781`, and clamp `pkt_size <= 0x100` (`burst_sel = 6`).
- **Preserve `REG_EDID_GATE[7]`**: Read-modify-write `0xF062[4] = !wide` so bit 7 (the EDID RAM gate) remains untouched.
- **Run the lock watchdog**: After 50 consecutive polls with `(XBYTE[0xFC16] & 0x03) != 0x03`, pulse `REG_RX_SYS_F063[4]` low then high.

## ASRC, Mixer, and UAC Registers

Non-S (V2) and S-series (V3) silicon use different sample-rate converter and mixer blocks to feed the USB audio streamer. Both share `REG_AUD_CTRL` (`0xF0B0`) and the N/M rate registers (`0xF084..0xF086`). V3 adds a 3-mixer routing matrix (`0xD280..0xD2A7`) and a 6-channel UAC crossbar (`0xF0B9..0xF0BB`).

### Non-S (V2: `0xF0A0..0xF0A6`, `0xF0B0..0xF0B8`)

V2 routes HDMI RX audio (and optional CJC8988 mic input on MS2131) through a fixed 3-stage mixer and ASRC FIFO before streaming 48 kHz 16-bit stereo audio over USB.

| Register / Block | Default Value | Function / Override |
|---|---|---|
| `0xF0B0` (`REG_AUD_CTRL`) | `0x05` | Active and muted until host starts UAC streaming |
| `0xF0B4` | `0xFF` | ASRC FIFO watermark configuration |
| `0xF0B5` | `0x1F` | ASRC FIFO low watermark (1/8) |
| `0xF0B6` | `0xDF` | ASRC FIFO high watermark (7/8) |
| `0xF0B8` | `0x1F` | ASRC FIFO threshold |
| `MIX1` | `0x09 0x80` | Default V2 mixer stage 1 |
| `MIX2` (`0xF0A2`) | `0x08 0xFF` | Default HDMI RX direct (`0x08`). MS2131 with ACKed CJC8988 switches to `0x09` (HDMI + I2S mic sum) when `P2.1` detects a mic. |
| `MIX3` | `0x08 0x00` | Default V2 mixer stage 3 |
| `0xF0A4` / `0xF0A6` | `0xF0A6 \|= 0x01` | Default codec-less routing. MS2131 with ACKed CJC8988 clears `0xF0A4 = 0x00` and `0xF0A6[0] = 0`. |
| `0xF084..0xF086` | `0x40, 0x71, 0x02` | Nominal 48 kHz N/M rate triplet (`64/625`) |

While `alt_aud != 0`, the rate servo compares Timer 0 ticks against `DWC3_DSTS.SOFFN` and steps `0xF084..0xF086` across a 10-entry exact `N <= 94` / `M <= 1023` LUT (`-186..+178 ppm`) to absorb crystal-vs-host SOF drift. It resets to `64/625` when `alt_aud == 0`. Active rate and the 192 kHz reference are mirrored to `0xF841..0xF847`.

Non-PCM compressed HDMI streams (IEC 60958 channel-status bit 1 set) are automatically muted on UAC capture to avoid white-noise blasts.

### S-Series (V3: `0xD280..0xD2A7`, `0xF0B0..0xF0BB`)

V3 supports 48 kHz, 96 kHz, and 192 kHz N/M rate triplets, 24-bit samples, and 6-channel passthrough with hardware channel remapping. Firmware duplicates the N/M rate triplet across `0xF025..0xF027` and `0xF084..0xF086`, bracketed by toggling `REG_SYS_F00D[2]` from `0` to `1`:

| UAC Rate | Triplet (`0xF025..0xF027` and `0xF084..0xF086`) | Extra Flag |
|---|---|---|
| 48 kHz | `0x40, 0x71, 0x02` | None |
| 96 kHz | `0x80, 0x71, 0x02` | None |
| 192 kHz | `0xFF, 0x6F, 0x02` | `REG_AUD_PLL_F00A \|= 0x02` |

`REG_AUD_CTRL` (`0xF0B0`) controls V3 stream format and mute:

| Bit | Mask | Function |
|---|---|---|
| `b0` | `0x01` | Active |
| `b2` | `0x04` | Hardware mute (mirrored to `REG_UAC_MUTE` `0xD09D`; when `MS_UAC_OUT=1`, `0xF0B0[2]` tracks capture mute while `0xD09D` tracks UAC OUT mute including `alt_aud_out == 0`) |
| `b3` | `0x08` | V3 stream enable |
| `b4` | `0x10` | 24-bit PCM |
| `b6` | `0x40` | 6-channel PCM |

Bits 6 and 4 combine cleanly (`0x59`, `MPS = 864 B` = `0x0360`, `S24_3LE` 48 kHz 24-bit 6ch under `-Duac_6ch_24bit=true`). Channel packing uses `0xD2A2`, `0xD2A4`, and `0xD2A6`. Write `0x09` for 2ch and `0x00` for 6ch passthrough. On MS2130S, audio init writes only `0xD28E[1:0] = 2` (HDMI RX direct) and leaves `0xD090..0xD0AC` and the ASRC/mixer untouched.

The 6-channel hardware crossbar (`0xF0B9..0xF0BB`) maps two UAC output slots per byte from HDMI RX channels `0..5` (low nibble = even slot, high nibble = odd slot). Firmware remaps `0xF0BA` at init from CEA-861 to native SMPTE 5.1 matching `wChannelConfig = 0x003F`, while 2ch uses only slots `0..1` via `0xF0B9 = 0x10`:

| Register | UAC Slots (Hi / Lo) | Silicon Reset (CEA-861) | Firmware Init (SMPTE 5.1) |
|---|---|---|---|
| `0xF0B9` | `1 / 0` | `0x10` (`FR / FL`) | `0x10` (`FR / FL`) |
| `0xF0BA` | `3 / 2` | `0x32` (`FC / LFE`) | `0x23` (`LFE / FC`) |
| `0xF0BB` | `5 / 4` | `0x54` (`BR / BL`) | `0x54` (`BR / BL`) |

## UAC 1.0 Capture and 6-Channel Mode

All four targets expose a unity-gain (0 dB bypass) UAC 1.0 capture interface with Master Mute only (`0xF0B0[2]` / `0xD09D`, no UAC hardware volume on `0xF0A3` or `0xD287`), leaving gain control to the host. MS2131S optionally adds a UAC 1.0 playback endpoint for the headphone DAC.

| Direction | Interfaces / Endpoint | Transfer Type | Topology / Controls |
|---|---|---|---|
| Capture (all targets) | IF 2 (AC) + IF 3 (AS), EP5 (`0x82`) | Sync Iso IN (`bmAttributes = 0x0D`), USB SOF-locked fixed nominal packets | `IT(1, 0x0602) -> FU(2, Master Mute) -> OT(3, 0x0101)` |
| Playback (`ms2131s`, `ms2131s-6ch`, `ms2131s-hud`, or `-Duac_out=true`) | IF 4 / EP4 (`0x02`) | Adaptive Iso OUT (`bmAttributes = 0x09`), 48 kHz 16-bit 2ch (192 B) | `FU(5, Master Mute)` only |

IF 3 alternate settings map directly to `0xF0B0`, channel packing, and `MUX4`:

| Target / Build | IF 3 Alt Settings (EP `0x82`, 1 ms) | MPS | `0xF0B0` | `0xD2A2/A4/A6` | `0xD28E[1:0]` |
|---|---|---|---|---|---|
| MS2130 / MS2131 (V2) | Alt 1: 48 kHz, 16-bit, 2ch | 192 B | `0x01` | - | - |
| S-series (default) | Alt 1: 96 kHz, 24-bit, 2ch | 576 B | `0x19` | `0x09` | `1` (31S) / `2` (30S) |
| S-series (default) | Alt 2: 48 kHz, 16-bit, 2ch | 192 B | `0x09` | `0x09` | `1` (31S) / `2` (30S) |
| S-series (default) | Alt 3: 48 kHz, 16-bit, 6ch (5.1) | 576 B | `0x49` | `0x00` | `2` (HDMI RX direct) |
| S-series (default) | Alt 4: 48 kHz, 24-bit, 2ch | 288 B | `0x19` | `0x09` | `1` (31S) / `2` (30S) |
| S-series `-Duac_6ch=true` | Alt 1 only: 48 kHz, 16-bit, 6ch (5.1) | 576 B | `0x49` | `0x00` | `2` (HDMI RX direct) |
| S-series `-Duac_6ch_24bit=true` | Alt 1 only: 48 kHz, 24-bit, 6ch (5.1) | 864 B | `0x59` | `0x00` | `2` (HDMI RX direct) |

### 6-Channel Host and Channel-Order Notes

Host audio stacks handle multi-alt UAC descriptors and 5.1 channel maps differently across operating systems:

- **Composite topology**: `-Duac_6ch=true` (`ms2131s-6ch`, or `-Dchip=ms2130s -Duac_6ch=true`) and `-Duac_6ch_24bit=true` drop only the stereo UAC alts from IF 3 and pair with a 6ch LPCM (`0x0D`) + 5.1 (`0x0F`) fallback EDID.
- **Fallback EDID LPCM sample rates**: V3 fallback EDID (`MS2130S` / `MS2131S`, both 2ch and 6ch) advertises 32, 44.1, 48, 88.2, and 96 kHz (`sample_rates_mask = 0x1F`) to match V3 UAC Alt 1 (`96 kHz / 24-bit / 2ch`), whereas V2 fallback EDID (`MS2130` / `MS2131`) stays at 32, 44.1, and 48 kHz (`sample_rates_mask = 0x07`).
- **SMPTE 5.1 channel order**: With `0xF0BA = 0x23`, slots map to `0:FL, 1:FR, 2:FC, 3:LFE, 4:BL, 5:BR` without software channel swapping. Restore raw CEA-861 (`LFE`/`FC`) order at runtime with:

```sh
ms213xtool reg write --apply xdata 0xF0BA 0x32
```

- **Windows (`usbaudio.sys`)**: Windows latches Alt 1 only (use `-6ch` builds) and caches endpoint format by VID, PID, and serial. Setting `MS_UAC_6CH=1` sets `bcdDevice` low-byte bit 0 (`0x01`, or `0x02` for `MS_UAC_6CH_24BIT=1`) alongside bit 2 (`0x04`) when `MS_UAC_OUT=1` (`0x3105`/`0x2105` on `ms2131s-6ch` vs `0x3104`/`0x2104` on `ms2131s`, or `0x3101`/`0x2101` without UAC OUT), and increments the last ASCII digit of the USB serial mod 10 (`+1` for 16-bit, `+2` for 24-bit) or the last JEDEC `0x4B` UID hex nibble mod 16 (skipped when `serial_override` is explicitly set) so a replug or `--reboot` enumerates a fresh 6ch endpoint. Capture with WASAPI rather than DirectShow (`dshow` forces 2ch).
- **Linux**: Default 4-alt S-series images already stream 6ch on Alt 3, but the fallback EDID advertises 2ch LPCM until a 6ch EDID is loaded (volatile until replug) or a `-6ch` image is flashed:

```sh
ms213xtool edid write 6ch.edid
arecord -D hw:CARD=MS213x,DEV=0 -f S16_LE -r 48000 -c 6 out.wav
```

## Audio Serial Port and Pin 73 S/PDIF

The Audio Serial Port (`0xD090..0xD0AC`) generates I2S clocks for the external CJC8988 codec and drives optional S/PDIF output on MS2131 pin 73. S/PDIF output is enabled at build time with `-Dspdif=true` (`MS_ENABLE_SPDIF_I2S_OUT=1`, `MS_CAP_SPDIF_OUT = 0x02`) or at runtime via `MSCF` key `5` (`spdif_out_mode`).

### 7-Rate ASP Clock Table

`REG_ASP_MCLK_BY_800` (`0xD091..0xD092`, LE16 = `MCLK / 800`, with 44.1 kHz using exact `11.2896 MHz / 800 = 0x3720`) and `REG_ASP_MCLK_RATIO` (`0xD093`) scale across all seven IEC 60958-3 rates:

| Rate | `iec958_fs_code` | `0xD093` (`MCLK_RATIO`) | `0xD091..0xD092` (`MCLK / 800`) | Effective MCLK |
|---|---|---|---|---|
| 32 kHz | `0x03` | `0x21` (256fs x2) | `0x5000` (20,480) | 16.384 MHz |
| 44.1 kHz | `0x00` | `0x20` (256fs) | `0x3720` (14,112) | 11.2896 MHz |
| 48 kHz | `0x02` | `0x20` (256fs) | `0x3C00` (15,360) | 12.288 MHz |
| 88.2 kHz | `0x08` | `0x10` (128fs) | `0x3720` (14,112) | 11.2896 MHz |
| 96 kHz | `0x0A` | `0x10` (128fs) | `0x3C00` (15,360) | 12.288 MHz |
| 176.4 kHz | `0x0C` | `0x00` (64fs) | `0x3720` (14,112) | 11.2896 MHz |
| 192 kHz | `0x0E` | `0x00` (64fs) | `0x3C00` (15,360) | 12.288 MHz |

### MS2131 Pin 73 (`SPDIFOUT`) Enable Sequence

Enabling S/PDIF output unmasks the RX audio bus, configures ASP clocks and framing, and routes pin 73 without disturbing SPI pin muxing:

1. **Unmask RX audio outputs**: Clear `RX_ASAO_CTRL` (`0xE260[10:1]`, mask `0x000007FE`) to unmask S/PDIF (`[4:1]`) and I2S (`[10:5]`).
2. **Load ASP framing defaults**: Keep channel map `0xD097..0xD09A` at reset (`10 32 54 76`) and write the framing registers in the table below.
3. **Assert reset and power on**: Hold ASP in reset (`0xF00C &= ~0x20`) and clear power-down bits (`0xF015 &= ~0x14`). Enable clocks and power (`0xF004 |= 0x20`, `0xF005 |= 0x10`).
4. **Switch `REG_ASP_CTRL` (`0xD090`) to run mode**: Move from reset `0x01` to `0x02`. Set `|= 0x02` first, then clear `&= ~0x01`.
5. **Program clocks and enable output**: Write `0xD091..0xD093` and set `REG_ASP_FORMAT` (`0xD096`: `0x21` 24-bit 2ch when `MS_HAS_EXT_CODEC=1` on MS2131 and MS2131S, matching CJC8988 `R7=0x0A`, or `0x11` 16-bit 2ch when `MS_HAS_EXT_CODEC=0`). Release reset (`0xF00C |= 0x20`) and enable output (`0xD09C |= 0x08`).
6. **Route pin 73**: Clear `REG_PIN_MUX` (`0xF01F[6:5]`) while keeping bit 4 (`0x10`, SPI mux) set. Clear `0xF01D[3:0]` from `0x2` to `0x0`.

| Register | Value |
|---|---|
| `0xD09B` | `0xFF` |
| `0xD0A7[7:4]` | `0xB` |
| `0xD0A8` | `0x30` |
| `0xD0A9` | `0x20` |
| `0xD0AA` | `0x01` |
| `0xD0AB` | `0x03` |
| `0xD0AC` | `0x00` |

Disabling S/PDIF reverses `0xD090`, `0xD09C`, and `0xD0AA` when `MS_HAS_EXT_CODEC=0`. When `MS_HAS_EXT_CODEC=1` (MS2131 and MS2131S), ASP starts in `audio_init()` after AUPLL divider configuration and remains active unconditionally across init and rate changes to keep CJC8988 I2S clocks running (`REG_ASP_FORMAT` = `0x21` 24-bit 2ch on both MS2131 and MS2131S), so disabling S/PDIF only returns `0xF01D[3:0]` to `0x2`.

## External CJC8988 Analog Codec

Boards with `MS_HAS_EXT_CODEC=1` (`MS_CAP_EXT_CODEC = 0x04`) mount a CJC8988 (WM8988-compatible) audio codec at 7-bit I2C address `0x1A` (write byte `0x34`) for a 3.5 mm microphone ADC and headphone DAC. MS2131S boards also pair an ES7240 line-in ADC on `I2SIN_SD1`.

### Shared I2C Bus, Jack Detect, and Arbitration

The CJC8988 I2C lines share physical pins with the SPI flash bus, so firmware arbitrates pin muxing and defers flash traffic around every codec transaction.

| Signal | Pin / Register | Notes |
|---|---|---|
| `SDA` | `P2.3` (`SDA_IN`) / `P3.3` (open-drain) | Shared with SPI bus pins |
| `SCL` | `P2.4` (`SCL_IN`) / `P3.4` (open-drain) | Shared with SPI bus pins, up to 8 clock-stretch polls on MS2131S |
| MS2131S mic detect | `P0.6` (LQFP-100 pin 56) | Active-low, 20-poll debounce |
| MS2131 mic detect | `P2.1` (pull-up via `P3_CFG[1] = 1`) | Active-high, 20-poll debounce, polled only after `0x34` ACKs. Never access `P0` (`0x80`) on non-S MS2131 (pin 56 is `DVSS_6` GND). |

Codec bus arbitration and cold-boot probing follow this sequence:

1. **Initialize SPI first**: Run codec init after SPI init so SPI `CS#` (`P2.2`) is high.
2. **Acquire bus lock**: Set `codec_i2c_busy = 1` before touching I2C to block HID SPI, `P2`, and `PIN_MUX` writes and defer main-loop NVS flash operations.
3. **Switch mux and clear bus**: Save `REG_PIN_MUX`, clear `0xF01F` bits 7 and 4 (`&= ~0x90`), and run a bus-clear sequence (`START`, 9 `SCL` clocks with `SDA` high, `START`, `STOP`).
4. **Retry cold-boot reset**: Because CJC8988 power-on reset can lag cold USB plug-in, periodic polling retries `R15` up to 4 times at 500 ms intervals until ACK. If the codec still does not respond, polling stops permanently.

### Non-S MS2131 Bring-Up and Mic Routing

V2 lacks the V3 mixer matrix (`0xD280..0xD2A7`). Because HID `0xA0 0x07`/`0x08` mixer commands are absent, `MS_AUDIO_MIXER_CAPABLE` and `MS_CAP2_AUDIO_MIXER` stay `0`. At boot, `REG_UNIT_OFF[4] = 0` and `0xF0A6[0] = 1` keep codec-less V2 boards running unchanged until `0x34` ACKs `R15`.

On ACK, firmware sends a fixed-level bring-up sequence in 9-bit `(reg << 1) | b8` format:

1. **Reset and mute**: Reset `R15`, wait `delay_units(250)`, and mute PGAs, DAC, outputs, and ADCs.
2. **Set I2S format and mixers**: Configure `R7 = 0x0A` (24-bit I2S slave), `R8 = 0x00` (256fs), and `R34..R37` DAC mixers.
3. **Power up VMID and outputs**: Write `R25 = 0x0C0` (`2x50k VMID + VREF`, AIN/ADC off) and `R26 = 0x1F8` (DAC + `LOUT1`/`ROUT1` + `LOUT2`/`ROUT2` on), then wait `delay_units(50)` for VMID settle.
4. **Unmute DAC and outputs**: Set `R10/R11 = 0xFE`, `R5 = 0x00`, and `R2/R3/R40/R41 = 0xEE` (`-11 dB` with `ZC=1`).
5. **Apply V2 codec routing**:
   - Enable unit and codec routing: `REG_UNIT_OFF &= ~0x10`, `0xF0A6 &= ~0x01`, `0xF0A4 = 0x00`.
   - Set `MIX2` direct path: `0xF0A2 = 0x08`, `0xF0A3 = 0xFF`.

Once `codec_inited != 0`, `P2.1` drives dynamic mic routing after 20 debounced polls:

| `P2.1` State | `R25` | PGA / ADC (`R0/R1`, `R21/R22`) | V2 Mixer (`0xF0A2`) |
|---|---|---|---|
| `1` (mic plugged) | `0xFC` | Unmute `R0/R1 = 0x23`, `R21/R22 = 0xC3` | `0x09` (HDMI + I2S mic sum) |
| `0` (unplugged, or boards tying `P2.1` low as an HDCP strap) | `0xC0` | Mute `R0/R1 = 0xA3`, `R21/R22 = 0x00` | `0x08` (HDMI direct) |

### MS2131S Bring-Up, Volume Staging, and Mixer Persistence

With `MS_AUDIO_MIXER_CAPABLE=1`, hardware init enables ASP (`0xD090 = 0x02`, `0xD096 = 0x21`). It also sets `0xD28E = 0x21` (`MUX4 = 1` `MIX2 -> USB`, `MUX5 = 0` `HDMI RX -> DAC`) and clears `0xD2A1[2]`.

The 30-pair `cjc8988_init_table` (`byte0[7:1]` = reg, `byte0[0]` = bit 8, see [registers.md](registers.md#external-cjc8988-codec-registers-i2c-0x34-r0r67)) runs the following sequence:

1. **Software reset**: Issue `R15` (abort on NACK, otherwise wait `delay_units(250)`).
2. **Mute paths and enable zero-cross timeout**: Mute PGA, `LOUT1`, DAC, ADC, and `LOUT2` (`R0..R3`, `R10..R11`, `R21..R22`, `R40..R41`) and set `R23 = 0x01`.
3. **Configure I2S and DAC mixers**: Set 24-bit I2S slave (`R7 = 0x0A`), 256fs (`R8 = 0x00`), and `R34..R37` DAC mixers.
4. **Power up VMID and headphone path**: Write `R25 = 0x0C0` (`2x50k VMID + VREF`, AIN/ADC off while mic idle) and `R26 = 0x1F8` (DAC + `LOUT1`/`ROUT1` + `LOUT2`/`ROUT2` on), then wait for VMID settle.
5. **Ramp headphone output**: Set digital DAC near 0 dB (`R10/R11 = 0xFE`) and ramp analog `LOUT1V`/`ROUT1V` (`R2/R3`) and `LOUT2V`/`ROUT2V` (`R40/R41`, `ZC=1`) from `-73 dB` (`0x30`) to `-11 dB` (`0x6E`).

At runtime, `hp_vol` (`1..255`) applies attenuation to analog `R2/R3` and `R40/R41` (`0..-73 dB`, capped at `0 dB`) first and keeps digital `R10/R11` at `0.0/-0.5 dB` for `hp_vol >= 108`. Mic `AINL/R` and `ADCL/R` (`R25 = 0x0FC`) power on when `mic_plugged != 0`, `capture` is `mic`/`mix`, or `tx_ctrl.aud_src == mic` and unmuted. Both `rx_drop_lock()` clearing `aud_non_pcm` and delayed `audio_codec_init()` flag `MIXER_DIRTY_HP` so headphone mute stays synchronized with live non-PCM transitions.

In 2ch UAC mode, `P0.6` (20-poll debounce) switches dynamic mic routing, while 6ch UAC always bypasses the mixer:

| Mode / `P0.6` State | Route | Mux and Mixer Settings | Extra |
|---|---|---|---|
| 2ch, unplugged | Route 6 | `MUX2 = SD1`, `MUX4 = MIX2`, `MIX1 = PASS_A` (`0xD284 = 0x08`), `MIX2 = SUM` (`0xD286 = 0x09`) | - |
| 2ch, mic plugged (`P0.6 == 0`) | Route 11 | Adds `MUX3 = SD0` (mic ADC), `MIX1 = SUM` (`0xD284 = 0x09`), `MIX2 = SUM` (`0xD286 = 0x09`) | Sets `REG_SYS_F00D[5]` |
| 6ch UAC | Direct | Forces `MUX4 = 2` (HDMI RX direct) | Bypasses `MIX2` |

`mixer_state` (capture and monitor routing, balance, mic gain/mute, and ADC/HP volume/mute) is volatile in RAM by default. `ms213xtool config save` (`0xA0 0x0B`) persists it alongside policy config in 2-sector SPI NVS (`NVS_F_MIXER`), boot restores it before audio and codec init, and `ms213xtool config reset-saved` clears NVS and restores `MIXER_DEF_*` defaults.

## Source Files

| File | Scope |
|---|---|
| `firmware/src/audio_common.c` | AUPLL divider math, ASP 7-rate clock table, S/PDIF enable |
| `firmware/src/audio_v2.c` | V2 mixer, FIFO watermarks, SOF N/M rate servo |
| `firmware/src/audio_v3.c` | V3 ASRC/mixer matrix, 6ch crossbar, rate triplets |
| `firmware/src/codec_v2.c` | Non-S MS2131 CJC8988 bring-up and `P2.1` mic detect |
| `firmware/src/codec_cjc8988.c` | MS2131S CJC8988 bring-up, volume staging, `P0.6` mic routing |
| `firmware/src/uac.c` | UAC 1.0 alt settings, mute control, UAC OUT handling |
| `firmware/src/hdmi_rx.c` | ACR packet extraction, CTS hysteresis, FIFO wedge recovery |
| `firmware/src/usb_desc.c` | UAC descriptor topology and 6ch serial/bcdDevice handling |
| `host/src/proto/audio.rs` | Host mixer and audio protocol support |
