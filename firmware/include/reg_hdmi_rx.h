/* SPDX-License-Identifier: GPL-2.0-only */
#ifndef REG_HDMI_RX_H
#define REG_HDMI_RX_H

/* DWC HDMI RX controller and PHY Gen3 (32-bit LE MMIO, 0xE000..0xEFFF) */
#define RX_SETUP_CTRL           0xE000U
#define RX_MODE_CTRL            0xE080U
#define RX_ERR_PROTECT          0xE084U
#define RX_SYNC_CTRL            0xE090U
#define RX_CLKMON_CFG           0xE094U
#define RX_CLKMON_RANGE         0xE098U
#define RX_CLKMON_VAL           0xE09CU
#define RX_DEEPCOLOR_CTRL       0xE0A8U
#define RX_MUTE_CH01            0xE0B0U
#define RX_MUTE_CH2             0xE0B4U
#define RX_LINK_STS             0xE0BCU
#define RX_HDCP_STS             0xE0FCU
#define RX_TIM_HCTRL            0xE144U
#define RX_TIM_HPER             0xE148U
#define RX_TIM_VCNT             0xE160U
#define RX_TIM_VACT             0xE168U
#define RX_TIM_VTHRESH          0xE16CU
#define RX_TIM_VTOT             0xE170U
#define RX_TIM_ILACE            0xE174U
#define RX_TIM_STS              0xE180U
#define RX_TIM_VSYNC            0xE190U
#define RX_TIM_VBACK            0xE194U
#define RX_TIM_HACT_BLK         0xE198U
#define RX_TIM_HFP_SYNC         0xE19CU
#define RX_AFIFO_CTRL           0xE240U
#define RX_AMUTE_CTRL           0xE258U
#define RX_ASAO_CTRL            0xE260U
#define RX_AFIFO_STS            0xE27CU
#define RX_PHY_CTRL             0xE2C0U
#define RX_PHY_I2C_ADDR         0xE2C8U
#define RX_PHY_I2C_WDATA        0xE2CCU
#define RX_PHY_I2C_RDATA        0xE2D0U
#define RX_PHY_I2C_CMD          0xE2D4U
#define RX_PHY_I2C_TIMING       0xE2E0U
#define RX_PHY_EQ_SLOT          0xE2E4U
#define RX_PKT_ACR_CTRL         0xE330U
#define RX_PKT_ERR_FILT         0xE33CU
#define RX_PKT_STS              0xE360U
#define RX_PKT_AUD_STS          0xE364U
#define RX_PKT_VSI0             0xE368U
#define RX_PKT_VSI5             0xE37CU
#define RX_PKT_GCP              0xE380U
#define RX_PKT_ACR_CTS          0xE390U
#define RX_PKT_ACR_N            0xE394U
#define RX_PKT_AVI_HDR          0xE3A0U
#define RX_PKT_AVI_DATA         0xE3A4U
#define RX_PKT_AIF0             0xE3C8U
#define RX_PKT_VSI_ST0          0xE3E0U
#define RX_PKT_VSI_ST1          0xE3E4U
#define RX_VID_OUT_CFG          0xE400U
#define RX_PKT_DRM_HDR          0xE4C0U
#define RX_PKT_DRM0             0xE4C4U
#define RX_PKT_DRM1             0xE4C8U
#define RX_PKT_DRM2             0xE4CCU
#define RX_PKT_DRM3             0xE4D0U
#define RX_PKT_DRM4             0xE4D4U
#define RX_PKT_DRM5             0xE4D8U
#define RX_PKT_DRM6             0xE4DCU
#define RX_HDMI20_CFG           0xE800U
#define RX_SCDC_CFG             0xE808U
#define RX_SCDC_ERR0            0xE824U
#define RX_SCDC_ERR1            0xE828U
#define RX_IRQ_PKT_STS          0xEF80U
#define RX_IRQ_PKT_CLR          0xEF88U
#define RX_IRQ_PKT_VSI_RCV      (1UL << 15)
#define RX_IRQ_PKT_VSI_CHG      (1UL << 27)
#define RX_IRQ_PKT_DRM_RCV      (1UL << 30)
#define RX_IRQ_PKT_DRM_CHG      (1UL << 31)
#define RX_IRQ_AFIFO_STS        0xEFB0U
#define RX_IRQ_AFIFO_CLR        0xEFB8U
#define RX_IRQ_TIM_STS          0xEFC8U
#define RX_IRQ_TIM_CLR          0xEFD0U
#define RX_IRQ_LINK_STS         0xEFE0U
#define RX_IRQ_LINK_CLR         0xEFE8U
#define RX_SW_RST               0xEFF0U

/* PHY Gen3 indirect register indices (0..0x7FFF enum-safe) */
enum phy_ireg {
    PHY_REG_CMU_CFG        = 0x02,
    PHY_REG_SYS_CFG        = 0x03,
    PHY_REG_FSM_OVR2       = 0x08,
    PHY_REG_OVL_CTRL       = 0x0D,
    PHY_REG_MPLL2          = 0x27,
    PHY_REG_MPLL3          = 0x28,
    PHY_REG_MPLL4          = 0x29,
    PHY_REG_MPLL5          = 0x2A,
    PHY_REG_MPLL6          = 0x2B,
    PHY_REG_MPLL7          = 0x2C,
    PHY_REG_MPLL8          = 0x2D,
    PHY_REG_EQ_CH0         = 0x31,
    PHY_REG_EQCTL_CH0      = 0x32,
    PHY_REG_EQ_CH1         = 0x51,
    PHY_REG_EQCTL_CH1      = 0x52,
    PHY_REG_EQ_CH2         = 0x71,
    PHY_REG_EQCTL_CH2      = 0x72,
};

enum phy_syscfg_field {
    PHY_SYSCFG_COLOR_DEPTH = 0x0060,
    PHY_SYSCFG_CD_SHIFT    = 5,
};

/* Equalizer presets for PHY channel regs 0x31/0x51/0x71 */
enum phy_eq_word {
    PHY_EQ_WORD_DEFAULT = 0x111F,
    PHY_EQ_WORD_P1      = 0x011F,
    PHY_EQ_WORD_P2      = 0x211F,
};

#endif /* REG_HDMI_RX_H */
