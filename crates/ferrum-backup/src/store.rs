use std::cmp::Reverse;
use std::path::Path;

use laravel::storage;
use laravel::stream::TryStreamExt;
use laravel::time::Timestamp;
use laravel::time::civil::DateTime;
use laravel::time::tz::TimeZone;
use tokio_util::io::ReaderStream;

use crate::config::BackupConfig;

/// En UTC, para que el orden no cambie con el horario de verano ni entre servidores.
const NAME_FORMAT: &str = "%Y-%m-%d-%H-%M-%S";

/// Qué lleva una copia. Va en su nombre, para que una parcial no pase por completa sin abrirla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Full,
    Database,
    Files,
}

impl Kind {
    const fn suffix(self) -> &'static str {
        match self {
            Self::Full => "",
            Self::Database => "-db",
            Self::Files => "-files",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Full => "Completa",
            Self::Database => "Sólo la base",
            Self::Files => "Sólo archivos",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredBackup {
    pub path: String,
    pub made_at: Timestamp,
    pub kind: Kind,
    pub size: u64,
}

fn directory() -> String {
    BackupConfig::current().directory(&laravel::config().app.name)
}

/// Las copias de un disco, de la más reciente a la más antigua. Ignora los archivos que no son suyos.
pub async fn list(disk: &str) -> laravel::Result<Vec<StoredBackup>> {
    let mut backups = Vec::new();

    for (path, made_at, kind) in names(disk).await? {
        let size = storage::disk(disk)?.size(&path).await?;
        backups.push(StoredBackup {
            path,
            made_at,
            kind,
            size,
        });
    }

    backups.sort_by_key(|backup| Reverse(backup.made_at));

    Ok(backups)
}

/// La fecha de la copia completa más reciente. Sólo lee nombres: en S3, una petición.
pub async fn newest_full(disk: &str) -> laravel::Result<Option<Timestamp>> {
    let names = names(disk).await?;

    Ok(names
        .into_iter()
        .filter(|(_, _, kind)| *kind == Kind::Full)
        .map(|(_, made_at, _)| made_at)
        .max())
}

async fn names(disk: &str) -> laravel::Result<Vec<(String, Timestamp, Kind)>> {
    let paths: Vec<String> = storage::disk(disk)?.files(&directory()).try_collect().await?;

    Ok(paths
        .into_iter()
        .filter_map(|path| {
            let (made_at, kind) = parse(path.rsplit('/').next()?)?;
            Some((path, made_at, kind))
        })
        .collect())
}

pub async fn upload(disk: &str, archive: &Path, made_at: Timestamp, kind: Kind) -> laravel::Result<String> {
    let path = format!("{}/{}{}.zip", directory(), made_at.strftime(NAME_FORMAT), kind.suffix());
    let stream = ReaderStream::new(tokio::fs::File::open(archive).await?);

    storage::disk(disk)?.write_stream(&path, stream).await?;

    Ok(path)
}

/// La fecha y el tipo que dice el nombre de una copia.
pub fn parse(name: &str) -> Option<(Timestamp, Kind)> {
    let name = name.strip_suffix(".zip")?;
    let (date, kind) = [Kind::Database, Kind::Files]
        .into_iter()
        .find_map(|kind| Some((name.strip_suffix(kind.suffix())?, kind)))
        .unwrap_or((name, Kind::Full));

    let made_at = DateTime::strptime(NAME_FORMAT, date)
        .ok()?
        .to_zoned_datetime(TimeZone::UTC)
        .ok()?
        .timestamp();

    Some((made_at, kind))
}
