use std::collections::BTreeMap;
use std::path::PathBuf;

use async_trait::async_trait;
use laravel::http::UploadedFile;
use laravel::prelude::*;
use laravel::storage::Bytes;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// El hueco que ocupa un archivo: subir otro al mismo hueco archiva el anterior como versión.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileSlot {
    pub collection: String,
    pub key: BTreeMap<String, String>,
    pub public: bool,
}

impl FileSlot {
    pub fn new(collection: impl Into<String>) -> Self {
        Self {
            collection: collection.into(),
            key: BTreeMap::new(),
            public: false,
        }
    }

    #[must_use]
    pub fn key(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.key.insert(name.into(), value.into());
        self
    }

    #[must_use]
    pub const fn public(mut self) -> Self {
        self.public = true;
        self
    }

    /// Identifica el hueco dentro de su dueño. Las claves van ordenadas, así que su orden no
    /// abre un hueco nuevo.
    pub fn fingerprint(&self) -> String {
        let visibility = if self.public { "public" } else { "private" };

        format!("{}:{visibility}:{}", self.collection, serde_json::json!(self.key))
    }
}

/// A quién pertenece un archivo, p. ej. `FileOwner::new("user", 7)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileOwner {
    pub kind: &'static str,
    pub id: u64,
}

impl FileOwner {
    pub const fn new(kind: &'static str, id: u64) -> Self {
        Self { kind, id }
    }
}

/// El archivo ya validado que se va a guardar.
///
/// `mime_type` debe ser el tipo detectado en el contenido, no el que declara el navegador.
#[derive(Clone, Debug)]
pub struct NewFile {
    pub(crate) name: String,
    pub(crate) mime_type: Option<String>,
    pub(crate) contents: FileContents,
}

#[derive(Clone, Debug)]
pub(crate) enum FileContents {
    Memory(Bytes),
    Path(PathBuf),
}

impl NewFile {
    pub fn from_bytes(name: impl Into<String>, mime_type: Option<&str>, contents: impl Into<Bytes>) -> Self {
        Self {
            name: name.into(),
            mime_type: mime_type.map(str::to_owned),
            contents: FileContents::Memory(contents.into()),
        }
    }

    /// Se lee por partes al guardarlo, sin cargarlo en memoria. El fichero de origen no se borra.
    pub fn from_path(name: impl Into<String>, mime_type: Option<&str>, path: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            mime_type: mime_type.map(str::to_owned),
            contents: FileContents::Path(path.into()),
        }
    }

    /// Desde el temporal de la subida, que sólo existe mientras dura la petición.
    pub fn from_upload(file: &UploadedFile) -> Self {
        Self::from_path(file.client_name(), file.content_type(), file.path())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum CompressionStatus {
    Pending,
    Done,
    Failed,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    Local,
    Synced,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredFile {
    pub id: u64,
    pub uuid: String,
    pub name: String,
    pub mime_type: Option<String>,
    pub size: u64,
    pub version: u32,
    pub is_current: bool,
    pub uploaded_by: Option<u64>,
    pub compression: CompressionStatus,
    pub sync: SyncStatus,
    pub created_at: Timestamp,
    pub replaced_at: Option<Timestamp>,
}

impl StoredFile {
    /// Mira el tipo real, no la extensión.
    pub fn is_image(&self) -> bool {
        self.mime_type.as_deref().is_some_and(|mime| mime.starts_with("image/"))
    }
}

/// Un archivo con su URL firmada.
#[derive(Clone, Debug, Serialize)]
pub struct LinkedFile {
    #[serde(flatten)]
    pub file: StoredFile,
    pub url: String,
    /// Cada miniatura declarada para su colección, por nombre. Mientras no exista, o si el archivo
    /// no puede tenerla, es la URL del original.
    pub thumbnails: BTreeMap<String, String>,
}

/// Lo que la aplicación pide con `Inject<dyn FileStore>`. Apagada la librería, no está registrado.
#[async_trait]
pub trait FileStore: Send + Sync {
    /// Si devuelve `Ok`, el archivo está guardado aunque la cola falle: lo pendiente lo recoge
    /// `files:retry`. Un archivo demasiado grande es un [`FileTooLarge`](crate::FileTooLarge).
    async fn store(
        &self,
        owner: &FileOwner,
        file: NewFile,
        slot: &FileSlot,
        uploaded_by: u64,
    ) -> laravel::Result<StoredFile>;
    async fn current(&self, owner: &FileOwner, slot: &FileSlot) -> laravel::Result<Option<StoredFile>>;
    /// El vigente de cada dueño, por id y ya con su URL, en una sola consulta: para listados.
    async fn current_for(
        &self,
        owner_kind: &'static str,
        owner_ids: &[u64],
        slot: &FileSlot,
    ) -> laravel::Result<BTreeMap<u64, LinkedFile>>;
    async fn history(&self, owner: &FileOwner, slot: &FileSlot) -> laravel::Result<Vec<StoredFile>>;
    async fn archive(&self, file_id: u64) -> laravel::Result<()>;
    /// URL firmada; sin `minutes`, dura lo que diga la configuración. Vale hasta la mitad más de lo
    /// pedido, nunca menos: así se repite durante un rato y el navegador puede guardarla.
    async fn url(&self, file_id: u64, minutes: Option<u32>) -> laravel::Result<String>;
    /// Como [`url`](Self::url), para una miniatura declarada en el proveedor. Mientras no exista,
    /// es la URL del original.
    async fn thumbnail_url(&self, file_id: u64, name: &str, minutes: Option<u32>) -> laravel::Result<String>;
    /// Borra la fila; el fichero lo borra un trabajo con reintentos cuando se confirma la transacción.
    async fn delete(&self, file_id: u64) -> laravel::Result<()>;
    /// Borra todos los archivos de un dueño, o ninguno. Llamado dentro de la transacción que borra
    /// al dueño, se deshace con ella. Devuelve cuántos eran.
    async fn delete_for(&self, owner: &FileOwner) -> laravel::Result<u64>;
}
