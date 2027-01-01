/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_ops.h"
#include "config.h"
#include "cfg.h"
#include "irq.h"
#include "dwc3.h"
#include "reg_hdmi_rx.h"
#include "board.h"
#include "uvc.h"
#include "video.h"
#include "video_internal.h"
#include "mjpeg.h"
#include "scaler.h"
#include "nosig_overlay.h"

#if MS_DEMO_HOOKS && MS_DEMO_PLL_BOOST
#include "spi.h"
#endif

#define OTG_STROBE_POLLS        50U
#define PIXCLK_MIN_10K          400U
#define PIXCLK_MAX_10K          60000U
#define SPLL_MIN_10K            400U
#define SPLL_MAX_10K            60000U
#define SPLL_REF_10K            2400UL
#define SPLL_VCO_MAX_10K        250000UL
#define SPLL_LOCK_POLLS         100U

/* Fixed 31-byte PLL5 preset for HDMI YUV420 input (0xD240..0xD25E). */
static const __code uint8_t spll5_preset[31] = {
    0x10U, 0x56U, 0xD0U, 0x20U, 0x10U, 0x01U, 0x31U, 0x00U,
    0x40U, 0x00U, 0x00U, 0x0EU, 0x00U, 0xFFU, 0x03U, 0x00U,
    0x00U, 0x21U, 0x00U, 0x02U, 0x00U, 0x04U, 0x07U, 0x00U,
    0x00U, 0x00U, 0x00U, 0x08U, 0x01U, 0x11U, 0x00U
};

static __xdata uint16_t pixel_clk_rate;
static __xdata uint16_t pll3_cur_10k;
#if MS_DEMO_HOOKS && MS_DEMO_SDRAM_PERSIST
volatile __xdata uint8_t demo_sdram_ready = 0U;
#endif

void pll_s_enable(uint8_t inst, uint8_t on)
{
    volatile __xdata uint8_t *bp;
    uint8_t gate;

    if (inst > 5U || inst == 4U)
        return;
    bp = &XBYTE[REG_SPLL_BASE + ((uint16_t)inst << 6)];
    gate = (uint8_t)(1U << inst);

    if (on != 0U) {
        bp[SPLL_OFF_CTL] &= (uint8_t)~0x07U;
        delay_units(10U);
        XBYTE[REG_CLK_GATE] |= gate;
        bp[SPLL_OFF_CTL1] |= 0x02U;
    } else {
        bp[SPLL_OFF_CTL] |= 0x07U;
        XBYTE[REG_CLK_GATE] &= (uint8_t)~gate;
        bp[SPLL_OFF_CTL1] &= (uint8_t)~0x02U;
    }
}

void pll_s_program(uint8_t inst, uint16_t clk_10k)
{
    volatile __xdata uint8_t *bp;
    uint16_t base;
    uint8_t sel = 0U;
    uint32_t vco = 0UL;
    uint8_t nint;
    uint32_t rem;
    uint32_t frac;
    uint8_t band;
    uint8_t retries;

    if (inst > 5U || inst == 4U)
        return;
    if (clk_10k < SPLL_MIN_10K || clk_10k > SPLL_MAX_10K)
        return;
    base = (uint16_t)(REG_SPLL_BASE + ((uint16_t)inst << 6));
    bp = &XBYTE[base];

    vco = (uint32_t)clk_10k << 8;
    for (sel = 7U; sel != 0U && vco >= SPLL_VCO_MAX_10K; sel--)
        vco >>= 1;

    nint = (uint8_t)(vco / SPLL_REF_10K);
    rem  = vco % SPLL_REF_10K;
    frac = (rem << 15) / 75UL;

    bp[SPLL_OFF_CTL1] &= (uint8_t)~0x40U;
    pll_s_enable(inst, 0U);

    bp[SPLL_OFF_NINT]      = nint;
    reg_write_le24(base + SPLL_OFF_FRAC, frac);
    if (frac != 0UL)
        bp[SPLL_OFF_FRAC_EN] |= 0x01U;
    else
        bp[SPLL_OFF_FRAC_EN] &= (uint8_t)~0x01U;

    band = (vco <= 148000UL) ? 0x10U : 0x20U;
    bp[SPLL_OFF_CTL]  = (bp[SPLL_OFF_CTL] & 0x0FU) | band;
    bp[SPLL_OFF_CTL3] = 0x20U;

    /* Clear FRAC_EN[5] after writing POSTDIV_SEL (matches silicon bring-up). */
    bp[SPLL_OFF_POSTDIV_SEL] = sel;
    bp[SPLL_OFF_FRAC_EN]    &= (uint8_t)~0x20U;
    bp[SPLL_OFF_CTL15]       = 0x00U;
    pll_s_enable(inst, 1U);
    bp[SPLL_OFF_CTL16]       = 0x01U;

    /* Bounded lock poll (+0x16[2] may stay 0 on low VCO or emulators). */
    for (retries = 0U; retries < SPLL_LOCK_POLLS; retries++) {
        if ((bp[SPLL_OFF_STATUS] & 0x07U) == 0x07U)
            break;
        delay_units(10U);
    }
}

void pll_s_fixed_5(void)
{
    XBYTE[REG_PIXCLK_DIV] |= 0x04U;
    XBYTE[REG_CLK_GATE]   |= 0x20U;
    xcopy_code(&XBYTE[REG_SPLL_BASE + (5U * REG_SPLL_STRIDE)], spll5_preset, 31U);
}

static void s_pll5_yuv420_sync(uint8_t on) MS_SAMEBANK
{
    if (on != 0U) {
        if ((XBYTE[REG_PIXCLK_DIV] & 0x04U) == 0U)
            pll_s_fixed_5();
        XBYTE[REG_CAPTURE_CTL] |= 0x10U;
    } else {
        XBYTE[REG_CAPTURE_CTL] &= (uint8_t)~0x10U;
        XBYTE[REG_PIXCLK_DIV]  &= (uint8_t)~0x04U;
        pll_s_enable(5U, 0U);
    }
}

void frame_rate_mode(uint16_t in_vf, uint16_t out_vf)
{
    uint8_t pm = XBYTE[XRAM_PATH_MODE];

    if ((pm & 0x0CU) != 0U) {
        XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x0EU] &= (uint8_t)~0x22U;
        XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x02U] &= (uint8_t)~0x80U;
    } else if (capture_freeze_en == 0U
               && ((pm & 0x02U) != 0U || ((pm & 0x10U) == 0U && in_vf > out_vf))) {
        XBYTE[REG_RX_F58E] |= 0x22U;
        XBYTE[REG_RX_F582] |= 0x80U;
    } else {
        XBYTE[REG_RX_F58E] &= (uint8_t)~0x22U;
        XBYTE[REG_RX_F582] &= (uint8_t)~0x80U;
        if ((pm & 0x10U) != 0U) {
            XBYTE[REG_S_NV12_UV_SDRAM + 0x0EU] &= (uint8_t)~0x22U;
            XBYTE[REG_S_NV12_UV_FE82] &= (uint8_t)~0x80U;
        }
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
    if (on != 0U) {
        XBYTE[REG_VIDEO_MUTE] |= 0x01U;
    } else {
        if (video_running != 0U && (XBYTE[XRAM_PATH_MODE] & 0x02U) != 0U)
            s_capture_ctl_apply();
        XBYTE[REG_VIDEO_MUTE] &= (uint8_t)~0x01U;
    }
}

void rx_interlace_set(uint8_t interlaced)
{
    uint8_t pm = XBYTE[XRAM_PATH_MODE];
    uint16_t base = ((pm & 0x0CU) != 0U) ? REG_S_MJPEG_SDRAM_BASE : 0xF580U;

    if (interlaced != 0U) {
        XBYTE[base + 0x02U] |= 0x40U;
        if ((pm & 0x10U) != 0U)
            XBYTE[REG_S_NV12_UV_FE82] |= 0x40U;
    } else {
        XBYTE[base + 0x02U] &= (uint8_t)~0x40U;
        if ((pm & 0x10U) != 0U)
            XBYTE[REG_S_NV12_UV_FE82] &= (uint8_t)~0x40U;
    }
}

uint8_t s_in_csc_val(void) MS_SAMEBANK
{
    uint8_t csc = 0x08U;

    if (rx_info.color_space == HDMI_RGB) {
        uint8_t lim = cfg_live.rgb_limit;
        if (lim == 2U) {
            csc = 0x09U;
        } else if (lim == 0U && cur_format != UVC_FMT_RGB24) {
            uint8_t q = rx_info.avi_q_yq & 0x03U;
            uint8_t vic = rx_info.vic;
            uint8_t hdmi_4k = (rx_info.video_format == 1U
                               && (uint8_t)(rx_info.hdmi_vic - 1U) < 4U) ? 1U : 0U;
            if (q == 2U || rx_info.hdmi_flag == 0U
                || (q == 0U && (vic == 1U || (vic == 0U && hdmi_4k == 0U))))
                csc = 0x09U;
        }
    }
    return csc;
}

static const __code uint8_t v3_cs_code_tbl[4] = { 0U, 2U, 1U, 3U };

void input_colour_format_apply(const __xdata struct hdmi_info *info,
                               const __xdata struct video_timing *meas)
{
    uint8_t code;

    xcopy((__xdata uint8_t *)&in_timing, (const __xdata uint8_t *)meas,
          (uint8_t)sizeof(in_timing));
    scale_in_pixclk_dc(info->color_depth);
    in_predec_4k = 0U;

    code = (info->color_space <= 3U) ? v3_cs_code_tbl[info->color_space] : 0U;

    XBYTE[REG_S_IN_FMT] = (XBYTE[REG_S_IN_FMT] & 0xFCU) | 0x10U | code;
    if (cur_format != UVC_FMT_YUY2 || raw_bypass_mode != 3U
#if MS_HAS_OVERLAY
        || overlay_active() != 0U
#endif
       ) {
        XBYTE[REG_S_IN_CSC] = s_in_csc_val();
    }

    /* Explicitly clear 0xF131[5] whenever not YUV420 to avoid stale latch state. */
    if (info->color_space == HDMI_YUV420) {
        XBYTE[REG_S_IN_WIN] |= 0x28U;
        s_pll5_yuv420_sync(1U);
        if (in_timing.hactive <= 2048U && in_timing.htotal <= 4096U) {
            in_timing.hactive    <<= 1;
            in_timing.htotal     <<= 1;
            in_timing.hoffset    <<= 1;
            in_timing.hsyncwidth <<= 1;
        }
    } else {
        XBYTE[REG_S_IN_WIN] = (XBYTE[REG_S_IN_WIN] | 0x08U) & (uint8_t)~0x20U;
        s_pll5_yuv420_sync(0U);
    }
}

static __xdata uint16_t s_otg_win[4];
static __xdata uint8_t  s_gl_flags;
static __xdata uint8_t  s_gl_settle;
static __xdata uint8_t  s_gl_age;
static __xdata uint16_t s_gl_uf;
static __xdata uint16_t s_gl_vtc_lo;
static __xdata uint16_t s_gl_nom_vtot;
static __xdata uint16_t s_gl_base_vtot;
static __xdata uint16_t s_gl_min_vtot;
static __xdata uint16_t s_gl_to_lines_q8;
static __xdata uint16_t s_gl_out_rd;
static __xdata uint16_t s_gl_tgt;
static __xdata uint16_t s_gl_now;
static __xdata uint16_t s_gl_t_avi;
static __xdata uint16_t s_gl_p;
static __xdata uint16_t s_gl_arm_vt;
static __xdata uint8_t  s_gl_arm_due;

static void otg_write_wins_s(void) MS_SAMEBANK
{
    xcopy(&XBYTE[REG_S_OTG_WIN1], (const __xdata uint8_t *)s_otg_win, 8U);
    xcopy(&XBYTE[REG_S_OTG_WIN2], (const __xdata uint8_t *)s_otg_win, 8U);
}

void out_timing_apply(const __xdata struct video_timing *t)
{
    uint16_t hs;
    uint16_t he;
    uint16_t vs;
    uint16_t ve;
    uint16_t otg_ht;
    uint16_t otg_vt;
    uint16_t vblank;
    uint8_t pm = XBYTE[XRAM_PATH_MODE];
    uint8_t half_h;

    if (t != &out_timing)
        xcopy((__xdata uint8_t *)&out_timing, (const __xdata uint8_t *)t,
              (uint8_t)sizeof(out_timing));

    hs = out_timing.hoffset;
    he = (uint16_t)(hs + out_timing.hactive);
    vs = out_timing.voffset;
    half_h = (((pm & 0x10U) != 0U
               && (out_timing.hactive > 1920U || (out_timing.hactive == 1920U && stream_fps > 60U)))
              || (cur_format == UVC_FMT_MJPEG && out_timing.hactive >= 4096U)) ? 1U : 0U;
    if (half_h != 0U) {
        /* Stock dual-pixel halves only htotal and hactive; hoffset and hsync stay unhalved. */
        otg_ht = out_timing.htotal >> 1;
        he     = (uint16_t)(hs + (out_timing.hactive >> 1));
    } else {
        otg_ht = out_timing.htotal;
    }

    if ((pm & 0x10U) != 0U) {
        /* NV12 appends vactive/2 UV lines + 7-line active tail (matches silicon). */
        uint16_t va2 = out_timing.vactive >> 1;
        otg_vt = (uint16_t)(out_timing.vtotal + va2);
        ve = (uint16_t)(vs + out_timing.vactive + va2 + 7U);
        if (otg_vt < (uint16_t)(ve + 4U))
            otg_vt = (uint16_t)(ve + 4U);
    } else {
        otg_vt = out_timing.vtotal;
        ve = (uint16_t)(vs + out_timing.vactive);
    }

    s_gl_flags = 0U;
    s_gl_base_vtot = otg_vt;
    s_gl_arm_vt = otg_vt;
    s_gl_min_vtot = ((uint16_t)(ve + 8U) < otg_vt)
                  ? (uint16_t)(ve + 8U)
                  : (uint16_t)(ve + 1U);
    if (out_timing.htotal != 0U && pixel_clk_rate != 0U) {
        uint16_t q8 = (uint16_t)((20UL * (uint32_t)pixel_clk_rate + (out_timing.htotal >> 1))
                                 / (uint32_t)out_timing.htotal);
        s_gl_to_lines_q8 = (q8 != 0U) ? q8 : 135U;
        s_gl_out_rd = (uint16_t)(((uint32_t)(ve - vs) << 8) / (uint32_t)s_gl_to_lines_q8);
    } else {
        s_gl_to_lines_q8 = 135U;
        s_gl_out_rd = 2048U;
    }

    s_otg_win[0] = hs;
    s_otg_win[1] = he;
    s_otg_win[2] = vs;
    s_otg_win[3] = ve;
    otg_write_wins_s();

    vblank = (otg_vt >= ve) ? (uint16_t)(otg_vt - ve) : 0U;
    reg_write_le16(REG_S_OTG_HTOTAL, otg_ht);
    reg_write_le16(REG_S_OTG_VTOTAL, otg_vt);
    reg_write_le16(REG_S_OTG_HSYNC,  out_timing.hsyncwidth);
    reg_write_le16(REG_S_OTG_VSYNC,  out_timing.vsyncwidth);
    reg_write_le16(REG_S_OTG_VEND,   ve);
    reg_write_le16(REG_S_OTG_VBLANK, vblank);
}

void s_capture_ctl_apply(void)
{
    uint8_t pm = XBYTE[XRAM_PATH_MODE];

    /* Preserve bit 3 (hardware sync/mux) and bits [6:4]; clear run bits [7,1:0]. */
    XBYTE[REG_CAPTURE_CTL] = (XBYTE[REG_CAPTURE_CTL] & (uint8_t)~0x83U) | 0x08U;
    if (pm == 0x20U) {
        XBYTE[REG_S_PATH_F06C]  = 0x07U;
        return;
    }
    if (av_muted == 0U && (pm & 0x02U) != 0U)
        XBYTE[REG_CAPTURE_CTL] |= (capture_freeze_en != 0U) ? 0x03U : 0x83U;
    if ((pm & 0x11U) != 0U)
        XBYTE[REG_CAPTURE_CTL] |= 0x03U;
}

static void s_win_toggle(uint8_t on) MS_SAMEBANK
{
    uint8_t pm = XBYTE[XRAM_PATH_MODE];

    if (pm == 0x20U)
        return;
    if ((pm & 0x0CU) != 0U) {
        if (on != 0U) {
            XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x01U] |= 0x01U;
            XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x0BU] |= 0x80U;
        } else {
            XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x01U] &= (uint8_t)~0x01U;
            XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x0BU] &= (uint8_t)~0x80U;
        }
        return;
    }
    if (on != 0U) {
        XBYTE[REG_RX_F581] |= 0x01U;
        XBYTE[REG_RX_F58B] |= 0x80U;
        if ((pm & 0x10U) != 0U) {
            XBYTE[REG_S_NV12_UV_SDRAM + 0x01U] |= 0x01U;
            XBYTE[REG_S_NV12_UV_SDRAM + 0x0BU] |= 0x80U;
        }
    } else {
        XBYTE[REG_RX_F581] &= (uint8_t)~0x01U;
        XBYTE[REG_RX_F58B] &= (uint8_t)~0x80U;
        if ((pm & 0x10U) != 0U) {
            XBYTE[REG_S_NV12_UV_SDRAM + 0x01U] &= (uint8_t)~0x01U;
            XBYTE[REG_S_NV12_UV_SDRAM + 0x0BU] &= (uint8_t)~0x80U;
        }
    }
}

static void s_sdram_f500_sync(void) MS_SAMEBANK
{
    uint8_t tries;
    uint8_t p;

    for (tries = 0U; tries < 4U; tries++) {
        XBYTE[REG_RX_BLOCK] |= 0x01U;
        for (p = 0U; p < 20U; p++) {
            if ((XBYTE[REG_RX_BLOCK] & 0x01U) == 0U)
                return;
            spin2(1U);
        }
        /* F500[0] wedged at 1: pulse SDRAM clock/reset (F00B[6]/F003[6]) and re-enable PHY. */
        EA = 0;
        XBYTE[REG_USB_RST_CTL] &= (uint8_t)~0x40U;
        XBYTE[REG_SYS_F003]    &= (uint8_t)~0x40U;
        EA = 1;
        spin2(1U);
        EA = 0;
        XBYTE[REG_SYS_F003]    |= 0x40U;
        XBYTE[REG_USB_RST_CTL] |= 0x40U;
        EA = 1;
        spin2(2U);
        XBYTE[REG_SDRAM_TAP_TEST] |= 0x01U;
        spin2(2U);
    }
}

static void s_win_rearm(void) MS_SAMEBANK
{
    s_win_toggle(0U);
#if MS_DEMO_HOOKS
    pll_s_program(2U, 20000U);
    (void)source_scan();
    XBYTE[REG_SDRAM_TAP_TEST] |= 0x01U;
    XBYTE[REG_RX_BLOCK] |= 0x01U;
#else
    s_sdram_f500_sync();
#endif
    s_win_toggle(1U);
}

static void s_pll3_set(uint16_t pclk) MS_SAMEBANK
{
    if (pll3_cur_10k != pclk) {
        pll_s_program(3U, pclk);
        pll3_cur_10k = pclk;
    }
}

void s_otg_strobe_wait(void) MS_SAMEBANK
{
    uint8_t p;

    if ((XBYTE[REG_SYS_F004] & 0x01U) == 0U) {
        XBYTE[REG_SCALER_STROBE] &= (uint8_t)~0x01U;
        return;
    }
    XBYTE[REG_SCALER_STROBE] |= 0x01U;
    XBYTE[REG_OTG_STROBE]    |= 0x01U;
    for (p = 0U; p < OTG_STROBE_POLLS; p++) {
        if ((XBYTE[REG_OTG_STROBE] & 0x01U) == 0U)
            break;
        delay_units(1U);
    }
}

static void s_mjpeg_setup_atomic(uint8_t clear_f04c, uint8_t post_or) MS_SAMEBANK
{
    if (clear_f04c != 0U)
        XBYTE[REG_CAP_PATH_F04C] &= 0xF8U;
    mjpeg_encoder_setup(out_timing.hactive, out_timing.vactive, uvc_qtab_req);
#if !MS_DEMO_HOOKS
    EA = 0;
    if (stream_live == 0U || vs_dirty != 0U || video_stop_pending != 0U) {
        EA = 1;
        mjpeg_encoder_disable();
        return;
    }
    if (post_or != 0U)
        XBYTE[REG_CAP_PATH_F04C] |= post_or;
    EA = 1;
#else
    if (post_or != 0U)
        XBYTE[REG_CAP_PATH_F04C] |= post_or;
#endif
}

void pixclk_set_s_10k(uint16_t clk_10k)
{
    if (clk_10k < PIXCLK_MIN_10K)
        clk_10k = PIXCLK_MIN_10K;
    if (clk_10k > PIXCLK_MAX_10K)
        clk_10k = PIXCLK_MAX_10K;
    pixel_clk_rate = clk_10k;
    s_pll3_set(pixel_clk_rate);
}

/* Matches scaler_apply_state() transparent RGB24 bypass condition (0xF136=0x0C). */
uint8_t s_rgb24_bypass_active(void)
{
    uint8_t pu_neutral;

#if MS_HAS_OVERLAY
    if (overlay_active() != 0U)
        return 0U;
#endif
    if (cur_format != UVC_FMT_RGB24)
        return 0U;
    if (raw_bypass_mode != 0U)
        return 1U;
    pu_neutral = (pu_val[0] == 50U && pu_val[1] == 50U
               && pu_val[2] == 50U && pu_val[3] == 50U) ? 1U : 0U;
    return (XBYTE[XRAM_PATH_MODE] == 0x20U && pu_neutral != 0U
            && cfg_live.rgb_limit != 2U) ? 1U : 0U;
}

void s_rgb24_bypass_sync_pu(uint8_t b, uint8_t c, uint8_t h, uint8_t s)
{
    uint16_t tol;
    uint8_t want_bp = 0U;

    if (video_running == 0U || cur_format != UVC_FMT_RGB24 || raw_bypass_mode != 0U)
        return;
    tol = (cfg_live.low_latency != 0U) ? 150U : 29U;
    if (signal_present != 0U
        && rx_info.color_space == HDMI_RGB
        && (in_timing.polarity & 1U) != 0U
        && in_timing.hactive == out_timing.hactive
        && in_timing.vactive == out_timing.vactive
        && (uint16_t)(in_vfreq_x100 - out_timing.vfreq + tol) <= (uint16_t)(tol << 1)
        && cfg_live.rgb_limit != 2U
        && b == 50U && c == 50U && h == 50U && s == 50U)
        want_bp = 1U;
    if (want_bp != ((XBYTE[XRAM_PATH_MODE] == 0x20U) ? 1U : 0U))
        uvc_mark_vs_dirty();
}

static const __code struct reg8_op vid_s_pre_seq[] = {
    REG8_SET(REG_S_MJPEG_TICK_F151, 0xFFU),
    REG8_W(REG_S_MJPEG_TICK_F150, 0x40U),
    REG8_SET(REG_SYS_GATE, 0x20U),
    REG8_SET(REG_DDC_PAD_F016, 0x40U),
    REG8_CLR(REG_SYS_F008, 0x04U),
    REG8_SET(REG_CLK_GATE, 0x3FU),
};

static const __code struct reg8_op vid_s_win_init_seq[] = {
    REG8_SET(REG_FRONT_F056, 0x01U),
    REG8_W(REG_RX_WIN3_START,      0x00U),
    REG8_W(REG_RX_WIN3_START + 1U, 0x00U),
    REG8_W(REG_RX_WIN3_START + 2U, 0x18U),
    REG8_W(REG_RX_WIN3_END,        0xFFU),
    REG8_W(REG_RX_WIN3_END + 1U,   0xFFU),
    REG8_W(REG_RX_WIN3_END + 2U,   0x1FU),
};

void video_hw_pre_rx_init(void)
{
    pixel_clk_rate = 16000U;
    reg_apply_seq(vid_s_pre_seq, REG_SEQ_LEN(vid_s_pre_seq));
    s_pll3_set(pixel_clk_rate);
    pll_s_program(2U, 20000U);
}

void video_hw_post_rx_init(void)
{
    (void)source_scan();
    reg_apply_seq(vid_s_win_init_seq, REG_SEQ_LEN(vid_s_win_init_seq));
}

void video_hw_idle_park(void)
{
    XBYTE[REG_CLK_GATE] |= 0x3FU;
    /* Gate PLL2/PLL3 off after initial SDRAM calibration until a stream starts. */
    pll_s_enable(2U, 0U);
    pll_s_enable(3U, 0U);
    pll3_cur_10k = 0U;
}

static const __code struct reg8_op vid_s_rst_pre_seq[] = {
    REG8_CLR(REG_SYS_F008, 0x04U),
    REG8_CLR(REG_CAP_PATH_F04C, 0x07U),
    REG8_CLR(REG_CAP_WIN_F04D, 0x60U),
    REG8_CLR(REG_CAPTURE_CTL, 0x83U),
};

static const __code struct reg8_op vid_s_rst_mid_seq[] = {
    REG8_W(REG_PATH_STATE, 0x23U),
    REG8_CLR(REG_UNIT_OFF, 0x01U),
#if MS_DEMO_HOOKS
    REG8_SET(REG_RX_BLOCK, 0x01U),
#endif
    REG8_CLR(REG_CAP_HOLD_F050, 0x01U),
};

void s_cap_win_strobe(void) MS_SAMEBANK
{
    s_capture_ctl_apply();
    XBYTE[REG_CAP_WIN_F04D] |= 0x60U;
    s_otg_strobe_wait();
}

static void s_mjpeg_arm(uint8_t run_bit) MS_SAMEBANK
{
    s_mjpeg_setup_atomic(1U, (((XBYTE[XRAM_PATH_MODE] & 0x0CU) != 0U) ? 0x06U : 0x02U) | run_bit);
}

uint8_t video_restart_begin(__xdata uint8_t *settle_ms)
{
    uint8_t st;
#if !MS_DEMO_HOOKS
    uint16_t in_fps;
    uint8_t saved_f008;
#endif
    uint16_t saved_pclk;
#if MS_HAS_OVERLAY
    uint8_t ovl_pre;
#endif

    st = (uint8_t)((XBYTE[REG_VIDEO_MUTE] << 7) | (XBYTE[REG_TST_PAT_SEL] & 0x1FU));
#if MS_TX_CTRL_CAPABLE
    if (tx_ctrl.cap_blank_en != 0U) {
        video_mute_set(1U);
    } else
#endif
    {
        XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
        XBYTE[REG_VIDEO_MUTE]  |= 0x01U;
    }

#if !MS_DEMO_HOOKS
    saved_f008 = XBYTE[REG_SYS_F008] & 0x04U;
#endif
    reg_apply_seq(vid_s_rst_pre_seq, REG_SEQ_LEN(vid_s_rst_pre_seq));
    mjpeg_encoder_disable();

    saved_pclk = (pixel_clk_rate != 0U) ? pixel_clk_rate : 16000U;
#if MS_HAS_OVERLAY
    ovl_pre = overlay_active();
    s_pll3_set((ovl_pre != 0U && saved_pclk >= 30000U) ? 16000U : saved_pclk);
#else
    s_pll3_set(saved_pclk);
#endif
#if MS_DEMO_HOOKS && MS_DEMO_SDRAM_PERSIST
    if (demo_sdram_ready == 0U)
        pll_s_program(2U, 20000U);
#elif MS_DEMO_HOOKS
    pll_s_program(2U, 20000U);
#else
    if (osd_sdram_awake == 0U && (XBYTE[REG_CLK_GATE] & 0x04U) == 0U)
        pll_s_program(2U, 20000U);
#endif
    s_pll5_yuv420_sync((rx_info.color_space == HDMI_YUV420 && signal_present != 0U) ? 1U : 0U);

    EA = 0;
    XBYTE[REG_SYS_F003]    |= 0xFCU;
    XBYTE[REG_USB_RST_CTL] |= 0xFCU;
    XBYTE[REG_SYS_F004]     = (XBYTE[REG_SYS_F004] & (uint8_t)~0x10U) | 0x6FU;
    XBYTE[REG_SYS_F00C]     = (XBYTE[REG_SYS_F00C] & (uint8_t)~0x04U) | 0x7BU;
    EA = 1;

    f5ed_f5cf_enable(1U);
#if !MS_DEMO_HOOKS
    /* Calibrate SDRAM PHY/tap before scaler_window_apply() Fill DMA, then sync
     * REG_RX_BLOCK[0] (resetting SDRAM controller via F00B[6]/F003[6] if wedged). */
    if (osd_sdram_awake == 0U)
        (void)source_scan();
    reg_apply_seq(vid_s_rst_mid_seq, REG_SEQ_LEN(vid_s_rst_mid_seq));
    s_sdram_f500_sync();
#else
    reg_apply_seq(vid_s_rst_mid_seq, REG_SEQ_LEN(vid_s_rst_mid_seq));
#endif
    /* Re-program OTG/scaler/VEHC/PU with clocks and resets up so stop->restart latches cleanly. */
    scaler_window_apply();
#if !MS_DEMO_HOOKS
    if ((XBYTE[XRAM_PATH_MODE] & 0x40U) != 0U)
        s_direct_mjpeg_vtotal_adjust();
#endif
    XBYTE[REG_PIC_F6B5] &= (uint8_t)~0x02U;
    XBYTE[REG_PIC_F6B4]  = 0x7AU;
    vehc_apply_pu(0x0FU, pu_val);
    vehc_range_apply();
    if ((XBYTE[XRAM_PATH_MODE] & 0x0CU) != 0U) {
        EA = 0;
        XBYTE[REG_SYS_F004] |= 0x10U;
        XBYTE[REG_SYS_F00C] |= 0x04U;
        EA = 1;
    }
    out_timing_apply(&out_timing);
#if MS_DEMO_HOOKS
    XBYTE[REG_SYS_F008]      &= (uint8_t)~0x04U;
    XBYTE[REG_CAP_PATH_F04C] &= (uint8_t)~0x07U;
    XBYTE[REG_CAP_WIN_F04D]  &= 0x9FU;
    XBYTE[REG_CAPTURE_CTL]   &= (uint8_t)~0x83U;
    mjpeg_encoder_disable();
#if MS_DEMO_SDRAM_PERSIST
    if (demo_sdram_ready == 0U) {
        s_win_rearm();
        demo_sdram_ready = 1U;
    } else {
        XBYTE[REG_RX_BLOCK] |= 0x01U;
        XBYTE[REG_RX_F581]  |= 0x01U;
        XBYTE[REG_RX_F58B]  |= 0x80U;
    }
#else
    s_win_rearm();
#endif
    demo_on_stream_start();
#else
    s_win_rearm();
#if MS_HAS_OVERLAY
    if (ovl_pre != 0U) {
        XBYTE[REG_RX_F510] &= (uint8_t)~0x08U;
        overlay_draw_now();
        s_pll3_set(saved_pclk);
    }
#endif
    if (saved_f008 != 0U)
        XBYTE[REG_SYS_F008] |= 0x04U;
    EA = 0;
    if (stream_live == 0U || vs_dirty != 0U || video_stop_pending != 0U) {
        EA = 1;
        *settle_ms = 0U;
        return st;
    }
    EA = 1;
#endif

    if (cur_format == UVC_FMT_MJPEG)
        s_mjpeg_arm(0U);

    s_capture_ctl_apply();
    XBYTE[REG_CAP_WIN_F04D] |= 0x60U;
#if MS_DEMO_HOOKS
    s_otg_strobe_wait();
    if (cur_format == UVC_FMT_MJPEG) {
        s_mjpeg_arm(1U);
    } else {
        XBYTE[REG_CAP_PATH_F04C] |= 0x01U;
    }
    *settle_ms = 0U;
    return st;
#else
    if (cur_format == UVC_FMT_MJPEG
        && (signal_present == 0U
#if MS_HAS_OVERLAY
            || ovl_pre != 0U
#endif
           )) {
        s_mjpeg_arm(1U);
    } else {
        XBYTE[REG_CAP_PATH_F04C] |= 0x01U;
    }
    s_otg_strobe_wait();
#if MS_HAS_OVERLAY
    if (ovl_pre != 0U && overlay_ready() != 0U) {
        *settle_ms = 0U;
        return st;
    }
#endif

    in_fps = in_vfreq_x100 / 100U;
    *settle_ms = (uint8_t)(clamp_settle_ms(in_fps, 50U)
                           + clamp_settle_ms((uint16_t)stream_fps, 100U));
    return st;
#endif
}

static const __code struct reg8_op vid_stop_pre_seq[] = {
    REG8_SET(REG_VIDEO_MUTE, 0x01U),
    REG8_CLR(REG_CAP_WIN_F04D, 0x60U),
    REG8_CLR(REG_CAPTURE_CTL, 0xF3U),
    REG8_CLR(REG_CAP_PATH_F04C, 0x07U),
    REG8_CLR(REG_SYS_F008, 0x04U),
    REG8_CLR(REG_RX_SYS_F065, 0x01U),
    REG8_CLR(REG_S_SC_F660, 0x01U),
    REG8_RMW(REG_S_PATH_F06C, 0x01U, 0x06U),
    REG8_SET(REG_S_PATH_F06D, 0x20U),
    REG8_CLR(REG_S_PATH_F06E, 0x07U),
    REG8_CLR(REG_S_PATH_F06F, 0x0FU),
    REG8_CLR(REG_S_IN_OUT, 0x0CU),
    REG8_W(REG_RX_F5BF, 0x00U),
};

static const __code struct reg8_op vid_stop_mid_seq[] = {
    REG8_SET(REG_CAP_HOLD_F050, 0x01U),
#if !MS_HAS_HDMI_TX
    REG8_CLR(REG_USB_RST_CTL, 0x20U),
#endif
    REG8_SET(REG_SDRAM_TAP_TEST, 0x01U),
    REG8_W(REG_PATH_STATE, 0x32U),
    REG8_SET(REG_UNIT_OFF, 0x01U),
};

static const __code struct reg8_op cap_pause_seq[] = {
    REG8_CLR(REG_CAP_WIN_F04D, 0x60U),
    REG8_CLR(REG_CAPTURE_CTL, 0x83U),
    REG8_CLR(REG_CAP_PATH_F04C, 0x01U),
    REG8_SET(REG_CAP_HOLD_F050, 0x01U),
    REG8_CLR(REG_USB_RST_CTL, 0x80U),
    REG8_CLR(REG_SYS_F00C, 0x01U),
};

void video_path_stop(void)
{
    video_restarting = 0U;
    overlay_exit();
#if MS_DEMO_HOOKS && MS_DEMO_ON_STREAM_STOP
    demo_on_stream_stop();
#endif
    reg_apply_seq(vid_stop_pre_seq, REG_SEQ_LEN(vid_stop_pre_seq));
    s_sdram_win_disable_all();
    mjpeg_encoder_disable();
#if MS_DEMO_HOOKS && MS_DEMO_SDRAM_PERSIST
    XBYTE[REG_CAP_HOLD_F050] |= 0x01U;
    if (demo_sdram_ready != 0U) {
        EA = 0;
        XBYTE[REG_USB_RST_CTL] &= 0x7FU;
        XBYTE[REG_SYS_F00C]    &= 0xFEU;
        EA = 1;
        return;
    }
#endif
    reg_apply_seq(vid_stop_mid_seq, REG_SEQ_LEN(vid_stop_mid_seq));
    delay_units(5U);
    /* Power down video PLL2/PLL3 while preserving 0xF00D (UAC audio), HDMI TX PHY,
     * and SDRAM refresh when a live SDRAM OSD banner is resident or uploading. */
    pll_s_enable(3U, 0U);
    pll3_cur_10k = 0U;
#if MS_DEMO_HOOKS
    f5ed_f5cf_enable(0U);
    pll_s_enable(2U, 0U);
    EA = 0;
#if MS_HAS_HDMI_TX
    XBYTE[REG_USB_RST_CTL] &= 0x27U;
#else
    XBYTE[REG_USB_RST_CTL] &= 0x07U;
#endif
    XBYTE[REG_SYS_F003]    &= 0x07U;
    XBYTE[REG_SYS_F00C]    &= 0xA0U;
    XBYTE[REG_SYS_F004]    &= 0xA0U;
    EA = 1;
#else
    {
        uint8_t keep;

        /* Gate REG_SYS_F003[6] atomically under EA=0 before powering down SDRAM PHY/PLL2
         * so a concurrent usb_isr live-OSD BEGIN always sees bit 6 == 0 and requests wake. */
        EA = 0;
        keep = (osd_live_valid != 0U || osd_rx_armed != 0U) ? 0x40U : 0x00U;
        if (keep == 0U)
            osd_sdram_awake = 0U;
#if MS_HAS_HDMI_TX
        XBYTE[REG_USB_RST_CTL] &= (uint8_t)(0x27U | keep);
#else
        XBYTE[REG_USB_RST_CTL] &= (uint8_t)(0x07U | keep);
#endif
        XBYTE[REG_SYS_F003]    &= (uint8_t)(0x07U | keep);
        XBYTE[REG_SYS_F00C]    &= 0xA0U;
        XBYTE[REG_SYS_F004]    &= 0xA0U;
        EA = 1;
        if (keep == 0U) {
            f5ed_f5cf_enable(0U);
            pll_s_enable(2U, 0U);
        }
    }
#endif
}

void video_capture_pause_hw(void)
{
    reg_apply_seq(cap_pause_seq, REG_SEQ_LEN(cap_pause_seq));
}

void video_capture_resume(void)
{
    uint8_t mj = (XBYTE[XRAM_PATH_MODE] & 0x0CU) ? 1U : 0U;

    s_cap_unhold_clk(mj);
    if (cur_format == UVC_FMT_MJPEG) {
        XBYTE[REG_CAP_PATH_F04C] = (XBYTE[REG_CAP_PATH_F04C] & (uint8_t)~0x06U)
                                 | ((mj != 0U) ? 0x07U : 0x03U);
    } else {
        XBYTE[REG_CAP_PATH_F04C] |= 0x01U;
    }
    s_cap_win_strobe();
}

#if !MS_DEMO_HOOKS
#define S_GL_PHASE_SHIFT        5U
#define S_GL_BIG_LINES          8
#define S_GL_SETTLE_FRAMES      2U
#define S_GL_LATE_UFRAMES       2U
#define S_GL_MAX_AGE_FRAMES     12U
#define S_GL_AVI_TIMEOUT_16UF   12800U

#define S_GL_F_BIG              0x01U
#define S_GL_F_BIG_OK           0x02U
#define S_GL_F_FIRST            0x04U
#define S_GL_F_NEW_IN           0x08U
#define S_GL_F_AVI_SEEN         0x10U
#define S_GL_F_ARM_PEND         0x20U
#define S_GL_F_LOCKED           0x40U
#define S_GL_F_ACTIVE           0x80U

static int16_t s_gl_to_lines(int16_t e) MS_SAMEBANK
{
    uint8_t neg = 0U;
    uint16_t lines;

    if (e < 0) {
        neg = 1U;
        e = -e;
    }
    lines = (uint16_t)((((uint32_t)(uint16_t)e * s_gl_to_lines_q8) + 128UL) >> 8);
    return (neg != 0U) ? -(int16_t)lines : (int16_t)lines;
}

static uint8_t s_gl_is_2to1(void) MS_SAMEBANK
{
    uint16_t ovf = out_timing.vfreq;

    return (in_vfreq_x100 >= (uint16_t)(ovf + (ovf >> 1))) ? 1U : 0U;
}

static void s_gl_update_params(uint8_t vtc_hi) MS_SAMEBANK
{
    uint16_t v16;
    uint16_t p;
    uint16_t p32;
    uint16_t in_wr;
    uint16_t nom;
    uint8_t hi;

    if (vtc_hi >= 0x20U)
        return;
    v16 = ((uint16_t)(uint8_t)(vtc_hi << 3) << 8) | (s_gl_vtc_lo >> 5);
    if ((uint16_t)(v16 - 3750U) > (62500U - 3750U))
        return;
    hi = (uint8_t)(v16 >> 8);
    p = (uint16_t)(((v16 + 3U) / 6U) + hi + ((uint8_t)(hi + 16U) >> 5));
    s_gl_p = p;

    nom = (uint16_t)s_gl_to_lines((int16_t)((s_gl_is_2to1() != 0U) ? (uint16_t)(p << 1) : p));
    if (nom < s_gl_min_vtot || nom > 4095U)
        nom = s_gl_base_vtot;
    s_gl_nom_vtot = nom;

    p32 = p >> S_GL_PHASE_SHIFT;
    in_wr = (uint16_t)(p - p32);
    s_gl_tgt = p32;
    if (in_wr > s_gl_out_rd) {
        in_wr -= s_gl_out_rd;
        if (in_wr < (p >> 2))
            s_gl_tgt += (uint16_t)(in_wr << 1);
    }
}

static void s_gl_on_output(void) MS_SAMEBANK
{
    uint16_t p;
    uint16_t arm_vt;
    int16_t e;
    int16_t corr;
    uint8_t fl = s_gl_flags;

    if ((fl & S_GL_F_LOCKED) == 0U)
        goto arm_out;
    p = s_gl_p;
    if (p == 0U || ++s_gl_age > S_GL_MAX_AGE_FRAMES) {
        s_gl_flags = fl & (uint8_t)~S_GL_F_LOCKED;
    arm_out:
        arm_vt = s_gl_base_vtot;
        goto do_arm;
    }
    e = gl_t1_phase_err(p, s_gl_tgt);
    corr = s_gl_to_lines(e);
    if (s_gl_settle != 0U) {
        s_gl_settle--;
        goto arm_nom;
    }
    if ((uint16_t)(corr + S_GL_BIG_LINES) > (uint16_t)(S_GL_BIG_LINES * 2)) {
        if ((fl & S_GL_F_BIG_OK) == 0U
            && ((fl & (S_GL_F_BIG | S_GL_F_NEW_IN)) != (S_GL_F_BIG | S_GL_F_NEW_IN))) {
            if ((fl & S_GL_F_BIG) == 0U)
                fl &= (uint8_t)~S_GL_F_NEW_IN;
            s_gl_flags = fl | S_GL_F_BIG;
            goto arm_nom;
        }
        {
            int16_t room = (int16_t)(s_gl_nom_vtot - s_gl_min_vtot);
            fl &= (uint8_t)~(S_GL_F_BIG | S_GL_F_BIG_OK);
            s_gl_settle = S_GL_SETTLE_FRAMES;
            if (corr > room) {
                if ((fl & S_GL_F_FIRST) == 0U && corr <= (int16_t)(room + (room << 1))) {
                    corr = room;
                    s_gl_settle = 0U;
                    fl |= S_GL_F_BIG_OK;
                } else {
                    corr = s_gl_to_lines(e - (int16_t)p);
                }
            }
            fl &= (uint8_t)~S_GL_F_FIRST;
        }
    } else {
        fl &= (uint8_t)~(S_GL_F_BIG | S_GL_F_BIG_OK | S_GL_F_FIRST);
        corr >>= 1;
    }
    s_gl_flags = fl;
    arm_vt = (uint16_t)((int16_t)s_gl_nom_vtot - corr);
    goto do_arm;

arm_nom:
    arm_vt = s_gl_nom_vtot;
do_arm:
    if (arm_vt < s_gl_min_vtot)
        arm_vt = s_gl_min_vtot;
    {
        uint16_t hi = (uint16_t)(s_gl_nom_vtot + (s_gl_nom_vtot >> 2));
        if (arm_vt > hi)
            arm_vt = hi;
    }
    if (arm_vt != s_gl_arm_vt) {
        /* Shrinking VTOTAL after an extended VBLANK must wait past the +25% VBLANK
         * (~50% of active readout) in 250 us ticks (uf >> 1) so v_cnt never misses. */
        uint8_t w = (arm_vt < s_gl_arm_vt)
                  ? (uint8_t)((uint8_t)(s_gl_out_rd >> 6) + 8U)
                  : 4U;
        s_gl_arm_vt = arm_vt;
        s_gl_arm_due = (uint8_t)((uint8_t)(s_gl_uf >> 1) + w);
        s_gl_flags |= S_GL_F_ARM_PEND;
    }
}

static void s_watchdog_poll(uint8_t gl_on) MS_SAMEBANK
{
    uint16_t fc;
    uint16_t lim;
    uint16_t i;
    uint8_t fps;

    fps = (stream_fps != 0U) ? stream_fps : 30U;
#if MS_HAS_OVERLAY
    /* The overlay pixel clock cap runs 4K at ~20 fps regardless of stream_fps; do not
     * mistake that slower cadence for a stall. */
    if (cur_format == UVC_FMT_MJPEG && overlay_active() != 0U && fps > 15U)
        fps = 15U;
#endif
    lim = (uint16_t)(((uint16_t)(fps >> 1) + 400U) / (uint16_t)fps);
    EA = 0;
    fc = frame_count;
    if (fc > lim)
        frame_count = 0U;
    EA = 1;
    if (fc <= lim)
        return;
    if ((XBYTE[REG_OTG_STROBE] & 0x01U) != 0U) {
        for (i = (MS_CPU_MHZ == 48U) ? 2856U : 1428U; i != 0U; i--) {
            if (XBYTE[REG_CAP_ACT_F041] != 0U)
                break;
        }
        if (i == 0U) {
            s_gl_flags = 0U;
            if (cur_format == UVC_FMT_MJPEG) {
                /* The MJPEG encoder does not survive a live pause/resume. */
                uvc_mark_vs_dirty();
                return;
            }
            video_capture_pause_hw();
            video_capture_resume();
        }
    }
    if (gl_on == 0U && (XBYTE[REG_SYS_F004] & 0x01U) != 0U)
        XBYTE[REG_OTG_STROBE] = 0x01U;
}

/* S-series low-latency software genlock + OTG/capture stall watchdog. */
void video_housekeeping_poll(void)
{
    uint16_t uf;
    uint16_t out_vf;
    uint8_t late;
    uint8_t ev;
    uint8_t pm = XBYTE[XRAM_PATH_MODE];
    uint8_t s_ll_active = 0U;

    if (cfg_live.low_latency != 0U && video_running != 0U && signal_present != 0U
        && (in_timing.polarity & 1U) != 0U && (XBYTE[REG_CAPTURE_CTL] & 0x03U) != 0U
        && dwc.dev_asleep == 0U
        && (pm == 0x02U || (pm == 0x10U && (XBYTE[REG_RX_F5BF] & 0x01U) == 0U))) {
        out_vf = out_timing.vfreq;
        if (s_gl_is_2to1() != 0U)
            out_vf <<= 1;
        if ((uint16_t)(in_vfreq_x100 - out_vf + 150U) <= 300U)
            s_ll_active = 1U;
    }

    if (s_ll_active == 0U) {
        if (s_gl_flags != 0U) {
            s_gl_flags = 0U;
            if (video_running != 0U && pm != 0x20U && (pm & 0x40U) == 0U) {
                s_gl_arm_vt = s_gl_base_vtot;
                reg_write_le16(REG_S_OTG_VTOTAL, s_gl_base_vtot);
            }
        }
    } else {
        uf = dwc3_soffn();
        ev = gl_poll_rx_edge(s_gl_flags);

        if (s_gl_flags == 0U) {
            s_gl_flags = S_GL_F_ACTIVE | S_GL_F_BIG_OK | S_GL_F_FIRST;
            s_gl_settle = 0U;
            s_gl_age = 0U;
            s_gl_uf = uf;
            s_gl_vtc_lo = (uint16_t)(gl_x_vtc_lo ^ 1U);
            s_gl_nom_vtot = s_gl_base_vtot;
            s_gl_p = 0U;
        }

        late = ((uint16_t)((uf - s_gl_uf) & 0x3FFFU) > S_GL_LATE_UFRAMES) ? 1U : 0U;
        s_gl_uf = uf;
        s_gl_now = (uint16_t)(uf << 4);

        if ((s_gl_flags & S_GL_F_ARM_PEND) != 0U
            && (int8_t)((uint8_t)(uf >> 1) - s_gl_arm_due) >= 0) {
            s_gl_flags &= (uint8_t)~S_GL_F_ARM_PEND;
            reg_write_le16(REG_S_OTG_VTOTAL, s_gl_arm_vt);
        }

        if ((ev & 0x01U) != 0U) {
            s_gl_flags |= S_GL_F_AVI_SEEN;
            s_gl_t_avi = s_gl_now;
        } else if ((s_gl_flags & S_GL_F_AVI_SEEN) != 0U
                   && (uint16_t)(s_gl_now - s_gl_t_avi) >= S_GL_AVI_TIMEOUT_16UF) {
            s_gl_flags &= (uint8_t)~S_GL_F_AVI_SEEN;
        }

        if (gl_x_vtc_lo != s_gl_vtc_lo) {
            s_gl_vtc_lo = gl_x_vtc_lo;
            s_gl_update_params(gl_x_vtc_hi);
            if ((s_gl_flags & S_GL_F_AVI_SEEN) == 0U)
                ev |= 0x01U;
        }

        if ((ev & 0x01U) != 0U && late == 0U) {
            gl_t1_read_in();
            s_gl_age = 0U;
            s_gl_flags |= S_GL_F_NEW_IN | S_GL_F_LOCKED;
        }

        if ((ev & 0x02U) != 0U)
            s_gl_on_output();
    }

    if (video_running != 0U && pm != 0x20U && (XBYTE[REG_CAPTURE_CTL] & 0x03U) != 0U)
        s_watchdog_poll(s_ll_active);
}
#else
void video_housekeeping_poll(void)
{
}
#endif

#if MS_DEMO_HOOKS && MS_DEMO_PLL_BOOST
#define DEMO_T0_RELOAD_144M     703U        /* (144 * 5000) / 1024 = 703 (0x02BF) */
#define DEMO_T1_RELOAD_144M     0xF76ABBFFUL /* 0xFFFFFFFF - 144000000 */
#define DEMO_T0_RELOAD_48M      234U        /* (48 * 5000) / 1024 = 234 (0x00EA) */
#define DEMO_T1_RELOAD_48M      0xFD2393FFUL /* 0xFFFFFFFF - 48000000 */

uint16_t demo_sdram_selftest(uint16_t test_page)
{
    uint8_t i;
    uint16_t errs = 0U;

    for (i = 0U; i < 64U; i++) {
        uint32_t pat = 0x5A3CC3A5UL ^ ((uint32_t)i * 0x01010101UL);
        demo_sdram_write_word(test_page, (uint16_t)i << 2, pat);
    }
    for (i = 0U; i < 64U; i++) {
        uint32_t pat = 0x5A3CC3A5UL ^ ((uint32_t)i * 0x01010101UL);
        if (demo_sdram_read_word(test_page, (uint16_t)i << 2) != pat)
            errs++;
    }
    for (i = 0U; i < 64U; i++) {
        uint32_t pat = 0xA5C33C5AUL ^ ((uint32_t)i * 0x01010101UL);
        demo_sdram_write_word(test_page, (uint16_t)i << 2, pat);
    }
    for (i = 0U; i < 64U; i++) {
        uint32_t pat = 0xA5C33C5AUL ^ ((uint32_t)i * 0x01010101UL);
        if (demo_sdram_read_word(test_page, (uint16_t)i << 2) != pat)
            errs++;
    }
    return errs;
}

uint16_t demo_sdram_phy_train(uint16_t test_page)
{
    uint8_t i;
    uint16_t errs = 0xFFFFU;

    pixclk_set_s_10k(16000U);
    XBYTE[REG_SYS_F008]       &= (uint8_t)~0x04U;
    XBYTE[REG_CAP_PATH_F04C]  &= (uint8_t)~0x07U;
    XBYTE[REG_CAP_WIN_F04D]   &= 0x9FU;
    XBYTE[REG_CAPTURE_CTL]    &= (uint8_t)~0x83U;
    XBYTE[REG_SYS_F003]       |= 0xFCU;
    XBYTE[REG_USB_RST_CTL]    |= 0xFCU;
    XBYTE[REG_SYS_F004]        = (XBYTE[REG_SYS_F004] & (uint8_t)~0x10U) | 0x6FU;
    XBYTE[REG_SYS_F00C]        = (XBYTE[REG_SYS_F00C] & (uint8_t)~0x04U) | 0x7BU;
    f5ed_f5cf_enable(1U);
    XBYTE[REG_PATH_STATE]      = 0x23U;
    XBYTE[REG_UNIT_OFF]       &= (uint8_t)~0x01U;

    for (i = 0U; i < 5U; i++) {
        XBYTE[REG_RX_F581]        &= (uint8_t)~0x01U;
        XBYTE[REG_RX_F58B]        &= (uint8_t)~0x80U;
        pll_s_program(2U, 20000U);
        (void)source_scan();
        XBYTE[REG_RX_BLOCK]       |= 0x01U;
        XBYTE[REG_RX_F581]        |= 0x21U;
        XBYTE[REG_RX_F58B]        |= 0x80U;
        XBYTE[REG_CAP_HOLD_F050]  &= (uint8_t)~0x01U;
        XBYTE[REG_RX_F510]        &= (uint8_t)~0x08U;
        XBYTE[REG_RX_F582]        |= 0x08U;
        XBYTE[REG_S_NV12_UV_FE82] |= 0x08U;
        delay_units(20U);
        errs = demo_sdram_selftest(test_page);
        if (errs == 0U) {
#if MS_DEMO_SDRAM_PERSIST
            demo_sdram_ready = 1U;
#endif
            break;
        }
    }
    return errs;
}

/* Silicon-proven 144 MHz PLL0 split-CKCON boost:
 * PLL0 POSTDIV_SEL=3 (VCO/16), NINT=96 (2304 MHz VCO -> 144 MHz), FRAC=0, band=0x20.
 * Keeps SFR_8E=1 for fast internal XRAM/code and SFR_8E=2 inside EA=0 SDRAM brackets. */
uint8_t demo_cpu_boost_144mhz(void)
{
    uint8_t retries;
    uint8_t locked = 0U;

    SFR_8E      = 0x02U;
    CPU_CLK_SFR = 0x00U;
    NOP();
    NOP();
    NOP();
    NOP();
    cpu_mhz = 24U;

    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL1] &= (uint8_t)~0x40U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL]  |= 0x07U;
    XBYTE[REG_CLK_GATE]                  &= (uint8_t)~0x01U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL1] &= (uint8_t)~0x02U;

    XBYTE[REG_SPLL_BASE + SPLL_OFF_NINT]        = 96U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_FRAC]        = 0x00U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_FRAC + 1U]   = 0x00U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_FRAC + 2U]   = 0x00U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_FRAC_EN]    &= (uint8_t)~0x21U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL]         =
        (XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL] & 0x0FU) | 0x20U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL3]        = 0x20U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_POSTDIV_SEL] = 3U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL15]       = 0x00U;

    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL]  &= (uint8_t)~0x07U;
    delay_units(10U);
    XBYTE[REG_CLK_GATE]                  |= 0x01U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL1] |= 0x02U;
    XBYTE[REG_SPLL_BASE + SPLL_OFF_CTL16] = 0x01U;

    for (retries = 0U; retries < 200U; retries++) {
        if ((XBYTE[REG_SPLL_BASE + SPLL_OFF_STATUS] & 0x03U) == 0x03U) {
            locked = 1U;
            break;
        }
        delay_units(10U);
    }

    if (locked != 0U) {
        delay_units(20U);
        CPU_CLK_SFR = 0x01U;
        NOP();
        NOP();
        NOP();
        NOP();
        SFR_8E  = 0x01U;
        cpu_mhz = 144U;
        XBYTE[REG_TIMER0_RELOAD_L] = (uint8_t)DEMO_T0_RELOAD_144M;
        XBYTE[REG_TIMER0_RELOAD_H] = (uint8_t)(DEMO_T0_RELOAD_144M >> 8);
        T1_BC = (uint8_t)DEMO_T1_RELOAD_144M;
        T1_BD = (uint8_t)(DEMO_T1_RELOAD_144M >> 8);
        T1_BE = (uint8_t)(DEMO_T1_RELOAD_144M >> 16);
        T1_BF = (uint8_t)(DEMO_T1_RELOAD_144M >> 24);
        XBYTE[REG_TIMER0_EN]       = 0x00U;
        XBYTE[REG_TIMER0_PEND_CLR] = 0x00U;
        XBYTE[REG_TIMER0_EN]       = 0x01U;
        spi_init();
        return 1U;
    }

    demo_cpu_restore_48mhz();
    return 0U;
}

void demo_cpu_restore_48mhz(void)
{
    SFR_8E      = 0x02U;
    CPU_CLK_SFR = 0x00U;
    NOP();
    NOP();
    NOP();
    NOP();
    cpu_mhz = 24U;
    pll_s_program(0U, 4800U);
    CPU_CLK_SFR = 0x01U;
    NOP();
    NOP();
    NOP();
    NOP();
    SFR_8E  = 0x01U;
    cpu_mhz = 48U;
    XBYTE[REG_TIMER0_RELOAD_L] = (uint8_t)DEMO_T0_RELOAD_48M;
    XBYTE[REG_TIMER0_RELOAD_H] = (uint8_t)(DEMO_T0_RELOAD_48M >> 8);
    T1_BC = (uint8_t)DEMO_T1_RELOAD_48M;
    T1_BD = (uint8_t)(DEMO_T1_RELOAD_48M >> 8);
    T1_BE = (uint8_t)(DEMO_T1_RELOAD_48M >> 16);
    T1_BF = (uint8_t)(DEMO_T1_RELOAD_48M >> 24);
    XBYTE[REG_TIMER0_EN]       = 0x00U;
    XBYTE[REG_TIMER0_PEND_CLR] = 0x00U;
    XBYTE[REG_TIMER0_EN]       = 0x01U;
    spi_init();
}
#endif
