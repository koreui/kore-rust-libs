use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use laravel::console::{Console, clap};
use laravel::{lang, storage, task};

use crate::archive::{self, Entry};
use crate::config::BackupConfig;
use crate::error::BackupError;
use crate::store::{Kind, StoredBackup};
use crate::{alert, dump, private, retention, store};

/// Lo que puede durar una copia: después, su bloqueo caduca y sus restos se borran.
pub const ABANDONED_AFTER_HOURS: i64 = 12;

const WORKSPACE: &str = "storage/app/backup-temp";
const DUMP_NAME: &str = "db-dumps/database.sql";
/// El código de salida de un proceso al que se le pidió parar.
const INTERRUPTED: u8 = 130;

/// Lo que pasó en cada disco, cuando unos pueden fallar y otros no.
struct Outcome<T> {
    done: Vec<(String, T)>,
    failed: Vec<(String, laravel::Error)>,
}

impl<T> Outcome<T> {
    const fn new() -> Self {
        Self {
            done: Vec::new(),
            failed: Vec::new(),
        }
    }

    fn add(&mut self, disk: &str, result: laravel::Result<T>) {
        match result {
            Ok(value) => self.done.push((disk.to_owned(), value)),
            Err(error) => self.failed.push((disk.to_owned(), error)),
        }
    }

    fn failures(&self) -> Vec<String> {
        self.failed
            .iter()
            .map(|(disk, error)| lang::get!(":disk: falló: :error", disk = disk, error = error))
            .collect()
    }

    /// El error del comando si falló algún disco.
    fn into_result(self) -> laravel::Result<()> {
        if self.failed.is_empty() {
            return Ok(());
        }

        Err(laravel::Error::msg(self.failures().join("; ")))
    }
}

/// Copia la base de datos y los archivos locales a los discos de destino.
#[derive(clap::Parser)]
#[command(name = "backup:run")]
pub struct RunBackup {
    /// Sólo la base. No cuenta como copia completa.
    #[arg(long, conflicts_with = "only_files")]
    only_db: bool,
    /// Sólo los archivos. No cuenta como copia completa.
    #[arg(long)]
    only_files: bool,
    /// Copia sólo a este disco.
    #[arg(long)]
    only_to_disk: Option<String>,
    #[arg(long)]
    disable_notifications: bool,
}

#[laravel::console::command]
impl RunBackup {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        // Al soltar la copia a medias se paran el volcado y el zip y se borra la carpeta temporal.
        let shutdown = console.trap_shutdown()?;
        let result = task::select! {
            result = self.back_up() => result,
            () = shutdown.wait() => {
                let error = BackupError::Interrupted.to_string();
                console.error(&error);

                if !self.disable_notifications {
                    alert::send_before_exit(lang::get!("Falló la copia de seguridad"), vec![error]).await;
                }

                return Ok(INTERRUPTED);
            }
        };

        if !self.disable_notifications {
            let (title, lines) = match &result {
                Ok(copies) => {
                    let title = if copies.failed.is_empty() {
                        lang::get!("Copia de seguridad hecha")
                    } else if copies.done.is_empty() {
                        lang::get!("Falló la copia de seguridad")
                    } else {
                        lang::get!("La copia de seguridad no llegó a todos los discos")
                    };
                    let stored = copies
                        .done
                        .iter()
                        .map(|(disk, path)| lang::get!(":disk: copia guardada en :path", disk = disk, path = path));

                    (title, copies.failures().into_iter().chain(stored).collect())
                }
                Err(error) => (lang::get!("Falló la copia de seguridad"), vec![error.to_string()]),
            };
            let failed = result.as_ref().map_or(true, |copies| !copies.failed.is_empty());

            alert::send(title, lines, failed).await?;
        }

        let copies = result?;

        for (disk, path) in &copies.done {
            console.success(format!("Copia guardada en {disk}:{path}."));
        }

        copies.into_result()?;

        Ok(0)
    }
}

impl RunBackup {
    const fn kind(&self) -> Kind {
        match (self.only_db, self.only_files) {
            (true, _) => Kind::Database,
            (_, true) => Kind::Files,
            _ => Kind::Full,
        }
    }

    async fn back_up(&self) -> laravel::Result<Outcome<String>> {
        let config = BackupConfig::current();
        let base_path = laravel::config().app.base_path.clone();
        let kind = self.kind();
        let disks: Vec<&str> = match &self.only_to_disk {
            Some(disk) => vec![disk],
            None => config.disks().collect(),
        };

        if disks.is_empty() {
            return Err(BackupError::NoDisks.into());
        }

        let mut entries = match kind {
            Kind::Database => Vec::new(),
            Kind::Full | Kind::Files => archive::sources(&base_path, config.sources())?,
        };

        // En storage y no en el temporal del sistema: contiene la base sin cifrar...
        let parent = base_path.join(WORKSPACE);
        remove_leftovers(&parent).await?;
        let workspace = private::temporary_directory(&parent)?;
        let made_at = laravel::now().timestamp();

        if kind != Kind::Files {
            let path = workspace.path().join("database.sql");
            dump::write(&config.pg_dump_binary, config.dump_timeout_minutes, &path).await?;
            entries.push(Entry {
                source: path,
                name: DUMP_NAME.into(),
            });
        }

        let path = workspace.path().join("backup.zip");
        let password = config.password().map(str::to_owned);
        archive::write(path.clone(), entries, parent, password).await?;

        let mut copies = Outcome::new();

        for disk in disks {
            copies.add(disk, store::upload(disk, &path, made_at, kind).await);
        }

        Ok(copies)
    }
}

/// Un proceso que murió a medias deja aquí la base sin cifrar. Lo reciente puede ser de otra copia
/// en marcha.
async fn remove_leftovers(workspace: &Path) -> laravel::Result<()> {
    let mut entries = match tokio::fs::read_dir(workspace).await {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let abandoned_after = Duration::from_hours(ABANDONED_AFTER_HOURS.unsigned_abs());

    while let Some(entry) = entries.next_entry().await? {
        // Otra copia en marcha pudo borrarlo entretanto.
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        let age = metadata.modified()?.elapsed().unwrap_or_default();

        if metadata.is_dir() && age > abandoned_after {
            match tokio::fs::remove_dir_all(entry.path()).await {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
    }

    Ok(())
}

/// Borra las copias que sobran según la retención y el tamaño máximo.
#[derive(clap::Parser)]
#[command(name = "backup:clean")]
pub struct CleanBackups {
    #[arg(long)]
    disable_notifications: bool,
}

struct Cleaned {
    count: usize,
    /// Lo que siguen ocupando, en megabytes, si pasa del máximo.
    oversize: Option<u64>,
}

#[laravel::console::command]
impl CleanBackups {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let config = BackupConfig::current();
        let mut disks = Outcome::new();

        for disk in config.disks() {
            disks.add(disk, clean(&config, disk).await);
        }

        let count: usize = disks.done.iter().map(|(_, cleaned)| cleaned.count).sum();
        let oversize: Vec<String> = disks
            .done
            .iter()
            .filter_map(|(disk, cleaned)| Some(format!("{disk}: {}", too_big(&config, cleaned.oversize?))))
            .collect();
        let failed = !disks.failed.is_empty();

        for problem in &oversize {
            console.warn(problem);
        }

        if !self.disable_notifications {
            let title = if failed {
                lang::get!("Falló la limpieza de copias")
            } else if oversize.is_empty() {
                lang::get!("Limpieza de copias hecha")
            } else {
                lang::get!("Las copias de seguridad necesitan atención")
            };
            let mut lines = disks.failures();
            lines.extend(oversize);
            lines.push(lang::get!("Copias borradas: :count.", count = count));

            alert::send(title, lines, failed).await?;
        }

        console.success(format!("{count} copia(s) borrada(s)."));

        disks.into_result()
    }
}

async fn clean(config: &BackupConfig, disk: &str) -> laravel::Result<Cleaned> {
    let backups = store::list(disk).await?;
    let expired = retention::expired(&backups, laravel::now().timestamp(), config)?;

    for backup in &expired {
        storage::disk(disk)?.delete(&backup.path).await?;
    }

    Ok(Cleaned {
        count: expired.len(),
        oversize: retention::oversize(backups.iter().filter(|backup| !expired.contains(backup)), config),
    })
}

fn too_big(config: &BackupConfig, megabytes: u64) -> String {
    lang::get!(
        "las copias ocupan :size MB y el máximo es :max.",
        size = megabytes,
        max = config.max_megabytes,
    )
}

/// Comprueba que cada disco tiene una copia completa reciente y que no ocupan demasiado.
#[derive(clap::Parser)]
#[command(name = "backup:monitor")]
pub struct MonitorBackups {
    #[arg(long)]
    disable_notifications: bool,
}

#[laravel::console::command]
impl MonitorBackups {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let config = BackupConfig::current();
        let mut problems = Vec::new();

        for disk in config.disks() {
            let problem = match store::list(disk).await {
                Ok(backups) => problem(&config, &backups),
                Err(error) => Some(error.to_string()),
            };

            match problem {
                Some(problem) => {
                    console.error(format!("{disk}: {problem}"));
                    problems.push(format!("{disk}: {problem}"));
                }
                None => console.success(format!("{disk}: correcto.")),
            }
        }

        let failed = !problems.is_empty();

        if !self.disable_notifications {
            let (title, lines) = if failed {
                (lang::get!("Las copias de seguridad necesitan atención"), problems)
            } else {
                let disks = config.disks().map(str::to_owned).collect();
                (lang::get!("Las copias de seguridad están al día"), disks)
            };

            alert::send(title, lines, failed).await?;
        }

        Ok(u8::from(failed))
    }
}

fn problem(config: &BackupConfig, backups: &[StoredBackup]) -> Option<String> {
    let Some(newest) = backups.iter().find(|backup| backup.kind == Kind::Full) else {
        return Some(lang::get!("no hay ninguna copia completa."));
    };

    if newest.made_at < config.oldest_allowed(laravel::now().timestamp()) {
        return Some(lang::get!(
            "la última copia completa es del :date.",
            date = newest.made_at.strftime("%Y-%m-%d %H:%M UTC"),
        ));
    }

    retention::oversize(backups.iter(), config).map(|megabytes| too_big(config, megabytes))
}

/// Lista las copias de cada disco.
#[derive(clap::Parser)]
#[command(name = "backup:list")]
pub struct ListBackups {}

#[laravel::console::command]
impl ListBackups {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let mut disks = Outcome::new();
        let mut rows = Vec::new();

        for disk in BackupConfig::current().disks() {
            disks.add(disk, store::list(disk).await);
        }

        for (disk, backups) in &disks.done {
            for backup in backups {
                rows.push([
                    disk.clone(),
                    backup.path.clone(),
                    backup.kind.label().to_owned(),
                    backup.made_at.to_string(),
                    format!("{:.1} MB", backup.size as f64 / (1024.0 * 1024.0)),
                ]);
            }
        }

        console.table(["Disco", "Copia", "Tipo", "Fecha", "Tamaño"], rows);

        disks.into_result()
    }
}
