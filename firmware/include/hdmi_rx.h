/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef HDMI_RX_H
#define HDMI_RX_H

#include <stdint.h>

#include "config.h"

/* Compile-time default for raw/bypass capture mode (bit 0: VEHC/1:1, bit 1: raw 4:2:2) */
#ifndef MS_RAW_BYPASS_DEFAULT
#define MS_RAW_BYPASS_DEFAULT   0U
#endif

#define RAW_BYPASS_VEHC_BIT     0x01U
#define RAW_BYPASS_422_BIT      0x02U

/* AVI InfoFrame color space (Y1:Y0) */
#define HDMI_RGB                0U
#define HDMI_YCBCR422           1U
#define HDMI_YCBCR444           2U
#define HDMI_YUV420             3U

/* Input staging CSC code (IN_FORMAT_B[1:0], swaps 4:4:4 and 4:2:2 vs AVI Y) */
#define CSC_RGB                 0U
#define CSC_YCBCR444            1U
#define CSC_YCBCR422            2U
#define CSC_BYPASS              3U

/* Non-blocking 10 ms tick HDMI RX lock FSM states */
#define RX_ST_NO_SIGNAL         0U
#define RX_ST_CLK_SETTLE        1U
#define RX_ST_PHY_BRINGUP       2U
#define RX_ST_MDT_DEBOUNCE      3U
#define RX_ST_LOCKED            4U

struct hdmi_info {
    uint8_t  hdmi_flag;
    uint8_t  vic;
    uint16_t video_clk;
    uint8_t  clk_rpt;
    uint8_t  scan_info;
    uint8_t  aspect_ratio;
    uint8_t  color_space;
    uint8_t  color_depth;
    uint8_t  colorimetry;
    uint8_t  avi_q_yq;
    uint8_t  avi_it_content;
    uint8_t  video_format;
    uint8_t  hdmi_vic;
    uint8_t  structure_3d;
    uint8_t  audio_channels;
    uint8_t  audio_ca;
};

/* HDCP / GCP AVMUTE live status bits (mirrored in telemetry byte +0x11 [7:6]). */
#define RX_HDCP_ENC_BIT         0x01U
#define RX_GCP_AVMUTE_BIT       0x02U

extern __xdata uint8_t rx_state;
extern __xdata uint8_t av_muted;
extern __xdata uint8_t rx_hdcp_status;
extern __xdata uint8_t raw_bypass_mode;
extern __xdata uint16_t locked_tmds;
extern __xdata struct hdmi_info rx_info;
extern __xdata uint8_t rx_hdr_valid;
extern __xdata uint8_t rx_hdr_eotf;
extern __xdata uint8_t rx_hdr_pkt[26];
#if MS_HAS_HDMI_TX
extern __xdata uint8_t rx_vsi_valid;
extern __xdata uint8_t rx_vsi_len;
extern __xdata uint8_t rx_vsi_pkt[27];
#endif

/* Explicit ascending byte-lane 32-bit LE DWC HDMI RX MMIO helpers (BANK1-only). */
uint32_t hdmi_rx_read32(uint16_t addr) MS_SAMEBANK;
void hdmi_rx_write32(uint16_t addr, uint32_t v) MS_SAMEBANK;
void hdmi_rx_modify32(uint16_t addr, uint32_t mask, uint32_t val) MS_SAMEBANK;
void hdmi_rx_set_bits32(uint16_t addr, uint32_t mask) MS_SAMEBANK;
void hdmi_rx_clear_bits32(uint16_t addr, uint32_t mask) MS_SAMEBANK;
void hdmi_rx_modify_bool32(uint16_t addr, uint32_t mask, uint8_t on) MS_SAMEBANK;

void hdmirx_init(void);
uint8_t source_scan(void);
void hdmi_rx_poll(void);
void hdmi_rx_reapply_raw_bypass(void);
void hdmi_rx_reapply_input_colour(void);

extern const __code uint8_t fallback_edid[256];
extern __xdata uint8_t edid_runtime_override;
void edid_load_fallback_ram(void);
void edid_init(void);
void edid_poll_hpd(void);
void edid_sync_src_det(uint8_t src_det);
void hdmi_rx_hpd_set(uint8_t ready);
void edid_apply_runtime_cmd(uint8_t action, uint8_t hold_ticks);

#endif /* HDMI_RX_H */
