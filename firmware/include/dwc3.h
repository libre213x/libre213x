/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef DWC3_H
#define DWC3_H

#include <stdint.h>
#include "config.h"

#define DWC3_GCTL                       0xC110U
#define DWC3_GUCTL1                     0xC11CU
#define DWC3_GHWPARAMS3                 0xC14CU
#define DWC3_GUCTL2                     0xC19CU
#define DWC3_GUSB2PHYCFG0               0xC200U
#define DWC3_GUSB2PHYCFG_SUSPHY         (1UL << 6)
#define DWC3_GUSB3PIPECTL0              0xC2C0U
#define DWC3_GUSB3PIPECTL_SUSPHY        (1UL << 17)
#define DWC3_GEVNTADRLO0                0xC400U
#define DWC3_GEVNTADRHI0                0xC404U
#define DWC3_GEVNTSIZ0                  0xC408U
#define DWC3_GEVNTCOUNT0                0xC40CU
#define DWC3_DCFG                       0xC700U
#define DWC3_DCTL                       0xC704U
#define DWC3_DEVTEN                     0xC708U
#define DWC3_DSTS                       0xC70CU
#define DWC3_DALEPENA                   0xC720U
#define DWC3_DEP_BASE(ep)               ((uint16_t)(0xC800U + ((uint16_t)(ep) << 4)))
enum dwc3_depcmd_off {
    DWC3_DEPCMDPAR2 = 0x00,
    DWC3_DEPCMDPAR1 = 0x04,
    DWC3_DEPCMDPAR0 = 0x08,
    DWC3_DEPCMD     = 0x0C,
};

/* Controller Window B private DMA RAM layout (16-bit offsets, never C pointers) */
#define DMA_VIDEO_A                     0x0000U
#if MS_IS_S_SERIES
/* S-series moves HID IN to 0xE400 (avoids AUD_IN_DMA 0xE800..0xEFFF) and
 * EP0 IN to 0xF000 (or 0xDC00 when UAC OUT uses 0xF000..0xF7FF). */
#define DMA_VIDEO_B                     0x7400U
#define DMA_HID_IN_BUF                  0xE400U
#define DMA_AUD_IN_A                    0xE800U
#define DMA_AUD_IN_B                    0xEC00U
#define DMA_AUD_IN_RING_LEN             0x0800U
#if MS_UAC_OUT
#define DMA_EP0_IN_BUF                  0xDC00U
#define DMA_AUD_OUT_A                   0xF000U
#define DMA_AUD_OUT_B                   0xF400U
#define DMA_AUD_OUT_RING_LEN            0x0800U
#define DMA_AUD_OUT_PKT_LEN             0x00C0U
#define DMA_EP4_TRB                     0xF890U
#define DMA_EP4_TRB1                    0xF8A0U
#define DMA_EP4_LINK_TRB                0xF8B0U
#else
#define DMA_EP0_IN_BUF                  0xF000U
#endif
#else
#define DMA_VIDEO_B                     0x7800U
#define DMA_HID_IN_BUF                  0xEC00U
#define DMA_AUD_IN_A                    0xF000U
#define DMA_AUD_IN_B                    0xF200U
#define DMA_AUD_IN_RING_LEN             0x0400U
#define DMA_EP0_IN_BUF                  0xF400U
#endif
#define DMA_AUD_IN_PKT_LEN              0x00C0U
#define DMA_EP0_TRB                     0xF800U
#define DMA_EP5_TRB                     0xF8C0U
#define DMA_EP5_TRB1                    0xF8D0U
#define DMA_EP5_LINK_TRB                0xF8E0U
#define DMA_EP7_TRB                     0xF920U
#define DMA_EP7_TRB1                    0xF930U
#define DMA_EP7_LINK_TRB                0xF940U
#define DMA_EP9_TRB                     0xF950U
#define DMA_EP9_LINK_TRB                0xF960U
#define DMA_EVENT_BUF                   0xFA00U
#define DMA_EVENT_BUF_LEN               0x0100U
#define DMA_EP0_OUT_BUF                 0xFB00U
#define DMA_HID_BULK_OUT                0x0000U
#define DMA_HID_BULK_IN                 0x4000U

/* DWC3 speeds (Linux enum values) */
enum usb_speed {
    USB_SPEED_UNKNOWN = 0,
    USB_SPEED_FULL    = 2,
    USB_SPEED_HIGH    = 3,
    USB_SPEED_SUPER   = 5,
};

enum usb_dev_state {
    USB_STATE_DEFAULT    = 0,
    USB_STATE_ADDRESS    = 1,
    USB_STATE_CONFIGURED = 2,
};

enum dwc3_ep0_phase {
    EP0_SETUP_PHASE  = 1,
    EP0_DATA_PHASE   = 2,
    EP0_STATUS_PHASE = 3,
};

enum dwc3_ep_slot {
    DWC3_MAX_EPS      = 10,
    DWC3_EP_AUDIO_OUT = 4,
    DWC3_EP_AUDIO_IN  = 5,
    DWC3_EP_VIDEO_IN  = 7,
    DWC3_EP_HID_IN    = 9,
};

enum dwc3_ep_flag {
    DWC3_EP_ENABLED              = 0x01,
    DWC3_EP_STALL                = 0x02,
    DWC3_EP_TRANSFER_STARTED     = 0x04,
    DWC3_EP_END_TRANSFER_PENDING = 0x08,
};

#define DWC3_DEPCMD_SETEPCONFIG         0x01UL
#define DWC3_DEPCMD_SETTRANSFRESOURCE   0x02UL
#define DWC3_DEPCMD_SETSTALL            0x04UL
#define DWC3_DEPCMD_CLEARSTALL          0x05UL
#define DWC3_DEPCMD_STARTTRANSFER       0x06UL
#define DWC3_DEPCMD_UPDATETRANSFER      0x07UL
#define DWC3_DEPCMD_ENDTRANSFER         0x08UL
#define DWC3_DEPCMD_DEPSTARTCFG         0x09UL
#define DWC3_DEPCMD_CMDIOC              (1UL << 8)
#define DWC3_DEPCMD_CMDACT              (1UL << 10)
#define DWC3_DEPCMD_HIPRI_FORCERM       (1UL << 11)
#define DWC3_DEPCMD_CLEARPENDIN         (1UL << 11)
#define DWC3_DEPCMD_PARAM(x)            ((uint32_t)(x) << 16)

#define DWC3_DEPCFG_ACTION_INIT         (0UL << 30)
#define DWC3_DEPCFG_ACTION_MODIFY       (2UL << 30)

#define DWC3_TRB_CTRL_NORMAL_NOIOC      0x00000011UL
#define DWC3_TRB_CTRL_NORMAL            0x00000811UL
#define DWC3_TRB_CTRL_ISOC_FIRST        0x00000461UL
#define DWC3_TRB_CTRL_ISOC_OUT_FIRST    0x00000469UL
#define DWC3_TRB_CTRL_LINK              0x00000081UL
#define DWC3_TRB_CTRL_SETUP             0x00000C23UL
#define DWC3_TRB_CTRL_STATUS2           0x00000C33UL
#define DWC3_TRB_CTRL_STATUS3           0x00000C43UL
#define DWC3_TRB_CTRL_DATA              0x00000C53UL

enum dwc3_depevt {
    DWC3_DEPEVT_XFERCOMPLETE   = 1,
    DWC3_DEPEVT_XFERINPROGRESS = 2,
    DWC3_DEPEVT_XFERNOTREADY   = 3,
    DWC3_DEPEVT_EPCMDCMPLT     = 7,
};

enum dwc3_depevt_status {
    DEPEVT_STATUS_CONTROL_DATA   = 1,
    DEPEVT_STATUS_CONTROL_STATUS = 2,
};

enum dwc3_devt {
    DWC3_DEVT_DISCONN     = 0,
    DWC3_DEVT_USBRST      = 1,
    DWC3_DEVT_CONNECTDONE = 2,
    DWC3_DEVT_ULSTCHNG    = 3,
    DWC3_DEVT_WKUP        = 4,
    DWC3_DEVT_EOPF        = 6,
    DWC3_DEVT_OVERFLOW    = 11,
};

struct dwc3_ep {
    uint16_t maxpacket;
    uint16_t trb_dma;
    uint8_t  flags;
    uint8_t  resource_index;
    uint8_t  type;
    uint8_t  binterval;
};

struct dwc3_state {
    struct dwc3_ep eps[DWC3_MAX_EPS];
    uint8_t num_eps;
    uint8_t speed;
    uint8_t usb_state;
    uint8_t ep0state;
    uint8_t evt_ofs;
    uint8_t three_stage;
    uint8_t expect_in;
    uint8_t ep0_stall;
    uint8_t ep0_bulk;
    uint8_t dev_asleep;
    uint8_t aud_exp_strikes;
    uint8_t lpm_u1;
    uint8_t lpm_u2;
    uint8_t test_mode;
    uint8_t test_mode_nr;
    uint8_t ep0_zlp;
#if MS_IS_S_SERIES
    uint8_t aud_xnr_pending;
#endif
    uint8_t aud_reconfig_pending;
#if MS_IS_S_SERIES && MS_UAC_OUT
    uint8_t aud_out_reconfig_pending;
#endif
    uint8_t ep0_status_nrdy;
#if MS_IS_S_SERIES
    uint8_t ep0_had_data_stage;
#endif
};

extern __xdata struct dwc3_state dwc;

/* Window A / Window B 32-bit LE bus helpers */
uint32_t dwc3_read32(uint16_t addr) MS_NONBANKED;
uint16_t dwc3_soffn(void) MS_NONBANKED;
void dwc3_write32(uint16_t addr, uint32_t val) MS_NONBANKED;
uint32_t dma_read32(uint16_t dma_addr) MS_NONBANKED;
void dma_write32(uint16_t dma_addr, uint32_t val) MS_NONBANKED;
void dma_write_xdata(uint16_t dma_addr, const __xdata uint8_t *src, uint16_t len) MS_NONBANKED;
void dma_read_xdata(uint16_t dma_addr, __xdata uint8_t *dst, uint16_t len) MS_NONBANKED;

void dwc3_dctl_write_safe(uint32_t val) MS_NONBANKED;
void dwc3_dctl_clr(uint32_t clr) MS_NONBANKED;
void dwc3_trb(uint16_t trb, uint16_t buf, uint16_t len, uint16_t ctrl) MS_NONBANKED;
void dwc3_link_trb(uint16_t trb, uint16_t target) MS_NONBANKED;
void dwc3_ep0_set_config(uint8_t ep, uint32_t action) MS_NONBANKED;
uint8_t dwc3_send_ep_cmd(uint8_t ep, uint32_t cmd, uint32_t par0, uint32_t par1) MS_NONBANKED;
void dwc3_ep0_out_start(void) MS_NONBANKED;
void dwc3_ep0_stall_and_restart(void) MS_NONBANKED;
void dwc3_ep_set_halt(uint8_t ep, uint8_t halt) MS_NONBANKED;
void dwc3_video_in_enable(void) MS_NONBANKED;
void dwc3_video_in_disable(void) MS_NONBANKED;
void dwc3_video_kick(void) MS_NONBANKED;
void dwc3_audio_in_enable(void) MS_NONBANKED;
void dwc3_audio_in_stop(void) MS_NONBANKED;
void dwc3_audio_in_disable(void) MS_NONBANKED;
void dwc3_audio_in_start(uint16_t cur_uframe) MS_NONBANKED;
#if MS_IS_S_SERIES && MS_UAC_OUT
void dwc3_audio_out_enable(void) MS_NONBANKED;
void dwc3_audio_out_stop(void) MS_NONBANKED;
void dwc3_audio_out_disable(void) MS_NONBANKED;
void dwc3_audio_out_start(uint16_t cur_uframe) MS_NONBANKED;
#endif
void dwc3_hid_in_enable(void) MS_NONBANKED;
void dwc3_hid_in_disable(void) MS_NONBANKED;
void dwc3_on_configured(void) MS_NONBANKED;
void dwc3_disable_all_eps(void) MS_NONBANKED;
void dwc3_disconnect(void);
#if !MS_BANKED
uint8_t dwc3_core_soft_reset(void) MS_NONBANKED;
#endif
uint8_t dwc3_init(void);
void dwc3_poll_events(void) MS_NONBANKED;

#endif /* DWC3_H */
