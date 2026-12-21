/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef REG_VIDEO_H
#define REG_VIDEO_H

#include "config.h"

/* Video input format, capture window, CSC, and pixel repetition */
#define REG_IN_FORMAT_A         0xF030U
#define REG_IN_WIN_CTRL         0xF031U
#define REG_IN_HSYNC            0xF032U
#define REG_IN_HWIN_END         0xF034U
#define REG_IN_HWIN_START       0xF036U
#define REG_IN_COLOUR_CTRL      0xF038U
#define REG_IN_FORMAT_B         0xF039U
#define REG_IN_PIXEL_REP        0xF03AU
#define REG_CSC_CTRL            0xF03CU
#define REG_PIXEL_REP_CTRL      0xF03DU
#define REG_CAP_ACT_F041        0xF041U
#define REG_CAP_PATH_F04C       0xF04CU
#define REG_CAP_WIN_F04D        0xF04DU
#define REG_CAP_HOLD_F050       0xF050U
#define REG_FRONT_F056          0xF056U
#define REG_S_PATH_F06C         0xF06CU
#define REG_S_PATH_F06D         0xF06DU
#define REG_S_PATH_F06E         0xF06EU
#define REG_S_PATH_F06F         0xF06FU
#define REG_FRAME_BYTES         0xF070U

#if MS_IS_S_SERIES
/* S-series input capture staging, 32-bit SDRAM solid-fill DMA (0xF120..0xF12A), and MJPEG tick */
#define REG_S_CAP_F119          0xF119U
#define REG_S_CAP_F11B          0xF11BU
#define REG_S_CAP_OUT_W         0xF11CU
#define REG_SDRAM_FILL_CTRL     0xF120U
#define REG_SDRAM_FILL_CNT_0    0xF121U
#define REG_SDRAM_FILL_CNT_1    0xF122U
#define REG_SDRAM_FILL_CNT_2    0xF123U
#define REG_SDRAM_FILL_ADDR_0   0xF124U
#define REG_SDRAM_FILL_ADDR_1   0xF125U
#define REG_SDRAM_FILL_ADDR_2   0xF126U
#define REG_SDRAM_FILL_DATA_0   0xF127U
#define REG_SDRAM_FILL_DATA_1   0xF128U
#define REG_SDRAM_FILL_DATA_2   0xF129U
#define REG_SDRAM_FILL_DATA_3   0xF12AU
#define REG_S_IN_FMT            0xF130U
#define REG_S_IN_WIN            0xF131U
#define REG_S_IN_CSC            0xF135U
#define REG_S_IN_OUT            0xF136U
#define REG_S_MJPEG_TICK_BASE   0xF141U
#define REG_S_MJPEG_TICK_MARGIN 0xF145U
#define REG_S_MJPEG_TICK_ACT    0xF149U
#define REG_S_MJPEG_TICK_MODE   0xF14FU
#define REG_S_MJPEG_TICK_F150   0xF150U
#define REG_S_MJPEG_TICK_F151   0xF151U
#endif

/* RX/SDRAM front-end registers (main video window 0xF580, plus S windows 0xF860 / 0xFE80) */
#define REG_RX_BLOCK            0xF500U
#define REG_RX_F507             0xF507U
#define REG_RX_F508             0xF508U
#define REG_RX_F510             0xF510U
#define REG_RX_F513             0xF513U
#define REG_RX_F514             0xF514U
#define REG_RX_F581             0xF581U
#define REG_RX_F582             0xF582U
#define REG_RX_F583             0xF583U
#define REG_RX_WIN1_END         0xF584U
#define REG_RX_WIN2_END         0xF587U
#define REG_RX_F58B             0xF58BU
#define REG_RX_F58C             0xF58CU
#define REG_RX_F58E             0xF58EU
#define REG_RX_WIN1_START       0xF591U
#define REG_RX_WIN2_START       0xF594U
#define REG_RX_WIDTH_A          0xF597U
#define REG_RX_WIDTH_B          0xF599U
#if MS_IS_S_SERIES
#define REG_RX_RD_ROW_OFS       0xF59CU
#define REG_RX_RD_WORD_OFS      0xF59EU
#endif
#define REG_RX_F5A4             0xF5A4U
#define REG_RX_WIN3_START       0xF5A5U
#define REG_RX_WIN3_END         0xF5A8U
#define REG_RX_F5B5             0xF5B5U
#define REG_RX_F5B6             0xF5B6U
#define REG_RX_F5BE             0xF5BEU
#define REG_RX_F5BF             0xF5BFU
#define REG_SDRAM_TAP_TEST      0xF5C0U /* bit 0: SDRAM read-capture tap self-test kick/pass */
#define REG_SDRAM_TAP           0xF5C1U /* [4:0]: SDRAM read-capture delay tap (0..31) */
#define REG_RX_F5C2             0xF5C2U
#define REG_RX_F5C3             0xF5C3U
#define REG_RX_F5CF             0xF5CFU /* bit 7: tap load pulse, bit 5: SDRAM PHY gate */
#define REG_RX_F5D6             0xF5D6U
#define REG_RX_F5E0             0xF5E0U /* SDRAM BIST / calibration control */
#define REG_RX_F5E5             0xF5E5U
#define REG_RX_F5EA             0xF5EAU
#define REG_RX_F5ED             0xF5EDU

#if MS_IS_S_SERIES
#define REG_S_MJPEG_SDRAM_BASE  0xF860U
#define REG_S_NV12_UV_SDRAM     0xFE80U
#define REG_S_NV12_UV_FE82      0xFE82U
#define REG_S_NV12_UV_RD_ROW_OFS  0xFE9CU
#define REG_S_NV12_UV_RD_WORD_OFS 0xFE9EU
#endif

/* MJPEG encoder MMIO (non-S: 0xF800, S-series: 0xFE00 8-slice) */
#if MS_IS_S_SERIES
#define REG_MJPEG_BASE          0xFE00U
#define REG_MJPEG_SLICE1_BASE   0xFE30U
#else
#define REG_MJPEG_BASE          0xF800U
#endif
#define REG_MJPEG_HEAD          (REG_MJPEG_BASE + 0x00U)
#define REG_MJPEG_FRAME_HEIGHT  (REG_MJPEG_BASE + 0x04U)
#define REG_MJPEG_CFG_A         (REG_MJPEG_BASE + 0x06U)
#define REG_MJPEG_128PX_LAST    (REG_MJPEG_BASE + 0x0AU)
#define REG_MJPEG_FRAME_WIDTH   (REG_MJPEG_BASE + 0x0CU)
#define REG_MJPEG_CFG_B         (REG_MJPEG_BASE + 0x0EU)
#define REG_MJPEG_BLK0          (REG_MJPEG_BASE + 0x12U)
#define REG_MJPEG_BLK1          (REG_MJPEG_BASE + 0x16U)
#define REG_MJPEG_BLK2          (REG_MJPEG_BASE + 0x1AU)
#define REG_MJPEG_CFG_C         (REG_MJPEG_BASE + 0x1EU)
#define REG_MJPEG_CTRL          (REG_MJPEG_BASE + 0x20U)
#define REG_MJPEG_ENC_WIDTH     (REG_MJPEG_BASE + 0x21U)
#define REG_MJPEG_ENC_HEIGHT    (REG_MJPEG_BASE + 0x23U)
#define REG_MJPEG_QTAB_INDEX    (REG_MJPEG_BASE + 0x26U)
#define REG_MJPEG_QTAB_DATA     (REG_MJPEG_BASE + 0x27U)

/* Scaler, OTG, VEHC picture controls, and colorbar test pattern */
#define REG_SCALER_STROBE       0xF600U
#define REG_OTG_STROBE          0xF620U
#define REG_OTG_CTRL            0xF621U

#if MS_IS_S_SERIES
/* S-series 2-stage scaler (0xF604..0xF637) and OTG (0xF638..0xF65D) */
#define REG_S_SC1_DECIM         0xF604U
#define REG_S_SC1_COEF0         0xF605U
#define REG_S_SC1_COEF1         0xF606U
#define REG_S_SC1_IN_W          0xF610U
#define REG_S_SC1_IN_H          0xF612U
#define REG_S_SC1_OUT_W         0xF614U
#define REG_S_SC1_OUT_H         0xF616U
#define REG_S_SC1_FMT           0xF618U
#define REG_S_SC2_IN_W          0xF622U
#define REG_S_SC2_OUT_W         0xF624U
#define REG_S_SC2_IN_H          0xF626U
#define REG_S_SC2_OUT_H         0xF628U
#define REG_S_SC2_HSCALE        0xF62EU
#define REG_S_SC2_HMODE         0xF632U
#define REG_S_SC2_VMODE         0xF633U
#define REG_S_SC2_PACK0         0xF636U
#define REG_S_SC2_PACK1         0xF637U
#define REG_S_OTG_HTOTAL        0xF638U
#define REG_S_OTG_VTOTAL        0xF63AU
#define REG_S_OTG_HSYNC         0xF63CU
#define REG_S_OTG_VSYNC         0xF63EU
#define REG_S_OTG_WIN1          0xF640U
#define REG_S_OTG_WIN2          0xF648U
#define REG_S_OTG_VEND          0xF65AU
#define REG_S_OTG_VBLANK        0xF65CU
#define REG_S_SC_F660           0xF660U
#define REG_S_SC_F664           0xF664U
#define REG_VEHC_BASE           0xFC80U
#else
#define REG_SCALER_HDECIM       0xF601U
#define REG_SCALER_IN_W         0xF604U
#define REG_OUT_WIDTH           0xF606U
#define REG_SCALER_VDECIM       0xF609U
#define REG_SCALER_IN_H         0xF60CU
#define REG_OUT_HEIGHT          0xF60EU
#define REG_OTG_HTOTAL          0xF622U
#define REG_OTG_VTOTAL          0xF624U
#define REG_OTG_HSYNC           0xF626U
#define REG_OTG_VSYNC           0xF628U
#define REG_OTG_WIN1            0xF62EU
#define REG_OTG_WIN2            0xF63AU
#define REG_OTG_WIN3            0xF646U
#define REG_PIC_F65A            0xF65AU
#define REG_HSCALE              0xF65BU
#define REG_VSCALE              0xF65DU
#define REG_PIC_F65F            0xF65FU
#define REG_SCALE_WIN_W         0xF660U
#define REG_SCALE_WIN_H         0xF662U
#define REG_OTG_BORDER_Y        0xF668U
#define REG_OTG_BORDER_CB       0xF669U
#define REG_OTG_BORDER_CR       0xF66AU
#define REG_OTG_BORDER_CTRL     0xF66BU
#define REG_VEHC_BASE           0xF6B0U
#endif

#define REG_SHARPNESS           (REG_VEHC_BASE + 0x00U)
#define REG_PIC_F6B4            (REG_VEHC_BASE + 0x04U)
#define REG_PIC_F6B5            (REG_VEHC_BASE + 0x05U)
#define REG_LUMA_PROC           (REG_VEHC_BASE + 0x0EU)
#define REG_CHROMA_PROC         (REG_VEHC_BASE + 0x0FU)
#define REG_BRIGHTNESS          (REG_VEHC_BASE + 0x10U)
#define REG_CONTRAST            (REG_VEHC_BASE + 0x11U)
#define REG_SATURATION          (REG_VEHC_BASE + 0x12U)
#define REG_HUE                 (REG_VEHC_BASE + 0x13U)
#define REG_VIDEO_MUTE          (REG_VEHC_BASE + 0x39U)
#define REG_TST_PAT_SEL         (REG_VEHC_BASE + 0x3AU)

#endif /* REG_VIDEO_H */
