use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use laravel::db::{self, Builder, Json};
use laravel::errors::Status;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::storage::Disk;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use laravel::{lang, storage, str, task, url};
use tokio_util::io::ReaderStream;

use crate::config::files;
use crate::contract::{
    CompressionStatus, FileContents, FileOwner, FileSlot, FileStore, LinkedFile, NewFile, StoredFile, SyncStatus,
};
use crate::media::{Media, directory_for};
use crate::pipeline::{FileStored, RemoveFile};
use crate::serve;
use crate::thumbnails::{Catalog, UnknownThumbnail};

/// Bytes, no caracteres: es el límite de los sistemas de archivos, con margen.
const MAX_NAME_BYTES: usize = 200;

/// Lleva el máximo, en KB. Responde con un 413.
#[derive(Debug, thiserror::Error, Status)]
#[error("{}", lang::get!("El archivo supera el máximo de :size KB.", size = .0))]
#[status(413)]
pub struct FileTooLarge(pub u64);

#[derive(Debug, thiserror::Error)]
enum StoreError {
    #[error("«{0}» no vale como carpeta de inquilino: usa letras, cifras y guiones")]
    Tenant(String),
    #[error("no se sabe si la fila del archivo se guardó")]
    Unconfirmed,
}

pub(crate) type TenantResolver = Arc<dyn Fn() -> Option<String> + Send + Sync>;

pub(crate) struct SlotFileStore {
    pub tenant: Option<TenantResolver>,
    pub catalog: Catalog,
}

impl SlotFileStore {
    /// Se pregunta en cada subida: el inquilino es el de la petición o el trabajo que la hace.
    fn tenant_id(&self) -> laravel::Result<Option<String>> {
        let Some(id) = self.tenant.as_ref().and_then(|tenant| tenant()) else {
            return Ok(None);
        };

        // Va en la ruta: con un separador saldría de su carpeta...
        if id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        {
            return Err(StoreError::Tenant(id).into());
        }

        Ok(Some(id))
    }

    fn linked(&self, media: Media) -> laravel::Result<LinkedFile> {
        let url = signed_url(&media, None, None)?;
        let thumbnails = self
            .catalog
            .of(&media.collection_name)
            .iter()
            .map(|thumbnail| Ok((thumbnail.name.clone(), signed_url(&media, Some(&thumbnail.name), None)?)))
            .collect::<laravel::Result<_>>()?;

        Ok(LinkedFile {
            file: media.into(),
            url,
            thumbnails,
        })
    }
}

#[async_trait]
impl FileStore for SlotFileStore {
    async fn store(
        &self,
        owner: &FileOwner,
        file: NewFile,
        slot: &FileSlot,
        uploaded_by: u64,
    ) -> laravel::Result<StoredFile> {
        let config = files();
        let size = match &file.contents {
            FileContents::Memory(contents) => contents.len() as u64,
            FileContents::Path(path) => tokio::fs::metadata(path).await?.len(),
        };

        if size > config.max_upload_kb.saturating_mul(1024) {
            return Err(FileTooLarge(config.max_upload_kb).into());
        }

        let target_disk = if slot.public { config.public_disk } else { config.disk };
        let (disk, sync_status) = if config.sync {
            (config.staging_disk, SyncStatus::Local)
        } else {
            (target_disk.clone(), SyncStatus::Synced)
        };

        let uuid = str::uuid7();
        let file_name = safe_name(&file.name);
        let tenant_id = self.tenant_id()?;
        let directory = directory_for(tenant_id.as_deref(), owner.kind, owner.id, &slot.collection, uuid);
        let path = format!("{directory}/{file_name}");
        let thumbnails = if self.catalog.expects(&slot.collection, file.mime_type.as_deref()) {
            None
        } else {
            Some(Json(Vec::<String>::new()))
        };
        let compression_status = if config.compression {
            CompressionStatus::Pending
        } else {
            CompressionStatus::Skipped
        };

        // El fichero va antes que la fila: si la escritura falla, el hueco conserva su vigente...
        match file.contents {
            FileContents::Memory(contents) => storage::disk(&disk)?.put(&path, contents).await?,
            FileContents::Path(source) => write_file(&storage::disk(&disk)?, &path, &source).await?,
        }

        let fingerprint = slot.fingerprint();
        let lock = format!("media:{}:{}:{fingerprint}", owner.kind, owner.id);
        let lock = lock.as_str();

        let saved = db::transaction(async |tx| {
            // En la primera subida no hay fila que bloquear, así que se bloquea el hueco...
            db::query!(tx, "SELECT pg_advisory_xact_lock(hashtextextended({lock}::text, 0))")
                .statement()
                .await?;

            // Los números no se reciclan: cuentan también las versiones archivadas...
            let version = versions(owner, slot).max(Media::version).await?.unwrap_or(0) + 1;

            archive(versions(owner, slot)).await?;

            create!(Media {
                tenant_id,
                model_type: owner.kind,
                model_id: owner.id,
                uuid,
                collection_name: &slot.collection,
                slot_fingerprint: fingerprint,
                slot_key: Json(slot.key.clone()),
                version,
                is_current: true,
                file_name,
                mime_type: file.mime_type,
                disk: &disk,
                size,
                uploaded_by: Some(uploaded_by),
                compression_status,
                sync_status,
                sync_target_disk: target_disk,
                thumbnails,
            })
            .await
        })
        .await;

        let media = match saved {
            Ok(media) => media,
            Err(error) => recover(error, lock, uuid, &disk, &directory).await?,
        };

        let stored = FileStored {
            file_id: media.id,
            mime_type: media.mime_type.clone(),
        };

        // El archivo ya está guardado: un error aquí haría que se subiera otra vez...
        if let Err(error) = stored.dispatch().await {
            laravel::report(error);
        }

        Ok(media.into())
    }

    async fn current(&self, owner: &FileOwner, slot: &FileSlot) -> laravel::Result<Option<StoredFile>> {
        let media = versions(owner, slot).filter(Media::is_current.eq(true)).first().await?;

        Ok(media.map(Into::into))
    }

    async fn current_for(
        &self,
        owner_kind: &'static str,
        owner_ids: &[u64],
        slot: &FileSlot,
    ) -> laravel::Result<BTreeMap<u64, LinkedFile>> {
        Media::query()
            .filter(Media::model_type.eq(owner_kind))
            .filter(Media::model_id.is_in(owner_ids.iter().copied()))
            .filter(Media::slot_fingerprint.eq(slot.fingerprint()))
            .filter(Media::is_current.eq(true))
            .get()
            .await?
            .into_iter()
            .map(|media| Ok((media.model_id, self.linked(media)?)))
            .collect()
    }

    async fn history(&self, owner: &FileOwner, slot: &FileSlot) -> laravel::Result<Vec<StoredFile>> {
        let media = versions(owner, slot).order_by(Media::version.desc()).get().await?;

        Ok(media.into_iter().map(Into::into).collect())
    }

    async fn archive(&self, file_id: u64) -> laravel::Result<()> {
        // Sólo la vigente: archivar dos veces no mueve la fecha en que dejó de valer...
        archive(Media::query().filter(Media::id.eq(file_id))).await
    }

    async fn url(&self, file_id: u64, minutes: Option<u32>) -> laravel::Result<String> {
        signed_url(&Media::find_or_fail(file_id).await?, None, minutes)
    }

    async fn thumbnail_url(&self, file_id: u64, name: &str, minutes: Option<u32>) -> laravel::Result<String> {
        let media = Media::find_or_fail(file_id).await?;

        if !self
            .catalog
            .of(&media.collection_name)
            .iter()
            .any(|thumbnail| thumbnail.name == name)
        {
            return Err(UnknownThumbnail {
                collection: media.collection_name,
                name: name.to_owned(),
            }
            .into());
        }

        signed_url(&media, Some(name), minutes)
    }

    async fn delete(&self, file_id: u64) -> laravel::Result<()> {
        delete(Media::query().filter(Media::id.eq(file_id))).await.map(drop)
    }

    async fn delete_for(&self, owner: &FileOwner) -> laravel::Result<u64> {
        delete(
            Media::query()
                .filter(Media::model_type.eq(owner.kind))
                .filter(Media::model_id.eq(owner.id)),
        )
        .await
    }
}

/// Las filas primero, y los ficheros cuando se confirme: uno sin fila sobra, una fila sin fichero
/// es un error para quien la abre.
pub(crate) async fn delete(query: Builder<Media>) -> laravel::Result<u64> {
    db::transaction(async |_| {
        // Espera a quien esté cambiando el fichero, y lee en qué disco lo dejó...
        let files = query.order_by(Media::id).lock_for_update().get().await?;
        let count = files.len() as u64;

        for media in files {
            remove_later(media.disk.clone(), media.directory()).await?;
            media.delete().await?;
        }

        Ok(count)
    })
    .await
}

/// Encola el borrado de una carpeta para cuando se confirme la transacción en curso; si se deshace,
/// no se borra nada.
pub(crate) async fn remove_later(disk: String, directory: String) -> laravel::Result<()> {
    db::after_commit(async move || {
        let job = RemoveFile {
            disk: disk.clone(),
            directory: directory.clone(),
        };

        // La fila ya no está: devolver el error no la recuperaría, y dejaría sin borrar el resto...
        if let Err(error) = job.dispatch().await {
            tracing::error!(disk, directory, "no se pudo encolar el borrado de un archivo");
            laravel::report(error);

            if let Err(error) = remove_directory(&disk, &directory).await {
                laravel::report(error);
            }
        }

        Ok(())
    })
    .await
}

/// La carpeta es sólo de un archivo: dentro están el original y sus miniaturas.
pub(crate) async fn remove_directory(disk: &str, directory: &str) -> laravel::Result<()> {
    storage::disk(disk)?.delete_directory(directory).await
}

pub(crate) async fn write_file(disk: &Disk, path: &str, source: &Path) -> laravel::Result<()> {
    let source = tokio::fs::File::open(source).await?;

    disk.write_stream(path, ReaderStream::with_capacity(source, 64 * 1024))
        .await
}

/// Que la transacción falle no dice que la fila no esté: el servidor pudo confirmarla y perderse
/// la respuesta, o fallar algo de después. Sólo se borra el fichero si se sabe que no hay fila.
async fn recover(error: laravel::Error, lock: &str, uuid: Uuid, disk: &str, directory: &str) -> laravel::Result<Media> {
    match find_saved(lock, uuid).await {
        Ok(Some(media)) => {
            laravel::report(error);

            Ok(media)
        }
        Ok(None) => {
            if let Err(error) = remove_directory(disk, directory).await {
                laravel::report(error);
            }

            Err(error)
        }
        Err(unknown) => {
            tracing::warn!(disk, directory, %unknown, "no se sabe si el archivo se guardó: se deja para files:orphans");

            Err(error)
        }
    }
}

/// Con el bloqueo del hueco, porque la transacción perdida lo conserva mientras siga viva.
async fn find_saved(lock: &str, uuid: Uuid) -> laravel::Result<Option<Media>> {
    for _ in 0..10 {
        let found = db::transaction(async |tx| {
            let free = db::query!(
                tx,
                "SELECT pg_try_advisory_xact_lock(hashtextextended({lock}::text, 0))"
            )
            .scalar::<bool>()
            .await?;

            if free != Some(true) {
                return Ok(None);
            }

            Ok(Some(Media::query().filter(Media::uuid.eq(uuid)).first().await?))
        })
        .await?;

        if let Some(media) = found {
            return Ok(media);
        }

        task::sleep(500.milliseconds()).await;
    }

    Err(StoreError::Unconfirmed.into())
}

async fn archive(query: Builder<Media>) -> laravel::Result<()> {
    let current = query.filter(Media::is_current.eq(true));

    update!(current {
        is_current: false,
        replaced_at: laravel::now()
    })
    .await?;

    Ok(())
}

fn versions(owner: &FileOwner, slot: &FileSlot) -> Builder<Media> {
    Media::query()
        .filter(Media::model_type.eq(owner.kind))
        .filter(Media::model_id.eq(owner.id))
        .filter(Media::slot_fingerprint.eq(slot.fingerprint()))
}

/// `v` va dentro de lo firmado: si el fichero cambia en su sitio (al comprimirlo), cambia la URL
/// y el navegador no enseña la copia vieja.
fn signed_url(media: &Media, thumbnail: Option<&str>, minutes: Option<u32>) -> laravel::Result<String> {
    let expires = expiration(
        laravel::now().timestamp(),
        minutes.unwrap_or_else(|| files().url_ttl_minutes),
    )?;
    let id = media.id.to_string();
    let version = media.updated_at.as_millisecond().to_string();

    match thumbnail.filter(|name| media.has_thumbnail(name)) {
        Some(name) => url::temporary_signed_route(
            serve::thumbnail,
            expires,
            [("file", id), ("thumbnail", name.to_owned()), ("v", version)],
        ),
        None => url::temporary_signed_route(serve::show, expires, [("file", id), ("v", version)]),
    }
}

/// La caducidad, redondeada hacia arriba a múltiplos de medio plazo: durante ese rato la URL es la
/// misma y el navegador reutiliza lo que ya tiene.
fn expiration(now: Timestamp, minutes: u32) -> laravel::Result<Timestamp> {
    let ttl = i64::from(minutes.max(1)) * 60;
    let step = ttl / 2;
    let earliest = now.as_second() + ttl;

    // `earliest` ha perdido la fracción de segundo, así que siempre se sube un tramo...
    Ok(Timestamp::from_second((earliest / step + 1) * step)?)
}

fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|character| !character.is_control() && !is_invisible(*character))
        .map(|character| {
            if character.is_whitespace() || "#/\\".contains(character) {
                '-'
            } else {
                character
            }
        })
        .collect();
    let name = name.trim_matches('.');

    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.len() <= 20 => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };

    let mut end = stem.len().min(MAX_NAME_BYTES);

    while !stem.is_char_boundary(end) {
        end -= 1;
    }

    match &stem[..end] {
        "" => "archivo".to_owned(),
        stem => format!("{stem}{extension}"),
    }
}

/// Los caracteres de formato (categoría Cf), los de dirección, que hacen que `gpj.exe` se lea
/// `exe.jpg`, y los que no se dibujan.
const fn is_invisible(character: char) -> bool {
    matches!(
        character,
        '\u{AD}'
            | '\u{34F}'
            | '\u{600}'..='\u{605}'
            | '\u{61C}'
            | '\u{6DD}'
            | '\u{70F}'
            | '\u{890}'..='\u{891}'
            | '\u{8E2}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_url_never_lasts_less_than_asked_nor_half_as_long_again() {
        for minutes in [1, 5, 30, 1_440] {
            let ttl = i64::from(minutes) * 60;

            for second in 0..(ttl * 2).min(5_000) {
                let now = Timestamp::from_second(1_800_000_000 + second).expect("una fecha");
                let lasts = expiration(now, minutes).expect("una caducidad").as_second() - now.as_second();

                assert!(lasts > ttl && lasts <= ttl + ttl / 2, "{minutes} min: {lasts} s");
            }
        }
    }
}
