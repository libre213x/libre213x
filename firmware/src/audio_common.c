/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_audio.h"
#include "reg_hdmi_rx.h"
#include "reg_ops.h"
#include "board.h"
#include "config.h"
#include "cfg.h"
#include "dwc3.h"
#include "hdmi_rx.h"
#include "uvc.h"
#include "uac.h"
#include "audio.h"
#include "audio_internal.h"
#if MS_HAS_HDMI_TX
#include "hdmi_tx.h"
#endif
#include "nosig_overlay.h"

#define AUDIO_RATE_MIN          400U
#define AUDIO_RATE_MAX          34000U
#define AUDIO_RATE_FALLBACK     4800U
#define AUPLL_UNLOCK_LIMIT      50U

__xdata uint8_t iec958_fs_code;
__xdata uint32_t cur_audio_rate_hz;
__xdata uint32_t aud_acr_cts;
__xdata uint32_t aud_acr_n;
__xdata uint8_t aud_acr_valid;
__xdata uint8_t aud_non_pcm;
#if MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX
void audio_mute_update(void)
{
    uint8_t muted = (host_aud_mute != 0U || alt_aud == 0U
                     || av_muted != 0U || dwc.dev_asleep != 0U) ? 1U : 0U;

    if (muted != 0U)
        XBYTE[REG_AUD_CTRL] |= 0x04U;
    else
        XBYTE[REG_AUD_CTRL] &= (uint8_t)~0x04U;
    XBYTE[REG_UAC_MUTE] = muted;
}

void audio_init(void)
{
    iec958_fs_code = IEC958_FS_48000;
    cur_audio_rate_hz = 48000UL;
    audio_mute_update();
}

void audio_clk_div_config(uint16_t rate, uint8_t x2) { (void)rate; (void)x2; }
void hdmi_rx_audio_fifo_reset(uint8_t hold) { (void)hold; }
uint8_t hdmi_rx_audio_config(uint16_t tmds_10khz, uint8_t force) { (void)tmds_10khz; (void)force; return 0U; }
void audio_watchdog_reset(void) { }
void audio_watchdog_poll(void) { }
#if MS_ENABLE_SPDIF_I2S_OUT && MS_HAS_HDMI_TX
void audio_spdif_i2s_apply(uint8_t iec_fs) { (void)iec_fs; }
void audio_spdif_i2s_disable(void) { }
void audio_spdif_i2s_sync(void) { }
#endif
#else
static __xdata uint16_t locked_audio_fs_100hz;
static __xdata uint16_t aud_fs_100hz;
static __xdata uint32_t prev_aud_acr_n;
static __xdata uint8_t aupll_unlock_cnt;

/* Unified 7-rate IEC958 / ASP MCLK / HDMI TX audio lookup table (BANK1_CONST). */
const __code struct audio_rate_entry audio_rate_tbl[AUDIO_RATE_COUNT] = {
    { 375U,    32000UL,  IEC958_FS_32000,  0x21U, 0x5000U, 0x40U },
    { 459U,    44100UL,  IEC958_FS_44100,  0x20U, 0x3720U, 0x04U },
    { 621U,    48000UL,  IEC958_FS_48000,  0x20U, 0x3C00U, 0x04U },
    { 918U,    88200UL,  IEC958_FS_88200,  0x10U, 0x3720U, 0x10U },
    { 1242U,   96000UL,  IEC958_FS_96000,  0x10U, 0x3C00U, 0x02U },
    { 1838U,   176400UL, IEC958_FS_176400, 0x00U, 0x3720U, 0x08U },
    { 0xFFFFU, 192000UL, IEC958_FS_192000, 0x00U, 0x3C00U, 0x01U },
};

void audio_mute_update(void)
{
    uint8_t cap_priv_mute = 0U;
#if MS_TX_CTRL_CAPABLE
    if (tx_ctrl.cap_blank_en != 0U
        && ((tx_ctrl.blank_opts & TX_BLANK_OPT_MUTE_AUD) != 0U
            || (tx_ctrl.aud_flags & TX_AUD_F_MUTE) != 0U))
        cap_priv_mute = 1U;
#endif
    uint8_t muted = OVERLAY_OR_ACTIVE(host_aud_mute != 0U || alt_aud == 0U
                                      || av_muted != 0U || aud_non_pcm != 0U
                                      || cap_priv_mute != 0U
                                      || dwc.dev_asleep != 0U) ? 1U : 0U;
#if MS_IS_S_SERIES && MS_UAC_OUT
    uint8_t out_muted = (host_aud_out_mute != 0U || dwc.dev_asleep != 0U) ? 1U : 0U;

    /* Keep REG_AUD_CTRL[2] driven by UAC capture mute state (never defeated by
     * alt_aud_out), and drive 0xD09D (UAC_MUTE) solely from UAC OUT playback mute. */
    if (muted != 0U)
        XBYTE[REG_AUD_CTRL] |= 0x04U;
    else
        XBYTE[REG_AUD_CTRL] &= (uint8_t)~0x04U;
    XBYTE[REG_UAC_MUTE] = out_muted;
#else
    if (muted != 0U)
        XBYTE[REG_AUD_CTRL] |= 0x04U;
    else
        XBYTE[REG_AUD_CTRL] &= (uint8_t)~0x04U;
    XBYTE[REG_UAC_MUTE] = muted;
#endif
}

static const __code struct reg8_op aupll_pre_seq[] = {
    REG8_CLR(REG_AUPLL_FC01, 0x52U),
    REG8_SET(REG_AUPLL_FC00, 0x07U),
    REG8_CLR(REG_RX_SYS_F063, 0x04U),
};

static const __code struct reg8_op aupll_post_seq[] = {
    REG8_SET(REG_RX_SYS_F063, 0x14U),
    REG8_SET(REG_AUPLL_FC01, 0x02U),
    REG8_W(REG_AUPLL_FC10, 0x01U),
};

/* Keep n16 16-bit (400..781 must not wrap mod 256) and clamp pkt_size <= 0x100 with burst_sel = 6. */
void audio_clk_div_config(uint16_t rate, uint8_t x2)
{
    static const __code uint8_t pkt_tbl[3]   = { 0x40U, 0x80U, 0x00U };
    static const __code uint8_t burst_tbl[3] = { 0x10U, 0x30U, 0x60U };
    uint16_t n16;
    uint8_t fifo_sel;
    uint8_t idx;

    if (rate < AUDIO_RATE_MIN || rate > AUDIO_RATE_MAX)
        return;

    n16 = (uint16_t)(200000UL / (uint32_t)rate);
    fifo_sel = (n16 >= 0x80U) ? 6U : ((n16 >= 0x40U) ? 5U : 4U);
    idx = (uint8_t)(fifo_sel - 4U);
    if (x2 == 0U && idx < 2U)
        idx++;

    reg_apply_seq(aupll_pre_seq, REG_SEQ_LEN(aupll_pre_seq));
    XBYTE[REG_AUPLL_FC08]  = pkt_tbl[idx];
    XBYTE[REG_AUPLL_FC00]  = (XBYTE[REG_AUPLL_FC00] & 0x0FU) | burst_tbl[idx];
    XBYTE[REG_AUPLL_FC03]  = 0x20U;
    XBYTE[REG_AUPLL_FC05]  = fifo_sel;
#if MS_IS_S_SERIES
    XBYTE[REG_AUPLL_FC07] &= (uint8_t)~0x20U;
#endif
    XBYTE[REG_AUPLL_FC0F]  = 0x00U;
    XBYTE[REG_AUPLL_FC00] &= (uint8_t)~0x07U;
    delay_units(10U);
    reg_apply_seq(aupll_post_seq, REG_SEQ_LEN(aupll_post_seq));
}

void hdmi_rx_audio_fifo_reset(uint8_t hold)
{
    hdmi_rx_modify_bool32(RX_AFIFO_CTRL, 1UL, hold);
    if (hold != 0U)
        XBYTE[REG_AUPLL_FIFO_EN] &= (uint8_t)~0x01U;
    else
        XBYTE[REG_AUPLL_FIFO_EN] |= 0x01U;
}

#if MS_SPDIF_CAPABLE
static const __code struct reg8_op asp_bringup_seq[] = {
    REG8_W(REG_ASP_D0AB, 0x03U),
    REG8_W(REG_ASP_D0AC, 0x00U),
    REG8_W(REG_ASP_D0AA, 0x01U),
    REG8_W(REG_ASP_D09B, 0xFFU),
    REG8_W(REG_ASP_D0A8, 0x30U),
    REG8_W(REG_ASP_D0A9, 0x20U),
    REG8_RMW(REG_ASP_D0A7, 0xF0U, 0xB0U),
};

static const __code struct reg8_op asp_enable_seq[] = {
    REG8_SET(REG_SYS_GATE, 0x10U),
    REG8_CLR(REG_UNIT_OFF, 0x14U),
    REG8_RMW(REG_ASP_CTRL, 0x03U, 0x02U),
#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC
    REG8_W(REG_ASP_FORMAT, 0x21U), /* 2ch 24-bit I2S for CJC8988 */
#else
    REG8_W(REG_ASP_FORMAT, 0x11U), /* 2ch 16-bit */
#endif
};

#if MS_SPDIF_PAD_MASK != 0
static void audio_spdif_pad_set(uint8_t val) MS_SAMEBANK
{
    XBYTE[MS_SPDIF_PAD_ADDR] = (XBYTE[MS_SPDIF_PAD_ADDR] & (uint8_t)~MS_SPDIF_PAD_MASK)
                             | (val & MS_SPDIF_PAD_MASK);
}
#endif

void audio_spdif_i2s_apply(uint8_t iec_fs)
{
    uint8_t i;
    uint8_t saved_ea;
    uint8_t ratio_reg = 0x20U;
    uint16_t cnt = 0x3C00U;

    {
        const __code struct audio_rate_entry *e = audio_rate_tbl;
        for (i = 0U; i < AUDIO_RATE_COUNT; i++, e++) {
            if (e->iec_fs == iec_fs) {
                ratio_reg = e->asp_ratio;
                cnt = e->asp_cnt;
                break;
            }
        }
    }

    /* Keep S/PDIF ([4:1]) and I2S ([10:5]) enabled in HDMI RX audio output control. */
    if ((hdmi_rx_read32(RX_ASAO_CTRL) & (0x3FFUL << 1)) != 0UL)
        hdmi_rx_clear_bits32(RX_ASAO_CTRL, (0x3FFUL << 1));

    /* 0xD090..0xD0AC serial port bring-up; leave 0xD097..0xD09A at silicon reset 10 32 54 76. */
    reg_apply_seq(asp_bringup_seq, REG_SEQ_LEN(asp_bringup_seq));

    /* Reset pulse on 0xF00C[5] around 0xF004[5] and ASP_CTRL (reset 0x01 -> active 0x02).
     * Bracket REG_SYS_F00C/F004 RMWs with EA=0 so usb_isr uvc_s_video_park_isr() never races. */
    saved_ea = EA ? 1U : 0U;
#if MS_IS_S_SERIES
    {
        uint8_t f00c5;
        XBYTE[REG_ASP_D095] &= (uint8_t)~0x20U;
        EA = 0;
        f00c5 = XBYTE[REG_SYS_F00C] & 0x20U;
        XBYTE[REG_SYS_F00C] &= (uint8_t)~0x20U;
        XBYTE[REG_SYS_F004] |= 0x20U;
        if (saved_ea != 0U)
            EA = 1;
        reg_apply_seq(asp_enable_seq, REG_SEQ_LEN(asp_enable_seq));
        reg_write_le16(REG_ASP_MCLK_BY_800, cnt);
        XBYTE[REG_ASP_MCLK_RATIO] = ratio_reg;
        EA = 0;
        if (f00c5 != 0U && video_running != 0U)
            XBYTE[REG_SYS_F00C]  |= 0x20U;
        if (saved_ea != 0U)
            EA = 1;
    }
#else
    EA = 0;
    XBYTE[REG_SYS_F00C] &= (uint8_t)~0x20U;
    XBYTE[REG_SYS_F004] |= 0x20U;
    if (saved_ea != 0U)
        EA = 1;
    reg_apply_seq(asp_enable_seq, REG_SEQ_LEN(asp_enable_seq));
    reg_write_le16(REG_ASP_MCLK_BY_800, cnt);
    XBYTE[REG_ASP_MCLK_RATIO] = ratio_reg;
    EA = 0;
    XBYTE[REG_SYS_F00C]      |= 0x20U;
    if (saved_ea != 0U)
        EA = 1;
    XBYTE[REG_ASP_D09C]      |= 0x08U;
#endif

    {
        uint8_t clr_mask = MS_SPDIF_PINMUX_CLR_MASK;
#if MS_IS_S_SERIES && MS_UAC_OUT
        if ((XBYTE[REG_AUD_MIX_D28E] & 0x0CU) == 0x08U)
            clr_mask &= (uint8_t)~0x40U;
#endif
        EA = 0;
        XBYTE[REG_PIN_MUX] = (XBYTE[REG_PIN_MUX] & (uint8_t)~clr_mask) | 0x10U;
        if (saved_ea != 0U)
            EA = 1;
    }

#if MS_SPDIF_PAD_MASK != 0
    audio_spdif_pad_set((cfg_live.spdif_out_mode != 0U) ? MS_SPDIF_PAD_VAL : 0x02U);
#endif
}

void audio_spdif_i2s_disable(void)
{
#if !MS_HAS_EXT_CODEC
    XBYTE[REG_ASP_CTRL] = (XBYTE[REG_ASP_CTRL] & (uint8_t)~0x02U) | 0x01U;
    XBYTE[REG_ASP_D09C] &= (uint8_t)~0x08U;
    XBYTE[REG_ASP_D0AA]  = 0x00U;
#endif

#if MS_SPDIF_PAD_MASK != 0
    audio_spdif_pad_set(0x02U);
#endif
}

void audio_spdif_i2s_sync(void)
{
    if (cfg_live.spdif_out_mode != 0U)
        audio_spdif_i2s_apply(iec958_fs_code);
    else
        audio_spdif_i2s_disable();
}
#endif

void audio_init(void)
{
    audio_hw_init();
    audio_clk_div_config(AUDIO_RATE_FALLBACK, 1U);
    iec958_fs_code = IEC958_FS_48000;
    cur_audio_rate_hz = 48000UL;
    aud_non_pcm = 0U;
    audio_watchdog_reset();
    audio_mute_update();
#if !MS_IS_S_SERIES && MS_SPDIF_CAPABLE
#if MS_HAS_EXT_CODEC
    audio_spdif_i2s_apply(IEC958_FS_48000);
#else
    if (cfg_live.spdif_out_mode != 0U)
        audio_spdif_i2s_apply(IEC958_FS_48000);
#endif
#endif
}

static uint8_t acr_within_hysteresis(uint16_t cur, uint16_t ref) MS_SAMEBANK
{
    uint16_t diff;

    if (cur == ref)
        return 1U;
    if (ref == 0U || cur == 0U)
        return 0U;
    diff = (cur >= ref) ? (uint16_t)(cur - ref) : (uint16_t)(ref - cur);
    return (diff <= (uint16_t)(ref / 50U)) ? 1U : 0U;
}

uint8_t hdmi_rx_audio_config(uint16_t tmds_10khz, uint8_t force)
{
    uint32_t fs_calc;
    uint16_t rate;
    uint8_t wide;
    uint8_t acr_valid;

    /* Require live audio packet or FIFO activity before trusting ACR (guards stale ACR). */
    acr_valid = ((((uint8_t)hdmi_rx_read32(RX_PKT_AUD_STS) & 0x80U) != 0U)
                 || (((uint8_t)hdmi_rx_read32(RX_AFIFO_STS) & 0x1FU) != 0U)) ? 1U : 0U;
    aud_acr_cts = hdmi_rx_read32(RX_PKT_ACR_CTS) & 0x000FFFFFUL;
    aud_acr_n   = hdmi_rx_read32(RX_PKT_ACR_N)   & 0x000FFFFFUL;
    aud_acr_valid = (acr_valid != 0U && aud_acr_cts != 0UL && aud_acr_n != 0UL) ? 1U : 0U;

    if (aud_acr_valid == 0U || tmds_10khz == 0U) {
        aud_fs_100hz = 0U;
    } else {
        fs_calc = ((((uint32_t)tmds_10khz * 100UL) >> 7) * aud_acr_n) / aud_acr_cts;
        aud_fs_100hz = (fs_calc > 0xFFFFUL) ? 0xFFFFU : (uint16_t)fs_calc;
    }

    /* Suppress spurious RX_IRQ_PKT_N_CHG resets when N did not change and ACR is locked. */
    if (force != 0U && aud_acr_valid != 0U && locked_audio_fs_100hz != 0U
        && aud_acr_n == prev_aud_acr_n)
        force = 0U;

    /* 2% ACR CTS hysteresis when N is unchanged; keep anchor unshifted while suppressed. */
    if (force == 0U && acr_within_hysteresis(aud_fs_100hz, locked_audio_fs_100hz) != 0U)
        return 0U;

    hdmi_rx_audio_fifo_reset(1U);

    if (aud_fs_100hz == 0U) {
        XBYTE[REG_AUPLL_FC01] &= (uint8_t)~0x10U;
        audio_clk_div_config(AUDIO_RATE_FALLBACK, 1U);
        locked_audio_fs_100hz = 0U;
        prev_aud_acr_n = 0UL;
        aud_fs_100hz = 480U;
    } else {
        wide = ((aud_acr_n * 202UL) < (aud_acr_cts * 100UL)) ? 1U : 0U;
        /* Update 0xF062[4] = !wide while strictly preserving bit 7 (EDID_GATE). */
        if (wide == 0U)
            XBYTE[REG_EDID_GATE] |= 0x10U;
        else
            XBYTE[REG_EDID_GATE] &= (uint8_t)~0x10U;

        rate = (uint16_t)(((uint32_t)aud_fs_100hz << 8) / 100UL);
        /* Keep 0xFC01[4] clear (0x06 live); setting bit 4 unlocks AUPLL (0xFC16=0x01). */
        audio_clk_div_config(rate, wide);
        locked_audio_fs_100hz = aud_fs_100hz;
        prev_aud_acr_n = aud_acr_n;
    }

    delay_units(100U);
    hdmi_rx_audio_fifo_reset(0U);

    {
        const __code struct audio_rate_entry *e = audio_rate_tbl;
        uint8_t idx = AUDIO_RATE_COUNT - 1U;
        while (idx-- != 0U) {
            if (aud_fs_100hz <= e->max_fs_100hz)
                break;
            e++;
        }
        iec958_fs_code = e->iec_fs;
        cur_audio_rate_hz = e->rate_hz;
    }

#if !MS_IS_S_SERIES
    audio_rate_publish(cur_audio_rate_hz, AUDIO_RATE_REF_HZ);
#endif
#if MS_HAS_HDMI_TX
    if (tx_active != 0U)
        hdmi_tx_set_audio_rate(iec958_fs_code);
#endif
#if MS_SPDIF_CAPABLE
#if MS_HAS_EXT_CODEC
#if MS_IS_S_SERIES && MS_UAC_OUT
    if (alt_aud_out == 0U)
        audio_spdif_i2s_apply(iec958_fs_code);
#else
    audio_spdif_i2s_apply(iec958_fs_code);
#endif
#else
    if (cfg_live.spdif_out_mode != 0U)
        audio_spdif_i2s_apply(iec958_fs_code);
#endif
#endif
    return 1U;
}

void audio_watchdog_reset(void)
{
    aud_acr_cts = 0UL;
    aud_acr_n = 0UL;
    aud_acr_valid = 0U;
    locked_audio_fs_100hz = 0U;
    prev_aud_acr_n = 0UL;
    aupll_unlock_cnt = 0U;
}

void audio_watchdog_poll(void)
{
    if ((XBYTE[REG_AUPLL_LOCK] & 0x03U) != 0x03U) {
        aupll_unlock_cnt++;
        if (aupll_unlock_cnt >= AUPLL_UNLOCK_LIMIT) {
            XBYTE[REG_RX_SYS_F063] &= (uint8_t)~0x10U;
            delay_units(10U);
            XBYTE[REG_RX_SYS_F063] |= 0x10U;
            aupll_unlock_cnt = 0U;
        }
    } else {
        aupll_unlock_cnt = 0U;
    }
}
#endif /* !(MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX) */
