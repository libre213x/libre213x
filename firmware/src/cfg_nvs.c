/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "board.h"
#include "reg_ops.h"
#include "cfg.h"
#include "spi.h"
#include "uvc.h"
#include "audio.h"

#define NVS_MAGIC_0             'N'
#define NVS_MAGIC_1             'V'
#define NVS_REC_VER             1U
#define NVS_F_POLICY            0x01U
#define NVS_F_MIXER             0x02U
#define NVS_F_LOW_LATENCY       0x04U   /* sub-flag when NVS_F_POLICY bit 0 is set */
#define NVS_F_TX_CTRL           0x04U   /* standalone companion record (bit 0 == 0) */
#if MS_IS_S_SERIES
#define NVS_RGB_LIMIT_SHIFT     3U
#define NVS_RGB_LIMIT_MASK      0x18U
#define NVS_FLAGS_ALLOW         (NVS_F_MIXER | NVS_F_LOW_LATENCY | NVS_RGB_LIMIT_MASK)
#else
#define NVS_FLAGS_ALLOW         (NVS_F_MIXER | NVS_F_LOW_LATENCY)
#endif

#define NVS_SLOT_SIZE           32U
#define NVS_SLOTS_PER_SEC       128U
#define NVS_CRC_LEN             30U
#if !MS_IS_S_SERIES
#if MS_AUDIO_MIXER_CAPABLE
#error "V2 NVS byte 21 (rgb_limit) conflicts with mixer_state"
#endif
#define NVS_POLICY_COUNT        14U
#else
#define NVS_POLICY_COUNT        13U
#endif
#define NVS_CODEC_WAIT_TICKS    100U

#define NVS_SEC_AHI             0x01U
#if MS_IS_S_SERIES
#define NVS_SEC0_PAGE           0xD0U
#define NVS_SEC0_ADDR           0x0001D000UL
#define NVS_SEC1_ADDR           0x0001E000UL
#define NVS_MIN_FLASH_HI        4U
#else
#define NVS_SEC0_PAGE           0x00U
#define NVS_SEC0_ADDR           0x00010000UL
#define NVS_SEC1_ADDR           0x00011000UL
#define NVS_MIN_FLASH_HI        2U
#endif

#if MS_AUDIO_MIXER_CAPABLE
static const __code uint8_t nvs_mixer_max[MIXER_STATE_LEN] = {
    3U,   /* 0x15: capture_src */
    3U,   /* 0x16: monitor_src */
    255U, /* 0x17: balance */
    63U,  /* 0x18: mic_gain */
    1U,   /* 0x19: mic_mute */
    255U, /* 0x1A: adc_vol */
    255U, /* 0x1B: hp_vol */
    1U,   /* 0x1C: hp_mute */
    1U,   /* 0x1D: monitor_user_set */
};
#endif

volatile __xdata uint8_t nvs_state;
volatile __xdata uint8_t nvs_pending_op;
__xdata uint8_t nvs_last_err;
__xdata uint8_t nvs_flash_ok;
__xdata uint8_t nvs_active_sec;
__xdata uint8_t nvs_active_slot;
__xdata uint8_t nvs_mixer_saved;
__xdata uint8_t nvs_tx_saved;
__xdata uint8_t nvs_cur_seq[4];

static __xdata uint8_t nvs_next_slot[2];
static __xdata uint8_t nvs_buf[NVS_SLOT_SIZE];
static __xdata uint8_t nvs_tmp_buf[NVS_SLOT_SIZE];
static __xdata uint8_t nvs_pol_seq[4];
static __xdata uint8_t nvs_pol_found;
#if MS_TX_CTRL_CAPABLE
static __xdata uint8_t nvs_tx_seq[4];
static __xdata uint8_t nvs_tx_buf[TX_CTRL_NVS_LEN];
#endif
#if MS_HAS_EXT_CODEC
static __xdata uint8_t nvs_wait_waiting;
static __xdata uint16_t nvs_wait_start_tick;
#endif

/* Strict 4 KiB sector erase (0x20 only, no 32K/64K fallback, no 0x55 witness byte). */
uint8_t spi_erase_4k_only(uint32_t addr)
{
    uint8_t pg = 16U;
    uint8_t b = 0U;

    spi_set_addr24((uint8_t)(addr >> 16), (uint16_t)addr & 0xF000U);
    spi_erase_cmd_wait(0x20U);
    spi_cmd_addr(0x03U);
    do {
        do {
            if (spi_xfer_byte(0xFFU) != 0xFFU) {
                P2_2 = 1;
                return 1U;
            }
        } while (--b != 0U);
    } while (--pg != 0U);
    P2_2 = 1;
    return 0U;
}

static uint8_t nvs_erase_sec(uint8_t sec) MS_SAMEBANK
{
    if (spi_erase_4k_only(sec ? NVS_SEC1_ADDR : NVS_SEC0_ADDR) != 0U) {
        nvs_next_slot[sec] = NVS_SLOTS_PER_SEC;
        return 1U;
    }
    nvs_next_slot[sec] = 0U;
    return 0U;
}

static uint8_t nvs_guard_ok(void) MS_SAMEBANK
{
    if (recovery_mode)
        return NVS_ERR_RECOVERY;
#if MS_HAS_EXT_CODEC
    if (codec_i2c_busy != 0U)
        return NVS_ERR_CODEC_BUSY;
#endif
    if ((uint16_t)(spi_flash_size_bytes() >> 16) < NVS_MIN_FLASH_HI) {
        nvs_flash_ok = 0U;
        return NVS_ERR_FLASH_SIZE;
    }
    nvs_flash_ok = 1U;
    return NVS_ERR_OK;
}

/* Shared bitwise CRC-16/CCITT-FALSE step (poly 0x1021, init 0xFFFF). */
static uint16_t crc16_step(uint16_t crc, uint8_t b) MS_SAMEBANK
{
    uint8_t bit = 8U;

    crc ^= ((uint16_t)b << 8);
    do {
        if ((crc & 0x8000U) != 0U)
            crc = (uint16_t)((crc << 1) ^ 0x1021U);
        else
            crc = (uint16_t)(crc << 1);
    } while (--bit != 0U);
    return crc;
}

void cfg_init(void)
{
    uint16_t stored_crc;
    uint16_t calc_crc;
    uint8_t i;

    cfg_dirty = 0U;
    cfg_dirty2 = 0U;
    cfg_pu_dirty = 0U;
    edid_cmd_req = 0U;
    edid_cmd_hold = 0U;
    cfg_boot_valid = 0U;
    nvs_state = NVS_STATE_IDLE;
    nvs_pending_op = 0U;
    nvs_last_err = NVS_ERR_OK;
#if MS_AUDIO_MIXER_CAPABLE
    cfg_mixer_load_defaults();
    mixer_dirty = 0U;
#endif
#if MS_TX_CTRL_CAPABLE
    cfg_tx_ctrl_load_defaults();
    tx_ctrl_dirty = 0U;
    tx_rt_flags = 0U;
#endif
    capture_freeze_en = 0U;
    capture_freeze_dirty = 0U;

    if (!recovery_mode) {
        const volatile __code uint8_t *p = (const volatile __code uint8_t *)&ms_cfg_default;
        if (p[0] == MS_CFG_MAGIC_0 && p[1] == MS_CFG_MAGIC_1
            && p[2] == MS_CFG_MAGIC_2 && p[3] == MS_CFG_MAGIC_3
            && p[4] == MS_CFG_SCHEMA_VER && p[5] == MS_CFG_BLOB_LEN
            && p[11] == MS_CFG_POLICY_OFS) {
            stored_crc = (uint16_t)p[46] | ((uint16_t)p[47] << 8);
            calc_crc = 0xFFFFU;
            for (i = 0U; i < 46U; i++)
                calc_crc = crc16_step(calc_crc, p[i]);
            if (stored_crc == calc_crc)
                cfg_boot_valid = 1U;
        }
    }
    cfg_reload_defaults();
    if (recovery_mode)
        cfg_source = MS_CFG_SRC_RECOVERY;
}

static uint16_t nvs_crc16(void) MS_SAMEBANK
{
    uint16_t crc = 0xFFFFU;
    uint8_t i;

    for (i = 0U; i < NVS_CRC_LEN; i++)
        crc = crc16_step(crc, nvs_buf[i]);
    return crc;
}

#if MS_TX_CTRL_CAPABLE
static const __code uint8_t nvs_tx_max[TX_CTRL_NVS_LEN] = {
    7U, 255U, 255U, 255U, 0x3FU, 3U, 255U, 3U, TX_CAP_PAT_MAX
};
#endif

static uint8_t nvs_seq_gt(const __xdata uint8_t *ref) MS_SAMEBANK
{
    uint8_t i = 3U;

    for (;;) {
        if (nvs_buf[4U + i] != ref[i])
            return (nvs_buf[4U + i] > ref[i]) ? 1U : 0U;
        if (i == 0U)
            return 0U;
        i--;
    }
}

static uint8_t nvs_seq_crc_ok(const __xdata uint8_t *ref) MS_SAMEBANK
{
    return (nvs_seq_gt(ref) != 0U && get_le16_x(&nvs_buf[30]) == nvs_crc16()) ? 1U : 0U;
}

static uint8_t nvs_check_max(uint8_t ofs, const __code uint8_t *mx, uint8_t n) MS_SAMEBANK
{
    while (n-- != 0U) {
        if (nvs_buf[ofs++] > *mx++)
            return 0U;
    }
    return 1U;
}

static uint8_t nvs_record_kind(void) MS_SAMEBANK
{
    uint8_t flags;

    if (nvs_buf[0] != NVS_MAGIC_0 || nvs_buf[1] != NVS_MAGIC_1 || nvs_buf[2] != NVS_REC_VER)
        return 0U;
    if ((uint8_t)(nvs_buf[4] & nvs_buf[5] & nvs_buf[6] & nvs_buf[7]) == 0xFFU)
        return 0U;

    flags = nvs_buf[3];
#if MS_TX_CTRL_CAPABLE
    if (flags == NVS_F_TX_CTRL) {
        if (nvs_seq_crc_ok(nvs_tx_seq) == 0U
            || nvs_check_max(8U, nvs_tx_max, TX_CTRL_NVS_LEN) == 0U
            || (uint8_t)((nvs_buf[12] >> TX_MODE_VSIF_SHIFT) & 0x03U) > 2U)
            return 0U;
        return 2U;
    }
#endif

    if ((uint8_t)(flags & (uint8_t)~NVS_FLAGS_ALLOW) != NVS_F_POLICY)
        return 0U;
#if MS_IS_S_SERIES
    if ((uint8_t)((flags & NVS_RGB_LIMIT_MASK) >> NVS_RGB_LIMIT_SHIFT) > 2U)
        return 0U;
#endif

    if (nvs_seq_crc_ok(nvs_pol_seq) == 0U
        || nvs_check_max(8U, cfg_policy_max, NVS_POLICY_COUNT) == 0U)
        return 0U;

#if MS_AUDIO_MIXER_CAPABLE
    if ((flags & NVS_F_MIXER) != 0U
        && nvs_check_max(21U, nvs_mixer_max, MIXER_STATE_LEN) == 0U)
        return 0U;
#endif

    return 1U;
}

static void nvs_apply_best_record(void) MS_SAMEBANK
{
    __bit saved_ea = EA;

    EA = 0;

    if (nvs_pol_found != 0U) {
        xcopy((volatile __xdata uint8_t *)&cfg_live, &nvs_tmp_buf[8], 11U);
        cfg_live.aspect_mode = nvs_tmp_buf[19];
        cfg_live.deinterlace = nvs_tmp_buf[20];
#if !MS_IS_S_SERIES
        cfg_live.rgb_limit = nvs_tmp_buf[21];
#else
        cfg_live.rgb_limit = (uint8_t)((nvs_tmp_buf[3] & NVS_RGB_LIMIT_MASK) >> NVS_RGB_LIMIT_SHIFT);
#endif
        cfg_live.low_latency = ((nvs_tmp_buf[3] & NVS_F_LOW_LATENCY) != 0U) ? 1U : 0U;
#if !MS_SPDIF_CAPABLE
        cfg_live.spdif_out_mode = 0U;
#endif
#if !MS_ASPECT_CAPABLE
        cfg_live.aspect_mode = 0U;
#endif

        pu_sharpness_def = cfg_live.sharpness;
#if MS_ASPECT_CAPABLE
        pu_aspect_def = cfg_live.aspect_mode;
#endif

        cfg_source = MS_CFG_SRC_FLASH_NVS;
        cfg_pu_dirty = 0x0FU;
        cfg_dirty = 0xFFU;
        cfg_dirty2 = CFG_DIRTY2_ASPECT | CFG_DIRTY2_DEINT | CFG_DIRTY2_RGB_LIMIT
                   | CFG_DIRTY2_LOW_LATENCY;

#if MS_AUDIO_MIXER_CAPABLE
        if ((nvs_tmp_buf[3] & NVS_F_MIXER) != 0U) {
            xcopy((volatile __xdata uint8_t *)&mixer_state, &nvs_tmp_buf[21], MIXER_STATE_LEN);
#if !MS_UAC_OUT_CAPABLE
            if (mixer_state.monitor_src >= MIXER_MON_USB_OUT)
                mixer_state.monitor_src = MIXER_MON_HDMI;
#endif
            mixer_dirty = (MIXER_DIRTY_ROUTE | MIXER_DIRTY_MIC | MIXER_DIRTY_HP);
            nvs_mixer_saved = 1U;
        }
#endif
    }

#if MS_TX_CTRL_CAPABLE
    if (nvs_tx_saved != 0U) {
        xcopy((volatile __xdata uint8_t *)&tx_ctrl, nvs_tx_buf, TX_CTRL_NVS_LEN);
#if !MS_TX_AUD_SRC_CAPABLE
        tx_ctrl.aud_src = 0U;
#endif
#if !MS_IS_S_SERIES
        if ((uint8_t)((tx_ctrl.mode_flags >> TX_MODE_VSIF_SHIFT) & 0x03U) == TX_VSIF_PASSTHROUGH)
            tx_ctrl.mode_flags &= (uint8_t)~TX_MODE_VSIF_MASK;
#endif
        /* Transient blank/avmute MUST always boot cleared (0). */
        tx_ctrl.tx_blank_en = 0U;
        tx_ctrl.cap_blank_en = 0U;
        tx_ctrl.avmute_en = 0U;
        tx_ctrl_dirty |= (TX_DIRTY_MODE | TX_DIRTY_DRM | TX_DIRTY_AUD_VOL | TX_DIRTY_AUD_SRC);
    }
#endif

    EA = saved_ea;
}

static void nvs_copy_seq(__xdata uint8_t *dst) MS_SAMEBANK
{
    xcopy(dst, &nvs_buf[4], 4U);
}

static void nvs_scan_sector(uint8_t sec) MS_SAMEBANK
{
    uint8_t slot;
    uint8_t i;
    uint8_t kind;
    uint8_t next = 0U;

    spi_set_addr24(NVS_SEC_AHI, (uint16_t)(NVS_SEC0_PAGE + (sec ? 0x10U : 0U)) << 8);
    for (slot = 0U; slot < NVS_SLOTS_PER_SEC; slot++) {
        spi_read_cur(NVS_SLOT_SIZE, nvs_buf);
        for (i = 0U; i < NVS_SLOT_SIZE; i++) {
            if (nvs_buf[i] != 0xFFU) {
                next = (uint8_t)(slot + 1U);
                break;
            }
        }

        kind = nvs_record_kind();
        if (kind == 1U) {
            nvs_pol_found = 1U;
            nvs_copy_seq(nvs_pol_seq);
            xcopy(nvs_tmp_buf, nvs_buf, NVS_SLOT_SIZE);
        }
#if MS_TX_CTRL_CAPABLE
        else if (kind == 2U) {
            nvs_tx_saved = 1U;
            nvs_copy_seq(nvs_tx_seq);
            xcopy(nvs_tx_buf, &nvs_buf[8], TX_CTRL_NVS_LEN);
        }
#endif
        if (kind != 0U && nvs_seq_gt(nvs_cur_seq) != 0U) {
            nvs_active_sec = sec;
            nvs_active_slot = slot;
            nvs_copy_seq(nvs_cur_seq);
        }
        spi_alo += NVS_SLOT_SIZE;
    }
    nvs_next_slot[sec] = next;
}

static void nvs_clear_meta(void) MS_SAMEBANK
{
    nvs_active_sec = 0xFFU;
    nvs_active_slot = 0xFFU;
    xzero(nvs_cur_seq, 4U);
    xzero(nvs_pol_seq, 4U);
    nvs_pol_found = 0U;
    nvs_mixer_saved = 0U;
    nvs_tx_saved = 0U;
#if MS_TX_CTRL_CAPABLE
    xzero(nvs_tx_seq, 4U);
#endif
}

void nvs_boot_load(void)
{
    nvs_state = NVS_STATE_IDLE;
    nvs_pending_op = 0U;
    nvs_last_err = NVS_ERR_OK;
    nvs_flash_ok = 0U;
    nvs_clear_meta();
    nvs_next_slot[0] = 0U;
    nvs_next_slot[1] = 0U;
#if MS_HAS_EXT_CODEC
    nvs_wait_waiting = 0U;
#endif

    if (nvs_guard_ok() != NVS_ERR_OK)
        return;

    nvs_scan_sector(0U);
    nvs_scan_sector(1U);

    if (nvs_active_sec <= 1U)
        nvs_apply_best_record();
}

static void nvs_begin_buf(void) MS_SAMEBANK
{
    uint8_t i;

    nvs_buf[0] = NVS_MAGIC_0;
    nvs_buf[1] = NVS_MAGIC_1;
    nvs_buf[2] = NVS_REC_VER;
    xcopy(&nvs_buf[4], nvs_cur_seq, 4U);
    for (i = 4U; i < 8U; i++) {
        if (++nvs_buf[i] != 0U)
            break;
    }
}

static void nvs_finish_crc(void) MS_SAMEBANK
{
    uint16_t crc = nvs_crc16();

    nvs_buf[30] = (uint8_t)crc;
    nvs_buf[31] = (uint8_t)(crc >> 8);
}

static void nvs_encode_record(void) MS_SAMEBANK
{
    nvs_begin_buf();

    EA = 0;
    {
        uint8_t flags = NVS_F_POLICY;
        if (cfg_live.low_latency != 0U)
            flags |= NVS_F_LOW_LATENCY;
#if MS_IS_S_SERIES
        flags |= (uint8_t)(cfg_live.rgb_limit << NVS_RGB_LIMIT_SHIFT);
#endif
#if MS_AUDIO_MIXER_CAPABLE
        flags |= NVS_F_MIXER;
#endif
        nvs_buf[3] = flags;
    }
    xcopy(&nvs_buf[8], (const __xdata uint8_t *)&cfg_live, 11U);
    nvs_buf[19] = cfg_live.aspect_mode;
    nvs_buf[20] = cfg_live.deinterlace;
#if MS_AUDIO_MIXER_CAPABLE
    xcopy(&nvs_buf[21], (const __xdata uint8_t *)&mixer_state, MIXER_STATE_LEN);
#elif !MS_IS_S_SERIES
    nvs_buf[21] = cfg_live.rgb_limit;
    xzero(&nvs_buf[22], 8U);
#else
    xzero(&nvs_buf[21], 9U);
#endif
    EA = 1;

    nvs_finish_crc();
}

#if MS_TX_CTRL_CAPABLE
static uint8_t nvs_tx_needs_slot(void) MS_SAMEBANK
{
    const __xdata uint8_t *p = (const __xdata uint8_t *)&tx_ctrl;
    uint8_t i;

    if (nvs_tx_saved != 0U)
        return 1U;
    for (i = 0U; i < TX_CTRL_NVS_LEN; i++) {
        if (p[i] != tx_ctrl_def[i])
            return 1U;
    }
    return 0U;
}

static void nvs_encode_tx_record(void) MS_SAMEBANK
{
    nvs_begin_buf();
    nvs_buf[3] = NVS_F_TX_CTRL;
    EA = 0;
    xcopy(&nvs_buf[8], (const __xdata uint8_t *)&tx_ctrl, TX_CTRL_NVS_LEN);
    EA = 1;
    xzero(&nvs_buf[8U + TX_CTRL_NVS_LEN], (uint8_t)(NVS_CRC_LEN - 8U - TX_CTRL_NVS_LEN));
    nvs_finish_crc();
}
#endif

static uint8_t nvs_write_verify_slot(uint8_t sec, uint8_t slot) MS_SAMEBANK
{
    uint8_t i;

    spi_ahi = NVS_SEC_AHI;
    spi_alo = ((uint16_t)(NVS_SEC0_PAGE + (sec ? 0x10U : 0U) + (slot >> 3)) << 8)
              | (uint8_t)(slot << 5);
    spi_write_cur(NVS_SLOT_SIZE, nvs_buf);
    spi_alo -= NVS_SLOT_SIZE;
    spi_read_cur(NVS_SLOT_SIZE, nvs_tmp_buf);

    for (i = 0U; i < NVS_SLOT_SIZE; i++) {
        if (nvs_tmp_buf[i] != nvs_buf[i])
            return 1U;
    }
    return 0U;
}

static uint8_t nvs_commit_slot(uint8_t sec, uint8_t slot) MS_SAMEBANK
{
    nvs_next_slot[sec] = (uint8_t)(slot + 1U);
    if (nvs_write_verify_slot(sec, slot) != 0U)
        return 1U;
    nvs_active_sec = sec;
    nvs_active_slot = slot;
    nvs_copy_seq(nvs_cur_seq);
    return 0U;
}

static uint8_t nvs_do_save(void) MS_SAMEBANK
{
    uint8_t cur_sec = nvs_active_sec;
    uint8_t target_sec = 0U;
    uint8_t target_slot = 0U;
    uint8_t old_sec = 0xFFU;
    uint8_t need_tx = 0U;

#if MS_TX_CTRL_CAPABLE
    need_tx = nvs_tx_needs_slot();
#endif

    if ((uint8_t)(nvs_cur_seq[1] & nvs_cur_seq[2] & nvs_cur_seq[3]) == 0xFFU
        && nvs_cur_seq[0] >= 0xFDU)
        goto err_fail;

    nvs_encode_record();

    if (cur_sec <= 1U) {
        if ((uint8_t)(nvs_next_slot[cur_sec] + (need_tx ? 2U : 1U)) <= NVS_SLOTS_PER_SEC) {
            target_sec = cur_sec;
            target_slot = nvs_next_slot[cur_sec];
            goto write_slot;
        }
        old_sec = cur_sec;
        target_sec = cur_sec ^ 1U;
    }

    /* Step A: ensure target sector is clean while old_sec (if any) remains valid. */
    if (nvs_next_slot[target_sec] != 0U && nvs_erase_sec(target_sec) != 0U)
        goto err_fail;

write_slot:
    /* Step B: advance next_slot before read-back verify so dirty slots are never reused. */
    if (nvs_commit_slot(target_sec, target_slot) != 0U)
        goto err_fail;
#if MS_AUDIO_MIXER_CAPABLE
    nvs_mixer_saved = 1U;
#endif
    cfg_source = MS_CFG_SRC_FLASH_NVS;

#if MS_TX_CTRL_CAPABLE
    if (need_tx != 0U) {
        nvs_encode_tx_record();
        if (nvs_commit_slot(target_sec, (uint8_t)(target_slot + 1U)) != 0U)
            goto err_fail;
        nvs_tx_saved = 1U;
    }
#endif

    /* Step C: erase previous sector only after alternate sector slots are verified on flash. */
    if (old_sec <= 1U && nvs_erase_sec(old_sec) != 0U)
        goto err_fail;

    return NVS_ERR_OK;
err_fail:
    return NVS_ERR_SPI_FAIL;
}

static uint8_t nvs_do_reset(void) MS_SAMEBANK
{
    uint8_t first = (nvs_active_sec == 0U) ? 1U : 0U;

    /* Erase inactive sector first so failure preserves active metadata and data. */
    if (nvs_erase_sec(first) != 0U || nvs_erase_sec(first ^ 1U) != 0U)
        return NVS_ERR_SPI_FAIL;

    nvs_clear_meta();

    EA = 0;
    cfg_reset_ram_live();
#if MS_AUDIO_MIXER_CAPABLE
    cfg_mixer_load_defaults();
    mixer_dirty = (MIXER_DIRTY_ROUTE | MIXER_DIRTY_MIC | MIXER_DIRTY_HP);
#endif
#if MS_TX_CTRL_CAPABLE
    cfg_tx_ctrl_load_defaults();
    tx_ctrl_dirty = 0x3FU;
#endif
    EA = 1;

    return NVS_ERR_OK;
}

void nvs_poll(uint16_t now_tick)
{
    uint8_t op;
    uint8_t err;

    op = nvs_pending_op;
    if (op == 0U)
        return;

#if MS_HAS_EXT_CODEC
    if (codec_i2c_busy != 0U) {
        if (nvs_wait_waiting == 0U) {
            nvs_wait_waiting = 1U;
            nvs_wait_start_tick = now_tick;
            return;
        }
        if ((uint16_t)(now_tick - nvs_wait_start_tick) < NVS_CODEC_WAIT_TICKS)
            return;
        err = NVS_ERR_CODEC_BUSY;
        nvs_wait_waiting = 0U;
        goto finish;
    }
    nvs_wait_waiting = 0U;
#else
    (void)now_tick;
#endif

    nvs_state = NVS_STATE_BUSY;
    spi_ensure_ready();
    err = nvs_guard_ok();
    if (err == NVS_ERR_OK) {
        if (op == NVS_ACT_SAVE)
            err = nvs_do_save();
        else if (op == NVS_ACT_RESET)
            err = nvs_do_reset();
        else
            err = NVS_ERR_BAD_ARG;
    }

#if MS_HAS_EXT_CODEC
finish:
#endif
    EA = 0;
    nvs_last_err = err;
    nvs_state = NVS_STATE_IDLE;
    nvs_pending_op = 0U;
    EA = 1;
}
