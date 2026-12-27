#![allow(dead_code, reason = "cada fichero de tests compila este módulo y no usa todo")]
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::path::Path;

use ferrum_files::{FileOwner, FileSlot, FileStore, FilesServiceProvider, Media, NewFile, Thumbnail};
use image::{DynamicImage, ImageFormat, RgbImage};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;

laravel::db::migrations!(fn test_migrations = "tests/migrations");

/// Sin base todavía: cada fichero de tests decide si la quiere propia o de verdad.
pub fn builder() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("FILES_ENABLED", "true")
        .with_migrations(test_migrations())
        .with_providers(|providers| {
            providers.add(
                FilesServiceProvider::new()
                    .tenant(|| laravel::context::get("tenant"))
                    .thumbnails(
                        "foto",
                        [
                            Thumbnail::cover("small", 48, 48),
                            Thumbnail::contain("medium", 100, 100),
                        ],
                    ),
            );
        })
}

/// Ruido determinista: una imagen lisa no deja nada que comprimir.
pub fn noise(width: u32, height: u32) -> DynamicImage {
    let mut seed = 7_u32;

    RgbImage::from_fn(width, height, |x, y| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let noise = (seed >> 24) as u8 / 8;

        image::Rgb([(x / 2) as u8 / 2 + noise, (y / 2) as u8 / 2 + noise, noise])
    })
    .into()
}

pub fn encoded(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut contents = Cursor::new(Vec::new());

    if format == ImageFormat::Jpeg {
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut contents, 100);
        image.write_with_encoder(encoder).unwrap();
    } else {
        image.write_to(&mut contents, format).unwrap();
    }

    contents.into_inner()
}

pub fn photo(format: ImageFormat) -> Vec<u8> {
    encoded(&noise(200, 200), format)
}

pub fn file(name: &str, mime_type: &str, contents: impl Into<Vec<u8>>) -> NewFile {
    NewFile::from_bytes(name, Some(mime_type), contents.into())
}

pub fn png(name: &str) -> NewFile {
    file(name, "image/png", photo(ImageFormat::Png))
}

pub fn avatar() -> FileSlot {
    FileSlot::new("avatar")
}

/// Una colección con miniaturas declaradas.
pub fn portrait() -> FileSlot {
    FileSlot::new("foto")
}

pub fn user(id: u64) -> FileOwner {
    FileOwner::new("user", id)
}

pub async fn store() -> Inject<dyn FileStore> {
    laravel::resolve::<dyn FileStore>().await.unwrap()
}

pub async fn media(id: u64) -> Media {
    Media::find_or_fail(id).await.unwrap()
}

/// Un Ghostscript de mentira que ejecuta `body` con `$out` apuntando a la salida.
pub fn fake_ghostscript(directory: &Path, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;

    let path = directory.join("gs");
    let script = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do case \"$arg\" in -sOutputFile=*) out=\"${{arg#-sOutputFile=}}\";; esac; done\n{body}\n"
    );

    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();

    path.display().to_string()
}
