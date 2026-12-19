// SPDX-License-Identifier: GPL-2.0-only

//! Chip families, models, silicon ID signatures, and known VID:PID table.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChipFamily {
    /// MS2109 / MS2106 (V1 EEPROM).
    V1,
    /// MS2130 / MS2131 (V2 flat 64 KiB SPI flash).
    V2,
    /// MS2130S / MS2131S (V3 banked 96 KiB SPI flash, S-series).
    V3,
}

impl ChipFamily {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V1 => "v1",
            Self::V2 => "v2",
            Self::V3 => "v3",
        }
    }

    pub const fn is_s_series(self) -> bool {
        matches!(self, Self::V3)
    }
}

impl fmt::Display for ChipFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChipModel {
    Ms2109,
    Ms2130,
    Ms2131,
    Ms2130s,
    Ms2131s,
    Ms2131sZ6,
    Ms213xRomV2,
    Ms213xRomV3,
    UnknownV2,
    UnknownV3,
}

impl ChipModel {
    pub const fn family(self) -> ChipFamily {
        match self {
            Self::Ms2109 => ChipFamily::V1,
            Self::Ms2130 | Self::Ms2131 | Self::Ms213xRomV2 | Self::UnknownV2 => ChipFamily::V2,
            Self::Ms2130s
            | Self::Ms2131s
            | Self::Ms2131sZ6
            | Self::Ms213xRomV3
            | Self::UnknownV3 => ChipFamily::V3,
        }
    }

    pub const fn has_loop_out(self) -> bool {
        matches!(self, Self::Ms2131 | Self::Ms2131s | Self::Ms2131sZ6)
    }

    pub const fn is_s_series(self) -> bool {
        self.family().is_s_series()
    }

    pub const fn is_rom_mode(self) -> bool {
        matches!(self, Self::Ms213xRomV2 | Self::Ms213xRomV3)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ms2109 => "MS2109",
            Self::Ms2130 => "MS2130",
            Self::Ms2131 => "MS2131",
            Self::Ms2130s => "MS2130S",
            Self::Ms2131s => "MS2131S",
            Self::Ms2131sZ6 => "MS2131S (z6 OSD)",
            Self::Ms213xRomV2 => "MS213x ROM (V2)",
            Self::Ms213xRomV3 => "MS213xS ROM (V3)",
            Self::UnknownV2 => "MS213x (V2)",
            Self::UnknownV3 => "MS213xS (V3)",
        }
    }
}

impl fmt::Display for ChipModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownDevice {
    pub vid: u16,
    pub pid: u16,
    /// Static model hint when unambiguous; `None` for `345f:0001` (shared by V2 and V3).
    pub model: Option<ChipModel>,
    /// Static family hint when unambiguous; `None` for `345f:0001` (shared by V2 and V3).
    pub family_hint: Option<ChipFamily>,
    pub default_interface: i32,
    pub is_hid_only: bool,
    pub is_s_series: bool,
    pub name: &'static str,
}

pub const KNOWN_DEVICES: &[KnownDevice] = &[
    KnownDevice {
        vid: 0x345F,
        pid: 0x2130,
        model: Some(ChipModel::Ms2130),
        family_hint: Some(ChipFamily::V2),
        default_interface: 4,
        is_hid_only: false,
        is_s_series: false,
        name: "MS2130",
    },
    KnownDevice {
        vid: 0x345F,
        pid: 0x2131,
        model: Some(ChipModel::Ms2131),
        family_hint: Some(ChipFamily::V2),
        default_interface: 4,
        is_hid_only: false,
        is_s_series: false,
        name: "MS2131",
    },
    KnownDevice {
        vid: 0x345F,
        pid: 0x2132,
        model: Some(ChipModel::Ms2130s),
        family_hint: Some(ChipFamily::V3),
        default_interface: 4,
        is_hid_only: false,
        is_s_series: true,
        name: "MS2130S",
    },
    KnownDevice {
        vid: 0x2B89,
        pid: 0x5348,
        model: Some(ChipModel::Ms2130s),
        family_hint: Some(ChipFamily::V3),
        default_interface: 4,
        is_hid_only: false,
        is_s_series: true,
        name: "MS2130S (UGREEN UG307-95348)",
    },
    KnownDevice {
        vid: 0x345F,
        pid: 0x2133,
        model: Some(ChipModel::Ms2131s),
        family_hint: Some(ChipFamily::V3),
        default_interface: 4,
        is_hid_only: false,
        is_s_series: true,
        name: "MS2131S",
    },
    // 345f:0001 is shared by V2/V3 0xFC HID-only mode and V3 mask ROM;
    // Report ID 0 must still be refused, and 0xFF00 identifies V2 vs V3 silicon.
    KnownDevice {
        vid: 0x345F,
        pid: 0x0001,
        model: None,
        family_hint: None,
        default_interface: 0,
        is_hid_only: true,
        is_s_series: true,
        name: "MS213x HID-only / ROM",
    },
    KnownDevice {
        vid: 0x534D,
        pid: 0x2130,
        model: Some(ChipModel::Ms213xRomV2),
        family_hint: Some(ChipFamily::V2),
        default_interface: 0,
        is_hid_only: true,
        is_s_series: false,
        name: "MS213x ROM",
    },
    KnownDevice {
        vid: 0x534D,
        pid: 0x2131,
        model: Some(ChipModel::Ms213xRomV2),
        family_hint: Some(ChipFamily::V2),
        default_interface: 0,
        is_hid_only: true,
        is_s_series: false,
        name: "MS2131 ROM",
    },
    KnownDevice {
        vid: 0x534D,
        pid: 0x2109,
        model: Some(ChipModel::Ms2109),
        family_hint: Some(ChipFamily::V1),
        default_interface: 4,
        is_hid_only: false,
        is_s_series: false,
        name: "MS2109",
    },
];

pub fn lookup_known_device(vid: u16, pid: u16) -> Option<&'static KnownDevice> {
    KNOWN_DEVICES.iter().find(|d| d.vid == vid && d.pid == pid)
}

/// Returns true if the VID:PID belongs to an S-series (V3) or shared HID-only (`345f:0001`)
/// device where Report ID 0 falls through to `flash_write()` and must NEVER be transmitted.
pub const fn is_s_series_pid(vid: u16, pid: u16) -> bool {
    matches!(
        (vid, pid),
        (0x345F, 0x2132) | (0x345F, 0x2133) | (0x345F, 0x0001) | (0x2B89, 0x5348)
    )
}

/// Returns true if the VID:PID is a HID-only recovery or mask ROM bootloader mode.
pub const fn is_hid_only_pid(vid: u16, pid: u16) -> bool {
    matches!(
        (vid, pid),
        (0x345F, 0x0001) | (0x534D, 0x2130) | (0x534D, 0x2131)
    )
}

/// Map a normal-mode `345f:213x` USB VID:PID to its canonical MSCF `target_id` (`0x30..=0x33`).
pub const fn pid_to_target_id(vid: u16, pid: u16) -> Option<u8> {
    match (vid, pid) {
        (0x345F, 0x2130) => Some(0x30),
        (0x345F, 0x2131) => Some(0x31),
        (0x345F, 0x2132) | (0x2B89, 0x5348) => Some(0x32),
        (0x345F, 0x2133) => Some(0x33),
        _ => None,
    }
}

/// Silicon chip ID triple read from XDATA `0xFF00..0xFF02` and fallback `0xF800..0xF802`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChipId {
    pub id_ff00: [u8; 3],
    pub id_f800: [u8; 3],
    pub family: ChipFamily,
}

impl ChipId {
    pub const fn is_valid_213x_triple(id: [u8; 3]) -> bool {
        id[1] == 0x13 && id[2] == 0x0A && matches!(id[0], 0xA7 | 0xB7 | 0xC7)
    }

    pub const fn is_valid_2109_triple(id: [u8; 3]) -> bool {
        id[1] == 0x10 && id[2] == 0x9A && matches!(id[0], 0xA7 | 0xC7 | 0xD7)
    }

    pub const fn from_bytes(id_ff00: [u8; 3], id_f800: [u8; 3]) -> Option<Self> {
        if Self::is_valid_213x_triple(id_ff00) {
            let family = if id_ff00[0] == 0xC7 {
                ChipFamily::V3
            } else {
                ChipFamily::V2
            };
            Some(Self {
                id_ff00,
                id_f800,
                family,
            })
        } else if Self::is_valid_2109_triple(id_f800) {
            Some(Self {
                id_ff00,
                id_f800,
                family: ChipFamily::V1,
            })
        } else {
            None
        }
    }

    pub fn primary_hex(self) -> String {
        let id = match self.family {
            ChipFamily::V1 => self.id_f800,
            ChipFamily::V2 | ChipFamily::V3 => self.id_ff00,
        };
        format!("{:02X} {:02X} {:02X}", id[0], id[1], id[2])
    }
}

/// Refine the chip model from authoritative silicon family, USB VID:PID, and optional
/// `0x1FC0` `fwdate_mark` byte. Returns `(model, pid_agrees_with_silicon)`.
pub fn refine_model(
    family: ChipFamily,
    vid: u16,
    pid: u16,
    fwdate_mark: Option<u8>,
) -> (ChipModel, bool) {
    let known = lookup_known_device(vid, pid);
    let pid_agrees = match known {
        Some(k) => match k.family_hint {
            Some(hint) => hint == family,
            // 345f:0001 is shared by V2 and V3 silicon.
            None => matches!(family, ChipFamily::V2 | ChipFamily::V3),
        },
        None => false,
    };

    let model = match family {
        ChipFamily::V1 => ChipModel::Ms2109,
        ChipFamily::V2 => match known {
            Some(k) if k.family_hint == Some(ChipFamily::V2) => {
                k.model.unwrap_or(ChipModel::UnknownV2)
            }
            Some(k) if k.family_hint.is_none() && k.is_hid_only => ChipModel::Ms213xRomV2,
            _ => ChipModel::UnknownV2,
        },
        ChipFamily::V3 => match known {
            Some(k) if k.family_hint == Some(ChipFamily::V3) => match k.model {
                Some(ChipModel::Ms2131s) if fwdate_mark == Some(0x0B) => ChipModel::Ms2131sZ6,
                Some(m) => m,
                None => ChipModel::UnknownV3,
            },
            Some(k) if k.family_hint.is_none() && k.is_hid_only => ChipModel::Ms213xRomV3,
            _ => ChipModel::UnknownV3,
        },
    };

    (model, pid_agrees)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_devices_has_all_nine_vid_pids() {
        assert_eq!(KNOWN_DEVICES.len(), 9);
        assert!(is_s_series_pid(0x345F, 0x2132));
        assert!(is_s_series_pid(0x345F, 0x2133));
        assert!(is_s_series_pid(0x345F, 0x0001));
        assert!(is_s_series_pid(0x2B89, 0x5348));
        assert!(!is_s_series_pid(0x345F, 0x2130));
        assert!(!is_s_series_pid(0x345F, 0x2131));
        assert!(!is_s_series_pid(0x534D, 0x2130));
        assert!(!is_s_series_pid(0x534D, 0x2131));
        assert!(!is_s_series_pid(0x534D, 0x2109));

        assert!(is_hid_only_pid(0x345F, 0x0001));
        assert!(is_hid_only_pid(0x534D, 0x2130));
        assert!(is_hid_only_pid(0x534D, 0x2131));
        assert!(!is_hid_only_pid(0x345F, 0x2133));
        assert!(!is_hid_only_pid(0x2B89, 0x5348));

        let shared = lookup_known_device(0x345F, 0x0001).unwrap();
        assert_eq!(shared.model, None);
        assert_eq!(shared.family_hint, None);
        assert_eq!(shared.name, "MS213x HID-only / ROM");
        assert!(shared.is_hid_only);
        assert!(shared.is_s_series);

        let rom2131 = lookup_known_device(0x534D, 0x2131).unwrap();
        assert_eq!(rom2131.family_hint, Some(ChipFamily::V2));
        assert!(rom2131.is_hid_only);
        assert!(!rom2131.is_s_series);

        let ugreen = lookup_known_device(0x2B89, 0x5348).unwrap();
        assert_eq!(ugreen.model, Some(ChipModel::Ms2130s));
        assert_eq!(ugreen.family_hint, Some(ChipFamily::V3));
        assert!(ugreen.is_s_series);

        assert_eq!(pid_to_target_id(0x345F, 0x2130), Some(0x30));
        assert_eq!(pid_to_target_id(0x345F, 0x2131), Some(0x31));
        assert_eq!(pid_to_target_id(0x345F, 0x2132), Some(0x32));
        assert_eq!(pid_to_target_id(0x2B89, 0x5348), Some(0x32));
        assert_eq!(pid_to_target_id(0x345F, 0x2133), Some(0x33));
        assert_eq!(pid_to_target_id(0x345F, 0x0001), None);
        assert_eq!(pid_to_target_id(0x534D, 0x2131), None);
    }

    #[test]
    fn silicon_triple_classification() {
        let v2a = ChipId::from_bytes([0xA7, 0x13, 0x0A], [0, 0, 0]).unwrap();
        assert_eq!(v2a.family, ChipFamily::V2);
        let v2b = ChipId::from_bytes([0xB7, 0x13, 0x0A], [0, 0, 0]).unwrap();
        assert_eq!(v2b.family, ChipFamily::V2);
        let v3 = ChipId::from_bytes([0xC7, 0x13, 0x0A], [0, 0, 0]).unwrap();
        assert_eq!(v3.family, ChipFamily::V3);
        let v1 = ChipId::from_bytes([0, 0, 0], [0xA7, 0x10, 0x9A]).unwrap();
        assert_eq!(v1.family, ChipFamily::V1);
        assert!(ChipId::from_bytes([0, 0, 0], [0, 0, 0]).is_none());
    }

    #[test]
    fn model_refinement_detects_z6_shared_0001_and_pid_mismatch() {
        let (m, agrees) = refine_model(ChipFamily::V3, 0x345F, 0x2133, Some(0x0B));
        assert_eq!(m, ChipModel::Ms2131sZ6);
        assert!(agrees);

        let (m, agrees) = refine_model(ChipFamily::V3, 0x345F, 0x2131, Some(0x01));
        assert_eq!(m, ChipModel::UnknownV3);
        assert!(!agrees);

        assert_eq!(
            refine_model(ChipFamily::V2, 0x345F, 0x0001, None),
            (ChipModel::Ms213xRomV2, true)
        );
        assert_eq!(
            refine_model(ChipFamily::V3, 0x345F, 0x0001, None),
            (ChipModel::Ms213xRomV3, true)
        );
        assert_eq!(
            refine_model(ChipFamily::V2, 0x534D, 0x2131, None),
            (ChipModel::Ms213xRomV2, true)
        );
    }
}
