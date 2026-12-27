use std::io;
use std::path::{Path, PathBuf};

use laravel::db;
use laravel::model::update;
use laravel::prelude::*;
use laravel::process::Process;
use laravel::storage::Disk;
use laravel::stream::TryStreamExt;
use laravel::{storage, task};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

use crate::config::{FilesConfig, files};
use crate::contract::CompressionStatus;
use crate::images::{self, Limits};
use crate::media::Media;
use crate::missing;
use crate::store::write_file;

enum Compressed {
    Memory(Vec<u8>),
    /// La carpeta se borra con el valor.
    File {
        _directory: TempDir,
        path: PathBuf,
        size: u64,
    },
}

impl Compressed {
    const fn size(&self) -> u64 {
        match self {
            Self::Memory(contents) => contents.len() as u64,
            Self::File { size, .. } => *size,
        }
    }

    async fn write_to(self, disk: &Disk, path: &str) -> laravel::Result<()> {
        match self {
            Self::Memory(contents) => disk.put(path, contents).await,
            Self::File { path: source, .. } => write_file(disk, path, &source).await,
        }
    }
}

/// Fallar aquí no cuesta el archivo: el original sólo se sustituye por uno más pequeño.
pub(crate) async fn compress(file_id: u64) -> laravel::Result<()> {
    let Some(media) = Media::find(file_id).await? else {
        return Ok(());
    };

    if media.compression_status != CompressionStatus::Pending {
        return Ok(());
    }

    let (status, compressed) = match attempt(&media).await {
        Ok(Some(compressed)) => (CompressionStatus::Done, Some(compressed)),
        Ok(None) => (CompressionStatus::Skipped, None),
        Err(error) => {
            if missing::note(file_id).await.unwrap_or(false) {
                return Ok(());
            }

            tracing::warn!(file_id, %error, "no se pudo comprimir el archivo");
            (CompressionStatus::Failed, None)
        }
    };
    let smaller = compressed.filter(|compressed| (1..media.size).contains(&compressed.size()));

    db::transaction(async |_| {
        // Quien borra la fila espera a este bloqueo: el fichero nunca se escribe después...
        let Some(mut current) = Media::locked(file_id).await? else {
            return Ok(());
        };

        if !current.same_contents(&media) {
            tracing::info!(
                file_id,
                "el archivo cambió mientras se comprimía: se descarta el resultado"
            );

            return Ok(());
        }

        let size = smaller.as_ref().map_or(current.size, Compressed::size);

        if let Some(compressed) = smaller {
            compressed
                .write_to(&storage::disk(&current.disk)?, &current.path())
                .await?;
        }

        update!(current {
            compression_status: status,
            size
        })
        .await
    })
    .await
}

pub(crate) async fn give_up(file_id: u64) -> laravel::Result<()> {
    let pending = Media::query()
        .filter(Media::id.eq(file_id))
        .filter(Media::compression_status.eq(CompressionStatus::Pending));

    update!(pending {
        compression_status: CompressionStatus::Failed
    })
    .await?;

    Ok(())
}

/// `None` cuando no hay nada que hacer: un tipo que no se comprime, una imagen que pasa de los
/// límites, o falta Ghostscript.
async fn attempt(media: &Media) -> laravel::Result<Option<Compressed>> {
    let config = files();
    let disk = storage::disk(&media.disk)?;

    if media.mime_type.as_deref() == Some("application/pdf") {
        return compress_pdf(&disk, &media.path(), &config).await;
    }

    let Some(format) = images::format(media.mime_type.as_deref()) else {
        return Ok(None);
    };
    let contents = disk.get_with_limit(&media.path(), media.size).await?;

    task::spawn_blocking(move || {
        let limits = Limits::from(&config);

        if images::is_animated(&contents, format, limits)? {
            return Ok(None);
        }

        let Some(original) = images::decode(&contents, format, limits)? else {
            return Ok(None);
        };

        Ok(Some(Compressed::Memory(
            original.encode(&original.image, config.image_quality)?,
        )))
    })
    .await?
}

async fn compress_pdf(disk: &Disk, path: &str, config: &FilesConfig) -> laravel::Result<Option<Compressed>> {
    let mut directory = tempfile::Builder::new();
    directory.prefix("ferrum-files-");

    let directory = match &config.tmp_dir {
        Some(path) => directory.tempdir_in(path)?,
        None => directory.tempdir()?,
    };

    let input = directory.path().join("input.pdf");
    let output = directory.path().join("output.pdf");

    let mut original = disk.read_stream(path).await?;
    let mut copy = tokio::fs::File::create(&input).await?;

    while let Some(chunk) = original.stream.try_next().await? {
        copy.write_all(&chunk).await?;
    }
    copy.flush().await?;

    let finished = ghostscript(&config.ghostscript_binary, &input, &output).run().await;

    match finished {
        Ok(result) => {
            result.ensure_successful()?;
        }
        Err(error) if is_missing(&error) => return Ok(None),
        Err(error) => return Err(error),
    }

    let size = tokio::fs::metadata(&output).await?.len();

    Ok(Some(Compressed::File {
        _directory: directory,
        path: output,
        size,
    }))
}

fn ghostscript(binary: &str, input: &Path, output: &Path) -> Process {
    Process::new([
        binary.to_owned(),
        "-dSAFER".to_owned(),
        "-sDEVICE=pdfwrite".to_owned(),
        "-dCompatibilityLevel=1.4".to_owned(),
        "-dPDFSETTINGS=/ebook".to_owned(),
        "-dNOPAUSE".to_owned(),
        "-dQUIET".to_owned(),
        "-dBATCH".to_owned(),
        format!("-sOutputFile={}", output.display()),
        input.display().to_string(),
    ])
    .timeout(100.seconds())
}

fn is_missing(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
}
