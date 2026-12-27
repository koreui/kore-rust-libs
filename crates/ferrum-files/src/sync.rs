use laravel::db;
use laravel::model::update;
use laravel::storage;

use crate::contract::SyncStatus;
use crate::media::Media;
use crate::store::remove_later;

#[derive(Debug, thiserror::Error)]
enum SyncError {
    #[error("la copia de {path} llegó incompleta: {copied} de {expected} bytes")]
    Incomplete { path: String, copied: u64, expected: u64 },
    #[error("el archivo cambió mientras se copiaba")]
    Changed,
}

enum Outcome {
    Done,
    /// Se borró mientras se copiaba: la copia sobra.
    Deleted,
}

/// Copia, comprueba, apunta la fila al disco nuevo y sólo entonces borra la copia local: en
/// ningún momento el fichero deja de estar en un sitio alcanzable.
pub(crate) async fn sync(file_id: u64) -> laravel::Result<()> {
    let Some(media) = Media::find(file_id).await? else {
        tracing::info!(file_id, "el archivo ya no existe: no hay nada que sincronizar");

        return Ok(());
    };

    if media.sync_status == SyncStatus::Synced {
        return Ok(());
    }

    let copied = if media.sync_target_disk == media.disk {
        Ok(Vec::new())
    } else {
        copy(&media).await
    };

    let outcome = db::transaction(async |_| {
        let Some(mut current) = Media::locked(file_id).await? else {
            return Ok(Outcome::Deleted);
        };

        // Otro trabajo la sincronizó antes, y su copia ya es la buena...
        if current.sync_status == SyncStatus::Synced {
            return Ok(Outcome::Done);
        }

        let copied = copied?;

        if !current.same_contents(&media) {
            return Err(SyncError::Changed.into());
        }

        let target = storage::disk(&current.sync_target_disk)?;

        for (path, expected) in copied {
            let copied = target.size(&path).await?;

            if copied != expected {
                return Err(SyncError::Incomplete { path, copied, expected }.into());
            }
        }

        let staging = current.disk.clone();
        let disk = current.sync_target_disk.clone();

        if disk != staging {
            remove_later(staging, current.directory()).await?;
        }

        update!(current {
            disk,
            sync_status: SyncStatus::Synced
        })
        .await?;

        Ok(Outcome::Done)
    })
    .await?;

    if matches!(outcome, Outcome::Deleted) {
        tracing::info!(
            file_id,
            "el archivo se borró mientras se sincronizaba: se borra la copia"
        );
        remove_later(media.sync_target_disk.clone(), media.directory()).await?;
    }

    Ok(())
}

pub(crate) async fn give_up(file_id: u64) -> laravel::Result<()> {
    let waiting = Media::query()
        .filter(Media::id.eq(file_id))
        .filter(Media::sync_status.ne(SyncStatus::Synced));

    update!(waiting {
        sync_status: SyncStatus::Failed
    })
    .await?;

    Ok(())
}

/// El original y sus miniaturas, con lo que mide cada uno.
async fn copy(media: &Media) -> laravel::Result<Vec<(String, u64)>> {
    let source = storage::disk(&media.disk)?;
    let target = storage::disk(&media.sync_target_disk)?;
    let mut paths = vec![media.path()];

    for name in media.thumbnail_names() {
        let path = media.thumbnail_path(name);

        // Sin ella se sirve el original: que falte no impide subir el archivo...
        if source.exists(&path).await? {
            paths.push(path);
        }
    }

    let mut copied = Vec::with_capacity(paths.len());

    for path in paths {
        source.copy_to_disk(&target, &path).await?;

        let size = source.size(&path).await?;
        copied.push((path, size));
    }

    Ok(copied)
}
