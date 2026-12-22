/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef VIDEO_INTERNAL_H
#define VIDEO_INTERNAL_H

#include <stdint.h>
#include "ms213x.h"
#include "config.h"
#include "cfg.h"

#if MS_TX_CTRL_CAPABLE
uint8_t video_cap_pat_hw(void) MS_SAMEBANK;
#endif

/* BANK0-internal helpers shared between video_common.c and video_v2.c / video_v3.c. */
void scale_in_pixclk_dc(uint8_t cd) MS_SAMEBANK;
uint8_t clamp_settle_ms(uint16_t fps, uint8_t max_ms) MS_SAMEBANK;
void video_hw_pre_rx_init(void) MS_SAMEBANK;
void video_hw_post_rx_init(void) MS_SAMEBANK;
void video_hw_idle_park(void) MS_SAMEBANK;
extern __xdata uint32_t gl_x_tin;
extern __xdata uint32_t gl_x_tout;
extern __xdata uint16_t gl_x_vtc_lo;
extern __xdata uint8_t  gl_x_vtc_hi;
void gl_t1_read_in(void) MS_SAMEBANK;
int16_t gl_t1_phase_err(uint16_t p, uint16_t tgt) MS_SAMEBANK;
uint8_t gl_poll_rx_edge(uint8_t armed) MS_SAMEBANK;

#if MS_IS_S_SERIES
uint8_t s_in_csc_val(void) MS_SAMEBANK;
void s_otg_strobe_wait(void) MS_SAMEBANK;
void s_cap_unhold_clk(uint8_t mjpeg_ring) MS_SAMEBANK;
void s_sdram_win_disable_all(void) MS_SAMEBANK;
void scaler_aspect_refill(void) MS_SAMEBANK;
uint8_t s_rgb24_bypass_active(void) MS_SAMEBANK;
void s_rgb24_bypass_sync_pu(uint8_t b, uint8_t c, uint8_t h, uint8_t s) MS_SAMEBANK;
#else
uint8_t video_needs_210m(void);
uint8_t v2_ll_rate_match(void) MS_SAMEBANK;
void video_v2_pll2_sync(void) MS_SAMEBANK;
void video_v2_path_resume(uint8_t resume_cap) MS_SAMEBANK;
#endif

#endif /* VIDEO_INTERNAL_H */
