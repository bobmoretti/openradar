//! Conversion of source images to GPU-ready BC7 KTX2 textures.
//!
//! Each mip level is zstd-supercompressed inside the KTX2 (`supercompressionScheme` 2): BC7 is
//! fixed-rate, and flat radar maps shrink to about a tenth. Loaders inflate each level with zstd
//! and upload the result as-is.

use crate::sha256_hex;

/// Increment when conversion changes produce different output for the same source.
pub const CONVERTER_VERSION: u32 = 2;
/// Match the intel_tex_2 version in Cargo.toml to invalidate textures after encoder updates.
pub const ENCODER: &str = "intel_tex_2 0.5.0";
pub const SETTINGS: &str =
    "BC7_SRGB_BLOCK, basic quality, triangle-filtered mips, edge-padded, zstd 19 per level";

/// Measured on the 8k Korea map: level 19 is ~8% smaller than 15 and decompresses just as fast;
/// the extra encode time is paid once per source (and usually by CI).
#[cfg(feature = "convert")]
const ZSTD_LEVEL: i32 = 19;

pub(crate) const KTX2_MAGIC: [u8; 12] = [
    0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, b'\r', b'\n', 0x1A, b'\n',
];

/// Name of the generated texture for a source with this hash, in `.assets/derived/` and in the
/// derived bucket. Changes whenever the source, settings or encoder change.
pub fn derived_key(source_sha256: &str) -> String {
    sha256_hex(
        format!("orng texture\n{CONVERTER_VERSION}\n{ENCODER}\n{SETTINGS}\n{source_sha256}\n")
            .as_bytes(),
    )
}

/// Path of a texture inside a release's bundled `assets/` folder.
pub fn bundled_name(path: &str) -> String {
    format!("{path}.ktx2")
}

/// Converts an encoded image (PNG or JPEG) to a KTX2 file holding a full BC7 mip chain.
#[cfg(feature = "convert")]
pub fn convert(image_bytes: &[u8]) -> Result<Vec<u8>, String> {
    use image::imageops::{self, FilterType};
    use intel_tex_2::bc7;

    // Support high-resolution theatre maps (e.g. 16k x 16k RGBA8 = 1 GiB) without hitting
    // `image`'s default 512 MiB allocation guardrail.
    let mut reader = image::ImageReader::new(std::io::Cursor::new(image_bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    limits.max_alloc = Some(4 * 1024 * 1024 * 1024);
    reader.limits(limits);
    let mut level = reader.decode().map_err(|e| e.to_string())?.to_rgba8();
    let (width, height) = level.dimensions();
    let settings = if level.pixels().all(|p| p[3] == u8::MAX) {
        bc7::opaque_basic_settings()
    } else {
        bc7::alpha_basic_settings()
    };

    let mut levels = Vec::new();
    loop {
        levels.push(encode_level(&level, &settings));
        let (w, h) = level.dimensions();
        if w == 1 && h == 1 {
            break;
        }
        level = imageops::resize(&level, (w / 2).max(1), (h / 2).max(1), FilterType::Triangle);
    }
    let compressed = levels
        .iter()
        .map(|l| zstd_compress(l))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| format!("zstd: {e}"))?;
    Ok(write_ktx2(width, height, &levels, &compressed))
}

#[cfg(feature = "convert")]
fn zstd_compress(data: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;

    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), ZSTD_LEVEL)?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    encoder.multithread(threads as u32)?;
    encoder.include_contentsize(true)?;
    encoder.set_pledged_src_size(Some(data.len() as u64))?;
    encoder.write_all(data)?;
    encoder.finish()
}

/// BC7-encodes one level, padding it to whole 4x4 blocks by repeating the edge texels and
/// splitting it into horizontal strips that are encoded in parallel.
#[cfg(feature = "convert")]
fn encode_level(img: &image::RgbaImage, settings: &intel_tex_2::bc7::EncodeSettings) -> Vec<u8> {
    use intel_tex_2::{RgbaSurface, bc7};

    let (w, h) = img.dimensions();
    let (pw, ph) = (w.div_ceil(4) * 4, h.div_ceil(4) * 4);
    let stride = pw as usize * 4;
    let mut padded = vec![0u8; stride * ph as usize];
    for y in 0..ph {
        let row = &mut padded[y as usize * stride..][..stride];
        for x in 0..pw {
            let p = img.get_pixel(x.min(w - 1), y.min(h - 1)).0;
            row[x as usize * 4..][..4].copy_from_slice(&p);
        }
    }

    let block_rows = ph as usize / 4;
    let block_row_bytes = pw as usize / 4 * 16;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let rows_per_strip = block_rows.div_ceil(threads.min(block_rows));
    let mut out = vec![0u8; block_rows * block_row_bytes];
    std::thread::scope(|s| {
        for (i, strip) in out.chunks_mut(rows_per_strip * block_row_bytes).enumerate() {
            let y0 = i * rows_per_strip * 4;
            let rows = strip.len() / block_row_bytes * 4;
            let surface = RgbaSurface {
                data: &padded[y0 * stride..(y0 + rows) * stride],
                width: pw,
                height: rows as u32,
                stride: stride as u32,
            };
            s.spawn(move || bc7::compress_blocks_into(settings, &surface, strip));
        }
    });
    out
}

/// Lays out a zstd-supercompressed KTX2 file: header, level index, DFD, then the compressed
/// levels smallest-first as the spec recommends. Supercompressed levels need no alignment, and
/// the DFD's bytesPlane0 is 0 because compressed data has no fixed block size.
#[cfg(feature = "convert")]
fn write_ktx2(width: u32, height: u32, levels: &[Vec<u8>], compressed: &[Vec<u8>]) -> Vec<u8> {
    use ktx2::{Format, Header, Index, LevelIndex, SupercompressionScheme, dfd};

    let format = Format::BC7_SRGB_BLOCK;
    let (mut basic, type_size) = dfd::Basic::from_format(format).expect("BC7 has a DFD");
    basic.bytes_planes = [0; 8];
    let dfd_block = dfd::Block::Basic(basic);
    let dfd_offset = Header::LENGTH + levels.len() * LevelIndex::LENGTH;
    let dfd_length = 4 + dfd_block.serialized_length();

    let mut offsets = vec![0; levels.len()];
    let mut end = dfd_offset + dfd_length;
    for (i, level) in compressed.iter().enumerate().rev() {
        offsets[i] = end;
        end += level.len();
    }

    let mut out = vec![0u8; end];
    let header = Header {
        format: Some(format),
        type_size,
        pixel_width: width,
        pixel_height: height,
        pixel_depth: 0,
        layer_count: 0,
        face_count: 1,
        level_count: levels.len() as u32,
        supercompression_scheme: Some(SupercompressionScheme::Zstandard),
        index: Index {
            dfd_byte_offset: dfd_offset as u32,
            dfd_byte_length: dfd_length as u32,
            kvd_byte_offset: 0,
            kvd_byte_length: 0,
            sgd_byte_offset: 0,
            sgd_byte_length: 0,
        },
    };
    out[..Header::LENGTH].copy_from_slice(&header.as_bytes());
    for (i, (raw, packed)) in levels.iter().zip(compressed).enumerate() {
        let entry = LevelIndex {
            byte_offset: offsets[i] as u64,
            byte_length: packed.len() as u64,
            uncompressed_byte_length: raw.len() as u64,
        };
        out[Header::LENGTH + i * LevelIndex::LENGTH..][..LevelIndex::LENGTH]
            .copy_from_slice(&entry.as_bytes());
        out[offsets[i]..][..packed.len()].copy_from_slice(packed);
    }
    out[dfd_offset..][..4].copy_from_slice(&(dfd_length as u32).to_le_bytes());
    dfd_block.to_bytes(&mut out[dfd_offset + 4..dfd_offset + dfd_length]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_key_depends_on_source() {
        assert_ne!(derived_key("a"), derived_key("b"));
        assert_eq!(derived_key("a"), derived_key("a"));
    }

    #[cfg(feature = "convert")]
    #[test]
    fn converts_odd_sized_png_to_valid_ktx2() {
        let img = image::RgbaImage::from_fn(37, 21, |x, y| {
            image::Rgba([(x * 7) as u8, (y * 11) as u8, 128, 255])
        });
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let bytes = convert(&png).unwrap();
        assert_eq!(bytes[..12], KTX2_MAGIC);
        let reader = ktx2::Reader::new(bytes.as_slice()).expect("valid KTX2");
        let header = reader.header();
        assert_eq!(header.format, Some(ktx2::Format::BC7_SRGB_BLOCK));
        assert_eq!(
            header.supercompression_scheme,
            Some(ktx2::SupercompressionScheme::Zstandard)
        );
        assert_eq!((header.pixel_width, header.pixel_height), (37, 21));
        // 37x21 -> 18x10 -> 9x5 -> 4x2 -> 2x1 -> 1x1
        assert_eq!(header.level_count, 6);
        let sizes: Vec<usize> = reader
            .levels()
            .map(|l| {
                let raw = zstd::decode_all(l.data).expect("level inflates");
                assert_eq!(raw.len() as u64, l.uncompressed_byte_length);
                raw.len()
            })
            .collect();
        // Blocks per level, padded to 4x4: 10x6, 5x3, 3x2, 1x1, 1x1, 1x1.
        assert_eq!(sizes, [960, 240, 96, 16, 16, 16]);
    }
}
