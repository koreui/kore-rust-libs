use laravel::time::Timestamp;

use crate::config::BackupConfig;
use crate::store;

/// Cómo están las copias de un disco.
#[derive(Debug)]
pub struct DiskStatus {
    pub disk: String,
    /// Cuándo se hizo la última copia completa. Las parciales no cuentan. `Err` si el disco no responde.
    pub newest_full: laravel::Result<Option<Timestamp>>,
}

/// La última copia completa de cada disco de `BACKUP_DISKS`. Compárala con
/// [`BackupConfig::oldest_allowed`]. Lista el contenido de cada disco, pero no lo lee.
pub async fn status() -> Vec<DiskStatus> {
    let mut disks = Vec::new();

    for disk in BackupConfig::current().disks() {
        disks.push(DiskStatus {
            disk: disk.to_owned(),
            newest_full: store::newest_full(disk).await,
        });
    }

    disks
}
