/* SPDX-License-Identifier: GPL-2.0-only */
/* Boot-only board, PLL, GPIO, and boot-guard initialization (BANK0 on V3). */
#include "ms213x.h"
#include "reg_sys.h"
#if !MS_IS_S_SERIES
#include "reg_ops.h"
#endif
#include "board.h"

#define BOOT_GUARD_M0           0x42U   /* 'B' */
#define BOOT_GUARD_M1           0x47U   /* 'G' */
#define BOOT_GUARD_M2           0x52U   /* 'R' */
#define BOOT_GUARD_M3           0x44U   /* 'D' */
#define BOOT_GUARD_CHK_XOR      0xA5U
#define BOOT_GUARD_STRIKE_LIMIT 2U

static const __code uint8_t boot_guard_magic[4] = {
    BOOT_GUARD_M0, BOOT_GUARD_M1, BOOT_GUARD_M2, BOOT_GUARD_M3
};

void boot_guard_init(void)
{
    __xdata uint8_t *bg = (__xdata uint8_t *)XRAM_BOOT_GUARD;
    uint8_t strikes = bg[4];
    uint8_t i;

    for (i = 0U; i < 4U; i++) {
        if (bg[i] != boot_guard_magic[i])
            break;
    }
    if (i == 4U && bg[5] == (uint8_t)(strikes ^ BOOT_GUARD_CHK_XOR)) {
        if (strikes >= BOOT_GUARD_STRIKE_LIMIT) {
            /* Two consecutive warm resets before healthy uptime: boot HID recovery. */
            hid_only = 1;
            recovery_mode = 1;
            boot_guard_disarm();
            return;
        }
        strikes++;
    } else {
        for (i = 0U; i < 4U; i++)
            bg[i] = boot_guard_magic[i];
        strikes = 1U;
    }
    bg[4] = strikes;
    bg[5] = (uint8_t)(strikes ^ BOOT_GUARD_CHK_XOR);
    boot_guard_armed = 1U;
}

void board_init_clocks_timers(void)
{
#if MS_IS_S_SERIES
    /* Ungate all 6 S-series fractional PLL slots; stay on 24 MHz XTAL until PLL0 locks. */
    cpu_mhz = 24U;
    CPU_CLK_SFR = 0x00U;
    XBYTE[REG_CLK_GATE] |= 0x3FU;

#if MS_DEMO_HOOKS && (MS_CPU_MHZ == 96U)
    pll_s_program(0U, 9600U);
    CPU_CLK_SFR = 0x01U;
    NOP();
    NOP();
    NOP();
    NOP();
    cpu_mhz = 96U;
#elif MS_CPU_MHZ == 48U
    pll_s_program(0U, 4800U);
    CPU_CLK_SFR = 0x01U;
    NOP();
    NOP();
    NOP();
    NOP();
    cpu_mhz = 48U;
#endif
#else
    /* Non-S MS2130/MS2131 boots directly on the 24 MHz crystal; do not touch CPU_CLK_SEL. */
    cpu_mhz = 24U;
#endif

    /* Info block date stamp outside --xram-size 0x1F00. */
    XBYTE[XRAM_FW_DATE_MARK] = FW_DATE_MARK;
    XBYTE[XRAM_FW_DATE_YY]   = FW_DATE_YY;
    XBYTE[XRAM_FW_DATE_MM]   = FW_DATE_MM;
    XBYTE[XRAM_FW_DATE_DD]   = FW_DATE_DD;

#if MS_DEMO_HOOKS && (MS_CPU_MHZ == 96U)
    /* XDATA Timer 0: 5 ms tick at 96 MHz -> reload = (96 * 5000) / 1024 = 468 (0x01D4). */
    XBYTE[REG_TIMER0_RELOAD_L] = 0xD4U;
    XBYTE[REG_TIMER0_RELOAD_H] = 0x01U;
#elif MS_CPU_MHZ == 48U
    /* XDATA Timer 0: 5 ms tick at 48 MHz -> reload = (48 * 5000) / 1024 = 234 (0x00EA). */
    XBYTE[REG_TIMER0_RELOAD_L] = 0xEAU;
    XBYTE[REG_TIMER0_RELOAD_H] = 0x00U;
#else
    /* XDATA Timer 0: 5 ms tick at 24 MHz -> reload = (24 * 5000) / 1024 = 117 (0x0075). */
    XBYTE[REG_TIMER0_RELOAD_L] = 0x75U;
    XBYTE[REG_TIMER0_RELOAD_H] = 0x00U;
#endif
    XBYTE[REG_TIMER0_EN]       = 0x00U;
    XBYTE[REG_TIMER0_PEND_CLR] = 0x00U;
    XBYTE[REG_TIMER0_EN]       = 0x01U;
    TR0 = 1;
    ET0 = 1;

#if MS_DEMO_HOOKS && (MS_CPU_MHZ == 96U)
    /* 32-bit SFR Timer 1: 1 s tick at 96 MHz -> 0xFFFFFFFF - 96000000 = 0xFA4727FF. */
    T1_BC = 0xFFU;
    T1_BD = 0x27U;
    T1_BE = 0x47U;
    T1_BF = 0xFAU;
#elif MS_CPU_MHZ == 48U
    /* 32-bit SFR Timer 1: 1 s tick at 48 MHz -> 0xFFFFFFFF - 48000000 = 0xFD2393FF. */
    T1_BC = 0xFFU;
    T1_BD = 0x93U;
    T1_BE = 0x23U;
    T1_BF = 0xFDU;
#else
    /* 32-bit SFR Timer 1: 1 s tick at 24 MHz -> 0xFFFFFFFF - 24000000 = 0xFE91C9FF. */
    T1_BC = 0xFFU;
    T1_BD = 0xC9U;
    T1_BE = 0x91U;
    T1_BF = 0xFEU;
#endif
    TR1 = 1;
    ET1 = 1;
}

void board_init_gpio_strap(void)
{
    P2_0 = 1;
    P3_0 = 0;
    P3_CFG |= 0x02U;
    P3_1 = 1;
    P2_1 = 1;
#if !MS_IS_S_SERIES && MS_HAS_HDMI_TX
    /* MS2131 active-low status LEDs: P2.6 HDMI OUT, P2.7 HDMI IN (P3.6/P3.7=0 output). */
    P2_6 = 1;
    P2_7 = 1;
    P3_6 = 0;
    P3_7 = 0;
#else
    P3_6 = 1;
    P3_7 = 1;
#endif
#if MS_IS_S_SERIES && MS_HAS_EXT_CODEC
    /* Pull-up/input init paired with P0.6 mic jack detect on MS2131S. */
    P1_6 = 1;
    P1_CFG |= 0x40U;
#endif
    delay_units(10U);

    /* P2.1 is the hardware HDCP strap tied low on non-S and MS2130S boards;
     * cold boot always starts in normal mode and enters 345f:0001 only via 0xFC. */
    hid_only = 0;
    reenum_pending = 0;
    recovery_mode = 0;
#if MS_IS_S_SERIES
    cold_reset_pending = 0U;
#endif

    /* Match stock early pad defaults (unit 2 on, unit 4 off; F01D low nibble = 6). */
    XBYTE[REG_UNIT_OFF] = (XBYTE[REG_UNIT_OFF] & (uint8_t)~0x04U) | 0x10U;
    XBYTE[REG_PAD_F01D] = (XBYTE[REG_PAD_F01D] & 0xF0U) | 0x06U;
}

#if !MS_IS_S_SERIES
static const __code struct reg8_op v2_usb_pll_seq[] = {
    REG8_CLR(REG_SLOT_HOLD, 0x01U),
    REG8_SET(REG_PLL1_BASE + PLL_OFF_CTL, 0x10U),
    REG8_W(REG_PLL1_BASE + PLL_OFF_SEED7, 0x2CU),
    REG8_W(REG_PLL1_BASE + PLL_OFF_SEED8, 0x90U),
    /* Gate off slot 1 before programming dividers (CLK_GATE bit 2 = slot 1). */
    REG8_CLR(REG_PLL1_BASE + PLL_OFF_CTL, 0x01U),
    REG8_CLR(REG_CLK_GATE, 0x04U),
    REG8_W(REG_PLL1_BASE + PLL_OFF_PREDIV, 0x02U),
    REG8_W(REG_PLL1_BASE + PLL_OFF_FB_LSB, 0x01U),
    REG8_W(REG_PLL1_BASE + PLL_OFF_FB_HI, 0x2EU),
    REG8_RMW(REG_PLL1_BASE + PLL_OFF_POSTDIV, 0xF0U, 0xF0U),
    REG8_W(REG_PLL1_BASE + PLL_OFF_PROF9, 0x10U),
    REG8_W(REG_PLL1_BASE + PLL_OFF_PROF10, 0x04U),
    REG8_RMW(REG_PLL1_BASE + PLL_OFF_POSTDIV, 0x07U, 0x02U),
    REG8_SET(REG_PLL1_BASE + PLL_OFF_CTL, 0x01U),
};
#endif

void board_init_usb_pll(void)
{
#if MS_IS_S_SERIES
    /* S-series PLL1 (0xD140): 150 MHz USB/system clock + direct-MJPEG tick reference.
     * Stock S clears REG_SYS_GATE bit 6 (active-low gate, live 0xF005 = 0x3C). */
    pll_s_program(1U, 15000U);
    XBYTE[REG_SYS_GATE] &= (uint8_t)~0x40U;
#else
    uint8_t retries;

    /* Hold DWC3 + USB PHY in reset (matching POR 0xF00B[1:0]==0) across PLL1 re-lock. */
    XBYTE[REG_USB_RST_CTL] &= (uint8_t)~0x03U;

    /* Power on Integer PLL slot 1 (USB/system 250 MHz, VCO 752 MHz / 3 = 250.67 MHz). */
    XBYTE[REG_SLOT_HOLD] |= 0x01U;
    delay_units(10U);
    XBYTE[REG_SLOT_PWR1] |= 0x01U;
    delay_units(10U);
    XBYTE[REG_SLOT_PWR2] |= 0x01U;
    reg_apply_seq(v2_usb_pll_seq, REG_SEQ_LEN(v2_usb_pll_seq));

    /* Release and poll lock (bounded so emulator without PLL model never hangs). */
    delay_units(10U);
    XBYTE[REG_CLK_GATE] |= 0x04U;
    for (retries = 0U; retries < 100U; retries++) {
        if (XBYTE[REG_PLL1_BASE + PLL_OFF_LOCK] & 0x01U)
            break;
        delay_units(10U);
    }
    XBYTE[REG_SYS_GATE] |= 0x40U;
#endif
}
