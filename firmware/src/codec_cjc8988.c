/* SPDX-License-Identifier: GPL-2.0-only */
#include "ms213x.h"
#include "reg_sys.h"
#include "reg_audio.h"
#include "board.h"
#include "config.h"
#include "cfg.h"
#include "uvc.h"
#include "uac.h"
#include "audio.h"
#include "audio_internal.h"

SBIT(P0_6, 0x80, 6);
SBIT(P2_3, 0xA0, 3);
SBIT(P2_4, 0xA0, 4);
SBIT(P3_3, 0xB0, 3);
SBIT(P3_4, 0xB0, 4);

#define REG_AUD_MCLK_D2A1       0xD2A1U
#define CJC8988_I2C_ADDR        0x34U
#define CJC8988_ANA_MIN         0x30U   /* R2/R3: -73 dB LOUT1V/ROUT1V */
#define CJC8988_ANA_0DB         0x79U   /* R2/R3:   0 dB LOUT1V/ROUT1V (never boost > 0 dB) */
#define CJC8988_ANA_RANGE_DB    73U     /* 0x79 - 0x30 */
#define CJC8988_ANA_ZC          0x80U   /* R2/R3 bit 7: zero-cross enable */
#define CJC8988_ANA_STEP        0x04U   /* 4 dB/step smooth boot ramp */
#define CJC8988_PWR1_IDLE       0xC0U   /* R25: VMIDSEL=01 (2x50k), VREF=1, AIN/ADC off */
#define CJC8988_PWR1_MIC_ON     0xFCU   /* R25: VMIDSEL=01 (2x50k), VREF/AINL/R/ADCL/R on */
#define I2C_HALF_UNITS          6U
#define I2C_ACK_POLLS           4U
#define I2C_SCL_STRETCH_POLLS   8U
#define MIC_PLUG_DEBOUNCE       20U
#define CODEC_RETRY_POLLS       50U
#define CODEC_RETRY_MAX         4U

volatile __xdata uint8_t codec_i2c_busy;
__xdata uint8_t mic_plugged;
__xdata uint8_t codec_inited;
static __xdata uint8_t mic_low_cnt;
static __xdata uint8_t codec_retry_ticks;
static __xdata uint8_t codec_retry_left;

/* CJC8988 (I2C 0x34) reset + 29-pair MS2131S bring-up table (7-bit reg in byte0[7:1], data[8] in byte0[0]). */
static const __code uint8_t cjc8988_init_table[30][2] = {
    { 0x1EU, 0x00U }, /* R15: software reset */
    { 0x01U, 0xA3U }, /* R0:  LINVOL +9 dB, muted until mic active */
    { 0x03U, 0xA3U }, /* R1:  RINVOL +9 dB, muted until mic active */
    { 0x04U, 0x80U }, /* R2:  LOUT1V analog mute + ZC=1 before ramp */
    { 0x07U, 0x80U }, /* R3:  ROUT1V analog mute + ZC=1 + VU */
    { 0x0AU, 0x00U }, /* R5:  ADCDACCTL DAC unmute */
    { 0x0EU, 0x0AU }, /* R7:  I2S 24-bit slave */
    { 0x10U, 0x00U }, /* R8:  SRATE normal 256fs */
    { 0x14U, 0x00U }, /* R10: LDAC mute before volume ramp */
    { 0x17U, 0x00U }, /* R11: RDAC mute + VU before volume ramp */
    { 0x18U, 0x0FU }, /* R12: BASS linear */
    { 0x1AU, 0x0FU }, /* R13: TREBLE linear */
    { 0x20U, 0x00U }, /* R16: 3D off */
    { 0x2BU, 0x00U }, /* R21: LADC muted until mic active */
    { 0x2DU, 0x00U }, /* R22: RADC muted until mic active */
    { 0x2EU, 0x01U }, /* R23: ADD1 TOEN=1 (zero-cross timeout enable) */
    { 0x30U, 0x00U }, /* R24: ADD2 ADCDAT driven */
    { 0x36U, 0x00U }, /* R27: ADD3 default */
    { 0x3EU, 0x00U }, /* R31: ADC stereo input */
    { 0x40U, 0x50U }, /* R32: LINPUT2 +13 dB mic boost */
    { 0x42U, 0x50U }, /* R33: RINPUT2 +13 dB mic boost */
    { 0x45U, 0x52U }, /* R34: LOUTM1 DAC-only */
    { 0x46U, 0x50U }, /* R35: LOUTM2 analog bypass off */
    { 0x48U, 0x52U }, /* R36: ROUTM1 analog bypass off */
    { 0x4BU, 0x50U }, /* R37: ROUTM2 DAC-only */
    { 0x50U, 0x80U }, /* R40: LOUT2V analog mute + ZC=1 before ramp */
    { 0x53U, 0x80U }, /* R41: ROUT2V analog mute + ZC=1 + VU */
    { 0x86U, 0x00U }, /* R67: extended control */
    { 0x32U, 0xC0U }, /* R25: PWR1 VMIDSEL=01 (2x50k) + VREF, AIN/ADC off */
    { 0x35U, 0xF8U }  /* R26: PWR2 DACL/R + LOUT1/ROUT1 + LOUT2/ROUT2 on */
};

static void i2c_sda_high(void) MS_SAMEBANK
{
    P3_3 = 1;
    P2_3 = 1;
}

static void i2c_sda_low(void) MS_SAMEBANK
{
    P2_3 = 0;
    P3_3 = 0;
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
}

static void i2c_scl_low(void) MS_SAMEBANK
{
    P2_4 = 0;
    P3_4 = 0;
}

static void i2c_start(void) MS_SAMEBANK
{
    i2c_sda_high();
    delay_units(I2C_HALF_UNITS);
    i2c_scl_high();
    delay_units(I2C_HALF_UNITS);
    i2c_sda_low();
    delay_units(I2C_HALF_UNITS);
    i2c_scl_low();
    delay_units(I2C_HALF_UNITS);
}

static void i2c_stop(void) MS_SAMEBANK
{
    i2c_sda_low();
    delay_units(I2C_HALF_UNITS);
    i2c_scl_high();
    delay_units(I2C_HALF_UNITS);
    i2c_sda_high();
    delay_units(I2C_HALF_UNITS);
}

static void i2c_bus_clear(void) MS_SAMEBANK
{
    uint8_t i;

    i2c_scl_high();
    i2c_sda_high();
    delay_units(I2C_HALF_UNITS);
    i2c_start();
    i2c_sda_high();
    delay_units(I2C_HALF_UNITS);
    for (i = 0U; i < 9U; i++) {
        i2c_scl_high();
        delay_units(I2C_HALF_UNITS);
        i2c_scl_low();
        delay_units(I2C_HALF_UNITS);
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
        delay_units(I2C_HALF_UNITS);
        i2c_scl_high();
        delay_units(I2C_HALF_UNITS);
        i2c_scl_low();
        delay_units(I2C_HALF_UNITS);
        byte <<= 1;
    }
    i2c_sda_high();
    delay_units(I2C_HALF_UNITS);
    i2c_scl_high();
    delay_units(I2C_HALF_UNITS);
    for (polls = 0U; polls < I2C_ACK_POLLS; polls++) {
        if (P2_3 == 0) {
            ack = 1U;
            break;
        }
        delay_units(1U);
    }
    i2c_scl_low();
    delay_units(I2C_HALF_UNITS);
    return ack;
}

static uint8_t i2c_write_reg(uint8_t dev, uint8_t reg, uint8_t val) MS_SAMEBANK
{
    uint8_t ok = 0U;

    i2c_start();
    if (i2c_write_byte(dev) && i2c_write_byte(reg) && i2c_write_byte(val))
        ok = 1U;
    i2c_stop();
    return ok;
}

static uint8_t codec_i2c_acquire(void) MS_SAMEBANK
{
    uint8_t saved_mux;
    uint8_t saved_ea;

    /* Release SPI/ALT mux (PIN_MUX bits 4 and 7) for GPIO I2C on P2.3/P2.4.
     * Publish codec_i2c_busy atomically so usb_isr HID SPI ops never clobber PIN_MUX. */
    saved_ea = EA ? 1U : 0U;
    EA = 0;
    codec_i2c_busy = 1U;
    saved_mux = XBYTE[REG_PIN_MUX];
    XBYTE[REG_PIN_MUX] = saved_mux & (uint8_t)~0x90U;
    if (saved_ea != 0U)
        EA = 1;

    i2c_sda_high();
    i2c_scl_high();
    delay_units(I2C_HALF_UNITS);
    return saved_mux;
}

static void codec_i2c_release(uint8_t saved_mux) MS_SAMEBANK
{
    uint8_t saved_ea;

    saved_ea = EA ? 1U : 0U;
    EA = 0;
    XBYTE[REG_PIN_MUX] = saved_mux;
    codec_i2c_busy = 0U;
    if (saved_ea != 0U)
        EA = 1;
}

static void audio_mix2_apply_balance(uint8_t bal) MS_SAMEBANK
{
    if (bal == MIXER_DEF_BALANCE) {
        XBYTE[REG_AUD_MIX_D286] = 0x09U;
        XBYTE[REG_AUD_MIX_D287] = 0x00U;
    } else {
        XBYTE[REG_AUD_MIX_D286] = 0x08U;
        XBYTE[REG_AUD_MIX_D287] = bal;
    }
}

void audio_s_in_route(uint8_t sel) MS_SAMEBANK
{
    if (sel == 11U) {
        /* Route 11: I2SIN2 (MUX2=SD1) + I2SIN1 mic (MUX3=SD0) + HDMI -> MIX1=SUM, MIX2=SUM. */
        XBYTE[REG_AUD_MIX_D28D] = (XBYTE[REG_AUD_MIX_D28D] & (uint8_t)~0x78U) | 0x08U;
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x01U;
        XBYTE[REG_AUD_MIX_D284] = 0x09U;
        XBYTE[REG_AUD_MIX_D286] = 0x09U;
    } else {
        /* Route 6: I2SIN2 (MUX2=SD1) + HDMI -> MIX1=PASS_A, MIX2=SUM. */
        XBYTE[REG_AUD_MIX_D28D] = (XBYTE[REG_AUD_MIX_D28D] & (uint8_t)~0x18U) | 0x08U;
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x01U;
        XBYTE[REG_AUD_MIX_D284] = 0x08U;
        XBYTE[REG_AUD_MIX_D285] = 0x00U;
        XBYTE[REG_AUD_MIX_D286] = 0x09U;
    }
    XBYTE[REG_SYS_F00D] |= 0x20U;
}

#if MS_UAC_OUT
/* Pure USB OUT auto-monitor when no HDMI signal or mic is active: route directly
 * via MUX5=2 (USB OUT, bypassing MIX3) so idle capture/MIX3 cannot inject hiss or
 * quiet-tail crackle into playback. */
static uint8_t mixer_is_pure_usb_auto(void) MS_SAMEBANK
{
    return (mixer_state.monitor_user_set == 0U
            && alt_aud_out != 0U
            && signal_present == 0U
            && mic_plugged == 0U) ? 1U : 0U;
}
#endif

void audio_mixer_apply_route(void) MS_SAMEBANK
{
    uint8_t cap;
    uint8_t mon;
    uint8_t bal;
    uint8_t is_6ch;
    uint8_t want_pin_mux6 = 0U;
    uint8_t saved_ea;

    saved_ea = EA ? 1U : 0U;
    EA = 0;
    cap = mixer_state.capture_src;
    mon = mixer_state.monitor_src;
    bal = mixer_state.balance;
#if MS_UAC_OUT
    if (mixer_state.monitor_user_set == 0U && alt_aud_out != 0U)
        mon = (mixer_is_pure_usb_auto() != 0U) ? MIXER_MON_USB_OUT : MIXER_MON_MIX_USB;
#endif
    if (saved_ea != 0U)
        EA = 1;

#if MS_UAC_6CH
    is_6ch = (alt_aud != 0U) ? 1U : 0U;
#else
    is_6ch = (alt_aud == 3U) ? 1U : 0U;
#endif

    if (is_6ch != 0U) {
        /* 6ch UAC must bypass 2ch MIX2 via MUX4=2 (HDMI RX direct). */
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x02U;
    } else if (cap == MIXER_CAP_HDMI) {
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x02U;
    } else if (cap == MIXER_CAP_MIC) {
        /* Pure CJC8988 mic (I2SIN1/SD0 -> MUX3 -> ASRC3 -> MIX1 B -> MIX2 A -> MUX4=1). */
        XBYTE[REG_AUD_MIX_D28D] = (XBYTE[REG_AUD_MIX_D28D] & (uint8_t)~0x78U) | 0x08U;
        XBYTE[REG_AUD_MIX_D284] = 0x08U;
        XBYTE[REG_AUD_MIX_D285] = 0xFFU;
        XBYTE[REG_AUD_MIX_D286] = 0x08U;
        XBYTE[REG_AUD_MIX_D287] = 0x00U;
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x01U;
    } else if (cap == MIXER_CAP_MIX) {
        /* Explicit HDMI + mic (+ line-in) mix with configurable MIX2 balance. */
        XBYTE[REG_AUD_MIX_D28D] = (XBYTE[REG_AUD_MIX_D28D] & (uint8_t)~0x78U) | 0x08U;
        XBYTE[REG_AUD_MIX_D284] = 0x09U;
        XBYTE[REG_AUD_MIX_D285] = 0x00U;
        audio_mix2_apply_balance(bal);
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x01U;
    } else {
        /* Auto mode: P0.6 mic detect selects route 6 vs route 11 with MIX2 balance. */
        if (mic_plugged != 0U) {
            XBYTE[REG_AUD_MIX_D28D] = (XBYTE[REG_AUD_MIX_D28D] & (uint8_t)~0x78U) | 0x08U;
            XBYTE[REG_AUD_MIX_D284] = 0x09U;
        } else {
            XBYTE[REG_AUD_MIX_D28D] = (XBYTE[REG_AUD_MIX_D28D] & (uint8_t)~0x18U) | 0x08U;
            XBYTE[REG_AUD_MIX_D284] = 0x08U;
            XBYTE[REG_AUD_MIX_D285] = 0x00U;
        }
        audio_mix2_apply_balance(bal);
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x03U) | 0x01U;
    }

    /* Headphone monitor routing: MUX5 (0xD28E[3:2]) + MIX3 (0xD288..0xD289). */
    if (mon == MIXER_MON_MIX) {
        XBYTE[REG_AUD_MIX_D288] = 0x08U;
        XBYTE[REG_AUD_MIX_D289] = 0x00U;
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x0CU) | 0x04U;
#if MS_UAC_OUT
    } else if (mon == MIXER_MON_USB_OUT) {
        want_pin_mux6 = 0x40U;
        XBYTE[REG_AUD_MIX_D288] = 0x08U;
        XBYTE[REG_AUD_MIX_D289] = 0x00U;
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x0CU) | 0x08U;
        XBYTE[REG_DDC_PAD_F016] &= (uint8_t)~0x80U;
    } else if (mon == MIXER_MON_MIX_USB) {
        XBYTE[REG_AUD_MIX_D288] = (host_aud_out_mute != 0U) ? 0x08U : 0x09U;
        XBYTE[REG_AUD_MIX_D289] = 0x00U;
        XBYTE[REG_AUD_MIX_D28E] = (XBYTE[REG_AUD_MIX_D28E] & (uint8_t)~0x0CU) | 0x04U;
#endif
    } else {
        XBYTE[REG_AUD_MIX_D288] = 0x08U;
        XBYTE[REG_AUD_MIX_D289] = 0x00U;
        XBYTE[REG_AUD_MIX_D28E] &= (uint8_t)~0x0CU;
    }

    if ((XBYTE[REG_PIN_MUX] & 0x40U) != want_pin_mux6) {
        saved_ea = EA ? 1U : 0U;
        EA = 0;
#if MS_UAC_OUT
        if (want_pin_mux6 != 0U)
            XBYTE[REG_PIN_MUX] |= 0x40U;
        else
            XBYTE[REG_PIN_MUX] &= (uint8_t)~0x40U;
#else
        XBYTE[REG_PIN_MUX] &= (uint8_t)~0x40U;
#endif
        if (saved_ea != 0U)
            EA = 1;
    }

    XBYTE[REG_SYS_F00D] |= 0x20U;
}

static uint8_t cjc_w(uint8_t reg, uint8_t val) MS_SAMEBANK
{
    return i2c_write_reg(CJC8988_I2C_ADDR, reg, val);
}

static void codec_write_mic_regs(uint8_t gain, uint8_t mute, uint8_t adc_vol, uint8_t needed) MS_SAMEBANK
{
    uint8_t pga = gain & 0x3FU;
    uint8_t adc = adc_vol;
    uint8_t off = (mute != 0U || needed == 0U) ? 1U : 0U;

    if (off != 0U) {
        pga |= 0x80U;
        adc = 0x00U;
    } else {
        (void)cjc_w(0x32U, CJC8988_PWR1_MIC_ON); /* R25 AIN/ADC on */
    }
    (void)cjc_w(0x01U, pga); /* R0 LINVOL + IPVU */
    (void)cjc_w(0x03U, pga); /* R1 RINVOL + IPVU */
    (void)cjc_w(0x2BU, adc); /* R21 LADC + ADCVU */
    (void)cjc_w(0x2DU, adc); /* R22 RADC + ADCVU */
    if (off != 0U)
        (void)cjc_w(0x32U, CJC8988_PWR1_IDLE); /* R25 AIN/ADC off */
}

/* Split hp_vol (1..255 = -127.0..0.0 dB in 0.5 dB steps) between analog R2/R3
 * (0..-73 dB, never > 0 dB) and digital R10/R11 (0.0/-0.5 dB for vol >= 108)
 * so lowering volume attenuates the analog headphone amp noise floor directly. */
static uint8_t codec_hp_ana_atten(uint8_t vol) MS_SAMEBANK
{
    uint8_t ana_db = (uint8_t)((uint8_t)(255U - vol) >> 1);

    return (ana_db > CJC8988_ANA_RANGE_DB) ? CJC8988_ANA_RANGE_DB : ana_db;
}

static void codec_write_out_vol(uint8_t val) MS_SAMEBANK
{
    static const __code uint8_t regs[4] = { 0x04U, 0x07U, 0x50U, 0x53U };
    uint8_t i;

    for (i = 0U; i < 4U; i++)
        (void)cjc_w(regs[i], val);
}

static void codec_write_hp_regs(uint8_t vol, uint8_t mute) MS_SAMEBANK
{
    uint8_t ana_db;
    uint8_t ana = 0U;
    uint8_t dac = 0x00U;
    uint8_t off = (mute != 0U || vol == 0U) ? 1U : 0U;

    if (off != 0U) {
        /* Mute analog amps first (ZC=1, holds VMID bias), then digital DAC. */
        codec_write_out_vol(CJC8988_ANA_ZC);
    } else {
        ana_db = codec_hp_ana_atten(vol);
        ana = (uint8_t)(CJC8988_ANA_0DB - ana_db);
        dac = (uint8_t)(0xFFU - (uint8_t)((uint8_t)(255U - vol) - (uint8_t)(ana_db << 1)));
    }
    (void)cjc_w(0x14U, dac);                 /* R10 LDAC */
    (void)cjc_w(0x17U, dac);                 /* R11 RDAC + VU */
    (void)cjc_w(0x0AU, off ? 0x08U : 0x00U); /* R5 DACMU */
    if (off == 0U)
        codec_write_out_vol((uint8_t)(CJC8988_ANA_ZC | ana));
}

void audio_mixer_sync(void)
{
    uint8_t dirty;
    uint8_t cap;
    uint8_t mic_gain;
    uint8_t mic_mute;
    uint8_t adc_vol;
    uint8_t hp_vol;
    uint8_t hp_mute;
    uint8_t mic_needed;
    uint8_t saved_mux;

    EA = 0;
    dirty = mixer_dirty;
    mixer_dirty = 0U;
    cap = mixer_state.capture_src;
    mic_gain = mixer_state.mic_gain;
    mic_mute = mixer_state.mic_mute;
    adc_vol = mixer_state.adc_vol;
    hp_vol = mixer_state.hp_vol;
    hp_mute = mixer_state.hp_mute;
    if (aud_non_pcm != 0U
        && mixer_state.monitor_src != MIXER_MON_USB_OUT
#if MS_UAC_OUT
        && mixer_is_pure_usb_auto() == 0U
#endif
       )
        hp_mute = 1U;
#if MS_UAC_OUT
    if ((mixer_state.monitor_src == MIXER_MON_USB_OUT
         || mixer_is_pure_usb_auto() != 0U)
        && host_aud_out_mute != 0U)
        hp_mute = 1U;
#endif
    EA = 1;

    if ((dirty & MIXER_DIRTY_ROUTE) != 0U)
        audio_mixer_apply_route();

    if ((dirty & (MIXER_DIRTY_MIC | MIXER_DIRTY_HP)) != 0U && codec_inited != 0U) {
        mic_needed = (mic_mute == 0U
                      && (mic_plugged != 0U
                          || cap == MIXER_CAP_MIC
                          || cap == MIXER_CAP_MIX
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
                          || tx_ctrl.aud_src == TX_AUD_SRC_MIC
#endif
                         )) ? 1U : 0U;
        saved_mux = codec_i2c_acquire();
        if ((dirty & MIXER_DIRTY_MIC) != 0U)
            codec_write_mic_regs(mic_gain, mic_mute, adc_vol, mic_needed);
        if ((dirty & MIXER_DIRTY_HP) != 0U)
            codec_write_hp_regs(hp_vol, hp_mute);
        codec_i2c_release(saved_mux);
    }
}

void audio_codec_hw_init(void) MS_SAMEBANK
{
    XBYTE[REG_PAD_F018]      &= 0x0FU;
    XBYTE[REG_PAD_F01A]      &= 0xF0U;
    /* MUX4 = 1 (MIX2), MUX5 = 0 (HD RX direct -> I2S out), HD TX = 2 (HDMI RX); route 6 default. */
    XBYTE[REG_AUD_MIX_D28E]   = 0x21U;
    XBYTE[REG_RX_SYS_F065]   |= 0x08U;
    audio_s_in_route(6U);
    codec_i2c_busy = 0U;
    mic_low_cnt = 0U;
    mic_plugged = 0U;
    codec_inited = 0U;
    codec_retry_ticks = 0U;
    /* CJC8988 power/POR can lag cold USB plug-in (stock waits 500 ms before init). */
    codec_retry_left = CODEC_RETRY_MAX;
    /* ASP I2S MCLK/BCLK/LRCK starts in audio_init() after AUPLL config;
     * audio_codec_init() runs in main() after spi_init(). */
    XBYTE[REG_AUD_MCLK_D2A1] &= (uint8_t)~0x04U;
}

void audio_codec_init(void)
{
    uint8_t saved_mux;
    uint8_t saved_ea;
    uint8_t i;
    uint8_t acks = 0U;
    uint8_t ana_db;
    uint8_t ana_target;
    uint8_t dac_target;
    uint8_t vol;

    XBYTE[REG_AUD_MCLK_D2A1] &= (uint8_t)~0x04U;

    /* Caller must have run spi_init() first so SPI CS# (P2.2) is driven high. */
    saved_mux = codec_i2c_acquire();

    i2c_bus_clear();
    for (i = 0U; i < 30U; i++) {
        if (cjc_w(cjc8988_init_table[i][0], cjc8988_init_table[i][1]))
            acks++;
        if (i == 0U) {
            if (acks == 0U)
                break;
            delay_units(250U);
        }
    }

    if (acks != 0U) {
        codec_inited = 1U;
        codec_retry_left = 0U;
        /* Let 50k VMID + LOUT1/LOUT2 DC bias settle while analog outputs are muted,
         * then program digital DAC near 0 dB and ramp analog R2/R3 and R40/R41 (ZC=1). */
        delay_units(50U);
        ana_db = codec_hp_ana_atten(MIXER_DEF_HP_VOL);
        ana_target = (uint8_t)(CJC8988_ANA_0DB - ana_db);
        dac_target = (uint8_t)(0xFFU - (uint8_t)((uint8_t)(255U - MIXER_DEF_HP_VOL)
                                                 - (uint8_t)(ana_db << 1)));
        (void)cjc_w(0x14U, dac_target);
        (void)cjc_w(0x17U, dac_target);
        vol = CJC8988_ANA_MIN;
        for (;;) {
            codec_write_out_vol((uint8_t)(CJC8988_ANA_ZC | vol));
            if (vol >= ana_target)
                break;
            if ((uint8_t)(ana_target - vol) <= CJC8988_ANA_STEP)
                vol = ana_target;
            else
                vol = (uint8_t)(vol + CJC8988_ANA_STEP);
            delay_units(1U);
        }
        /* Re-apply any runtime mixer overrides set before delayed CJC8988 POR. */
        saved_ea = EA ? 1U : 0U;
        EA = 0;
        if (mixer_state.mic_gain != MIXER_DEF_MIC_GAIN
            || mixer_state.mic_mute != 0U
            || mixer_state.adc_vol != MIXER_DEF_ADC_VOL
            || mic_plugged != 0U
            || mixer_state.capture_src == MIXER_CAP_MIC
            || mixer_state.capture_src == MIXER_CAP_MIX
#if MS_TX_CTRL_CAPABLE && MS_TX_AUD_SRC_CAPABLE
            || tx_ctrl.aud_src == TX_AUD_SRC_MIC
#endif
           )
            mixer_dirty |= MIXER_DIRTY_MIC;
        if (mixer_state.hp_vol != MIXER_DEF_HP_VOL
            || mixer_state.hp_mute != 0U
            || aud_non_pcm != 0U
#if MS_UAC_OUT
            || host_aud_out_mute != 0U
#endif
           )
            mixer_dirty |= MIXER_DIRTY_HP;
        if (saved_ea != 0U)
            EA = 1;
    }

    codec_i2c_release(saved_mux);
}

static void codec_on_mic_plug_change(void) MS_SAMEBANK
{
    uint8_t route_now = 0U;

    EA = 0;
    mixer_dirty |= MIXER_DIRTY_MIC;
#if MS_UAC_OUT
    if (alt_aud_out != 0U && mixer_state.monitor_user_set == 0U) {
        route_now = 1U;
        if (host_aud_out_mute != 0U)
            mixer_dirty |= MIXER_DIRTY_HP;
    }
#endif
    EA = 1;

    if (mixer_state.capture_src == MIXER_CAP_AUTO) {
#if MS_UAC_6CH
        if (alt_aud == 0U)
            route_now = 1U;
#else
        if (alt_aud != 3U)
            route_now = 1U;
#endif
    }
    if (route_now != 0U)
        audio_mixer_apply_route();
}

void audio_codec_poll(void)
{
    if (codec_inited == 0U && codec_retry_left != 0U) {
        codec_retry_ticks++;
        if (codec_retry_ticks >= CODEC_RETRY_POLLS) {
            codec_retry_ticks = 0U;
            codec_retry_left--;
            audio_codec_init();
        }
    }

    if (P0_6 == 0) {
        if (mic_plugged == 0U) {
            mic_low_cnt++;
            if (mic_low_cnt >= MIC_PLUG_DEBOUNCE) {
                mic_plugged = 1U;
                codec_on_mic_plug_change();
            }
        }
    } else {
        mic_low_cnt = 0U;
        if (mic_plugged != 0U) {
            mic_plugged = 0U;
            codec_on_mic_plug_change();
        }
    }
}
