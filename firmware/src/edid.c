/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_hdmi_rx.h"
#include "reg_ops.h"
#include "board.h"
#include "hdmi_rx.h"
#if MS_HAS_HDMI_TX
#include "edid_filter.h"
#endif
#include "edid_fallback_gen.h"

#define EDID_SIZE               256U
#define EDID_GATE_OPEN          0x80U
#define HPD_HOLD_TICKS_BOOT     10U
#if MS_BANKED
#define HPD_PIN_BIT             0x08U
#define HDMI_SETUP_HPD_BIT      0x01U
#define SCDC_RESET_BIT          0x02U
#else
#define HPD_PIN_BIT             0x08U
#define HDMI_SETUP_HPD_BIT      1UL
#define SCDC_RESET_BIT          2UL
#endif

/* Open EDID 1.3 + CTA-861 Rev 3 fallback (256 B in __code, 0 B XRAM).
 * Verified edid-decode 1.32.0 --check PASS (0 Warnings, 0 Failures). */
const __code uint8_t fallback_edid[EDID_SIZE] = {
    EDID_FALLBACK_BYTES
};

__xdata uint8_t edid_runtime_override;
#if MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX
void hdmi_rx_hpd_set(uint8_t ready) { (void)ready; }
void edid_load_fallback_ram(void) { }
void edid_sync_src_det(uint8_t src_det) { (void)src_det; }
void edid_init(void) { edid_runtime_override = 0U; }
void edid_apply_runtime_cmd(uint8_t action, uint8_t hold_ticks) { (void)action; (void)hold_ticks; }
void edid_poll_hpd(void) { }
#else
static __xdata uint8_t hpd_hold_ticks;
static __xdata uint8_t src_det_last;

#if MS_BANKED
/* Self-contained ascending +0..+3 32-bit LE DWC HDMI RX accessor so edid.c
 * runs safely from HOME without cross-bank calls to BANK1 MS_SAMEBANK helpers.
 * op: high nibble = clr_mask, low nibble = set_mask; 0 = read byte 0 only. */
static uint8_t edid_rx_b0(uint16_t addr, uint8_t op) MS_SAMEBANK
{
    volatile __xdata uint8_t *p = &XBYTE[addr];
    uint8_t b0;
    uint8_t b1;
    uint8_t b2;
    uint8_t b3;
    uint8_t saved_ea = EA ? 1U : 0U;

    EA = 0;
    b0 = *p++;
    b1 = *p++;
    b2 = *p++;
    b3 = *p;
    if (op != 0U) {
        b0 = (b0 & (uint8_t)~(op >> 4)) | (op & 0x0FU);
        p -= 3;
        *p++ = b0;
        *p++ = b1;
        *p++ = b2;
        *p   = b3;
    }
    if (saved_ea != 0U)
        EA = 1;
    return b0;
}
#endif

/* HPD control: dropping HPD also pulses RX_SCDC_CFG bit 1 to clear stale SCDC state. */
void hdmi_rx_hpd_set(uint8_t ready)
{
    if (ready != 0U) {
        XBYTE[REG_RX_SYS_F063] |= HPD_PIN_BIT;
#if MS_BANKED
        (void)edid_rx_b0(RX_SETUP_CTRL, HDMI_SETUP_HPD_BIT);
#else
        hdmi_rx_set_bits32(RX_SETUP_CTRL, HDMI_SETUP_HPD_BIT);
#endif
    } else {
        XBYTE[REG_RX_SYS_F063] &= (uint8_t)~HPD_PIN_BIT;
#if MS_BANKED
        (void)edid_rx_b0(RX_SETUP_CTRL, (uint8_t)(HDMI_SETUP_HPD_BIT << 4));
        (void)edid_rx_b0(RX_SCDC_CFG, SCDC_RESET_BIT);
        delay_units(10U);
        (void)edid_rx_b0(RX_SCDC_CFG, (uint8_t)(SCDC_RESET_BIT << 4));
#else
        hdmi_rx_clear_bits32(RX_SETUP_CTRL, HDMI_SETUP_HPD_BIT);
        hdmi_rx_set_bits32(RX_SCDC_CFG, SCDC_RESET_BIT);
        delay_units(10U);
        hdmi_rx_clear_bits32(RX_SCDC_CFG, SCDC_RESET_BIT);
#endif
    }
}

static void edid_commit_shadow(void) MS_SAMEBANK
{
    XBYTE[REG_EDID_GATE] |= EDID_GATE_OPEN;
    xcopy(&XBYTE[REG_EDID_RAM], &XBYTE[XRAM_EDID_SHADOW], 128U);
    xcopy(&XBYTE[REG_EDID_RAM + 128U], &XBYTE[XRAM_EDID_SHADOW + 128U], 128U);
    XBYTE[REG_EDID_GATE] &= (uint8_t)~EDID_GATE_OPEN;
}

void edid_load_fallback_ram(void)
{
    xcopy_code(&XBYTE[XRAM_EDID_SHADOW], fallback_edid, 128U);
    xcopy_code(&XBYTE[XRAM_EDID_SHADOW + 128U], &fallback_edid[128], 128U);
    edid_commit_shadow();
}

void edid_sync_src_det(uint8_t src_det)
{
    src_det_last = src_det;
    hpd_hold_ticks = 0U;
}

void edid_init(void)
{
    /* SW_RST already cleared HDMI_SETUP_CTRL[0]; keep HPD pin low while loading EDID RAM. */
    XBYTE[REG_RX_SYS_F063] &= (uint8_t)~HPD_PIN_BIT;
    edid_load_fallback_ram();

    /* Non-blocking 100 ms boot HPD hold avoids stalling USB enumeration. */
    edid_runtime_override = 0U;
    hpd_hold_ticks = HPD_HOLD_TICKS_BOOT;
    src_det_last = 0U;
}

static uint8_t edid_sum_128(const __xdata uint8_t *p) MS_SAMEBANK
{
    uint8_t i = 128U;
    uint8_t sum = 0U;

    while (i-- != 0U)
        sum = (uint8_t)(sum + *p++);
    return sum;
}

static uint8_t edid_stage_valid(void) MS_SAMEBANK
{
    uint8_t i;

    if (XBYTE[XRAM_EDID_STAGE] != 0x00U || XBYTE[XRAM_EDID_STAGE + 7U] != 0x00U)
        return 0U;
    for (i = 1U; i < 7U; i++) {
        if (XBYTE[XRAM_EDID_STAGE + i] != 0xFFU)
            return 0U;
    }

    if (edid_sum_128(&XBYTE[XRAM_EDID_STAGE]) != 0U)
        return 0U;

    if (XBYTE[XRAM_EDID_STAGE + 126U] > 1U)
        return 0U;

    if (XBYTE[XRAM_EDID_STAGE + 126U] == 1U) {
        if (edid_sum_128(&XBYTE[XRAM_EDID_STAGE + 128U]) != 0U)
            return 0U;
    } else {
        xzero(&XBYTE[XRAM_EDID_STAGE + 128U], 128U);
    }
    return 1U;
}

void edid_apply_runtime_cmd(uint8_t action, uint8_t hold_ticks)
{
    uint8_t hold = hold_ticks;

    if (action > 2U || (action == 1U && edid_stage_valid() == 0U))
        return;

    if (hold == 0U)
        hold = 30U;
    else if (hold < 10U)
        hold = 10U;
    else if (hold > 100U)
        hold = 100U;

    hdmi_rx_hpd_set(0U);
    if (action == 1U) {
        xcopy(&XBYTE[XRAM_EDID_SHADOW], &XBYTE[XRAM_EDID_STAGE], 128U);
        xcopy(&XBYTE[XRAM_EDID_SHADOW + 128U], &XBYTE[XRAM_EDID_STAGE + 128U], 128U);
        edid_commit_shadow();
        edid_runtime_override = 1U;
    } else if (action == 0U) {
        edid_runtime_override = 0U;
        edid_load_fallback_ram();
    }

#if MS_HAS_HDMI_TX
    edid_filter_on_runtime_cmd(action, hold);
#else
    hpd_hold_ticks = hold;
#endif
}

void edid_poll_hpd(void)
{
    uint8_t src_det = (XBYTE[REG_SRC_DETECT] & 0x01U) ? 1U : 0U;

    if (hpd_hold_ticks > 0U) {
        hpd_hold_ticks--;
        if (hpd_hold_ticks == 0U) {
            src_det_last = src_det;
#if MS_BANKED
            if (src_det != 0U || (edid_rx_b0(RX_SETUP_CTRL, 0U) & HDMI_SETUP_HPD_BIT) != 0U)
                hdmi_rx_hpd_set(src_det);
#else
            if (src_det != 0U || (hdmi_rx_read32(RX_SETUP_CTRL) & HDMI_SETUP_HPD_BIT) != 0UL)
                hdmi_rx_hpd_set(src_det);
#endif
        }
        return;
    }

    if (src_det != src_det_last) {
        src_det_last = src_det;
        hdmi_rx_hpd_set(src_det);
    }
}
#endif /* !(MS_DEMO_HOOKS && MS_DEMO_NO_HDMI_RX) */
