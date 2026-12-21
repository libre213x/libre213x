/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef IRQ_H
#define IRQ_H

#include <stdint.h>
#include <mcs51/compiler.h>
#include "config.h"

/* Must be included in main.c so SDCC emits all four vector LJMPs. */
INTERRUPT(usb_isr, 0);
INTERRUPT(timer0_isr, 1);
INTERRUPT(int1_isr, 2);
INTERRUPT(fps_lock_irq, 3);

extern volatile __data uint16_t tick_count;
extern volatile __data uint16_t uptime_ticks;
extern volatile __data uint16_t frame_count;
extern volatile __data uint16_t usb_idle_elapsed;
extern volatile __data uint16_t usb_idle_timeout;
extern volatile __data uint8_t  int1_tick_count;
extern volatile __xdata uint8_t int1_t1_out[4];
extern volatile __xdata uint8_t int1_vsync_seq;
#if MS_DEMO_HOOKS && MS_DEMO_VSYNC_SWAP
extern volatile __xdata uint8_t demo_swap_req;
extern volatile __xdata uint8_t demo_next_buf;
extern volatile __xdata uint8_t demo_front_buf;
extern volatile __xdata uint8_t demo_vsync_cnt;
extern volatile __xdata uint8_t demo_vsync_target;
#endif

#endif /* IRQ_H */
