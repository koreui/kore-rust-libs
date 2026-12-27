use laravel::http::middleware::Throttle;
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::storage;
use laravel::time::Timestamp;

use crate::config::files;
use crate::media::Media;

/// Formatos que ejecutan scripts si el navegador los abre en este origen.
const ACTIVE_TYPES: [&str; 5] = [
    "text/html",
    "application/xhtml+xml",
    "image/svg+xml",
    "text/xml",
    "application/xml",
];

/// Lo máximo que dura una URL firmada de S3.
const MAX_REMOTE_SECONDS: i64 = 7 * 24 * 60 * 60;

#[laravel::query]
pub(crate) struct Signed {
    /// La puso la firma, así que es de fiar.
    expires: Option<i64>,
}

/// No pide sesión: la firma es la autorización, y quien emitió la URL ya comprobó el permiso.
pub(crate) async fn show(Params(id): Params<u64>, Query(signed): Query<Signed>) -> laravel::Result<Response> {
    let media = Media::find_or_fail(id).await?;
    let path = media.path();

    respond(&media, &path, &signed).await
}

pub(crate) async fn thumbnail(
    Params((id, name)): Params<(u64, String)>,
    Query(signed): Query<Signed>,
) -> laravel::Result<Response> {
    let media = Media::find_or_fail(id).await?;
    let mut path = media.path();

    if media.has_thumbnail(&name) {
        let thumbnail = media.thumbnail_path(&name);

        if storage::disk(&media.disk)?.exists(&thumbnail).await? {
            path = thumbnail;
        }
    }

    respond(&media, &path, &signed).await
}

async fn respond(media: &Media, path: &str, signed: &Signed) -> laravel::Result<Response> {
    let mime_type = media.mime_type.as_deref().unwrap_or("application/octet-stream");
    let disk = storage::disk(&media.disk)?;
    let now = laravel::now().timestamp().as_second();
    let remaining = signed
        .expires
        .map_or(0, |expires| expires - now)
        .clamp(0, MAX_REMOTE_SECONDS);

    laravel::abort_unless(disk.exists(path).await?, 404)?;

    let response = if ACTIVE_TYPES.contains(&mime_type) {
        disk.download(path)?
    } else {
        disk.response(path)?
    }
    .name(&media.file_name)
    .content_type(mime_type);

    // Un disco remoto entrega el fichero él mismo...
    let response = if disk.path(path)?.is_none() {
        let expires = Timestamp::from_second(now + remaining.max(1))?;

        Redirect::to(response.temporary_url(expires).await?).into_response()
    } else {
        response.into_response()
    };

    // El fichero de una URL no cambia (`v`), así que el navegador no necesita volver a preguntar
    // mientras valga, y no gasta el límite de peticiones.
    Ok(response.with_header("cache-control", format!("private, max-age={remaining}, immutable")))
}

/// Por IP aunque haya sesión: lo que se limita es la URL filtrada, no a la persona.
#[middleware]
pub(crate) async fn throttle_by_ip(request: Request, next: Next) -> laravel::Result<Response> {
    Throttle::per_minute(files().throttle)
        .bucket("files")
        .by(request.ip().to_string())
        .handle(request, next)
        .await
}
