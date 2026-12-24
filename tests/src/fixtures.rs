// SPDX-License-Identifier: GPL-2.0-only

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ms213xtool::proto::edid::{EDID_HEADER, block_checksum_valid};
use serde::Deserialize;

use crate::EmuError;

pub const FORBIDDEN_SPI_OPS: [u8; 8] = [0x01, 0x02, 0x06, 0x20, 0x52, 0x60, 0xC7, 0xD8];

pub const JEDEC_1M: [u8; 3] = [0xEF, 0x40, 0x14];

pub const SS_DEFAULT_PROBE: [u8; 26] = [
    0x00, 0x00, 0x01, 0x01, 0x15, 0x16, 0x05, 0x00, 0x00, 0x00, 0x55, 0x6F, 0x78, 0x07, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x3F, 0x00, 0x00, 0x3C, 0x00, 0x00,
];

pub const CFG_DESC_RECOVERY_SS: [u8; 40] = [
    0x09, 0x02, 0x28, 0x00, 0x01, 0x01, 0x00, 0x80, 0x40, //
    0x09, 0x04, 0x00, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00, //
    0x09, 0x21, 0x10, 0x01, 0x21, 0x01, 0x22, 0x36, 0x00, //
    0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x08, //
    0x06, 0x30, 0x00, 0x00, 0x40, 0x00, //
];

pub const CFG_DESC_RECOVERY_HS: [u8; 34] = [
    0x09, 0x02, 0x22, 0x00, 0x01, 0x01, 0x00, 0x80, 0x40, //
    0x09, 0x04, 0x00, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00, //
    0x09, 0x21, 0x10, 0x01, 0x21, 0x01, 0x22, 0x36, 0x00, //
    0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x08, //
];

pub const HID_REPORT_ALT: [u8; 23] = [
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
    0x15, 0x00, 0x26, 0xFF, 0x00, 0x19, 0x01, 0x29, 0x02, //
    0x75, 0x08, 0x95, 0x08, 0xB1, 0x02, 0xC0, //
];

pub const HID_REPORT_VS: [u8; 54] = [
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, //
    0x85, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x08, 0x09, 0x01, 0xB1,
    0x02, //
    0x85, 0x02, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x3F, 0x09, 0x02, 0xB1,
    0x02, //
    0x85, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0xFF, 0x0F, 0x09, 0x03, 0xB1,
    0x02, //
    0xC0,
];

pub const BOS_DESC: [u8; 22] = [
    0x05, 0x0F, 0x16, 0x00, 0x02, //
    0x07, 0x10, 0x02, 0x06, 0x00, 0x00, 0x00, //
    0x0A, 0x10, 0x03, 0x00, 0x0E, 0x00, 0x01, 0x00, 0x00, 0x00, //
];

pub const DEV_DESC_M1_SS: [u8; 18] = [
    0x12, 0x01, 0x20, 0x03, 0xEF, 0x02, 0x01, 0x09, //
    0x5F, 0x34, 0x31, 0x21, 0x00, 0x31, 0x01, 0x02, 0x03, 0x01, //
];

pub const DEV_DESC_M1_HS: [u8; 18] = [
    0x12, 0x01, 0x00, 0x02, 0xEF, 0x02, 0x01, 0x40, //
    0x5F, 0x34, 0x31, 0x21, 0x00, 0x21, 0x01, 0x02, 0x03, 0x01, //
];

pub const DEV_QUAL_DESC_M1: [u8; 10] = [0x0A, 0x06, 0x00, 0x02, 0xEF, 0x02, 0x01, 0x40, 0x01, 0x00];

#[rustfmt::skip]
pub const CFG_DESC_M1_SS: [u8; 826] = [
    // [0..8] Configuration Descriptor (wTotalLength = 826 = 0x033A, 504 mA)
    0x09, 0x02, 0x3A, 0x03, 0x05, 0x01, 0x00, 0x80, 0x3F,
    // [9..76] UVC IAD + IF 0 (VC)
    0x08, 0x0B, 0x00, 0x02, 0x0E, 0x03, 0x00, 0x02,
    0x09, 0x04, 0x00, 0x00, 0x00, 0x0E, 0x01, 0x00, 0x02,
    0x0D, 0x24, 0x01, 0x00, 0x01, 0x33, 0x00, 0x55, 0x6F, 0x78, 0x07, 0x01, 0x01,
    0x12, 0x24, 0x02, 0x01, 0x01, 0x02, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
    0x0B, 0x24, 0x05, 0x02, 0x01, 0x00, 0x00, 0x02, 0x1F, 0x01, 0x00,
    0x09, 0x24, 0x03, 0x03, 0x01, 0x01, 0x00, 0x02, 0x00,
    // [77..85] IF 1 (VS)
    0x09, 0x04, 0x01, 0x00, 0x01, 0x0E, 0x02, 0x00, 0x00,
    // [86..100] VS_INPUT_HEADER (2 formats, wTotalLength = 581 = 0x0245)
    0x0F, 0x24, 0x01, 0x02, 0x45, 0x02, 0x83, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
    // Format 1: YUY2 (7 frames)
    0x1B, 0x24, 0x04, 0x01, 0x07,
    0x59, 0x55, 0x59, 0x32, 0x00, 0x00, 0x10, 0x00,
    0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    0x10, 0x01, 0x00, 0x00, 0x00, 0x00,
    0x26, 0x24, 0x05, 0x01, 0x00, 0x80, 0x07, 0x38, 0x04,
    0x00, 0x80, 0x53, 0x3B, 0x00, 0x00, 0xA7, 0x76, 0x00, 0x48, 0x3F, 0x00,
    0x15, 0x16, 0x05, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x05, 0x02, 0x00, 0x00, 0x05, 0xD0, 0x02,
    0x00, 0x00, 0x5E, 0x1A, 0x00, 0x00, 0xBC, 0x34, 0x00, 0x20, 0x1C, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x05, 0x03, 0x00, 0x80, 0x02, 0xE0, 0x01,
    0x00, 0x00, 0xCA, 0x08, 0x00, 0x00, 0x94, 0x11, 0x00, 0x60, 0x09, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x05, 0x04, 0x00, 0x40, 0x06, 0xB0, 0x04,
    0x00, 0x80, 0xEE, 0x36, 0x00, 0x00, 0xDD, 0x6D, 0x00, 0x98, 0x3A, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x05, 0x05, 0x00, 0x20, 0x03, 0x58, 0x02,
    0x00, 0xA0, 0xBB, 0x0D, 0x00, 0x40, 0x77, 0x1B, 0x00, 0xA6, 0x0E, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x05, 0x06, 0x00, 0x80, 0x02, 0x68, 0x01,
    0x00, 0x80, 0x97, 0x06, 0x00, 0x00, 0x2F, 0x0D, 0x00, 0x08, 0x07, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x1E, 0x24, 0x05, 0x07, 0x00, 0x00, 0x0A, 0xA0, 0x05,
    0x00, 0x00, 0x78, 0x69, 0x00, 0x00, 0x78, 0x69, 0x00, 0x80, 0x70, 0x00,
    0x15, 0x16, 0x05, 0x00, 0x01,
    0x15, 0x16, 0x05, 0x00,
    0x06, 0x24, 0x0D, 0x01, 0x01, 0x01,
    // Format 2: MJPEG (7 frames)
    0x0B, 0x24, 0x06, 0x02, 0x07, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
    0x26, 0x24, 0x07, 0x01, 0x00, 0x80, 0x07, 0x38, 0x04,
    0x00, 0x80, 0x53, 0x3B, 0x00, 0x00, 0xA7, 0x76, 0x00, 0x48, 0x3F, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x02, 0x00, 0x00, 0x05, 0xD0, 0x02,
    0x00, 0x00, 0x5E, 0x1A, 0x00, 0x00, 0xBC, 0x34, 0x00, 0x20, 0x1C, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x03, 0x00, 0x80, 0x02, 0xE0, 0x01,
    0x00, 0x00, 0xCA, 0x08, 0x00, 0x00, 0x94, 0x11, 0x00, 0x60, 0x09, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x04, 0x00, 0x40, 0x06, 0xB0, 0x04,
    0x00, 0x80, 0xEE, 0x36, 0x00, 0x00, 0xDD, 0x6D, 0x00, 0x98, 0x3A, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x05, 0x00, 0x20, 0x03, 0x58, 0x02,
    0x00, 0xA0, 0xBB, 0x0D, 0x00, 0x40, 0x77, 0x1B, 0x00, 0xA6, 0x0E, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x06, 0x00, 0x80, 0x02, 0x68, 0x01,
    0x00, 0x80, 0x97, 0x06, 0x00, 0x00, 0x2F, 0x0D, 0x00, 0x08, 0x07, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x1E, 0x24, 0x07, 0x07, 0x00, 0x00, 0x0A, 0xA0, 0x05,
    0x00, 0x00, 0x78, 0x69, 0x00, 0x00, 0x78, 0x69, 0x00, 0x80, 0x70, 0x00,
    0x15, 0x16, 0x05, 0x00, 0x01,
    0x15, 0x16, 0x05, 0x00,
    0x06, 0x24, 0x0D, 0x01, 0x01, 0x01,
    // EP 0x83 Bulk IN + SS Comp
    0x07, 0x05, 0x83, 0x02, 0x00, 0x04, 0x00,
    0x06, 0x30, 0x0F, 0x00, 0x00, 0x00,
    // UAC 1.0 IF 2..3 + EP 0x82
    0x08, 0x0B, 0x02, 0x02, 0x01, 0x01, 0x00, 0x04,
    0x09, 0x04, 0x02, 0x00, 0x00, 0x01, 0x01, 0x00, 0x04,
    0x09, 0x24, 0x01, 0x00, 0x01, 0x28, 0x00, 0x01, 0x03,
    0x0C, 0x24, 0x02, 0x01, 0x02, 0x06, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00,
    0x0A, 0x24, 0x06, 0x02, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00,
    0x09, 0x24, 0x03, 0x03, 0x01, 0x01, 0x00, 0x02, 0x00,
    0x09, 0x04, 0x03, 0x00, 0x00, 0x01, 0x02, 0x00, 0x04,
    0x09, 0x04, 0x03, 0x01, 0x01, 0x01, 0x02, 0x00, 0x04,
    0x07, 0x24, 0x01, 0x03, 0x00, 0x01, 0x00,
    0x0B, 0x24, 0x02, 0x01, 0x02, 0x02, 0x10, 0x01, 0x80, 0xBB, 0x00,
    0x09, 0x05, 0x82, 0x0D, 0xC0, 0x00, 0x04, 0x00, 0x00,
    0x06, 0x30, 0x00, 0x00, 0xC0, 0x00,
    0x07, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00,
    // IF 4 HID + EP 0x84
    0x09, 0x04, 0x04, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00,
    0x09, 0x21, 0x10, 0x01, 0x21, 0x01, 0x22, 0x17, 0x00,
    0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x08,
    0x06, 0x30, 0x00, 0x00, 0x40, 0x00,
];

#[rustfmt::skip]
pub const CFG_DESC_M1_HS: [u8; 758] = [
    // [0..8] Configuration Descriptor (wTotalLength = 758 = 0x02F6, 500 mA)
    0x09, 0x02, 0xF6, 0x02, 0x05, 0x01, 0x00, 0x80, 0xFA,
    // [9..76] UVC IAD + IF 0 (VC)
    0x08, 0x0B, 0x00, 0x02, 0x0E, 0x03, 0x00, 0x02,
    0x09, 0x04, 0x00, 0x00, 0x00, 0x0E, 0x01, 0x00, 0x02,
    0x0D, 0x24, 0x01, 0x00, 0x01, 0x33, 0x00, 0x55, 0x6F, 0x78, 0x07, 0x01, 0x01,
    0x12, 0x24, 0x02, 0x01, 0x01, 0x02, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
    0x0B, 0x24, 0x05, 0x02, 0x01, 0x00, 0x00, 0x02, 0x1F, 0x01, 0x00,
    0x09, 0x24, 0x03, 0x03, 0x01, 0x01, 0x00, 0x02, 0x00,
    // [77..85] IF 1 (VS)
    0x09, 0x04, 0x01, 0x00, 0x01, 0x0E, 0x02, 0x00, 0x00,
    // [86..100] VS_INPUT_HEADER (2 formats, wTotalLength = 531 = 0x0213)
    0x0F, 0x24, 0x01, 0x02, 0x13, 0x02, 0x83, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
    // Format 1: YUY2 (6 frames, BW-capped)
    0x1B, 0x24, 0x04, 0x01, 0x06,
    0x59, 0x55, 0x59, 0x32, 0x00, 0x00, 0x10, 0x00,
    0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    0x10, 0x01, 0x00, 0x00, 0x00, 0x00,
    0x1E, 0x24, 0x05, 0x01, 0x00, 0x80, 0x07, 0x38, 0x04,
    0x00, 0x40, 0xE3, 0x09, 0x00, 0x40, 0xE3, 0x09, 0x00, 0x48, 0x3F, 0x00,
    0x80, 0x84, 0x1E, 0x00, 0x01, 0x80, 0x84, 0x1E, 0x00,
    0x22, 0x24, 0x05, 0x02, 0x00, 0x00, 0x05, 0xD0, 0x02,
    0x00, 0x00, 0x65, 0x04, 0x00, 0x00, 0xCA, 0x08, 0x00, 0x20, 0x1C, 0x00,
    0x40, 0x42, 0x0F, 0x00, 0x02, 0x40, 0x42, 0x0F, 0x00, 0x80, 0x84, 0x1E, 0x00,
    0x26, 0x24, 0x05, 0x03, 0x00, 0x80, 0x02, 0xE0, 0x01,
    0x00, 0x00, 0xEE, 0x02, 0x00, 0x00, 0xCA, 0x08, 0x00, 0x60, 0x09, 0x00,
    0x15, 0x16, 0x05, 0x00, 0x03,
    0x15, 0x16, 0x05, 0x00, 0x80, 0x1A, 0x06, 0x00, 0x40, 0x42, 0x0F, 0x00,
    0x1E, 0x24, 0x05, 0x04, 0x00, 0x40, 0x06, 0xB0, 0x04,
    0x00, 0xC0, 0x27, 0x09, 0x00, 0xC0, 0x27, 0x09, 0x00, 0x98, 0x3A, 0x00,
    0x80, 0x84, 0x1E, 0x00, 0x01, 0x80, 0x84, 0x1E, 0x00,
    0x26, 0x24, 0x05, 0x05, 0x00, 0x20, 0x03, 0x58, 0x02,
    0x00, 0xE0, 0x93, 0x04, 0x00, 0xA0, 0xBB, 0x0D, 0x00, 0xA6, 0x0E, 0x00,
    0x15, 0x16, 0x05, 0x00, 0x03,
    0x15, 0x16, 0x05, 0x00, 0x80, 0x1A, 0x06, 0x00, 0x40, 0x42, 0x0F, 0x00,
    0x26, 0x24, 0x05, 0x06, 0x00, 0x80, 0x02, 0x68, 0x01,
    0x00, 0x80, 0x32, 0x02, 0x00, 0x80, 0x97, 0x06, 0x00, 0x08, 0x07, 0x00,
    0x15, 0x16, 0x05, 0x00, 0x03,
    0x15, 0x16, 0x05, 0x00, 0x80, 0x1A, 0x06, 0x00, 0x40, 0x42, 0x0F, 0x00,
    0x06, 0x24, 0x0D, 0x01, 0x01, 0x01,
    // Format 2: MJPEG (7 frames)
    0x0B, 0x24, 0x06, 0x02, 0x07, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
    0x26, 0x24, 0x07, 0x01, 0x00, 0x80, 0x07, 0x38, 0x04,
    0x00, 0x80, 0x53, 0x3B, 0x00, 0x00, 0xA7, 0x76, 0x00, 0x48, 0x3F, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x02, 0x00, 0x00, 0x05, 0xD0, 0x02,
    0x00, 0x00, 0x5E, 0x1A, 0x00, 0x00, 0xBC, 0x34, 0x00, 0x20, 0x1C, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x03, 0x00, 0x80, 0x02, 0xE0, 0x01,
    0x00, 0x00, 0xCA, 0x08, 0x00, 0x00, 0x94, 0x11, 0x00, 0x60, 0x09, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x04, 0x00, 0x40, 0x06, 0xB0, 0x04,
    0x00, 0x80, 0xEE, 0x36, 0x00, 0x00, 0xDD, 0x6D, 0x00, 0x98, 0x3A, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x05, 0x00, 0x20, 0x03, 0x58, 0x02,
    0x00, 0xA0, 0xBB, 0x0D, 0x00, 0x40, 0x77, 0x1B, 0x00, 0xA6, 0x0E, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x26, 0x24, 0x07, 0x06, 0x00, 0x80, 0x02, 0x68, 0x01,
    0x00, 0x80, 0x97, 0x06, 0x00, 0x00, 0x2F, 0x0D, 0x00, 0x08, 0x07, 0x00,
    0x0A, 0x8B, 0x02, 0x00, 0x03,
    0x0A, 0x8B, 0x02, 0x00, 0x40, 0x0D, 0x03, 0x00, 0x15, 0x16, 0x05, 0x00,
    0x1E, 0x24, 0x07, 0x07, 0x00, 0x00, 0x0A, 0xA0, 0x05,
    0x00, 0x00, 0x78, 0x69, 0x00, 0x00, 0x78, 0x69, 0x00, 0x80, 0x70, 0x00,
    0x15, 0x16, 0x05, 0x00, 0x01,
    0x15, 0x16, 0x05, 0x00,
    0x06, 0x24, 0x0D, 0x01, 0x01, 0x01,
    // EP 0x83 Bulk IN (512 B)
    0x07, 0x05, 0x83, 0x02, 0x00, 0x02, 0x00,
    // UAC 1.0 IF 2..3 + EP 0x82
    0x08, 0x0B, 0x02, 0x02, 0x01, 0x01, 0x00, 0x04,
    0x09, 0x04, 0x02, 0x00, 0x00, 0x01, 0x01, 0x00, 0x04,
    0x09, 0x24, 0x01, 0x00, 0x01, 0x28, 0x00, 0x01, 0x03,
    0x0C, 0x24, 0x02, 0x01, 0x02, 0x06, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00,
    0x0A, 0x24, 0x06, 0x02, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00,
    0x09, 0x24, 0x03, 0x03, 0x01, 0x01, 0x00, 0x02, 0x00,
    0x09, 0x04, 0x03, 0x00, 0x00, 0x01, 0x02, 0x00, 0x04,
    0x09, 0x04, 0x03, 0x01, 0x01, 0x01, 0x02, 0x00, 0x04,
    0x07, 0x24, 0x01, 0x03, 0x00, 0x01, 0x00,
    0x0B, 0x24, 0x02, 0x01, 0x02, 0x02, 0x10, 0x01, 0x80, 0xBB, 0x00,
    0x09, 0x05, 0x82, 0x0D, 0xC0, 0x00, 0x04, 0x00, 0x00,
    0x07, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00,
    // IF 4 HID + EP 0x84
    0x09, 0x04, 0x04, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00,
    0x09, 0x21, 0x10, 0x01, 0x21, 0x01, 0x22, 0x17, 0x00,
    0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x08,
];

#[derive(Debug, Clone, Copy)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub const fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub const fn range_u64(&mut self, lo: u64, hi_inclusive: u64) -> u64 {
        let span = hi_inclusive - lo + 1;
        lo + (self.next_u64() % span)
    }

    pub const fn choice3(&mut self) -> u8 {
        (self.next_u64() % 3) as u8
    }
}

#[inline]
pub fn r16(buf: &[u8], addr: usize) -> u16 {
    u16::from_le_bytes([buf[addr], buf[addr + 1]])
}

#[inline]
pub fn r16_be(buf: &[u8], addr: usize) -> u16 {
    u16::from_be_bytes([buf[addr], buf[addr + 1]])
}

#[inline]
pub fn r24(buf: &[u8], addr: usize) -> u32 {
    u32::from(buf[addr]) | (u32::from(buf[addr + 1]) << 8) | (u32::from(buf[addr + 2]) << 16)
}

#[inline]
pub fn get_le32(buf: &[u8], addr: usize) -> u32 {
    u32::from_le_bytes([buf[addr], buf[addr + 1], buf[addr + 2], buf[addr + 3]])
}

#[inline]
pub fn put_le32(buf: &mut [u8], addr: usize, val: u32) {
    buf[addr..addr + 4].copy_from_slice(&val.to_le_bytes());
}

pub fn utf16_desc(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.push(0);
    out.push(0x03);
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out[0] = out.len() as u8;
    out
}

pub const fn gd(dtype: u8, idx: u8, length: u16, lang: u16) -> [u8; 8] {
    [
        0x80,
        0x06,
        idx,
        dtype,
        (lang & 0xFF) as u8,
        (lang >> 8) as u8,
        (length & 0xFF) as u8,
        (length >> 8) as u8,
    ]
}

pub fn hid_set(wval: u16, iface: u8, payload: &[u8]) -> ([u8; 8], Vec<u8>) {
    let len = payload.len() as u16;
    let setup = [
        0x21,
        0x09,
        (wval & 0xFF) as u8,
        (wval >> 8) as u8,
        iface,
        0x00,
        (len & 0xFF) as u8,
        (len >> 8) as u8,
    ];
    (setup, payload.to_vec())
}

pub const fn hid_get(wval: u16, iface: u8, length: u16) -> [u8; 8] {
    [
        0xA1,
        0x01,
        (wval & 0xFF) as u8,
        (wval >> 8) as u8,
        iface,
        0x00,
        (length & 0xFF) as u8,
        (length >> 8) as u8,
    ]
}

pub const fn uvc_get(req: u8, cs: u8, entity: u8, iface: u8, length: u16, wval_lo: u8) -> [u8; 8] {
    [
        0xA1,
        req,
        wval_lo,
        cs,
        iface,
        entity,
        (length & 0xFF) as u8,
        (length >> 8) as u8,
    ]
}

pub fn uvc_set(cs: u8, entity: u8, iface: u8, payload: &[u8], wval_lo: u8) -> ([u8; 8], Vec<u8>) {
    let len = payload.len() as u16;
    let setup = [
        0x21,
        0x01,
        wval_lo,
        cs,
        iface,
        entity,
        (len & 0xFF) as u8,
        (len >> 8) as u8,
    ];
    (setup, payload.to_vec())
}

pub const fn uac_get(req: u8, cs: u8, entity: u8, iface: u8, length: u16, ch: u8) -> [u8; 8] {
    [
        0xA1,
        req,
        ch,
        cs,
        iface,
        entity,
        (length & 0xFF) as u8,
        (length >> 8) as u8,
    ]
}

pub fn uac_set(cs: u8, entity: u8, payload: &[u8], iface: u8, ch: u8) -> ([u8; 8], Vec<u8>) {
    let len = payload.len() as u16;
    let setup = [
        0x21,
        0x01,
        ch,
        cs,
        iface,
        entity,
        (len & 0xFF) as u8,
        (len >> 8) as u8,
    ];
    (setup, payload.to_vec())
}

pub const fn set_if_req(iface: u8, alt: u16) -> [u8; 8] {
    [
        0x01,
        0x0B,
        (alt & 0xFF) as u8,
        (alt >> 8) as u8,
        iface,
        0x00,
        0x00,
        0x00,
    ]
}

pub const fn get_if_req(iface: u8) -> [u8; 8] {
    [0x81, 0x0A, 0x00, 0x00, iface, 0x00, 0x01, 0x00]
}

pub fn make_vs_probe(fmt: u8, frame: u8, interval: u32, hint: u16) -> [u8; 26] {
    let mut buf = [0u8; 26];
    buf[0..2].copy_from_slice(&hint.to_le_bytes());
    buf[2] = fmt;
    buf[3] = frame;
    buf[4..8].copy_from_slice(&interval.to_le_bytes());
    buf
}

pub fn make_vs_probe_q(fmt: u8, frame: u8, interval: u32, quality: u16) -> [u8; 26] {
    let mut buf = make_vs_probe(fmt, frame, interval, 0);
    buf[14..16].copy_from_slice(&quality.to_le_bytes());
    buf
}

pub fn parse_tlv(desc: &[u8]) -> Result<Vec<(usize, Vec<u8>)>, EmuError> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < desc.len() {
        let len = usize::from(desc[pos]);
        if len < 2 || pos + len > desc.len() {
            return Err(EmuError::Assertion(format!(
                "malformed USB TLV at offset {pos}: bLength={len} total={}",
                desc.len()
            )));
        }
        out.push((pos, desc[pos..pos + len].to_vec()));
        pos += len;
    }
    Ok(out)
}

pub fn encode_str_slot(text: Option<&str>) -> [u8; 16] {
    let mut slot = [0xFFu8; 16];
    if let Some(s) = text {
        let bytes = s.as_bytes();
        let n = bytes.len().min(15);
        slot[0] = (n + 1) as u8;
        slot[1..1 + n].copy_from_slice(&bytes[..n]);
    }
    slot
}

pub fn make_synth_v2_flash(video: &str, audio: &str, serial: [u8; 8]) -> Vec<u8> {
    let mut buf = vec![0xFFu8; 0x10000];
    buf[0..2].copy_from_slice(&[0x3C, 0xC3]);
    buf[2..4].copy_from_slice(&0xC000u16.to_be_bytes());
    buf[4..6].copy_from_slice(&0xFFFFu16.to_be_bytes());
    buf[6..8].copy_from_slice(&0xFFFFu16.to_be_bytes());
    buf[8] = 0x80;
    buf[9..12].copy_from_slice(&[0, 0, 0]);
    buf[12..16].copy_from_slice(&[26, 11, 24, 0]);
    buf[16..32].copy_from_slice(&encode_str_slot(Some(video)));
    buf[32..48].copy_from_slice(&encode_str_slot(Some(audio)));
    buf[0x0FC40..0x0FC48].copy_from_slice(&serial);
    buf
}

pub fn make_default_synth_v2_flash() -> Vec<u8> {
    make_synth_v2_flash("Open2131", "Open2131", [1, 2, 3, 4, 5, 6, 7, 8])
}

pub fn make_flash_with_serial(v3: bool) -> Vec<u8> {
    let mut buf = vec![0xFFu8; 0x20000];
    if v3 {
        buf[0x18040..0x18050].copy_from_slice(b"9999888877776666");
    } else {
        buf[0x0FC40..0x0FC48].copy_from_slice(&[9, 8, 7, 6, 5, 4, 3, 2]);
    }
    buf
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HdmiModeSpec {
    pub src_detect: u8,
    pub avi_rcv: bool,
    pub regs: Vec<(u16, u32)>,
}

impl HdmiModeSpec {
    pub fn with_overrides(&self, avi_rcv: bool, overrides: &[(u16, u32)]) -> Self {
        let mut regs = self.regs.clone();
        for &(addr, val) in overrides {
            if let Some(slot) = regs.iter_mut().find(|(a, _)| *a == addr) {
                slot.1 = val;
            } else {
                regs.push((addr, val));
            }
        }
        Self {
            src_detect: self.src_detect,
            avi_rcv,
            regs,
        }
    }
}

pub fn hdmi_mode(name: &str) -> Option<HdmiModeSpec> {
    let spec = match name {
        "1080p60_rgb" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: true,
            regs: vec![
                (0xE09C, 0x00026301),
                (0xE0BC, 0x40000300),
                (0xE148, 0x16380000),
                (0xE14C, 0x08980000),
                (0xE15C, 0x000006E8),
                (0xE160, 0x00061A80),
                (0xE168, 0x00000438),
                (0xE170, 0x00000465),
                (0xE180, 0x00001107),
                (0xE184, 0x01180780),
                (0xE188, 0x002C0058),
                (0xE18C, 0x002D0438),
                (0xE190, 0x00050004),
                (0xE194, 0x00000024),
                (0xE198, 0x01180780),
                (0xE19C, 0x002C0058),
                (0xE360, 0x00000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x1008A800),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        "720p60_dvi" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: false,
            regs: vec![
                (0xE09C, 0x00023181),
                (0xE0BC, 0x40000300),
                (0xE148, 0x21550000),
                (0xE14C, 0x06720000),
                (0xE15C, 0x00000A6A),
                (0xE160, 0x00061A80),
                (0xE168, 0x000002D0),
                (0xE170, 0x000002EE),
                (0xE180, 0x00001107),
                (0xE184, 0x01720500),
                (0xE188, 0x0028006E),
                (0xE18C, 0x001E02D0),
                (0xE190, 0x00050005),
                (0xE194, 0x00000014),
                (0xE198, 0x01720500),
                (0xE19C, 0x0028006E),
                (0xE360, 0x10000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000000),
                (0xE3A4, 0x0400A840),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        "4k30_y444" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: true,
            regs: vec![
                (0xE09C, 0x0002C602),
                (0xE0BC, 0x40000300),
                (0xE148, 0x16380000),
                (0xE14C, 0x11300000),
                (0xE15C, 0x00000DD0),
                (0xE160, 0x000C3500),
                (0xE168, 0x00000870),
                (0xE170, 0x000008CA),
                (0xE180, 0x00001107),
                (0xE184, 0x02300F00),
                (0xE188, 0x005800B0),
                (0xE18C, 0x005A0870),
                (0xE190, 0x000A0008),
                (0xE194, 0x00000048),
                (0xE198, 0x02300F00),
                (0xE19C, 0x005800B0),
                (0xE360, 0x00000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x5F00A840),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        "4k60_y420" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: true,
            regs: vec![
                (0xE09C, 0x0002C602),
                (0xE0BC, 0x40000300),
                (0xE148, 0x0B1C0000),
                (0xE14C, 0x08980000),
                (0xE15C, 0x000006E8),
                (0xE160, 0x00061A80),
                (0xE168, 0x00000870),
                (0xE170, 0x000008CA),
                (0xE180, 0x00001107),
                (0xE184, 0x01180780),
                (0xE188, 0x002C0058),
                (0xE18C, 0x005A0870),
                (0xE190, 0x000A0008),
                (0xE194, 0x00000048),
                (0xE198, 0x01180780),
                (0xE19C, 0x002C0058),
                (0xE360, 0x00000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x6100A860),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        "480p60_rgb" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: true,
            regs: vec![
                (0xE09C, 0x00021200),
                (0xE0BC, 0x40000300),
                (0xE148, 0x2FA00000),
                (0xE14C, 0x035A0000),
                (0xE15C, 0x000006E8),
                (0xE160, 0x00061A80),
                (0xE168, 0x000001E0),
                (0xE170, 0x0000020D),
                (0xE180, 0x00001107),
                (0xE184, 0x00DA0280),
                (0xE188, 0x003E0010),
                (0xE18C, 0x002D01E0),
                (0xE190, 0x00060009),
                (0xE194, 0x0000001E),
                (0xE198, 0x00DA0280),
                (0xE19C, 0x003E0010),
                (0xE360, 0x00000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x0108A800),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        "720p60_hdmi" => hdmi_mode("720p60_dvi")?.with_overrides(
            true,
            &[
                (0xE360, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x0408A800),
            ],
        ),
        "1440p60_rgb" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: true,
            regs: vec![
                (0xE09C, 0x0002A0F0),
                (0xE0BC, 0x40000300),
                (0xE148, 0x10B00000),
                (0xE14C, 0x0AA00000),
                (0xE15C, 0x000006E8),
                (0xE160, 0x00061A80),
                (0xE168, 0x000005A0),
                (0xE170, 0x000005CE),
                (0xE180, 0x00001107),
                (0xE184, 0x00A00A00),
                (0xE188, 0x00200030),
                (0xE18C, 0x002E05A0),
                (0xE190, 0x00050003),
                (0xE194, 0x00000026),
                (0xE198, 0x00A00A00),
                (0xE19C, 0x00200030),
                (0xE360, 0x00000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x0008A800),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        "1366x768_hi_clk" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: true,
            regs: vec![
                (0xE09C, 0x00027800),
                (0xE0BC, 0x40000300),
                (0xE148, 0x1F500000),
                (0xE14C, 0x07000000),
                (0xE15C, 0x000006E8),
                (0xE160, 0x00061A80),
                (0xE168, 0x00000300),
                (0xE170, 0x0000031E),
                (0xE180, 0x00001107),
                (0xE184, 0x01AA0556),
                (0xE188, 0x008F0046),
                (0xE18C, 0x001E0300),
                (0xE190, 0x00030003),
                (0xE194, 0x00000018),
                (0xE198, 0x01AA0556),
                (0xE19C, 0x008F0046),
                (0xE360, 0x00000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x0008A800),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        "4k30_y444_vsif" => hdmi_mode("4k30_y444")?.with_overrides(
            true,
            &[
                (0xE3E0, 0x4900_0C03),
                (0xE3E4, 0x0000_0005),
                (0xE368, 0x0000_0120),
                (0xEF80, 0x0000_8000),
            ],
        ),
        "1080p5994_rgb" => hdmi_mode("1080p60_rgb")?.with_overrides(
            true,
            &[
                (0xE09C, 0x000262CD),
                (0xE148, 0x163E0000),
                (0xE160, 0x00061C10),
            ],
        ),
        "1080p50_rgb" => hdmi_mode("1080p60_rgb")?.with_overrides(
            true,
            &[
                (0xE148, 0x1AAA0000),
                (0xE14C, 0x0A500000),
                (0xE160, 0x00075300),
                (0xE184, 0x02D00780),
                (0xE188, 0x002C0210),
                (0xE198, 0x02D00780),
                (0xE19C, 0x002C0210),
                (0xE3A4, 0x1F08A800),
            ],
        ),
        "1600x1200p60_rgb" => HdmiModeSpec {
            src_detect: 0x01,
            avi_rcv: true,
            regs: vec![
                (0xE09C, 0x00026BF9),
                (0xE0BC, 0x40000300),
                (0xE148, 0x14000000),
                (0xE14C, 0x08700000),
                (0xE15C, 0x00000640),
                (0xE160, 0x00061A80),
                (0xE168, 0x000004B0),
                (0xE170, 0x000004E2),
                (0xE180, 0x00001107),
                (0xE184, 0x02300640),
                (0xE188, 0x00C00040),
                (0xE18C, 0x003204B0),
                (0xE190, 0x00030001),
                (0xE194, 0x0000002E),
                (0xE198, 0x02300640),
                (0xE19C, 0x00C00040),
                (0xE360, 0x00000000),
                (0xE368, 0x00000000),
                (0xE380, 0x00000000),
                (0xE3A0, 0x00000D02),
                (0xE3A4, 0x0008A800),
                (0xE824, 0x80000000),
                (0xE828, 0x80008000),
            ],
        },
        _ => return None,
    };
    Some(spec)
}

// ITU-T T.81 Annex K reference tables (zigzag order, matches src/mjpeg.c).
#[rustfmt::skip]
const K1_ZIGZAG: [u32; 64] = [
    16, 11, 12, 14, 12, 10, 16, 14,
    13, 14, 18, 17, 16, 19, 24, 40,
    26, 24, 22, 22, 24, 49, 35, 37,
    29, 40, 58, 51, 61, 60, 57, 51,
    56, 55, 64, 72, 92, 78, 64, 68,
    87, 69, 55, 56, 80, 109, 81, 87,
    95, 98, 103, 104, 103, 62, 77, 113,
    121, 112, 100, 120, 92, 101, 103, 99,
];

#[rustfmt::skip]
const K2_ZIGZAG16: [u32; 16] = [
    17, 18, 18, 24, 21, 24, 47, 26,
    26, 47, 99, 66, 56, 66, 99, 99,
];

pub fn expected_qtab_row(q: u32) -> [u8; 128] {
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let qv = |v: u32| -> u8 { ((v * scale + 50) / 100).clamp(1, 255) as u8 };
    let mut out = [0u8; 128];
    for i in 0..64 {
        out[i] = qv(K1_ZIGZAG[i]);
    }
    out[64] = 0x01;
    for i in 0..63 {
        let base = if i < 16 { K2_ZIGZAG16[i] } else { 99 };
        out[65 + i] = qv(base);
    }
    out
}

#[rustfmt::skip]
const LUMA_RASTER_BASE: [u32; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61,
    12, 12, 14, 19, 26, 58, 60, 55,
    14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77,
    24, 35, 55, 64, 81, 104, 113, 92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103, 99,
];

#[rustfmt::skip]
const CHROMA_RASTER_BASE: [u32; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99,
    18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
];

pub fn expected_qtab_raster_row(idx: usize) -> [u8; 128] {
    let qscale = |vals: &[u32; 64], q: u32, dst: &mut [u8]| {
        let s = if q < 50 { 5000 / q } else { 200 - 2 * q };
        for (i, &v) in vals.iter().enumerate() {
            dst[i] = ((v * s + 50) / 100).clamp(1, 255) as u8;
        }
    };
    let mut out = [0u8; 128];
    if idx == 0 {
        qscale(&LUMA_RASTER_BASE, 90, &mut out[..64]);
        qscale(&CHROMA_RASTER_BASE, 80, &mut out[64..128]);
    } else {
        let q = [80u32, 65, 50][idx - 1];
        qscale(&LUMA_RASTER_BASE, q, &mut out[..64]);
        qscale(&CHROMA_RASTER_BASE, q, &mut out[64..128]);
    }
    out
}

pub fn edid_fix_checksum(mut blk: [u8; 128]) -> [u8; 128] {
    let sum: u8 = blk[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    blk[127] = 0u8.wrapping_sub(sum);
    blk
}

#[derive(Debug, Clone, Copy)]
pub struct BaseEdidParams {
    pub ext_count: u8,
    pub dtd_clk_10khz: u16,
    pub h_act: u16,
    pub h_blk: u16,
    pub v_act: u16,
    pub v_blk: u16,
    pub h_fp: u16,
    pub h_sync: u16,
    pub v_fp: u16,
    pub v_sync: u16,
    pub max_pclk_10mhz: u8,
}

impl Default for BaseEdidParams {
    fn default() -> Self {
        Self {
            ext_count: 1,
            dtd_clk_10khz: 14850,
            h_act: 1920,
            h_blk: 280,
            v_act: 1080,
            v_blk: 45,
            h_fp: 88,
            h_sync: 44,
            v_fp: 4,
            v_sync: 5,
            max_pclk_10mhz: 30,
        }
    }
}

pub fn build_base_edid_block0(p: BaseEdidParams) -> [u8; 128] {
    let mut b = [0u8; 128];
    b[0..8].copy_from_slice(&EDID_HEADER);
    b[8..18].copy_from_slice(&[0x52, 0x74, 0x34, 0x12, 0x00, 0x00, 0x00, 0x00, 0x01, 0x23]);
    b[18..20].copy_from_slice(&[0x01, 0x03]);
    b[20] = 0x80;
    b[21] = 0x3C;
    b[22] = 0x22;
    b[23] = 0x78;
    b[24] = 0x0E;
    b[25..35].copy_from_slice(&[0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54]);
    b[35..38].copy_from_slice(&[0x21, 0x08, 0x00]);
    b[38..54].fill(0x01);

    b[54..56].copy_from_slice(&p.dtd_clk_10khz.to_le_bytes());
    b[56] = (p.h_act & 0xFF) as u8;
    b[57] = (p.h_blk & 0xFF) as u8;
    b[58] = (((p.h_act >> 4) & 0xF0) | ((p.h_blk >> 8) & 0x0F)) as u8;
    b[59] = (p.v_act & 0xFF) as u8;
    b[60] = (p.v_blk & 0xFF) as u8;
    b[61] = (((p.v_act >> 4) & 0xF0) | ((p.v_blk >> 8) & 0x0F)) as u8;
    b[62] = (p.h_fp & 0xFF) as u8;
    b[63] = (p.h_sync & 0xFF) as u8;
    b[64] = (((p.v_fp & 0x0F) << 4) | (p.v_sync & 0x0F)) as u8;
    b[65] = ((((p.h_fp >> 8) & 3) << 6)
        | (((p.h_sync >> 8) & 3) << 4)
        | (((p.v_fp >> 4) & 3) << 2)
        | ((p.v_sync >> 4) & 3)) as u8;
    b[66] = 0x58;
    b[67] = 0x54;
    b[68] = 0x21;
    b[69] = 0x00;
    b[70] = 0x00;
    b[71] = 0x1E;

    b[72..90].copy_from_slice(&[
        0x00,
        0x00,
        0x00,
        0xFD,
        0x00,
        24,
        75,
        15,
        135,
        p.max_pclk_10mhz,
        0x00,
        0x0A,
        0x20,
        0x20,
        0x20,
        0x20,
        0x20,
        0x20,
    ]);
    b[90..95].copy_from_slice(&[0x00, 0x00, 0x00, 0xFC, 0x00]);
    b[95..108].copy_from_slice(b"Test Sink\n   ");
    b[108..113].copy_from_slice(&[0x00, 0x00, 0x00, 0x10, 0x00]);
    b[126] = p.ext_count;
    edid_fix_checksum(b)
}

pub fn build_dirty_hdmi20_edid_256() -> Vec<u8> {
    let blk0 = build_base_edid_block0(BaseEdidParams {
        ext_count: 1,
        dtd_clk_10khz: 59400,
        h_act: 3840,
        h_blk: 560,
        v_act: 2160,
        v_blk: 90,
        h_fp: 176,
        h_sync: 88,
        v_fp: 8,
        v_sync: 10,
        max_pclk_10mhz: 60,
    });
    let mut cta = [0u8; 128];
    cta[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xF1]);
    let mut pos = 4usize;
    let blocks: &[&[u8]] = &[
        &[0x45, 97, 96, 95, 16, 4],
        &[0x29, 0x0F, 0x7F, 0x07, 0x15, 0x07, 0x50, 0x09, 0x7F, 0x07],
        &[0x83, 0x0F, 0x00, 0x00],
        &[0x67, 0x03, 0x0C, 0x00, 0x10, 0x00, 0x00, 0x44],
        &[0x67, 0xD8, 0x5D, 0xC4, 0x01, 0x78, 0x80, 0x00],
        &[0xE2, 0x0F, 0x03],
        &[0xE2, 0x00, 0x8A],
    ];
    for blk in blocks {
        cta[pos..pos + blk.len()].copy_from_slice(blk);
        pos += blk.len();
    }
    cta[2] = pos as u8;
    cta[pos..pos + 18].copy_from_slice(&blk0[54..72]);
    let blk1 = edid_fix_checksum(cta);

    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&blk0);
    out.extend_from_slice(&blk1);
    out
}

pub fn build_dirty_svd_edid_256() -> Vec<u8> {
    let mut blk0 = build_base_edid_block0(BaseEdidParams::default());
    /* VIC 64 (SVD 192) is 100 Hz; keep Monitor Ranges >= 100 Hz for edid-decode. */
    blk0[78] = 100;
    let blk0 = edid_fix_checksum(blk0);
    let mut cta = [0u8; 128];
    cta[0..4].copy_from_slice(&[0x02, 0x03, 0x00, 0xF1]);
    let mut pos = 4usize;
    let blocks: &[&[u8]] = &[
        &[
            0x4F, 0x80, 91, 92, 114, 117, 118, 120, 121, 193, 194, 219, 192, 97, 16, 4,
        ],
        &[0x23, 0x09, 0x7F, 0x07],
        &[0x83, 0x0F, 0x00, 0x00],
        &[0x65, 0x03, 0x0C, 0x00, 0x10, 0x00],
    ];
    for blk in blocks {
        cta[pos..pos + blk.len()].copy_from_slice(blk);
        pos += blk.len();
    }
    cta[2] = pos as u8;
    cta[pos..pos + 18].copy_from_slice(&blk0[54..72]);
    let blk1 = edid_fix_checksum(cta);

    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&blk0);
    out.extend_from_slice(&blk1);
    out
}

pub fn build_eddc_blockmap_384() -> Vec<u8> {
    let dirty = build_dirty_hdmi20_edid_256();
    let mut b0 = [0u8; 128];
    b0.copy_from_slice(&dirty[..128]);
    b0[126] = 2;
    let blk0 = edid_fix_checksum(b0);

    let mut bmap = [0u8; 128];
    bmap[0] = 0xF0;
    bmap[1] = 0x02;
    let blk1 = edid_fix_checksum(bmap);

    let mut out = Vec::with_capacity(384);
    out.extend_from_slice(&blk0);
    out.extend_from_slice(&blk1);
    out.extend_from_slice(&dirty[128..256]);
    out
}

pub fn build_dvi_edid_128() -> Vec<u8> {
    build_base_edid_block0(BaseEdidParams {
        ext_count: 0,
        dtd_clk_10khz: 14850,
        max_pclk_10mhz: 17,
        ..BaseEdidParams::default()
    })
    .to_vec()
}

pub fn resolve_fw_dir(fw_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(d) = fw_dir {
        if d.join("data/edid_fallback.json").is_file() {
            return Some(d.to_path_buf());
        }
        if d.join("firmware/data/edid_fallback.json").is_file() {
            return Some(d.join("firmware"));
        }
        return Some(d.to_path_buf());
    }
    let cwd = env::current_dir().ok()?;
    let parent = cwd.parent().map(Path::to_path_buf);
    let mut cands = vec![cwd.join("firmware"), cwd.clone()];
    if let Some(p) = parent {
        cands.push(p.join("firmware"));
        cands.push(p);
    }
    cands
        .into_iter()
        .find(|cand| cand.join("src/edid.c").is_file())
}

#[derive(Deserialize)]
struct EdidFallbackSpec {
    base: EdidBaseSpec,
    cta861: EdidCtaSpec,
}

#[derive(Deserialize)]
struct EdidDtdSpec {
    pixclk_10k: u16,
    hactive: u16,
    hblank: u16,
    vactive: u16,
    vblank: u16,
    hsync_ofs: u16,
    hsync_w: u16,
    vsync_ofs: u8,
    vsync_w: u8,
    hsize_mm: u16,
    vsize_mm: u16,
    hborder: u8,
    vborder: u8,
    flags: u8,
}

#[derive(Deserialize)]
struct EdidRangeSpec {
    v_min_hz: u8,
    v_max_hz: u8,
    h_min_khz: u8,
    h_max_khz: u8,
    max_pixclk_10mhz: u8,
}

#[derive(Deserialize)]
struct EdidBaseSpec {
    manufacturer: String,
    product_code: u16,
    serial: u32,
    week: u8,
    year: u16,
    edid_version: [u8; 2],
    video_input_def: u8,
    max_h_cm: u8,
    max_v_cm: u8,
    gamma_raw: u8,
    feature_support: u8,
    chromaticity: [u8; 10],
    established_timings: [u8; 3],
    standard_timings: Vec<[u8; 2]>,
    dtd_1080p60: EdidDtdSpec,
    range_limits: EdidRangeSpec,
    monitor_name: String,
    extensions: u8,
}

#[derive(Deserialize)]
struct EdidAudioSpec {
    max_channels: u8,
    sample_rates_mask: u8,
    sample_rates_mask_v3: Option<u8>,
    bit_depths_mask: u8,
    speaker_alloc: u8,
}

#[derive(Deserialize)]
struct EdidCtaSpec {
    revision: u8,
    flags: u8,
    vics: Vec<u8>,
    lpcm_audio_2ch: EdidAudioSpec,
    hdmi14_vsdb: Vec<u8>,
    extra_data_blocks: Vec<Vec<u8>>,
    dtd_1440p60: EdidDtdSpec,
    dtd_1440p30: Option<EdidDtdSpec>,
}

fn push_dtd(out: &mut Vec<u8>, d: &EdidDtdSpec) {
    out.extend_from_slice(&[
        (d.pixclk_10k & 0xFF) as u8,
        (d.pixclk_10k >> 8) as u8,
        (d.hactive & 0xFF) as u8,
        (d.hblank & 0xFF) as u8,
        (((d.hactive >> 8) as u8) << 4) | ((d.hblank >> 8) as u8 & 0x0F),
        (d.vactive & 0xFF) as u8,
        (d.vblank & 0xFF) as u8,
        (((d.vactive >> 8) as u8) << 4) | ((d.vblank >> 8) as u8 & 0x0F),
        (d.hsync_ofs & 0xFF) as u8,
        (d.hsync_w & 0xFF) as u8,
        ((d.vsync_ofs & 0x0F) << 4) | (d.vsync_w & 0x0F),
        (((d.hsync_ofs >> 8) as u8) << 6)
            | (((d.hsync_w >> 8) as u8 & 0x03) << 4)
            | (((d.vsync_ofs >> 4) & 0x03) << 2)
            | ((d.vsync_w >> 4) & 0x03),
        (d.hsize_mm & 0xFF) as u8,
        (d.vsize_mm & 0xFF) as u8,
        (((d.hsize_mm >> 8) as u8) << 4) | ((d.vsize_mm >> 8) as u8 & 0x0F),
        d.hborder,
        d.vborder,
        d.flags,
    ]);
}

fn edid_checksum(blk127: &[u8]) -> u8 {
    let sum: u8 = blk127.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    0u8.wrapping_sub(sum)
}

pub fn load_edid_ref(fw_dir: Option<&Path>) -> Result<Vec<u8>, EmuError> {
    load_edid_ref_for(fw_dir, false)
}

pub fn load_edid_ref_for(fw_dir: Option<&Path>, s_series: bool) -> Result<Vec<u8>, EmuError> {
    let dir = resolve_fw_dir(fw_dir).ok_or_else(|| {
        EmuError::Assertion("could not locate data/edid_fallback.json (pass --fw-dir)".into())
    })?;
    let path = dir.join("data/edid_fallback.json");
    let text = fs::read_to_string(&path).map_err(|source| EmuError::IoPath {
        path: path.clone(),
        source,
    })?;
    let spec: EdidFallbackSpec = serde_json::from_str(&text)
        .map_err(|e| EmuError::Assertion(format!("invalid {}: {e}", path.display())))?;

    let mfg = spec.base.manufacturer.as_bytes();
    if mfg.len() != 3 || !mfg.iter().all(u8::is_ascii_uppercase) {
        return Err(EmuError::Assertion("invalid EDID manufacturer ID".into()));
    }
    let pnp = ((u16::from(mfg[0] - 0x40)) << 10)
        | ((u16::from(mfg[1] - 0x40)) << 5)
        | u16::from(mfg[2] - 0x40);

    let mut blk0 = Vec::with_capacity(128);
    blk0.extend_from_slice(&EDID_HEADER);
    blk0.extend_from_slice(&pnp.to_be_bytes());
    blk0.extend_from_slice(&spec.base.product_code.to_le_bytes());
    blk0.extend_from_slice(&spec.base.serial.to_le_bytes());
    blk0.push(spec.base.week);
    blk0.push((spec.base.year.saturating_sub(1990)) as u8);
    blk0.extend_from_slice(&spec.base.edid_version);
    blk0.extend_from_slice(&[
        spec.base.video_input_def,
        spec.base.max_h_cm,
        spec.base.max_v_cm,
        spec.base.gamma_raw,
        spec.base.feature_support,
    ]);
    blk0.extend_from_slice(&spec.base.chromaticity);
    blk0.extend_from_slice(&spec.base.established_timings);
    for pair in &spec.base.standard_timings {
        blk0.extend_from_slice(pair);
    }
    for _ in spec.base.standard_timings.len()..8 {
        blk0.extend_from_slice(&[0x01, 0x01]);
    }
    push_dtd(&mut blk0, &spec.base.dtd_1080p60);
    let rl = &spec.base.range_limits;
    blk0.extend_from_slice(&[
        0x00,
        0x00,
        0x00,
        0xFD,
        0x00,
        rl.v_min_hz,
        rl.v_max_hz,
        rl.h_min_khz,
        rl.h_max_khz,
        rl.max_pixclk_10mhz,
        0x00,
        0x0A,
        0x20,
        0x20,
        0x20,
        0x20,
        0x20,
        0x20,
    ]);
    let name_bytes = spec.base.monitor_name.as_bytes();
    blk0.extend_from_slice(&[0x00, 0x00, 0x00, 0xFC, 0x00]);
    let mut name_pad = [b' '; 13];
    let n = name_bytes.len().min(13);
    name_pad[..n].copy_from_slice(&name_bytes[..n]);
    if n < 13 {
        name_pad[n] = 0x0A;
    }
    blk0.extend_from_slice(&name_pad);
    blk0.extend_from_slice(&[0x00, 0x00, 0x00, 0x10]);
    blk0.resize(blk0.len() + 14, 0x00);
    blk0.push(spec.base.extensions);
    blk0.push(edid_checksum(&blk0));

    let cta = &spec.cta861;
    let aud = &cta.lpcm_audio_2ch;
    let mut dbc = Vec::new();
    dbc.push((2u8 << 5) | (cta.vics.len() as u8));
    dbc.extend_from_slice(&cta.vics);
    let sad_b0 = (1u8 << 3) | ((aud.max_channels.saturating_sub(1)) & 0x07);
    let sr_mask = if s_series {
        aud.sample_rates_mask_v3.unwrap_or(aud.sample_rates_mask)
    } else {
        aud.sample_rates_mask
    };
    dbc.extend_from_slice(&[(1u8 << 5) | 3, sad_b0, sr_mask, aud.bit_depths_mask]);
    dbc.extend_from_slice(&[(4u8 << 5) | 3, aud.speaker_alloc, 0x00, 0x00]);
    dbc.push((3u8 << 5) | ((1 + cta.hdmi14_vsdb.len()) as u8));
    dbc.push(0x03);
    dbc.extend_from_slice(&cta.hdmi14_vsdb);
    for raw in &cta.extra_data_blocks {
        dbc.extend_from_slice(raw);
    }

    let mut blk1 = Vec::with_capacity(128);
    blk1.extend_from_slice(&[0x02, cta.revision, (4 + dbc.len()) as u8, cta.flags]);
    blk1.extend_from_slice(&dbc);
    push_dtd(&mut blk1, &cta.dtd_1440p60);
    if let Some(ref d30) = cta.dtd_1440p30 {
        push_dtd(&mut blk1, d30);
    }
    blk1.resize(127, 0x00);
    blk1.push(edid_checksum(&blk1));

    let mut vals = Vec::with_capacity(256);
    vals.extend_from_slice(&blk0);
    vals.extend_from_slice(&blk1);
    if vals.len() != 256
        || vals[..8] != EDID_HEADER
        || !block_checksum_valid(&vals[..128])
        || !block_checksum_valid(&vals[128..256])
    {
        return Err(EmuError::Assertion(
            "generated fallback EDID invalid".into(),
        ));
    }
    Ok(vals)
}

pub fn run_edid_decode_check(
    edid_bytes: &[u8],
    label: &str,
    forbid_warnings: bool,
) -> Result<String, EmuError> {
    let mut child = Command::new("edid-decode")
        .arg("--check")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            EmuError::Assertion(format!("failed to spawn edid-decode for {label}: {e}"))
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(edid_bytes)?;
    }
    let out = child.wait_with_output()?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        return Err(EmuError::Assertion(format!(
            "edid-decode --check failed for {label} (rc={:?}):\n{combined}",
            out.status.code()
        )));
    }
    if !combined.contains("EDID conformity: PASS") {
        return Err(EmuError::Assertion(format!(
            "edid-decode conformity failed for {label}:\n{combined}"
        )));
    }
    if combined.contains("Failures:") {
        return Err(EmuError::Assertion(format!(
            "edid-decode reported Failures for {label}:\n{combined}"
        )));
    }
    if forbid_warnings && combined.contains("Warnings:") {
        return Err(EmuError::Assertion(format!(
            "edid-decode reported Warnings for {label}:\n{combined}"
        )));
    }
    Ok(combined)
}

pub fn find_ms213x(fw_dir: Option<&Path>) -> Option<PathBuf> {
    if let Ok(p) = env::var("MS213XTOOL").or_else(|_| env::var("MS213X")) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe_name = if cfg!(windows) {
        "ms213xtool.exe"
    } else {
        "ms213xtool"
    };
    if let Some(fd) = resolve_fw_dir(fw_dir) {
        let roots: Vec<&Path> = std::iter::once(fd.as_path()).chain(fd.parent()).collect();
        for root in roots {
            for rel in [
                format!("host/target/debug/{exe_name}"),
                format!("host/target/release/{exe_name}"),
                format!("build/{exe_name}"),
                format!("build/host/{exe_name}"),
            ] {
                let cand = root.join(rel);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    if let Ok(path_env) = env::var("PATH") {
        for dir in env::split_paths(&path_env) {
            let cand = dir.join(exe_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn find_s51() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["s51.exe", "ucsim_51.exe"]
    } else {
        &["s51", "ucsim_51"]
    };
    if let Ok(path_env) = env::var("PATH") {
        for name in names {
            for dir in env::split_paths(&path_env) {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

pub fn code_cap_flags(code: &[u8]) -> Option<u8> {
    let lim = code.len().min(0x10000);
    let mut pos = 0usize;
    while pos + 48 <= lim {
        if let Some(rel) = code[pos..lim].windows(4).position(|w| w == b"MSCF") {
            let off = pos + rel;
            if off + 48 <= lim && code[off + 4] == 1 && code[off + 5] == 48 {
                return Some(code[off + 7]);
            }
            pos = off + 4;
        } else {
            break;
        }
    }
    None
}

pub fn code_has_uvc_xu(code: &[u8]) -> bool {
    code_cap_flags(code).is_some_and(|c| (c & 0x08) != 0)
}

pub fn cfg_desc_v2_bm(base: &[u8], has_xu: bool, bm: [u8; 2]) -> Vec<u8> {
    if !has_xu {
        return base.to_vec();
    }
    let mut xu_desc: [u8; 27] = [
        0x1B, 0x24, 0x06, 0x04, b'M', b'S', b'2', b'1', b'3', b'X', b'C', b'F', b'G', b'X', b'U',
        b'0', b'0', b'0', b'0', b'1', 0x10, 0x01, 0x02, 0x02, bm[0], bm[1], 0x00,
    ];
    xu_desc[24] = bm[0];
    xu_desc[25] = bm[1];
    let mut out = Vec::with_capacity(base.len() + xu_desc.len());
    out.extend_from_slice(&base[..68]);
    out.extend_from_slice(&xu_desc);
    out.extend_from_slice(&base[68..]);
    let tot = u16::from_le_bytes([out[2], out[3]]) + xu_desc.len() as u16;
    out[2..4].copy_from_slice(&tot.to_le_bytes());
    let vc_tot = u16::from_le_bytes([out[31], out[32]]) + xu_desc.len() as u16;
    out[31..33].copy_from_slice(&vc_tot.to_le_bytes());
    out[68 + xu_desc.len() + 7] = 0x04;
    out
}

pub fn cfg_desc_v2(base: &[u8], has_xu: bool) -> Vec<u8> {
    cfg_desc_v2_bm(base, has_xu, [0xFF, 0xEF])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edid_and_qtab_builders_are_valid() {
        let dirty = build_dirty_hdmi20_edid_256();
        assert_eq!(dirty.len(), 256);
        assert!(block_checksum_valid(&dirty[..128]));
        assert!(block_checksum_valid(&dirty[128..256]));

        let eddc = build_eddc_blockmap_384();
        assert_eq!(eddc.len(), 384);
        assert!(block_checksum_valid(&eddc[..128]));
        assert!(block_checksum_valid(&eddc[128..256]));
        assert!(block_checksum_valid(&eddc[256..384]));

        let dvi = build_dvi_edid_128();
        assert_eq!(dvi.len(), 128);
        assert!(block_checksum_valid(&dvi));

        let q50 = expected_qtab_row(50);
        assert_eq!(q50[0], 16);
        assert_eq!(q50[64], 0x01);
        assert_eq!(q50[65], 17);

        let qr0 = expected_qtab_raster_row(0);
        assert_eq!(qr0[0], 3); // (16 * 20 + 50) / 100 = 3
        assert_eq!(qr0[64], 7); // (17 * 40 + 50) / 100 = 7

        assert_eq!(CFG_DESC_M1_SS.len(), 826);
        assert_eq!(CFG_DESC_M1_HS.len(), 758);
        assert!(parse_tlv(&CFG_DESC_M1_SS).is_ok());
        assert!(parse_tlv(&CFG_DESC_M1_HS).is_ok());
        let ss_xu = cfg_desc_v2(&CFG_DESC_M1_SS, true);
        let hs_xu = cfg_desc_v2(&CFG_DESC_M1_HS, true);
        assert_eq!(ss_xu.len(), 853);
        assert_eq!(hs_xu.len(), 785);
        assert!(parse_tlv(&ss_xu).is_ok());
        assert!(parse_tlv(&hs_xu).is_ok());
    }
}
