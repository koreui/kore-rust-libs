use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db::any;
use laravel::prelude::*;
use laravel::stream::TryStreamExt;

use crate::config::files;
use crate::contract::{CompressionStatus, SyncStatus};
use crate::media::Media;
use crate::orphans;
use crate::pipeline::{MakeThumbnails, Step, resume};
use crate::store::delete;
use crate::thumbnails::Catalog;

const PAGE: u64 = 200;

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
    console: &mut Console,
) -> laravel::Result<u8> {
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

    Ok(u8::from(failures > 0))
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

/// Borra los ficheros que no son de ninguna fila.
#[command("files:orphans")]
async fn clean_orphans(
    /// No toca lo modificado en estas últimas horas.
    #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(1..))]
    hours: u32,
    /// Sólo este disco; por defecto, todos los que usan los archivos.
    #[arg(long)]
    disk: Option<String>,
    /// Lista lo que borraría, sin borrarlo.
    #[arg(long)]
    dry_run: bool,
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
        // Un disco que no responde no impide limpiar los demás...
        let found = match orphans::find(&disk, cutoff).await {
            Ok(found) => found,
            Err(error) => {
                failures += 1;
                console.error(format!("{disk}: {error:#}"));

                continue;
            }
        };

        for directory in found {
            if dry_run {
                count += 1;
                console.line(format!("{disk}: {directory}"));

                continue;
            }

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

    if dry_run {
        console.info(format!("Simulacro: se borrarían {count} archivo(s) sin fila."));
    } else {
        console.success(format!("{count} archivo(s) sin fila borrado(s)."));
    }

    Ok(u8::from(failures > 0))
}
