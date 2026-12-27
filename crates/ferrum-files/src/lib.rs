//! Archivos por hueco: subir otro al mismo hueco archiva el anterior como versión.
//!
//! Se registra [`FilesServiceProvider`] y se usa el contrato [`FileStore`] con
//! `Inject<dyn FileStore>`.

// Con la feature `s3` del framework, los futuros de los comandos superan el límite por defecto.
#![recursion_limit = "256"]

mod commands;
mod compression;
mod config;
mod contract;
mod images;
mod media;
mod missing;
mod orphans;
mod pipeline;
mod provider;
mod serve;
mod store;
mod sync;
mod thumbnails;

pub use config::FilesConfig;
pub use contract::{CompressionStatus, FileOwner, FileSlot, FileStore, LinkedFile, NewFile, StoredFile, SyncStatus};
pub use media::Media;
pub use pipeline::FileStored;
pub use provider::FilesServiceProvider;
pub use store::FileTooLarge;
pub use thumbnails::Thumbnail;
