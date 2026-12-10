//! Split an Annex-B byte stream (arbitrary chunk boundaries) into access
//! units. Used for the synthetic demo source, whose encoder emits arbitrary
//! slices; the device path already delivers one access unit per packet.

use ac_protocol::Codec;

pub struct AnnexBSplitter {
    codec: Codec,
    buf: Vec<u8>,
}

impl AnnexBSplitter {
    pub fn new(codec: Codec) -> Self {
        Self {
            codec,
            buf: Vec::new(),
        }
    }

    /// Feed a chunk; returns the access units completed by it (each one
    /// starting with a start code). The last, possibly incomplete, access
    /// unit stays buffered until more data arrives.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        if self.codec == Codec::Av1 {
            // AV1 units are length-prefixed OBUs in the device stream; the
            // demo never produces AV1, so pass chunks through untouched.
            return vec![chunk.to_vec()];
        }
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(cut) = self.complete_prefix_len() {
            if cut == 0 {
                break;
            }
            out.push(self.buf.drain(..cut).collect());
        }
        out
    }

    /// Length of the longest prefix of `buf` made of complete access units.
    fn complete_prefix_len(&self) -> Option<usize> {
        let starts = start_code_positions(&self.buf);
        if starts.len() < 2 {
            return None;
        }
        // Group NAL units into access units. A new picture starts at:
        // - a separator NAL (AUD/SPS/VPS/PPS) after a slice, or
        // - a slice that is the first slice of a picture (H.264:
        //   first_mb_in_slice == 0; HEVC: first_slice_segment_in_pic == 1)
        //   after a previous slice. This keeps multi-slice pictures
        //   (x264 with sliced threads) in one access unit.
        let mut has_slice = false;
        let mut cut = None;
        for (idx, &pos) in starts.iter().enumerate() {
            let (nal_type, header_len) = nal_header(&self.buf, pos, self.codec)?;
            let is_slice = is_slice_nal(self.codec, nal_type);
            let first_slice =
                is_slice && is_first_slice_of_picture(&self.buf[pos + header_len..], self.codec);
            let starts_new =
                idx > 0 && has_slice && (first_slice || is_separator_nal(self.codec, nal_type));
            if starts_new {
                cut = Some(pos);
                break;
            }
            if is_slice {
                has_slice = true;
            }
        }
        cut
    }
}

/// Is the slice RBSP starting at `payload` the first slice of its picture?
/// Reads only the first Exp-Golomb field (H.264 first_mb_in_slice) or the
/// first flag bit (HEVC first_slice_segment_in_pic_flag).
fn is_first_slice_of_picture(payload_start: &[u8], codec: Codec) -> bool {
    match codec {
        Codec::H264 => {
            // ue(v): count leading zero bits, then read that many more bits.
            let mut zeros = 0u32;
            for &byte in payload_start.iter().take(4) {
                if byte == 0 {
                    zeros += 8;
                    continue;
                }
                let mut mask = 0x80u8;
                while mask != 0 && byte & mask == 0 {
                    zeros += 1;
                    mask >>= 1;
                }
                break;
            }
            read_ue(payload_start, zeros) == Some(0)
        }
        Codec::H265 => payload_start.first().is_some_and(|b| b & 0x80 != 0),
        Codec::Av1 => false,
    }
}

fn read_ue(data: &[u8], leading_zeros: u32) -> Option<u32> {
    // Suffix bits start right after the leading '1' bit (bit index
    // `leading_zeros`, 0-based).
    let mut value: u32 = 1;
    for k in 0..leading_zeros {
        let bit_pos = leading_zeros + 1 + k;
        let byte = *data.get(bit_pos as usize / 8)?;
        let bit = (byte >> (7 - (bit_pos % 8))) & 1;
        value = (value << 1) | bit as u32;
    }
    Some(value - 1)
}

fn start_code_positions(buf: &[u8]) -> Vec<usize> {
    let mut positions = Vec::new();
    let mut i = 0;
    while i + 2 < buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            positions.push(i);
            i += 3;
        } else if buf[i] == 0
            && buf[i + 1] == 0
            && buf[i + 2] == 0
            && i + 3 < buf.len()
            && buf[i + 3] == 1
        {
            positions.push(i);
            i += 4;
        } else {
            i += 1;
        }
    }
    positions
}

/// (nal type, header size in bytes including start code and NAL header)
fn nal_header(buf: &[u8], start_code_at: usize, codec: Codec) -> Option<(u8, usize)> {
    let three = buf.get(start_code_at..start_code_at + 3) == Some(&[0, 0, 1]);
    let start_code = if three { 3 } else { 4 };
    let b = *buf.get(start_code_at + start_code)?;
    let (nal_type, nal_hdr) = match codec {
        Codec::H264 => (b & 0x1f, 1),
        Codec::H265 => ((b >> 1) & 0x3f, 2),
        Codec::Av1 => (b, 1), // not used (feed() passes through)
    };
    Some((nal_type, start_code + nal_hdr))
}

fn is_slice_nal(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => matches!(t, 1 | 5),
        // HEVC slice segment types 0..=21 (TRAIL/RASL/RADL/IDR/CRA...)
        Codec::H265 => t <= 21,
        Codec::Av1 => false,
    }
}

fn is_separator_nal(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => matches!(t, 6..=8),   // SEI/SPS/PPS
        Codec::H265 => matches!(t, 32..=35), // VPS/SPS/PPS/AUD
        Codec::Av1 => false,
    }
}

/// One-shot helper used by tests and simple callers.
pub fn split_access_units(codec: Codec, data: &[u8]) -> Vec<Vec<u8>> {
    AnnexBSplitter::new(codec).feed(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nal(code: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, code];
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn groups_sps_pps_and_slices() {
        // h264: SPS(7) PPS(8) IDR(5) then SPS PPS P(1)
        let mut stream = Vec::new();
        stream.extend(nal(0x67, &[1, 2, 3]));
        stream.extend(nal(0x68, &[4]));
        stream.extend(nal(0x65, &[9, 9, 9, 9]));
        stream.extend(nal(0x67, &[5]));
        stream.extend(nal(0x68, &[6]));
        stream.extend(nal(0x61, &[7, 7]));
        let aus = split_access_units(Codec::H264, &stream);
        // First AU is complete only once the second SPS appears.
        assert_eq!(aus.len(), 1);
        assert!(aus[0].starts_with(&[0, 0, 0, 1, 0x67]));
        assert!(aus[0].contains(&0x65));
    }

    #[test]
    fn multi_slice_picture_stays_together() {
        // Picture 1: SPS, IDR slice (first_mb=0 -> ue '1' = 0x80...),
        // second slice of same picture (first_mb=10 -> ue '0001011' = 0x16...)
        // Picture 2: slice with first_mb=0 again -> new access unit.
        let mut stream = Vec::new();
        stream.extend(nal(0x67, &[1]));
        stream.extend(nal(0x65, &[0x80, 0xAA]));
        stream.extend(nal(0x61, &[0x16, 0xBB]));
        stream.extend(nal(0x61, &[0x80, 0xCC]));
        let aus = split_access_units(Codec::H264, &stream);
        assert_eq!(aus.len(), 1);
        assert!(aus[0].contains(&0xAA) && aus[0].contains(&0xBB));
        assert!(!aus[0].contains(&0xCC));
    }

    #[test]
    fn streaming_keeps_partial_access_unit() {
        let mut sp = AnnexBSplitter::new(Codec::H264);
        let mut stream = Vec::new();
        stream.extend(nal(0x67, &[1]));
        stream.extend(nal(0x65, &[2, 2, 2]));
        assert!(sp.feed(&stream).is_empty());
        let mut rest = Vec::new();
        rest.extend(nal(0x67, &[3]));
        rest.extend(nal(0x61, &[4]));
        let out = sp.feed(&rest);
        assert_eq!(out.len(), 1);
    }
}
