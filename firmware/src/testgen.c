/* SPDX-License-Identifier: GPL-2.0-only */
/* S-series V3 hardware AV test pattern generator (SMPTE, 1-px checker/chroma,
 * 0..255 Gray/RGB ramp, VSYNC-locked A/V sync flash+beep) and live SDRAM OSD
 * banner renderer. Compiled into BANK1; pure-ASM SDRAM writes (no 0xF120),
 * module-private XRAM scratch for 0 DSEG slocs. */

#include "ms213x.h"
#include "reg_sys.h"
#include "reg_video.h"
#include "reg_audio.h"
#include "reg_ops.h"
#include "config.h"

#if MS_IS_S_SERIES

#include "board.h"
#include "cfg.h"
#include "dwc3.h"
#include "uvc.h"
#include "video.h"
#include "video_internal.h"
#include "scaler.h"
#include "audio.h"
#include "hdmi_rx.h"
#if MS_ENABLE_OSD
#include "osd.h"
#elif MS_ENABLE_HUD
#include "hud.h"
#endif
#include "testgen.h"

#define TG_UHD_VACTIVE          2160U
#define TG_BURST_MAX_WORDS      32U

enum tg_pal_id {
    TG_PAL_BLK0     = 0,
    TG_PAL_W75      = 1,
    TG_PAL_YEL75    = 2,
    TG_PAL_CYN75    = 3,
    TG_PAL_GRN75    = 4,
    TG_PAL_MAG75    = 5,
    TG_PAL_RED75    = 6,
    TG_PAL_BLU75    = 7,
    TG_PAL_NEG_I    = 8,
    TG_PAL_W100     = 9,
    TG_PAL_POS_Q    = 10,
    TG_PAL_PLUGE_M2 = 11,
    TG_PAL_PLUGE_P4 = 12,
    TG_PAL_RED100   = 13,
    TG_PAL_GRN100   = 14,
    TG_PAL_BLU100   = 15,
    TG_PAL_CYN100   = 16,
    TG_PAL_MAG100   = 17,
    TG_PAL_YEL100   = 18,
    TG_PAL_SLATE    = 19,
    TG_PAL_BORDER   = 20,
    TG_PAL_PUREBLK  = 21,
    TG_PAL_AMBER    = 22,
};

static const __code uint8_t tg_pal[23][3] = {
    {  16U, 128U, 128U },
    { 180U, 128U, 128U },
    { 168U,  44U, 136U },
    { 145U, 147U,  44U },
    { 133U,  63U,  52U },
    {  63U, 193U, 204U },
    {  51U, 109U, 212U },
    {  28U, 212U, 120U },
    {  16U, 156U,  98U },
    { 235U, 128U, 128U },
    {  16U, 171U, 148U },
    {  12U, 128U, 128U },
    {  25U, 128U, 128U },
    {  63U, 102U, 240U },
    { 173U,  42U,  26U },
    {  32U, 240U, 118U },
    { 188U, 154U,  16U },
    {  78U, 214U, 230U },
    { 219U,  16U, 138U },
    {  24U, 134U, 124U },
    { 104U, 128U, 128U },
    {   0U, 128U, 128U },
    { 196U,  64U, 148U },
};

static const __code uint8_t tg_smpte_top[7] = {
    TG_PAL_W75, TG_PAL_YEL75, TG_PAL_CYN75, TG_PAL_GRN75,
    TG_PAL_MAG75, TG_PAL_RED75, TG_PAL_BLU75
};

static const __code uint8_t tg_smpte_mid[7] = {
    TG_PAL_BLU75, TG_PAL_BLK0, TG_PAL_MAG75, TG_PAL_BLK0,
    TG_PAL_CYN75, TG_PAL_BLK0, TG_PAL_W75
};

static const __code uint8_t tg_smpte_bot[8] = {
    TG_PAL_NEG_I, TG_PAL_W100, TG_PAL_POS_Q, TG_PAL_BLK0,
    TG_PAL_PLUGE_M2, TG_PAL_BLK0, TG_PAL_PLUGE_P4, TG_PAL_BLK0
};

static const __code uint8_t tg_smpte_bot_num[9] = {
    0U, 7U, 14U, 21U, 28U, 30U, 32U, 34U, 42U
};

static const __code uint8_t tg_osd_luma[16] = {
    0x00U, 0x10U, 0x20U, 0x30U,
    0x40U, 0x51U, 0x61U, 0x71U,
    0x81U, 0x91U, 0xA2U, 0xB2U,
    0xC2U, 0xD2U, 0xE2U, 0xF3U
};

static const __code uint8_t tg_font_chars[28] = {
    ' ', '+', '/', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ':',
    'A', 'B', 'C', 'E', 'F', 'H', 'K', 'L', 'N', 'P', 'S', 'V', 'Y', 'Z'
};

/* Standard 5x7 dot-matrix glyph subset (5 columns x 7 rows, bit 0 = top),
 * derived from the classic public-domain / BSD-compatible 5x7 GLCD ASCII font
 * table and distributed here under GPL-2.0-only. */
static const __code uint8_t tg_font5x7[28][5] = {
    { 0x00U, 0x00U, 0x00U, 0x00U, 0x00U },
    { 0x08U, 0x08U, 0x3EU, 0x08U, 0x08U },
    { 0x20U, 0x10U, 0x08U, 0x04U, 0x02U },
    { 0x3EU, 0x51U, 0x49U, 0x45U, 0x3EU },
    { 0x00U, 0x42U, 0x7FU, 0x40U, 0x00U },
    { 0x42U, 0x61U, 0x51U, 0x49U, 0x46U },
    { 0x21U, 0x41U, 0x45U, 0x4BU, 0x31U },
    { 0x18U, 0x14U, 0x12U, 0x7FU, 0x10U },
    { 0x27U, 0x45U, 0x45U, 0x45U, 0x39U },
    { 0x3CU, 0x4AU, 0x49U, 0x49U, 0x30U },
    { 0x01U, 0x71U, 0x09U, 0x05U, 0x03U },
    { 0x36U, 0x49U, 0x49U, 0x49U, 0x36U },
    { 0x06U, 0x49U, 0x49U, 0x29U, 0x1EU },
    { 0x00U, 0x36U, 0x36U, 0x00U, 0x00U },
    { 0x7EU, 0x11U, 0x11U, 0x11U, 0x7EU },
    { 0x7FU, 0x49U, 0x49U, 0x49U, 0x36U },
    { 0x3EU, 0x41U, 0x41U, 0x41U, 0x22U },
    { 0x7FU, 0x49U, 0x49U, 0x49U, 0x41U },
    { 0x7FU, 0x09U, 0x09U, 0x09U, 0x01U },
    { 0x7FU, 0x08U, 0x08U, 0x08U, 0x7FU },
    { 0x7FU, 0x08U, 0x14U, 0x22U, 0x41U },
    { 0x7FU, 0x40U, 0x40U, 0x40U, 0x40U },
    { 0x7FU, 0x04U, 0x08U, 0x10U, 0x7FU },
    { 0x7FU, 0x09U, 0x09U, 0x09U, 0x06U },
    { 0x46U, 0x49U, 0x49U, 0x49U, 0x31U },
    { 0x1FU, 0x20U, 0x40U, 0x20U, 0x1FU },
    { 0x07U, 0x08U, 0x70U, 0x08U, 0x07U },
    { 0x61U, 0x51U, 0x49U, 0x45U, 0x43U },
};

/* Module-private XRAM state & scratch (keeps DSEG slocs near 0 B). */
__xdata uint8_t  tg_sd[9];
__xdata uint8_t  tg_rb[4];
static __xdata uint16_t tg_w;
static __xdata uint16_t tg_h;
static __xdata struct {
    uint8_t  decim_x2;
    uint8_t  last_fmt;
    uint8_t  last_frm;
    uint8_t  cur_kind;
    uint16_t av_frame;
    uint8_t  av_last_seq;
    uint8_t  av_last_slot;
    uint8_t  buf_hi;
} tg_s;
#define tg_decim_x2     tg_s.decim_x2
#define tg_last_fmt     tg_s.last_fmt
#define tg_last_frm     tg_s.last_frm
#define tg_cur_kind     tg_s.cur_kind
#define tg_av_frame     tg_s.av_frame
#define tg_av_last_seq  tg_s.av_last_seq
#define tg_av_last_slot tg_s.av_last_slot
#define tg_buf_hi       tg_s.buf_hi
static __xdata uint16_t tg_stride;
static __xdata uint8_t  tg_osd_row[OSD_LIVE_ROW_BYTES + 4U];
static __xdata uint8_t  tg_str[16];

/* Rect / fill / pattern XRAM registers (0 DSEG slocs). */
static __xdata uint32_t tg_wa;
static __xdata uint32_t tg_wc;
static __xdata uint32_t tg_ya;
static __xdata uint32_t tg_uva;
static __xdata uint16_t tg_rx0;
static __xdata uint16_t tg_ry0;
static __xdata uint16_t tg_rw;
static __xdata uint16_t tg_rh;
static __xdata uint8_t  tg_l0;
static __xdata uint8_t  tg_l1;
static __xdata uint8_t  tg_cb;
static __xdata uint8_t  tg_cr;
static __xdata uint16_t tg_ly;
static __xdata uint16_t tg_lye;
static __xdata uint16_t tg_rcnt;
static __xdata uint16_t tg_t0;
static __xdata uint16_t tg_t1;
static __xdata uint16_t tg_t2;
static __xdata uint16_t tg_t3;
static __xdata uint16_t tg_t4;
static __xdata uint16_t tg_t5;
static __xdata uint16_t tg_t6;
static __xdata uint16_t tg_t7;
static __xdata uint8_t  tg_b0;
static __xdata uint8_t  tg_b1;
static __xdata uint8_t  tg_b2;
static __xdata uint8_t  tg_b3;
static __xdata uint8_t  tg_b4;
static __xdata uint8_t  tg_b5;
static __xdata uint8_t  tg_gi;
static __xdata uint8_t  tg_gr;
static __xdata uint8_t  tg_gc;
static __xdata uint8_t  tg_gbit;
static __xdata uint16_t tg_uy0;
static __xdata uint16_t tg_uye;

/* BANK1 SDRAM window primitives in src/testgen_asm.asm (MS_SAMEBANK). */
extern void tg_sdram_write_burst_asm(void) MS_SAMEBANK;
extern void tg_sdram_read_word_asm(void) MS_SAMEBANK;

static void tg_set_addr_wa(void) MS_SAMEBANK
{
    uint16_t page = (uint16_t)(tg_wa >> 10);
    uint16_t ofs = (uint16_t)((tg_wa & 0x03FFUL) << 2);

    tg_sd[4] = (uint8_t)ofs;
    tg_sd[5] = (uint8_t)(ofs >> 8);
    tg_sd[6] = (uint8_t)page;
    tg_sd[7] = (uint8_t)(0x80U | ((uint8_t)(page >> 8) & 0x7FU));
}

static void tg_burst_wa(uint8_t n) MS_SAMEBANK
{
    tg_set_addr_wa();
    tg_sd[8] = n;
    tg_sdram_write_burst_asm();
}

/* Fill tg_wc words starting at tg_wa with tg_sd[0..3] via pure ASM. */
static void tg_fill_words(void) MS_SAMEBANK
{
    uint16_t prem;
    uint8_t n;

    while (tg_wc > 0UL) {
        prem = 256U - (uint16_t)(tg_wa & 0x00FFUL);
        n = (prem > TG_BURST_MAX_WORDS) ? TG_BURST_MAX_WORDS : (uint8_t)prem;
        if (tg_wc < (uint32_t)n)
            n = (uint8_t)tg_wc;
        tg_burst_wa(n);
        tg_wa += (uint32_t)n;
        tg_wc -= (uint32_t)n;
    }
}

static void tg_set_sd_pair(uint8_t a, uint8_t b) MS_SAMEBANK
{
    tg_sd[0] = a;
    tg_sd[1] = b;
    tg_sd[2] = a;
    tg_sd[3] = b;
}

static void tg_set_gray(uint8_t y) MS_SAMEBANK
{
    tg_l0 = y;
    tg_l1 = y;
    tg_cb = 128U;
    tg_cr = 128U;
}

static void tg_set_pal(uint8_t pal_id) MS_SAMEBANK
{
    tg_l0 = tg_pal[pal_id][0];
    tg_l1 = tg_l0;
    tg_cb = tg_pal[pal_id][1];
    tg_cr = tg_pal[pal_id][2];
}

static void tg_row_ya(uint16_t row) MS_SAMEBANK
{
    tg_ya = (uint32_t)row * (uint32_t)tg_stride;
}

static void tg_row_uva(uint16_t row) MS_SAMEBANK
{
    tg_uva = (uint32_t)row * (uint32_t)tg_stride;
}

static void tg_ya_add16(uint16_t v) MS_SAMEBANK
{
    tg_ya += (uint32_t)v;
}

static void tg_fill_rows_ya(uint16_t y0, uint16_t ye) MS_SAMEBANK
{
    for (tg_ly = y0; tg_ly < ye; tg_ly++) {
        tg_wa = tg_ya;
        tg_wc = tg_rcnt;
        tg_fill_words();
        tg_ya_add16(tg_stride);
    }
}

/* Fill rectangle (tg_rx0, tg_ry0, tg_rw, tg_rh) with (tg_l0, tg_l1, tg_cb, tg_cr). */
static void tg_fill_rect(void) MS_SAMEBANK
{
    uint8_t nv12 = (cur_format == UVC_FMT_NV12) ? 1U : 0U;
    uint8_t sh = nv12 ? 2U : 1U;

    tg_rx0 &= (uint16_t)~3U;
    tg_rw  &= (uint16_t)~3U;
    if (tg_rw == 0U || tg_rh == 0U)
        return;
    tg_lye = (uint16_t)(tg_ry0 + tg_rh);
    if (tg_lye > tg_h)
        tg_lye = tg_h;

    tg_rcnt = tg_rw >> sh;
    tg_row_ya(tg_ry0);
    tg_ya_add16(tg_rx0 >> sh);
    if (tg_buf_hi != 0U)
        tg_ya += 0x00010000UL;
    if (nv12 != 0U) {
        tg_set_sd_pair(tg_l0, tg_l1);
        tg_fill_rows_ya(tg_ry0, tg_lye);
        if (tg_buf_hi == 0U) {
            if (tg_rh == 1U && (tg_ry0 & 1U) != 0U)
                return;
            tg_uy0 = tg_ry0 >> 1;
            tg_uye = (uint16_t)((tg_lye + 1U) >> 1);
            if (tg_uye <= tg_uy0)
                tg_uye = (uint16_t)(tg_uy0 + 1U);
            tg_row_ya(tg_uy0);
            tg_ya_add16(tg_rx0 >> 2);
            tg_ya += TESTGEN_NV12_UV_BASE;
            tg_set_sd_pair(tg_cb, tg_cr);
            tg_fill_rows_ya(tg_uy0, tg_uye);
        }
    } else {
        tg_sd[0] = tg_l0;
        tg_sd[1] = tg_cb;
        tg_sd[2] = tg_l1;
        tg_sd[3] = tg_cr;
        tg_fill_rows_ya(tg_ry0, tg_lye);
    }
}

static void tg_clear_canvas(void) MS_SAMEBANK
{
    tg_rx0 = 0U;
    tg_ry0 = 0U;
    tg_rw  = tg_w;
    tg_rh  = tg_h;
    tg_l1  = tg_l0;
    tg_fill_rect();
}

/* ---- Pattern 1: SMPTE 75% Color Bars + Reverse Bars + PLUGE ---- */

static uint16_t tg_scale_u16(uint16_t val, uint8_t num, uint8_t den) MS_SAMEBANK
{
    if ((den & 1U) == 0U) {
        val >>= 1;
        den >>= 1;
    }
    return (uint16_t)(((uint16_t)(val * (uint16_t)num)) / (uint16_t)den);
}

static void tg_draw_smpte_band(void) MS_SAMEBANK
{
    tg_b1 = (tg_b5 == 2U) ? 8U : 7U;
    tg_b2 = (tg_b5 == 2U) ? 42U : 7U;

    tg_t3 = 0U;
    for (tg_b0 = 0U; tg_b0 < tg_b1; tg_b0++) {
        tg_b4 = (tg_b5 == 2U) ? tg_smpte_bot_num[tg_b0 + 1U] : (uint8_t)(tg_b0 + 1U);
        tg_t2 = tg_t3;
        tg_t3 = (tg_b0 == (uint8_t)(tg_b1 - 1U)) ? tg_w
              : (tg_scale_u16(tg_w, tg_b4, tg_b2) & (uint16_t)~3U);
        tg_rx0 = tg_t2;
        tg_rw  = (uint16_t)(tg_t3 - tg_t2);
        tg_set_pal((tg_b5 == 0U) ? tg_smpte_top[tg_b0]
                   : ((tg_b5 == 1U) ? tg_smpte_mid[tg_b0] : tg_smpte_bot[tg_b0]));
        tg_fill_rect();
    }
}

static void tg_draw_smpte(void) MS_SAMEBANK
{
    tg_t0 = tg_scale_u16(tg_h, 2U, 3U) & (uint16_t)~1U;
    tg_t1 = tg_scale_u16(tg_h, 3U, 4U) & (uint16_t)~1U;

    tg_ry0 = 0U;    tg_rh = tg_t0;                   tg_b5 = 0U; tg_draw_smpte_band();
    tg_ry0 = tg_t0; tg_rh = (uint16_t)(tg_t1 - tg_t0); tg_b5 = 1U; tg_draw_smpte_band();
    tg_ry0 = tg_t1; tg_rh = (uint16_t)(tg_h - tg_t1);  tg_b5 = 2U; tg_draw_smpte_band();
}

/* ---- Pattern 2: 1-px H/V Resolution Stripes + 4:4:4 Chroma Sharpness ---- */

static void tg_draw_checker(void) MS_SAMEBANK
{
    tg_t0 = (tg_w >> 1) & (uint16_t)~3U;         /* hw */
    tg_t1 = (tg_h >> 1) & (uint16_t)~1U;         /* hh */
    tg_t2 = (uint16_t)(tg_w - tg_t0);            /* rw */
    tg_t3 = (uint16_t)(tg_t1 + (((tg_h - tg_t1) >> 1) & (uint16_t)~1U)); /* qy */

    /* Q0: 1-pixel vertical B/W resolution stripes. */
    tg_rx0 = 0U; tg_ry0 = 0U; tg_rw = tg_t0; tg_rh = tg_t1;
    tg_set_gray(235U);
    tg_l1 = 16U;
    tg_fill_rect();

    /* Q1 & Q2 upper: 1-pixel horizontal stripes & checkerboard (Nyquist H+V). */
    tg_rh = 1U;
    for (tg_b2 = 0U; tg_b2 < 2U; tg_b2++) {
        tg_rx0 = (tg_b2 == 0U) ? tg_t0 : 0U;
        tg_rw  = (tg_b2 == 0U) ? tg_t2 : tg_t0;
        tg_t5  = (tg_b2 == 0U) ? 0U : tg_t1;
        tg_t6  = (tg_b2 == 0U) ? tg_t1 : tg_t3;
        for (tg_t4 = tg_t5; tg_t4 < tg_t6; tg_t4++) {
            tg_ry0 = tg_t4;
            tg_l0 = ((tg_t4 & 1U) == 0U) ? 235U : 16U;
            tg_l1 = (tg_b2 == 0U) ? tg_l0 : (uint8_t)(251U - tg_l0);
            tg_fill_rect();
        }
    }

    /* Q2 lower: 4-px & 8-px multiburst vertical bars. */
    tg_t5 = (tg_t0 >> 1) & (uint16_t)~3U;
    tg_ry0 = tg_t3; tg_rh = (uint16_t)(tg_h - tg_t3);
    tg_t4 = 0U;
    while (tg_t4 < tg_t0) {
        tg_b1 = (tg_t4 < tg_t5) ? 4U : 8U;
        tg_l0 = ((tg_t4 & (uint16_t)tg_b1) == 0U) ? 235U : 16U;
        tg_l1 = tg_l0;
        tg_t6 = (uint16_t)(tg_t0 - tg_t4);
        tg_rx0 = tg_t4;
        tg_rw = (tg_t6 > (uint16_t)tg_b1) ? (uint16_t)tg_b1 : tg_t6;
        tg_fill_rect();
        tg_t4 += (uint16_t)tg_b1;
    }

    /* Q3 upper: 100% pure R / G / B solid patches; Q3 lower: 4-px chroma sharpness stripes. */
    tg_t5 = (tg_t2 / 3U) & (uint16_t)~3U; /* bw */
    for (tg_b1 = 0U; tg_b1 < 3U; tg_b1++) {
        static const __code uint8_t q3_top[3] = { TG_PAL_RED100, TG_PAL_GRN100, TG_PAL_BLU100 };
        static const __code uint8_t q3_c0[3]  = { TG_PAL_RED100, TG_PAL_GRN100, TG_PAL_CYN100 };
        static const __code uint8_t q3_c1[3]  = { TG_PAL_BLU100, TG_PAL_MAG100, TG_PAL_RED100 };
        tg_t6 = (uint16_t)(tg_t0 + (uint16_t)tg_b1 * tg_t5);
        tg_t7 = (tg_b1 == 2U) ? tg_w : (uint16_t)(tg_t6 + tg_t5);
        tg_rx0 = tg_t6; tg_ry0 = tg_t1;
        tg_rw  = (uint16_t)(tg_t7 - tg_t6);
        tg_rh  = (uint16_t)(tg_t3 - tg_t1);
        tg_set_pal(q3_top[tg_b1]);
        tg_fill_rect();

        tg_b2 = q3_c0[tg_b1];
        tg_b3 = q3_c1[tg_b1];
        tg_ry0 = tg_t3;
        tg_rh  = (uint16_t)(tg_h - tg_t3);
        for (tg_t4 = tg_t6; tg_t4 < tg_t7; tg_t4 += 4U) {
            uint16_t rem = (uint16_t)(tg_t7 - tg_t4);
            tg_rx0 = tg_t4;
            tg_rw  = (rem >= 4U) ? 4U : rem;
            tg_set_pal((((tg_t4 - tg_t6) & 4U) == 0U) ? tg_b2 : tg_b3);
            tg_fill_rect();
        }
    }
}

/* ---- Pattern 3: Smooth 0..255 Grayscale + Primary R/G/B Ramps ---- */

static uint8_t tg_mul8(uint8_t k) MS_SAMEBANK
{
    return (uint8_t)(((uint16_t)tg_b0 * (uint16_t)k) >> 8);
}

static void tg_draw_ramp(void) MS_SAMEBANK
{
    /* BT.709 ramp coefficients: { y_k (0 = identity), cb_k, cr_k, sign_bits (b0=cb+, b1=cr+) }. */
    static const __code uint8_t ramp_cfg[4][4] = {
        {   0U,   0U,   0U, 0x03U }, /* Gray  */
        {  54U,  29U, 128U, 0x02U }, /* Red   */
        { 183U,  99U, 116U, 0x00U }, /* Green */
        {  19U, 128U,  12U, 0x01U }, /* Blue  */
    };

    tg_t0 = (uint16_t)(tg_h >> 3) & (uint16_t)~1U; /* top_h */
    tg_t1 = (uint16_t)(tg_h - tg_t0);              /* ramp_h */
    tg_t2 = (tg_w >> 2) & (uint16_t)~3U;           /* cw */
    tg_t3 = (uint16_t)(tg_w - (uint16_t)(tg_t2 * 3U)); /* c3_w */

    /* Top strip: 16-step discrete 0..255 grayscale reference. */
    tg_ry0 = 0U; tg_rh = tg_t0;
    tg_t5 = 0U;
    for (tg_b0 = 0U; tg_b0 < 16U; tg_b0++) {
        tg_t4 = tg_t5;
        tg_t5 = (tg_b0 == 15U) ? tg_w : (tg_scale_u16(tg_w, (uint8_t)(tg_b0 + 1U), 16U) & (uint16_t)~3U);
        tg_rx0 = tg_t4; tg_rw = (uint16_t)(tg_t5 - tg_t4);
        tg_set_gray((uint8_t)((tg_b0 << 4) | tg_b0));
        tg_fill_rect();
    }

    /* Four smooth 0..255 vertical gradients: Gray | Red | Green | Blue (BT.709). */
    tg_b0 = 0U;
    tg_t6 = 0U;
    tg_t7 = (tg_t1 > 1U) ? (uint16_t)(tg_t1 - 1U) : 1U;
    tg_rh = 1U;
    for (tg_t4 = 0U; tg_t4 < tg_t1; tg_t4++) {
        tg_ry0 = (uint16_t)(tg_t0 + tg_t4);
        tg_rx0 = 0U;
        for (tg_b2 = 0U; tg_b2 < 4U; tg_b2++) {
            const __code uint8_t *rc = ramp_cfg[tg_b2];
            tg_b1 = rc[0];
            tg_b3 = tg_mul8(rc[1]);
            tg_b4 = tg_mul8(rc[2]);
            tg_b5 = rc[3];
            tg_l0 = (tg_b1 == 0U) ? tg_b0 : tg_mul8(tg_b1);
            tg_l1 = tg_l0;
            tg_cb = ((tg_b5 & 0x01U) != 0U) ? (uint8_t)(128U + tg_b3) : (uint8_t)(128U - tg_b3);
            tg_cr = ((tg_b5 & 0x02U) != 0U) ? (uint8_t)(128U + tg_b4) : (uint8_t)(128U - tg_b4);
            tg_rw = (tg_b2 == 3U) ? tg_t3 : tg_t2;
            tg_fill_rect();
            tg_rx0 += tg_t2;
        }

        tg_t6 += 255U;
        while (tg_t6 >= tg_t7) {
            tg_t6 -= tg_t7;
            if (tg_b0 < 255U)
                tg_b0++;
        }
    }
}

/* ---- Pattern 4: A/V Sync Flash+Beep (320x180 Dual-Buffer VSYNC Flip) ---- */

static uint8_t tg_font_lookup(uint8_t ch) MS_SAMEBANK
{
    uint8_t i;

    for (i = 0U; i < 28U; i++) {
        if (tg_font_chars[i] == ch)
            return i;
    }
    return 0U;
}

/* Draw glyph ch at (tg_t0, tg_t1) with scale (tg_b2, tg_b3) and luma (tg_b4 fg, tg_b5 bg). */
static void tg_draw_glyph(uint8_t ch) MS_SAMEBANK
{
    tg_gi = tg_font_lookup(ch);
    tg_cb = 128U;
    tg_cr = 128U;
    tg_t2 = tg_t1;
    tg_gbit = 1U;
    for (tg_gr = 0U; tg_gr < 7U; tg_gr++) {
        tg_uy0 = tg_t0;
        for (tg_gc = 0U; tg_gc < 5U; tg_gc++) {
            tg_l0 = ((tg_font5x7[tg_gi][tg_gc] & tg_gbit) != 0U) ? tg_b4 : tg_b5;
            tg_l1 = tg_l0;
            tg_rx0 = tg_uy0;
            tg_ry0 = tg_t2;
            tg_rw  = (uint16_t)tg_b2;
            tg_rh  = (uint16_t)tg_b3;
            tg_fill_rect();
            tg_uy0 += (uint16_t)tg_b2;
        }
        tg_t2 += (uint16_t)tg_b3;
        tg_gbit <<= 1;
    }
}

static void tg_avsync_draw_counter(uint16_t fnum, uint8_t mod60) MS_SAMEBANK
{
    static const __code uint16_t p10[4] = { 10000U, 1000U, 100U, 10U };
    uint16_t v = fnum;
    uint8_t d;
    uint8_t i;

    tg_str[0] = 'F';
    tg_str[1] = ':';
    for (i = 0U; i < 4U; i++) {
        d = 0U;
        while (v >= p10[i]) {
            v -= p10[i];
            d++;
        }
        tg_str[2U + i] = (uint8_t)('0' + d);
    }
    tg_str[6] = (uint8_t)('0' + (uint8_t)v);
    tg_str[7] = ' ';
    d = 0U;
    while (mod60 >= 10U) {
        mod60 -= 10U;
        d++;
    }
    tg_str[8] = (uint8_t)('0' + d);
    tg_str[9] = (uint8_t)('0' + mod60);
    tg_str[10] = '/';
    tg_str[11] = '6';
    tg_str[12] = '0';

    tg_t1 = 54U;
    tg_b2 = 4U;
    tg_b3 = 4U;
    tg_b4 = 235U;
    tg_b5 = 16U;
    for (tg_b0 = 0U; tg_b0 < 13U; tg_b0++) {
        tg_t0 = (uint16_t)(4U + (uint16_t)tg_b0 * 24U);
        tg_draw_glyph(tg_str[tg_b0]);
    }
}

static void tg_avsync_draw_beat_slot(uint8_t slot, uint8_t on) MS_SAMEBANK
{
    tg_rx0 = (uint16_t)(40U + ((uint16_t)slot << 2));
    tg_ry0 = 120U;
    tg_rw  = 4U;
    tg_rh  = 28U;
    if (on != 0U)
        tg_set_pal((slot == 0U) ? TG_PAL_W100 : TG_PAL_AMBER);
    else
        tg_set_pal((slot == 0U) ? TG_PAL_BORDER : TG_PAL_SLATE);
    tg_fill_rect();
}

static void tg_draw_avsync_init(void) MS_SAMEBANK
{
    static const __code char hdr[13] = "AV SYNC 1KHZ";

    /* Pre-fill Buffer 1 (0x010000) with 100% pure white flash frame. */
    tg_buf_hi = 0x01U;
    tg_set_gray(255U);
    tg_clear_canvas();

    /* Build Buffer 0 (0x000000) dark background + header + beat bar. */
    tg_buf_hi = 0x00U;
    tg_set_gray(16U);
    tg_clear_canvas();

    tg_t1 = 14U;
    tg_b2 = 4U;
    tg_b3 = 2U;
    tg_b4 = 200U;
    tg_b5 = 16U;
    for (tg_b0 = 0U; tg_b0 < 12U; tg_b0++) {
        tg_t0 = (uint16_t)(16U + (uint16_t)tg_b0 * 24U);
        tg_draw_glyph((uint8_t)hdr[tg_b0]);
    }

    {
        /* Packed { x>>2, y>>1, w>>2, h>>1 } fits in 32 B instead of 64 B. */
        static const __code uint8_t av_box[8][4] = {
            {  9U, 58U, 62U,  1U },
            {  9U, 75U, 62U,  1U },
            { 10U, 60U, 60U, 14U },
            { 10U, 60U,  1U, 14U },
            { 25U, 77U,  1U,  3U },
            { 40U, 77U,  1U,  3U },
            { 55U, 77U,  1U,  3U },
            { 69U, 77U,  1U,  3U },
        };
        for (tg_b0 = 0U; tg_b0 < 8U; tg_b0++) {
            tg_set_pal((tg_b0 == 2U) ? TG_PAL_SLATE : TG_PAL_BORDER);
            tg_rx0 = (uint16_t)av_box[tg_b0][0] << 2;
            tg_ry0 = (uint16_t)av_box[tg_b0][1] << 1;
            tg_rw  = (uint16_t)av_box[tg_b0][2] << 2;
            tg_rh  = (uint16_t)av_box[tg_b0][3] << 1;
            tg_fill_rect();
        }
    }

    tg_av_frame = 0U;
    tg_av_last_slot = 0U;
    tg_avsync_draw_counter(0U, 0U);
    tg_avsync_draw_beat_slot(0U, 1U);

    EA = 0;
    avsync_mod = 0U;
    avsync_beep_ms = 0U;
    tg_av_last_seq = avsync_frame_seq;
    avsync_vsync_en = 1U;
    EA = 1;
    testgen_audio_sync(1U);
}

/* ---- Live SDRAM OSD Banner Renderer (260x77 4bpp at SDRAM 0x1FE000) ---- */

static void tg_read_live_osd_row(void) MS_SAMEBANK
{
    uint8_t shift;
    uint8_t out_i = 0U;
    uint8_t k;

    tg_ya = (uint32_t)tg_t4 * (uint32_t)OSD_LIVE_ROW_BYTES;
    tg_wa = OSD_LIVE_WORD_BASE + (tg_ya >> 2);
    shift = (uint8_t)((uint8_t)tg_ya & 3U);

    while (out_i < OSD_LIVE_ROW_BYTES) {
        tg_set_addr_wa();
        tg_sdram_read_word_asm();
        for (k = shift; k < 4U && out_i < OSD_LIVE_ROW_BYTES; k++)
            tg_osd_row[out_i++] = tg_rb[k];
        shift = 0U;
        tg_wa++;
    }
}

static void tg_draw_live_osd_row_nv12(void) MS_SAMEBANK
{
    tg_b1 = (uint8_t)(tg_t0 >> 2);
    tg_b2 = ((tg_t5 & 1U) == 0U) ? 1U : 0U;

    tg_row_ya(tg_t5);
    tg_ya += (uint32_t)(tg_t1 >> 2);
    tg_row_uva(tg_t5 >> 1);
    tg_uva += (uint32_t)(tg_t1 >> 2);
    tg_uva += TESTGEN_NV12_UV_BASE;

    for (tg_b0 = 0U; tg_b0 < tg_b1; tg_b0++) {
        tg_gi = (uint8_t)(tg_b0 << 1);
        tg_b3 = tg_osd_row[tg_gi];
        tg_b4 = tg_osd_row[tg_gi + 1U];
        if ((tg_b3 | tg_b4) != 0U) {
            tg_sd[0] = tg_osd_luma[tg_b3 >> 4];
            tg_sd[1] = tg_osd_luma[tg_b3 & 0x0FU];
            tg_sd[2] = tg_osd_luma[tg_b4 >> 4];
            tg_sd[3] = tg_osd_luma[tg_b4 & 0x0FU];
            tg_wa = tg_ya;
            tg_burst_wa(1U);
            if (tg_b2 != 0U) {
                tg_set_sd_pair(0x80U, 0x80U);
                tg_wa = tg_uva;
                tg_burst_wa(1U);
            }
        }
        tg_ya++;
        tg_uva++;
    }
}

static void tg_draw_live_osd_row_yuy2(void) MS_SAMEBANK
{
    uint8_t col;
    uint8_t lim = (uint8_t)(tg_t0 >> 1);

    tg_ya = (uint32_t)tg_t5 * (uint32_t)tg_stride + (uint32_t)(tg_t1 >> 1);
    tg_sd[1] = 0x80U;
    tg_sd[3] = 0x80U;
    for (col = 0U; col < lim; col++) {
        uint8_t pp = tg_osd_row[col];
        if (pp != 0U) {
            tg_sd[0] = tg_osd_luma[pp >> 4];
            tg_sd[2] = tg_osd_luma[pp & 0x0FU];
            tg_wa = tg_ya;
            tg_burst_wa(1U);
        }
        tg_ya++;
    }
}

static void tg_draw_osd_plate(uint8_t extra, uint8_t pal) MS_SAMEBANK
{
    tg_t6 = (uint16_t)(tg_t3 + (uint16_t)extra);
    tg_t7 = (uint16_t)(12U + (uint16_t)(extra >> 1));

    tg_set_pal(pal);
    tg_rx0 = (tg_t1 >= tg_t6) ? (uint16_t)(tg_t1 - tg_t6) : 0U;
    tg_ry0 = (tg_t2 >= tg_t7) ? (uint16_t)(tg_t2 - tg_t7) : 0U;
    tg_rw  = (uint16_t)(tg_t0 + (tg_t6 << 1));
    tg_rh  = (uint16_t)(OSD_LIVE_LOGO_H + (tg_t7 << 1));
    if ((uint16_t)(tg_rx0 + tg_rw) > tg_w) tg_rw = (uint16_t)(tg_w - tg_rx0);
    if ((uint16_t)(tg_ry0 + tg_rh) > tg_h) tg_rh = (uint16_t)(tg_h - tg_ry0);
    tg_fill_rect();
}

static void tg_draw_live_osd(void) MS_SAMEBANK
{
    tg_set_pal(TG_PAL_SLATE);
    tg_clear_canvas();
    if (tg_w < OSD_LIVE_LOGO_W || tg_h < OSD_LIVE_LOGO_H)
        return;

    tg_t0 = OSD_LIVE_LOGO_W;                   /* logo_w */
    tg_t1 = (tg_w - OSD_LIVE_LOGO_W) >> 1;     /* bx */
    tg_t2 = (tg_h - OSD_LIVE_LOGO_H) >> 1;     /* by */
    tg_t3 = 16U;                               /* pad */
    if (tg_decim_x2 != 0U && out_timing.vactive < TG_UHD_VACTIVE) {
        tg_t1 += tg_t0 >> 2;
        tg_t0 >>= 1;
        tg_t3 = 8U;
    }
    tg_t1 &= (uint16_t)~3U;
    tg_t2 &= (uint16_t)~1U;

    tg_draw_osd_plate(4U, TG_PAL_BORDER);
    tg_draw_osd_plate(0U, TG_PAL_PUREBLK);

    for (tg_t4 = 0U; tg_t4 < OSD_LIVE_LOGO_H; tg_t4++) {
        tg_t5 = (uint16_t)(tg_t2 + tg_t4);
        tg_read_live_osd_row();
        if (tg_decim_x2 != 0U && out_timing.vactive < TG_UHD_VACTIVE) {
            uint8_t half_b = (uint8_t)(tg_t0 >> 1);
            for (tg_b0 = 0U; tg_b0 < half_b; tg_b0++) {
                tg_osd_row[tg_b0] = (uint8_t)((tg_osd_row[tg_b0 << 1] & 0xF0U)
                                              | ((tg_osd_row[(tg_b0 << 1) + 1U] >> 4) & 0x0FU));
            }
        }
        if (cur_format == UVC_FMT_NV12)
            tg_draw_live_osd_row_nv12();
        else
            tg_draw_live_osd_row_yuy2();
    }
}

/* ---- Lifecycle, SDRAM Wake, and Overlay Coordination ---- */

static uint8_t tg_desired_kind(void) MS_SAMEBANK
{
    if (testgen_mode != TESTGEN_OFF) {
        if ((testgen_flags & TESTGEN_FLAG_FORCE) != 0U || signal_present == 0U)
            return testgen_mode;
    }
    if (osd_live_valid != 0U) {
        if (osd_live_force != 0U
            || (signal_present == 0U && nosig_mode == MS_NOSIG_COLORBAR))
            return 5U;
    }
    return 0U;
}

uint8_t testgen_wants_active(void)
{
    return (tg_desired_kind() != 0U) ? 1U : 0U;
}

void testgen_audio_sync(uint8_t enable)
{
    uint8_t saved_ea = EA ? 1U : 0U;

    EA = 0;
    if (testgen_audio_active != enable) {
        testgen_audio_active = enable;
        avsync_beep_ms = 0U;
        if (!recovery_mode
            && dwc.usb_state == USB_STATE_CONFIGURED
            && (dwc.eps[DWC3_EP_AUDIO_IN].flags & DWC3_EP_ENABLED)) {
            dwc3_audio_in_enable();
        }
    }
    if (saved_ea != 0U)
        EA = 1;
}

static volatile __xdata uint8_t * const __code tg_init_zero_vars[15] = {
    &testgen_mode, &testgen_flags, &testgen_dirty, &testgen_active,
    &testgen_ready, &testgen_audio_active, &avsync_vsync_en, &avsync_mod,
    &avsync_beep_ms, &avsync_frame_seq, &osd_live_valid, &osd_live_force,
    &osd_live_dirty, &osd_sdram_awake, &osd_sdram_wake_req,
};

void testgen_init(void)
{
    uint8_t i;

    for (i = 0U; i < (uint8_t)(sizeof(tg_init_zero_vars) / sizeof(tg_init_zero_vars[0])); i++)
        *tg_init_zero_vars[i] = 0U;
    testgen_isr_reset();
    tg_w = TESTGEN_MAX_CANVAS_W;
    tg_h = TESTGEN_MAX_CANVAS_H;
    xzero((volatile __xdata uint8_t *)&tg_s, (uint8_t)sizeof(tg_s));
    tg_stride = 960U;
}

static void tg_reset_overlay_state(void) MS_SAMEBANK
{
    testgen_ready = 0U;
    tg_last_fmt = cur_format;
    tg_last_frm = cur_frame;
    XBYTE[REG_TST_PAT_SEL]    &= (uint8_t)~0x1FU;
    video_mute_set(1U);
    XBYTE[REG_RX_F582]        |= 0x08U;
    XBYTE[REG_S_NV12_UV_FE82] |= 0x08U;
}

static void tg_activate_regs(uint8_t kind) MS_SAMEBANK
{
    testgen_active = 1U;
    tg_cur_kind = kind;
    tg_reset_overlay_state();
    audio_mute_update();
    XBYTE[REG_AUD_CTRL]       |= 0x04U;
}

void testgen_stream_prepare(void)
{
    uint8_t kind = tg_desired_kind();

    if (kind == 0U)
        return;
    tg_activate_regs(kind);
}

void testgen_on_mode_change(uint16_t win_w, uint16_t win_h, uint8_t decim_x2)
{
    if (win_w > TESTGEN_MAX_CANVAS_W)
        win_w = TESTGEN_MAX_CANVAS_W;
    if (win_h > TESTGEN_MAX_CANVAS_H)
        win_h = TESTGEN_MAX_CANVAS_H;
    tg_w = win_w;
    tg_h = win_h;
    tg_decim_x2 = decim_x2;
    tg_stride = (cur_format == UVC_FMT_NV12) ? (tg_w >> 2) : (tg_w >> 1);
    tg_reset_overlay_state();
}

void testgen_exit(void)
{
    EA = 0;
    avsync_vsync_en = 0U;
    avsync_beep_ms = 0U;
    EA = 1;
    testgen_audio_sync(0U);

    if (testgen_active == 0U)
        return;
    testgen_active = 0U;
    testgen_ready = 0U;
    tg_cur_kind = 0U;
    XBYTE[REG_WIN_PAGE_HI]        = 0x00U;
    XBYTE[REG_RX_WIN1_START + 2U] = 0x00U;
    if (capture_freeze_en == 0U) {
        XBYTE[REG_RX_F582]           &= (uint8_t)~0x08U;
        XBYTE[REG_S_NV12_UV_FE82]    &= (uint8_t)~0x08U;
    }
    XBYTE[REG_RX_F510]           |= 0x08U;
    audio_mute_update();
}

void testgen_on_signal_lock(void)
{
    if (tg_desired_kind() == 0U && testgen_active != 0U)
        testgen_exit();
}

void testgen_draw_frame_now(void)
{
    uint8_t kind = tg_desired_kind();

    if (testgen_active == 0U || kind == 0U || (XBYTE[REG_SYS_F003] & 0x40U) == 0U)
        return;

    tg_cur_kind = kind;
    tg_stride = (cur_format == UVC_FMT_NV12) ? (tg_w >> 2) : (tg_w >> 1);
    tg_buf_hi = 0U;
    EA = 0;
    avsync_vsync_en = 0U;
    avsync_beep_ms = 0U;
    EA = 1;
    XBYTE[REG_RX_WIN1_START + 2U] = 0x00U;
    XBYTE[REG_TST_PAT_SEL] &= (uint8_t)~0x1FU;
    video_mute_set(1U);

    if (kind != TESTGEN_AVSYNC)
        testgen_audio_sync(0U);

    if (kind == TESTGEN_SMPTE)
        tg_draw_smpte();
    else if (kind == TESTGEN_CHECKER)
        tg_draw_checker();
    else if (kind == TESTGEN_RAMP)
        tg_draw_ramp();
    else if (kind == TESTGEN_AVSYNC)
        tg_draw_avsync_init();
    else if (kind == 5U)
        tg_draw_live_osd();

    testgen_ready = 1U;
    video_mute_set(0U);
}

static void tg_wake_sdram_idle(void) MS_SAMEBANK
{
    if ((XBYTE[REG_SYS_F003] & 0x40U) == 0U) {
        XBYTE[REG_RX_F581]     &= (uint8_t)~0x01U;
        XBYTE[REG_RX_F58B]     &= (uint8_t)~0x80U;
        XBYTE[REG_SYS_F003]    |= 0x40U;
        XBYTE[REG_USB_RST_CTL] |= 0x40U;
        f5ed_f5cf_enable(1U);
        pll_s_program(2U, 20000U);
        (void)source_scan();
        XBYTE[REG_RX_BLOCK]    |= 0x01U;
    }
    osd_sdram_awake = 1U;
    osd_sdram_wake_req = 0U;
}

static void testgen_task_step(void) MS_SAMEBANK
{
    if (osd_sdram_wake_req != 0U)
        tg_wake_sdram_idle();

    if (osd_sdram_awake != 0U && video_running == 0U && stream_live == 0U) {
        tg_b0 = 0U;

        EA = 0;
        if (osd_live_valid == 0U && osd_rx_armed == 0U && osd_sdram_wake_req == 0U) {
            osd_sdram_awake = 0U;
            XBYTE[REG_SYS_F003] &= (uint8_t)~0x40U;
            tg_b0 = 1U;
        }
        EA = 1;
        if (tg_b0 != 0U) {
            f5ed_f5cf_enable(0U);
            pll_s_enable(2U, 0U);
        }
    }

    EA = 0;
    tg_b1 = (uint8_t)(testgen_dirty | osd_live_dirty);
    testgen_dirty = 0U;
    osd_live_dirty = 0U;
    EA = 1;

    tg_b0 = tg_desired_kind();
    if (tg_b0 == 0U || stream_live == 0U || video_running == 0U) {
        if (testgen_active != 0U) {
            testgen_exit();
            if (tg_b0 == 0U && video_running != 0U)
                uvc_mark_vs_dirty();
        } else if (tg_b1 != 0U && video_running != 0U) {
            uvc_mark_vs_dirty();
        }
        return;
    }

    if (tg_b1 != 0U || testgen_active == 0U || tg_b0 != tg_cur_kind
        || cur_format != tg_last_fmt || cur_frame != tg_last_frm) {
        tg_last_fmt = cur_format;
        tg_last_frm = cur_frame;
        uvc_mark_vs_dirty();
        return;
    }

    if (testgen_ready == 0U) {
        testgen_draw_frame_now();
        return;
    }

    if (tg_cur_kind == TESTGEN_AVSYNC && (XBYTE[REG_SYS_F003] & 0x40U) != 0U) {
        EA = 0;
        tg_b2 = avsync_frame_seq;
        tg_b3 = avsync_mod;
        EA = 1;
        if (tg_b2 != tg_av_last_seq) {
            tg_av_frame += (uint16_t)(uint8_t)(tg_b2 - tg_av_last_seq);
            tg_av_last_seq = tg_b2;
            tg_buf_hi = 0U;
            if (tg_av_last_slot != tg_b3) {
                tg_avsync_draw_beat_slot(tg_av_last_slot, 0U);
                tg_avsync_draw_beat_slot(tg_b3, 1U);
                tg_av_last_slot = tg_b3;
            }
            tg_avsync_draw_counter(tg_av_frame, tg_b3);
        }
    }
}

void testgen_task(uint16_t now_tick)
{
    (void)now_tick;
    testgen_task_step();
}

void testgen_overlay_init(void)
{
    testgen_init();
#if MS_ENABLE_OSD
    osd_init();
#elif MS_ENABLE_HUD
    hud_init();
#endif
}

void testgen_overlay_task(uint16_t now_tick)
{
    testgen_task_step();
#if MS_ENABLE_OSD
    if (testgen_active == 0U && tg_desired_kind() == 0U)
        osd_logo_task(now_tick);
    else if (osd_logo_active != 0U)
        osd_logo_exit();
#elif MS_ENABLE_HUD
    if (testgen_active == 0U && tg_desired_kind() == 0U)
        hud_task(now_tick);
    else if (hud_active != 0U)
        hud_exit();
#endif
}

#endif /* MS_IS_S_SERIES */
