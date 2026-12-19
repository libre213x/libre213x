/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_audio.h"
#include "config.h"

#if MS_IS_S_SERIES && MS_ENABLE_OSD

#include "board.h"
#include "spi.h"
#include "uvc.h"
#include "video.h"
#include "scaler.h"
#include "audio.h"
#include "osd.h"

#define OSD_FILL_POLL_LIMIT      250U
#define OSD_BAR_FILL_POLLS       1000U
#define OSD_SPI_CHUNK_BYTES      16U
#define OSD_DEBOUNCE_TICKS       4U
#define OSD_UHD_VACTIVE          2160U

#define OSD_YUY2_FILL_HI         0x10U
#define OSD_NV12_Y_FILL_HI       0x0AU
#define OSD_NV12_UV_FILL_HI      0x04U
#define OSD_NV12_UV_BASE_HI      0x0AU

#define OSD_FLASH_UNPROBED       0U
#define OSD_FLASH_PRESENT        1U
#define OSD_FLASH_BLANK          2U

/* SMPTE RP 219-1:2002 (BT.709 limited-range YCbCr) palette entries {Y, Cb, Cr}. */
#define SMPTE_GRAY40             0U
#define SMPTE_W75                1U
#define SMPTE_YEL75              2U
#define SMPTE_CYN75              3U
#define SMPTE_GRN75              4U
#define SMPTE_MAG75              5U
#define SMPTE_RED75              6U
#define SMPTE_BLU75              7U
#define SMPTE_CYN100             8U
#define SMPTE_BLU100             9U
#define SMPTE_YEL100             10U
#define SMPTE_RED100             11U
#define SMPTE_GRAY15             12U
#define SMPTE_NEG_I              13U
#define SMPTE_W100               14U
#define SMPTE_POS_Q              15U
#define SMPTE_BLK0               16U
#define SMPTE_PLUGE_M2           17U
#define SMPTE_PLUGE_P4           18U
#define SMPTE_STEP1              19U
#define SMPTE_STEP2              20U
#define SMPTE_STEP3              21U
#define SMPTE_STEP4              22U
#define SMPTE_STEP5              23U
#define SMPTE_FRAME              24U
#define SMPTE_PLATE_BLK          25U

#define OSD_BG_TOTAL_STEPS       39U

static const __code uint8_t smpte_pal[][3] = {
    { 104U, 128U, 128U }, /* 0:  40% gray */
    { 180U, 128U, 128U }, /* 1:  75% white */
    { 168U,  44U, 136U }, /* 2:  75% yellow */
    { 145U, 147U,  44U }, /* 3:  75% cyan */
    { 133U,  63U,  52U }, /* 4:  75% green */
    {  63U, 193U, 204U }, /* 5:  75% magenta */
    {  51U, 109U, 212U }, /* 6:  75% red */
    {  28U, 212U, 120U }, /* 7:  75% blue */
    { 188U, 154U,  16U }, /* 8:  100% cyan */
    {  32U, 240U, 118U }, /* 9:  100% blue */
    { 219U,  16U, 138U }, /* 10: 100% yellow */
    {  63U, 102U, 240U }, /* 11: 100% red */
    {  49U, 128U, 128U }, /* 12: 15% gray */
    {  16U, 156U,  98U }, /* 13: -I dark blue */
    { 235U, 128U, 128U }, /* 14: 100% white */
    {  16U, 171U, 148U }, /* 15: +Q purple */
    {  16U, 128U, 128U }, /* 16: 0% video black */
    {  12U, 128U, 128U }, /* 17: -2% PLUGE */
    {  25U, 128U, 128U }, /* 18: +4% PLUGE */
    {  52U, 128U, 128U }, /* 19: gray step 1 */
    {  89U, 128U, 128U }, /* 20: gray step 2 */
    { 125U, 128U, 128U }, /* 21: gray step 3 */
    { 162U, 128U, 128U }, /* 22: gray step 4 */
    { 198U, 128U, 128U }, /* 23: gray step 5 */
    { 104U, 128U, 128U }, /* 24: OSD plate border */
    {   0U, 128U, 128U }, /* 25: OSD plate interior (matches osd_luma_lut[0]) */
};

static const __code uint8_t smpte_band_pal[3][9] = {
    {
        SMPTE_GRAY40, SMPTE_W75, SMPTE_YEL75, SMPTE_CYN75, SMPTE_GRN75,
        SMPTE_MAG75, SMPTE_RED75, SMPTE_BLU75, SMPTE_GRAY40
    },
    {
        SMPTE_CYN100, SMPTE_BLU75, SMPTE_BLK0, SMPTE_MAG75, SMPTE_BLK0,
        SMPTE_CYN75, SMPTE_BLK0, SMPTE_W75, SMPTE_BLU100
    },
    {
        SMPTE_YEL100, SMPTE_BLK0, SMPTE_STEP1, SMPTE_STEP2, SMPTE_STEP3,
        SMPTE_STEP4, SMPTE_STEP5, SMPTE_W100, SMPTE_RED100
    },
};

static const __code uint8_t smpte_band3_pal[10] = {
    SMPTE_GRAY15, SMPTE_NEG_I, SMPTE_W100, SMPTE_POS_Q, SMPTE_BLK0,
    SMPTE_PLUGE_M2, SMPTE_BLK0, SMPTE_PLUGE_P4, SMPTE_BLK0, SMPTE_GRAY15
};

/* Exact 4bpp nibble -> video-range luma: (((n << 4) | n) * 0xF3U) / 0xFFU. */
static const __code uint8_t osd_luma_lut[16] = {
    0x00U, 0x10U, 0x20U, 0x30U,
    0x40U, 0x51U, 0x61U, 0x71U,
    0x81U, 0x91U, 0xA2U, 0xB2U,
    0xC2U, 0xD2U, 0xE2U, 0xF3U
};

static const __code uint16_t osd_probe_offsets[4] = {
    0U, 2500U, 5000U, 7500U
};

__xdata uint8_t  osd_logo_active;
__xdata uint8_t  osd_nosig_ready;
__xdata uint16_t osd_row_idx;
__xdata uint16_t osd_area_w;
__xdata uint16_t osd_area_h;
__xdata uint8_t  osd_decim_x2;

static __xdata uint8_t  osd_flash_state;
static __xdata uint8_t  osd_debounce_armed;
static __xdata uint16_t osd_debounce_start;
static __xdata uint8_t  osd_last_fmt;
static __xdata uint8_t  osd_last_frm;
static __xdata uint8_t  osd_bg_step;
static __xdata uint8_t  osd_line_buf[OSD_ROW_BYTES];

/* Module-private XRAM scratch keeps DSEG sloc usage at 0 B. */
static volatile __xdata uint32_t osd_spi_addr;
static __xdata uint16_t osd_spi_rem;
static __xdata uint8_t  osd_spi_ofs;
static __xdata uint8_t  osd_spi_chunk;
static __xdata uint8_t  osd_spi_ex0;
static volatile __xdata uint32_t osd_row_px;
static volatile __xdata uint32_t osd_y_addr;
static volatile __xdata uint32_t osd_uv_addr;
static __xdata uint16_t osd_blit_x;
static __xdata uint16_t osd_blit_y;
static __xdata uint16_t osd_blit_w;
static __xdata uint8_t  osd_blit_col;
static __xdata uint8_t  osd_blit_lim;
static __xdata uint8_t  osd_blit_even;
static __xdata uint8_t  osd_wb[4];
static __xdata uint16_t osd_rx0;
static __xdata uint16_t osd_ry0;
static __xdata uint16_t osd_rw;
static __xdata uint16_t osd_rh;
static __xdata uint8_t  osd_rpal;
static __xdata uint16_t osd_rcnt;
static __xdata uint16_t osd_rstride;
static __xdata uint16_t osd_alo;
static __xdata uint8_t  osd_ahi;
static __xdata uint16_t osd_t0;
static __xdata uint16_t osd_t1;
static __xdata uint16_t osd_t2;
static __xdata uint16_t osd_t3;
static __xdata uint8_t  osd_tb0;
static __xdata uint8_t  osd_tb1;
static __xdata uint8_t  osd_tb2;
static __xdata uint16_t osd_bx[11];
static __xdata uint16_t osd_by[5];
static __xdata uint16_t osd_band_alo[4];
static __xdata uint8_t  osd_band_ahi[4];
static __xdata uint16_t osd_band_uv_alo[4];
static __xdata uint8_t  osd_band_uv_ahi[4];

static void osd_spi_step(void) MS_SAMEBANK
{
    uint8_t saved_ahi;
    uint16_t saved_alo;

    osd_spi_ex0 = EX0 ? 1U : 0U;
    EX0 = 0;
    saved_ahi = spi_ahi;
    saved_alo = spi_alo;
    spi_read(osd_spi_addr, (uint16_t)osd_spi_chunk, &osd_line_buf[osd_spi_ofs]);
    spi_set_addr24(saved_ahi, saved_alo);
    EX0 = osd_spi_ex0;
}

static void osd_spi_advance(void) MS_SAMEBANK
{
    uint32_t a = osd_spi_addr;
    uint8_t c = osd_spi_chunk;

    osd_spi_addr = a + (uint32_t)c;
    osd_spi_ofs = (uint8_t)(osd_spi_ofs + c);
    osd_spi_rem -= (uint16_t)c;
}

/* Mask only EX0 (USB INT0) around small SPI reads so usb_isr HID 0xF4/0xF5/0xF7
 * never races on P2.2 CS or SPIM SFRs while EA stays 1 (T0/T1 live, max_EA0 intact). */
static void osd_spi_read_buf(void) MS_SAMEBANK
{
    osd_spi_ofs = 0U;
    while (osd_spi_rem > 0U) {
        osd_spi_chunk = (osd_spi_rem > OSD_SPI_CHUNK_BYTES)
                      ? OSD_SPI_CHUNK_BYTES
                      : (uint8_t)osd_spi_rem;
        osd_spi_step();
        osd_spi_advance();
    }
}

static void osd_probe_flash(void) MS_SAMEBANK
{
    uint8_t s;
    uint8_t i;

    for (s = 0U; s < 4U; s++) {
        osd_spi_addr = OSD_FLASH_ADDR + (uint32_t)osd_probe_offsets[s];
        osd_spi_rem = OSD_SPI_CHUNK_BYTES;
        osd_spi_read_buf();
        for (i = 0U; i < OSD_SPI_CHUNK_BYTES; i++) {
            if (osd_line_buf[i] != 0xFFU) {
                osd_flash_state = OSD_FLASH_PRESENT;
                return;
            }
        }
    }
    osd_flash_state = OSD_FLASH_BLANK;
}

/* Explicit byte writes keep 32-bit SDRAM window byte order compiler-independent.
 * MS2131S silicon law: ZERO XRAM accesses while REG_WIN_PAGE_HI[7] == 1, and
 * EA = 0 so no ISR can touch XRAM while the SDRAM aperture is open. */
static void osd_win_write_wb(uint32_t word_addr) MS_SAMEBANK
{
    uint16_t page = (uint16_t)(word_addr >> 10);
    __data uint8_t p_lo = (uint8_t)page;
    __data uint8_t p_hi = (uint8_t)(0x80U | ((uint8_t)(page >> 8) & 0x7FU));
    __data uint8_t b0 = osd_wb[0];
    __data uint8_t b1 = osd_wb[1];
    __data uint8_t b2 = osd_wb[2];
    __data uint8_t b3 = osd_wb[3];
    __data uint8_t saved_ea;
    __xdata volatile uint8_t * __data dst =
        (__xdata volatile uint8_t *)(XRAM_SDRAM_WIN_BASE
                                     + (uint16_t)((word_addr & 0x03FFUL) << 2));

    saved_ea = EA ? 1U : 0U;
    EA = 0;
    XBYTE[REG_WIN_PAGE_LO] = p_lo;
    XBYTE[REG_WIN_PAGE_HI] = p_hi;
    dst[0] = b0;
    dst[1] = b1;
    dst[2] = b2;
    dst[3] = b3;
    XBYTE[REG_WIN_PAGE_HI] = 0x00U;
    if (saved_ea != 0U)
        EA = 1;
}

static void osd_set_wb_pair(uint8_t a, uint8_t b) MS_SAMEBANK
{
    osd_wb[0] = a;
    osd_wb[1] = b;
    osd_wb[2] = a;
    osd_wb[3] = b;
}

static void osd_draw_nv12_row(void) MS_SAMEBANK
{
    uint8_t idx;
    uint8_t p0;
    uint8_t p1;

    osd_row_px = (uint32_t)osd_area_w * (uint32_t)osd_blit_y;
    osd_y_addr = (osd_row_px + (uint32_t)osd_blit_x) >> 2;
    osd_uv_addr = (((osd_row_px >> 1) + (uint32_t)osd_blit_x) >> 2) + OSD_NV12_UV_WORD_BASE;
    osd_blit_lim = (uint8_t)(osd_blit_w >> 2);
    osd_blit_even = ((osd_blit_y & 1U) == 0U) ? 1U : 0U;

    for (osd_blit_col = 0U; osd_blit_col < osd_blit_lim; osd_blit_col++) {
        idx = (uint8_t)(osd_blit_col << 1);
        p0 = osd_line_buf[idx];
        p1 = osd_line_buf[idx + 1U];
        if ((p0 | p1) != 0U) {
            osd_wb[0] = osd_luma_lut[p0 >> 4];
            osd_wb[1] = osd_luma_lut[p0 & 0x0FU];
            osd_wb[2] = osd_luma_lut[p1 >> 4];
            osd_wb[3] = osd_luma_lut[p1 & 0x0FU];
            osd_win_write_wb(osd_y_addr);
            if (osd_blit_even != 0U) {
                osd_set_wb_pair(0x80U, 0x80U);
                osd_win_write_wb(osd_uv_addr);
            }
        }
        osd_y_addr++;
        osd_uv_addr++;
    }
}

static void osd_draw_yuy2_row(void) MS_SAMEBANK
{
    uint8_t px_pair;

    osd_y_addr = ((uint32_t)osd_area_w * (uint32_t)osd_blit_y + (uint32_t)osd_blit_x) >> 1;
    osd_blit_lim = (uint8_t)(osd_blit_w >> 1);
    osd_wb[1] = 0x80U;
    osd_wb[3] = 0x80U;

    for (osd_blit_col = 0U; osd_blit_col < osd_blit_lim; osd_blit_col++) {
        px_pair = osd_line_buf[osd_blit_col];
        if (px_pair != 0U) {
            osd_wb[0] = osd_luma_lut[px_pair >> 4];
            osd_wb[2] = osd_luma_lut[px_pair & 0x0FU];
            osd_win_write_wb(osd_y_addr);
        }
        osd_y_addr++;
    }
}

static void osd_sdram_fill_hi(uint8_t base_hi, uint8_t cnt_hi,
                              uint8_t b0, uint8_t b1) MS_SAMEBANK
{
    uint8_t polls;

    XBYTE[REG_SDRAM_FILL_DATA_0] = b0;
    XBYTE[REG_SDRAM_FILL_DATA_1] = b1;
    XBYTE[REG_SDRAM_FILL_DATA_2] = b0;
    XBYTE[REG_SDRAM_FILL_DATA_3] = b1;

    XBYTE[REG_SDRAM_FILL_CNT_0]  = 0U;
    XBYTE[REG_SDRAM_FILL_CNT_1]  = 0U;
    XBYTE[REG_SDRAM_FILL_CNT_2]  = cnt_hi;

    XBYTE[REG_SDRAM_FILL_ADDR_0] = 0U;
    XBYTE[REG_SDRAM_FILL_ADDR_1] = 0U;
    XBYTE[REG_SDRAM_FILL_ADDR_2] = base_hi;

    XBYTE[REG_SDRAM_FILL_CTRL]   = 0x03U;
    for (polls = 0U; polls < OSD_FILL_POLL_LIMIT; polls++) {
        if ((XBYTE[REG_SDRAM_FILL_CTRL] & 0x02U) == 0U)
            break;
        spin2(1U);
    }
    XBYTE[REG_SDRAM_FILL_CTRL]   = 0x00U;
}

/* Fast register-resident row-strided DMA fill chunk (<=255 lines, 0 DSEG slocs). */
static void osd_fill_chunk(uint8_t n) MS_SAMEBANK
{
    uint16_t a  = osd_alo;
    uint8_t hi  = osd_ahi;
    uint16_t st = osd_rstride;
    uint8_t p;

    while (n > 0U) {
        XBYTE[REG_SDRAM_FILL_ADDR_0] = (uint8_t)a;
        XBYTE[REG_SDRAM_FILL_ADDR_1] = (uint8_t)(a >> 8);
        XBYTE[REG_SDRAM_FILL_ADDR_2] = hi;
        XBYTE[REG_SDRAM_FILL_CTRL]   = 0x03U;
        p = 250U;
        while ((XBYTE[REG_SDRAM_FILL_CTRL] & 0x02U) != 0U && p > 0U)
            p--;
        XBYTE[REG_SDRAM_FILL_CTRL] = 0x00U;
        a += st;
        if (a < st)
            hi++;
        n--;
    }
    osd_alo = a;
    osd_ahi = hi;
}

static void osd_fill_plane_lines(void) MS_SAMEBANK
{
    XBYTE[REG_SDRAM_FILL_DATA_0] = osd_wb[0];
    XBYTE[REG_SDRAM_FILL_DATA_1] = osd_wb[1];
    XBYTE[REG_SDRAM_FILL_DATA_2] = osd_wb[2];
    XBYTE[REG_SDRAM_FILL_DATA_3] = osd_wb[3];
    XBYTE[REG_SDRAM_FILL_CNT_0]  = (uint8_t)osd_rcnt;
    XBYTE[REG_SDRAM_FILL_CNT_1]  = (uint8_t)(osd_rcnt >> 8);
    XBYTE[REG_SDRAM_FILL_CNT_2]  = 0U;

    while (osd_t3 > 0U) {
        osd_tb0 = (osd_t3 > 250U) ? 250U : (uint8_t)osd_t3;
        osd_fill_chunk(osd_tb0);
        osd_t3 -= (uint16_t)osd_tb0;
    }
}

/* Compute 24-bit word address: (osd_ahi<<16) + osd_t0 * osd_rstride + osd_alo, 0 DSEG slocs. */
static void osd_set_plane_addr(void) MS_SAMEBANK
{
    uint16_t a  = osd_alo;
    uint8_t hi  = osd_ahi;
    uint16_t st = osd_rstride;
    uint16_t r  = osd_t0;

    while (r > 0U) {
        a += st;
        if (a < st)
            hi++;
        r--;
    }
    osd_alo = a;
    osd_ahi = hi;
}

/* Load precomputed band start address + col_words (O(1)) when osd_tb2 < 4, else compute. */
static void osd_load_rect_addr(uint8_t is_uv, uint16_t col_words) MS_SAMEBANK
{
    if (osd_tb2 < 4U) {
        if (is_uv != 0U) {
            osd_alo = osd_band_uv_alo[osd_tb2];
            osd_ahi = osd_band_uv_ahi[osd_tb2];
        } else {
            osd_alo = osd_band_alo[osd_tb2];
            osd_ahi = osd_band_ahi[osd_tb2];
        }
        osd_alo += col_words;
        if (osd_alo < col_words)
            osd_ahi++;
    } else {
        osd_ahi = (is_uv != 0U) ? 0x0AU : 0x00U;
        osd_alo = col_words;
        osd_t0  = (is_uv != 0U) ? (osd_ry0 >> 1) : osd_ry0;
        osd_set_plane_addr();
    }
}

static void osd_fill_rect(void) MS_SAMEBANK
{
    uint8_t nv12 = (cur_format == UVC_FMT_NV12) ? 1U : 0U;
    uint16_t col;

    osd_rx0 &= (uint16_t)~3U;
    osd_rw  &= (uint16_t)~3U;
    if (osd_rw == 0U || osd_rh == 0U)
        return;

    osd_tb0 = smpte_pal[osd_rpal][0];
    osd_tb1 = smpte_pal[osd_rpal][1];
    osd_rstride = osd_area_w >> 1;
    osd_rcnt = osd_rw >> 1;
    col = osd_rx0 >> 1;
    if (nv12 != 0U) {
        osd_rstride >>= 1;
        osd_rcnt >>= 1;
        col >>= 1;
    }
    if (osd_rcnt == 0U)
        return;

    if (nv12 != 0U) {
        osd_set_wb_pair(osd_tb0, osd_tb0);
    } else {
        osd_wb[0] = osd_tb0;
        osd_wb[1] = osd_tb1;
        osd_wb[2] = osd_tb0;
        osd_wb[3] = smpte_pal[osd_rpal][2];
    }
    osd_load_rect_addr(0U, col);
    osd_t3 = osd_rh;
    osd_fill_plane_lines();

    if (nv12 != 0U) {
        osd_t3 = osd_rh >> 1;
        if (osd_t3 > 0U) {
            osd_set_wb_pair(osd_tb1, smpte_pal[osd_rpal][2]);
            osd_load_rect_addr(1U, col);
            osd_fill_plane_lines();
        }
    }
}

static void osd_smpte_setup_geom(void) MS_SAMEBANK
{
    osd_by[0] = 0U;
    for (osd_tb0 = 1U; osd_tb0 <= 3U; osd_tb0++) {
        osd_by[osd_tb0] = (uint16_t)(((uint16_t)(osd_area_h * (uint16_t)(osd_tb0 + 6U))) / 12U)
                        & (uint16_t)~1U;
    }
    osd_by[4] = osd_area_h & (uint16_t)~1U;

    osd_t0    = (osd_area_w >> 3) & (uint16_t)~3U;
    osd_t1    = (uint16_t)(osd_area_w - (osd_t0 << 1));
    osd_bx[0] = 0U;
    osd_bx[1] = osd_t0;
    for (osd_tb0 = 1U; osd_tb0 < 7U; osd_tb0++) {
        osd_t2 = (uint16_t)(((uint16_t)(osd_t1 * (uint16_t)osd_tb0)) / 7U);
        osd_bx[osd_tb0 + 1U] = (uint16_t)(osd_t0 + osd_t2) & (uint16_t)~3U;
    }
    osd_bx[8] = (uint16_t)(osd_area_w - osd_t0) & (uint16_t)~3U;
    osd_bx[9] = osd_area_w & (uint16_t)~3U;

    osd_rstride = (cur_format == UVC_FMT_NV12) ? (osd_area_w >> 2) : (osd_area_w >> 1);
    for (osd_tb0 = 0U; osd_tb0 < 4U; osd_tb0++) {
        osd_ahi = 0x00U;
        osd_alo = 0U;
        osd_t0  = osd_by[osd_tb0];
        osd_set_plane_addr();
        osd_band_alo[osd_tb0] = osd_alo;
        osd_band_ahi[osd_tb0] = osd_ahi;

        osd_ahi = 0x0AU;
        osd_alo = 0U;
        osd_t0  = osd_by[osd_tb0] >> 1;
        osd_set_plane_addr();
        osd_band_uv_alo[osd_tb0] = osd_alo;
        osd_band_uv_ahi[osd_tb0] = osd_ahi;
    }
}

static const __code uint8_t smpte_b3_num[10] = {
    0U, 0U, 9U, 18U, 27U, 30U, 32U, 34U, 36U, 42U
};

static uint16_t osd_b3_x(uint8_t idx) MS_SAMEBANK
{
    uint16_t off = (uint16_t)(((uint16_t)(osd_t1 * (uint16_t)smpte_b3_num[idx])) / 42U);

    return (uint16_t)(osd_t0 + off) & (uint16_t)~3U;
}

static void osd_smpte_draw_plate(void) MS_SAMEBANK
{
    if (osd_area_w < OSD_LOGO_W || osd_area_h < OSD_LOGO_H)
        return;

    osd_t0  = OSD_LOGO_W;
    osd_t1  = (osd_area_w - OSD_LOGO_W) >> 1;
    osd_t2  = (osd_area_h - OSD_LOGO_H) >> 1;
    osd_tb1 = 16U;
    if (osd_decim_x2 != 0U && out_timing.vactive < OSD_UHD_VACTIVE) {
        osd_t1 += osd_t0 >> 2;
        osd_t0 >>= 1;
        osd_tb1 = 8U;
    }

    if (osd_tb0 == 37U) {
        osd_tb1 += 4U;
        osd_ry0  = (osd_t2 >= 14U) ? (uint16_t)(osd_t2 - 14U) : 0U;
        osd_rh   = OSD_LOGO_H + 29U;
        osd_rpal = SMPTE_FRAME;
    } else {
        osd_ry0  = (osd_t2 >= 12U) ? (uint16_t)(osd_t2 - 12U) : 0U;
        osd_rh   = OSD_LOGO_H + 25U;
        osd_rpal = SMPTE_PLATE_BLK;
    }
    osd_ry0 &= (uint16_t)~1U;
    osd_rh  &= (uint16_t)~1U;
    osd_t2   = (uint16_t)osd_tb1;
    osd_rx0  = (osd_t1 >= osd_t2) ? (uint16_t)(osd_t1 - osd_t2) : 0U;
    osd_rw   = (uint16_t)(osd_t0 + (osd_t2 << 1));
    osd_t1   = (uint16_t)(osd_rx0 + osd_rw);
    if (osd_t1 > osd_area_w)
        osd_rw = (uint16_t)(osd_area_w - osd_rx0);
    osd_t1   = (uint16_t)(osd_ry0 + osd_rh);
    if (osd_t1 > osd_area_h)
        osd_rh = (uint16_t)(osd_area_h - osd_ry0);
    osd_tb2 = 0xFFU;
    osd_fill_rect();
}

static void osd_smpte_draw_step(void) MS_SAMEBANK
{
    osd_tb0 = (uint8_t)(osd_bg_step - 1U);

    if (osd_tb0 < 27U) {
        osd_tb1 = osd_tb0 / 9U;
        osd_tb2 = (uint8_t)(osd_tb0 - (uint8_t)(osd_tb1 * 9U));

        osd_rx0 = osd_bx[osd_tb2];
        osd_t0  = osd_bx[osd_tb2 + 1U];
        osd_rw  = (osd_t0 > osd_rx0) ? (uint16_t)(osd_t0 - osd_rx0) : 0U;
        osd_ry0 = osd_by[osd_tb1];
        osd_t1  = osd_by[osd_tb1 + 1U];
        osd_rh  = (osd_t1 > osd_ry0) ? (uint16_t)(osd_t1 - osd_ry0) : 0U;
        osd_rpal = smpte_band_pal[osd_tb1][osd_tb2];
        osd_tb2 = osd_tb1;
        osd_fill_rect();
        return;
    }

    if (osd_tb0 < 37U) {
        osd_tb1 = (uint8_t)(osd_tb0 - 27U);
        osd_t0  = osd_bx[1];
        osd_t1  = (uint16_t)(osd_bx[8] - osd_t0);
        if (osd_tb1 == 0U) {
            osd_rx0 = 0U;
            osd_t2  = osd_t0;
        } else if (osd_tb1 == 9U) {
            osd_rx0 = osd_bx[8];
            osd_t2  = osd_bx[9];
        } else {
            osd_rx0 = osd_b3_x(osd_tb1);
            osd_t2  = (osd_tb1 == 8U) ? osd_bx[8] : osd_b3_x((uint8_t)(osd_tb1 + 1U));
        }
        osd_rw   = (osd_t2 > osd_rx0) ? (uint16_t)(osd_t2 - osd_rx0) : 0U;
        osd_ry0  = osd_by[3];
        osd_rh   = (osd_by[4] > osd_ry0) ? (uint16_t)(osd_by[4] - osd_ry0) : 0U;
        osd_rpal = smpte_band3_pal[osd_tb1];
        osd_tb2  = 3U;
        osd_fill_rect();
        return;
    }

    osd_smpte_draw_plate();
}

void osd_init(void)
{
    osd_logo_active = 0U;
    osd_nosig_ready = 0U;
    osd_row_idx = 0U;
    osd_area_w = OSD_MAX_CANVAS_W;
    osd_area_h = OSD_MAX_CANVAS_H;
    osd_decim_x2 = 0U;
    osd_flash_state = OSD_FLASH_UNPROBED;
    osd_debounce_armed = 0U;
    osd_debounce_start = 0U;
    osd_last_fmt = 0U;
    osd_last_frm = 0U;
    osd_bg_step = 0U;
}

static void osd_reset_overlay_state(void) MS_SAMEBANK
{
    osd_row_idx = 0U;
    osd_bg_step = 0U;
    osd_last_fmt = cur_format;
    osd_last_frm = cur_frame;
    XBYTE[REG_TST_PAT_SEL]    &= (uint8_t)~0x1FU;
    video_mute_set(1U);
    XBYTE[REG_RX_F582]        |= 0x08U;
    XBYTE[REG_S_NV12_UV_FE82] |= 0x08U;
}

void osd_on_mode_change(uint16_t win_w, uint16_t win_h, uint8_t decim_x2)
{
    if (win_w > OSD_MAX_CANVAS_W)
        win_w = OSD_MAX_CANVAS_W;
    if (win_h > OSD_MAX_CANVAS_H)
        win_h = OSD_MAX_CANVAS_H;
    osd_area_w = win_w;
    osd_area_h = win_h;
    osd_decim_x2 = decim_x2;
    osd_reset_overlay_state();
}

static void osd_activate_regs(void) MS_SAMEBANK
{
    osd_logo_active = 1U;
    osd_reset_overlay_state();
    audio_mute_update();
    XBYTE[REG_AUD_CTRL]       |= 0x04U;
}

static uint8_t osd_flash_ok(void) MS_SAMEBANK
{
    if (osd_flash_state == OSD_FLASH_UNPROBED)
        osd_probe_flash();
    return (osd_flash_state == OSD_FLASH_PRESENT) ? 1U : 0U;
}

void osd_stream_prepare(void)
{
    if (osd_nosig_ready == 0U || signal_present != 0U
        || nosig_mode != MS_NOSIG_COLORBAR || osd_flash_ok() == 0U)
        return;
    osd_activate_regs();
}

void osd_logo_enter(void)
{
    osd_activate_regs();
    frame_rate_apply();
}

void osd_logo_exit(void)
{
    if (signal_present != 0U || nosig_mode != MS_NOSIG_COLORBAR) {
        osd_debounce_armed = 0U;
        osd_nosig_ready = 0U;
    }
    if (osd_logo_active == 0U)
        return;
    osd_logo_active = 0U;
    osd_row_idx = 0U;
    XBYTE[REG_WIN_PAGE_HI]     = 0x00U;
    if (capture_freeze_en == 0U) {
        XBYTE[REG_RX_F582]        &= (uint8_t)~0x08U;
        XBYTE[REG_S_NV12_UV_FE82] &= (uint8_t)~0x08U;
    }
    XBYTE[REG_RX_F510]        |= 0x08U;
    audio_mute_update();
}

static void osd_logo_draw_step(void) MS_SAMEBANK
{
    uint16_t row;
    uint8_t j;
    uint8_t half_w;

    if (osd_row_idx == OSD_ROW_DONE)
        return;

    if (osd_row_idx == 0U) {
        if (osd_bg_step == 0U) {
            XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
            video_mute_set(1U);
            if (cur_format == UVC_FMT_NV12) {
                osd_sdram_fill_hi(0x00U, OSD_NV12_Y_FILL_HI, 0x00U, 0x00U);
                osd_sdram_fill_hi(OSD_NV12_UV_BASE_HI, OSD_NV12_UV_FILL_HI, 0x80U, 0x80U);
            } else {
                osd_sdram_fill_hi(0x00U, OSD_YUY2_FILL_HI, 0x00U, 0x80U);
            }
            /* Boost SPI clock (div=2, mode=0) while keeping PIN_MUX[4]=1 and SPIM_CFG[7:4]=0xD0. */
            osd_spi_ex0 = EX0 ? 1U : 0U;
            EX0 = 0;
            XBYTE[REG_PIN_MUX] = (XBYTE[REG_PIN_MUX] | 0x10U) & (uint8_t)~0x80U;
            SPIM_CTRL &= (uint8_t)~0x03U;
            SPIM_CFG = (SPIM_CFG & 0xF0U) | 0x02U | 0xD0U;
            EX0 = osd_spi_ex0;
            osd_smpte_setup_geom();
            osd_bg_step = 1U;
            return;
        }
        if (osd_bg_step <= OSD_BG_TOTAL_STEPS) {
            osd_smpte_draw_step();
            osd_bg_step++;
            if (osd_bg_step > OSD_BG_TOTAL_STEPS)
                osd_row_idx = 1U;
            return;
        }
        osd_row_idx = 1U;
        return;
    }

    if (osd_row_idx <= OSD_LOGO_H) {
        if (osd_area_w < OSD_LOGO_W || osd_area_h < OSD_LOGO_H) {
            video_mute_set(0U);
            osd_row_idx = OSD_ROW_DONE;
            return;
        }
        row = osd_row_idx - 1U;
        osd_spi_addr = OSD_FLASH_ADDR + (uint32_t)row * (uint32_t)OSD_ROW_BYTES;
        osd_spi_rem = OSD_ROW_BYTES;
        osd_spi_read_buf();
        osd_blit_w = OSD_LOGO_W;
        osd_blit_x = (osd_area_w - OSD_LOGO_W) >> 1;
        osd_blit_y = ((osd_area_h - OSD_LOGO_H) >> 1) + row;
        if (osd_decim_x2 != 0U && out_timing.vactive < OSD_UHD_VACTIVE) {
            osd_blit_x += osd_blit_w >> 2;
            osd_blit_w >>= 1;
            half_w = (uint8_t)(osd_blit_w >> 1);
            for (j = 0U; j < half_w; j++) {
                osd_line_buf[j] = (uint8_t)((osd_line_buf[j << 1] & 0xF0U)
                                            | ((osd_line_buf[(j << 1) + 1U] >> 4) & 0x0FU));
            }
        }
        if (cur_format == UVC_FMT_NV12)
            osd_draw_nv12_row();
        else
            osd_draw_yuy2_row();
        osd_row_idx++;
        return;
    }

    video_mute_set(0U);
    osd_row_idx = OSD_ROW_DONE;
}

void osd_draw_frame_now(void)
{
    if ((XBYTE[REG_SYS_F003] & 0x40U) == 0U)
        return;
    while (osd_logo_active != 0U && osd_row_idx != OSD_ROW_DONE) {
        if (stream_live == 0U || UVC_WANT_STREAM() == 0U
            || vs_dirty != 0U || reenum_pending || recovery_mode
            || signal_present != 0U || (XBYTE[REG_SRC_DETECT] & 0x01U) != 0U
            || nosig_mode != MS_NOSIG_COLORBAR) {
            XBYTE[REG_WIN_PAGE_HI] = 0x00U;
            return;
        }
        osd_logo_draw_step();
    }
}

void osd_logo_task(uint16_t now_tick)
{
    if (signal_present != 0U || nosig_mode != MS_NOSIG_COLORBAR) {
        osd_debounce_armed = 0U;
        osd_nosig_ready = 0U;
        if (osd_logo_active != 0U) {
            osd_logo_exit();
            if (signal_present == 0U)
                video_mute_set(1U);
        }
        return;
    }

    /* Track no-signal stability without touching SPI while idle so consecutive
     * no-signal stream starts enter OSD before capture unparks. */
    if (osd_nosig_ready == 0U) {
        if (osd_debounce_armed == 0U) {
            osd_debounce_start = now_tick;
            osd_debounce_armed = 1U;
            return;
        }
        if ((uint16_t)(now_tick - osd_debounce_start) < OSD_DEBOUNCE_TICKS)
            return;
        osd_debounce_armed = 0U;
        osd_nosig_ready = 1U;
    }

    if (stream_live == 0U || video_running == 0U) {
        if (osd_logo_active != 0U)
            osd_logo_exit();
        return;
    }

    if (osd_logo_active == 0U) {
        if (osd_flash_ok() != 0U)
            osd_logo_enter();
        return;
    }

    if (cur_format != osd_last_fmt || cur_frame != osd_last_frm) {
        osd_reset_overlay_state();
        frame_rate_apply();
        return;
    }

    if ((XBYTE[REG_SYS_F003] & 0x40U) != 0U)
        osd_logo_draw_step();
}

#endif /* MS_IS_S_SERIES && MS_ENABLE_OSD */
