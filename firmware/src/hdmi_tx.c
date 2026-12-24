/* SPDX-License-Identifier: GPL-2.0-only */
#include "config.h"

#if MS_HAS_HDMI_TX

#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_audio.h"
#include "reg_hdmi_tx.h"
#include "reg_ops.h"
#include "board.h"
#include "cfg.h"
#include "hdmi_rx.h"
#include "audio.h"
#include "hdmi_tx.h"

#define SERM_BUS_POLLS          5000U
#define SERM_GO_WRITE           0x10U
#define SERM_ACK_MASK           0x03U
#define SERM_MODE_MASK          0x03U
#define SERM_MODE_RUN0          0x00U
#define SERM_MODE_HOLD          0x01U
#define SERM_MODE_RUN           0x02U

#define INFO_TYPE_VSIF          0x81U
#define INFO_TYPE_AVI           0x82U
#define INFO_TYPE_AUDIO         0x84U
#define INFO_TYPE_DRM           0x87U
#define TX_PKT_CTRL_DRM         0x04U

__xdata struct sink_edid_caps sink_caps;
__xdata uint8_t tx_active;
static __xdata uint8_t tx_if_buf[32];
#if MS_TX_CTRL_CAPABLE
static __xdata uint8_t tx_cur_cs;
#endif

static const __code uint8_t tx_csc_tbl[4] = {
    CSC_RGB, CSC_YCBCR422, CSC_YCBCR444, CSC_RGB
};

static uint8_t tx_csc_code(uint8_t cs) MS_SAMEBANK
{
    return tx_csc_tbl[cs & 0x03U];
}

static void tx_set_aud_ch_mask(void) MS_SAMEBANK
{
    XBYTE[REG_TX_AUD_CH_MASK] = (XBYTE[REG_TX_AUD_CH_MASK] & 0xF0U)
                              | ((
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
                                  tx_ctrl.aud_src == TX_AUD_SRC_HDMI &&
#endif
                                  rx_info.audio_channels > 1U) ? 0x0FU : 0x01U);
}

static void serm_mode_set(uint8_t mode) MS_SAMEBANK
{
    XBYTE[REG_SERM_MODE] = (XBYTE[REG_SERM_MODE] & (uint8_t)~SERM_MODE_MASK)
                         | (mode & SERM_MODE_MASK);
}

/* Silicon-verified TX PHY serial master write (0xFDE1..0xFDE6, poll 0xFD1C, ack 0xFD20). */
void serm_write16(uint8_t reg, uint16_t val)
{
    uint16_t i = SERM_BUS_POLLS;

    XBYTE[REG_SERM_REG]      = reg;
    XBYTE[REG_SERM_ARG]      = (uint8_t)(val >> 8);
    XBYTE[REG_SERM_ARG + 1U] = (uint8_t)val;
    XBYTE[REG_SERM_GO]       = SERM_GO_WRITE;
    while (i-- != 0U) {
        delay_units(1U);
        if ((XBYTE[REG_SERM_STATUS] & 0x03U) != 0U)
            break;
    }
    XBYTE[REG_SERIAL_STATUS_ACK] = SERM_ACK_MASK;
}

/* One-hot audio rate code in 0xFB31[6:0] (44.1k/48k share 0x04). */
void hdmi_tx_set_audio_rate(uint8_t iec_fs)
{
    const __code struct audio_rate_entry *e = audio_rate_tbl;
    uint8_t i = AUDIO_RATE_COUNT;
    uint8_t sel = 0x04U;

#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
    if (tx_ctrl.aud_src == TX_AUD_SRC_HDMI)
#endif
    {
        while (i-- != 0U) {
            if (e->iec_fs == iec_fs) {
                sel = e->tx_sel;
                break;
            }
            e++;
        }
    }
    XBYTE[REG_TX_AUD_RATE] = (XBYTE[REG_TX_AUD_RATE] & 0x80U) | sel;
}

static void tx_send_infoframe(uint8_t type, uint8_t ver, uint8_t len) MS_SAMEBANK
{
    uint8_t sum;
    uint8_t i;

    sum = (uint8_t)(type + ver + len);
    for (i = 0U; i < len; i++)
        sum = (uint8_t)(sum + tx_if_buf[i]);
    sum = (uint8_t)(0U - sum);

    XBYTE[REG_TX_PKT_TYPE] = type;
    XBYTE[REG_TX_PKT_VER]  = ver;
    XBYTE[REG_TX_PKT_LEN]  = len;
    XBYTE[REG_TX_PKT_DATA] = sum;
    for (i = 0U; i < len; i++)
        XBYTE[REG_TX_PKT_DATA] = tx_if_buf[i];
}

static void tx_send_avi(uint8_t tx_cs, uint8_t clamped) MS_SAMEBANK
{
    uint8_t col;
    uint8_t vic;

    XBYTE[REG_TX_PKT_CTRL] &= (uint8_t)~0x40U;
    xzero(tx_if_buf, 13U);

    tx_if_buf[0] = (uint8_t)(((tx_cs << 5) & 0x60U) | 0x10U | (rx_info.scan_info & 0x03U));

    col = clamped ? 0U : rx_info.colorimetry;
    vic = 0x08U;
    if (col == 1U || col == 2U) {
        vic |= (uint8_t)(col << 6);
    } else if (col != 0U) {
        vic |= 0xC0U;
        tx_if_buf[2] = (uint8_t)(((col - 3U) << 4) & 0x70U);
    }
    if (rx_info.aspect_ratio <= 2U)
        vic |= (uint8_t)(rx_info.aspect_ratio << 4);
    tx_if_buf[1] = vic;

    vic = (rx_info.video_format == 1U && (uint8_t)(rx_info.hdmi_vic - 1U) < 4U)
        ? 0U : (rx_info.vic & 0x7FU);
    tx_if_buf[3] = vic;
    tx_if_buf[4] = rx_info.clk_rpt & 0x0FU;

    if (rx_info.avi_it_content != 0U) {
        tx_if_buf[2] |= 0x80U;
        tx_if_buf[4] |= (uint8_t)(((rx_info.avi_it_content - 1U) << 4) & 0x30U);
    }
    if (clamped == 0U) {
        uint8_t q = (uint8_t)(rx_info.avi_q_yq << 2);
        tx_if_buf[2] |= q & 0x0CU;
        tx_if_buf[4] |= q & 0xC0U;
    }

    tx_send_infoframe(INFO_TYPE_AVI, 2U, 13U);
    XBYTE[REG_TX_PKT_CTRL] |= 0x40U;
}

static void tx_send_audio(void) MS_SAMEBANK
{
    XBYTE[REG_TX_PKT_CTRL] &= (uint8_t)~0x20U;
    xzero(tx_if_buf, 10U);
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
    if (tx_ctrl.aud_src != TX_AUD_SRC_HDMI) {
        tx_if_buf[0] = 0x01U; /* 2ch LPCM */
        tx_if_buf[3] = 0x00U;
    } else
#endif
    {
        /* Forward CTA-861 channel count (CC) and speaker allocation (CA); default 2ch. */
        tx_if_buf[0] = (rx_info.audio_channels != 0U) ? (rx_info.audio_channels & 0x07U) : 0x01U;
        tx_if_buf[3] = rx_info.audio_ca;
    }
    tx_send_infoframe(INFO_TYPE_AUDIO, 1U, 10U);
    XBYTE[REG_TX_PKT_CTRL] |= 0x20U;
}

static void tx_send_vsif(void) MS_SAMEBANK
{
    uint8_t vlen;
#if MS_TX_CTRL_CAPABLE
    uint8_t vmode = (uint8_t)((tx_ctrl.mode_flags & TX_MODE_VSIF_MASK) >> TX_MODE_VSIF_SHIFT);
#endif

    XBYTE[REG_TX_PKT_CFG] &= (uint8_t)~0x01U;
#if MS_TX_CTRL_CAPABLE
    if (vmode == TX_VSIF_STRIP)
        return;
    if (vmode == TX_VSIF_PASSTHROUGH) {
        if (rx_vsi_valid == 0U)
            return;
        vlen = rx_vsi_len;
        xcopy(tx_if_buf, rx_vsi_pkt, vlen);
        goto send_vsif;
    }
#endif
    if (rx_info.video_format == 0U)
        return;

    vlen = (rx_info.video_format == 2U && rx_info.structure_3d >= 8U) ? 6U : 5U;
    xzero(tx_if_buf, vlen);
    tx_if_buf[0] = 0x03U;
    tx_if_buf[1] = 0x0CU;
    tx_if_buf[3] = (uint8_t)(rx_info.video_format << 5);
    tx_if_buf[4] = (rx_info.video_format == 1U)
                 ? rx_info.hdmi_vic
                 : (uint8_t)(rx_info.structure_3d << 4);
#if MS_TX_CTRL_CAPABLE
send_vsif:
#endif
    tx_send_infoframe(INFO_TYPE_VSIF, 1U, vlen);
    XBYTE[REG_TX_PKT_CFG] |= 0x01U;
}

static void tx_send_drm(void) MS_SAMEBANK
{
    XBYTE[REG_TX_PKT_CTRL] &= (uint8_t)~TX_PKT_CTRL_DRM;
    if (rx_hdr_valid == 0U
#if MS_TX_CTRL_CAPABLE
        || (tx_ctrl.mode_flags & TX_MODE_HDR_STRIP) != 0U
#endif
       )
        return;
    xcopy(tx_if_buf, rx_hdr_pkt, 26U);
    tx_send_infoframe(INFO_TYPE_DRM, 1U, 26U);
    XBYTE[REG_TX_PKT_CTRL] |= TX_PKT_CTRL_DRM;
}

void hdmi_tx_sync_vsif(void)
{
    if (tx_active == 0U || (XBYTE[REG_TX_DVI_MODE] & 0x01U) != 0U)
        return;
    tx_send_vsif();
}

void hdmi_tx_sync_drm(void)
{
    if (tx_active == 0U || (XBYTE[REG_TX_DVI_MODE] & 0x01U) != 0U)
        return;
    tx_send_drm();
}

#if MS_TX_CTRL_CAPABLE
static void tx_apply_blank_for(uint8_t active) MS_SAMEBANK
{
    uint8_t en;
    uint8_t reg;

    EA = 0;
    xcopy(tx_if_buf, (const __xdata uint8_t *)&tx_ctrl, TX_CTRL_TOTAL_LEN);
    EA = 1;
    en = tx_if_buf[9];

    if (en != 0U) {
        if (tx_cur_cs == HDMI_RGB) {
            XBYTE[REG_TX_BLANK_R] = tx_if_buf[1];
            XBYTE[REG_TX_BLANK_G] = tx_if_buf[2];
            XBYTE[REG_TX_BLANK_B] = tx_if_buf[3];
        } else {
            uint8_t r = tx_if_buf[1];
            uint8_t g = tx_if_buf[2];
            uint8_t b = tx_if_buf[3];
            /* Shift-only RGB->YCbCr ((0,0,0) -> 0x10,0x80,0x80; (255,255,255) -> neutral white). */
            XBYTE[REG_TX_BLANK_R] = (uint8_t)(16U + (r >> 2) + (g >> 1) + (b >> 3));
            XBYTE[REG_TX_BLANK_G] = (uint8_t)(128U + (b >> 1) - (r >> 2) - (g >> 2));
            XBYTE[REG_TX_BLANK_B] = (uint8_t)(128U + (r >> 1) - (g >> 2) - (b >> 2));
        }
        XBYTE[REG_TX_BLANK_CTRL] |= 0x01U;
    } else {
        XBYTE[REG_TX_BLANK_CTRL] &= (uint8_t)~0x01U;
    }

    reg = XBYTE[REG_TX_AVMUTE] & (uint8_t)~0x06U;
    if (en != 0U || active == 0U || av_muted != 0U)
        reg |= 0x02U;
    if ((tx_if_buf[7] & TX_AUD_F_MUTE) != 0U
        || (en != 0U && (tx_if_buf[0] & TX_BLANK_OPT_MUTE_AUD) != 0U)
        || active == 0U || av_muted != 0U)
        reg |= 0x04U;
    XBYTE[REG_TX_AVMUTE] = reg;

    if ((av_muted != 0U || tx_if_buf[11] != 0U
         || (en != 0U && (tx_if_buf[0] & TX_BLANK_OPT_GCP_AVMUTE) != 0U))
        && (XBYTE[REG_TX_DVI_MODE] & 0x01U) == 0U)
        XBYTE[REG_TX_PKT_CTRL] |= 0x80U;
    else
        XBYTE[REG_TX_PKT_CTRL] &= (uint8_t)~0x80U;
}

static void hdmi_tx_apply_audio_vol(void) MS_SAMEBANK
{
    uint8_t vol;
    uint8_t aflags;
    uint8_t i;

    EA = 0;
    vol = tx_ctrl.aud_vol;
    aflags = tx_ctrl.aud_flags;
    EA = 1;

    if (vol == 0U) {
        XBYTE[REG_TX_VOL_CTRL] |= 0x01U;
    } else {
        XBYTE[REG_TX_VOL_CTRL] &= (uint8_t)~0x01U;
        for (i = 0U; i < 5U; i++)
            XBYTE[REG_TX_VOL_CH0 + i] = vol;
    }
    XBYTE[REG_TX_AUD_MAP0] = (aflags & TX_AUD_F_LR_SWAP) ? 0x01U : 0x10U;
}

#if MS_TX_AUD_SRC_CAPABLE
void hdmi_tx_apply_audio_src(void)
{
    static const __code uint8_t d28e_tbl[4] = { 0x20U, 0x00U, 0x10U, 0x00U };
    uint8_t src = tx_ctrl.aud_src & 0x03U;

    if (src == TX_AUD_SRC_MIC || src == TX_AUD_SRC_I2S2) {
        XBYTE[REG_AUD_MIX_D28D] = (XBYTE[REG_AUD_MIX_D28D] & (uint8_t)~0x06U)
                                | ((src == TX_AUD_SRC_I2S2) ? 0x04U : 0x00U);
    }
    XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x30U) | d28e_tbl[src];
    XBYTE[REG_RX_SYS_F065] |= 0x08U;

    if (tx_active != 0U) {
        hdmi_tx_set_audio_rate(iec958_fs_code);
        tx_set_aud_ch_mask();
        if ((XBYTE[REG_TX_DVI_MODE] & 0x01U) == 0U)
            tx_send_audio();
    }
#if MS_AUDIO_MIXER_CAPABLE
    {
        uint8_t saved_ea = EA ? 1U : 0U;
        EA = 0;
        mixer_dirty |= MIXER_DIRTY_MIC;
        if (saved_ea != 0U)
            EA = 1;
    }
#endif
}
#endif

static void tx_apply_avmute(void) MS_SAMEBANK;

void hdmi_tx_ctrl_sync(uint8_t dirty)
{
#if MS_TX_AUD_SRC_CAPABLE
    if ((dirty & TX_DIRTY_AUD_SRC) != 0U)
        hdmi_tx_apply_audio_src();
#endif
    if ((dirty & TX_DIRTY_MODE) != 0U) {
        if (tx_active != 0U)
            hdmi_tx_apply();
        return;
    }
    if ((dirty & TX_DIRTY_DRM) != 0U)
        hdmi_tx_sync_drm();
    if ((dirty & TX_DIRTY_AUD_VOL) != 0U && tx_active != 0U)
        hdmi_tx_apply_audio_vol();
    if ((dirty & TX_DIRTY_BLANK) != 0U) {
        if (tx_active != 0U)
            tx_apply_avmute();
        else
            tx_apply_blank_for(0U);
    }
}
#endif

static const __code struct reg8_op tx_stop_seq[] = {
    REG8_SET(REG_TX_AVMUTE, 0x06U),
    REG8_CLR(REG_TX_CLK_EN, 0x05U),
    REG8_CLR(REG_TX_RST_CTRL, 0x03U),
    REG8_CLR(REG_TX_PKT_CFG, 0x01U),
};

static const __code struct reg8_op tx_init_seq[] = {
    REG8_CLR(REG_SERM_CTRL, 0x08U),
#if MS_CPU_MHZ == 48U
    REG8_W(REG_SERM_TIMING_A, 0x00U),
    REG8_W(REG_SERM_TIMING_A + 1U, 0xC0U),
    REG8_W(REG_SERM_TIMING_B, 0x00U),
    REG8_W(REG_SERM_TIMING_B + 1U, 0xE0U),
    REG8_CLR(REG_DDC_CTRL, 0x08U),
    REG8_W(REG_DDC_TIMING_A, 0x03U),
    REG8_W(REG_DDC_TIMING_A + 1U, 0xC0U),
    REG8_W(REG_DDC_TIMING_B, 0x04U),
    REG8_W(REG_DDC_TIMING_B + 1U, 0x68U),
#else
    REG8_W(REG_SERM_TIMING_A, 0x00U),
    REG8_W(REG_SERM_TIMING_A + 1U, 0x60U),
    REG8_W(REG_SERM_TIMING_B, 0x00U),
    REG8_W(REG_SERM_TIMING_B + 1U, 0x70U),
    REG8_CLR(REG_DDC_CTRL, 0x08U),
    REG8_W(REG_DDC_TIMING_A, 0x01U),
    REG8_W(REG_DDC_TIMING_A + 1U, 0xE0U),
    REG8_W(REG_DDC_TIMING_B, 0x02U),
    REG8_W(REG_DDC_TIMING_B + 1U, 0x34U),
#endif
    REG8_W(REG_TX_FD06, 0x55U),
    REG8_W(REG_SERM_BASE, 0x55U),
    REG8_W(REG_SERIAL_STATUS_EN, 0x0FU),
    REG8_SET(REG_DDC_PAD_F016, 0x40U),
    REG8_RMW(REG_TX_AUD_CLK, 0x04U, 0x10U),
    REG8_SET(REG_TX_FD05, 0x0FU),
    REG8_SET(REG_SERM_MODE, 0x04U),
};

struct tx_phy_band {
    uint16_t max_clk;
    uint16_t r06;
    uint16_t r10;
    uint16_t r15;
};

static const __code struct tx_phy_band tx_phy_bands[4] = {
    { 4625U,   0x01E0U, 0x0210U, 0x0000U },
    { 9250U,   0x0140U, 0x0410U, 0x0005U },
    { 18499U,  0x00A0U, 0x0410U, 0x000AU },
    { 0xFFFFU, 0x0000U, 0x0210U, 0x000FU },
};

struct tx_serm_op {
    uint8_t  reg;
    uint16_t val;
};

static const __code struct tx_serm_op tx_phy_fixed_ops[4] = {
    { 0x17U, 0x0006U },
    { 0x0EU, 0x018CU },
    { 0x09U, 0x8039U },
    { 0x19U, 0x0003U },
};

static const __code struct reg8_op tx_shell_init_seq[] = {
    REG8_CLR(REG_TX_RST_CTRL, 0x03U),
    REG8_SET(REG_TX_TMDS_CFG, 0x01U),
    REG8_SET(REG_TX_DC_CTRL, 0x01U),
    REG8_SET(REG_TX_CLK_EN, 0x05U),
    REG8_SET(REG_TX_AUD_RATE, 0x80U),
    REG8_CLR(REG_TX_AUD_CLK, 0x03U),
    REG8_CLR(REG_TX_AUD_CFG, 0x01U),
    REG8_CLR(REG_TX_AUD_I2S, 0x30U),
};

void hdmi_tx_stop(void)
{
    reg_apply_seq(tx_stop_seq, REG_SEQ_LEN(tx_stop_seq));
    serm_mode_set(SERM_MODE_HOLD);
    tx_active = 0U;
}

void hdmi_tx_init(void)
{
    sink_caps.is_hdmi = 1U;
    sink_caps.ycc = 0x30U;
    tx_active = 0U;
#if MS_TX_CTRL_CAPABLE
    tx_cur_cs = HDMI_RGB;
    tx_rt_flags = 0U;
#endif
    reg_apply_seq(tx_init_seq, REG_SEQ_LEN(tx_init_seq));
    hdmi_tx_stop();
}

#if !MS_IS_S_SERIES
#define FRACPLL_OFF_MASK        0x07U
#define CLK_GATE_FRACPLL_BIT    0x01U
#define FRACPLL_PULSE_MS        10U

/* Non-S HDMI TX shell stalls at idle until the fractional PLL is pulsed once
 * after mode/PHY apply and unmute; guard leaves live UVC streaming untouched. */
static void fracpll_pulse_on(void) MS_SAMEBANK
{
    uint8_t ctl = XBYTE[REG_FRACPLL_CTL];
    uint8_t gate = XBYTE[REG_CLK_GATE];

    if ((ctl & FRACPLL_OFF_MASK) == 0U)
        return;
    if ((gate & CLK_GATE_FRACPLL_BIT) != 0U)
        return;

    XBYTE[REG_FRACPLL_CTL] &= (uint8_t)~FRACPLL_OFF_MASK;
    XBYTE[REG_CLK_GATE] |= CLK_GATE_FRACPLL_BIT;
    spin2(FRACPLL_PULSE_MS);
    XBYTE[REG_FRACPLL_CTL] = ctl;
    XBYTE[REG_CLK_GATE] = gate;
}
#endif

static void tx_apply_avmute(void) MS_SAMEBANK
{
#if MS_TX_CTRL_CAPABLE
    /* Anti-leak: program blanking color/enable BEFORE releasing 0xFB07[2:1]. */
    tx_apply_blank_for(1U);
#else
    if (av_muted != 0U) {
        XBYTE[REG_TX_AVMUTE] |= 0x06U;
        if ((XBYTE[REG_TX_DVI_MODE] & 0x01U) == 0U)
            XBYTE[REG_TX_PKT_CTRL] |= 0x80U;
    } else {
        XBYTE[REG_TX_AVMUTE] &= (uint8_t)~0x06U;
        XBYTE[REG_TX_PKT_CTRL] &= (uint8_t)~0x80U;
    }
#endif
#if !MS_IS_S_SERIES
    if ((XBYTE[REG_TX_AVMUTE] & 0x02U) == 0U)
        fracpll_pulse_on();
#endif
}

void hdmi_tx_sync_avmute(void)
{
    if (tx_active != 0U)
        tx_apply_avmute();
}

void hdmi_tx_apply(void)
{
    uint8_t tx_cs;
    uint8_t tx_hdmi;
    uint8_t clamped = 0U;
    uint16_t clk;
    uint8_t band;

    if (rx_state != RX_ST_LOCKED || (XBYTE[REG_TX_STATUS] & 0x01U) == 0U)
        return;

    tx_cs = rx_info.color_space;
    if ((tx_cs == HDMI_YCBCR444 && (sink_caps.ycc & 0x20U) == 0U)
        || (tx_cs == HDMI_YCBCR422 && (sink_caps.ycc & 0x10U) == 0U)) {
        tx_cs = HDMI_RGB;
        clamped = 1U;
    }
    tx_hdmi = (rx_info.hdmi_flag != 0U && sink_caps.is_hdmi != 0U) ? 1U : 0U;
#if MS_TX_CTRL_CAPABLE
    {
        uint8_t om = tx_ctrl.mode_flags & TX_MODE_OUT_MASK;
        if (om != 0U) {
            tx_cs = HDMI_RGB;
            clamped = (om == TX_OUT_FORCE_DVI || rx_info.color_space != HDMI_RGB) ? 1U : 0U;
            if (om >= TX_OUT_FORCE_DVI)
                tx_hdmi = (om == TX_OUT_FORCE_HDMI_RGB) ? 1U : 0U;
        }
    }
    if ((tx_ctrl.mode_flags & TX_MODE_AUTO_AVMUTE) != 0U
        && tx_active != 0U && (XBYTE[REG_TX_DVI_MODE] & 0x01U) == 0U) {
        XBYTE[REG_TX_PKT_CTRL] |= 0x80U;
        delay_units(10U);
    }
    XBYTE[REG_TX_AVMUTE] |= 0x06U;
    tx_cur_cs = tx_cs;
    if (tx_hdmi == 0U) {
        tx_rt_flags |= TX_RT_IS_DVI;
        if (tx_cs != HDMI_RGB) {
            tx_cs = HDMI_RGB;
            clamped = 1U;
        }
    } else {
        tx_rt_flags &= (uint8_t)~TX_RT_IS_DVI;
    }
#else
    if (tx_hdmi == 0U && tx_cs != HDMI_RGB) {
        tx_cs = HDMI_RGB;
        clamped = 1U;
    }
#endif

    /* 2. Loop-out CSC (0xF03C..0xF03D); S-series uses 0xF00B[5] vs non-S 0xF00D[5]. */
    XBYTE[REG_RX_SYS_F065]   |= 0x08U;
    XBYTE[REG_SYS_GATE]      |= 0x20U;
#if MS_IS_S_SERIES
    XBYTE[REG_USB_RST_CTL]   |= 0x20U;
#else
    XBYTE[REG_SYS_F00D]      |= 0x20U;
#endif
    XBYTE[REG_CSC_CTRL]       = (XBYTE[REG_CSC_CTRL] & 0xF0U)
                              | tx_csc_code(rx_info.color_space)
                              | (uint8_t)(tx_csc_code(tx_cs) << 2);
    XBYTE[REG_PIXEL_REP_CTRL] = (XBYTE[REG_PIXEL_REP_CTRL] & 0x07U)
                              | (uint8_t)(rx_info.clk_rpt << 4)
                              | 0x08U;

    /* 3. PHY hold + fixed setup + 4-band octave PLL. */
    serm_mode_set(SERM_MODE_HOLD);
    XBYTE[REG_SYS_GATE]  |= 0x04U;
    XBYTE[REG_SERM_MODE] &= (uint8_t)~0x08U;

    {
        static const __code uint8_t tx_band_regs[3] = { 0x06U, 0x10U, 0x15U };
        const __code struct tx_serm_op *op = tx_phy_fixed_ops;
        const __code struct tx_phy_band *bp = tx_phy_bands;
        const __code uint16_t *vals;

        for (band = 0U; band < 4U; band++, op++)
            serm_write16(op->reg, op->val);

        clk = (rx_info.video_clk != 0U) ? rx_info.video_clk : locked_tmds;
        for (band = 0U; band < 3U; band++, bp++) {
            if (clk <= bp->max_clk)
                break;
        }
        vals = &bp->r06;
        for (band = 0U; band < 3U; band++)
            serm_write16(tx_band_regs[band], vals[band]);
    }

    serm_mode_set(SERM_MODE_RUN0);
    delay_units(10U);
    serm_mode_set(SERM_MODE_RUN);

    /* 4. TX shell init under reset (0xFD01[1:0]). */
    reg_apply_seq(tx_shell_init_seq, REG_SEQ_LEN(tx_shell_init_seq));

    if (tx_hdmi != 0U)
        XBYTE[REG_TX_DVI_MODE] &= (uint8_t)~0x01U;
    else
        XBYTE[REG_TX_DVI_MODE] |= 0x01U;

    XBYTE[REG_TX_VID_FMT] = (tx_hdmi != 0U)
                          ? (uint8_t)((tx_cs << 6)
                                      | ((rx_info.color_depth != 0U) ? 0x04U : 0x00U)
                                      | (rx_info.color_depth & 0x03U))
                          : (uint8_t)(tx_cs << 6);

    hdmi_tx_set_audio_rate(iec958_fs_code);
    tx_set_aud_ch_mask();
#if MS_TX_CTRL_CAPABLE
    hdmi_tx_apply_audio_vol();
#endif

    XBYTE[REG_TX_RST_CTRL] |= 0x03U;

    if (tx_hdmi != 0U) {
        tx_send_avi(tx_cs, clamped);
        tx_send_audio();
        tx_send_vsif();
        tx_send_drm();
    } else {
        XBYTE[REG_TX_PKT_CTRL] &= (uint8_t)~0x64U;
        XBYTE[REG_TX_PKT_CFG]  &= (uint8_t)~0x01U;
    }

    tx_apply_avmute();
    tx_active = 1U;
}

#endif /* MS_HAS_HDMI_TX */
