/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "irq.h"
#include "dwc3.h"
#if MS_DEMO_HOOKS
#include "uvc.h"
#elif MS_IS_S_SERIES
#include "testgen.h"
#endif

volatile __data uint16_t tick_count = 0;
volatile __data uint16_t uptime_ticks = 0;
volatile __data uint16_t frame_count = 0;
volatile __data uint16_t usb_idle_elapsed = 0;
volatile __data uint16_t usb_idle_timeout = 100U;
volatile __data uint8_t  int1_tick_count = 0;
volatile __xdata uint8_t int1_t1_out[4];
volatile __xdata uint8_t int1_vsync_seq;
#if MS_DEMO_HOOKS && MS_DEMO_VSYNC_SWAP
volatile __xdata uint8_t demo_swap_req = 0U;
volatile __xdata uint8_t demo_next_buf = 0U;
volatile __xdata uint8_t demo_front_buf = 0U;
volatile __xdata uint8_t demo_vsync_cnt = 0U;
volatile __xdata uint8_t demo_vsync_target = 0U;
#endif

INTERRUPT(usb_isr, 0)
{
    dwc3_poll_events();
}

INTERRUPT(timer0_isr, 1)
{
    tick_count++;
    uptime_ticks++;
    frame_count++;
    if (usb_idle_timeout != 0U && usb_idle_elapsed < usb_idle_timeout)
        usb_idle_elapsed++;
#if MS_DEMO_HOOKS && MS_DEMO_T0_HOOK
    DEMO_T0_ISR_BODY();
#endif
    XBYTE[REG_TIMER0_PEND_CLR] = 0U;
}

INTERRUPT(int1_isr, 2)
{
    XBYTE[REG_INT1_PEND_CLR] = 0U;
    int1_tick_count++;
    if (++XBYTE[XRAM_TELEMETRY_BASE + 0x1CU] == 0U) {
        if (++XBYTE[XRAM_TELEMETRY_BASE + 0x1DU] == 0U) {
            if (++XBYTE[XRAM_TELEMETRY_BASE + 0x1EU] == 0U)
                XBYTE[XRAM_TELEMETRY_BASE + 0x1FU]++;
        }
    }
    {
        uint8_t b3;

        do {
            b3 = T1_BF;
            int1_t1_out[0] = T1_BC;
            int1_t1_out[1] = T1_BD;
            int1_t1_out[2] = T1_BE;
            int1_t1_out[3] = b3;
        } while (b3 != T1_BF);
        int1_vsync_seq++;
    }
#if MS_DEMO_HOOKS
#if MS_DEMO_VSYNC_SWAP
    if (demo_vsync_target == 0U && demo_vsync_cnt < 255U)
        demo_vsync_cnt++;
    if (demo_swap_req != 0U) {
        if (demo_vsync_target == 0U || ++demo_vsync_cnt >= demo_vsync_target) {
#if MS_DEMO_VSYNC_SWAP == 1
            XBYTE[REG_RX_WIN1_START + 2U] = (demo_next_buf != 0U) ? 0x10U : 0x00U;
            if (cur_format == UVC_FMT_NV12)
                XBYTE[REG_S_NV12_UV_SDRAM + 0x13U] = (demo_next_buf != 0U) ? 0x1AU : 0x0AU;
#elif MS_DEMO_VSYNC_SWAP == 3
            XBYTE[REG_RX_WIN1_START]      = 0x00U;
            XBYTE[REG_RX_WIN1_START + 1U] = (demo_next_buf != 0U) ? 0x80U : 0x00U;
            XBYTE[REG_RX_WIN1_START + 2U] = 0x00U;
#else
            XBYTE[REG_RX_WIN1_START + 2U] = demo_next_buf;
            if (cur_format == UVC_FMT_NV12)
                XBYTE[REG_S_NV12_UV_SDRAM + 0x13U] = (uint8_t)(0x0AU | demo_next_buf);
#endif
            demo_front_buf = demo_next_buf;
            demo_swap_req = 0U;
            if (demo_vsync_target != 0U)
                demo_vsync_cnt = 0U;
#ifdef MS_DEMO_VSYNC_FRONT_BUF_ADDR
            XBYTE[MS_DEMO_VSYNC_FRONT_BUF_ADDR] = demo_front_buf;
#endif
#ifdef MS_DEMO_VSYNC_FLIPS_ADDR
            if (++XBYTE[MS_DEMO_VSYNC_FLIPS_ADDR] == 0U) {
                if (++XBYTE[MS_DEMO_VSYNC_FLIPS_ADDR + 1U] == 0U) {
                    if (++XBYTE[MS_DEMO_VSYNC_FLIPS_ADDR + 2U] == 0U)
                        XBYTE[MS_DEMO_VSYNC_FLIPS_ADDR + 3U]++;
                }
            }
#endif
        }
    }
#endif
#if MS_DEMO_VSYNC_HOOK
    DEMO_VSYNC_ISR_BODY();
#endif
#elif MS_IS_S_SERIES
    if (avsync_vsync_en != 0U) {
        uint8_t m = avsync_mod;
        if (m == 0U) {
            XBYTE[REG_RX_WIN1_START + 2U] = 0x01U;
            avsync_beep_ms = TESTGEN_AVSYNC_BEEP_MS;
        } else {
            XBYTE[REG_RX_WIN1_START + 2U] = 0x00U;
        }
        m++;
        if (m >= TESTGEN_AVSYNC_PERIOD)
            m = 0U;
        avsync_mod = m;
        avsync_frame_seq++;
    }
#endif
}

INTERRUPT(fps_lock_irq, 3)
{
    TF1 = 0;
    XBYTE[XRAM_TELEMETRY_BASE + 0x1BU] = int1_tick_count;
    int1_tick_count = 0U;
}
