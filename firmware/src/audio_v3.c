/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_audio.h"
#include "reg_ops.h"
#include "config.h"
#include "cfg.h"
#include "uac.h"
#include "audio.h"
#include "audio_internal.h"
#if MS_HAS_HDMI_TX
#include "hdmi_tx.h"
#endif

#if MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX
void audio_s_apply_alt(void)
{
    XBYTE[REG_AUD_CTRL] &= (uint8_t)~0x01U;
}

void audio_hw_init(void) MS_SAMEBANK
{
}
#else
/* V3 audio clock N/M divider setup (nominal 64/625 at 48 kHz, doubled N at 96 kHz).
 * Applied only on rate/alt transitions via 0xF025..0xF027 + 0xF084..0xF086 bracketed
 * by REG_SYS_F00D[2]; V3 ASRC/USB SYNC tracks host SOF without live stepping. */
enum aud_s_rate_mode {
    AUD_RATE_48K  = 0,
    AUD_RATE_96K  = 1,
    AUD_RATE_192K = 2,
};

static __xdata uint8_t aclk_rate_mode;

static void aclk_write_triplet(uint8_t r0, uint8_t r1, uint8_t r2) MS_SAMEBANK
{
    XBYTE[REG_SYS_F00D]     &= (uint8_t)~0x04U;
    XBYTE[REG_AUD_RATE_F025] = r0;
    XBYTE[REG_SLOT_PWR1]     = r1;
    XBYTE[REG_SLOT_PWR2]     = r2;
    XBYTE[REG_AUD_TRIPLE_0]  = r0;
    XBYTE[REG_AUD_TRIPLE_1]  = r1;
    XBYTE[REG_AUD_TRIPLE_2]  = r2;
    XBYTE[REG_SYS_F00D]     |= 0x04U;
}

static void audio_s_rate_set(uint32_t rate_hz) MS_SAMEBANK
{
    uint8_t mode = AUD_RATE_48K;
    uint8_t r0 = 0x40U;
    uint8_t r1 = 0x71U;
    uint8_t r2 = 0x02U;

    if (rate_hz == 192000UL) {
        mode = AUD_RATE_192K;
        r0 = 0xFFU;
        r1 = 0x6FU;
        XBYTE[REG_AUD_PLL_F00A] |= 0x02U;
    } else {
        XBYTE[REG_AUD_PLL_F00A] &= (uint8_t)~0x02U;
        if (rate_hz == 96000UL) {
            mode = AUD_RATE_96K;
            r0 = 0x80U;
        }
    }

    if (mode == aclk_rate_mode)
        return;
    aclk_rate_mode = mode;
    aclk_write_triplet(r0, r1, r2);
}

struct aud_alt_profile {
    uint32_t rate_hz;
    uint8_t  ctrl_hi;
    uint8_t  ch_en;
    uint8_t  direct_6ch;
};

#if MS_UAC_6CH
static const __code struct aud_alt_profile aud_s_alt_tbl[1] = {
#if MS_UAC_6CH_24BIT
    { 48000UL, 0x50U, 0x00U, 1U }
#else
    { 48000UL, 0x40U, 0x00U, 1U }
#endif
};
#else
static const __code struct aud_alt_profile aud_s_alt_tbl[4] = {
    { 96000UL, 0x10U, 0x09U, 0U }, /* Alt 1: 96 kHz / 24-bit / 2 ch */
    { 48000UL, 0x00U, 0x09U, 0U }, /* Alt 2: 48 kHz / 16-bit / 2 ch */
    { 48000UL, 0x40U, 0x00U, 1U }, /* Alt 3: 48 kHz / 16-bit / 6 ch */
    { 48000UL, 0x10U, 0x09U, 0U }, /* Alt 4: 48 kHz / 24-bit / 2 ch */
};
#endif

void audio_s_apply_alt(void)
{
    uint8_t alt = alt_aud;
    const __code struct aud_alt_profile *p;

    if (alt == 0U) {
        XBYTE[REG_AUD_CTRL] &= (uint8_t)~0x01U;
#if MS_UAC_OUT
        if (alt_aud_out != 0U)
            audio_s_rate_set(48000UL);
#endif
        return;
    }

#if MS_UAC_6CH
    p = &aud_s_alt_tbl[0];
#else
    p = &aud_s_alt_tbl[(alt <= 4U) ? (uint8_t)(alt - 1U) : 1U];
#endif
    audio_s_rate_set(p->rate_hz);
    XBYTE[REG_AUD_CTRL]       = (XBYTE[REG_AUD_CTRL] & 0x0FU) | p->ctrl_hi;
    XBYTE[REG_AUD_CH_EN_D2A2] = p->ch_en;
    XBYTE[REG_AUD_CH_EN_D2A4] = p->ch_en;
    XBYTE[REG_AUD_CH_EN_D2A6] = p->ch_en;
    if (p->direct_6ch != 0U) {
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x02U;
    }
#if !MS_UAC_6CH && MS_HAS_EXT_CODEC
    else {
        audio_mixer_apply_route();
    }
#endif

    XBYTE[REG_AUD_CLK_F0B1] |= 0x02U;
    XBYTE[REG_AUD_CLK_F0B1] &= (uint8_t)~0x02U;
    XBYTE[REG_AUD_CTRL]     |= 0x09U;
}

#if MS_UAC_OUT
/* Program ASP (0xD091..0xD096) for 48 kHz / 16-bit / 2ch UAC OUT playback and update MUX5/MIX3. */
void audio_s_apply_out_alt(void)
{
    uint8_t saved_ea;

    if (alt_aud_out != 0U) {
        if (alt_aud == 0U)
            audio_s_rate_set(48000UL);
        saved_ea = EA ? 1U : 0U;
        EA = 0;
        XBYTE[REG_SYS_F004]      |= 0x20U;
        if (saved_ea != 0U)
            EA = 1;
        XBYTE[REG_ASP_D095]      &= (uint8_t)~0x20U;
        XBYTE[REG_ASP_CTRL]       = (XBYTE[REG_ASP_CTRL] | 0x02U) & (uint8_t)~0x01U;
        XBYTE[REG_ASP_D0AA]       = 0x01U;
        reg_write_le16(REG_ASP_MCLK_BY_800, 0x3C00U);
        XBYTE[REG_ASP_MCLK_RATIO] = (XBYTE[REG_ASP_MCLK_RATIO] & (uint8_t)~0x73U) | 0x20U;
        XBYTE[REG_ASP_FORMAT]     = (XBYTE[REG_ASP_FORMAT] & (uint8_t)~0x77U) | 0x11U;
    } else {
        audio_spdif_i2s_apply(iec958_fs_code);
    }
    audio_mixer_apply_route();
    if (host_aud_out_mute != 0U) {
        saved_ea = EA ? 1U : 0U;
        EA = 0;
        mixer_dirty |= MIXER_DIRTY_HP;
        if (saved_ea != 0U)
            EA = 1;
    }
}
#endif

/* Crossbar 10 23 54 swaps CTA-861 LFE/FC into SMPTE 5.1 (FL,FR,FC,LFE,BL,BR) for 0x003F. */
static const __code struct reg8_op aud_s_core_seq[] = {
    REG8_RMW(REG_RX_SYS_F061, 0x30U, 0x20U),
    REG8_W(REG_AUD_CLK_F0B9, 0x10U),
    REG8_W(REG_AUD_CLK_F0BA, 0x23U),
    REG8_W(REG_AUD_CLK_F0BB, 0x54U),
    REG8_SET(REG_AUD_CLK_F0B1, 0xF3U),
    REG8_W(REG_AUD_CLK_F0B2, 0x0FU),
    REG8_W(REG_AUD_CLK_F0B3, 0x00U),
    REG8_W(REG_AUD_CLK_F0B4, 0xFFU),
    REG8_W(REG_AUD_CLK_F0B5, 0x1FU),
    REG8_W(REG_AUD_CLK_F0B6, 0xDFU),
    REG8_CLR(REG_AUD_CLK_F0B1, 0x02U),
    REG8_W(REG_AUD_CTRL, 0x18U),
    REG8_W(REG_AUD_CLK_F0B8, 0x1FU),
    REG8_W(REG_AUD_CH_EN_D2A2, 0x09U),
    REG8_W(REG_AUD_CH_EN_D2A4, 0x09U),
    REG8_W(REG_AUD_CH_EN_D2A6, 0x09U),
};

#if MS_HAS_HDMI_TX || MS_HAS_EXT_CODEC
static const __code struct reg8_op aud_s_mix_seq[] = {
    REG8_CLR(REG_UNIT_OFF, 0x10U),
    REG8_SET(REG_SYS_GATE, 0x18U),
    REG8_SET(REG_AUD_PLL_F00A, 0x08U),
    REG8_SET(REG_SYS_F00D, 0x08U),
    REG8_SET(REG_ASRC_0_CTL, 0x01U),
    REG8_SET(REG_ASRC_1_CTL, 0x01U),
    REG8_SET(REG_ASRC_2_CTL, 0x01U),
    REG8_W(REG_AUD_MIX_D292, 0xFFU),
    REG8_W(REG_AUD_MIX_D284, 0x08U),
    REG8_W(REG_AUD_MIX_D285, 0x00U),
    REG8_W(REG_AUD_MIX_D286, 0x09U),
    REG8_W(REG_AUD_MIX_D287, 0x00U),
    REG8_W(REG_AUD_MIX_D288, 0x08U),
    REG8_W(REG_AUD_MIX_D289, 0x00U),
    REG8_W(REG_AUD_MIX_D28D, 0x08U),
};
#endif

void audio_hw_init(void) MS_SAMEBANK
{
    XBYTE[REG_RX_SYS_F061] |= 0x50U;
    aclk_rate_mode = 0xFFU;
    audio_s_rate_set(48000UL);
    reg_apply_seq(aud_s_core_seq, REG_SEQ_LEN(aud_s_core_seq));

#if MS_HAS_HDMI_TX || MS_HAS_EXT_CODEC
    reg_apply_seq(aud_s_mix_seq, REG_SEQ_LEN(aud_s_mix_seq));
#if MS_HAS_EXT_CODEC
    audio_codec_hw_init();
    if (cfg_source == MS_CFG_SRC_FLASH_NVS && nvs_mixer_saved != 0U)
        audio_mixer_apply_route();
#else
    /* MUX4 = 2 (HDMI RX direct to USB IN), MUX5 = 0 (HDMI RX), HD TX = 2 (HDMI RX). */
    XBYTE[REG_AUD_MIX_D28E]   = 0x22U;
    XBYTE[REG_RX_SYS_F065]   |= 0x08U;
#endif
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
    if (tx_ctrl.aud_src != TX_AUD_SRC_HDMI)
        hdmi_tx_apply_audio_src();
#endif
#else
    /* MS2130S: HDMI RX direct to USB IN (0xD28E[1:0] = 2), 0 writes to 0xD090..0xD0AC. */
    XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x02U;
#endif
}
#endif /* !(MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX) */
