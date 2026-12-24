/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_ops.h"
#include "board.h"
#include "cfg.h"
#include "uvc.h"
#include "video.h"
#include "video_internal.h"
#include "mjpeg.h"
#include "scaler.h"

#define PIXEL_BUDGET            248832000UL
#define PIXEL_BUDGET_210M       360000000UL
#define OTG_WIN_MAX_W           1920U
#define OTG_WIN_MAX_H           1080U
#define OTG_WIN_HI_MAX_W        2560U
#define OTG_WIN_HI_MAX_H        1440U
#define SC_SHRINK_MAX_W         2048U
#define IN_WIN_CUSTOM           0x80U

static __xdata uint16_t sc_src_w;
static __xdata uint16_t sc_win_w;
static __xdata uint16_t sc_src_h;
static __xdata uint16_t sc_win_h;
static __xdata uint16_t sc_dst_w;
static __xdata uint16_t sc_dst_h;
static __xdata uint16_t sc_in_vf;
static __xdata uint16_t sc_in_pclk;
static __xdata uint8_t  sc_predec;
static __xdata uint8_t  sc_fps;
static __xdata uint16_t sc_pad_tmp;
__xdata uint16_t sc_disp_w;
__xdata uint16_t sc_disp_h;
__xdata uint16_t sc_pad_x;
__xdata uint16_t sc_pad_y;

static __xdata uint32_t sc_num32;
static __xdata uint32_t sc_den32;

static void sc_mul_to_num32(uint16_t a, uint16_t b) MS_SAMEBANK
{
    sc_num32 = (uint32_t)a * (uint32_t)b;
}

static uint16_t sc_div_round_num32(uint16_t d) MS_SAMEBANK
{
    sc_num32 = (sc_num32 + (uint16_t)(d >> 1)) / d;

    return (((const __xdata uint16_t *)&sc_num32)[1] != 0U) ? 0xFFFFU : (uint16_t)sc_num32;
}

/* Guarded Q12 upscaler ratio: round((a << 12) / b), clamped to [1, 0x1000]. */
uint16_t scale_ratio_q12(uint16_t a, uint16_t b)
{
    uint16_t r;

    if (b == 0U || b <= a)
        return 0x1000U;
    sc_mul_to_num32(a, 4096U);
    r = sc_div_round_num32(b);
    if (r == 0U)
        r = 1U;
    return (r > 0x1000U) ? 0x1000U : r;
}

static uint16_t sc_aspect_scale(uint16_t a, uint16_t b, uint16_t d) MS_SAMEBANK
{
    sc_mul_to_num32(a, b);
    return sc_div_round_num32(d);
}

static uint16_t sc_clamp_disp(uint16_t dst, uint16_t val) MS_SAMEBANK
{
    val &= (uint16_t)~1U;
    if (val < 64U)
        val = 64U;
    if (val > dst || (uint16_t)(dst - val) <= 4U)
        val = dst;
    sc_pad_tmp = (uint16_t)(((dst - val) >> 1) & (uint16_t)~1U);
    return val;
}

static void scaler_compute_aspect(void) MS_SAMEBANK
{
    uint16_t tmp;
    uint16_t ar_w;

    if (sc_src_w < 2U) sc_src_w = 640U;
    if (sc_src_h < 2U) sc_src_h = 480U;
    if (sc_dst_w < 2U) sc_dst_w = 640U;
    if (sc_dst_h < 2U) sc_dst_h = 480U;

    sc_disp_w = sc_dst_w;
    sc_disp_h = sc_dst_h;
    sc_pad_x = 0U;
    sc_pad_y = 0U;

    if (cfg_live.aspect_mode == 0U || signal_present == 0U || raw_bypass_mode != 0U)
        return;

    /* Logical display width divides TMDS link width by (PR+1); REG_SCALER_IN_W keeps sc_src_w. */
    ar_w = (rx_info.clk_rpt != 0U)
         ? (uint16_t)(sc_src_w / (uint16_t)(rx_info.clk_rpt + 1U))
         : sc_src_w;
    if (ar_w < 2U)
        ar_w = 2U;

    /* native: no scaling, source 1:1 in the top-left corner (pads stay 0); larger is cut. */
    if (cfg_live.aspect_mode == 2U) {
        if (ar_w < sc_dst_w)
            sc_disp_w = (uint16_t)(ar_w & (uint16_t)~1U);
        if (sc_src_h < sc_dst_h)
            sc_disp_h = sc_src_h;
        return;
    }

    /* Integer aspect scaling (in_timing.vactive is already frame height on 1080i/480i). */
    tmp = sc_aspect_scale(ar_w, sc_dst_h, sc_src_h);
    if (tmp < sc_dst_w) {
        sc_disp_w = sc_clamp_disp(sc_dst_w, tmp);
        sc_pad_x = sc_pad_tmp;
    } else if (tmp > sc_dst_w) {
        sc_disp_h = sc_clamp_disp(sc_dst_h, sc_aspect_scale(sc_dst_w, sc_src_h, ar_w));
        sc_pad_y = sc_pad_tmp;
    }
}

static void scaler_compute_win(void) MS_SAMEBANK
{
    uint16_t tot_fps;
    uint16_t cap;
    uint8_t hi;

    if (sc_fps == 0U) sc_fps = 30U;

    hi = video_is_hi_res();

    cap = hi ? OTG_WIN_HI_MAX_W : OTG_WIN_MAX_W;
    sc_win_w = (sc_src_w < sc_disp_w) ? sc_src_w : sc_disp_w;
    if (sc_win_w > cap)
        sc_win_w = cap;

    cap = hi ? OTG_WIN_HI_MAX_H : 1200U;
    sc_win_h = (sc_src_h < sc_disp_h) ? sc_src_h : sc_disp_h;
    if (sc_win_h > cap)
        sc_win_h = cap;
    if (hi == 0U
        && ((uint16_t)(uint8_t)(sc_win_w >> 3) * (uint8_t)(sc_win_h >> 3)) > 32768U)
        sc_win_h = OTG_WIN_MAX_H;

    /* Pre-scaler hardware drops pixels past x=2048 whenever shrinking horizontally. */
    if (sc_src_w > sc_win_w && sc_win_w > SC_SHRINK_MAX_W)
        sc_win_w = SC_SHRINK_MAX_W;

    tot_fps = (uint16_t)(sc_in_vf / 100U) + (uint16_t)sc_fps;
    if (tot_fps == 0U)
        tot_fps = 60U;

    if ((raw_bypass_mode & RAW_BYPASS_VEHC_BIT) == 0U) {
        hi = video_needs_210m();
        /* 2560-wide rule: clean 3:2 horizontal upscale (1280 -> 1920, HSCALE=0x0AAB). */
        if (sc_src_w == 2560U && sc_src_h >= 1080U && sc_disp_w == 1920U && sc_disp_h == 1080U
            && sc_in_vf >= 4900U && sc_fps > 50U) {
            sc_win_w = 1280U;
        } else {
            sc_mul_to_num32(sc_win_w, sc_win_h);
            if ((hi ? PIXEL_BUDGET_210M : PIXEL_BUDGET) < (sc_num32 * (uint32_t)tot_fps)) {
                sc_win_w >>= 1;
            } else if (sc_predec == 0U && sc_src_w != 0U) {
                sc_mul_to_num32(hi ? 25001U : 17001U, sc_src_w);
                sc_den32 = sc_num32;
                sc_mul_to_num32(sc_in_pclk, sc_win_w);
                if (sc_num32 >= sc_den32) {
                    if (sc_src_w >= 2560U && sc_disp_w == 1920U && sc_win_w > 1280U)
                        sc_win_w = 1280U;
                    else
                        sc_win_w >>= 1;
                }
            }
        }
    }

    /* 4:2:2 chroma subsampling even-width invariant. */
    sc_win_w &= (uint16_t)~1U;
    if (sc_win_w == 0U)
        sc_win_w = 2U;
}

static uint8_t sc_decim_band(uint16_t num, uint16_t den) MS_SAMEBANK
{
    uint16_t r = (uint16_t)((num - 1U) / den);

    if (r < 1U) return 0U;
    if (r < 2U) return 1U;
    if (r < 4U) return 2U;
    if (r < 8U) return 3U;
    return 4U;
}

static const __code uint8_t sc_hdecim_tbl[5] = { 0x04U, 0x08U, 0x10U, 0x20U, 0x30U };
static const __code uint8_t sc_vdecim_tbl[5] = { 0x03U, 0x00U, 0x00U, 0x24U, 0x44U };

struct sc_w16_entry {
    uint16_t addr;
    const __xdata uint16_t *src;
};

static const __code struct sc_w16_entry sc_w16_tbl[6] = {
    { REG_SCALER_IN_W, &sc_src_w },
    { REG_OUT_WIDTH,   &sc_win_w },
    { REG_SCALER_IN_H, &sc_src_h },
    { REG_OUT_HEIGHT,  &sc_win_h },
    { REG_SCALE_WIN_W, &sc_disp_w },
    { REG_SCALE_WIN_H, &sc_disp_h },
};

static void scaler_apply_state(void) MS_SAMEBANK
{
    uint8_t sel;
    uint8_t sctl;

    /* Clear stale H-crop window outside non-standard 4K custom offsets. */
    if (sc_predec == 0U)
        XBYTE[REG_IN_WIN_CTRL] &= (uint8_t)~IN_WIN_CUSTOM;

    scaler_compute_aspect();
    /* Keep frame height for aspect calculation, then pass field height to Stage-A scaler. */
    if ((in_timing.polarity & 1U) == 0U && sc_src_h >= 4U)
        sc_src_h >>= 1;
    scaler_compute_win();

    /* Stage A & B dimensions: pre-SDRAM window + post-SDRAM display window (0xF604..0xF663). */
    reg_write_le16(REG_HSCALE, scale_ratio_q12(sc_win_w, sc_disp_w));
    reg_write_le16(REG_VSCALE, scale_ratio_q12(sc_win_h, sc_disp_h));
    for (sel = 0U; sel < 6U; sel++)
        reg_write_le16(sc_w16_tbl[sel].addr, *sc_w16_tbl[sel].src);

    sel = sc_decim_band(sc_src_w, sc_win_w);
    XBYTE[REG_SCALER_HDECIM] = (XBYTE[REG_SCALER_HDECIM] & ((sel == 0U) ? 0xC0U : 0xC3U))
                             | sc_hdecim_tbl[sel];

    sel = sc_decim_band(sc_src_h, sc_win_h);
    XBYTE[REG_SCALER_VDECIM] = sc_vdecim_tbl[sel];

    /* Commit both latches only when OTG/scaler clocks are active; preserve 0xF600[7]. */
    sctl = (XBYTE[REG_SCALER_STROBE] & (uint8_t)~0x81U)
         | ((raw_bypass_mode & RAW_BYPASS_VEHC_BIT) ? 0x80U : 0x00U);
    if ((XBYTE[REG_SYS_F004] & 0x01U) != 0U) {
        XBYTE[REG_SCALER_STROBE] = sctl | 0x01U;
        XBYTE[REG_OTG_STROBE]   |= 0x01U;
    } else {
        XBYTE[REG_SCALER_STROBE] = sctl;
    }
}

void scaler_window_apply(void)
{
    uint8_t sb;
    uint8_t ilace = ((in_timing.polarity & 1U) == 0U && cfg_live.deinterlace == 0U) ? 1U : 0U;
    uint16_t pitch;

    in_vfreq_x100 = in_timing.vfreq;
    if (ilace != 0U)
        in_vfreq_x100 >>= 1;
    sc_src_w   = in_timing.hactive;
    sc_src_h   = in_timing.vactive;
    sc_in_vf   = in_vfreq_x100;
    sc_in_pclk = in_timing.pixclk;
    sc_predec  = in_predec_4k;
    sc_dst_w   = out_timing.hactive;
    sc_dst_h   = out_timing.vactive;
    sc_fps     = stream_fps;
    scaler_apply_state();

    sb = (video_is_hi_res() != 0U || v2_ll_rate_match() != 0U) ? 1U : 0U;
    pitch = (out_timing.hactive > OTG_WIN_MAX_W)
          ? (uint16_t)(out_timing.hactive >> 1)
          : ((sc_win_h > OTG_WIN_MAX_H) ? (uint16_t)(sc_win_w >> 1) : 960U);
    video_frc_win_apply(sb, pitch);

    rx_interlace_set(ilace);
    frame_rate_mode(in_vfreq_x100, out_timing.vfreq);
}

static uint16_t compute_htotal_for_div(uint16_t m) MS_SAMEBANK
{
    uint32_t r;

    if (sc_den32 == 0UL || m == 0U)
        return 0xFFFFU;
    r = 480000000UL / ((uint32_t)m * sc_den32);
    return (r > 65535UL) ? 65535U : (uint16_t)r;
}

static uint16_t compute_htotal_fps(uint16_t dim, uint16_t m) MS_SAMEBANK
{
    sc_mul_to_num32(stream_fps, dim);
    sc_den32 = sc_num32;
    return compute_htotal_for_div(m);
}

void frame_rate_apply(void)
{
    uint8_t idx;
    uint8_t active = XBYTE[REG_SYS_F004] & 0x01U;
    uint8_t div;
    uint16_t min_ht;
    uint16_t d;

    if (active != 0U)
        video_capture_pause_hw();

    idx = (cur_frame >= 1U && cur_frame <= UVC_MAX_FRAMES)
        ? (uint8_t)(cur_frame - 1U)
        : VIDEO_MODE_1080P_IDX;
    copy_timing_code(&out_timing, &video_modes[idx]);
    vehc_apply_pu(0x0FU, pu_val);
    vehc_range_apply();

    if (stream_fps == 0U)
        stream_fps = 30U;
    if (out_timing.vtotal < out_timing.vactive)
        out_timing.vtotal = (uint16_t)(out_timing.vactive + 45U);
    out_timing.vfreq = (uint16_t)stream_fps * 100U;

    if (out_timing.hactive > OTG_WIN_MAX_W) {
        /* Native 2560x1440@30: 120 MHz read clock (0xF006=3), htotal=2636, vtotal=1518. */
        div = 4U;
    } else {
        uint8_t ll;
        min_ht = (uint16_t)(out_timing.hactive + (out_timing.hoffset << 1));
        ll = (out_timing.vactive <= OTG_WIN_MAX_H && out_timing.htotal > min_ht
              && v2_ll_rate_match() != 0U) ? 1U : 0U;
        if (ll != 0U) {
            div = 3U;
            for (;;) {
                min_ht = compute_htotal_fps(out_timing.htotal, div);
                if (min_ht <= 4095U)
                    break;
                div++;
            }
            if (min_ht < (uint16_t)(out_timing.vactive + 24U))
                min_ht = (uint16_t)(out_timing.vactive + 24U);
            out_timing.vtotal = min_ht;
        } else {
            d = compute_htotal_fps(out_timing.vtotal, min_ht);
            if (d >= 238U)
                div = 240U;
            else if (d < 1U)
                div = 3U;
            else
                div = (uint8_t)(d + 2U);

            for (;;) {
                out_timing.htotal = compute_htotal_for_div(div);
                if (out_timing.htotal > min_ht)
                    break;
                if (div == 3U) {
                    min_ht = (uint16_t)(out_timing.hactive + out_timing.hoffset);
                    while (stream_fps > 1U) {
                        out_timing.htotal = compute_htotal_fps(out_timing.vtotal, 3U);
                        if (out_timing.htotal > min_ht)
                            break;
                        stream_fps--;
                    }
                    out_timing.vfreq = (uint16_t)stream_fps * 100U;
                    break;
                }
                div--;
            }
        }
    }

    pixclk_set_divider(div);
    scaler_window_apply();
    out_timing_apply(&out_timing);
    if (active != 0U)
        video_v2_pll2_sync();
    video_v2_path_resume(active);
}
