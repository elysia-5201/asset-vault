use crate::error::{AppError, AppResult};
use image::{DynamicImage, GenericImageView, ImageFormat};
use std::io::Cursor;

pub const DEFAULT_MAX_PIXELS: u64 = 268_402_689;

#[derive(Debug, Clone)]
pub struct ImageProbe {
    pub width: u32,
    pub height: u32,
    pub format: String,
}

#[derive(Debug, Clone)]
pub struct ThumbnailResult {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: String,
}

pub fn probe_image(bytes: &[u8], max_pixels: Option<u64>) -> AppResult<ImageProbe> {
    if bytes.is_empty() {
        return Err(AppError::invalid("probeImage: empty input"));
    }
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| AppError::invalid(format!("probeImage: {e}")))?;
    let fmt = reader
        .format()
        .ok_or_else(|| AppError::invalid("probeImage: unsupported image format"))?;
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| AppError::invalid(format!("probeImage: {e}")))?;
    if w == 0 || h == 0 {
        return Err(AppError::invalid("probeImage: zero dimensions"));
    }
    let lim = max_pixels.unwrap_or(DEFAULT_MAX_PIXELS);
    if (w as u64) * (h as u64) > lim {
        return Err(AppError::new("PIXELS", format!("image exceeds pixel limit ({w}x{h})"), 400));
    }
    let format = match fmt {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::WebP => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Ico => "ico",
        _ => "png",
    }
    .to_string();
    Ok(ImageProbe { width: w, height: h, format })
}

pub fn make_thumbnail(
    bytes: &[u8],
    max_size: u32,
    format: &str,
    quality: Option<u8>,
    max_pixels: Option<u64>,
) -> AppResult<ThumbnailResult> {
    let _probe = probe_image(bytes, max_pixels)?;
    let img: DynamicImage = image::load_from_memory(bytes)
        .map_err(|e| AppError::invalid(format!("makeThumbnail decode: {e}")))?;
    let (w, h) = img.dimensions();
    let resized = if w > max_size || h > max_size {
        img.resize(max_size, max_size, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let (rw, rh) = resized.dimensions();
    let mut buf = Cursor::new(Vec::new());
    let out_fmt = match format {
        "jpeg" | "jpg" => {
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.unwrap_or(85));
            enc.encode_image(&resized)
                .map_err(|e| AppError::invalid(format!("jpeg encode: {e}")))?;
            "jpeg"
        }
        "png" => {
            resized
                .write_to(&mut buf, ImageFormat::Png)
                .map_err(|e| AppError::invalid(format!("png encode: {e}")))?;
            "png"
        }
        _ => {
            // Use WebP (lossless/fast via image crate) or fallback to JPEG if larger
            resized
                .write_to(&mut buf, ImageFormat::WebP)
                .map_err(|e| AppError::invalid(format!("webp encode: {e}")))?;
            "webp"
        }
    };
    Ok(ThumbnailResult {
        data: buf.into_inner(),
        width: rw,
        height: rh,
        format: out_fmt.to_string(),
    })
}
