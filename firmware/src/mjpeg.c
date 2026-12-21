/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_video.h"
#include "reg_ops.h"
#include "config.h"
#include "cfg.h"
#include "mjpeg.h"
#include "mjpeg_qtab_gen.h"

/* ITU-T T.81 Annex K base quantization table + IJG quality scale factors. */
static const __code uint8_t mjpeg_qtab_base[MJPEG_QTAB_LEN] = {
    MJPEG_QTAB_BASE_INIT
};
static const __code uint8_t mjpeg_qs_y[MJPEG_QTAB_ROWS] = { MJPEG_QTAB_QS_Y_INIT };
#if !MS_MJPEG_QTAB_ZIGZAG
static const __code uint8_t mjpeg_qs_c[MJPEG_QTAB_ROWS] = { MJPEG_QTAB_QS_C_INIT };
#endif

__xdata uint8_t mjpeg_qtab_row;
volatile __xdata uint8_t mjpeg_enabled;

static __xdata uint8_t mq_qs_y;
#if !MS_MJPEG_QTAB_ZIGZAG
static __xdata uint8_t mq_qs_c;
#endif
static __xdata uint16_t mq_qv;

void mjpeg_qtab_load(uint8_t row)
{
    uint8_t i;

    if (row >= MJPEG_QTAB_ROWS)
        row = 0U;
    mq_qs_y = mjpeg_qs_y[row];
#if !MS_MJPEG_QTAB_ZIGZAG
    mq_qs_c = mjpeg_qs_c[row];
#endif
    XBYTE[REG_MJPEG_QTAB_INDEX] = 0x00U;
    for (i = 0U; i < MJPEG_QTAB_LEN; i++) {
        uint8_t hi;
        uint8_t q;
#if MS_MJPEG_QTAB_ZIGZAG
        if (i == 64U) {
            XBYTE[REG_MJPEG_QTAB_DATA] = MJPEG_QTAB_SEP;
            continue;
        }
        mq_qv = (uint16_t)mjpeg_qtab_base[i] * (uint16_t)mq_qs_y + 50U;
#else
        mq_qv = (uint16_t)mjpeg_qtab_base[i]
              * (uint16_t)((i < 64U) ? mq_qs_y : mq_qs_c) + 50U;
#endif
        if (mq_qv >= 25550U) {
            q = 255U;
        } else {
            /* Exact /100 for mq_qv < 25550 without 16-bit __divuint (~15x faster on 8051). */
            hi = (uint8_t)(mq_qv >> 8);
            q = (uint8_t)((uint8_t)(hi << 1) + (uint8_t)(hi >> 1));
            mq_qv -= (uint16_t)q * 100U;
            while (mq_qv >= 100U) {
                q++;
                mq_qv -= 100U;
            }
            if (q == 0U)
                q = 1U;
        }
        XBYTE[REG_MJPEG_QTAB_DATA] = q;
    }
    mjpeg_qtab_row = row;
}

void mjpeg_init(void)
{
    uint8_t row = (cfg_live.mjpeg_q_default >= 1U
                   && cfg_live.mjpeg_q_default <= MJPEG_QTAB_ROWS)
                ? (uint8_t)(cfg_live.mjpeg_q_default - 1U)
                : 0U;

    mjpeg_qtab_row = 0xFFU;
    mjpeg_enabled = 0U;
    mjpeg_qtab_load(row);
}

void mjpeg_encoder_disable(void)
{
    uint8_t was_en;
    uint8_t saved_ea = EA ? 1U : 0U;

    EA = 0;
    was_en = mjpeg_enabled;
    mjpeg_enabled = 0U;
    if (saved_ea != 0U)
        EA = 1;
    if (was_en == 0U)
        return;
    xzero(&XBYTE[REG_MJPEG_HEAD], 4U);
    XBYTE[REG_MJPEG_CTRL] = 0x00U;
}

static const __code uint8_t mjpeg_blk_vals[14] = {
    0x21U, 0x10U, 0x00U, 0x00U,
    0x11U, 0x07U, 0x00U, 0x00U,
    0x11U, 0x07U, 0x00U, 0x00U,
    0x00U, 0x01U,
};

#if MS_IS_S_SERIES
static __xdata uint16_t mj_blk_base;
static __xdata uint16_t mj_blk_plus1;
static __xdata uint8_t  mj_rem;
#endif

void mjpeg_encoder_setup(uint16_t w, uint16_t h, uint8_t qrow)
{
#if MS_IS_S_SERIES
    uint16_t cols;
    uint16_t rows;
    uint16_t base_cols;
    uint16_t last_mcu;
    uint16_t sbase;
    uint8_t s;
#else
    uint16_t mcu_last;
#endif

    if (w < 16U || h < 8U)
        return;

    if (cfg_live.mjpeg_q_default >= 1U && cfg_live.mjpeg_q_default <= MJPEG_QTAB_ROWS)
        qrow = (uint8_t)(cfg_live.mjpeg_q_default - 1U);
    if (qrow >= MJPEG_QTAB_ROWS)
        qrow = 0U;

    /* 1. Reset pulse (8 NOP hold) and enable (S bits [7:6] = 00 -> 8 slices). */
    XBYTE[REG_MJPEG_CTRL] = 0x02U;
    NOP(); NOP(); NOP(); NOP();
    NOP(); NOP(); NOP(); NOP();
    XBYTE[REG_MJPEG_CTRL] = 0x00U;
    XBYTE[REG_MJPEG_CTRL] = 0x01U;

    xzero(&XBYTE[REG_MJPEG_HEAD], 4U);

#if MS_IS_S_SERIES
    /* 3..5. 8-slice 4:2:2 (16x8 MCU) distribution across bank 0 (0xFE04) & banks 1..7 (0xFE30..67). */
    cols         = w >> 4;
    rows         = h >> 3;
    base_cols    = cols >> 3;
    mj_rem       = (uint8_t)(cols & 7U);
    if (base_cols > 0U) {
        mj_blk_base  = (uint16_t)(base_cols * rows - 1U);
        mj_blk_plus1 = (uint16_t)(mj_blk_base + rows);
    } else {
        mj_blk_base  = 0U;
        mj_blk_plus1 = (uint16_t)(rows - 1U);
    }

    for (s = 0U; s < 8U; s++) {
        sbase = (uint16_t)(REG_MJPEG_BASE + (uint16_t)((s == 0U) ? 0x04U : (uint8_t)(0x28U + (uint8_t)(s << 3))));
        last_mcu = (s < mj_rem) ? mj_blk_plus1 : mj_blk_base;
        XBYTE[sbase]      = (uint8_t)(h >> 8);
        XBYTE[sbase + 1U] = (uint8_t)h;
        XBYTE[sbase + 2U] = 0x01U;
        XBYTE[sbase + 3U] = 0xE6U;
        XBYTE[sbase + 4U] = 0x00U;
        XBYTE[sbase + 5U] = 0x00U;
        XBYTE[sbase + 6U] = (uint8_t)(last_mcu >> 8);
        XBYTE[sbase + 7U] = (uint8_t)last_mcu;
    }

    /* 6..7. Frame width (BE16) and S CFG_B = 00 00 00 00. */
    XBYTE[REG_MJPEG_FRAME_WIDTH]      = (uint8_t)(w >> 8);
    XBYTE[REG_MJPEG_FRAME_WIDTH + 1U] = (uint8_t)w;

    xzero(&XBYTE[REG_MJPEG_CFG_B], 4U);
#else
    /* 16x8 4:2:2 MCU count minus 1 (guard w >= 16 && h >= 8 prevents underflow). */
    mcu_last = (uint16_t)((w >> 4) * (h >> 3)) - 1U;

    /* 3..7. Frame height (BE16), CFG_A (01 E2), MCU count-1, frame width (BE16), CFG_B. */
    XBYTE[REG_MJPEG_FRAME_HEIGHT]      = (uint8_t)(h >> 8);
    XBYTE[REG_MJPEG_FRAME_HEIGHT + 1U] = (uint8_t)h;

    XBYTE[REG_MJPEG_CFG_A]      = 0x01U;
    XBYTE[REG_MJPEG_CFG_A + 1U] = 0xE2U;
    XBYTE[REG_MJPEG_CFG_A + 2U] = 0x00U;
    XBYTE[REG_MJPEG_CFG_A + 3U] = 0x00U;

    XBYTE[REG_MJPEG_128PX_LAST]      = (uint8_t)(mcu_last >> 8);
    XBYTE[REG_MJPEG_128PX_LAST + 1U] = (uint8_t)mcu_last;

    XBYTE[REG_MJPEG_FRAME_WIDTH]      = (uint8_t)(w >> 8);
    XBYTE[REG_MJPEG_FRAME_WIDTH + 1U] = (uint8_t)w;

    XBYTE[REG_MJPEG_CFG_B]      = 0x00U;
    XBYTE[REG_MJPEG_CFG_B + 1U] = 0x01U;
    XBYTE[REG_MJPEG_CFG_B + 2U] = 0x00U;
    XBYTE[REG_MJPEG_CFG_B + 3U] = 0x00U;
#endif

    /* 8..11. Fixed 4:2:2 SOF/component blocks. */
    xcopy_code(&XBYTE[REG_MJPEG_BLK0], mjpeg_blk_vals, 14U);

    /* Load Q-table unconditionally after reset pulse with encoder clocks active. */
    mjpeg_qtab_load(qrow);

    /* 12..13. Encoder mirror width/height (LE16, unlike BE16 above). */
    reg_write_le16(REG_MJPEG_ENC_WIDTH, w);
    reg_write_le16(REG_MJPEG_ENC_HEIGHT, h);

    xzero(&XBYTE[REG_MJPEG_HEAD], 3U);
    XBYTE[REG_MJPEG_HEAD + 3U] = 0x01U;
    mjpeg_enabled = 1U;
}
