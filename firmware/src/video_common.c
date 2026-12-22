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
#include "uac.h"
#include "video.h"
#include "video_internal.h"
#include "mjpeg.h"
#include "scaler.h"
#include "audio.h"
#if MS_HAS_HDMI_TX
#include "hdmi_tx.h"
#include "edid_filter.h"
#endif
#include "nosig_overlay.h"

/* Full 15-entry progressive mode table (315 B in CONST, 0 B XRAM) */
const __code struct video_timing video_modes[VIDEO_NUM_MODES] = {
    VIDEO_MODES_INIT
};

__xdata struct video_timing in_timing;
__xdata struct video_timing out_timing;
__xdata uint16_t in_vfreq_x100;
__xdata uint8_t in_predec_4k;
static __xdata uint8_t usb_was_asleep;

void copy_timing_code(__xdata struct video_timing *dst,
                      const __code struct video_timing *src)
{
    xcopy_code((volatile __xdata uint8_t *)dst,
               (const __code uint8_t *)src, (uint8_t)sizeof(*dst));
}

void video_reset_in_timing_1080p(void)
{
    copy_timing_code(&in_timing, &video_modes[VIDEO_MODE_1080P_IDX]);
}

/* Enable or gate SDRAM PHY power/clock pair (0xF5ED[0] and active-low 0xF5CF[5]). */
void f5ed_f5cf_enable(uint8_t on)
{
    if (on != 0U) {
        XBYTE[REG_RX_F5ED] |= 0x01U;
        delay_units(200U);
        XBYTE[REG_RX_F5CF] &= (uint8_t)~0x20U;
    } else {
        XBYTE[REG_RX_F5CF] |= 0x20U;
        XBYTE[REG_RX_F5ED] &= (uint8_t)~0x01U;
    }
}

void scale_in_pixclk_dc(uint8_t cd) MS_SAMEBANK
{
    uint16_t p = in_timing.pixclk;

    if (cd != 0U) {
        uint8_t d = (cd == 1U) ? 5U : ((cd == 2U) ? 3U : 2U);
        p -= (uint16_t)((p + (uint16_t)(d - 1U)) / d);
    }
    in_timing.pixclk = p;
}

uint8_t clamp_settle_ms(uint16_t fps, uint8_t max_ms) MS_SAMEBANK
{
    uint16_t ms;

    if (fps == 0U)
        return max_ms;
    ms = 1000U / fps;
    if (ms < 1U)
        return 1U;
    if (ms > max_ms)
        return max_ms;
    return (uint8_t)ms;
}

#define T1_PERIOD_TICKS ((uint32_t)MS_CPU_MHZ * 1000000UL)

__xdata uint32_t gl_x_tin;
__xdata uint32_t gl_x_tout;
__xdata uint16_t gl_x_vtc_lo;
__xdata uint8_t  gl_x_vtc_hi;
static __xdata uint8_t gl_x_vsync;

/* Carry-safe 32-bit Timer 1 counter read into gl_x_tin. */
void gl_t1_read_in(void) MS_SAMEBANK
{
    uint8_t b3;

    EA = 0;
    do {
        b3 = T1_BF;
        ((__xdata uint8_t *)&gl_x_tin)[0] = T1_BC;
        ((__xdata uint8_t *)&gl_x_tin)[1] = T1_BD;
        ((__xdata uint8_t *)&gl_x_tin)[2] = T1_BE;
        ((__xdata uint8_t *)&gl_x_tin)[3] = b3;
    } while (b3 != T1_BF);
    EA = 1;
}

/* Sample VTC, AVI InfoFrame IRQ (bit 18), and INT1 VSYNC edge under EA=0.
 * Returns bit 0 = AVI IRQ, bit 1 = INT1 output VSYNC edge. */
uint8_t gl_poll_rx_edge(uint8_t armed) MS_SAMEBANK
{
    uint8_t ev = 0U;

    EA = 0;
    gl_x_vtc_lo = (uint16_t)XBYTE[RX_TIM_VCNT] | ((uint16_t)XBYTE[RX_TIM_VCNT + 1U] << 8);
    gl_x_vtc_hi = XBYTE[RX_TIM_VCNT + 2U];
    (void)XBYTE[RX_TIM_VCNT + 3U];
    (void)XBYTE[RX_IRQ_PKT_STS];
    if ((XBYTE[RX_IRQ_PKT_STS + 2U] & 0x04U) != 0U) {
        XBYTE[RX_IRQ_PKT_CLR]      = 0x00U;
        XBYTE[RX_IRQ_PKT_CLR + 1U] = 0x00U;
        XBYTE[RX_IRQ_PKT_CLR + 2U] = 0x04U;
        XBYTE[RX_IRQ_PKT_CLR + 3U] = 0x00U;
        ev = 0x01U;
    }
    if (int1_vsync_seq != gl_x_vsync) {
        gl_x_vsync = int1_vsync_seq;
        if (armed != 0U) {
            gl_x_tout = *(const volatile __xdata uint32_t *)int1_t1_out;
            frame_count = 0U;
            ev |= 0x02U;
        }
    }
    EA = 1;
    return ev;
}

/* Convert gl_x_tout - gl_x_tin (with 1 s reload wraparound) into signed phase error vs tgt. */
int16_t gl_t1_phase_err(uint16_t p, uint16_t tgt) MS_SAMEBANK
{
    uint32_t d;
    uint8_t neg = 0U;
    uint16_t dt16;
    int16_t e;

    d = gl_x_tout - gl_x_tin;
    if ((((__xdata uint8_t *)&d)[3] & 0x80U) != 0U)
        d += T1_PERIOD_TICKS + 1UL;
    if (d > (T1_PERIOD_TICKS >> 1)) {
        d = (T1_PERIOD_TICKS + 1UL) - d;
        neg = 1U;
    }
#if MS_CPU_MHZ >= 48U
    dt16 = (uint16_t)(((d / (uint32_t)(MS_CPU_MHZ / 48U)) + 187UL) / 375UL);
#else
    dt16 = (uint16_t)(((d << 1) + 187UL) / 375UL);
#endif
    while (dt16 >= p)
        dt16 -= p;
    if (neg != 0U)
        dt16 = (uint16_t)(p - dt16);
    e = (int16_t)dt16 - (int16_t)tgt;
    {
        int16_t half = (int16_t)(p >> 1);
        if (e < -half)
            e += (int16_t)p;
        else if (e > half)
            e -= (int16_t)p;
    }
    return e;
}

/* Stock peaking control (REG_SHARPNESS[0]): off in MJPEG, raw bypass, or RGB24 bypass. */
void sharpness_apply(void)
{
    uint8_t on = 0U;

    if (cfg_live.sharpness != 0U
        && cur_format != UVC_FMT_MJPEG
        && (raw_bypass_mode & RAW_BYPASS_VEHC_BIT) == 0U
#if MS_IS_S_SERIES
        && s_rgb24_bypass_active() == 0U
#endif
    ) {
        on = 1U;
    }
    if (on != 0U)
        XBYTE[REG_SHARPNESS] |= 0x01U;
    else
        XBYTE[REG_SHARPNESS] &= (uint8_t)~0x01U;
}

/* Clean VEHC bypass and sharpness policy:
 * - Sharpness driven by cfg_live.sharpness (off by default, eliminates stock ringing halos).
 * - Always bypass VEHC (LUMA_PROC/CHROMA_PROC = 0x11) in raw_bypass_mode, S-series
 *   transparent RGB24 bypass, or whenever PU sliders are neutral and stock MJPEG VEHC
 *   midpoint mode is off (avoids neutral VEHC -1 LSB chroma loss on YCbCr/limited video).
 * - Engage VEHC (0x00) only when any PU slider moves off 50 or stock MJPEG VEHC mode is on. */
static uint8_t pu_is_neutral(const __xdata uint8_t *v) MS_SAMEBANK
{
    return (v[0] == 50U && v[1] == 50U && v[2] == 50U && v[3] == 50U) ? 1U : 0U;
}

void vehc_range_apply(void)
{
    uint8_t val = 0x11U;
    uint8_t byp = ((raw_bypass_mode & RAW_BYPASS_VEHC_BIT) != 0U
#if MS_IS_S_SERIES
                   || s_rgb24_bypass_active() != 0U
#endif
                  ) ? 1U : 0U;

    sharpness_apply();
#if !MS_IS_S_SERIES
    if (byp != 0U)
        XBYTE[REG_SCALER_STROBE] |= 0x80U;
    else
        XBYTE[REG_SCALER_STROBE] &= (uint8_t)~0x80U;
#endif
    if (byp == 0U) {
        if (pu_is_neutral(pu_val) == 0U
            || (cfg_live.mjpeg_vehc_mode != 0U && cur_format == UVC_FMT_MJPEG))
            val = 0x00U;
    }
    XBYTE[REG_LUMA_PROC]   = val;
    XBYTE[REG_CHROMA_PROC] = val;
}

static uint8_t vehc_scale_pu(uint8_t v, uint8_t bias) MS_SAMEBANK
{
    uint16_t num;

    if (v < 50U) {
        num = (uint16_t)v * 128U + 25U;
    } else {
        num = (uint16_t)(v - 50U) * 127U + 25U;
        bias ^= 0x80U;
    }
    return (uint8_t)((uint8_t)(num / 50U) + bias);
}

static const __code uint8_t vehc_pu_reg_ofs[4] = { 0U, 1U, 3U, 2U };
static const __code uint8_t vehc_pu_stock[4]   = { 245U, 148U, 0U, 180U };
static const __code uint8_t vehc_pu_bias[4]    = { 0x80U, 0x00U, 0x80U, 0x00U };

void vehc_apply_pu(uint8_t dirty_mask, const __xdata uint8_t *v)
{
    uint8_t stock = (cfg_live.mjpeg_vehc_mode != 0U
                     && cur_format == UVC_FMT_MJPEG
                     && pu_is_neutral(v) != 0U) ? 1U : 0U;
    uint8_t i;
    uint8_t m = 1U;

    /* Neutral calibration gains: brightness=0, contrast=128, saturation=128, hue=0. */
    for (i = 0U; i < 4U; i++, m <<= 1) {
        if ((dirty_mask & m) != 0U) {
            XBYTE[REG_BRIGHTNESS + vehc_pu_reg_ofs[i]] = (stock != 0U)
                ? vehc_pu_stock[i]
                : vehc_scale_pu(v[i], vehc_pu_bias[i]);
        }
    }
}

void video_init(void)
{
    video_hw_pre_rx_init();
    hdmirx_init();
    video_hw_post_rx_init();

    XBYTE[REG_PIC_F6B5]   &= (uint8_t)~0x02U;
    XBYTE[REG_PIC_F6B4]    = 0x7AU;
    xcopy(pu_val, cfg_live.pu_def, 4U);
    XBYTE[REG_SHARPNESS]   = 0x00U;
    vehc_apply_pu(0x0FU, pu_val);
    vehc_range_apply();
    XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
    XBYTE[REG_VIDEO_MUTE]  |= 0x01U;

    in_predec_4k = 0U;
    usb_was_asleep = 0U;
    mjpeg_init();
    audio_init();
#if MS_HAS_HDMI_TX
    hdmi_tx_init();
    edid_filter_init();
#endif
    video_reset_in_timing_1080p();
    copy_timing_code(&out_timing, &video_modes[VIDEO_MODE_1080P_IDX]);
    in_vfreq_x100 = 6000U;
    stream_fps = 60U;
    scaler_window_apply();
    out_timing_apply(&out_timing);

    video_hw_idle_park();
    edid_init();

#if MS_IS_S_SERIES
    XBYTE[REG_CAPTURE_CTL] &= 0x0CU;
#else
    XBYTE[REG_CAPTURE_CTL] = 0x00U;
#endif
    video_running = 0U;
    EX1 = 1;
}

static void video_mute_sync(void) MS_SAMEBANK
{
#if MS_TX_CTRL_CAPABLE
    if (tx_ctrl.cap_blank_en != 0U) {
        video_mute_set(1U);
        return;
    }
#endif
#if MS_HAS_OVERLAY
    if (overlay_ready() != 0U) {
        video_mute_set(0U);
        return;
    }
#endif
    if (signal_present == 0U || av_muted != 0U) {
        XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
        video_mute_set(1U);
    } else {
        video_mute_set(0U);
    }
}

void video_capture_privacy_apply(void)
{
#if MS_TX_CTRL_CAPABLE
    if (tx_ctrl.cap_blank_en == 0U)
        XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
    video_mute_sync();
    audio_mute_update();
#endif
}

/* Apply UVC XU CS 14 capture freeze (V2+V3 0xF582[3] + V3 NV12 UV 0xFE82[3]).
 * Note: V3 zero-SDRAM RGB24 bypass (PATH_MODE==0x20) has no SDRAM framebuffer to freeze. */
void video_freeze_sync(void)
{
    uint8_t en;
#if MS_IS_S_SERIES
    uint8_t pm;
#endif

    EA = 0;
    en = capture_freeze_en;
    capture_freeze_dirty = 0U;
    EA = 1;

#if MS_IS_S_SERIES
    pm = XBYTE[XRAM_PATH_MODE];
#endif
    if (en != 0U) {
#if MS_IS_S_SERIES
        if ((pm & 0x08U) != 0U && video_running != 0U) {
            /* Single 2M MJPEG ring (0x28/0x48) truncates mid-frame on freeze; switch to
             * dual 1M ping-pong ring (0x24/0x44) and let 2 frames settle before freezing. */
            frame_rate_apply();
            spin2(50U);
            pm = XBYTE[XRAM_PATH_MODE];
        }
#endif
        XBYTE[REG_RX_F582] |= 0x08U;
#if MS_IS_S_SERIES
        if ((pm & 0x10U) != 0U)
            XBYTE[REG_S_NV12_UV_FE82] |= 0x08U;
        if ((pm & 0x0CU) != 0U)
            XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x02U] |= 0x08U;
#endif
    } else {
#if MS_HAS_OVERLAY
        if (overlay_active() != 0U)
            return;
#endif
        XBYTE[REG_RX_F582] &= (uint8_t)~0x08U;
#if MS_IS_S_SERIES
        XBYTE[REG_S_NV12_UV_FE82] &= (uint8_t)~0x08U;
        XBYTE[REG_S_MJPEG_SDRAM_BASE + 0x02U] &= (uint8_t)~0x08U;
#endif
    }
#if MS_IS_S_SERIES
    if ((pm & 0x02U) != 0U) {
        /* Single-buffer PM=0x02 line-chase stalls OTG if writer freezes while locked. */
        XBYTE[REG_RX_F5A4] = (en != 0U) ? 0x00U : 0x12U;
        frame_rate_mode(in_vfreq_x100, out_timing.vfreq);
        if (video_running != 0U)
            s_capture_ctl_apply();
    }
#endif
}

void video_restart_finish(uint8_t saved_st)
{
    (void)saved_st;
#if MS_DEMO_HOOKS
    XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
    video_mute_set(0U);
#else
#if MS_IS_S_SERIES
    /* Re-clear padded aspect borders after settle_ms once Stage-1 has latched
     * the new SC1_OUT_H/W, removing any first-frame previous-resolution spill. */
    scaler_aspect_refill();
#endif
    video_mute_sync();
    if (capture_freeze_en != 0U)
        video_freeze_sync();
#endif

    EA = 0;
    frame_count = 0U;
    EA = 1;
}

uint8_t video_capture_pause(void)
{
    if (video_running == 0U || (XBYTE[REG_SYS_F004] & 0x01U) == 0U)
        return 0U;
    video_capture_pause_hw();
    return 1U;
}

/* Main-loop stream/PU/UAC sync (placed in BANK0 to preserve HOME headroom). */
#if MS_IS_S_SERIES
/* Apply pending UAC alt setup outside EA=0, then start EP5 if XferNotReady arrived early. */
static void s_sync_audio_alt(void)
{
    uint8_t applied_alt;

    EA = 0;
    applied_alt = alt_aud;
    EA = 1;
    audio_s_apply_alt();
    EA = 0;
    if (alt_aud == applied_alt) {
        aud_cfg_dirty = 0U;
        if (dwc.aud_xnr_pending != 0U) {
            dwc.aud_xnr_pending = 0U;
            if (dwc.dev_asleep == 0U)
                dwc3_audio_in_start(dwc3_soffn());
        }
    }
    EA = 1;
}
#endif

static __xdata uint8_t pu_snap[4];

static void pu_snap_read(void) MS_SAMEBANK
{
    EA = 0;
    pu_snap[0] = pu_val[0];
    pu_snap[1] = pu_val[1];
    pu_snap[2] = pu_val[2];
    pu_snap[3] = pu_val[3];
    EA = 1;
}

static void s_pu_apply_and_sync(uint8_t apply_mask) MS_SAMEBANK
{
    pu_snap_read();
    if (apply_mask != 0U)
        vehc_apply_pu(apply_mask, pu_snap);
    vehc_range_apply();
#if MS_IS_S_SERIES
    s_rgb24_bypass_sync_pu(pu_snap[0], pu_snap[1], pu_snap[2], pu_snap[3]);
#endif
}

static uint8_t video_want_stream(void) MS_SAMEBANK
{
    return UVC_WANT_STREAM();
}

#if MS_TX_CTRL_CAPABLE
uint8_t video_cap_pat_hw(void) MS_SAMEBANK
{
    uint8_t v = tx_ctrl.cap_pattern;

    if (v == 0U)
        return TX_CAP_PAT_DEF_HW;
    if (v == TX_CAP_PAT_DEF_HW)
        return 0U;
    return v;
}
#endif

static void video_stop_now(void) MS_SAMEBANK
{
    video_running = 0U;
    video_path_stop();
}

void stream_state_sync(void)
{
    uint8_t want;
    uint8_t live;
    uint8_t dirty;
    uint8_t vrun;
    uint8_t stop_pend;
    uint8_t saved_st;
    uint8_t asleep;
    __xdata uint8_t settle_ms;

    EA = 0;
    asleep = dwc.dev_asleep;
    EA = 1;
    if (asleep != 0U) {
        if (usb_was_asleep == 0U) {
            usb_was_asleep = 1U;
            audio_mute_update();
            if (video_running != 0U)
                video_stop_now();
        }
        return;
    }
    if (usb_was_asleep != 0U) {
        usb_was_asleep = 0U;
        EA = 0;
        aud_mute_dirty = 1U;
#if MS_IS_S_SERIES
        aud_cfg_dirty = 1U;
#if MS_UAC_OUT
        aud_out_cfg_dirty = 1U;
#endif
#endif
        vs_dirty = 1U;
        EA = 1;
    }

#if MS_IS_S_SERIES
    if (aud_cfg_dirty != 0U)
        s_sync_audio_alt();
#if MS_UAC_OUT
    if (aud_out_cfg_dirty != 0U) {
        uint8_t applied_out;
        EA = 0;
        applied_out = alt_aud_out;
        EA = 1;
        audio_s_apply_out_alt();
        EA = 0;
        if (alt_aud_out == applied_out)
            aud_out_cfg_dirty = 0U;
        EA = 1;
    }
#endif
#endif

    if (aud_mute_dirty != 0U) {
        EA = 0;
        aud_mute_dirty = 0U;
        EA = 1;
        audio_mute_update();
    }

    /* Apply PU VEHC updates in main loop; exit/enter auto RGB24 bypass on neutrality edge. */
    if (pu_dirty != 0U) {
        EA = 0;
        dirty = pu_dirty;
        pu_dirty = 0U;
        EA = 1;
        s_pu_apply_and_sync(dirty);
    }

    /* Keep EA=0 strictly around shared DWC3/EP7 handoffs, never across PLL/video spins. */
    want = video_want_stream();
    EA = 0;
    if (want != 0U) {
        if (dwc.usb_state == USB_STATE_CONFIGURED
            && (dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_ENABLED)
            && !(dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED)) {
            uvc_stream_start(0U);
        }
    } else {
        if ((dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED)
            || stream_live != 0U) {
            uvc_stream_stop_ep7();
        }
    }
    live = stream_live;
    dirty = vs_dirty;
    vrun = video_running;
    stop_pend = video_stop_pending;
    if (stop_pend != 0U)
        video_stop_pending = 0U;
    if (dirty != 0U && vrun == 0U && live != 0U && want != 0U)
        vs_dirty = 0U;
    EA = 1;

    if ((vrun != 0U || stop_pend != 0U) && (live == 0U || want == 0U)) {
        video_stop_now();
        return;
    }
    if (vrun == 0U && live != 0U && want != 0U) {
        if (stop_pend != 0U)
            video_path_stop();
        video_restarting = 1U;
#if MS_IS_S_SERIES
        overlay_prepare();
#if MS_DEMO_HOOKS
        frame_rate_apply();
#else
        if (OVERLAY_OR_ACTIVE(dirty != 0U || stop_pend != 0U))
            frame_rate_apply();
#endif
#else
        if (dirty != 0U || stop_pend != 0U)
            frame_rate_apply();
#endif
        saved_st = video_restart_begin(&settle_ms);
        want = video_want_stream();
        EA = 0;
        video_restarting = 0U;
        if (stream_live != 0U && want != 0U && vs_dirty == 0U && video_stop_pending == 0U) {
            video_running = 1U;
            if ((XBYTE[REG_ISO_CTL] & 0x09U) != 0x09U)
                uvc_stream_arm_hw();
            EA = 1;
        } else {
            video_running = 0U;
            video_stop_pending = 0U;
            EA = 1;
            video_path_stop();
            return;
        }
        /* Keep USB INT0 and timers responsive across the frame settle delay. */
        while (settle_ms != 0U) {
            if (stream_live == 0U || video_want_stream() == 0U || vs_dirty != 0U
                || video_stop_pending != 0U)
                break;
#if MS_IS_S_SERIES
            if (aud_cfg_dirty != 0U)
                s_sync_audio_alt();
#endif
            spin2(1U);
            settle_ms--;
        }
        want = video_want_stream();
        EA = 0;
        live = stream_live;
        dirty = vs_dirty;
        stop_pend = video_stop_pending;
        if (live == 0U || want == 0U || dirty != 0U || stop_pend != 0U)
            video_stop_pending = 0U;
        EA = 1;
        if (live != 0U && want != 0U && dirty == 0U && stop_pend == 0U) {
            video_restart_finish(saved_st);
        } else {
            video_stop_now();
        }
        return;
    }
    if (dirty != 0U && vrun != 0U)
        video_stop_now();
}

/* Main-loop config consumer body (BANK0): applies snapshot claimed under EA=0 in cfg.c. */
void cfg_apply_claimed(void)
{
    uint8_t dirty = cfg_claim.dirty;
    uint8_t dirty2 = cfg_claim.dirty2;
    uint8_t pu_mask = cfg_claim.pu_mask;
    uint8_t q_def;
    uint8_t row;

    if (dirty & CFG_DIRTY_NOSIG) {
        nosig_mode = cfg_live.nosig_mode;
        if (signal_present == 0U && video_running != 0U)
            uvc_mark_vs_dirty();
    }

    if (dirty & CFG_DIRTY_PU) {
        uint8_t i;
        uint8_t m = 1U;
        for (i = 0U; i < 4U; i++, m <<= 1) {
            if ((pu_mask & m) != 0U) {
                uint8_t v = cfg_live.pu_def[i];
                EA = 0;
                pu_val[i] = v;
                EA = 1;
            }
        }
    }

    if (dirty & CFG_DIRTY_RAW_BYPASS) {
        raw_bypass_mode = cfg_live.raw_bypass_mode;
        hdmi_rx_reapply_raw_bypass();
    } else if (dirty2 & CFG_DIRTY2_RGB_LIMIT) {
        hdmi_rx_reapply_input_colour();
#if MS_IS_S_SERIES
        if (cur_format == UVC_FMT_RGB24 && raw_bypass_mode == 0U && video_running != 0U)
            uvc_mark_vs_dirty();
#endif
    }

    if (dirty & (CFG_DIRTY_PU | CFG_DIRTY_MJPEG_VEHC)) {
        uint8_t apply_mask = (dirty & CFG_DIRTY_MJPEG_VEHC) ? 0x0FU : pu_mask;
        s_pu_apply_and_sync(apply_mask);
    } else if (dirty & CFG_DIRTY_SHARPNESS) {
        vehc_range_apply();
    }

    if (dirty & CFG_DIRTY_MJPEG_Q) {
        q_def = cfg_live.mjpeg_q_default;
        row = (q_def >= 1U && q_def <= MJPEG_QTAB_ROWS)
            ? (uint8_t)(q_def - 1U)
            : uvc_qtab_req;
        if (row != mjpeg_qtab_row)
            mjpeg_qtab_load(row);
    }

#if MS_SPDIF_CAPABLE
    if (dirty & CFG_DIRTY_SPDIF)
        audio_spdif_i2s_sync();
#endif

#if MS_HAS_HDMI_TX
    if (dirty & CFG_DIRTY_EDID)
        edid_filter_on_mode_change();
#endif

    if (dirty2 & CFG_DIRTY2_EDID_CMD)
        edid_apply_runtime_cmd(cfg_claim.edid_act, cfg_claim.edid_hold);

#if !MS_IS_S_SERIES
    if (dirty2 & CFG_DIRTY2_LOW_LATENCY) {
        if (video_running != 0U)
            frame_rate_apply();
        else
            uvc_mark_vs_dirty();
    }
    if (dirty2 & (CFG_DIRTY2_ASPECT | CFG_DIRTY2_DEINT))
        video_aspect_reapply();
#else
    if (dirty2 & (CFG_DIRTY2_ASPECT | CFG_DIRTY2_DEINT | CFG_DIRTY2_LOW_LATENCY)) {
        if (video_running != 0U)
            frame_rate_apply();
        else
            uvc_mark_vs_dirty();
    }
#endif
}
