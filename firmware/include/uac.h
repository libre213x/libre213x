/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef UAC_H
#define UAC_H

#include <stdint.h>
#include "config.h"

#define UAC_IF_AC               2U
#define UAC_IF_AS               3U
#if MS_IS_S_SERIES && MS_UAC_OUT
#define UAC_IF_AS_OUT           4U
#define UAC_ENTITY_IT_OUT       4U
#define UAC_ENTITY_FU_OUT       5U
#define UAC_ENTITY_OT_OUT       6U
#endif
#define UAC_ENTITY_IT           1U
#define UAC_ENTITY_FU           2U
#define UAC_ENTITY_OT           3U

#define UAC_SET_CUR             0x01U
#define UAC_GET_CUR             0x81U
#define UAC_GET_MIN             0x82U
#define UAC_GET_MAX             0x83U
#define UAC_GET_RES             0x84U

#define UAC_FU_MUTE_CONTROL     0x01U

extern volatile __xdata uint8_t alt_aud;
extern volatile __xdata uint8_t host_aud_mute;
extern volatile __xdata uint8_t aud_mute_dirty;
#if MS_IS_S_SERIES
extern volatile __xdata uint8_t aud_cfg_dirty;
#if MS_UAC_OUT
extern volatile __xdata uint8_t alt_aud_out;
extern volatile __xdata uint8_t host_aud_out_mute;
extern volatile __xdata uint8_t aud_out_cfg_dirty;
#endif
#endif

uint16_t uac_alt_pkt_len(uint8_t alt) MS_NONBANKED;
#define uac_init()              uac_on_reset()
void uac_on_reset(void) MS_NONBANKED;
void uac_on_set_config(uint8_t cfg) MS_NONBANKED;
void uac_on_set_interface(uint8_t alt) MS_NONBANKED;
#if MS_IS_S_SERIES && MS_UAC_OUT
void uac_on_set_interface_out(uint8_t alt) MS_NONBANKED;
#endif
void uac_ac_setup(void) MS_NONBANKED;
void uac_ac_out_complete(void) MS_NONBANKED;

#endif /* UAC_H */
