/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_hdmi_rx.h"
#include "reg_ops.h"
#include "config.h"
#include "cfg.h"
#include "irq.h"
#include "board.h"
#include "dwc3.h"
#include "uvc.h"
#include "video.h"
#include "video_internal.h"
#include "mjpeg.h"
#include "scaler.h"

#define PLL_LOCK_POLLS          100U
#define PIXCLK_MIN_10K          4800U
#define PIXCLK_MAX_10K          34000U
#define PIXCLK_REF_10K          2400UL
#define FRACPLL_VCO_MAX_10K     250000UL
#define STALL_POLLS             1428U

/* Input staging register bitfields (non-S MS2130/MS2131) */
#define IN_FMT_A_UHD            0x01U
#define IN_FMT_A_422            0x02U
#define IN_FMT_A_420            0x20U
#define IN_FMT_A_MASK           0x23U
#define IN_FMT_B_BASE           0xA4U
#define IN_FMT_B_FULL_RGB       0x10U
#define IN_COLOUR_YCBCR         0x02U
#define IN_COLOUR_LINE_X2       0x20U
#define IN_WIN_CUSTOM           0x80U
#define CAPTURE_MUX_MASK        0x70U
#define CAPTURE_MUX_NORMAL      0x00U
#define CAPTURE_MUX_LINE_X2     0x20U
#define CAPTURE_MUX_UHD         0x70U

static __xdata uint16_t pixel_clk_rate;
static __xdata struct video_timing otg_t;
static __xdata uint16_t otg_win[6];
static __xdata uint8_t sdram_tap_cache[2];
static __xdata uint8_t sdram_tap_valid;
static __xdata uint8_t pll2_rate_hi;
static __xdata uint8_t frc_single_buf;
static __xdata uint8_t pixclk_div_reg;

/* V2 single-buffer (>1080p) software genlock state (1/16 USB microframe = 7.8125 us). */
#define GL_PHASE_SHIFT          5U      /* target phase = 1/32 of input period */
#define GL_BIG_LINES            8
#define GL_SETTLE_FRAMES        2U
#define GL_LATE_UFRAMES         2U
#define GL_MAX_AGE_FRAMES       12U
#define GL_MIN_BLANK_LINES      24U
#define GL_OUT_RD_1440P         4048U   /* 1440 * 2636 * 4 / 3750 = 4048 (31.63 ms) */
#define GL_AVI_TIMEOUT_16UF     12800U  /* 100 ms = 800 uframes * 16 */

#define GL_F_BIG                0x01U
#define GL_F_BIG_OK             0x02U
#define GL_F_FIRST              0x04U
#define GL_F_NEW_IN             0x08U
#define GL_F_AVI_SEEN           0x10U
#define GL_F_LOCKED             0x40U
#define GL_F_ACTIVE             0x80U

static __xdata uint8_t  gl_flags;       /* 0=off, bit7=active, bit6=locked */
static __xdata uint8_t  gl_settle;
static __xdata uint8_t  gl_age;
static __xdata uint16_t gl_uf;
static __xdata uint16_t gl_vtc_lo;
static __xdata uint16_t gl_nom_vtot;
static __xdata uint16_t gl_min_vtot;
static __xdata uint16_t gl_tgt;
static __xdata uint16_t gl_now;
static __xdata uint16_t gl_t_in;
static __xdata uint16_t gl_t_avi;
static __xdata uint16_t gl_p;
static __xdata uint16_t gl_to_lines_q8;
static __xdata uint16_t gl_out_rd;

static const __code struct reg8_op fracpll_off_seq[] = {
    REG8_SET(REG_FRACPLL_CTL, 0x07U),
    REG8_CLR(REG_CLK_GATE, 0x01U),
    REG8_CLR(REG_FRACPLL_CTL1, 0x02U),
};

static const __code struct reg8_op fracpll_on_tail_seq[] = {
    REG8_SET(REG_CLK_GATE, 0x01U),
    REG8_SET(REG_FRACPLL_CTL1, 0x02U),
};

static void fracpll_enable(uint8_t on) MS_SAMEBANK
{
    if (on != 0U) {
        XBYTE[REG_FRACPLL_CTL] &= (uint8_t)~0x07U;
        delay_units(10U);
        reg_apply_seq(fracpll_on_tail_seq, REG_SEQ_LEN(fracpll_on_tail_seq));
    } else {
        reg_apply_seq(fracpll_off_seq, REG_SEQ_LEN(fracpll_off_seq));
    }
}

static void pixel_pll_program(uint16_t clk_10k) MS_SAMEBANK
{
    uint8_t sel = 7U;
    uint32_t vco;
    uint8_t nint;
    uint16_t rem;
    uint32_t frac;
    uint8_t band;

    if ((uint16_t)(clk_10k - 400U) > (PIXCLK_MAX_10K - 400U))
        return;

    vco = (uint32_t)clk_10k << 8;
    while (sel != 0U && vco >= FRACPLL_VCO_MAX_10K) {
        vco >>= 1;
        sel--;
    }

    nint = (uint8_t)(vco / PIXCLK_REF_10K);
    rem  = (uint16_t)((uint16_t)vco - (uint16_t)((uint16_t)nint * 2400U));
    frac = ((uint32_t)rem << 20) / PIXCLK_REF_10K;

    XBYTE[REG_FRACPLL_CTL1] &= (uint8_t)~0x40U;
    fracpll_enable(0U);

    XBYTE[REG_FRACPLL_NINT] = nint;
    reg_write_le24(REG_FRACPLL_FRAC, frac);
    if (rem != 0U)
        XBYTE[REG_FRACPLL_FRAC_EN] |= 0x01U;
    else
        XBYTE[REG_FRACPLL_FRAC_EN] &= (uint8_t)~0x01U;

    band = (nint < 61U || (nint == 61U && rem <= 1600U)) ? 0x10U : 0x20U;
    XBYTE[REG_FRACPLL_CTL] = (XBYTE[REG_FRACPLL_CTL] & 0x0FU) | band;
    XBYTE[REG_FRACPLL_CTL3] = 0x20U;

    XBYTE[REG_FRACPLL_POSTDIV_SEL] = sel;
    XBYTE[REG_FRACPLL_CTL15] = 0x00U;
    fracpll_enable(1U);
    XBYTE[REG_FRACPLL_CTL16] = 0x01U;
}

static void pixel_pll_prog_wait(void) MS_SAMEBANK
{
    uint8_t retries;

    pixel_pll_program(pixel_clk_rate);
    for (retries = 0U; retries < PLL_LOCK_POLLS; retries++) {
        if ((XBYTE[REG_FRACPLL_STATUS] & 0x07U) == 0x07U)
            break;
        delay_units(10U);
    }
}

static const __code struct reg8_op pll2_cfg_seq[] = {
    REG8_CLR(REG_SLOT_HOLD, 0x02U),
    REG8_SET(REG_PLL2_BASE + PLL_OFF_CTL, 0x10U),
    REG8_W(REG_PLL2_BASE + PLL_OFF_SEED7, 0x2CU),
    REG8_W(REG_PLL2_BASE + PLL_OFF_SEED8, 0x90U),
    REG8_CLR(REG_PLL2_BASE + PLL_OFF_CTL, 0x01U),
    REG8_CLR(REG_CLK_GATE, 0x02U),
    REG8_W(REG_PLL2_BASE + PLL_OFF_PREDIV, 0x03U),
    REG8_W(REG_PLL2_BASE + PLL_OFF_FB_LSB, 0x01U),
    REG8_SET(REG_PLL2_BASE + PLL_OFF_POSTDIV, 0xF0U),
    REG8_W(REG_PLL2_BASE + PLL_OFF_PROF9, 0x10U),
    REG8_W(REG_PLL2_BASE + PLL_OFF_PROF10, 0x04U),
};

static void pll2_enable(uint8_t hi_210m) MS_SAMEBANK
{
    uint8_t retries;

    /* Slot 2: 180 MHz (M=4, N=150, P=5 -> 900/5) or 210 MHz (M=4, N=140, P=4 -> 840/4). */
    XBYTE[REG_SLOT_HOLD] |= 0x02U;
    delay_units(10U);
    XBYTE[REG_SLOT_PWR1] |= 0x02U;
    delay_units(10U);
    XBYTE[REG_SLOT_PWR2] |= 0x02U;
    reg_apply_seq(pll2_cfg_seq, REG_SEQ_LEN(pll2_cfg_seq));
    XBYTE[REG_PLL2_BASE + PLL_OFF_FB_HI] = (hi_210m != 0U) ? 69U : 0x4AU;
    XBYTE[REG_PLL2_BASE + PLL_OFF_POSTDIV] = (XBYTE[REG_PLL2_BASE + PLL_OFF_POSTDIV] & 0xF8U)
                                           | ((hi_210m != 0U) ? 0x03U : 0x04U);

    XBYTE[REG_PLL2_BASE + PLL_OFF_CTL] |= 0x01U;
    delay_units(10U);
    XBYTE[REG_CLK_GATE] |= 0x02U;

    for (retries = 0U; retries < PLL_LOCK_POLLS; retries++) {
        if ((XBYTE[REG_PLL2_BASE + PLL_OFF_LOCK] & 0x01U) != 0U)
            break;
        delay_units(10U);
    }
}

/* Cache and apply PLL2-rate-specific SDRAM read-capture delay tap (0xF5C1[4:0]). */
static void sdram_tap_apply(uint8_t hi_210m) MS_SAMEBANK
{
    uint8_t bit = (uint8_t)(hi_210m + 1U);

    if ((sdram_tap_valid & bit) == 0U) {
        if (source_scan() != 0U) {
            sdram_tap_cache[hi_210m] = XBYTE[REG_SDRAM_TAP] & 0x1FU;
            sdram_tap_valid |= bit;
        }
    } else if (pll2_rate_hi != hi_210m) {
        XBYTE[REG_SDRAM_TAP] = (XBYTE[REG_SDRAM_TAP] & (uint8_t)~0x1FU)
                             | sdram_tap_cache[hi_210m];
        XBYTE[REG_RX_F5CF] |= 0x80U;
        delay_units(1U);
        XBYTE[REG_RX_F5CF] &= (uint8_t)~0x80U;
    }
    pll2_rate_hi = hi_210m;
}

uint8_t video_is_hi_res(void)
{
    return (out_timing.hactive > 1920U || out_timing.vactive > 1200U) ? 1U : 0U;
}

static const __code uint8_t frc_win_end_vals[6]   = { 0xFFU, 0xFFU, 0x0FU, 0xFFU, 0xFFU, 0x1FU };
static const __code uint8_t frc_win_start_vals[6] = { 0x00U, 0x00U, 0x00U, 0x00U, 0x00U, 0x10U };
static const __code uint8_t frc_win3_vals[6]      = { 0x00U, 0x00U, 0x18U, 0xFFU, 0xFFU, 0x1FU };

void video_frc_win_apply(uint8_t single_buf, uint16_t pitch)
{
    frc_single_buf = single_buf;
    gl_flags = 0U;
    reg_write_le16(REG_RX_WIDTH_A, pitch);
    reg_write_le16(REG_RX_WIDTH_B, pitch);
    xcopy_code(&XBYTE[REG_RX_WIN1_END],   frc_win_end_vals,   6U);
    xcopy_code(&XBYTE[REG_RX_WIN1_START], frc_win_start_vals, 6U);
    xcopy_code(&XBYTE[REG_RX_WIN3_START], frc_win3_vals,      6U);
    if (single_buf != 0U) {
        uint16_t ht = out_timing.htotal;
        gl_to_lines_q8 = 91U;
        gl_out_rd = GL_OUT_RD_1440P;
        if (ht != 0U && pixel_clk_rate != 0U) {
            uint16_t q8 = (uint16_t)((10UL * (uint32_t)pixel_clk_rate) / (uint32_t)ht);
            if (q8 != 0U) {
                gl_to_lines_q8 = q8;
                gl_out_rd = (uint16_t)(((uint32_t)out_timing.vactive << 8) / (uint32_t)q8);
            }
        }
        XBYTE[REG_RX_WIN1_END + 2U]   = 0x1FU;
        XBYTE[REG_RX_WIN2_START + 2U] = 0x00U;
    }
}

static const __code struct reg8_op pll2_off_seq[] = {
    REG8_CLR(REG_PLL2_BASE + PLL_OFF_CTL, 0x01U),
    REG8_CLR(REG_CLK_GATE, 0x02U),
    REG8_SET(REG_SLOT_HOLD, 0x02U),
    REG8_CLR(REG_SLOT_PWR1, 0x02U),
    REG8_CLR(REG_SLOT_PWR2, 0x02U),
    REG8_CLR(REG_PLL2_BASE + PLL_OFF_CTL, 0x10U),
};

static void pll2_power_off(void) MS_SAMEBANK
{
    reg_apply_seq(pll2_off_seq, REG_SEQ_LEN(pll2_off_seq));
}

void frame_rate_mode(uint16_t in_vf, uint16_t out_vf)
{
    if (frc_single_buf != 0U || in_vf > out_vf) {
        XBYTE[REG_RX_F58E] |= 0x22U;
        XBYTE[REG_RX_F582] |= 0x80U;
    } else {
        XBYTE[REG_RX_F58E] &= (uint8_t)~0x22U;
        XBYTE[REG_RX_F582] &= (uint8_t)~0x80U;
    }
}

void video_mute_set(uint8_t on)
{
#if MS_TX_CTRL_CAPABLE
    if (tx_ctrl.cap_blank_en != 0U) {
        XBYTE[REG_TST_PAT_SEL] = (XBYTE[REG_TST_PAT_SEL] & (uint8_t)~0x1FU)
                               | video_cap_pat_hw();
        XBYTE[REG_VIDEO_MUTE] |= 0x01U;
        return;
    }
#endif
    if (on != 0U)
        XBYTE[REG_VIDEO_MUTE] |= 0x01U;
    else
        XBYTE[REG_VIDEO_MUTE] &= (uint8_t)~0x01U;
}

void rx_interlace_set(uint8_t interlaced)
{
    if (interlaced != 0U) {
        XBYTE[REG_RX_F582] |= 0x40U;
        XBYTE[REG_RX_F5A4] |= 0x04U;
    } else {
        XBYTE[REG_RX_F582] &= (uint8_t)~0x40U;
        XBYTE[REG_RX_F5A4] &= (uint8_t)~0x04U;
    }
}

static const __code struct reg8_op raw_bypass_seq[] = {
    REG8_W(REG_IN_FORMAT_A, 0x02U),
    REG8_W(REG_IN_FORMAT_B, 0x00U),
    REG8_CLR(REG_CAPTURE_CTL, CAPTURE_MUX_MASK),
    REG8_CLR(REG_IN_COLOUR_CTRL, IN_COLOUR_LINE_X2),
    REG8_CLR(REG_IN_WIN_CTRL, IN_WIN_CUSTOM),
};

void input_colour_format_apply(const __xdata struct hdmi_info *info,
                               const __xdata struct video_timing *meas)
{
    __xdata uint16_t *f;
    uint8_t cs = info->color_space;
    uint8_t pixel_mux = CAPTURE_MUX_NORMAL;
    uint8_t format_a = 0U;
    uint8_t format_b = IN_FMT_B_BASE;
    uint8_t cctl;
    uint8_t i;

    xcopy((volatile __xdata uint8_t *)&in_timing,
          (const __xdata uint8_t *)meas, (uint8_t)sizeof(in_timing));
    scale_in_pixclk_dc(info->color_depth);

    XBYTE[REG_IN_PIXEL_REP] = (XBYTE[REG_IN_PIXEL_REP] & 0x0FU)
                            | (uint8_t)(info->clk_rpt << 4);
    cctl = XBYTE[REG_IN_COLOUR_CTRL];
    if (cs != HDMI_RGB)
        cctl |= IN_COLOUR_YCBCR;
    else
        cctl &= (uint8_t)~IN_COLOUR_YCBCR;
    XBYTE[REG_IN_COLOUR_CTRL] = cctl;

    /* Transparent raw 4:2:2 capture mode (hsdaoh): bypass CSC and pre-decimation. */
    if ((raw_bypass_mode & (RAW_BYPASS_VEHC_BIT | RAW_BYPASS_422_BIT))
        == (RAW_BYPASS_VEHC_BIT | RAW_BYPASS_422_BIT)) {
        in_predec_4k = 0U;
        reg_apply_seq(raw_bypass_seq, REG_SEQ_LEN(raw_bypass_seq));
        return;
    }

    cctl &= (uint8_t)~IN_COLOUR_LINE_X2;
    XBYTE[REG_IN_WIN_CTRL]    &= (uint8_t)~IN_WIN_CUSTOM;

    if (in_timing.vactive == 2160U || cs == HDMI_YUV420) {
        in_predec_4k = 1U;
        format_a = IN_FMT_A_UHD;
        if (cs != HDMI_RGB) {
            format_b |= CSC_YCBCR444;
            if (cs == HDMI_YCBCR422)
                format_a |= IN_FMT_A_422;
            else if (cs == HDMI_YUV420)
                format_a |= IN_FMT_A_420;
        }

        if ((uint16_t)(in_timing.hactive - 1910U) <= 20U
            || cs == HDMI_YUV420) {
            cctl |= IN_COLOUR_LINE_X2;
            pixel_mux = CAPTURE_MUX_LINE_X2;
            if (in_timing.hactive <= 4096U && in_timing.htotal <= 8192U) {
                f = &in_timing.htotal;
                for (i = 0U; i < 5U; i++) {
                    *f <<= 1;
                    f += 2;
                }
            }
        } else {
            pixel_mux = CAPTURE_MUX_UHD;
        }

        if (in_timing.hactive > 4096U)
            in_timing.hactive = 4096U;

        if ((uint16_t)(in_timing.hoffset - 381U) > 6U
            || (uint16_t)(in_timing.hactive - 3830U) > 20U) {
            reg_write_le16(REG_IN_HSYNC, in_timing.hsyncwidth);
            reg_write_le16(REG_IN_HWIN_END,
                           (uint16_t)(in_timing.hoffset + in_timing.hactive));
            reg_write_le16(REG_IN_HWIN_START, in_timing.hoffset);
            XBYTE[REG_IN_WIN_CTRL] |= IN_WIN_CUSTOM;
        }

        /* Fixed 2:1 UHD pre-decimator halves both axes and forces +H/+V syncs. */
        in_timing.polarity |= 0x06U;
        f = &in_timing.htotal;
        for (i = 0U; i < 10U; i++) {
            if (i != 5U)
                *f >>= 1;
            f++;
        }
        in_timing.pixclk >>= 1;
    } else {
        in_predec_4k = 0U;
        pixel_mux = CAPTURE_MUX_NORMAL;
        if (cs == HDMI_YCBCR444)
            format_b |= CSC_YCBCR444;
        else if (cs == HDMI_YCBCR422)
            format_b |= CSC_YCBCR422;
        else if (cs != HDMI_RGB)
            format_b |= CSC_BYPASS;
    }
    XBYTE[REG_IN_COLOUR_CTRL] = cctl;

    if (cs == HDMI_RGB) {
        uint8_t lim = cfg_live.rgb_limit;
        if (lim == 2U) {
            format_b |= IN_FMT_B_FULL_RGB;
        } else if (lim == 0U) {
            uint8_t q = info->avi_q_yq & 0x03U;
            uint8_t vic = info->vic;
            uint8_t hdmi_4k = (info->video_format == 1U
                               && (uint8_t)(info->hdmi_vic - 1U) < 4U) ? 1U : 0U;
            if (q == 2U || info->hdmi_flag == 0U
                || (q == 0U && (vic == 1U || (vic == 0U && hdmi_4k == 0U))))
                format_b |= IN_FMT_B_FULL_RGB;
        }
    }

    /* Restore bit 4 (0x10) when leaving transparent raw 4:2:2 mode. */
    XBYTE[REG_IN_FORMAT_A] = (XBYTE[REG_IN_FORMAT_A] & (uint8_t)~IN_FMT_A_MASK)
                           | 0x10U | format_a;
    XBYTE[REG_IN_FORMAT_B] = format_b;
    XBYTE[REG_CAPTURE_CTL] = (XBYTE[REG_CAPTURE_CTL] & (uint8_t)~CAPTURE_MUX_MASK)
                           | pixel_mux;
}

static void otg_write_win(uint16_t base) MS_SAMEBANK
{
    xcopy(&XBYTE[base], (const __xdata uint8_t *)otg_win, 12U);
}

void out_timing_apply(const __xdata struct video_timing *t)
{
    uint8_t pol;

    xcopy((volatile __xdata uint8_t *)&otg_t,
          (const __xdata uint8_t *)t, (uint8_t)sizeof(otg_t));
    pol = (uint8_t)~(uint8_t)(otg_t.polarity << 4);

    /* Progressive output: clear bit 0 and apply inverted H/V sync polarity to [6:5]. */
    XBYTE[REG_OTG_CTRL] = (XBYTE[REG_OTG_CTRL] & (uint8_t)~0x61U) | (pol & 0x60U);

    xcopy(&XBYTE[REG_OTG_HTOTAL], (const __xdata uint8_t *)&otg_t.htotal, 4U);
    xcopy(&XBYTE[REG_OTG_HSYNC],  (const __xdata uint8_t *)&otg_t.hsyncwidth, 4U);

    otg_win[0] = otg_t.hoffset;
    otg_win[1] = (uint16_t)(otg_t.hoffset + otg_t.hactive);
    otg_win[2] = otg_t.voffset;
    otg_win[3] = (uint16_t)(otg_t.voffset + otg_t.vactive);
    otg_write_win(REG_OTG_WIN2);

    if (sc_disp_w != 0U && sc_disp_h != 0U
        && sc_disp_w <= otg_t.hactive && sc_disp_h <= otg_t.vactive) {
        otg_win[0] += sc_pad_x;
        otg_win[1] = (uint16_t)(otg_win[0] + sc_disp_w);
        otg_win[2] += sc_pad_y;
        otg_win[3] = (uint16_t)(otg_win[2] + sc_disp_h);
    }
    otg_write_win(REG_OTG_WIN3);
    otg_write_win(REG_OTG_WIN1);
}

static const __code struct reg8_op recycle_mid_seq[] = {
    REG8_W(REG_PATH_STATE, 0x23U),
    REG8_CLR(REG_UNIT_OFF, 0x01U),
    REG8_SET(REG_RX_BLOCK, 0x01U),
    REG8_CLR(REG_USB_RST_CTL, 0x20U),
    REG8_SET(REG_SDRAM_TAP_TEST, 0x01U),
    REG8_W(REG_PATH_STATE, 0x32U),
    REG8_SET(REG_UNIT_OFF, 0x01U),
};

static void output_recycle_twice(void) MS_SAMEBANK
{
    uint8_t pass;

    for (pass = 0U; pass < 2U; pass++) {
        XBYTE[REG_SYS_F003]    |= 0x40U;
        XBYTE[REG_USB_RST_CTL] |= 0x40U;
        f5ed_f5cf_enable(1U);
        reg_apply_seq(recycle_mid_seq, REG_SEQ_LEN(recycle_mid_seq));
        delay_units(5U);
        f5ed_f5cf_enable(0U);
        XBYTE[REG_USB_RST_CTL] &= (uint8_t)~0x40U;
        XBYTE[REG_SYS_F003]    &= (uint8_t)~0x40U;
    }
}

/* Exact 96000 / div for div in 3..19 (clamped to [4800, 34000] outside). */
static const __code uint16_t pixclk_div_tbl[17] = {
    32000U, 24000U, 19200U, 16000U, 13714U, 12000U, 10666U, 9600U,
    8727U,  8000U,  7384U,  6857U,  6400U,  6000U,  5647U,  5333U, 5052U
};

void pixclk_set_divider(uint8_t div)
{
    XBYTE[REG_PIXCLK_DIV] = 0xF0U;
    if (div <= 2U)
        pixel_clk_rate = PIXCLK_MAX_10K;
    else if (div >= 20U)
        pixel_clk_rate = PIXCLK_MIN_10K;
    else
        pixel_clk_rate = pixclk_div_tbl[div - 3U];
    pixel_pll_prog_wait();
    pixclk_div_reg = (uint8_t)(div - 1U);
    XBYTE[REG_PIXCLK_DIV] = pixclk_div_reg;
}

static const __code struct reg8_op vid_v2_pad_seq[] = {
    REG8_W(REG_PAD_F017, 0x22U),
    REG8_W(REG_PAD_F018, 0x22U),
    REG8_W(REG_PAD_F019, 0x22U),
    REG8_W(REG_PAD_F01A, 0x22U),
    REG8_W(REG_PAD_F01B, 0x88U),
    REG8_W(REG_PAD_F01C, 0x88U),
    REG8_W(REG_PAD_F01D, 0x82U),
    REG8_SET(REG_UNIT_OFF, 0x16U),
};

static const __code struct reg8_op vid_v2_in_seq[] = {
    REG8_SET(REG_IN_WIN_CTRL, 0x01U),
    REG8_SET(REG_IN_FORMAT_A, 0x10U),
    REG8_SET(REG_IN_PIXEL_REP, 0x0AU),
    SDRAM_PHY_INIT_OPS,
};

static const __code struct reg8_op vid_v2_border_seq[] = {
    REG8_W(REG_RX_F583, 0x10U),
    REG8_W(REG_RX_F58C, 0x25U),
    REG8_SET(REG_FRONT_F056, 0x01U),
    REG8_SET(REG_RX_F581, 0x21U),
    REG8_SET(REG_RX_F58B, 0x80U),
    REG8_RMW(REG_PIC_F65F, 0x3FU, 0x06U),
    REG8_CLR(REG_PIC_F65A, 0x7EU),
    REG8_W(REG_OTG_BORDER_Y, 0x10U),
    REG8_W(REG_OTG_BORDER_CB, 0x80U),
    REG8_W(REG_OTG_BORDER_CR, 0x80U),
    REG8_W(REG_OTG_BORDER_CTRL, 0x02U),
};

static const __code struct reg8_op vid_v2_sleep_pad_seq[] = {
    REG8_W(REG_PATH_STATE, 0x32U),
    REG8_SET(REG_UNIT_OFF, 0x01U),
    REG8_W(REG_PAD_F010, 0x44U),
    REG8_W(REG_PAD_F011, 0x44U),
    REG8_W(REG_PAD_F012, 0x44U),
    REG8_W(REG_PAD_F013, 0x04U),
};

void video_hw_pre_rx_init(void) MS_SAMEBANK
{
    pixel_clk_rate = PIXCLK_MIN_10K;
    pixclk_div_reg = 2U;
    sdram_tap_valid = 0U;
    pll2_rate_hi = 0U;
    frc_single_buf = 0U;
    gl_flags = 0U;
    XBYTE[REG_SYS_F008] &= 0xFBU;
    pixel_pll_prog_wait();
    pll2_enable(0U);
    reg_apply_seq(vid_v2_pad_seq, REG_SEQ_LEN(vid_v2_pad_seq));
}

static void vid_v2_plls_off(void) MS_SAMEBANK
{
    f5ed_f5cf_enable(0U);
    pll2_power_off();
    fracpll_enable(0U);
}

void video_hw_post_rx_init(void) MS_SAMEBANK
{
    reg_apply_seq(vid_v2_in_seq, REG_SEQ_LEN(vid_v2_in_seq));
    f5ed_f5cf_enable(1U);
    sdram_tap_apply(0U);
    video_frc_win_apply(0U, 960U);
    reg_apply_seq(vid_v2_border_seq, REG_SEQ_LEN(vid_v2_border_seq));
}

void video_hw_idle_park(void) MS_SAMEBANK
{
    output_recycle_twice();
    reg_apply_seq(vid_v2_sleep_pad_seq, REG_SEQ_LEN(vid_v2_sleep_pad_seq));
    vid_v2_plls_off();
}

static const __code struct reg8_op cap_v2_resume_tail_seq[] = {
    REG8_SET(REG_CAP_PATH_F04C, 0x01U),
    REG8_SET(REG_CAPTURE_CTL, 0x03U),
    REG8_SET(REG_CAP_WIN_F04D, 0x60U),
    REG8_SET(REG_SCALER_STROBE, 0x01U),
    REG8_SET(REG_OTG_STROBE, 0x01U),
};

static const __code struct reg8_op vid_rst_up_seq[] = {
    REG8_SET(REG_SYS_F003, 0xFCU),
    REG8_SET(REG_SYS_F004, 0x01U),
    REG8_SET(REG_USB_RST_CTL, 0xFCU),
    REG8_SET(REG_SYS_F00C, 0x01U),
};

static void mjpeg_setup_atomic(void) MS_SAMEBANK
{
    mjpeg_encoder_setup(out_timing.hactive, out_timing.vactive, uvc_qtab_req);
}

uint8_t video_restart_begin(__xdata uint8_t *settle_ms)
{
    uint8_t st;
    uint16_t in_fps;
    uint8_t hi_res;

    st = (uint8_t)((XBYTE[REG_VIDEO_MUTE] << 7) | (XBYTE[REG_TST_PAT_SEL] & 0x1FU));
    gl_flags = 0U;
#if MS_TX_CTRL_CAPABLE
    if (tx_ctrl.cap_blank_en != 0U) {
        video_mute_set(1U);
    } else
#endif
    {
        XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
        XBYTE[REG_VIDEO_MUTE]  |= 0x01U;
    }

    hi_res = video_is_hi_res();
    pixel_pll_prog_wait();
    XBYTE[REG_PIXCLK_DIV] = pixclk_div_reg;
    pll2_enable(hi_res);
    reg_apply_seq(vid_rst_up_seq, REG_SEQ_LEN(vid_rst_up_seq));

    f5ed_f5cf_enable(1U);
    XBYTE[REG_PATH_STATE]    = 0x23U;
    XBYTE[REG_UNIT_OFF]     &= (uint8_t)~0x01U;
    sdram_tap_apply(hi_res);
    XBYTE[REG_RX_BLOCK]     |= 0x01U;
    XBYTE[REG_CAP_HOLD_F050] &= (uint8_t)~0x01U;

    /* Re-program OTG/scaler/VEHC/PU/borders with clocks and resets up so stop->restart latches cleanly. */
    scaler_window_apply();
    out_timing_apply(&out_timing);
    XBYTE[REG_PIC_F6B5] &= (uint8_t)~0x02U;
    XBYTE[REG_PIC_F6B4]  = 0x7AU;
    reg_apply_seq(&vid_v2_border_seq[7], 4U);
    vehc_apply_pu(0x0FU, pu_val);
    vehc_range_apply();

    video_v2_path_resume(1U);

    in_fps = in_vfreq_x100 / 100U;
    *settle_ms = (uint8_t)(clamp_settle_ms(in_fps, 50U)
                           + clamp_settle_ms((uint16_t)stream_fps, 100U));
    return st;
}

static const __code struct reg8_op vid_stop_pre_seq[] = {
    REG8_SET(REG_VIDEO_MUTE, 0x01U),
    REG8_CLR(REG_CAP_WIN_F04D, 0x60U),
    REG8_CLR(REG_CAPTURE_CTL, 0x03U),
    REG8_CLR(REG_CAP_PATH_F04C, 0x03U),
};

static const __code struct reg8_op vid_stop_gate_seq[] = {
    /* Preserve USB reset bits [1:0] in REG_USB_RST_CTL (0xF00B) and REG_SYS_F003. */
    REG8_W(REG_PIXCLK_DIV, 0x00U),
    REG8_CLR(REG_USB_RST_CTL, 0xFCU),
    REG8_CLR(REG_SYS_F00C, 0x01U),
    REG8_CLR(REG_SYS_F003, 0xFCU),
    REG8_CLR(REG_SYS_F004, 0x01U),
};

static const __code struct reg8_op cap_pause_seq[] = {
    REG8_CLR(REG_CAP_WIN_F04D, 0x60U),
    REG8_CLR(REG_CAPTURE_CTL, 0x03U),
    REG8_CLR(REG_CAP_PATH_F04C, 0x01U),
    REG8_SET(REG_CAP_HOLD_F050, 0x01U),
    REG8_CLR(REG_USB_RST_CTL, 0x80U),
    REG8_CLR(REG_SYS_F00C, 0x01U),
};

void video_path_stop(void)
{
    gl_flags = 0U;
    reg_apply_seq(vid_stop_pre_seq, REG_SEQ_LEN(vid_stop_pre_seq));
    mjpeg_encoder_disable();
    XBYTE[REG_CAP_HOLD_F050] |= 0x01U;
    reg_apply_seq(&recycle_mid_seq[3], 4U);
    delay_units(5U);
    vid_v2_plls_off();
    reg_apply_seq(vid_stop_gate_seq, REG_SEQ_LEN(vid_stop_gate_seq));
}

void video_capture_pause_hw(void)
{
    reg_apply_seq(cap_pause_seq, REG_SEQ_LEN(cap_pause_seq));
}

static const __code struct reg8_op cap_v2_unhold_seq[] = {
    REG8_CLR(REG_CAP_HOLD_F050, 0x01U),
    REG8_SET(REG_USB_RST_CTL, 0x80U),
    REG8_SET(REG_SYS_F00C, 0x01U),
};

void video_capture_resume(void)
{
    video_v2_path_resume(1U);
}

void video_v2_path_resume(uint8_t resume_cap) MS_SAMEBANK
{
    if (resume_cap != 0U)
        reg_apply_seq(cap_v2_unhold_seq, REG_SEQ_LEN(cap_v2_unhold_seq));
    if (cur_format == UVC_FMT_MJPEG) {
        XBYTE[REG_CAP_PATH_F04C] |= 0x02U;
        if (resume_cap != 0U)
            mjpeg_setup_atomic();
    } else {
        XBYTE[REG_CAP_PATH_F04C] &= (uint8_t)~0x02U;
        mjpeg_encoder_disable();
    }
    sharpness_apply();
    if (resume_cap != 0U)
        reg_apply_seq(cap_v2_resume_tail_seq, REG_SEQ_LEN(cap_v2_resume_tail_seq));
}

void video_aspect_reapply(void)
{
    uint8_t cap_active = video_capture_pause();

    scaler_window_apply();
    out_timing_apply(&out_timing);
    if (cap_active != 0U)
        video_capture_resume();
}

/* Poll HDMI RX packet IRQ bit 18 (AVI InfoFrame arrival, once per input frame). */
static uint8_t gl_avi_event(void) MS_SAMEBANK
{
    uint8_t hit;

    EA = 0;
    (void)XBYTE[RX_IRQ_PKT_STS];
    hit = XBYTE[RX_IRQ_PKT_STS + 2U] & 0x04U;
    if (hit != 0U) {
        XBYTE[RX_IRQ_PKT_CLR]      = 0x00U;
        XBYTE[RX_IRQ_PKT_CLR + 1U] = 0x00U;
        XBYTE[RX_IRQ_PKT_CLR + 2U] = 0x04U;
        XBYTE[RX_IRQ_PKT_CLR + 3U] = 0x00U;
    }
    EA = 1;
    return hit;
}

/* Write clamped OTG VTOTAL and strobe (0xF620[0]=1). */
static void gl_arm(uint16_t vtot) MS_SAMEBANK
{
    if (vtot < gl_min_vtot)
        vtot = gl_min_vtot;
    if (vtot > 4095U)
        vtot = 4095U;
    reg_write_le16(REG_OTG_VTOTAL, vtot);
    XBYTE[REG_OTG_STROBE] = 0x01U;
}

/* Convert signed 1/16-uframe interval to output lines using active mode clock/htotal. */
static int16_t gl_to_lines(int16_t e) MS_SAMEBANK
{
    uint8_t neg = 0U;
    uint16_t lines;

    if (e < 0) {
        neg = 1U;
        e = -e;
    }
    lines = (uint16_t)((((uint32_t)(uint16_t)e * gl_to_lines_q8) + 128UL) >> 8);
    return (neg != 0U) ? -(int16_t)lines : (int16_t)lines;
}

static void gl_update_params(uint8_t vtc_hi) MS_SAMEBANK
{
    uint16_t v16;
    uint16_t p;
    uint16_t p32;
    uint16_t in_wr;
    uint16_t nom;
    uint16_t ovf;
    uint8_t hi;

    if (vtc_hi >= 0x20U)
        return;
    v16 = ((uint16_t)(uint8_t)(vtc_hi << 3) << 8) | (gl_vtc_lo >> 5);
    if ((uint16_t)(v16 - 3750U) > (62500U - 3750U))
        return;
    /* Exact: p = vtc * 2 / 375 = v16 * 64 / 375 = v16 * (1/6 + 1/250). */
    hi = (uint8_t)(v16 >> 8);
    p = (uint16_t)(((v16 + 3U) / 6U) + hi + ((uint8_t)(hi + 16U) >> 5));
    gl_p = p;

    ovf = out_timing.vfreq;
    nom = (uint16_t)gl_to_lines((int16_t)((in_vfreq_x100 >= (uint16_t)(ovf + (ovf >> 1)))
                                          ? (uint16_t)(p << 1) : p));
    if (nom < gl_min_vtot || nom > 3072U)
        nom = out_timing.vtotal;
    gl_nom_vtot = nom;

    /* Active write time ~= 31/32 of input period; add 2x margin if slower than output read. */
    p32 = p >> GL_PHASE_SHIFT;
    in_wr = (uint16_t)(p - p32);
    gl_tgt = p32;
    if (in_wr > gl_out_rd) {
        in_wr -= gl_out_rd;
        if (in_wr < (p >> 2))
            gl_tgt += (uint16_t)(in_wr << 1);
    }
}

static void gl_on_output(uint8_t late) MS_SAMEBANK
{
    uint16_t dt;
    uint16_t p;
    uint16_t arm_vt;
    int16_t e;
    int16_t corr;
    uint8_t fl = gl_flags;

    if ((fl & GL_F_LOCKED) == 0U)
        goto arm_out;
    if (late != 0U)
        goto arm_nom;
    p = gl_p;
    if (p == 0U || ++gl_age > GL_MAX_AGE_FRAMES) {
        gl_flags = fl & (uint8_t)~GL_F_LOCKED;
    arm_out:
        arm_vt = out_timing.vtotal;
        goto do_arm;
    }
    dt = (uint16_t)(gl_now - gl_t_in);
    while (dt >= p)
        dt -= p;
    e = (int16_t)dt - (int16_t)gl_tgt;
    if (e < 0)
        e += (int16_t)p;
    if (e > (int16_t)(p >> 1))
        e -= (int16_t)p;
    corr = gl_to_lines(e);
    if (gl_settle != 0U) {
        gl_settle--;
        goto arm_nom;
    }
    if ((uint16_t)(corr + GL_BIG_LINES) > (uint16_t)(GL_BIG_LINES * 2)) {
        if ((fl & GL_F_BIG_OK) == 0U
            && ((fl & (GL_F_BIG | GL_F_NEW_IN)) != (GL_F_BIG | GL_F_NEW_IN))) {
            if ((fl & GL_F_BIG) == 0U)
                fl &= (uint8_t)~GL_F_NEW_IN;
            gl_flags = fl | GL_F_BIG;
            goto arm_nom;
        }
        {
            int16_t room = (int16_t)(gl_nom_vtot - gl_min_vtot);
            fl &= (uint8_t)~(GL_F_BIG | GL_F_BIG_OK);
            gl_settle = GL_SETTLE_FRAMES;
            if (corr > room) {
                if ((fl & GL_F_FIRST) == 0U && corr <= (int16_t)(room + (room << 1))) {
                    /* Catch up over up to 3 short frames instead of skipping an input frame. */
                    corr = room;
                    gl_settle = 0U;
                    fl |= GL_F_BIG_OK;
                } else {
                    corr = gl_to_lines(e - (int16_t)p);
                }
            }
            fl &= (uint8_t)~GL_F_FIRST;
        }
    } else {
        fl &= (uint8_t)~(GL_F_BIG | GL_F_BIG_OK | GL_F_FIRST);
        corr >>= 1;
    }
    gl_flags = fl;
    arm_vt = (uint16_t)((int16_t)gl_nom_vtot - corr);
    goto do_arm;

arm_nom:
    arm_vt = gl_nom_vtot;
do_arm:
    gl_arm(arm_vt);
}

/* Single-buffer (>1080p) software genlock: tracks input VSYNC via AVI InfoFrame
 * (0xEF80[18]) with MD_VTC fallback, and output VSYNC via REG_OTG_STROBE. */
static uint8_t video_genlock_poll(void) MS_SAMEBANK
{
    uint16_t uf;
    uint16_t vtc_lo;
    uint8_t vtc_hi;
    uint8_t late;
    uint8_t in_ev;

    if (video_running == 0U || frc_single_buf == 0U || signal_present == 0U
        || (XBYTE[REG_CAPTURE_CTL] & 0x03U) == 0U || dwc.dev_asleep != 0U) {
        if (gl_flags != 0U) {
            gl_flags = 0U;
            if (video_running != 0U)
                gl_arm(out_timing.vtotal);
        }
        return 0U;
    }

    uf = dwc3_soffn();
    EA = 0;
    vtc_lo = (uint16_t)XBYTE[RX_TIM_VCNT] | ((uint16_t)XBYTE[RX_TIM_VCNT + 1U] << 8);
    vtc_hi = XBYTE[RX_TIM_VCNT + 2U];
    (void)XBYTE[RX_TIM_VCNT + 3U];
    EA = 1;

    if (gl_flags == 0U) {
        gl_flags = GL_F_ACTIVE | GL_F_BIG_OK | GL_F_FIRST;
        gl_settle = 0U;
        gl_age = 0U;
        gl_uf = uf;
        gl_vtc_lo = vtc_lo;
        gl_nom_vtot = out_timing.vtotal;
        gl_min_vtot = (uint16_t)(out_timing.vactive + GL_MIN_BLANK_LINES);
        gl_p = 0U;
        (void)gl_avi_event();
        gl_update_params(vtc_hi);
        XBYTE[REG_OTG_STROBE] = 0x01U;
        return 1U;
    }

    late = ((uint16_t)((uf - gl_uf) & 0x3FFFU) > GL_LATE_UFRAMES) ? 1U : 0U;
    gl_uf = uf;
    gl_now = (uint16_t)(uf << 4);

    in_ev = 0U;
    if (gl_avi_event() != 0U) {
        gl_flags |= GL_F_AVI_SEEN;
        gl_t_avi = gl_now;
        in_ev = 1U;
    } else if ((gl_flags & GL_F_AVI_SEEN) != 0U
               && (uint16_t)(gl_now - gl_t_avi) >= GL_AVI_TIMEOUT_16UF) {
        gl_flags &= (uint8_t)~GL_F_AVI_SEEN;
    }

    if (vtc_lo != gl_vtc_lo) {
        gl_vtc_lo = vtc_lo;
        gl_update_params(vtc_hi);
        if ((gl_flags & GL_F_AVI_SEEN) == 0U)
            in_ev = 1U;
    }

    if (in_ev != 0U && late == 0U) {
        gl_t_in = gl_now;
        gl_age = 0U;
        gl_flags |= GL_F_NEW_IN | GL_F_LOCKED;
    }

    if ((XBYTE[REG_OTG_STROBE] & 0x01U) == 0U) {
        EA = 0;
        frame_count = 0U;
        EA = 1;
        gl_on_output(late);
    }
    return 1U;
}

/* Non-S OTG/capture stall watchdog + single-buffer 1440p genlock. */
void video_housekeeping_poll(void)
{
    uint16_t fc;
    uint16_t lim;
    uint16_t i;
    uint8_t fps;
    uint8_t gl_active;

    gl_active = video_genlock_poll();
    if (video_running == 0U || (XBYTE[REG_CAPTURE_CTL] & 0x03U) == 0U)
        return;
    fps = (stream_fps != 0U) ? stream_fps : 30U;
    lim = (uint16_t)(((uint16_t)(fps >> 1) + 400U) / (uint16_t)fps);
    EA = 0;
    fc = frame_count;
    if (fc > lim)
        frame_count = 0U;
    EA = 1;
    if (fc <= lim)
        return;
    if ((XBYTE[REG_OTG_STROBE] & 0x01U) != 0U) {
        for (i = STALL_POLLS; i != 0U; i--) {
            if (XBYTE[REG_CAP_ACT_F041] != 0U)
                break;
        }
        if (i == 0U) {
            gl_flags = 0U;
            video_capture_pause_hw();
            video_capture_resume();
        }
    }
    if (gl_active == 0U)
        XBYTE[REG_OTG_STROBE] = 0x01U;
}
