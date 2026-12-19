/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "board.h"
#include "reg_ops.h"
#include "cfg.h"
#include "spi.h"
#include "dwc3.h"
#include "usb.h"
#include "usb_desc.h"
#include "hid.h"
#include "uvc.h"
#include "uac.h"

enum usb_std_req {
    USB_REQ_GET_STATUS        = 0x00,
    USB_REQ_CLEAR_FEATURE     = 0x01,
    USB_REQ_SET_FEATURE       = 0x03,
    USB_REQ_SET_ADDRESS       = 0x05,
    USB_REQ_GET_DESCRIPTOR    = 0x06,
    USB_REQ_GET_CONFIGURATION = 0x08,
    USB_REQ_SET_CONFIGURATION = 0x09,
    USB_REQ_GET_INTERFACE     = 0x0A,
    USB_REQ_SET_INTERFACE     = 0x0B,
    USB_REQ_SET_SEL           = 0x30,
    USB_REQ_SET_ISOCH_DELAY   = 0x31,
};

enum usb_desc_type {
    USB_DT_DEVICE             = 0x01,
    USB_DT_CONFIG             = 0x02,
    USB_DT_STRING             = 0x03,
    USB_DT_DEVICE_QUALIFIER   = 0x06,
    USB_DT_OTHER_SPEED_CONFIG = 0x07,
    USB_DT_BOS                = 0x0F,
    HID_DT_HID                = 0x21,
    HID_DT_REPORT             = 0x22,
};

#if MS_IS_S_SERIES
#define FLASH_SERIAL_ADDR           0x018040UL
#else
#define FLASH_SERIAL_ADDR           0x00FC40UL
#endif

__xdata struct usb_setup_pkt setup;

__xdata uint8_t dev_desc_ss[18];
__xdata uint8_t dev_desc_hs[18];
__xdata uint8_t str_product[36];
__xdata uint8_t str_serial_ss[USB_SERIAL_DESC_CAP];
__xdata uint8_t str_serial_hs[USB_SERIAL_DESC_CAP];
__xdata uint8_t str_audio_ss[38];
__xdata uint8_t str_audio_hs[38];
static __xdata uint8_t ep0_scratch[4];

static __xdata uint16_t lz_si;
static __xdata uint16_t lz_di;
static __xdata uint16_t lz_ref;

static uint8_t lz_get(void) MS_NONBANKED
{
    return CFG_DESC_LZ[lz_si++];
}

void usb_desc_unpack(void) MS_NONBANKED
{
    uint8_t tok;
    uint8_t n;

    lz_si = 0U;
    lz_di = 0U;
    while (lz_di < CFG_DESC_BUF_LEN) {
        tok = lz_get();
        if ((tok & 0x80U) == 0U) {
            n = (uint8_t)(tok + 1U);
            do {
                cfg_desc_buf[lz_di++] = lz_get();
            } while (--n != 0U);
        } else {
            n = (uint8_t)((tok >> 4) & 0x07U);
            lz_ref = ((uint16_t)(tok & 0x0FU) << 8) | (uint16_t)lz_get();
            n = (n == 7U) ? (uint8_t)(10U + lz_get()) : (uint8_t)(n + 3U);
            do {
                cfg_desc_buf[lz_di++] = cfg_desc_buf[lz_ref++];
            } while (--n != 0U);
        }
    }
#if MS_ENABLE_UVC_XU
#define UVC_XU_BM0_VAL  ((uint8_t)(0xAFU \
    | (MS_SPDIF_CAPABLE ? 0x10U : 0U) \
    | (MS_ASPECT_CAPABLE ? 0x40U : 0U)))
#define UVC_XU_BM1_VAL  ((uint8_t)(0xE7U \
    | (MS_TX_CTRL_CAPABLE ? 0x08U : 0U) \
    | ((MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE) ? 0x10U : 0U)))
#if !(MS_SPDIF_CAPABLE && MS_ASPECT_CAPABLE)
    cfg_desc_buf[CFG_DESC_XU_BM_OFS] = UVC_XU_BM0_VAL;
    cfg_desc_buf[CFG_DESC_SS_LEN + CFG_DESC_XU_BM_OFS] = UVC_XU_BM0_VAL;
#endif
#if !(MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE)
    cfg_desc_buf[CFG_DESC_XU_BM_OFS + 1U] = UVC_XU_BM1_VAL;
    cfg_desc_buf[CFG_DESC_SS_LEN + CFG_DESC_XU_BM_OFS + 1U] = UVC_XU_BM1_VAL;
#endif
#endif
}

#if !MS_BANKED
#if MS_ENABLE_SPI_UID
static __xdata uint8_t serial_tmp[32];
#else
static __xdata uint8_t serial_tmp[16];
#endif
#endif

uint8_t usb_active_hid_if(void) MS_NONBANKED
{
#if MS_IS_S_SERIES && MS_UAC_OUT
    return recovery_mode ? 0U : 5U;
#else
    return recovery_mode ? 0U : 4U;
#endif
}

uint8_t usb_active_num_if(void) MS_NONBANKED
{
#if MS_IS_S_SERIES && MS_UAC_OUT
    return recovery_mode ? 1U : 6U;
#else
    return recovery_mode ? 1U : 5U;
#endif
}

uint8_t usb_disconnecting(void) MS_NONBANKED
{
    if (reenum_pending)
        return 1U;
    if (cold_reset_pending != 0U)
        return 1U;
    return 0U;
}

static uint8_t usb_ep_to_slot(uint8_t ep_addr) MS_NONBANKED
{
    uint8_t num = ep_addr & 0x0FU;
    uint8_t dir = (ep_addr & 0x80U) ? 1U : 0U;

    return (uint8_t)((num << 1) | dir);
}

static void ep0_send_xdata(const __xdata uint8_t *src, uint16_t max_len) MS_NONBANKED
{
    if (setup.wLength > max_len)
        setup.wLength = max_len;
    dma_write_xdata(DMA_EP0_IN_BUF, src, setup.wLength);
}

static void ep0_send_xdata_str(const __xdata uint8_t *s) MS_NONBANKED
{
    ep0_send_xdata(s, s[0]);
}

static void ep0_send_u8(uint8_t v) MS_NONBANKED
{
    ep0_scratch[0] = v;
    dma_write_xdata(DMA_EP0_IN_BUF, ep0_scratch, 1U);
}

#if !MS_BANKED
static uint8_t load_boot_str(uint16_t xaddr, __xdata uint8_t *dst) MS_NONBANKED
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

static void patch_vid_pid(uint16_t xaddr, uint8_t ofs) MS_NONBANKED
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

static uint8_t cfg_has_serial_override(void) MS_NONBANKED
{
    uint8_t i;

    for (i = 0U; i < 8U; i++) {
        if (cfg_live.serial_override[i] < '0' || cfg_live.serial_override[i] > '9')
            return 0U;
    }
    return 1U;
}

static void fill_utf16_serial(uint8_t len, uint8_t rev_hs) MS_NONBANKED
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
#if MS_IS_S_SERIES
    uint8_t all_digits;
#endif
    uint8_t i;

    usb_desc_unpack();

    if (recovery_mode) {
        /* Recovery mode ignores flash header VID/PID/product and uses fixed strings. */
        xcopy(dev_desc_ss, DEV_DESC_REC_SS, 18U);
        xcopy(dev_desc_hs, DEV_DESC_REC_HS, 18U);
        xcopy(str_product, STR_PROD_RECOVERY, STR_PROD_RECOVERY_LEN);
#if MS_HAS_HDMI_TX || (MS_IS_S_SERIES && MS_DEMO_HOOKS && (MS_CPU_MHZ >= 48U))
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
#if MS_HAS_HDMI_TX || (MS_IS_S_SERIES && MS_DEMO_HOOKS && (MS_CPU_MHZ >= 48U))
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

    if (cfg_has_serial_override() != 0U) {
        xcopy(serial_tmp, cfg_live.serial_override, 8U);
#if MS_IS_S_SERIES
        fill_utf16_serial(8U, 0U);
#else
        fill_utf16_serial(8U, 1U);
#endif
        return;
    }

#if MS_IS_S_SERIES
    /* Read-only 16-byte ASCII decimal serial at 0x018040; fallback if blank/non-digit. */
    spi_read(FLASH_SERIAL_ADDR, 16U, serial_tmp);
    all_digits = 1U;
    for (i = 0U; i < 16U; i++) {
        if (serial_tmp[i] < '0' || serial_tmp[i] > '9') {
            all_digits = 0U;
            break;
        }
    }
    if (all_digits != 0U) {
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
#else
    /* Read-only 8-byte serial at 0x00FC40; fallback to SPI UID (when enabled), then fixed string. */
    spi_read(FLASH_SERIAL_ADDR, 8U, serial_tmp);
    if (serial_tmp[0] != 0xFFU) {
        for (i = 0U; i < 8U; i++)
            serial_tmp[i] = (uint8_t)((serial_tmp[i] % 10U) + '0');
        fill_utf16_serial(8U, 1U);
#if MS_ENABLE_SPI_UID
    } else if ((i = spi_read_uid(serial_tmp)) != 0U) {
        uint8_t nchars = (uint8_t)(i << 1);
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
        fill_utf16_serial(8U, 1U);
    }
#endif
}
#endif /* !MS_BANKED */

static void usb_ep0_stall(void) MS_NONBANKED
{
    dwc.ep0_stall = 1U;
}

static uint8_t usb_std_if_ok(uint8_t req_type) MS_NONBANKED
{
    if (setup.bmRequestType != req_type)
        return 0U;
    if (dwc.usb_state != USB_STATE_CONFIGURED)
        return 0U;
    if (setup.wIndex_hi != 0U)
        return 0U;
    if (setup.wIndex_lo >= usb_active_num_if())
        return 0U;
    return 1U;
}

static void handle_get_status(void) MS_NONBANKED
{
    uint8_t st = 0U;
    uint8_t slot;

    if (setup.wValue != 0U || setup.wLength != 2U || dwc.usb_state == USB_STATE_DEFAULT)
        goto stall;

    if (setup.bmRequestType == 0x80U && setup.wIndex == 0U) {
        if (dwc.speed == USB_SPEED_SUPER) {
            if (dwc.lpm_u1 != 0U)
                st |= 0x04U;
            if (dwc.lpm_u2 != 0U)
                st |= 0x08U;
        }
    } else if (usb_std_if_ok(0x81U) != 0U) {
        st = 0U;
    } else if (setup.bmRequestType == 0x82U && setup.wIndex_hi == 0U) {
        slot = usb_ep_to_slot(setup.wIndex_lo);
        if (slot >= dwc.num_eps || !(dwc.eps[slot].flags & DWC3_EP_ENABLED))
            goto stall;
        if (dwc.eps[slot].flags & DWC3_EP_STALL)
            st = 0x01U;
    } else {
    stall:
        usb_ep0_stall();
        return;
    }

    ep0_scratch[0] = st;
    ep0_scratch[1] = 0U;
    ep0_send_xdata(ep0_scratch, 2U);
}

static void handle_feature(uint8_t set) MS_NONBANKED
{
    uint8_t slot;
    uint8_t spd = dwc.speed;
    uint8_t ust = dwc.usb_state;

    if (setup.wLength != 0U)
        goto stall;

    if (setup.bmRequestType == 0x00U) {
        if ((setup.wValue == 48U || setup.wValue == 49U) && setup.wIndex == 0U
            && ust == USB_STATE_CONFIGURED && spd == USB_SPEED_SUPER) {
            /* Track U1/U2 software bits without arming DCTL INITU1ENA/INITU2ENA. */
            if (setup.wValue == 48U)
                dwc.lpm_u1 = set;
            else
                dwc.lpm_u2 = set;
            return;
        } else if (setup.wValue == 2U && set != 0U
                   && spd == USB_SPEED_HIGH
                   && setup.wIndex_lo == 0U
                   && setup.wIndex_hi >= 1U && setup.wIndex_hi <= 5U) {
            dwc.test_mode = 1U;
            dwc.test_mode_nr = setup.wIndex_hi;
            return;
        }
    } else if (setup.bmRequestType == 0x01U) {
        if (setup.wValue == 0U && spd == USB_SPEED_SUPER
            && ust == USB_STATE_CONFIGURED
            && setup.wIndex_lo < usb_active_num_if()
            && (setup.wIndex_hi & 0xFCU) == 0U)
            return;
    } else if (setup.bmRequestType == 0x02U && setup.wValue == 0U && setup.wIndex_hi == 0U) {
        slot = usb_ep_to_slot(setup.wIndex_lo);
        if (slot < 2U) {
            if (set != 0U)
                goto stall;
            return;
        }
        if (slot < dwc.num_eps && (dwc.eps[slot].flags & DWC3_EP_ENABLED)
            && dwc.eps[slot].type != 1U) {
            if (set == 0U && slot == DWC3_EP_VIDEO_IN && !recovery_mode) {
                if (usb_disconnecting() != 0U)
                    goto stall;
                uvc_on_ep7_clear_halt();
            } else {
                dwc3_ep_set_halt(slot, set);
            }
            return;
        }
    }

stall:
    usb_ep0_stall();
}

static void handle_set_address(void) MS_NONBANKED
{
    uint32_t reg;

    if (setup.bmRequestType != 0x00U || setup.wValue >= 0x80U
        || setup.wIndex != 0U || setup.wLength != 0U
        || dwc.usb_state == USB_STATE_CONFIGURED) {
        usb_ep0_stall();
        return;
    }

    reg = dwc3_read32(DWC3_DCFG);
    reg &= ~(0x7FUL << 3);
    reg |= ((uint32_t)setup.wValue_lo << 3);
    dwc3_write32(DWC3_DCFG, reg);
    (void)dwc3_read32(DWC3_DCFG);

    dwc.usb_state = (setup.wValue_lo == 0U) ? USB_STATE_DEFAULT : USB_STATE_ADDRESS;
}

static void handle_get_descriptor(void) MS_NONBANKED
{
    const __xdata uint8_t *xstr;
    uint16_t len;
    uint8_t is_ss = (dwc.speed == USB_SPEED_SUPER) ? 1U : 0U;

    if (setup.bmRequestType == 0x80U) {
        if (setup.wValue_hi != USB_DT_STRING && setup.wValue_lo != 0U)
            goto stall;
        switch (setup.wValue_hi) {
        case USB_DT_DEVICE:
            xstr = is_ss ? dev_desc_ss : dev_desc_hs;
            len = 18U;
            goto send_xdata;

        case USB_DT_OTHER_SPEED_CONFIG:
            if (is_ss != 0U)
                goto stall;
            /* fallthrough */
        case USB_DT_CONFIG:
            if (recovery_mode) {
                if (is_ss != 0U) {
                    xstr = CFG_DESC_RECOVERY_SS;
                    len = CFG_DESC_RECOVERY_SS_LEN;
                } else {
                    xstr = CFG_DESC_RECOVERY_HS;
                    len = CFG_DESC_RECOVERY_HS_LEN;
                }
            } else if (is_ss != 0U) {
                xstr = cfg_desc_buf;
                len = CFG_DESC_SS_LEN;
            } else {
                xstr = &cfg_desc_buf[CFG_DESC_SS_LEN];
                len = CFG_DESC_HS_LEN;
            }
            ep0_send_xdata(xstr, len);
            if (setup.wValue_hi == USB_DT_OTHER_SPEED_CONFIG && setup.wLength >= 2U) {
                ep0_scratch[0] = xstr[0];
                ep0_scratch[1] = USB_DT_OTHER_SPEED_CONFIG;
                ep0_scratch[2] = xstr[2];
                ep0_scratch[3] = xstr[3];
                dma_write_xdata(DMA_EP0_IN_BUF, ep0_scratch, 4U);
            }
            return;

        case USB_DT_STRING:
            if (setup.wValue_lo == 0U) {
                xstr = STR_LANGID;
                goto send_str;
            }
            if (setup.wIndex == 0U)
                goto stall;
            if (setup.wValue_lo == 1U) {
                xstr = STR_MFG;
            } else if (setup.wValue_lo == 2U || setup.wValue_lo == 5U) {
                xstr = str_product;
            } else if (setup.wValue_lo == 3U || setup.wValue_lo == 7U) {
                xstr = is_ss ? str_serial_ss : str_serial_hs;
            } else if (setup.wValue_lo == 4U && !recovery_mode) {
                xstr = is_ss ? str_audio_ss : str_audio_hs;
            } else {
                goto stall;
            }
        send_str:
            ep0_send_xdata_str(xstr);
            return;

        case USB_DT_DEVICE_QUALIFIER:
            if (is_ss != 0U)
                goto stall;
            xstr = recovery_mode ? DEV_QUAL_DESC_REC : DEV_QUAL_DESC;
            len = DEV_QUAL_DESC_LEN;
            goto send_xdata;

        case USB_DT_BOS:
            if (is_ss == 0U)
                goto stall;
            xstr = BOS_DESC;
            len = BOS_DESC_LEN;
            goto send_xdata;

        default:
            goto stall;
        }
    }

    if (setup.bmRequestType == 0x81U) {
        if (setup.wIndex_hi != 0U || setup.wIndex_lo != usb_active_hid_if()
            || setup.wValue_lo != 0U)
            goto stall;
        if (setup.wValue_hi == HID_DT_HID) {
            xstr = recovery_mode ? &CFG_DESC_RECOVERY_SS[18]
                 : is_ss ? &cfg_desc_buf[CFG_DESC_SS_HID_OFS]
                 : &cfg_desc_buf[CFG_DESC_SS_LEN + CFG_DESC_HS_HID_OFS];
            len = 9U;
            goto send_xdata;
        }
        if (setup.wValue_hi == HID_DT_REPORT) {
#if MS_IS_S_SERIES
            /* Unified 54 B numbered Report ID 1 across SS, HS, FS, and recovery. */
            xstr = HID_REPORT_VS;
            len = HID_REPORT_VS_LEN;
#else
            if (recovery_mode) {
                xstr = HID_REPORT_VS;
                len = HID_REPORT_VS_LEN;
            } else {
                xstr = HID_REPORT_ALT;
                len = HID_REPORT_ALT_LEN;
            }
#endif
        send_xdata:
            ep0_send_xdata(xstr, len);
            return;
        }
    }

stall:
    usb_ep0_stall();
}

static void handle_set_configuration(void) MS_NONBANKED
{
    if (setup.bmRequestType != 0x00U || setup.wIndex != 0U || setup.wLength != 0U
        || dwc.usb_state == USB_STATE_DEFAULT || setup.wValue > 1U) {
        usb_ep0_stall();
        return;
    }

    dwc.lpm_u1 = 0U;
    dwc.lpm_u2 = 0U;

    if (setup.wValue == 0U) {
        dwc3_disable_all_eps();
        hid_reset_xfer();
        if (!recovery_mode) {
            uac_on_set_config(0U);
            uvc_on_set_config(0U);
        }
        dwc.usb_state = USB_STATE_ADDRESS;
    } else {
        if (usb_disconnecting() != 0U) {
            usb_ep0_stall();
            return;
        }
        dwc3_dctl_clr((1UL << 9) | (1UL << 10) | (1UL << 11) | (1UL << 12));
        dwc.usb_state = USB_STATE_CONFIGURED;
        dwc3_video_in_enable();
        if (!(dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_ENABLED))
            dwc3_audio_in_enable();
#if MS_IS_S_SERIES && MS_UAC_OUT
        if (!(dwc.eps[DWC3_EP_AUDIO_OUT].flags & DWC3_EP_ENABLED))
            dwc3_audio_out_enable();
#endif
        if (!recovery_mode) {
            uac_on_set_config(1U);
            uvc_on_set_config(1U);
        }
        dwc3_hid_in_enable();
        dwc3_on_configured();
    }
}

static uint8_t usb_class_if_dispatch(uint8_t is_out) MS_NONBANKED
{
    if (dwc.usb_state != USB_STATE_CONFIGURED)
        return 0U;
    if ((setup.bmRequestType & 0x7FU) != 0x21U)
        return 0U;
    if (!recovery_mode) {
        if (setup.wIndex_lo == UVC_IF_VC) {
            if (is_out != 0U)
                uvc_vc_out_complete();
            else
                uvc_vc_setup();
            return 1U;
        }
        if (setup.wIndex_lo == UVC_IF_VS) {
            if (is_out != 0U)
                uvc_vs_out_complete();
            else
                uvc_vs_setup();
            return 1U;
        }
        if (setup.wIndex_lo == UAC_IF_AC) {
            if (is_out != 0U)
                uac_ac_out_complete();
            else
                uac_ac_setup();
            return 1U;
        }
    }
    if (setup.wIndex_hi == 0U && setup.wIndex_lo == usb_active_hid_if()) {
        if (is_out != 0U)
            hid_class_out_complete();
        else
            hid_class_setup();
        return 1U;
    }
    return 0U;
}

void usb_setup_dispatch(void) MS_NONBANKED
{
    uint8_t req_type = setup.bmRequestType & 0x60U;

    if (req_type == 0x00U) {
        switch (setup.bRequest) {
        case USB_REQ_GET_STATUS:
            handle_get_status();
            return;
        case USB_REQ_CLEAR_FEATURE:
            handle_feature(0U);
            return;
        case USB_REQ_SET_FEATURE:
            handle_feature(1U);
            return;
        case USB_REQ_SET_ADDRESS:
            handle_set_address();
            return;
        case USB_REQ_GET_DESCRIPTOR:
            handle_get_descriptor();
            return;
        case USB_REQ_GET_CONFIGURATION:
            if (setup.bmRequestType != 0x80U || setup.wValue != 0U || setup.wIndex != 0U
                || setup.wLength != 1U || dwc.usb_state == USB_STATE_DEFAULT)
                goto stall;
            ep0_send_u8((dwc.usb_state == USB_STATE_CONFIGURED) ? 1U : 0U);
            return;
        case USB_REQ_SET_CONFIGURATION:
            handle_set_configuration();
            return;
        case USB_REQ_GET_INTERFACE:
            if (usb_std_if_ok(0x81U) == 0U || setup.wValue != 0U || setup.wLength != 1U)
                goto stall;
            if (!recovery_mode && setup.wIndex_lo == UAC_IF_AS)
                ep0_send_u8(alt_aud);
#if MS_IS_S_SERIES && MS_UAC_OUT
            else if (!recovery_mode && setup.wIndex_lo == UAC_IF_AS_OUT)
                ep0_send_u8(alt_aud_out);
#endif
            else
                ep0_send_u8(0U);
            return;
        case USB_REQ_SET_INTERFACE:
            if (usb_std_if_ok(0x01U) == 0U || setup.wLength != 0U)
                goto stall;
            if (!recovery_mode && setup.wIndex_lo == UAC_IF_AS) {
                if (setup.wValue_hi != 0U || usb_disconnecting() != 0U)
                    goto stall;
                uac_on_set_interface(setup.wValue_lo);
                return;
            }
#if MS_IS_S_SERIES && MS_UAC_OUT
            if (!recovery_mode && setup.wIndex_lo == UAC_IF_AS_OUT) {
                if (setup.wValue_hi != 0U || usb_disconnecting() != 0U)
                    goto stall;
                uac_on_set_interface_out(setup.wValue_lo);
                return;
            }
#endif
            if (setup.wValue != 0U)
                goto stall;
            return;
        case USB_REQ_SET_SEL:
            if (setup.bmRequestType != 0x00U || setup.wValue != 0U
                || setup.wIndex != 0U || setup.wLength != 6U
                || dwc.speed != USB_SPEED_SUPER
                || dwc.usb_state == USB_STATE_DEFAULT)
                goto stall;
            return;
        case USB_REQ_SET_ISOCH_DELAY:
            if (setup.bmRequestType != 0x00U || setup.wIndex != 0U || setup.wLength != 0U
                || dwc.speed != USB_SPEED_SUPER)
                goto stall;
            return;
        default:
            goto stall;
        }
    }

    if (usb_class_if_dispatch(0U) != 0U)
        return;

stall:
    usb_ep0_stall();
}

void usb_ep0_out_complete(void) MS_NONBANKED
{
    if ((setup.bmRequestType & 0x60U) == 0x00U && setup.bRequest == USB_REQ_SET_SEL) {
        dma_read_xdata(DMA_EP0_OUT_BUF, ep0_scratch, 6U);
        return;
    }

    if (usb_class_if_dispatch(1U) != 0U)
        return;

    usb_ep0_stall();
}
