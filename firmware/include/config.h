/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef CONFIG_H
#define CONFIG_H

#ifndef MS_IS_S_SERIES
#define MS_IS_S_SERIES          0
#endif

/* 1 = SDCC --model-huge banked build, 0 = flat --model-large build. */
#ifndef MS_BANKED
#define MS_BANKED               MS_IS_S_SERIES
#endif

/* Annotate HOME functions so --model-huge emits plain LCALL/RET without banking. */
#if MS_BANKED
#define MS_NONBANKED            __nonbanked
#define MS_SAMEBANK             __nonbanked
#else
#define MS_NONBANKED
#define MS_SAMEBANK
#endif

/* 1 = HDMI TX loop-out + live DDC hotplug EDID filter (MS2131 / MS2131S), 0 = RX only. */
#ifndef MS_HAS_HDMI_TX
#define MS_HAS_HDMI_TX          1
#endif

/* 8051 core clock in MHz (24 for MS2130/MS2131/MS2130S, 48 for MS2131S). */
#ifndef MS_CPU_MHZ
#if MS_IS_S_SERIES && MS_HAS_HDMI_TX
#define MS_CPU_MHZ              48U
#else
#define MS_CPU_MHZ              24U
#endif
#endif

/* S-series MJPEG Q-table upload layout: 1 = zigzag (MS2131S), 0 = raster 64+64 (MS2130S). */
#ifndef MS_MJPEG_QTAB_ZIGZAG
#if MS_IS_S_SERIES && !MS_HAS_HDMI_TX
#define MS_MJPEG_QTAB_ZIGZAG    0
#else
#define MS_MJPEG_QTAB_ZIGZAG    1
#endif
#endif

/* Default normal-mode USB PID (0x2130/0x2131 flat, 0x2132/0x2133 S-series). */
#ifndef MS_DEFAULT_PID
#if MS_IS_S_SERIES
#if MS_HAS_HDMI_TX
#define MS_DEFAULT_PID          0x2133U
#else
#define MS_DEFAULT_PID          0x2132U
#endif
#else
#if MS_HAS_HDMI_TX
#define MS_DEFAULT_PID          0x2131U
#else
#define MS_DEFAULT_PID          0x2130U
#endif
#endif
#endif

/* Bit-banged I2C external audio codec (CJC8988/WM8988 on MS2131 and MS2131S). */
#ifndef MS_HAS_EXT_CODEC
#if MS_HAS_HDMI_TX
#define MS_HAS_EXT_CODEC        1
#else
#define MS_HAS_EXT_CODEC        0
#endif
#endif

/* Optional digital audio (SPDIFOUT / I2S Out 0xD090..0xD0AC) hook. */
#ifndef MS_ENABLE_SPDIF_I2S_OUT
#define MS_ENABLE_SPDIF_I2S_OUT MS_HAS_HDMI_TX
#endif

/* Optional UVC 1.0 Extension Unit (bUnitID = 4, 26 B descriptor) for MSCF keys. */
#ifndef MS_ENABLE_UVC_XU
#define MS_ENABLE_UVC_XU        0
#endif

/* JEDEC 0x4B SPI 128-bit UID -> USB iSerial fallback (enabled on all 4 chips). */
#ifndef MS_ENABLE_SPI_UID
#define MS_ENABLE_SPI_UID       1
#endif

/* Optional S-series V3b OSD no-signal splash renderer (requires S-series). */
#ifndef MS_ENABLE_OSD
#define MS_ENABLE_OSD           0
#endif

#if MS_ENABLE_OSD && !MS_IS_S_SERIES
#error "MS_ENABLE_OSD requires S-series target"
#endif

/* Optional S-series V3 real-time no-signal diagnostic HUD (requires S-series). */
#ifndef MS_ENABLE_HUD
#define MS_ENABLE_HUD           0
#endif
#define MS_NOSIG_HUD            MS_ENABLE_HUD

#if MS_ENABLE_HUD && !MS_IS_S_SERIES
#error "MS_ENABLE_HUD requires S-series target"
#endif
#if MS_ENABLE_HUD && MS_ENABLE_OSD
#error "MS_ENABLE_HUD and MS_ENABLE_OSD are mutually exclusive"
#endif

/* Optional S-series 6ch-only UAC Alt 1 (composite UVC+UAC+HID) + 6ch EDID. */
#ifndef MS_UAC_6CH
#define MS_UAC_6CH              0
#endif

/* Optional S-series 48 kHz / 24-bit / 6ch UAC Alt 1 (implies MS_UAC_6CH=1). */
#ifndef MS_UAC_6CH_24BIT
#define MS_UAC_6CH_24BIT        0
#endif

#if MS_UAC_6CH_24BIT
#undef MS_UAC_6CH
#define MS_UAC_6CH              1
#endif

#if MS_UAC_6CH && !MS_IS_S_SERIES
#error "MS_UAC_6CH requires S-series target"
#endif

/* Optional S-series UAC 1.0 Audio OUT (EP 0x02 -> AUD_BUF -> MIX3/MUX5 -> CJC8988 DAC). */
#ifndef MS_UAC_OUT
#define MS_UAC_OUT              0
#endif

#if MS_UAC_OUT && (!MS_IS_S_SERIES || !MS_HAS_EXT_CODEC)
#error "MS_UAC_OUT requires S-series target with external codec (ms2131s)"
#endif

#ifndef MS_FW_VER_MAJOR
#define MS_FW_VER_MAJOR         0U
#endif
#ifndef MS_FW_VER_MINOR
#define MS_FW_VER_MINOR         7U
#endif
#ifndef MS_FW_VER_PATCH
#define MS_FW_VER_PATCH         2U
#endif

#ifndef MS_NOSIG_MODE_DEFAULT
#define MS_NOSIG_MODE_DEFAULT   0U
#endif
#ifndef MS_RAW_BYPASS_DEFAULT
#define MS_RAW_BYPASS_DEFAULT   0U
#endif
#ifndef MS_SHARPNESS_DEFAULT
#define MS_SHARPNESS_DEFAULT    0U
#endif
#ifndef MS_MJPEG_Q_DEFAULT
#define MS_MJPEG_Q_DEFAULT      0U
#endif
#ifndef MS_EDID_MODE_DEFAULT
#define MS_EDID_MODE_DEFAULT    0U
#endif
#ifndef MS_SPDIF_OUT_DEFAULT
#define MS_SPDIF_OUT_DEFAULT    MS_ENABLE_SPDIF_I2S_OUT
#endif
#ifndef MS_ASPECT_MODE_DEFAULT
#define MS_ASPECT_MODE_DEFAULT  0U
#endif
#ifndef MS_DEINTERLACE_DEFAULT
#define MS_DEINTERLACE_DEFAULT  0U
#endif
#ifndef MS_RGB_LIMIT_DEFAULT
#define MS_RGB_LIMIT_DEFAULT    0U
#endif
#ifndef MS_LOW_LATENCY_DEFAULT
#define MS_LOW_LATENCY_DEFAULT  0U      /* 0=auto (hi-res only), 1=genlock */
#endif
#ifndef MS_PU_DEF_BRIGHTNESS
#define MS_PU_DEF_BRIGHTNESS    50U
#endif
#ifndef MS_PU_DEF_CONTRAST
#define MS_PU_DEF_CONTRAST      50U
#endif
#ifndef MS_PU_DEF_HUE
#define MS_PU_DEF_HUE           50U
#endif
#ifndef MS_PU_DEF_SATURATION
#define MS_PU_DEF_SATURATION    50U
#endif

/* 0 = neutral MJPEG VEHC (accurate desktop color), 1 = stock MJPEG midpoint. */
#ifndef MS_MJPEG_STOCK_VEHC
#define MS_MJPEG_STOCK_VEHC     0
#endif

/* Pin 73 (SPDIFOUT) / I2S Out pad-mux configuration (0xF01D[3:0] = 0x0 enables output). */
#define MS_SPDIF_PINMUX_CLR_MASK    0x60U
#define MS_SPDIF_PAD_ADDR           0xF01DU
#define MS_SPDIF_PAD_MASK           0x0FU
#define MS_SPDIF_PAD_VAL            0x00U

/* Opt-in extension hooks for external standalone builds (0 for all stock releases).
 * When 1, the consumer provides "demo_hooks.h" on the compiler include path.
 * See include/demo_hooks_stub.h for the full hook contract and defaults. */
#ifndef MS_DEMO_HOOKS
#define MS_DEMO_HOOKS               0
#endif

#if MS_DEMO_HOOKS
#include <stdint.h>
#include "demo_hooks.h"

#ifndef MS_DEMO_NO_HDMI_RX
#define MS_DEMO_NO_HDMI_RX          1
#endif
#ifndef MS_DEMO_SDRAM_PERSIST
#define MS_DEMO_SDRAM_PERSIST       0
#endif
#ifndef MS_DEMO_UAC_48K_ONLY
#define MS_DEMO_UAC_48K_ONLY        0
#endif
#ifndef MS_DEMO_AUDIO_ISR
#define MS_DEMO_AUDIO_ISR           0
#endif
#ifndef MS_DEMO_HID_CMD
#define MS_DEMO_HID_CMD             0
#endif
#ifndef MS_DEMO_HID_SDRAM_UPLOAD
#define MS_DEMO_HID_SDRAM_UPLOAD    0
#endif
#ifndef MS_DEMO_HID_BULK_RX
#define MS_DEMO_HID_BULK_RX         0
#endif
#ifndef MS_DEMO_SPI_ISR_GEN
#define MS_DEMO_SPI_ISR_GEN         0
#endif
#ifndef MS_DEMO_T0_HOOK
#define MS_DEMO_T0_HOOK             0
#endif
#ifndef MS_DEMO_VSYNC_SWAP
#define MS_DEMO_VSYNC_SWAP          0
#endif
#ifndef MS_DEMO_VSYNC_HOOK
#define MS_DEMO_VSYNC_HOOK          0
#endif
#ifndef MS_DEMO_PLL_BOOST
#define MS_DEMO_PLL_BOOST           0
#endif
#ifndef MS_DEMO_SDRAM_WIN
#define MS_DEMO_SDRAM_WIN           0
#endif
#ifndef MS_DEMO_BOOT_EARLY
#define MS_DEMO_BOOT_EARLY          0
#endif
#ifndef MS_DEMO_ON_STREAM_STOP
#define MS_DEMO_ON_STREAM_STOP      0
#endif
#ifndef MS_DEMO_SCALER_NV12_MARGIN
#define MS_DEMO_SCALER_NV12_MARGIN  4U
#endif
#ifndef MS_DEMO_SCALER_YUY2_MARGIN
#define MS_DEMO_SCALER_YUY2_MARGIN  2U
#endif
#ifndef MS_DEMO_NV12_Y_END
#define MS_DEMO_NV12_Y_END          0x19FFFFUL
#endif
#ifndef MS_DEMO_NV12_Y_BASE1
#define MS_DEMO_NV12_Y_BASE1        0x100000UL
#endif
#ifndef MS_DEMO_NV12_Y_END1
#define MS_DEMO_NV12_Y_END1         0x19FFFFUL
#endif
#ifndef MS_DEMO_NV12_UV_BASE0
#define MS_DEMO_NV12_UV_BASE0       0x0A0000UL
#endif
#ifndef MS_DEMO_NV12_UV_END0
#define MS_DEMO_NV12_UV_END0        0x1FFFFFUL
#endif
#ifndef MS_DEMO_NV12_UV_BASE1
#define MS_DEMO_NV12_UV_BASE1       0x1A0000UL
#endif
#ifndef MS_DEMO_NV12_UV_END1
#define MS_DEMO_NV12_UV_END1        0x1FFFFFUL
#endif
#ifndef MS_DEMO_YUY2_END0
#define MS_DEMO_YUY2_END0           0x1FFFFFUL
#endif
#ifndef MS_DEMO_YUY2_BASE1
#define MS_DEMO_YUY2_BASE1          0x100000UL
#endif
#ifndef MS_DEMO_YUY2_END1
#define MS_DEMO_YUY2_END1           0x1FFFFFUL
#endif
#ifndef MS_DEMO_PIXCLK_CAP_10K
#define MS_DEMO_PIXCLK_CAP_10K      25000UL
#endif
#endif /* MS_DEMO_HOOKS */

#endif /* CONFIG_H */
