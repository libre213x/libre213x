/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef MS213X_H
#define MS213X_H

#include <stdint.h>
#include <mcs51/compiler.h>
#include "config.h"

/* Firmware build date stamp written to X:0x1FC0..0x1FC3 */
#define FW_DATE_MARK            0x22U
#define FW_DATE_YY              26U
#define FW_DATE_MM              11U
#define FW_DATE_DD              24U

/* Standard and MS213x-specific 8051 SFRs (never declare write-only bank SFR 0xFF in C) */
SFR(P0,          0x80);
SFR(TCON,        0x88);
SFR(TMOD,        0x89);
SFR(SFR_8E,      0x8E);
SFR(P1,          0x90);
SFR(SCON,        0x98);
SFR(SBUF,        0x99);
SFR(P2,          0xA0);
SFR(P1_CFG,      0xA1);
SFR(SFR_A2,      0xA2);
SFR(IE,          0xA8);
SFR(SFR_AA,      0xAA);
SFR(P3,          0xB0);
SFR(P3_CFG,      0xB1);
SFR(SFR_B2,      0xB2);
SFR(SFR_BA,      0xBA);
SFR(T1_BC,       0xBC);
SFR(T1_BD,       0xBD);
SFR(T1_BE,       0xBE);
SFR(T1_BF,       0xBF);
SFR(SPIM_CFG,    0xC7);
SFR(SPIM_CMD,    0xC8);
SFR(SPIM_DATA,   0xC9);
SFR(SPIM_CTRL,   0xCA);

/* Window A (non-incrementing 32-bit LE DWC3 MMIO port, commits on D3) */
SFR(REGA_D0,     0xD1);
SFR(REGA_D1,     0xD2);
SFR(REGA_D2,     0xD3);
SFR(REGA_D3,     0xD4);
SFR(REGA_ADDR_L, 0xD5);
SFR(REGA_ADDR_H, 0xD6);

/* Window B (auto-incrementing 32-bit LE USB DMA RAM port, commits on D3) */
SFR(REGB_D0,     0xD9);
SFR(REGB_D1,     0xDA);
SFR(REGB_D2,     0xDB);
SFR(REGB_D3,     0xDC);
SFR(REGB_ADDR_L, 0xDD);
SFR(REGB_ADDR_H, 0xDE);

#if MS_IS_S_SERIES
/* S-series core clock and scratch SFRs (0xFA, 0xFC..0xFE) */
SFR(SFR_FA,      0xFA);
SFR(CPU_CLK_SFR, 0xFC);
SFR(SFR_FD,      0xFD);
SFR(SFR_FE,      0xFE);
#endif

SBIT(IT0,        0x88, 0);
SBIT(IE0,        0x88, 1);
SBIT(IT1,        0x88, 2);
SBIT(IE1,        0x88, 3);
SBIT(TR0,        0x88, 4);
SBIT(TF0,        0x88, 5);
SBIT(TR1,        0x88, 6);
SBIT(TF1,        0x88, 7);

SBIT(P1_6,       0x90, 6);

SBIT(P2_0,       0xA0, 0);
SBIT(P2_1,       0xA0, 1);
SBIT(P2_2,       0xA0, 2);
SBIT(P2_6,       0xA0, 6);
SBIT(P2_7,       0xA0, 7);

SBIT(EX0,        0xA8, 0);
SBIT(ET0,        0xA8, 1);
SBIT(EX1,        0xA8, 2);
SBIT(ET1,        0xA8, 3);
SBIT(EA,         0xA8, 7);

SBIT(P3_0,       0xB0, 0);
SBIT(P3_1,       0xB0, 1);
SBIT(P3_2,       0xB0, 2);
SBIT(P3_6,       0xB0, 6);
SBIT(P3_7,       0xB0, 7);

SBIT(SPIM_DONE,  0xC8, 7);

/* Space-qualified direct memory accessors (never emit generic pointers) */
#define XBYTE ((volatile __xdata uint8_t *)0)
#define IBYTE ((volatile __idata uint8_t *)0)

/* Fixed XDATA addresses outside linker --xram-size 0x1F00 */
#define XRAM_PATH_MODE          0x1F00U

/* Compact 32-byte LE live telemetry mirror (0x1F20..0x1F3F, 0 B XSEG) */
#define XRAM_TELEMETRY_BASE     0x1F20U
#define XRAM_TELEMETRY_LEN      32U

/* Extended 32-byte LE live telemetry mirror (0x1F40..0x1F5F, 0 B XSEG) */
#define XRAM_TELEMETRY_EXT_BASE 0x1F40U
#define XRAM_TELEMETRY_EXT_LEN  32U

#define XRAM_FW_DATE_MARK       0x1FC0U
#define XRAM_FW_DATE_YY         0x1FC1U
#define XRAM_FW_DATE_MM         0x1FC2U
#define XRAM_FW_DATE_DD         0x1FC3U

#define XRAM_BOOT_HDR_BASE      0x1FD0U
#define XRAM_BOOT_HDR_VID       0x1FD4U
#define XRAM_BOOT_HDR_PID       0x1FD6U
#define XRAM_BOOT_HDR_VIDEO_STR 0x1FE0U
#define XRAM_BOOT_HDR_AUDIO_STR 0x1FF0U

/* Active 256-byte EDID mirror inside host scan window 0x2000..0x2900 (0 B XSEG) */
#define XRAM_EDID_SHADOW        0x2000U
/* 256-byte host staging buffer for live runtime EDID upload (0x2100..0x21FF, 0 B XSEG) */
#define XRAM_EDID_STAGE         0x2100U

#if MS_IS_S_SERIES
#define XRAM_REENUM_FLAG        0x3F02U
#else
#define XRAM_REENUM_FLAG        0x7F02U
#endif
/* Warm-reset-preserved 6-byte boot-loop guard (0x3F04..0x3F09 V3, 0x7F04..0x7F09 V2):
 * [0..3] = "BGRD", [4] = consecutive incomplete-boot strikes, [5] = strikes ^ 0xA5. */
#define XRAM_BOOT_GUARD         (XRAM_REENUM_FLAG + 2U)

/* Explicit endian helpers (zero unaligned or endian-punning casts) */
#define get_le16_x(p) ((uint16_t)(p)[0] | ((uint16_t)(p)[1] << 8))
#define get_le32_x(p) ((uint32_t)(p)[0]                 \
                     | ((uint32_t)(p)[1] << 8)          \
                     | ((uint32_t)(p)[2] << 16)         \
                     | ((uint32_t)(p)[3] << 24))
#define get_be16_x(p) (((uint16_t)(p)[0] << 8) | (uint16_t)(p)[1])
#define get_be24_x(p) (((uint32_t)(p)[0] << 16) | ((uint32_t)(p)[1] << 8) | (uint32_t)(p)[2])

#define put_le16_x(p, v) do {           \
    uint16_t _v16 = (v);                \
    (p)[0] = (uint8_t)_v16;             \
    (p)[1] = (uint8_t)(_v16 >> 8);      \
} while (0)

#define put_le32_x(p, v) do {           \
    uint32_t _v32 = (v);                \
    (p)[0] = (uint8_t)_v32;             \
    (p)[1] = (uint8_t)(_v32 >> 8);      \
    (p)[2] = (uint8_t)(_v32 >> 16);     \
    (p)[3] = (uint8_t)(_v32 >> 24);     \
} while (0)

#define put_be32_x(p, v) do {           \
    uint32_t _v32 = (v);                \
    (p)[0] = (uint8_t)(_v32 >> 24);     \
    (p)[1] = (uint8_t)(_v32 >> 16);     \
    (p)[2] = (uint8_t)(_v32 >> 8);      \
    (p)[3] = (uint8_t)_v32;             \
} while (0)

#endif /* MS213X_H */
