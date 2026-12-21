/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_ops.h"
#include "irq.h"
#include "board.h"
#include "cfg.h"
#include "spi.h"
#include "dwc3.h"
#include "usb.h"
#include "hid.h"
#include "uvc.h"
#include "uac.h"
#include "audio.h"
#include "video.h"
#include "hdmi_rx.h"
#if MS_HAS_HDMI_TX
#include "reg_hdmi_tx.h"
#include "hdmi_tx.h"
#endif
#include "nosig_overlay.h"

#define REG_USB_REENUM_F21E     0xF21EU

/* Compile date string recognized by ms213x inspect. */
const __code char fw_compile_date[] = __DATE__;

#define BOOT_GUARD_HEALTHY_TICK 400U    /* 400 * 5 ms = 2.0 s healthy uptime */

#if !MS_BANKED
static
#endif
void wait_ep0_idle(void) MS_NONBANKED
{
    uint8_t wait = 50U;

    /* Let EP0 status stage complete before dropping off the bus. */
    while (wait != 0U && dwc.ep0state != EP0_SETUP_PHASE) {
        spin2(1U);
        wait--;
    }
    spin2(5U);
}

#if !MS_BANKED
static
#endif
void usb_pulloff_wait(void) MS_NONBANKED
{
    /* Match stock 400 ms USB pull-off so host xHCI detects a clean SuperSpeed
     * disconnect without error -71. */
    spin2(200U);
    spin2(200U);
#if MS_IS_S_SERIES
    XBYTE[REG_USB_REENUM_F21E] = 0x58U;
#endif
}

#if MS_IS_S_SERIES
extern void crt_bank0_select(void) MS_NONBANKED;
#endif
extern void crt_cold_reset_handoff(void) MS_NONBANKED;

static const __code struct reg8_op cold_quiesce_seq[] = {
    REG8_W(REG_TIMER0_EN, 0x00U),
    REG8_W(REG_TIMER0_PEND_CLR, 0x00U),
    REG8_W(REG_WIN_PAGE_HI, 0x00U),
    REG8_CLR(REG_RX_F581, 0x01U),
    REG8_CLR(REG_RX_F58B, 0x80U),
    REG8_SET(REG_CAP_HOLD_F050, 0x01U),
    REG8_W(XRAM_REENUM_FLAG, 0x00U),
    REG8_W(XRAM_BOOT_GUARD, 0x00U),
#if !MS_IS_S_SERIES
    REG8_CLR(REG_SYS_GATE, 0x40U),
    REG8_CLR(REG_CLK_GATE, 0x04U),
    REG8_CLR(REG_PLL1_BASE + PLL_OFF_CTL, 0x01U),
    REG8_SET(REG_SLOT_HOLD, 0x01U),
    REG8_CLR(REG_SLOT_PWR2, 0x01U),
    REG8_CLR(REG_SLOT_PWR1, 0x01U),
    REG8_W(REG_USB_GLUE_F215, 0x00U),
    REG8_W(REG_USB_STARTUP_WIN, 0x00U),
    REG8_W(REG_USB_PHY_F20E, 0x18U),
    REG8_CLR(REG_USB_RST_CTL, 0x03U),
#endif
};

static void chip_cold_reset(void) MS_NONBANKED
{
    wait_ep0_idle();

    /* Keep all interrupts permanently disabled from disconnect through reset:
     * spin2() is a pure busy-loop, and masking INT0/T0/T1/INT1 prevents any
     * ISR from firing during USB and MMIO teardown. */
    EA = 0;
    IE = 0x00U;
    cold_reset_pending = 0U;
    dwc3_disconnect();
    usb_pulloff_wait();

    /* Quiesce dirty XDATA/MMIO peripherals that survive 8051 core-only reset. */
    TR0 = 0;
    TR1 = 0;

    /* Ensure clean SPI bus idle (PIN_MUX[4]=1, CS# high) and flush stale RX FIFO
     * bytes (SPIM_CFG bit 6 toggle + 4x SPIM_DATA drain) before Mask ROM 0x03. */
#if MS_IS_S_SERIES
    SFR_8E = 0x01U;
#endif
    spi_init();
    P2_2 = 1;
    delay_units(5U);

#if MS_IS_S_SERIES
    reg_apply_seq(cold_quiesce_seq, REG_SEQ_LEN(cold_quiesce_seq));
    /* Zero-gap atomic Mask ROM handoff from high HOME (COLD_RST >= 0x6000)
     * so SFR_FA = 0 never remaps Mask ROM over the running PC before SFR_FE = 1. */
    crt_bank0_select();
    crt_cold_reset_handoff();
#else
    /* Reset DWC3/PHYs before gating 0xF00B[1:0]=0 and powering down PLL1. */
    dwc3_cold_teardown();
    reg_apply_seq(cold_quiesce_seq, REG_SEQ_LEN(cold_quiesce_seq));
    crt_cold_reset_handoff();
#endif
    for (;;) {
        NOP();
    }
}

#if !MS_BANKED
static void usb_reenumerate(void) MS_NONBANKED
{
    uint8_t need_video_stop;

    wait_ep0_idle();

    if (!recovery_mode) {
        /* Stop active USB video/audio streamers and endpoints before halting
         * hardware capture pipelines and dropping off the bus. */
        EA = 0;
        uac_on_reset();
        uvc_on_reset();
#if MS_IS_S_SERIES && MS_UAC_OUT
        dwc3_audio_out_disable();
#endif
        dwc3_audio_in_disable();
        dwc3_video_in_disable();
        dwc3_hid_in_disable();
        need_video_stop = (video_running != 0U) ? 1U : 0U;
#if MS_IS_S_SERIES
        if (video_stop_pending != 0U) {
            video_stop_pending = 0U;
            need_video_stop = 1U;
        }
#endif
        video_running = 0U;
        EA = 1;

        /* Let ENDTRANSFER completions drain and stop hardware audio/video
         * DMA pipelines (BANK0/BANK1 calls) with interrupts enabled. */
        delay_units(200U);
        audio_mute_update();
#if MS_IS_S_SERIES
        audio_s_apply_alt();
#if MS_UAC_OUT
        audio_s_apply_out_alt();
#endif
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
#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_PLL_BOOST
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
#endif /* !MS_BANKED */

void main(void)
{
    __bit idle_dropped = 0;
    uint16_t elapsed;
    uint16_t now_tick;
    uint16_t last_rx_tick = 0U;

    board_init_clocks_timers();
    board_init_gpio_strap();
#if MS_DEMO_HOOKS && MS_DEMO_BOOT_EARLY
    demo_boot_early();
#endif
    boot_guard_init();
    cfg_init();
    spi_init();
    nvs_boot_load();
    if (!recovery_mode) {
        uac_init();
        video_init();
        overlay_init();
    }
    board_init_usb_pll();
#if MS_DEMO_HOOKS
    if (!recovery_mode)
        demo_boot_init();
#endif
#if MS_HAS_EXT_CODEC
    if (!recovery_mode)
        audio_codec_init();
#endif
    hid_init();
    uvc_init();
    usb_descriptors_init();
    (void)dwc3_init();

    /* Level-triggered INT0 for DWC3 event ring. */
    IT0 = 0;
    EX0 = 1;
    EA = 1;

    for (;;) {
        if (cold_reset_pending != 0U)
            chip_cold_reset();
        if (reenum_pending) {
            usb_reenumerate();
            idle_dropped = 0;
            continue;
        }
        if (erase_pending) {
            spi_ensure_ready();
            (void)spi_erase_fw_region();
            erase_pending = 0;
        }
        if (!recovery_mode) {
            if (cfg_dirty != 0U || cfg_dirty2 != 0U)
                cfg_apply_pending();
#if MS_TX_CTRL_CAPABLE
            if (tx_ctrl_dirty != 0U) {
                uint8_t td;
                EA = 0;
                td = tx_ctrl_dirty;
                tx_ctrl_dirty = 0U;
                EA = 1;
                if ((td & TX_DIRTY_CAP) != 0U)
                    video_capture_privacy_apply();
#if MS_HAS_HDMI_TX
                if ((td & (uint8_t)~TX_DIRTY_CAP) != 0U)
                    hdmi_tx_ctrl_sync(td);
#endif
            }
#endif
            if (capture_freeze_dirty != 0U)
                video_freeze_sync();
#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC
            if (mixer_dirty != 0U)
                audio_mixer_sync();
#endif
            EA = 0;
            now_tick = tick_count;
            EA = 1;
            if (nvs_pending_op != 0U)
                nvs_poll(now_tick);
#if !MS_IS_S_SERIES
            audio_v2_servo_poll(now_tick);
#endif
            if (boot_guard_armed != 0U && now_tick >= BOOT_GUARD_HEALTHY_TICK)
                boot_guard_disarm();
            if ((uint16_t)(now_tick - last_rx_tick) >= 2U) {
                last_rx_tick = now_tick;
#if !(MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX)
                hdmi_rx_poll();
#endif
#if MS_HAS_EXT_CODEC
                audio_codec_poll();
#endif
#if !MS_IS_S_SERIES && MS_HAS_HDMI_TX
                {
                    /* Active-low MS2131 status LEDs: P2.7 HDMI IN, P2.6 HDMI OUT, P2.0 USB.
                     * Write individual P2 bits only on state transitions. */
                    static __xdata uint8_t led_prev = 0xC1U;
                    uint8_t led = (uint8_t)(((signal_present == 0U) ? 0x80U : 0x00U)
                                | (((XBYTE[REG_TX_STATUS] & 0x01U) == 0U) ? 0x40U : 0x00U)
                                | ((video_running == 0U) ? 0x01U : 0x00U));
                    if (led != led_prev) {
                        led_prev = led;
                        P2_7 = (led & 0x80U) ? 1 : 0;
                        P2_6 = (led & 0x40U) ? 1 : 0;
                        P2_0 = (led & 0x01U) ? 1 : 0;
                    }
                }
#endif
            }
            stream_state_sync();
#if !MS_IS_S_SERIES
            video_housekeeping_poll();
#else
            if (cfg_live.low_latency != 0U)
                video_housekeeping_poll();
#endif
            overlay_task(now_tick);
#if MS_DEMO_HOOKS
            demo_main_tick();
#endif
        }
        if (!idle_dropped && usb_idle_timeout != 0U) {
            EA = 0;
            elapsed = usb_idle_elapsed;
            EA = 1;
            if (elapsed >= usb_idle_timeout) {
                XBYTE[REG_USB_STARTUP_WIN] = 0x3CU;
                idle_dropped = 1;
            }
        }
    }
}
