# Register Reference

Dual-family register map for MacroSilicon MS2130/MS2131 (V2) and MS2130S/MS2131S (V3), matching [ms213x.h](../firmware/include/ms213x.h), `firmware/include/reg_*.h`, [dwc3.h](../firmware/include/dwc3.h), and [regs.rs](../host/src/proto/regs.rs).
See [hardware.md](hardware.md) for memory spaces, code banking, PLL formulas, and bus bridges.

## Register Range Quick Index

Use this index to jump directly to any register block, bus rule, or fixed XRAM layout.

| Space | Address Range | Section | Scope |
|---|---|---|---|
| All | `-` | [Bus Access Conventions and Hazards](#bus-access-conventions-and-hazards) | Ordering rules, double-read windows, RAZ/WI holes, hazardous skip list |
| 8051 SFR | `0x80..0xFF` | [8051 Special Function Registers](#8051-special-function-registers-sfr-0x800xff) | Direct SFRs, SPI master, SFR Windows A/B, V3 boot/clock |
| XDATA MMIO | `0xD000..0xD0FF` | [Audio Serial Port, UAC Mute, and V2 SDRAM Win 2](#audio-serial-port-uac-mute-and-v2-sdram-win-2-0xd0000xd0ff) | `0xD002` remap, V2 Win 2 (`0xD040..0xD063`), SPDIF/I2S ASP (`0xD090..0xD0AC`) |
| XDATA MMIO | `0xD100..0xD25E` | [Clock PLLs](#clock-plls-0xd1000xd25e) | V2 integer + frac PLLs, V3 6x fractional-N PLLs |
| XDATA MMIO | `0xD280..0xD2A7`, `0xF0A0..0xF0A6` | [Audio ASRC and Mixer](#audio-asrc-and-mixer-0xf0a00xf0a6--0xd2800xd2a7) | Audio mixers, V3 ASRC enables, I2S routing muxes, S-series TX audio source |
| XDATA MMIO | `0xE000..0xEFFF` | [Synopsys DWC HDMI RX](#synopsys-dwc-hdmi-rx-0xe0000xefff) | 32-bit LE link, timing, PHY Gen3 `IREG`, InfoFrames, SCDC, IRQs |
| XDATA MMIO | `0xF000..0xF0FF` | [System Control, Pads, Timers, and Audio](#system-control-pads-timers-and-audio-0xf0000xf0ff) | Clocks, gates, pads, V2 input staging, Timer 0, SDRAM page window, 6ch crossbar |
| XDATA MMIO | `0xF100..0xF16F`, `0xF700..0xF7EF` | [USB Streamers, V3 Staging / Fill DMA / LUT, and V2 Idle Scaler](#usb-streamers-v3-staging--fill-dma--lut-and-v2-idle-scaler-0xf1000xf16f--0xf7000xf7ef) | EP4/EP5/EP7 streamers, V3 capture staging, fill DMA, `0xF160` LUT, V2 `0xF700` SVGA block |
| XDATA MMIO | `0xF200..0xF223` | [USB PHY and Bring-Up Glue](#usb-phy-and-bring-up-glue-0xf2000xf223) | DWC3 wrapper glue and soft re-enumeration |
| XDATA MMIO | `0xF500..0xF5FF`, `0xF860`, `0xFE80` | [RX Front-End, SDRAM Windows, and Delay Tap](#rx-front-end-sdram-windows-and-delay-tap-0xf5000xf5ff-0xf860-0xfe80) | SDRAM Windows 0/2/3, read-capture delay tap, BIST |
| XDATA MMIO | `0xF600..0xF6A6` | [Scaler, OTG, and V2 Aspect Borders](#scaler-otg-and-v2-aspect-borders-0xf6000xf6a6) | Stage-1/Stage-2 scalers, OTG timing, V2 borders and OTG mirrors |
| XDATA MMIO | `0xF6B0..0xF6EA`, `0xFC80..0xFCDF` | [VEHC Picture Controls, HW Test Patterns, Live Raster, and Post-VEHC CSC](#vehc-picture-controls-hw-test-patterns-live-raster-and-post-vehc-csc-0xf6b00xf6ea--0xfc800xfcdf) | Sharpness, BCSH, mute, 32-slot HW patterns, V3 RO live raster (`0xFCBF..0xFCC2`), post-VEHC CSC (`0xFCC7..0xFCDF`) |
| XDATA MMIO | `0xF800..0xF847`, `0xFE00..0xFE67` | [MJPEG Encoder and V2 Audio Rate Shadow](#mjpeg-encoder-and-v2-audio-rate-shadow-0xf8000xf847--0xfe000xfe67) | JPEG config, Q-tables, V3 slices, V2 audio rate shadow |
| XDATA MMIO | `0xF900..0xFAFF` | [Upstream EDID RAM](#upstream-edid-ram-0xf9000xfaff) | 512-byte DDC EDID SRAM |
| XDATA MMIO | `0xFB02..0xFB75` | [HDMI TX Shell](#hdmi-tx-shell-0xfb020xfb75) | MS2131/MS2131S TX InfoFrames, blanking, GCP AVMUTE, audio vol/remap |
| XDATA MMIO | `0xFC00..0xFC3B` | [Audio PLL](#audio-pll-0xfc000xfc3b) | Dedicated audio fractional PLL, thresholds, and FIFO reset |
| XDATA MMIO | `0xFD00..0xFDEE` | [HDMI TX Misc, Hardware DDC Master, and Serial Master](#hdmi-tx-misc-hardware-ddc-master-and-serial-master-0xfd000xfdee) | TX clocks/resets, HW DDC master, TX PHY serial master (`SERM 0x00..0x3F`) |
| XDATA MMIO | `0xFF00..0xFFFF` | [Chip Identity, V2 CPU Clock Select, and V2 Reset](#chip-identity-v2-cpu-clock-select-and-v2-reset-0xff000xffff) | Chip ID, V2 boot remap, CPU clock, MCU reset |
| CJC8988 I2C | `0x34 R0..R67` | [External CJC8988 Codec Registers](#external-cjc8988-codec-registers-i2c-0x34-r0r67) | 9-bit I2C codec register map on MS2131 and MS2131S |
| DWC3 (Window A) | `0xC110..0xC89F` | [DWC3 Controller Registers via SFR Window A](#dwc3-controller-registers-via-sfr-window-a-0xc1100xc89f) | 32-bit LE USB controller MMIO, `DGCMD`, `DEPCMD`, TRB templates |
| DMA RAM (Window B) | `0x0000..0xFFFF` | [USB Controller DMA RAM Map via SFR Window B](#usb-controller-dma-ram-map-via-sfr-window-b-0x00000xffff) | 64 KiB private USB DMA buffers and TRB rings |
| Fixed XRAM | `0x1F00..0x7F09` | [Open-Firmware Fixed XRAM Structures](#open-firmware-fixed-xram-structures) | Path mode, live telemetry (`0x1F20`, `0x1F40`), EDID shadow/stage, boot guard |

## Bus Access Conventions and Hazards

Firmware accesses on-chip registers through direct 8051 SFRs, XDATA MMIO (`MOVX @DPTR`), and two SFR indirect windows for the DWC3 USB controller.
Host debugging via `ms213xtool` uses HID vendor opcodes (`0xB5`/`0xB6` for XDATA, `0xC5`/`0xC6` for whitelisted SFRs) and enforces safety rules around multi-byte and non-readable windows.

| Bus / Space | Addressing | Ordering Rule | Host Access (`ms213xtool`) |
|---|---|---|---|
| 8051 SFR (`0x80..0xFF`) | Direct 8-bit | Single-byte atomic. `SFR 0xFF` is write-only on V3 | `reg read sfr` (`0xC5`), `reg write sfr` (`0xC6`) on whitelisted SFRs |
| XDATA MMIO (`0xD000..0xFFFF`) | `MOVX @DPTR` | 8-bit unless noted. Multi-byte fields are LE unless marked BE | `reg read xdata` (`0xB5`), `reg write xdata` (`0xB6`) |
| HDMI RX MMIO (`0xE000..0xEFFF`) | `MOVX @DPTR` (32-bit LE) | Commits on byte `+3`. Bracket `+0..+3` with `EA = 0` | `0xB5` returns 4 B aligned, 1 B unaligned. Single-byte `write` needs `--force` |
| DWC3 Regs (`0xC110..0xC89F`) | SFR Window A (`0xD1..0xD6`) | Non-incrementing 32-bit LE, commits on `REGA_D3` (`0xD4`) under `EA = 0` | Internal to firmware (`sfr_win.c`) |
| USB DMA RAM (`0x0000..0xFFFF`) | SFR Window B (`0xD9..0xDE`) | Auto-incrementing 32-bit LE, advances +4 on `REGB_D3` (`0xDC`) under `EA = 0` | Internal to firmware (`sfr_win.c`) |

### Multi-Byte Commit and Indirect Read Rules

Follow these ordering rules whenever accessing 32-bit HDMI RX registers or indirect PHY Gen3 registers:

- **HDMI RX (`0xE000..0xEFFF`)**:
  - 32-bit LE words latch reads and commit writes on byte `+3`.
  - Firmware accesses bytes `+0..+3` ascending under `EA = 0` ([hdmi_rx.c](../firmware/src/hdmi_rx.c)).
  - HID `0xB5` ([hid.c](../firmware/src/hid.c)) pre-reads aligned `addr` plus 4 NOPs before reading 4 bytes, or double-reads the aligned base on unaligned reads (stride 1).
  - Single-byte host writes split transactions and require `--force`.
- **PHY Gen3 indirect reads (`0xE2C8..0xE2D4`)**:
  1. Clear `RX_IRQ_LINK_CLR` (`0xEFE8`) `= 0x70000000` before issuing the read.
  2. Write `IREG_CMD = 2` to `RX_PHY_I2C_CMD` (`0xE2D4`).
  3. Poll `RX_IRQ_LINK_STS` (`0xEFE0[30:28] == 1`), then read `RX_PHY_I2C_RDATA` (`0xE2D0`).

### Double-Read Windows and Unreadable Ranges

Some XDATA windows exhibit pipeline lag, clock-gating, or floating decode behavior (`xdata_read_stride()` in [wire.rs](../host/src/proto/wire.rs)).

| Address Range | Applies To | Behavior / Workaround |
|---|---|---|
| `0xD300..0xDFFF` (except `0xDDFF`) | V2 and V3 | Unmapped bus float (`0xFF`). Live sweeps confirm `0xDDFF` reads `0x00` (soft re-enumeration hook `B6 DD FF 5A`) while every other byte in `0xD3..0xDF` reads `0xFF` |
| `0xD200..0xD2FF` | V2 | Unmapped bus float (`0xFF`). Populated on V3 (`0xD200..0xD23F` unpopulated `PLL4` reads `0x00`, `0xD240..0xD25E` `PLL5`, `0xD280..0xD2A7` ASRC/mixer) |
| `0xE500..0xE7FF`, `0xE900..0xEEFF` | V2 and V3 | Unmapped DWC HDMI RX aperture holes (RAZ/WI `0x00`) |
| `0xF300..0xF4FF` | V2 and V3 | HID `0xB5` performs 2 reads with 1 ms delay (stride 1). Live sweep shows 24 identical non-zero bytes in `0xF300..0xF33F` across V2 and V3 (with `0xF308`/`0xF30A`/`0xF30E..0xF30F` varying per chip) and `0x00` across `0xF400..0xF43F` |
| `0xF800..0xF83F` | V2 MJPEG | HID `0xB5` performs 2 reads + 4 NOPs (stride 1, stock V2 has 1-transfer pipeline lag) |
| `0xFE00..0xFE6F` | V3 MJPEG | HID `0xB5` performs 2 reads + 4 NOPs (stride 1). Clock-gated when UVC stopped (`0xF004 = 0`, `0xF00B = 7`, `0xF00C = 0`), echoes last latched byte. V2 `0xFE00..0xFEFF` floats `0xFF` |
| `SFR 0xFF` (`CODEBANK`) | V3 | Write-only. Never readable from C or HID |
| `0xF900..0xFAFF` (`REG_EDID_RAM`) | V2 and V3 | Unreadable over HID when `EDID_GATE` (`0xF062[7]`) is `0` (returns `0x00`/`0xFF` and risks DDC contention). Read `XRAM_EDID_SHADOW` (`0x2000..0x20FF`) instead |
| `0xFF03..0xFFFF` | V3 | Undecoded bus float (`0xFF`, including `0xFF10..0xFF13` and `0xFFFE..0xFFFF`). V2 reads `02 01 00 00` at `0xFF10..0xFF13` and live status at `0xFFFE` (`0x03` idle) |

### Hazardous Sweep Skip List and Do-Not-Write Ranges

Live register sweeps on `MS2131` (V2), `MS2131S` (V3), and `MS2130S` (V3) must skip destructive read ports and trigger registers to avoid corrupting active pipelines or hanging USB:

| Space / Range | Hazard Class | Reason / Safe Protocol |
|---|---|---|
| `0xE30C..0xE30F` (`PDEC_FIFO_DATA`) | Hard skip read | Byte `+3` read pops/drains the DWC HDMI RX packet FIFO |
| `0xE0D8..0xE0DF` (`HDCP_KEY1/0`), `0xEFF0..0xEFF3` (`RX_SW_RST`) | Hard skip read/write | Write-only HDCP key port and HDMI RX soft-reset strobe |
| `0xF824..0xF827` (V2) / `0xFE24..0xFE27` (V3) (`MJPEG_QTAB_DATA`) | Hard skip read | Auto-incrementing Q-table port at `+0x27` corrupts the JPEG Q-table pointer |
| `0xF900..0xFAFF` (`REG_EDID_RAM`) | Hard skip read when `0xF062[7] == 0` | DDC contention hazard. Read `XRAM_EDID_SHADOW` (`0x2000..0x20FF`) instead |
| `0xFB0C..0xFB0F` (`REG_TX_PKT_DATA` at `0xFB0D`) | Hard skip read | Advances HDMI TX InfoFrame FIFO pointer and corrupts AVI/Audio/DRM packets |
| `0xFD80..0xFD87`, `0xFDA0..0xFDA7`, `0xFDE4..0xFDE7` | Hard skip read | `0xFD84` (`DDC_CMD`) and `0xFDE6` (`SERM_GO`) are triggers. `0xFD83` / `0xFDA0..0xFDA7` race active DDC bursts |
| `0xFFFD..0xFFFF` via HID `0xB5` | Wrap hazard | Never pass `addr >= 0xFFFD` to `0xB5` (`addr + 0..3` wraps `uint16_t` into XRAM `0x0000..0x0002`). Read 4-byte aligned `0xFFFC` instead |
| `0xF340..0xF3FF`, `0xF440..0xF4FF` | Slow bus window | 1 ms blocking double-read per byte in `0xF300..0xF4FF` (~0.6-1.0 s for 512 B). Sweep only while idle |
| `0xFFFF`, `0xFF11..0xFF13`, `0xF057..0xF058`, `0xF120`, `0xF5C0`/`0xF5CF`/`0xF5E0`/`0xF5ED`, `0xF015`, `0xF01F`, `0xFC01[4]`, `0xDDFF`, `0xF202` | Strict do-not-write | Triggers MCU reset, maps SDRAM over XRAM (`0xF058[7] = 1` crashes firmware), kicks fill DMA or SDRAM BIST, breaks SPI mux, unlocks AUPLL, or triggers soft re-enumeration |
| `SFR 0x81`, `0x99`, `0xC8..0xC9`, `0xD1..0xD6`, `0xD9..0xDE`, `0xFF` | SFR skip read/write | `0xFF` is write-only `CODEBANK`. `0xD4`/`0xDC` trigger Window A/B bus transactions (racing `usb_isr`). `0xC8..0xC9` pop SPI FIFO. Never write `0x81` (`SP`), `0x8E`, `0xA8` (`IE`), V3 `0xFA`/`0xFC`/`0xFE`, or `P0.5`/`P0.6` on V2 MS2131 |
| Indirect spaces (`DWC3`, `IREG`, `SERM`, `CJC8988`) | Concurrency guard | DWC3 Window A requires `EA = 0`. `IREG` writes `0xEFE8`/`0xE2C8`/`0xE2D4` and races 10 ms `hdmi_rx_poll()`. `SERM` applies to TX parts only (`0xFDE0 == 0x55`). CJC8988 I2C shares `P2.3`/`P2.4` with SPI flash (`0xF01F` arbitration, never write `R15` during active audio) |

## 8051 Special Function Registers (`SFR 0x80..0xFF`)

Special Function Registers are directly addressable 8-bit control registers in the 8051 core.
HID `0xC5`/`0xC6` whitelists 23 R/W SFRs on V2 and 27 R / 26 W on V3 (`0xFD` is read-only, `0xFF` is never exposed, matching `READABLE_SFRS` in [wire.rs](../host/src/proto/wire.rs)).

| Address | Name | Access | HID | Description |
|---|---|---|---|---|
| `0x80` | `P0` | R/W | V2/V3 R/W | Port 0 data (`P0.6` mic jack detect on MS2131S, never touch on MS2131) |
| `0x81` | `SP` | R/W | None | 8051 stack pointer |
| `0x82` | `DPL` | R/W | None | Data pointer low byte |
| `0x83` | `DPH` | R/W | None | Data pointer high byte |
| `0x87` | `PCON` | R/W | None | Power control |
| `0x88` | `TCON` | R/W | V2/V3 R/W | Timer/INT control (`IT0`, `IE0`, `IT1`, `IE1`, `TR0`, `TF0`, `TR1`, `TF1`) |
| `0x89` | `TMOD` | R/W | V2/V3 R/W | Standard timer mode |
| `0x8A..0x8D` | `TL0`/`TL1`/`TH0`/`TH1` | R/W | None | Unused by MS213x timers (Timer 0 uses `0xF051..0xF054`, Timer 1 uses `0xBC..0xBF`) |
| `0x8E` | `SFR_8E` | R/W | V2/V3 R/W | `MOVX` wait-state/stretch control around paged SDRAM window (`\|= 0x07` / `&= 0xF9`) |
| `0x90` | `P1` | R/W | V2/V3 R/W | Port 0 direction (`1` = input/release, `0` = output) |
| `0x98` | `SCON` | R/W | V2/V3 R/W | 8051 UART control |
| `0x99` | `SBUF` | R/W | V2/V3 R/W | 8051 UART data buffer |
| `0xA0` | `P2` | R/W | V2/V3 R/W | Port 2 data (`P2.0` LED, `P2.1` strap / V2 mic detect, `P2.2` SPI CS#, `P2.3`/`P2.4` codec I2C) |
| `0xA1` | `P1_CFG` | R/W | V2/V3 R/W | Port 0 pad pull-up / config |
| `0xA2` | `SFR_A2` | R/W | V2/V3 R/W | Vendor SFR (idle `0x00` on V2, `0x64` on V3) |
| `0xA8` | `IE` | R/W | None | Interrupt enable (`EX0`, `ET0`, `EX1`, `ET1`, `EA`) |
| `0xAA` | `SFR_AA` | R/W | V2/V3 R/W | Vendor SFR (idle `0xD9` on all four chips) |
| `0xB0` | `P3` | R/W | V2/V3 R/W | Port 2 direction (`1` = input/release, `0` = output, `P3.2 = 0` drives SPI CS#, idle `0xFA` on open FW vs `0xFF` on stock MS2130S) |
| `0xB1` | `P3_CFG` | R/W | V2/V3 R/W | Port 2 pad pull-up / config (idle `0xFF`, `P3_CFG[1] = 1` enables pull-up on `P2.1`) |
| `0xB2` | `SFR_B2` | R/W | V2/V3 R/W | Vendor SFR (idle `0x00` on all four chips) |
| `0xB8` | `IP` | R/W | None | Interrupt priority |
| `0xBA` | `SFR_BA` | R/W | V2/V3 R/W | Vendor SFR (idle `0x03` on all four chips) |
| `0xBC` | `T1_BC` | R/W | V2/V3 R/W | 32-bit Timer 1 byte 0 (LSB), reads back live running counter |
| `0xBD` | `T1_BD` | R/W | V2/V3 R/W | 32-bit Timer 1 byte 1 |
| `0xBE` | `T1_BE` | R/W | V2/V3 R/W | 32-bit Timer 1 byte 2 |
| `0xBF` | `T1_BF` | R/W | V2/V3 R/W | 32-bit Timer 1 byte 3 (MSB). 1 s reload: `0xFE91C9FF` (24 MHz) / `0xFD2393FF` (48 MHz) |
| `0xC7` | `SPIM_CFG` | R/W | V2/V3 R/W | SPI master config (`\|= 0xD0` enables controller, `[3:2]` SPI mode `[1:0]`, `[1:0]` clock div `[1:0]`, stock MS2130S boots `0x10`) |
| `0xC8` | `SPIM_CMD` | R/W | V2/V3 R/W | SPI command/status: `[7]` `SPIM_DONE` (poll and write `1` to ack), `0xC0` arm next |
| `0xC9` | `SPIM_DATA` | R/W | V2/V3 R/W | SPI master TX/RX data register (1 B single or 4 B burst) |
| `0xCA` | `SPIM_CTRL` | R/W | V2/V3 R/W | SPI master control (`[7:6]` burst mode, `[1:0]` clock div `[3:2]`) |
| `0xD0` | `PSW` | R/W | None | 8051 program status word |
| `0xD1..0xD4` | `REGA_D0..D3` | R/W | None | SFR Window A data bytes 0..3 (32-bit LE DWC3 MMIO, commits on `REGA_D3`) |
| `0xD5..0xD6` | `REGA_ADDR_L/H` | W | None | SFR Window A 16-bit DWC3 register offset |
| `0xD9..0xDC` | `REGB_D0..D3` | R/W | None | SFR Window B data bytes 0..3 (32-bit LE DMA RAM, auto-inc +4 on `REGB_D3`) |
| `0xDD..0xDE` | `REGB_ADDR_L/H` | W | None | SFR Window B 16-bit USB DMA RAM address |
| `0xE0` | `ACC` | R/W | None | 8051 accumulator |
| `0xF0` | `B` | R/W | None | 8051 B register |
| `0xFA` | `SFR_FA` | R/W | V3 R/W | V3 boot remap latch (`0x00` = Mask ROM at `0x0000`, `0x01` = CODE SRAM, idle `0x01`, mirrors V2 `0xFF11`) |
| `0xFC` | `CPU_CLK_SFR` | R/W | V3 R/W | V3 CPU clock select (`0x00` = 24 MHz XTAL, `0x01` = 48 MHz PLL0, mirrors V2 `0xFF13`) |
| `0xFD` | `SFR_FD` | R | V3 R/O | V3 read-only boot status (`0x02` after Mask ROM boot, mirrors V2 `0xFF10`) |
| `0xFE` | `SFR_FE` | R/W | V3 R/W | V3 MCU cold reset trigger (write `[0] = 0x01` to reset into `SFR 0xFA` mapping, idle `0x00`, mirrors V2 `0xFF12`) |
| `0xFF` | `CODEBANK` | W | None | V3 upper 32 KiB CODE bank select (`0` or `1`), write-only, CRT only |

## XDATA MMIO Register Map (`0xD000..0xFFFF`)

Registers are 8-bit R/W unless tagged with width (`LE16`, `LE24`, `LE32`, `BE16`) or access (`R`, `W`, `W1C`).
In dual-family tables, `-` indicates a register is absent on that silicon generation.
Live idle defaults cited below were measured on `MS2131` (V2, `A7 13 0A`), `MS2131S` (V3, `C7 13 0A`), and `MS2130S` (V3, `C7 13 0A`).

### Audio Serial Port, UAC Mute, and V2 SDRAM Win 2 (`0xD000..0xD0FF`)

Shared digital audio serial output (`0xD090..0xD0AC`, SPDIF/I2S) and UAC Feature Unit mute mirror.
On V2, `0xD040..0xD063` also holds SDRAM Window 2 (relocated to `0xF860..0xF89F` on V3).

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xD002` | `(HID remap target)` | 8b R/W | Target of HID `0xB6` write remap from `0xF202` |
| `0xD040..0xD063` | `(V2 SDRAM Win 2)` | V2, 36 B R/W | V2 secondary SDRAM window block (unmapped `0xFF` on V3, which moves Window 2 to `0xF860..0xF89F`) |
| `0xD090` | `REG_ASP_CTRL` | 8b R/W | Run/reset: write `0x01` to reset, `0x02` (`[1] = 1`, `[0] = 0`) to enable SPDIF/I2S output |
| `0xD091` | `REG_ASP_MCLK_BY_800` | LE16 R/W | `MCLK / 800` (e.g. `0x3C00` for 12.288 MHz) |
| `0xD093` | `REG_ASP_MCLK_RATIO` | 8b R/W | `[1:0]` 8.192 MHz shift, `[6:4]` `log2(MCLK / (64 * fs))` |
| `0xD095` | `(V3 ASP init)` | V3, `[5]` R/W | Bit `[5]` cleared during S-series ASP init |
| `0xD096` | `REG_ASP_FORMAT` | 8b R/W | `[2:0]` channels (`0..3` = 1/2/6/8 ch), `[6:4]` bit width (`0..3` = 8/16/24/32 bit; `0x21` 24-bit 2ch with `MS_HAS_EXT_CODEC=1` on MS2131/MS2131S, `0x11` 16-bit 2ch otherwise) |
| `0xD097..0xD09A` | `(ASP channel map)` | 4 B R/W | ASP I2S/SPDIF channel nibble map (reset `10 32 54 76`) |
| `0xD09B` | `REG_ASP_D09B` | 8b R/W | ASP configuration byte (written `0xFF`) |
| `0xD09C` | `REG_ASP_D09C` | V2, `[3]` R/W | Aux control (bit `[3]` set on init) |
| `0xD09D` | `REG_UAC_MUTE` | 8b R/W | UAC Feature Unit mute state mirror (`1` = muted, `0` = unmuted) |
| `0xD0A7..0xD0AC` | `REG_ASP_D0A7..D0AC` | 6 B R/W | ASP init constants (see below) |

`REG_ASP_D0A7..D0AC` init constants:

| Register | Init Value |
|---|---|
| `0xD0A7[7:4]` | `0xB` |
| `0xD0A8` | `0x30` |
| `0xD0A9` | `0x20` |
| `0xD0AA` | `0x01` |
| `0xD0AB` | `0x03` |
| `0xD0AC` | `0x00` |

### Clock PLLs (`0xD100..0xD25E`)

V2 provides integer PLL slots at `0xD100` (slot 0 CPU PLL), `0xD110` (slot 1 USB), `0xD120` (slot 2 video), and `0xD180` (slot 8 auxiliary, `0xF028` hold `0x10`, `0xF00E` gate `0x01`), plus one fractional-N PLL at `0xD140`.
V3 replaces them with six fractional-N PLLs at `0xD100 + 0x40 * n` (`n = 0..5`, with `n = 4` at `0xD200..0xD23F` unpopulated reading `0x00` and `n = 5` at `0xD240` used for YUV420).

#### V2 Integer PLLs (`0xD100`, `0xD110`, `0xD120`, `0xD180`)

Slot 0 (`0xD100..0xD10B`) is the unused CPU PLL (`0xFF13 = 0x00` selects 24 MHz XTAL), slot 1 (`REG_PLL1_BASE = 0xD110`) generates 250 MHz for USB, slot 2 (`REG_PLL2_BASE = 0xD120`) generates 180 MHz for video, and slot 8 (`0xD180..0xD18B`) is an auxiliary idle slot.

| Address (Slot 1 / Slot 2) | Name | Bits / Access | Description |
|---|---|---|---|
| `0xD110` / `0xD120` | `PLL_OFF_CTL` (`+0x00`) | 8b R/W | `[0]` run, `[4]` analog power |
| `0xD111` / `0xD121` | `PLL_OFF_PREDIV` (`+0x01`) | 8b W | Pre-divider `prediv - 1` (`2` -> `/3`, `3` -> `/4`) |
| `0xD112` / `0xD122` | `PLL_OFF_FB_LSB` (`+0x02`) | 8b W | Feedback bit `[0]` of `(mult - 1)` |
| `0xD113` / `0xD123` | `PLL_OFF_FB_HI` (`+0x03`) | 8b W | Feedback `(mult - 1) >> 1` |
| `0xD114` / `0xD124` | `PLL_OFF_POSTDIV` (`+0x04`) | 8b R/W | `[2:0]` `post_div - 1`, `[7:4]` VCO band |
| `0xD117..0xD11A` / `0xD127..0xD12A` | `PLL_OFF_SEED7..PROF10` (`+0x07..+0x0A`) | 4 B W | Analog seed (`0x2C`, `0x90`) and VCO loop profile (`0x10`, `0x04`) |
| `0xD11B` / `0xD12B` | `PLL_OFF_LOCK` (`+0x0B`) | `[0]` R | Integer PLL lock indicator |

#### Fractional-N PLLs (V2 `0xD140` / V3 `0xD100 + 0x40 * n`)

Shared fractional divider layout across V2 slot 4 (`0xD140..0xD156`) and V3 instances `n = 0..5` (`base = 0xD100 + 0x40 * n`).

| V2 | V3 | Name | Bits / Access | Description |
|---|---|---|---|---|
| `0xD140` | `base + 0x00` | `REG_FRACPLL_CTL` / `SPLL_OFF_CTL` | 8b R/W | `[7:4]` VCO band (`0x10` <= 1.48 GHz, `0x20` above), `[2:0]` power-down (`0x00` on, `0x07` off) |
| `0xD141` | `base + 0x01` | `REG_FRACPLL_CTL1` / `SPLL_OFF_CTL1` | 8b R/W | `[1]` tracks enable, `[6]` cleared before reprogramming |
| `0xD143` | `base + 0x03` | `REG_FRACPLL_CTL3` / `SPLL_OFF_CTL3` | 8b W | Loop gain / fine band (written `0x20`) |
| `0xD145` | `base + 0x05` | `REG_FRACPLL_POSTDIV_SEL` / `SPLL_OFF_POSTDIV_SEL` | 8b R/W | Post-divider index `0..7` (`post_div = 2^(sel + 1)`) |
| `0xD147` | `base + 0x07` | `REG_FRACPLL_FRAC_EN` / `SPLL_OFF_FRAC_EN` | 8b R/W | `[0]` enables 20-bit fraction. V3 clears `[5]` after `POSTDIV_SEL` |
| `0xD148` | `base + 0x08` | `REG_FRACPLL_NINT` / `SPLL_OFF_NINT` | 8b R/W | Integer multiplier `floor(VCO / 24 MHz)` |
| `0xD149` | `base + 0x09` | `REG_FRACPLL_FRAC` / `SPLL_OFF_FRAC` | LE24 R/W | 20-bit fractional numerator `((VCO % 2400) << 20) / 2400` |
| `0xD14F` | `base + 0x0F` | `REG_FRACPLL_CTL15` / `SPLL_OFF_CTL15` | 8b W | Written `0x00` before re-enabling PLL |
| `0xD150` | `base + 0x10` | `REG_FRACPLL_CTL16` / `SPLL_OFF_CTL16` | 8b W | Written `0x01` last after enable to latch parameters |
| `0xD156` | `base + 0x16` | `REG_FRACPLL_STATUS` / `SPLL_OFF_STATUS` | 8b R | Lock status (see values below) |

`REG_FRACPLL_STATUS` (`0xD156` / `base + 0x16`) lock status values:

| Value | Meaning |
|---|---|
| `0x07` | Locked, high-VCO (~2.0..2.4 GHz) |
| `0x03` | Locked, lower-VCO |
| `0x02` | PLL powered off |
| `0x00` | Unpopulated (`PLL4`) |

### Audio ASRC and Mixer (`0xF0A0..0xF0A6` / `0xD280..0xD2A7`)

V3 relocates the three 2-byte audio mixers from `0xF0A0..0xF0A5` to `0xD284..0xD289` and adds ASRC controls, I2S routing muxes, and 6-channel enable registers (S-series TX audio source replacement).
V2 reads bus-float `0xFF` across `0xD200..0xD2FF`.

| V2 | V3 | Name | Bits / Access | Description |
|---|---|---|---|---|
| `-` | `0xD280..0xD282` | `REG_ASRC_0..2_CTL` | 8b R/W | ASRC channel enables (`[0]` set on MS2131S init, `0x00` on MS2130S) |
| `0xF0A0..0xF0A1` | `0xD284..0xD285` | `REG_AUD_MIX1` / `REG_AUD_MIX_D284/D285` | 2 B R/W | Mixer 1 (`+0` mode `0x08` pass / `0x09` sum, `+1` select `0x00` A / `0xFF` B) |
| `0xF0A2..0xF0A3` | `0xD286..0xD287` | `REG_AUD_MIX2` / `REG_AUD_MIX_D286/D287` | 2 B R/W | Mixer 2 (`+0` mode, `+1` balance/select) |
| `0xF0A4..0xF0A5` | `0xD288..0xD289` | `REG_AUD_MIX3` / `REG_AUD_MIX_D288/D289` | 2 B R/W | Mixer 3 (`+0` mode, `+1` select) |
| `0xF0A6` | `-` | `REG_AUD_MIX_SRC` | `[0]` R/W | V2 `[0]` selects `I2S1` source |
| `-` | `0xD28D` | `REG_AUD_MIX_D28D` | 8b R/W | I2S input muxes: `[2:1]` `MUX1` (`0x00` SD0 mic / `0x04` SD2 I2S2 -> ASRC1), `[4:3]` `MUX2` (SD1 line -> ASRC2), `[6:5]` `MUX3` (SD2 -> ASRC3). Live idle `0x08` on MS2131S, `0x00` on MS2130S |
| `-` | `0xD28E` | `REG_AUD_MIX_D28E` | 8b R/W | Output muxes: `[1:0]` `MUX4` (`1` MIX2, `2` HDMI RX direct), `[3:2]` `MUX5` (`0` HDMI RX, `1` MIX3, `2` USB OUT), `[5:4]` S-series HDMI TX audio source (`0x00` ASRC1 mic/I2S2, `0x10` ASRC2 line, `0x20` HDMI RX). Live idle `0x21` on MS2131S, `0x02` on MS2130S |
| `-` | `0xD28F` | `(mixer click-free)` | 8b R/W | `[4]` click-free switch control (live idle `0x01`) |
| `-` | `0xD290..0xD29A` | `REG_AUD_MIX_D292` et al. | 11 B R/W | Audio pad/mixer gain/init block: `0xD292` written `0xFF` on MS2131S (`0x80` on MS2130S), even bytes `0xD290`/`0xD294`/`0xD296`/`0xD298`/`0xD29A` reset to `0x80` |
| `-` | `0xD2A1` | `REG_AUD_MCLK_D2A1` | `[2]` R/W | Clear `[2]` before CJC8988 external codec I2C init (idle `0x20` MS2131S, `0x24` MS2130S) |
| `-` | `0xD2A2`, `0xD2A4`, `0xD2A6` | `REG_AUD_CH_EN_D2A2/A4/A6` | 8b R/W | Channel enable / mix coefficients (`0x09` for 2ch UAC, `0x00` for 6ch 5.1 UAC) |

### Synopsys DWC HDMI RX (`0xE000..0xEFFF`)

All registers in this block are 32-bit LE and identical on V2 and V3.
Counters run from the 24 MHz XTAL / 384 MHz clock base regardless of CPU clock.

#### Link Control and Clock Monitor (`0xE000..0xE0FC`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xE000` | `RX_SETUP_CTRL` | `[0]` R/W | HDMI RX HPD assert (`1` = asserted) |
| `0xE080` | `RX_MODE_CTRL` | 32b R/W | HDMI/DVI mode recovery thresholds (`0x30150020`) |
| `0xE084` | `RX_ERR_PROTECT` | 32b R/W | Error protection config (`0x00003F18`) |
| `0xE090` | `RX_SYNC_CTRL` | `[29:28]` R/W | Data sync enable (`0x10000000` on, `0x20000000` off) |
| `0xE094` | `RX_CLKMON_CFG` | 32b R/W | TMDS clock measurement evaluation window |
| `0xE098` | `RX_CLKMON_RANGE` | 32b R/W | TMDS clock measurement min/max range |
| `0xE09C` | `RX_CLKMON_VAL` | 32b R | `[17]` stable, `[15:0]` count (`f_TMDS = count * 24 MHz / 4095`) |
| `0xE0A8` | `RX_DEEPCOLOR_CTRL` | `[5:2]` R/W | Deep-color mode control (`[5:2] = 2` clears after 2 frames) |
| `0xE0B0` | `RX_MUTE_CH01` | 32b R/W | Video mute fill ch 0/1 (`[15] = 0x8000` mid-chroma for YCbCr) |
| `0xE0B4` | `RX_MUTE_CH2` | 32b R/W | Video mute fill ch 2 (`[15] = 0x8000` mid-chroma for YCbCr) |
| `0xE0BC` | `RX_LINK_STS` | 32b R | `[31:28]` color depth (`4` = 8b, `5` = 10b, `6` = 12b, `7` = 16b), `[9:8]` H/V sync polarity |
| `0xE0C0` | `HDCP_CTRL` | `[0]` R/W | HDCP receiver enable (`[0]`) |
| `0xE0CC` / `0xE0D0` | `HDCP_BKSV1` / `HDCP_BKSV0` | 2 x 32b R/W | HDCP receiver BKSV words |
| `0xE0D8` / `0xE0DC` | `HDCP_KEY1` / `HDCP_KEY0` | 2 x 32b W | Write-only HDCP key load ports (skip on sweeps) |
| `0xE0FC` | `RX_HDCP_STS` | `[9]` R | HDCP active status |

#### Video Timing and Mode Detect (`0xE144..0xE19C`)

Use post-divider `0xE198` and `0xE19C` for deep-color-safe horizontal active and sync values.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xE144` | `RX_TIM_HCTRL` | 32b R/W | Mode-detect horizontal control (`0x0000223A`) |
| `0xE148` | `RX_TIM_HPER` | `[31:16]` R | Line period in 384 MHz ticks (`hfreq = 384e6 / val`) |
| `0xE14C` | `RX_TIM_HTOT` | `[31:16]` R | Raw TMDS `htotal` (`h * bpc / 8` in deep color) |
| `0xE150` | `(raw TMDS H timing)` | 32b R | Raw TMDS horizontal timing counter (`h * bpc / 8` in deep color) |
| `0xE15C` | `RX_TIM_VSC` | 32b R | Vertical sync width in 24 MHz clocks |
| `0xE160` | `RX_TIM_VCNT` | `[23:0]` R | 24-bit frame period in 24 MHz clocks (`fps = 24e6 / val`) |
| `0xE168` | `RX_TIM_VACT` | `[15:0]` R | Vertical active lines |
| `0xE16C` | `RX_TIM_VTHRESH` | 32b R/W | Vertical mode-detect thresholds (`0x00000A92`) |
| `0xE170` | `RX_TIM_VTOT` | `[15:0]` R | Vertical total lines |
| `0xE174` | `RX_TIM_ILACE` | `[31:24]` R/W | Interlace detection control (`[31:24] = 0x11`) |
| `0xE180` | `RX_TIM_STS` | 32b R | Sync valid when `(val & 0x1107) == 0x1107`, `[3]` = interlaced |
| `0xE184` | `RX_TIM_HACT_RAW` | 32b R | Raw TMDS clocks: `[15:0]` h active, `[31:16]` h blank |
| `0xE188` | `RX_TIM_HFP_RAW` | 32b R | Raw TMDS clocks: `[15:0]` h front porch, `[31:16]` h sync |
| `0xE18C` | `RX_TIM_VACT_BLK` | 32b R | `[15:0]` v active, `[31:16]` v blank |
| `0xE190` | `RX_TIM_VSYNC` | 32b R | `[15:0]` v front porch, `[31:16]` v sync |
| `0xE194` | `RX_TIM_VBACK` | `[15:0]` R | Vertical back porch |
| `0xE198` | `RX_TIM_HACT_BLK` | 32b R | Post-divider pixel clocks (deep-color safe): `[15:0]` h active, `[31:16]` h blank |
| `0xE19C` | `RX_TIM_HFP_SYNC` | 32b R | Post-divider pixel clocks (deep-color safe): `[15:0]` h front porch, `[31:16]` h sync |

#### RX Audio FIFO and Output (`0xE240..0xE27C`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xE240` | `RX_AFIFO_CTRL` | 32b R/W | `[0]` audio FIFO reset pulse. V3 also sets `[17]` during RX init |
| `0xE258` | `RX_AMUTE_CTRL` | `[6:5]` R/W | Auto-mute select (cleared during RX init) |
| `0xE260` | `RX_ASAO_CTRL` | `[10:1]` R/W | I2S/SPDIF output disable mask (keep clear for `SPDIFOUT`) |
| `0xE27C` | `RX_AFIFO_STS` | `[4:0]` R | Audio FIFO status (`0x00` silent, `0x06` active PCM, `0x1D` high-rate wedge) |

#### PHY Gen3 Indirect Control (`0xE2C0..0xE2E4`)

MMIO interface to the Synopsys HDMI RX PHY Gen3 I2C master.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xE2C0` | `RX_PHY_CTRL` | 32b R/W | PHY Gen3 control (`0x52` reprogram, `0x50` normal) |
| `0xE2C8` | `RX_PHY_I2C_ADDR` | `[7:0]` R/W | Indirect PHY Gen3 8-bit register index |
| `0xE2CC` | `RX_PHY_I2C_WDATA` | `[15:0]` W | Indirect PHY Gen3 16-bit write data |
| `0xE2D0` | `RX_PHY_I2C_RDATA` | `[15:0]` R | Indirect PHY Gen3 16-bit read data (valid when `0xEFE0[30:28] == 1`) |
| `0xE2D4` | `RX_PHY_I2C_CMD` | 32b W | Indirect PHY Gen3 trigger (`1` = write, `2` = read) |
| `0xE2E0` | `RX_PHY_I2C_TIMING` | 32b R/W | PHY I2CM SCL timing (`0x0018001A` at 24 MHz CPU, `0x00300034` at 48 MHz CPU) |
| `0xE2E4` | `RX_PHY_EQ_SLOT` | `[3:0]` R/W | Active PHY band/mode index (low nibble) |

Indirect PHY Gen3 registers accessed via `RX_PHY_I2C_ADDR` (`0xE2C8`, [hdmi_rx.c](../firmware/src/hdmi_rx.c)):

| IREG Index | Name | Bits / Access | Description |
|---|---|---|---|
| `0x02` | `PHY_REG_CMU_CFG` | 16b R/W | Clock management unit config (init `0x2260`) |
| `0x03` | `PHY_REG_SYS_CFG` | `[6:5]` R/W | Deep color depth (`0x0100 \| (cd << 5)`) |
| `0x08` | `PHY_REG_FSM_OVR2` | 16b R/W | Init `0x0020`, rewritten during non-disruptive high-rate audio FIFO wedge recovery |
| `0x0D` | `PHY_REG_OVL_CTRL` | 16b R/W | Overload protection control (init `\|= 0x0002`) |
| `0x27..0x2D` | `PHY_MPLL_PARAMETERS2..8` | 16b R/W | TMDS MPLL range parameters (81-entry init table) |
| `0x31`, `0x51`, `0x71` | `PHY_EQ_CH0..2` | 16b R/W | Per-channel equalizer word (`0x111F`, `0x011F`, `0x211F`, modes 13/15) |
| `0x32`, `0x52`, `0x72` | `PHY_EQCTRL1_CH0..2` | 16b R/W | Per-channel equalizer control 1 (`0x4445` > 200 MHz TMDS, `0x4444` <= 200 MHz) |

#### Packet Decoder, InfoFrames, and Video Output (`0xE300..0xE4DC`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xE300` | `PDEC_CTRL` | 32b R/W | Packet decoder control (default `0x00009000`, enables automatic DRM `0x87` capture) |
| `0xE30C` | `PDEC_FIFO_DATA` | 32b R | Packet FIFO pop port (reading byte `+3` drains FIFO, skip on sweeps) |
| `0xE330` | `RX_PKT_ACR_CTRL` | `[4:2]` R/W | CTS change interrupt threshold (`[4:2] = 5`) |
| `0xE33C` | `RX_PKT_ERR_FILT` | `[11:0]` R/W | Packet error filter enable |
| `0xE344` | `PDEC_ASP_ERR` | 32b R | Audio sample packet error counter |
| `0xE360` | `RX_PKT_STS` | `[28]` R | `DVIDET` (`1` = DVI, `0` = HDMI) |
| `0xE364` | `RX_PKT_AUD_STS` | `[7]` R | Live HDMI audio present (gate stale ACR with this bit) |
| `0xE368..0xE37C` | `RX_PKT_VSI0..5` | 6 x 32b R | VSI InfoFrame `PB4..PB27` (24 B payload: HDMI 1.4b `[7:5]` format, `[15:8]` HDMI VIC, `[23:20]` 3D; or Dolby Vision `PB4..PB27`) |
| `0xE380` | `RX_PKT_GCP` | 32b R | `[1]` AVMUTE, `[7:4]` deep-color code |
| `0xE390` | `RX_PKT_ACR_CTS` | `[19:0]` R | 20-bit ACR CTS (latched, stays stale after audio stops) |
| `0xE394` | `RX_PKT_ACR_N` | `[19:0]` R | 20-bit ACR N (latched, stays stale after audio stops) |
| `0xE3A0` | `RX_PKT_AVI_HDR` | 32b R | AVI InfoFrame header: `[27:24]` pixel repetition `PR`, `[31:30]` `YQ` |
| `0xE3A4` | `RX_PKT_AVI_DATA` | 32b R | AVI InfoFrame `PB1..PB4`: `[30:24]` VIC, `[19:18]` RGB quantization `Q` |
| `0xE3C4` | `PDEC_AIF_HB` | 32b R | Audio InfoFrame header bytes |
| `0xE3C8` | `RX_PKT_AIF0` | 32b R | Audio InfoFrame `PB0`: `[2:0]` `CC`, `[9:8]` `SS`, `[12:10]` `SF`, `[31:24]` `CA` |
| `0xE3E0` | `RX_PKT_VSI_ST0` | 32b R | VSI InfoFrame header/OUI: `[23:0]` IEEE OUI LE (`0x00D046` Dolby, `0x000C03` HDMI 1.4b), `[31:24]` `PB0` checksum |
| `0xE3E4` | `RX_PKT_VSI_ST1` | `[4:0]` R | VSI InfoFrame `HB2` payload length `vlen` (`3..27` valid) |
| `0xE400` | `RX_VID_OUT_CFG` | 32b R/W | `[31]` video FIFO reset, `[1]` mode control |
| `0xE408..0xE414` | `CEAVID_H/VCONFIG_LO/HI` | 4 x 32b R/W | CEA video output H/V timing configuration |
| `0xE4C0` | `RX_PKT_DRM_HDR` | 32b R | HDR10 Dynamic Range and Mastering InfoFrame (`0x87`) header |
| `0xE4C4..0xE4DC` | `RX_PKT_DRM0..6` | 7 x 32b R | HDR10 DRM payload (`PAYLOAD0[15:8]` = EOTF: `0` SDR, `2` PQ/HDR10, `3` HLG) |

#### HDMI 2.0, SCDC, Interrupts, and Soft Reset (`0xE800..0xEFF0`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xE800` | `RX_HDMI20_CFG` | 32b R/W | Character error detector control (`[12:8]` read enable, `[15]` clear) |
| `0xE808` | `RX_SCDC_CFG` | 32b R/W | `[0]` errdet enable, `[1]` pulsed on HPD drop to clear stale SCDC state |
| `0xE824` | `RX_SCDC_ERR0` | `[31:16]` R | TMDS ch 0 character error count (`[31]` valid) |
| `0xE828` | `RX_SCDC_ERR1` | 32b R | `[15:0]` ch 1, `[31:16]` ch 2 character error counts |
| `0xEF80` / `0xEF88` | `RX_IRQ_PKT_STS` / `RX_IRQ_PKT_CLR` | 32b R / W1C | Packet decoder (`PDEC`) IRQ status / clear (see bit map below) |
| `0xEFB0` / `0xEFB8` | `RX_IRQ_AFIFO_STS` / `RX_IRQ_AFIFO_CLR` | 32b R / W1C | Audio FIFO IRQ (`0x18` overflow/underflow) |
| `0xEFC8` / `0xEFD0` | `RX_IRQ_TIM_STS` / `RX_IRQ_TIM_CLR` | 32b R / W1C | Mode-detect IRQ |
| `0xEFE0` / `0xEFE8` | `RX_IRQ_LINK_STS` / `RX_IRQ_LINK_CLR` | 32b R / W1C | HDMI link IRQ (`[6]` clock change, `[30:28]` IREG completion) |
| `0xEFF0` | `RX_SW_RST` | 32b W | Soft reset (`0x01` main, `0x02` modet, `0x04` HDMI, `0x10` audio on V3) |
| `0xEFF4` | `DMI_DISABLE_IF` | 32b R/W | Reads `0x0000005F` on V2/V3. Clearing to `0` wedges RX PHY (`0xE2C0 = 0x43`, `0xE824..0xE82B = 0xFFFF`) until cold reset |
| `0xEC00..0xEC5F` | `(unmapped CEC)` | 32b RO0 | Reads `0x00` and ignores writes on V2/V3 even when `0xEFF4 = 0` |

`RX_IRQ_PKT_STS` / `RX_IRQ_PKT_CLR` (`0xEF80` / `0xEF88`) bit map:

- `[15]`: `RX_IRQ_PKT_VSI_RCV` (VSI InfoFrame received)
- `[18]`: `AVI` received
- `[22]`: `ACR CTS` changed
- `[23]`: `ACR N` changed
- `[24]`: `AVI CKS` checksum error
- `[27]`: `RX_IRQ_PKT_VSI_CHG` (`VSI CKS` / payload change)
- `[30]`: `RX_IRQ_PKT_DRM_RCV` (DRM InfoFrame received)
- `[31]`: `RX_IRQ_PKT_DRM_CHG` (DRM InfoFrame changed, verified in [reg_hdmi_rx.h](../firmware/include/reg_hdmi_rx.h))

### System Control, Pads, Timers, and Audio (`0xF000..0xF0FF`)

Core chip gates, pad muxing, V2 input staging, hardware Timer 0, the paged SDRAM aperture, and UAC audio routing live in `0xF000..0xF0FF`.

#### Clocks, Gates, and Resets (`0xF003..0xF028`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF003..0xF005` | `REG_SYS_F003/F004`, `REG_SYS_GATE` | 3 B R/W | Block enable/gate bytes paired with `0xF00B..0xF00D` (`0xF005[6]` set on V2 USB init, cleared on V3). Idle live sweep `0xF003..0xF00E`: MS2131 `00 20 58 00 00 E8 00 00 03 20 0C 04`, MS2131S `04 20 3C 00 08 00 00 08 07 00 2C 33`, MS2130S `04 00 20 04 8B 00 00 00 07 00 04 3F` |
| `0xF006` | `REG_PIXCLK_DIV` | 8b R/W | V2 pixel divider (`0xF0` during update, then `div - 1`). V3 `[2]` enables YUV420 `PLL5` |
| `0xF007` | `REG_CAPTURE_CTL` | 8b R/W | `[1:0]` capture run. V2 `[6:4]` pixel mux. V3 `[7]` run, `[4]` YUV420, `[6:5]` half-width |
| `0xF008` | `REG_SYS_F008` | `[2]` R/W | Cleared on V2, set on high-rate V3 MJPEG |
| `0xF00A` | `REG_AUD_PLL_F00A` | V3, 8b R/W | Audio bring-up (`[3]` init, `[1]` set at 192 kHz) |
| `0xF00B..0xF00D` | `REG_USB_RST_CTL`, `REG_SYS_F00C/F00D` | 3 B R/W | Reset-release controls (`0xF00C[5]` pulsed for `SPDIFOUT`, `0xF00D[2]` wraps V3 rate triplet) |
| `0xF00E` | `REG_CLK_GATE` | 8b R/W | PLL clock gates (V2 slot masks and V3 `[5:0]` mask, see below) |
| `0xF014` | `REG_PATH_STATE` | 8b R/W | Capture path state (`0x33`/`0x23` active, `0x32` stopped) |
| `0xF015` | `REG_UNIT_OFF` | 8b R/W | `[0]` stream stop, `[3]` HPD, `[2]` and `[4]` audio/SPDIF/TX route power-off |
| `0xF025..0xF027` | `REG_AUD_RATE_F025` | V3, 3 B R/W | V3 UAC rate triplet mirror (`40 71 02` 48k, `80 71 02` 96k, `FF 6F 02` 192k) |
| `0xF026..0xF028` | `REG_SLOT_PWR1/2`, `REG_SLOT_HOLD` | V2, 3 B R/W | Integer PLL power/hold masks (`slot 0 -> 0x04`, `slot 1 -> 0x01`, `slot 2 -> 0x02`) |

`REG_CLK_GATE` (`0xF00E`) masks:

- **V2**: `slot 0 -> 0x08`, `slot 1 -> 0x04`, `slot 2 -> 0x02`, `frac4 -> 0x01`.
- **V3**: bit `n` gates fractional PLL `n = 0..5` (full mask `0x3F`).

#### Pads, Pin Mux, and Source Detect (`0xF010..0xF024`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF010..0xF013` | `REG_PAD_F010..F013` | V2, 4 B R/W | Pad init constants (`44 44 44 04`), absent on V3 |
| `0xF016` | `REG_DDC_PAD_F016` | `[6]` R/W | Enables HW DDC pads on TX parts |
| `0xF017..0xF01D` | `REG_PAD_F017..F01D` | 7 B R/W | Pad drive/mux nibbles (`0xF01D[3:0] = 0x0` enables MS2131 pin 73 `SPDIFOUT`, default `0x6`) |
| `0xF01F` | `REG_PIN_MUX` | 8b R/W | `[4]` SPI master mux (keep `1` for SPI), `[6:5]` cleared for `SPDIFOUT`, `[7]` cleared for codec I2C |
| `0xF024` | `REG_SRC_DETECT` | `[0]` R | HDMI 5 V source present (`0x01` plugged, `0x00` unplugged) |

#### V2 Input Format Staging and Shared CSC (`0xF030..0xF03D`)

V3 moves input staging (`0xF030..0xF03A`) to `0xF130..0xF136` while keeping `0xF03C` and `0xF03D` shared.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF030` | `REG_IN_FORMAT_A` | V2, 8b R/W | `[0]` UHD/4:2:0, `[1]` 4:2:2, `[4]` enable, `[5]` 4:2:0 |
| `0xF031` | `REG_IN_WIN_CTRL` | V2, 8b R/W | `[7]` custom window valid, `[0]` enable |
| `0xF032` | `REG_IN_HSYNC` | V2, LE16 R/W | Input hsync width |
| `0xF034` | `REG_IN_HWIN_END` | V2, LE16 R/W | Input horizontal active end |
| `0xF036` | `REG_IN_HWIN_START` | V2, LE16 R/W | Input horizontal active start |
| `0xF038` | `REG_IN_COLOUR_CTRL` | V2, 8b R/W | `[1]` non-RGB, `[5]` 1920x2160 line-double |
| `0xF039` | `REG_IN_FORMAT_B` | V2, 8b R/W | `[1:0]` color code, `[4]` Full-to-Limited RGB (`0xB4` Full vs `0xA4` Limited), `[5]` BT.709 |
| `0xF03A` | `REG_IN_PIXEL_REP` | V2, `[7:4]` R/W | AVI pixel repetition (does not pre-decimate `0xF604`) |
| `0xF03C` | `REG_CSC_CTRL` | Shared, 8b R/W | `[1:0]` input / `[3:2]` output CSC (`0` RGB, `1` 4:4:4, `2` 4:2:2) |
| `0xF03D` | `REG_PIXEL_REP_CTRL` | Shared, 8b R/W | `[7:4]` pixel repetition, `[3]` set |

#### Capture Control, Timer 0, and Paged SDRAM Window (`0xF041..0xF070`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF041` | `REG_CAP_ACT_F041` | 8b R | Input frame activity watchdog |
| `0xF04C` | `REG_CAP_PATH_F04C` | 8b R/W | `[0]` capture path, `[1]` MJPEG mux, `[2]` V3 direct MJPEG |
| `0xF04D` | `REG_CAP_WIN_F04D` | V2, `[6:5]` R/W | Set on capture release, cleared on park |
| `0xF050` | `REG_CAP_HOLD_F050` | `[0]` R/W | Set on capture park, cleared on release |
| `0xF051` | `REG_TIMER0_EN` | `[0]` R/W | XDATA Timer 0 run enable (`0` stop, `1` run) |
| `0xF052..0xF053` | `REG_TIMER0_RELOAD_L/H` | LE16 R/W | Timer 0 5 ms reload (`0x0075` at 24 MHz, `0x00EA` at 48 MHz) |
| `0xF054` | `REG_TIMER0_PEND_CLR` | 8b W | Write `0x00` in `timer0_isr` to clear pending interrupt |
| `0xF055` | `REG_INT1_PEND_CLR` | 8b W | Write `0x00` in `int1_isr` to clear VSYNC interrupt |
| `0xF056` | `REG_FRONT_F056` | `[0]` R/W | Front-end init enable (`[0]` set once at bring-up) |
| `0xF057` | `REG_WIN_PAGE_LO` | 8b W | Paged SDRAM word window page `[7:0]` (maps XDATA `0x8000..0x8FFF`) |
| `0xF058` | `REG_WIN_PAGE_HI` | 8b W | `[7]` enable, `[6:0]` page `[14:8]`, write `0x00` to close (see hazard below) |
| `0xF060..0xF061` | `REG_RX_SYS_F060/F061` | 2 B R/W | RX system/audio clock enables |
| `0xF062` | `REG_EDID_GATE` | `[7]` R/W | `[7]` (`0x80`) opens CPU writes to `REG_EDID_RAM` (`0xF900..0xFAFF`) |
| `0xF063` | `REG_RX_SYS_F063` | 8b R/W | `[3]` RX HPD pin control, `[1]` audio DLL reset, `[2]` and `[4]` AUPLL reset |
| `0xF065` | `REG_RX_SYS_F065` | 8b R/W | `[3]` TX audio from RX, `[4]` audio route, V3 `[0]` direct high-res |
| `0xF06C..0xF06F` | `REG_S_PATH_F06C..F06F` | V3, 4 B R/W | `0xF06C[0]` bypass, `0xF06C[2:1]` single-px in/out (`0x02` dual-px NV12), `0xF06F[0]` NV12 |
| `0xF070..0xF072` | `REG_FRAME_BYTES` | V2, LE24 R | Live frame byte counter |

**Paged SDRAM hazard (`0xF058`)**: Perform zero XRAM accesses while `REG_WIN_PAGE_HI[7] = 1`. Bracket the open window with `EA = 0` and stage transfer data in `__data`.

#### Audio Control and 6-Channel Crossbar (`0xF082..0xF0BB`)

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF082` | `REG_USB_GLUE_F082` | 8b W | Written `0x00` on USB init |
| `0xF084..0xF086` | `REG_AUD_TRIPLE_0..2` | 3 B R/W | Audio rate preset triplet (`40 71 02` 48k, `80 71 02` 96k, `FF 6F 02` 192k) |
| `0xF090` | `(V2 TX HPD mirror)` | V2, `[6]` R | Inverted MS2131 loop-through HDMI OUT HPD (canonical sink HPD is `0xFB02[0]`) |
| `0xF098` | `REG_AUD_GATE_F098` | V2, 8b R/W | Audio init gate (`0x11`) |
| `0xF0B0` | `REG_AUD_CTRL` | 8b R/W | `[0]` enable, `[2]` mute. V3: `[3]` run, `[5:4]` width (`0x10` = 24-bit), `[6]` (`0x40`) = 6ch |
| `0xF0B1..0xF0B8` | `REG_AUD_CLK_F0B1..F0B8` | 8 B R/W | Shared audio clock/FIFO block |
| `0xF0B9..0xF0BB` | `REG_AUD_CLK_F0B9..F0BB` | V3, 3 B R/W | 6-channel UAC crossbar nibble map (see below) |

`REG_AUD_CLK_F0B9..F0BB` (V3 6-channel crossbar):

- Low/high nibble selects even/odd UAC slot source `0..5`.
- Silicon reset is `10 32 54` (CEA-861 order).
- `libre213x` sets `0xF0BA = 0x23` (`10 23 54`) for native SMPTE 5.1 matching `wChannelConfig = 0x003F`.

### USB Streamers, V3 Staging / Fill DMA / LUT, and V2 Idle Scaler (`0xF100..0xF16F` / `0xF700..0xF7EF`)

V3 shifts the USB audio/video streamers `+0x600` from `0xF100..0xF14B` to `0xF700..0xF74B`, reusing `0xF110..0xF16F` for capture staging, SDRAM fill DMA, direct-MJPEG tick timing, and an identity LUT.
On V2, live sweeps show `0xF700..0xF7EF` is a second idle SVGA (`800x600`) scaler + OTG + VEHC peripheral block repurposed on V3 for USB streamers.

#### USB Audio and Video Streamers

| V2 | V3 | Name | Bits / Access | Description |
|---|---|---|---|---|
| `0xF100` | `0xF700` | `REG_AUD_SBLK_CTL` | 8b R/W | EP5 audio streamer control (`0x00` park before `ENDTRANSFER`) |
| `0xF102` | `0xF702` | `REG_AUD_SBLK_BUF` | LE16 R/W | EP5 Window B DMA ring base (`0xF000` V2 / `0xE800` V3) |
| `0xF104` | `0xF704` | `REG_AUD_SBLK_LEN` | LE16 R/W | EP5 ring length (`0x0400` V2 / `0x0800` V3) |
| `0xF106` | `0xF706` | `REG_AUD_SBLK_XFER` | LE16 R/W | EP5 transfer byte size per interval |
| `0xF108` | `0xF708` | `REG_AUD_SBLK_TRB` | LE16 R/W | EP5 TRB DMA address (`0xF8C0`) |
| `0xF10C..0xF10D` | `0xF70C..0xF70D` | `REG_SBLK_EVBUF_L/H` | LE16 R/W | DWC3 event buffer mirror |
| `0xF120` | `0xF720` | `REG_ISO_CTL` | 8b R/W | EP7 video streamer control (`0x80` parked, `0x89` active) |
| `0xF122` | `0xF722` | `REG_ISO_DMA_ADDR` | LE16 R/W | EP7 video DMA base (`0x0000`) |
| `0xF124` | `0xF724` | `REG_ISO_WINDOW` | LE16 R/W | EP7 double-buffer window bytes (`0x7800` V2 / `0x8000` V3) |
| `0xF126` | `0xF726` | `REG_ISO_BYTES` | LE16 R/W | EP7 single-buffer transfer bytes (`0x3C00` V2 / `0x4000` V3) |
| `0xF128` | `0xF728` | `REG_ISO_BUF_ADDR` | LE16 R/W | EP7 TRB DMA address (`0xF920`) |
| `0xF12A` | `0xF72A` | `REG_ISO_PKT_SIZE16` | 8b R/W | Packet size in 16 B units. Write `0x80` before parking `ISO_CTL = 0x80` to flush FIFO |
| `0xF12C..0xF12E` | `0xF72C..0xF72E` | `(UVC streamer framing)` | 3 B R/W | `+0x2C` UVC header len (`0` = 12 B, `2` = 2 B), `+0x2D` mode (`0` = bulk, `1` = isoc), `+0x2E` `ISO_PACKETS` |
| `-` | `0xF73C..0xF73D` | `REG_SBLK_F73C/F73D` | V3, 2 B R/W | V3-only USB streamer init registers |
| `0xF140..0xF14B` | `0xF740..0xF74B` | `REG_AUD_OUT_SBLK_*` | 12 B R/W | EP4 UAC OUT streamer (`0xF740..0xF74B` active on MS2131S `MS_UAC_OUT=1`, see offsets below) |

`REG_AUD_OUT_SBLK_*` (`0xF740..0xF74B`, MS2131S with `MS_UAC_OUT=1`) layout:

- `+0x00`: control (`ctl`)
- `+0x02`: ring base (`buf` = `0xF000`)
- `+0x04`: ring length (`len` = `0x0800`)
- `+0x06`: transfer size (`xfer` = `0x00C0`)
- `+0x08`: TRB DMA address (`trb` = `0xF890`)
- `+0x0B`: auxiliary control (`aux` = `0x8A`)

#### V3 Capture Staging, SDRAM Fill DMA, MJPEG Tick, and Identity LUT (`0xF110..0xF16F`)

Present on V3 only.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF110`, `0xF112` | `(V3 staging ctrl)` | 2 B R/W | `0xF110[4]` staging control, `0xF112` init constant (`0x27`) |
| `0xF119..0xF11D` | `REG_S_CAP_F119/11B/OUT_W` | 8b / LE16 R/W | V3 capture staging control and output width mirror |
| `0xF120` | `REG_SDRAM_FILL_CTRL` | 8b R/W | Write `0x03` to start, poll `[1]` busy (`<= 250` ms), write `0x00` (used for OSD/HUD clear and V3 `aspect_mode` border black fill) |
| `0xF121..0xF123` | `REG_SDRAM_FILL_CNT_0..2` | LE24 W | 32-bit word count |
| `0xF124..0xF126` | `REG_SDRAM_FILL_ADDR_0..2` | LE24 W | Base 32-bit word address |
| `0xF127..0xF12A` | `REG_SDRAM_FILL_DATA_0..3` | LE32 W | 32-bit constant fill pattern |
| `0xF130..0xF136` | `REG_S_IN_FMT/WIN/CSC/OUT` | 7 B R/W | V3 input format, CSC (`0xF135[0]` `rgb_limit`), and output bypass staging (see below) |
| `0xF141..0xF151` | `REG_S_MJPEG_TICK_*` | LE32 / 8b R/W | Direct-MJPEG frame tick timer (150 MHz `PLL1` reference, `0xF14D..0xF14E` idle `80 04`) |
| `0xF160..0xF16F` | `(V3 identity LUT)` | 16 B R/W | Live-verified reset default `00 11 22 33 44 55 66 77 88 99 AA BB CC DD EE FF` on both `MS2131S` and `MS2130S` |

#### V2 Idle Secondary SVGA Scaler / OTG / VEHC Block (`0xF700..0xF7EF`)

On V2 (`MS2131`), live sweeps confirm `0xF700..0xF7EF` mirrors the `0xF600..0xF6EF` scaler + OTG + VEHC layout at reset defaults for an unused `800x600` SVGA channel (repurposed on V3 for USB streamers):

| V2 Address | Observed Reset Bytes | Meaning |
|---|---|---|
| `0xF722..0xF729` | `20 03 20 03 58 02 58 02` | `800x600` LE16 in/out geometry (`0x0320` x `0x0258`) |
| `0xF738..0xF74F` | `20 04 74 02 60 00 06 00`, `A0 00 C0 03 16 00 6E 02` (x2) | SVGA OTG timing (`htotal = 1056`, `vtotal = 628`, `hsync = 96`, `vsync = 6`, window `160..960` x `22..622`) |
| `0xF7A2..0xF7A6` | `20 03 20 03 58` | OTG read-only geometry mirror (`0x0320`, `0x0258`) |
| `0xF7B6..0xF7C2` | `01 00 11 00 ... 11 11 00 80 80` | Idle VEHC defaults (`0xF7BE/BF = 11 11` bypass, `0xF7C1/C2 = 80 80` neutral contrast/saturation) |
| `0xF7EA` | `0x01` | Idle pattern / status byte |

`REG_S_IN_FMT/WIN/CSC/OUT` (`0xF130..0xF136`) key fields:

- `0xF130[1:0]`: input color format (`0` = RGB, `1` = 4:4:4, `2` = 4:2:2, `3` = 4:2:0). Writing `0x12` forces 4:2:2.
- `0xF131[5]`: 4:2:0 flag.
- `0xF135`: `[0]` Full-to-Limited `16..234` CSC (`rgb_limit`), `[1]` YUY2 transparent bypass (`0x0A`), `[3]` CSC enable (required, clearing stalls video), `[4]` Limited-to-Full `0..255` CSC (`0x18`). Live values: `0x08` full, `0x09` full->limited, `0x0A` YUY2 bypass (`0xF130`/`0xF133`/`0xF134`/`0xF03C` do not scale UVC range).
- `0xF136`: RGB24 control (`0x08` / `0x0C`).

### USB PHY and Bring-Up Glue (`0xF200..0xF223`)

Shared DWC3 wrapper glue programmed during USB initialization and soft re-enumeration.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF209` | `REG_USB_PHY_F209` | 8b R/W | Written `0x02` in `dwc3_init()` |
| `0xF20E` | `REG_USB_PHY_F20E` | 8b R/W | USB PHY control (reset `0x18`, written `0x08` in `dwc3.c`) |
| `0xF215` | `REG_USB_GLUE_F215` | 8b R/W | Written `0x01` once per `dwc3_init()` |
| `0xF21B` | `REG_USB_STARTUP_WIN` | 8b R/W | Written `0x3F` during USB startup window, `0x3C` after `usb_idle_timeout` |
| `0xF21E` | `REG_USB_REENUM_F21E` | 8b R/W | Written `0x58` during `usb_reenumerate()` after ~400 ms pull-up off (`main.c`) |
| `0xF221` | `REG_USB_PHY_F221` | 8b R/W | Written `0x03` in `dwc3_init()` |

### RX Front-End, SDRAM Windows, and Delay Tap (`0xF500..0xF5FF`, `0xF860`, `0xFE80`)

Window 0 (`0xF580`) is shared on V2 and V3, while Window 2 (`0xF860`) and Window 3 (`0xFE80`) exist on V3 only.
All SDRAM window blocks share the same internal offset layout:

- `+0x01`: enable
- `+0x02`: mode, interlace (`[6]`), freeze (`[3]`), and FRC (`[7]` on Window 0)
- `+0x04..+0x1A`: 21-bit LE bounds and 16-bit strides
- `+0x0E`: FRC

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF500` | `REG_RX_BLOCK` | `[0]` R/W | RX front-end block enable (`[0]` set in `video_v2.c`, `video_v3.c`, `testgen.c`) |
| `0xF507..0xF514` | `REG_RX_F507..F514` | 14 B R/W | RX front-end setup (`0xF510[3] = 0` drops `PLL3` to 160 MHz during V3b OSD blit) |
| `0xF581..0xF5BF` | `REG_RX_F581..F5BF` | 63 B R/W | SDRAM Window 0 (`0xF582[3]` capture freeze, `0xF59C`/`0xF59E` V3 read-offset wrap, see sub-register notes below) |
| `0xF59C` | `REG_RX_RD_ROW_OFS` | V3, LE16 R/W | Window 0 11-bit SDRAM read row offset (`0..2047`) for 21-bit read-offset wrap in V3 `aspect_mode` |
| `0xF59E` | `REG_RX_RD_WORD_OFS` | V3, LE16 R/W | Window 0 12-bit 1D SDRAM read word offset (`0..4095`) for V3 `aspect_mode` |
| `0xF5C0` | `REG_SDRAM_TAP_TEST` | `[0]` R/W | SDRAM read-capture tap self-test trigger/status (`1` = pass, requires active VPLL) |
| `0xF5C1` | `REG_SDRAM_TAP` | `[4:0]` R/W | SDRAM read-capture delay tap (`0..31`, `PLL2`-rate-dependent, loaded via `0xF5CF[7]`) |
| `0xF5C2..0xF5ED` | `REG_RX_F5C2..F5ED` | 44 B R/W | SDRAM PHY bring-up and BIST (see sub-register notes below) |
| `0xF860..0xF89F` | `REG_S_MJPEG_SDRAM_BASE` | V3, 64 B R/W | SDRAM Window 2 (direct MJPEG ring, `0xF862[6]` interlace, `[3]` freeze) |
| `0xFE80..0xFEBF` | `REG_S_NV12_UV_SDRAM` | V3, 64 B R/W | SDRAM Window 3 (NV12 UV plane, `0xFE82[6]` interlace, `[3]` freeze, `0xFE9C`/`0xFE9E` read-offset wrap) |
| `0xFE9C` | `REG_S_NV12_UV_RD_ROW_OFS` | V3, LE16 R/W | Window 3 (NV12 UV plane) 11-bit SDRAM read row offset (`0..2047`) for V3 `aspect_mode` |
| `0xFE9E` | `REG_S_NV12_UV_RD_WORD_OFS` | V3, LE16 R/W | Window 3 (NV12 UV plane) 12-bit 1D SDRAM read word offset (`0..4095`) for V3 `aspect_mode` |

Key SDRAM Window 0 and PHY sub-registers:

- `0xF582`: `[7]` FRC, `[6]` interlace, `[3]` freeze. Live `MS2131S` dumps (`YUY2`: `0xF581=0x23, 0xF582=0x82, 0xF583=0x0D, 0xF5BF=0x00` with `0xF860`/`0xFE80` inactive, `NV12`: `0xF581=0x2B, 0xF582=0x02, 0xF5BF=0x07, 0xFE81=0x2B, 0xFE82=0x02`) confirm no separate Bob/Weave mode bits exist beyond `[6]`.
- `0xF584..0xF5AA` / `0xFE84`: Window 1..3 bounds (`REG_RX_WIN1_END` `0xF584` and `0xFE84` are explicitly overridden in V3 single-buffer padded NV12 `aspect_mode` so Y and UV windows never overlap).
- `0xF59C..0xF59F`, `0xFE9C..0xFE9F`: V3 21-bit read-offset wrap registers for `aspect_mode` (`0` when stretch / no-signal / overlay / raw bypass).
- `0xF5BF`: `0x07` dual-buffer vs `0x00` single-buffer.
- `0xF5CF[7]`: tap load pulse.
- `0xF5CF[5]` / `0xF5ED[0]`: SDRAM PHY enable pair.
- `0xF5E0`: SDRAM BIST.

### Scaler, OTG, and V2 Aspect Borders (`0xF600..0xF6A6`)

V2 has a single-stage scaler plus OTG timing starting at `0xF622`.
V3 inserts a Stage-2 scaler at `0xF622..0xF637` and moves OTG timing to `0xF638..0xF65D`, so `0xF622..0xF628` and `0xF660` have different meanings across generations.

#### Stage-1 Scaler (`0xF600..0xF618`)

| V2 | V3 | Name | Bits / Access | Description |
|---|---|---|---|---|
| `0xF600` | `0xF600` | `REG_SCALER_STROBE` | 8b R/W | `[0]` commits scaler update. V2 `[7]` raw bypass |
| `0xF601` | `0xF604` | `REG_SCALER_HDECIM` / `REG_S_SC1_DECIM` | 8b R/W | `[5:2]` taps. V2 `[1:0]` horizontal half-pixel column blur (see below) |
| `0xF604` | `0xF610` | `REG_SCALER_IN_W` / `REG_S_SC1_IN_W` | LE16 R/W | Stage-1 input width (V2 keeps raw TMDS width under pixel repetition) |
| `0xF606` | `0xF614` | `REG_OUT_WIDTH` / `REG_S_SC1_OUT_W` | LE16 R/W | Stage-1 output / SDRAM window width |
| `0xF609` | `0xF605..0xF606` | `REG_SCALER_VDECIM` / `REG_S_SC1_COEF0/1` | 8b / 2 B R/W | Stage-1 vertical decimation / coefficients |
| `0xF60C` | `0xF612` | `REG_SCALER_IN_H` / `REG_S_SC1_IN_H` | LE16 R/W | Stage-1 input height |
| `0xF60E` | `0xF616` | `REG_OUT_HEIGHT` / `REG_S_SC1_OUT_H` | LE16 R/W | Stage-1 output / SDRAM window height |
| `-` | `0xF618` | `REG_S_SC1_FMT` | V3, 8b R/W | Stage-1 format and chroma interp control (see below) |

Stage-1 scaler notes:

- `REG_SCALER_HDECIM` (`0xF601`, V2): `[1:0] = 0x00` selects 1:1 pixel-exact output (cleared on `ratio < 1U` with `0xF600[0]` strobe).
- `REG_S_SC1_FMT` (`0xF618`, V3): `[2:0]` selects mode (`3` = NV12, `1` = scaler YUY2/MJPEG, `0` = RGB24/direct MJPEG), `[4]` (`0x10`) disables chroma interp (`0x11` in YUY2 transparent bypass).

#### V3 Stage-2 Scaler (`0xF622..0xF637`)

Present on V3 only. Addresses `0xF622..0xF628` collide with V2 OTG timing registers.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF622` | `REG_S_SC2_IN_W` | LE16 R/W | Stage-2 input width (collides with V2 `REG_OTG_HTOTAL`) |
| `0xF624` | `REG_S_SC2_OUT_W` | LE16 R/W | Stage-2 output width (collides with V2 `REG_OTG_VTOTAL`) |
| `0xF626` | `REG_S_SC2_IN_H` | LE16 R/W | Stage-2 input height (collides with V2 `REG_OTG_HSYNC`) |
| `0xF628` | `REG_S_SC2_OUT_H` | LE16 R/W | Stage-2 output height (collides with V2 `REG_OTG_VSYNC`) |
| `0xF62E` / `0xF630` | `REG_HSCALE` / `REG_VSCALE` | LE16 R/W | Q12 upscale ratios (`0x1000` = 1:1, unused when `0xF632`/`0xF633[7] = 1`) |
| `0xF632..0xF633` | `REG_S_SC2_HMODE/VMODE` | 2 B R/W | `[7]` direct size mode, `[1]` bypass (`0x82` 1:1, `0x80` scale) |
| `0xF636..0xF637` | `REG_S_SC2_PACK0/1` | 2 B R/W | Output packing (`12/01` YUY2/MJPEG, `42/00` NV12, `0A/04` RGB24) |

#### OTG Timing, Windows, and V2 Borders (`0xF620..0xF66B`)

| V2 | V3 | Name | Bits / Access | Description |
|---|---|---|---|---|
| `0xF620` | `0xF620` | `REG_OTG_STROBE` | `[0]` R/W | OTG update strobe (self-clearing, polled on V3) |
| `0xF621` | `0xF621` | `REG_OTG_CTRL` | 8b R/W | OTG enable / control |
| `0xF622` | `0xF638` | `REG_OTG_HTOTAL` / `REG_S_OTG_HTOTAL` | LE16 R/W | Output `htotal` (halved on V3 dual-pixel NV12) |
| `0xF624` | `0xF63A` | `REG_OTG_VTOTAL` / `REG_S_OTG_VTOTAL` | LE16 R/W | Output `vtotal` (`vtotal + vactive/2` on V3 NV12). On V3, modulating `0xF63A` smoothly shifts output fps without needing `0xF65C` writes or strobe |
| `0xF626` | `0xF63C` | `REG_OTG_HSYNC` / `REG_S_OTG_HSYNC` | LE16 R/W | Output `hsync` width |
| `0xF628` | `0xF63E` | `REG_OTG_VSYNC` / `REG_S_OTG_VSYNC` | LE16 R/W | Output `vsync` width |
| `0xF62E` | `0xF640` | `REG_OTG_WIN1` / `REG_S_OTG_WIN1` | 12 B (V2) / 8 B (V3) R/W | Active picture window copy 1 (V2 inner box for aspect mode) |
| `0xF63A` | `0xF648` | `REG_OTG_WIN2` / `REG_S_OTG_WIN2` | 12 B (V2) / 8 B (V3) R/W | Active picture window copy 2 (V2 outer UVC canvas for aspect mode) |
| `0xF646` | `-` | `REG_OTG_WIN3` | V2, 12 B R/W | Active picture window copy 3 (matches `WIN1`) |
| `0xF65B` / `0xF65D` | `0xF62E` / `0xF630` | `REG_HSCALE` / `REG_VSCALE` | LE16 R/W | Q12 upscale ratios (`0x1000` = 1:1) |
| `0xF65A`, `0xF65F` | `0xF65A..0xF65D` | `REG_PIC_F65A/F65F` (V2) / `REG_S_OTG_VEND/VBLANK` (V3) | 8b (V2) / 2 x LE16 (V3) R/W | V2: `0xF65A[6:1] = 0`, `0xF65F[5:0] = 6`. V3: OTG vertical end and vertical blank count (`vtotal - vend`) |
| `0xF660` / `0xF662` | `0xF660`, `0xF664..0xF665` | `REG_SCALE_WIN_W/H` (V2) / `REG_S_SC_F660/F664` (V3) | 2 x LE16 (V2) / 8b + LE16 (V3) R/W | V2 scaler display window (`sc_disp_w/h`). V3: `0xF660[0]` direct high-res flag, `0xF664..0xF665` LE16 line delay |
| `0xF668..0xF66B` | `-` | `REG_OTG_BORDER_Y/CB/CR/CTRL` | V2, 4 B R/W | V2 border fill (`0x10`, `0x80`, `0x80`, `0x02` limited black), RAZ/WI on V3 (V3 aspect borders use SDRAM Win 0/3 wrap `0xF59C..0xF59F` / `0xFE9C..0xFE9F` + Fill DMA `0xF120..0xF12A`) |
| `0xF6A0..0xF6A6` | `-` | `(V2 OTG R/O mirrors)` | V2, 7 B R | V2 OTG read-only mirrors (`0xF6A2` `OUT_HTOTAL`, `0xF6A4` `OUT_VTOTAL`) |

### VEHC Picture Controls, HW Test Patterns, Live Raster, and Post-VEHC CSC (`0xF6B0..0xF6EA` / `0xFC80..0xFCDF`)

V3 shifts `REG_VEHC_BASE` by `+0x5D0` from `0xF6B0` to `0xFC80`, exposing a read-only live measured active raster at `0xFCBF..0xFCC2` and a post-VEHC 3x3 + offset CSC matrix at `0xFCC7..0xFCDF`.

| V2 | V3 | Name | Bits / Access | Description |
|---|---|---|---|---|
| `0xF6B0` | `0xFC80` | `REG_SHARPNESS` | `[0]` R/W | Enables hardware peaking/sharpness |
| `0xF6B4` | `0xFC84` | `REG_PIC_F6B4` (`PK_GAIN_HP`) | 8b R/W | Peaking gain (`0x7A` stock, `0x5A` natural, `0x00` minimum) when `REG_SHARPNESS[0]` is set |
| `0xF6B5` | `0xFC85` | `REG_PIC_F6B5` | 8b R/W | VEHC picture default |
| `-` | `0xFC86`, `0xFC88` | `(V3 VEHC config)` | V3, 2 B R/W | Observed reset/live defaults `0xFC86 = 0x01`, `0xFC88 = 0x11` |
| `0xF6BE` | `0xFC8E` | `REG_LUMA_PROC` | 8b R/W | `0x11` bypasses luma VEHC (neutral), `0x00` enables brightness/contrast |
| `0xF6BF` | `0xFC8F` | `REG_CHROMA_PROC` | 8b R/W | `0x11` bypasses chroma VEHC (neutral), `0x00` enables saturation/hue |
| `0xF6C0` | `0xFC90` | `REG_BRIGHTNESS` | `i8` R/W | Signed brightness offset (`0x00` neutral) |
| `0xF6C1` | `0xFC91` | `REG_CONTRAST` | `u8` R/W | Unsigned contrast gain (`0x80` neutral) |
| `0xF6C2` | `0xFC92` | `REG_SATURATION` | `u8` R/W | Unsigned saturation gain (`0x80` neutral) |
| `0xF6C3` | `0xFC93` | `REG_HUE` | `i8` R/W | Signed hue rotation (`0x00` neutral) |
| `0xF6E9` | `0xFCB9` | `REG_VIDEO_MUTE` | `[0]` R/W | Mutes live video output (`1` = display HW test pattern from `REG_TST_PAT_SEL`, `0` = live HDMI) |
| `0xF6EA` | `0xFCBA` | `REG_TST_PAT_SEL` | `[4:0]` R/W | 32-slot hardware test pattern selector (`0x00..0x1F`, firmware exposes `0x00..0x11`, see table below) |
| `-` | `0xFCBF..0xFCC2` | `(V3 live active raster)` | V3, 2 x LE16 R | Read-only (RO) live measured active raster `W x H` (observed `80 07 38 04` = `1920x1080` on `MS2130S` at idle) |
| `-` | `0xFCC7..0xFCDF` | `(V3 post-VEHC CSC)` | V3, 25 B R/W | Post-VEHC 3x3 + offset CSC matrix (`0xFCC7[1]` bypasses the matrix) |

Hardware capture privacy / mute test patterns in `REG_TST_PAT_SEL` (`0xF6EA[4:0]` on V2, `0xFCBA[4:0]` on V3, enabled when `REG_VIDEO_MUTE[0] = 1`, exact silicon-verified V3 `0xFCBA` mapping):

| HW Index (`[4:0]`) | Silicon-Verified Pattern Name | Description |
|---|---|---|
| `0x00` | `black0` | Solid black (index 0) |
| `0x01` / `0x02` / `0x03` | `blue` / `green` / `red` | Solid primary color |
| `0x04` | `white` | Solid white (default privacy pattern, matching `#FFFFFF` loop-out) |
| `0x05` | `grid` | Grid / crosshatch |
| `0x06` / `0x07` | `hgrad` / `vgrad` | Horizontal / vertical gradient |
| `0x08` | `colorbar` | 8-color SMPTE color bars |
| `0x09` / `0x0A` | `hramp` / `vramp` | Horizontal / vertical luma ramp |
| `0x0B` | `graybars` | Stepped gray bars |
| `0x0C` | `rgbw` | 4-band RGBW ramps |
| `0x0D` | `stripes` | Alternating stripes |
| `0x0E` / `0x0F` / `0x10` | `redramp` / `greenramp` / `blueramp` | Per-channel R / G / B ramps |
| `0x11` | `black` | Solid black |
| `0x12..0x1F` | `(unassigned slots)` | Remaining 5-bit selector slots (not exposed by CLI) |

### MJPEG Encoder and V2 Audio Rate Shadow (`0xF800..0xF847` / `0xFE00..0xFE67`)

V3 shifts `REG_MJPEG_BASE` by `+0x600` from `0xF800` to `0xFE00` and adds 7 slice descriptor banks (`0xFE30..0xFE67`).
See [Double-Read Windows and Unreadable Ranges](#double-read-windows-and-unreadable-ranges) for HID `0xB5` double-read rules and V3 clock-gating.

| V2 | V3 | Name | Bits / Access | Description |
|---|---|---|---|---|
| `0xF800` | `0xFE00` | `REG_MJPEG_HEAD` | 4 B R/W | Encoder header (`00 00 00 01` active) |
| `0xF804` | `0xFE04` | `REG_MJPEG_FRAME_HEIGHT` | BE16 R/W | Slice 0 / frame height (big-endian) |
| `0xF806` | `0xFE06` | `REG_MJPEG_CFG_A` | 4 B R/W | Config A (`01 E2 00 00` V2, `01 E6 00 00` V3) |
| `0xF80A` | `0xFE0A` | `REG_MJPEG_128PX_LAST` | BE16 R/W | Last MCU index `W * H / 128 - 1` (big-endian) |
| `0xF80C` | `0xFE0C` | `REG_MJPEG_FRAME_WIDTH` | BE16 R/W | Frame width (big-endian) |
| `0xF80E` | `0xFE0E` | `REG_MJPEG_CFG_B` | 4 B R/W | Config B (`00 01 00 00` V2, `00 00 00 00` V3) |
| `0xF812..0xF81D` | `0xFE12..0xFE1D` | `REG_MJPEG_BLK0..2` | 3 x 4 B R/W | Luma/Cb/Cr sampling blocks (`21 10 00 00`, `11 07 00 00`, `11 07 00 00`). Note: changing `0xFE12` modifies SOF0 header bytes only, hardware DCT remains 4:2:2 |
| `0xF81E` | `0xFE1E` | `REG_MJPEG_CFG_C` | 2 B R/W | Config C (`00 01`) |
| `0xF820` | `0xFE20` | `REG_MJPEG_CTRL` | 8b R/W | Reset/enable (`02`, 8 NOPs, `00`, `01`). V3 `[7:6]` slice mode |
| `0xF821` / `0xF823` | `0xFE21` / `0xFE23` | `REG_MJPEG_ENC_WIDTH/HEIGHT` | LE16 R/W | Encoder width / height mirror (little-endian, V2 idle reset `720x240`) |
| `0xF826` / `0xF827` | `0xFE26` / `0xFE27` | `REG_MJPEG_QTAB_INDEX/DATA` | 8b W | Write index `0`, then stream 128 Q-table bytes (zigzag on V2/MS2131S, raster on MS2130S) |
| `0xF828..0xF82B` | `0xFE28..0xFE2A` | `(MJPEG byte count)` | LE24 R | Live compressed JPEG byte count (`0xF82B` status on V2) |
| `-` | `0xFE30..0xFE67` | `REG_MJPEG_SLICE1_BASE` | V3, 7 x 8 B R/W | Additional 8-byte slice descriptor banks (slices 1..7) |
| `0xF841` | `-` | `REG_AUD_RATE_STS` | V2, 8b R/W | Audio rate shadow status |
| `0xF842` / `0xF845` | `-` | `REG_AUD_RATE_HZ` / `REG_AUD_RATE2_HZ` | V2, LE24 R/W | Published UAC audio sample rate and 192 kHz reference |

### Upstream EDID RAM (`0xF900..0xFAFF`)

512-byte SRAM served to the upstream HDMI source over DDC, identical on V2 and V3.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xF900..0xFAFF` | `REG_EDID_RAM` | 512 B W | Set `REG_EDID_GATE` (`0xF062[7] = 1`) around writes. Read active copy from `XRAM_EDID_SHADOW` (`0x2000..0x20FF`) |

### HDMI TX Shell (`0xFB02..0xFB75`)

Present on MS2131 and MS2131S with identical addresses across both generations (DRM forwarding, blanking, GCP AVMUTE, and audio volume/remap).
Note that TX-less `MS2130S` still decodes idle reset defaults in `0xFB00..0xFB75` matching inactive `MS2131` (`0xFB07 = 0x06`, `0xFB30..0xFB39 = 30 04 81 00 00 42 80 88 86 68`, `0xFB70 = 0x80`).

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xFB02` | `REG_TX_STATUS` | `[0]` R | Downstream HDMI sink HPD detect |
| `0xFB03` | `REG_TX_DVI_MODE` | `[0]` R/W | `1` = DVI mode, `0` = HDMI mode |
| `0xFB05` | `REG_TX_DC_CTRL` | `[0]` R/W | Deep-color debug / init bit `[0]` |
| `0xFB06` | `REG_TX_SW_RST` | `[2:1]` R/W | TX audio software reset |
| `0xFB07` | `REG_TX_AVMUTE` | 8b R/W | `[1]` video blank/mute (displays `0xFB10..0xFB12` when `0xFB13[0] = 1`), `[2]` audio mute (`0x00` unmuted, reset `0x06`) |
| `0xFB08` | `REG_TX_VID_FMT` | 8b R/W | `[7:6]` color space, `[2:0]` color depth |
| `0xFB09..0xFB0B` | `REG_TX_PKT_VER/TYPE/LEN` | 3 B R/W | InfoFrame version, type (`0x81` VSIF, `0x82` AVI, `0x84` Audio, `0x87` DRM), length |
| `0xFB0D` | `REG_TX_PKT_DATA` | 8b W | InfoFrame checksum + payload FIFO write port (skip on sweeps) |
| `0xFB0E` | `REG_TX_PKT_CTRL` | 8b R/W | `[7]` HDMI GCP `Set_AVMUTE` transmit enable, `[6]` AVI enable, `[5]` Audio InfoFrame enable, `[2]` DRM (`0x87`) periodic enable |
| `0xFB0F` | `REG_TX_PKT_CFG` | `[0]` R/W | VSIF send enable |
| `0xFB10..0xFB12` | `REG_TX_BLANK_R/G/B` | 3 B R/W | Solid-color TX blanking triplet (`R/G/B` in RGB mode, shift-converted `Y/Cb/Cr` in YCbCr mode with `(0,0,0)` -> `0x10, 0x80, 0x80`) |
| `0xFB13` | `REG_TX_BLANK_CTRL` | `[0]` R/W | `[0]` enables custom `0xFB10..0xFB12` solid-color blanking fill whenever `0xFB07[1] = 1` |
| `0xFB30` | `REG_TX_AUD_CFG` | `[0]` R/W | `1` = SPDIF, `0` = I2S (idle `0x30`) |
| `0xFB31` | `REG_TX_AUD_RATE` | 8b R/W | `[7]` enable, `[6:0]` one-hot audio rate code (see below) |
| `0xFB32` | `REG_TX_AUD_CH_MASK` | `[3:0]` R/W | I2S channel pair enable mask (`1`, `3`, `7`, `15`, idle `0x81`) |
| `0xFB35` | `REG_TX_AUD_I2S` | `[5:4]` R/W | I2S sample word length (idle `0x42`) |
| `0xFB37..0xFB3A` | `REG_TX_AUD_MAP0` et al. | 4 B R/W | TX audio channel remap bytes: `0xFB37` (`REG_TX_AUD_MAP0`) writes `0x10` for normal L/R or `0x01` for L/R swap. Reset `0xFB37..0xFB39 = 88 86 68` |
| `0xFB70` | `REG_TX_VOL_CTRL` (`REG_TX_TMDS_CFG`) | `[0]` R/W | `[0]` `BYPASSVOL` (`1` = 0 dB passthrough, `0` = apply `0xFB71..0xFB75` attenuation, idle `0x80` / active `0x81`) |
| `0xFB71..0xFB75` | `REG_TX_VOL_CH0..CH4` | 5 B R/W | Per-channel TX audio attenuation (`0x00`..`0xFF`, `0.5 dB/step` up to `-127.5 dB` when `0xFB70[0] = 0`) |

`REG_TX_AUD_RATE` (`0xFB31[6:0]`) one-hot rate codes:

| Mask | Sample Rate |
|---|---|
| `0x01` | 192 kHz |
| `0x02` | 96 kHz |
| `0x04` | 44.1 / 48 kHz |
| `0x08` | 176.4 kHz |
| `0x10` | 88.2 kHz |
| `0x40` | 32 kHz |

### Audio PLL (`0xFC00..0xFC3B`)

Dedicated audio fractional PLL and FIFO reset control, identical on V2 and V3.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xFC00` | `REG_AUPLL_FC00` | 8b R/W | Band/power control |
| `0xFC01` | `REG_AUPLL_FC01` | 8b R/W | Control: keep `[4]` clear (`0x06`). Setting `[4]` unlocks AUPLL |
| `0xFC03`, `0xFC05`, `0xFC07`, `0xFC08`, `0xFC0F`, `0xFC10` | `REG_AUPLL_FC*` | 8b R/W | Divider and enable registers (V3 clears `0xFC07[5]`) |
| `0xFC16` | `REG_AUPLL_LOCK` | 8b R | Lock status (`0x07` or `(val & 0x03) == 0x03` locked, `0x00` idle) |
| `0xFC17` | `(AUPLL base cfg)` | 8b R/W | AUPLL base configuration (live idle `0x21` across V2 and V3) |
| `0xFC21` | `REG_AUPLL_COEF` | 8b R/W | Loop filter coefficient (`0x0A`) |
| `0xFC22..0xFC23` | `REG_AUPLL_STEP_LO/HI` | 2 B R/W | Update timer (`0x00`, `0x03`) |
| `0xFC25..0xFC32` | `(AUPLL TH1..TH7)` | 7 x LE16 R/W | AUPLL FIFO watermark thresholds `TH1..TH7` (observed reset `0x0040, 0x0080, 0x00EA, 0x0100, 0x0116, 0x0180, 0x01C0` on V2 and V3) |
| `0xFC33..0xFC3A` | `(AUPLL INC/DEC steps)` | 8 B R/W | AUPLL servo INC/DEC step weights (observed reset `0B 0A 09 05 05 09 0A 0B` on V2 and V3) |
| `0xFC3B` | `REG_AUPLL_FIFO_EN` | `[0]` R/W | Toggled `!hold` on RX audio FIFO reset (`0x02` V2 / `0x03` V3 active) |

### HDMI TX Misc, Hardware DDC Master, and Serial Master (`0xFD00..0xFDEE`)

Present on MS2131 and MS2131S with identical addresses on V2 and V3.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xFD00` | `REG_TX_CLK_EN` | 8b R/W | `[0]` and `[2]`: TX video/audio clock enables (`0x05` active) |
| `0xFD01` | `REG_TX_RST_CTRL` | 8b R/W | `[1:0]` TX video/audio reset release (`1` = released), `[2]` audio mode |
| `0xFD02` | `REG_TX_AUD_CLK` | `[1:0]` R/W | TX audio clock source select |
| `0xFD04` | `REG_SERM_MODE` | `[1:0]` R/W | TX PHY serial master mode (`1` hold, `0`/`2` run) |
| `0xFD05..0xFD06` | `REG_TX_FD05/FD06` | 2 B R/W | TX misc init (`0xFD05[3:0] = 0xF`, `0xFD06 = 0x55` on TX parts) |
| `0xFD17` | `REG_DDC_STATUS` | `[1:0]` R | HW DDC transaction status (`2` = valid, ack via `0xFD20 = 0x0C`) |
| `0xFD1C` | `REG_SERM_STATUS` | `[1:0]` R | TX serial master status (`2` = valid, ack via `0xFD20 = 0x03`) |
| `0xFD1F` | `REG_SERIAL_STATUS_EN` | 8b W | Status enable (`0x0F` on TX parts) |
| `0xFD20` | `REG_SERIAL_STATUS_ACK` | 8b W | Write `0x03` to ack `SERM_STATUS`, `0x0C` to ack `DDC_STATUS` |
| `0xFD80` | `REG_DDC_SLAVE` | 8b R/W | 7-bit downstream DDC I2C slave (`0x50` for sink EDID) |
| `0xFD81` | `REG_DDC_OFFSET` | 8b R/W | Byte offset inside DDC slave |
| `0xFD83` | `REG_DDC_DATA` | 8b R | Single-byte DDC read result |
| `0xFD84` | `REG_DDC_CMD` | 8b W | DDC trigger (`1` = 1 B, `4` = 8 B FIFO, `2`/`8` = E-DDC segmented) |
| `0xFD87` | `REG_DDC_CTRL` | `[3]` R/W | Clear `[3]` before updating DDC timing |
| `0xFD88` / `0xFD8A` | `REG_DDC_SEG_POINTER/INDEX` | 8b R/W | E-DDC segment pointer (`0x30`) and segment index (`1` for blocks 2..3) |
| `0xFD8B` / `0xFD8D` | `REG_DDC_TIMING_A/B` | BE16 R/W | DDC SCL timing counts (20.0 us / 23.5 us, 5x `SERM_TIMING`) |
| `0xFDA0..0xFDA7` | `REG_DDC_FIFO` | 8 B R | 8-byte DDC burst read FIFO |
| `0xFDE0` | `REG_SERM_BASE` | 8b W | TX PHY serial master enable (`0x55` on TX parts) |
| `0xFDE1` | `REG_SERM_REG` | 8b R/W | TX PHY serial master target register index |
| `0xFDE2` | `REG_SERM_ARG` | BE16 R/W | TX PHY serial master 16-bit write data (big-endian) |
| `0xFDE4` | `REG_SERM_RESULT` | BE16 R | TX PHY serial master 16-bit read data (big-endian) |
| `0xFDE6` | `REG_SERM_GO` | 8b W | Serial master trigger (`0x01` read, `0x10` write) |
| `0xFDE9` | `REG_SERM_CTRL` | `[3]` R/W | Clear `[3]` before updating serial timing |
| `0xFDEB` / `0xFDED` | `REG_SERM_TIMING_A/B` | BE16 R/W | Serial clock timing counts (4.0 us / 4.7 us) |

#### Indirect HDMI TX PHY Serial Master (`SERM 0x00..0x3F`)

Accessed on TX parts (`MS2131`, `MS2131S`) via `REG_SERM_REG` (`0xFDE1`), `REG_SERM_ARG` (`0xFDE2` BE16), and `REG_SERM_GO` (`0xFDE6 = 0x10` write / `0x01` read) while `SERM_MODE` (`0xFD04[1:0] = 1`, [hdmi_tx.c](../firmware/src/hdmi_tx.c)).
Seven of the 64 indirect registers are programmed by firmware (`57` remaining unmapped):

| `SERM` Reg | Value (16-bit) | Purpose |
|---|---|---|
| `0x09` | `0x8039` | Fixed TX PHY analog/bias init |
| `0x0E` | `0x018C` | Fixed TX PHY analog/driver init |
| `0x17` | `0x0006` | Fixed TX PHY init (written first) |
| `0x19` | `0x0003` | Fixed TX PHY init (written last before octave band) |
| `0x06`, `0x10`, `0x15` | Band-dependent | TMDS octave band trim (`<= 46.25` MHz: `01E0 / 0210 / 0000`, `<= 92.5` MHz: `0140 / 0410 / 0005`, `< 185` MHz: `00A0 / 0410 / 000A`, `>= 185` MHz: `0000 / 0210 / 000F`) |

### Chip Identity, V2 CPU Clock Select, and V2 Reset (`0xFF00..0xFFFF`)

`0xFF00..0xFF02` is shared across both generations.
`0xFF10..0xFFFF` applies to V2 only (replaced by `SFR 0xFD`, `0xFA`, `0xFC`, and `0xFE` on V3).

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xFF00..0xFF02` | `REG_CHIP_ID_213X` | 3 B R | Generation ID: `A7`/`B7 13 0A` (V2 non-S) vs `C7 13 0A` (V3 S-series) |
| `0xFF10` | `(V2 boot status)` | V2, 8b R/W | Boot status (part of `0xFF10..0xFF12` 3 B block: reads `02 01 00` on V2, `FF FF FF` on V3) |
| `0xFF11` | `REG_V2_BOOT_REMAP` | V2, 8b R/W | Boot remap (`0` = Mask ROM, `1` = CODE SRAM) |
| `0xFF12` | `REG_V2_RST_CTL` | V2, 8b R/W | Reset control |
| `0xFF13` | `REG_V2_CPU_CLK_SEL` | V2, `[0]` R/W | Selects integer PLL slot 0 (`0x00` = 24 MHz XTAL) |
| `0xFFFE` | `(V2 status)` | V2, 8b R | State-dependent byte (`0x03` observed at idle on `MS2131`, undecoded `0xFF` on V3) |
| `0xFFFF` | `REG_V2_MCU_RESET` | V2, 8b W | Write `0x01` to reset 8051 into `0xFF11` mapping |

### XDATA 48-Page Coverage Summary (`0xD0..0xFF`)

Summary of live-silicon sweeps across `MS2131` (V2), `MS2131S` (V3), and `MS2130S` (V3) at idle (honoring the hazardous skip list):

| Pages | V2 (`MS2131`) | V3 (`MS2131S` / `MS2130S`) | Notes |
|---|---|---|---|
| `0xD0` | Populated | Populated | `0xD002` remap, V2 Win 2 (`0xD040..0xD063`), ASP (`0xD090..0xD0AC`) |
| `0xD1` | Populated | Populated | V2 int PLL0/1/2/8 + frac4, V3 frac PLL0..3 |
| `0xD2` | `0xFF` float | Populated | V3 `PLL4` (`0xD200..0xD23F` reads `0x00`), `PLL5` (`0xD240..0xD25E`), ASRC/mixer (`0xD280..0xD2A7`) |
| `0xD3..0xDF` | `0xFF` float (except `0xDDFF = 0x00`) | `0xFF` float (except `0xDDFF = 0x00`) | 13 unmapped pages, `B6 DD FF 5A` soft re-enumeration hook |
| `0xE0..0xE4`, `0xE8`, `0xEF` | Populated | Populated | 32-bit LE Synopsys DWC HDMI RX (`0xE5..0xE7` and `0xE9..0xEE` RAZ/WI `0x00`) |
| `0xF0` | Populated | Populated | System gates, pads, V2 input staging, Timer 0, SDRAM page window, audio control |
| `0xF1` | Populated | Populated | V2 USB streamers (`0xF100..0xF14B`), V3 staging/fill DMA/MJPEG tick/`0xF160..0xF16F` identity LUT |
| `0xF2` | Populated (`0xF224..0xF2FF` `0xFF`) | Populated (`0xF224..0xF2FF` `0xFF`) | DWC3 USB PHY wrapper glue |
| `0xF3..0xF4` | Populated (`0xF300..0xF33F`) / `0x00` (`0xF4`) | Populated (`0xF300..0xF33F`) / `0x00` (`0xF4`) | Slow 1 ms double-read peripheral (`24` non-zero bytes in `0xF300..0xF33F`) |
| `0xF5` | Populated | Populated | RX front-end, SDRAM Window 0, delay tap, BIST |
| `0xF6` | Populated | Populated | V2 1-stage scaler/OTG/VEHC, V3 2-stage scaler/OTG |
| `0xF7` | Populated (`800x600` idle block) | Populated (USB streamers) | Repurposed from V2 idle SVGA block (`0xF700..0xF7EF`) to V3 USB streamers |
| `0xF8` | Populated (V2 MJPEG + audio shadow) | Populated (V3 SDRAM Win 2) | Shifted `+0x600` to `0xFE` on V3 |
| `0xF9..0xFA` | Upstream EDID RAM | Upstream EDID RAM | Skipped when `0xF062[7] == 0` |
| `0xFB`, `0xFD` | Populated | Populated | HDMI TX shell, blanking, audio vol/remap, HW DDC, SERM (idle defaults still decode on `MS2130S`) |
| `0xFC` | Populated (AUPLL) | Populated (AUPLL + VEHC + CSC) | V3 adds VEHC `0xFC80..0xFCBA`, RO live measured raster `0xFCBF..0xFCC2`, and post-VEHC 3x3 + offset CSC `0xFCC7..0xFCDF` |
| `0xFE` | `0xFF` float | Populated | V3 8-slice MJPEG (`0xFE00..0xFE67`) + SDRAM Win 3 (`0xFE80..0xFEBF`) |
| `0xFF` | Populated (`0xFF00..0xFF02`, `0xFF10..0xFF13`, `0xFFFE..0xFFFF`) | `0xFF00..0xFF02` only (`0xFF03..0xFFFF` `0xFF`) | Chip ID, V2 boot/clock/reset (moved to SFRs on V3) |

## External CJC8988 Codec Registers (`I2C 0x34 R0..R67`)

On `MS2131` ([codec_v2.c](../firmware/src/codec_v2.c)) and `MS2131S` ([codec_cjc8988.c](../firmware/src/codec_cjc8988.c), standalone 5V TX mic activation), firmware drives the external CJC8988 (WM8988-compatible) codec over bit-banged I2C (`P2.3`/`P3.3` SDA, `P2.4`/`P3.4` SCL, write byte `0x34`, arbitrated with SPI flash via `REG_PIN_MUX` `0xF01F`).
Each 9-bit register write encodes `byte0 = (R << 1) | d[8]` and `byte1 = d[7:0]`.
Firmware programs 29 of the 68 register indices (`R4/6/9/14`, `R17..20` ALC/noise gate, `R28..30`, `R38..39`, `R42`, and `R43..66` remain unprogrammed):

| Reg | Name | 9-bit Init (`MS2131S` / `MS2131`) | Role |
|---|---|---|---|
| `R0` / `R1` | `LINVOL` / `RINVOL` | `0x1A3` (`+9 dB`, muted + `IPVU`) | Left/Right analog mic PGA gain (`0..63`, bit `7` mute, bit `8` `IPVU`) |
| `R2` / `R3` | `LOUT1V` / `ROUT1V` | `0x080` / `0x180` -> ramp to `0x6E` (`-11 dB`, `ZC=1`) | Analog headphone output 1 volume (`0x30` `-73 dB` .. `0x79` `0 dB`, never boost > 0 dB) |
| `R5` | `ADCDACCTL` | `0x000` | DAC digital unmute (`0x00` unmuted) |
| `R7` | `AUDIO_IF` | `0x00A` | 24-bit I2S slave mode |
| `R8` | `SRATE` | `0x000` | Normal 256fs clock mode |
| `R10` / `R11` | `LDAC` / `RDAC` | `0x000` / `0x100` -> `0x0FE` / `0x1FE` | Digital DAC volume (`0..255`, bit `8` `DACVU`) |
| `R12` / `R13` | `BASS` / `TREBLE` | `0x00F` / `0x00F` | Linear flat tone bypass |
| `R15` | `RESET` (W/O) | `0x000` (`0x1E 0x00`) | Software reset (do not write during active audio) |
| `R16` | `3D` | `0x000` | 3D enhancement disabled |
| `R21` / `R22` | `LADC` / `RADC` | `0x100` (muted until mic active) | Digital ADC volume (`0..255`, bit `8` `ADCVU`) |
| `R23` / `R24` / `R27` | `ADD1` / `ADD2` / `ADD3` | `0x001` / `0x000` / `0x000` | `ADD1`: `TOEN = 1` (zero-cross timeout). `ADD2`: `ADCDAT` driven |
| `R25` | `PWR1` | `0x0C0` idle / `0x0FC` mic active | `VMIDSEL = 01` (`2x50k`) + `VREF`, `AINL/R` + `ADCL/R` powered only when mic active (including `tx_ctrl.aud_src == mic`) |
| `R26` | `PWR2` | `0x1F8` | Powers `DACL/R` + `LOUT1/ROUT1` + `LOUT2/ROUT2` |
| `R31` | `ADC_IN` | `0x000` | Stereo ADC input mode |
| `R32` / `R33` | `ADCL_PATH` / `ADCR_PATH` | `0x050` / `0x050` | `LINPUT2`/`RINPUT2` +13 dB mic boost |
| `R34..R37` | `LOUTM1..ROUTM2` | `0x152`, `0x050`, `0x052`, `0x150` | DAC-only output mixers (analog bypass off) |
| `R40` / `R41` | `LOUT2V` / `ROUT2V` | Mirrored to `R2`/`R3` | Analog output 2 volume |
| `R67` | `(extended ctrl)` | `0x000` (`0x86 0x00`) | CJC8988 extended control register |

**V2 Mask ROM SPI flash reload**: Writing `0xFF11 = 0x00` followed by `0xFFFF = 0x01` reloads SPI flash via Mask ROM when all three conditions hold:

- `REG_USB_RST_CTL` (`0xF00B[1:0] = 0`) is held.
- `SUSPHY` is cleared before `CSFTRST`.
- The SPI RX FIFO is drained.

See [usb-hid-flash.md](usb-hid-flash.md#safe-erase-0xfe-and-recovery-paths) for the full recovery sequence.

## DWC3 Controller Registers via SFR Window A (`0xC110..0xC89F`)

Firmware accesses Synopsys DWC3 registers as 32-bit LE words via `dwc3_read32()` and `dwc3_write32()` ([sfr_win.c](../firmware/src/sfr_win.c), [dwc3.h](../firmware/include/dwc3.h)).
Offsets are identical on V2 and V3.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0xC110` | `DWC3_GCTL` | 32b R/W | Global control (`[13:12]` `PRTCAPDIR`: `2` = device) |
| `0xC11C` | `DWC3_GUCTL1` | 32b R/W | Global user control 1 (`[1]` cleared after init) |
| `0xC14C` | `DWC3_GHWPARAMS3` | 32b R | Reads `0x0514A085` (10 physical EPs, 5 IN EPs, 10 transfer resources) |
| `0xC19C` | `DWC3_GUCTL2` | 32b R/W | Global user control 2 (`[14]` `RST_ACTBITLATER`) |
| `0xC200` | `DWC3_GUSB2PHYCFG0` | 32b R/W | USB 2.0 PHY config (`0x0000140F` 16-bit UTMI+, clear `SUSPHY` `[6]` and `ENBLSLPM` `[8]` around `DEPCMD` at `<=` HS) |
| `0xC2C0` | `DWC3_GUSB3PIPECTL0` | 32b R/W | USB 3.0 PIPE control (`[24]` `REQP1P2P3`, `[17]` `SUSPHY`) |
| `0xC400` / `0xC404` | `DWC3_GEVNTADRLO0/HI0` | 32b R/W | Event buffer 0 DMA address (`0x0000FA00` in Window B space) |
| `0xC408` | `DWC3_GEVNTSIZ0` | 32b R/W | Event buffer 0 size (256 B = 64 x 4 B events) + `[31]` `INTMASK` |
| `0xC40C` | `DWC3_GEVNTCOUNT0` | 32b R/W | Pending byte count (write consumed bytes to ack, `[31]` `EHB` event handler busy) |
| `0xC700` | `DWC3_DCFG` | 32b R/W | `[2:0]` max speed (`4` SS, `0` HS, `1` FS), `[9:3]` 7-bit USB address |
| `0xC704` | `DWC3_DCTL` | 32b R/W | `[31]` `RUN_STOP`, `[30]` `CSFTRST`, `[28:24]` `HIRD_THRES`, `[12:9]` U1/U2, `[8:5]` `ULSTCHNGREQ` (mask on unrelated writes), `[4:1]` test mode |
| `0xC708` | `DWC3_DEVTEN` | 32b R/W | Device event enables (`USBRST`, `CONNECTDONE`, `WKUP`, `EOPF`, `OVERFLOW`) |
| `0xC70C` | `DWC3_DSTS` | 32b R | `[2:0]` `CONNECTSPD`, `[16:3]` `SOFFN`, `[21:18]` `USBLNKST`, `[22]` `DEVCTRLHLT`, `[29]` `DCNRD` |
| `0xC710` | `DWC3_DGCMDPAR` | 32b R/W | Device generic command parameter |
| `0xC714` | `DWC3_DGCMD` | 32b R/W | Device generic command (`[10]` `CMDACT`, `[15:12]` status) |
| `0xC720` | `DWC3_DALEPENA` | 32b R/W | Active physical endpoint enable bitmask (`BIT(ep)`) |
| `0xC800 + (ep << 4)` | `DWC3_DEP_BASE(ep)` | 4 x 32b R/W | Endpoint command block for `ep = 0..9` (see offsets below) |

`DWC3_DEP_BASE(ep)` sub-register offsets:

| Offset | Register |
|---|---|
| `+0x00` | `DEPCMDPAR2` |
| `+0x04` | `DEPCMDPAR1` |
| `+0x08` | `DEPCMDPAR0` |
| `+0x0C` | `DEPCMD` |

### `DEPCMD` Opcodes, Endpoints, and TRB Control Words

Physical endpoint assignments defined in [dwc3.h](../firmware/include/dwc3.h):

| Physical EP | Name | USB Endpoint | Notes |
|---|---|---|---|
| `0` / `1` | EP0 OUT / IN | `0x00` / `0x80` | Control endpoint pair |
| `4` | `DWC3_EP_AUDIO_OUT` | EP2 OUT (`0x02`) | UAC OUT (`MS_UAC_OUT=1`) |
| `5` | `DWC3_EP_AUDIO_IN` | EP2 IN (`0x82`) | UAC isochronous IN |
| `7` | `DWC3_EP_VIDEO_IN` | EP3 IN (`0x83`) | UVC bulk IN |
| `9` | `DWC3_EP_HID_IN` | EP4 IN (`0x84`) | HID interrupt IN |

`DEPCMD` opcodes (`[3:0]`, `dwc3.h`):

| Opcode | Name |
|---|---|
| `0x01` | `SETEPCONFIG` |
| `0x02` | `SETTRANSFRESOURCE` |
| `0x04` | `SETSTALL` |
| `0x05` | `CLEARSTALL` |
| `0x06` | `STARTTRANSFER` |
| `0x07` | `UPDATETRANSFER` |
| `0x08` | `ENDTRANSFER` |
| `0x09` | `DEPSTARTCFG` |

`DEPCMD` shared command word fields: `[8]` `CMDIOC`, `[10]` `CMDACT`, `[11]` `HIPRI_FORCERM` / `CLEARPENDIN`, `[31:16]` resource index.

TRB control word templates (`dwc3.h`):

| Category | Name | Value | Usage |
|---|---|---|---|
| Data / Link TRBs | `NORMAL_NOIOC` | `0x00000011` | Data transfer without IOC |
| Data / Link TRBs | `NORMAL` | `0x00000811` | Data transfer with IOC |
| Data / Link TRBs | `ISOC_FIRST` | `0x00000461` | Isochronous IN first TRB |
| Data / Link TRBs | `ISOC_OUT_FIRST` | `0x00000469` | Isochronous OUT first TRB |
| Data / Link TRBs | `LINK` | `0x00000081` | Ring wrap link TRB |
| EP0 Control TRBs | `SETUP` | `0x00000C23` | Control SETUP stage |
| EP0 Control TRBs | `STATUS2` | `0x00000C33` | 2-stage control STATUS |
| EP0 Control TRBs | `STATUS3` | `0x00000C43` | 3-stage control STATUS |
| EP0 Control TRBs | `DATA` | `0x00000C53` | Control DATA stage |

## USB Controller DMA RAM Map via SFR Window B (`0x0000..0xFFFF`)

The DWC3 controller owns a private 64 KiB DMA RAM separate from 8051 XDATA ([dwc3.h](../firmware/include/dwc3.h)).

- **Video / HID aliasing**: `DMA_HID_BULK_OUT` (`0x0000`) and `DMA_HID_BULK_IN` (`0x4000`) alias `DMA_VIDEO_A`, so open firmware rejects HID bulk reports while UVC video is streaming (`DMA_HID_IN_BUF` is dedicated).
- **V3 `DMA_EP0_IN_BUF` relocation**: Lives at `0xF000` (2 KiB for SuperSpeed descriptors), or relocates to `0xDC00` when `MS_UAC_OUT=1` claims `0xF000..0xF7FF`.

| V2 | V3 | Name (`dwc3.h`) | Size | Consumer |
|---|---|---|---|---|
| `0x0000` | `0x0000` | `DMA_VIDEO_A` / `DMA_HID_BULK_OUT` | `0x7800` (V2) / `0x7400` (V3) | EP7 video ping-pong half A (shared with HID Report 2/3 OUT when idle) |
| `0x4000` | `0x4000` | `DMA_HID_BULK_IN` | 4,096 B | HID Report 2/3 bulk IN staging (flash reads) |
| `0x7800` | `0x7400` | `DMA_VIDEO_B` | `0x7400` (V2) / `0x7000` (V3) | EP7 video ping-pong half B |
| `-` | `0xDC00` (`MS_UAC_OUT=1`) | `DMA_EP0_IN_BUF` | 2,048 B | Relocated EP0 IN control data stage when `0xF000..0xF7FF` holds UAC OUT ring |
| `0xEC00` | `0xE400` | `DMA_HID_IN_BUF` | 1,024 B | Dedicated EP9 HID interrupt IN buffer |
| `0xF000` / `0xF200` | `0xE800` / `0xEC00` | `DMA_AUD_IN_A` / `DMA_AUD_IN_B` | 2 x 512 B (V2) / 2 x 1,024 B (V3) | EP5 UAC isochronous IN ring (`DMA_AUD_IN_RING_LEN`: `0x0400` V2 / `0x0800` V3) |
| `-` | `0xF000` / `0xF400` (`MS_UAC_OUT=1`) | `DMA_AUD_OUT_A` / `DMA_AUD_OUT_B` | 2 x 1,024 B | EP4 UAC isochronous OUT ring (`DMA_AUD_OUT_RING_LEN = 0x0800`) |
| `0xF400` | `0xF000` (`MS_UAC_OUT=0`) | `DMA_EP0_IN_BUF` | 1,024 B (V2) / 2,048 B (V3) | EP0 IN control data stage (descriptors, `GET_REPORT`) |
| `0xF800` | `0xF800` | `DMA_EP0_TRB` | 48 B | EP0 control TRB pool |
| `-` | `0xF890..0xF8BF` (`MS_UAC_OUT=1`) | `DMA_EP4_TRB`, `TRB1`, `LINK_TRB` | 48 B (3 x 16 B) | EP4 audio OUT TRB ring |
| `0xF8C0..0xF8EF` | `0xF8C0..0xF8EF` | `DMA_EP5_TRB`, `TRB1`, `LINK_TRB` | 48 B (3 x 16 B) | EP5 audio IN TRB ring |
| `0xF920..0xF94F` | `0xF920..0xF94F` | `DMA_EP7_TRB`, `TRB1`, `LINK_TRB` | 48 B (3 x 16 B) | EP7 video bulk IN TRB ring (rewrite `LINK_TRB` on every re-arm) |
| `0xF950..0xF96F` | `0xF950..0xF96F` | `DMA_EP9_TRB`, `LINK_TRB` | 32 B (2 x 16 B) | EP9 HID interrupt IN TRB ring |
| `0xFA00..0xFAFF` | `0xFA00..0xFAFF` | `DMA_EVENT_BUF` | 256 B (`DMA_EVENT_BUF_LEN`) | DWC3 hardware event ring (64 x 4 B events) |
| `0xFB00..0xFCFF` | `0xFB00..0xFCFF` | `DMA_EP0_OUT_BUF` | 512 B | EP0 SETUP packets and OUT data stage |

## Open-Firmware Fixed XRAM Structures

Open firmware publishes active path state, live HDMI/video/audio telemetry, EDID buffers, and warm-reset recovery guards in fixed XDATA addresses outside linker `XSEG` (`0x1F00..0x7F09`).
This allows `ms213xtool status` and `ms213xtool watch` to poll telemetry safely during active capture without touching `0xE000..0xEFFF`.

### Path Mode, EDID Buffers, and Warm-Reset Guards

| Address | Symbol (`ms213x.h`) | Size | Description |
|---|---|---|---|
| `0x1F00` | `XRAM_PATH_MODE` | 1 B | V3 active video SDRAM path bitmask (`0x01`, `0x02`, `0x10`, `0x20`, `0x24`/`0x44`, `0x28`/`0x48`) |
| `0x2000..0x20FF` | `XRAM_EDID_SHADOW` | 256 B | Readable mirror of active upstream EDID |
| `0x2100..0x21FF` | `XRAM_EDID_STAGE` | 256 B | Host staging buffer for live EDID upload (`HID 0xA0 0x05`) |
| `0x7F02` (V2) / `0x3F02` (V3) | `XRAM_REENUM_FLAG` | 1 B | Soft USB re-enumeration flag preserved across warm reset |
| `0x7F04..0x7F09` (V2) / `0x3F04..0x3F09` (V3) | `XRAM_BOOT_GUARD` | 6 B | Warm-reset boot-loop guard (`"BGRD"`, strike count, `strikes ^ 0xA5`) |

### Live Telemetry Mirror (`0x1F20..0x1F3F`)

Updated every 10 ms by `hdmi_rx_poll()` (`+0x00..+0x1A`, HDCP/AVMUTE), `fps_lock_irq()` (`+0x1B`), and `int1_isr()` (`+0x1C..+0x1F`).
Also mirrored in compact 8-byte form via UVC XU CS `15` (`rx_telemetry`).
Decoded by `decode_telemetry_mirror()` in [regs.rs](../host/src/proto/regs.rs).

| Address | Offset | Field | Type | Description |
|---|---|---|---|---|
| `0x1F20..0x1F21` | `+0x00..+0x01` | `magic` | 2 B ASCII | `"TM"` (`0x54`, `0x4D`), rejects stock firmware |
| `0x1F22` | `+0x02` | `ver` | `u8` | Schema version (`1`) |
| `0x1F23` | `+0x03` | `seq` | `u8` | Wrapping update counter (`tm_seq`) |
| `0x1F24` | `+0x04` | `flags` | `u8` | Live HDMI/video state bitmask (see bit map below) |
| `0x1F25` | `+0x05` | `rx_state` | `u8` | HDMI RX FSM state (`0..4`) |
| `0x1F26..0x1F2D` | `+0x06..+0x0D` | `in_timing` | 4 x `LE16` | `hactive`, `vactive`, `vfreq` (0.01 Hz), `pixclk` (10 kHz, post-deep-color) |
| `0x1F2E` | `+0x0E` | `cs_cd_pr` | `u8` | `[1:0]` color space, `[3:2]` color depth code, `[7:4]` pixel repetition |
| `0x1F2F` | `+0x0F` | `colorimetry` | `u8` | AVI colorimetry code |
| `0x1F30` | `+0x10` | `vic` | `u8` | AVI VIC |
| `0x1F31` | `+0x11` | `avi_q_yq` | `u8` | `[1:0]` `avi_q`, `[5:4]` `avi_yq` (mask `0x33`), `[6]` `hdcp_encrypted` (`HDCP_STS[9]`), `[7]` `gcp_avmute` |
| `0x1F32..0x1F35` | `+0x12..+0x15` | `out_timing` | 2 x `LE16` | Active UVC `out_hactive`, `out_vactive` |
| `0x1F36` | `+0x16` | `stream_fps` | `u8` | Negotiated UVC fps |
| `0x1F37` | `+0x17` | `cur_format` | `u8` | `1` = YUY2, `2` = MJPEG, `3` = NV12, `4` = RGB24 |
| `0x1F38` | `+0x18` | `hdr_eotf` | `u8` | HDR10 DRM EOTF (`0` SDR, `1` HDR gamma, `2` PQ/HDR10, `3` HLG, `0xFF` when `!hdr_valid`) |
| `0x1F39` | `+0x19` | `edid_state` | `u8` | `[6:0]` EDID FSM state (`0..3`), `[7]` `edid_runtime_override` |
| `0x1F3A` | `+0x1A` | `iec958_fs_code` | `u8` | Active IEC 60958-3 sample rate code |
| `0x1F3B` | `+0x1B` | `vsync_fps_last` | `u8` | Measured OTG VSYNC fps (1 s latch, `fps_lock_irq()`) |
| `0x1F3C..0x1F3F` | `+0x1C..+0x1F` | `vsync_cnt` | `LE32` | Monotonic OTG VSYNC counter (`int1_isr()`) |

`flags` (`0x1F24`) bit map:

- `[0]` `signal_present`, `[1]` `hdmi_flag`, `[2]` `av_muted`, `[3]` `video_running`
- `[4]` `interlaced`, `[5]` `hsync_pos`, `[6]` `vsync_pos`, `[7]` `hdr_valid`

### Extended Live Telemetry Mirror (`0x1F40..0x1F5F`)

Updated alongside `0x1F20..0x1F3F` every 10 ms by `hdmi_rx_poll()` and decoded by `decode_telemetry_ext()` in [regs.rs](../host/src/proto/regs.rs).

| Address | Offset | Field | Type | Description |
|---|---|---|---|---|
| `0x1F40..0x1F41` | `+0x00..+0x01` | `magic` | 2 B ASCII | `"T2"` (`0x54`, `0x32`), absent on stock or older open firmware |
| `0x1F42` | `+0x02` | `ver` | `u8` | Schema version (`1`) |
| `0x1F43` | `+0x03` | `vsi_raw` | `u8` | `[1:0]` `raw_bypass_mode`, `[3:2]` VSI `video_format` (`1` = 4K, `2` = 3D), `[7:4]` VSI `structure_3d` |
| `0x1F44` | `+0x04` | `vsi_hdmi_vic` | `u8` | VSI HDMI 1.4b 4K VIC (`1..4`) |
| `0x1F45` | `+0x05` | `avi_ext` | `u8` | `[1:0]` AVI `scan_info`, `[3:2]` `aspect_ratio`, `[6:4]` `it_content`, `[7]` `cable_present` (`0xF024[0]`) |
| `0x1F46..0x1F47` | `+0x06..+0x07` | `tmds_clk_10k` | `LE16` | Raw TMDS clock in 10 kHz (`locked_tmds` when locked, else `live_tmds`) |
| `0x1F48..0x1F49` | `+0x08..+0x09` | `lock_acq_cnt` | `LE16` | Monotonic HDMI RX lock acquisitions (`rx_commit_lock()`) |
| `0x1F4A..0x1F4B` | `+0x0A..+0x0B` | `lock_loss_cnt` | `LE16` | Monotonic HDMI RX lock losses from `RX_ST_LOCKED` |
| `0x1F4C..0x1F4D` | `+0x0C..+0x0D` | `sig_loss_cnt` | `LE16` | Monotonic transitions into `RX_ST_NO_SIGNAL` |
| `0x1F4E..0x1F55` | `+0x0E..+0x15` | `hdr_lum` | 4 x `LE16` | `max_display_mastering_lum`, `min_display_mastering_lum`, `max_cll`, `max_fall` (`0` when `!hdr_valid`) |
| `0x1F56` | `+0x16` | `hdr_aif` | `u8` | `[2:0]` DRM `metadata_id`, `[6:4]` AIF `CC` (`+1` ch when non-zero), `[7]` `acr_active` |
| `0x1F57` | `+0x17` | `cfg_bits` | `u8` | `[0]` `nosig_hold`, `[1]` `sharpness`, `[2]` `edid_fallback`, `[3]` `deinterlace_bypass`, `[4]` `dv_active` (Dolby Vision active, gated on signal), `[5]` `dv_low_latency` (LLDV), `[6]` reserved (`0`), `[7]` `dv_capable` (`1` = DV telemetry supported) |
| `0x1F58..0x1F5D` | `+0x18..+0x1D` | `acr_n`, `acr_cts` | 2 x `LE24` | 20-bit HDMI ACR `N` and `CTS` (`0` when `!acr_active`) |
| `0x1F5E..0x1F5F` | `+0x1E..+0x1F` | `clk_chg_cnt` | `LE16` | Monotonic TMDS `RX_IRQ_LINK_TMDS_CHG` events while locked |

### Boot Info Block (`0x1FC0..0x1FFF`)

Read-only firmware build date and Mask ROM flash header mirror.

| Address | Name | Bits / Access | Description |
|---|---|---|---|
| `0x1FC0..0x1FC3` | `XRAM_FW_DATE_*` | 4 B R | Build date stamp: `0x22` marker (`FW_DATE_MARK`), `YY`, `MM`, `DD` |
| `0x1FD0..0x1FFF` | `XRAM_BOOT_HDR_BASE` | 48 B R | Copy of SPI flash `0x0000..0x002F` written by Mask ROM (see offsets below) |

`XRAM_BOOT_HDR_BASE` key offsets:

| Address | Field |
|---|---|
| `0x1FD4` | VID |
| `0x1FD6` | PID |
| `0x1FE0` | Video string |
| `0x1FF0` | Audio string |
