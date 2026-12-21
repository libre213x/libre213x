// SPDX-License-Identifier: GPL-2.0-only

//! V1/V2/V3/V3b firmware container parser, checksum verifier, build-stamp decoder,
//! `__DATE__` scanner, EDID scanner, per-unit flash serial extractor, and V3b OSD inspector.
//!
//! Safety invariant: this module NEVER extracts, prints, or exports HDCP private keys.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::proto::ProtoError;
use crate::proto::cfg::{
    MscfBlob, TARGET_MS2130, TARGET_MS2130S, TARGET_MS2131, TARGET_MS2131S, V3_BANK0_MIRROR_DST,
    V3_COMMON_MIRROR_SRC, V3_MIRROR_LEN, find_mscf_in_code, inspect_mscf_in_code,
};
use crate::proto::chip::ChipFamily;
use crate::proto::edid::{EdidSummary, scan_edids};

pub const HEADER_LEN: usize = 0x30;
pub const TRAILER_LEN: usize = 4;
pub const V2_MAX_CODE_LEN: usize = 0xFC00;
pub const V3_BANKED_CODE_LEN: usize = 0x18000;
pub const V3_TRAILER_END: usize = HEADER_LEN + V3_BANKED_CODE_LEN + TRAILER_LEN;
pub const MAX_SPI_FLASH_LEN: usize = 0x100_0000;

// V3b OSD bitmap slots (260x77, 4bpp grayscale/alpha = 130 B/row * 77 rows = 10010 B)
pub const OSD_SLOT0_OFFSET: usize = 0x1A000;
pub const OSD_SLOT1_OFFSET: usize = 0x1F000;
pub const OSD_LOGO_WIDTH: usize = 260;
pub const OSD_LOGO_HEIGHT: usize = 77;
pub const OSD_LOGO_RAW_LEN: usize = 10_010;
pub const OSD_WIDTH: u16 = OSD_LOGO_WIDTH as u16;
pub const OSD_HEIGHT: u16 = OSD_LOGO_HEIGHT as u16;
pub const OSD_BYTE_LEN: usize = OSD_LOGO_RAW_LEN;
pub const OSD_SLOT0_PADDED_END: usize = 0x1C800;
pub const OSD_SLOT1_PADDED_END: usize = 0x21800;

// Per-unit decimal serial addresses in full SPI flash dumps
pub const FLASH_SERIAL_OFFSET_V2: usize = 0x0FC40;
pub const FLASH_SERIAL_OFFSET_V3: usize = 0x18040;
pub const FLASH_SERIAL_LEN: usize = 8;
pub const FLASH_SERIAL_LEN_V3: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MagicClass {
    /// `3C C3`: MS2130 / MS2131 / MS2130S / MS2131S / MS9132 SPI flash.
    SpiFlash3cC3,
    /// `C3 3C`: MS9120 SPI flash.
    SpiFlashC33c,
    /// `A5 5A`, `5A A5`, `96 69`, `69 96`, `08 16`, `32 64`: MS2109 / MS2106 EEPROM.
    EepromV1,
}

impl MagicClass {
    pub fn classify(magic: [u8; 2]) -> Option<Self> {
        match magic {
            [0x3C, 0xC3] => Some(Self::SpiFlash3cC3),
            [0xC3, 0x3C] => Some(Self::SpiFlashC33c),
            [0xA5, 0x5A]
            | [0x5A, 0xA5]
            | [0x96, 0x69]
            | [0x69, 0x96]
            | [0x08, 0x16]
            | [0x32, 0x64] => Some(Self::EepromV1),
            _ => None,
        }
    }

    pub const fn is_spi_flash(self) -> bool {
        matches!(self, Self::SpiFlash3cC3 | Self::SpiFlashC33c)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    V1Eeprom,
    V2Flat,
    V3Banked,
    V3bBankedOsd,
    Ms9120Flash,
}

impl ContainerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V1Eeprom => "V1 (EEPROM)",
            Self::V2Flat => "V2 (flat SPI flash)",
            Self::V3Banked => "V3 (banked SPI flash)",
            Self::V3bBankedOsd => "V3b (banked SPI flash + OSD)",
            Self::Ms9120Flash => "MS9120 (SPI flash)",
        }
    }
}

impl fmt::Display for ContainerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Decoded 4-byte build stamp at header offsets `0x0C..0x0F`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "encoding", rename_all = "snake_case")]
pub enum BuildStamp {
    Unset,
    BinaryCentury {
        year: u16,
        month: u8,
        day: u8,
    },
    BcdCentury {
        year: u16,
        month: u8,
        day: u8,
    },
    BinaryShort {
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
    },
    OpaqueVersion {
        bytes: [u8; 4],
    },
}

impl fmt::Display for BuildStamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unset => f.write_str("unset"),
            Self::BinaryCentury { year, month, day } | Self::BcdCentury { year, month, day } => {
                write!(f, "{year:04}-{month:02}-{day:02}")
            }
            Self::BinaryShort {
                year,
                month,
                day,
                hour,
            } => write!(f, "{year:04}-{month:02}-{day:02} {hour:02}:00"),
            Self::OpaqueVersion { bytes } => {
                write!(
                    f,
                    "{:02X} {:02X} {:02X} {:02X}",
                    bytes[0], bytes[1], bytes[2], bytes[3]
                )
            }
        }
    }
}

/// Length-prefixed 16-byte ASCII USB descriptor override slot (`0x10..0x1F` or `0x20..0x2F`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StringSlot {
    pub value: Option<String>,
    pub length_byte: u8,
    pub residue: Vec<u8>,
}

/// Parsed 48-byte firmware container header (used for both files and XDATA `0x1FD0` mirrors).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderInfo {
    pub magic: [u8; 2],
    pub magic_class: MagicClass,
    pub code_len_field: u16,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub flags: u8,
    pub external_spi_flash: bool,
    pub reserved: [u8; 3],
    pub v1_hook_byte: Option<u8>,
    pub build_stamp: BuildStamp,
    pub raw_stamp: [u8; 4],
    pub video_slot: StringSlot,
    pub audio_slot: StringSlot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageEdidMatch {
    pub offset: usize,
    pub summary: EdidSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashSerial {
    pub offset: usize,
    pub serial: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OsdSlotInfo {
    pub slot: u8,
    pub offset: usize,
    pub byte_len: usize,
    pub width: u16,
    pub height: u16,
    pub present: bool,
    pub non_blank_pixels: usize,
    pub total_pixels: usize,
    pub coverage_pct: f32,
    pub sha256: String,
    pub preceding_pad_clean: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageReport {
    pub file_size: usize,
    pub container_kind: ContainerKind,
    pub header: HeaderInfo,
    pub code_offset: usize,
    pub code_len: usize,
    pub trailer_offset: usize,
    pub stored_header_sum: u16,
    pub computed_header_sum: u16,
    pub header_checksum_ok: bool,
    pub stored_code_sum: u16,
    pub computed_code_sum: u16,
    pub code_checksum_ok: bool,
    pub v3_mirror_ok: Option<bool>,
    pub full_sha256: String,
    pub code_sha256: String,
    pub compile_date: Option<String>,
    pub compile_date_offset: Option<usize>,
    pub edids: Vec<ImageEdidMatch>,
    pub flash_serial: Option<FlashSerial>,
    pub osd_slots: Vec<OsdSlotInfo>,
    pub mscf: Option<MscfBlob>,
}

pub fn sum16(bytes: &[u8]) -> u16 {
    let total: u32 = bytes.iter().map(|&b| u32::from(b)).sum();
    (total & 0xFFFF) as u16
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        use fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn bcd_byte(b: u8) -> Option<u8> {
    let hi = b >> 4;
    let lo = b & 0x0F;
    if hi <= 9 && lo <= 9 {
        Some(hi * 10 + lo)
    } else {
        None
    }
}

fn parse_build_stamp(magic_class: MagicClass, raw: [u8; 4]) -> BuildStamp {
    if !magic_class.is_spi_flash() {
        return BuildStamp::OpaqueVersion { bytes: raw };
    }
    if raw == [0xFF, 0xFF, 0xFF, 0xFF] {
        return BuildStamp::Unset;
    }
    if raw[0] == 0x14 {
        return BuildStamp::BinaryCentury {
            year: 2000 + u16::from(raw[1]),
            month: raw[2],
            day: raw[3],
        };
    }
    if raw[0] == 0x20 {
        if let (Some(yy), Some(mm), Some(dd)) =
            (bcd_byte(raw[1]), bcd_byte(raw[2]), bcd_byte(raw[3]))
        {
            return BuildStamp::BcdCentury {
                year: 2000 + u16::from(yy),
                month: mm,
                day: dd,
            };
        }
    }
    BuildStamp::BinaryShort {
        year: 2000 + u16::from(raw[0]),
        month: raw[1],
        day: raw[2],
        hour: raw[3],
    }
}

fn parse_string_slot(slot: &[u8; 16]) -> StringSlot {
    let length_byte = slot[0];
    if length_byte == 0xFF {
        let residue = slot[1..].iter().copied().filter(|&b| b != 0xFF).collect();
        return StringSlot {
            value: None,
            length_byte,
            residue,
        };
    }
    // Length byte counts itself and is clamped to the 16-byte slot.
    let end = usize::from(length_byte).clamp(1, 16);
    let value: String = slot[1..end]
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '?'
            }
        })
        .collect();
    let residue: Vec<u8> = slot[end..].iter().copied().filter(|&b| b != 0xFF).collect();

    StringSlot {
        value: Some(value),
        length_byte,
        residue,
    }
}

/// Parse a standalone 48-byte container header (file `0x00..0x30` or XDATA mirror `0x1FD0..0x1FFF`).
pub fn parse_header(hdr: &[u8; HEADER_LEN]) -> Result<HeaderInfo, ProtoError> {
    let magic = [hdr[0], hdr[1]];
    let magic_class =
        MagicClass::classify(magic).ok_or(ProtoError::UnknownContainerMagic(magic[0], magic[1]))?;
    let code_len_field = u16::from_be_bytes([hdr[2], hdr[3]]);

    let (vid_raw, pid_raw, flags, reserved, v1_hook_byte) = if magic_class.is_spi_flash() {
        (
            u16::from_be_bytes([hdr[4], hdr[5]]),
            u16::from_be_bytes([hdr[6], hdr[7]]),
            hdr[8],
            [hdr[9], hdr[10], hdr[11]],
            None,
        )
    } else {
        // V1 EEPROM layout: byte 0x04 = hook enable, 0x06..0x07 = VID, 0x08..0x09 = PID.
        (
            u16::from_be_bytes([hdr[6], hdr[7]]),
            u16::from_be_bytes([hdr[8], hdr[9]]),
            0,
            [hdr[5], hdr[10], hdr[11]],
            Some(hdr[4]),
        )
    };

    let vid = (vid_raw != 0xFFFF).then_some(vid_raw);
    let pid = (pid_raw != 0xFFFF).then_some(pid_raw);
    let raw_stamp = [hdr[0x0C], hdr[0x0D], hdr[0x0E], hdr[0x0F]];
    let build_stamp = parse_build_stamp(magic_class, raw_stamp);

    let mut video_bytes = [0u8; 16];
    video_bytes.copy_from_slice(&hdr[0x10..0x20]);
    let mut audio_bytes = [0u8; 16];
    audio_bytes.copy_from_slice(&hdr[0x20..0x30]);

    Ok(HeaderInfo {
        magic,
        magic_class,
        code_len_field,
        vid,
        pid,
        flags,
        external_spi_flash: magic_class.is_spi_flash() && (flags & 0x80) != 0,
        reserved,
        v1_hook_byte,
        build_stamp,
        raw_stamp,
        video_slot: parse_string_slot(&video_bytes),
        audio_slot: parse_string_slot(&audio_bytes),
    })
}

/// Compute the 16-bit container header checksum (`hdr[0x02..0x30]`, excluding stamp `0x0C..0x0F`
/// on SPI flash containers and including it on V1 EEPROM containers).
pub fn compute_header_sum(magic_class: MagicClass, hdr: &[u8; HEADER_LEN]) -> u16 {
    if magic_class.is_spi_flash() {
        sum16(&hdr[0x02..0x0C]).wrapping_add(sum16(&hdr[0x10..0x30]))
    } else {
        sum16(&hdr[0x02..0x30])
    }
}

/// Resolve `code_len` from header field without trusting file size alone:
/// - For `3C C3` with `field == 0x8000`, evaluate banked `0x18000` before `0x8000`.
/// 1. First candidate where BOTH stored header checksum and code checksum match.
/// 2. Else first candidate where stored code checksum matches.
/// 3. Else first candidate satisfying exact-size law `0x30 + cand + 4 == data.len()`
///    (preserves bad-checksum reporting on corrupt images and blank-trailer ISP loaders).
/// 4. Else first candidate fitting within `data.len()`.
fn resolve_code_len(
    magic_class: MagicClass,
    field: u16,
    computed_header_sum: u16,
    data: &[u8],
) -> Result<usize, ProtoError> {
    let f = usize::from(field);
    let candidates: &[usize] = if magic_class.is_spi_flash() {
        if field == 0x8000 {
            &[f + 0x10000, f]
        } else {
            &[f, f + 0x10000]
        }
    } else {
        &[f]
    };

    for &cand in candidates {
        let end = HEADER_LEN + cand;
        if end + TRAILER_LEN <= data.len() {
            let stored_hdr = u16::from_be_bytes([data[end], data[end + 1]]);
            let stored_code = u16::from_be_bytes([data[end + 2], data[end + 3]]);
            if stored_hdr == computed_header_sum && sum16(&data[HEADER_LEN..end]) == stored_code {
                return Ok(cand);
            }
        }
    }

    for &cand in candidates {
        let end = HEADER_LEN + cand;
        if end + TRAILER_LEN <= data.len() {
            let stored_code = u16::from_be_bytes([data[end + 2], data[end + 3]]);
            if sum16(&data[HEADER_LEN..end]) == stored_code {
                return Ok(cand);
            }
        }
    }

    for &cand in candidates {
        let end = HEADER_LEN + cand;
        if end + TRAILER_LEN == data.len() {
            return Ok(cand);
        }
    }

    for &cand in candidates {
        let end = HEADER_LEN + cand;
        if end + TRAILER_LEN <= data.len() {
            return Ok(cand);
        }
    }

    Err(ProtoError::InvalidContainerLayout {
        field,
        file_size: data.len(),
    })
}

/// Scan `code` for a NUL-terminated C `__DATE__` literal (`Mmm DD YYYY\0`).
pub fn scan_compile_date(code: &[u8]) -> Option<(usize, String)> {
    const MONTHS: &[&[u8; 3]] = &[
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov",
        b"Dec",
    ];
    if code.len() < 12 {
        return None;
    }
    for i in 0..=code.len() - 12 {
        let w = &code[i..i + 12];
        if w[3] != b' ' || w[6] != b' ' || w[11] != 0 {
            continue;
        }
        if !MONTHS.iter().any(|m| m.as_slice() == &w[0..3]) {
            continue;
        }
        if !(w[4] == b' ' || w[4].is_ascii_digit()) || !w[5].is_ascii_digit() {
            continue;
        }
        if !(w[7] == b'1' || w[7] == b'2')
            || !w[8].is_ascii_digit()
            || !w[9].is_ascii_digit()
            || !w[10].is_ascii_digit()
        {
            continue;
        }
        if let Ok(s) = std::str::from_utf8(&w[0..11]) {
            return Some((i, s.to_string()));
        }
    }
    None
}

fn scan_flash_serial(data: &[u8], is_v3: bool) -> Option<FlashSerial> {
    if is_v3 {
        let slice =
            data.get(FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3)?;
        if slice.iter().all(|&b| b.is_ascii_digit()) {
            let serial = std::str::from_utf8(slice).ok()?.to_string();
            return Some(FlashSerial {
                offset: FLASH_SERIAL_OFFSET_V3,
                serial,
            });
        }
        if slice[FLASH_SERIAL_LEN..FLASH_SERIAL_LEN_V3]
            .iter()
            .all(|&b| b == 0xFF)
        {
            let head = &slice[..FLASH_SERIAL_LEN];
            if head.iter().all(|&b| b.is_ascii_digit()) {
                let serial = std::str::from_utf8(head).ok()?.to_string();
                return Some(FlashSerial {
                    offset: FLASH_SERIAL_OFFSET_V3,
                    serial,
                });
            }
            if head.iter().all(|&b| b <= 9) {
                let serial: String = head.iter().map(|&b| (b'0' + b) as char).collect();
                return Some(FlashSerial {
                    offset: FLASH_SERIAL_OFFSET_V3,
                    serial,
                });
            }
        }
        None
    } else {
        let slice = data.get(FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + FLASH_SERIAL_LEN)?;
        if slice.iter().all(|&b| b <= 9) {
            let serial: String = slice.iter().map(|&b| (b'0' + b) as char).collect();
            Some(FlashSerial {
                offset: FLASH_SERIAL_OFFSET_V2,
                serial,
            })
        } else {
            None
        }
    }
}

fn inspect_osd_slot(data: &[u8], slot: u8, offset: usize, pad_start: usize) -> Option<OsdSlotInfo> {
    let slice = data.get(offset..offset + OSD_BYTE_LEN)?;
    let present = slice.iter().any(|&b| b != 0xFF);
    if !present {
        return None;
    }

    let mut non_blank = 0usize;
    for &byte in slice {
        if (byte >> 4) != 0 {
            non_blank += 1;
        }
        if (byte & 0x0F) != 0 {
            non_blank += 1;
        }
    }
    let total_pixels = usize::from(OSD_WIDTH) * usize::from(OSD_HEIGHT);
    let coverage_pct = (non_blank as f32) * 100.0 / (total_pixels as f32);
    let preceding_pad_clean = data
        .get(pad_start..offset)
        .is_some_and(|pad| pad.iter().all(|&b| b == 0xFF));

    Some(OsdSlotInfo {
        slot,
        offset,
        byte_len: OSD_BYTE_LEN,
        width: OSD_WIDTH,
        height: OSD_HEIGHT,
        present: true,
        non_blank_pixels: non_blank,
        total_pixels,
        coverage_pct,
        sha256: sha256_hex(slice),
        preceding_pad_clean,
    })
}

pub fn parse_image(data: &[u8]) -> Result<ImageReport, ProtoError> {
    if data.len() < HEADER_LEN + TRAILER_LEN {
        return Err(ProtoError::ImageTooShort {
            needed: HEADER_LEN + TRAILER_LEN,
            actual: data.len(),
        });
    }

    let mut hdr_bytes = [0u8; HEADER_LEN];
    hdr_bytes.copy_from_slice(&data[0..HEADER_LEN]);
    let header = parse_header(&hdr_bytes)?;
    let computed_header_sum = compute_header_sum(header.magic_class, &hdr_bytes);
    let code_len = resolve_code_len(
        header.magic_class,
        header.code_len_field,
        computed_header_sum,
        data,
    )?;
    let trailer_offset = HEADER_LEN + code_len;

    let code = &data[HEADER_LEN..trailer_offset];
    let stored_header_sum = u16::from_be_bytes([data[trailer_offset], data[trailer_offset + 1]]);
    let stored_code_sum = u16::from_be_bytes([data[trailer_offset + 2], data[trailer_offset + 3]]);
    let computed_code_sum = sum16(code);

    let is_banked_v3 =
        header.magic_class == MagicClass::SpiFlash3cC3 && code_len == V3_BANKED_CODE_LEN;

    let mut osd_slots = Vec::new();
    if is_banked_v3 {
        if let Some(s0) = inspect_osd_slot(data, 0, OSD_SLOT0_OFFSET, V3_TRAILER_END) {
            osd_slots.push(s0);
        }
        if let Some(s1) =
            inspect_osd_slot(data, 1, OSD_SLOT1_OFFSET, OSD_SLOT0_OFFSET + OSD_BYTE_LEN)
        {
            osd_slots.push(s1);
        }
    }

    let container_kind = match header.magic_class {
        MagicClass::EepromV1 => ContainerKind::V1Eeprom,
        MagicClass::SpiFlashC33c => ContainerKind::Ms9120Flash,
        MagicClass::SpiFlash3cC3 => {
            if is_banked_v3 {
                if osd_slots.is_empty() {
                    ContainerKind::V3Banked
                } else {
                    ContainerKind::V3bBankedOsd
                }
            } else {
                ContainerKind::V2Flat
            }
        }
    };

    let (compile_date_offset, compile_date) = match scan_compile_date(code) {
        Some((off, s)) => (Some(HEADER_LEN + off), Some(s)),
        None => (None, None),
    };

    let edids = scan_edids(code)
        .into_iter()
        .map(|m| ImageEdidMatch {
            offset: HEADER_LEN + m.offset,
            summary: m.summary,
        })
        .collect();

    let flash_serial = if header.magic_class == MagicClass::SpiFlash3cC3 {
        scan_flash_serial(data, is_banked_v3)
    } else {
        None
    };

    let mscf = inspect_mscf_in_code(code);
    let v3_mirror_ok = if is_banked_v3 {
        Some(
            code[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]
                == code[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN],
        )
    } else {
        None
    };

    Ok(ImageReport {
        file_size: data.len(),
        container_kind,
        header,
        code_offset: HEADER_LEN,
        code_len,
        trailer_offset,
        stored_header_sum,
        computed_header_sum,
        header_checksum_ok: stored_header_sum == computed_header_sum,
        stored_code_sum,
        computed_code_sum,
        code_checksum_ok: stored_code_sum == computed_code_sum,
        v3_mirror_ok,
        full_sha256: sha256_hex(data),
        code_sha256: sha256_hex(code),
        compile_date,
        compile_date_offset,
        edids,
        flash_serial,
        osd_slots,
        mscf,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashImageInfo {
    pub size: usize,
    pub family: ChipFamily,
    pub container_kind: ContainerKind,
    pub code_len_field: u16,
    pub code_len: usize,
    pub trailer_offset: usize,
    pub header_sum: u16,
    pub code_sum: u16,
    pub vid_override: Option<u16>,
    pub pid_override: Option<u16>,
    pub sha256: String,
    pub has_osd: bool,
    pub mscf: Option<MscfBlob>,
}

/// Strictly validate a `3C C3` V2/V3/V3b SPI NOR firmware image prior to any USB flashing.
///
/// Enforces:
/// - `HEADER_LEN + TRAILER_LEN <= data.len() <= MAX_SPI_FLASH_LEN` (16 MiB).
/// - `3C C3` SPI flash magic.
/// - V3 (`code_len_field == 0x8000` -> `0x18000` banked code) or V2 (`1..=0xFC00` flat code).
/// - Exact `hsum16` (bytes `0x02..0x0C` + `0x10..0x30`, including `0x0B`, skipping `0x0C..0x0F`)
///   and `csum16` trailer checksums.
/// - On V3 banked images: `B0:FFD0..FFFF == C:7FD0..7FFF` mirror.
/// - If an `MSCF` open-firmware config block is embedded: uniqueness, CRC-16/CCITT-FALSE,
///   `caps.s_series == is_v3`, and `target_id` family consistency (`0x30`/`0x31` V2, `0x32`/`0x33` V3).
pub fn validate_flash_image(data: &[u8]) -> Result<FlashImageInfo, ProtoError> {
    if data.len() < HEADER_LEN + TRAILER_LEN {
        return Err(ProtoError::ImageTooShort {
            needed: HEADER_LEN + TRAILER_LEN,
            actual: data.len(),
        });
    }
    if data.len() > MAX_SPI_FLASH_LEN {
        return Err(ProtoError::ImageTooLarge {
            max: MAX_SPI_FLASH_LEN,
            actual: data.len(),
        });
    }
    if data[0] != 0x3C || data[1] != 0xC3 {
        return Err(ProtoError::UnknownContainerMagic(data[0], data[1]));
    }

    let mut hdr_bytes = [0u8; HEADER_LEN];
    hdr_bytes.copy_from_slice(&data[0..HEADER_LEN]);
    let header = parse_header(&hdr_bytes)?;
    let is_v3 = header.code_len_field == 0x8000;

    let (family, code_len) = if is_v3 {
        (ChipFamily::V3, V3_BANKED_CODE_LEN)
    } else {
        if header.code_len_field == 0 || usize::from(header.code_len_field) > V2_MAX_CODE_LEN {
            return Err(ProtoError::InvalidV2CodeLen(header.code_len_field));
        }
        (ChipFamily::V2, usize::from(header.code_len_field))
    };

    let trailer_offset = HEADER_LEN + code_len;
    let min_len = trailer_offset + TRAILER_LEN;
    if data.len() < min_len {
        return Err(ProtoError::ImageTooShort {
            needed: min_len,
            actual: data.len(),
        });
    }

    let computed_header_sum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr_bytes);
    let stored_header_sum = u16::from_be_bytes([data[trailer_offset], data[trailer_offset + 1]]);
    let stored_code_sum = u16::from_be_bytes([data[trailer_offset + 2], data[trailer_offset + 3]]);
    let code = &data[HEADER_LEN..trailer_offset];
    let computed_code_sum = sum16(code);

    let header_ok = stored_header_sum == computed_header_sum;
    let code_ok = stored_code_sum == computed_code_sum;
    if !header_ok || !code_ok {
        return Err(ProtoError::CorruptInputImage { header_ok, code_ok });
    }

    let mut has_osd = false;
    let container_kind = if is_v3 {
        let mirror_src = &code[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN];
        let mirror_dst = &code[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN];
        if mirror_src != mirror_dst {
            return Err(ProtoError::V3MirrorMismatch);
        }
        let osd_slot_present = inspect_osd_slot(data, 0, OSD_SLOT0_OFFSET, V3_TRAILER_END)
            .is_some()
            || inspect_osd_slot(data, 1, OSD_SLOT1_OFFSET, OSD_SLOT0_OFFSET + OSD_BYTE_LEN)
                .is_some();
        has_osd =
            osd_slot_present || matches!(data.len(), OSD_SLOT0_PADDED_END | OSD_SLOT1_PADDED_END);
        if has_osd {
            ContainerKind::V3bBankedOsd
        } else {
            ContainerKind::V3Banked
        }
    } else {
        ContainerKind::V2Flat
    };

    let mscf = match find_mscf_in_code(code)? {
        Some((_, blob)) => {
            if blob.caps.s_series != is_v3 {
                return Err(ProtoError::MscfFamilyMismatch(format!(
                    "cap_flags 0x{:02X} disagrees with {} container",
                    blob.caps.raw, family
                )));
            }
            match (blob.target_id, is_v3) {
                (TARGET_MS2130 | TARGET_MS2131, true) => {
                    return Err(ProtoError::MscfFamilyMismatch(format!(
                        "target_id 0x{:02X} is non-S (V2) but container is V3 banked",
                        blob.target_id
                    )));
                }
                (TARGET_MS2130S | TARGET_MS2131S, false) => {
                    return Err(ProtoError::MscfFamilyMismatch(format!(
                        "target_id 0x{:02X} is S-series (V3) but container is V2 flat",
                        blob.target_id
                    )));
                }
                _ => {}
            }
            Some(blob)
        }
        None => None,
    };

    Ok(FlashImageInfo {
        size: data.len(),
        family,
        container_kind,
        code_len_field: header.code_len_field,
        code_len,
        trailer_offset,
        header_sum: stored_header_sum,
        code_sum: stored_code_sum,
        vid_override: header.vid,
        pid_override: header.pid,
        sha256: sha256_hex(data),
        has_osd,
        mscf,
    })
}

pub fn extract_image_edids(data: &[u8]) -> Result<Vec<(usize, Vec<u8>)>, ProtoError> {
    let report = parse_image(data)?;
    let code = &data[report.code_offset..report.trailer_offset];
    Ok(scan_edids(code)
        .into_iter()
        .map(|m| (report.code_offset + m.offset, m.raw))
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackOptions<'a> {
    pub vid: u16,
    pub pid: u16,
    pub flags: u8,
    pub reserved: [u8; 3],
    pub stamp: [u8; 4],
    pub video_str: Option<&'a str>,
    pub audio_str: Option<&'a str>,
}

impl Default for PackOptions<'_> {
    fn default() -> Self {
        Self {
            vid: 0xFFFF,
            pid: 0xFFFF,
            flags: 0x80,
            reserved: [0x00, 0x00, 0x00],
            stamp: [26, 11, 24, 0],
            video_str: None,
            audio_str: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundtripReport {
    pub kind: ContainerKind,
    pub file_size: usize,
    pub len_field: u16,
    pub hsum: u16,
    pub csum: u16,
    pub is_v3: bool,
}

fn encode_pack_string_slot(text: Option<&str>) -> Result<[u8; 16], ProtoError> {
    let mut slot = [0xFFu8; 16];
    let Some(s) = text else {
        return Ok(slot);
    };
    if !s.is_ascii() {
        return Err(ProtoError::InvalidFlashImage(format!(
            "string slot {s:?} must be 7-bit ASCII"
        )));
    }
    let raw = s.as_bytes();
    if raw.is_empty() || raw.len() > 15 {
        return Err(ProtoError::InvalidFlashImage(
            "string slot must be 1..15 ASCII characters".into(),
        ));
    }
    slot[0] = (raw.len() + 1) as u8;
    slot[1..1 + raw.len()].copy_from_slice(raw);
    Ok(slot)
}

fn decode_pack_string_slot(slot: &[u8; 16]) -> Result<Option<String>, ProtoError> {
    if *slot == [0xFFu8; 16] {
        return Ok(None);
    }
    let n = usize::from(slot[0]);
    if !(2..=16).contains(&n) {
        return Err(ProtoError::InvalidFlashImage(format!(
            "invalid string slot length byte 0x{:02X}",
            slot[0]
        )));
    }
    if slot[n..].iter().any(|&b| b != 0xFF) {
        return Err(ProtoError::InvalidFlashImage(
            "non-0xFF padding bytes in string slot".into(),
        ));
    }
    let bytes = &slot[1..n];
    if !bytes.is_ascii() {
        return Err(ProtoError::InvalidFlashImage(
            "non-ASCII byte in string slot".into(),
        ));
    }
    let s = std::str::from_utf8(bytes)
        .map_err(|_| ProtoError::InvalidFlashImage("non-ASCII byte in string slot".into()))?;
    Ok(Some(s.to_string()))
}

fn build_spi_header(
    len_field: u16,
    opts: &PackOptions<'_>,
) -> Result<[u8; HEADER_LEN], ProtoError> {
    let mut hdr = [0u8; HEADER_LEN];
    hdr[0] = 0x3C;
    hdr[1] = 0xC3;
    hdr[2..4].copy_from_slice(&len_field.to_be_bytes());
    hdr[4..6].copy_from_slice(&opts.vid.to_be_bytes());
    hdr[6..8].copy_from_slice(&opts.pid.to_be_bytes());
    hdr[8] = opts.flags;
    hdr[9..12].copy_from_slice(&opts.reserved);
    hdr[12..16].copy_from_slice(&opts.stamp);
    hdr[16..32].copy_from_slice(&encode_pack_string_slot(opts.video_str)?);
    hdr[32..48].copy_from_slice(&encode_pack_string_slot(opts.audio_str)?);
    Ok(hdr)
}

fn fmt_banked_addr(offset: usize) -> String {
    if offset < 0x8000 {
        format!("C:{offset:04X}")
    } else if offset < 0x10000 {
        format!("B0:{offset:04X}")
    } else {
        format!("B1:{:04X}", 0x8000 + (offset - 0x10000))
    }
}

/// Pack a flat V2 `3C C3` SPI NOR firmware container (`1..=0xFC00` bytes, excluding `0x8000`).
pub fn pack_v2(code: &[u8], opts: &PackOptions<'_>) -> Result<Vec<u8>, ProtoError> {
    let code_len = code.len();
    if code_len == 0 || code_len > V2_MAX_CODE_LEN {
        return Err(ProtoError::InvalidV2CodeLen(
            u16::try_from(code_len).unwrap_or(0xFFFF),
        ));
    }
    if code_len == 0x8000 {
        return Err(ProtoError::InvalidFlashImage(
            "code_len == 0x8000 is reserved for banked V3 containers".into(),
        ));
    }

    let hdr = build_spi_header(code_len as u16, opts)?;
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = sum16(code);

    let mut out = Vec::with_capacity(HEADER_LEN + code_len + TRAILER_LEN);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(code);
    out.extend_from_slice(&hsum.to_be_bytes());
    out.extend_from_slice(&csum.to_be_bytes());
    Ok(out)
}

/// Pack a banked V3 (98,356 B) or V3b + OSD (116,736 B) `3C C3` SPI NOR firmware container.
///
/// Mirrors `C:7FD0..7FFF` into `B0:FFD0..FFFF` (requiring `B0:FFD0..FFFF` to be `0xFF` in `code`).
pub fn pack_v3(
    code: &[u8],
    opts: &PackOptions<'_>,
    osd: Option<&[u8]>,
) -> Result<Vec<u8>, ProtoError> {
    if code.len() != V3_BANKED_CODE_LEN {
        return Err(ProtoError::InvalidFlashImage(format!(
            "expected {V3_BANKED_CODE_LEN} B code, got {}",
            code.len()
        )));
    }
    let mirror_dst_slice = &code[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN];
    if mirror_dst_slice.iter().any(|&b| b != 0xFF) {
        return Err(ProtoError::InvalidFlashImage(
            "B0:FFD0..FFFF must be 0xFF before mirror copy".into(),
        ));
    }

    let mut img_code = code.to_vec();
    let mut mirror = [0u8; V3_MIRROR_LEN];
    mirror.copy_from_slice(&code[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]);
    img_code[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN].copy_from_slice(&mirror);

    let hdr = build_spi_header(0x8000, opts)?;
    let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
    let csum = sum16(&img_code);

    let total_cap = if osd.is_some() {
        OSD_SLOT0_PADDED_END
    } else {
        V3_TRAILER_END
    };
    let mut out = Vec::with_capacity(total_cap);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&img_code);
    out.extend_from_slice(&hsum.to_be_bytes());
    out.extend_from_slice(&csum.to_be_bytes());

    if let Some(osd_bytes) = osd {
        if osd_bytes.len() != OSD_BYTE_LEN {
            return Err(ProtoError::InvalidFlashImage(format!(
                "expected {OSD_BYTE_LEN} B OSD bitmap, got {}",
                osd_bytes.len()
            )));
        }
        out.resize(OSD_SLOT0_OFFSET, 0xFF);
        out.extend_from_slice(osd_bytes);
        out.resize(OSD_SLOT0_PADDED_END, 0xFF);
    }

    Ok(out)
}

pub fn roundtrip_verify(data: &[u8]) -> Result<RoundtripReport, ProtoError> {
    if data.len() < HEADER_LEN + TRAILER_LEN {
        return Err(ProtoError::ImageTooShort {
            needed: HEADER_LEN + TRAILER_LEN,
            actual: data.len(),
        });
    }
    if data[0] != 0x3C || data[1] != 0xC3 {
        return Err(ProtoError::UnknownContainerMagic(data[0], data[1]));
    }

    let len_field = u16::from_be_bytes([data[2], data[3]]);
    let is_v3 = len_field == 0x8000;
    let code_len = if is_v3 {
        V3_BANKED_CODE_LEN
    } else {
        usize::from(len_field)
    };
    if !is_v3 && (code_len == 0 || code_len > V2_MAX_CODE_LEN) {
        return Err(ProtoError::InvalidV2CodeLen(len_field));
    }

    let min_len = HEADER_LEN + code_len + TRAILER_LEN;
    if data.len() < min_len {
        return Err(ProtoError::ImageTooShort {
            needed: min_len,
            actual: data.len(),
        });
    }

    let vid = u16::from_be_bytes([data[4], data[5]]);
    let pid = u16::from_be_bytes([data[6], data[7]]);
    let flags = data[8];
    let reserved = [data[9], data[10], data[11]];
    let stamp = [data[12], data[13], data[14], data[15]];

    let mut video_slot = [0u8; 16];
    video_slot.copy_from_slice(&data[0x10..0x20]);
    let mut audio_slot = [0u8; 16];
    audio_slot.copy_from_slice(&data[0x20..0x30]);
    let video_str = decode_pack_string_slot(&video_slot)?;
    let audio_str = decode_pack_string_slot(&audio_slot)?;

    let opts = PackOptions {
        vid,
        pid,
        flags,
        reserved,
        stamp,
        video_str: video_str.as_deref(),
        audio_str: audio_str.as_deref(),
    };

    let (kind, repacked) = if is_v3 {
        let mut code = data[HEADER_LEN..HEADER_LEN + code_len].to_vec();
        code[V3_BANK0_MIRROR_DST..V3_BANK0_MIRROR_DST + V3_MIRROR_LEN].fill(0xFF);
        let (kind, osd) = if data.len() == min_len {
            (ContainerKind::V3Banked, None)
        } else if data.len() == OSD_SLOT0_PADDED_END {
            (
                ContainerKind::V3bBankedOsd,
                Some(&data[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN]),
            )
        } else {
            return Err(ProtoError::InvalidFlashImage(format!(
                "unexpected V3 file size {} B (expected {} B or {} B)",
                data.len(),
                min_len,
                OSD_SLOT0_PADDED_END
            )));
        };
        (kind, pack_v3(&code, &opts, osd)?)
    } else {
        if data.len() != min_len {
            return Err(ProtoError::InvalidFlashImage(format!(
                "unexpected V2 file size {} B (expected {} B)",
                data.len(),
                min_len
            )));
        }
        let code = &data[HEADER_LEN..HEADER_LEN + code_len];
        (ContainerKind::V2Flat, pack_v2(code, &opts)?)
    };

    if repacked == data {
        let tr = HEADER_LEN + code_len;
        let hsum = u16::from_be_bytes([repacked[tr], repacked[tr + 1]]);
        let csum = u16::from_be_bytes([repacked[tr + 2], repacked[tr + 3]]);
        return Ok(RoundtripReport {
            kind,
            file_size: data.len(),
            len_field,
            hsum,
            csum,
            is_v3,
        });
    }

    let max_len = data.len().max(repacked.len());
    let mut diff_count = 0usize;
    let mut first_diff = 0usize;
    for i in 0..max_len {
        let a = data.get(i);
        let b = repacked.get(i);
        if a != b {
            if diff_count == 0 {
                first_diff = i;
            }
            diff_count += 1;
        }
    }
    let at = if first_diff < HEADER_LEN {
        "header".to_string()
    } else if first_diff < HEADER_LEN + code_len {
        if is_v3 {
            fmt_banked_addr(first_diff - HEADER_LEN)
        } else {
            format!("0x{:04X}", first_diff - HEADER_LEN)
        }
    } else if first_diff < HEADER_LEN + code_len + TRAILER_LEN {
        "trailer".to_string()
    } else {
        "post-trailer/OSD pad".to_string()
    };
    Err(ProtoError::InvalidFlashImage(format!(
        "{kind}, {} bytes, roundtrip DIFFERS in {diff_count} bytes, first at file 0x{first_diff:X} ({at})",
        data.len()
    )))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsdFit {
    /// Preserve aspect ratio and center on a black background (letterbox/pillarbox).
    #[default]
    Contain,
    /// Stretch independently in X and Y to fill the entire 260x77 canvas.
    Stretch,
}

impl OsdFit {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Contain => "contain",
            Self::Stretch => "stretch",
        }
    }
}

impl fmt::Display for OsdFit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn rgba_pixel_to_luma(r: u8, g: u8, b: u8, a: u8) -> u8 {
    let a32 = u32::from(a);
    let r_comp = (u32::from(r) * a32 + 127) / 255;
    let g_comp = (u32::from(g) * a32 + 127) / 255;
    let b_comp = (u32::from(b) * a32 + 127) / 255;
    ((54 * r_comp + 183 * g_comp + 19 * b_comp + 128) >> 8) as u8
}

fn resample_1d<F>(src_len: usize, dst_len: usize, dst_idx: usize, sample: F) -> f32
where
    F: Fn(usize) -> f32,
{
    if src_len == dst_len {
        return sample(dst_idx);
    }
    if src_len > dst_len {
        // Exact box/area average across the destination pixel's source footprint.
        let start = (dst_idx as f64) * (src_len as f64) / (dst_len as f64);
        let end = ((dst_idx + 1) as f64) * (src_len as f64) / (dst_len as f64);
        let i_start = start.floor() as usize;
        let i_end = (end.ceil() as usize).min(src_len);
        let mut sum = 0.0f64;
        let mut weight = 0.0f64;
        for i in i_start..i_end {
            let lo = start.max(i as f64);
            let hi = end.min((i + 1) as f64);
            let w = (hi - lo).max(0.0);
            sum += f64::from(sample(i)) * w;
            weight += w;
        }
        if weight > 0.0 {
            (sum / weight) as f32
        } else {
            0.0
        }
    } else {
        // Bilinear interpolation for upscaling.
        let pos = ((dst_idx as f64) + 0.5) * (src_len as f64) / (dst_len as f64) - 0.5;
        let clamped = pos.clamp(0.0, (src_len - 1) as f64);
        let i0 = clamped.floor() as usize;
        let i1 = (i0 + 1).min(src_len - 1);
        let frac = clamped - (i0 as f64);
        let v0 = f64::from(sample(i0));
        let v1 = f64::from(sample(i1));
        (v0 * (1.0 - frac) + v1 * frac) as f32
    }
}

fn compute_osd_rect(width: u32, height: u32, fit: OsdFit) -> (usize, usize, usize, usize) {
    match fit {
        OsdFit::Stretch => (OSD_LOGO_WIDTH, OSD_LOGO_HEIGHT, 0, 0),
        OsdFit::Contain => {
            let w64 = u64::from(width);
            let h64 = u64::from(height);
            let cw = OSD_LOGO_WIDTH as u64;
            let ch = OSD_LOGO_HEIGHT as u64;
            let (dst_w, dst_h) = if w64 * ch >= h64 * cw {
                let scaled_h = ((h64 * cw + w64 / 2) / w64).clamp(1, ch) as usize;
                (OSD_LOGO_WIDTH, scaled_h)
            } else {
                let scaled_w = ((w64 * ch + h64 / 2) / h64).clamp(1, cw) as usize;
                (scaled_w, OSD_LOGO_HEIGHT)
            };
            let off_x = (OSD_LOGO_WIDTH - dst_w) / 2;
            let off_y = (OSD_LOGO_HEIGHT - dst_h) / 2;
            (dst_w, dst_h, off_x, off_y)
        }
    }
}

/// Encode an RGBA8 image into the 10,010-byte 260x77 4bpp grayscale OSD splash format
/// consumed by S-series V3b firmware (`src/osd.c`).
///
/// Pipeline:
/// 1. Alpha-composite over black (`rgb * a / 255`) and convert to Rec.709 luma
///    (`(54*r + 183*g + 19*b + 128) >> 8`).
/// 2. Resize to `260x77` (`OsdFit::Contain` centered on black or `OsdFit::Stretch`), using
///    exact area averaging when downscaling and bilinear interpolation when upscaling.
/// 3. Quantize `0..255` -> `0..15` (with optional Floyd-Steinberg error diffusion inside the
///    active image rectangle when `dither == true`).
/// 4. Pack 2 pixels per byte in row-major order: even pixel in high nibble (`<< 4`), odd pixel
///    in low nibble (`& 0x0F`), 130 bytes per row * 77 rows = 10,010 bytes.
pub fn encode_osd_4bpp_from_rgba(
    width: u32,
    height: u32,
    rgba: &[u8],
    fit: OsdFit,
    dither: bool,
) -> Result<[u8; OSD_LOGO_RAW_LEN], ProtoError> {
    if width == 0 || height == 0 {
        return Err(ProtoError::InvalidOsdInput(
            "image dimensions must be non-zero".into(),
        ));
    }
    let w = usize::try_from(width)
        .map_err(|_| ProtoError::InvalidOsdInput("image width overflows usize".into()))?;
    let h = usize::try_from(height)
        .map_err(|_| ProtoError::InvalidOsdInput("image height overflows usize".into()))?;
    let pixel_count = w.checked_mul(h).ok_or_else(|| {
        ProtoError::InvalidOsdInput("image dimensions overflow pixel count".into())
    })?;
    let expected_len = pixel_count.checked_mul(4).ok_or_else(|| {
        ProtoError::InvalidOsdInput("image dimensions overflow byte length".into())
    })?;
    if rgba.len() != expected_len {
        return Err(ProtoError::InvalidOsdInput(format!(
            "RGBA buffer length mismatch for {width}x{height}: expected {expected_len} bytes, got {}",
            rgba.len()
        )));
    }

    let mut src_luma = Vec::with_capacity(pixel_count);
    for px in rgba.chunks_exact(4) {
        src_luma.push(rgba_pixel_to_luma(px[0], px[1], px[2], px[3]));
    }

    let (dst_w, dst_h, off_x, off_y) = compute_osd_rect(width, height, fit);
    let mut horiz = vec![0.0f32; dst_w * h];
    for y in 0..h {
        let src_row = &src_luma[y * w..(y + 1) * w];
        let dst_row = &mut horiz[y * dst_w..(y + 1) * dst_w];
        for (dx, slot) in dst_row.iter_mut().enumerate() {
            *slot = resample_1d(w, dst_w, dx, |sx| f32::from(src_row[sx]));
        }
    }

    let mut canvas = vec![0.0f32; OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT];
    for dy in 0..dst_h {
        let cy = off_y + dy;
        for dx in 0..dst_w {
            let cx = off_x + dx;
            canvas[cy * OSD_LOGO_WIDTH + cx] =
                resample_1d(h, dst_h, dy, |sy| horiz[sy * dst_w + dx]);
        }
    }

    let mut nibbles = vec![0u8; OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT];
    if dither {
        let x_end = off_x + dst_w;
        let y_end = off_y + dst_h;
        for y in off_y..y_end {
            for x in off_x..x_end {
                let idx = y * OSD_LOGO_WIDTH + x;
                let old = canvas[idx].clamp(0.0, 255.0);
                let q = (old / 17.0).round().clamp(0.0, 15.0) as u8;
                nibbles[idx] = q;
                let err = old - f32::from(q) * 17.0;
                if x + 1 < x_end {
                    canvas[idx + 1] += err * (7.0 / 16.0);
                }
                if y + 1 < y_end {
                    let next_row = (y + 1) * OSD_LOGO_WIDTH;
                    if x > off_x {
                        canvas[next_row + x - 1] += err * (3.0 / 16.0);
                    }
                    canvas[next_row + x] += err * (5.0 / 16.0);
                    if x + 1 < x_end {
                        canvas[next_row + x + 1] += err * (1.0 / 16.0);
                    }
                }
            }
        }
    } else {
        for (dst, &val) in nibbles.iter_mut().zip(canvas.iter()) {
            *dst = (val.clamp(0.0, 255.0) / 17.0).round().clamp(0.0, 15.0) as u8;
        }
    }

    let mut out = [0u8; OSD_LOGO_RAW_LEN];
    let row_bytes = OSD_LOGO_WIDTH / 2;
    for y in 0..OSD_LOGO_HEIGHT {
        let nib_row = &nibbles[y * OSD_LOGO_WIDTH..(y + 1) * OSD_LOGO_WIDTH];
        let out_row = &mut out[y * row_bytes..(y + 1) * row_bytes];
        for (x_pair, out_byte) in out_row.iter_mut().enumerate() {
            let hi = nib_row[x_pair * 2] & 0x0F;
            let lo = nib_row[x_pair * 2 + 1] & 0x0F;
            *out_byte = (hi << 4) | lo;
        }
    }

    Ok(out)
}

#[cfg(feature = "osd-png")]
pub fn decode_png_to_rgba8(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), ProtoError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|e| ProtoError::InvalidOsdInput(format!("failed to decode PNG: {e}")))?;
    let buf_size = reader.output_buffer_size().ok_or_else(|| {
        ProtoError::InvalidOsdInput("PNG exceeds supported output buffer size".into())
    })?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| ProtoError::InvalidOsdInput(format!("failed to read PNG frame: {e}")))?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(ProtoError::InvalidOsdInput(format!(
            "unexpected decoded PNG bit depth {:?}",
            info.bit_depth
        )));
    }
    let samples = &buf[..info.buffer_size()];
    let pixel_count = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or_else(|| ProtoError::InvalidOsdInput("PNG dimensions overflow pixel count".into()))?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            if samples.len() != pixel_count * 4 {
                return Err(ProtoError::InvalidOsdInput(
                    "decoded RGBA PNG buffer size mismatch".into(),
                ));
            }
            samples.to_vec()
        }
        png::ColorType::Rgb => {
            if samples.len() != pixel_count * 3 {
                return Err(ProtoError::InvalidOsdInput(
                    "decoded RGB PNG buffer size mismatch".into(),
                ));
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for px in samples.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 0xFF]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            if samples.len() != pixel_count * 2 {
                return Err(ProtoError::InvalidOsdInput(
                    "decoded GrayscaleAlpha PNG buffer size mismatch".into(),
                ));
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for px in samples.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if samples.len() != pixel_count {
                return Err(ProtoError::InvalidOsdInput(
                    "decoded Grayscale PNG buffer size mismatch".into(),
                ));
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for &y in samples {
                out.extend_from_slice(&[y, y, y, 0xFF]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(ProtoError::InvalidOsdInput(
                "PNG remained indexed after EXPAND transformation".into(),
            ));
        }
    };
    Ok((info.width, info.height, rgba))
}

/// Decode a PNG image and encode it into the 10,010-byte 260x77 4bpp V3b OSD splash format.
///
/// Returns `(source_width, source_height, encoded_4bpp_bytes)`.
#[cfg(feature = "osd-png")]
pub fn encode_osd_4bpp_from_png(
    png_bytes: &[u8],
    fit: OsdFit,
    dither: bool,
) -> Result<(u32, u32, [u8; OSD_LOGO_RAW_LEN]), ProtoError> {
    let (width, height, rgba) = decode_png_to_rgba8(png_bytes)?;
    let encoded = encode_osd_4bpp_from_rgba(width, height, &rgba, fit, dither)?;
    Ok((width, height, encoded))
}

/// Patch V3b OSD slot 0 (`0x01A000..0x01C71A`, 10,010 bytes) in place after validating
/// the V3b container with [`validate_flash_image`] before and after mutation.
pub fn patch_v3b_osd_slot0(
    image: &mut [u8],
    slot0: &[u8; OSD_LOGO_RAW_LEN],
) -> Result<(), ProtoError> {
    let info = validate_flash_image(image)?;
    if info.container_kind != ContainerKind::V3bBankedOsd || image.len() < OSD_SLOT0_PADDED_END {
        return Err(ProtoError::UnsupportedOsdContainer {
            kind: info.container_kind,
            actual: image.len(),
            needed: OSD_SLOT0_PADDED_END,
        });
    }
    if let Some(ref mscf) = info.mscf {
        if !mscf.caps.osd {
            return Err(ProtoError::InvalidMscf(
                "V3b OSD slot-0 patching requires CAP_OSD (cap_flags bit 6) in target firmware"
                    .into(),
            ));
        }
    }
    image[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN].copy_from_slice(slot0);
    let _ = validate_flash_image(image)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::edid::OPEN_OMS_EDID;

    fn write_string_slot(hdr: &mut [u8], offset: usize, text: &str) {
        let bytes = text.as_bytes();
        assert!(bytes.len() <= 15);
        hdr[offset] = (bytes.len() + 1) as u8;
        hdr[offset + 1..offset + 1 + bytes.len()].copy_from_slice(bytes);
    }

    fn seal_container(img: &mut [u8], magic_class: MagicClass, code_len: usize) -> (u16, u16) {
        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(magic_class, &hdr);
        let csum = sum16(&img[HEADER_LEN..HEADER_LEN + code_len]);
        let tr = HEADER_LEN + code_len;
        img[tr..tr + 2].copy_from_slice(&hsum.to_be_bytes());
        img[tr + 2..tr + 4].copy_from_slice(&csum.to_be_bytes());
        (hsum, csum)
    }

    fn make_synthetic_v3_image(
        total_len: usize,
        osd_slot_count: usize,
        stamp: [u8; 4],
    ) -> (Vec<u8>, u16, u16) {
        let mut img = vec![0xFFu8; total_len];
        img[0..12].copy_from_slice(&[
            0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00,
        ]);
        img[0x0C..0x10].copy_from_slice(&stamp);
        img[HEADER_LEN + 0x0400..HEADER_LEN + 0x0400 + OPEN_OMS_EDID.len()]
            .copy_from_slice(&OPEN_OMS_EDID);
        let date = b"Dec 02 2026\0";
        img[HEADER_LEN + 0x0800..HEADER_LEN + 0x0800 + date.len()].copy_from_slice(date);

        if osd_slot_count >= 1 {
            let slot0 = &mut img[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN];
            slot0.fill(0x00);
            slot0[..2_048].fill(0xA5);
        }
        if osd_slot_count >= 2 {
            let slot1 = &mut img[OSD_SLOT1_OFFSET..OSD_SLOT1_OFFSET + OSD_BYTE_LEN];
            slot1.fill(0x00);
            slot1[..1_024].fill(0x3C);
        }

        let (hsum, csum) = seal_container(&mut img, MagicClass::SpiFlash3cC3, V3_BANKED_CODE_LEN);
        (img, hsum, csum)
    }

    #[test]
    fn parse_synthetic_v3_and_v3b_images() {
        let cases = [
            (
                "v3a_banked_256k",
                make_synthetic_v3_image(0x40000, 0, [0x14, 0x1A, 0x05, 0x15]),
                ContainerKind::V3Banked,
                0usize,
            ),
            (
                "v3a_banked_exact",
                make_synthetic_v3_image(V3_TRAILER_END, 0, [0x14, 0x19, 0x08, 0x1A]),
                ContainerKind::V3Banked,
                0usize,
            ),
            (
                "v3b_single_osd_slot",
                make_synthetic_v3_image(OSD_SLOT0_PADDED_END, 1, [0x14, 0x1A, 0x05, 0x15]),
                ContainerKind::V3bBankedOsd,
                1usize,
            ),
        ];

        for (label, (data, hsum, csum), kind, expected_osd) in cases {
            let report = parse_image(&data).unwrap();
            assert_eq!(report.container_kind, kind, "{label}");
            assert_eq!(report.code_len, V3_BANKED_CODE_LEN, "{label}");
            assert_eq!(report.stored_header_sum, hsum, "{label}");
            assert_eq!(report.stored_code_sum, csum, "{label}");
            assert!(report.header_checksum_ok, "{label}");
            assert!(report.code_checksum_ok, "{label}");
            assert_eq!(report.osd_slots.len(), expected_osd, "{label}");
            assert_eq!(report.edids.len(), 1, "{label}");
            assert_eq!(report.edids[0].summary.manufacturer, "OMS", "{label}");
            assert_eq!(
                report.compile_date.as_deref(),
                Some("Dec 02 2026"),
                "{label}"
            );
            if let Some(slot0) = report.osd_slots.first() {
                assert_eq!(slot0.offset, OSD_SLOT0_OFFSET);
                assert_eq!(slot0.width, 260);
                assert_eq!(slot0.height, 77);
                assert!(slot0.preceding_pad_clean);
                assert!(slot0.non_blank_pixels > 0);
            }
        }
    }

    #[test]
    fn parse_synthetic_v1_v2_full_dump_serial_and_corrupt_checksum() {
        let v1_code_len = 0x2000usize;
        let mut v1 = vec![0xFFu8; HEADER_LEN + v1_code_len + TRAILER_LEN];
        v1[0..12].copy_from_slice(&[
            0x5A, 0xA5, 0x20, 0x00, 0x01, 0x00, 0x53, 0x4D, 0x21, 0x09, 0x00, 0x00,
        ]);
        v1[0x0C..0x10].copy_from_slice(&[0x01, 0x02, 0x03, 0x04]);
        v1[HEADER_LEN..HEADER_LEN + 64].fill(0x22);
        let (v1_hsum, v1_csum) = seal_container(&mut v1, MagicClass::EepromV1, v1_code_len);
        let r_v1 = parse_image(&v1).unwrap();
        assert_eq!(r_v1.container_kind, ContainerKind::V1Eeprom);
        assert!(r_v1.header_checksum_ok);
        assert!(r_v1.code_checksum_ok);
        assert_eq!(r_v1.stored_header_sum, v1_hsum);
        assert_eq!(r_v1.stored_code_sum, v1_csum);
        assert_eq!(r_v1.header.v1_hook_byte, Some(0x01));
        assert_eq!(r_v1.header.vid, Some(0x534D));
        assert_eq!(r_v1.header.pid, Some(0x2109));

        let v2_code_len = 0xC000usize;
        let mut full_v2 = vec![0xFFu8; 0x10000];
        full_v2[0..12].copy_from_slice(&[
            0x3C, 0xC3, 0xC0, 0x00, 0x34, 0x5F, 0x21, 0x31, 0x80, 0x00, 0x00, 0x00,
        ]);
        full_v2[0x0C..0x10].copy_from_slice(&[0x14, 0x1A, 0x05, 0x15]);
        write_string_slot(&mut full_v2, 0x10, "Open2131");
        write_string_slot(&mut full_v2, 0x20, "Open2131");
        let date = b"Dec 02 2026\0";
        full_v2[HEADER_LEN + 0x0100..HEADER_LEN + 0x0100 + date.len()].copy_from_slice(date);
        full_v2[HEADER_LEN + 0x0400..HEADER_LEN + 0x0400 + OPEN_OMS_EDID.len()]
            .copy_from_slice(&OPEN_OMS_EDID);
        let _ = seal_container(&mut full_v2, MagicClass::SpiFlash3cC3, v2_code_len);
        full_v2[FLASH_SERIAL_OFFSET_V2..FLASH_SERIAL_OFFSET_V2 + FLASH_SERIAL_LEN]
            .copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);

        let r_v2 = parse_image(&full_v2).unwrap();
        assert_eq!(r_v2.container_kind, ContainerKind::V2Flat);
        assert!(r_v2.header_checksum_ok);
        assert!(r_v2.code_checksum_ok);
        assert_eq!(r_v2.header.video_slot.value.as_deref(), Some("Open2131"));
        assert_eq!(r_v2.header.audio_slot.value.as_deref(), Some("Open2131"));
        assert_eq!(r_v2.compile_date.as_deref(), Some("Dec 02 2026"));
        let ser = r_v2.flash_serial.expect("per-unit serial at 0xFC40");
        assert_eq!(ser.offset, FLASH_SERIAL_OFFSET_V2);
        assert_eq!(ser.serial, "12345678");

        // V3 16-byte ASCII serial, 8-byte ASCII + 0xFF fallback, 8-byte binary + 0xFF fallback,
        // and non-digit / short-image rejection.
        let (mut v3_16, _, _) = make_synthetic_v3_image(0x20000, 0, [0x14, 0x1A, 0x05, 0x15]);
        v3_16[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
            .copy_from_slice(b"2026052100001234");
        let r_v3_16 = parse_image(&v3_16).unwrap();
        let ser_16 = r_v3_16.flash_serial.expect("V3 16-byte ASCII serial");
        assert_eq!(ser_16.offset, FLASH_SERIAL_OFFSET_V3);
        assert_eq!(ser_16.serial, "2026052100001234");

        let mut v3_8_ascii = v3_16.clone();
        v3_8_ascii[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN]
            .copy_from_slice(b"87654321");
        v3_8_ascii[FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN
            ..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN_V3]
            .fill(0xFF);
        let ser_8a = parse_image(&v3_8_ascii).unwrap().flash_serial.unwrap();
        assert_eq!(ser_8a.offset, FLASH_SERIAL_OFFSET_V3);
        assert_eq!(ser_8a.serial, "87654321");

        let mut v3_8_bin = v3_8_ascii.clone();
        v3_8_bin[FLASH_SERIAL_OFFSET_V3..FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN]
            .copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let ser_8b = parse_image(&v3_8_bin).unwrap().flash_serial.unwrap();
        assert_eq!(ser_8b.offset, FLASH_SERIAL_OFFSET_V3);
        assert_eq!(ser_8b.serial, "12345678");

        let mut v3_bad_tail = v3_8_ascii;
        v3_bad_tail[FLASH_SERIAL_OFFSET_V3 + FLASH_SERIAL_LEN] = 0xAA;
        assert_eq!(parse_image(&v3_bad_tail).unwrap().flash_serial, None);

        let (v3_short, _, _) = make_synthetic_v3_image(V3_TRAILER_END, 0, [0x14, 0x1A, 0x05, 0x15]);
        assert_eq!(parse_image(&v3_short).unwrap().flash_serial, None);

        let mut corrupt = vec![0xFFu8; HEADER_LEN + 0x4000 + TRAILER_LEN];
        corrupt[0..12].copy_from_slice(&[
            0x3C, 0xC3, 0x40, 0x00, 0x34, 0x5F, 0x21, 0x30, 0x80, 0x00, 0x00, 0x00,
        ]);
        corrupt[0x0C..0x10].copy_from_slice(&[0x14, 0x17, 0x04, 0x16]); // 2023-04-22
        let _ = seal_container(&mut corrupt, MagicClass::SpiFlash3cC3, 0x4000);
        corrupt[HEADER_LEN + 0x10] ^= 0x01;
        let r_corrupt = parse_image(&corrupt).unwrap();
        assert_eq!(r_corrupt.container_kind, ContainerKind::V2Flat);
        assert!(r_corrupt.header_checksum_ok);
        assert!(!r_corrupt.code_checksum_ok);
        assert_eq!(r_corrupt.header.build_stamp.to_string(), "2023-04-22");

        let (two_osd, _, _) =
            make_synthetic_v3_image(OSD_SLOT1_PADDED_END, 2, [0x14, 0x19, 0x0C, 0x13]);
        let r_osd2 = parse_image(&two_osd).unwrap();
        assert_eq!(r_osd2.container_kind, ContainerKind::V3bBankedOsd);
        assert!(r_osd2.header_checksum_ok && r_osd2.code_checksum_ok);
        assert_eq!(r_osd2.osd_slots.len(), 2);
        assert_eq!(r_osd2.osd_slots[0].offset, OSD_SLOT0_OFFSET);
        assert_eq!(r_osd2.osd_slots[1].offset, OSD_SLOT1_OFFSET);
        assert!(r_osd2.osd_slots[0].preceding_pad_clean);
        assert!(r_osd2.osd_slots[1].preceding_pad_clean);
    }

    #[test]
    fn parse_string_slot_with_residue() {
        let mut slot = [0xFFu8; 16];
        slot[0] = 0x08;
        slot[1..8].copy_from_slice(b"OpenCap");
        slot[8] = 0x69;
        slot[9] = 0x6F;
        let parsed = parse_string_slot(&slot);
        assert_eq!(parsed.value.as_deref(), Some("OpenCap"));
        assert_eq!(parsed.residue, vec![0x69, 0x6F]);
    }

    #[test]
    fn resolve_code_len_prefers_v3_even_with_coincidental_8030_code_sum() {
        let mut img = vec![0xFFu8; V3_TRAILER_END];
        img[0..16].copy_from_slice(&[
            0x3C, 0xC3, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 0x14, 0x1A,
            0x05, 0x15,
        ]);
        // Craft Bank 0 bytes at 0x8032..0x8034 to match sum16(common) by coincidence.
        let common_sum = sum16(&img[HEADER_LEN..HEADER_LEN + 0x8000]);
        img[HEADER_LEN + 0x8000] = 0x12; // unrelated LCALL opcode (does not match header sum)
        img[HEADER_LEN + 0x8001] = 0x34;
        img[HEADER_LEN + 0x8002..HEADER_LEN + 0x8004].copy_from_slice(&common_sum.to_be_bytes());

        let mut hdr = [0u8; HEADER_LEN];
        hdr.copy_from_slice(&img[..HEADER_LEN]);
        let hsum = compute_header_sum(MagicClass::SpiFlash3cC3, &hdr);
        let csum = sum16(&img[HEADER_LEN..HEADER_LEN + V3_BANKED_CODE_LEN]);
        img[HEADER_LEN + V3_BANKED_CODE_LEN..HEADER_LEN + V3_BANKED_CODE_LEN + 2]
            .copy_from_slice(&hsum.to_be_bytes());
        img[HEADER_LEN + V3_BANKED_CODE_LEN + 2..HEADER_LEN + V3_BANKED_CODE_LEN + 4]
            .copy_from_slice(&csum.to_be_bytes());

        let report = parse_image(&img).unwrap();
        assert_eq!(report.container_kind, ContainerKind::V3Banked);
        assert_eq!(report.code_len, V3_BANKED_CODE_LEN);
        assert!(report.header_checksum_ok);
        assert!(report.code_checksum_ok);
        assert_eq!(report.v3_mirror_ok, Some(true));
    }

    fn build_mscf_bytes(target_id: u8, cap_flags: u8, bad_crc: bool) -> [u8; 48] {
        use crate::proto::cfg::{
            MSCF_BLOB_LEN, MSCF_EDID_LEN, MSCF_MAGIC, MSCF_POLICY_OFFSET, MSCF_SCHEMA_VER,
            MscfBody, crc16_ccitt_false,
        };
        let mut blob = [0u8; MSCF_BLOB_LEN];
        blob[0..4].copy_from_slice(&MSCF_MAGIC);
        blob[4] = MSCF_SCHEMA_VER;
        blob[5] = MSCF_BLOB_LEN as u8;
        blob[6] = target_id;
        blob[7] = cap_flags;
        blob[8] = 1;
        blob[9] = 0;
        blob[11] = MSCF_POLICY_OFFSET;
        blob[12..14].copy_from_slice(&0x0200u16.to_le_bytes());
        blob[14..16].copy_from_slice(&MSCF_EDID_LEN.to_le_bytes());
        let body = MscfBody::default().to_bytes().unwrap();
        blob[22..46].copy_from_slice(&body);
        let mut crc = crc16_ccitt_false(&blob[..46]);
        if bad_crc {
            crc ^= 0x0001;
        }
        blob[46..48].copy_from_slice(&crc.to_le_bytes());
        blob
    }

    #[test]
    fn validate_flash_image_accepts_v2_v3a_v3b_and_checks_hsum_0x0b() {
        let v2_code_len = 0x4200usize;
        let mut v2 = vec![0xFFu8; HEADER_LEN + v2_code_len + TRAILER_LEN];
        v2[0..12].copy_from_slice(&[
            0x3C, 0xC3, 0x42, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00,
        ]);
        v2[0x0C..0x10].copy_from_slice(&[0x1A, 0x0C, 0x02, 0x00]);
        let mscf_v2 = build_mscf_bytes(TARGET_MS2131, 0x01, false);
        v2[HEADER_LEN + 0x0100..HEADER_LEN + 0x0100 + 48].copy_from_slice(&mscf_v2);
        let _ = seal_container(&mut v2, MagicClass::SpiFlash3cC3, v2_code_len);

        let info = validate_flash_image(&v2).unwrap();
        assert_eq!(info.family, ChipFamily::V2);
        assert_eq!(info.container_kind, ContainerKind::V2Flat);
        assert!(!info.has_osd);
        assert_eq!(info.mscf.as_ref().unwrap().target_id, TARGET_MS2131);

        let mut stamp_mut = v2.clone();
        stamp_mut[0x0C] ^= 0x01;
        validate_flash_image(&stamp_mut).unwrap();

        let mut b0b_mut = v2.clone();
        b0b_mut[0x0B] ^= 0x01;
        assert_eq!(
            validate_flash_image(&b0b_mut),
            Err(ProtoError::CorruptInputImage {
                header_ok: false,
                code_ok: true
            })
        );

        let (v3a, _, _) = make_synthetic_v3_image(V3_TRAILER_END, 0, [0x14, 0x1A, 0x05, 0x15]);
        let info_v3a = validate_flash_image(&v3a).unwrap();
        assert_eq!(info_v3a.family, ChipFamily::V3);
        assert_eq!(info_v3a.container_kind, ContainerKind::V3Banked);
        assert!(!info_v3a.has_osd);

        let (v3b_1, _, _) =
            make_synthetic_v3_image(OSD_SLOT0_PADDED_END, 1, [0x14, 0x1A, 0x05, 0x15]);
        assert_eq!(v3b_1.len(), 116_736);
        let info_v3b_1 = validate_flash_image(&v3b_1).unwrap();
        assert_eq!(info_v3b_1.container_kind, ContainerKind::V3bBankedOsd);
        assert!(info_v3b_1.has_osd);

        let (v3b_2, _, _) =
            make_synthetic_v3_image(OSD_SLOT1_PADDED_END, 2, [0x14, 0x1A, 0x05, 0x15]);
        assert_eq!(v3b_2.len(), 137_216);
        let info_v3b_2 = validate_flash_image(&v3b_2).unwrap();
        assert_eq!(info_v3b_2.container_kind, ContainerKind::V3bBankedOsd);
        assert!(info_v3b_2.has_osd);
    }

    #[test]
    fn validate_flash_image_rejects_corrupt_mirror_bounds_and_mscf_mismatch() {
        let mut bad_magic = vec![0xFFu8; HEADER_LEN + 0x1000 + TRAILER_LEN];
        bad_magic[0..2].copy_from_slice(&[0x5A, 0xA5]);
        assert_eq!(
            validate_flash_image(&bad_magic),
            Err(ProtoError::UnknownContainerMagic(0x5A, 0xA5))
        );

        for bad_len in [0x0000u16, 0xFC01u16] {
            let mut img = vec![0xFFu8; HEADER_LEN + 0x100 + TRAILER_LEN];
            img[0..2].copy_from_slice(&[0x3C, 0xC3]);
            img[2..4].copy_from_slice(&bad_len.to_be_bytes());
            assert_eq!(
                validate_flash_image(&img),
                Err(ProtoError::InvalidV2CodeLen(bad_len))
            );
        }

        let (mut bad_mirror, _, _) =
            make_synthetic_v3_image(V3_TRAILER_END, 0, [0x14, 0x1A, 0x05, 0x15]);
        bad_mirror[HEADER_LEN + V3_BANK0_MIRROR_DST] ^= 0x55;
        let _ = seal_container(
            &mut bad_mirror,
            MagicClass::SpiFlash3cC3,
            V3_BANKED_CODE_LEN,
        );
        assert_eq!(parse_image(&bad_mirror).unwrap().v3_mirror_ok, Some(false));
        assert_eq!(
            validate_flash_image(&bad_mirror),
            Err(ProtoError::V3MirrorMismatch)
        );

        let mut bad_crc = vec![0xFFu8; HEADER_LEN + 0x2000 + TRAILER_LEN];
        bad_crc[0..12].copy_from_slice(&[
            0x3C, 0xC3, 0x20, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00,
        ]);
        bad_crc[HEADER_LEN + 0x0100..HEADER_LEN + 0x0100 + 48].copy_from_slice(&build_mscf_bytes(
            TARGET_MS2131,
            0x01,
            true,
        ));
        let _ = seal_container(&mut bad_crc, MagicClass::SpiFlash3cC3, 0x2000);
        assert!(matches!(
            validate_flash_image(&bad_crc),
            Err(ProtoError::MscfBadCrc { .. })
        ));

        let mut bad_cap = vec![0xFFu8; HEADER_LEN + 0x2000 + TRAILER_LEN];
        bad_cap[0..12].copy_from_slice(&[
            0x3C, 0xC3, 0x20, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00,
        ]);
        bad_cap[HEADER_LEN + 0x0100..HEADER_LEN + 0x0100 + 48].copy_from_slice(&build_mscf_bytes(
            TARGET_MS2131,
            0x21,
            false,
        ));
        let _ = seal_container(&mut bad_cap, MagicClass::SpiFlash3cC3, 0x2000);
        assert!(matches!(
            validate_flash_image(&bad_cap),
            Err(ProtoError::MscfFamilyMismatch(_))
        ));

        let (mut bad_target, _, _) =
            make_synthetic_v3_image(V3_TRAILER_END, 0, [0x14, 0x1A, 0x05, 0x15]);
        bad_target[HEADER_LEN + 0x0100..HEADER_LEN + 0x0100 + 48]
            .copy_from_slice(&build_mscf_bytes(TARGET_MS2131, 0x21, false));
        let _ = seal_container(
            &mut bad_target,
            MagicClass::SpiFlash3cC3,
            V3_BANKED_CODE_LEN,
        );
        assert!(matches!(
            validate_flash_image(&bad_target),
            Err(ProtoError::MscfFamilyMismatch(_))
        ));
    }

    #[test]
    fn pack_v2_pack_v3_and_roundtrip_verify_match_layout() {
        let code_v2 = vec![0xA5u8; 0x1234];
        let opts = PackOptions {
            vid: 0x345F,
            pid: 0x2131,
            video_str: Some("Open2131"),
            audio_str: Some("OpenAudio"),
            ..PackOptions::default()
        };
        let packed_v2 = pack_v2(&code_v2, &opts).unwrap();
        assert_eq!(packed_v2.len(), HEADER_LEN + 0x1234 + TRAILER_LEN);
        assert_eq!(&packed_v2[0..2], &[0x3C, 0xC3]);
        assert_eq!(
            &packed_v2[0x0C..0x10],
            &[26u8, 11, 24, 0],
            "default build stamp must match [26, 11, 24, 0]"
        );
        let rt_v2 = roundtrip_verify(&packed_v2).unwrap();
        assert_eq!(rt_v2.kind, ContainerKind::V2Flat);
        assert_eq!(rt_v2.len_field, 0x1234);
        assert!(!rt_v2.is_v3);
        let rep_v2 = parse_image(&packed_v2).unwrap();
        assert!(rep_v2.header_checksum_ok && rep_v2.code_checksum_ok);
        assert_eq!(rep_v2.header.vid, Some(0x345F));
        assert_eq!(rep_v2.header.pid, Some(0x2131));
        assert_eq!(rep_v2.header.video_slot.value.as_deref(), Some("Open2131"));
        assert_eq!(rep_v2.header.audio_slot.value.as_deref(), Some("OpenAudio"));

        let mut corrupt_v2 = packed_v2.clone();
        *corrupt_v2.last_mut().unwrap() ^= 0x01;
        assert!(roundtrip_verify(&corrupt_v2).is_err());

        assert!(pack_v2(&vec![0xFFu8; 0x8000], &PackOptions::default()).is_err());
        assert!(pack_v2(&[], &PackOptions::default()).is_err());

        let mut code_v3 = vec![0xFFu8; V3_BANKED_CODE_LEN];
        code_v3[0..16].fill(0x11);
        for (i, b) in code_v3[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]
            .iter_mut()
            .enumerate()
        {
            *b = i as u8;
        }
        code_v3[0x10000..0x10010].fill(0x22);
        let packed_v3a = pack_v3(&code_v3, &PackOptions::default(), None).unwrap();
        assert_eq!(packed_v3a.len(), V3_TRAILER_END);
        assert_eq!(
            &packed_v3a[HEADER_LEN + V3_BANK0_MIRROR_DST
                ..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN],
            &code_v3[V3_COMMON_MIRROR_SRC..V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN]
        );
        let rt_v3a = roundtrip_verify(&packed_v3a).unwrap();
        assert_eq!(rt_v3a.kind, ContainerKind::V3Banked);
        assert_eq!(rt_v3a.len_field, 0x8000);
        assert!(rt_v3a.is_v3);

        let mut bad_b0 = code_v3.clone();
        bad_b0[V3_BANK0_MIRROR_DST] = 0x00;
        assert!(pack_v3(&bad_b0, &PackOptions::default(), None).is_err());

        let osd = vec![0x5Au8; OSD_BYTE_LEN];
        let packed_v3b = pack_v3(&code_v3, &PackOptions::default(), Some(&osd)).unwrap();
        assert_eq!(packed_v3b.len(), OSD_SLOT0_PADDED_END);
        assert!(
            packed_v3b[V3_TRAILER_END..OSD_SLOT0_OFFSET]
                .iter()
                .all(|&b| b == 0xFF)
        );
        assert_eq!(
            &packed_v3b[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_BYTE_LEN],
            osd.as_slice()
        );
        assert!(
            packed_v3b[OSD_SLOT0_OFFSET + OSD_BYTE_LEN..OSD_SLOT0_PADDED_END]
                .iter()
                .all(|&b| b == 0xFF)
        );
        let rt_v3b = roundtrip_verify(&packed_v3b).unwrap();
        assert_eq!(rt_v3b.kind, ContainerKind::V3bBankedOsd);
        assert!(rt_v3b.is_v3);
        let rep_v3b = parse_image(&packed_v3b).unwrap();
        assert_eq!(rep_v3b.container_kind, ContainerKind::V3bBankedOsd);
        assert!(rep_v3b.header_checksum_ok && rep_v3b.code_checksum_ok);
    }

    #[test]
    fn encode_osd_4bpp_nibble_order_and_all_16_levels_match_firmware() {
        let mut rgba = vec![0u8; OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT * 4];
        let mut expected = [0u8; OSD_LOGO_RAW_LEN];
        let row_bytes = OSD_LOGO_WIDTH / 2;

        for y in 0..OSD_LOGO_HEIGHT {
            for x in 0..OSD_LOGO_WIDTH {
                let nibble = ((x + y * 3) & 0x0F) as u8;
                let luma = nibble * 17;
                let off = (y * OSD_LOGO_WIDTH + x) * 4;
                rgba[off] = luma;
                rgba[off + 1] = luma;
                rgba[off + 2] = luma;
                rgba[off + 3] = 255;
            }
            for x_pair in 0..row_bytes {
                let hi = (((x_pair * 2) + y * 3) & 0x0F) as u8;
                let lo = (((x_pair * 2 + 1) + y * 3) & 0x0F) as u8;
                expected[y * row_bytes + x_pair] = (hi << 4) | lo;
            }
        }

        let encoded = encode_osd_4bpp_from_rgba(
            OSD_LOGO_WIDTH as u32,
            OSD_LOGO_HEIGHT as u32,
            &rgba,
            OsdFit::Contain,
            false,
        )
        .unwrap();
        assert_eq!(encoded, expected);

        let mut asym = vec![0u8; OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT * 4];
        asym[0..4].copy_from_slice(&[0xA * 17, 0xA * 17, 0xA * 17, 255]);
        asym[4..8].copy_from_slice(&[0x3 * 17, 0x3 * 17, 0x3 * 17, 255]);
        let asym_out = encode_osd_4bpp_from_rgba(
            OSD_LOGO_WIDTH as u32,
            OSD_LOGO_HEIGHT as u32,
            &asym,
            OsdFit::Stretch,
            false,
        )
        .unwrap();
        assert_eq!(asym_out[0], 0xA3);
        assert!(asym_out[1..].iter().all(|&b| b == 0));
    }

    #[test]
    fn encode_osd_4bpp_alpha_over_black_and_rec709_luma() {
        let mut rgba = vec![0u8; OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT * 4];
        let set_px = |buf: &mut [u8], x: usize, px: [u8; 4]| {
            buf[x * 4..x * 4 + 4].copy_from_slice(&px);
        };
        // (0,0): pure red -> (54*255+128)>>8 = 54 -> round(54/17) = 3
        set_px(&mut rgba, 0, [255, 0, 0, 255]);
        // (1,0): pure green -> (183*255+128)>>8 = 182 -> round(182/17) = 11 (0xB)
        set_px(&mut rgba, 1, [0, 255, 0, 255]);
        // (2,0): pure blue -> (19*255+128)>>8 = 19 -> round(19/17) = 1
        set_px(&mut rgba, 2, [0, 0, 255, 255]);
        // (3,0): transparent white -> composited over black = 0
        set_px(&mut rgba, 3, [255, 255, 255, 0]);
        // (4,0): 50% alpha white -> luma 128 -> round(128/17) = 8
        set_px(&mut rgba, 4, [255, 255, 255, 128]);
        // (5,0): opaque white -> luma 255 -> 15 (0xF)
        set_px(&mut rgba, 5, [255, 255, 255, 255]);

        let out = encode_osd_4bpp_from_rgba(
            OSD_LOGO_WIDTH as u32,
            OSD_LOGO_HEIGHT as u32,
            &rgba,
            OsdFit::Contain,
            false,
        )
        .unwrap();
        assert_eq!(out[0], 0x3B);
        assert_eq!(out[1], 0x10);
        assert_eq!(out[2], 0x8F);
    }

    #[test]
    fn encode_osd_4bpp_contain_letterbox_pillarbox_and_stretch() {
        let row_bytes = OSD_LOGO_WIDTH / 2;

        let wide_rgba = vec![255u8; 520 * 50 * 4];
        let wide_contain =
            encode_osd_4bpp_from_rgba(520, 50, &wide_rgba, OsdFit::Contain, false).unwrap();
        // dst_w = 260, dst_h = 25, off_y = (77 - 25) / 2 = 26 -> rows 0..26 and 51..77 are black.
        assert!(wide_contain[0..26 * row_bytes].iter().all(|&b| b == 0));
        assert!(
            wide_contain[26 * row_bytes..51 * row_bytes]
                .iter()
                .all(|&b| b == 0xFF)
        );
        assert!(wide_contain[51 * row_bytes..].iter().all(|&b| b == 0));

        let wide_stretch =
            encode_osd_4bpp_from_rgba(520, 50, &wide_rgba, OsdFit::Stretch, false).unwrap();
        assert!(wide_stretch.iter().all(|&b| b == 0xFF));

        let sq_rgba = vec![255u8; 77 * 77 * 4];
        let sq_contain =
            encode_osd_4bpp_from_rgba(77, 77, &sq_rgba, OsdFit::Contain, false).unwrap();
        for y in 0..OSD_LOGO_HEIGHT {
            let row = &sq_contain[y * row_bytes..(y + 1) * row_bytes];
            // Pixels 0..90 (bytes 0..45) are black; pixel 90=black, pixel 91=white -> byte 45 = 0x0F.
            assert!(row[0..45].iter().all(|&b| b == 0));
            assert_eq!(row[45], 0x0F);
            // Pixels 92..168 (bytes 46..84) are white (0xFF).
            assert!(row[46..84].iter().all(|&b| b == 0xFF));
            // Pixels 168..260 (bytes 84..130) are black.
            assert!(row[84..].iter().all(|&b| b == 0));
        }

        let sq_stretch =
            encode_osd_4bpp_from_rgba(77, 77, &sq_rgba, OsdFit::Stretch, false).unwrap();
        assert!(sq_stretch.iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn encode_osd_4bpp_dithering_and_invalid_input_guards() {
        // Constant mid-gray 128 sits between 7*17=119 and 8*17=136.
        let mut mid_rgba = vec![0u8; OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT * 4];
        for px in mid_rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[128, 128, 128, 255]);
        }
        let nodither = encode_osd_4bpp_from_rgba(
            OSD_LOGO_WIDTH as u32,
            OSD_LOGO_HEIGHT as u32,
            &mid_rgba,
            OsdFit::Contain,
            false,
        )
        .unwrap();
        assert!(nodither.iter().all(|&b| b == 0x88));

        let dithered = encode_osd_4bpp_from_rgba(
            OSD_LOGO_WIDTH as u32,
            OSD_LOGO_HEIGHT as u32,
            &mid_rgba,
            OsdFit::Contain,
            true,
        )
        .unwrap();
        let mut count7 = 0usize;
        let mut count8 = 0usize;
        let mut sum = 0u64;
        for &byte in &dithered {
            for nib in [byte >> 4, byte & 0x0F] {
                if nib == 7 {
                    count7 += 1;
                } else if nib == 8 {
                    count8 += 1;
                }
                sum += u64::from(nib);
            }
        }
        let total = OSD_LOGO_WIDTH * OSD_LOGO_HEIGHT;
        assert!(count7 > 1_000 && count8 > 1_000);
        let mean = (sum as f64) / (total as f64);
        assert!(
            (mean - (128.0 / 17.0)).abs() < 0.05,
            "dithered mean {mean} should approximate 128/17"
        );

        let mut sq_mid = vec![0u8; 77 * 77 * 4];
        for px in sq_mid.chunks_exact_mut(4) {
            px.copy_from_slice(&[128, 128, 128, 255]);
        }
        let sq_dith = encode_osd_4bpp_from_rgba(77, 77, &sq_mid, OsdFit::Contain, true).unwrap();
        let row_bytes = OSD_LOGO_WIDTH / 2;
        for y in 0..OSD_LOGO_HEIGHT {
            let row = &sq_dith[y * row_bytes..(y + 1) * row_bytes];
            assert!(row[0..45].iter().all(|&b| b == 0));
            assert_eq!(row[45] >> 4, 0);
            assert!(row[84..].iter().all(|&b| b == 0));
        }

        assert!(matches!(
            encode_osd_4bpp_from_rgba(0, 10, &[], OsdFit::Contain, false),
            Err(ProtoError::InvalidOsdInput(_))
        ));
        assert!(matches!(
            encode_osd_4bpp_from_rgba(10, 0, &[], OsdFit::Contain, false),
            Err(ProtoError::InvalidOsdInput(_))
        ));
        assert!(matches!(
            encode_osd_4bpp_from_rgba(4, 4, &[0u8; 60], OsdFit::Contain, false),
            Err(ProtoError::InvalidOsdInput(_))
        ));
    }

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 55 bytes (fits in single block) and 56 bytes (spills length into second block)
        assert_eq!(
            sha256_hex(&[b'a'; 55]),
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"
        );
        assert_eq!(
            sha256_hex(&[b'a'; 56]),
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"
        );
    }

    #[test]
    fn patch_v3b_osd_slot0_succeeds_on_v3b_and_rejects_v2_v3a_and_corrupt() {
        let mut new_slot0 = [0u8; OSD_LOGO_RAW_LEN];
        for (i, b) in new_slot0.iter_mut().enumerate() {
            *b = ((i * 7 + 3) & 0xFF) as u8;
        }

        let (orig_v3b, _, _) =
            make_synthetic_v3_image(OSD_SLOT0_PADDED_END, 1, [0x14, 0x1A, 0x05, 0x15]);
        let mut patched = orig_v3b.clone();
        patch_v3b_osd_slot0(&mut patched, &new_slot0).unwrap();
        assert_eq!(&patched[..OSD_SLOT0_OFFSET], &orig_v3b[..OSD_SLOT0_OFFSET]);
        assert_eq!(
            &patched[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN],
            &new_slot0
        );
        assert_eq!(
            &patched[OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN..],
            &orig_v3b[OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN..]
        );
        let rep = parse_image(&patched).unwrap();
        assert_eq!(rep.container_kind, ContainerKind::V3bBankedOsd);
        assert!(rep.header_checksum_ok && rep.code_checksum_ok);
        assert_eq!(rep.osd_slots[0].sha256, sha256_hex(&new_slot0));

        let mut v2 = pack_v2(&vec![0x55u8; 0x1000], &PackOptions::default()).unwrap();
        assert!(matches!(
            patch_v3b_osd_slot0(&mut v2, &new_slot0),
            Err(ProtoError::UnsupportedOsdContainer {
                kind: ContainerKind::V2Flat,
                ..
            })
        ));

        let (mut v3a_exact, _, _) =
            make_synthetic_v3_image(V3_TRAILER_END, 0, [0x14, 0x1A, 0x05, 0x15]);
        assert!(matches!(
            patch_v3b_osd_slot0(&mut v3a_exact, &new_slot0),
            Err(ProtoError::UnsupportedOsdContainer {
                kind: ContainerKind::V3Banked,
                ..
            })
        ));

        let (mut v3a_dump, _, _) = make_synthetic_v3_image(0x40000, 0, [0x14, 0x1A, 0x05, 0x15]);
        assert!(matches!(
            patch_v3b_osd_slot0(&mut v3a_dump, &new_slot0),
            Err(ProtoError::UnsupportedOsdContainer {
                kind: ContainerKind::V3Banked,
                ..
            })
        ));

        let mut corrupt_v3b = orig_v3b.clone();
        corrupt_v3b[HEADER_LEN] ^= 0x01;
        let before_slot0 =
            corrupt_v3b[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN].to_vec();
        assert!(matches!(
            patch_v3b_osd_slot0(&mut corrupt_v3b, &new_slot0),
            Err(ProtoError::CorruptInputImage {
                header_ok: true,
                code_ok: false,
            })
        ));
        assert_eq!(
            &corrupt_v3b[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN],
            before_slot0.as_slice()
        );

        // When MSCF is present, CAP_OSD (0x40) is required; missing CAP_OSD rejects cleanly
        // without modifying OSD slot 0, while present CAP_OSD succeeds.
        use crate::proto::cfg::{CAP_HDMI_TX, CAP_OSD, CAP_S_SERIES};
        let make_v3b_with_mscf =
            |cap_flags: u8| -> Vec<u8> {
                let mut img = orig_v3b.clone();
                img[HEADER_LEN + 0x0100..HEADER_LEN + 0x0100 + 48]
                    .copy_from_slice(&build_mscf_bytes(TARGET_MS2131S, cap_flags, false));
                let mut mirror = [0u8; V3_MIRROR_LEN];
                mirror.copy_from_slice(
                    &img[HEADER_LEN + V3_COMMON_MIRROR_SRC
                        ..HEADER_LEN + V3_COMMON_MIRROR_SRC + V3_MIRROR_LEN],
                );
                img[HEADER_LEN + V3_BANK0_MIRROR_DST
                    ..HEADER_LEN + V3_BANK0_MIRROR_DST + V3_MIRROR_LEN]
                    .copy_from_slice(&mirror);
                let _ = seal_container(&mut img, MagicClass::SpiFlash3cC3, V3_BANKED_CODE_LEN);
                img
            };

        let mut v3b_no_osd_cap = make_v3b_with_mscf(CAP_HDMI_TX | CAP_S_SERIES);
        let before_no_cap =
            v3b_no_osd_cap[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN].to_vec();
        let err_cap = patch_v3b_osd_slot0(&mut v3b_no_osd_cap, &new_slot0).unwrap_err();
        assert!(
            matches!(err_cap, ProtoError::InvalidMscf(ref msg) if msg.contains("CAP_OSD")),
            "expected InvalidMscf(CAP_OSD), got {err_cap:?}"
        );
        assert_eq!(
            &v3b_no_osd_cap[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN],
            before_no_cap.as_slice()
        );

        let mut v3b_with_osd_cap = make_v3b_with_mscf(CAP_HDMI_TX | CAP_S_SERIES | CAP_OSD);
        patch_v3b_osd_slot0(&mut v3b_with_osd_cap, &new_slot0).unwrap();
        assert_eq!(
            &v3b_with_osd_cap[OSD_SLOT0_OFFSET..OSD_SLOT0_OFFSET + OSD_LOGO_RAW_LEN],
            &new_slot0
        );
    }

    #[cfg(feature = "osd-png")]
    #[test]
    fn encode_osd_4bpp_from_png_decodes_rgb_rgba_and_grayscale() {
        let make_png = |color: png::ColorType, data: &[u8]| -> Vec<u8> {
            let mut out = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut out, 2, 2);
                enc.set_color(color);
                enc.set_depth(png::BitDepth::Eight);
                let mut writer = enc.write_header().unwrap();
                writer.write_image_data(data).unwrap();
            }
            out
        };

        let rgb_png = make_png(png::ColorType::Rgb, &[0xFF; 2 * 2 * 3]);
        let (w, h, slot_rgb) = encode_osd_4bpp_from_png(&rgb_png, OsdFit::Stretch, false).unwrap();
        assert_eq!((w, h), (2, 2));
        assert!(slot_rgb.iter().all(|&b| b == 0xFF));

        let rgba_png = make_png(png::ColorType::Rgba, &[0xFF, 0xFF, 0xFF, 0x00].repeat(4));
        let (_, _, slot_rgba) =
            encode_osd_4bpp_from_png(&rgba_png, OsdFit::Stretch, false).unwrap();
        assert!(slot_rgba.iter().all(|&b| b == 0x00));

        let gray_png = make_png(png::ColorType::Grayscale, &[0xFF; 4]);
        let (_, _, slot_gray) =
            encode_osd_4bpp_from_png(&gray_png, OsdFit::Contain, false).unwrap();
        assert_eq!(slot_gray.len(), OSD_LOGO_RAW_LEN);
        assert!(slot_gray.contains(&0xFF));

        let ga_png = make_png(png::ColorType::GrayscaleAlpha, &[0xFF, 0xFF].repeat(4));
        let (_, _, slot_ga) = encode_osd_4bpp_from_png(&ga_png, OsdFit::Stretch, false).unwrap();
        assert!(slot_ga.iter().all(|&b| b == 0xFF));

        assert!(matches!(
            encode_osd_4bpp_from_png(b"not a png", OsdFit::Contain, false),
            Err(ProtoError::InvalidOsdInput(_))
        ));
    }
}
