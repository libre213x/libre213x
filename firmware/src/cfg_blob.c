/* SPDX-License-Identifier: GPL-2.0-only */
#include <stddef.h>
#include "cfg.h"

typedef char cfg_assert_body_len[(sizeof(struct ms_cfg_body) == MS_CFG_BODY_LEN) ? 1 : -1];
typedef char cfg_assert_blob_len[(sizeof(struct ms_cfg_blob) == MS_CFG_BLOB_LEN) ? 1 : -1];
typedef char cfg_assert_body_ofs[(offsetof(struct ms_cfg_blob, body) == MS_CFG_POLICY_OFS) ? 1 : -1];
typedef char cfg_assert_aspect_ofs[(offsetof(struct ms_cfg_body, aspect_mode) == CFG_KEY_ASPECT_MODE) ? 1 : -1];
typedef char cfg_assert_deint_ofs[(offsetof(struct ms_cfg_body, deinterlace) == CFG_KEY_DEINTERLACE) ? 1 : -1];
typedef char cfg_assert_rgblim_ofs[(offsetof(struct ms_cfg_body, rgb_limit) == CFG_KEY_RGB_LIMIT) ? 1 : -1];
typedef char cfg_assert_lowlat_ofs[(offsetof(struct ms_cfg_body, low_latency) == CFG_KEY_LOW_LATENCY) ? 1 : -1];
typedef char cfg_assert_crc_ofs[(offsetof(struct ms_cfg_blob, crc16) == 46U) ? 1 : -1];

/* Dedicated TU prevents SDCC from constant-folding offline-patched MSCF bytes.
 * Placed in HOME/CONST (< 0x8000 on V3); edid_code_addr and crc16 are stamped by mkimage. */
const __code struct ms_cfg_blob ms_cfg_default = {
    { MS_CFG_MAGIC_0, MS_CFG_MAGIC_1, MS_CFG_MAGIC_2, MS_CFG_MAGIC_3 },
    MS_CFG_SCHEMA_VER,
    MS_CFG_BLOB_LEN,
    MS_CFG_TARGET_ID,
    MS_CAP_FLAGS_VAL,
    { MS_FW_VER_MAJOR, MS_FW_VER_MINOR, MS_FW_VER_PATCH },
    MS_CFG_POLICY_OFS,
    0xFFFFU,
    256U,
    { 0U, 0U, 0U, 0U, 0U, 0U },
    {
        (uint8_t)MS_NOSIG_MODE_DEFAULT,
        (uint8_t)MS_RAW_BYPASS_DEFAULT,
        (uint8_t)MS_SHARPNESS_DEFAULT,
        (uint8_t)MS_MJPEG_Q_DEFAULT,
        (uint8_t)MS_MJPEG_STOCK_VEHC,
        (MS_SPDIF_CAPABLE && (MS_SPDIF_OUT_DEFAULT != 0U)) ? 1U : 0U,
        MS_HAS_HDMI_TX ? (uint8_t)MS_EDID_MODE_DEFAULT : 0U,
        {
            (uint8_t)MS_PU_DEF_BRIGHTNESS,
            (uint8_t)MS_PU_DEF_CONTRAST,
            (uint8_t)MS_PU_DEF_HUE,
            (uint8_t)MS_PU_DEF_SATURATION
        },
        { 0xFFU, 0xFFU, 0xFFU, 0xFFU, 0xFFU, 0xFFU, 0xFFU, 0xFFU },
        MS_ASPECT_CAPABLE ? (uint8_t)MS_ASPECT_MODE_DEFAULT : 0U,
        (uint8_t)MS_DEINTERLACE_DEFAULT,
        (uint8_t)MS_RGB_LIMIT_DEFAULT,
        (uint8_t)MS_LOW_LATENCY_DEFAULT,
        0U
    },
    0xFFFFU
};
