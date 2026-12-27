use std::collections::BTreeSet;

use laravel::db;
use laravel::storage::{self, Disk};
use laravel::str::Uuid;
use laravel::stream::TryStreamExt;
use laravel::time::Timestamp;

use crate::config::files;
use crate::media::Media;

const BATCH: usize = 500;

/// Las carpetas de archivos de un disco que no son de ninguna fila, sin contar las que se han
/// tocado después de `cutoff`: podrían ser de una subida o una copia a medias.
pub(crate) async fn find(name: &str, cutoff: Timestamp) -> laravel::Result<Vec<String>> {
    let disk = storage::disk(name)?;
    let mut paths = disk.all_files("");
    let mut batch = BTreeSet::new();
    let mut orphans = BTreeSet::new();

    while let Some(path) = paths.try_next().await? {
        // El disco puede guardar cosas de otros: lo que no tiene nuestra forma no se toca...
        if let Some(found) = parse(&path) {
            batch.insert(found);
        }

        if batch.len() >= BATCH {
            orphans.extend(without_row(name, &disk, std::mem::take(&mut batch), cutoff).await?);
        }
    }

    orphans.extend(without_row(name, &disk, batch, cutoff).await?);

    Ok(orphans.into_iter().collect())
}

/// Los discos donde puede haber archivos: los configurados y los que use alguna fila.
pub(crate) async fn disks() -> laravel::Result<BTreeSet<String>> {
    let config = files();
    let mut disks = BTreeSet::from([config.disk, config.public_disk, config.staging_disk]);

    disks.extend(Media::query().distinct().pluck(Media::disk).await?);
    disks.extend(Media::query().distinct().pluck(Media::sync_target_disk).await?);

    Ok(disks)
}

/// Vuelve a mirar la fila, bloqueada, justo antes de borrar. `false` si ya no es huérfana.
pub(crate) async fn remove(name: &str, directory: &str) -> laravel::Result<bool> {
    let Some((_, uuid)) = parse(&format!("{directory}/_")) else {
        return Ok(false);
    };

    db::transaction(async |_| {
        let row = Media::query()
            .filter(Media::uuid.eq(uuid))
            .lock_for_update()
            .first()
            .await?;

        if row.is_some_and(|media| media.disk == name) {
            return Ok(false);
        }

        storage::disk(name)?.delete_directory(directory).await?;

        Ok(true)
    })
    .await
}

async fn without_row(
    name: &str,
    disk: &Disk,
    batch: BTreeSet<(String, Uuid)>,
    cutoff: Timestamp,
) -> laravel::Result<Vec<String>> {
    if batch.is_empty() {
        return Ok(Vec::new());
    }

    let known: BTreeSet<Uuid> = Media::query()
        .filter(Media::uuid.is_in(batch.iter().map(|(_, uuid)| *uuid)))
        .filter(Media::disk.eq(name))
        .pluck(Media::uuid)
        .await?
        .into_iter()
        .collect();
    let mut orphans = Vec::new();

    for (directory, uuid) in batch {
        if !known.contains(&uuid) && is_old(disk, &directory, cutoff).await? {
            orphans.push(directory);
        }
    }

    Ok(orphans)
}

/// Sin fecha no se sabe, y entonces no lo es.
async fn is_old(disk: &Disk, directory: &str, cutoff: Timestamp) -> laravel::Result<bool> {
    let mut files = disk.all_files(directory);

    while let Some(path) = files.try_next().await? {
        let modified = disk
            .last_modified(&path)
            .await?
            .and_then(|modified| Timestamp::try_from(modified).ok());

        if modified.is_none_or(|modified| modified >= cutoff) {
            return Ok(false);
        }
    }

    Ok(true)
}

/// La carpeta y el uuid de una ruta `[tenants/{inquilino}/]{dueño}/{id}/{colección}/{uuid}/…`.
fn parse(path: &str) -> Option<(String, Uuid)> {
    let segments: Vec<&str> = path.split('/').collect();
    let found = |start: usize| {
        let id = segments.get(start + 1)?;
        let uuid = Uuid::parse_str(segments.get(start + 3)?).ok()?;

        // Los nuestros son v7 y se escriben con guiones...
        if id.parse::<u64>().is_err()
            || uuid.get_version_num() != 7
            || segments.get(start + 3)?.len() != 36
            || segments.len() <= start + 4
        {
            return None;
        }

        Some((segments[..start + 4].join("/"), uuid))
    };

    if segments.first() == Some(&"tenants") {
        found(2).or_else(|| found(0))
    } else {
        found(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_with_the_shape_of_a_file_are_recognised() {
        let uuid = "0197f3c0-1c2d-7abc-8def-0123456789ab";

        for (path, directory) in [
            (format!("user/7/avatar/{uuid}/a.png"), format!("user/7/avatar/{uuid}")),
            (
                format!("tenants/acme/user/7/avatar/{uuid}/thumbnails/small.jpg"),
                format!("tenants/acme/user/7/avatar/{uuid}"),
            ),
        ] {
            assert_eq!(parse(&path).map(|(directory, _)| directory), Some(directory));
        }

        for path in [
            "backups/ferrum/2026-12-27.zip".to_owned(),
            "avatars/1.png".to_owned(),
            format!("user/siete/avatar/{uuid}/a.png"),
            format!("user/7/avatar/{uuid}"),
            format!("otra/user/7/avatar/{uuid}/a.png"),
            "user/7/avatar/67e55044-10b1-426f-9247-bb680e5fe0c8/a.png".to_owned(),
        ] {
            assert_eq!(parse(&path), None, "{path}");
        }
    }
}
