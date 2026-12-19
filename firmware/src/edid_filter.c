/* SPDX-License-Identifier: GPL-2.0-only */
#include "config.h"

#if MS_HAS_HDMI_TX

#include "ms213x.h"
#include "reg_sys.h"
#include "reg_hdmi_tx.h"
#include "reg_ops.h"
#include "board.h"
#include "cfg.h"
#include "hdmi_rx.h"
#include "hdmi_tx.h"
#include "edid_filter.h"

#define DDC_SLAVE_7BIT          0x50U
#define DDC_SEGPTR_7BIT         0x30U
#define DDC_CMD_READ8           0x04U
#define DDC_CMD_SEG_READ8       0x08U
#define DDC_BUS_OK              0x02U
#define DDC_ACK_MASK            0x0CU
#define DDC_POLLS               5000U

#define EDID_PLUG_DEB_TICKS     5U
#define EDID_UNPLUG_DEB_TICKS   20U
#define EDID_HPD_HOLD_TICKS     15U
#define EDID_ERR_COOLDOWN_TICKS 100U
#define EDID_GATE_OPEN          0x80U

/* Static 384 B XRAM workspace (vs 1,024 B stock) keeps DSEG/stack usage minimal. */
static __xdata uint8_t edid_blk0[128];
static __xdata uint8_t edid_blk1[128];
static __xdata uint8_t edid_cta_tmp[128];
static __xdata uint8_t y420_vics[6];
/* 256-bit VIC bitmap persisted across all VDBs in a CTA block (0..255). */
static __xdata uint8_t vdb_seen_bits[32];

#define EF_F_ADB                0x01U
#define EF_F_SPK                0x02U
#define EF_F_HDMI               0x04U
#define EF_F_VCDB               0x08U

static __xdata uint8_t ef_out_pos;
static __xdata uint8_t ef_dtd_start;
static __xdata uint8_t ef_flags;
static __xdata uint8_t ef_y420_cnt;

__xdata uint8_t edid_fsm_state;
static __xdata uint8_t edid_next_state;
static __xdata uint8_t hpd_deb_cnt;
static __xdata uint8_t hpd_hold_cnt;
static __xdata uint8_t ddc_cooldown;

static const __code uint8_t ef_def_vcdb_prefix[2] = { 0xE2U, 0x00U };

static uint8_t edid_header_valid(void) MS_SAMEBANK
{
    uint8_t i;

    if (edid_blk0[0] != 0x00U || edid_blk0[7] != 0x00U)
        return 0U;
    for (i = 1U; i < 7U; i++) {
        if (edid_blk0[i] != 0xFFU)
            return 0U;
    }
    return 1U;
}

static uint8_t edid_sum(const __xdata uint8_t *b, uint8_t n) MS_SAMEBANK
{
    uint8_t sum = 0U;

    while (n-- != 0U)
        sum = (uint8_t)(sum + *b++);
    return sum;
}

static uint8_t edid_checksum_valid(const __xdata uint8_t *b) MS_SAMEBANK
{
    return (edid_sum(b, 128U) == 0U) ? 1U : 0U;
}

static uint8_t edid_calc_checksum(const __xdata uint8_t *b) MS_SAMEBANK
{
    return (uint8_t)(0U - edid_sum(b, 127U));
}

static void ef_reset_sink_caps(void) MS_SAMEBANK
{
    sink_caps.is_hdmi = 1U;
    sink_caps.ycc = 0x30U;
}

static void ef_start_hpd_hold(uint8_t next_st) MS_SAMEBANK
{
    hdmi_rx_hpd_set(0U);
    edid_load_fallback_ram();
    hpd_hold_cnt = EDID_HPD_HOLD_TICKS;
    edid_next_state = next_st;
    edid_fsm_state = EDID_ST_HPD_HOLD;
}

/* Reads one 128-byte EDID block (0..3) via HW DDC 8-byte bursts into dst[0..127]. */
static uint8_t ddc_read_block(uint8_t blk_idx, __xdata uint8_t *dst) MS_SAMEBANK
{
    uint8_t off = (blk_idx & 1U) ? 0x80U : 0x00U;
    uint8_t use_seg = (blk_idx >= 2U) ? 1U : 0U;
    uint8_t bursts = 16U;
    uint8_t st;
    uint16_t polls;

    XBYTE[REG_DDC_SLAVE] = DDC_SLAVE_7BIT;
    while (bursts-- != 0U) {
        if (use_seg != 0U) {
            XBYTE[REG_DDC_SEG_POINTER] = DDC_SEGPTR_7BIT;
            XBYTE[REG_DDC_SEG_INDEX]   = 1U;
            XBYTE[REG_DDC_SLAVE]       = DDC_SLAVE_7BIT;
        }
        XBYTE[REG_DDC_OFFSET] = off;
        XBYTE[REG_DDC_CMD]    = use_seg ? DDC_CMD_SEG_READ8 : DDC_CMD_READ8;

        st = 0U;
        polls = 0U;
        while (st == 0U && polls < DDC_POLLS) {
            delay_units(1U);
            polls++;
            st = XBYTE[REG_DDC_STATUS] & 0x03U;
        }
        XBYTE[REG_SERIAL_STATUS_ACK] = DDC_ACK_MASK;
        if (st != DDC_BUS_OK)
            return 0U;

        xcopy(dst, &XBYTE[REG_DDC_FIFO], 8U);
        dst += 8U;
        off = (uint8_t)(off + 8U);
    }
    return 1U;
}

static void y420_vic_add(uint8_t vic) MS_SAMEBANK
{
    uint8_t i;

    if (vic == 0U || ef_y420_cnt >= 6U)
        return;
    for (i = 0U; i < ef_y420_cnt; i++) {
        if (y420_vics[i] == vic)
            return;
    }
    y420_vics[ef_y420_cnt++] = vic;
}

static const __code uint8_t vic4k_50_60[6] = {
    96U, 97U, 101U, 102U, 106U, 107U
};

static uint8_t remap_4k_vic(uint8_t vic) MS_SAMEBANK
{
    uint8_t i;

    for (i = 0U; i < 6U; i++) {
        if (vic == vic4k_50_60[i])
            return (uint8_t)(vic - 2U);
    }
    return vic;
}

static void ef_emit_u8(uint8_t b) MS_SAMEBANK
{
    edid_cta_tmp[ef_out_pos++] = b;
}

static void ef_emit_code(const __code uint8_t *src, uint8_t n) MS_SAMEBANK
{
    if (ef_out_pos > (uint8_t)(127U - n))
        return;
    xcopy_code(&edid_cta_tmp[ef_out_pos], src, n);
    ef_out_pos = (uint8_t)(ef_out_pos + n);
}

static const __code uint8_t ef_def_adb[4] = {
    0x23U,
#if MS_IS_S_SERIES && MS_UAC_6CH
    0x0DU,
#else
    0x09U,
#endif
    0x07U, 0x07U
};

static const __code uint8_t ef_def_spk[4] = {
    0x83U,
#if MS_IS_S_SERIES && MS_UAC_6CH
    0x0FU,
#else
    0x01U,
#endif
    0x00U, 0x00U
};

static const __code uint8_t ef_def_hdmi[6] = {
    0x65U, 0x03U, 0x0CU, 0x00U, 0x10U, 0x00U
};

static void ef_copy_raw_block(uint8_t src_p, uint8_t total_len) MS_SAMEBANK
{
    /* Underflow-safe capacity check preserving ef_out_pos <= 127U. */
    if (total_len == 0U || total_len > 127U || ef_out_pos > (uint8_t)(127U - total_len))
        return;
    xcopy(&edid_cta_tmp[ef_out_pos], &edid_blk1[src_p], total_len);
    ef_out_pos = (uint8_t)(ef_out_pos + total_len);
}

static void ef_handle_adb(uint8_t p, uint8_t len) MS_SAMEBANK
{
    uint8_t sad_hdr;
    uint8_t sad_out;
    uint8_t k;

    /* Need at least 1 header byte + 3 SAD bytes within edid_cta_tmp[0..126]. */
    if (ef_out_pos > 123U)
        return;

    sad_hdr = ef_out_pos;
    sad_out = (uint8_t)(ef_out_pos + 1U);

    for (k = 0U; (uint8_t)(k + 2U) < len; k = (uint8_t)(k + 3U)) {
        const __xdata uint8_t *sp = &edid_blk1[p + 1U + k];
        uint8_t s0 = sp[0];
        uint8_t s1 = sp[1];
        uint8_t s2 = sp[2];
        const __xdata uint8_t *mp = &edid_cta_tmp[sad_hdr + 1U];
        const __xdata uint8_t *mend = &edid_cta_tmp[sad_out];
        uint8_t dup = 0U;

        if (((s0 >> 3) & 0x0FU) != 1U)
            continue;
#if MS_IS_S_SERIES && MS_UAC_6CH
        if ((s0 & 0x07U) > 5U)
            s0 = (s0 & 0xF8U) | 0x05U;
#else
        if ((s0 & 0x07U) > 1U)
            s0 = (s0 & 0xF8U) | 0x01U;
#endif
#if MS_IS_S_SERIES
        s1 &= 0x7FU;
#else
        /* V2 RX audio FIFO wedges above 48 kHz; clamp LPCM rates to 32/44.1/48 kHz. */
        s1 &= 0x07U;
        if (s1 == 0U)
            continue;
#endif
        s2 &= 0x07U;

        while (mp < mend) {
            if (mp[0] == s0 && mp[1] == s1 && mp[2] == s2) {
                dup = 1U;
                break;
            }
            mp += 3U;
        }
        /* Underflow-safe check: sad_out + 3 <= 127 and CTA 5-bit payload <= 30. */
        if (dup == 0U && sad_out <= 124U && (uint8_t)(sad_out - sad_hdr) <= 28U) {
            __xdata uint8_t *dp = &edid_cta_tmp[sad_out];
            dp[0] = s0;
            dp[1] = s1;
            dp[2] = s2;
            sad_out = (uint8_t)(sad_out + 3U);
        }
    }
    if (sad_out > (uint8_t)(sad_hdr + 1U)) {
        edid_cta_tmp[sad_hdr] = (uint8_t)(0x20U | (sad_out - sad_hdr - 1U));
        ef_out_pos = sad_out;
        ef_flags |= EF_F_ADB;
    }
}

static void ef_handle_vdb(uint8_t p, uint8_t len) MS_SAMEBANK
{
    uint8_t vdb_hdr;
    uint8_t vdb_out;
    uint8_t k;

    /* Need at least 1 header byte + 1 SVD byte within edid_cta_tmp[0..126]. */
    if (ef_out_pos > 125U)
        return;

    vdb_hdr = ef_out_pos;
    vdb_out = (uint8_t)(ef_out_pos + 1U);

    for (k = 0U; k < len; k++) {
        uint8_t svd = edid_blk1[p + 1U + k];
        uint8_t native;
        uint8_t vic;
        uint8_t mapped;
        uint8_t mask;

        if ((svd & 0x7FU) == 0U)
            continue;
        if (svd >= 129U && svd <= 192U) {
            native = 0x80U;
            vic = (uint8_t)(svd & 0x7FU);
        } else {
            native = 0U;
            vic = svd;
        }
        if (vic >= 114U || vic == 91U || vic == 92U)
            continue;
        mapped = remap_4k_vic(vic);
        if (mapped != vic) {
            y420_vic_add(vic);
            vic = mapped;
            native = 0U;
        }
        mask = (uint8_t)(1U << (vic & 7U));
        if ((vdb_seen_bits[vic >> 3] & mask) != 0U)
            continue;
        if (vdb_out < 127U && (uint8_t)(vdb_out - vdb_hdr) <= 31U) {
            vdb_seen_bits[vic >> 3] |= mask;
            edid_cta_tmp[vdb_out++] = (uint8_t)(vic | native);
        }
    }
    if (vdb_out > (uint8_t)(vdb_hdr + 1U)) {
        edid_cta_tmp[vdb_hdr] = (uint8_t)(0x40U | (vdb_out - vdb_hdr - 1U));
        ef_out_pos = vdb_out;
    }
}

static void ef_handle_vsdb(uint8_t p, uint8_t len) MS_SAMEBANK
{
    uint8_t start = ef_out_pos;

    /* Keep only HDMI 1.4b VSDB (00-0C-03); drop HF-VSDB and vendor VRR/FreeSync VSDBs. */
    if (edid_blk1[p + 1U] == 0x03U && edid_blk1[p + 2U] == 0x0CU && edid_blk1[p + 3U] == 0x00U) {
        ef_copy_raw_block(p, (uint8_t)(1U + len));
        if (ef_out_pos > start) {
            sink_caps.is_hdmi = 1U;
            ef_flags |= EF_F_HDMI;
            if (len >= 7U && edid_cta_tmp[start + 7U] > 0x44U)
                edid_cta_tmp[start + 7U] = 0x44U;
        }
    }
}

static void ef_handle_ext(uint8_t p, uint8_t len) MS_SAMEBANK
{
    uint8_t ext_tag = edid_blk1[p + 1U];
    uint8_t start = ef_out_pos;
    uint8_t i;

    if (ext_tag == 0x00U) {
        if (len < 2U)
            return;
        ef_flags |= EF_F_VCDB;
        ef_copy_raw_block(p, (uint8_t)(1U + len));
        if (ef_out_pos > start)
            edid_cta_tmp[start + 2U] |= 0x40U;
    } else if (ext_tag == 0x0EU) {
        for (i = 1U; i < len; i++)
            y420_vic_add(edid_blk1[p + 1U + i]);
    } else if (ext_tag != 0x0FU) {
        /* Drop Y420CMDB (0x0F); copy all other extended data blocks verbatim. */
        ef_copy_raw_block(p, (uint8_t)(1U + len));
    }
}

static uint16_t ef_clamp_dtd_clk(__xdata uint8_t *d) MS_SAMEBANK
{
    uint16_t clk = get_le16_x(d);

    if (clk > 34000U) {
        uint16_t half = clk >> 1;
        d[0] = (uint8_t)half;
        d[1] = (uint8_t)(half >> 8);
    }
    return clk;
}

static void ef_filter_block0(void) MS_SAMEBANK
{
    uint8_t ofs;
    uint16_t clk;

    for (ofs = 54U; ofs <= 108U; ofs = (uint8_t)(ofs + 18U)) {
        __xdata uint8_t *d = &edid_blk0[ofs];
        clk = ef_clamp_dtd_clk(d);
        if (clk == 0U && d[3] == 0xFDU) {
            if (d[9] > 0x22U && d[9] != 0xFFU)
                d[9] = 0x22U;
        }
    }
    edid_blk0[126] = 1U;
    edid_blk0[127] = edid_calc_checksum(edid_blk0);
}

static void ef_append_required(void) MS_SAMEBANK
{
    uint8_t i;

    if ((ef_flags & EF_F_ADB) == 0U)
        ef_emit_code(ef_def_adb, sizeof(ef_def_adb));
    if ((ef_flags & EF_F_SPK) == 0U)
        ef_emit_code(ef_def_spk, sizeof(ef_def_spk));
    if ((ef_flags & EF_F_HDMI) == 0U)
        ef_emit_code(ef_def_hdmi, sizeof(ef_def_hdmi));
    if ((ef_flags & EF_F_VCDB) == 0U && ef_out_pos <= 124U) {
        ef_emit_code(ef_def_vcdb_prefix, sizeof(ef_def_vcdb_prefix));
        ef_emit_u8((sink_caps.ycc != 0U) ? 0xCAU : 0x4AU);
    }
    if (ef_y420_cnt > 0U && ef_out_pos <= (uint8_t)(125U - ef_y420_cnt)) {
        ef_emit_u8((uint8_t)(0xE0U | (1U + ef_y420_cnt)));
        ef_emit_u8(0x0EU);
        for (i = 0U; i < ef_y420_cnt; i++)
            ef_emit_u8(y420_vics[i]);
    }
}

static void ef_finish_cta_blk1(void) MS_SAMEBANK
{
    edid_cta_tmp[0] = 0x02U;
    edid_cta_tmp[1] = 0x03U;
    edid_cta_tmp[127] = edid_calc_checksum(edid_cta_tmp);
    xcopy(edid_blk1, edid_cta_tmp, 128U);
}

static void ef_copy_dtds_and_finish(void) MS_SAMEBANK
{
    uint8_t p;
    uint8_t n_dtds = 0U;
    uint8_t orig_nat;
    uint16_t clk;
    uint16_t hblank;

    edid_cta_tmp[2] = ef_out_pos;
    /* CTA-861: dtd_start == 0 means zero data blocks and zero DTDs. */
    p = (ef_dtd_start == 0U) ? 127U : ef_dtd_start;
    while (p <= 109U && ef_out_pos <= 109U) {
        __xdata uint8_t *dst;
        clk = get_le16_x(&edid_blk1[p]);
        if (clk == 0U)
            break;
        dst = &edid_cta_tmp[ef_out_pos];
        xcopy(dst, &edid_blk1[p], 18U);
        (void)ef_clamp_dtd_clk(dst);
        /* Widen narrow CTA DTD horizontal blanking (< 110 px) to 110 px for RX timing lock. */
        hblank = (uint16_t)dst[3] | ((uint16_t)(dst[4] & 0x0FU) << 8);
        if (hblank < 110U) {
            dst[3] = 110U;
            dst[4] &= 0xF0U;
        }
        ef_out_pos = (uint8_t)(ef_out_pos + 18U);
        p = (uint8_t)(p + 18U);
        n_dtds++;
    }

    orig_nat = edid_blk1[3] & 0x0FU;
    if (orig_nat > n_dtds)
        orig_nat = n_dtds;

    edid_cta_tmp[3] = (uint8_t)((edid_blk1[3] & 0xF0U) | 0x40U | orig_nat);
    ef_finish_cta_blk1();
}

struct ef_dtd_vic {
    uint16_t clk;
    uint8_t  b[6];
    uint8_t  vic;
};

static const __code struct ef_dtd_vic ef_dtd_vic_tbl[5] = {
    { 14850U, { 0x80U, 0x18U, 0x71U, 0x38U, 0x2DU, 0x40U }, 16U },
    { 14850U, { 0x80U, 0xD0U, 0x72U, 0x38U, 0x2DU, 0x40U }, 31U },
    { 7425U,  { 0x00U, 0x72U, 0x51U, 0xD0U, 0x1EU, 0x20U }, 4U  },
    { 7425U,  { 0x00U, 0xBCU, 0x52U, 0xD0U, 0x1EU, 0x20U }, 19U },
    { 2517U,  { 0x80U, 0xA0U, 0x20U, 0xE0U, 0x2DU, 0x10U }, 1U  },
};

static uint8_t ef_match_dtd_vic(uint8_t ofs) MS_SAMEBANK
{
    const __xdata uint8_t *d = &edid_blk0[ofs];
    uint16_t clk = get_le16_x(d);
    const __code struct ef_dtd_vic *t = ef_dtd_vic_tbl;
    uint8_t i;
    uint8_t j;

    if (clk == 0U || (d[17] & 0x80U) != 0U)
        return 0U;
    if (clk == 2518U)
        clk = 2517U;

    for (i = 0U; i < 5U; i++, t++) {
        if (clk != t->clk)
            continue;
        for (j = 0U; j < 6U; j++) {
            if (d[2U + j] != t->b[j])
                break;
        }
        if (j == 6U)
            return t->vic;
    }
    return 0U;
}

static uint8_t edid_filter_256(uint8_t has_cta) MS_SAMEBANK
{
    uint8_t i;
    uint8_t p;

    /* DVI sink (ext==0 or no CTA-861 block): synthesize compliant CTA-861 Rev 3 block. */
    if (has_cta == 0U || edid_blk1[0] != 0x02U || edid_blk1[1] != 0x03U) {
        uint8_t n_vics = 0U;
        uint8_t ofs;

        ef_filter_block0();
        sink_caps.is_hdmi = 0U;
        sink_caps.ycc = 0U;
        xzero(edid_cta_tmp, 128U);
        for (ofs = 54U; ofs <= 108U; ofs = (uint8_t)(ofs + 18U)) {
            uint8_t vic = ef_match_dtd_vic(ofs);
            uint8_t dup = 0U;

            if (vic == 0U)
                continue;
            for (i = 0U; i < n_vics; i++) {
                if (edid_cta_tmp[5U + i] == vic) {
                    dup = 1U;
                    break;
                }
            }
            if (dup == 0U && n_vics < 4U)
                edid_cta_tmp[5U + n_vics++] = vic;
        }
        edid_cta_tmp[3] = (n_vics != 0U) ? 0xC1U : 0xC0U;
        if (n_vics != 0U) {
            edid_cta_tmp[4] = (uint8_t)(0x40U | n_vics);
            ef_out_pos = (uint8_t)(5U + n_vics);
        } else {
            ef_out_pos = 4U;
        }
        ef_flags = 0U;
        ef_y420_cnt = 0U;
        ef_append_required();
        edid_cta_tmp[2] = ef_out_pos;
        ef_finish_cta_blk1();
        return 1U;
    }

    /* Validate CTA-861 dtd_start before modifying any state (0, or 4..127). */
    ef_dtd_start = edid_blk1[2];
    if (ef_dtd_start != 0U && (ef_dtd_start < 4U || ef_dtd_start > 127U))
        return 0U;

    xzero(edid_cta_tmp, 128U);
    xzero(vdb_seen_bits, 32U);

    sink_caps.ycc = edid_blk1[3] & 0x30U;
    sink_caps.is_hdmi = 0U;

    ef_out_pos = 4U;
    ef_flags = 0U;
    ef_y420_cnt = 0U;

    p = 4U;
    while (ef_dtd_start != 0U && p < ef_dtd_start) {
        uint8_t hdr = edid_blk1[p];
        uint8_t tag = (uint8_t)((hdr >> 5) & 0x07U);
        uint8_t len = hdr & 0x1FU;
        uint8_t step = (uint8_t)(1U + len);

        /* Truncated data block running past dtd_start: reject malformed CTA block. */
        if (step > (uint8_t)(ef_dtd_start - p))
            return 0U;

        if (tag == 0U) {
            /* Drop reserved tag 0. */
        } else if (tag == 1U) {
            ef_handle_adb(p, len);
        } else if (tag == 2U) {
            ef_handle_vdb(p, len);
        } else if (tag == 3U) {
            if (len >= 3U)
                ef_handle_vsdb(p, len);
        } else if (tag == 4U) {
            /* Accept only valid 3-byte Speaker Allocation DB; never expand len < 3. */
            if (len == 3U && (ef_flags & EF_F_SPK) == 0U && ef_out_pos <= 123U) {
#if MS_IS_S_SERIES && MS_UAC_6CH
                ef_emit_u8(0x83U);
                ef_emit_u8((edid_blk1[p + 1U] & 0x0FU) | 0x01U);
                ef_emit_u8(0x00U);
                ef_emit_u8(0x00U);
#else
                ef_emit_code(ef_def_spk, 4U);
#endif
                ef_flags |= EF_F_SPK;
            }
        } else if (tag == 7U) {
            if (len >= 1U)
                ef_handle_ext(p, len);
        } else {
            if (len >= 1U)
                ef_copy_raw_block(p, step);
        }
        p = (uint8_t)(p + step);
    }

    ef_filter_block0();
    ef_append_required();
    ef_copy_dtds_and_finish();
    return 1U;
}

static void edid_write_half(uint16_t off, const __xdata uint8_t *src) MS_SAMEBANK
{
    xcopy(&XBYTE[REG_EDID_RAM + off], src, 128U);
    xcopy(&XBYTE[XRAM_EDID_SHADOW + off], src, 128U);
}

static void edid_write_ram_256(void) MS_SAMEBANK
{
    XBYTE[REG_EDID_GATE] |= EDID_GATE_OPEN;
    edid_write_half(0U, edid_blk0);
    edid_write_half(128U, edid_blk1);
    XBYTE[REG_EDID_GATE] &= (uint8_t)~EDID_GATE_OPEN;
}

static uint8_t ddc_read_valid_blk1(uint8_t blk) MS_SAMEBANK
{
    if (ddc_read_block(blk, edid_blk1) == 0U)
        return 0U;
    return edid_checksum_valid(edid_blk1);
}

static uint8_t edid_read_and_filter_once(void) MS_SAMEBANK
{
    uint8_t ext;
    uint8_t has_cta = 0U;

    if (ddc_read_block(0U, edid_blk0) == 0U)
        return 0U;
    if (edid_header_valid() == 0U || edid_checksum_valid(edid_blk0) == 0U)
        return 0U;

    ext = edid_blk0[126];
    if (ext >= 1U) {
        if (ddc_read_valid_blk1(1U) == 0U)
            return 0U;

        if (edid_blk1[0] == 0xF0U && ext >= 2U) {
            /* Block 1 is E-DDC Block Map: fetch Block 2 (seg 1, off 0x00). */
            if (ddc_read_valid_blk1(2U) == 0U)
                return 0U;
            if ((edid_blk1[0] != 0x02U || edid_blk1[1] != 0x03U) && ext >= 3U) {
                if (ddc_read_valid_blk1(3U) == 0U)
                    return 0U;
            }
        }
        if (edid_blk1[0] == 0x02U && edid_blk1[1] == 0x03U)
            has_cta = 1U;
    }

    return edid_filter_256(has_cta);
}

void edid_filter_init(void)
{
    edid_fsm_state = EDID_ST_FALLBACK;
    edid_next_state = EDID_ST_FALLBACK;
    hpd_deb_cnt = 0U;
    hpd_hold_cnt = 0U;
    ddc_cooldown = 0U;
}

void edid_filter_on_mode_change(void)
{
    if (cfg_live.edid_mode != 0U) {
        hpd_deb_cnt = 0U;
        if (edid_fsm_state != EDID_ST_FALLBACK
            && !(edid_fsm_state == EDID_ST_HPD_HOLD && edid_next_state == EDID_ST_FALLBACK)) {
            ef_reset_sink_caps();
            ef_start_hpd_hold(EDID_ST_FALLBACK);
        }
    } else {
        ddc_cooldown = 0U;
        hpd_deb_cnt = 0U;
    }
}

void edid_filter_on_runtime_cmd(uint8_t action, uint8_t hold_ticks)
{
    hpd_deb_cnt = 0U;
    if (action == 0U) {
        ef_reset_sink_caps();
        ddc_cooldown = 0U;
        edid_next_state = EDID_ST_FALLBACK;
    } else if (action == 1U) {
        edid_next_state = EDID_ST_FALLBACK;
    } else if (edid_fsm_state != EDID_ST_HPD_HOLD) {
        edid_next_state = (edid_fsm_state == EDID_ST_SINK_ACTIVE)
                        ? EDID_ST_SINK_ACTIVE
                        : EDID_ST_FALLBACK;
    }
    hpd_hold_cnt = hold_ticks;
    edid_fsm_state = EDID_ST_HPD_HOLD;
}

void edid_task(void)
{
    uint8_t sink_hpd = (XBYTE[REG_TX_STATUS] & 0x01U) ? 1U : 0U;
    uint8_t src_det;
    uint8_t ok;

    switch (edid_fsm_state) {
    case EDID_ST_FALLBACK:
        edid_poll_hpd();
        if (cfg_live.edid_mode != 0U || edid_runtime_override != 0U) {
            hpd_deb_cnt = 0U;
            if (sink_hpd != 0U) {
                if (rx_state == RX_ST_LOCKED && tx_active == 0U)
                    hdmi_tx_apply();
            } else if (tx_active != 0U) {
                hdmi_tx_stop();
            }
            return;
        }
        if (ddc_cooldown > 0U) {
            ddc_cooldown--;
            hpd_deb_cnt = 0U;
            return;
        }
        if (sink_hpd != 0U) {
            hpd_deb_cnt++;
            if (hpd_deb_cnt >= EDID_PLUG_DEB_TICKS) {
                hpd_deb_cnt = 0U;
                edid_fsm_state = EDID_ST_READ_SINK;
            }
        } else {
            hpd_deb_cnt = 0U;
        }
        break;

    case EDID_ST_READ_SINK:
        ok = (edid_read_and_filter_once() != 0U || edid_read_and_filter_once() != 0U) ? 1U : 0U;
        if (ok != 0U) {
            hdmi_rx_hpd_set(0U);
            edid_write_ram_256();
            hpd_hold_cnt = EDID_HPD_HOLD_TICKS;
            edid_next_state = EDID_ST_SINK_ACTIVE;
            edid_fsm_state = EDID_ST_HPD_HOLD;
        } else {
            ef_reset_sink_caps();
            ddc_cooldown = EDID_ERR_COOLDOWN_TICKS;
            hpd_deb_cnt = 0U;
            edid_fsm_state = EDID_ST_FALLBACK;
        }
        break;

    case EDID_ST_HPD_HOLD:
        if (hpd_hold_cnt > 0U) {
            hpd_hold_cnt--;
            if (hpd_hold_cnt > 0U)
                return;
        }
        src_det = (XBYTE[REG_SRC_DETECT] & 0x01U) ? 1U : 0U;
        edid_sync_src_det(src_det);
        if (src_det != 0U)
            hdmi_rx_hpd_set(1U);
        edid_fsm_state = edid_next_state;
        hpd_deb_cnt = 0U;
        if (edid_fsm_state == EDID_ST_SINK_ACTIVE && rx_state == RX_ST_LOCKED)
            hdmi_tx_apply();
        break;

    case EDID_ST_SINK_ACTIVE:
        edid_poll_hpd();
        if (sink_hpd == 0U) {
            hpd_deb_cnt++;
            if (hpd_deb_cnt >= EDID_UNPLUG_DEB_TICKS) {
                hpd_deb_cnt = 0U;
                hdmi_tx_stop();
                ef_reset_sink_caps();
                ef_start_hpd_hold(EDID_ST_FALLBACK);
            }
        } else {
            hpd_deb_cnt = 0U;
            if (rx_state == RX_ST_LOCKED && tx_active == 0U)
                hdmi_tx_apply();
        }
        break;

    default:
        edid_fsm_state = EDID_ST_FALLBACK;
        break;
    }
}

#endif /* MS_HAS_HDMI_TX */
