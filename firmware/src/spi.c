/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#if MS_DEMO_HOOKS
#include "board.h"
#endif
#include "dwc3.h"
#include "spi.h"

enum spi_cmd {
    SPI_CMD_PP     = 0x02,
    SPI_CMD_READ   = 0x03,
    SPI_CMD_RDSR   = 0x05,
    SPI_CMD_WREN   = 0x06,
    SPI_CMD_SE_4K  = 0x20,
    SPI_CMD_RDUID  = 0x4B,
    SPI_CMD_BE_32K = 0x52,
    SPI_CMD_RDID   = 0x9F,
    SPI_CMD_BE_64K = 0xD8,
};

#if MS_IS_S_SERIES
#define SPI_SERIAL_ADDR_LO      0x8040U
enum spi_layout {
    SPI_FW_SECTORS      = 25,
    SPI_SERIAL_ADDR_HI  = 0x01,
    SPI_SERIAL_SAVE_LEN = 16,
};
#else
#define SPI_SERIAL_ADDR_LO      0xFC40U
enum spi_layout {
    SPI_FW_SECTORS      = 16,
    SPI_SERIAL_ADDR_HI  = 0x00,
    SPI_SERIAL_SAVE_LEN = 8,
};
#endif

enum spi_ctrl_const {
    SPI_SR_WIP       = 0x01,
    SPIM_CFG_ON      = 0xD0,
    SPIM_CMD_NEXT    = 0xC0,
    SPIM_CTRL_BURST  = 0xC0,
    SPI_POLL_LIMIT   = 4096,
};

__xdata uint8_t  spi_ahi;
__xdata uint16_t spi_alo;
#if MS_DEMO_HOOKS && MS_DEMO_SPI_ISR_GEN
volatile __xdata uint8_t spi_isr_gen = 0U;
#define SPI_ISR_BUMP() (spi_isr_gen++)
#else
#define SPI_ISR_BUMP() ((void)0)
#endif
static __xdata uint8_t  spi_probe;
static __xdata uint8_t  spi_serial_save[SPI_SERIAL_SAVE_LEN];

/* Bounded poll prevents hanging the 8051 if SPI clock/hardware is wedged. */
static uint8_t spi_wait_done(void) MS_NONBANKED
{
    uint16_t lim = SPI_POLL_LIMIT;

    while (!SPIM_DONE) {
        if (--lim == 0U)
            return 0U;
    }
    return 1U;
}

void spi_init(void) MS_NONBANKED
{
    /* Keep PIN_MUX bit 4 set at idle and flush RX FIFO so 0xF4/dump never shifts or wedges. */
    XBYTE[REG_PIN_MUX] = (XBYTE[REG_PIN_MUX] | 0x10U) & (uint8_t)~0x80U;
    P3_2 = 0;
    P2_2 = 1;
    SPIM_CTRL &= (uint8_t)~SPIM_CTRL_BURST;
    SPIM_CFG &= (uint8_t)~0x4CU;
#if MS_DEMO_HOOKS
#ifdef MS_DEMO_SPI_DIV
    SPIM_CTRL &= (uint8_t)~0x03U;
    SPIM_CFG = (SPIM_CFG & 0xF0U) | ((uint8_t)(MS_DEMO_SPI_DIV) & 0x03U) | SPIM_CFG_ON;
#else
    if (cpu_mhz >= 96U) {
        SPIM_CTRL &= (uint8_t)~0x03U;
        SPIM_CFG = (SPIM_CFG & 0xF0U) | 0x02U | SPIM_CFG_ON;
    } else {
        SPIM_CFG |= SPIM_CFG_ON;
    }
#endif
#else
    SPIM_CFG |= SPIM_CFG_ON;
#endif
    SPIM_CMD = SPIM_CMD_NEXT;
    (void)SPIM_DATA;
    (void)SPIM_DATA;
    (void)SPIM_DATA;
    (void)SPIM_DATA;
}

void spi_ensure_ready(void) MS_NONBANKED
{
    if ((XBYTE[REG_PIN_MUX] & 0x10U) == 0U
        || (SPIM_CFG & SPIM_CFG_ON) != SPIM_CFG_ON
        || (SPIM_CTRL & SPIM_CTRL_BURST) != 0U
        || P3_2 != 0) {
        spi_init();
    }
}

void spi_set_addr24(uint8_t a2, uint16_t a10) MS_NONBANKED
{
    spi_ahi = a2;
    spi_alo = a10;
}

static void spi_addr_add(uint16_t n) MS_NONBANKED
{
    uint16_t prev = spi_alo;

    spi_alo += n;
    if (spi_alo < prev)
        spi_ahi++;
}

uint8_t spi_xfer_byte(uint8_t tx) MS_NONBANKED
{
    SPIM_DATA = tx;
    if (!spi_wait_done()) {
        (void)SPIM_DATA;
        return 0xFFU;
    }
    SPIM_DONE = 1;
    return SPIM_DATA;
}

void spi_cmd_addr(uint8_t op) MS_NONBANKED
{
    SPI_ISR_BUMP();
    P2_2 = 0;
    (void)spi_xfer_byte(op);
    (void)spi_xfer_byte(spi_ahi);
    (void)spi_xfer_byte((uint8_t)(spi_alo >> 8));
    (void)spi_xfer_byte((uint8_t)spi_alo);
}

static void spi_wren(void) MS_NONBANKED
{
    SPI_ISR_BUMP();
    P2_2 = 0;
    (void)spi_xfer_byte(SPI_CMD_WREN);
    P2_2 = 1;
}

static void spi_wait_wip(void) MS_NONBANKED
{
    uint8_t pass;
    uint16_t poll;
    uint8_t st;

    SPI_ISR_BUMP();
    for (pass = 16U; pass > 0U; pass--) {
        for (poll = 60000U; poll > 0U; poll--) {
            P2_2 = 0;
            (void)spi_xfer_byte(SPI_CMD_RDSR);
            st = spi_xfer_byte(0xFFU);
            P2_2 = 1;
            if ((st & SPI_SR_WIP) == 0U)
                return;
        }
    }
}

void spi_read_cur(uint16_t len, __xdata uint8_t *dst) MS_NONBANKED
{
    if (len == 0U)
        return;
    spi_cmd_addr(SPI_CMD_READ);
    while (len > 0U) {
        *dst++ = spi_xfer_byte(0xFFU);
        len--;
    }
    P2_2 = 1;
}

void spi_read(uint32_t addr, uint16_t len, __xdata uint8_t *dst) MS_NONBANKED
{
    spi_set_addr24((uint8_t)(addr >> 16), (uint16_t)addr);
    spi_read_cur(len, dst);
}

void spi_read_to_dma(uint16_t len, uint8_t report_id) MS_NONBANKED
{
    uint8_t saved_ea;
    uint8_t b0;
    uint8_t chunk;
    uint8_t i;
    uint16_t words;
    uint16_t dma_ofs = DMA_HID_BULK_IN;

    if (len == 0U)
        return;
    spi_cmd_addr(SPI_CMD_READ);
    spi_addr_add(len);

    /* Stream [report_id, payload...] into 32-bit Window B in 64-byte bursts;
     * releasing EA between bursts bounds IRQ latency while preserving b0. */
    words = (len >> 2) + 1U;
    b0 = report_id;
    saved_ea = EA ? 1U : 0U;
    while (words > 0U) {
        chunk = (words > 16U) ? 16U : (uint8_t)words;
        i = chunk;
        EA = 0;
        REGB_ADDR_L = (uint8_t)dma_ofs;
        REGB_ADDR_H = (uint8_t)(dma_ofs >> 8);
        REGB_D0 = b0;
        do {
            REGB_D1 = spi_xfer_byte(0xFFU);
            REGB_D2 = spi_xfer_byte(0xFFU);
            REGB_D3 = spi_xfer_byte(0xFFU);
            b0 = spi_xfer_byte(0xFFU);
            REGB_D0 = b0;
        } while (--i != 0U);
        if (saved_ea != 0U)
            EA = 1;
        dma_ofs += (uint8_t)(chunk << 2);
        words -= (uint16_t)chunk;
    }
    P2_2 = 1;
}

void spi_write_cur(uint16_t len, const __xdata uint8_t *src) MS_NONBANKED
{
    uint16_t n;
    uint8_t b;

    while (len > 0U) {
        n = 256U - (uint16_t)((uint8_t)spi_alo);
        if (len < n)
            n = len;
        spi_wren();
        spi_cmd_addr(SPI_CMD_PP);
        len -= n;
        spi_addr_add(n);
        b = (uint8_t)n;
        do {
            (void)spi_xfer_byte(*src++);
        } while (--b != 0U);
        P2_2 = 1;
        spi_wait_wip();
    }
}

void spi_erase_cmd_wait(uint8_t op) MS_NONBANKED
{
    spi_wren();
    spi_cmd_addr(op);
    P2_2 = 1;
    spi_wait_wip();
}

static uint8_t spi_erase_try(uint8_t op, uint8_t mark) MS_NONBANKED
{
    /* Program a witness byte if already 0xFF so post-erase 0xFF proves the opcode ran. */
    spi_read_cur(1U, &spi_probe);
    if (spi_probe == 0xFFU) {
        spi_wren();
        spi_cmd_addr(SPI_CMD_PP);
        (void)spi_xfer_byte(mark);
        P2_2 = 1;
        spi_wait_wip();
    }
    spi_erase_cmd_wait(op);
    spi_read_cur(1U, &spi_probe);
    return (spi_probe == 0xFFU) ? 0U : 1U;
}

uint8_t spi_erase_sector_cur(void) MS_NONBANKED
{
    uint16_t orig_alo;
    uint8_t err = 1U;

    spi_alo &= 0xF000U;
    orig_alo = spi_alo;
    if (spi_erase_try(SPI_CMD_SE_4K, 0x55U) == 0U)
        return 0U;
    /* Block 32K/64K fallback where it would wipe OSD or NVS sectors. */
#if MS_IS_S_SERIES
    if (spi_ahi == 0x01U && orig_alo >= 0x8000U) {
        spi_alo = orig_alo;
        return 1U;
    }
    if (spi_ahi != 0x01U) {
        spi_alo = 0U;
        if (spi_erase_try(SPI_CMD_BE_64K, 0xAAU) == 0U)
            err = 0U;
    }
    if (err != 0U) {
        spi_alo = orig_alo & 0x8000U;
        err = spi_erase_try(SPI_CMD_BE_32K, 0xAAU);
    }
#else
    if (spi_ahi == 0x01U && orig_alo < 0x2000U) {
        spi_alo = orig_alo;
        return 1U;
    }
    spi_alo = 0U;
    if (spi_erase_try(SPI_CMD_BE_64K, 0xAAU) == 0U) {
        err = 0U;
    } else {
        spi_alo = orig_alo & 0x8000U;
        err = spi_erase_try(SPI_CMD_BE_32K, 0xAAU);
    }
#endif
    spi_alo = orig_alo;
    return err;
}

/* Non-destructive FW-region erase: preserves per-unit serial and V3b OSD / log sectors. */
uint8_t spi_erase_fw_region(void) MS_NONBANKED
{
    uint8_t i;
    uint8_t s;
    uint8_t err = 0U;

    spi_set_addr24(SPI_SERIAL_ADDR_HI, SPI_SERIAL_ADDR_LO);
    spi_read_cur(SPI_SERIAL_SAVE_LEN, spi_serial_save);
    for (s = 0U; s < SPI_SERIAL_SAVE_LEN; s++) {
        uint8_t b = spi_serial_save[s];
#if MS_IS_S_SERIES
        if (b < '0' || b > '9')
            break;
#else
        if (b > 9U)
            break;
#endif
    }

    spi_set_addr24(0U, 0U);
    for (i = 0U; i < SPI_FW_SECTORS; i++) {
        if (spi_erase_sector_cur() != 0U)
            err = 1U;
        spi_addr_add(0x1000U);
    }

    if (s == SPI_SERIAL_SAVE_LEN) {
        spi_set_addr24(SPI_SERIAL_ADDR_HI, SPI_SERIAL_ADDR_LO);
        spi_write_cur(SPI_SERIAL_SAVE_LEN, spi_serial_save);
    }
    return err;
}

uint32_t spi_flash_size_bytes(void) MS_NONBANKED
{
    uint8_t cap;

    SPI_ISR_BUMP();
    P2_2 = 0;
    (void)spi_xfer_byte(SPI_CMD_RDID);
    (void)spi_xfer_byte(0xFFU);
    (void)spi_xfer_byte(0xFFU);
    cap = spi_xfer_byte(0xFFU);
    P2_2 = 1;

    if (cap >= 0x10U && cap <= 0x18U)
        return 1UL << cap;
    return 0UL;
}

#if !MS_BANKED && MS_ENABLE_SPI_UID
uint8_t spi_read_uid(__xdata uint8_t *dst) MS_NONBANKED
{
    uint8_t i = 8U;
    uint8_t or_lo = 0U;
    uint8_t and_lo = 0xFFU;
    uint8_t or_hi = 0U;
    uint8_t and_hi = 0xFFU;

    SPI_ISR_BUMP();
    /* Release continuous-read / QPI mode before JEDEC 0x4B. */
    P2_2 = 0;
    do {
        (void)spi_xfer_byte(0xFFU);
    } while (--i != 0U);
    P2_2 = 1;
    NOP();
    NOP();
    NOP();
    NOP();

    spi_set_addr24(0U, 0U);
    spi_cmd_addr(SPI_CMD_RDUID);
    (void)spi_xfer_byte(0xFFU);
    for (i = 0U; i < 16U; i++) {
        uint8_t b = spi_xfer_byte(0xFFU);
        *dst++ = b;
        if (i < 8U) {
            or_lo |= b;
            and_lo &= b;
        } else {
            or_hi |= b;
            and_hi &= b;
        }
    }
    P2_2 = 1;
    if (or_hi == 0U || and_hi == 0xFFU)
        return (or_lo != 0U && and_lo != 0xFFU) ? 8U : 0U;
    return 16U;
}
#endif
