//! The picture of the sample workspace: a sky, a sun and a hill, drawn
//! here and written as a PNG, so the sample ships no file and no other
//! library is needed. The pixels are stored uncompressed (which PNG
//! allows): the writer stays a few lines long.

/// The picture's width and height, in pixels.
pub(crate) const WIDTH: u32 = 480;
/// See [`WIDTH`].
pub(crate) const HEIGHT: u32 = 200;

/// The bytes of one uncompressed block of the PNG's data stream.
const STORED_BLOCK_BYTES: usize = u16::MAX as usize;

/// The picture, as the bytes of a PNG file.
pub(crate) fn landscape_png() -> Vec<u8> {
    // Each row starts with its filter: 0, the pixels as they are.
    let mut rows = Vec::new();
    for y in 0..HEIGHT {
        rows.push(0);
        for x in 0..WIDTH {
            rows.extend_from_slice(&colour_at(x as f32, y as f32));
        }
    }
    let mut header = Vec::new();
    header.extend_from_slice(&WIDTH.to_be_bytes());
    header.extend_from_slice(&HEIGHT.to_be_bytes());
    // 8 bits a channel, red green blue, the only compression and filtering
    // methods, no interlacing.
    header.extend_from_slice(&[8, 2, 0, 0, 0]);

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    append_chunk(&mut png, b"IHDR", &header);
    append_chunk(&mut png, b"IDAT", &zlib_stored(&rows));
    append_chunk(&mut png, b"IEND", &[]);
    png
}

/// The red, green and blue of the pixel at (`x`, `y`).
fn colour_at(x: f32, y: f32) -> [u8; 3] {
    let hill_top = 140.0 + (x / 70.0).sin() * 22.0;
    if y > hill_top {
        [86, 140, 96]
    } else if (x - 370.0).hypot(y - 62.0) < 30.0 {
        [250, 204, 92]
    } else {
        // Paler towards the ground.
        let lower = (y / HEIGHT as f32 * 90.0) as u8;
        [130 + lower, 176 + lower / 2, 226]
    }
}

/// Appends a PNG chunk: its length, type, data and checksum.
fn append_chunk(png: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    png.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let checked_from = png.len();
    png.extend_from_slice(chunk_type);
    png.extend_from_slice(data);
    let checksum = crc32(&png[checked_from..]);
    png.extend_from_slice(&checksum.to_be_bytes());
}

/// `data` as a zlib stream of uncompressed blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut stream = vec![0x78, 0x01];
    let mut blocks = data.chunks(STORED_BLOCK_BYTES).peekable();
    while let Some(block) = blocks.next() {
        // Whether it is the last block, then its length, and the length's
        // bits inverted.
        stream.push(u8::from(blocks.peek().is_none()));
        let length = block.len() as u16;
        stream.extend_from_slice(&length.to_le_bytes());
        stream.extend_from_slice(&(!length).to_le_bytes());
        stream.extend_from_slice(block);
    }
    stream.extend_from_slice(&adler32(data).to_be_bytes());
    stream
}

/// The checksum of a PNG chunk (CRC-32).
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1))
        })
    })
}

/// The checksum of a zlib stream (Adler-32).
fn adler32(data: &[u8]) -> u32 {
    const MODULUS: u32 = 65_521;
    let (sum, sum_of_sums) = data.iter().fold((1, 0), |(sum, sum_of_sums), &byte| {
        let sum = (sum + u32::from(byte)) % MODULUS;
        (sum, (sum_of_sums + sum) % MODULUS)
    });
    (sum_of_sums << 16) | sum
}

#[cfg(test)]
mod tests {
    use atelier_core::{ImageKind, image_size};

    use super::*;

    #[test]
    fn the_checksums_give_their_published_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn the_picture_is_a_png_of_its_size() {
        let png = landscape_png();
        assert_eq!(ImageKind::of(&png), Some(ImageKind::Png));
        assert_eq!(image_size(&png), Some((WIDTH, HEIGHT)));
        assert!(png.ends_with(b"IEND\xae\x42\x60\x82"));
    }
}
