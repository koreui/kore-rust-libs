use std::collections::BTreeMap;

use laravel::db::Json;
use laravel::model::model;
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::time::Timestamp;

use crate::contract::{CompressionStatus, StoredFile, SyncStatus};

/// Una versión de un archivo. No tiene policy propia: decide la de su dueño.
///
/// Es pública para consultarla; se escribe sólo a través de [`FileStore`](crate::FileStore).
#[model(table = "media")]
pub struct Media {
    pub id: u64,
    /// En qué inquilino se subió: decide su carpeta. No filtra, los archivos son centrales.
    pub tenant_id: Option<String>,
    pub model_type: String,
    pub model_id: u64,
    pub uuid: Uuid,
    pub collection_name: String,
    pub slot_fingerprint: String,
    pub slot_key: Json<BTreeMap<String, String>>,
    pub version: u32,
    pub is_current: bool,
    pub file_name: String,
    pub mime_type: Option<String>,
    pub disk: String,
    pub size: u64,
    pub uploaded_by: Option<u64>,
    pub compression_status: CompressionStatus,
    pub sync_status: SyncStatus,
    pub sync_target_disk: String,
    /// Las miniaturas que ya existen. `None` mientras están pendientes de generar.
    pub thumbnails: Option<Json<Vec<String>>>,
    /// Cuándo se vio que su fichero ya no existe. Mientras esté puesto no se le encola nada.
    pub missing_at: Option<Timestamp>,
    pub replaced_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Media {
    pub fn path(&self) -> String {
        format!("{}/{}", self.directory(), self.file_name)
    }

    /// `{dueño}/{id}/{colección}/{uuid}`, dentro de `tenants/{inquilino}/` si lo hay: el disco se
    /// puede leer sin la base, y dos versiones nunca se pisan.
    pub(crate) fn directory(&self) -> String {
        directory_for(
            self.tenant_id.as_deref(),
            &self.model_type,
            self.model_id,
            &self.collection_name,
            self.uuid,
        )
    }

    pub(crate) fn thumbnail_path(&self, name: &str) -> String {
        let extension = if self.mime_type.as_deref() == Some("image/png") {
            "png"
        } else {
            "jpg"
        };

        format!("{}/thumbnails/{name}.{extension}", self.directory())
    }

    pub(crate) fn has_thumbnail(&self, name: &str) -> bool {
        self.thumbnail_names().iter().any(|existing| existing == name)
    }

    pub(crate) fn thumbnail_names(&self) -> &[String] {
        self.thumbnails.as_ref().map_or(&[], |names| names.as_slice())
    }

    /// Bloquea la fila hasta el final de la transacción. `None` si ya se borró.
    pub(crate) async fn locked(id: u64) -> laravel::Result<Option<Self>> {
        Self::query().filter(Self::id.eq(id)).lock_for_update().first().await
    }

    /// Si los ficheros siguen siendo los que se leyeron. Archivarla no los cambia.
    pub(crate) fn same_contents(&self, read: &Self) -> bool {
        self.disk == read.disk
            && self.size == read.size
            && self.compression_status == read.compression_status
            && self.thumbnails == read.thumbnails
    }
}

pub(crate) fn directory_for(
    tenant_id: Option<&str>,
    owner: &str,
    owner_id: u64,
    collection: &str,
    uuid: Uuid,
) -> String {
    let collection = match collection.ascii().slug() {
        slug if slug.is_empty() => "default".to_owned(),
        slug => slug,
    };
    let path = format!("{owner}/{owner_id}/{collection}/{uuid}");

    match tenant_id {
        Some(id) => format!("tenants/{id}/{path}"),
        None => path,
    }
}

impl From<Media> for StoredFile {
    fn from(media: Media) -> Self {
        Self {
            id: media.id,
            uuid: media.uuid.to_string(),
            name: media.file_name,
            mime_type: media.mime_type,
            size: media.size,
            version: media.version,
            is_current: media.is_current,
            uploaded_by: media.uploaded_by,
            compression: media.compression_status,
            sync: media.sync_status,
            created_at: media.created_at,
            replaced_at: media.replaced_at,
        }
    }
}
