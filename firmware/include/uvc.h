/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef UVC_H
#define UVC_H

#include <stdint.h>
#include "config.h"
#include "cfg.h"

/* No-signal streaming policy when signal_present == 0 */
#define MS_NOSIG_COLORBAR       0U
#define MS_NOSIG_HOLD_STREAM    1U

#if !defined(MS_NOSIG_MODE_DEFAULT) && defined(MS_NOSIG_DEFAULT)
#define MS_NOSIG_MODE_DEFAULT   MS_NOSIG_DEFAULT
#endif
#ifndef MS_NOSIG_MODE_DEFAULT
#define MS_NOSIG_MODE_DEFAULT   MS_NOSIG_COLORBAR
#endif

enum uvc_iface {
    UVC_IF_VC = 0,
    UVC_IF_VS = 1,
};

enum uvc_vc_entity {
    UVC_VC_ENTITY_IF  = 0,
    UVC_VC_ENTITY_IT  = 1,
    UVC_VC_ENTITY_PU  = 2,
    UVC_VC_ENTITY_OT  = 3,
#if MS_ENABLE_UVC_XU
    UVC_VC_ENTITY_XU  = 4,
    UVC_VC_ENTITY_MAX = UVC_VC_ENTITY_XU,
#else
    UVC_VC_ENTITY_MAX = UVC_VC_ENTITY_OT,
#endif
};

#if MS_ENABLE_UVC_XU
/* Optional Extension Unit control selectors (CS 1..16, bControlSize = 2). */
enum uvc_xu_cs {
    UVC_XU_CS_NOSIG_MODE      = 1,
    UVC_XU_CS_RAW_BYPASS_MODE = 2,
    UVC_XU_CS_SHARPNESS       = 3,
    UVC_XU_CS_MJPEG_Q_DEFAULT = 4,
    UVC_XU_CS_SPDIF_OUT_MODE  = 5,
    UVC_XU_CS_EDID_MODE       = 6,
    UVC_XU_CS_ASPECT_MODE     = 7,
    UVC_XU_CS_DEINTERLACE     = 8,
    UVC_XU_CS_MJPEG_VEHC      = 9,
    UVC_XU_CS_RGB_LIMIT       = 10,
    UVC_XU_CS_LOW_LATENCY     = 11,
    UVC_XU_CS_TX_PRIVACY      = 12,
    UVC_XU_CS_TX_AUDIO_SRC    = 13,
    UVC_XU_CS_FREEZE_FRAME    = 14,
    UVC_XU_CS_RX_TELEMETRY    = 15,
    UVC_XU_CS_NVS_CMD         = 16,
    UVC_XU_CFG_CONTROLS       = 11,
    UVC_XU_NUM_CONTROLS       = 16,
};
#endif

enum uvc_req {
    UVC_SET_CUR  = 0x01,
    UVC_GET_CUR  = 0x81,
    UVC_GET_MIN  = 0x82,
    UVC_GET_MAX  = 0x83,
    UVC_GET_RES  = 0x84,
    UVC_GET_LEN  = 0x85,
    UVC_GET_INFO = 0x86,
    UVC_GET_DEF  = 0x87,
};

enum uvc_vc_cs {
    UVC_VC_VIDEO_POWER_MODE_CONTROL   = 0x01,
    UVC_VC_REQUEST_ERROR_CODE_CONTROL = 0x02,
};

enum uvc_pu_cs {
    UVC_PU_BACKLIGHT_COMP_CONTROL = 0x01,
    UVC_PU_BRIGHTNESS_CONTROL     = 0x02,
    UVC_PU_CONTRAST_CONTROL       = 0x03,
    UVC_PU_HUE_CONTROL            = 0x06,
    UVC_PU_SATURATION_CONTROL     = 0x07,
    UVC_PU_SHARPNESS_CONTROL      = 0x08,
};

enum uvc_vs_cs {
    UVC_VS_PROBE_CONTROL             = 0x01,
    UVC_VS_COMMIT_CONTROL            = 0x02,
    UVC_VS_STREAM_ERROR_CODE_CONTROL = 0x06,
};

/* UVC 1.0 request error codes (Table 4-4) */
enum uvc_err_code {
    UVC_ERR_NO_ERROR        = 0x00,
    UVC_ERR_NOT_READY       = 0x01,
    UVC_ERR_OUT_OF_RANGE    = 0x04,
    UVC_ERR_INVALID_UNIT    = 0x05,
    UVC_ERR_INVALID_CONTROL = 0x06,
    UVC_ERR_INVALID_REQUEST = 0x07,
};

/* UVC 1.0 format & frame indices (strictly ascending per UVC 1.0 3.9.2.3) */
enum uvc_fmt_idx {
    UVC_FMT_YUY2 = 1,
    UVC_FMT_MJPEG = 2,
#if MS_IS_S_SERIES
    UVC_FMT_NV12 = 3,
    UVC_FMT_RGB24 = 4,
    UVC_NUM_FORMATS = 4,
#else
    UVC_NUM_FORMATS = 2,
#endif
};

enum uvc_frame_limits {
#if MS_IS_S_SERIES
    UVC_MAX_FRAMES      = 9,
    UVC_SS_FRAMES_YUY2  = 8,
    UVC_SS_FRAMES_MJPEG = 9,
    UVC_SS_FRAMES_NV12  = 8,
    UVC_SS_FRAMES_RGB24 = 7,
    UVC_NUM_FRAMES      = 6,
#else
    UVC_MAX_FRAMES      = 6,
    UVC_SS_FRAMES_YUY2  = 6,
    UVC_NUM_FRAMES      = 5,
#endif
    UVC_PROBE_LEN       = 26,
    UVC_PROBE_MAX_LEN   = 48,
};

#if MS_IS_S_SERIES
#define UVC_BULK_MAX_PAYLOAD            0x00004000UL
#else
#define UVC_BULK_MAX_PAYLOAD            0x00003C00UL
#endif

extern volatile __xdata uint8_t nosig_mode;
extern volatile __xdata uint8_t signal_present;
extern volatile __xdata uint8_t stream_live;
extern volatile __xdata uint8_t pu_dirty;
extern volatile __xdata uint8_t vs_dirty;
extern __xdata uint8_t video_running;
#if MS_IS_S_SERIES
extern volatile __xdata uint8_t video_stop_pending;
extern volatile __xdata uint8_t video_restarting;
#endif
extern __xdata uint8_t cur_format;
extern __xdata uint8_t cur_frame;
extern __xdata uint8_t stream_fps;
extern __xdata uint8_t uvc_qtab_req;
extern __xdata uint8_t pu_val[4];
extern __xdata uint8_t pu_sharpness_def;
#if MS_ASPECT_CAPABLE
extern __xdata uint8_t pu_aspect_def;
#endif

/* Main-loop non-ISR stream-desire predicate (keeps uvc_want_stream() usb_isr-exclusive). */
#define UVC_WANT_STREAM() \
    ((nosig_mode == MS_NOSIG_COLORBAR || signal_present != 0U) ? 1U : 0U)

void uvc_init(void) MS_NONBANKED;
void uvc_on_connect(void) MS_NONBANKED;
void uvc_on_reset(void) MS_NONBANKED;
void uvc_on_set_config(uint8_t cfg) MS_NONBANKED;
uint8_t uvc_want_stream(void) MS_NONBANKED;

void uvc_vc_setup(void) MS_NONBANKED;
void uvc_vc_out_complete(void) MS_NONBANKED;
void uvc_vs_setup(void) MS_NONBANKED;
void uvc_vs_out_complete(void) MS_NONBANKED;

void uvc_stream_start(uint8_t halted_hdr) MS_NONBANKED;
#if MS_IS_S_SERIES
void uvc_stream_arm_hw(void) MS_NONBANKED;
#endif
void uvc_stream_arm(void) MS_NONBANKED;
void uvc_stream_stop_ep7(void) MS_NONBANKED;
void uvc_on_ep7_clear_halt(void) MS_NONBANKED;
void uvc_on_ep7_end_complete(void) MS_NONBANKED;

void uvc_mark_vs_dirty(void) MS_NONBANKED;
void stream_state_sync(void);

#endif /* UVC_H */
