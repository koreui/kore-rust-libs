//! Copias de seguridad de la base de datos (PostgreSQL) y de los archivos locales.
//!
//! Registra [`BackupServiceProvider`] y enciéndela con `BACKUP_ENABLED`. Todo lo demás son los
//! comandos `backup:run`, `backup:clean`, `backup:monitor` y `backup:list`.

mod alert;
mod archive;
mod commands;
mod config;
mod connection;
mod dump;
mod error;
mod private;
mod provider;
mod retention;
mod status;
mod store;

pub use alert::BackupAlert;
pub use config::BackupConfig;
pub use provider::BackupServiceProvider;
pub use status::{DiskStatus, status};
