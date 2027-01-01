/* SPDX-License-Identifier: GPL-2.0-only */
#include <stddef.h>
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_audio.h"
#include "reg_hdmi_rx.h"
#include "reg_ops.h"
#include "config.h"
#include "cfg.h"
#include "board.h"
#include "uvc.h"
#include "uac.h"
#include "video.h"
#include "scaler.h"
#include "audio.h"
#include "hdmi_rx.h"
#if MS_HAS_HDMI_TX
#include "reg_hdmi_tx.h"
#include "hdmi_tx.h"
#include "edid_filter.h"
#endif
#include "nosig_overlay.h"

#define HDMI_RX_CTRL_MAIN           0x00001UL
#define HDMI_RX_CTRL_MODET          0x00002UL
#define HDMI_RX_CTRL_HDMI           0x00004UL
#define HDMI_RX_CTRL_AUD            0x00010UL

#define PHYG3_CTRL_REPROGRAM        0x00000052UL
#define PHYG3_CTRL_NORMAL           0x00000050UL
#define IREG_CMD_WRITE              1UL
#define IREG_CMD_READ               2UL
#define IREG_ISTS_MASK              0x70000000UL

#define RX_IRQ_LINK_TMDS_CHG        (1UL << 6)
#define RX_IRQ_LINK_AKSV            (1UL << 25)
#define RX_HDCP_ENC_ACTIVE          (1UL << 9)
#define RX_IRQ_PKT_AVI_RCV          (1UL << 18)
#define RX_IRQ_PKT_CTS_CHG          (1UL << 22)
#define RX_IRQ_PKT_N_CHG            (1UL << 23)
#define RX_IRQ_PKT_AVI_CHG          (1UL << 24)
#define RX_IRQ_PKT_AIF_CHG          (1UL << 25)
#define RX_IRQ_AFIFO_ERR_MASK       ((1UL << 4) | (1UL << 3))
#define RX_AFIFO_STS_MASK           0x1FUL
#define RX_AFIFO_STS_WEDGED         0x1DUL
#define RX_IRQ_TIM_CHG_MASK         ((1UL << 13) | (1UL << 6) | (1UL << 2) | 1UL)
#define RX_IRQ_TIM_VALID_CLR        0xFE6FUL

#define RX_TIM_VALID_MASK           ((1UL << 12) | (1UL << 8) | 0x07UL)
#define RX_TIM_STS_ILACE_BIT        (1UL << 3)
#define TIM_MAX_HFREQ_HZ            400000UL
#define TIM_HT_CLK_HZ               (16UL * 24000000UL)
#define MUTE_CHROMA_NEUTRAL         0x8000U

enum hdmi_rx_limits {
    IREG_DONE               = 1,
    IREG_TIMEOUT            = 5000,
    AFIFO_WEDGE_TICKS       = 5,
    AFIFO_RECOV_COOLDOWN    = 100,
    TIM_MIN_DIM             = 50,
    TIM_MAX_HACT            = 4096,
    TIM_MAX_VACT            = 2160,
    TIM_MAX_HTOT            = 8192,
    TIM_MAX_VTOT            = 4096,
    TIM_MAX_ILACE_VACT      = 1080,
    TIM_MAX_ILACE_VTOT      = 2048,
    VFREQ_MIN_X100          = 500,
    VFREQ_MAX_X100          = 24000,
    CTA_1080I50_FIELD_LINES = 625,
    TMDS_CLK_MIN            = 500,
    TMDS_HIGH_THRESH        = 20000,
    SDRAM_TAP_COUNT         = 32,
    RX_READY_WAIT           = 60,
};

#define SYNC_DATA_MASK              0x30000000UL
#define SYNC_DATA_ON                0x10000000UL
#define SYNC_DATA_OFF               0x20000000UL

#define CEAVID_SWRESET              0x80000000UL
#define CEAVID_BIT1                 0x00000002UL
#define HDMI20_ERRDET_CLR           0x00008000UL

__xdata uint8_t rx_state;
__xdata uint8_t av_muted;
__xdata uint8_t rx_hdcp_status;
__xdata uint8_t raw_bypass_mode;
__xdata uint16_t locked_tmds;
__xdata struct hdmi_info rx_info;
__xdata uint8_t rx_hdr_valid;
__xdata uint8_t rx_hdr_eotf;
__xdata uint8_t rx_hdr_pkt[26];
#if MS_HAS_HDMI_TX
__xdata uint8_t rx_vsi_valid;
__xdata uint8_t rx_vsi_len;
__xdata uint8_t rx_vsi_pkt[27];
#endif

#if MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX
#define DEMO_RX_READY_WAIT      2U

#if MS_IS_S_SERIES
static const __code struct reg8_op rx_s_sdram_phy_seq[] = {
    REG8_CLR(REG_UNIT_OFF, 0x01U),
    SDRAM_PHY_INIT_OPS,
    REG8_W(REG_RX_F5C2, 0x20U),
};
#endif

/* SDRAM read-capture delay tap calibration (0xF5C0/0xF5C1/0xF5CF/0xF5E0),
 * distinct from Gen3 HDMI RX PHY TMDS EQ in PHY_REG_EQ_CH0..2. */
static const __code struct reg8_op sdram_tap_def_seq[] = {
    REG8_CLR(REG_RX_F5E0, 0x70U),
    REG8_W(REG_RX_F5C2, 0x20U),
    REG8_CLR(REG_RX_F5C3, 0x0FU),
    REG8_W(REG_RX_F5D6, 0x03U),
    REG8_RMW(REG_RX_F5CF, 0x0FU, 0x02U),
    REG8_CLR(REG_SDRAM_TAP, 0x1FU),
};

static void sdram_tap_reset_pulse(void) MS_SAMEBANK
{
    XBYTE[REG_RX_F5CF] |= 0x80U;
    delay_units(1U);
    XBYTE[REG_RX_F5CF] &= (uint8_t)~0x80U;
}

static void sdram_tap_defaults(void) MS_SAMEBANK
{
    reg_apply_seq(sdram_tap_def_seq, REG_SEQ_LEN(sdram_tap_def_seq));
    sdram_tap_reset_pulse();
}

static uint8_t sdram_tap_train(void) MS_SAMEBANK
{
    uint8_t tap;
    uint8_t best_start = 0U;
    uint8_t head_run = 0U;
    uint8_t best_run = 0U;
    uint8_t run_start = 0U;
    uint8_t run_len = 0U;
    uint8_t in_run = 0U;
    uint8_t total;
    uint8_t chosen;

    for (tap = 0U; tap < SDRAM_TAP_COUNT; tap++) {
        XBYTE[REG_SDRAM_TAP] = (XBYTE[REG_SDRAM_TAP] & (uint8_t)~0x1FU) | tap;
        sdram_tap_reset_pulse();
        XBYTE[REG_SDRAM_TAP_TEST] |= 0x01U;
        delay_units(DEMO_RX_READY_WAIT);
        if ((XBYTE[REG_SDRAM_TAP_TEST] & 0x01U) != 0U) {
            if (run_start == 0U)
                head_run++;
            run_len++;
            in_run = 1U;
        } else {
            if (run_len > best_run) {
                best_start = run_start;
                best_run = run_len;
            }
            run_start = (uint8_t)(tap + 1U);
            run_len = 0U;
            in_run = 0U;
        }
    }

    if (in_run != 0U) {
        total = (run_start == 0U) ? run_len : (uint8_t)(run_len + head_run);
        if (total > best_run) {
            best_start = run_start;
            best_run = total;
        }
    }

    if (best_run == 0U) {
        sdram_tap_defaults();
        return 0U;
    }

    chosen = (uint8_t)((best_start + (best_run >> 1)) & (SDRAM_TAP_COUNT - 1U));
    XBYTE[REG_SDRAM_TAP] = (XBYTE[REG_SDRAM_TAP] & (uint8_t)~0x1FU) | chosen;
    sdram_tap_reset_pulse();
    return 1U;
}

uint8_t source_scan(void)
{
#if MS_IS_S_SERIES
    reg_apply_seq(rx_s_sdram_phy_seq, REG_SEQ_LEN(rx_s_sdram_phy_seq));
    f5ed_f5cf_enable(1U);
#endif
    if (sdram_tap_train() != 0U)
        return 1U;

    sdram_tap_defaults();
    XBYTE[REG_SDRAM_TAP_TEST] |= 0x01U;
    delay_units(DEMO_RX_READY_WAIT);
    return (XBYTE[REG_SDRAM_TAP_TEST] & 0x01U) ? 1U : 0U;
}

uint32_t hdmi_rx_read32(uint16_t addr) MS_SAMEBANK { (void)addr; return 0UL; }
void hdmi_rx_write32(uint16_t addr, uint32_t v) MS_SAMEBANK { (void)addr; (void)v; }
void hdmi_rx_modify32(uint16_t addr, uint32_t mask, uint32_t val) MS_SAMEBANK { (void)addr; (void)mask; (void)val; }
void hdmi_rx_set_bits32(uint16_t addr, uint32_t mask) MS_SAMEBANK { (void)addr; (void)mask; }
void hdmi_rx_clear_bits32(uint16_t addr, uint32_t mask) MS_SAMEBANK { (void)addr; (void)mask; }
void hdmi_rx_modify_bool32(uint16_t addr, uint32_t mask, uint8_t on) MS_SAMEBANK { (void)addr; (void)mask; (void)on; }
void hdmirx_init(void) { av_muted = 0U; rx_state = RX_ST_NO_SIGNAL; }
void hdmi_rx_reapply_raw_bypass(void) { }
#if !MS_IS_S_SERIES
void hdmi_rx_reapply_input_colour(void) { }
#endif
void hdmi_rx_poll(void) { }
#else
static __xdata struct video_timing meas_timing;
static __xdata struct video_timing tmp_timing;
static __xdata struct hdmi_info tmp_info;
static __xdata uint8_t rx_hdr_tmp[27];
static __xdata uint8_t rx_hdr_ticks;
static __xdata uint8_t rx_vsi_active;
static __xdata uint8_t rx_vsi_ticks;
static __xdata uint8_t rx_dv_flags;
struct rx_fsm_vars {
    uint16_t tmds_sample0;
    uint8_t  settle_ticks;
    uint8_t  mdt_clean_ticks;
    uint8_t  phy_step_count;
    uint8_t  phy_reinit_retries;
    uint8_t  md_recheck_ticks;
    uint8_t  unmute_ticks;
    uint8_t  afifo_wedge_ticks;
#if MS_IS_S_SERIES
    uint8_t  aud_resync_ticks;
#endif
    uint8_t  afifo_recov_cd;
    uint8_t  rx_hdcp_aksv;
};
static __xdata struct rx_fsm_vars rx_v;
static __xdata uint8_t rx_src_det;
static __xdata uint16_t rx_live_tmds;
#define tmds_sample0       rx_v.tmds_sample0
#define settle_ticks       rx_v.settle_ticks
#define mdt_clean_ticks    rx_v.mdt_clean_ticks
#define phy_step_count     rx_v.phy_step_count
#define phy_reinit_retries rx_v.phy_reinit_retries
#define md_recheck_ticks   rx_v.md_recheck_ticks
#define unmute_ticks       rx_v.unmute_ticks
#define afifo_wedge_ticks  rx_v.afifo_wedge_ticks
#if MS_IS_S_SERIES
#define aud_resync_ticks   rx_v.aud_resync_ticks
#endif
#define afifo_recov_cd     rx_v.afifo_recov_cd
#define rx_hdcp_aksv       rx_v.rx_hdcp_aksv
static __xdata uint8_t last_raw_bypass;
static __xdata uint8_t rx_phy_cd;
static __xdata uint8_t rx_dc_tmp;
static __xdata uint8_t tm_seq;
static __xdata uint16_t tm_cnt[4];
#define tm_lock_acq_cnt  tm_cnt[0]
#define tm_lock_loss_cnt tm_cnt[1]
#define tm_sig_loss_cnt  tm_cnt[2]
#define tm_clk_chg_cnt   tm_cnt[3]
static __xdata uint8_t rx_u32[4];
#if MS_TX_CTRL_CAPABLE && MS_IS_S_SERIES
static __xdata uint8_t p21_armed;
static __xdata uint8_t p21_low_cnt;
static __xdata uint8_t p21_latched;
#endif

static __bit rx_saved_ea;

/* Ascending +0..+3 byte-lane accessors: DWC HDMI RX commits side-effects on +3.
 * Bracket the 4-byte transfer with EA=0 so usb_isr HID 0xB5 peeks on 0xE000..0xEFFF
 * never split a 32-bit quartet. */
static void rx_r32(uint16_t addr) MS_SAMEBANK
{
    volatile __xdata uint8_t *p = &XBYTE[addr];

    rx_saved_ea = EA;
    EA = 0;
    rx_u32[0] = p[0];
    rx_u32[1] = p[1];
    rx_u32[2] = p[2];
    rx_u32[3] = p[3];
    EA = rx_saved_ea;
}

static void rx_w32(uint16_t addr) MS_SAMEBANK
{
    volatile __xdata uint8_t *p = &XBYTE[addr];

    rx_saved_ea = EA;
    EA = 0;
    p[0] = rx_u32[0];
    p[1] = rx_u32[1];
    p[2] = rx_u32[2];
    p[3] = rx_u32[3];
    EA = rx_saved_ea;
}

static void rx_w32_u16(uint16_t addr, uint16_t v) MS_SAMEBANK
{
    rx_u32[0] = (uint8_t)v;
    rx_u32[1] = (uint8_t)(v >> 8);
    rx_u32[2] = 0U;
    rx_u32[3] = 0U;
    rx_w32(addr);
}

static uint16_t rx_u32_16(uint8_t ofs) MS_SAMEBANK
{
    return *(const __xdata uint16_t *)&rx_u32[ofs];
}

static uint16_t rx_read_lo16(uint16_t addr) MS_SAMEBANK
{
    rx_r32(addr);
    return rx_u32_16(0U);
}

static uint16_t rx_read_hi16(uint16_t addr) MS_SAMEBANK
{
    rx_r32(addr);
    return rx_u32_16(2U);
}

uint32_t hdmi_rx_read32(uint16_t addr) MS_SAMEBANK
{
    rx_r32(addr);
    return *(const __xdata uint32_t *)rx_u32;
}

void hdmi_rx_write32(uint16_t addr, uint32_t v) MS_SAMEBANK
{
    *(__xdata uint32_t *)rx_u32 = v;
    rx_w32(addr);
}

struct reg32_op {
    uint16_t addr;
    uint32_t mask;
    uint32_t val;
};

static __xdata struct reg32_op rx_seq_cur;

static void rx_apply_seq_cur(void) MS_SAMEBANK
{
    const __xdata uint8_t *mp = (const __xdata uint8_t *)&rx_seq_cur.mask;
    const __xdata uint8_t *vp = (const __xdata uint8_t *)&rx_seq_cur.val;
    uint8_t i;

    rx_r32(rx_seq_cur.addr);
    for (i = 0U; i < 4U; i++)
        rx_u32[i] = (rx_u32[i] & (uint8_t)~mp[i]) | (vp[i] & mp[i]);
    rx_w32(rx_seq_cur.addr);
}

void hdmi_rx_modify32(uint16_t addr, uint32_t mask, uint32_t val) MS_SAMEBANK
{
    rx_seq_cur.addr = addr;
    rx_seq_cur.mask = mask;
    rx_seq_cur.val  = val;
    rx_apply_seq_cur();
}

void hdmi_rx_modify_bool32(uint16_t addr, uint32_t mask, uint8_t on) MS_SAMEBANK
{
    rx_seq_cur.addr = addr;
    rx_seq_cur.mask = mask;
    rx_seq_cur.val  = (on != 0U) ? mask : 0UL;
    rx_apply_seq_cur();
}

void hdmi_rx_set_bits32(uint16_t addr, uint32_t mask) MS_SAMEBANK
{
    hdmi_rx_modify_bool32(addr, mask, 1U);
}

void hdmi_rx_clear_bits32(uint16_t addr, uint32_t mask) MS_SAMEBANK
{
    hdmi_rx_modify_bool32(addr, mask, 0U);
}

static void rx_clr_link_irq(uint8_t b3) MS_SAMEBANK
{
    xzero(rx_u32, 3U);
    rx_u32[3] = b3;
    rx_w32(RX_IRQ_LINK_CLR);
}

static uint8_t phy_ireg_poll_clr(void) MS_SAMEBANK
{
    uint8_t st = 0U;
    uint16_t n = 0U;

    while (st == 0U && n < IREG_TIMEOUT) {
        delay_units(1U);
        n++;
        rx_r32(RX_IRQ_LINK_STS);
        st = (uint8_t)((rx_u32[3] >> 4) & 7U);
    }
    rx_clr_link_irq((uint8_t)(IREG_ISTS_MASK >> 24));
    return st;
}

static uint16_t phy_ireg_read(uint8_t reg) MS_SAMEBANK
{
    rx_w32_u16(RX_PHY_I2C_ADDR, reg);
    rx_w32_u16(RX_PHY_I2C_CMD, (uint16_t)IREG_CMD_READ);
    return (phy_ireg_poll_clr() == IREG_DONE) ? rx_read_lo16(RX_PHY_I2C_RDATA) : 0U;
}

static void phy_ireg_write(uint8_t reg, uint16_t val) MS_SAMEBANK
{
    rx_w32_u16(RX_PHY_I2C_ADDR, reg);
    rx_w32_u16(RX_PHY_I2C_WDATA, val);
    rx_w32_u16(RX_PHY_I2C_CMD, (uint16_t)IREG_CMD_WRITE);
    (void)phy_ireg_poll_clr();
}

static void phy_ireg_update(uint8_t reg, uint16_t mask, uint16_t val) MS_SAMEBANK
{
    uint16_t cur = phy_ireg_read(reg);

    phy_ireg_write(reg, (uint16_t)((cur & ~mask) | (val & mask)));
}

static void ireg_write_triple(uint8_t base, uint16_t val) MS_SAMEBANK
{
    uint8_t i;

    for (i = 0U; i < 3U; i++) {
        phy_ireg_write(base, val);
        base += 0x20U;
    }
}

static void phy_eq_write_sel(uint8_t sel) MS_SAMEBANK
{
    static const __code uint16_t eq_words[3] = {
        PHY_EQ_WORD_DEFAULT, PHY_EQ_WORD_P1, PHY_EQ_WORD_P2
    };

    ireg_write_triple(PHY_REG_EQ_CH0, eq_words[(sel < 3U) ? sel : 0U]);
}

static void phy_eq_default(void) MS_SAMEBANK
{
    phy_eq_write_sel(0U);
}

static void phy_eqctrl1_write(uint8_t high) MS_SAMEBANK
{
    ireg_write_triple(PHY_REG_EQCTL_CH0, (high != 0U) ? 0x4445U : 0x4444U);
}

struct phy_ireg_op {
    uint8_t  reg;
    uint16_t val;
};

#define REG32_W(a, v)       { (a), 0xFFFFFFFFUL, (v) }
#define REG32_M(a, m, v)    { (a), (m), (v) }
#define REG32_SET(a, m)     { (a), (m), (m) }
#define REG32_CLR(a, m)     { (a), (m), 0UL }

static const __code struct phy_ireg_op phy_preset_seq[] = {
    { PHY_REG_CMU_CFG, 0x2260U },
    { PHY_REG_MPLL2,   0x1394U },
    { PHY_REG_MPLL3,   0x24DAU },
    { PHY_REG_MPLL4,   0x1291U },
    { PHY_REG_MPLL5,   0x324AU },
    { PHY_REG_MPLL6,   0x0002U },
    { PHY_REG_MPLL7,   0x0100U },
    { PHY_REG_MPLL8,   0x0000U },
};

static const __code struct reg8_op rx_aupll_sys_seq[] = {
    REG8_W(REG_AUPLL_STEP_LO, 0x00U),
    REG8_W(REG_AUPLL_STEP_HI, 0x03U),
    REG8_W(REG_AUPLL_COEF, 0x0AU),
    REG8_CLR(REG_AUPLL_FIFO_EN, 0x01U),
    REG8_SET(REG_RX_SYS_F061, 0x04U),
    REG8_SET(REG_RX_SYS_F063, 0x02U),
    REG8_SET(REG_RX_SYS_F061, 0x08U),
    REG8_RMW(REG_RX_SYS_F061, 0x03U, 0x01U),
    REG8_SET(REG_RX_SYS_F060, 0x03U),
    REG8_SET(REG_RX_SYS_F065, 0x08U),
};

/* DWC HDMI RX bring-up fields: clock monitor, mode recovery, timing thresholds, audio, SCDC. */
static const __code struct reg32_op hdmirx_core_init_seq[] = {
    REG32_W(RX_CLKMON_CFG,     (0x11UL << 20) | (2UL << 16) | (0xFFFUL << 4)),
    REG32_W(RX_CLKMON_RANGE,   (0xFFFFUL << 16) | 0x0800UL),
    REG32_W(RX_MODE_CTRL,      (3UL << 28) | (1UL << 20) | (5UL << 16) | (1UL << 5)),
    REG32_W(RX_ERR_PROTECT,    (0x3FUL << 8) | (3UL << 3)),
    REG32_M(RX_TIM_ILACE,      (0xFFUL << 24), (1UL << 28) | (1UL << 24)),
    REG32_W(RX_TIM_HCTRL,      (2UL << 12) | (2UL << 8) | (3UL << 4) | 0x0AUL),
    REG32_W(RX_TIM_VTHRESH,    (2UL << 10) | (2UL << 8) | (2UL << 6) | (1UL << 4) | 2UL),
    REG32_M(RX_PKT_ACR_CTRL,   (7UL << 2), (5UL << 2)),
    REG32_M(RX_AMUTE_CTRL,     (3UL << 5), 0UL),
#if MS_IS_S_SERIES
    REG32_SET(RX_AFIFO_CTRL,   (1UL << 17)),
#if MS_HAS_HDMI_TX
    REG32_CLR(RX_ASAO_CTRL,    (0x3FFUL << 1)),
#endif
#else
    REG32_CLR(RX_ASAO_CTRL,    (0x3FFUL << 1)),
#endif
    REG32_M(RX_DEEPCOLOR_CTRL, (0x0FUL << 2), (2UL << 2)),
    REG32_SET(RX_PKT_ERR_FILT, 0x0FFFUL),
    REG32_SET(RX_SCDC_CFG,     1UL),
    REG32_SET(RX_HDMI20_CFG,   (0x0FUL << 8)),
    REG32_CLR(RX_HDMI20_CFG,   (1UL << 12)),
    REG32_SET(RX_HDMI20_CFG,   (1UL << 14)),
};

#if MS_IS_S_SERIES
static const __code struct reg8_op rx_s_sdram_phy_seq[] = {
    REG8_CLR(REG_UNIT_OFF, 0x01U),
    SDRAM_PHY_INIT_OPS,
    REG8_W(REG_RX_F5C2, 0x20U),
};
#endif

/* SDRAM read-capture delay tap defaults (distinct from Gen3 PHY TMDS EQ). */
static const __code struct reg8_op sdram_tap_def_seq[] = {
    REG8_CLR(REG_RX_F5E0, 0x70U),
    REG8_W(REG_RX_F5C2, 0x20U),
    REG8_CLR(REG_RX_F5C3, 0x0FU),
    REG8_W(REG_RX_F5D6, 0x03U),
    REG8_RMW(REG_RX_F5CF, 0x0FU, 0x02U),
    REG8_CLR(REG_SDRAM_TAP, 0x1FU),
};

static void hdmi_rx_apply_core_init(void) MS_SAMEBANK
{
    const __code struct reg32_op *op = hdmirx_core_init_seq;
    uint8_t n = REG_SEQ_LEN(hdmirx_core_init_seq);

    while (n-- != 0U) {
        xcopy_code((volatile __xdata uint8_t *)&rx_seq_cur,
                   (const __code uint8_t *)op, (uint8_t)sizeof(rx_seq_cur));
        rx_apply_seq_cur();
        op++;
    }
}

static void hdmi_phy_mpll_program(void) MS_SAMEBANK
{
    const __code struct phy_ireg_op *op = phy_preset_seq;
    uint8_t i = REG_SEQ_LEN(phy_preset_seq);

    phy_ireg_update(PHY_REG_OVL_CTRL, 0x0002U, 0x0002U);
    while (i-- != 0U) {
        phy_ireg_write(op->reg, op->val);
        op++;
    }
    phy_ireg_write(PHY_REG_FSM_OVR2, 0x0020U);
    for (i = PHY_REG_EQCTL_CH0; i <= PHY_REG_EQCTL_CH2; i += 0x20U)
        phy_ireg_update(i, 0x0007U, 0x0004U);
}

static void hdmi_rx_sync_data_enable(uint8_t on) MS_SAMEBANK
{
    rx_r32(RX_SYNC_CTRL);
    rx_u32[3] = (rx_u32[3] & (uint8_t)~0x30U) | ((on != 0U) ? 0x10U : 0x20U);
    rx_w32(RX_SYNC_CTRL);
}

static void ceavid_bit1_apply(uint8_t on) MS_SAMEBANK
{
    rx_r32(RX_VID_OUT_CFG);
    if (on != 0U)
        rx_u32[0] |= 0x02U;
    else
        rx_u32[0] &= (uint8_t)~0x02U;
    rx_w32(RX_VID_OUT_CFG);
}

static void rx_read_pkt_block(uint16_t reg, uint8_t n_regs) MS_SAMEBANK
{
    volatile __xdata uint8_t *p = &XBYTE[reg];
    __xdata uint8_t *dst = &rx_hdr_tmp[3];

    while (n_regs-- != 0U) {
        rx_saved_ea = EA;
        EA = 0;
        dst[0] = p[0];
        dst[1] = p[1];
        dst[2] = p[2];
        dst[3] = p[3];
        EA = rx_saved_ea;
        p += 4;
        dst += 4;
    }
}

static uint8_t rx_xcmp_ne(const __xdata uint8_t *a, const __xdata uint8_t *b, uint8_t n) MS_SAMEBANK
{
    while (n-- != 0U) {
        if (*a++ != *b++)
            return 1U;
    }
    return 0U;
}

static uint8_t rx_info_cmp(uint8_t ofs, uint8_t n) MS_SAMEBANK
{
    return rx_xcmp_ne((const __xdata uint8_t *)&tmp_info + ofs,
                      (const __xdata uint8_t *)&rx_info + ofs, n);
}

static uint8_t rx_hdr_tmp_csum(uint8_t sum, uint8_t n) MS_SAMEBANK
{
    const __xdata uint8_t *p = rx_hdr_tmp;

    while (n-- != 0U)
        sum = (uint8_t)(sum + *p++);
    return sum;
}

static uint8_t rx_u20_nonzero(uint16_t addr) MS_SAMEBANK
{
    rx_r32(addr);
    return ((rx_u32[0] | rx_u32[1] | (rx_u32[2] & 0x0FU)) != 0U) ? 1U : 0U;
}

static void tm_write_hdr(__xdata uint8_t *p, uint8_t m1) MS_SAMEBANK
{
    p[0] = (uint8_t)'T';
    p[1] = m1;
    p[2] = 1U;
}

static void errdet_clr(void) MS_SAMEBANK
{
    rx_r32(RX_HDMI20_CFG);
    rx_u32[1] |= 0x80U;
    rx_w32(RX_HDMI20_CFG);
    rx_u32[1] &= (uint8_t)~0x80U;
    rx_w32(RX_HDMI20_CFG);
    delay_units(10U);
}

static uint8_t errdet_wrong_status(void) MS_SAMEBANK
{
    uint8_t err;

    /* DVI links carry no HDMI 2.0 SCDC CED valid flag; skip error check in DVI mode. */
    rx_r32(RX_PKT_STS);
    if ((rx_u32[3] & 0x10U) != 0U)
        return 0U;

    /* Valid-zero (0x8000) is clean; missing valid bit (!0x8000) or non-zero count trips. */
    rx_r32(RX_SCDC_ERR0);
    err = rx_u32[2] | (uint8_t)(rx_u32[3] ^ 0x80U);
    rx_r32(RX_SCDC_ERR1);
    err |= rx_u32[0] | (uint8_t)(rx_u32[1] ^ 0x80U);
    err |= rx_u32[2] | (uint8_t)(rx_u32[3] ^ 0x80U);
    if (err != 0U) {
        errdet_clr();
        return 1U;
    }
    return 0U;
}

static void phy_eq_preset_apply(uint8_t sel) MS_SAMEBANK
{
    if (sel == 1U) {
        phy_eq_write_sel(1U);
        phy_eq_write_sel(0U);
        delay_units(100U);
    }
    phy_eq_write_sel(sel);
    delay_units(50U);
    errdet_clr();
}

static void rx_phy_ctrl(uint8_t val) MS_SAMEBANK
{
    rx_w32_u16(RX_PHY_CTRL, val);
}

/* PHY escalation: reprogram PHY Gen3 MPLL and EQCTRL1 after repeated EQ steps. */
static void rx_phy_reinit(void) MS_SAMEBANK
{
    rx_phy_ctrl((uint8_t)PHYG3_CTRL_REPROGRAM);
    spin2(1U);
    rx_phy_ctrl((uint8_t)PHYG3_CTRL_NORMAL);
    hdmi_phy_mpll_program();
    rx_phy_cd = 0U;
}

static void rx_phy_finish_norm(void) MS_SAMEBANK
{
    rx_phy_ctrl((uint8_t)PHYG3_CTRL_NORMAL);
    phy_eq_default();
    rx_w32_u16(RX_PHY_EQ_SLOT, 0U);
}

static void rx_phy_default(void) MS_SAMEBANK
{
    phy_ireg_update(PHY_REG_SYS_CFG, PHY_SYSCFG_COLOR_DEPTH, 0U);
    rx_phy_cd = 0U;
    rx_phy_ctrl((uint8_t)PHYG3_CTRL_REPROGRAM);
    rx_phy_finish_norm();
}

static void rx_hdr_clear(void) MS_SAMEBANK
{
    rx_hdr_valid = 0U;
    rx_hdr_eotf = 0xFFU;
    rx_hdr_ticks = 0U;
    xzero(rx_hdr_pkt, 26U);
}

static uint8_t rx_vsi_clear(void) MS_SAMEBANK
{
    uint8_t chg = (rx_info.video_format != 0U) ? 0x04U : 0x08U;

    rx_vsi_active = 0U;
    rx_vsi_ticks = 0U;
    rx_dv_flags = 0U;
    xzero(&rx_info.video_format, 3U);
#if MS_HAS_HDMI_TX
    rx_vsi_valid = 0U;
    rx_vsi_len = 0U;
#endif
    return chg;
}

static void rx_reset_state_vars(void) MS_SAMEBANK
{
    locked_tmds = 0U;
    xzero((volatile __xdata uint8_t *)&rx_v, (uint8_t)sizeof(rx_v));
    rx_hdcp_status = 0U;
    rx_state = RX_ST_NO_SIGNAL;
}

/* Exact 98 x 32-bit LE writes (392 B, including 232 B IREG) for Synopsys PHY Gen3 init. */
void hdmirx_init(void)
{
    rx_reset_state_vars();
    av_muted = 1U;
    raw_bypass_mode = cfg_live.raw_bypass_mode;
    last_raw_bypass = raw_bypass_mode;
    rx_phy_cd = 0U;

    xzero((__xdata uint8_t *)&rx_info, (uint8_t)sizeof(rx_info));
    rx_info.audio_channels = 1U;

    /* Step A: RX soft reset + AUPLL + core clock gates + DWC RX core config (17 W32) */
    rx_w32_u16(RX_SW_RST, (uint16_t)HDMI_RX_CTRL_MAIN);
    reg_apply_seq(rx_aupll_sys_seq, REG_SEQ_LEN(rx_aupll_sys_seq));
    hdmi_rx_apply_core_init();

    /* Step B: PHY Gen3 init (81 W32; exact 232 B in 0xE2C0..0xE2DF) */
    *(__xdata uint16_t *)&rx_u32[0] = (uint16_t)((MS_CPU_MHZ * 11U) / 10U);
    *(__xdata uint16_t *)&rx_u32[2] = (uint16_t)MS_CPU_MHZ;
    rx_w32(RX_PHY_I2C_TIMING);
    rx_phy_ctrl((uint8_t)PHYG3_CTRL_REPROGRAM);
    spin2(1U);
    hdmi_phy_mpll_program();
    rx_phy_finish_norm();
    hdmi_rx_sync_data_enable(0U);
#if MS_IS_S_SERIES
    rx_w32_u16(RX_SW_RST, (uint16_t)HDMI_RX_CTRL_AUD);
#endif

    {
        __xdata uint8_t *tm = (__xdata uint8_t *)XRAM_TELEMETRY_BASE;
        __xdata uint8_t *t2 = (__xdata uint8_t *)XRAM_TELEMETRY_EXT_BASE;
        xzero(&tm[3U], (uint8_t)(XRAM_TELEMETRY_LEN + XRAM_TELEMETRY_EXT_LEN - 3U));
        tm_write_hdr(tm, (uint8_t)'M');
        tm[0x18U] = 0xFFU;
        tm_write_hdr(t2, (uint8_t)'2');
        tm_seq = 0U;
        xzero((volatile __xdata uint8_t *)tm_cnt, (uint8_t)sizeof(tm_cnt));
    }
    rx_hdr_clear();
    (void)rx_vsi_clear();
#if MS_TX_CTRL_CAPABLE && MS_IS_S_SERIES
    p21_armed = P2_1 ? 1U : 0U;
    p21_low_cnt = 0U;
    p21_latched = 0U;
#endif
}

static void sdram_tap_reset_pulse(void) MS_SAMEBANK
{
    XBYTE[REG_RX_F5CF] |= 0x80U;
    delay_units(1U);
    XBYTE[REG_RX_F5CF] &= (uint8_t)~0x80U;
}

static void sdram_tap_defaults(void) MS_SAMEBANK
{
    reg_apply_seq(sdram_tap_def_seq, REG_SEQ_LEN(sdram_tap_def_seq));
    sdram_tap_reset_pulse();
}

/* Sweep 32 SDRAM read-capture delay taps (0xF5C1[4:0]) via 0xF5C0[0] self-test. */
static uint8_t sdram_tap_train(void) MS_SAMEBANK
{
    uint8_t tap;
    uint8_t best_start = 0U;
    uint8_t head_run = 0U;
    uint8_t best_run = 0U;
    uint8_t run_start = 0U;
    uint8_t run_len = 0U;

    for (tap = 0U; tap < SDRAM_TAP_COUNT; tap++) {
        XBYTE[REG_SDRAM_TAP] = (XBYTE[REG_SDRAM_TAP] & (uint8_t)~0x1FU) | tap;
        sdram_tap_reset_pulse();
        XBYTE[REG_SDRAM_TAP_TEST] |= 0x01U;
        delay_units(RX_READY_WAIT);
        if ((XBYTE[REG_SDRAM_TAP_TEST] & 0x01U) != 0U) {
            if (run_start == 0U)
                head_run++;
            run_len++;
        } else {
            if (run_len > best_run) {
                best_start = run_start;
                best_run = run_len;
            }
            run_start = (uint8_t)(tap + 1U);
            run_len = 0U;
        }
    }

    if (run_len != 0U) {
        if (run_start != 0U)
            run_len = (uint8_t)(run_len + head_run);
        if (run_len > best_run) {
            best_start = run_start;
            best_run = run_len;
        }
    }

    if (best_run == 0U) {
        sdram_tap_defaults();
        return 0U;
    }

    XBYTE[REG_SDRAM_TAP] = (XBYTE[REG_SDRAM_TAP] & (uint8_t)~0x1FU)
                         | (uint8_t)((best_start + (best_run >> 1)) & (SDRAM_TAP_COUNT - 1U));
    sdram_tap_reset_pulse();
#if MS_IS_S_SERIES
    XBYTE[REG_SDRAM_TAP_TEST] |= 0x01U;
    delay_units(RX_READY_WAIT);
#endif
    return 1U;
}

uint8_t source_scan(void)
{
#if MS_IS_S_SERIES
    /* S-series SDRAM/DDR PHY init runs here on each source scan. */
    reg_apply_seq(rx_s_sdram_phy_seq, REG_SEQ_LEN(rx_s_sdram_phy_seq));
    f5ed_f5cf_enable(1U);
#endif
    if (sdram_tap_train() != 0U)
        return 1U;

    sdram_tap_defaults();
    XBYTE[REG_SDRAM_TAP_TEST] |= 0x01U;
    delay_units(RX_READY_WAIT);
    return (XBYTE[REG_SDRAM_TAP_TEST] & 0x01U) ? 1U : 0U;
}

static uint16_t hdmi_rx_get_tmds_clk(void) MS_SAMEBANK
{
    rx_r32(RX_CLKMON_VAL);
    if ((rx_u32[2] & 0x02U) == 0U)
        return 0U;
    return (uint16_t)(((uint32_t)rx_u32_16(0U) * 2400UL) / 4095UL);
}

static uint32_t mdt_get_hfreq(void) MS_SAMEBANK
{
    uint16_t n = rx_read_hi16(RX_TIM_HPER);

    return (n != 0U) ? (TIM_HT_CLK_HZ / (uint32_t)n) : 0UL;
}

/* Measure active input timing into static tmp_timing to keep DSEG slocs near zero. */
static uint8_t rx_measure_timing(void) MS_SAMEBANK
{
    uint16_t hblk;
    uint16_t hfp;

    rx_r32(RX_TIM_STS);
    if ((rx_u32[0] & 0x07U) != 0x07U || (rx_u32[1] & 0x11U) != 0x11U)
        return 0U;

    tmp_timing.polarity = ((rx_u32[0] & 0x08U) == 0U) ? 1U : 0U;
    rx_r32(RX_LINK_STS);
    tmp_timing.polarity |= (uint8_t)((rx_u32[1] << 1) & 0x06U);

    tmp_timing.vtotal  = rx_read_lo16(RX_TIM_VTOT);
    tmp_timing.vactive = rx_read_lo16(RX_TIM_VACT);
    tmp_timing.pixclk  = hdmi_rx_get_tmds_clk();

    rx_r32(RX_TIM_HACT_BLK);
    tmp_timing.hactive = rx_u32_16(0U);
    hblk               = rx_u32_16(2U);

    rx_r32(RX_TIM_HFP_SYNC);
    hfp                   = rx_u32_16(0U);
    tmp_timing.hsyncwidth = rx_u32_16(2U);

    if ((uint16_t)(tmp_timing.hactive - TIM_MIN_DIM) > (uint16_t)(TIM_MAX_HACT - TIM_MIN_DIM))
        return 0U;
    if (hblk < hfp || hblk > (uint16_t)(TIM_MAX_HTOT - tmp_timing.hactive))
        return 0U;
    tmp_timing.htotal  = (uint16_t)(tmp_timing.hactive + hblk);
    tmp_timing.hoffset = (uint16_t)(hblk - hfp);

    if (tmp_timing.vtotal < TIM_MIN_DIM || tmp_timing.vactive < TIM_MIN_DIM
        || tmp_timing.vtotal < tmp_timing.vactive)
        return 0U;

    if ((tmp_timing.polarity & 1U) == 0U) {
        if (tmp_timing.vactive > TIM_MAX_ILACE_VACT
            || tmp_timing.vtotal > TIM_MAX_ILACE_VTOT)
            return 0U;
        /* Convert per-field line count to full-frame total (CTA-861 VIC 39 1080i50 is 2x625). */
        tmp_timing.vtotal = (tmp_timing.vtotal == CTA_1080I50_FIELD_LINES)
                          ? (uint16_t)(CTA_1080I50_FIELD_LINES * 2U)
                          : (uint16_t)(((tmp_timing.vtotal & (uint16_t)~1U) << 1) | 1U);
    } else if (tmp_timing.vactive > TIM_MAX_VACT || tmp_timing.vtotal > TIM_MAX_VTOT) {
        return 0U;
    }

    /* Cap hfreq before * 100UL so 32-bit multiplication can never overflow. */
    {
        uint32_t vf = mdt_get_hfreq();
        if (vf == 0UL || vf > TIM_MAX_HFREQ_HZ)
            return 0U;
        vf = (vf * 100UL) / (uint32_t)tmp_timing.vtotal;
        if ((tmp_timing.polarity & 1U) == 0U) {
            vf <<= 1;
            tmp_timing.vactive <<= 1;
        }
        if ((vf - (uint32_t)VFREQ_MIN_X100)
            > (uint32_t)(VFREQ_MAX_X100 - VFREQ_MIN_X100))
            return 0U;
        tmp_timing.vfreq = (uint16_t)vf;
    }

    tmp_timing.vsyncwidth = rx_read_hi16(RX_TIM_VSYNC);
    tmp_timing.voffset    = (uint16_t)(rx_read_lo16(RX_TIM_VBACK) + tmp_timing.vsyncwidth);
    return 1U;
}

/* HDMI YCbCr 4:2:2 always uses 1x TMDS clock (color_depth = 0) even if GCP carries CD. */
static uint8_t hdmi_rx_read_color_depth(uint8_t cs) MS_SAMEBANK
{
    uint8_t dcm;

    if (cs == 0xFFU) {
        rx_r32(RX_PKT_STS);
        if ((rx_u32[3] & 0x10U) == 0U) {
            rx_r32(RX_PKT_AVI_DATA);
            cs = (uint8_t)((rx_u32[0] >> 5) & 0x03U);
        } else {
            cs = HDMI_RGB;
        }
    }
    if (cs == HDMI_YCBCR422)
        return 0U;
    rx_r32(RX_LINK_STS);
    dcm = (uint8_t)((rx_u32[3] >> 4) - 4U);
    if (dcm > 3U)
        return 0U;
    rx_r32(RX_PKT_GCP);
    if ((rx_u32[0] & 0xF0U) == 0U)
        return 0U;
    return dcm;
}

/* Reads InfoFrame and link status into static tmp_info, one 32-bit reg at a time. */
static void hdmi_rx_read_tmp_config(void) MS_SAMEBANK
{
    uint8_t c;
    uint8_t itc;

    rx_r32(RX_PKT_STS);
    tmp_info.hdmi_flag = (rx_u32[3] & 0x10U) ? 0U : 1U;
    tmp_info.video_clk = hdmi_rx_get_tmds_clk();

    rx_r32(RX_PKT_AVI_DATA);
    tmp_info.vic          = rx_u32[3] & 0x7FU;
    tmp_info.scan_info    = rx_u32[0] & 0x03U;
    tmp_info.aspect_ratio = (uint8_t)((rx_u32[1] >> 4) & 0x03U);
    /* Ignore stale AVI Y bits when receiver is in DVI mode. */
    tmp_info.color_space  = tmp_info.hdmi_flag ? (uint8_t)((rx_u32[0] >> 5) & 0x03U) : HDMI_RGB;
    c = (uint8_t)((rx_u32[1] >> 6) & 0x03U);
    tmp_info.colorimetry  = (c == 3U) ? (uint8_t)(((rx_u32[2] >> 4) & 0x07U) + 3U) : c;
    tmp_info.avi_q_yq     = (uint8_t)((rx_u32[2] >> 2) & 0x03U);
    itc                   = (rx_u32[2] & 0x80U) ? 1U : 0U;

    rx_r32(RX_PKT_AVI_HDR);
    tmp_info.clk_rpt        = rx_u32[3] & 0x0FU;
    tmp_info.avi_q_yq      |= (uint8_t)((rx_u32[3] >> 2) & 0x30U);
    tmp_info.avi_it_content = (itc != 0U) ? (uint8_t)(((rx_u32[3] >> 4) & 0x03U) + 1U) : 0U;

    tmp_info.color_depth = hdmi_rx_read_color_depth(tmp_info.color_space);

    xcopy(&tmp_info.video_format, &rx_info.video_format, 3U);

    rx_r32(RX_PKT_AIF0);
    tmp_info.audio_channels = rx_u32[0] & 0x07U;
    if (tmp_info.audio_channels == 0U)
        tmp_info.audio_channels = 1U;
    tmp_info.audio_ca = rx_u32[3];
}

/* Returns bitmask: 0x01=vsi_evt, 0x04=vid_chg, 0x08=vsi_pkt_chg. */
static uint8_t rx_read_vsi_infoframe(void) MS_SAMEBANK
{
    uint8_t vlen;
    uint8_t sum;
    uint8_t res = 0x01U;

    if (rx_info.hdmi_flag == 0U)
        return 0U;

    rx_r32(RX_PKT_VSI_ST1);
    vlen = rx_u32[0] & 0x1FU;
    if ((uint8_t)(vlen - 3U) > 24U)
        return 0U;

    rx_r32(RX_PKT_VSI_ST0);
    if ((rx_u32[0] | rx_u32[1] | rx_u32[2]) == 0U)
        return 0U;
    sum = (uint8_t)(0x82U + vlen + rx_u32[3]);
    xcopy(rx_hdr_tmp, rx_u32, 3U);
    rx_read_pkt_block(RX_PKT_VSI0, (uint8_t)(vlen >> 2));
    if (rx_hdr_tmp_csum(sum, vlen) != 0U)
        return 0U;

    rx_vsi_active = 1U;
    rx_vsi_ticks = 0U;
    rx_dv_flags = 0U;
    xzero(rx_u32, 3U);

    if (rx_hdr_tmp[2] == 0x00U) {
        uint8_t pb4 = rx_hdr_tmp[3];
        if (rx_hdr_tmp[0] == 0x46U && rx_hdr_tmp[1] == 0xD0U && vlen >= 4U) {
            if ((pb4 & 0x02U) != 0U)
                rx_dv_flags = (pb4 & 0x01U) ? 0x30U : 0x10U;
        } else if (rx_hdr_tmp[0] == 0x03U && rx_hdr_tmp[1] == 0x0CU && vlen >= 5U) {
            uint8_t vfmt = (uint8_t)(pb4 >> 5);
            if (vfmt == 1U) {
                rx_u32[0] = 1U;
                rx_u32[1] = rx_hdr_tmp[4];
            } else if (vfmt == 2U) {
                rx_u32[0] = 2U;
                if (vlen >= 6U)
                    rx_u32[2] = (uint8_t)(rx_hdr_tmp[5] >> 4);
            }
        }
    }
    if (rx_xcmp_ne(&rx_info.video_format, rx_u32, 3U) != 0U) {
        xcopy(&rx_info.video_format, rx_u32, 3U);
        res |= 0x04U;
    }

#if MS_HAS_HDMI_TX
    if (rx_vsi_len != vlen || rx_xcmp_ne(rx_vsi_pkt, rx_hdr_tmp, vlen) != 0U) {
        xcopy(rx_vsi_pkt, rx_hdr_tmp, vlen);
        rx_vsi_len = vlen;
        rx_vsi_valid = 1U;
        res |= 0x08U;
    }
#endif
    return res;
}

static void rx_read_drm_infoframe(void) MS_SAMEBANK
{
    uint8_t sum;

    rx_r32(RX_PKT_DRM_HDR);
    if (rx_u32[0] != 0x01U || rx_u32[1] != 0x1AU)
        return;

    rx_r32(RX_PKT_DRM0);
    sum = (uint8_t)(0x87U + 0x01U + 0x1AU + rx_u32[0]);
    xcopy(rx_hdr_tmp, &rx_u32[1], 3U);
    rx_read_pkt_block(RX_PKT_DRM1, 5U);
    rx_r32(RX_PKT_DRM6);
    xcopy(&rx_hdr_tmp[23], rx_u32, 3U);

    if (rx_hdr_tmp_csum(sum, 26U) != 0U)
        return;

#if MS_HAS_HDMI_TX
    {
        uint8_t drm_chg = (rx_hdr_valid == 0U || rx_xcmp_ne(rx_hdr_pkt, rx_hdr_tmp, 26U) != 0U)
                        ? 1U : 0U;
#endif
        xcopy(rx_hdr_pkt, rx_hdr_tmp, 26U);
        rx_hdr_eotf = rx_hdr_pkt[0] & 0x07U;
        rx_hdr_valid = 1U;
        rx_hdr_ticks = 0U;
#if MS_HAS_HDMI_TX
        if (drm_chg != 0U)
            hdmi_tx_sync_drm();
    }
#endif
}

static void copy_tmp_to_rx_info(void) MS_SAMEBANK
{
    xcopy((__xdata uint8_t *)&rx_info, (const __xdata uint8_t *)&tmp_info,
             (uint8_t)sizeof(rx_info));
}

static void copy_tmp_to_meas_timing(void) MS_SAMEBANK
{
    xcopy((__xdata uint8_t *)&meas_timing, (const __xdata uint8_t *)&tmp_timing,
             (uint8_t)sizeof(meas_timing));
}

static uint8_t tmp_timing_differs_meas(void) MS_SAMEBANK
{
    const __xdata uint8_t *m = (const __xdata uint8_t *)&meas_timing;
    const __xdata uint8_t *t = (const __xdata uint8_t *)&tmp_timing;

    if (rx_xcmp_ne(m, t, (uint8_t)offsetof(struct video_timing, pixclk)) != 0U)
        return 1U;
    return rx_xcmp_ne(m + offsetof(struct video_timing, hoffset),
                      t + offsetof(struct video_timing, hoffset),
                      (uint8_t)(sizeof(struct video_timing)
                                - offsetof(struct video_timing, hoffset)));
}

static void hdmi_rx_pixel_clk_config(uint8_t color_depth) MS_SAMEBANK
{
    uint16_t cur = phy_ireg_read(PHY_REG_SYS_CFG);

    if (((cur & PHY_SYSCFG_COLOR_DEPTH) >> PHY_SYSCFG_CD_SHIFT) != color_depth) {
        rx_phy_ctrl((uint8_t)PHYG3_CTRL_REPROGRAM);
        spin2(1U);
        phy_ireg_write(PHY_REG_SYS_CFG,
                       (uint16_t)((cur & (uint16_t)~PHY_SYSCFG_COLOR_DEPTH)
                                  | (((uint16_t)color_depth << PHY_SYSCFG_CD_SHIFT)
                                     & PHY_SYSCFG_COLOR_DEPTH)));
        rx_phy_ctrl((uint8_t)PHYG3_CTRL_NORMAL);
    }
    rx_phy_cd = color_depth;
}

static void rx_program_mute_color(uint8_t cs) MS_SAMEBANK
{
    rx_w32_u16(RX_MUTE_CH01, (cs == HDMI_YCBCR444 || cs == HDMI_YUV420) ? MUTE_CHROMA_NEUTRAL : 0U);
    rx_w32_u16(RX_MUTE_CH2,  (cs == HDMI_YCBCR444 || cs == HDMI_YCBCR422) ? MUTE_CHROMA_NEUTRAL : 0U);
}

static void hdmirx_video_config(void) MS_SAMEBANK
{
    hdmi_rx_pixel_clk_config(rx_info.color_depth);
    rx_program_mute_color(rx_info.color_space);
    rx_r32(RX_VID_OUT_CFG);
    rx_u32[3] |= 0x80U;
    rx_w32(RX_VID_OUT_CFG);
    delay_units(100U);
    rx_u32[3] &= (uint8_t)~0x80U;
    rx_w32(RX_VID_OUT_CFG);
}

static uint8_t phy_mode_step(void) MS_SAMEBANK
{
    uint8_t cur;
    uint8_t next;

    if (errdet_wrong_status() == 0U)
        return 0U;

    cur = (uint8_t)(rx_read_lo16(RX_PHY_EQ_SLOT) & 0x0FU);
    next = (cur >= 2U) ? 0U : (uint8_t)(cur + 1U);
    phy_eq_preset_apply(next);
    rx_w32_u16(RX_PHY_EQ_SLOT, next);
    return 1U;
}

#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC && MS_UAC_OUT
static void rx_notify_uac_out_route(void) MS_SAMEBANK
{
    if (alt_aud_out != 0U && mixer_state.monitor_user_set == 0U) {
        EA = 0;
        mixer_dirty |= MIXER_DIRTY_ROUTE;
        if (host_aud_out_mute != 0U)
            mixer_dirty |= MIXER_DIRTY_HP;
        EA = 1;
    }
}
#endif

#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC
static void rx_aud_hp_dirty(void) MS_SAMEBANK
{
    EA = 0;
    mixer_dirty |= MIXER_DIRTY_HP;
    EA = 1;
}
#endif

static void rx_aud_non_pcm_poll(void) MS_SAMEBANK
{
    uint8_t non_pcm;

    rx_r32(RX_PKT_AUD_STS);
    non_pcm = ((rx_u32[0] & 0x38U) != 0U) ? 1U : 0U;
    rx_r32(RX_PKT_AIF0);
    if ((rx_u32[0] & 0xF0U) > 0x10U)
        non_pcm = 1U;
    if (non_pcm != aud_non_pcm) {
        aud_non_pcm = non_pcm;
        audio_mute_update();
#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC
        rx_aud_hp_dirty();
#endif
    }
}

static void rx_set_av_mute(uint8_t mute) MS_SAMEBANK
{
    uint8_t prev = av_muted;

    av_muted = mute;
    if (mute != 0U)
        unmute_ticks = 0U;
#if MS_HAS_HDMI_TX
    if (mute != prev)
        hdmi_tx_sync_avmute();
#endif
    video_mute_set(mute);
    audio_mute_update();
}

static void rx_drop_lock(void) MS_SAMEBANK
{
    if (rx_state == RX_ST_LOCKED)
        tm_lock_loss_cnt++;
    signal_present = 0U;
    if (aud_non_pcm != 0U) {
        aud_non_pcm = 0U;
#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC
        rx_aud_hp_dirty();
#endif
    }
    rx_hdcp_aksv = 0U;
    rx_hdr_clear();
    (void)rx_vsi_clear();
    rx_set_av_mute(1U);
#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC && MS_UAC_OUT
    rx_notify_uac_out_route();
#endif
    audio_watchdog_reset();
#if MS_HAS_HDMI_TX
    hdmi_tx_stop();
#endif
    mdt_clean_ticks = 0U;
    md_recheck_ticks = 0U;
    unmute_ticks = 0U;
    afifo_wedge_ticks = 0U;
    afifo_recov_cd = 0U;
}

static const __code struct reg8_op nosig_in_seq[] = {
#if MS_IS_S_SERIES
    REG8_W(REG_S_IN_FMT, 0x10U),
    REG8_W(REG_S_IN_WIN, 0x08U),
    REG8_W(REG_S_IN_CSC, 0x08U),
    REG8_W(REG_S_IN_OUT, 0x00U),
    REG8_CLR(REG_CAPTURE_CTL, 0x70U),
    REG8_CLR(REG_SYS_F008, 0x04U),
    REG8_CLR(REG_PIXCLK_DIV, 0x04U),
#else
    REG8_RMW(REG_IN_FORMAT_A, 0x23U, 0x10U),
    REG8_CLR(REG_IN_WIN_CTRL, 0x80U),
    REG8_CLR(REG_IN_COLOUR_CTRL, 0x22U),
    REG8_W(REG_IN_FORMAT_B, 0xA4U),
    REG8_CLR(REG_IN_PIXEL_REP, 0xF0U),
    REG8_CLR(REG_CAPTURE_CTL, 0x70U),
#endif
};

static void rx_commit_stage(uint8_t frc_mode) MS_SAMEBANK
{
    if (video_running != 0U) {
        frame_rate_apply();
        return;
    }
    scaler_window_apply();
#if !MS_IS_S_SERIES
    (void)frc_mode;
    out_timing_apply(&out_timing);
#else
    if (frc_mode != 0U)
        frame_rate_mode(in_vfreq_x100, out_timing.vfreq);
#endif
    vehc_range_apply();
}

static void rx_enter_nosig(void) MS_SAMEBANK
{
    if (rx_state != RX_ST_NO_SIGNAL)
        tm_sig_loss_cnt++;
    in_predec_4k = 0U;
    rx_drop_lock();

#if !MS_IS_S_SERIES
    if (UVC_WANT_STREAM() != 0U)
        (void)video_capture_pause();
#endif

    /* Reset input staging registers to non-UHD RGB progressive colorbar defaults. */
    reg_apply_seq(nosig_in_seq, REG_SEQ_LEN(nosig_in_seq));
#if MS_IS_S_SERIES
    pll_s_enable(5U, 0U);
#endif

    hdmi_rx_sync_data_enable(0U);
    ceavid_bit1_apply(0U);
    if (locked_tmds >= TMDS_CLK_MIN) {
        rx_w32_u16(RX_SW_RST, (uint16_t)HDMI_RX_CTRL_HDMI);
        rx_phy_default();
    }

    video_reset_in_timing_1080p();
    in_vfreq_x100 = 6000U;
    rx_commit_stage(0U);

    rx_reset_state_vars();
}

static void rx_apply_video_stage(void) MS_SAMEBANK
{
#if !MS_IS_S_SERIES
    (void)video_capture_pause();
#endif

    hdmirx_video_config();
    input_colour_format_apply(&rx_info, &meas_timing);
    in_vfreq_x100 = (in_timing.vfreq >= VFREQ_MIN_X100) ? in_timing.vfreq : VFREQ_MIN_X100;
    rx_commit_stage(1U);
}

static void rx_enter_clk_settle(uint16_t live_tmds) MS_SAMEBANK
{
    tmds_sample0 = live_tmds;
    settle_ticks = 0U;
    rx_state = RX_ST_CLK_SETTLE;
}

static void rx_clr_tmds_chg(void) MS_SAMEBANK
{
    rx_w32_u16(RX_IRQ_LINK_CLR, (uint16_t)RX_IRQ_LINK_TMDS_CHG);
}

static uint8_t rx_check_and_clr_tim_chg(void) MS_SAMEBANK
{
    rx_r32(RX_IRQ_TIM_STS);
    rx_u32[0] &= 0x45U;
    rx_u32[1] &= 0x20U;
    rx_u32[2] = 0U;
    rx_u32[3] = 0U;
    if ((rx_u32[0] | rx_u32[1]) != 0U) {
        rx_w32(RX_IRQ_TIM_CLR);
        return 1U;
    }
    return 0U;
}

static void rx_afifo_reset_pulse(void) MS_SAMEBANK
{
    hdmi_rx_audio_fifo_reset(1U);
    delay_units(100U);
    hdmi_rx_audio_fifo_reset(0U);
}

static void rx_drop_to_debounce(void) MS_SAMEBANK
{
    rx_drop_lock();
    rx_state = RX_ST_MDT_DEBOUNCE;
}

static void rx_commit_lock(void) MS_SAMEBANK
{
    uint8_t rcv = 0U;
#if MS_HAS_OVERLAY
    uint8_t was_overlay = overlay_active();
#endif

    rx_r32(RX_IRQ_PKT_STS);
    if ((rx_u32[2] & 0x04U) != 0U)
        rcv |= 0x01U;
    if ((rx_u32[1] & 0x80U) != 0U || (rx_u32[3] & 0x08U) != 0U)
        rcv |= 0x02U;
    if ((rx_u32[3] & 0xC0U) != 0U)
        rcv |= 0x04U;
    if ((rx_u32[0] | rx_u32[1] | rx_u32[2] | rx_u32[3]) != 0U)
        rx_w32(RX_IRQ_PKT_CLR);

    hdmi_rx_read_tmp_config();
    copy_tmp_to_rx_info();
    rx_hdr_clear();
    if ((rcv & 0x04U) != 0U)
        rx_read_drm_infoframe();
    (void)rx_vsi_clear();
    if (rx_info.hdmi_flag != 0U && (rcv & 0x02U) != 0U)
        (void)rx_read_vsi_infoframe();
    if ((rcv & 0x01U) == 0U) {
        rx_info.vic = 0U;
        xzero(&rx_info.clk_rpt, 8U);
        rx_info.color_depth = hdmi_rx_read_color_depth(HDMI_RGB);
    }

    last_raw_bypass = raw_bypass_mode;
    signal_present = 1U;
    tm_lock_acq_cnt++;
    rx_set_av_mute(1U);
    overlay_on_signal_lock(rx_hdcp_status);
    rx_aud_non_pcm_poll();
    audio_mute_update();
#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC && MS_UAC_OUT
    rx_notify_uac_out_route();
#endif
    rx_apply_video_stage();
#if MS_HAS_OVERLAY
    if (was_overlay != 0U && overlay_active() == 0U && video_running != 0U)
        frame_rate_apply();
#endif
    audio_watchdog_reset();
    (void)hdmi_rx_audio_config(locked_tmds, 1U);
}

static void rx_step_bringup(void) MS_SAMEBANK
{
    uint8_t preset;
    uint8_t best_preset = 0U;

    hdmi_rx_sync_data_enable(0U);
    ceavid_bit1_apply(0U);
    phy_eqctrl1_write((locked_tmds > TMDS_HIGH_THRESH) ? 1U : 0U);
    phy_eq_default();

    for (preset = 0U; preset < 3U; preset++) {
        phy_eq_preset_apply(preset);
        rx_r32(RX_IRQ_LINK_STS);
        if ((rx_u32[0] & 0x40U) != 0U) {
            rx_clr_tmds_chg();
            phy_eq_default();
            rx_enter_clk_settle(hdmi_rx_get_tmds_clk());
            return;
        }
        if (errdet_wrong_status() == 0U) {
            best_preset = preset;
            break;
        }
    }
    if (preset == 3U)
        phy_eq_default();

    rx_w32_u16(RX_PHY_EQ_SLOT, best_preset);
    hdmi_rx_sync_data_enable(1U);
    rx_w32_u16(RX_IRQ_TIM_CLR, (uint16_t)RX_IRQ_TIM_VALID_CLR);
    mdt_clean_ticks = 0U;
    phy_step_count = 0U;
    rx_state = RX_ST_MDT_DEBOUNCE;
}

static void rx_afifo_wedge_poll(void) MS_SAMEBANK
{
    uint8_t cur_mode;

    if (afifo_recov_cd != 0U) {
        afifo_recov_cd--;
        goto reset_wedge;
    }
    if (signal_present == 0U)
        goto reset_wedge;
    rx_r32(RX_AFIFO_STS);
    if ((rx_u32[0] & (uint8_t)RX_AFIFO_STS_MASK) != (uint8_t)RX_AFIFO_STS_WEDGED)
        goto reset_wedge;
    if (rx_info.hdmi_flag == 0U
        || rx_u20_nonzero(RX_PKT_ACR_CTS) == 0U
        || rx_u20_nonzero(RX_PKT_ACR_N) == 0U)
        goto reset_wedge;
    afifo_wedge_ticks++;
    if (afifo_wedge_ticks < AFIFO_WEDGE_TICKS)
        return;

    /* Non-disruptive PHY CDR recovery (0x08/0x31/0x51/0x71) + audio FIFO reset. */
    afifo_wedge_ticks = 0U;
    afifo_recov_cd = AFIFO_RECOV_COOLDOWN;
    phy_ireg_write(PHY_REG_FSM_OVR2, 0x0020U);
    cur_mode = (uint8_t)(rx_read_lo16(RX_PHY_EQ_SLOT) & 0x03U);
    phy_eq_write_sel(cur_mode);
    rx_w32_u16(RX_IRQ_AFIFO_CLR, (uint16_t)RX_IRQ_AFIFO_ERR_MASK);
    rx_afifo_reset_pulse();
    return;

reset_wedge:
    afifo_wedge_ticks = 0U;
}

#if MS_IS_S_SERIES
/* A 2ch <-> multichannel switch at an unchanged sample rate leaves ACR locked, so nothing else
 * realigns the RX FIFO and the 6ch UAC packer to the new sample packet layout. Restart both
 * twice, as audio packets may change layout slightly before or after the Audio InfoFrame. */
#define AUD_RESYNC_TICKS        20U
#define AUD_RESYNC_EARLY_TICK   15U

static void rx_aud_resync_poll(void) MS_SAMEBANK
{
    if (aud_resync_ticks == 0U)
        return;
    aud_resync_ticks--;
    if (aud_resync_ticks != 0U && aud_resync_ticks != AUD_RESYNC_EARLY_TICK)
        return;
    XBYTE[REG_AUD_CTRL] &= (uint8_t)~0x01U;
    rx_afifo_reset_pulse();
    aud_cfg_dirty = 1U; /* main loop re-runs audio_s_apply_alt() */
}
#endif

static void rx_step_locked(void) MS_SAMEBANK
{
    /* flags bits: [0]=vsi_evt, [2]=vid_chg, [3]=vsi_pkt_chg,
     *             [4]=aud_chg, [5]=drm_evt, [6]=aud_reconf. */
    uint8_t flags = 0U;
    uint8_t b3 = 0U;

    if (phy_reinit_retries < 3U && phy_mode_step() != 0U && md_recheck_ticks == 0U)
        md_recheck_ticks = 1U;

    if (rx_check_and_clr_tim_chg() != 0U && md_recheck_ticks == 0U)
        goto drop_debounce;

    if (md_recheck_ticks > 0U) {
        md_recheck_ticks++;
        if (md_recheck_ticks >= 7U) {
            md_recheck_ticks = 0U;
            if (rx_measure_timing() == 0U || tmp_timing_differs_meas() != 0U) {
            drop_debounce:
                rx_drop_to_debounce();
                return;
            }
        }
    }

    rx_r32(RX_IRQ_PKT_STS);
    rx_u32[1] &= 0x80U;
    rx_u32[2] &= 0xC0U;
    b3 = rx_u32[3] & 0xCBU;
    if ((rx_u32[1] | rx_u32[2] | b3) != 0U) {
        rx_u32[0] = 0U;
        rx_u32[3] = b3;
        rx_w32(RX_IRQ_PKT_CLR);
        if (rx_u32[1] != 0U)
            b3 |= 0x04U;
        if (rx_u32[2] != 0U
            && hdmi_rx_audio_config(locked_tmds, (rx_u32[2] & 0x80U) ? 1U : 0U) != 0U)
            flags |= 0x40U;
        if ((b3 & 0xC0U) != 0U) {
            rx_read_drm_infoframe();
            flags |= 0x20U;
        }
        if ((b3 & 0x09U) != 0U
            && (flags & 0x20U) == 0U && rx_hdr_valid != 0U && rx_hdr_ticks < 35U)
            rx_hdr_ticks = 35U;
        if ((b3 & 0x03U) != 0U) {
            hdmi_rx_read_tmp_config();
            if (rx_info_cmp(0U, 2U) != 0U
                || rx_info_cmp((uint8_t)offsetof(struct hdmi_info, clk_rpt), 8U) != 0U)
                flags |= 0x04U;
            if (rx_info_cmp((uint8_t)offsetof(struct hdmi_info, audio_channels), 2U) != 0U)
                flags |= 0x10U;
#if MS_IS_S_SERIES
            if ((flags & 0x10U) != 0U)
                aud_resync_ticks = AUD_RESYNC_TICKS;
#endif
            if ((flags & 0x14U) != 0U)
                copy_tmp_to_rx_info();
        }
        if (rx_info.hdmi_flag == 0U) {
            if (rx_vsi_active != 0U)
                flags |= rx_vsi_clear();
        } else if ((b3 & 0x0CU) != 0U) {
            flags |= rx_read_vsi_infoframe();
        }
    }
    if ((flags & 0x20U) == 0U && rx_hdr_valid != 0U) {
        if (++rx_hdr_ticks >= 50U) {
            rx_hdr_clear();
#if MS_HAS_HDMI_TX
            hdmi_tx_sync_drm();
#endif
        }
    }
    if ((flags & 0x01U) == 0U && rx_vsi_active != 0U) {
        if ((b3 & 0x01U) != 0U && rx_vsi_ticks < 35U)
            rx_vsi_ticks = 35U;
        if (++rx_vsi_ticks >= 50U)
            flags |= rx_vsi_clear();
    }
    if ((flags & 0x14U) != 0U) {
        if ((flags & 0x04U) != 0U)
            rx_apply_video_stage();
#if MS_HAS_HDMI_TX
        hdmi_tx_apply();
#endif
    }
#if MS_HAS_HDMI_TX
    else if ((flags & 0x08U) != 0U) {
        hdmi_tx_sync_vsif();
    }
#endif
    rx_dc_tmp = hdmi_rx_read_color_depth(rx_info.color_space);
    if (rx_dc_tmp != rx_info.color_depth) {
        rx_drop_lock();
        phy_reinit_retries = 0U;
        rx_enter_clk_settle(hdmi_rx_get_tmds_clk());
        return;
    }
    if ((flags & 0x40U) == 0U) {
        rx_r32(RX_IRQ_AFIFO_STS);
        if ((rx_u32[0] & (uint8_t)RX_IRQ_AFIFO_ERR_MASK) != 0U) {
            rx_w32_u16(RX_IRQ_AFIFO_CLR, rx_u32[0] & (uint8_t)RX_IRQ_AFIFO_ERR_MASK);
            rx_afifo_reset_pulse();
        }
    }

    audio_watchdog_poll();
    rx_afifo_wedge_poll();
#if MS_IS_S_SERIES
    rx_aud_resync_poll();
#endif
    rx_aud_non_pcm_poll();

    if (raw_bypass_mode != last_raw_bypass)
        hdmi_rx_reapply_raw_bypass();

    rx_r32(RX_PKT_GCP);
    if ((rx_u32[0] & 0x02U) != 0U) {
        rx_set_av_mute(1U);
    } else if (av_muted != 0U) {
        unmute_ticks++;
        if (unmute_ticks >= 5U)
            rx_set_av_mute(0U);
    }
}

void hdmi_rx_reapply_input_colour(void)
{
    if (rx_state == RX_ST_LOCKED)
        input_colour_format_apply(&rx_info, &meas_timing);
}

void hdmi_rx_reapply_raw_bypass(void)
{
#if MS_IS_S_SERIES
    uint8_t cap_active = video_capture_pause();
#endif
    last_raw_bypass = raw_bypass_mode;
    hdmi_rx_reapply_input_colour();
#if MS_IS_S_SERIES
    if (cap_active != 0U)
        video_capture_resume();
    {
        uint8_t was_run = video_running;
        rx_commit_stage(0U);
        if (was_run == 0U)
            uvc_mark_vs_dirty();
    }
#else
    scaler_window_apply();
    out_timing_apply(&out_timing);
    if ((XBYTE[REG_SYS_F004] & 0x01U) != 0U)
        XBYTE[REG_OTG_STROBE] |= 0x01U;
    vehc_range_apply();
#endif
}

/* Poll DWC HDMI RX HDCP encryption (0xE0FC[9], 0xEFE0[25] AKSV) and GCP AVMUTE (0xE380[1]). */
static void rx_hdcp_avmute_poll(void) MS_SAMEBANK
{
    uint8_t st = 0U;

    if (rx_src_det == 0U) {
        rx_hdcp_aksv = 0U;
        rx_hdcp_status = 0U;
        return;
    }
    rx_r32(RX_IRQ_LINK_STS);
    if ((rx_u32[3] & 0x02U) != 0U) {
        rx_clr_link_irq(0x02U);
        rx_hdcp_aksv = 15U;
    }
    rx_r32(RX_HDCP_STS);
    if ((rx_u32[1] & 0x02U) != 0U) {
        st |= RX_HDCP_ENC_BIT;
    } else if (rx_hdcp_aksv != 0U) {
        st |= RX_HDCP_ENC_BIT;
        rx_hdcp_aksv--;
    }
    if (rx_state != RX_ST_NO_SIGNAL) {
        rx_r32(RX_PKT_GCP);
        if ((rx_u32[0] & 0x02U) != 0U)
            st |= RX_GCP_AVMUTE_BIT;
    }
    rx_hdcp_status = st;
}

static void tm_w16_x(uint8_t ofs, const __xdata uint8_t *src) MS_SAMEBANK
{
    volatile __xdata uint8_t *dst = &XBYTE[XRAM_TELEMETRY_BASE + ofs];
    uint8_t lo = src[0];
    uint8_t hi = src[1];

    rx_saved_ea = EA;
    EA = 0;
    dst[0] = lo;
    dst[1] = hi;
    EA = rx_saved_ea;
}

static const __code uint8_t tm_in_ofs[4] = {
    (uint8_t)offsetof(struct video_timing, hactive),
    (uint8_t)offsetof(struct video_timing, vactive),
    (uint8_t)offsetof(struct video_timing, vfreq),
    (uint8_t)offsetof(struct video_timing, pixclk),
};

/* Compact 32-byte LE telemetry mirror (0x1F20..0x1F3A; +0x1B..0x1F owned by ISRs)
 * plus extended 32-byte LE diagnostics block (0x1F40..0x1F5F, magic "T2" v1). */
static void telemetry_mirror_update(void) MS_SAMEBANK
{
    uint8_t flags;
    uint8_t sig = signal_present;
    uint8_t hdr_on = (sig != 0U && rx_hdr_valid != 0U) ? 1U : 0U;
    uint8_t i;

    XBYTE[XRAM_TELEMETRY_BASE + 0x03U] = ++tm_seq;

    flags = (uint8_t)((av_muted ? 0x04U : 0U)
                      | (video_running ? 0x08U : 0U)
                      | (((in_timing.polarity ^ 0x01U) & 0x07U) << 4));

    if (sig != 0U) {
        flags |= (uint8_t)(0x01U
                           | (rx_info.hdmi_flag ? 0x02U : 0U)
                           | (hdr_on ? 0x80U : 0U));
        XBYTE[XRAM_TELEMETRY_BASE + 0x0EU] = (uint8_t)((rx_info.color_space & 0x03U)
                              | ((rx_info.color_depth & 0x03U) << 2)
                              | ((rx_info.clk_rpt & 0x0FU) << 4));
        XBYTE[XRAM_TELEMETRY_BASE + 0x0FU] = rx_info.colorimetry;
        XBYTE[XRAM_TELEMETRY_BASE + 0x10U] = rx_info.vic;
        XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x03U] = (uint8_t)((raw_bypass_mode & 0x03U)
                              | ((rx_info.video_format & 0x03U) << 2)
                              | ((rx_info.structure_3d & 0x0FU) << 4));
        XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x04U] = rx_info.hdmi_vic;
        XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x05U] = (uint8_t)(0x80U
                              | (rx_info.scan_info & 0x03U)
                              | ((rx_info.aspect_ratio & 0x03U) << 2)
                              | ((rx_info.avi_it_content & 0x07U) << 4));
    } else {
        XBYTE[XRAM_TELEMETRY_BASE + 0x0EU] = 0U;
        XBYTE[XRAM_TELEMETRY_BASE + 0x0FU] = 0U;
        XBYTE[XRAM_TELEMETRY_BASE + 0x10U] = 0U;
        XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x03U] = (uint8_t)(raw_bypass_mode & 0x03U);
        XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x04U] = 0U;
        XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x05U] = rx_src_det ? 0x80U : 0U;
    }
    XBYTE[XRAM_TELEMETRY_BASE + 0x04U] = flags;
    XBYTE[XRAM_TELEMETRY_BASE + 0x05U] = rx_state;
    for (i = 0U; i < 4U; i++)
        tm_w16_x((uint8_t)(0x06U + (i << 1)),
                 (const __xdata uint8_t *)&in_timing + tm_in_ofs[i]);
    XBYTE[XRAM_TELEMETRY_BASE + 0x11U] = (uint8_t)(((rx_hdcp_status & 0x03U) << 6)
                                                   | (sig ? (rx_info.avi_q_yq & 0x33U) : 0U));
    xcopy(&XBYTE[XRAM_TELEMETRY_BASE + 0x12U], (const __xdata uint8_t *)&out_timing.hactive, 4U);
    XBYTE[XRAM_TELEMETRY_BASE + 0x16U] = stream_fps;
    XBYTE[XRAM_TELEMETRY_BASE + 0x17U] = cur_format;
    XBYTE[XRAM_TELEMETRY_BASE + 0x18U] = (hdr_on != 0U) ? rx_hdr_eotf : 0xFFU;
#if MS_HAS_HDMI_TX
    XBYTE[XRAM_TELEMETRY_BASE + 0x19U] = (uint8_t)((edid_fsm_state & 0x7FU)
                          | (edid_runtime_override ? 0x80U : 0U));
#else
    XBYTE[XRAM_TELEMETRY_BASE + 0x19U] = edid_runtime_override ? 0x80U : 0U;
#endif
    XBYTE[XRAM_TELEMETRY_BASE + 0x1AU] = iec958_fs_code;

    tm_w16_x(0x26U, (sig != 0U) ? (const __xdata uint8_t *)&locked_tmds
                                : (const __xdata uint8_t *)&rx_live_tmds);
    xcopy(&XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x08U], (const __xdata uint8_t *)tm_cnt, 6U);
    if (hdr_on != 0U)
        xcopy(&XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x0EU], &rx_hdr_pkt[18U], 8U);
    else
        xzero(&XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x0EU], 8U);
    {
        uint8_t b = (uint8_t)((hdr_on ? (rx_hdr_pkt[1] & 0x07U) : 0U)
                              | (sig ? ((rx_info.audio_channels & 0x07U) << 4) : 0U));
        if (sig != 0U && aud_acr_valid != 0U) {
            b |= 0x80U;
            xcopy(&XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x18U], (const __xdata uint8_t *)&aud_acr_n, 3U);
            xcopy(&XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x1BU], (const __xdata uint8_t *)&aud_acr_cts, 3U);
        } else {
            xzero(&XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x18U], 6U);
        }
        XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x16U] = b;
    }
    XBYTE[XRAM_TELEMETRY_EXT_BASE + 0x17U] = (cfg_live.nosig_mode ? 0x01U : 0U)
              | (cfg_live.sharpness ? 0x02U : 0U)
              | (cfg_live.edid_mode ? 0x04U : 0U)
              | (cfg_live.deinterlace ? 0x08U : 0U)
              | 0x80U
              | rx_dv_flags;
    tm_w16_x(0x3EU, (const __xdata uint8_t *)&tm_clk_chg_cnt);
}

void hdmi_rx_poll(void)
{
    uint8_t clk_chg;
    uint16_t diff;

#if MS_HAS_HDMI_TX
    edid_task();
#if MS_TX_CTRL_CAPABLE
    if ((XBYTE[REG_TX_STATUS] & 0x01U) != 0U)
        tx_rt_flags |= TX_RT_HPD;
    else
        tx_rt_flags &= (uint8_t)~TX_RT_HPD;
#endif
#else
    edid_poll_hpd();
#endif

#if MS_TX_CTRL_CAPABLE && MS_IS_S_SERIES
    if ((tx_ctrl.blank_opts & TX_BLANK_OPT_P21_BTN) != 0U) {
        if (P2_1 != 0) {
            p21_armed = 1U;
            p21_low_cnt = 0U;
            p21_latched = 0U;
        } else if (p21_armed != 0U && p21_latched == 0U) {
            p21_low_cnt++;
            if (p21_low_cnt >= 5U) {
                uint8_t next_en;
                p21_latched = 1U;
                EA = 0;
                next_en = (tx_ctrl.tx_blank_en != 0U || tx_ctrl.cap_blank_en != 0U) ? 0U : 1U;
#if MS_HAS_HDMI_TX
                tx_ctrl.tx_blank_en = next_en;
#endif
                tx_ctrl.cap_blank_en = next_en;
                tx_ctrl_dirty |= (TX_DIRTY_BLANK | TX_DIRTY_CAP);
                EA = 1;
            }
        }
    }
#endif

    rx_src_det = (XBYTE[REG_SRC_DETECT] & 0x01U) ? 1U : 0U;
    if (rx_state == RX_ST_NO_SIGNAL && rx_src_det == 0U) {
        rx_hdcp_aksv = 0U;
        rx_hdcp_status = 0U;
        rx_live_tmds = 0U;
        telemetry_mirror_update();
        return;
    }

    rx_live_tmds = hdmi_rx_get_tmds_clk();
    rx_r32(RX_IRQ_LINK_STS);
    clk_chg = (rx_u32[0] & 0x40U) ? 1U : 0U;

    if (rx_src_det == 0U || (rx_state >= RX_ST_PHY_BRINGUP && rx_live_tmds < TMDS_CLK_MIN))
        goto enter_nosig;

    switch (rx_state) {
    case RX_ST_NO_SIGNAL:
        if (clk_chg != 0U)
            goto re_settle;
        if (rx_live_tmds >= TMDS_CLK_MIN)
            goto enter_settle;
        break;

    case RX_ST_CLK_SETTLE:
        if (clk_chg != 0U) {
        re_settle:
            rx_clr_tmds_chg();
            rx_hdcp_aksv = 0U;
        enter_settle:
            phy_reinit_retries = 0U;
            rx_enter_clk_settle(rx_live_tmds);
            break;
        }
        settle_ticks++;
        if (settle_ticks >= 4U) {
            if (rx_live_tmds < TMDS_CLK_MIN)
                goto enter_nosig;
            diff = (rx_live_tmds >= tmds_sample0)
                 ? (uint16_t)(rx_live_tmds - tmds_sample0)
                 : (uint16_t)(tmds_sample0 - rx_live_tmds);
            if (diff > (uint16_t)(rx_live_tmds / 50U)) {
                rx_enter_clk_settle(rx_live_tmds);
                break;
            }
            locked_tmds = rx_live_tmds;
            rx_state = RX_ST_PHY_BRINGUP;
        }
        break;

    case RX_ST_PHY_BRINGUP:
        rx_step_bringup();
        break;

    case RX_ST_MDT_DEBOUNCE:
        if (clk_chg != 0U)
            goto re_settle;
        if (phy_reinit_retries < 3U && phy_mode_step() != 0U) {
            phy_step_count++;
            mdt_clean_ticks = 0U;
            if (phy_step_count >= 2U) {
                rx_phy_reinit();
                phy_step_count = 0U;
                phy_reinit_retries++;
                rx_state = RX_ST_PHY_BRINGUP;
            }
            break;
        }
        if (rx_check_and_clr_tim_chg() != 0U) {
            mdt_clean_ticks = 0U;
            break;
        }
        rx_dc_tmp = hdmi_rx_read_color_depth(0xFFU);
        if (rx_dc_tmp != rx_phy_cd) {
            hdmi_rx_pixel_clk_config(rx_dc_tmp);
            rx_w32_u16(RX_IRQ_TIM_CLR, (uint16_t)RX_IRQ_TIM_VALID_CLR);
            mdt_clean_ticks = 0U;
            break;
        }
        if (rx_measure_timing() != 0U) {
            if (mdt_clean_ticks != 0U && tmp_timing_differs_meas() == 0U)
                mdt_clean_ticks++;
            else
                mdt_clean_ticks = 1U;
            copy_tmp_to_meas_timing();
            if (mdt_clean_ticks >= 5U) {
                rx_commit_lock();
                rx_state = RX_ST_LOCKED;
#if MS_HAS_HDMI_TX
                hdmi_tx_apply();
#endif
            }
        } else {
            mdt_clean_ticks = 0U;
        }
        break;

    case RX_ST_LOCKED:
        if (clk_chg != 0U) {
            tm_clk_chg_cnt++;
            rx_drop_lock();
            goto re_settle;
        }
        rx_step_locked();
        break;

    default:
    enter_nosig:
        rx_enter_nosig();
        break;
    }
    rx_hdcp_avmute_poll();
    telemetry_mirror_update();
}
#endif /* !(MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX) */
