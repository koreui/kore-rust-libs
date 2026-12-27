use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db::{self, any};
use laravel::prelude::*;
use laravel::stream::TryStreamExt;

use crate::config::files;
use crate::contract::{CompressionStatus, SyncStatus};
use crate::media::Media;
use crate::missing::is_missing;
use crate::orphans;
use crate::pipeline::{MakeThumbnails, Step, resume};
use crate::store::delete;
use crate::thumbnails::Catalog;

const PAGE: u64 = 200;
const LISTED: u64 = 20;

/// Borra las versiones archivadas de archivos reemplazadas hace más de N días.
#[command("files:cleanup")]
async fn cleanup(
    /// Días desde que la versión dejó de ser la vigente.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..))]
    days: u32,
    /// Cuenta lo que borraría, sin borrarlo.
    #[arg(long)]
    dry_run: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let cutoff = laravel::now() - (i64::from(days) * 24).hours();
    let expired = Media::query()
        .filter(Media::is_current.eq(false))
        .filter(Media::replaced_at.lt(cutoff));

    if dry_run {
        let count = expired.count().await?;
        console.info(format!(
            "Simulacro: se borrarían {count} versión(es) archivada(s) hace más de {days} días, con sus ficheros."
        ));

        return Ok(());
    }

    let mut count = 0;
    let mut pages = expired.chunk_by_id(PAGE);

    while let Some(page) = pages.try_next().await? {
        for media in page {
            count += delete(Media::query().filter(Media::id.eq(media.id))).await?;
        }
    }

    console.success(format!("{count} versión(es) archivada(s) borrada(s)."));

    Ok(())
}

/// Vuelve a encolar lo que se quedó a medias: archivos sin comprimir, sin miniaturas o sin subir.
#[command("files:retry")]
async fn retry(
    /// Sólo los que llevan al menos estos minutos sin cambios.
    #[arg(long, default_value_t = 60)]
    minutes: u32,
    /// Comprueba también los anotados sin fichero, por si ha vuelto.
    #[arg(long)]
    missing: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    if missing {
        recheck_missing().await?;
    }

    let config = files();
    let mut unfinished = vec![Media::thumbnails.is_null()];

    if config.compression {
        unfinished.push(Media::compression_status.eq(CompressionStatus::Pending));
    }
    if config.sync {
        unfinished.push(Media::sync_status.ne(SyncStatus::Synced));
    }

    let mut count = 0;
    let mut failures = 0;
    let mut pages = Media::query()
        .filter(Media::missing_at.is_null())
        .filter(Media::updated_at.le(laravel::now() - i64::from(minutes).minutes()))
        .filter(any(unfinished))
        .chunk_by_id(PAGE);

    while let Some(page) = pages.try_next().await? {
        for media in page {
            // Un archivo que no se deja encolar no impide reintentar los demás...
            match resume(&media, Step::Compression).await {
                Ok(true) => count += 1,
                Ok(false) => {}
                Err(error) => {
                    failures += 1;
                    console.error(format!("{}: {error:#}", media.id));
                }
            }
        }
    }

    console.success(format!("{count} archivo(s) encolado(s) de nuevo."));
    list_missing(console).await?;

    Ok(u8::from(failures > 0))
}

async fn recheck_missing() -> laravel::Result<()> {
    let mut pages = Media::query().filter(Media::missing_at.is_not_null()).chunk_by_id(PAGE);

    while let Some(page) = pages.try_next().await? {
        for media in page {
            // Un disco que falla no dice que haya vuelto: sigue anotado...
            if let Ok(false) = is_missing(&media).await {
                // Sin tocar `updated_at`, para que entre ya en esta pasada.
                db::query!("UPDATE media SET missing_at = NULL WHERE id = {media.id}")
                    .update()
                    .await?;
            }
        }
    }

    Ok(())
}

async fn list_missing(console: &mut Console) -> laravel::Result<()> {
    let lost = Media::query().filter(Media::missing_at.is_not_null());
    let count = lost.clone().count().await?;

    if count == 0 {
        return Ok(());
    }

    console.warn(format!(
        "{count} archivo(s) cuyo fichero ya no existe, que no se reintentan:"
    ));

    for media in lost.order_by(Media::id).limit(LISTED).get().await? {
        console.line(format!("{}: {}: {}", media.id, media.disk, media.path()));
    }

    if count > LISTED {
        console.line(format!("… y {} más.", count - LISTED));
    }

    Ok(())
}

/// Genera las miniaturas que les falten a los archivos vigentes, p. ej. tras declarar una nueva.
#[command("files:thumbnails")]
async fn make_thumbnails(catalog: Inject<Catalog>, console: &mut Console) -> laravel::Result<()> {
    let mut count = 0;

    for (collection, wanted) in &catalog.0 {
        let mut pages = Media::query()
            .filter(Media::collection_name.eq(collection))
            .filter(Media::is_current.eq(true))
            .chunk_by_id(PAGE);

        while let Some(page) = pages.try_next().await? {
            for media in page {
                if catalog.expects(collection, media.mime_type.as_deref())
                    && wanted.iter().any(|thumbnail| !media.has_thumbnail(&thumbnail.name))
                {
                    MakeThumbnails { file_id: media.id }.dispatch().await?;
                    count += 1;
                }
            }
        }
    }

    console.success(format!("{count} archivo(s) encolado(s) para sus miniaturas."));

    Ok(())
}

/// Lista los ficheros que no son de ninguna fila; con --delete, los borra.
#[command("files:orphans")]
async fn clean_orphans(
    /// Deja fuera lo modificado en estas últimas horas.
    #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(1..))]
    hours: u32,
    /// Sólo este disco; por defecto, todos los que usan los archivos.
    #[arg(long)]
    disk: Option<String>,
    /// Los borra.
    #[arg(long)]
    delete: bool,
    /// Borra aunque en el disco haya más ficheros sin fila que con ella.
    #[arg(long, requires = "delete")]
    force: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let cutoff = (laravel::now() - i64::from(hours).hours()).timestamp();
    let disks = match disk {
        Some(disk) => [disk].into(),
        None => orphans::disks().await?,
    };
    let mut count = 0;
    let mut failures = 0;

    for disk in disks {
        // Un disco que no responde no impide mirar los demás...
        let found = match orphans::find(&disk, cutoff).await {
            Ok(found) => found,
            Err(error) => {
                failures += 1;
                console.error(format!("{disk}: {error:#}"));

                continue;
            }
        };

        if !delete {
            for directory in &found.orphans {
                console.line(format!("{disk}: {directory}"));
            }
            count += found.orphans.len();
        }

        if found.is_suspicious() && !force {
            let message = format!(
                "{disk}: {} archivo(s) sin fila y sólo {} con ella. Puede que esta base no sea la de este disco.",
                found.orphans.len(),
                found.owned
            );

            if delete {
                failures += 1;
                console.error(format!(
                    "{message} No se borra nada; si es correcto, repite con --force."
                ));

                continue;
            }

            console.warn(message);
        }

        if !delete {
            continue;
        }

        for directory in found.orphans {
            match orphans::remove(&disk, &directory).await {
                Ok(true) => count += 1,
                Ok(false) => {}
                Err(error) => {
                    failures += 1;
                    console.error(format!("{disk}: {directory}: {error:#}"));
                }
            }
        }
    }

    if delete {
        console.success(format!("{count} archivo(s) sin fila borrado(s)."));
    } else {
        console.info(format!("{count} archivo(s) sin fila. Para borrarlos, --delete."));
    }

    Ok(u8::from(failures > 0))
}
