/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "board.h"
#include "cfg.h"
#include "spi.h"
#include "dwc3.h"
#include "usb.h"
#include "uvc.h"
#include "audio.h"
#include "hid.h"
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
#include "testgen.h"
#endif

enum hid_class_req {
    HID_REQ_GET_REPORT = 0x01,
    HID_REQ_GET_IDLE   = 0x02,
    HID_REQ_SET_REPORT = 0x09,
    HID_REQ_SET_IDLE   = 0x0A,
};

enum hid_report_id {
    HID_REPORT_FEATURE_0 = 0x0300,
    HID_REPORT_FEATURE_1 = 0x0301,
};

enum hid_opcode {
    HID_OP_WRITE_FLASH_4    = 0x34,
    HID_OP_OPEN_CFG         = 0xA0,
    HID_OP_READ_DATA        = 0xB5,
    HID_OP_WRITE_ONE_BYTE   = 0xB6,
    HID_OP_READ_SFR_DATA    = 0xC5,
    HID_OP_WRITE_SFR_DATA   = 0xC6,
    HID_OP_BULK_ARM         = 0xE7,
    HID_OP_FLASH_SIZE       = 0xF4,
    HID_OP_READ_FLASH_8     = 0xF5,
    HID_OP_WRITE_FLASH_1    = 0xF6,
    HID_OP_READ_FLASH_BURST = 0xF7,
    HID_OP_WRITE_FLASH_BRST = 0xF8,
    HID_OP_ERASE_SECTOR     = 0xFB,
    HID_OP_HID_ONLY_SET     = 0xFC,
    HID_OP_ERASE_PENDING    = 0xFD,
    HID_OP_ERASE_CHIP       = 0xFE,
    HID_OP_ERASE_DEFER      = 0xFF,
};

__bit erase_pending = 0;

__xdata uint8_t         cmd_buf[8];
static __xdata uint8_t  hid_tx[9];
static __xdata uint8_t  hid_rx[9];
__xdata uint8_t         spi_buf[256];
static __xdata uint8_t  hid_idle_4ms;
static __xdata uint8_t  f7_hi;
static __xdata uint16_t f7_lo;
static __xdata uint16_t f8_rem;
static __xdata uint16_t hid_spi_todo;
#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_HID_SDRAM_UPLOAD
static __xdata struct {
    uint8_t  w[4];
    uint16_t ofs;
    uint8_t  pg_lo;
    uint8_t  pg_hi;
    uint8_t  wn;
} hid_sd;
static __xdata uint16_t hid_sdram_todo;
#endif

void hid_reset_xfer(void) MS_NONBANKED
{
    f8_rem = 0U;
    hid_spi_todo = 0U;
#if MS_IS_S_SERIES && MS_DEMO_HOOKS
#if MS_DEMO_HID_SDRAM_UPLOAD
    hid_sdram_todo = 0U;
    hid_sd.wn = 0U;
#endif
#if MS_DEMO_HID_BULK_RX
    demo_hid_bulk_reset();
#endif
#elif MS_IS_S_SERIES
    testgen_isr_reset();
#endif
}

void hid_init(void) MS_NONBANKED
{
    uint8_t i;

    for (i = 0U; i < 8U; i++)
        cmd_buf[i] = 0U;
    hid_idle_4ms = 0U;
    f7_hi = 0U;
    f7_lo = 0U;
    erase_pending = 0;
    hid_reset_xfer();
}

static uint16_t cmd_be16(uint8_t ofs) MS_NONBANKED
{
    return ((uint16_t)cmd_buf[ofs] << 8) | (uint16_t)cmd_buf[ofs + 1U];
}

static uint8_t hid_is_bulk_report(void) MS_NONBANKED
{
    return (setup.wValue_hi == 0x03U
            && (setup.wValue_lo == 0x02U || setup.wValue_lo == 0x03U)) ? 1U : 0U;
}

static uint8_t hid_spi_busy(void) MS_NONBANKED
{
    if (erase_pending || nvs_state == NVS_STATE_BUSY)
        return 1U;
#if MS_HAS_EXT_CODEC
    if (codec_i2c_busy != 0U)
        return 1U;
#endif
    return 0U;
}

/* Dedicated 1 ms settle for 0xF300..0xF4FF double-reads so usb_isr never shares
 * spin2()/delay_units() with the main loop. */
static void hid_delay_1ms(void) MS_NONBANKED
{
#if MS_DEMO_HOOKS
    uint16_t t = ((uint16_t)cpu_mhz << 6)
               + ((uint16_t)cpu_mhz << 4)
               + ((uint16_t)cpu_mhz << 2);
#else
    uint16_t t = (MS_CPU_MHZ == 48U) ? 4000U : 2000U;
#endif

    do {
        NOP();
        NOP();
    } while (--t != 0U);
}

static void vendor_read_data(void) MS_NONBANKED
{
    uint8_t aH = cmd_buf[1];
    uint8_t aL = cmd_buf[2];
    uint16_t addr;
    uint16_t base;
    uint8_t i;

    if (aH == 0U) {
        for (i = 0U; i < 4U; i++)
            cmd_buf[3U + i] = IBYTE[(uint8_t)(aL + i)];
        return;
    }

    addr = ((uint16_t)aH << 8) | (uint16_t)aL;

#if MS_IS_S_SERIES
    /* 0xFE00..0xFE6F (S MJPEG) and 0xF300..0xF4FF: double-read window (1 valid byte). */
    if ((aH == 0xFEU && aL < 0x70U) || aH == 0xF3U || aH == 0xF4U) {
#else
    /* 0xF800..0xF83F (non-S MJPEG) and 0xF300..0xF4FF: double-read window (1 valid byte). */
    if ((aH == 0xF8U && aL < 0x40U) || aH == 0xF3U || aH == 0xF4U) {
#endif
        cmd_buf[3] = XBYTE[addr];
        if (aH == 0xF3U || aH == 0xF4U) {
            hid_delay_1ms();
        } else {
            NOP();
            NOP();
            NOP();
            NOP();
        }
        cmd_buf[3] = XBYTE[addr];
        return;
    }

    /* 0xE000..0xEFFF: 32-bit HDMI RX port requires word-base pre-read. */
    if ((aH & 0xF0U) == 0xE0U) {
        base = addr & (uint16_t)~0x0003U;
        (void)XBYTE[base];
        NOP();
        NOP();
        NOP();
        NOP();
        if (addr == base) {
            for (i = 0U; i < 4U; i++)
                cmd_buf[3U + i] = XBYTE[addr + i];
        } else {
            (void)XBYTE[base];
            cmd_buf[3] = XBYTE[addr];
        }
        return;
    }

    for (i = 0U; i < 4U; i++)
        cmd_buf[3U + i] = XBYTE[addr + i];
}

static void vendor_write_data(void) MS_NONBANKED
{
    uint16_t addr;

    /* Stock soft-reenum escape (0xDD 0xFF 0x5A) also exits HID-only mode cleanly. */
    if (cmd_buf[1] == 0xDDU && cmd_buf[2] == 0xFFU && cmd_buf[3] == 0x5AU) {
        hid_only = 0;
        reenum_pending = 1;
        XBYTE[XRAM_REENUM_FLAG] = 1U;
        return;
    }
    if (cmd_buf[1] == 0U)
        return;
    addr = cmd_be16(1U);
    if (addr == 0xF202U)
        addr = 0xD002U;
    if (hid_spi_busy() != 0U && addr == REG_PIN_MUX)
        return;
    XBYTE[addr] = cmd_buf[3];
    if (addr == XRAM_REENUM_FLAG && cmd_buf[3] != 0U)
        reenum_pending = 1;
}

static const __code uint8_t hid_sfr_addr[] = {
    0x80U, 0x88U, 0x89U, 0x8EU, 0x90U, 0x98U, 0x99U,
    0xA0U, 0xA1U, 0xA2U, 0xAAU, 0xB0U, 0xB1U, 0xB2U,
    0xBAU, 0xBCU, 0xBDU, 0xBEU, 0xBFU, 0xC7U, 0xC8U,
    0xC9U, 0xCAU,
#if MS_IS_S_SERIES
    0xFAU, 0xFCU, 0xFEU, 0xFDU,
#endif
};

static uint8_t hid_sfr_find(uint8_t r) MS_NONBANKED
{
    uint8_t i;

    for (i = 0U; i < (uint8_t)sizeof(hid_sfr_addr); i++) {
        if (hid_sfr_addr[i] == r)
            return i;
    }
    return 0xFFU;
}

static uint8_t vendor_read_sfr_val(uint8_t idx) MS_NONBANKED
{
    /* SFR whitelist: 23 SFRs on V2, 27 SFRs on V3 S (never read write-only 0xFF). */
    switch (hid_sfr_find(idx)) {
    case 0U:  return P0;
    case 1U:  return TCON;
    case 2U:  return TMOD;
    case 3U:  return SFR_8E;
    case 4U:  return P1;
    case 5U:  return SCON;
    case 6U:  return SBUF;
    case 7U:  return P2;
    case 8U:  return P1_CFG;
    case 9U:  return SFR_A2;
    case 10U: return SFR_AA;
    case 11U: return P3;
    case 12U: return P3_CFG;
    case 13U: return SFR_B2;
    case 14U: return SFR_BA;
    case 15U: return T1_BC;
    case 16U: return T1_BD;
    case 17U: return T1_BE;
    case 18U: return T1_BF;
    case 19U: return SPIM_CFG;
    case 20U: return SPIM_CMD;
    case 21U: return SPIM_DATA;
    case 22U: return SPIM_CTRL;
#if MS_IS_S_SERIES
    case 23U: return SFR_FA;
    case 24U: return CPU_CLK_SFR;
    case 25U: return SFR_FE;
    case 26U: return SFR_FD;
    default:  return 0U;
#else
    default:  return cmd_buf[2];
#endif
    }
}

static void vendor_write_sfr(void) MS_NONBANKED
{
    uint8_t r = cmd_buf[1];
    uint8_t v = cmd_buf[2];

    if ((r == 0xA0U || r == 0xB0U || r == 0xB1U || (r >= 0xC7U && r <= 0xCAU))
        && hid_spi_busy() != 0U)
        return;

    /* Stock SFR write whitelist (23 V2 / 26 V3 S; 0xFD is read-only, never 0xFF). */
    switch (hid_sfr_find(r)) {
    case 0U:  P0        = v; break;
    case 1U:  TCON      = v; break;
    case 2U:  TMOD      = v; break;
    case 3U:  SFR_8E    = v; break;
    case 4U:  P1        = v; break;
    case 5U:  SCON      = v; break;
    case 6U:  SBUF      = v; break;
    case 7U:  P2        = v; break;
    case 8U:  P1_CFG    = v; break;
    case 9U:  SFR_A2    = v; break;
    case 10U: SFR_AA    = v; break;
    case 11U: P3        = v; break;
    case 12U: P3_CFG    = v; break;
    case 13U: SFR_B2    = v; break;
    case 14U: SFR_BA    = v; break;
    case 15U: T1_BC     = v; break;
    case 16U: T1_BD     = v; break;
    case 17U: T1_BE     = v; break;
    case 18U: T1_BF     = v; break;
    case 19U: SPIM_CFG  = v; break;
    case 20U: SPIM_CMD  = v; break;
    case 21U: SPIM_DATA = v; break;
    case 22U: SPIM_CTRL = v; break;
#if MS_IS_S_SERIES
    case 23U: SFR_FA      = v; break;
    case 24U: CPU_CLK_SFR = v; break;
    case 25U: SFR_FE      = v; break;
#endif
    default:  break;
    }
}

static void spi_prep_cmd_addr(void) MS_NONBANKED
{
    spi_ensure_ready();
    spi_set_addr24(cmd_buf[1], cmd_be16(2U));
}

static void vendor_flash_write_burst(void) MS_NONBANKED
{
    uint8_t n;

    if (cmd_buf[1] != 0U) {
        spi_set_addr24(cmd_buf[2], cmd_be16(3U));
        f8_rem = cmd_be16(5U);
        if (f8_rem > 4096U)
            f8_rem = 4096U;
        return;
    }
    if (f8_rem == 0U)
        return;
    n = (f8_rem < 6U) ? (uint8_t)f8_rem : 6U;
    spi_ensure_ready();
    spi_write_cur((uint16_t)n, &cmd_buf[2]);
    f8_rem -= (uint16_t)n;
}

static void vendor_flash_read_burst(void) MS_NONBANKED
{
    uint16_t n;
    uint16_t lo;
    uint8_t hi;

    /* Offset field sits at cmd_buf[5..6] BE16. */
    n = cmd_be16(5U);
    if (n > 4088U)
        n = 4088U;
    lo = f7_lo + n;
    hi = f7_hi;
    if (lo < f7_lo)
        hi++;
    spi_ensure_ready();
    spi_set_addr24(hi, lo);
    spi_read_cur(8U, cmd_buf);
}

static void vendor_flash_size(void) MS_NONBANKED
{
    uint32_t sz;

    hid_spi_todo = 0U;
    if (hid_spi_busy() != 0U) {
        sz = 0UL;
    } else {
        spi_ensure_ready();
        sz = spi_flash_size_bytes();
    }
#if MS_IS_S_SERIES
    /* V3 1-byte shift: wire reply [0x01, 0xF4, sz[3..0], 0, 0, 0] matches ms213x-proto. */
    cmd_buf[0] = HID_OP_FLASH_SIZE;
    put_be32_x(&cmd_buf[1], sz);
    cmd_buf[5] = 0U;
    cmd_buf[6] = 0U;
    cmd_buf[7] = 0U;
#else
    cmd_buf[1] = HID_OP_FLASH_SIZE;
    put_be32_x(&cmd_buf[2], sz);
    cmd_buf[6] = 0U;
    cmd_buf[7] = 0U;
#endif
}

static void vendor_cmd_exec(void) MS_NONBANKED
{
    uint8_t op = cmd_buf[0];

    switch (op) {
    case HID_OP_OPEN_CFG:
#if MS_IS_S_SERIES && !MS_DEMO_HOOKS
        if (cmd_buf[1] == CFG_SUB_TESTGEN || cmd_buf[1] == CFG_SUB_OSD_CMD) {
            testgen_hid_cmd();
            return;
        }
#endif
        cfg_hid_cmd(cmd_buf);
        return;
    case HID_OP_READ_DATA:
        vendor_read_data();
        return;
    case HID_OP_WRITE_ONE_BYTE:
        vendor_write_data();
        return;
    case HID_OP_READ_SFR_DATA:
        cmd_buf[2] = vendor_read_sfr_val(cmd_buf[1]);
        return;
    case HID_OP_WRITE_SFR_DATA:
        vendor_write_sfr();
        return;
    case HID_OP_FLASH_SIZE:
        vendor_flash_size();
        return;
    case HID_OP_HID_ONLY_SET:
    {
        uint8_t want = 0U;

        if (cmd_buf[1] > 1U) {
            if (recovery_mode
                && cmd_buf[1] == 0x5AU
                && cmd_buf[2] == 0xA5U
                && cmd_buf[3] == 0x3CU)
                cold_reset_pending = 1U;
            return;
        }
        if (cmd_buf[1] != 0U) {
            want = 1U;
            if (hid_spi_busy() == 0U)
                spi_init();
        }
        if (want != (uint8_t)hid_only) {
            hid_only = want;
            reenum_pending = 1;
            XBYTE[XRAM_REENUM_FLAG] = 1U;
        }
        return;
    }
    case HID_OP_ERASE_PENDING:
        cmd_buf[1] = HID_OP_ERASE_PENDING;
        cmd_buf[2] = erase_pending ? 1U : 0U;
        hid_spi_todo = 0U;
        return;
    case HID_OP_BULK_ARM:
        if (hid_spi_busy() != 0U) {
            hid_spi_todo = 0U;
#if MS_IS_S_SERIES && MS_DEMO_HOOKS
#if MS_DEMO_HID_SDRAM_UPLOAD
            hid_sdram_todo = 0U;
#endif
#if MS_DEMO_HID_BULK_RX
            demo_hid_bulk_reset();
#endif
#endif
            return;
        }
#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_HID_BULK_RX
        demo_hid_bulk_reset();
#endif
#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_HID_SDRAM_UPLOAD
        if (cmd_buf[7] == 0x01U) {
            uint8_t pghi = cmd_buf[1] & 0x07U;
            uint8_t pglo = cmd_buf[2];
            uint16_t pg = ((uint16_t)pghi << 8) | (uint16_t)pglo;
            uint16_t ofs = cmd_be16(3U);
            hid_spi_todo = 0U;
            hid_sd.wn = 0U;
            if (ofs < 4096U && (ofs & 3U) == 0U && demo_hid_sdram_can_arm(pg, ofs) != 0U) {
                hid_sd.pg_lo   = pglo;
                hid_sd.pg_hi   = (uint8_t)(0x80U | pghi);
                hid_sd.ofs     = ofs;
                hid_sdram_todo = cmd_be16(5U);
            } else {
                hid_sdram_todo = 0U;
            }
            return;
        }
        hid_sdram_todo = 0U;
#endif
        spi_set_addr24(cmd_buf[2], cmd_be16(3U));
        hid_spi_todo = cmd_be16(5U);
#if MS_IS_S_SERIES
        /* Do not route SDRAM bulk selection (cmd_buf[7] != 0) to SPI flash. */
        if (cmd_buf[7] != 0U)
            hid_spi_todo = 0U;
#endif
        return;
    case HID_OP_READ_FLASH_8:
    case HID_OP_READ_FLASH_BURST:
        if (op == HID_OP_READ_FLASH_BURST && cmd_buf[1] != 0U) {
            f7_hi = cmd_buf[2];
            f7_lo = cmd_be16(3U);
            return;
        }
        if (hid_spi_busy() != 0U) {
            if (!erase_pending)
                dwc.ep0_stall = 1U;
            return;
        }
        if (op == HID_OP_READ_FLASH_8) {
            spi_prep_cmd_addr();
            spi_read_cur(8U, cmd_buf);
        } else {
            vendor_flash_read_burst();
        }
        return;
    case HID_OP_ERASE_DEFER:
    case HID_OP_WRITE_FLASH_1:
    case HID_OP_WRITE_FLASH_4:
    case HID_OP_WRITE_FLASH_BRST:
    case HID_OP_ERASE_SECTOR:
    case HID_OP_ERASE_CHIP:
        if (!recovery_mode) {
            dwc.ep0_stall = 1U;
            return;
        }
        if (op == HID_OP_ERASE_DEFER) {
            erase_pending = 1;
            return;
        }
        if (hid_spi_busy() != 0U)
            return;
        if (op == HID_OP_WRITE_FLASH_BRST) {
            vendor_flash_write_burst();
            return;
        }
        if (op == HID_OP_ERASE_CHIP) {
            spi_ensure_ready();
            (void)spi_erase_fw_region();
            return;
        }
        spi_prep_cmd_addr();
        if (op == HID_OP_ERASE_SECTOR)
            (void)spi_erase_sector_cur();
        else
            spi_write_cur((op == HID_OP_WRITE_FLASH_1) ? 1U : 4U, &cmd_buf[4]);
        return;
    default:
#if MS_IS_S_SERIES
        dwc.ep0_stall = 1U;
#endif
        return;
    }
}

static uint8_t hid_bulk_ready(void) MS_NONBANKED
{
    if (usb_disconnecting() != 0U)
        return 0U;
    /* DMA_HID_BULK_OUT(0x0000)/IN(0x4000) alias active UVC DMA_VIDEO_A(0x0000..0x7FFF). */
    if (!recovery_mode && (stream_live != 0U || video_running != 0U))
        return 0U;
    return (hid_spi_todo != 0U && hid_spi_busy() == 0U && setup.wLength >= 2U) ? 1U : 0U;
}

static uint16_t hid_bulk_clamp(void) MS_NONBANKED
{
    uint16_t max_rep = (setup.wValue_lo == 0x02U) ? 64U : 4096U;
    uint16_t chunk;

    if (setup.wLength > max_rep)
        setup.wLength = max_rep;
    chunk = setup.wLength - 1U;
    if (hid_spi_todo < chunk)
        chunk = hid_spi_todo;
    return chunk;
}

static void hid_bulk_in(void) MS_NONBANKED
{
    uint16_t chunk;

#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_HID_SDRAM_UPLOAD
    if (hid_sdram_todo != 0U) {
        dwc.ep0_stall = 1U;
        return;
    }
#endif
    if (!hid_bulk_ready()) {
        dwc.ep0_stall = 1U;
        return;
    }
    chunk = hid_bulk_clamp();
    setup.wLength = chunk + 1U;
    spi_ensure_ready();
    spi_read_to_dma(chunk, setup.wValue_lo);
    hid_spi_todo -= chunk;
    dwc.ep0_bulk = 1U;
}

#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_HID_SDRAM_UPLOAD
/*
 * MS2131S silicon laws: ZERO XRAM accesses while REG_WIN_PAGE_HI[7]==1,
 * and always commit full 32-bit aligned 4-byte words with EA=0 + SFR_8E=2.
 */
static void hid_sdram_commit_word(void) MS_NONBANKED
{
    __asm
        mov     dptr, #_hid_sd
        movx    a, @dptr
        mov     r0, a
        inc     dptr
        movx    a, @dptr
        mov     r1, a
        inc     dptr
        movx    a, @dptr
        mov     r2, a
        inc     dptr
        movx    a, @dptr
        mov     r3, a
        inc     dptr
        movx    a, @dptr
        anl     a, #0xFC
        mov     r4, a
        inc     dptr
        movx    a, @dptr
        anl     a, #0x0F
        add     a, #0x80
        mov     r5, a
        inc     dptr
        movx    a, @dptr
        mov     r6, a
        inc     dptr
        movx    a, @dptr
        mov     b, a

        mov     r7, #0x00
        jnb     _EA, 00003$
        mov     r7, #0x01
    00003$:
        clr     _EA
        push    0x8E
        mov     0x8E, #0x02
        mov     dptr, #0xF057
        mov     a, r6
        movx    @dptr, a
        inc     dptr
        mov     a, b
        movx    @dptr, a

        mov     dpl, r4
        mov     dph, r5
        mov     a, r0
        movx    @dptr, a
        inc     dptr
        mov     a, r1
        movx    @dptr, a
        inc     dptr
        mov     a, r2
        movx    @dptr, a
        inc     dptr
        mov     a, r3
        movx    @dptr, a
        inc     dptr
        mov     r4, dpl
        mov     r5, dph

        mov     dptr, #0xF058
        clr     a
        movx    @dptr, a
        pop     0x8E
        mov     a, r7
        jz      00004$
        setb    _EA
    00004$:

        mov     dptr, #(_hid_sd + 4)
        mov     a, r5
        cjne    a, #0x90, 00001$
        clr     a
        movx    @dptr, a
        inc     dptr
        movx    @dptr, a
        inc     dptr
        movx    a, @dptr
        inc     a
        movx    @dptr, a
        jnz     00002$
        inc     dptr
        movx    a, @dptr
        inc     a
        movx    @dptr, a
        sjmp    00002$
    00001$:
        add     a, #0x80
        mov     r5, a
        mov     a, r4
        movx    @dptr, a
        inc     dptr
        mov     a, r5
        movx    @dptr, a
    00002$:
    __endasm;
}

void hid_sdram_stream_begin(uint16_t start_page, uint16_t start_ofs) MS_NONBANKED
{
    hid_sd.pg_lo = (uint8_t)start_page;
    hid_sd.pg_hi = (uint8_t)(0x80U | ((uint8_t)(start_page >> 8) & 0x07U));
    hid_sd.ofs   = start_ofs & 0x0FFCU;
    hid_sd.wn    = 0U;
}

void hid_sdram_stream_feed(const __xdata uint8_t *src, uint8_t len) MS_NONBANKED
{
    uint8_t wn = hid_sd.wn;
    uint8_t i = 0U;

    if (len == 0U)
        return;
    do {
        hid_sd.w[wn++] = src[i++];
        if (wn == 4U) {
            hid_sdram_commit_word();
            wn = 0U;
        }
    } while (--len != 0U);
    hid_sd.wn = wn;
}
#endif

static void hid_bulk_out(void) MS_NONBANKED
{
    uint16_t rem;
    uint16_t n;
    uint16_t dma_ofs = DMA_HID_BULK_OUT;
    uint8_t skip = 1U;

#if MS_IS_S_SERIES && MS_DEMO_HOOKS
    if (!recovery_mode) {
#if MS_DEMO_HID_SDRAM_UPLOAD
        if (hid_sdram_todo == 0U || setup.wLength < 2U) {
            dwc.ep0_stall = 1U;
            return;
        }
        if (dwc.ep0_bulk == 2U)
            dma_ofs = DMA_EP0_IN_BUF;
        rem = setup.wLength - 1U;
        if (hid_sdram_todo < rem)
            rem = hid_sdram_todo;
#else
        dwc.ep0_stall = 1U;
        return;
#endif
    } else {
        if (!hid_bulk_ready()) {
            dwc.ep0_stall = 1U;
            return;
        }
        rem = hid_bulk_clamp();
    }
#elif MS_IS_S_SERIES
    if (!recovery_mode) {
        if (osd_rx_armed == 0U || osd_rx_rem == 0U || osd_sdram_wake_req != 0U
            || (XBYTE[REG_SYS_F003] & 0x40U) == 0U || setup.wLength < 2U) {
            dwc.ep0_stall = 1U;
            return;
        }
        if (dwc.ep0_bulk == 2U)
            dma_ofs = DMA_EP0_IN_BUF;
        rem = setup.wLength - 1U;
        if (osd_rx_rem < rem)
            rem = osd_rx_rem;
    } else {
        if (!hid_bulk_ready()) {
            dwc.ep0_stall = 1U;
            return;
        }
        rem = hid_bulk_clamp();
    }
#else
    if (!recovery_mode || !hid_bulk_ready()) {
        dwc.ep0_stall = 1U;
        return;
    }
    rem = hid_bulk_clamp();
#endif

    while (rem > 0U) {
        dma_read_xdata(dma_ofs, spi_buf, 256U);
        if (skip != 0U) {
            if (spi_buf[0] != setup.wValue_lo) {
                dwc.ep0_stall = 1U;
                return;
            }
            if (recovery_mode) {
                hid_spi_todo -= rem;
                spi_ensure_ready();
            }
#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_HID_SDRAM_UPLOAD
            else {
                hid_sdram_todo -= rem;
            }
#endif
        }
        n = 256U - (uint16_t)skip;
        if (rem < n)
            n = rem;
#if MS_IS_S_SERIES && MS_DEMO_HOOKS
#if MS_DEMO_HID_SDRAM_UPLOAD
        if (!recovery_mode)
            hid_sdram_stream_feed(&spi_buf[skip], (uint8_t)n);
        else
#endif
            spi_write_cur(n, &spi_buf[skip]);
#elif MS_IS_S_SERIES
        if (!recovery_mode)
            osd_rx_write_chunk(skip, n);
        else
            spi_write_cur(n, &spi_buf[skip]);
#else
        spi_write_cur(n, &spi_buf[skip]);
#endif
        rem -= n;
        skip = 0U;
        dma_ofs += 256U;
    }
}

static void hid_stage_numbered_reply(void) MS_NONBANKED
{
    uint8_t i;

    /* Stage into separate hid_tx[9] so double GET_REPORT is idempotent. */
    hid_tx[0] = 0x01U;
    for (i = 0U; i < 8U; i++)
        hid_tx[1U + i] = cmd_buf[i];
    if (setup.wLength > 9U)
        setup.wLength = 9U;
    dma_write_xdata(DMA_EP0_IN_BUF, hid_tx, setup.wLength);
}

void hid_class_setup(void) MS_NONBANKED
{
    uint16_t max_rep;

    if (setup.bRequest == HID_REQ_GET_REPORT) {
        if (setup.bmRequestType != 0xA1U || setup.wLength == 0U)
            goto stall;
        if (hid_is_bulk_report() != 0U) {
            hid_bulk_in();
            return;
        }
#if MS_IS_S_SERIES
        /* S-series strictly rejects wValue == 0x0300; Report ID 1 only for commands. */
        if (setup.wValue != HID_REPORT_FEATURE_1)
            goto stall;
        hid_stage_numbered_reply();
        return;
#else
        if (recovery_mode) {
            if (setup.wValue != HID_REPORT_FEATURE_1)
                goto stall;
            hid_stage_numbered_reply();
            return;
        }
        /* Accept 0x0300 (hidraw) and any 8B feature report (0x0301/hsdaoh 0x03xx); stall 9B 0x0301. */
        if (setup.wValue != HID_REPORT_FEATURE_0
            && !(setup.wValue_hi == 0x03U && setup.wLength == 8U))
            goto stall;
        if (setup.wLength > 8U)
            setup.wLength = 8U;
        dma_write_xdata(DMA_EP0_IN_BUF, cmd_buf, setup.wLength);
        return;
#endif
    }

    if (setup.bRequest == HID_REQ_SET_REPORT) {
        if (setup.bmRequestType != 0x21U)
            goto stall;
        if (hid_is_bulk_report() != 0U) {
            max_rep = (setup.wValue_lo == 0x02U) ? 64U : 4096U;
#if MS_IS_S_SERIES && MS_DEMO_HOOKS
            if (!recovery_mode) {
                if (usb_disconnecting() != 0U || setup.wLength < 2U)
                    goto stall;
#if MS_DEMO_HID_SDRAM_UPLOAD
                if (hid_sdram_todo != 0U) {
                    uint16_t sd_max = (setup.wValue_lo == 0x02U) ? 64U : 2048U;
                    if (setup.wLength > sd_max)
                        goto stall;
                    dwc.ep0_bulk = 2U;
                    return;
                }
#endif
#if MS_DEMO_HID_BULK_RX
                if (setup.wLength <= 2048U
                    && demo_hid_bulk_ready(setup.wValue_lo, setup.wLength) != 0U) {
                    dwc.ep0_bulk = 2U;
                    return;
                }
#endif
                goto stall;
            }
            if (!hid_bulk_ready() || setup.wLength > max_rep)
                goto stall;
#elif MS_IS_S_SERIES
            if (!recovery_mode) {
                if (osd_rx_armed == 0U || osd_rx_rem == 0U || osd_sdram_wake_req != 0U
                    || (XBYTE[REG_SYS_F003] & 0x40U) == 0U || usb_disconnecting() != 0U
                    || setup.wLength < 2U || setup.wLength > max_rep)
                    goto stall;
                if (setup.wLength <= 2048U) {
                    dwc.ep0_bulk = 2U;
                    return;
                }
                if (stream_live != 0U || video_running != 0U)
                    goto stall;
                dwc.ep0_bulk = 1U;
                return;
            }
            if (!hid_bulk_ready() || setup.wLength > max_rep)
                goto stall;
#else
            if (!recovery_mode || !hid_bulk_ready() || setup.wLength > max_rep)
                goto stall;
#endif
            dwc.ep0_bulk = 1U;
            return;
        }
#if MS_IS_S_SERIES
        /* Strictly STALL wValue == 0x0300 and malformed reports with 0 SPI writes.
         * Accept padded SET_REPORT(0x0301) up to 4096 B from OS HID stacks. */
        if (setup.wValue != HID_REPORT_FEATURE_1
            || setup.wLength < 9U || setup.wLength > 4096U)
            goto stall;
        if (setup.wLength > dwc.eps[0].maxpacket) {
            if (!recovery_mode && (stream_live != 0U || video_running != 0U))
                goto stall;
            dwc.ep0_bulk = 1U;
        }
#else
        if (recovery_mode) {
            if (setup.wValue != HID_REPORT_FEATURE_1
                || setup.wLength < 9U || setup.wLength > 4096U)
                goto stall;
            if (setup.wLength > dwc.eps[0].maxpacket)
                dwc.ep0_bulk = 1U;
        } else {
            if (setup.wValue_hi != 0x03U || setup.wLength != 8U)
                goto stall;
        }
#endif
        return;
    }

    if (setup.bRequest == HID_REQ_GET_IDLE) {
        if (setup.bmRequestType != 0xA1U || setup.wLength == 0U)
            goto stall;
        hid_tx[0] = hid_idle_4ms;
        setup.wLength = 1U;
        dma_write_xdata(DMA_EP0_IN_BUF, hid_tx, 1U);
        return;
    }

    if (setup.bRequest == HID_REQ_SET_IDLE) {
        if (setup.bmRequestType != 0x21U || setup.wLength != 0U)
            goto stall;
        hid_idle_4ms = setup.wValue_hi;
        return;
    }

stall:
    dwc.ep0_stall = 1U;
}

void hid_class_out_complete(void) MS_NONBANKED
{
    uint8_t i;

    if (setup.bRequest != HID_REQ_SET_REPORT) {
        dwc.ep0_stall = 1U;
        return;
    }

    /* Ignore further vendor/bulk SET_REPORT traffic once re-enum or cold reset is armed. */
    if (usb_disconnecting() != 0U)
        return;

    if (hid_is_bulk_report() != 0U) {
#if MS_IS_S_SERIES && MS_DEMO_HOOKS && MS_DEMO_HID_BULK_RX
        if (!recovery_mode && dwc.ep0_bulk == 2U
#if MS_DEMO_HID_SDRAM_UPLOAD
            && hid_sdram_todo == 0U
#endif
           ) {
            demo_hid_bulk_rx(setup.wValue_lo, (uint16_t)(setup.wLength - 1U));
            return;
        }
#endif
        hid_bulk_out();
        return;
    }

#if MS_IS_S_SERIES
    if (setup.wValue != HID_REPORT_FEATURE_1
        || setup.wLength < 9U || setup.wLength > 4096U) {
        dwc.ep0_stall = 1U;
        return;
    }
    dma_read_xdata(dwc.ep0_bulk ? DMA_HID_BULK_OUT : DMA_EP0_OUT_BUF, hid_rx, 9U);
    if (hid_rx[0] != 0x01U) {
        dwc.ep0_stall = 1U;
        return;
    }
    for (i = 0U; i < 8U; i++)
        cmd_buf[i] = hid_rx[1U + i];
#else
    if (recovery_mode) {
        dma_read_xdata(dwc.ep0_bulk ? DMA_HID_BULK_OUT : DMA_EP0_OUT_BUF, hid_rx, 9U);
        if (hid_rx[0] != 0x01U) {
            dwc.ep0_stall = 1U;
            return;
        }
        for (i = 0U; i < 8U; i++)
            cmd_buf[i] = hid_rx[1U + i];
    } else {
        dma_read_xdata(DMA_EP0_OUT_BUF, cmd_buf, 8U);
    }
#endif

    vendor_cmd_exec();
}
