//! Opens and shrinks pictures that people upload.

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, Rgb, RgbImage};
use std::io::Cursor;

/// JPG or PNG, turned the way it was taken. Clear parts become white.
pub fn open(bytes: &[u8]) -> Result<RgbImage, String> {
    let bad = "This picture can't be opened";
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| bad)?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(20_000), Some(20_000), Some(400 * 1024 * 1024));
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| bad)?;
    let turn = decoder.orientation().map_err(|_| bad)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|_| bad)?;
    picture.apply_orientation(turn);
    if !picture.color().has_alpha() {
        return Ok(picture.into_rgb8());
    }
    let clear = picture.into_rgba8();
    Ok(RgbImage::from_fn(clear.width(), clear.height(), |x, y| {
        let [r, g, b, a] = clear.get_pixel(x, y).0.map(u16::from);
        Rgb([r, g, b].map(|c| ((c * a + 255 * (255 - a)) / 255) as u8))
    }))
}

/// A small JPG for lists. Very long pictures are squeezed.
pub fn small(picture: &RgbImage, width: u32) -> Vec<u8> {
    let height = (u64::from(picture.height()) * u64::from(width) / u64::from(picture.width().max(1))).clamp(1, u64::from(width) * 3);
    jpg(&image::imageops::thumbnail(picture, width, height as u32), 80)
}

/// A JPG with sides of at most `side` that takes at most `max` bytes. What the camera noted, like the place, is gone.
pub fn fit(picture: RgbImage, mut side: u32, max: usize) -> (Vec<u8>, u32, u32) {
    let mut picture = DynamicImage::from(picture);
    loop {
        if picture.width().max(picture.height()) > side {
            picture = picture.resize(side, side, FilterType::Triangle);
        }
        let pixels = picture.to_rgb8();
        for quality in [90, 80, 70] {
            let bytes = jpg(&pixels, quality);
            if bytes.len() <= max || side < 200 { return (bytes, pixels.width(), pixels.height()); }
        }
        side = side * 3 / 4;
    }
}

fn jpg(picture: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    // Writing to memory can't fail, and the sizes are checked before.
    let _ = JpegEncoder::new_with_quality(&mut out, quality).encode_image(picture);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_noisy_picture_is_shrunk_until_it_fits() {
        let mut n = 1u32;
        let noise = RgbImage::from_fn(900, 600, |_, _| { n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345); Rgb([(n >> 16) as u8, (n >> 20) as u8, (n >> 24) as u8]) });
        assert!(fit(noise, 2000, 60_000).0.len() <= 60_000);
    }

    #[test]
    fn clear_parts_become_white() {
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2).write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert_eq!(open(&png.into_inner()).unwrap().get_pixel(0, 0).0, [255; 3]);
    }
}
