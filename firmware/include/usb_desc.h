/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef USB_DESC_H
#define USB_DESC_H

#include <stdint.h>
#include "config.h"
#include "usb_desc_gen.h"

extern const __code uint8_t DEV_DESC_SS_INIT[18];
extern const __code uint8_t DEV_DESC_HS_INIT[18];

#define USB_DESC_TAIL_OFS           (CFG_DESC_SS_LEN + CFG_DESC_HS_LEN)
#define CFG_DESC_BUF_LEN            (USB_DESC_TAIL_OFS + USB_DESC_TAIL_LEN)
extern const __code uint8_t CFG_DESC_LZ[CFG_DESC_LZ_LEN];
extern __xdata uint8_t cfg_desc_buf[CFG_DESC_BUF_LEN];

#define CFG_DESC_RECOVERY_SS        (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_CFG_RECOVERY_SS_OFS])
#define CFG_DESC_RECOVERY_HS        (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_CFG_RECOVERY_HS_OFS])
#define HID_REPORT_VS               (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_HID_VS_OFS])
#define BOS_DESC                    (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_BOS_OFS])
#define DEV_QUAL_DESC               (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_DEV_QUAL_OFS])
#define DEV_QUAL_DESC_REC           (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_DEV_QUAL_REC_OFS])
#define DEV_DESC_REC_SS             (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_DEV_REC_SS_OFS])
#define DEV_DESC_REC_HS             (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_DEV_REC_HS_OFS])
#define STR_LANGID                  (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_LANGID_OFS])
#define STR_MFG                     (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_MFG_OFS])
#define STR_SERIAL_FALLBACK         (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_SER_FB_OFS])
#define STR_SERIAL_RECOVERY         (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_SER_REC_OFS])
#define STR_AUDIO_SS_DEFAULT        (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_AUD_SS_OFS])
#define STR_AUDIO_HS_DEFAULT        (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_AUD_HS_OFS])
#define STR_PROD_DEFAULT            (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_PROD_OFS])
#define STR_PROD_RECOVERY           (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_STR_PROD_REC_OFS])
#if !MS_IS_S_SERIES
#define HID_REPORT_ALT              (&cfg_desc_buf[USB_DESC_TAIL_OFS + USB_TAIL_HID_ALT_OFS])
#endif

#endif /* USB_DESC_H */
