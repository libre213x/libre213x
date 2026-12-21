# Video Pipeline

This document describes the video datapath from HDMI RX input staging through scaling, SDRAM buffering, color processing, hardware MJPEG encoding, and UVC streaming. It covers both non-S (MS2130 / MS2131, V2) and S-series (MS2130S / MS2131S, V3) architectures, including S-series no-signal OSD and HUD rendering.

## Pipeline Architecture

Both chip families separate input downscaling and output upscaling across an SDRAM frame buffer to decouple HDMI input timing from USB Video Class (UVC) output timing. V3 expands the SDRAM controller to three independent window blocks, adds native NV12 and RGB24 output, and upgrades the MJPEG encoder from 1 slice to 8 slices.

```text
Non-S (MS2130 / MS2131, V2):
  HDMI RX -> Input Staging (0xF030..0xF03A) -> [Fixed 2:1 UHD Pre-Decimator]
          -> Stage A Pre-SDRAM Downscaler (0xF601..0xF60F)
          -> SDRAM Window Block (0xF580..0xF5AF)
          -> Stage B Post-SDRAM Q12 Upscaler (0xF65B..0xF663)
          -> OTG + Aspect Borders (0xF621..0xF651, 0xF668..0xF66B)
          -> VEHC CSC/BCSH + Colorbar (0xF6B0..0xF6EA)
          -> [YUY2] or [1-Slice MJPEG (0xF800..0xF82B)]
          -> USB Video Streamer (0xF120..0xF12E)

S-Series (MS2130S / MS2131S, V3):
  HDMI RX -> Input Staging (0xF130..0xF136)
          -> Stage 1 Pre-SDRAM Downscaler (0xF604..0xF618)
          -> 3 SDRAM Window Blocks (routed by XRAM_PATH_MODE 0x1F00):
               0xF580: Scaler single/double buffer, or NV12 Y plane
               0xF860: Direct/scaled MJPEG ring + Frame Tick (0xF141..0xF151)
               0xFE80: NV12 UV plane
               (+ Solid-Fill DMA 0xF120..0xF12A and Paged Window 0xF057/0xF058)
          -> Stage 2 Post-SDRAM Direct-Size Upscaler (0xF622..0xF637)
          -> OTG (0xF638..0xF65D)
          -> VEHC CSC/BCSH + Colorbar (0xFC80..0xFCBA)
          -> [YUY2 / NV12 / RGB24] or [8-Slice MJPEG (0xFE00..0xFE67)]
          -> USB Video Streamer (0xF720..0xF72E)
```

## Input Staging and Color Space Contract

The input staging block adapts incoming HDMI pixel encoding, deep color depth, pixel repetition, and YCbCr 4:2:0 packing to the format expected by the pre-SDRAM scaler.

### Deep Color Scaling

For scaler and SDRAM bandwidth math, `in_timing.pixclk` is scaled by `8 / bpc` (`4/5` at 10 bpc, `2/3` at 12 bpc, `1/2` at 16 bpc). `locked_tmds` stays at the raw TMDS clock rate so HDMI ACR audio recovery remains accurate.

### Non-S (V2) Input Staging (`0xF030..0xF03A`, `0xF007`)

On V2 chips, input staging selects the pixel mux, UHD/4:2:0 pre-decimator, crop window, input CSC, and pixel repetition factor.

| Register | Name | Bits / Purpose |
|---|---|---|
| `0xF007` | `REG_CAPTURE_CTL` | `[6:4]` pixel mux: `0x00` normal, `0x20` line x2 (4:2:0 or `1920x2160`), `0x70` UHD |
| `0xF030` | `REG_IN_FORMAT_A` | `[0]` UHD/4:2:0 pre-decimator, `[1]` 4:2:2, `[4]` normal enable (`0x10`), `[5]` 4:2:0 |
| `0xF031` | `REG_IN_WIN_CTRL` | `[0]` enable, `[7]` custom H-crop window (`0xF032..0xF037`) |
| `0xF038` | `REG_IN_COLOUR_CTRL` | `[1]` non-RGB (`0x02`), `[5]` doubled 1920-pixel line (`0x20`) |
| `0xF039` | `REG_IN_FORMAT_B` | `[7,5,2]` (`0xA4`) BT.709 enable, `[4]` (`0x10`) Full->Limited, `[1:0]` `0` RGB / `1` 4:4:4 / `2` 4:2:2 / `3` bypass |
| `0xF03A` | `REG_IN_PIXEL_REP` | `[7:4]` AVI InfoFrame pixel repetition `clk_rpt` |

#### Fixed 2:1 UHD Pre-Decimator and Pixel Repetition

V2 lacks SDRAM bandwidth for raw 4K capture, so UHD and YCbCr 4:2:0 streams pass through a fixed 2:1 pre-decimator before Stage A.

- **UHD / 4:2:0 pre-decimation**: On `vactive == 2160` or YCbCr 4:2:0, firmware sets `in_predec_4k = 1`, shifts `pixclk >>= 2` and H/V timings `>>= 1`, and forces `+H/+V` polarity.
- **Custom crop window**: If active width deviates by more than `10` px from `3840` or `hoffset` by more than `3` px from `384`, `0xF031[7]` loads a custom crop box into `0xF032..0xF037`.
- **Pixel repetition**: `0xF03A[7:4]` does not decimate pixels before Stage A (`REG_SCALER_IN_W` `0xF604`). Keep `0xF604` at full TMDS link width (for example, `1440` for 2x-repeated `720x480i/576i`) and divide only the logical display width by `clk_rpt + 1` during aspect calculation.

> Note: Always clear `0xF031[7]` outside 4K pre-decimation to prevent stale cropping.

#### RGB Quantization (`0xF039` / `0xF135`) and Output Color Contract

Open firmware controls full-to-limited RGB quantization via `rgb_limit` (`MSCF` key `21`) on both V2 (`0xF039[4]`, vs stock V2 writing `0xA4` unconditionally) and V3 (`0xF135[0]`, scaling `0..255` to `16..234` BT.709 Limited on YUV/RGB paths except YUY2 raw bypass `0x0A`):

| `rgb_limit` | Key `21` | V2 `0xF039` / V3 `0xF135` Behavior on RGB Input |
|---|---|---|
| `auto` (default) | `0` | Enables compression (`0xB4` on V2, `0x09` on V3) for Full RGB (`avi_q == 2`), DVI (`hdmi_flag == 0`), or IT/VGA default (`avi_q == 0` with `vic <= 1`). Leaves compression off (`0xA4` / `0x08`) for Limited RGB (`avi_q == 1`, or `avi_q == 0` with CEA `vic >= 2`) |
| `off` | `1` | Keeps compression clear (`0xA4` on V2, `0x08` on V3) for full-range YUV capture |
| `on` | `2` | Forces compression enabled (`0xB4` on V2, `0x09` on V3) on all RGB inputs |

> Note: On V3 live silicon (`MS2131S`), `0xF135[3]` (`0x08`) enables CSC, `0xF135[0]` (`0x09`) applies clean Full-to-Limited CSC (`Y_out = 0.8568 * Y_in + 15.34`, `16..234` Y and `224/255` centered U/V scaling), and `0xF135[4]` (`0x18`) applies Limited-to-Full expansion (`Y_out = 1.1569 * Y_in - 17.37`, clipped at `0`/`255`).

### S-Series (V3) Input Staging (`0xF130..0xF136`)

V3 replaces the V2 staging registers with a compact 7-byte block supporting YUY2, NV12, and bit-exact RGB24 bypass paths.

| Register | Name | Purpose |
|---|---|---|
| `0xF130` | `REG_S_IN_FMT` | `0x10 \| code`: `0` RGB, `1` 4:4:4, `2` 4:2:2 (`0x12` YUY2 transparent bypass), `3` 4:2:0 |
| `0xF131` | `REG_S_IN_WIN` | `[3]` (`0x08`) enable, `[5]` (`0x20`) 4:2:0 flag (must clear on non-4:2:0) |
| `0xF135` | `REG_S_IN_CSC` | `0x08` full-range CSC, `0x09` (`[0]` set) Full-to-Limited CSC, `0x18` (`[4]` set) Limited-to-Full CSC, `0x0A` (`[1]` set) YUY2 raw bypass |
| `0xF136` | `REG_S_IN_OUT` | `0x00` YUY2 / NV12 / MJPEG, `0x08` RGB24, `0x0C` bit-exact RGB24 bypass |

**V3 YCbCr 4:2:0 input setup:**

1. **Enable 4:2:0 staging**: Set `0xF131[5] = 1`.
2. **Load SPLL5 preset**: Enable `PLL5` clock gate (`REG_CLK_GATE |= 0x20`, `0xF00E[5]`) and write the 31-byte `spll5_preset` into `0xD240..0xD25E` (`pll_s_fixed_5()`).
3. **Configure capture clocks**: Set `REG_PIXCLK_DIV |= 0x04` and `REG_CAPTURE_CTL[4] = 1`.
4. **Double horizontal timing**: Double horizontal timing fields whenever `hactive <= 2048`.

> Note: Always clear `0xF131[5]` on non-4:2:0 inputs to avoid a stale half-width latch.

## VEHC Picture Controls and Bypass Policy

The Video Enhancement and Color (VEHC) block sits downstream of OTG at `REG_VEHC_BASE` (`0xF6B0` on V2, `0xFC80` on V3; V3 also exposes a read-only live measured active raster at `0xFCBF..0xFCC2` and a post-VEHC 3x3 + offset CSC matrix at `0xFCC7..0xFCDF` with `0xFCC7[1]` bypass). It provides sharpness peaking, brightness/contrast/saturation/hue (BCSH) adjustments, video mute, and colorbar test patterns.

| Offset | Register | Purpose |
|---|---|---|
| `+0x00` | `REG_SHARPNESS` | `[0]` peaking filter enable (default off) |
| `+0x04` | `REG_PIC_F6B4` (`PK_GAIN_HP`) | Peaking gain when enabled (`0x7A` stock, `0x5A` natural, `0x00` min) |
| `+0x0E` | `REG_LUMA_PROC` | `0x11` bypass, `0x00` brightness/contrast active |
| `+0x0F` | `REG_CHROMA_PROC` | `0x11` bypass, `0x00` hue/saturation active |
| `+0x10..+0x13` | `BRIGHTNESS` / `CONTRAST` / `SATURATION` / `HUE` | `i8` `B` (`0`), `u8` `C` (`128`), `u8` `S` (`128`), `i8` `H` (`0`) |
| `+0x39` | `REG_VIDEO_MUTE` | `[0]` mutes live video (displays hardware test pattern selected by `REG_TST_PAT_SEL`) |
| `+0x3A` | `REG_TST_PAT_SEL` | `[4:0]` 32-slot hardware test pattern selector (`0x00=black0`, `0x01=blue`, `0x02=green`, `0x03=red`, `0x04=white` default, `0x05=grid`, `0x06=hgrad`, `0x07=vgrad`, `0x08=colorbar`, `0x09=hramp`, `0x0A=vramp`, `0x0B=graybars`, `0x0C=rgbw`, `0x0D=stripes`, `0x0E=redramp`, `0x0F=greenramp`, `0x10=blueramp`, `0x11=black`) |

- **Neutral VEHC bypass (`0x11`)**: Active VEHC (`0x00`) attenuates peak chroma by `-1` LSB even at neutral (`B = 0`, `C = 128`, `H = 0`, `S = 128`). Firmware holds `0x11` when all four UVC PU sliders equal `50` and `mjpeg_vehc_mode == 0`, engaging `0x00` as soon as any slider moves off `50`.
- **Capture privacy blanking**: `ms213xtool tx blank` (default `--scope both`) sets `REG_VIDEO_MUTE[0] = 1` and programs `REG_TST_PAT_SEL[4:0]` to the selected hardware pattern (`0x04` solid white by default matching `#FFFFFF` loop-out, auto-synced for `white`/`black`/`blue`/`green`/`red`, or any silicon-verified pattern `0x00..0x11` via `--cap-pattern`), replacing USB capture with zero CPU overhead.
- **Legacy MJPEG boost**: Setting `mjpeg_vehc_mode = 1` (`MSCF` key `4`, UVC XU CS `9`) restores `B = -11`, `C = 148`, `H = 0`, `S = 180`.
- **Sharpness lockout**: `REG_SHARPNESS[0]` is forced off in MJPEG, raw bypass, and V3 transparent RGB24 bypass.

### Raw Bypass Modes (`raw_bypass_mode`, `0..3`)

`raw_bypass_mode` is a 2-bit bitmask (`bit 0 = RAW_BYPASS_VEHC_BIT = 0x01`, `bit 1 = RAW_BYPASS_422_BIT = 0x02`) that progressively disables color processing, chroma interpolation, and SDRAM throttling for bit-exact or instrumentation capture (such as `hsdaoh`). Live `raw_bypass_mode` changes on V3 pause/resume capture (`hdmi_rx_reapply_raw_bypass()`) and run `frame_rate_apply()` across all active formats.

| Value | Bits | Effect |
|---|---|---|
| `0` | None | Normal pipeline (VEHC bypassed when PU sliders are neutral; `rgb_limit=on` blocks auto `0x20` RGB24 bypass and sets `vs_dirty` on live toggle) |
| `1` | `RAW_BYPASS_VEHC_BIT` (`0x01`) | Forces VEHC bypass (`0x11`) and sharpness off. V2 sets `0xF600[7] = 1` and disables bandwidth width-halving. V3 forces transparent RGB24 bypass (even when `rgb_limit=on`) |
| `2` | `RAW_BYPASS_422_BIT` (`0x02`) | No V2 4:2:2 effect without bit `0`. V3 forces transparent RGB24 bypass (even when `rgb_limit=on`) |
| `3` | `0x03` | Full transparent pass-through per target path (see table below) |

**Per-path register configuration when `raw_bypass_mode == 3`:**

| Target Path | Register Programming | Behavior |
|---|---|---|
| V2 raw 4:2:2 (`hsdaoh`) | `0xF030 = 0x02`, `0xF039 = 0x00` | Bypasses CSC, pre-decimator, VEHC, and width throttle |
| V3 YUY2 | `0xF130 = 0x12`, `0xF135 = 0x0A`, `0xF618 = 0x11`, `0xFC80 = 0x00`, `0xFC8E` / `0xFC8F = 0x11` | Transparent YUY2 bypass with chroma interpolation disabled (`0xF618 = 0x11`) |
| V3 RGB24 | `0xF130 = 0x11`, `0xF131 = 0x08`, `0xF136 = 0x0C`, `PATH_MODE = 0x20` | Zero-SDRAM bit-exact RGB24 pass-through |

> Note (V3 automatic RGB24 pass-through): Even with `raw_bypass_mode == 0`, 1:1 progressive HDMI RGB to UVC RGB24 with neutral PU controls, `rgb_limit != 2`, and a matching refresh rate (`s_vf_diff_le(29)` or `low_latency`) automatically enters zero-SDRAM `PATH_MODE = 0x20` and exits on any PU or `rgb_limit=on` change (`vs_dirty = 1`). Setting `raw_bypass_mode != 0` forces transparent RGB24 bypass even when `rgb_limit == 2`, and `raw_bypass_mode == 3` additionally relaxes rate matching so non-60 Hz 1:1 progressive RGB24 sources stay in 1080p `PATH_MODE = 0x20` instead of falling back to SDRAM RGB24 (capped at `1280x720` dual-buffer / `1920x1200` single-buffer).

## Non-S (V2) Scaler, Aspect Ratio, and Bandwidth Budget

V2 pairs a pre-SDRAM downscaler (Stage A) with a post-SDRAM Q12 upscaler (Stage B). SDRAM write bandwidth limits force intermediate horizontal downscaling on high-pixel-clock modes unless raw bypass disables throttling.

### Stage A and Stage B Scaler

Stage A (`0xF601..0xF60F`) downscales `sc_src` to the SDRAM window `sc_win` (`<= 1920x1080`). Stage B (`0xF65B..0xF663`) upscales `sc_win` to `sc_disp` using fixed-point Q12 ratios.

| Stage | Register | Configuration / Formula |
|---|---|---|
| Stage A | `REG_SCALER_HDECIM` (`0xF601[5:2]`) | Horizontal decimation: `0x04` (1x), `0x08` (2x), `0x10` (4x), `0x20` (8x), `0x30` (12x) |
| Stage A | `0xF601[1:0]` | Horizontal half-pixel blur filter. Clear to `0x00` (committed via `0xF600[0]`) whenever `ratio < 1U` to keep 1:1 columns sharp |
| Stage A | `0xF609` | Filter tap selector (`0x03`, `0x00`, `0x24`, `0x44`) indexed by `(src - 1) / win` |
| Stage B | `0xF65B`, `0xF65D` | Q12 upscale ratios `round((win << 12) / disp)`, clamped to `[1, 0x1000]` |

### Hardware Pillarbox, Letterbox, and Native 1:1 (`aspect_mode`, V2)

Aspect-preserving borders activate when `cfg_live.aspect_mode == 1` (`MSCF` key `19`, `MS_CAP_ASPECT_MODE = 0x80`). This setting is also exposed via UVC PU `PU_BACKLIGHT_COMPENSATION_CONTROL` (`CS = 0x01`, `0..2`, enabled on both V2 and V3 non-demo) and UVC XU `CS 7`.

`aspect_mode == 2` (`native`) disables scaling: the inner box is the source's own size (width even-aligned on V2, `4`-aligned for NV12/RGB24 and `2`-aligned for YUY2/MJPEG on V3), placed at the top-left corner of the UVC frame with zero padding, and the rest of the canvas is border black. A source wider or taller than the UVC frame is cut at the frame edge, as in `stretch`. Pixel-repetition sources use the logical width (`hactive / (clk_rpt + 1)`), as in `aspect`.

On V2, `aspect_mode` uses OTG hardware border windows (`0xF668..0xF66B` are RAZ/WI on V3):

| Register | Address | Configuration |
|---|---|---|
| `REG_OTG_WIN2` | `0xF63A..0xF645` | Outer UVC canvas `[hs, hs + hactive, vs, vs + vactive]` |
| `REG_OTG_WIN1`, `REG_OTG_WIN3` | `0xF62E..0xF639`, `0xF646..0xF651` | Centered even-aligned active box `[hs + sc_pad_x, ..., vs + sc_pad_y, ...]` (margins `<= 4` px snap to full frame) |
| `REG_OTG_BORDER_Y/CB/CR/CTRL` | `0xF668..0xF66B` | Programmed to `0x10`, `0x80`, `0x80`, `0x02` (limited black) |
| `REG_SCALE_WIN_W` / `H` | `0xF660` / `0xF662` | Write `sc_disp_w` and `sc_disp_h` (inner box), not `sc_dst_w` / `sc_dst_h`, to avoid a 2-pixel trailing smear |

### V2 SDRAM Bandwidth Budget

Unless `RAW_BYPASS_VEHC_BIT` is set, V2 enforces three SDRAM window limits in order:

1. **2560-wide 3:2 rule**: `2560 x >=1080` at `>= 49` Hz outputting `1920x1080` at `> 50` fps sets `sc_win_w = 1280` (`HSCALE = 0x0AAB`).
2. **170 Mpx/s write-rate cliff**: When `in_predec_4k == 0`, SDRAM writes tear if `(in_pclk * sc_win_w) / sc_src_w > 17000` (170 Mpx/s). For example, `2560x1080@60` (139.2 Mpx/s) and `3440x1440@50` (148.1 Mpx/s) keep `sc_win_w = 1920`, while `3440x1440@60` drops `sc_win_w` to `1280` (119.0 Mpx/s).
3. **Read+write budget**: If `sc_win_w * sc_win_h * (in_fps + out_fps) > 248,832,000` (1080p x 120 total fps), `sc_win_w` is halved and rounded down to even for 4:2:2 chroma pairing.

## S-Series (V3) Scaler, SDRAM Windows, and Dual-Pixel NV12

V3 replaces the Q12 upscaler with a direct-size Stage 2 scaler and routes pixels across three SDRAM window blocks selected by `XRAM_PATH_MODE` (`0x1F00`). High-bandwidth NV12 and 4K modes use dual-pixel clocks to stay within internal pipeline limits.

### Stage 1 and Stage 2 Scaler

Stage 1 (`0xF604..0xF618`) downscales `sc1_in_w x sc_src_h` to the SDRAM active region `sc_win_w x sc_win_h` (mirrored to `REG_S_CAP_OUT_W` `0xF11C`). Without aspect padding, `sc2_in_w = sc_win_w` and `sc2_in_h = sc_win_h`.

Stage 2 (`0xF622..0xF637`) leaves Q12 ratio registers `0xF62E` / `0xF630` unused and runs in direct-size mode on `sc2_in_w x sc2_in_h -> sc2_out_w x sc_dst_h`. In `0xF632` and `0xF633`, set bit `7` = `1` for direct-size mode and bit `1` = `1` when `sc2_in == out` (`0x82` for 1:1, `0x80` for upscale).

| Output Format | `REG_S_SC1_FMT` (`0xF618[2:0]`) | Packing `0xF636` / `0xF637` | Notes |
|---|---|---|---|
| RGB24 / direct MJPEG | `0` | `0A` / `04` (RGB24), `12` / `01` (MJPEG) | Dual-buffer RGB24 (`PATH_MODE = 0x01`) caps `sc_canv <= 1280x720`; single-buffer RGB24 (`0x02`) caps `<= 1920x1200` (`<= 32768` 64px blocks) |
| YUY2 / scaled MJPEG | `1` | `12` / `01` | Set `0xF618[4]` (`0x10`) to disable chroma interpolation (`0x11` in YUY2 bypass). Single-buffer YUY2 (`0x02`) supports up to `2560x1440` |
| NV12 | `3` | `42` / `00` | Dual-plane Y (`0xF580`) + UV (`0xFE80`), caps `sc_canv <= 1920x1440` (`1360` max height when `aspect_mode` padded) |

### V3 Hardware `aspect_mode` via SDRAM Read-Offset Wrap and Fill DMA

On V3 (`scaler_v3.c`, `MS_ASPECT_CAPABLE = !MS_DEMO_HOOKS`), `aspect_mode` (`1` aspect, `2` native 1:1) renders black borders inside SDRAM rather than modifying OTG `WIN1`/`WIN2`:

- **Inactive conditions (`sc_aspect_pad == 0`, `0xF59C..0xF59F` and `0xFE9C..0xFE9F` zeroed)**: `aspect_mode == 0` (`stretch`), `signal_present == 0`, `raw_bypass_mode != 0`, `overlay_active() != 0`, or high-fps MJPEG (`sc_fps > 60` or `(sc_dst_h > 1440 && sc_fps > 30)`), which stays stretch-only.
- **Logical box and alignment**: Uses `sc_ar_w = sc_src_w / (rx_info.clk_rpt + 1)` and full frame height `sc_src_frame_h` (before interlaced field halving), plus `sc_half_out` halving on `sc2_out_w`. Horizontal alignment `sc_align_x` is `4` for NV12 and RGB24, `2` for YUY2 and MJPEG (`pad_y` is even). `aspect_mode == 1` centers `(sc_disp_w, sc_disp_h)` in `sc2_out_w x sc_dst_h`; `aspect_mode == 2` (`native 1:1`) aligns `(min(ar_w, out_w), min(src_frame_h, dst_h))` at `(pad_x = 0, pad_y = 0)` with Stage-2 canvas `(sc2_in_w, sc2_in_h) = (sc_canv_w, sc_canv_h)`.
- **Path and stride rules when `sc_aspect_pad != 0`**:
  - **MJPEG (`<= 1440p60` / `<= 4K30`)**: Forces `0xF580` single-buffer `PATH_MODE = 0x02`.
  - **RGB24**: `aspect_mode == 2` with exact 1:1 match (`sc_aspect_pad == 0`) stays eligible for zero-SDRAM `PATH_MODE = 0x20`; padded/boxed RGB24 forces single-buffer `PATH_MODE = 0x02` with `sc_stride = max((((sc2_in_w >> 1) * 3) + 1) >> 1, 1024)`.
  - **YUY2**: Forces single-buffer `PATH_MODE = 0x02` with `sc_stride = max(sc2_in_w >> 1, 1024)`.
  - **NV12**: Forces single-buffer (`nv12_dual = 0`, `0xF5BF = 0x00`), `sc_stride = 1024`, caps `sc_canv_h <= 1360`, places `WIN1_START_UV` (`0xFE91`) above Y active + padding gap (`y1 = sc_y_rows + 1 + (sc_pad_xw != 0 ? 1 : 0)`, `uv_base = (y1 + (sc_pad_sy >> 1)) << 10`), and explicitly overrides `WIN1_END` on Window 0 (`0xF584 = (y1 << 10) - sc_pad_xw - 1`) and Window 3 (`0xFE84 = ((y1 + uv_rows) << 10) - 1`).
- **21-bit read-offset wrap (`0xF59C..0xF59F`, `0xFE9C..0xFE9F`)**: Converts `sc_pad_sx` to 32-bit words `sc_pad_xw` (`sc_pad_sx >> 2` for NV12, `(sc_pad_sx >> 2) * 3` for RGB24, `sc_pad_sx >> 1` for YUY2/MJPEG) and `off = sc_pad_sy * sc_stride + sc_pad_xw`. When `off > 0`, `target = 0x200000 - off`, programming `REG_RX_RD_ROW_OFS` (`0xF59C`) `= target / sc_stride` (`0..2047`) and `REG_RX_RD_WORD_OFS` (`0xF59E`) `= target % sc_stride` (`0..4095`). NV12 UV (`0xFE9C`/`0xFE9E`, `S = 1024`) uses `off_uv = (sc_pad_sy >> 1) * 1024 + sc_pad_xw`.
- **Border black Fill DMA (`0xF120..0xF12A`)**: When capture is paused and SDRAM clocks are active (`s_aspect_fill_ready()`), fills YUY2/MJPEG (`0x80108010`) or RGB24 (`0x10101010` if `rgb_limit == 2`, else `0x00000000`) across `[0x000000 .. sc2_in_h * sc_stride - 1]` plus wrap tail `[0x200000 - off .. 0x1FFFFF]`. For NV12, fills Y (`0x10101010`) across `[0x000000 .. (sc2_in_h - sc_pad_sy) * 1024 - 1]` plus wrap tail `[0x200000 - off_y .. 0x1FFFFF]` (never overwriting `uv_base`), and fills UV (`0x80808080`) across `[sw_e1_ov .. sw_e1_ov + uv_rows * 1024 + sc_pad_xw - 1]` where `sw_e1_ov = (y1 << 10) - sc_pad_xw`.

### `XRAM_PATH_MODE` (`0x1F00`) and SDRAM Windows

`XRAM_PATH_MODE` (`0x1F00`) selects which of the three SDRAM window blocks (`0xF580`, `0xF860`, `0xFE80`) are active. Clear offsets `+0x01` and `+0x0B` on every inactive block.

| `PATH_MODE` (`0x1F00`) | Active Block(s) | Buffer Layout (32-bit SDRAM words) | Use Case |
|---|---|---|---|
| `0x01` | `0xF580` | 2 x 1M (`0x000000..0x0FFFFF`, `0x100000..0x1FFFFF`) | No-signal, OSD/HUD (non-NV12), or `in_vf + 90 < out_vf` double buffer |
| `0x02` | `0xF580` | 1 x dynamic (`0x000000..end`) | Single buffer (YUY2, scaled RGB24, scaler MJPEG `<= 1080p60`, and V3 `aspect_mode` padded YUY2/RGB24/MJPEG) |
| `0x10` | `0xF580` + `0xFE80` | Y: `0x000000..0x09FFFF` / `0x100000..0x19FFFF`, UV: `0x0A0000..0x0FFFFF` / `0x1A0000..0x1FFFFF` | NV12 capture and NV12 OSD/HUD |
| `0x24` / `0x44` | `0xF860` | 2 x 1M + tick (`0xF14F = 0x00`) | High-fps MJPEG (1080p120/240, 1440p144) when `in_vf + 90 < out_vf` |
| `0x28` / `0x48` | `0xF860` | 1 x 2M ring (`0x000000..0x1FFFFF`) + tick (`0xF14F = 0x03`) | Direct 4K MJPEG (`0x28`) or scaled/DCI 4K MJPEG (`0x48`) |
| `0x20` | None | All 3 windows disabled (`0xF06C[0] = 1`) | 1:1 progressive RGB24 pass-through |

For MJPEG ring modes (`PATH_MODE & 0x0C`), the 150 MHz frame-tick pacer (`0xF141..0xF151`) uses:

```text
frame_ticks  = (1000000 / fps) * 150
active_ticks = frame_ticks - 62500   # 0xF424
```

When `PATH_MODE & 0x40` is set, OTG genlocks to HDMI input while the tick block paces USB, and direct MJPEG aligns `out_timing.vtotal` and line delay (`0xF664`).

### Dual-Pixel Mode and NV12 Geometry

Dual-pixel switching halves internal clock rates on high-bandwidth modes by pairing `0xF007[6:5]` with `0xF06C[2:1]`.

| Mode Flag | Register Bits | Trigger Condition | Effect |
|---|---|---|---|
| `sc_half_out = 1` | `0xF007[6] = 1`, `0xF06C[2] = 0` | NV12 (`sc_dst_w > 1920`, or `1920` at `> 60` fps) and DCI 4K MJPEG (`sc_dst_w >= 4096`) | Halves `sc2_out_w`, `OTG_HTOTAL`, and `OTG_WIN.he - hs`. Keeps `hoffset`, `hsyncwidth`, and PLL3 `htotal` unhalved (hardware divides PLL3 by `2`) |
| `sc_half_in = 1` | `0xF007[5] = 1`, `0xF06C[1] = 0` | Pixel clock `>= 298` MHz (or `>= 290` MHz for 4:2:0), unless 1:1 non-NV12 at matching refresh | Halves `sc1_in_w` |

SDRAM line strides (in 32-bit words) depend on pixel packing:

| Format | Packing per 32-bit Word | Stride Formula | Alignment |
|---|---|---|---|
| NV12 | 4 Y pixels or 2 UV pairs | `sc_win_w / 4` | `sc_win_w` multiple of `4` |
| YUY2 | 2 pixels | `sc_win_w / 2` | Even width |
| RGB24 | Packed 24-bit | `((sc_win_w / 2) * 3 + 1) / 2` | - |

In OTG, NV12 chroma rows append below luma:

```text
otg_vt = out_timing.vtotal + (out_timing.vactive >> 1)
ve     = out_timing.voffset + ((out_timing.vactive * 3) >> 1) + 7
```

> Note (NV12 single-buffer fallback): Dual-buffer NV12 (`0xF5BF = 0x07`, enables `0x2B` / `0xA0`) deadlocks OTG when live HDMI flips stop. Firmware switches to single-buffer NV12 (`0xF5BF = 0x00`, `0x23` / `0x80`) whenever `signal_present == 0`, `osd_logo_active != 0`, `sc_aspect_pad != 0`, or V3 `low_latency` genlock is active.

## FRC, Deinterlacer, Output Clocking, and Telemetry

The SDRAM controller performs frame-rate conversion (FRC) and hardware deinterlacing while the output PLL synthesizes the target UVC frame rate. A stall watchdog and VSYNC telemetry counter monitor pipeline health in real time.

### FRC and Deinterlacer

**FRC drop/repeat (`+0x0E[5,1] = 0x22`, `+0x02[7] = 0x80`):** setting these bits drops excess frames, clearing them repeats frames.

| Architecture / `PATH_MODE` | Drop/Repeat Policy |
|---|---|
| V2 (all modes) | Set when `in_vf > out_vf`, clear otherwise |
| V3 `0x02` (single buffer) | Set |
| V3 `& 0x0C` (MJPEG ring) or `& 0x10` (NV12) | Clear |
| V3 `0x01` (double buffer) | Set when `in_vf > out_vf`, clear otherwise |

**Deinterlacer toggle (`MSCF` key `20`, UVC XU CS `8`):** interlaced inputs have `(polarity & 1) == 0` (`sc_src_h >>= 1`, `in_vfreq_x100` halved). Setting `deinterlace == 1` (bypass) leaves all deinterlacer enable bits cleared.

| Architecture | Bits Enabled When `deinterlace == 0` (Auto) |
|---|---|
| V2 | `0xF582[6]` + `0xF5A4[2]` (Win 3 at `0x180000..0x1FFFFF`) |
| V3 | `0xF582[6]` / `0xF862[6]` + `0xFE82[6]` |

Live register probes of `0xF580..0xF5BF`, `0xF860..0xF89F`, and `0xFE80..0xFEBF` on `MS2131` and `MS2131S` found no separate hardware Bob/Weave field-selection mode bits beyond the `+0x02[6]` deinterlace enable, so `deinterlace` exposes `0` (`auto`) and `1` (`bypass`) only.

### Output Clocking

| Architecture | Output PLL & Divider Programming | Constraints |
|---|---|---|
| V2 | Normal: pick `div` in `3..240` with `out_timing.htotal = (480000000 / div) / (stream_fps * vtotal) >= min_ht`. Phase A (`<= 1920x1080`, `low_latency == 1`, `1:1`/`2:1` lock): hold `htotal`, set `div = 3` (`160 MHz` readout, `PLL2 = 210 MHz`), and solve `vtotal = 480000000 / (div * stream_fps * htotal)` clamped `[vactive + 24, 4095]`. Phase B (`2560x1440@30`): `div = 4` (`120 MHz` readout, `PLL2 = 210 MHz`). Program FracPLL (`0xD140`) to `96000 / div` (10 kHz) and `REG_PIXCLK_DIV` (`0xF006`) `= div - 1` | FracPLL range `48..340` MHz |
| V3 | Program PLL3 (`0xD1C0`) to `clk_10k = (htotal * otg_vt * pll_fps) / 10000` | Range `4..600` MHz (floor `40` MHz for MJPEG). Set `REG_SYS_F008[2]` when MJPEG `>= 300` MHz (or direct 4:2:0 `>= 200` MHz). `3840x2160` YUY2 caps at `25` fps for USB 3.0 bulk headroom |

### Low-Latency Genlock (`low_latency`, `MSCF` Key `22`), Freeze Frame, Watchdog, and Telemetry

Five runtime mechanisms keep capture synchronized, freeze SDRAM frames on demand, detect OTG stalls, track output FPS, and cleanly tear down streams:

- **V2 single-buffer genlock (`frc_single_buf == 1`)**: Engages on `>1080p` modes (`video_is_hi_res()`) or when `low_latency == 1` (`v2_ll_rate_match()`) on progressive locked sources matching `1:1` (`|in_vf - out_vf| <= 150`) or `2:1` integer decimation (`in_vf >= 1.5 * out_vf` and `|in_vf - 2 * out_vf| <= 150`). Non-integer mismatches, interlaced sources, and no-signal keep double buffering (`frc_single_buf = 0`). When `frc_single_buf == 1 && cfg_live.low_latency == 1`, `frame_rate_mode()` clears `0xF58E[1]` (`0xF58E = (0xF58E | 0x20) & ~0x02`, `0xF582 |= 0x80`). `video_frc_win_apply()` precomputes `gl_to_lines_q8 = (10 * pixel_clk_rate) / htotal` and `gl_out_rd = (vactive << 8) / gl_to_lines_q8`. Input VSYNC (`RX_IRQ_PKT_STS[18]` with `RX_TIM_VCNT` `0xE160` fallback) latches `T1_BC..BF` into `gl_x_tin` (`gl_t1_read_in()`), while `int1_isr()` latches `T1_BC..BF` into `int1_t1_out` and bumps `int1_vsync_seq` so `gl_t1_phase_err()` wraps across 1 s Timer 1 reloads (`0xFE91C9FF` at 24 MHz) and modulates `REG_OTG_VTOTAL` (`0xF624`) via `REG_OTG_STROBE` (`0xF620[0]`) up to `4095` lines.
- **V3 low-latency genlock (`low_latency == 1`)**: On progressive locked sources matching `1:1` (`|in_vf - out_vf| <= 150`) or `2:1` integer decimation (`in_vf >= 1.5 * out_vf` and `|in_vf - 2 * out_vf| <= 150`): `RGB24` relaxes its `1:1` zero-SDRAM `PATH_MODE = 0x20` gate from `0.30` Hz to `1.50` Hz, `YUY2` and scaled `MJPEG` pick single-buffer line-chase `PATH_MODE = 0x02` (`in_vf + 150 >= out_vf`), and `NV12` forces single-buffer mode (`nv12_dual = 0`, `0xF5BF = 0x00`). `video_housekeeping_poll()` shares `gl_poll_rx_edge()` and `gl_t1_phase_err()` with V2 using ISR-latched `T1_BC..BF` timestamps (`0xFE91C9FF` at 24 MHz / `0xFD2393FF` at 48 MHz) to modulate `REG_S_OTG_VTOTAL` (`0xF63A`) directly without rewriting `REG_S_OTG_VBLANK` (`0xF65C`), keeping `s_gl_p = p` unscaled and doubling `p` inside `s_gl_to_lines(...)` on `2:1` decimation.
- **Hardware capture freeze (`freeze_frame`, UVC XU CS `14`)**: Freezes live SDRAM capture writes (`0xF582[3] = 1` on V2/V3, plus `0xFE82[3] = 1` on V3 NV12 UV plane and `0xF862[3] = 1` on V3 ring MJPEG `PATH_MODE & 0x0C`) so UVC continuously outputs the last captured frame without stalling the stream. Because zero-SDRAM RGB24 (`PATH_MODE = 0x20`) bypasses SDRAM completely, `freeze_frame` has no framebuffer to hold in that mode.
- **OTG stall watchdog**: Outside active genlock (`frc_single_buf == 0` on V2; in `video_housekeeping_poll()` unconditionally on V3 while gated off for `PATH_MODE == 0x20`), if `REG_OTG_STROBE[0]` stays `1` and `REG_CAP_ACT_F041 == 0`, capture restarts the video path.
- **VSYNC telemetry**: `INT1` increments LE32 `0x1F3C..0x1F3F`, `int1_vsync_seq`, `int1_t1_out`, and `int1_tick_count`. Every 1 s, Timer 1 (`T1_BC..BF`) latches `int1_tick_count` to `0x1F3B` and clears it.
- **Stream stop teardown**: Disables MJPEG and sets `0xF050[0]`. Clears stream enable bits (`0xF04C[1:0]` on V2, `0xF04C[2:0]` on V3) while preserving USB reset bits (`0xF00B[1:0]` on V2, `0xF00B[2:0]` on V3).

## Hardware MJPEG Encoder

The hardware JPEG encoder resides at `0xF800` (V2, 1-slice) or `0xFE00` (V3, 8-slice). Register endianness is mixed:

- **BE16**: `FRAME_HEIGHT` (`+0x04`), `128PX_LAST` (`+0x0A`), and `FRAME_WIDTH` (`+0x0C`).
- **LE16**: `ENC_WIDTH` (`+0x21`) and `ENC_HEIGHT` (`+0x23`).

| Feature | Non-S (V2, `0xF800`) | S-Series (V3, `0xFE00`) |
|---|---|---|
| Slices | 1 (`CFG_A = 01 E2`, `CFG_B = 00 01 00 00`) | 8 (`CTRL[7:6] = 00`, `CFG_A = 01 E6`, `CFG_B = 00 00 00 00`) |
| Slice banks | Bank 0 (`0xF804..0xF80B`) | Bank 0 (`0xFE04..0xFE0B`) + Banks 1..7 (`0xFE30..0xFE67`, 8 B each) |
| MCU geometry | 4:2:2 16x8, `(w * h / 128) - 1` | `cols = w / 16`, `rows = h / 8`, `cols` split across 8 slices (`+1` for first `cols % 8`) |
| Live byte count | `0xF828..0xF82A` (LE24, `0xF82B` status) | `0xFE28..0xFE2A` (LE24, clock-gated when stopped) |
| Q-table upload | Zigzag 128 B: `luma[64], 0x01, chroma[0..62]` | MS2131S: Zigzag 128 B (`MS_MJPEG_QTAB_ZIGZAG=1`), MS2130S: Raster 64+64 (`=0`, no `0x01`) |

### Encoder Setup Sequence

Run the following steps with interrupts disabled (`EA = 0`):

1. **Reset Q-table RAM**: Pulse `+0x20` through `0x02` -> 8 NOPs -> `0x00` -> `0x01`.
2. **Disarm head**: Clear `+0x00..+0x03 = 0x00`.
3. **Program geometry and constants**: Write slice geometry, `CFG_B`, `BLK0 = 21 10 00 00`, `BLK1/2 = 11 07 00 00`, and `CFG_C = 00 01`.
4. **Reload Q-tables unconditionally**: Set `+0x26 = 0` and stream all 128 Q-table bytes to `+0x27` (optimized fast loop without prolonged `EA = 0` lockout).
5. **Set dimensions and arm**: Write LE16 `ENC_WIDTH` and `ENC_HEIGHT` (`+0x21..+0x24`), then arm head (`00 00 00 01`).

Four ITU-T T.81 Annex K quality rows are compiled into `mjpeg_qtab`: zigzag `Q75 / Q55 / Q35 / Q25`, and MS2130S raster `Q90 / Q80 / Q65 / Q50` (chroma `Q80 / Q80 / Q65 / Q50`). `mjpeg_q_default` (`MSCF` key `3`) selects `0` (auto) or `1..4` to pin a fixed row.

> Note (MJPEG 4:2:2 silicon limit): Changing `REG_MJPEG_BLK0` (`0xF812` / `0xFE12`) alters SOF0 header bytes only. The hardware DCT engine remains fixed 4:2:2 and cannot encode 4:4:4 JPEG.

> Note (16:9 UVC frame alignment): V2 and V3 descriptors include `640x360` (`640 % 16 == 0`, `360 % 8 == 0`). `960x540` is intentionally omitted because `540 % 8 == 4` violates 8-row MJPEG MCU alignment and exceeds descriptor headroom.

## Precision Image-Quality Verification (`web/test-pattern.html` and `tools/iq_verify.py`)

`libre213x` includes a zero-dependency image-quality and runtime verification pair to catch hidden downscaling, edge cropping, full/limited black crush or white clip, BT.601/BT.709 matrix drift, edge-ringing halos, chroma subsampling loss, frame drops/tearing, bit-exact `hsdaoh` PRNG errors, and A/V sync offset:

- **`web/test-pattern.html`**: Fullscreen browser pattern generator emitting 19 quantization steps, 10 color patches, 1 px H/V resolution and R/G chroma gratings, a 16-bit frame barcode + 60-step sweep bar, optional 24-bit xorshift32 PRNG (`0x21315344`), and a 1-frame flash + 1 kHz audio burst for A/V sync.
- **`tools/iq_verify.py`**: Pure Python 3 stdlib analyzer that captures or inspects frames/WAVs and optionally cross-checks live chip registers via `ms213xtool`.

## S-Series No-Signal OSD, HUD, and SDRAM Fill DMA

On S-series chips, `-Dosd=true` (V3b) draws SMPTE RP 219-1:2002 colorbars and a centered `260x77` 4 bpp grayscale splash loaded from SPI NOR slot `0` (`0x01A000..0x01C719`, `10,010` B, unchecksummed) after `4` no-signal ticks when `nosig_mode == 0`. `-Dnosig=hud` (mutually exclusive with `-Dosd`, S-series only) renders a diagnostic status HUD over the same SDRAM fill and paged-window engine. Live SDRAM test patterns and custom OSD uploads (`0xA0 0x09`/`0x0A`) share this engine.

### SDRAM Solid-Fill DMA (`0xF120..0xF12A`)

The fill DMA engine writes a repeating 32-bit word pattern into SDRAM to clear or paint solid regions rapidly.

| Register | Width | Purpose |
|---|---|---|
| `0xF120` | 8-bit | Write `0x03` to start, poll bit `1` (`<= 250` x `spin2(1)`), write `0x00` |
| `0xF121..0xF123` | LE24 | 32-bit word count (`0` rejected) |
| `0xF124..0xF126` | LE24 | Destination base (32-bit SDRAM word address) |
| `0xF127..0xF12A` | LE32 | Fill pattern (`[Y0,U,Y1,V]` YUY2, `[Y0..Y3]` or `[U,V,U,V]` NV12) |

**OSD background clear parameters:**

| Output Mode | Base Address | Word Count | Fill Pattern | Notes |
|---|---|---|---|---|
| YUY2 / MJPEG / RGB24 | `0x000000` | `0x100000` | `0x80008000` | RGB24 converts YUY2 in Stage 2 |
| NV12 (Y plane) | `0x000000` | `0x0A0000` | `0` | Clears luma |
| NV12 (UV plane) | `0x0A0000` | `0x040000` | `0x80808080` | Neutral chroma |

### Paged SDRAM Window (`0xF057`/`0xF058`) and Blit Constraints

CPU blits write directly into SDRAM through the paged window (`0xF057` / `0xF058`). Three hardware rules govern every blit.

#### Zero-XRAM Silicon Law

> Note: While `REG_WIN_PAGE_HI[7] == 1` (`0xF058[7] == 1`), no XRAM access may occur.

1. **Stage operands in `__data`**: Load `page_lo`, `page_hi`, destination pointer, and all 4 data bytes into `__data` registers.
2. **Disable interrupts**: Set `EA = 0`.
3. **Open window**: Write `0xF057` and `0xF058`.
4. **Write SDRAM**: Store `dst[0..3]`.
5. **Close and restore**: Clear `0xF058 = 0x00` and restore `EA`.

#### SPI Cursor Preservation

Splash logo rows (`77` rows, `130` B/row, high nibble = left pixel, LUT `(((n << 4) | n) * 0xF3) / 0xFF`) stream from SPI flash in `16` B chunks. Firmware masks `EX0` and saves/restores `spi_ahi` and `spi_alo` around `spi_read()` so Timer 0/1 stay live and HID SPI cursors are never clobbered. Under `sc_half_out = 1` below 2160p, rows are 2:1 decimated in place.

#### PLL3 Clock Cap and Quiesce Sequence

Non-NV12 OSD (`PATH_MODE = 0x01`) caps PLL3 at `200` MHz (`OSD_PIXCLK_CAP_10K = 20000`, keeping `0xF008[2] = 0`). CPU paged writes corrupt SDRAM if PLL3 is `>= 300` MHz, `0xF008[2] == 1`, or live SDRAM writes are running.

Before blitting, firmware executes this quiesce sequence:

1. **Park datapath**: Stop capture, Stage 2, and MJPEG.
2. **Clear high-speed flags**: Clear `0xF008[2]` and `0xF510[3]`.
3. **Drop PLL3 if needed**: Lower PLL3 to `160` MHz whenever the target clock is `>= 300` MHz.
4. **Freeze live SDRAM writes**: Set `0xF582[3]` / `0xFE82[3]`.
5. **Blit and restore**: Run the paged writes, then restore PLL3 and unmute.

## Source Files

| File | Scope |
|---|---|
| `firmware/src/video_common.c` | Deep color scaling, VEHC bypass policy, shared video helpers |
| `firmware/src/video_v2.c` | V2 input staging, OTG watchdog, 1440p single-buffer genlock |
| `firmware/src/video_v3.c` | V3 input staging, SDRAM path modes, PLL3 clocking, NV12 |
| `firmware/src/scaler_v2.c` | V2 Stage A/B scalers, hardware aspect borders, 170 Mpx/s budget |
| `firmware/src/scaler_v3.c` | V3 Stage 1/2 scalers, dual-pixel switches, MJPEG pacer |
| `firmware/src/mjpeg.c` | V2 1-slice and V3 8-slice MJPEG encoder and Q-tables |
| `firmware/src/osd.c` | S-series SMPTE bars, flash splash blit, SDRAM fill DMA |
| `firmware/src/hud.c` | S-series no-signal diagnostic HUD renderer |
| `firmware/src/irq.c` | `INT1` VSYNC counter and 1 s Timer 1 FPS latch |
| `host/src/proto/video.rs` | Host video telemetry and control protocol |
