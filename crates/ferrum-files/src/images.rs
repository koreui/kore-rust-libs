use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageError, ImageFormat, ImageReader};

use crate::config::FilesConfig;

pub(crate) fn format(mime_type: Option<&str>) -> Option<ImageFormat> {
    match mime_type {
        Some("image/jpeg") => Some(ImageFormat::Jpeg),
        Some("image/png") => Some(ImageFormat::Png),
        _ => None,
    }
}

/// Un fichero de pocos KB puede declarar una imagen de miles de millones de píxeles.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pixels: u64,
    memory: u64,
}

impl From<&FilesConfig> for Limits {
    fn from(config: &FilesConfig) -> Self {
        Self {
            pixels: config.image_max_pixels,
            memory: config.image_max_memory_mb.saturating_mul(1024 * 1024),
        }
    }
}

impl Limits {
    fn for_decoder(self) -> image::Limits {
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(self.memory);

        limits
    }
}

pub(crate) struct Decoded {
    pub image: DynamicImage,
    format: ImageFormat,
    profile: Option<Vec<u8>>,
}

/// `None` si la imagen pasa de los límites. Se sabe por su cabecera, sin reservar los píxeles.
pub(crate) fn decode(contents: &[u8], format: ImageFormat, limits: Limits) -> Result<Option<Decoded>, ImageError> {
    let mut reader = ImageReader::with_format(Cursor::new(contents), format);
    reader.limits(limits.for_decoder());

    let mut decoder = match reader.into_decoder() {
        Err(ImageError::Limits(_)) => return Ok(None),
        decoder => decoder?,
    };
    let (width, height) = decoder.dimensions();
    let orientation = decoder.orientation()?;
    // Girarla necesita una segunda copia...
    let copies = if orientation == Orientation::NoTransforms { 1 } else { 2 };

    if u64::from(width) * u64::from(height) > limits.pixels
        || decoder.total_bytes().saturating_mul(copies) > limits.memory
    {
        tracing::warn!(width, height, "la imagen pasa de los límites y no se decodifica");

        return Ok(None);
    }

    let profile = decoder.icc_profile()?;
    let mut image = match DynamicImage::from_decoder(decoder) {
        Err(ImageError::Limits(_)) => return Ok(None),
        image => image?,
    };

    // El EXIF no se conserva, así que el giro que indicaba se aplica a los píxeles...
    image.apply_orientation(orientation);

    Ok(Some(Decoded { image, format, profile }))
}

impl Decoded {
    /// En el formato del original, con su perfil de color y sin EXIF.
    pub fn encode(&self, image: &DynamicImage, quality: u8) -> Result<Vec<u8>, ImageError> {
        let mut output = Vec::new();

        if self.format == ImageFormat::Jpeg {
            let mut encoder = JpegEncoder::new_with_quality(&mut output, quality.clamp(1, 100));

            if let Some(profile) = self.profile.clone() {
                encoder.set_icc_profile(profile).map_err(ImageError::Unsupported)?;
            }

            image.write_with_encoder(encoder)?;
        } else {
            let mut encoder = PngEncoder::new_with_quality(&mut output, CompressionType::Best, FilterType::Adaptive);

            if let Some(profile) = self.profile.clone() {
                encoder.set_icc_profile(profile).map_err(ImageError::Unsupported)?;
            }

            image.write_with_encoder(encoder)?;
        }

        Ok(output)
    }
}

/// Recodificar un PNG animado lo dejaría en su primer fotograma.
pub(crate) fn is_animated(contents: &[u8], format: ImageFormat, limits: Limits) -> Result<bool, ImageError> {
    if format != ImageFormat::Png {
        return Ok(false);
    }

    PngDecoder::with_limits(Cursor::new(contents), limits.for_decoder())?.is_apng()
}
