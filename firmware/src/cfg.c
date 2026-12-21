/* SPDX-License-Identifier: GPL-2.0-only */
#include <stddef.h>
#include "ms213x.h"
#include "board.h"
#include "cfg.h"
#include "uvc.h"
#include "uac.h"
#include "audio.h"
#include "hid.h"
#include "hdmi_rx.h"
#if MS_HAS_HDMI_TX
#include "hdmi_tx.h"
#endif
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
#include "testgen.h"
#endif

__xdata struct ms_cfg_body cfg_live;
__xdata struct ms_cfg_claim cfg_claim;
__xdata uint8_t cfg_source;
volatile __xdata uint8_t cfg_dirty;
volatile __xdata uint8_t cfg_dirty2;
#if MS_AUDIO_MIXER_CAPABLE
__xdata struct audio_mixer_state mixer_state;
volatile __xdata uint8_t mixer_dirty;
#endif
static __xdata uint8_t cfg_rep[8];

#if MS_TX_CTRL_CAPABLE
__xdata struct tx_ctrl_state tx_ctrl;
volatile __xdata uint8_t tx_ctrl_dirty;
volatile __xdata uint8_t tx_rt_flags;
#endif
volatile __xdata uint8_t capture_freeze_en;
volatile __xdata uint8_t capture_freeze_dirty;

__xdata uint8_t cfg_boot_valid;
volatile __xdata uint8_t cfg_pu_dirty;
volatile __xdata uint8_t edid_cmd_req;
volatile __xdata uint8_t edid_cmd_hold;

enum cfg_key_flag {
    CFG_KF_DIRTY2 = 0x01,
    CFG_KF_PU     = 0x02,
    CFG_KF_UNSUP  = 0x04,
};

#if MS_SPDIF_CAPABLE
#define CFG_SPDIF_FLAGS         0U
#else
#define CFG_SPDIF_FLAGS         CFG_KF_UNSUP
#endif
#if MS_HAS_HDMI_TX
#define CFG_EDID_FLAGS          0U
#else
#define CFG_EDID_FLAGS          CFG_KF_UNSUP
#endif
#if MS_ASPECT_CAPABLE
#define CFG_ASPECT_FLAGS        CFG_KF_DIRTY2
#else
#define CFG_ASPECT_FLAGS        (CFG_KF_DIRTY2 | CFG_KF_UNSUP)
#endif
#define CFG_RGB_LIMIT_FLAGS     CFG_KF_DIRTY2

const __code uint8_t cfg_policy_max[MS_CFG_POLICY_COUNT] = {
    1U,   /* 0x08: nosig_mode */
    3U,   /* 0x09: raw_bypass_mode */
    1U,   /* 0x0A: sharpness */
    4U,   /* 0x0B: mjpeg_q_default */
    1U,   /* 0x0C: mjpeg_vehc_mode */
    1U,   /* 0x0D: spdif_out_mode */
    1U,   /* 0x0E: edid_mode */
    100U, /* 0x0F: pu_def[0] */
    100U, /* 0x10: pu_def[1] */
    100U, /* 0x11: pu_def[2] */
    100U, /* 0x12: pu_def[3] */
    2U,   /* 0x13: aspect_mode */
    1U,   /* 0x14: deinterlace */
    2U,   /* 0x15: rgb_limit */
    1U,   /* 0x16: low_latency */
};

static const __code uint8_t cfg_policy_dirty[MS_CFG_POLICY_COUNT] = {
    CFG_DIRTY_NOSIG,
    CFG_DIRTY_RAW_BYPASS,
    CFG_DIRTY_SHARPNESS,
    CFG_DIRTY_MJPEG_Q,
    CFG_DIRTY_MJPEG_VEHC,
    CFG_DIRTY_SPDIF,
    CFG_DIRTY_EDID,
    CFG_DIRTY_PU,
    CFG_DIRTY_PU,
    CFG_DIRTY_PU,
    CFG_DIRTY_PU,
    CFG_DIRTY2_ASPECT,
    CFG_DIRTY2_DEINT,
    CFG_DIRTY2_RGB_LIMIT,
    CFG_DIRTY2_LOW_LATENCY,
};

static const __code uint8_t cfg_policy_flags[MS_CFG_POLICY_COUNT] = {
    0U,
    0U,
    0U,
    0U,
    0U,
    CFG_SPDIF_FLAGS,
    CFG_EDID_FLAGS,
    CFG_KF_PU,
    CFG_KF_PU,
    CFG_KF_PU,
    CFG_KF_PU,
    CFG_ASPECT_FLAGS,
    CFG_KF_DIRTY2,
    CFG_RGB_LIMIT_FLAGS,
    CFG_KF_DIRTY2,
};

static uint8_t cfg_key_idx(uint8_t key) MS_NONBANKED
{
    if (key <= 10U)
        return key;
    if (key >= CFG_KEY_ASPECT_MODE && key <= CFG_KEY_LOW_LATENCY)
        return (uint8_t)(key - 8U);
    return 0xFFU;
}

/* Volatile __code read guarantees MOVC and blocks constant-folding of offline patches. */
static uint8_t cfg_read_blob_byte(uint8_t idx) MS_NONBANKED
{
    const volatile __code uint8_t *p = (const volatile __code uint8_t *)&ms_cfg_default;

    return p[idx];
}

static uint8_t cfg_hard_default_byte(uint8_t idx) MS_NONBANKED
{
    if (idx >= 7U && idx <= 10U)
        return 50U;
    if (idx >= 11U && idx <= 18U)
        return 0xFFU;
    return 0U;
}

static uint8_t cfg_raw_default_byte(uint8_t idx) MS_NONBANKED
{
    if (cfg_boot_valid != 0U)
        return cfg_read_blob_byte((uint8_t)(MS_CFG_POLICY_OFS + idx));
    return cfg_hard_default_byte(idx);
}

static void cfg_sanitize_live(void) MS_NONBANKED
{
    uint8_t i;

    for (i = 0U; i < MS_CFG_POLICY_COUNT; i++) {
        uint8_t k = (i < 11U) ? i : (uint8_t)(i + 8U);
        uint8_t f = cfg_policy_flags[i];
        if ((f & CFG_KF_UNSUP) != 0U)
            ((__xdata uint8_t *)&cfg_live)[k] = 0U;
        else if (((__xdata uint8_t *)&cfg_live)[k] > cfg_policy_max[i])
            ((__xdata uint8_t *)&cfg_live)[k] = ((f & CFG_KF_PU) != 0U) ? 50U : 0U;
    }

    for (i = 0U; i < 8U; i++) {
        if ((uint8_t)(cfg_live.serial_override[i] - '0') > 9U)
            break;
    }
    if (i < 8U) {
        for (i = 0U; i < 8U; i++)
            cfg_live.serial_override[i] = 0xFFU;
    }

    cfg_live.reserved = 0U;
}

void cfg_reload_defaults(void) MS_NONBANKED
{
    uint8_t i;

    for (i = 0U; i < MS_CFG_BODY_LEN; i++)
        ((__xdata uint8_t *)&cfg_live)[i] = cfg_raw_default_byte(i);
    if (cfg_boot_valid != 0U) {
        cfg_sanitize_live();
        cfg_source = MS_CFG_SRC_CODE_DEFAULT;
    } else {
        cfg_source = MS_CFG_SRC_HARD_FALLBACK;
    }
    pu_sharpness_def = cfg_live.sharpness;
#if MS_ASPECT_CAPABLE
    pu_aspect_def = cfg_live.aspect_mode;
#endif
}

#if MS_AUDIO_MIXER_CAPABLE
static const __code uint8_t mixer_def_vals[9] = {
    MIXER_CAP_AUTO,
    MIXER_MON_HDMI,
    MIXER_DEF_BALANCE,
    MIXER_DEF_MIC_GAIN,
    0U,
    MIXER_DEF_ADC_VOL,
    MIXER_DEF_HP_VOL,
    0U,
    0U,
};

static const __code uint8_t mixer_param_max[8] = {
    MIXER_CAP_MIX,
    MIXER_MON_MIX_USB,
    255U,
    63U,
    1U,
    255U,
    255U,
    1U,
};

static const __code uint8_t mixer_param_dirty[8] = {
    MIXER_DIRTY_ROUTE | MIXER_DIRTY_MIC,
#if MS_UAC_OUT
    MIXER_DIRTY_ROUTE | MIXER_DIRTY_HP,
#else
    MIXER_DIRTY_ROUTE,
#endif
    MIXER_DIRTY_ROUTE,
    MIXER_DIRTY_MIC,
    MIXER_DIRTY_MIC,
    MIXER_DIRTY_MIC,
    MIXER_DIRTY_HP,
    MIXER_DIRTY_HP,
};

void cfg_mixer_load_defaults(void) MS_NONBANKED
{
    __xdata uint8_t *dst = (__xdata uint8_t *)&mixer_state;
    uint8_t i;

    for (i = 0U; i < MIXER_STATE_LEN; i++)
        dst[i] = mixer_def_vals[i];
}
#endif

#if MS_TX_CTRL_CAPABLE
static const __code uint8_t tx_param_max[12] = {
    1U,               /* 0: tx_blank_en */
    7U,               /* 1: blank_opts */
    1U,               /* 2: avmute */
    3U,               /* 3: out_mode */
    1U,               /* 4: hdr_mode */
    2U,               /* 5: vsif_mode */
    3U,               /* 6: aud_src */
    255U,             /* 7: aud_vol */
    3U,               /* 8: aud_flags */
    1U,               /* 9: auto_avmute */
    TX_CAP_PAT_MAX,   /* 10: cap_pattern */
    1U,               /* 11: cap_blank_en */
};

/* Bit 7 = mode_flags bitfield (low 3 bits = shift); else byte offset in tx_ctrl. */
static const __code uint8_t tx_param_ofs[12] = {
    (uint8_t)offsetof(struct tx_ctrl_state, tx_blank_en),
    (uint8_t)offsetof(struct tx_ctrl_state, blank_opts),
    (uint8_t)offsetof(struct tx_ctrl_state, avmute_en),
    0x80U,
    0x82U,
    0x83U,
    (uint8_t)offsetof(struct tx_ctrl_state, aud_src),
    (uint8_t)offsetof(struct tx_ctrl_state, aud_vol),
    (uint8_t)offsetof(struct tx_ctrl_state, aud_flags),
    0x85U,
    (uint8_t)offsetof(struct tx_ctrl_state, cap_pattern),
    (uint8_t)offsetof(struct tx_ctrl_state, cap_blank_en),
};

static const __code uint8_t tx_param_dirty[12] = {
    TX_DIRTY_BLANK,
    TX_DIRTY_BLANK | TX_DIRTY_CAP,
    TX_DIRTY_BLANK,
    TX_DIRTY_MODE,
    TX_DIRTY_DRM,
    TX_DIRTY_MODE,
    TX_DIRTY_AUD_SRC,
    TX_DIRTY_AUD_VOL,
    TX_DIRTY_AUD_VOL | TX_DIRTY_BLANK | TX_DIRTY_CAP,
    0U,
    TX_DIRTY_CAP,
    TX_DIRTY_CAP,
};

/* Self-inverse bijection: NVS/RAM 0 <-> HW 0x04 (solid white default). */
static uint8_t tx_cap_pat_xlat(uint8_t v) MS_NONBANKED
{
    if (v == 0U)
        return TX_CAP_PAT_DEF_HW;
    if (v == TX_CAP_PAT_DEF_HW)
        return 0U;
    return v;
}

const __code uint8_t tx_ctrl_def[TX_CTRL_TOTAL_LEN] = {
    0U, TX_BLANK_DEF_R, TX_BLANK_DEF_G, TX_BLANK_DEF_B,
    0U, 0U, 0U, 0U, 0U, 0U, 0U, 0U,
};

void cfg_tx_ctrl_load_defaults(void) MS_NONBANKED
{
    __xdata uint8_t *dst = (__xdata uint8_t *)&tx_ctrl;
    uint8_t i;

    for (i = 0U; i < TX_CTRL_TOTAL_LEN; i++)
        dst[i] = tx_ctrl_def[i];
}

static uint8_t tx_build_blank_st(void) MS_NONBANKED
{
    uint8_t st = (uint8_t)((tx_ctrl.blank_opts & 0x07U) << 1);

    if (tx_ctrl.tx_blank_en != 0U)
        st |= 0x01U;
    if (tx_ctrl.avmute_en != 0U)
        st |= 0x10U;
#if MS_HAS_HDMI_TX
    if (tx_active != 0U)
        st |= 0x20U;
    if ((tx_rt_flags & TX_RT_HPD) != 0U)
        st |= 0x40U;
#endif
    if (tx_ctrl.cap_blank_en != 0U)
        st |= 0x80U;
    return st;
}

static void tx_fill_blank_rep(uint8_t st) MS_NONBANKED
{
    cfg_rep[3] = st;
    cfg_rep[4] = tx_ctrl.blank_r;
    cfg_rep[5] = tx_ctrl.blank_g;
    cfg_rep[6] = tx_ctrl.blank_b;
}

static uint8_t cfg_tx_ctrl_exec(void) MS_NONBANKED
{
    uint8_t act = cmd_buf[2];
    uint8_t arg0 = cmd_buf[3];
    uint8_t arg1 = cmd_buf[4];

    if (act == TX_ACT_GET) {
        cfg_rep[2] = arg0;
        if (arg0 == 0U) {
            tx_fill_blank_rep(tx_build_blank_st());
            return CFG_ERR_OK;
        }
        if (arg0 == 1U) {
            uint8_t mf = tx_ctrl.mode_flags & 0x3FU;
#if MS_HAS_HDMI_TX
            if ((tx_rt_flags & TX_RT_IS_DVI) != 0U)
                mf |= 0x40U;
#endif
            if (capture_freeze_en != 0U)
                mf |= 0x80U;
            cfg_rep[3] = mf;
            cfg_rep[4] = tx_ctrl.aud_src;
            cfg_rep[5] = tx_ctrl.aud_vol;
            cfg_rep[6] = (uint8_t)((tx_ctrl.aud_flags & 0x03U)
                                   | (uint8_t)(tx_cap_pat_xlat(tx_ctrl.cap_pattern) << 3));
            return CFG_ERR_OK;
        }
        return CFG_ERR_RANGE;
    }

    if (recovery_mode)
        return CFG_ERR_RECOVERY;

    if (act == TX_ACT_SET_PARAM) {
        uint8_t ofs;
        uint8_t mx;

        cfg_rep[2] = arg0;
        if (arg0 == TX_PARAM_RESET) {
            if (arg1 != 0U)
                return CFG_ERR_RANGE;
            cfg_tx_ctrl_load_defaults();
            tx_ctrl_dirty |= 0x3FU;
            return CFG_ERR_OK;
        }
        if (arg0 >= 12U)
            return CFG_ERR_BAD_KEY;
        mx = tx_param_max[arg0];
        if (arg1 > mx)
            return CFG_ERR_RANGE;
#if !MS_IS_S_SERIES
        if (arg0 == TX_PARAM_BLANK_OPTS && (arg1 & TX_BLANK_OPT_P21_BTN) != 0U)
            return CFG_ERR_UNSUPPORTED;
#endif
#if !MS_HAS_HDMI_TX
        if (arg0 != TX_PARAM_BLANK_OPTS && arg0 != TX_PARAM_CAP_PATTERN
            && arg0 != TX_PARAM_CAP_BLANK)
            return CFG_ERR_UNSUPPORTED;
#elif !MS_IS_S_SERIES
        if (arg0 == TX_PARAM_AUD_SRC)
            return CFG_ERR_UNSUPPORTED;
#endif
        cfg_rep[3] = arg1;
        ofs = tx_param_ofs[arg0];
        if ((ofs & 0x80U) != 0U) {
            uint8_t sh = ofs & 0x07U;
            uint8_t m = (mx == 1U) ? 1U : 3U;
            while (sh-- != 0U) {
                m <<= 1;
                arg1 <<= 1;
            }
            tx_ctrl.mode_flags = (tx_ctrl.mode_flags & (uint8_t)~m) | arg1;
        } else {
            if (arg0 == TX_PARAM_CAP_PATTERN)
                arg1 = tx_cap_pat_xlat(arg1);
            ((__xdata uint8_t *)&tx_ctrl)[ofs] = arg1;
        }
        tx_ctrl_dirty |= tx_param_dirty[arg0];
        return CFG_ERR_OK;
    }

    if (act == TX_ACT_SET_BLANK) {
        uint8_t tx_en = arg0 & 0x01U;
        uint8_t cap_en = (arg0 & 0x20U) ? 1U : 0U;

        cfg_rep[2] = TX_ACT_SET_BLANK;
        if ((arg0 & 0xC0U) != 0U)
            return CFG_ERR_RANGE;
#if !MS_HAS_HDMI_TX
        if (tx_en != 0U && cap_en == 0U)
            return CFG_ERR_UNSUPPORTED;
        tx_en = 0U;
#endif
        if ((arg0 & 0x02U) != 0U) {
            tx_ctrl.blank_r = arg1;
            tx_ctrl.blank_g = cmd_buf[5];
            tx_ctrl.blank_b = cmd_buf[6];
        }
        if ((arg0 & 0x04U) != 0U) {
            tx_ctrl.blank_opts = (tx_ctrl.blank_opts & (uint8_t)~0x03U)
                               | (uint8_t)((arg0 >> 3) & 0x03U);
        }
        tx_ctrl.tx_blank_en = tx_en;
        tx_ctrl.cap_blank_en = cap_en;
        tx_ctrl_dirty |= (TX_DIRTY_BLANK | TX_DIRTY_CAP);
        tx_fill_blank_rep(tx_build_blank_st() & 0x8FU);
        return CFG_ERR_OK;
    }

    return CFG_ERR_BAD_KEY;
}
#endif

void cfg_reset_ram_live(void) MS_NONBANKED
{
    cfg_reload_defaults();
    cfg_pu_dirty = 0x0FU;
    cfg_dirty = 0xFFU;
    if (edid_runtime_override != 0U) {
        edid_runtime_override = 0U;
        edid_cmd_req = 0U;
        edid_cmd_hold = 0U;
        cfg_dirty2 = CFG_DIRTY2_ASPECT | CFG_DIRTY2_DEINT | CFG_DIRTY2_RGB_LIMIT
                   | CFG_DIRTY2_LOW_LATENCY | CFG_DIRTY2_EDID_CMD;
    } else {
        cfg_dirty2 = CFG_DIRTY2_ASPECT | CFG_DIRTY2_DEINT | CFG_DIRTY2_RGB_LIMIT
                   | CFG_DIRTY2_LOW_LATENCY;
    }
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
    if (testgen_mode != TESTGEN_OFF) {
        testgen_mode = TESTGEN_OFF;
        testgen_flags = 0U;
        testgen_dirty = 1U;
    }
#endif
}

#if MS_ENABLE_UVC_XU
uint8_t cfg_get_default_key(uint8_t key) MS_NONBANKED
{
    uint8_t idx;
    uint8_t v;

    if (key >= MS_CFG_BODY_LEN)
        return 0U;
    v = cfg_raw_default_byte(key);
    idx = cfg_key_idx(key);
    if (idx == 0xFFU)
        return v;
    if ((cfg_policy_flags[idx] & CFG_KF_UNSUP) != 0U)
        return 0U;
    if (v <= cfg_policy_max[idx])
        return v;
    return ((cfg_policy_flags[idx] & CFG_KF_PU) != 0U) ? 50U : 0U;
}
#endif

static const __code uint8_t cfg_pu_bit[4] = { 1U, 2U, 4U, 8U };

#if !MS_ENABLE_UVC_XU
static
#endif
uint8_t cfg_set_key_val(uint8_t key, uint8_t val) MS_NONBANKED
{
    uint8_t idx;
    uint8_t f;

    if (recovery_mode)
        return CFG_ERR_RECOVERY;

    idx = cfg_key_idx(key);
    if (idx == 0xFFU)
        return CFG_ERR_BAD_KEY;
    if (val > cfg_policy_max[idx])
        return CFG_ERR_RANGE;
    f = cfg_policy_flags[idx];
    if ((f & CFG_KF_UNSUP) != 0U && val != 0U)
        return CFG_ERR_UNSUPPORTED;

    ((__xdata uint8_t *)&cfg_live)[key] = val;
    if ((f & CFG_KF_PU) != 0U)
        cfg_pu_dirty |= cfg_pu_bit[(uint8_t)(key - CFG_KEY_PU_BRIGHTNESS)];
    cfg_source = MS_CFG_SRC_RAM_OVERRIDE;
    if ((f & CFG_KF_DIRTY2) != 0U)
        cfg_dirty2 |= cfg_policy_dirty[idx];
    else
        cfg_dirty |= cfg_policy_dirty[idx];
    return CFG_ERR_OK;
}

/* Called from usb_isr via hid.c: strictly HOME, --nooverlay, 0 SDCC lib helpers, 0 MMIO. */
static uint8_t cfg_hid_exec(void) MS_NONBANKED
{
    uint8_t sub = cmd_buf[1];
    uint8_t arg0 = cmd_buf[2];
    uint8_t arg1 = cmd_buf[3];
    uint8_t err;
    uint8_t i;

    if (sub == CFG_SUB_GET_INFO) {
        cfg_rep[2] = MS_CFG_SCHEMA_VER;
        cfg_rep[3] = MS_CFG_TARGET_ID;
        cfg_rep[4] = MS_CAP_FLAGS_VAL;
        cfg_rep[5] = cfg_source;
        cfg_rep[6] = MS_FW_VER_MAJOR;
        return MS_FW_VER_MINOR;
    }

    if (sub == CFG_SUB_GET_INFO2) {
        cfg_rep[2] = MS_CAP2_FLAGS_VAL;
        cfg_rep[3] = MS_FW_VER_PATCH;
        return CFG_ERR_OK;
    }

    if (sub == CFG_SUB_GET_LIVE || sub == CFG_SUB_GET_DEFAULT) {
        cfg_rep[2] = arg0;
        if (arg0 >= MS_CFG_BODY_LEN)
            return CFG_ERR_RANGE;
        for (i = 3U; i < 7U; i++, arg0++) {
            if (arg0 >= MS_CFG_BODY_LEN)
                break;
            cfg_rep[i] = (sub == CFG_SUB_GET_LIVE)
                         ? ((const __xdata uint8_t *)&cfg_live)[arg0]
                         : cfg_raw_default_byte(arg0);
        }
        return CFG_ERR_OK;
    }

    if (sub == CFG_SUB_SET_KEY) {
        cfg_rep[2] = arg0;
        err = cfg_set_key_val(arg0, arg1);
        if (err == CFG_ERR_OK)
            cfg_rep[3] = arg1;
        return err;
    }

    if (sub == CFG_SUB_RESET_RAM) {
        if (recovery_mode)
            return CFG_ERR_RECOVERY;
        cfg_reset_ram_live();
        return CFG_ERR_OK;
    }

    if (sub == CFG_SUB_EDID_CMD) {
        cfg_rep[2] = arg0;
        cfg_rep[3] = arg1;
        if (recovery_mode)
            return CFG_ERR_RECOVERY;
        if (arg0 > 2U)
            return CFG_ERR_RANGE;
        edid_cmd_req = arg0;
        edid_cmd_hold = arg1;
        cfg_dirty2 |= CFG_DIRTY2_EDID_CMD;
        return CFG_ERR_OK;
    }

#if !MS_AUDIO_MIXER_CAPABLE
    if (sub == CFG_SUB_MIXER_GET || sub == CFG_SUB_MIXER_SET) {
        cfg_rep[2] = arg0;
        return CFG_ERR_UNSUPPORTED;
    }
#else
    if (sub == CFG_SUB_MIXER_GET) {
        cfg_rep[2] = arg0;
        if (arg0 == 0U) {
            i = 0U;
            if (mixer_state.mic_mute != 0U)
                i |= 0x01U;
            if (mixer_state.hp_mute != 0U)
                i |= 0x02U;
            if (mic_plugged != 0U)
                i |= 0x04U;
            if (codec_inited != 0U)
                i |= 0x08U;
#if MS_UAC_OUT
            if (alt_aud_out != 0U)
                i |= 0x10U;
#endif
            cfg_rep[3] = mixer_state.capture_src;
            cfg_rep[4] = mixer_state.monitor_src;
            cfg_rep[5] = mixer_state.balance;
            cfg_rep[6] = i;
            return CFG_ERR_OK;
        }
        if (arg0 == 1U) {
            cfg_rep[3] = mixer_state.mic_gain;
            cfg_rep[4] = mixer_state.adc_vol;
            cfg_rep[5] = mixer_state.hp_vol;
            return CFG_ERR_OK;
        }
        return CFG_ERR_RANGE;
    }

    if (sub == CFG_SUB_MIXER_SET) {
        cfg_rep[2] = arg0;
        if (recovery_mode)
            return CFG_ERR_RECOVERY;
        if (arg0 == MIXER_PARAM_RESET) {
            if (arg1 != 0U)
                return CFG_ERR_RANGE;
            cfg_mixer_load_defaults();
            mixer_dirty |= (MIXER_DIRTY_ROUTE | MIXER_DIRTY_MIC | MIXER_DIRTY_HP);
            return CFG_ERR_OK;
        }
        if (arg0 >= 8U)
            return CFG_ERR_BAD_KEY;
        if (arg1 > mixer_param_max[arg0])
            return CFG_ERR_RANGE;
#if !MS_UAC_OUT_CAPABLE
        if (arg0 == MIXER_PARAM_MONITOR && arg1 >= MIXER_MON_USB_OUT)
            return CFG_ERR_UNSUPPORTED;
#endif
        ((__xdata uint8_t *)&mixer_state)[arg0] = arg1;
        if (arg0 == MIXER_PARAM_MONITOR)
            mixer_state.monitor_user_set = 1U;
        mixer_dirty |= mixer_param_dirty[arg0];
        cfg_rep[3] = arg1;
        return CFG_ERR_OK;
    }
#endif

    if (sub == CFG_SUB_NVS_CMD) {
        if (arg0 == NVS_ACT_STATUS) {
            i = 0U;
            if (nvs_active_sec <= 1U)
                i = (uint8_t)(NVS_STAT_HAS_SAVED | (uint8_t)(nvs_active_sec << 2));
            if (nvs_flash_ok != 0U)
                i |= NVS_STAT_FLASH_OK;
#if MS_AUDIO_MIXER_CAPABLE
            if (nvs_mixer_saved != 0U)
                i |= NVS_STAT_MIXER_SAVED;
#endif
#if MS_TX_CTRL_CAPABLE
            if (nvs_tx_saved != 0U)
                i |= NVS_STAT_TX_SAVED;
#endif
            cfg_rep[2] = nvs_state;
            cfg_rep[3] = nvs_last_err;
            cfg_rep[4] = i;
            cfg_rep[5] = nvs_active_slot;
            cfg_rep[6] = nvs_cur_seq[0];
            return CFG_ERR_OK;
        }
        if (arg0 > NVS_ACT_RESET) {
            cfg_rep[3] = NVS_ERR_BAD_ARG;
            return CFG_ERR_BAD_KEY;
        }
        if (recovery_mode)
            return CFG_ERR_RECOVERY;
        if (nvs_flash_ok == 0U) {
            cfg_rep[3] = NVS_ERR_FLASH_SIZE;
            return CFG_ERR_UNSUPPORTED;
        }
        if (nvs_pending_op != 0U) {
            cfg_rep[2] = nvs_state;
            return CFG_ERR_RANGE;
        }
        nvs_last_err = NVS_ERR_OK;
        nvs_state = NVS_STATE_PENDING;
        nvs_pending_op = arg0;
        cfg_rep[2] = NVS_STATE_PENDING;
        return CFG_ERR_OK;
    }

#if MS_TX_CTRL_CAPABLE
    if (sub == CFG_SUB_TX_CTRL)
        return cfg_tx_ctrl_exec();
#else
    if (sub == CFG_SUB_TX_CTRL)
        return CFG_ERR_UNSUPPORTED;
#endif

#if !MS_IS_S_SERIES
    if (sub == CFG_SUB_TESTGEN || sub == CFG_SUB_OSD_CMD)
        return CFG_ERR_UNSUPPORTED;
#endif

    return CFG_ERR_BAD_KEY;
}

void cfg_hid_cmd(__xdata uint8_t *buf) MS_NONBANKED
{
    uint8_t sub = buf[1];
    uint8_t i;

#if MS_DEMO_HOOKS && MS_DEMO_HID_CMD
    if (demo_hid_cmd(buf) != 0U)
        return;
#endif

    cfg_rep[0] = 0xA0U;
    cfg_rep[1] = (uint8_t)(sub | 0x80U);
    for (i = 2U; i < 8U; i++)
        cfg_rep[i] = 0U;

    cfg_rep[7] = cfg_hid_exec();
    for (i = 0U; i < 8U; i++)
        *buf++ = cfg_rep[i];
}

/* Main-loop consumer: atomic EA=0 claim (<= 30 insns) in HOME, then BANK0 MMIO updates. */
void cfg_apply_pending(void) MS_NONBANKED
{
    EA = 0;
    cfg_claim.dirty = cfg_dirty;
    cfg_dirty = 0U;
    cfg_claim.dirty2 = cfg_dirty2;
    cfg_dirty2 = 0U;
    cfg_claim.pu_mask = cfg_pu_dirty;
    cfg_pu_dirty = 0U;
    cfg_claim.edid_act = edid_cmd_req;
    cfg_claim.edid_hold = edid_cmd_hold;
    EA = 1;

    if (cfg_claim.dirty != 0U || cfg_claim.dirty2 != 0U)
        cfg_apply_claimed();
}
