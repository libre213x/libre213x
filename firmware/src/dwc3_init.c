/* SPDX-License-Identifier: GPL-2.0-only */
/* Boot-only DWC3 and USB descriptor initialization placed in BANK1 on S-series
 * banked builds (never reachable from usb_isr, frees ~2 KiB of HOME headroom). */

#include "ms213x.h"
#include "reg_sys.h"
#include "config.h"

#if MS_BANKED

#include "board.h"
#include "irq.h"
#include "cfg.h"
#include "spi.h"
#include "reg_ops.h"
#include "dwc3.h"
#include "usb.h"
#include "usb_desc.h"
#include "hid.h"
#include "uvc.h"
#include "uac.h"
#include "audio.h"
#include "video.h"
#include "hdmi_rx.h"
#include "nosig_overlay.h"

#define FLASH_SERIAL_ADDR               0x018040UL

static __xdata uint8_t serial_tmp[32];

#define DWC3_DCTL_KEEP_CONNECT          (1UL << 19)
#define DWC3_DCTL_CSFTRST               (1UL << 30)
#define DWC3_DCTL_RUN_STOP              (1UL << 31)
#define DWC3_DSTS_DEVCTRLHLT            (1UL << 22)
#define DWC3_DEVTEN_MASK                0x00000C56UL
#define DWC3_DALEPENA_ALL               0x0000FFFFUL

struct dwc3_reg_op {
    uint16_t addr;
    uint32_t clr;
    uint32_t set;
};

static const __code struct dwc3_reg_op dwc3_pre_rst_ops[] = {
    { DWC3_GUSB3PIPECTL0, DWC3_GUSB3PIPECTL_SUSPHY, 0UL },
    { DWC3_GUSB2PHYCFG0,  DWC3_GUSB2PHYCFG_SUSPHY,  0UL },
    { DWC3_DCTL,          0UL,                      DWC3_DCTL_CSFTRST },
};

static const __code struct dwc3_reg_op dwc3_init_ops[] = {
    { DWC3_GEVNTADRLO0,  0xFFFFFFFFUL, (uint32_t)DMA_EVENT_BUF },
    { DWC3_GEVNTADRHI0,  0xFFFFFFFFUL, 0UL },
    { DWC3_GEVNTSIZ0,    0xFFFFFFFFUL, (uint32_t)DMA_EVENT_BUF_LEN },
    { DWC3_GEVNTCOUNT0,  0xFFFFFFFFUL, 0UL },
    { DWC3_GUCTL2,       0UL,          0x00004000UL },
    { DWC3_GUSB2PHYCFG0, 0xFFFFFFFFUL, 0x0000140FUL },
    { DWC3_GUCTL1,       0x00000002UL, 0UL },
    { DWC3_GCTL,         3UL << 12,    2UL << 12 },
    { DWC3_DCFG,         7UL,          4UL },
};

static const __code struct dwc3_reg_op dwc3_run_op = {
    DWC3_DCTL, DWC3_DCTL_KEEP_CONNECT, DWC3_DCTL_RUN_STOP
};

static const __code struct dwc3_reg_op dwc3_post_ep_ops[] = {
    { DWC3_DALEPENA,      0xFFFFFFFFUL, DWC3_DALEPENA_ALL },
    { DWC3_DEVTEN,        0xFFFFFFFFUL, DWC3_DEVTEN_MASK },
    /* S-series sets REQP1P2P3 only (no SUSPHY bit 17). */
    { DWC3_GUSB3PIPECTL0, 0UL,          0x01000000UL },
};

static const __code struct reg8_op dwc3_s_glue_seq[] = {
    REG8_SET(REG_USB_RST_CTL, 0x03U),
    REG8_W(REG_USB_PHY_F209,  0x02U),
    REG8_W(REG_USB_PHY_F221,  0x03U),
};

static const __code struct reg8_op dwc3_s_tail_seq[] = {
    REG8_W(REG_USB_GLUE_F082,   0x00U),
    REG8_W(REG_USB_STARTUP_WIN, 0x3FU),
    REG8_W(REG_USB_GLUE_F215,   0x01U),
    REG8_W(REG_ISO_PKT_SIZE16,  0x00U),
    REG8_SET(REG_SBLK_F73C,     0x02U),
    REG8_SET(REG_SBLK_F73D,     0x03U),
};

static __xdata struct dwc3_reg_op dwc3_op_cur;

static void dwc3_apply_one(void) MS_SAMEBANK
{
    uint32_t v;

    if (dwc3_op_cur.clr == 0xFFFFFFFFUL) {
        v = dwc3_op_cur.set;
    } else {
        v = (dwc3_read32(dwc3_op_cur.addr) & ~dwc3_op_cur.clr) | dwc3_op_cur.set;
    }
    dwc3_write32(dwc3_op_cur.addr, v);
}

static void dwc3_apply_seq(const __code struct dwc3_reg_op *op, uint8_t n) MS_SAMEBANK
{
    while (n-- != 0U) {
        xcopy_code((volatile __xdata uint8_t *)&dwc3_op_cur,
                   (const __code uint8_t *)op, (uint8_t)sizeof(dwc3_op_cur));
        dwc3_apply_one();
        op++;
    }
}

static void dwc3_dalepena_or(uint8_t bit_mask) MS_SAMEBANK
{
    dwc3_op_cur.addr = DWC3_DALEPENA;
    dwc3_op_cur.clr  = 0UL;
    dwc3_op_cur.set  = (uint32_t)bit_mask;
    dwc3_apply_one();
}

uint8_t dwc3_init(void)
{
    uint16_t retries;
    uint8_t i;

    /* Reset software state (preserve XRAM_REENUM_FLAG untouched). */
    xzero((volatile __xdata uint8_t *)&dwc, (uint8_t)sizeof(dwc));
    dwc.ep0state = EP0_SETUP_PHASE;

    reg_apply_seq(dwc3_s_glue_seq, REG_SEQ_LEN(dwc3_s_glue_seq));

    dwc.num_eps = (uint8_t)((dwc3_read32(DWC3_GHWPARAMS3) >> 12) & 0x3FUL);
    if (dwc.num_eps == 0U || dwc.num_eps > DWC3_MAX_EPS)
        dwc.num_eps = DWC3_MAX_EPS;

    /* Clear PHY suspend bits before core soft reset (Linux drivers/usb/dwc3/core.c). */
    dwc3_apply_seq(dwc3_pre_rst_ops, REG_SEQ_LEN(dwc3_pre_rst_ops));
    for (retries = 1000U; retries > 0U; retries--) {
        if ((dwc3_read32(DWC3_DCTL) & DWC3_DCTL_CSFTRST) == 0UL)
            break;
        delay_units(1U);
    }
    if (retries == 0U)
        return 1U;

    dwc3_apply_seq(dwc3_init_ops, REG_SEQ_LEN(dwc3_init_ops));

    dwc.eps[0].trb_dma = DMA_EP0_TRB;
    dwc.eps[0].maxpacket = 64U;
    dwc.eps[1].trb_dma = DMA_EP0_TRB;
    dwc.eps[1].maxpacket = 64U;
    dwc.eps[DWC3_EP_HID_IN].trb_dma = DMA_EP9_TRB;
    dwc.eps[DWC3_EP_HID_IN].maxpacket = 64U;
    dwc.eps[DWC3_EP_HID_IN].type = 3U;
    dwc.eps[DWC3_EP_HID_IN].binterval = 10U;

    dwc.speed = USB_SPEED_HIGH;
    dwc3_apply_seq(&dwc3_run_op, 1U);
    for (retries = 5000U; retries > 0U; retries--) {
        if ((dwc3_read32(DWC3_DSTS) & DWC3_DSTS_DEVCTRLHLT) == 0UL)
            break;
    }

    (void)dwc3_send_ep_cmd(0U, DWC3_DEPCMD_DEPSTARTCFG, 0UL, 0UL);
    for (i = 0U; i < dwc.num_eps; i++)
        (void)dwc3_send_ep_cmd(i, DWC3_DEPCMD_SETTRANSFRESOURCE, 1UL, 0UL);

    dwc3_ep0_set_config(0U, DWC3_DEPCFG_ACTION_INIT);
    dwc3_dalepena_or(1U);
    dwc3_ep0_set_config(1U, DWC3_DEPCFG_ACTION_INIT);
    dwc3_dalepena_or(2U);

    dwc3_ep0_out_start();
    dwc3_apply_seq(dwc3_post_ep_ops, REG_SEQ_LEN(dwc3_post_ep_ops));

    reg_apply_seq(dwc3_s_tail_seq, REG_SEQ_LEN(dwc3_s_tail_seq));

    return 0U;
}

static uint8_t load_boot_str(uint16_t xaddr, __xdata uint8_t *dst) MS_SAMEBANK
{
    const __xdata uint8_t *src = &XBYTE[xaddr];
    uint8_t n = *src++;
    uint8_t i;
    uint8_t ch;

    if (n < 2U || n > 16U)
        return 0U;
    for (i = 1U; i < n; i++) {
        ch = src[i - 1U];
        if (ch < 0x20U || ch > 0x7EU)
            return 0U;
    }
    *dst++ = (uint8_t)(n << 1);
    *dst++ = 0x03U;
    while (--n != 0U) {
        *dst++ = *src++;
        *dst++ = 0x00U;
    }
    return 1U;
}

static void patch_vid_pid(uint16_t xaddr, uint8_t ofs) MS_SAMEBANK
{
    uint8_t hi = XBYTE[xaddr];
    uint8_t lo = XBYTE[xaddr + 1U];

    if (hi != 0xFFU || lo != 0xFFU) {
        dev_desc_ss[ofs]      = lo;
        dev_desc_ss[ofs + 1U] = hi;
        dev_desc_hs[ofs]      = lo;
        dev_desc_hs[ofs + 1U] = hi;
    }
}

static uint8_t is_ascii_digits(const __xdata uint8_t *p, uint8_t n) MS_SAMEBANK
{
    while (n-- > 0U) {
        uint8_t c = *p++;
        if (c < '0' || c > '9')
            return 0U;
    }
    return 1U;
}

#if MS_ENABLE_SPI_UID
static uint8_t spi_read_uid(__xdata uint8_t *dst) MS_SAMEBANK
{
    uint8_t i;
    uint8_t or_lo = 0U;
    uint8_t and_lo = 0xFFU;
    uint8_t or_hi = 0U;
    uint8_t and_hi = 0xFFU;

    /* Release continuous-read / QPI mode before JEDEC 0x4B. */
    P2_2 = 0;
    for (i = 0U; i < 8U; i++)
        (void)spi_xfer_byte(0xFFU);
    P2_2 = 1;
    NOP();
    NOP();
    NOP();
    NOP();

    P2_2 = 0;
    (void)spi_xfer_byte(0x4BU);
    for (i = 0U; i < 4U; i++)
        (void)spi_xfer_byte((i == 3U) ? 0xFFU : 0x00U);
    for (i = 0U; i < 16U; i++) {
        uint8_t b = spi_xfer_byte(0xFFU);
        *dst++ = b;
        if (i < 8U) {
            or_lo |= b;
            and_lo &= b;
        } else {
            or_hi |= b;
            and_hi &= b;
        }
    }
    P2_2 = 1;
    if (or_hi == 0U || and_hi == 0xFFU)
        return (or_lo != 0U && and_lo != 0xFFU) ? 8U : 0U;
    return 16U;
}
#endif

static void fill_utf16_serial(uint8_t len, uint8_t rev_hs) MS_SAMEBANK
{
    uint8_t i;
    uint8_t o = 2U;
    uint8_t r = len;

    str_serial_ss[0] = (uint8_t)(2U + (len << 1));
    str_serial_ss[1] = 0x03U;
    str_serial_hs[0] = str_serial_ss[0];
    str_serial_hs[1] = 0x03U;
    for (i = 0U; i < len; i++) {
        r--;
        str_serial_ss[o] = serial_tmp[i];
        str_serial_ss[o + 1U] = 0x00U;
        str_serial_hs[o] = serial_tmp[rev_hs ? r : i];
        str_serial_hs[o + 1U] = 0x00U;
        o += 2U;
    }
}

void usb_descriptors_init(void)
{
    uint8_t i;

    usb_desc_unpack();

    if (recovery_mode) {
        /* Recovery mode ignores flash header VID/PID/product and uses fixed strings. */
        xcopy(dev_desc_ss, DEV_DESC_REC_SS, 18U);
        xcopy(dev_desc_hs, DEV_DESC_REC_HS, 18U);
        xcopy(str_product, STR_PROD_RECOVERY, STR_PROD_RECOVERY_LEN);
#if MS_HAS_HDMI_TX || (MS_DEMO_HOOKS && (MS_CPU_MHZ >= 48U))
        str_product[12] = '1';
#endif
        xcopy(str_serial_ss, STR_SERIAL_RECOVERY, 18U);
        xcopy(str_serial_hs, STR_SERIAL_RECOVERY, 18U);
        return;
    }

    xcopy_code(dev_desc_ss, DEV_DESC_SS_INIT, 18U);
    xcopy_code(dev_desc_hs, DEV_DESC_HS_INIT, 18U);

    /* Apply optional BE16 VID/PID overrides from read-only boot header mirror. */
    patch_vid_pid(XRAM_BOOT_HDR_VID, 8U);
    patch_vid_pid(XRAM_BOOT_HDR_PID, 10U);

    /* Product string from X:0x1FE0 (length byte includes itself, 2..16). */
    if (load_boot_str(XRAM_BOOT_HDR_VIDEO_STR, str_product) == 0U) {
        xcopy(str_product, STR_PROD_DEFAULT, STR_PROD_DEFAULT_LEN);
#if MS_HAS_HDMI_TX || (MS_DEMO_HOOKS && (MS_CPU_MHZ >= 48U))
        str_product[12] = '1';
#endif
    }

    /* Audio function string from X:0x1FF0, fallback USB3/USB2 Digital Audio. */
    if (load_boot_str(XRAM_BOOT_HDR_AUDIO_STR, str_audio_ss) != 0U) {
        xcopy(str_audio_hs, str_audio_ss, str_audio_ss[0]);
    } else {
        xcopy(str_audio_ss, STR_AUDIO_SS_DEFAULT, STR_AUDIO_SS_DEFAULT_LEN);
        xcopy(str_audio_hs, STR_AUDIO_HS_DEFAULT, STR_AUDIO_HS_DEFAULT_LEN);
    }

    if (is_ascii_digits(cfg_live.serial_override, 8U) != 0U) {
        xcopy(serial_tmp, cfg_live.serial_override, 8U);
        fill_utf16_serial(8U, 0U);
        return;
    }

    /* Read-only 16-byte ASCII decimal serial at 0x018040; fallback if blank/non-digit. */
    spi_read(FLASH_SERIAL_ADDR, 16U, serial_tmp);
    if (is_ascii_digits(serial_tmp, 16U) != 0U) {
#if MS_UAC_6CH
        /* Perturb last digit (+1 for 16-bit 6ch, +2 for 24-bit 6ch) to bust Windows cache. */
        {
            uint8_t d = (uint8_t)(serial_tmp[15] + (MS_UAC_6CH_24BIT ? 2U : 1U));
            serial_tmp[15] = (d > '9') ? (uint8_t)(d - 10U) : d;
        }
#endif
        fill_utf16_serial(16U, 0U);
#if MS_ENABLE_SPI_UID
    } else if ((i = spi_read_uid(serial_tmp)) != 0U) {
        uint8_t nchars = (uint8_t)(i << 1);
#if MS_UAC_6CH
        /* Perturb last hex nibble (+1 for 16-bit 6ch, +2 for 24-bit 6ch) to bust Windows cache. */
        i--;
        serial_tmp[i] = (uint8_t)((serial_tmp[i] & 0xF0U)
            | ((serial_tmp[i] + (MS_UAC_6CH_24BIT ? 2U : 1U)) & 0x0FU));
#endif
        i = nchars;
        while (i > 0U) {
            uint8_t c;
            i--;
            c = serial_tmp[i >> 1];
            c = ((i & 1U) == 0U) ? (uint8_t)(c >> 4) : (uint8_t)(c & 0x0FU);
            serial_tmp[i] = (c < 10U) ? (uint8_t)(c + '0') : (uint8_t)(c + ('A' - 10U));
        }
        fill_utf16_serial(nchars, 0U);
#endif
    } else {
        xcopy(serial_tmp, STR_SERIAL_FALLBACK, 8U);
#if MS_UAC_6CH
        {
            uint8_t d = (uint8_t)(serial_tmp[7] + (MS_UAC_6CH_24BIT ? 2U : 1U));
            serial_tmp[7] = (d > '9') ? (uint8_t)(d - 10U) : d;
        }
#endif
        fill_utf16_serial(8U, 1U);
    }
}

static void dwc3_ack_evts(void) MS_SAMEBANK
{
    uint16_t pending = (uint16_t)dwc3_read32(DWC3_GEVNTCOUNT0);

    if (pending != 0U) {
        dwc3_write32(DWC3_GEVNTCOUNT0, 0x80000000UL | (uint32_t)pending);
        dwc.evt_ofs = (uint8_t)((dwc.evt_ofs + pending) & 0xFCU);
    }
}

void dwc3_disconnect(void)
{
    uint16_t retries;
    uint8_t need_settle = ((dwc.eps[DWC3_EP_AUDIO_IN].flags
#if MS_IS_S_SERIES && MS_UAC_OUT
                            | dwc.eps[DWC3_EP_AUDIO_OUT].flags
#endif
                            | dwc.eps[DWC3_EP_HID_IN].flags)
                           & DWC3_EP_TRANSFER_STARTED) ? 1U : 0U;

    dwc3_disable_all_eps();
    if (need_settle != 0U)
        delay_units(200U);
    dwc3_ack_evts();
    dwc3_dctl_clr(DWC3_DCTL_RUN_STOP | DWC3_DCTL_KEEP_CONNECT);
    for (retries = 500U; retries > 0U; retries--) {
        if ((dwc3_read32(DWC3_DSTS) & DWC3_DSTS_DEVCTRLHLT) != 0UL)
            break;
        dwc3_ack_evts();
        delay_units(1U);
    }
}

void usb_reenumerate(void)
{
    uint8_t need_video_stop;

    wait_ep0_idle();

    if (!recovery_mode) {
        EA = 0;
        uac_on_reset();
        uvc_on_reset();
        dwc3_disable_all_eps();
        need_video_stop = (video_running != 0U) ? 1U : 0U;
        if (video_stop_pending != 0U) {
            video_stop_pending = 0U;
            need_video_stop = 1U;
        }
        video_running = 0U;
        EA = 1;

        delay_units(200U);
        audio_mute_update();
        audio_s_apply_alt();
#if MS_UAC_OUT
        audio_s_apply_out_alt();
#endif
        if (need_video_stop != 0U) {
            video_path_stop();
        } else {
            overlay_exit();
        }
    }

    EA = 0;
    reenum_pending = 0;
    XBYTE[XRAM_REENUM_FLAG] = 0U;
    if (!recovery_mode) {
        uac_on_reset();
        uvc_on_reset();
    }
    dwc3_disconnect();
    recovery_mode = hid_only;
    if (recovery_mode)
        boot_guard_disarm();
    EA = 1;
#if MS_DEMO_HOOKS && MS_DEMO_PLL_BOOST
    if (recovery_mode && cpu_mhz > 48U)
        demo_cpu_restore_48mhz();
#endif

    usb_pulloff_wait();

    EA = 0;
    hid_reset_xfer();
    cfg_init();
    EA = 1;
    {
        uint8_t prev_sig = 0U;

        if (!recovery_mode) {
            prev_sig = signal_present;
            spi_ensure_ready();
            nvs_boot_load();
        }
        usb_descriptors_init();
        EA = 0;
        if (!recovery_mode) {
            uvc_init();
            signal_present = prev_sig;
        }
        (void)dwc3_init();
        usb_idle_elapsed = 0U;
        EA = 1;
    }
}

#endif /* MS_BANKED */
