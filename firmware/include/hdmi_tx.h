/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef HDMI_TX_H
#define HDMI_TX_H

#include <stdint.h>
#include "config.h"

#if MS_HAS_HDMI_TX

struct sink_edid_caps {
    uint8_t is_hdmi;
    uint8_t ycc;
};

extern __xdata struct sink_edid_caps sink_caps;
extern __xdata uint8_t tx_active;

void hdmi_tx_init(void);
void serm_write16(uint8_t reg, uint16_t val);
void hdmi_tx_set_audio_rate(uint8_t iec_fs);
void hdmi_tx_sync_vsif(void);
void hdmi_tx_sync_drm(void);
void hdmi_tx_sync_avmute(void);
void hdmi_tx_apply(void);
void hdmi_tx_stop(void);
#if MS_TX_CTRL_CAPABLE
#if MS_TX_AUD_SRC_CAPABLE
void hdmi_tx_apply_audio_src(void);
#endif
void hdmi_tx_ctrl_sync(uint8_t dirty);
#endif

#endif /* MS_HAS_HDMI_TX */

#endif /* HDMI_TX_H */
