use std::collections::BTreeSet;

use laravel::db;
use laravel::storage::{self, Disk};
use laravel::str::Uuid;
use laravel::stream::TryStreamExt;
use laravel::time::Timestamp;

use crate::config::files;
use crate::media::Media;

const BATCH: usize = 500;

/// Por debajo de esto no se mira la proporción: en un disco casi vacío, unos pocos restos ya son
/// mayoría.
const FEW: usize = 20;

#[derive(Debug, Default)]
pub(crate) struct Found {
    /// Las carpetas sin fila, sin contar lo reciente.
    pub orphans: BTreeSet<String>,
    /// Cuántas carpetas sí tienen fila.
    pub owned: usize,
}

impl Found {
    /// Que casi nada tenga fila apunta a que la base no es la de este disco.
    pub fn is_suspicious(&self) -> bool {
        self.orphans.len() > FEW && self.orphans.len() > self.owned
    }
}

/// Las carpetas de archivos de un disco que no son de ninguna fila, sin contar las que se han
/// tocado después de `cutoff`: podrían ser de una subida o una copia a medias.
pub(crate) async fn find(name: &str, cutoff: Timestamp) -> laravel::Result<Found> {
    let disk = storage::disk(name)?;
    let mut paths = disk.all_files("");
    let mut batch = BTreeSet::new();
    let mut found = Found::default();

    while let Some(path) = paths.try_next().await? {
        // El disco puede guardar cosas de otros: lo que no tiene nuestra forma no se toca...
        if let Some(directory) = parse(&path) {
            batch.insert(directory);
        }

        if batch.len() >= BATCH {
            classify(name, &disk, std::mem::take(&mut batch), cutoff, &mut found).await?;
        }
    }

    classify(name, &disk, batch, cutoff, &mut found).await?;

    Ok(found)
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

async fn classify(
    name: &str,
    disk: &Disk,
    batch: BTreeSet<(String, Uuid)>,
    cutoff: Timestamp,
    found: &mut Found,
) -> laravel::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }

    let known: BTreeSet<Uuid> = Media::query()
        .filter(Media::uuid.is_in(batch.iter().map(|(_, uuid)| *uuid)))
        .filter(Media::disk.eq(name))
        .pluck(Media::uuid)
        .await?
        .into_iter()
        .collect();

    for (directory, uuid) in batch {
        if known.contains(&uuid) {
            found.owned += 1;
        } else if is_old(disk, &directory, cutoff).await? {
            found.orphans.insert(directory);
        }
    }

    Ok(())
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
    fn a_disk_where_most_files_have_no_row_is_suspicious() {
        for (orphans, owned, suspicious) in [(20, 0, false), (21, 0, true), (21, 20, true), (21, 21, false)] {
            let found = Found {
                orphans: (0..orphans).map(|number: usize| number.to_string()).collect(),
                owned,
            };

            assert_eq!(found.is_suspicious(), suspicious, "{orphans} de {owned}");
        }
    }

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
            "backups/kore-rust/2026-12-27.zip".to_owned(),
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
