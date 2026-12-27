use std::collections::BTreeMap;

use image::DynamicImage;
use image::imageops::FilterType;
use laravel::db::{self, Json};
use laravel::model::update;
use laravel::{storage, task};

use crate::config::files;
use crate::images::{self, Limits};
use crate::media::Media;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    /// Llena el recuadro y recorta lo que sobra.
    Cover,
    /// Cabe entera en el recuadro.
    Contain,
}

/// Una miniatura con nombre. Nunca amplía la imagen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub(crate) name: String,
    width: u32,
    height: u32,
    fit: Fit,
}

impl Thumbnail {
    /// Llena el recuadro y recorta lo que sobra.
    pub fn cover(name: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            name: name.into(),
            width,
            height,
            fit: Fit::Cover,
        }
    }

    /// Cabe entera en el recuadro.
    pub fn contain(name: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            name: name.into(),
            width,
            height,
            fit: Fit::Contain,
        }
    }

    fn of(&self, image: &DynamicImage) -> DynamicImage {
        let (width, height) = (image.width(), image.height());

        match self.fit {
            Fit::Contain if width <= self.width && height <= self.height => image.clone(),
            Fit::Contain => image.resize(self.width, self.height, FilterType::Lanczos3),
            Fit::Cover => {
                let scale = (f64::from(width) / f64::from(self.width))
                    .min(f64::from(height) / f64::from(self.height))
                    .min(1.0);
                let side = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);

                image.resize_to_fill(side(self.width), side(self.height), FilterType::Lanczos3)
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum InvalidThumbnail {
    #[error("«{0}» no vale como nombre de miniatura: usa minúsculas, cifras y guiones")]
    Name(String),
    #[error("la miniatura «{0}» está declarada dos veces en la misma colección")]
    Repeated(String),
    #[error("la miniatura «{0}» necesita un ancho y un alto de 1 a 4096")]
    Size(String),
}

#[derive(Debug, thiserror::Error)]
#[error("la colección «{collection}» no declara la miniatura «{name}»")]
pub(crate) struct UnknownThumbnail {
    pub collection: String,
    pub name: String,
}

/// Las miniaturas de cada colección, tal como las declara el proveedor.
#[derive(Clone, Debug, Default)]
pub(crate) struct Catalog(pub BTreeMap<String, Vec<Thumbnail>>);

impl Catalog {
    pub fn of(&self, collection: &str) -> &[Thumbnail] {
        self.0.get(collection).map_or(&[], Vec::as_slice)
    }

    /// Si un archivo recién guardado las tendrá.
    pub fn expects(&self, collection: &str, mime_type: Option<&str>) -> bool {
        !self.of(collection).is_empty() && images::format(mime_type).is_some()
    }

    pub fn validate(&self) -> Result<(), InvalidThumbnail> {
        for thumbnails in self.0.values() {
            for (index, thumbnail) in thumbnails.iter().enumerate() {
                let name = &thumbnail.name;
                let sides = 1..=4096;

                // Va en la ruta del fichero...
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
                {
                    return Err(InvalidThumbnail::Name(name.clone()));
                }
                if !sides.contains(&thumbnail.width) || !sides.contains(&thumbnail.height) {
                    return Err(InvalidThumbnail::Size(name.clone()));
                }
                if thumbnails[..index].iter().any(|other| other.name == *name) {
                    return Err(InvalidThumbnail::Repeated(name.clone()));
                }
            }
        }

        Ok(())
    }
}

/// Una imagen que no se puede leer se queda sin miniaturas: su URL sigue siendo la del original.
pub(crate) async fn make(file_id: u64, catalog: &Catalog) -> laravel::Result<()> {
    let Some(media) = Media::find(file_id).await? else {
        return Ok(());
    };

    let made = match attempt(&media, catalog.of(&media.collection_name)).await {
        Ok(made) => made,
        Err(error) if error.is::<image::ImageError>() => {
            tracing::warn!(file_id, %error, "no se pudieron generar las miniaturas");
            Vec::new()
        }
        Err(error) => return Err(error),
    };

    db::transaction(async |_| {
        let Some(mut current) = Media::locked(file_id).await? else {
            return Ok(());
        };

        if !current.same_contents(&media) {
            tracing::info!(
                file_id,
                "el archivo cambió mientras se generaban sus miniaturas: se descartan"
            );

            return Ok(());
        }

        let disk = storage::disk(&current.disk)?;
        let mut names = Vec::with_capacity(made.len());

        for (name, contents) in made {
            disk.put(&current.thumbnail_path(&name), contents).await?;
            names.push(name);
        }

        update!(current {
            thumbnails: Some(Json(names))
        })
        .await
    })
    .await
}

async fn attempt(media: &Media, wanted: &[Thumbnail]) -> laravel::Result<Vec<(String, Vec<u8>)>> {
    let Some(format) = images::format(media.mime_type.as_deref()) else {
        return Ok(Vec::new());
    };

    if wanted.is_empty() {
        return Ok(Vec::new());
    }

    let config = files();
    let limits = Limits::from(&config);
    let wanted = wanted.to_vec();
    let contents = storage::disk(&media.disk)?
        .get_with_limit(&media.path(), media.size)
        .await?;

    task::spawn_blocking(move || {
        let Some(original) = images::decode(&contents, format, limits)? else {
            return Ok(Vec::new());
        };

        wanted
            .iter()
            .map(|thumbnail| {
                let contents = original.encode(&thumbnail.of(&original.image), config.image_quality)?;

                Ok((thumbnail.name.clone(), contents))
            })
            .collect()
    })
    .await?
}
