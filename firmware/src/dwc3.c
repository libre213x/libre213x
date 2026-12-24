/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#if !MS_BANKED
#include "reg_ops.h"
#endif
#if MS_IS_S_SERIES && MS_UAC_OUT
#include "reg_audio.h"
#endif
#include "board.h"
#include "dwc3.h"
#include "usb.h"
#include "uvc.h"
#include "uac.h"
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
#include "testgen.h"
#endif

#define DWC3_DCTL_TSTCTRL_MASK          (0x0FUL << 1)
#define DWC3_DCTL_ULSTCHNGREQ_MASK      (0x0FUL << 5)
#define DWC3_DCTL_LPM_ENA_MASK          ((1UL << 9) | (1UL << 10) | (1UL << 11) | (1UL << 12))
#define DWC3_DCTL_KEEP_CONNECT          (1UL << 19)
#define DWC3_DCTL_HIRD_THRES_MASK       (0x1FUL << 24)
#define DWC3_DCTL_CSFTRST               (1UL << 30)
#define DWC3_DCTL_RUN_STOP              (1UL << 31)

#define DWC3_DSTS_DEVCTRLHLT            (1UL << 22)

#define DWC3_GUSB2PHYCFG_SUSPHY         (1UL << 6)
#define DWC3_GUSB2PHYCFG_ENBLSLPM       (1UL << 8)

#define DWC3_DEVTEN_MASK                0x00000C56UL
#define DWC3_DALEPENA_EP0               0x00000003UL

__xdata struct dwc3_state dwc;

void dwc3_dctl_write_safe(uint32_t val) MS_NONBANKED
{
    /* Never leave ULSTCHNGREQ bits [8:5] non-zero on unrelated DCTL writes. */
    dwc3_write32(DWC3_DCTL, val & ~DWC3_DCTL_ULSTCHNGREQ_MASK);
}

void dwc3_dctl_clr(uint32_t clr) MS_NONBANKED
{
    dwc3_dctl_write_safe(dwc3_read32(DWC3_DCTL) & ~clr);
}

static void dwc3_gusb2phycfg_set(uint16_t bits, uint8_t on) MS_NONBANKED
{
    uint32_t reg = dwc3_read32(DWC3_GUSB2PHYCFG0);
    if (on != 0U)
        reg |= (uint32_t)bits;
    else
        reg &= ~(uint32_t)bits;
    dwc3_write32(DWC3_GUSB2PHYCFG0, reg);
}

uint8_t dwc3_send_ep_cmd(uint8_t ep, uint32_t cmd, uint32_t par0, uint32_t par1) MS_NONBANKED
{
    uint16_t base = DWC3_DEP_BASE(ep);
    __xdata struct dwc3_ep *dep = &dwc.eps[ep];
    uint8_t op = (uint8_t)cmd & 0x0FU;
    uint16_t phy_saved = 0U;
    uint32_t reg;
    uint16_t timeout;
    uint8_t status = 1U;

    if (dwc.speed <= USB_SPEED_HIGH) {
        phy_saved = (uint16_t)dwc3_read32(DWC3_GUSB2PHYCFG0)
                  & (uint16_t)(DWC3_GUSB2PHYCFG_SUSPHY | DWC3_GUSB2PHYCFG_ENBLSLPM);
        if (phy_saved != 0U)
            dwc3_gusb2phycfg_set(phy_saved, 0U);
    }

    if (op == (uint8_t)DWC3_DEPCMD_UPDATETRANSFER && dep->type != 1U) {
        dwc3_write32(base + DWC3_DEPCMD,
                     cmd & ~(DWC3_DEPCMD_CMDIOC | DWC3_DEPCMD_CMDACT));
        status = 0U;
    } else {
        dwc3_write32(base + DWC3_DEPCMDPAR0, par0);
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
        if (ep == DWC3_EP_AUDIO_IN && op == (uint8_t)DWC3_DEPCMD_SETEPCONFIG
            && testgen_audio_active != 0U)
            par1 |= 0x00000200UL;
#endif
        dwc3_write32(base + DWC3_DEPCMDPAR1, par1);
        dwc3_write32(base + DWC3_DEPCMDPAR2, 0UL);
        dwc3_write32(base + DWC3_DEPCMD, cmd | DWC3_DEPCMD_CMDACT);

        for (timeout = 5000U; timeout > 0U; timeout--) {
            reg = dwc3_read32(base + DWC3_DEPCMD);
            if ((reg & DWC3_DEPCMD_CMDACT) == 0UL) {
                status = (uint8_t)((reg >> 12) & 0x0FUL);
                break;
            }
        }

        if (status == 0U && op == (uint8_t)DWC3_DEPCMD_STARTTRANSFER) {
            dep->flags |= DWC3_EP_TRANSFER_STARTED;
            dep->resource_index = (uint8_t)((reg >> 16) & 0x7FUL);
        }
    }

    if (phy_saved != 0U && dwc.usb_state == USB_STATE_CONFIGURED && ep > 1U)
        dwc3_gusb2phycfg_set(phy_saved, 1U);

    return status;
}

void dwc3_trb(uint16_t trb, uint16_t buf, uint16_t len, uint16_t ctrl) MS_NONBANKED
{
    uint8_t saved_ea = EA ? 1U : 0U;

    EA = 0;
    REGB_ADDR_L = (uint8_t)trb;
    REGB_ADDR_H = (uint8_t)(trb >> 8);
    REGB_D0 = (uint8_t)buf;
    REGB_D1 = (uint8_t)(buf >> 8);
    REGB_D2 = 0U;
    REGB_D3 = 0U;
    REGB_D0 = 0U;
    REGB_D1 = 0U;
    REGB_D2 = 0U;
    REGB_D3 = 0U;
    REGB_D0 = (uint8_t)len;
    REGB_D1 = (uint8_t)(len >> 8);
    REGB_D2 = 0U;
    REGB_D3 = 0U;
    REGB_D0 = (uint8_t)ctrl;
    REGB_D1 = (uint8_t)(ctrl >> 8);
    REGB_D2 = 0U;
    REGB_D3 = 0U;
    if (saved_ea != 0U)
        EA = 1;
}

void dwc3_link_trb(uint16_t trb, uint16_t target) MS_NONBANKED
{
    dwc3_trb(trb, target, 0U, (uint16_t)DWC3_TRB_CTRL_LINK);
}

static void dwc3_ep_cmd0(uint8_t ep, uint32_t cmd) MS_NONBANKED
{
    (void)dwc3_send_ep_cmd(ep, cmd, 0UL, 0UL);
}

static void dwc3_ep_start_trb(uint8_t ep, uint16_t trb) MS_NONBANKED
{
    (void)dwc3_send_ep_cmd(ep, DWC3_DEPCMD_STARTTRANSFER, 0UL, (uint32_t)trb);
}

static void dwc3_ep_update(uint8_t ep) MS_NONBANKED
{
    dwc3_ep_cmd0(ep, DWC3_DEPCMD_UPDATETRANSFER
                     | DWC3_DEPCMD_PARAM(dwc.eps[ep].resource_index));
}

/* ISR-private >= 100 us settle after EP0 ENDTRANSFER (never share delay_units() with main). */
static void dwc3_delay_100us(void) MS_NONBANKED
{
    uint16_t t = (uint16_t)cpu_mhz << 4;

    do {
        NOP();
        NOP();
        NOP();
        NOP();
    } while (--t != 0U);
}

static void dwc3_ep_end(uint8_t ep, uint8_t ioc) MS_NONBANKED
{
    uint32_t cmd = DWC3_DEPCMD_ENDTRANSFER | DWC3_DEPCMD_HIPRI_FORCERM
                 | DWC3_DEPCMD_PARAM(dwc.eps[ep].resource_index);
    if (ioc != 0U)
        cmd |= DWC3_DEPCMD_CMDIOC;
    dwc3_ep_cmd0(ep, cmd);
}

static void dwc3_dalepena_mask(uint16_t mask, uint8_t on) MS_NONBANKED
{
    uint32_t reg = dwc3_read32(DWC3_DALEPENA);

    if (on != 0U)
        reg |= (uint32_t)mask;
    else
        reg &= ~(uint32_t)mask;
    dwc3_write32(DWC3_DALEPENA, reg);
}

void dwc3_ep0_set_config(uint8_t ep, uint32_t action) MS_NONBANKED
{
    uint32_t par0 = (uint32_t)(uint16_t)(dwc.eps[ep].maxpacket << 3) | action;
    uint32_t par1 = (ep != 0U) ? 0x02000500UL : 0x00000500UL;

    (void)dwc3_send_ep_cmd(ep, DWC3_DEPCMD_SETEPCONFIG, par0, par1);
    dwc.eps[ep].flags |= DWC3_EP_ENABLED;
}

static void dwc3_ep0_start_trans(uint8_t ep) MS_NONBANKED
{
    if (dwc.eps[ep].flags & DWC3_EP_TRANSFER_STARTED)
        return;
    dwc3_ep_start_trb(ep, DMA_EP0_TRB);
}

void dwc3_ep0_out_start(void) MS_NONBANKED
{
    dwc3_trb(DMA_EP0_TRB, DMA_EP0_OUT_BUF, 8U, (uint16_t)DWC3_TRB_CTRL_SETUP);
    dwc3_ep0_start_trans(0U);
}

void dwc3_ep0_stall_and_restart(void) MS_NONBANKED
{
    dwc.eps[1].flags = DWC3_EP_ENABLED;
    /* DWC3 always stalls EP0 via physical endpoint 0. */
    dwc3_ep_cmd0(0U, DWC3_DEPCMD_SETSTALL);
    dwc.eps[0].flags = DWC3_EP_ENABLED;
    dwc.ep0state = EP0_SETUP_PHASE;
    dwc.ep0_zlp = 0U;
    dwc.ep0_status_nrdy = 0U;
    dwc3_ep0_out_start();
}

void dwc3_ep_set_halt(uint8_t ep, uint8_t halt) MS_NONBANKED
{
    uint32_t cmd;

    /* EP0 (phys 0/1) uses dwc3_ep0_stall_and_restart(); ISOC EPs cannot halt. */
    if (ep < 2U || ep >= dwc.num_eps || !(dwc.eps[ep].flags & DWC3_EP_ENABLED)
        || dwc.eps[ep].type == 1U)
        return;
    if (halt != 0U) {
        dwc3_ep_cmd0(ep, DWC3_DEPCMD_SETSTALL);
        dwc.eps[ep].flags |= DWC3_EP_STALL;
    } else {
        cmd = DWC3_DEPCMD_CLEARSTALL;
        if ((ep & 1U) != 0U && dwc.speed == USB_SPEED_SUPER)
            cmd |= DWC3_DEPCMD_CLEARPENDIN;
        dwc3_ep_cmd0(ep, cmd);
        dwc.eps[ep].flags &= (uint8_t)~DWC3_EP_STALL;
    }
}

static void dwc3_video_in_arm(void) MS_NONBANKED
{
    if (uvc_want_stream() != 0U) {
        dwc3_trb(DMA_EP7_TRB, 0U, 0U, 0U);
        dwc3_ep_start_trb(DWC3_EP_VIDEO_IN, DMA_EP7_TRB);
    }
}

void dwc3_video_in_enable(void) MS_NONBANKED
{
    uint32_t par0;
    uint16_t mps;

    if (recovery_mode || dwc.num_eps <= DWC3_EP_VIDEO_IN)
        return;
    if (dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_ENABLED) {
        /* USB 2.0 9.4.7: stop active xfer, clear halt, re-arm zero-TRB0 if streaming. */
        uvc_stream_stop_ep7();
        dwc3_ep_set_halt(DWC3_EP_VIDEO_IN, 0U);
        if (uvc_want_stream() != 0U) {
            dwc3_link_trb(DMA_EP7_LINK_TRB, DMA_EP7_TRB);
            dwc3_video_in_arm();
        }
        return;
    }

    /* Bulk IN EP 0x83 = phys EP 7, TX FIFO 3, TRB pool 0xF920..0xF94F. */
    if (dwc.speed == USB_SPEED_SUPER) {
        mps = 1024U;
        par0 = 0x03C62004UL;
    } else if (dwc.speed == USB_SPEED_HIGH) {
        mps = 512U;
        par0 = 0x00061004UL;
    } else {
        mps = 64U;
        par0 = 0x00060204UL;
    }

    (void)dwc3_send_ep_cmd(DWC3_EP_VIDEO_IN, DWC3_DEPCMD_SETEPCONFIG, par0, 0x0E000200UL);
    dwc.eps[DWC3_EP_VIDEO_IN].maxpacket = mps;
    dwc.eps[DWC3_EP_VIDEO_IN].trb_dma = DMA_EP7_TRB;
    dwc.eps[DWC3_EP_VIDEO_IN].type = 2U;
    dwc.eps[DWC3_EP_VIDEO_IN].flags = DWC3_EP_ENABLED;

    dwc3_dalepena_mask(1U << DWC3_EP_VIDEO_IN, 1U);
    dwc3_link_trb(DMA_EP7_LINK_TRB, DMA_EP7_TRB);
    /* Issue initial zero-TRB0 (HWO=0) STARTTRANSFER to acquire resource_index. */
    dwc3_video_in_arm();
}

void dwc3_video_in_disable(void) MS_NONBANKED
{
    if (recovery_mode || dwc.num_eps <= DWC3_EP_VIDEO_IN)
        return;
    uvc_stream_stop_ep7();
    dwc3_dalepena_mask(1U << DWC3_EP_VIDEO_IN, 0U);
    dwc.eps[DWC3_EP_VIDEO_IN].flags = 0U;
}

void dwc3_video_kick(void) MS_NONBANKED
{
    if (!(dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_ENABLED))
        return;
    if (dwc.eps[DWC3_EP_VIDEO_IN].flags & DWC3_EP_TRANSFER_STARTED)
        dwc3_ep_update(DWC3_EP_VIDEO_IN);
    else
        dwc3_ep_start_trb(DWC3_EP_VIDEO_IN, DMA_EP7_TRB);
}

static void dwc3_audio_zero_bufs(uint16_t base_a, uint16_t base_b, uint16_t pkt_len) MS_NONBANKED
{
    uint16_t off = 0U;
    uint16_t dwords = pkt_len >> 2;
    uint16_t i;

    /* Zero active window in both ping-pong halves so first ISO packet is silent. */
    for (i = 0U; i < dwords; i++) {
        dma_write32((uint16_t)(base_a + off), 0UL);
        dma_write32((uint16_t)(base_b + off), 0UL);
        off += 4U;
    }
}

/* UAC 1.0 Sync Iso IN EP 0x82 = phys EP 5, TX FIFO 2, TRB ring 0xF8C0..0xF8EF. */
void dwc3_audio_in_enable(void) MS_NONBANKED
{
    uint32_t par0;
    uint16_t mps = uac_alt_pkt_len(alt_aud);
#if MS_IS_S_SERIES
    uint16_t old_mps;
    uint8_t was_enabled;
#endif

    if (recovery_mode || dwc.num_eps <= DWC3_EP_AUDIO_IN)
        return;
#if MS_IS_S_SERIES
    was_enabled = (dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_ENABLED) ? 1U : 0U;
    old_mps = dwc.eps[DWC3_EP_AUDIO_IN].maxpacket;
    if (dwc.eps[DWC3_EP_AUDIO_IN].flags
        & (DWC3_EP_TRANSFER_STARTED | DWC3_EP_END_TRANSFER_PENDING)) {
        if (!(dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_END_TRANSFER_PENDING))
            dwc3_audio_in_stop();
        dwc.aud_reconfig_pending = 1U;
        return;
    }
#else
    if (dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_END_TRANSFER_PENDING) {
        dwc.aud_reconfig_pending = 1U;
        return;
    }
    if (dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_ENABLED)
        return;
#endif

    /* par0: ISOC(1<<1) | MPS(mps<<3) | TXFIFO 2(2<<17) | ACTION_INIT.
     * par1: XFER_NOT_READY_EN(1<<10) | BINTERVAL_M1(3<<16) | EP_NUM(5<<25) = 0x0A030400. */
    par0 = (1UL << 1) | ((uint32_t)mps << 3) | (2UL << 17) | DWC3_DEPCFG_ACTION_INIT;
#if MS_DEMO_HOOKS && MS_DEMO_AUDIO_ISR
    (void)dwc3_send_ep_cmd(DWC3_EP_AUDIO_IN, DWC3_DEPCMD_SETEPCONFIG,
                           par0, 0x0A030600UL);
#else
    (void)dwc3_send_ep_cmd(DWC3_EP_AUDIO_IN, DWC3_DEPCMD_SETEPCONFIG,
                           par0, 0x0A030400UL);
#endif
    dwc.eps[DWC3_EP_AUDIO_IN].maxpacket = mps;
#if MS_IS_S_SERIES
    if (was_enabled != 0U) {
        if (mps > old_mps)
            dwc3_audio_zero_bufs(DMA_AUD_IN_A, DMA_AUD_IN_B, mps);
        return;
    }
#endif

    dwc.eps[DWC3_EP_AUDIO_IN].trb_dma = DMA_EP5_TRB;
    dwc.eps[DWC3_EP_AUDIO_IN].type = 1U;
    dwc.eps[DWC3_EP_AUDIO_IN].binterval = 4U;
    dwc.eps[DWC3_EP_AUDIO_IN].flags = DWC3_EP_ENABLED;

    dwc3_link_trb(DMA_EP5_LINK_TRB, DMA_EP5_TRB);
    dwc3_dalepena_mask(1U << DWC3_EP_AUDIO_IN, 1U);
    dwc3_audio_zero_bufs(DMA_AUD_IN_A, DMA_AUD_IN_B, mps);
}

static void dwc3_audio_ep_stop(uint8_t ep, uint16_t sblk_ctl) MS_NONBANKED
{
    uint8_t flags;

    /* Park hardware audio streamer before ENDTRANSFER so it stops touching TRBs. */
    XBYTE[sblk_ctl] = 0x00U;
    flags = dwc.eps[ep].flags;
    if (!(flags & DWC3_EP_TRANSFER_STARTED) || (flags & DWC3_EP_END_TRANSFER_PENDING))
        return;
    dwc3_ep_end(ep, 1U);
    dwc.eps[ep].resource_index = 0U;
    /* Keep DWC3_EP_TRANSFER_STARTED set until EPCmdCmplt(ENDTRANSFER) clears both. */
    dwc.eps[ep].flags |= DWC3_EP_END_TRANSFER_PENDING;
}

static uint8_t dwc3_audio_ep_kick(uint8_t ep, uint16_t trb_dma, uint16_t cur_uframe) MS_NONBANKED
{
    uint16_t frame = cur_uframe;
    uint8_t i;
    uint8_t st;

    /* Pure bit-shift retry schedule (zero mul/div in usb_isr); interval = 8 uframes. */
    for (i = 0U; i < 20U; i++) {
        frame = (uint16_t)((frame + ((uint16_t)(i + 1U) << 3)) & 0xFFF8U);
        st = dwc3_send_ep_cmd(ep,
                              DWC3_DEPCMD_STARTTRANSFER | DWC3_DEPCMD_PARAM(frame),
                              0UL, (uint32_t)trb_dma);
        if (st != 2U) /* 2 = DEPCMD_STATUS_BUS_EXPIRY */
            break;
    }
    return i;
}

void dwc3_audio_in_stop(void) MS_NONBANKED
{
    if (recovery_mode || dwc.num_eps <= DWC3_EP_AUDIO_IN)
        return;
    dwc.aud_exp_strikes = 0U;
    dwc.aud_reconfig_pending = 0U;
#if MS_IS_S_SERIES
    dwc.aud_xnr_pending = 0U;
#endif
    dwc3_audio_ep_stop(DWC3_EP_AUDIO_IN, REG_AUD_SBLK_CTL);
}

void dwc3_audio_in_disable(void) MS_NONBANKED
{
    if (recovery_mode || dwc.num_eps <= DWC3_EP_AUDIO_IN)
        return;
    dwc3_audio_in_stop();
    dwc3_dalepena_mask(1U << DWC3_EP_AUDIO_IN, 0U);
    /* Preserve DWC3_EP_END_TRANSFER_PENDING until EPCmdCmplt arrives. */
    dwc.eps[DWC3_EP_AUDIO_IN].flags &= DWC3_EP_END_TRANSFER_PENDING;
}

void dwc3_audio_in_start(uint16_t cur_uframe) MS_NONBANKED
{
    uint16_t pkt_len;
    uint8_t i;

    if (recovery_mode || alt_aud == 0U || usb_disconnecting() != 0U
        || dwc.dev_asleep != 0U) {
#if MS_IS_S_SERIES
        dwc.aud_xnr_pending = 0U;
#endif
        return;
    }
#if MS_IS_S_SERIES && !(MS_DEMO_HOOKS && MS_DEMO_UAC_48K_ONLY)
    if (aud_cfg_dirty != 0U) {
        dwc.aud_xnr_pending = 1U;
        return;
    }
#endif
    if (!(dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_ENABLED))
        return;
    if (dwc.eps[DWC3_EP_AUDIO_IN].flags
        & (DWC3_EP_TRANSFER_STARTED | DWC3_EP_END_TRANSFER_PENDING))
        return;

    pkt_len = dwc.eps[DWC3_EP_AUDIO_IN].maxpacket;
    if (pkt_len == 0U)
        pkt_len = DMA_AUD_IN_PKT_LEN;

#if MS_DEMO_HOOKS && MS_DEMO_AUDIO_ISR
    XBYTE[REG_AUD_SBLK_CTL] = 0x00U;
    demo_audio_reset();
    demo_audio_fill_buf(DMA_AUD_IN_A, pkt_len);
    demo_audio_fill_buf(DMA_AUD_IN_B, pkt_len);
    dwc3_link_trb(DMA_EP5_LINK_TRB, DMA_EP5_TRB);
    dwc3_trb(DMA_EP5_TRB, DMA_AUD_IN_A, pkt_len, 0x0C61U);
    dwc3_trb(DMA_EP5_TRB1, DMA_AUD_IN_B, pkt_len, 0x0C61U);
#else
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
    if (testgen_audio_active != 0U) {
        testgen_audio_start_trbs(pkt_len);
    } else
#endif
    {
        /* Hardware audio IN streamer (non-S: 0xF100..0xF10D, S: 0xF700..0xF70D). */
        XBYTE[REG_SBLK_EVBUF_L]      = (uint8_t)DMA_EVENT_BUF;
        XBYTE[REG_SBLK_EVBUF_H]      = (uint8_t)(DMA_EVENT_BUF >> 8);
        XBYTE[REG_AUD_SBLK_BUF]      = (uint8_t)DMA_AUD_IN_A;
        XBYTE[REG_AUD_SBLK_BUF + 1U] = (uint8_t)(DMA_AUD_IN_A >> 8);
        XBYTE[REG_AUD_SBLK_LEN]      = (uint8_t)DMA_AUD_IN_RING_LEN;
        XBYTE[REG_AUD_SBLK_LEN + 1U] = (uint8_t)(DMA_AUD_IN_RING_LEN >> 8);
        XBYTE[REG_AUD_SBLK_XFER]     = (uint8_t)pkt_len;
        XBYTE[REG_AUD_SBLK_XFER + 1U]= (uint8_t)(pkt_len >> 8);
        XBYTE[REG_AUD_SBLK_TRB]      = (uint8_t)DMA_EP5_TRB;
        XBYTE[REG_AUD_SBLK_TRB + 1U] = (uint8_t)(DMA_EP5_TRB >> 8);
        XBYTE[REG_AUD_SBLK_CTL]      = 0x05U;

        dwc3_link_trb(DMA_EP5_LINK_TRB, DMA_EP5_TRB);
        dwc3_trb(DMA_EP5_TRB, DMA_AUD_IN_A, pkt_len, (uint16_t)DWC3_TRB_CTRL_ISOC_FIRST);
        dwc3_trb(DMA_EP5_TRB1, DMA_AUD_IN_B, pkt_len, (uint16_t)DWC3_TRB_CTRL_ISOC_FIRST);
    }
#endif

    i = dwc3_audio_ep_kick(DWC3_EP_AUDIO_IN, DMA_EP5_TRB, cur_uframe);
    if (dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_TRANSFER_STARTED) {
        dwc.aud_exp_strikes = 0U;
#if MS_IS_S_SERIES
        dwc.aud_xnr_pending = 0U;
#endif
    } else {
        XBYTE[REG_AUD_SBLK_CTL] = 0x00U;
        /* Self-recover via USB re-enumeration if 4 consecutive XferNotReady bursts wedge. */
        if (i >= 20U) {
            dwc.aud_exp_strikes++;
            if (dwc.aud_exp_strikes >= 4U) {
                dwc.aud_exp_strikes = 0U;
                XBYTE[XRAM_REENUM_FLAG] = 1U;
                reenum_pending = 1;
            }
        }
    }
}

#if MS_IS_S_SERIES && MS_UAC_OUT
/* UAC 1.0 Adaptive Iso OUT EP 0x02 = phys EP 4, TRB ring 0xF890..0xF8BF. */
void dwc3_audio_out_enable(void) MS_NONBANKED
{
    uint32_t par0;

    if (recovery_mode || dwc.num_eps <= DWC3_EP_AUDIO_OUT)
        return;
    if (dwc.eps[DWC3_EP_AUDIO_OUT].flags
        & (DWC3_EP_TRANSFER_STARTED | DWC3_EP_END_TRANSFER_PENDING)) {
        if (!(dwc.eps[DWC3_EP_AUDIO_OUT].flags & DWC3_EP_END_TRANSFER_PENDING))
            dwc3_audio_out_stop();
        dwc.aud_out_reconfig_pending = 1U;
        return;
    }

    /* par0: ISOC(1<<1) | MPS(192<<3) | ACTION_INIT.
     * par1: XFER_IN_PROGRESS_EN(1<<9) | XFER_NOT_READY_EN(1<<10) | BINTERVAL_M1(3<<16) | EP_NUM(4<<25) = 0x08030600. */
    par0 = (1UL << 1) | ((uint32_t)DMA_AUD_OUT_PKT_LEN << 3) | DWC3_DEPCFG_ACTION_INIT;
    (void)dwc3_send_ep_cmd(DWC3_EP_AUDIO_OUT, DWC3_DEPCMD_SETEPCONFIG,
                           par0, 0x08030600UL);
    dwc.eps[DWC3_EP_AUDIO_OUT].maxpacket = DMA_AUD_OUT_PKT_LEN;
    if (dwc.eps[DWC3_EP_AUDIO_OUT].flags & DWC3_EP_ENABLED)
        return;

    dwc.eps[DWC3_EP_AUDIO_OUT].trb_dma = DMA_EP4_TRB;
    dwc.eps[DWC3_EP_AUDIO_OUT].type = 1U;
    dwc.eps[DWC3_EP_AUDIO_OUT].binterval = 4U;
    dwc.eps[DWC3_EP_AUDIO_OUT].flags = DWC3_EP_ENABLED;

    dwc3_link_trb(DMA_EP4_LINK_TRB, DMA_EP4_TRB);
    dwc3_dalepena_mask(1U << DWC3_EP_AUDIO_OUT, 1U);
    dwc3_audio_zero_bufs(DMA_AUD_OUT_A, DMA_AUD_OUT_B, DMA_AUD_OUT_PKT_LEN);
}

void dwc3_audio_out_stop(void) MS_NONBANKED
{
    if (recovery_mode || dwc.num_eps <= DWC3_EP_AUDIO_OUT)
        return;
    dwc.aud_out_reconfig_pending = 0U;
    XBYTE[REG_UAC_MUTE] = 1U;
    dwc3_audio_ep_stop(DWC3_EP_AUDIO_OUT, REG_AUD_OUT_SBLK_CTL);
    dwc3_audio_zero_bufs(DMA_AUD_OUT_A, DMA_AUD_OUT_B, DMA_AUD_OUT_PKT_LEN);
}

void dwc3_audio_out_disable(void) MS_NONBANKED
{
    if (recovery_mode || dwc.num_eps <= DWC3_EP_AUDIO_OUT)
        return;
    dwc3_audio_out_stop();
    dwc3_dalepena_mask(1U << DWC3_EP_AUDIO_OUT, 0U);
    dwc.eps[DWC3_EP_AUDIO_OUT].flags &= DWC3_EP_END_TRANSFER_PENDING;
}

void dwc3_audio_out_start(uint16_t cur_uframe) MS_NONBANKED
{
    if (recovery_mode || alt_aud_out == 0U || usb_disconnecting() != 0U)
        return;
    if (!(dwc.eps[DWC3_EP_AUDIO_OUT].flags & DWC3_EP_ENABLED))
        return;
    if (dwc.eps[DWC3_EP_AUDIO_OUT].flags
        & (DWC3_EP_TRANSFER_STARTED | DWC3_EP_END_TRANSFER_PENDING))
        return;

    /* Clear stale PCM from prior playback session before arming hardware streamer. */
    dwc3_audio_zero_bufs(DMA_AUD_OUT_A, DMA_AUD_OUT_B, DMA_AUD_OUT_PKT_LEN);

    /* Hardware audio OUT streamer (S-series 0xF740..0xF74B -> AUD_BUF -> MIX3 B / MUX5=2). */
    XBYTE[REG_SBLK_EVBUF_L]           = (uint8_t)DMA_EVENT_BUF;
    XBYTE[REG_SBLK_EVBUF_H]           = (uint8_t)(DMA_EVENT_BUF >> 8);
    XBYTE[REG_AUD_OUT_SBLK_BUF]       = (uint8_t)DMA_AUD_OUT_A;
    XBYTE[REG_AUD_OUT_SBLK_BUF + 1U]  = (uint8_t)(DMA_AUD_OUT_A >> 8);
    XBYTE[REG_AUD_OUT_SBLK_LEN]       = (uint8_t)DMA_AUD_OUT_RING_LEN;
    XBYTE[REG_AUD_OUT_SBLK_LEN + 1U]  = (uint8_t)(DMA_AUD_OUT_RING_LEN >> 8);
    XBYTE[REG_AUD_OUT_SBLK_XFER]      = (uint8_t)DMA_AUD_OUT_PKT_LEN;
    XBYTE[REG_AUD_OUT_SBLK_XFER + 1U] = (uint8_t)(DMA_AUD_OUT_PKT_LEN >> 8);
    XBYTE[REG_AUD_OUT_SBLK_TRB]       = (uint8_t)DMA_EP4_TRB;
    XBYTE[REG_AUD_OUT_SBLK_TRB + 1U]  = (uint8_t)(DMA_EP4_TRB >> 8);
    XBYTE[REG_AUD_OUT_SBLK_CTL]       = 0x0DU;
    XBYTE[REG_AUD_OUT_SBLK_AUX]       = 0x8AU;

    dwc3_link_trb(DMA_EP4_LINK_TRB, DMA_EP4_TRB);
    dwc3_trb(DMA_EP4_TRB, DMA_AUD_OUT_A, DMA_AUD_OUT_PKT_LEN, (uint16_t)DWC3_TRB_CTRL_ISOC_OUT_FIRST);
    dwc3_trb(DMA_EP4_TRB1, DMA_AUD_OUT_B, DMA_AUD_OUT_PKT_LEN, (uint16_t)DWC3_TRB_CTRL_ISOC_OUT_FIRST);

    (void)dwc3_audio_ep_kick(DWC3_EP_AUDIO_OUT, DMA_EP4_TRB, cur_uframe);
    if (!(dwc.eps[DWC3_EP_AUDIO_OUT].flags & DWC3_EP_TRANSFER_STARTED))
        XBYTE[REG_AUD_OUT_SBLK_CTL] = 0x00U;
}
#endif

void dwc3_hid_in_enable(void) MS_NONBANKED
{
    uint32_t par0;
    uint32_t par1;

    if (dwc.num_eps <= DWC3_EP_HID_IN)
        return;
    if (dwc.eps[DWC3_EP_HID_IN].flags & DWC3_EP_ENABLED) {
        /* USB 2.0 9.4.7: duplicate SET_CONFIGURATION(1) clears endpoint halt. */
        dwc3_ep_set_halt(DWC3_EP_HID_IN, 0U);
        return;
    }

    /* Configure EP9 (HID Interrupt IN 0x84) in both normal and recovery modes.
     * Both hid_reports.alt and hid_reports.vs declare zero Input reports, so
     * leave EP9 unarmed and let DWC3 reply with NAK/NRDY on Interrupt IN polls
     * instead of sending unsolicited 64 B packets (-EOVERFLOW). */
    par0 = (3UL << 1) | (64UL << 3) | (4UL << 17) | DWC3_DEPCFG_ACTION_INIT;
    par1 = (1UL << 9) | ((uint32_t)(dwc.eps[DWC3_EP_HID_IN].binterval - 1U) << 16)
         | ((uint32_t)DWC3_EP_HID_IN << 25);
    (void)dwc3_send_ep_cmd(DWC3_EP_HID_IN, DWC3_DEPCMD_SETEPCONFIG, par0, par1);
    dwc.eps[DWC3_EP_HID_IN].flags = DWC3_EP_ENABLED;

    dwc3_dalepena_mask(1U << DWC3_EP_HID_IN, 1U);
}

void dwc3_on_configured(void) MS_NONBANKED
{
    /* Suspend the USB 2.0 PHY only once configured at SuperSpeed; keep it
     * active at HS/FS so EP0 and bulk transfers never hit mid-xfer SUSPHY. */
    if (dwc.speed == USB_SPEED_SUPER)
        dwc3_gusb2phycfg_set((uint16_t)DWC3_GUSB2PHYCFG_SUSPHY, 1U);
}

void dwc3_hid_in_disable(void) MS_NONBANKED
{
    if (dwc.num_eps <= DWC3_EP_HID_IN)
        return;
    if (dwc.eps[DWC3_EP_HID_IN].flags & DWC3_EP_TRANSFER_STARTED) {
        dwc.eps[DWC3_EP_HID_IN].flags |= DWC3_EP_END_TRANSFER_PENDING;
        dwc3_ep_end(DWC3_EP_HID_IN, 1U);
        dwc.eps[DWC3_EP_HID_IN].resource_index = 0U;
    }
    dwc3_dalepena_mask(1U << DWC3_EP_HID_IN, 0U);
    /* Preserve DWC3_EP_END_TRANSFER_PENDING until EPCmdCmplt arrives. */
    dwc.eps[DWC3_EP_HID_IN].flags &=
        (uint8_t)~(DWC3_EP_ENABLED | DWC3_EP_STALL | DWC3_EP_TRANSFER_STARTED);
}

void dwc3_disable_all_eps(void) MS_NONBANKED
{
#if MS_IS_S_SERIES && MS_UAC_OUT
    dwc3_audio_out_disable();
#endif
    dwc3_audio_in_disable();
    dwc3_video_in_disable();
    dwc3_hid_in_disable();
}

static void dwc3_set_test_mode(uint8_t mode) MS_NONBANKED
{
    uint32_t reg;

    if (mode < 1U || mode > 5U)
        return;
    reg = dwc3_read32(DWC3_DCTL);
    reg &= ~DWC3_DCTL_TSTCTRL_MASK;
    reg |= ((uint32_t)mode << 1);
    dwc3_dctl_write_safe(reg);
}

static void dwc3_ep0_fetch_setup(void) MS_NONBANKED
{
    __xdata uint8_t raw[8];

    dma_read_xdata(DMA_EP0_OUT_BUF, raw, 8U);
    setup.bmRequestType = raw[0];
    setup.bRequest      = raw[1];
    setup.wValue_lo     = raw[2];
    setup.wValue_hi     = raw[3];
    setup.wIndex_lo     = raw[4];
    setup.wIndex_hi     = raw[5];
    setup.wValue        = get_le16_x(&raw[2]);
    setup.wIndex        = get_le16_x(&raw[4]);
    setup.wLength       = get_le16_x(&raw[6]);
}

static void dwc3_ep0_data_trb(uint8_t ep, uint16_t buf, uint16_t len) MS_NONBANKED
{
    dwc3_trb(DMA_EP0_TRB, buf, len, (uint16_t)DWC3_TRB_CTRL_DATA);
    dwc3_ep0_start_trans(ep);
}

static void dwc3_ep0_start_status(uint8_t ep) MS_NONBANKED
{
    uint16_t ctrl = dwc.three_stage ? (uint16_t)DWC3_TRB_CTRL_STATUS3
                                    : (uint16_t)DWC3_TRB_CTRL_STATUS2;
    dwc3_trb(DMA_EP0_TRB, DMA_EP0_OUT_BUF, 0U, ctrl);
    dwc3_ep0_start_trans(ep);
}

static void dwc3_ep0_clr_flags(void) MS_NONBANKED
{
    dwc.ep0_stall = 0U;
    dwc.ep0_bulk = 0U;
#if MS_IS_S_SERIES
    dwc.ep0_had_data_stage = 0U;
#endif
    dwc.ep0_zlp = 0U;
    dwc.ep0_status_nrdy = 0U;
}

static void dwc3_ep0_interrupt(uint8_t ep, uint8_t kind, uint8_t status, uint8_t cmd_op) MS_NONBANKED
{
    if (kind == DWC3_DEPEVT_XFERCOMPLETE) {
        dwc.eps[ep].flags &= (uint8_t)~DWC3_EP_TRANSFER_STARTED;
        if (dwc.ep0state == EP0_SETUP_PHASE) {
            uint16_t host_wlen;

            dwc3_ep0_clr_flags();
            dwc3_ep0_fetch_setup();
            host_wlen = setup.wLength;
            if (host_wlen == 0U) {
                dwc.three_stage = 0U;
                dwc.expect_in = 0U;
            } else {
                dwc.three_stage = 1U;
                dwc.expect_in = (setup.bmRequestType & 0x80U) ? 1U : 0U;
            }
            usb_setup_dispatch();
            if (dwc.ep0_stall != 0U)
                goto stall_restart;
            if (dwc.three_stage != 0U) {
                dwc.ep0state = EP0_DATA_PHASE;
                if (dwc.expect_in != 0U) {
                    if (setup.wLength > 0U && setup.wLength < host_wlen
                        && (setup.wLength & (dwc.eps[1].maxpacket - 1U)) == 0U)
                        dwc.ep0_zlp = 1U;
                    dwc3_ep0_data_trb(1U,
                                      dwc.ep0_bulk ? DMA_HID_BULK_IN : DMA_EP0_IN_BUF,
                                      setup.wLength);
                } else {
                    if (dwc.ep0_bulk != 0U) {
                        /* DWC3 requires EP0 OUT data TRB length to be a multiple of MPS. */
                        uint16_t mps = dwc.eps[0].maxpacket;
                        uint16_t out_len = (uint16_t)((setup.wLength + mps - 1U)
                                                      & (uint16_t)~(mps - 1U));
#if MS_IS_S_SERIES
                        dwc3_ep0_data_trb(0U,
                                          (dwc.ep0_bulk == 2U)
                                          ? DMA_EP0_IN_BUF : DMA_HID_BULK_OUT,
                                          out_len);
#else
                        dwc3_ep0_data_trb(0U, DMA_HID_BULK_OUT, out_len);
#endif
                    } else {
                        dwc3_ep0_data_trb(0U, DMA_EP0_OUT_BUF, dwc.eps[0].maxpacket);
                    }
                }
            } else {
                dwc.ep0state = EP0_STATUS_PHASE;
            }
        } else if (dwc.ep0state == EP0_DATA_PHASE) {
            if (ep == 0U) {
                usb_ep0_out_complete();
                if (dwc.ep0_stall != 0U) {
                stall_restart:
                    dwc3_ep0_stall_and_restart();
                    return;
                }
            } else if (dwc.ep0_zlp != 0U) {
                dwc.ep0_zlp = 0U;
                dwc3_ep0_data_trb(1U, DMA_EP0_IN_BUF, 0U);
                return;
            }
#if MS_IS_S_SERIES
            dwc.ep0_had_data_stage = 1U;
#endif
            dwc.ep0state = EP0_STATUS_PHASE;
            if (dwc.ep0_status_nrdy != 0U) {
                uint8_t st_ep = (uint8_t)(dwc.ep0_status_nrdy - 1U);
                dwc.ep0_status_nrdy = 0U;
                dwc3_ep0_start_status(st_ep);
            }
        } else if (dwc.ep0state == EP0_STATUS_PHASE) {
            if (dwc.test_mode != 0U) {
                dwc3_set_test_mode(dwc.test_mode_nr);
                dwc.test_mode = 0U;
            }
            dwc.ep0state = EP0_SETUP_PHASE;
            dwc.ep0_status_nrdy = 0U;
#if MS_IS_S_SERIES
            /* S-series DWC3 wrapper auto-rearms EP0 after 3-stage STATUS3;
             * calling dwc3_ep0_out_start() again wedges enumeration on V3 silicon. */
            if (dwc.ep0_had_data_stage == 0U)
                dwc3_ep0_out_start();
#else
            dwc3_ep0_out_start();
#endif
        }
    } else if (kind == DWC3_DEPEVT_XFERNOTREADY) {
        /* Ignore stale queued status XferNotReady after an early STALL. */
        if (dwc.ep0_stall != 0U || status != DEPEVT_STATUS_CONTROL_STATUS)
            return;
        if (dwc.ep0state == EP0_STATUS_PHASE) {
            dwc.ep0_status_nrdy = 0U;
            dwc3_ep0_start_status(ep);
        } else if (dwc.ep0state == EP0_DATA_PHASE) {
            dwc.ep0_status_nrdy = (uint8_t)(ep + 1U);
        }
    } else if (kind == DWC3_DEPEVT_EPCMDCMPLT) {
        if (cmd_op == (uint8_t)DWC3_DEPCMD_ENDTRANSFER)
            dwc.eps[ep].flags &= (uint8_t)~DWC3_EP_TRANSFER_STARTED;
    }
}

static void dwc3_on_disconnect(void) MS_NONBANKED
{
    dwc3_disable_all_eps();
    if (!recovery_mode) {
        uac_on_reset();
        uvc_on_reset();
    }
    dwc.usb_state = USB_STATE_DEFAULT;
    dwc.dev_asleep = 0U;
}

static void dwc3_handle_devt(uint8_t type) MS_NONBANKED
{
    uint8_t i;
    uint8_t spd;
    uint16_t mps;

    if (type == DWC3_DEVT_DISCONN) {
        dwc3_on_disconnect();
    } else if (type == DWC3_DEVT_USBRST) {
        dwc3_gusb2phycfg_set((uint16_t)DWC3_GUSB2PHYCFG_SUSPHY, 0U);
        dwc.speed = USB_SPEED_UNKNOWN;
        dwc3_dctl_clr(DWC3_DCTL_TSTCTRL_MASK | DWC3_DCTL_LPM_ENA_MASK);

        for (i = 2U; i < dwc.num_eps; i++) {
            if (dwc.eps[i].flags & DWC3_EP_STALL)
                dwc3_ep_set_halt(i, 0U);
        }
        dwc3_on_disconnect();
        dwc.lpm_u1 = 0U;
        dwc.lpm_u2 = 0U;
        dwc.test_mode = 0U;
        dwc.three_stage = 0U;
        dwc.expect_in = 0U;
        dwc3_ep0_clr_flags();

        dwc3_write32(DWC3_DCFG, dwc3_read32(DWC3_DCFG) & ~(0x7FUL << 3));

        /* Re-arm Control-Setup TRB if reset interrupted an in-flight EP0 transfer. */
        if (dwc.ep0state != EP0_SETUP_PHASE
            || !(dwc.eps[0].flags & DWC3_EP_TRANSFER_STARTED)) {
            uint8_t ended = 0U;
            if (dwc.eps[0].flags & DWC3_EP_TRANSFER_STARTED) {
                dwc3_ep_end(0U, 0U);
                ended = 1U;
            }
            if (dwc.eps[1].flags & DWC3_EP_TRANSFER_STARTED) {
                dwc3_ep_end(1U, 0U);
                ended = 1U;
            }
            if (ended != 0U)
                dwc3_delay_100us();
            dwc.eps[0].flags &= (uint8_t)~DWC3_EP_TRANSFER_STARTED;
            dwc.eps[1].flags &= (uint8_t)~DWC3_EP_TRANSFER_STARTED;
            dwc.ep0state = EP0_SETUP_PHASE;
            dwc3_ep0_out_start();
        }
        dwc.eps[0].flags &= (uint8_t)~DWC3_EP_STALL;
        dwc.eps[1].flags &= (uint8_t)~DWC3_EP_STALL;
    } else if (type == DWC3_DEVT_CONNECTDONE) {
        spd = (uint8_t)(dwc3_read32(DWC3_DSTS) & 7UL);
        if (spd == 0U)
            dwc.speed = USB_SPEED_HIGH;
        else if (spd == 4U || spd == 5U)
            dwc.speed = USB_SPEED_SUPER;
        else
            dwc.speed = USB_SPEED_FULL;

        if (dwc.speed == USB_SPEED_SUPER)
            dwc3_dctl_clr(DWC3_DCTL_HIRD_THRES_MASK);

        /* Only EP0 OUT/IN stay active until SET_CONFIGURATION(1) enables class EPs. */
        dwc3_write32(DWC3_DALEPENA, DWC3_DALEPENA_EP0);

        mps = (dwc.speed == USB_SPEED_SUPER) ? 512U : 64U;
        dwc.eps[0].maxpacket = mps;
        dwc.eps[1].maxpacket = mps;
        dwc3_ep0_set_config(0U, DWC3_DEPCFG_ACTION_MODIFY);
        dwc3_ep0_set_config(1U, DWC3_DEPCFG_ACTION_MODIFY);

        if (!recovery_mode)
            uvc_on_connect();
    } else if (type == DWC3_DEVT_WKUP) {
        if (dwc.dev_asleep != 0U) {
            dwc.dev_asleep = 0U;
            if (!recovery_mode) {
                aud_mute_dirty = 1U;
#if MS_IS_S_SERIES
                aud_cfg_dirty = 1U;
#if MS_UAC_OUT
                aud_out_cfg_dirty = 1U;
#endif
#endif
                vs_dirty = 1U;
            }
        }
    } else if (type == DWC3_DEVT_EOPF) {
        if (dwc.usb_state == USB_STATE_CONFIGURED) {
            dwc.dev_asleep = 1U;
#if MS_IS_S_SERIES
            dwc.aud_xnr_pending = 0U;
#endif
        }
    }
}

static uint8_t dwc3_ep_is_active(uint8_t ep) MS_NONBANKED
{
    return ((dwc.eps[ep].flags
             & (DWC3_EP_ENABLED | DWC3_EP_TRANSFER_STARTED | DWC3_EP_END_TRANSFER_PENDING))
            == (DWC3_EP_ENABLED | DWC3_EP_TRANSFER_STARTED)) ? 1U : 0U;
}

static void dwc3_handle_depevt(uint32_t evt) MS_NONBANKED
{
    uint8_t ep     = (uint8_t)((evt >> 1) & 0x1FUL);
    uint8_t kind   = (uint8_t)((evt >> 6) & 0x0FUL);
    uint8_t status = (uint8_t)((evt >> 12) & 0x0FUL);
    uint8_t cmd_op = (uint8_t)((evt >> 24) & 0x0FUL);

    if (ep <= 1U) {
        dwc3_ep0_interrupt(ep, kind, status, cmd_op);
#if MS_IS_S_SERIES && MS_UAC_OUT
    } else if (ep == DWC3_EP_AUDIO_OUT && !recovery_mode) {
        if (kind == DWC3_DEPEVT_XFERNOTREADY) {
            dwc3_audio_out_start((uint16_t)(evt >> 16));
        } else if (kind == DWC3_DEPEVT_EPCMDCMPLT) {
            if (cmd_op == (uint8_t)DWC3_DEPCMD_ENDTRANSFER) {
                dwc.eps[DWC3_EP_AUDIO_OUT].resource_index = 0U;
                dwc.eps[DWC3_EP_AUDIO_OUT].flags &=
                    (uint8_t)~(DWC3_EP_END_TRANSFER_PENDING | DWC3_EP_TRANSFER_STARTED);
                if (dwc.aud_out_reconfig_pending != 0U) {
                    dwc.aud_out_reconfig_pending = 0U;
                    if (dwc.usb_state == USB_STATE_CONFIGURED
                        && usb_disconnecting() == 0U
                        && (alt_aud_out != 0U
                            || !(dwc.eps[DWC3_EP_AUDIO_OUT].flags & DWC3_EP_ENABLED)))
                        dwc3_audio_out_enable();
                }
            }
        }
#endif
    } else if (ep == DWC3_EP_AUDIO_IN && !recovery_mode) {
        if (kind == DWC3_DEPEVT_XFERNOTREADY) {
            dwc3_audio_in_start((uint16_t)(evt >> 16));
#if MS_DEMO_HOOKS && MS_DEMO_AUDIO_ISR
        } else if (kind == DWC3_DEPEVT_XFERINPROGRESS) {
            if (usb_disconnecting() == 0U && dwc3_ep_is_active(DWC3_EP_AUDIO_IN) != 0U) {
                uint8_t act = demo_audio_on_ep5_inprog(status);
                if (act == 2U) {
                    dwc3_audio_in_stop();
                } else if (act != 0U) {
                    if (dwc3_send_ep_cmd(DWC3_EP_AUDIO_IN,
                                         DWC3_DEPCMD_UPDATETRANSFER
                                         | DWC3_DEPCMD_PARAM(dwc.eps[DWC3_EP_AUDIO_IN].resource_index),
                                         0UL, 0UL) != 0U)
                        dwc3_audio_in_stop();
                }
            }
#elif MS_IS_S_SERIES && !MS_DEMO_HOOKS
        } else if (kind == DWC3_DEPEVT_XFERINPROGRESS) {
            if (testgen_audio_active != 0U
                && usb_disconnecting() == 0U
                && dwc3_ep_is_active(DWC3_EP_AUDIO_IN) != 0U) {
                if (testgen_audio_on_ep5_inprog(status) == 2U)
                    dwc3_audio_in_stop();
            }
#endif
        } else if (kind == DWC3_DEPEVT_EPCMDCMPLT) {
            if (cmd_op == (uint8_t)DWC3_DEPCMD_ENDTRANSFER) {
                dwc.eps[DWC3_EP_AUDIO_IN].resource_index = 0U;
                dwc.eps[DWC3_EP_AUDIO_IN].flags &=
                    (uint8_t)~(DWC3_EP_END_TRANSFER_PENDING | DWC3_EP_TRANSFER_STARTED);
                if (dwc.aud_reconfig_pending != 0U) {
                    dwc.aud_reconfig_pending = 0U;
                    if (dwc.usb_state == USB_STATE_CONFIGURED
                        && usb_disconnecting() == 0U
                        && (alt_aud != 0U
                            || !(dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_ENABLED)))
                        dwc3_audio_in_enable();
                }
            }
        }
    } else if (ep == DWC3_EP_VIDEO_IN && !recovery_mode) {
        if (kind == DWC3_DEPEVT_XFERINPROGRESS) {
            if ((status & 0x08U) == 0U
                && usb_disconnecting() == 0U
                && dwc3_ep_is_active(DWC3_EP_VIDEO_IN) != 0U) {
                uvc_stream_arm();
            }
        } else if (kind == DWC3_DEPEVT_EPCMDCMPLT) {
            if (cmd_op == (uint8_t)DWC3_DEPCMD_ENDTRANSFER)
                uvc_on_ep7_end_complete();
        }
    } else if (ep == DWC3_EP_HID_IN) {
        if (kind == DWC3_DEPEVT_EPCMDCMPLT) {
            if (cmd_op == (uint8_t)DWC3_DEPCMD_ENDTRANSFER) {
                dwc.eps[DWC3_EP_HID_IN].resource_index = 0U;
                dwc.eps[DWC3_EP_HID_IN].flags &=
                    (uint8_t)~(DWC3_EP_END_TRANSFER_PENDING | DWC3_EP_TRANSFER_STARTED);
            }
        }
    }
}

void dwc3_poll_events(void) MS_NONBANKED
{
    uint16_t pending;
    uint32_t evt;

    pending = (uint16_t)dwc3_read32(DWC3_GEVNTCOUNT0);
    if (pending == 0U)
        return;

    dwc3_write32(DWC3_GEVNTCOUNT0, 0x80000000UL | (uint32_t)pending);
    if ((pending & 3U) != 0U)
        return;
    if (pending > DMA_EVENT_BUF_LEN)
        pending = DMA_EVENT_BUF_LEN;

    while (pending >= 4U) {
        evt = dma_read32((uint16_t)(DMA_EVENT_BUF + (uint16_t)dwc.evt_ofs));
        dwc.evt_ofs = (uint8_t)((dwc.evt_ofs + 4U) & 0xFCU);
        pending -= 4U;

        if ((evt & 1UL) != 0UL)
            dwc3_handle_devt((uint8_t)((evt >> 8) & 0x1FUL));
        else
            dwc3_handle_depevt(evt);
    }
}

#if !MS_BANKED
static void dwc3_ack_evts_v2(void) MS_NONBANKED
{
    uint16_t pending = (uint16_t)dwc3_read32(DWC3_GEVNTCOUNT0);

    if (pending != 0U) {
        dwc3_write32(DWC3_GEVNTCOUNT0, 0x80000000UL | (uint32_t)pending);
        dwc.evt_ofs = (uint8_t)((dwc.evt_ofs + pending) & 0xFCU);
    }
}

static void dwc3_wait_halt(uint8_t want_halted) MS_NONBANKED
{
    uint16_t retries;
    uint8_t halted;

    for (retries = 500U; retries > 0U; retries--) {
        halted = ((dwc3_read32(DWC3_DSTS) & DWC3_DSTS_DEVCTRLHLT) != 0UL) ? 1U : 0U;
        if (halted == want_halted)
            break;
        if (want_halted != 0U) {
            /* Ack any late events so GEVNTCOUNT0 > 0 never blocks DEVCTRLHLT. */
            dwc3_ack_evts_v2();
        }
        delay_units(1U);
    }
}

void dwc3_disconnect(void)
{
    uint8_t need_settle;

    need_settle = ((dwc.eps[DWC3_EP_AUDIO_IN].flags
#if MS_IS_S_SERIES && MS_UAC_OUT
                    | dwc.eps[DWC3_EP_AUDIO_OUT].flags
#endif
                    | dwc.eps[DWC3_EP_HID_IN].flags)
                   & DWC3_EP_TRANSFER_STARTED) ? 1U : 0U;
    dwc3_disable_all_eps();
    if (need_settle != 0U)
        delay_units(200U);
    dwc3_ack_evts_v2();
    dwc3_dctl_clr(DWC3_DCTL_RUN_STOP | DWC3_DCTL_KEEP_CONNECT);
    dwc3_wait_halt(1U);
}

struct dwc3_w16_op {
    uint16_t addr;
    uint16_t val;
};

static const __code struct dwc3_w16_op dwc3_v2_w16_ops[] = {
    { DWC3_GEVNTADRLO0,  DMA_EVENT_BUF },
    { DWC3_GEVNTADRHI0,  0U },
    { DWC3_GEVNTSIZ0,    DMA_EVENT_BUF_LEN },
    { DWC3_GEVNTCOUNT0,  0U },
    { DWC3_GUSB2PHYCFG0, 0x140FU },
};

static __xdata uint32_t dwc3_tmp32;

static void dwc3_rmw_b(uint16_t addr, uint8_t ofs, uint8_t clr, uint8_t set) MS_NONBANKED
{
    volatile __xdata uint8_t *p = ((volatile __xdata uint8_t *)&dwc3_tmp32) + ofs;

    dwc3_tmp32 = dwc3_read32(addr);
    *p = (*p & (uint8_t)~clr) | set;
    dwc3_write32(addr, dwc3_tmp32);
}

uint8_t dwc3_core_soft_reset(void) MS_NONBANKED
{
    uint16_t retries;

    /* Clear PHY suspend bits before core soft reset (Linux drivers/usb/dwc3/core.c). */
    dwc3_rmw_b(DWC3_GUSB3PIPECTL0, 2U, 0x02U, 0U);
    dwc3_rmw_b(DWC3_GUSB2PHYCFG0, 0U, 0x40U, 0U);
    dwc3_rmw_b(DWC3_DCTL, 3U, 0U, 0x40U);
    for (retries = 1000U; retries > 0U; retries--) {
        if ((dwc3_read32(DWC3_DCTL) & DWC3_DCTL_CSFTRST) == 0UL)
            return 0U;
        delay_units(1U);
    }
    return 1U;
}

static const __code struct reg8_op dwc3_v2_glue_seq[] = {
    REG8_SET(REG_USB_RST_CTL, 0x03U),
    REG8_W(REG_USB_PHY_F209, 0x02U),
    REG8_W(REG_USB_PHY_F221, 0x03U),
#if !MS_IS_S_SERIES
    REG8_W(REG_USB_PHY_F20E, 0x08U),
    REG8_CLR(REG_USB_RST_CTL, 0x01U),
    REG8_SET(REG_USB_RST_CTL, 0x01U),
#endif
};

static const __code struct reg8_op dwc3_v2_tail_seq[] = {
    REG8_W(REG_USB_GLUE_F082,   0x00U),
    REG8_W(REG_USB_STARTUP_WIN, 0x3FU),
    REG8_W(REG_USB_GLUE_F215,   0x01U),
    REG8_W(REG_ISO_PKT_SIZE16,  0x00U),
#if MS_IS_S_SERIES
    REG8_SET(REG_SBLK_F73C,     0x02U),
    REG8_SET(REG_SBLK_F73D,     0x03U),
#endif
};

uint8_t dwc3_init(void)
{
    uint8_t i;

    /* Reset software state (preserve XRAM_REENUM_FLAG untouched). */
    xzero((volatile __xdata uint8_t *)&dwc, (uint8_t)sizeof(dwc));
    dwc.ep0state = EP0_SETUP_PHASE;

    reg_apply_seq(dwc3_v2_glue_seq, REG_SEQ_LEN(dwc3_v2_glue_seq));

    dwc.num_eps = (uint8_t)((dwc3_read32(DWC3_GHWPARAMS3) >> 12) & 0x3FUL);
    if (dwc.num_eps == 0U || dwc.num_eps > DWC3_MAX_EPS)
        dwc.num_eps = DWC3_MAX_EPS;

    if (dwc3_core_soft_reset() != 0U)
        return 1U;

    for (i = 0U; i < (uint8_t)(sizeof(dwc3_v2_w16_ops) / sizeof(dwc3_v2_w16_ops[0])); i++)
        dwc3_write32(dwc3_v2_w16_ops[i].addr, (uint32_t)dwc3_v2_w16_ops[i].val);
    dwc3_rmw_b(DWC3_GUCTL2, 1U, 0U, 0x40U);
    dwc3_rmw_b(DWC3_GUCTL1, 0U, 0x02U, 0U);
    dwc3_rmw_b(DWC3_GCTL, 1U, 0x30U, 0x20U);
    dwc3_rmw_b(DWC3_DCFG, 0U, 0x07U, 0x04U);

    dwc.eps[0].trb_dma = DMA_EP0_TRB;
    dwc.eps[0].maxpacket = 64U;
    dwc.eps[1].trb_dma = DMA_EP0_TRB;
    dwc.eps[1].maxpacket = 64U;
    dwc.eps[DWC3_EP_HID_IN].trb_dma = DMA_EP9_TRB;
    dwc.eps[DWC3_EP_HID_IN].maxpacket = 64U;
    dwc.eps[DWC3_EP_HID_IN].type = 3U;
    dwc.eps[DWC3_EP_HID_IN].binterval = 8U;

    dwc.speed = USB_SPEED_HIGH;

    /* Configure EP0 resources, SETUP TRB, and DEVTEN before asserting RUN_STOP. */
    dwc3_ep_cmd0(0U, DWC3_DEPCMD_DEPSTARTCFG);
    for (i = 0U; i < dwc.num_eps; i++)
        (void)dwc3_send_ep_cmd(i, DWC3_DEPCMD_SETTRANSFRESOURCE, 1UL, 0UL);

    dwc3_ep0_set_config(0U, DWC3_DEPCFG_ACTION_INIT);
    dwc3_ep0_set_config(1U, DWC3_DEPCFG_ACTION_INIT);
    dwc3_write32(DWC3_DALEPENA, DWC3_DALEPENA_EP0);

    dwc3_ep0_out_start();
    dwc3_write32(DWC3_DEVTEN, DWC3_DEVTEN_MASK);

    dwc3_rmw_b(DWC3_DCTL, 2U, 0x08U, 0U);
    dwc3_rmw_b(DWC3_DCTL, 3U, 0U, 0x80U);
    dwc3_wait_halt(0U);

    /* Enable GUSB3PIPECTL SUSPHY only after RUN_STOP unhalts the core. */
    dwc3_rmw_b(DWC3_GUSB3PIPECTL0, 3U, 0U, 0x01U);
#if !MS_IS_S_SERIES
    dwc3_rmw_b(DWC3_GUSB3PIPECTL0, 2U, 0U, 0x02U);
#endif

    reg_apply_seq(dwc3_v2_tail_seq, REG_SEQ_LEN(dwc3_v2_tail_seq));

    return 0U;
}
#endif /* !MS_BANKED */
