#![allow(dead_code)]

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use ferrum_backup::BackupServiceProvider;
use laravel::config::filesystems::LocalDisk;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use tempfile::TempDir;
use zip::ZipArchive;

pub const SECRET: &str = "un-secreto-de-pruebas";

/// La raíz de una aplicación, distinta en cada test.
pub struct Base(TempDir);

impl Base {
    pub fn new() -> Self {
        let base = Self(tempfile::tempdir().unwrap());

        for directory in ["storage/app/public", "storage/app/private"] {
            fs::create_dir_all(base.path(directory)).unwrap();
        }

        base
    }

    pub fn path(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    pub fn write(&self, path: &str, contents: &str) -> PathBuf {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();

        path
    }

    /// Un `pg_dump` de mentira. Devuelve su ruta.
    pub fn pg_dump(&self, script: &str) -> String {
        let path = self.write("pg_dump", &format!("#!/bin/sh\n{script}\n"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();

        path.to_str().unwrap().to_owned()
    }

    /// Encendida, con la carpeta `copias` y un segundo disco local, `remoto`, dentro de lo que se copia.
    pub fn configure(&self) -> ApplicationBuilder {
        Application::configure()
            .for_testing(self.0.path())
            .with_envs([
                ("BACKUP_ENABLED", "true"),
                ("BACKUP_NAME", "copias"),
                ("APP_LOCALE", "es"),
                ("APP_FALLBACK_LOCALE", "es"),
            ])
            .with_providers(|providers| {
                providers.add(BackupServiceProvider);
            })
            .with_config(|config, _| {
                config
                    .filesystems
                    .add_disk("remoto", LocalDisk::new("storage/app/private/remoto"));
            })
    }

    /// Los zip que hay en una carpeta, por orden.
    pub fn copies(&self, directory: &str) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.path(directory)) else {
            return Vec::new();
        };
        let mut copies: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
        copies.sort();

        copies
    }

    pub fn only_copy(&self, directory: &str) -> ZipArchive<File> {
        let copies = self.copies(directory);
        assert_eq!(copies.len(), 1, "{copies:?}");

        open(&copies[0])
    }

    pub fn store(&self, directory: &str, hours_ago: i64, suffix: &str) -> PathBuf {
        let made_at = laravel::time::Timestamp::now() - hours_ago.hours();

        self.write(
            &format!("{directory}/{}{suffix}.zip", made_at.strftime("%Y-%m-%d-%H-%M-%S")),
            "zip",
        )
    }
}

pub fn open(path: &Path) -> ZipArchive<File> {
    ZipArchive::new(File::open(path).unwrap()).unwrap()
}
