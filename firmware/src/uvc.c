/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "irq.h"
#include "board.h"
#include "cfg.h"
#include "dwc3.h"
#include "usb.h"
#include "mjpeg.h"
#include "uvc.h"
#include "uvc_tables_gen.h"
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
#include "testgen.h"
#endif

#define UVC_PU_MIN              0U
#define UVC_PU_MAX              100U
#define UVC_PU_RES              1U
#define UVC_PU_DEF              50U

/* bHeaderLength=12, bmHeaderInfo=EOH|SCR|PTS (ERR=0 avoids V4L2_BUF_FLAG_ERROR on frame 0). */
#define UVC_HDR_ACTIVE          0x00008C0CUL
#define UVC_HDR_HALTED          0x00008C0CUL
#define UVC_VIDEO_TRB_LEN       12UL
#if MS_IS_S_SERIES
#define UVC_CLOCK_HZ            150000000UL
#else
#define UVC_CLOCK_HZ            125333333UL
#endif

/* Precomputed dwMaxVideoFrameSize (zero mul in usb_isr). */
static const __code uint32_t vs_frame_size_tbl[UVC_MAX_FRAMES] = {
    VS_FRAME_SIZE_TBL_INIT
};
#if MS_IS_S_SERIES
static const __code uint32_t vs_frame_size_nv12[UVC_SS_FRAMES_NV12] = {
    VS_FRAME_SIZE_NV12_INIT
};

static const __code uint32_t vs_frame_size_rgb24[UVC_SS_FRAMES_RGB24] = {
    VS_FRAME_SIZE_RGB24_INIT
};
#endif

#if MS_ENABLE_UVC_XU
static const __code uint8_t xu_key_tbl[UVC_XU_CFG_CONTROLS] = {
    CFG_KEY_NOSIG_MODE,
    CFG_KEY_RAW_BYPASS,
    CFG_KEY_SHARPNESS,
    CFG_KEY_MJPEG_Q,
    CFG_KEY_SPDIF_OUT,
    CFG_KEY_EDID_MODE,
    CFG_KEY_ASPECT_MODE,
    CFG_KEY_DEINTERLACE,
    CFG_KEY_MJPEG_VEHC,
    CFG_KEY_RGB_LIMIT,
    CFG_KEY_LOW_LATENCY
};

static const __code uint8_t xu_max_tbl[UVC_XU_NUM_CONTROLS] = {
    1U,
    3U,
    1U,
    4U,
#if MS_SPDIF_CAPABLE
    1U,
#else
    0U,
#endif
    1U,
#if MS_ASPECT_CAPABLE
    2U,
#else
    0U,
#endif
    1U,
    1U,
    2U,
    1U,
#if MS_TX_CTRL_CAPABLE && MS_HAS_HDMI_TX
    0x0FU,
#elif MS_TX_CTRL_CAPABLE
    0x04U,
#else
    0U,
#endif
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
    3U,
#else
    0U,
#endif
    1U,
    0U,
    2U
};
#endif

volatile __xdata uint8_t nosig_mode;
volatile __xdata uint8_t signal_present;
volatile __xdata uint8_t stream_live;
volatile __xdata uint8_t pu_dirty;
volatile __xdata uint8_t vs_dirty;
__xdata uint8_t video_running;
#if MS_IS_S_SERIES
volatile __xdata uint8_t video_stop_pending;
volatile __xdata uint8_t video_restarting;
#endif
__xdata uint8_t cur_format;
__xdata uint8_t cur_frame;
__xdata uint8_t stream_fps;
__xdata uint8_t uvc_qtab_req;
__xdata uint8_t pu_val[4];
__xdata uint8_t pu_sharpness_def;
#if MS_ASPECT_CAPABLE
__xdata uint8_t pu_aspect_def;
#endif

static __xdata uint8_t vs_probe[UVC_PROBE_LEN];
static __xdata uint8_t vs_commit[UVC_PROBE_LEN];
static __xdata uint8_t uvc_reply[UVC_PROBE_LEN];
static __xdata uint32_t vs_iv_tmp;
static __xdata uint16_t vs_qual_tmp;
static __xdata uint8_t vs_fmt_tmp;
static __xdata uint8_t vs_frm_tmp;
static __xdata uint8_t vc_error;
static __xdata uint8_t vs_error;

static void uvc_send_reply(uint16_t max_len) MS_NONBANKED
{
    if (setup.wLength > max_len)
        setup.wLength = max_len;
    dma_write_xdata(DMA_EP0_IN_BUF, uvc_reply, setup.wLength);
}

static void uvc_copy_probe(__xdata uint8_t *dst, const __xdata uint8_t *src) MS_NONBANKED
{
    uint8_t i;

    for (i = 0U; i < UVC_PROBE_LEN; i++)
        dst[i] = src[i];
}

static void uvc_vc_stall(uint8_t err) MS_NONBANKED
{
    vc_error = err;
    dwc.ep0_stall = 1U;
}

static void uvc_vs_stall(uint8_t err) MS_NONBANKED
{
    vs_error = err;
    dwc.ep0_stall = 1U;
}

static void uvc_vc_reply_u8(uint8_t v, uint8_t clr_err) MS_NONBANKED
{
    uvc_reply[0] = v;
    if (clr_err != 0U)
        vc_error = UVC_ERR_NO_ERROR;
    uvc_send_reply(1U);
}

static void uvc_vc_reply_le16(uint16_t v) MS_NONBANKED
{
    put_le16_x(uvc_reply, v);
    vc_error = UVC_ERR_NO_ERROR;
    uvc_send_reply(2U);
}

static uint8_t uvc_req_valid(uint8_t req) MS_NONBANKED
{
    if (req == UVC_SET_CUR)
        return (setup.bmRequestType == 0x21U) ? 1U : 0U;
    if (req >= UVC_GET_CUR && req <= UVC_GET_DEF)
        return (setup.bmRequestType == 0xA1U) ? 1U : 0U;
    return 0U;
}

static uint8_t vs_max_frame(uint8_t speed, uint8_t fmt) MS_NONBANKED
{
#if MS_IS_S_SERIES
    if (speed == USB_SPEED_SUPER) {
        if (fmt == UVC_FMT_MJPEG)
            return UVC_SS_FRAMES_MJPEG;
        if (fmt == UVC_FMT_YUY2)
            return UVC_SS_FRAMES_YUY2;
        if (fmt == UVC_FMT_NV12)
            return UVC_SS_FRAMES_NV12;
        if (fmt == UVC_FMT_RGB24)
            return UVC_SS_FRAMES_RGB24;
    }
#else
    if (fmt == UVC_FMT_MJPEG)
        return UVC_MAX_FRAMES;
    if (speed == USB_SPEED_SUPER && fmt == UVC_FMT_YUY2)
        return UVC_SS_FRAMES_YUY2;
#endif
    return UVC_NUM_FRAMES;
}

static uint32_t vs_frame_bytes(uint8_t fmt, uint8_t frame) MS_NONBANKED
{
#if MS_IS_S_SERIES
    if (fmt == UVC_FMT_NV12) {
        if (frame < 1U || frame > UVC_SS_FRAMES_NV12)
            frame = 1U;
        return vs_frame_size_nv12[frame - 1U];
    }
    if (fmt == UVC_FMT_RGB24) {
        if (frame < 1U || frame > UVC_SS_FRAMES_RGB24)
            frame = 1U;
        return vs_frame_size_rgb24[frame - 1U];
    }
    if (frame < 1U || frame > UVC_MAX_FRAMES)
        frame = 1U;
#else
    (void)fmt;
    if (frame < 1U || frame > UVC_MAX_FRAMES)
        frame = 1U;
#endif
    return vs_frame_size_tbl[frame - 1U];
}

/* Bytes 1..2 of the snapped LE32 intervals uniquely identify 240/144/120/60/50/30/25/10/5 fps. */
static uint8_t vs_interval_to_fps(uint8_t iv_b1, uint8_t iv_b2) MS_NONBANKED
{
    switch (iv_b2) {
#if MS_IS_S_SERIES
    case 0x00U: return 240U;
    case 0x01U: return (iv_b1 < 0x20U) ? 144U : 120U;
#endif
    case 0x02U: return 60U;
    case 0x03U: return 50U;
    case 0x05U: return 30U;
    case 0x06U: return 25U;
    case 0x0FU: return 10U;
    case 0x1EU: return 5U;
    default:
        (void)iv_b1;
        return 30U;
    }
}

static uint8_t vs_quality_to_qrow(uint16_t q) MS_NONBANKED
{
    if (q == 0U || q >= 6500U)
        return 0U;
    if (q >= 4500U)
        return 1U;
    if (q >= 3000U)
        return 2U;
    return 3U;
}

static const __code uint32_t vs_iv_tbl[] = {
#if MS_IS_S_SERIES
    IV_240FPS,
    IV_144FPS,
    IV_120FPS,
#endif
    IV_60FPS,
    IV_50FPS,
    IV_30FPS,
    IV_25FPS,
    IV_10FPS,
    IV_5FPS
};

#if MS_IS_S_SERIES
#define IV_IDX_240              0U
#define IV_IDX_144              1U
#define IV_IDX_120              2U
#define IV_IDX_60               3U
#define IV_IDX_50               4U
#define IV_IDX_30               5U
#define IV_IDX_25               6U
#define IV_IDX_10               7U
#define IV_IDX_5                8U
#else
#define IV_IDX_60               0U
#define IV_IDX_50               1U
#define IV_IDX_30               2U
#define IV_IDX_25               3U
#define IV_IDX_10               4U
#define IV_IDX_5                5U
#endif

static uint8_t vs_hs_yuy2_idx(uint8_t frame) MS_NONBANKED
{
    if (frame == 1U || frame == 4U)
        return IV_IDX_5;
    if (frame == 2U)
        return IV_IDX_10;
    return IV_IDX_30;
}

static uint8_t vs_default_idx(uint8_t speed, uint8_t fmt, uint8_t frame) MS_NONBANKED
{
#if MS_IS_S_SERIES
    if (speed == USB_SPEED_SUPER) {
        if (fmt == UVC_FMT_YUY2) {
            if (frame == 7U) return IV_IDX_50;
            if (frame == 8U) return IV_IDX_25;
        } else if ((fmt == UVC_FMT_NV12 && frame == 8U)
                   || (fmt == UVC_FMT_RGB24 && frame == 7U)) {
            return IV_IDX_30;
        }
        return ((fmt == UVC_FMT_YUY2 || fmt == UVC_FMT_NV12) && frame == 1U)
             ? IV_IDX_30 : IV_IDX_60;
    }
    if (fmt == UVC_FMT_MJPEG)
        return IV_IDX_60;
#else
    if (speed == USB_SPEED_SUPER || fmt == UVC_FMT_MJPEG) {
        if (frame == 6U || (fmt != UVC_FMT_MJPEG && frame == 1U))
            return IV_IDX_30;
        return IV_IDX_60;
    }
#endif
    return vs_hs_yuy2_idx(frame);
}

static uint8_t vs_min_idx(uint8_t speed, uint8_t fmt, uint8_t frame) MS_NONBANKED
{
#if MS_IS_S_SERIES
    if (speed == USB_SPEED_SUPER) {
        if (fmt == UVC_FMT_YUY2) {
            if (frame == 7U) return IV_IDX_50;
            if (frame == 8U) return IV_IDX_25;
            return IV_IDX_60;
        }
        if (fmt == UVC_FMT_MJPEG) {
            if (frame == 1U) return IV_IDX_240;
            if (frame == 7U) return IV_IDX_144;
            return IV_IDX_60;
        }
        if (fmt == UVC_FMT_NV12) {
            if (frame == 1U) return IV_IDX_120;
            if (frame == 8U) return IV_IDX_30;
            return IV_IDX_60;
        }
        if (fmt == UVC_FMT_RGB24 && frame == 7U)
            return IV_IDX_30;
        return IV_IDX_60;
    }
    if (fmt == UVC_FMT_MJPEG)
        return IV_IDX_60;
#else
    if (speed == USB_SPEED_SUPER || fmt == UVC_FMT_MJPEG) {
        if (frame == 6U)
            return IV_IDX_30;
        return IV_IDX_60;
    }
#endif
    return vs_hs_yuy2_idx(frame);
}

static uint8_t vs_max_idx(uint8_t speed, uint8_t fmt, uint8_t frame) MS_NONBANKED
{
#if MS_IS_S_SERIES
    if (speed == USB_SPEED_SUPER) {
        if (fmt == UVC_FMT_YUY2 && frame == 8U)
            return IV_IDX_25;
        return IV_IDX_30;
    }
    if (fmt == UVC_FMT_MJPEG)
        return IV_IDX_30;
    if (frame == 3U || frame == 5U || frame == 6U)
        return IV_IDX_10;
#else
    if (speed == USB_SPEED_SUPER || fmt == UVC_FMT_MJPEG)
        return IV_IDX_30;
    if (frame == 3U || frame == 5U)
        return IV_IDX_10;
#endif
    return IV_IDX_5;
}

/* Snap vs_iv_tmp to nearest legal discrete interval (ties prefer >= req). */
static void vs_snap_interval_tmp(uint8_t speed, uint8_t fmt, uint8_t frame) MS_NONBANKED
{
    uint16_t iv32;
    uint8_t idx;

    if (vs_iv_tmp == 0UL) {
        idx = vs_default_idx(speed, fmt, frame);
        goto done;
    }
    iv32 = (vs_iv_tmp >= 0x200000UL) ? 0xFFFFU : (uint16_t)(vs_iv_tmp >> 5);

#if MS_IS_S_SERIES
    if (speed == USB_SPEED_SUPER) {
        if (fmt == UVC_FMT_YUY2) {
            if (frame == 7U) {
                idx = (iv32 <= 8333U) ? IV_IDX_50 : IV_IDX_30;
                goto done;
            }
            if (frame == 8U) {
                idx = IV_IDX_25;
                goto done;
            }
        } else if (fmt == UVC_FMT_MJPEG) {
            if (frame == 1U) {
                if (iv32 < 1736U)      { idx = IV_IDX_240; goto done; }
                if (iv32 < 2387U)      { idx = IV_IDX_144; goto done; }
                if (iv32 < 3906U)      { idx = IV_IDX_120; goto done; }
            } else if (frame == 7U) {
                if (iv32 < 3689U)      { idx = IV_IDX_144; goto done; }
                goto snap_60_30;
            } else if (frame >= 8U) {
                goto snap_60_30;
            }
        } else if (fmt == UVC_FMT_NV12) {
            if (frame == 1U) {
                if (iv32 < 3906U)      { idx = IV_IDX_120; goto done; }
            } else if (frame == 7U) {
                goto snap_60_30;
            } else if (frame == 8U) {
                idx = IV_IDX_30;
                goto done;
            }
        } else if (fmt == UVC_FMT_RGB24) {
            if (frame == 7U) {
                idx = IV_IDX_30;
                goto done;
            }
        }
        goto snap_60_50_30;
    }
    if (fmt == UVC_FMT_MJPEG)
        goto snap_60_50_30;
#else
    if (frame == 6U && (speed == USB_SPEED_SUPER || fmt == UVC_FMT_MJPEG)) {
        idx = IV_IDX_30;
        goto done;
    }
    if (speed == USB_SPEED_SUPER || fmt == UVC_FMT_MJPEG)
        goto snap_60_50_30;
#endif
    if (frame == 1U || frame == 4U) {
        idx = IV_IDX_5;
    } else if (frame == 2U) {
        idx = (iv32 < 46875U) ? IV_IDX_10 : IV_IDX_5;
    } else if (iv32 <= 11458U) {
        idx = IV_IDX_30;
    } else if (iv32 < 21875U) {
        idx = IV_IDX_25;
    } else {
        idx = IV_IDX_10;
    }
    goto done;

#if MS_IS_S_SERIES
snap_60_30:
    idx = (iv32 < 7812U) ? IV_IDX_60 : IV_IDX_30;
    goto done;
#endif

snap_60_50_30:
    if (iv32 < 5729U)
        idx = IV_IDX_60;
    else if (iv32 <= 8333U)
        idx = IV_IDX_50;
    else
        idx = IV_IDX_30;

done:
    vs_iv_tmp = vs_iv_tbl[idx];
}

static void uvc_zero_reply(void) MS_NONBANKED
{
    uint8_t i;

    for (i = 0U; i < UVC_PROBE_LEN; i++)
        uvc_reply[i] = 0U;
}

static void uvc_put_le32_reply(uint8_t ofs, uint32_t v) MS_NONBANKED
{
    __xdata uint8_t *p = &uvc_reply[ofs];

    p[0] = (uint8_t)v;
    p[1] = (uint8_t)(v >> 8);
    p[2] = (uint8_t)(v >> 16);
    p[3] = (uint8_t)(v >> 24);
}

static void vs_build_record_tmp(void) MS_NONBANKED
{
    uvc_zero_reply();
    uvc_reply[2] = vs_fmt_tmp;
    uvc_reply[3] = vs_frm_tmp;
    uvc_put_le32_reply(4U, vs_iv_tmp);
    uvc_put_le32_reply(10U, UVC_CLOCK_HZ);
    if (vs_fmt_tmp == UVC_FMT_MJPEG && vs_qual_tmp != 0U) {
        if (vs_qual_tmp > 10000U)
            vs_qual_tmp = 10000U;
        put_le16_x(&uvc_reply[14], vs_qual_tmp);
    }
    uvc_put_le32_reply(18U, vs_frame_bytes(vs_fmt_tmp, vs_frm_tmp));
    uvc_put_le32_reply(22U, UVC_BULK_MAX_PAYLOAD);
}

static void vs_build_default(uint8_t speed) MS_NONBANKED
{
    vs_fmt_tmp = UVC_FMT_YUY2;
    vs_frm_tmp = 1U;
    vs_iv_tmp = vs_iv_tbl[vs_default_idx(speed, UVC_FMT_YUY2, 1U)];
    vs_qual_tmp = 0U;
    vs_build_record_tmp();
}

static void vs_normalize(void) MS_NONBANKED
{
    uint8_t max_frm;

    vs_fmt_tmp = uvc_reply[2];
    vs_frm_tmp = uvc_reply[3];
    vs_iv_tmp = get_le32_x(&uvc_reply[4]);
    vs_qual_tmp = get_le16_x(&uvc_reply[14]);

    if (vs_fmt_tmp < 1U || vs_fmt_tmp > UVC_NUM_FORMATS)
        vs_fmt_tmp = UVC_FMT_YUY2;
    max_frm = vs_max_frame(dwc.speed, vs_fmt_tmp);
    if (vs_frm_tmp < 1U || vs_frm_tmp > max_frm)
        vs_frm_tmp = 1U;

    vs_snap_interval_tmp(dwc.speed, vs_fmt_tmp, vs_frm_tmp);
    vs_build_record_tmp();
}

static void vs_load_defaults(uint8_t speed) MS_NONBANKED
{
    vs_build_default(speed);
    uvc_copy_probe(vs_probe, uvc_reply);
    uvc_copy_probe(vs_commit, uvc_reply);
    cur_format = UVC_FMT_YUY2;
    cur_frame = 1U;
    stream_fps = vs_interval_to_fps(vs_commit[5], vs_commit[6]);
    uvc_qtab_req = 0U;
    vs_dirty = 1U;
}

static int8_t pu_selector_index(uint8_t cs) MS_NONBANKED
{
    switch (cs) {
    case UVC_PU_BRIGHTNESS_CONTROL: return 0;
    case UVC_PU_CONTRAST_CONTROL:   return 1;
    case UVC_PU_HUE_CONTROL:        return 2;
    case UVC_PU_SATURATION_CONTROL: return 3;
    case UVC_PU_SHARPNESS_CONTROL:  return 4;
#if MS_ASPECT_CAPABLE
    case UVC_PU_BACKLIGHT_COMP_CONTROL: return 5;
#endif
    default:                        return -1;
    }
}

uint8_t uvc_want_stream(void) MS_NONBANKED
{
    return (nosig_mode == MS_NOSIG_COLORBAR || signal_present != 0U) ? 1U : 0U;
}

void uvc_init(void) MS_NONBANKED
{
    nosig_mode = cfg_live.nosig_mode;
    signal_present = 0U;
    stream_live = 0U;
    video_running = 0U;
#if MS_IS_S_SERIES
    video_stop_pending = 0U;
    video_restarting = 0U;
#endif
    vc_error = UVC_ERR_NO_ERROR;
    vs_error = UVC_ERR_NO_ERROR;
    pu_dirty = 0U;

    pu_val[0] = cfg_live.pu_def[0];
    pu_val[1] = cfg_live.pu_def[1];
    pu_val[2] = cfg_live.pu_def[2];
    pu_val[3] = cfg_live.pu_def[3];

    vs_load_defaults(USB_SPEED_SUPER);
}

void uvc_on_connect(void) MS_NONBANKED
{
    vs_load_defaults(dwc.speed);
}

void uvc_on_reset(void) MS_NONBANKED
{
    stream_live = 0U;
}

void uvc_on_set_config(uint8_t cfg) MS_NONBANKED
{
    if (cfg == 0U) {
        stream_live = 0U;
        return;
    }
    if (uvc_want_stream() != 0U) {
        uvc_stream_start(0U);
    } else {
        XBYTE[REG_ISO_PKT_SIZE16] = 0x80U;
        XBYTE[REG_ISO_CTL] = 0x80U;
        stream_live = 0U;
    }
}

static void uvc_ep7_kick_trbs(uint16_t ctrl1) MS_NONBANKED
{
    dwc3_trb(DMA_EP7_TRB,  DMA_VIDEO_A, (uint16_t)UVC_VIDEO_TRB_LEN,
             (uint16_t)DWC3_TRB_CTRL_NORMAL_NOIOC);
    dwc3_trb(DMA_EP7_TRB1, DMA_VIDEO_B, (uint16_t)UVC_VIDEO_TRB_LEN, ctrl1);
    dwc3_video_kick();
}

static const __code uint8_t uvc_iso_init[8] = {
    0x00U, 0x00U,
#if MS_IS_S_SERIES
    0x00U, 0x80U, 0x00U, 0x40U,
#else
    0x00U, 0x78U, 0x00U, 0x3CU,
#endif
    (uint8_t)DMA_EP7_TRB, (uint8_t)(DMA_EP7_TRB >> 8),
};

void uvc_stream_start(uint8_t halted_hdr) MS_NONBANKED
{
    uint32_t hdr = (halted_hdr != 0U) ? UVC_HDR_HALTED : UVC_HDR_ACTIVE;
    uint8_t i;

    if (!(dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_ENABLED))
        return;

    XBYTE[REG_SBLK_EVBUF_L] = (uint8_t)DMA_EVENT_BUF;
    XBYTE[REG_SBLK_EVBUF_H] = (uint8_t)(DMA_EVENT_BUF >> 8);
    stream_live = 0U;

    /* Program bulk double-buffer streamer (non-S: 0xF120 2x15K; S: 0xF720 2x16K). */
    XBYTE[REG_ISO_CTL] = 0x80U;
    for (i = 0U; i < 8U; i++)
        XBYTE[REG_ISO_DMA_ADDR + i] = uvc_iso_init[i];

    dma_write32(DMA_VIDEO_A, hdr);
    dma_write32(DMA_VIDEO_B, hdr);

    dwc3_link_trb(DMA_EP7_LINK_TRB, DMA_EP7_TRB);
    uvc_ep7_kick_trbs((uint16_t)DWC3_TRB_CTRL_NORMAL);
    XBYTE[REG_ISO_PKT_SIZE16] = 0x00U;
}

#if MS_IS_S_SERIES
void uvc_stream_arm_hw(void) MS_NONBANKED
{
    uvc_ep7_kick_trbs((uint16_t)DWC3_TRB_CTRL_NORMAL_NOIOC);
    XBYTE[REG_ISO_CTL] = 0x89U;
}
#endif

void uvc_stream_arm(void) MS_NONBANKED
{
    if (uvc_want_stream() == 0U)
        return;

    stream_live = 1U;
#if MS_IS_S_SERIES
    /* Defer EP7 kick and SBLK enable together until stream_state_sync() completes
     * pipeline setup; kicking TRBs while REG_ISO_CTL == 0x80 lets DWC3 drain both
     * NOIOC TRBs and stall EP7 before the hardware streamer turns on. */
    if (video_restarting != 0U || video_running == 0U || vs_dirty != 0U
        || (XBYTE[REG_ISO_CTL] & 0x09U) == 0x09U)
        return;
    uvc_stream_arm_hw();
#else
    uvc_ep7_kick_trbs((uint16_t)DWC3_TRB_CTRL_NORMAL_NOIOC);
    XBYTE[REG_ISO_CTL] = 0x89U;
#endif
}

void uvc_stream_stop_ep7(void) MS_NONBANKED
{
    uint32_t cmd;
    uint16_t t;
    uint8_t started = (dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED) ? 1U : 0U;

    if (started != 0U) {
        cmd = DWC3_DEPCMD_ENDTRANSFER | DWC3_DEPCMD_HIPRI_FORCERM
            | DWC3_DEPCMD_PARAM(dwc.eps[DWC3_EP_VIDEO_IN].resource_index);
        (void)dwc3_send_ep_cmd(DWC3_EP_VIDEO_IN, cmd, 0UL, 0UL);
    }
    /* Silicon rule: flush SBLK FIFO while ISO_CTL is still active, then park ISO_CTL=0x80.
     * Writing ISO_PKT_SIZE16=0x80 after ISO_CTL=0x80 leaves f0/f1 stuck full. */
    XBYTE[REG_ISO_PKT_SIZE16] = 0x80U;
    XBYTE[REG_ISO_CTL] = 0x80U;
    if (started != 0U) {
        /* DWC3 6.3.2.5.7: >= 100 us settle after ENDTRANSFER (CMDIOC=0); ISR-local loop. */
#if MS_DEMO_HOOKS
        t = ((uint16_t)cpu_mhz << 4) + (uint16_t)cpu_mhz;
#else
        t = (MS_CPU_MHZ == 48U) ? 800U : 400U;
#endif
        do {
            NOP();
            NOP();
        } while (--t != 0U);
    }
    stream_live = 0U;
    dwc.eps[DWC3_EP_VIDEO_IN].resource_index = 0U;
    dwc.eps[DWC3_EP_VIDEO_IN].flags &=
        (uint8_t)~(DWC3_EP_TRANSFER_STARTED | DWC3_EP_END_TRANSFER_PENDING);
}

#if MS_IS_S_SERIES
static void uvc_s_sdram_disarm(uint16_t base) MS_NONBANKED
{
    XBYTE[base + 0x01U] &= (uint8_t)~0x2BU;
    XBYTE[base + 0x0BU] &= (uint8_t)~0xA0U;
}

/* Non-banked S-series capture park for usb_isr CLEAR_FEATURE(HALT). */
static void uvc_s_video_park_isr(void) MS_NONBANKED
{
    XBYTE[REG_VIDEO_MUTE]    |= 0x01U;
    XBYTE[REG_CAP_WIN_F04D]  &= 0x9FU;
    XBYTE[REG_CAPTURE_CTL]   &= 0x0CU;
    XBYTE[REG_CAP_PATH_F04C] &= 0xF8U;
    XBYTE[REG_SYS_F008]      &= (uint8_t)~0x04U;
    if (mjpeg_enabled != 0U) {
        XBYTE[REG_MJPEG_HEAD]      = 0x00U;
        XBYTE[REG_MJPEG_HEAD + 1U] = 0x00U;
        XBYTE[REG_MJPEG_HEAD + 2U] = 0x00U;
        XBYTE[REG_MJPEG_HEAD + 3U] = 0x00U;
        XBYTE[REG_MJPEG_CTRL]      = 0x00U;
        mjpeg_enabled = 0U;
    }
    /* Disarm all 3 SDRAM window blocks + NV12 dual-buffer handshake before gating clocks off. */
    XBYTE[REG_RX_F5BF] = 0x00U;
    uvc_s_sdram_disarm(REG_S_MJPEG_SDRAM_BASE);
    uvc_s_sdram_disarm(0xF580U);
    uvc_s_sdram_disarm(REG_S_NV12_UV_SDRAM);
    XBYTE[REG_CAP_HOLD_F050] |= 0x01U;
    XBYTE[REG_RX_SYS_F065]   &= (uint8_t)~0x01U;
    XBYTE[REG_S_PATH_F06C]    = (XBYTE[REG_S_PATH_F06C] & (uint8_t)~0x01U) | 0x06U;
    XBYTE[REG_S_PATH_F06D]   |= 0x20U;
    XBYTE[REG_S_PATH_F06E]   &= 0xF8U;
    XBYTE[REG_S_PATH_F06F]   &= 0xF0U;
    XBYTE[REG_S_IN_OUT]      &= 0xF3U;
    XBYTE[REG_S_SC_F660]     &= (uint8_t)~0x01U;
#if MS_DEMO_HOOKS && MS_DEMO_SDRAM_PERSIST
    /* Keep S-series SDRAM clocks/resets live across stop/reopen. */
    XBYTE[REG_USB_RST_CTL]   &= 0x7FU;
    XBYTE[REG_SYS_F00C]      &= 0xFEU;
#elif MS_DEMO_HOOKS
#if MS_HAS_HDMI_TX
    XBYTE[REG_USB_RST_CTL]   &= 0x27U;
#else
    XBYTE[REG_USB_RST_CTL]   &= 0x07U;
#endif
    XBYTE[REG_SYS_F00C]      &= 0xA0U;
    XBYTE[REG_SYS_F003]      &= 0x07U;
    XBYTE[REG_SYS_F004]      &= 0xA0U;
#else
    {
        uint8_t keep = (osd_live_valid != 0U || osd_rx_armed != 0U) ? 0x40U : 0x00U;
        if (keep == 0U)
            osd_sdram_awake = 0U;
#if MS_HAS_HDMI_TX
        XBYTE[REG_USB_RST_CTL] &= (uint8_t)(0x27U | keep);
#else
        XBYTE[REG_USB_RST_CTL] &= (uint8_t)(0x07U | keep);
#endif
        XBYTE[REG_SYS_F003]    &= (uint8_t)(0x07U | keep);
    }
    XBYTE[REG_SYS_F00C]      &= 0xA0U;
    XBYTE[REG_SYS_F004]      &= 0xA0U;
#endif
    video_running = 0U;
    video_restarting = 0U;
    video_stop_pending = 1U;
    vs_dirty = 1U;
}
#endif

void uvc_on_ep7_clear_halt(void) MS_NONBANKED
{
    if ((dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED) != 0U) {
#if MS_IS_S_SERIES
        uint8_t park = (stream_live != 0U || video_running != 0U || video_restarting != 0U) ? 1U : 0U;
#endif
        uvc_stream_stop_ep7();
#if MS_IS_S_SERIES
        if (park != 0U)
            uvc_s_video_park_isr();
#endif
    }
    dwc3_ep_set_halt(DWC3_EP_VIDEO_IN, 0U);
    if (uvc_want_stream() != 0U) {
        uvc_stream_start(1U);
        int1_tick_count = 0U;
    }
}

void uvc_on_ep7_end_complete(void) MS_NONBANKED
{
    stream_live = 0U;
    dwc.eps[DWC3_EP_VIDEO_IN].resource_index = 0U;
    dwc.eps[DWC3_EP_VIDEO_IN].flags &=
        (uint8_t)~(DWC3_EP_END_TRANSFER_PENDING | DWC3_EP_TRANSFER_STARTED);
}

void uvc_vc_setup(void) MS_NONBANKED
{
    uint8_t entity = setup.wIndex_hi;
    uint8_t cs = setup.wValue_hi;
    uint8_t req = setup.bRequest;
    int8_t idx;
    uint8_t val8;
    uint16_t val16;

    if (uvc_req_valid(req) == 0U)
        goto inv_req;

    if (entity > UVC_VC_ENTITY_MAX) {
        uvc_vc_stall(UVC_ERR_INVALID_UNIT);
        return;
    }

    if (setup.wValue_lo != 0U)
        goto inv_ctl;

    if (entity == UVC_VC_ENTITY_IF) {
        if (setup.wLength == 0U)
            goto inv_req;
        if (cs != UVC_VC_REQUEST_ERROR_CODE_CONTROL && cs != UVC_VC_VIDEO_POWER_MODE_CONTROL)
            goto inv_ctl;
        if (req == UVC_GET_INFO) {
            uvc_vc_reply_u8(0x01U, (cs == UVC_VC_VIDEO_POWER_MODE_CONTROL) ? 1U : 0U);
            return;
        }
        if (req == UVC_GET_CUR || (cs == UVC_VC_VIDEO_POWER_MODE_CONTROL && req == UVC_GET_DEF)) {
            val8 = (cs == UVC_VC_REQUEST_ERROR_CODE_CONTROL) ? vc_error : 0x00U;
            goto reply_u8;
        }
        goto inv_req;
    }

#if MS_ENABLE_UVC_XU
    if (entity == UVC_VC_ENTITY_XU) {
        uint8_t xu_idx;
        uint8_t maxv;

        if (cs < 1U || cs > UVC_XU_NUM_CONTROLS)
            goto inv_ctl;
        xu_idx = (uint8_t)(cs - 1U);
        maxv = xu_max_tbl[xu_idx];

        if (req == UVC_SET_CUR) {
            if (recovery_mode || maxv == 0U)
                goto inv_req;
            if (cs == UVC_XU_CS_NVS_CMD) {
                if (nvs_flash_ok == 0U)
                    goto inv_req;
                if (nvs_pending_op != 0U) {
                    uvc_vc_stall(UVC_ERR_NOT_READY);
                    return;
                }
            }
            if (setup.wLength != 1U)
                uvc_vc_stall(UVC_ERR_OUT_OF_RANGE);
            return;
        }

        if (setup.wLength == 0U)
            goto inv_req;

        if (req == UVC_GET_LEN) {
            if (setup.wLength < 2U)
                goto inv_req;
            val16 = (cs == UVC_XU_CS_RX_TELEMETRY) ? 8U : 1U;
            goto reply_u16;
        }

        if (req == UVC_GET_INFO) {
            val8 = (maxv != 0U) ? 0x03U : 0x01U;
            goto reply_u8;
        }

        if (cs == UVC_XU_CS_RX_TELEMETRY) {
            uint8_t b11;
            if (req != UVC_GET_CUR)
                goto inv_req;
            b11 = XBYTE[XRAM_TELEMETRY_BASE + 0x11U];
            uvc_reply[0] = XBYTE[XRAM_TELEMETRY_BASE + 0x04U];
            uvc_reply[1] = XBYTE[XRAM_TELEMETRY_BASE + 0x18U];
            uvc_reply[2] = (uint8_t)((XBYTE[XRAM_TELEMETRY_BASE + 0x0EU] & 0x0FU)
                                     | (uint8_t)((b11 & 0x03U) << 4)
                                     | (uint8_t)((b11 & 0x30U) << 2));
            uvc_reply[3] = (uint8_t)((XBYTE[XRAM_TELEMETRY_BASE + 0x0FU] & 0x0FU)
                                     | (b11 & 0xC0U));
            uvc_reply[4] = XBYTE[XRAM_TELEMETRY_BASE + 0x06U];
            uvc_reply[5] = XBYTE[XRAM_TELEMETRY_BASE + 0x07U];
            uvc_reply[6] = XBYTE[XRAM_TELEMETRY_BASE + 0x08U];
            uvc_reply[7] = XBYTE[XRAM_TELEMETRY_BASE + 0x09U];
            vc_error = UVC_ERR_NO_ERROR;
            uvc_send_reply(8U);
            return;
        }

        if (req == UVC_GET_MIN) {
            val8 = 0U;
        } else if (req == UVC_GET_MAX) {
            val8 = maxv;
        } else if (req == UVC_GET_RES) {
            val8 = 1U;
        } else if (req == UVC_GET_DEF) {
            val8 = (cs <= UVC_XU_CFG_CONTROLS) ? cfg_get_default_key(xu_key_tbl[xu_idx]) : 0U;
        } else if (req == UVC_GET_CUR) {
            if (cs <= UVC_XU_CFG_CONTROLS) {
                val8 = ((const __xdata uint8_t *)&cfg_live)[xu_key_tbl[xu_idx]];
            } else if (cs == UVC_XU_CS_TX_PRIVACY) {
                val8 = 0U;
#if MS_TX_CTRL_CAPABLE
                if (tx_ctrl.tx_blank_en != 0U)
                    val8 |= 0x01U;
                if ((tx_ctrl.aud_flags & TX_AUD_F_MUTE) != 0U)
                    val8 |= 0x02U;
                if (tx_ctrl.cap_blank_en != 0U)
                    val8 |= 0x04U;
                if (tx_ctrl.avmute_en != 0U)
                    val8 |= 0x08U;
#endif
            } else if (cs == UVC_XU_CS_TX_AUDIO_SRC) {
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
                val8 = tx_ctrl.aud_src;
#else
                val8 = 0U;
#endif
            } else if (cs == UVC_XU_CS_FREEZE_FRAME) {
                val8 = capture_freeze_en;
            } else { /* UVC_XU_CS_NVS_CMD */
                val8 = (uint8_t)((nvs_state & 0x03U)
                                 | (nvs_flash_ok ? 0x04U : 0U)
                                 | ((nvs_active_sec <= 1U) ? 0x08U : 0U)
                                 | (uint8_t)(nvs_last_err << 4));
            }
        } else {
            goto inv_req;
        }
        goto reply_u8;
    }
#endif

    if (entity != UVC_VC_ENTITY_PU)
        goto inv_ctl;

    idx = pu_selector_index(cs);
    if (idx < 0)
        goto inv_ctl;

    if (req == UVC_SET_CUR) {
        if (setup.wLength != 2U)
            uvc_vc_stall(UVC_ERR_OUT_OF_RANGE);
        return;
    }

    if (setup.wLength == 0U)
        goto inv_req;

    if (req == UVC_GET_INFO) {
        val8 = 0x03U;
        goto reply_u8;
    }

    switch (req) {
    case UVC_GET_CUR:
#if MS_ASPECT_CAPABLE
        if (idx == 5)
            val16 = cfg_live.aspect_mode;
        else
#endif
            val16 = (idx == 4) ? cfg_live.sharpness : pu_val[(uint8_t)idx];
        break;
    case UVC_GET_MIN:
        val16 = UVC_PU_MIN;
        break;
    case UVC_GET_MAX:
#if MS_ASPECT_CAPABLE
        val16 = (idx == 5) ? 2U : (idx == 4) ? 1U : UVC_PU_MAX;
#else
        val16 = (idx == 4) ? 1U : UVC_PU_MAX;
#endif
        break;
    case UVC_GET_RES:
        val16 = UVC_PU_RES;
        break;
    case UVC_GET_DEF:
#if MS_ASPECT_CAPABLE
        if (idx == 5)
            val16 = pu_aspect_def;
        else
#endif
            val16 = (idx == 4) ? pu_sharpness_def : cfg_live.pu_def[(uint8_t)idx];
        break;
    case UVC_GET_LEN:
        val16 = 2U;
        break;
    default:
        goto inv_req;
    }

reply_u16:
    uvc_vc_reply_le16(val16);
    return;

reply_u8:
    uvc_vc_reply_u8(val8, 1U);
    return;

inv_req:
    uvc_vc_stall(UVC_ERR_INVALID_REQUEST);
    return;

inv_ctl:
    uvc_vc_stall(UVC_ERR_INVALID_CONTROL);
}

void uvc_vc_out_complete(void) MS_NONBANKED
{
    __xdata uint8_t buf[2];
    int8_t idx;
    uint16_t val;

#if MS_ENABLE_UVC_XU
        if (setup.bRequest == UVC_SET_CUR && setup.wIndex_hi == UVC_VC_ENTITY_XU) {
        uint8_t cs = setup.wValue_hi;
        uint8_t xu_idx = (uint8_t)(cs - 1U);
        uint8_t maxv;
        uint8_t v;
        uint8_t err = UVC_ERR_OUT_OF_RANGE;

        /* Setup stage already validated cs, wValue_lo, wLength==1, recovery, RO controls. */
        maxv = xu_max_tbl[xu_idx];
        dma_read_xdata(DMA_EP0_OUT_BUF, buf, 1U);
        v = buf[0];
        if (cs <= UVC_XU_CFG_CONTROLS) {
            uint8_t ce = cfg_set_key_val(xu_key_tbl[xu_idx], v);
            if (ce != CFG_ERR_OK) {
                if (ce == CFG_ERR_RECOVERY)
                    err = UVC_ERR_INVALID_REQUEST;
                goto xu_stall;
            }
        } else if (v > maxv) {
            goto xu_stall;
        } else if (cs == UVC_XU_CS_TX_PRIVACY) {
#if MS_TX_CTRL_CAPABLE && MS_HAS_HDMI_TX
            tx_ctrl.tx_blank_en = (v & 0x01U) ? 1U : 0U;
            tx_ctrl.aud_flags = (tx_ctrl.aud_flags & (uint8_t)~TX_AUD_F_MUTE)
                              | ((v & 0x02U) ? TX_AUD_F_MUTE : 0U);
            tx_ctrl.cap_blank_en = (v & 0x04U) ? 1U : 0U;
            tx_ctrl.avmute_en = (v & 0x08U) ? 1U : 0U;
            tx_ctrl_dirty |= (TX_DIRTY_BLANK | TX_DIRTY_CAP);
#elif MS_TX_CTRL_CAPABLE
            if ((v & (uint8_t)~0x04U) != 0U)
                goto xu_stall;
            tx_ctrl.cap_blank_en = (v & 0x04U) ? 1U : 0U;
            tx_ctrl_dirty |= TX_DIRTY_CAP;
#endif
        } else if (cs == UVC_XU_CS_TX_AUDIO_SRC) {
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
            tx_ctrl.aud_src = v;
            tx_ctrl_dirty |= TX_DIRTY_AUD_SRC;
#endif
        } else if (cs == UVC_XU_CS_FREEZE_FRAME) {
            capture_freeze_en = v;
            capture_freeze_dirty = 1U;
        } else if (v != 0U) { /* UVC_XU_CS_NVS_CMD */
            if (nvs_pending_op != 0U) {
                err = UVC_ERR_NOT_READY;
                goto xu_stall;
            }
            nvs_last_err = NVS_ERR_OK;
            nvs_state = NVS_STATE_PENDING;
            nvs_pending_op = v;
        }
        vc_error = UVC_ERR_NO_ERROR;
        return;
    xu_stall:
        uvc_vc_stall(err);
        return;
    }
#endif

    if (setup.bRequest != UVC_SET_CUR || setup.wIndex_hi != UVC_VC_ENTITY_PU
        || setup.wLength != 2U) {
        uvc_vc_stall(UVC_ERR_INVALID_REQUEST);
        return;
    }

    idx = pu_selector_index(setup.wValue_hi);
    if (idx < 0) {
        uvc_vc_stall(UVC_ERR_INVALID_CONTROL);
        return;
    }

    dma_read_xdata(DMA_EP0_OUT_BUF, buf, 2U);
    val = get_le16_x(buf);
#if MS_ASPECT_CAPABLE
    if (val > ((idx == 5) ? 2U : (idx == 4) ? 1U : UVC_PU_MAX)) {
#else
    if (val > ((idx == 4) ? 1U : UVC_PU_MAX)) {
#endif
        uvc_vc_stall(UVC_ERR_OUT_OF_RANGE);
        return;
    }

    if (idx == 4) {
        cfg_live.sharpness = (uint8_t)val;
        cfg_dirty |= CFG_DIRTY_SHARPNESS;
#if MS_ASPECT_CAPABLE
    } else if (idx == 5) {
        cfg_live.aspect_mode = (uint8_t)val;
        cfg_dirty2 |= CFG_DIRTY2_ASPECT;
#endif
    } else {
        pu_val[(uint8_t)idx] = (uint8_t)val;
        pu_dirty |= (uint8_t)(1U << (uint8_t)idx);
    }
    vc_error = UVC_ERR_NO_ERROR;
}

void uvc_vs_setup(void) MS_NONBANKED
{
    uint8_t cs = setup.wValue_hi;
    uint8_t req = setup.bRequest;
    uint8_t fmt;
    uint8_t frame;

    if (uvc_req_valid(req) == 0U)
        goto vs_inv_req;

    if (setup.wIndex_hi != 0U || setup.wValue_lo != 0U)
        goto vs_inv_ctl;

    if (cs == UVC_VS_STREAM_ERROR_CODE_CONTROL) {
        if (setup.wLength >= 1U) {
            if (req == UVC_GET_CUR || req == UVC_GET_INFO) {
                uvc_reply[0] = (req == UVC_GET_CUR) ? vs_error : 0x01U;
                if (req == UVC_GET_CUR)
                    vs_error = UVC_ERR_NO_ERROR;
                uvc_send_reply(1U);
                return;
            }
        }
        goto vs_inv_req;
    }

    if (cs != UVC_VS_PROBE_CONTROL && cs != UVC_VS_COMMIT_CONTROL)
        goto vs_inv_ctl;

    if (req == UVC_SET_CUR) {
        if (setup.wLength < UVC_PROBE_LEN || setup.wLength > UVC_PROBE_MAX_LEN)
            uvc_vs_stall(UVC_ERR_OUT_OF_RANGE);
        return;
    }

    if (setup.wLength == 0U)
        goto vs_inv_req;

    if (req == UVC_GET_LEN) {
        put_le16_x(uvc_reply, UVC_PROBE_LEN);
        vs_error = UVC_ERR_NO_ERROR;
        uvc_send_reply(2U);
        return;
    }

    if (req == UVC_GET_INFO) {
        uvc_reply[0] = 0x03U;
        vs_error = UVC_ERR_NO_ERROR;
        uvc_send_reply(1U);
        return;
    }

    if (req == UVC_GET_CUR) {
        uvc_copy_probe(uvc_reply, (cs == UVC_VS_COMMIT_CONTROL) ? vs_commit : vs_probe);
        goto reply_probe;
    }

    /* Serve GET_MIN/GET_MAX/GET_DEF for both VS_PROBE and VS_COMMIT (host compatibility). */
    fmt = vs_probe[2];
    if (fmt < 1U || fmt > UVC_NUM_FORMATS)
        fmt = UVC_FMT_YUY2;
    frame = vs_probe[3];
    if (frame < 1U || frame > vs_max_frame(dwc.speed, fmt))
        frame = 1U;

    if (req == UVC_GET_MIN || req == UVC_GET_MAX) {
        uvc_copy_probe(uvc_reply, vs_probe);
        uvc_put_le32_reply(4U,
                           vs_iv_tbl[(req == UVC_GET_MIN) ? vs_min_idx(dwc.speed, fmt, frame)
                                                          : vs_max_idx(dwc.speed, fmt, frame)]);
        put_le16_x(&uvc_reply[14],
                   (fmt == UVC_FMT_MJPEG && req == UVC_GET_MAX) ? 10000U : 0U);
        goto reply_probe;
    }

    if (req == UVC_GET_RES && cs == UVC_VS_PROBE_CONTROL) {
        uvc_zero_reply();
        if (fmt == UVC_FMT_MJPEG)
            uvc_reply[14] = 1U;
        goto reply_probe;
    }

    if (req == UVC_GET_DEF) {
        vs_build_default(dwc.speed);
    reply_probe:
        vs_error = UVC_ERR_NO_ERROR;
        uvc_send_reply(UVC_PROBE_LEN);
        return;
    }

vs_inv_req:
    uvc_vs_stall(UVC_ERR_INVALID_REQUEST);
    return;

vs_inv_ctl:
    uvc_vs_stall(UVC_ERR_INVALID_CONTROL);
}

void uvc_vs_out_complete(void) MS_NONBANKED
{
    uint16_t qual;

    if (setup.bRequest != UVC_SET_CUR
        || setup.wLength < UVC_PROBE_LEN || setup.wLength > UVC_PROBE_MAX_LEN
        || (setup.wValue_hi != UVC_VS_PROBE_CONTROL
            && setup.wValue_hi != UVC_VS_COMMIT_CONTROL)) {
        uvc_vs_stall(UVC_ERR_INVALID_REQUEST);
        return;
    }

    dma_read_xdata(DMA_EP0_OUT_BUF, uvc_reply, UVC_PROBE_LEN);
    vs_normalize();
    uvc_copy_probe(vs_probe, uvc_reply);

    if (setup.wValue_hi == UVC_VS_COMMIT_CONTROL) {
        uvc_copy_probe(vs_commit, vs_probe);
        cur_format = vs_commit[2];
        cur_frame = vs_commit[3];
        stream_fps = vs_interval_to_fps(vs_commit[5], vs_commit[6]);
        if (cur_format == UVC_FMT_MJPEG) {
            qual = get_le16_x(&vs_commit[14]);
            uvc_qtab_req = vs_quality_to_qrow(qual);
        }
        vs_dirty = 1U;

        if (uvc_want_stream() != 0U
            && (dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_ENABLED) != 0U) {
#if MS_IS_S_SERIES
            if (stream_live != 0U
                && (dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED) != 0U) {
                uvc_stream_stop_ep7();
                uvc_stream_start(0U);
                stream_live = 1U;
            } else if (!(dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED)) {
                uvc_stream_start(0U);
            } else {
                /* EP7 already primed by uvc_on_ep7_clear_halt() (stream_live == 0):
                 * refresh TRB buffers to active header without another ENDTRANSFER. */
                dma_write32(DMA_VIDEO_A, UVC_HDR_ACTIVE);
                dma_write32(DMA_VIDEO_B, UVC_HDR_ACTIVE);
            }
#else
            if (!(dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED))
                uvc_stream_start(0U);
#endif
        }
    }

    vs_error = UVC_ERR_NO_ERROR;
}

void uvc_mark_vs_dirty(void) MS_NONBANKED
{
    EA = 0;
    vs_dirty = 1U;
    EA = 1;
}
