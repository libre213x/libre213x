/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "board.h"

__data uint8_t cpu_mhz = 24U;
__bit hid_only = 0;
__bit reenum_pending = 0;
__bit recovery_mode = 0;
#if MS_IS_S_SERIES
volatile __xdata uint8_t cold_reset_pending = 0U;
#endif
__xdata uint8_t boot_guard_armed;

void delay_units(uint8_t n) MS_NONBANKED
{
    uint16_t t;
    uint8_t scale;

    if (n == 0U)
        return;
    /* 8-bit divide emits hardware DIV AB (never pulls __divuint). */
    scale = (uint8_t)(cpu_mhz + 6U) / 12U;
    t = (uint16_t)scale * (uint16_t)n;
    do {
        NOP();
        NOP();
    } while (--t != 0U);
}

void spin2(uint8_t n) MS_NONBANKED
{
    while (n != 0U) {
        delay_units(250U);
        delay_units(250U);
        delay_units(250U);
        delay_units(250U);
        n--;
    }
}

void boot_guard_disarm(void) MS_NONBANKED
{
    XBYTE[XRAM_BOOT_GUARD + 4U] = 0U;
    XBYTE[XRAM_BOOT_GUARD + 5U] = 0xA5U;
    boot_guard_armed = 0U;
}
