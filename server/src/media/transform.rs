//! 画像の変換（13-security.md「画像の変換」、INV-MED-07）。
//!
//! - 幅は呼ぶ側が設定の一覧で確かめてから渡す。ここでは、元の幅より大きくはしない（元の大きさのまま返す）。
//! - 出力は WebP（劣化あり、画質80。libwebp でエンコードだけを行う）か元の形式。
//! - デコードには、アップロードのときと同じ画素数の上限を当てる。元のファイルは保存のときにエンコードし直したもので、
//!   メタデータを持たない。
//! - GIF を元の形式で縮めるときは、アニメーションを保つ。WebP にするときは最初のフレームだけになる。
//!
//! この処理は時間がかかるので、呼ぶ側が別のスレッドで、時間の上限を付けて動かす。

use std::io::Cursor;

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader};

use super::process::{
    Format, Rejected, gif_frames, limits, rejected, too_many, write_gif, write_jpeg, write_png,
};

/// WebP の画質（0〜100）。
const WEBP_QUALITY: f32 = 80.0;

/// 出力の形式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Webp,
    /// 元の画像と同じ形式。
    Original,
}

impl Output {
    /// URL の `format` の値から。省略は元の形式。ほかの値は受け付けない。
    pub fn from_query(format: Option<&str>) -> Option<Self> {
        match format {
            None => Some(Self::Original),
            Some("webp") => Some(Self::Webp),
            Some(_) => None,
        }
    }

    /// 出力するファイルの形式。
    pub fn format(self, source: Format) -> Format {
        match self {
            Self::Webp => Format::Webp,
            Self::Original => source,
        }
    }
}

/// 画像を、指定した幅（元より大きければ元の幅）と形式に変換する。
pub fn transform(
    input: &[u8],
    source: Format,
    width: u32,
    output: Output,
    max_pixels: u64,
) -> Result<Vec<u8>, Rejected> {
    if source == Format::Gif && output == Output::Original {
        return gif(input, width, max_pixels);
    }
    let mut reader = ImageReader::with_format(Cursor::new(input), image_format(source));
    reader.limits(limits(max_pixels));
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| rejected(&e))
        .and_then(|d| {
            if too_many(d.0, d.1, max_pixels) {
                Err(Rejected::TooManyPixels)
            } else {
                Ok(d)
            }
        })?;
    let (tw, th) = scaled(w, h, width);
    if (tw, th) == (w, h) && output == Output::Original {
        return Ok(input.to_vec());
    }
    let mut reader = ImageReader::with_format(Cursor::new(input), image_format(source));
    reader.limits(limits(max_pixels));
    let img = reader.decode().map_err(|e| rejected(&e))?;
    let img = if (tw, th) == (w, h) {
        img
    } else {
        img.resize_exact(tw, th, FilterType::Lanczos3)
    };
    let mut out = Vec::new();
    match output.format(source) {
        Format::Webp => out = webp(&img)?,
        Format::Jpeg => write_jpeg(&img, &mut out).map_err(|_| Rejected::Corrupt)?,
        Format::Png => write_png(&img, &mut out).map_err(|_| Rejected::Corrupt)?,
        Format::Gif => unreachable!("handled above"),
    }
    Ok(out)
}

fn image_format(f: Format) -> ImageFormat {
    match f {
        Format::Jpeg => ImageFormat::Jpeg,
        Format::Png => ImageFormat::Png,
        Format::Gif => ImageFormat::Gif,
        Format::Webp => ImageFormat::WebP,
    }
}

/// 幅 `width` に縮めたときの大きさ。元より大きくはしない。高さは比を保ち、最低1。
fn scaled(w: u32, h: u32, width: u32) -> (u32, u32) {
    if width >= w {
        return (w, h);
    }
    let th = (u64::from(h) * u64::from(width) + u64::from(w) / 2) / u64::from(w);
    (width, u32::try_from(th).unwrap_or(h).clamp(1, h))
}

fn webp(img: &DynamicImage) -> Result<Vec<u8>, Rejected> {
    let encoded = if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        webpx::Encoder::new_rgba(rgba.as_raw(), rgba.width(), rgba.height())
            .quality(WEBP_QUALITY)
            .encode(webpx::Unstoppable)
    } else {
        let rgb = img.to_rgb8();
        webpx::Encoder::new_rgb(rgb.as_raw(), rgb.width(), rgb.height())
            .quality(WEBP_QUALITY)
            .encode(webpx::Unstoppable)
    };
    encoded.map_err(|_| Rejected::Corrupt)
}

/// GIF を元の形式で縮める（全フレーム）。
fn gif(input: &[u8], width: u32, max_pixels: u64) -> Result<Vec<u8>, Rejected> {
    let (frames, w, h) = gif_frames(input, max_pixels)?;
    let (tw, th) = scaled(w, h, width);
    if (tw, th) == (w, h) {
        return Ok(input.to_vec());
    }
    let frames = frames
        .into_iter()
        .map(|f| {
            let delay = f.delay();
            let resized = image::imageops::resize(f.buffer(), tw, th, FilterType::Lanczos3);
            image::Frame::from_parts(resized, 0, 0, delay)
        })
        .collect();
    let mut out = Vec::new();
    write_gif(frames, &mut out).map_err(|_| Rejected::Corrupt)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;

    fn encode(img: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn size(bytes: &[u8]) -> (ImageFormat, u32, u32) {
        let reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .unwrap();
        let format = reader.format().unwrap();
        let (w, h) = reader.into_dimensions().unwrap();
        (format, w, h)
    }

    #[test]
    fn narrows_to_the_width_keeping_the_ratio() {
        let png = encode(
            &DynamicImage::ImageRgb8(RgbImage::from_pixel(600, 300, Rgb([1, 2, 3]))),
            ImageFormat::Png,
        );
        let out = transform(&png, Format::Png, 200, Output::Webp, 1_000_000).unwrap();
        assert_eq!(size(&out), (ImageFormat::WebP, 200, 100));
        let out = transform(&png, Format::Png, 200, Output::Original, 1_000_000).unwrap();
        assert_eq!(size(&out), (ImageFormat::Png, 200, 100));
    }

    #[test]
    fn never_makes_an_image_larger() {
        let jpeg = encode(
            &DynamicImage::ImageRgb8(RgbImage::from_pixel(120, 80, Rgb([1, 2, 3]))),
            ImageFormat::Jpeg,
        );
        let out = transform(&jpeg, Format::Jpeg, 640, Output::Webp, 1_000_000).unwrap();
        assert_eq!(size(&out), (ImageFormat::WebP, 120, 80));
        // 元の形式で大きさも同じなら、元のまま
        let out = transform(&jpeg, Format::Jpeg, 640, Output::Original, 1_000_000).unwrap();
        assert_eq!(out, jpeg);
    }

    #[test]
    fn keeps_transparency_and_gif_frames() {
        let rgba = DynamicImage::ImageRgba8(RgbaImage::from_pixel(40, 20, Rgba([1, 2, 3, 100])));
        let png = encode(&rgba, ImageFormat::Png);
        let out = transform(&png, Format::Png, 20, Output::Webp, 1_000_000).unwrap();
        let decoded = image::load_from_memory(&out).unwrap();
        assert!(decoded.color().has_alpha());
        assert_eq!((decoded.width(), decoded.height()), (20, 10));

        let mut gif = Vec::new();
        let frames = (0..3)
            .map(|i| image::Frame::new(RgbaImage::from_pixel(40, 20, Rgba([i * 50, 0, 0, 255]))))
            .collect();
        write_gif(frames, &mut gif).unwrap();
        let out = transform(&gif, Format::Gif, 20, Output::Original, 1_000_000).unwrap();
        let (frames, w, h) = gif_frames(&out, 1_000_000).unwrap();
        assert_eq!((frames.len(), w, h), (3, 20, 10));
        let out = transform(&gif, Format::Gif, 20, Output::Webp, 1_000_000).unwrap();
        assert_eq!(size(&out), (ImageFormat::WebP, 20, 10));
    }

    #[test]
    fn applies_the_pixel_limit() {
        let png = encode(
            &DynamicImage::ImageRgb8(RgbImage::new(100, 100)),
            ImageFormat::Png,
        );
        assert_eq!(
            transform(&png, Format::Png, 50, Output::Webp, 9_999).unwrap_err(),
            Rejected::TooManyPixels
        );
    }

    #[test]
    fn only_webp_or_the_original_format() {
        assert_eq!(Output::from_query(None), Some(Output::Original));
        assert_eq!(Output::from_query(Some("webp")), Some(Output::Webp));
        for other in ["jpeg", "png", "WEBP", "", "avif"] {
            assert_eq!(Output::from_query(Some(other)), None, "{other}");
        }
        assert_eq!(scaled(600, 300, 200), (200, 100));
        assert_eq!(scaled(1000, 1, 10), (10, 1));
    }
}
