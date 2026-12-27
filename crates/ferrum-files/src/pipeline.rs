//! Lo que le pasa a un archivo después de guardarse: se comprime, se le hacen las miniaturas y se
//! sube a su disco. En ese orden, porque lo segundo y lo tercero leen lo que deja lo anterior.

use laravel::container::Inject;
use laravel::event::{Event, listener};
use laravel::queue::{Queueable, job};

use crate::config::files;
use crate::contract::{CompressionStatus, SyncStatus};
use crate::media::Media;
use crate::store::remove_directory;
use crate::thumbnails::{self, Catalog};
use crate::{compression, missing, sync};

/// Un archivo acaba de guardarse. Lleva el id y no el archivo: cuando corra un listener en cola
/// puede haber cambiado de disco o de tamaño.
#[derive(Event, Queueable)]
pub struct FileStored {
    pub file_id: u64,
    pub mime_type: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Step {
    Compression,
    Thumbnails,
    Sync,
}

/// El archivo ya está guardado: que la cola falle no es un error para quien lo sube, y lo pendiente
/// lo recoge `files:retry`.
#[listener]
async fn process_stored_files(event: Event<FileStored>) -> laravel::Result<()> {
    if let Err(error) = advance(event.file_id, Step::Compression).await {
        laravel::report(error);
    }

    Ok(())
}

async fn advance(file_id: u64, from: Step) -> laravel::Result<()> {
    if let Some(media) = Media::find(file_id).await? {
        resume(&media, from).await?;
    }

    Ok(())
}

/// Encola el primer paso que le falte desde `from`; cada trabajo encola el siguiente. `false` si no
/// le falta ninguno.
pub(crate) async fn resume(media: &Media, from: Step) -> laravel::Result<bool> {
    if media.missing_at.is_some() {
        return Ok(false);
    }

    let config = files();
    let file_id = media.id;

    if from <= Step::Compression && config.compression && media.compression_status == CompressionStatus::Pending {
        CompressFile { file_id }.dispatch().await?;
    } else if from <= Step::Thumbnails && media.thumbnails.is_none() {
        MakeThumbnails { file_id }.dispatch().await?;
    } else if config.sync && media.sync_status != SyncStatus::Synced {
        SyncFile { file_id }.dispatch().await?;
    } else {
        return Ok(false);
    }

    Ok(true)
}

#[derive(Queueable)]
pub(crate) struct CompressFile {
    pub file_id: u64,
}

#[job(tries = 2, timeout = 2.minutes(), unique_for = 2.hours())]
impl CompressFile {
    fn unique_id(&self) -> u64 {
        self.file_id
    }

    async fn handle(self) -> laravel::Result<()> {
        compression::compress(self.file_id).await?;

        advance(self.file_id, Step::Thumbnails).await
    }

    /// Aunque no se haya podido comprimir, el archivo tiene que llegar a su disco.
    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        compression::give_up(self.file_id).await?;

        advance(self.file_id, Step::Thumbnails).await
    }
}

#[derive(Queueable)]
pub(crate) struct MakeThumbnails {
    pub file_id: u64,
}

#[job(tries = 2, timeout = 2.minutes(), unique_for = 2.hours())]
impl MakeThumbnails {
    fn unique_id(&self) -> u64 {
        self.file_id
    }

    async fn handle(self, catalog: Inject<Catalog>) -> laravel::Result<()> {
        if let Err(error) = thumbnails::make(self.file_id, &catalog).await {
            missing::note_or(error, self.file_id).await?;
        }

        advance(self.file_id, Step::Sync).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        advance(self.file_id, Step::Sync).await
    }
}

#[derive(Queueable)]
pub(crate) struct SyncFile {
    pub file_id: u64,
}

#[job(
    tries = 5,
    timeout = 5.minutes(),
    backoff = [30.seconds(), 1.minutes(), 5.minutes(), 15.minutes()],
    unique_for = 2.hours(),
)]
impl SyncFile {
    fn unique_id(&self) -> u64 {
        self.file_id
    }

    async fn handle(self) -> laravel::Result<()> {
        match sync::sync(self.file_id).await {
            Err(error) => missing::note_or(error, self.file_id).await,
            Ok(()) => Ok(()),
        }
    }

    /// Se sigue sirviendo desde el disco de paso; `files:retry` lo vuelve a intentar.
    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        sync::give_up(self.file_id).await
    }
}

/// Borra la carpeta de un archivo cuya fila ya no existe, o ya apunta a otro disco. Si agota los
/// intentos queda en `failed_jobs`, y `files:orphans` la encuentra.
#[derive(Queueable)]
pub(crate) struct RemoveFile {
    pub disk: String,
    pub directory: String,
}

#[job(
    tries = 8,
    timeout = 5.minutes(),
    backoff = [30.seconds(), 1.minutes(), 5.minutes(), 15.minutes(), 1.hours()],
)]
impl RemoveFile {
    async fn handle(self) -> laravel::Result<()> {
        remove_directory(&self.disk, &self.directory).await
    }
}
