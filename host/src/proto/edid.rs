// SPDX-License-Identifier: GPL-2.0-only

//! EDID 1.3/1.4 and CTA-861 scanner, checksum validator, and summary decoder.

use serde::{Deserialize, Serialize};

use crate::proto::ProtoError;

pub const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
pub const EDID_BLOCK_SIZE: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EdidDtd {
    pub pixel_clock_khz: u32,
    pub h_active: u16,
    pub h_blank: u16,
    pub v_active: u16,
    pub v_blank: u16,
    pub refresh_hz: f32,
    pub interlaced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CtaAudioDesc {
    pub format_code: u8,
    pub format_name: String,
    pub max_channels: u8,
    pub sample_rates_khz: Vec<u16>,
    pub lpcm_bit_depths: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cta861Summary {
    pub revision: u8,
    pub basic_audio: bool,
    pub ycbcr444: bool,
    pub ycbcr422: bool,
    pub vics: Vec<u8>,
    pub max_tmds_mhz: Option<u16>,
    pub audio_descriptors: Vec<CtaAudioDesc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdidSummary {
    pub size_bytes: usize,
    pub extension_count: u8,
    pub checksums_valid: bool,
    pub manufacturer: String,
    pub product_code: u16,
    pub serial_number: u32,
    pub manufacture_week: u8,
    pub manufacture_year: u16,
    pub version: String,
    pub monitor_name: Option<String>,
    pub preferred_timing: Option<EdidDtd>,
    pub cta861: Option<Cta861Summary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdidBlockMatch {
    pub offset: usize,
    pub summary: EdidSummary,
    #[serde(skip)]
    pub raw: Vec<u8>,
}

pub fn block_checksum_valid(block: &[u8]) -> bool {
    if block.len() != EDID_BLOCK_SIZE {
        return false;
    }
    let sum = block.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    sum == 0
}

fn decode_pnp_id(b0: u8, b1: u8) -> String {
    let raw = u16::from_be_bytes([b0, b1]);
    let c1 = (((raw >> 10) & 0x1F) as u8).saturating_add(b'@');
    let c2 = (((raw >> 5) & 0x1F) as u8).saturating_add(b'@');
    let c3 = ((raw & 0x1F) as u8).saturating_add(b'@');
    let to_char = |b: u8| {
        if b.is_ascii_uppercase() {
            b as char
        } else {
            '?'
        }
    };
    format!("{}{}{}", to_char(c1), to_char(c2), to_char(c3))
}

fn parse_dtd(dtd: &[u8]) -> Option<EdidDtd> {
    if dtd.len() < 18 {
        return None;
    }
    let pix_10khz = u16::from_le_bytes([dtd[0], dtd[1]]);
    if pix_10khz == 0 {
        return None;
    }
    let pixel_clock_khz = u32::from(pix_10khz) * 10;
    let h_active = u16::from(dtd[2]) | (u16::from(dtd[4] & 0xF0) << 4);
    let h_blank = u16::from(dtd[3]) | (u16::from(dtd[4] & 0x0F) << 8);
    let v_active = u16::from(dtd[5]) | (u16::from(dtd[7] & 0xF0) << 4);
    let v_blank = u16::from(dtd[6]) | (u16::from(dtd[7] & 0x0F) << 8);
    let interlaced = (dtd[17] & 0x80) != 0;

    let h_total = u32::from(h_active) + u32::from(h_blank);
    let v_total = u32::from(v_active) + u32::from(v_blank);
    if h_total == 0 || v_total == 0 {
        return None;
    }
    let refresh_hz =
        (f64::from(pixel_clock_khz) * 1000.0 / (f64::from(h_total) * f64::from(v_total))) as f32;

    Some(EdidDtd {
        pixel_clock_khz,
        h_active,
        h_blank,
        v_active,
        v_blank,
        refresh_hz,
        interlaced,
    })
}

fn parse_cta861(ext: &[u8]) -> Option<Cta861Summary> {
    if ext.len() != EDID_BLOCK_SIZE || ext[0] != 0x02 {
        return None;
    }
    let revision = ext[1];
    let dtd_offset = usize::from(ext[2]).min(127);
    let flags = ext[3];
    let basic_audio = (flags & 0x40) != 0;
    let ycbcr444 = (flags & 0x20) != 0;
    let ycbcr422 = (flags & 0x10) != 0;

    let mut vics = Vec::new();
    let mut max_tmds_mhz = None;
    let mut audio_descriptors = Vec::new();

    if dtd_offset >= 4 {
        let mut pos = 4;
        while pos < dtd_offset {
            let hdr = ext[pos];
            let tag = (hdr >> 5) & 0x07;
            let len = usize::from(hdr & 0x1F);
            pos += 1;
            if pos + len > dtd_offset {
                break;
            }
            let body = &ext[pos..pos + len];
            pos += len;

            match tag {
                // Audio Data Block
                1 => {
                    for sad in body.chunks_exact(3) {
                        let format_code = (sad[0] >> 3) & 0x0F;
                        let max_channels = (sad[0] & 0x07) + 1;
                        let format_name = match format_code {
                            1 => "LPCM",
                            2 => "AC-3",
                            3 => "MPEG-1",
                            4 => "MP3",
                            5 => "MPEG-2",
                            6 => "AAC",
                            7 => "DTS",
                            10 => "E-AC-3",
                            12 => "TrueHD",
                            _ => "other",
                        };
                        let mut rates = Vec::new();
                        let rate_table = [32u16, 44, 48, 88, 96, 176, 192];
                        for (bit, &khz) in rate_table.iter().enumerate() {
                            if (sad[1] & (1 << bit)) != 0 {
                                rates.push(khz);
                            }
                        }
                        let mut bits = Vec::new();
                        if format_code == 1 {
                            if (sad[2] & 0x01) != 0 {
                                bits.push(16);
                            }
                            if (sad[2] & 0x02) != 0 {
                                bits.push(20);
                            }
                            if (sad[2] & 0x04) != 0 {
                                bits.push(24);
                            }
                        }
                        audio_descriptors.push(CtaAudioDesc {
                            format_code,
                            format_name: format_name.to_string(),
                            max_channels,
                            sample_rates_khz: rates,
                            lpcm_bit_depths: bits,
                        });
                    }
                }
                // Video Data Block
                2 => {
                    for &svd in body {
                        if svd == 0 || svd == 0x80 {
                            continue;
                        }
                        let vic = if (1..=64).contains(&(svd & 0x7F)) {
                            svd & 0x7F
                        } else {
                            svd
                        };
                        if !vics.contains(&vic) {
                            vics.push(vic);
                        }
                    }
                }
                // Vendor-Specific Data Block (HDMI 1.4 OUI 00-0C-03 or HDMI Forum C4-5D-D8)
                3 if body.len() >= 3 => {
                    if body[0..3] == [0x03, 0x0C, 0x00] && body.len() >= 7 && body[6] > 0 {
                        let mhz = u16::from(body[6]) * 5;
                        max_tmds_mhz = Some(max_tmds_mhz.map_or(mhz, |cur: u16| cur.max(mhz)));
                    } else if body[0..3] == [0xD8, 0x5D, 0xC4] && body.len() >= 5 && body[4] > 0 {
                        let mhz = u16::from(body[4]) * 5;
                        max_tmds_mhz = Some(max_tmds_mhz.map_or(mhz, |cur: u16| cur.max(mhz)));
                    }
                }
                // Extended tag: YCbCr 4:2:0 Video Data Block (0x0E)
                7 if !body.is_empty() && body[0] == 0x0E => {
                    for &vic in &body[1..] {
                        if vic != 0 && !vics.contains(&vic) {
                            vics.push(vic);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Some(Cta861Summary {
        revision,
        basic_audio,
        ycbcr444,
        ycbcr422,
        vics,
        max_tmds_mhz,
        audio_descriptors,
    })
}

pub fn parse_edid(data: &[u8]) -> Result<EdidSummary, ProtoError> {
    if data.len() < EDID_BLOCK_SIZE {
        return Err(ProtoError::InvalidEdid("buffer shorter than 128 bytes"));
    }
    if data[0..8] != EDID_HEADER {
        return Err(ProtoError::InvalidEdid("missing 8-byte EDID header"));
    }

    let base = &data[0..EDID_BLOCK_SIZE];
    let declared_ext = base[126];
    let max_avail_ext = ((data.len() / EDID_BLOCK_SIZE) - 1).min(usize::from(declared_ext)) as u8;
    let total_bytes = (1 + usize::from(max_avail_ext)) * EDID_BLOCK_SIZE;

    let mut checksums_valid = block_checksum_valid(base);
    let mut cta861 = None;
    for ext_idx in 0..usize::from(max_avail_ext) {
        let start = (1 + ext_idx) * EDID_BLOCK_SIZE;
        let blk = &data[start..start + EDID_BLOCK_SIZE];
        if !block_checksum_valid(blk) {
            checksums_valid = false;
        }
        if cta861.is_none() && blk[0] == 0x02 {
            cta861 = parse_cta861(blk);
        }
    }

    let manufacturer = decode_pnp_id(base[8], base[9]);
    let product_code = u16::from_le_bytes([base[10], base[11]]);
    let serial_number = u32::from_le_bytes([base[12], base[13], base[14], base[15]]);
    let manufacture_week = base[16];
    let manufacture_year = 1990u16 + u16::from(base[17]);
    let version = format!("{}.{}", base[18], base[19]);

    let mut preferred_timing = None;
    let mut monitor_name = None;

    for slot in 0..4 {
        let off = 54 + slot * 18;
        let desc = &base[off..off + 18];
        if desc[0] != 0 || desc[1] != 0 {
            if preferred_timing.is_none() {
                preferred_timing = parse_dtd(desc);
            }
        } else if desc[2] == 0 && desc[3] == 0xFC && monitor_name.is_none() {
            let text_bytes = &desc[5..18];
            let end = text_bytes
                .iter()
                .position(|&b| b == 0x0A || b == 0x00)
                .unwrap_or(text_bytes.len());
            let name: String = text_bytes[..end]
                .iter()
                .map(|&b| {
                    if b.is_ascii_graphic() || b == b' ' {
                        b as char
                    } else {
                        ' '
                    }
                })
                .collect();
            let trimmed = name.trim().to_string();
            if !trimmed.is_empty() {
                monitor_name = Some(trimmed);
            }
        }
    }

    Ok(EdidSummary {
        size_bytes: total_bytes,
        extension_count: declared_ext,
        checksums_valid,
        manufacturer,
        product_code,
        serial_number,
        manufacture_week,
        manufacture_year,
        version,
        monitor_name,
        preferred_timing,
        cta861,
    })
}

pub fn scan_edids(haystack: &[u8]) -> Vec<EdidBlockMatch> {
    let mut out = Vec::new();
    if haystack.len() < EDID_BLOCK_SIZE {
        return out;
    }

    let mut i = 0;
    while i + EDID_BLOCK_SIZE <= haystack.len() {
        if haystack[i..i + 8] == EDID_HEADER {
            let base = &haystack[i..i + EDID_BLOCK_SIZE];
            if block_checksum_valid(base) {
                let declared_ext = usize::from(base[126]).min(3);
                let mut valid_ext = 0usize;
                for e in 0..declared_ext {
                    let s = i + (1 + e) * EDID_BLOCK_SIZE;
                    if s + EDID_BLOCK_SIZE <= haystack.len()
                        && block_checksum_valid(&haystack[s..s + EDID_BLOCK_SIZE])
                    {
                        valid_ext += 1;
                    } else {
                        break;
                    }
                }
                let total_len = (1 + valid_ext) * EDID_BLOCK_SIZE;
                let slice = &haystack[i..i + total_len];
                if let Ok(summary) = parse_edid(slice) {
                    out.push(EdidBlockMatch {
                        offset: i,
                        summary,
                        raw: slice.to_vec(),
                    });
                    i += total_len;
                    continue;
                }
            }
        }
        i += 1;
    }

    out
}

#[cfg(test)]
pub(crate) const OPEN_OMS_EDID: [u8; 256] = [
    // Block 0: EDID 1.3 Base (PnP ID "OMS", "MS2131 Open", checksum 0x7B)
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x3D, 0xB3, 0x31, 0x21, 0x00, 0x00, 0x00, 0x00,
    0x2F, 0x24, 0x01, 0x03, 0x80, 0x40, 0x24, 0x78, 0x0E, 0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26,
    0x0F, 0x50, 0x54, 0x21, 0x08, 0x00, 0x81, 0x80, 0xA9, 0x40, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3A, 0x80, 0x18, 0x71, 0x38, 0x2D, 0x40, 0x58, 0x2C,
    0x45, 0x00, 0x80, 0x68, 0x21, 0x00, 0x00, 0x1E, 0x00, 0x00, 0x00, 0xFD, 0x00, 0x18, 0x78, 0x0F,
    0x87, 0x1E, 0x00, 0x0A, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xFC, 0x00, 0x4D,
    0x53, 0x32, 0x31, 0x33, 0x31, 0x20, 0x4F, 0x70, 0x65, 0x6E, 0x0A, 0x20, 0x00, 0x00, 0x00, 0x10,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x7B,
    // Block 1: CTA-861 Rev 3 Extension (basic audio, VIC 16, checksum 0x44)
    0x02, 0x03, 0x37, 0xF1, 0x53, 0x10, 0x1F, 0x22, 0x20, 0x3F, 0x40, 0x04, 0x13, 0x3E, 0x2F, 0x29,
    0x02, 0x11, 0x01, 0x5F, 0x5E, 0x5D, 0x64, 0x62, 0x23, 0x09, 0x07, 0x07, 0x83, 0x01, 0x00, 0x00,
    0x6E, 0x03, 0x0C, 0x00, 0x10, 0x00, 0x00, 0x3C, 0x20, 0x00, 0x80, 0x01, 0x02, 0x03, 0x04, 0xE2,
    0x00, 0xCA, 0xE4, 0x0E, 0x61, 0x60, 0x66, 0x56, 0x5E, 0x00, 0xA0, 0xA0, 0xA0, 0x29, 0x50, 0x30,
    0x20, 0x35, 0x00, 0x80, 0x68, 0x21, 0x00, 0x00, 0x1A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x44,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_and_parse_open_oms_edid_in_firmware_buffer() {
        let mut buf = vec![0xFFu8; 8192];
        buf[0x0100..0x0108].copy_from_slice(&EDID_HEADER);
        buf[0x1234..0x1234 + OPEN_OMS_EDID.len()].copy_from_slice(&OPEN_OMS_EDID);

        let edids = scan_edids(&buf);
        assert_eq!(edids.len(), 1);
        let first = &edids[0];
        assert_eq!(first.offset, 0x1234);
        assert_eq!(first.raw, OPEN_OMS_EDID);
        assert!(first.summary.checksums_valid);
        assert_eq!(first.summary.size_bytes, 256);
        assert_eq!(first.summary.manufacturer, "OMS");
        assert_eq!(first.summary.product_code, 0x2131);
        assert_eq!(first.summary.monitor_name.as_deref(), Some("MS2131 Open"));
        let dtd = first.summary.preferred_timing.expect("preferred DTD");
        assert_eq!(dtd.h_active, 1920);
        assert_eq!(dtd.v_active, 1080);
        let cta = first.summary.cta861.as_ref().expect("CTA-861");
        assert!(cta.basic_audio);
        assert!(cta.vics.contains(&16));
    }

    #[test]
    fn parse_cta861_skips_reserved_svd_zero_and_0x80() {
        let mut blk = [0u8; EDID_BLOCK_SIZE];
        blk[0] = 0x02;
        blk[1] = 0x03;
        blk[2] = 10; // DTD offset (data block collection in bytes 4..10)
        blk[3] = 0xF0;
        // Video Data Block (tag=2, len=5): 0x00, 0x80 (reserved), 0x90 (native VIC 16),
        // 0x61 (VIC 97), 0x1F (VIC 31).
        blk[4..10].copy_from_slice(&[0x45, 0x00, 0x80, 0x90, 0x61, 0x1F]);
        let sum: u8 = blk[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        blk[127] = 0u8.wrapping_sub(sum);

        let cta = parse_cta861(&blk).expect("CTA-861");
        assert_eq!(cta.vics, vec![16, 97, 31]);
    }
}
