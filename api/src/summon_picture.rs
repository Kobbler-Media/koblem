//! The picture a player may send with a summon: checked by decoding it, then handed on as one
//! uniform PNG, upright, opaque and no larger than anything downstream has a use for.

use std::io::Cursor;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, Rgb, RgbImage};
use serde::{Deserialize, Serialize};

const MAX_BYTES: usize = 10 * 1024 * 1024;
/// Room for [`MAX_BYTES`] as base64 and the words around it.
pub const BODY_LIMIT: usize = 16 * 1024 * 1024;
const MAX_SOURCE_SIDE: u32 = 8192;
const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SIDE: u32 = 1536;

#[derive(Debug, Deserialize)]
pub struct PictureSpec {
    /// A JPEG, PNG or WebP, whatever its name or the browser said it was.
    pub image_b64: String,
    #[serde(default)]
    pub mode: PictureMode,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureMode {
    /// The language model looks at the picture and picks the route.
    #[default]
    Auto,
    Photo,
    Drawing,
    Redraw,
}

impl PictureMode {
    pub fn route(self) -> Option<PictureRoute> {
        match self {
            Self::Auto => None,
            Self::Photo => Some(PictureRoute::Photo),
            Self::Drawing => Some(PictureRoute::Drawing),
            Self::Redraw => Some(PictureRoute::Redraw),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureRoute {
    /// The picture itself, cut out like any other.
    Photo,
    /// The picture itself, cut out along its outlines so that the paper inside them stays.
    Drawing,
    /// A new picture, drawn from what the language model saw.
    Redraw,
}

#[derive(Debug, Clone)]
pub struct Picture {
    pub png: Bytes,
    pub mode: PictureMode,
}

impl Picture {
    pub fn data_url(&self) -> String {
        format!("data:image/png;base64,{}", STANDARD.encode(&self.png))
    }
}

/// The picture is what the larger body limit is for: the words keep the limit they had.
pub fn words_fit(
    body_len: usize,
    picture: Option<&PictureSpec>,
    limit: usize,
) -> Result<(), (StatusCode, String)> {
    if body_len.saturating_sub(picture.map_or(0, |p| p.image_b64.len())) > limit {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("the request must not exceed {limit} bytes beside its picture"),
        ));
    }
    Ok(())
}

pub async fn read(spec: PictureSpec) -> Result<Picture, String> {
    let mode = spec.mode;
    let png = tokio::task::spawn_blocking(move || normalise(&spec.image_b64))
        .await
        .unwrap_or_else(|e| Err(format!("picture check panicked: {e}")))?;
    Ok(Picture {
        png: png.into(),
        mode,
    })
}

fn normalise(encoded: &str) -> Result<Vec<u8>, String> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|e| format!("picture.image_b64 is not base64: {e}"))?;
    if bytes.len() > MAX_BYTES {
        return Err(format!(
            "the picture is larger than {} MiB",
            MAX_BYTES / 1024 / 1024
        ));
    }
    let unreadable = |e: image::ImageError| format!("the picture cannot be read: {e}");

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("the picture cannot be read: {e}"))?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)
    ) {
        return Err("the picture must be a JPEG, PNG or WebP".to_string());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(unreadable)?;
    if decoder.total_bytes() > MAX_DECODED_BYTES {
        return Err("the picture has too many pixels".to_string());
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    if picture.width().max(picture.height()) > MAX_SIDE {
        picture = picture.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    picture.apply_orientation(orientation);

    let mut png = Cursor::new(Vec::new());
    on_white(&picture)
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|e| format!("the picture cannot be stored: {e}"))?;
    Ok(png.into_inner())
}

/// What shows through a transparent picture is otherwise anybody's guess, and usually black.
fn on_white(picture: &DynamicImage) -> DynamicImage {
    let picture = picture.to_rgba8();
    DynamicImage::ImageRgb8(RgbImage::from_fn(
        picture.width(),
        picture.height(),
        |x, y| {
            let [r, g, b, a] = picture.get_pixel(x, y).0;
            let alpha = u16::from(a);
            let blend = |c: u8| ((u16::from(c) * alpha + 255 * (255 - alpha)) / 255) as u8;
            Rgb([blend(r), blend(g), blend(b)])
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use serde_json::json;

    fn encoded(picture: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        picture.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// Left half red, right half blue.
    fn halves(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, _| {
            if x < width / 2 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        }))
    }

    fn normalised(bytes: &[u8]) -> Result<RgbImage, String> {
        normalise(&STANDARD.encode(bytes))
            .map(|png| image::load_from_memory(&png).unwrap().to_rgb8())
    }

    /// An APP1 segment that says "turn me 90 degrees clockwise", as a phone held upright writes it.
    fn turned(jpeg: &[u8]) -> Vec<u8> {
        let exif: &[u8] = &[
            0xff, 0xe1, 0x00, 0x22, b'E', b'x', b'i', b'f', 0, 0, b'I', b'I', 0x2a, 0, 8, 0, 0, 0,
            1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
        ];
        [&jpeg[..2], exif, &jpeg[2..]].concat()
    }

    #[test]
    fn a_picture_is_recognised_by_its_bytes() {
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let seen = normalised(&encoded(halves(40, 20), format)).unwrap();
            assert_eq!(seen.dimensions(), (40, 20), "{format:?}");
        }
        assert!(normalise("not base64!").is_err());
        assert!(normalised(b"GIF89a and then some").is_err());
        assert!(normalised(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
        let png = encoded(halves(40, 20), ImageFormat::Png);
        assert!(normalised(&png[..png.len() / 2]).is_err());
    }

    #[test]
    fn a_large_picture_shrinks_and_an_absurd_one_is_refused() {
        let seen = normalised(&encoded(halves(3000, 1000), ImageFormat::Png)).unwrap();
        assert_eq!(seen.dimensions(), (1536, 512));
        assert!(normalised(&encoded(halves(8193, 1), ImageFormat::Png)).is_err());
        assert!(
            normalised(&vec![0; MAX_BYTES + 1])
                .unwrap_err()
                .contains("larger than")
        );
    }

    #[test]
    fn a_phone_picture_is_turned_upright() {
        let seen = normalised(&turned(&encoded(halves(64, 32), ImageFormat::Jpeg))).unwrap();
        assert_eq!(seen.dimensions(), (32, 64));
        let (top, bottom) = (seen.get_pixel(16, 8).0, seen.get_pixel(16, 56).0);
        assert!(top[0] > 200 && top[2] < 60, "{top:?}");
        assert!(bottom[2] > 200 && bottom[0] < 60, "{bottom:?}");
    }

    #[test]
    fn transparency_becomes_white() {
        let clear = DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 0])));
        let seen = normalised(&encoded(clear, ImageFormat::Png)).unwrap();
        assert_eq!(seen.get_pixel(4, 4).0, [255, 255, 255]);
    }

    #[test]
    fn the_mode_is_automatic_unless_named() {
        let mode = |v| serde_json::from_value::<PictureSpec>(v).map(|p| p.mode);
        assert_eq!(mode(json!({ "image_b64": "" })).unwrap(), PictureMode::Auto);
        for (name, wanted, route) in [
            ("auto", PictureMode::Auto, None),
            ("photo", PictureMode::Photo, Some(PictureRoute::Photo)),
            ("drawing", PictureMode::Drawing, Some(PictureRoute::Drawing)),
            ("redraw", PictureMode::Redraw, Some(PictureRoute::Redraw)),
        ] {
            let read = mode(json!({ "image_b64": "", "mode": name })).unwrap();
            assert_eq!((read, read.route()), (wanted, route), "{name}");
        }
        assert!(mode(json!({ "image_b64": "", "mode": "sketch" })).is_err());
    }

    #[test]
    fn a_picture_does_not_make_room_for_more_words() {
        let picture = PictureSpec {
            image_b64: "A".repeat(1000),
            mode: PictureMode::Auto,
        };
        assert!(words_fit(1100, Some(&picture), 100).is_ok());
        assert_eq!(
            words_fit(1101, Some(&picture), 100).unwrap_err().0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert!(words_fit(101, None, 100).is_err());
    }
}
