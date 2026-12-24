/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef BOARD_H
#define BOARD_H

#include <stdint.h>
#include "config.h"

extern __data uint8_t cpu_mhz;
extern __bit hid_only;
extern __bit reenum_pending;
extern __bit recovery_mode;
#if MS_IS_S_SERIES
extern volatile __xdata uint8_t cold_reset_pending;
#endif
extern __xdata uint8_t boot_guard_armed;

void delay_units(uint8_t n) MS_NONBANKED;
void spin2(uint8_t n) MS_NONBANKED;
void boot_guard_disarm(void) MS_NONBANKED;
void boot_guard_init(void);
void board_init_clocks_timers(void);
void board_init_gpio_strap(void);
void board_init_usb_pll(void);
#if MS_BANKED
void wait_ep0_idle(void) MS_NONBANKED;
void usb_pulloff_wait(void) MS_NONBANKED;
void usb_reenumerate(void);
#endif

#if MS_IS_S_SERIES
void pll_s_enable(uint8_t inst, uint8_t on);
void pll_s_program(uint8_t inst, uint16_t clk_10k);
void pll_s_fixed_5(void);
#endif

#endif /* BOARD_H */
