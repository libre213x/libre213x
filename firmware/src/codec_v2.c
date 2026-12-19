/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_audio.h"
#include "board.h"
#include "config.h"
#include "audio.h"
#include "audio_internal.h"

#if !MS_IS_S_SERIES && MS_HAS_EXT_CODEC

SBIT(P2_3, 0xA0, 3);
SBIT(P2_4, 0xA0, 4);
SBIT(P3_3, 0xB0, 3);
SBIT(P3_4, 0xB0, 4);

#define CJC8988_I2C_ADDR        0x34U
#define CJC8988_DAC_DEF         0xFEU   /* R10/R11: -0.5 dB + DACVU */
#define CJC8988_ANA_DEF         0xEEU   /* R2/R3/R40/R41: -11 dB + ZC=1 + VU */
#define CJC8988_PWR1_IDLE       0xC0U   /* R25: 2x50k VMID + VREF, AIN/ADC off */
#define CJC8988_PWR1_MIC_ON     0xFCU   /* R25: 2x50k VMID + VREF + AINL/R + ADCL/R on */
#define I2C_HALF_UNITS          6U
#define I2C_ACK_POLLS           4U
#define I2C_SCL_STRETCH_POLLS   8U
#define MIC_PLUG_DEBOUNCE       20U
#define CODEC_RETRY_POLLS       50U
#define CODEC_RETRY_MAX         4U
#define TBL_END                 0xFFU

/* Byte offsets into 0xFF-terminated sequences in codec_reg_tbl[]. */
#define OFS_RESET               0U
#define OFS_INIT                3U
#define OFS_UNMUTE              62U
#define OFS_MIC_ON              75U
#define OFS_MIC_OFF             86U
#define OFS_DAC_MUTE            97U
#define OFS_DAC_UNMUTE          100U

volatile __xdata uint8_t codec_i2c_busy;
__xdata uint8_t mic_plugged;
__xdata uint8_t codec_inited;
static __xdata uint8_t codec_cnt;
static __xdata uint8_t codec_retry_left;
static __xdata uint8_t codec_dac_muted;

/* CJC8988/WM8988 (I2C 0x34) register sequences: (reg << 1) | b8, data[7:0], 0xFF end. */
static const __code uint8_t codec_reg_tbl[103] = {
    /* [0..2] software reset */
    0x1EU, 0x00U, TBL_END,
    /* [3..61] post-R15 bring-up with inputs and outputs muted until VMID settles */
    0x01U, 0xA3U, /* R0:  LINVOL +9 dB, muted until mic active */
    0x03U, 0xA3U, /* R1:  RINVOL +9 dB, muted until mic active */
    0x04U, 0x80U, /* R2:  LOUT1V analog mute + ZC=1 */
    0x07U, 0x80U, /* R3:  ROUT1V analog mute + ZC=1 + VU */
    0x0AU, 0x00U, /* R5:  ADCDACCTL DAC unmute */
    0x0EU, 0x0AU, /* R7:  I2S 24-bit slave */
    0x10U, 0x00U, /* R8:  SRATE normal 256fs */
    0x14U, 0x00U, /* R10: LDAC mute until VMID settles */
    0x17U, 0x00U, /* R11: RDAC mute + VU until VMID settles */
    0x18U, 0x0FU, /* R12: BASS linear */
    0x1AU, 0x0FU, /* R13: TREBLE linear */
    0x20U, 0x00U, /* R16: 3D off */
    0x2BU, 0x00U, /* R21: LADC muted until mic active */
    0x2DU, 0x00U, /* R22: RADC muted until mic active */
    0x2EU, 0x01U, /* R23: ADD1 TOEN=1 */
    0x30U, 0x00U, /* R24: ADD2 ADCDAT driven */
    0x36U, 0x00U, /* R27: ADD3 default */
    0x3EU, 0x00U, /* R31: ADC stereo input */
    0x40U, 0x50U, /* R32: LINPUT2 +13 dB mic boost */
    0x42U, 0x50U, /* R33: RINPUT2 +13 dB mic boost */
    0x45U, 0x52U, /* R34: LOUTM1 DAC-only */
    0x46U, 0x50U, /* R35: LOUTM2 analog bypass off */
    0x48U, 0x52U, /* R36: ROUTM1 analog bypass off */
    0x4BU, 0x50U, /* R37: ROUTM2 DAC-only */
    0x50U, 0x80U, /* R40: LOUT2V analog mute + ZC=1 */
    0x53U, 0x80U, /* R41: ROUT2V analog mute + ZC=1 + VU */
    0x86U, 0x00U, /* R67: extended control */
    0x32U, 0xC0U, /* R25: PWR1 2x50k VMID + VREF, AIN/ADC off */
    0x35U, 0xF8U, /* R26: PWR2 DACL/R + LOUT1/ROUT1 + LOUT2/ROUT2 on */
    TBL_END,
    /* [62..74] DAC and headphone/speaker output unmute after VMID settle */
    0x14U, CJC8988_DAC_DEF,
    0x17U, CJC8988_DAC_DEF,
    0x04U, CJC8988_ANA_DEF,
    0x07U, CJC8988_ANA_DEF,
    0x50U, CJC8988_ANA_DEF,
    0x53U, CJC8988_ANA_DEF,
    TBL_END,
    /* [75..85] mic plugged: enable AIN/ADC and unmute PGA + ADC */
    0x32U, CJC8988_PWR1_MIC_ON,
    0x01U, 0x23U,
    0x03U, 0x23U,
    0x2BU, 0xC3U,
    0x2DU, 0xC3U,
    TBL_END,
    /* [86..96] mic unplugged: mute PGA + ADC and power down AIN/ADC */
    0x01U, 0xA3U,
    0x03U, 0xA3U,
    0x2BU, 0x00U,
    0x2DU, 0x00U,
    0x32U, CJC8988_PWR1_IDLE,
    TBL_END,
    /* [97..99] R5 DAC mute (non-PCM IEC 61937 guard) */
    0x0AU, 0x08U, TBL_END,
    /* [100..102] R5 DAC unmute */
    0x0AU, 0x00U, TBL_END,
};

static void i2c_half_delay(void) MS_SAMEBANK
{
    delay_units(I2C_HALF_UNITS);
}

static void i2c_sda_high(void) MS_SAMEBANK
{
    P3_3 = 1;
    P2_3 = 1;
    i2c_half_delay();
}

static void i2c_sda_low(void) MS_SAMEBANK
{
    P2_3 = 0;
    P3_3 = 0;
    i2c_half_delay();
}

static void i2c_scl_high(void) MS_SAMEBANK
{
    uint8_t polls;

    P3_4 = 1;
    P2_4 = 1;
    for (polls = 0U; polls < I2C_SCL_STRETCH_POLLS; polls++) {
        if (P2_4 != 0)
            break;
        delay_units(1U);
    }
    i2c_half_delay();
}

static void i2c_scl_low(void) MS_SAMEBANK
{
    P2_4 = 0;
    P3_4 = 0;
    i2c_half_delay();
}

static void i2c_start(void) MS_SAMEBANK
{
    i2c_sda_high();
    i2c_scl_high();
    i2c_sda_low();
    i2c_scl_low();
}

static void i2c_stop(void) MS_SAMEBANK
{
    i2c_sda_low();
    i2c_scl_high();
    i2c_sda_high();
}

static void i2c_bus_clear(void) MS_SAMEBANK
{
    uint8_t i;

    i2c_scl_high();
    i2c_sda_high();
    i2c_start();
    i2c_sda_high();
    for (i = 0U; i < 9U; i++) {
        i2c_scl_high();
        i2c_scl_low();
    }
    i2c_start();
    i2c_stop();
}

static uint8_t i2c_write_byte(uint8_t byte) MS_SAMEBANK
{
    uint8_t i;
    uint8_t polls;
    uint8_t ack = 0U;

    for (i = 0U; i < 8U; i++) {
        if ((byte & 0x80U) != 0U)
            i2c_sda_high();
        else
            i2c_sda_low();
        i2c_scl_high();
        i2c_scl_low();
        byte <<= 1;
    }
    i2c_sda_high();
    i2c_scl_high();
    for (polls = 0U; polls < I2C_ACK_POLLS; polls++) {
        if (P2_3 == 0) {
            ack = 1U;
            break;
        }
        delay_units(1U);
    }
    i2c_scl_low();
    return ack;
}

static uint8_t codec_apply_seq(uint8_t ofs) MS_SAMEBANK
{
    const __code uint8_t *p = &codec_reg_tbl[ofs];
    uint8_t ok = 0U;

    while (p[0] != TBL_END) {
        ok = 0U;
        i2c_start();
        if (i2c_write_byte(CJC8988_I2C_ADDR) && i2c_write_byte(p[0]) && i2c_write_byte(p[1]))
            ok = 1U;
        i2c_stop();
        p += 2;
    }
    return ok;
}

static uint8_t codec_i2c_acquire(void) MS_SAMEBANK
{
    uint8_t saved_mux;
    __bit saved_ea = EA;

    EA = 0;
    codec_i2c_busy = 1U;
    saved_mux = XBYTE[REG_PIN_MUX];
    XBYTE[REG_PIN_MUX] = saved_mux & (uint8_t)~0x90U;
    EA = saved_ea;

    i2c_sda_high();
    i2c_scl_high();
    return saved_mux;
}

static void codec_i2c_release(uint8_t saved_mux) MS_SAMEBANK
{
    __bit saved_ea = EA;

    EA = 0;
    XBYTE[REG_PIN_MUX] = saved_mux;
    codec_i2c_busy = 0U;
    EA = saved_ea;
}

static void codec_set_mic(uint8_t on) MS_SAMEBANK
{
    uint8_t saved_mux;

    if (on == 0U) {
        XBYTE[REG_AUD_MIX2] = 0x08U;
        XBYTE[REG_AUD_MIX2 + 1U] = 0xFFU;
    }

    saved_mux = codec_i2c_acquire();
    (void)codec_apply_seq((on != 0U) ? OFS_MIC_ON : OFS_MIC_OFF);
    codec_i2c_release(saved_mux);

    if (on != 0U)
        XBYTE[REG_AUD_MIX2] = 0x09U;
}

void audio_codec_hw_init(void) MS_SAMEBANK
{
    codec_i2c_busy = 0U;
    codec_cnt = 0U;
    mic_plugged = 0U;
    codec_inited = 0U;
    codec_retry_left = CODEC_RETRY_MAX;
    codec_dac_muted = 0U;
}

void audio_codec_init(void)
{
    uint8_t saved_mux;

    saved_mux = codec_i2c_acquire();

    i2c_bus_clear();
    if (codec_apply_seq(OFS_RESET) != 0U) {
        delay_units(250U);
        (void)codec_apply_seq(OFS_INIT);
        codec_inited = 1U;
        codec_retry_left = 0U;
        codec_cnt = 0U;
        codec_dac_muted = 0U;
        delay_units(50U);
        (void)codec_apply_seq(OFS_UNMUTE);

        XBYTE[REG_UNIT_OFF]     &= (uint8_t)~0x10U;
        XBYTE[REG_AUD_MIX3]      = 0x00U;
        XBYTE[REG_AUD_MIX_SRC]  &= (uint8_t)~0x01U;
        XBYTE[REG_AUD_MIX2]      = 0x08U;
        XBYTE[REG_AUD_MIX2 + 1U] = 0xFFU;
    }

    codec_i2c_release(saved_mux);
}

void audio_codec_poll(void)
{
    if (codec_inited == 0U) {
        if (codec_retry_left != 0U) {
            if (++codec_cnt >= CODEC_RETRY_POLLS) {
                codec_cnt = 0U;
                codec_retry_left--;
                audio_codec_init();
            }
        }
        return;
    }

    if (aud_non_pcm != codec_dac_muted) {
        uint8_t saved_mux;

        codec_dac_muted = aud_non_pcm;
        saved_mux = codec_i2c_acquire();
        (void)codec_apply_seq(codec_dac_muted ? OFS_DAC_MUTE : OFS_DAC_UNMUTE);
        codec_i2c_release(saved_mux);
    }

    if (P2_1 != 0) {
        if (mic_plugged == 0U) {
            if (++codec_cnt >= MIC_PLUG_DEBOUNCE) {
                mic_plugged = 1U;
                codec_set_mic(1U);
            }
        }
    } else {
        codec_cnt = 0U;
        if (mic_plugged != 0U) {
            mic_plugged = 0U;
            codec_set_mic(0U);
        }
    }
}

#endif /* !MS_IS_S_SERIES && MS_HAS_EXT_CODEC */
