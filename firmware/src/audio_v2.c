/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_audio.h"
#include "reg_ops.h"
#include "dwc3.h"
#include "uac.h"
#include "audio.h"
#include "audio_internal.h"

/* V2 audio clock N/M divider servo locked to USB DSTS.SOFFN (compact 8/16-bit math).
 * Timer 0 reload 0x0075 (117) on 24 MHz XTAL has period (117 + 1) * 1024 + 1 = 120,833 clocks
 * = 40 * 3000 + 833 clocks (3000 clocks = 1 USB microframe). Exact N <= 94, M <= 1023 ratios
 * spanning -186..+178 ppm around nominal 64/625; thr4 = midpoints of round(ppm/4),
 * step4 = round(120833 * 4 * (N/M - 64/625) / (64/625)). */
#define ACLK_NOM            5U
#define ACLK_CNT            10U
#define ACLK_POLL_TICKS     20U
#define ACLK_MAX_TICKS      30U
#define ACLK_ERR_CLAMP      16000

static const __code uint8_t aclk_n[ACLK_CNT]      = { 43, 73, 30, 77, 47, 64, 81, 17, 89, 72 };
static const __code uint8_t aclk_ml[ACLK_CNT]     = { 0xA4, 0xC9, 0x25, 0xF0, 0xCB, 0x71, 0x17, 0xA6, 0x65, 0xBF };
static const __code uint8_t aclk_mh[ACLK_CNT]     = { 1, 2, 1, 2, 1, 2, 3, 0, 3, 2 };
static const __code int8_t  aclk_thr[ACLK_CNT - 1] = { -42, -32, -22, -12, -4, 2, 14, 32, 42 };
static const __code int8_t  aclk_step4[ACLK_CNT]  = { -86, -70, -48, -26, -12, 4, 14, 49, 82, 90 };

static __xdata uint8_t  aclk_valid;
static __xdata uint8_t  aclk_cur;
static __xdata uint16_t aclk_t;
static __xdata uint16_t aclk_uf;
static __xdata int16_t  aclk_err;       /* 4-clock units (125 = 1 sample at 48 kHz) */
static __xdata int16_t  aclk_errf;
static __xdata uint8_t  aclk_rem;

static void aclk_reset(void) MS_SAMEBANK
{
    aclk_valid = 0U;
    aclk_err = 0;
    aclk_errf = 0;
    aclk_rem = 0U;
}

static void aclk_apply(uint8_t idx) MS_SAMEBANK
{
    if (idx == aclk_cur)
        return;
    aclk_cur = idx;
    XBYTE[REG_AUD_TRIPLE_1] = aclk_ml[idx];
    XBYTE[REG_AUD_TRIPLE_2] = aclk_mh[idx];
    XBYTE[REG_AUD_TRIPLE_0] = aclk_n[idx];
}

void audio_v2_servo_poll(uint16_t now_tick)
{
    uint16_t dt16;
    uint16_t uf;
    uint16_t duf;
    int16_t diff_uf;
    int16_t d_clk;
    int16_t err;
    int8_t tgt;
    uint8_t dt;
    uint8_t k;

    if (alt_aud == 0U || dwc.dev_asleep != 0U || dwc.usb_state != USB_STATE_CONFIGURED) {
        if (aclk_valid != 0U || aclk_cur != ACLK_NOM) {
            aclk_reset();
            aclk_apply(ACLK_NOM);
        }
        return;
    }

    dt16 = (uint16_t)(now_tick - aclk_t);
    if (aclk_valid != 0U && dt16 < ACLK_POLL_TICKS)
        return;

    uf = dwc3_soffn();
    duf = (uint16_t)((uf - aclk_uf) & 0x3FFFU);
    aclk_t = now_tick;
    aclk_uf = uf;
    if (aclk_valid == 0U) {
        aclk_valid = 1U;
        return;
    }

    if (dt16 > ACLK_MAX_TICKS)
        goto bad;
    dt = (uint8_t)dt16;

    /* Exact crystal minus host clocks in 4-clock units (centered by +7 uframes to avoid
     * int16 overflow; also rejects frozen/wrapped SOFFN including duf == 0):
     * dt*(40*3000 + 833) - duf*3000 = 4*(diff_uf*750 + dt*208 - 5250) + dt.
     * The +dt (4 quarter-clocks/tick) is folded into aclk_step4[]. */
    diff_uf = (int16_t)((uint16_t)dt * 40U + 7U) - (int16_t)duf;
    if ((uint16_t)(diff_uf + 5) > 10U)
        goto bad;
    d_clk = (int16_t)(diff_uf * 750) + (int16_t)((uint16_t)dt * 208U) - 5250;
    if ((uint16_t)(d_clk + 3000) > 6000U)
        goto bad;

    err = (int16_t)dt * (int16_t)aclk_step4[aclk_cur] + (int16_t)aclk_rem;
    aclk_rem = (uint8_t)(err & 0x0FU);
    err = aclk_err + d_clk + (err >> 4);
    if (err > ACLK_ERR_CLAMP)
        err = ACLK_ERR_CLAMP;
    else if (err < -ACLK_ERR_CLAMP)
        err = -ACLK_ERR_CLAMP;
    aclk_err = err;
    aclk_errf += (err - aclk_errf) >> 4;

    tgt = (int8_t)(-(aclk_errf >> 8));
    for (k = 0U; k < ACLK_CNT - 1U && tgt >= aclk_thr[k]; k++)
        ;
    aclk_apply(k);
    return;

bad:
    aclk_valid = 0U;
}

void audio_rate_publish(uint32_t rate_hz, uint32_t ref_hz)
{
    reg_write_le24(REG_AUD_RATE_HZ, rate_hz);
    reg_write_le24(REG_AUD_RATE2_HZ, ref_hz);
    if (rate_hz == ref_hz) {
        XBYTE[REG_AUD_RATE_STS] |= 0x08U;
    } else {
        XBYTE[REG_AUD_RATE_STS] = (XBYTE[REG_AUD_RATE_STS] & (uint8_t)~0x08U) | 0x01U;
    }
}

static const __code struct reg8_op aud_v2_init_seq[] = {
    REG8_SET(REG_AUD_CLK_F0B1, 0xF3U),
    REG8_W(REG_AUD_CLK_F0B2, 0x0FU),
    REG8_W(REG_AUD_CLK_F0B3, 0x00U),
    REG8_W(REG_AUD_CLK_F0B4, 0xFFU),
    REG8_W(REG_AUD_CLK_F0B5, 0x1FU),
    REG8_W(REG_AUD_CLK_F0B6, 0xDFU),
    REG8_CLR(REG_AUD_CLK_F0B1, 0x02U),
    REG8_W(REG_AUD_CTRL, 0x05U),
    REG8_W(REG_AUD_CLK_F0B8, 0x1FU),
    REG8_W(REG_AUD_MIX1, 0x09U),
    REG8_W(REG_AUD_MIX1 + 1U, 0x80U),
    REG8_W(REG_AUD_MIX2, 0x08U),
    REG8_W(REG_AUD_MIX2 + 1U, 0xFFU),
    REG8_W(REG_AUD_MIX3, 0x08U),
    REG8_W(REG_AUD_MIX3 + 1U, 0x00U),
    REG8_SET(REG_AUD_MIX_SRC, 0x01U),
    REG8_SET(REG_SYS_F00D, 0x0CU),
    REG8_SET(REG_RX_SYS_F061, 0x40U),
    REG8_SET(REG_AUD_GATE_F098, 0x11U),
    REG8_SET(REG_RX_SYS_F065, 0x10U),
    REG8_SET(REG_SYS_GATE, 0x18U),
    REG8_CLR(REG_UNIT_OFF, 0x10U),
    REG8_W(REG_AUD_TRIPLE_0, 0x40U),
    REG8_W(REG_AUD_TRIPLE_1, 0x71U),
    REG8_W(REG_AUD_TRIPLE_2, 0x02U),
};

void audio_hw_init(void)
{
    reg_apply_seq(aud_v2_init_seq, REG_SEQ_LEN(aud_v2_init_seq));
    aclk_cur = ACLK_NOM;
    aclk_reset();
    audio_rate_publish(48000UL, AUDIO_RATE_REF_HZ);
#if MS_HAS_EXT_CODEC
    audio_codec_hw_init();
#endif
}
