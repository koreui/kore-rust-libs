//! Un archivo cuyo fichero ya no está no se arregla reintentando: se anota en `missing_at`.

use laravel::model::update;
use laravel::{db, storage};

use crate::media::Media;

#[derive(Debug, thiserror::Error)]
#[error("la carpeta raíz del disco «{0}» está vacía: puede que no esté montado")]
struct Unmounted(String);

/// Si el disco responde que el fichero no existe. Un disco que falla es un error, no una respuesta.
pub(crate) async fn is_missing(media: &Media) -> laravel::Result<bool> {
    let disk = storage::disk(&media.disk)?;

    if disk.exists(&media.path()).await? {
        return Ok(false);
    }

    // Un volumen sin montar se ve como una carpeta vacía (la raíz la crea el framework si falta), y
    // eso sí se arregla solo...
    if let Some(root) = disk.path("")?
        && tokio::fs::read_dir(&root).await?.next_entry().await?.is_none()
    {
        return Err(Unmounted(media.disk.clone()).into());
    }

    Ok(true)
}

/// Decide qué hacer con el error de un trabajo: si es que falta el fichero lo anota y da el trabajo
/// por terminado; si no, lo devuelve para que se reintente.
pub(crate) async fn note_or(error: laravel::Error, file_id: u64) -> laravel::Result<()> {
    match note(file_id).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(error),
        Err(unknown) => {
            tracing::warn!(file_id, %unknown, "no se pudo comprobar si existe el fichero");

            Err(error)
        }
    }
}

/// `true` si falta y queda anotado. Con la fila bloqueada, porque otro trabajo puede estar
/// cambiándola de disco.
pub(crate) async fn note(file_id: u64) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let Some(mut media) = Media::locked(file_id).await? else {
            return Ok(false);
        };

        if !is_missing(&media).await? {
            return Ok(false);
        }

        tracing::error!(
            file_id,
            disk = media.disk,
            path = media.path(),
            "el fichero ya no existe"
        );

        if media.missing_at.is_none() {
            update!(media {
                missing_at: Some(laravel::now().timestamp())
            })
            .await?;
        }

        Ok(true)
    })
    .await
}
