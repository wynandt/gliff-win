//! Images between Windows device-independent bitmaps and PNG.
//!
//! `CF_DIB` and `CF_DIBV5` are a bitmap header, optional colour masks or a
//! palette, and the pixel rows (bottom-up unless the height is negative,
//! each row padded to 4 bytes). PNG is what Linux programs exchange.

use std::io::Cursor;

use super::ConvertError;

/// The largest picture converted, in pixels. A picture of 64 Mpx is 256 MiB
/// as 32-bit pixels; hostile sizes are refused before anything is
/// allocated.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// The largest bitmap read off the clipboard: [`MAX_PIXELS`] as 32-bit
/// pixels, plus a megabyte for the header, masks and palette.
pub const MAX_DIB_BYTES: usize = 4 * MAX_PIXELS as usize + (1 << 20);

/// The most memory the PNG decoder may use: a 64 Mpx picture of 8-bit RGBA
/// plus its row buffers. The decoder's default of 64 MiB would refuse a
/// large screenshot.
const MAX_DECODED_BYTES: usize = 2 * 4 * MAX_PIXELS as usize;

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

/// `BITMAPINFOHEADER`, and the larger headers that start with it.
const INFO_HEADER: usize = 40;
const V2_HEADER: usize = 52;
const V3_HEADER: usize = 56;
const V5_HEADER: usize = 124;
/// `LCS_sRGB`, the colour space tag in a V4 and V5 header.
const LCS_SRGB: u32 = 0x7352_4742;
/// `LCS_GM_IMAGES`.
const INTENT_IMAGES: u32 = 4;

/// What the header says about the pixels.
struct Layout {
    width: usize,
    height: usize,
    top_down: bool,
    bits: u16,
    compression: u32,
    /// Where the pixel rows start in the payload.
    pixels_at: usize,
    /// Red, green, blue and alpha masks for 16 and 32 bit pixels.
    masks: [u32; 4],
    /// Palette entries (B, G, R) for 1, 4 and 8 bit pixels.
    palette: Vec<[u8; 3]>,
}

/// Precomputed channel extraction parameters for a `BI_BITFIELDS` mask.
#[derive(Clone, Copy)]
struct MaskChannel {
    mask: u32,
    shift: u32,
    max: u64,
}

impl MaskChannel {
    fn new(mask: u32) -> Self {
        if mask == 0 {
            return Self {
                mask: 0,
                shift: 0,
                max: 0,
            };
        }
        let shift = mask.trailing_zeros();
        let max = u64::from(mask >> shift);
        Self { mask, shift, max }
    }

    #[inline]
    fn extract(self, value: u32) -> u8 {
        if self.max == 0 {
            return 0;
        }
        let part = (value & self.mask) >> self.shift;
        if self.max == 255 {
            return part as u8;
        }
        ((u64::from(part) * 255 + self.max / 2) / self.max) as u8
    }
}

/// A DIB (`CF_DIB` or `CF_DIBV5` payload) as a PNG.
///
/// 32-bit pixels carry alpha only when the header has an alpha mask (a
/// `BI_BITFIELDS` bitmap); a plain `BI_RGB` bitmap is opaque, as its unused
/// byte is often zero. A bitmap whose alpha is zero everywhere is opaque too.
/// 1, 4, 8, 16, 24 and 32 bit uncompressed bitmaps are read; RLE and
/// embedded JPEG or PNG are not.
pub fn dib_to_png(dib: &[u8]) -> Result<Vec<u8>, ConvertError> {
    let layout = parse_header(dib)?;
    let stride = (layout.width * usize::from(layout.bits)).div_ceil(32) * 4;
    let needed = layout
        .pixels_at
        .checked_add(stride * layout.height)
        .ok_or_else(|| ConvertError::Image("bitmap size overflows".to_owned()))?;
    if dib.len() < needed {
        return Err(ConvertError::Image(format!(
            "bitmap has {} bytes, its header needs {needed}",
            dib.len()
        )));
    }
    let rows = &dib[layout.pixels_at..needed];
    let has_alpha_mask = layout.masks[3] != 0
        && matches!(layout.compression, BI_BITFIELDS | BI_ALPHABITFIELDS)
        && layout.bits == 32;
    let std_bgr32 = layout.bits == 32
        && (layout.compression == BI_RGB
            || (layout.masks[0] == 0x00FF_0000
                && layout.masks[1] == 0x0000_FF00
                && layout.masks[2] == 0x0000_00FF
                && (layout.masks[3] == 0 || layout.masks[3] == 0xFF00_0000)));
    if has_alpha_mask {
        let effective_alpha = if std_bgr32 {
            let mut alpha_or = 0u8;
            let mut alpha_and = 0xffu8;
            for y in 0..layout.height {
                let src_row = &rows[y * stride..y * stride + layout.width * 4];
                for px in src_row.as_chunks::<4>().0 {
                    let a = px[3];
                    alpha_or |= a;
                    alpha_and &= a;
                }
            }
            alpha_or != 0 && alpha_and != 0xff
        } else {
            let a_ch = MaskChannel::new(layout.masks[3]);
            let mut alpha_or = 0u8;
            let mut alpha_and = 0xffu8;
            for y in 0..layout.height {
                let src_row = &rows[y * stride..y * stride + layout.width * 4];
                for px in src_row.as_chunks::<4>().0 {
                    let a = a_ch.extract(u32::from_le_bytes(*px));
                    alpha_or |= a;
                    alpha_and &= a;
                }
            }
            alpha_or != 0 && alpha_and != 0xff
        };
        if effective_alpha {
            let mut rgba = vec![0u8; layout.width * layout.height * 4];
            if std_bgr32 {
                for y in 0..layout.height {
                    let source_row = if layout.top_down {
                        y
                    } else {
                        layout.height - 1 - y
                    };
                    let src_row =
                        &rows[source_row * stride..source_row * stride + layout.width * 4];
                    let dst_row = &mut rgba[y * layout.width * 4..(y + 1) * layout.width * 4];
                    for (src, dst) in src_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0)
                    {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                        dst[3] = src[3];
                    }
                }
            } else {
                let channels = [
                    MaskChannel::new(layout.masks[0]),
                    MaskChannel::new(layout.masks[1]),
                    MaskChannel::new(layout.masks[2]),
                    MaskChannel::new(layout.masks[3]),
                ];
                for y in 0..layout.height {
                    let source_row = if layout.top_down {
                        y
                    } else {
                        layout.height - 1 - y
                    };
                    let src_row =
                        &rows[source_row * stride..source_row * stride + layout.width * 4];
                    let dst_row = &mut rgba[y * layout.width * 4..(y + 1) * layout.width * 4];
                    for (src, dst) in src_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0)
                    {
                        let value = u32::from_le_bytes(*src);
                        dst[0] = channels[0].extract(value);
                        dst[1] = channels[1].extract(value);
                        dst[2] = channels[2].extract(value);
                        dst[3] = channels[3].extract(value);
                    }
                }
            }
            return encode_png(&rgba, layout.width, layout.height, true);
        }
    }

    let mut rgb = vec![0u8; layout.width * layout.height * 3];
    let channels = [
        MaskChannel::new(layout.masks[0]),
        MaskChannel::new(layout.masks[1]),
        MaskChannel::new(layout.masks[2]),
    ];
    for y in 0..layout.height {
        let source_row = if layout.top_down {
            y
        } else {
            layout.height - 1 - y
        };
        let row = &rows[source_row * stride..(source_row + 1) * stride];
        let out = &mut rgb[y * layout.width * 3..(y + 1) * layout.width * 3];
        if std_bgr32 {
            for (src, dst) in row[..layout.width * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<3>().0)
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
            }
        } else {
            match layout.bits {
                32 => {
                    for (src, dst) in row[..layout.width * 4]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(out.as_chunks_mut::<3>().0)
                    {
                        let value = u32::from_le_bytes(*src);
                        dst[0] = channels[0].extract(value);
                        dst[1] = channels[1].extract(value);
                        dst[2] = channels[2].extract(value);
                    }
                }
                24 => {
                    for (src, dst) in row[..layout.width * 3]
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(out.as_chunks_mut::<3>().0)
                    {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                    }
                }
                16 => {
                    for (src, dst) in row[..layout.width * 2]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .zip(out.as_chunks_mut::<3>().0)
                    {
                        let value = u32::from(u16::from_le_bytes(*src));
                        dst[0] = channels[0].extract(value);
                        dst[1] = channels[1].extract(value);
                        dst[2] = channels[2].extract(value);
                    }
                }
                _ => {
                    let bits = usize::from(layout.bits);
                    let mask = ((1u16 << bits) - 1) as u8;
                    for (x, dst) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                        let bit = x * bits;
                        let byte = row[bit / 8];
                        let shift = 8 - bits - (bit % 8);
                        let index = usize::from((byte >> shift) & mask);
                        let [b, g, r] = layout.palette.get(index).copied().unwrap_or([0, 0, 0]);
                        *dst = [r, g, b];
                    }
                }
            }
        }
    }
    encode_png(&rgb, layout.width, layout.height, false)
}

fn parse_header(dib: &[u8]) -> Result<Layout, ConvertError> {
    let word = |at: usize| -> Result<u32, ConvertError> {
        dib.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| ConvertError::Image("bitmap header is cut short".to_owned()))
    };
    let size = word(0)? as usize;
    if ![INFO_HEADER, V2_HEADER, V3_HEADER, 108, V5_HEADER].contains(&size) {
        return Err(ConvertError::Image(format!(
            "bitmap header of {size} bytes is not supported"
        )));
    }
    let width = word(4)? as i32;
    let raw_height = word(8)? as i32;
    let bits =
        u16::try_from(word(12)? >> 16).map_err(|_| ConvertError::Image("bit count".to_owned()))?;
    let compression = word(16)?;
    let colors_used = word(32)? as usize;
    if width <= 0 || raw_height == 0 || raw_height == i32::MIN {
        return Err(ConvertError::Image(format!(
            "bitmap size {width}x{raw_height} is not valid"
        )));
    }
    let (width, height) = (width as usize, raw_height.unsigned_abs() as usize);
    if (width as u64) * (height as u64) > MAX_PIXELS {
        return Err(ConvertError::Image(format!(
            "bitmap of {width}x{height} is over the {MAX_PIXELS} pixel limit"
        )));
    }
    if !matches!(compression, BI_RGB | BI_BITFIELDS | BI_ALPHABITFIELDS) {
        return Err(ConvertError::Image(format!(
            "bitmap compression {compression} is not supported"
        )));
    }
    if ![1, 4, 8, 16, 24, 32].contains(&bits) {
        return Err(ConvertError::Image(format!(
            "{bits} bits per pixel is not supported"
        )));
    }
    let uses_masks = matches!(compression, BI_BITFIELDS | BI_ALPHABITFIELDS) && bits >= 16;
    if matches!(compression, BI_BITFIELDS | BI_ALPHABITFIELDS) && !matches!(bits, 16 | 32) {
        return Err(ConvertError::Image(format!(
            "colour masks with {bits} bits per pixel"
        )));
    }
    let mut pixels_at = size;
    let mut masks = default_masks(bits);
    if uses_masks {
        masks = [word(40)?, word(44)?, word(48)?, 0];
        if size >= V3_HEADER {
            masks[3] = word(52)?;
        } else if size == INFO_HEADER {
            let count = if compression == BI_ALPHABITFIELDS {
                4
            } else {
                3
            };
            if count == 4 {
                masks[3] = word(52)?;
            }
            pixels_at += count * 4;
        }
        if masks[..3].contains(&0) {
            return Err(ConvertError::Image("a colour mask is empty".to_owned()));
        }
    }
    let mut palette = Vec::new();
    if bits <= 8 {
        let entries = if colors_used == 0 {
            1usize << bits
        } else {
            colors_used
        };
        if entries > 256 {
            return Err(ConvertError::Image(format!("{entries} palette entries")));
        }
        for i in 0..entries {
            let at = pixels_at + i * 4;
            let entry = dib
                .get(at..at + 4)
                .ok_or_else(|| ConvertError::Image("palette is cut short".to_owned()))?;
            palette.push([entry[0], entry[1], entry[2]]);
        }
        pixels_at += entries * 4;
    } else if colors_used > 0 && colors_used <= 256 {
        pixels_at += colors_used * 4;
    }
    Ok(Layout {
        width,
        height,
        top_down: raw_height < 0,
        bits,
        compression,
        pixels_at,
        masks,
        palette,
    })
}

/// Masks for bitmaps without their own: 5-5-5 for 16 bit, B-G-R for 32.
fn default_masks(bits: u16) -> [u32; 4] {
    match bits {
        16 => [0x7C00, 0x03E0, 0x001F, 0],
        _ => [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0],
    }
}

fn encode_png(
    pixels: &[u8],
    width: usize,
    height: usize,
    alpha: bool,
) -> Result<Vec<u8>, ConvertError> {
    let png_error = |e: png::EncodingError| ConvertError::Image(format!("png: {e}"));
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_color(if alpha {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    });
    let mut writer = encoder.write_header().map_err(png_error)?;
    writer.write_image_data(pixels).map_err(png_error)?;
    writer.finish().map_err(png_error)?;
    Ok(out)
}

/// A PNG as a `CF_DIBV5` payload: a 32-bit `BI_BITFIELDS` bitmap with alpha,
/// bottom-up. Any PNG colour type and depth is read; 16-bit channels drop to
/// 8.
pub fn png_to_dibv5(data: &[u8]) -> Result<Vec<u8>, ConvertError> {
    let png_error = |e: png::DecodingError| ConvertError::Image(format!("png: {e}"));
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    decoder.set_limits(png::Limits {
        bytes: MAX_DECODED_BYTES,
    });
    let mut reader = decoder.read_info().map_err(png_error)?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    if width == 0 || height == 0 || (width as u64) * (height as u64) > MAX_PIXELS {
        return Err(ConvertError::Image(format!(
            "picture of {width}x{height} is not convertible"
        )));
    }
    let Some(buf_len) = reader.output_buffer_size() else {
        return Err(ConvertError::Image(format!(
            "picture of {width}x{height} is not convertible"
        )));
    };
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).map_err(png_error)?;
    let mut out = vec![0u8; V5_HEADER + width * height * 4];
    write_dibv5_header(&mut out[..V5_HEADER], width, height);
    let pixels = &mut out[V5_HEADER..];
    let dst_stride = width * 4;
    match info.color_type {
        png::ColorType::Grayscale => {
            for (dst_y, src_y) in (0..height).rev().enumerate() {
                let row = &buf[src_y * info.line_size..src_y * info.line_size + width];
                let dst = &mut pixels[dst_y * dst_stride..(dst_y + 1) * dst_stride];
                for (&g, out_px) in row.iter().zip(dst.as_chunks_mut::<4>().0) {
                    *out_px = [g, g, g, 255];
                }
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (dst_y, src_y) in (0..height).rev().enumerate() {
                let row = &buf[src_y * info.line_size..src_y * info.line_size + width * 2];
                let dst = &mut pixels[dst_y * dst_stride..(dst_y + 1) * dst_stride];
                for (px, out_px) in row
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    *out_px = [px[0], px[0], px[0], px[1]];
                }
            }
        }
        png::ColorType::Rgb => {
            for (dst_y, src_y) in (0..height).rev().enumerate() {
                let row = &buf[src_y * info.line_size..src_y * info.line_size + width * 3];
                let dst = &mut pixels[dst_y * dst_stride..(dst_y + 1) * dst_stride];
                for (px, out_px) in row
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    *out_px = [px[2], px[1], px[0], 255];
                }
            }
        }
        png::ColorType::Rgba => {
            for (dst_y, src_y) in (0..height).rev().enumerate() {
                let row = &buf[src_y * info.line_size..src_y * info.line_size + width * 4];
                let dst = &mut pixels[dst_y * dst_stride..(dst_y + 1) * dst_stride];
                for (px, out_px) in row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    *out_px = [px[2], px[1], px[0], px[3]];
                }
            }
        }
        png::ColorType::Indexed => {
            return Err(ConvertError::Image("palette left unexpanded".to_owned()));
        }
    }
    Ok(out)
}

/// Writes a `BITMAPV5HEADER` for a bottom-up 32-bit B-G-R-A bitmap.
fn write_dibv5_header(header: &mut [u8], width: usize, height: usize) {
    let mut pos = 0;
    let mut put = |value: u32| {
        header[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
        pos += 4;
    };
    put(V5_HEADER as u32);
    put(width as u32);
    put(height as u32);
    put(1 | (32 << 16));
    put(BI_BITFIELDS);
    put((width * height * 4) as u32);
    put(0);
    put(0);
    put(0);
    put(0);
    put(0x00FF_0000);
    put(0x0000_FF00);
    put(0x0000_00FF);
    put(0xFF00_0000);
    put(LCS_SRGB);
    for _ in 0..9 {
        put(0);
    }
    for _ in 0..3 {
        put(0);
    }
    put(INTENT_IMAGES);
    put(0);
    put(0);
    put(0);
}
