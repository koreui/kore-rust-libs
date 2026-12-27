use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::task;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

use crate::error::BackupError;
use crate::{private, store};

/// El comentario del zip. Queda al final del archivo y distingue una copia de cualquier otro zip.
const MARK: &str = "ferrum-backup";
/// El prefijo que el framework reserva para lo que todavía se está subiendo a un disco local.
const UPLOADING: &str = ".laravel-storage-";

/// Lo que entra en el zip: un archivo o una carpeta entera, y la ruta que tendrá dentro.
pub struct Entry {
    pub source: PathBuf,
    pub name: PathBuf,
}

/// Las carpetas de origen con sus enlaces resueltos. Una que no existe es un error: callarlo dejaría
/// copias sin archivos que parecen buenas.
pub fn sources<'a>(base_path: &Path, paths: impl Iterator<Item = &'a str>) -> laravel::Result<Vec<Entry>> {
    paths
        .map(|path| {
            let name = Path::new(path);

            if !name
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
            {
                return Err(BackupError::SourceOutsideBase(name.into()).into());
            }

            match fs::canonicalize(base_path.join(name)) {
                Ok(source) => Ok(Entry {
                    source,
                    name: name.into(),
                }),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    Err(BackupError::MissingSource(name.into()).into())
                }
                Err(error) => Err(error.into()),
            }
        })
        .collect()
}

/// Escribe el zip y lo vuelve a leer entero. Sólo se cifra el contenido; los nombres de los archivos
/// se leen sin la contraseña.
pub async fn write(
    path: PathBuf,
    entries: Vec<Entry>,
    excluded: PathBuf,
    password: Option<String>,
) -> laravel::Result<()> {
    let file = private::file(&path)?;
    let guard = StopOnDrop::default();
    let stopped = Arc::clone(&guard.0);

    task::spawn_blocking(move || {
        let mut writer = Writer {
            archive: ZipWriter::new(file),
            excluded: fs::canonicalize(excluded)?,
            password: password.as_deref(),
            stopped: &stopped,
            count: 0,
        };

        for entry in entries {
            writer.add(&entry.source, &entry.name)?;
        }

        let count = writer.count;
        writer.archive.set_comment(MARK)?;
        writer.archive.finish()?;

        verify(&path, count, password.as_deref(), &stopped)
            .map_err(|error| BackupError::Unreadable(error.to_string()).into())
    })
    .await?
}

/// Una tarea bloqueante sigue aunque nadie la espere, y el proceso no termina hasta que acaba.
#[derive(Default)]
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct Stoppable<'a, R> {
    reader: R,
    stopped: &'a AtomicBool,
}

impl<R: Read> Read for Stoppable<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.stopped.load(Ordering::Relaxed) {
            return Err(io::Error::other(BackupError::Interrupted));
        }

        self.reader.read(buffer)
    }
}

struct Writer<'a> {
    archive: ZipWriter<File>,
    excluded: PathBuf,
    password: Option<&'a str>,
    stopped: &'a AtomicBool,
    count: usize,
}

impl Writer<'_> {
    fn add(&mut self, source: &Path, name: &Path) -> laravel::Result<()> {
        // Lo que se borra mientras se copia no invalida la copia...
        let Some(metadata) = existing(fs::symlink_metadata(source))? else {
            return Ok(());
        };

        if source == self.excluded {
            return Ok(());
        }

        if metadata.is_dir() {
            let Some(children) = existing(fs::read_dir(source))? else {
                return Ok(());
            };

            for child in children {
                let child = child?;
                self.add(&child.path(), &name.join(child.file_name()))?;
            }

            return Ok(());
        }

        // Un enlace puede salir de la aplicación o formar un ciclo, y leer una tubería no acaba.
        if !metadata.is_file() {
            tracing::warn!(path = %source.display(), "La copia de seguridad omite lo que no es un archivo ni una carpeta");
            return Ok(());
        }

        if is_being_uploaded(source) {
            return Ok(());
        }

        let Some(mut file) = existing(File::open(source))? else {
            return Ok(());
        };

        if is_backup(source, &mut file)? {
            return Ok(());
        }

        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(true);
        let options = match self.password {
            Some(password) => options.with_aes_encryption(AesMode::Aes256, password),
            None => options,
        };

        self.archive.start_file_from_path(name, options)?;
        let mut reader = Stoppable {
            reader: file,
            stopped: self.stopped,
        };
        io::copy(&mut reader, &mut self.archive)?;
        self.count += 1;

        Ok(())
    }
}

fn existing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_being_uploaded(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(UPLOADING))
}

/// Si es una copia de esta librería, esté en la carpeta y en el disco que esté: una copia nunca
/// incluye otras. Deja el archivo al principio.
fn is_backup(path: &Path, file: &mut File) -> io::Result<bool> {
    let named = path
        .file_name()
        .is_some_and(|name| store::parse(&name.to_string_lossy()).is_some());

    if !named || file.metadata()?.len() < MARK.len() as u64 {
        return Ok(false);
    }

    let mut end = [0; MARK.len()];
    file.seek(SeekFrom::End(-(MARK.len() as i64)))?;
    file.read_exact(&mut end)?;
    file.rewind()?;

    Ok(end == MARK.as_bytes())
}

/// Al llegar al final de cada archivo se comprueba su CRC o, si va cifrado, su código de autenticación.
fn verify(path: &Path, count: usize, password: Option<&str>, stopped: &AtomicBool) -> laravel::Result<()> {
    let mut archive = ZipArchive::new(File::open(path)?)?;

    if archive.len() != count {
        return Err(laravel::Error::msg(format!(
            "tiene {} archivos y se escribieron {count}",
            archive.len()
        )));
    }

    for index in 0..count {
        let file = match password {
            Some(password) => archive.by_index_decrypt(index, password.as_bytes())?,
            None => archive.by_index(index)?,
        };

        if file.encrypted() != password.is_some() {
            return Err(laravel::Error::msg("hay archivos sin cifrar"));
        }

        io::copy(&mut Stoppable { reader: file, stopped }, &mut io::sink())?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn archive(path: &Path, password: Option<&str>) {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let options = match password {
            Some(password) => options.with_aes_encryption(AesMode::Aes256, password),
            None => options,
        };
        let mut archive = ZipWriter::new(File::create(path).unwrap());
        archive.start_file("a.txt", options).unwrap();
        archive.write_all(&[b'x'; 1000]).unwrap();
        archive.finish().unwrap();
    }

    #[test]
    fn a_damaged_archive_does_not_pass() {
        let directory = tempfile::tempdir().unwrap();
        let running = AtomicBool::new(false);

        for password in [None, Some("secreta")] {
            let path = directory.path().join("copia.zip");
            archive(&path, password);
            verify(&path, 1, password, &running).unwrap();
            assert!(verify(&path, 2, password, &running).is_err());

            let mut bytes = fs::read(&path).unwrap();
            bytes[500] ^= 1;
            fs::write(&path, bytes).unwrap();
            assert!(verify(&path, 1, password, &running).is_err(), "{password:?}");
        }
    }

    #[test]
    fn a_stopped_copy_stops_reading() {
        let stopped = AtomicBool::new(true);
        let mut reader = Stoppable {
            reader: io::repeat(0),
            stopped: &stopped,
        };

        assert!(io::copy(&mut reader, &mut io::sink()).is_err());
    }
}
