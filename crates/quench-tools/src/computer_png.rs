//! Pure-Rust minimal PNG encoder for in-process window captures.
//!
//! Uses `flate2` (already a workspace dependency) with standard IEEE CRC-32 so
//! `quench-tools` stays free of heavy image-codec crates while encoding BGRA
//! bitmaps produced by Win32 `PrintWindow` / GDI readback into valid RGBA PNGs.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::error::ToolError;

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Computes the IEEE 802.3 CRC-32 checksum over `bytes`.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn write_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let checksum = crc32(&out[start..]);
    out.extend_from_slice(&checksum.to_be_bytes());
}

/// Encodes a tightly packed BGRA pixel buffer (`width * height * 4` bytes) into
/// a valid 8-bit RGBA PNG file. Set `flip_vertical` when reading a bottom-up DIB.
pub fn encode_bgra_png(
    bgra: &[u8],
    width: u32,
    height: u32,
    flip_vertical: bool,
) -> Result<Vec<u8>, ToolError> {
    if width == 0 || height == 0 {
        return Err(ToolError::Execution(
            "cannot encode empty window capture (0x0 pixels)".into(),
        ));
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| ToolError::Execution("capture width overflow".into()))?;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| ToolError::Execution("capture size overflow".into()))?;
    if bgra.len() < expected {
        return Err(ToolError::Execution(format!(
            "capture buffer too short: got {} bytes, expected {expected}",
            bgra.len()
        )));
    }

    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for out_y in 0..height as usize {
        let src_y = if flip_vertical {
            height as usize - 1 - out_y
        } else {
            out_y
        };
        let row = &bgra[src_y * row_bytes..(src_y + 1) * row_bytes];
        raw.push(0); // PNG filter type: None
        for px in row.as_chunks::<4>().0 {
            // BGRA -> RGBA (force opaque alpha because PrintWindow may leave 0x00 on GDI surfaces).
            raw.push(px[2]);
            raw.push(px[1]);
            raw.push(px[0]);
            raw.push(255);
        }
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&raw)
        .map_err(|e| ToolError::Execution(format!("PNG zlib compression failed: {e}")))?;
    let idat = encoder
        .finish()
        .map_err(|e| ToolError::Execution(format!("PNG zlib finish failed: {e}")))?;

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type: RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace

    let mut png = Vec::with_capacity(PNG_SIGNATURE.len() + 12 + 13 + 12 + idat.len() + 12);
    png.extend_from_slice(&PNG_SIGNATURE);
    write_chunk(&mut png, b"IHDR", &ihdr);
    write_chunk(&mut png, b"IDAT", &idat);
    write_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    #[test]
    fn encodes_valid_rgba_png_and_flips_bottom_up() {
        // 2x2 BGRA bottom-up: row 0 (bottom) = blue, red; row 1 (top) = green, white
        let bgra = vec![
            255, 0, 0, 0, // bottom-left: blue (alpha intentionally 0)
            0, 0, 255, 0, // bottom-right: red
            0, 255, 0, 0, // top-left: green
            255, 255, 255, 0, // top-right: white
        ];
        let png = encode_bgra_png(&bgra, 2, 2, true).expect("encode png");
        assert_eq!(&png[..8], &PNG_SIGNATURE);
        assert_eq!(&png[12..16], b"IHDR");
        let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert_eq!((w, h), (2, 2));
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");

        // Locate IDAT payload and inflate it to verify exact RGBA pixel ordering.
        let idat_len = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let mut decoded = Vec::new();
        ZlibDecoder::new(&png[41..41 + idat_len])
            .read_to_end(&mut decoded)
            .expect("inflate idat");
        assert_eq!(
            decoded,
            vec![
                0, 0, 255, 0, 255, 255, 255, 255, 255, // top row: green, white
                0, 0, 0, 255, 255, 255, 0, 0, 255, // bottom row: blue, red
            ]
        );
    }

    #[test]
    fn rejects_empty_and_short_buffers() {
        assert!(encode_bgra_png(&[], 0, 10, false).is_err());
        assert!(encode_bgra_png(&[0u8; 4], 2, 2, false).is_err());
    }
}
