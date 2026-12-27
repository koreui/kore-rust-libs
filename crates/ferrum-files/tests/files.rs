#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use common::{avatar, builder, encoded, fake_ghostscript, file, media, noise, photo, png, portrait, store, user};
use ferrum_files::{
    CompressionStatus, FileOwner, FileSlot, FileStore, FileStored, FileTooLarge, FilesServiceProvider, Media, NewFile,
    SyncStatus, Thumbnail,
};
use image::ImageFormat;
use laravel::event::{Event, listener};
use laravel::foundation::ApplicationBuilder;
use laravel::http::UploadedFile;
use laravel::http::client::Attachment;
use laravel::model::Created;
use laravel::queue::{Queueable, job};
use laravel::stream::TryStreamExt;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::{context, db, event, process, storage};

fn configure() -> ApplicationBuilder {
    builder().refresh_database()
}

fn with<const N: usize>(envs: [(&'static str, &'static str); N]) -> Application {
    configure().with_envs(envs).create()
}

fn files_on() -> Application {
    with([])
}

fn with_sync() -> Application {
    with([("FILES_SYNC", "true"), ("FILES_DISK", "public")])
}

fn with_unreachable_target() -> Application {
    with([("FILES_SYNC", "true"), ("FILES_DISK", "disco-inexistente")])
}

fn with_compression() -> Application {
    with([("FILES_COMPRESSION", "true")])
}

fn with_compression_and_sync() -> Application {
    with([
        ("FILES_COMPRESSION", "true"),
        ("FILES_SYNC", "true"),
        ("FILES_DISK", "public"),
    ])
}

fn without_ghostscript() -> Application {
    with([
        ("FILES_COMPRESSION", "true"),
        ("FILES_GHOSTSCRIPT_BINARY", "ghostscript-que-no-existe"),
    ])
}

fn with_tight_limits() -> Application {
    with([("FILES_THROTTLE", "2"), ("FILES_MAX_UPLOAD_KB", "1")])
}

#[test]
fn the_fingerprint_identifies_the_slot() {
    let slot = FileSlot::new("documentos").key("tipo", "acta").key("anio", "2026");

    assert_eq!(
        slot.fingerprint(),
        FileSlot::new("documentos")
            .key("anio", "2026")
            .key("tipo", "acta")
            .fingerprint()
    );
    assert!(slot.fingerprint().starts_with("documentos:"));
    assert!(!slot.public);

    for other in [
        FileSlot::new("documentos").key("tipo", "anexo").key("anio", "2026"),
        FileSlot::new("otra").key("tipo", "acta").key("anio", "2026"),
        slot.clone().public(),
    ] {
        assert_ne!(slot.fingerprint(), other.fingerprint());
    }
}

#[laravel::test(app = files_on)]
async fn uploading_to_the_same_slot_archives_the_previous_version(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let owner = user(7);
    let files = store().await;

    let first = files.store(&owner, png("uno.png"), &avatar(), 9).await?;

    assert_eq!((first.version, first.is_current), (1, true));
    assert_eq!(first.name, "uno.png");
    assert_eq!(first.uploaded_by, Some(9));
    assert_eq!(first.compression, CompressionStatus::Skipped);
    assert_eq!(first.sync, SyncStatus::Synced);
    assert!(first.is_image() && first.replaced_at.is_none());

    let second = files.store(&owner, png("dos.png"), &avatar(), 9).await?;
    let history = files.history(&owner, &avatar()).await?;

    assert_eq!(files.current(&owner, &avatar()).await?.unwrap().id, second.id);
    assert_eq!(
        history
            .iter()
            .map(|file| (file.version, file.is_current))
            .collect::<Vec<_>>(),
        [(2, true), (1, false)]
    );
    assert!(history[1].replaced_at.is_some());
    disk.assert_exists(&media(first.id).await.path()).await;
    disk.assert_exists(&media(second.id).await.path()).await;

    Ok(())
}

#[laravel::test(app = files_on)]
async fn slots_do_not_share_history(_app: Application) -> laravel::Result<()> {
    let _private = storage::fake("local")?;
    let _public = storage::fake("public")?;
    let owner = FileOwner::new("expediente", 3);
    let files = store().await;
    let contract = FileSlot::new("Actas Notariales").key("tipo", "contrato");
    let annex = FileSlot::new("Actas Notariales").key("tipo", "anexo");

    let first = files.store(&owner, png("c.png"), &contract, 1).await?;
    let second = files.store(&owner, png("a.png"), &annex, 1).await?;
    let public = files
        .store(&owner, png("logo.png"), &FileSlot::new("marca").public(), 1)
        .await?;

    assert_eq!(second.version, 1);
    assert_eq!(files.current(&owner, &contract).await?.unwrap().id, first.id);
    assert_eq!(media(first.id).await.disk, "local");
    assert_eq!(media(public.id).await.disk, "public");
    assert_eq!(
        media(first.id).await.path(),
        format!("expediente/3/actas-notariales/{}/c.png", first.uuid)
    );

    Ok(())
}

#[laravel::test(app = files_on)]
async fn a_client_name_never_leaves_its_folder(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let owner = user(1);

    for (name, expected) in [
        ("../../etc/pass wd.png", "-..-etc-pass-wd.png"),
        ("..", "archivo"),
        ("", "archivo"),
    ] {
        let stored = files.store(&owner, png(name), &avatar(), 1).await?;

        assert_eq!(stored.name, expected);
        disk.assert_exists(&media(stored.id).await.path()).await;
    }

    let long = files
        .store(&owner, png(&format!("{}.png", "ñ".repeat(300))), &avatar(), 1)
        .await?;

    assert!(long.name.len() <= 220 && long.name.ends_with(".png"));

    Ok(())
}

#[laravel::test(app = files_on)]
async fn storing_announces_the_file(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let events = event::fake().only::<FileStored>();
    let stored = store().await.store(&user(1), png("a.png"), &avatar(), 1).await?;

    events.assert_dispatched_where::<FileStored>(|event| {
        event.file_id == stored.id && event.mime_type.as_deref() == Some("image/png")
    });

    Ok(())
}

#[laravel::test(app = files_on)]
async fn archiving_keeps_the_file_and_deleting_does_not(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let owner = user(1);
    let files = store().await;
    let stored = files.store(&owner, png("a.png"), &avatar(), 1).await?;
    let path = media(stored.id).await.path();

    files.archive(stored.id).await?;

    let archived_at = media(stored.id).await.replaced_at;

    assert!(archived_at.is_some());
    assert!(files.current(&owner, &avatar()).await?.is_none());
    assert_eq!(files.history(&owner, &avatar()).await?.len(), 1);
    disk.assert_exists(&path).await;

    app.travel(1.hour());
    files.archive(stored.id).await?;
    files.archive(999_999).await?;
    files.delete(999_999).await?;

    assert_eq!(media(stored.id).await.replaced_at, archived_at);

    files.delete(stored.id).await?;

    assert!(files.history(&owner, &avatar()).await?.is_empty());
    disk.assert_missing(&path).await;

    Ok(())
}

#[laravel::test(app = files_on)]
async fn only_a_valid_signature_opens_a_file(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let file = png("perfil.png");
    let contents = photo(ImageFormat::Png);
    // Al principio de un tramo, para que la caducidad sea exacta...
    app.travel_to(Timestamp::from_second(1_800_000_000).expect("una fecha"));
    let stored = files.store(&user(1), file, &avatar(), 1).await?;
    let url = files.url(stored.id, None).await?;

    app.get(format!("/files/{}", stored.id)).await.assert_forbidden();
    app.get(format!("{url}x")).await.assert_forbidden();
    app.get(url.replace("v=", "v=0")).await.assert_forbidden();

    let response = app.get(&url).await;

    response
        .assert_ok()
        .assert_header("content-type", "image/png")
        .assert_header_contains("content-disposition", "inline")
        .assert_header_contains("content-disposition", "perfil.png")
        .assert_header("cache-control", "private, max-age=2700, immutable");
    assert_eq!(response.bytes().as_ref(), contents);

    disk.delete(&media(stored.id).await.path()).await?;
    app.get(&url).await.assert_not_found();

    app.travel(46.minutes());
    app.get(&url).await.assert_forbidden();

    Ok(())
}

#[laravel::test(app = files_on)]
async fn hostile_names_and_active_content_are_neutralised(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;
    let quotes = files
        .store(&user(1), png("foto\".png\"; filename=otro.exe; x=\".png"), &avatar(), 1)
        .await?;
    let response = app.get(files.url(quotes.id, None).await?).await;
    let disposition = response.assert_ok().header("content-disposition").unwrap().to_owned();
    let unescaped = disposition.replace("\\\"", "");

    assert_eq!(unescaped.split(';').next(), Some("inline"));
    assert_eq!(unescaped.split('"').count(), 3, "{disposition}");

    let page = file("hoja.html", "text/html", "<script>alert(1)</script>");
    let page = files.store(&user(1), page, &avatar(), 1).await?;

    app.get(files.url(page.id, None).await?)
        .await
        .assert_ok()
        .assert_header_contains("content-disposition", "attachment");

    Ok(())
}

#[laravel::test(app = with_tight_limits)]
async fn the_configured_limits_apply(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;
    let owner = user(1);

    let error = files
        .store(&owner, file("a.bin", "text/plain", vec![0; 1025]), &avatar(), 1)
        .await
        .expect_err("pasa del máximo");

    assert_eq!(error.downcast_ref::<FileTooLarge>().map(|limit| limit.0), Some(1));
    assert!(files.history(&owner, &avatar()).await?.is_empty());

    let stored = files
        .store(&owner, file("a.txt", "text/plain", "x"), &avatar(), 1)
        .await?;
    let url = files.url(stored.id, None).await?;

    app.get(&url).await.assert_ok();
    app.get(&url).await.assert_ok();
    app.get(&url).await.assert_too_many_requests();

    Ok(())
}

#[laravel::test(app = with_sync)]
async fn syncing_moves_the_file_to_its_disk(app: Application) -> laravel::Result<()> {
    let staging = storage::fake("local")?;
    let target = storage::fake("public")?;
    let files = store().await;

    let stored = files.store(&user(1), png("a.png"), &avatar(), 1).await?;
    let media = media(stored.id).await;

    assert_eq!(stored.sync, SyncStatus::Local);
    assert_eq!((media.disk.as_str(), media.sync_status), ("public", SyncStatus::Synced));
    target.assert_exists(&media.path()).await;
    staging.assert_missing(&media.path()).await;

    app.get(files.url(stored.id, None).await?).await.assert_ok();

    Ok(())
}

#[laravel::test(app = with_unreachable_target)]
async fn a_failed_sync_keeps_serving_the_local_copy(app: Application) -> laravel::Result<()> {
    let staging = storage::fake("local")?;
    let files = store().await;
    let owner = user(1);

    // El trabajo falla dentro de la subida, porque la cola de los tests es síncrona. Aun así, el
    // archivo está guardado...
    let stored = files.store(&owner, png("a.png"), &avatar(), 1).await?;
    let stored = files
        .history(&owner, &avatar())
        .await?
        .into_iter()
        .find(|file| file.id == stored.id)
        .unwrap();
    let media = media(stored.id).await;

    assert_eq!((media.disk.as_str(), stored.sync), ("local", SyncStatus::Failed));
    staging.assert_exists(&media.path()).await;
    app.get(files.url(stored.id, None).await?).await.assert_ok();

    Ok(())
}

#[laravel::test(app = with_compression)]
async fn compression_only_replaces_a_file_with_a_smaller_one(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let owner = user(1);
    let jpeg = photo(ImageFormat::Jpeg);
    let original = jpeg.len() as u64;

    let stored = files
        .store(&owner, file("foto.jpg", "image/jpeg", jpeg), &avatar(), 1)
        .await?;
    let compressed = media(stored.id).await;

    assert_eq!(compressed.compression_status, CompressionStatus::Done);
    assert!(compressed.size < original);
    assert_eq!(disk.size(&compressed.path()).await?, compressed.size);

    let archive = files
        .store(&owner, file("datos.zip", "application/zip", "PK"), &avatar(), 1)
        .await?;
    assert_eq!(media(archive.id).await.compression_status, CompressionStatus::Skipped);

    let broken = files
        .store(&owner, file("rota.png", "image/png", "no soy un png"), &avatar(), 1)
        .await?;
    let broken = media(broken.id).await;
    assert_eq!(broken.compression_status, CompressionStatus::Failed);
    disk.assert_contents(&broken.path(), "no soy un png").await;

    Ok(())
}

#[laravel::test(app = with_compression)]
async fn pdfs_go_through_ghostscript(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let processes = process::fake().with("*", process::result().exit_code(1));
    let pdf = file("acta.pdf", "application/pdf", "%PDF-1.7 corrupto");
    let stored = store().await.store(&user(1), pdf, &avatar(), 1).await?;
    let media = media(stored.id).await;

    processes.assert_ran_where(|process| process.command().contains("-dPDFSETTINGS=/ebook"));
    assert_eq!(media.compression_status, CompressionStatus::Failed);
    disk.assert_contents(&media.path(), "%PDF-1.7 corrupto").await;

    Ok(())
}

#[laravel::test(app = without_ghostscript)]
async fn pdfs_are_skipped_without_ghostscript(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let pdf = file("acta.pdf", "application/pdf", "%PDF-1.7");
    let stored = store().await.store(&user(1), pdf, &avatar(), 1).await?;

    assert_eq!(media(stored.id).await.compression_status, CompressionStatus::Skipped);

    Ok(())
}

#[laravel::test(app = with_compression_and_sync)]
async fn compressed_files_are_synced_afterwards(_app: Application) -> laravel::Result<()> {
    let _staging = storage::fake("local")?;
    let target = storage::fake("public")?;
    let files = store().await;

    for (file, status) in [
        (
            file("foto.jpg", "image/jpeg", photo(ImageFormat::Jpeg)),
            CompressionStatus::Done,
        ),
        (file("rota.png", "image/png", "nada"), CompressionStatus::Failed),
    ] {
        let stored = files.store(&user(1), file, &avatar(), 1).await?;
        let media = media(stored.id).await;

        assert_eq!(media.compression_status, status);
        assert_eq!((media.disk.as_str(), media.sync_status), ("public", SyncStatus::Synced));
        assert_eq!(target.size(&media.path()).await?, media.size);
    }

    Ok(())
}

#[laravel::test(app = files_on)]
async fn cleanup_only_deletes_old_archived_versions(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let owner = user(1);
    let old = files.store(&owner, png("vieja.png"), &avatar(), 1).await?;
    let recent = files.store(&owner, png("reciente.png"), &avatar(), 1).await?;
    let path = media(old.id).await.path();

    app.travel(55.days());
    let current = files.store(&owner, png("vigente.png"), &avatar(), 1).await?;
    app.travel(5.days());

    app.command("files:cleanup --days=30 --dry-run")
        .await
        .assert_successful()
        .assert_error_output_contains("Simulacro: se borrarían 1");
    assert_eq!(files.history(&owner, &avatar()).await?.len(), 3);

    app.command("files:cleanup --days=30").await.assert_successful();

    let remaining: Vec<u64> = files
        .history(&owner, &avatar())
        .await?
        .iter()
        .map(|file| file.id)
        .collect();

    assert_eq!(remaining, [current.id, recent.id]);
    disk.assert_missing(&path).await;

    app.travel(365.days());
    app.command("files:cleanup --days=1").await.assert_successful();

    assert_eq!(files.current(&owner, &avatar()).await?.unwrap().id, current.id);

    Ok(())
}

#[laravel::test(app = files_on)]
async fn the_cleanup_is_scheduled(app: Application) {
    app.command("schedule:list")
        .await
        .assert_successful()
        .assert_output_contains("files:cleanup --days=30");
}

/// Un listener de la aplicación que falla cuando el nombre lo pide.
#[listener]
async fn fail_after_the_commit(event: Event<Created<Media>>) -> laravel::Result<()> {
    if event.model.file_name == "listener-roto.txt" {
        return Err(laravel::Error::msg("falla después de confirmar"));
    }

    Ok(())
}

#[listener]
async fn fail_when_stored(event: Event<FileStored>) -> laravel::Result<()> {
    if event.mime_type.as_deref() == Some("application/x-roto") {
        return Err(laravel::Error::msg("falla al anunciarlo"));
    }

    Ok(())
}

fn with_failing_listeners() -> Application {
    configure()
        .with_services(|app| {
            app.discover(env!("CARGO_CRATE_NAME"));
        })
        .create()
}

#[laravel::test(app = with_failing_listeners)]
async fn a_saved_file_is_not_an_error_nor_loses_its_contents(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;

    for (name, mime_type) in [("listener-roto.txt", "text/plain"), ("a.bin", "application/x-roto")] {
        let stored = files.store(&user(1), file(name, mime_type, "x"), &avatar(), 1).await?;

        assert_eq!(files.current(&user(1), &avatar()).await?.unwrap().id, stored.id);
        disk.assert_exists(&media(stored.id).await.path()).await;
    }

    Ok(())
}

#[laravel::test(app = files_on)]
async fn a_failed_insert_leaves_no_file(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let too_long = FileSlot::new("x".repeat(300));

    assert!(store().await.store(&user(1), png("a.png"), &too_long, 1).await.is_err());

    let left: Vec<String> = disk.all_files("").try_collect().await?;
    assert!(left.is_empty(), "{left:?}");

    Ok(())
}

#[laravel::test(app = files_on)]
async fn invisible_characters_do_not_disguise_an_extension(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;

    for (name, expected) in [
        // Se dibuja como «fotoexe.jpg»...
        ("foto\u{202E}gpj.exe", "fotogpj.exe"),
        ("a\u{200B}b\u{2066}c\u{FEFF}\u{AD}.png", "abc.png"),
        ("con\u{A0}espacio\u{2003}raro.png", "con-espacio-raro.png"),
        ("\u{202E}\u{200F}", "archivo"),
        ("acta ñandú 日本.pdf", "acta-ñandú-日本.pdf"),
    ] {
        let stored = files
            .store(&user(1), file(name, "text/plain", "x"), &avatar(), 1)
            .await?;

        assert_eq!(stored.name, expected);
    }

    Ok(())
}

#[laravel::test(app = files_on)]
async fn a_page_of_photos_fits_in_the_limit_and_in_the_browser_cache(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;
    let slot = avatar();
    let ids: Vec<u64> = (1..=100).collect();

    app.travel_to(Timestamp::from_second(1_800_000_000).expect("una fecha"));

    for id in &ids {
        files
            .store(&user(*id), file("a.txt", "text/plain", "x"), &slot, 1)
            .await?;
    }

    let page = files.current_for("user", &ids, &slot).await?;

    for linked in page.values() {
        app.get(&linked.url).await.assert_ok();
    }

    // Un rato después las URL son las mismas, y luego cambian...
    app.travel(14.minutes());
    let later = files.current_for("user", &ids, &slot).await?;
    assert!(ids.iter().all(|id| page[id].url == later[id].url));

    app.travel(2.minutes());
    assert_ne!(files.current_for("user", &[1], &slot).await?[&1].url, page[&1].url);

    // ...y nunca duran menos de lo pedido, tampoco al final del tramo.
    let short = files.url(page[&1].file.id, Some(10)).await?;
    app.travel(10.minutes());
    app.get(&short).await.assert_ok();
    app.travel(6.minutes());
    app.get(&short).await.assert_forbidden();

    Ok(())
}

/// Un PNG cuya cabecera declara 20000×20000 píxeles y que ocupa menos de 100 bytes.
fn bomb() -> Vec<u8> {
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let body: Vec<u8> = kind.iter().chain(data).copied().collect();
        let crc = !body.iter().fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        });

        [&(data.len() as u32).to_be_bytes(), body.as_slice(), &crc.to_be_bytes()].concat()
    }

    let side = 20_000_u32.to_be_bytes();
    let header = [&side[..], &side, &[8, 2, 0, 0, 0]].concat();

    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        chunk(b"IHDR", &header),
        chunk(b"IDAT", &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]),
        chunk(b"IEND", &[]),
    ]
    .concat()
}

fn with_one_megabyte() -> Application {
    with([("FILES_COMPRESSION", "true"), ("FILES_IMAGE_MAX_MEMORY_MB", "1")])
}

fn with_few_pixels() -> Application {
    with([("FILES_COMPRESSION", "true"), ("FILES_IMAGE_MAX_PIXELS", "39999")])
}

#[laravel::test(app = with_compression)]
async fn an_image_that_declares_too_many_pixels_is_not_decoded(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let stored = files
        .store(&user(1), file("bomba.png", "image/png", bomb()), &portrait(), 1)
        .await?;
    let media = media(stored.id).await;

    // `Failed` querría decir que llegó a decodificarla...
    assert_eq!(media.compression_status, CompressionStatus::Skipped);
    assert_eq!(media.thumbnails.as_deref(), Some(&vec![]));
    disk.assert_contents(&media.path(), bomb()).await;

    Ok(())
}

#[laravel::test(app = with_one_megabyte)]
async fn the_memory_limit_is_configurable(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;

    for (side, status) in [(200, CompressionStatus::Done), (700, CompressionStatus::Skipped)] {
        let photo = encoded(&noise(side, side), ImageFormat::Jpeg);
        let stored = files
            .store(&user(1), file("a.jpg", "image/jpeg", photo), &avatar(), 1)
            .await?;

        assert_eq!(media(stored.id).await.compression_status, status);
    }

    Ok(())
}

#[laravel::test(app = with_few_pixels)]
async fn the_pixel_limit_is_configurable(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let stored = store().await.store(&user(1), png("a.png"), &avatar(), 1).await?;

    assert_eq!(media(stored.id).await.compression_status, CompressionStatus::Skipped);

    Ok(())
}

#[laravel::test(app = with_compression)]
async fn files_over_eight_megabytes_are_compressed_too(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let mut photo = photo(ImageFormat::Jpeg);
    photo.resize(9 * 1024 * 1024, 0);

    let stored = store()
        .await
        .store(&user(1), file("a.jpg", "image/jpeg", photo), &avatar(), 1)
        .await?;
    let media = media(stored.id).await;

    assert_eq!(media.compression_status, CompressionStatus::Done);
    assert!(media.size < 1024 * 1024);

    Ok(())
}

#[laravel::test]
async fn a_compressed_pdf_replaces_the_original() -> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let app = configure()
        .with_env("FILES_COMPRESSION", "true")
        .with_env(
            "FILES_GHOSTSCRIPT_BINARY",
            fake_ghostscript(directory.path(), "printf '%%PDF-menor' > \"$out\""),
        )
        .create();

    app.scope(async || {
        let disk = storage::fake("local")?;
        let pdf = file("acta.pdf", "application/pdf", vec![b' '; 9 * 1024 * 1024]);
        let stored = store().await.store(&user(1), pdf, &avatar(), 1).await?;
        let media = media(stored.id).await;

        assert_eq!((media.compression_status, media.size), (CompressionStatus::Done, 10));
        disk.assert_contents(&media.path(), "%PDF-menor").await;

        Ok(())
    })
    .await
}

#[laravel::input]
#[validate(anyone)]
struct Upload {
    #[validate(required)]
    file: UploadedFile,
}

async fn upload(files: Inject<dyn FileStore>, Valid(input): Valid<Upload>) -> laravel::Result<String> {
    let stored = files
        .store(&user(1), NewFile::from_upload(&input.file), &avatar(), 1)
        .await?;

    Ok(stored.id.to_string())
}

fn with_an_upload_route() -> Application {
    configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/upload", upload);
            });
        })
        .create()
}

#[laravel::test(app = with_an_upload_route)]
async fn an_upload_is_stored_from_its_temporary_file(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let mut contents = photo(ImageFormat::Png);
    contents.resize(9 * 1024 * 1024, 7);

    app.post("/api/upload")
        .attach("file", Attachment::from_data(contents.clone(), "foto grande.png"))
        .await
        .assert_ok();

    let stored = store().await.current(&user(1), &avatar()).await?.unwrap();
    let media = media(stored.id).await;

    assert_eq!(
        (stored.name.as_str(), stored.size),
        ("foto-grande.png", contents.len() as u64)
    );
    assert_eq!(stored.mime_type.as_deref(), Some("image/png"));
    let saved = storage::disk("local")?
        .get_with_limit(&media.path(), media.size)
        .await?;
    assert!(saved == contents);

    Ok(())
}

#[laravel::test(app = files_on)]
async fn thumbnails_are_made_without_exif_and_the_right_way_up(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let original = with_exif(&encoded(&noise(300, 200), ImageFormat::Jpeg));
    let stored = files
        .store(&user(1), file("a.jpg", "image/jpeg", original.clone()), &portrait(), 1)
        .await?;
    let linked = files.current_for("user", &[1], &portrait()).await?.remove(&1).unwrap();

    // La orientación 6 gira la foto: de 300×200 a 200×300...
    for (name, size) in [("small", (48, 48)), ("medium", (67, 100))] {
        let response = app.get(&linked.thumbnails[name]).await;
        response.assert_ok().assert_header("content-type", "image/jpeg");
        let contents = response.bytes();
        let image = image::load_from_memory(contents).expect("una imagen");

        assert_eq!((image.width(), image.height()), size);
        assert!(!contents.windows(4).any(|bytes| bytes == b"Exif"));
        assert_eq!(
            files.thumbnail_url(stored.id, name, None).await?,
            linked.thumbnails[name]
        );
    }

    app.get(&linked.url).await.assert_ok();
    assert!(files.thumbnail_url(stored.id, "inventada", None).await.is_err());

    // Se van con su archivo...
    files.delete(stored.id).await?;
    let left: Vec<String> = disk.all_files("").try_collect().await?;
    assert!(left.is_empty(), "{left:?}");

    Ok(())
}

/// Añade a un JPEG un EXIF con la orientación 6 (girar 90° a la derecha).
fn with_exif(jpeg: &[u8]) -> Vec<u8> {
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    exif.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
    let length = (exif.len() as u16 + 2).to_be_bytes();

    [&jpeg[..2], &[0xFF, 0xE1], &length, &exif, &jpeg[2..]].concat()
}

fn with_database_queue() -> Application {
    with([("QUEUE_CONNECTION", "database")])
}

#[laravel::test(app = with_database_queue)]
async fn the_original_stands_in_until_the_thumbnail_exists(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;
    let stored = files.store(&user(1), png("a.png"), &portrait(), 1).await?;

    assert_eq!(
        files.thumbnail_url(stored.id, "small", None).await?,
        files.url(stored.id, None).await?
    );

    app.command("queue:work --stop-when-empty").await.assert_successful();

    let url = files.thumbnail_url(stored.id, "small", None).await?;
    let image = image::load_from_memory(app.get(&url).await.bytes()).expect("una imagen");
    assert!(url.contains("/thumbnails/small"));
    assert_eq!((image.width(), image.height()), (48, 48));

    // Si falta el fichero de la miniatura, también...
    storage::disk("local")?
        .delete(&media(stored.id).await.path().replace("a.png", "thumbnails/small.png"))
        .await?;
    assert_eq!(app.get(&url).await.bytes().as_ref(), photo(ImageFormat::Png));

    // Lo que no es JPEG ni PNG no tiene, y su URL es la del original...
    let text = files
        .store(&user(2), file("a.txt", "text/plain", "x"), &portrait(), 1)
        .await?;
    app.command("queue:work --stop-when-empty").await.assert_successful();
    app.get(files.thumbnail_url(text.id, "small", None).await?)
        .await
        .assert_ok()
        .assert_see("x");

    Ok(())
}

#[laravel::test(app = files_on)]
async fn thumbnails_declared_later_are_made_on_demand(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;
    let stored = files.store(&user(1), png("a.png"), &portrait(), 1).await?;

    db::query!("UPDATE media SET thumbnails = '[\"small\"]' WHERE id = {stored.id}")
        .update()
        .await?;

    app.command("files:thumbnails").await.assert_successful();
    assert_eq!(media(stored.id).await.thumbnails.unwrap().len(), 2);

    app.command("files:thumbnails")
        .await
        .assert_error_output_contains("0 archivo(s)");

    Ok(())
}

#[laravel::test]
async fn a_thumbnail_name_cannot_leave_its_folder() {
    let error = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(FilesServiceProvider::new().thumbnails("foto", [Thumbnail::cover("../a", 1, 1)]));
        })
        .create()
        .boot()
        .await
        .expect_err("no debería arrancar");

    assert!(format!("{error:?}").contains("../a"));
}

#[laravel::test(app = with_compression_and_sync)]
async fn thumbnails_travel_with_their_file(app: Application) -> laravel::Result<()> {
    let staging = storage::fake("local")?;
    let target = storage::fake("public")?;
    let files = store().await;
    let stored = files.store(&user(1), png("a.png"), &portrait(), 1).await?;
    let copied: Vec<String> = target.all_files("").try_collect().await?;
    let left: Vec<String> = staging.all_files("").try_collect().await?;

    assert_eq!(media(stored.id).await.sync_status, SyncStatus::Synced);
    assert_eq!((copied.len(), left.len()), (3, 0));
    app.get(files.thumbnail_url(stored.id, "medium", None).await?)
        .await
        .assert_ok();

    Ok(())
}

#[laravel::test(app = files_on)]
async fn deleting_an_owner_deletes_all_or_nothing(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let other = files.store(&user(2), png("a.png"), &avatar(), 1).await?;

    for slot in [avatar(), avatar(), portrait()] {
        files.store(&user(1), png("a.png"), &slot, 1).await?;
    }

    let undone: laravel::Result<()> = db::transaction(async |_| {
        assert_eq!(files.delete_for(&user(1)).await?, 3);

        Err(laravel::Error::msg("se deshace"))
    })
    .await;

    assert!(undone.is_err());
    assert_eq!(Media::query().count().await?, 4);
    assert_eq!(disk.all_files("user/1").try_collect::<Vec<_>>().await?.len(), 5);

    assert_eq!(files.delete_for(&user(1)).await?, 3);
    assert!(disk.all_files("user/1").try_collect::<Vec<_>>().await?.is_empty());
    disk.assert_exists(&media(other.id).await.path()).await;

    Ok(())
}

fn set_mode(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn lock_directory(path: &std::path::Path, locked: bool) {
    set_mode(path, if locked { 0o555 } else { 0o755 });
}

#[laravel::test(app = with_database_queue)]
async fn a_disk_that_fails_is_retried_and_does_not_stop_the_rest(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let files = store().await;
    let stuck = files.store(&user(1), png("a.png"), &avatar(), 1).await?;
    let normal = files.store(&user(1), png("b.png"), &FileSlot::new("otra"), 1).await?;
    let (stuck, normal) = (media(stuck.id).await.path(), media(normal.id).await.path());
    let folder = disk.path(stuck.trim_end_matches("/a.png"))?.unwrap();

    lock_directory(&folder, true);
    assert_eq!(files.delete_for(&user(1)).await?, 2);
    app.command("queue:work --stop-when-empty").await.assert_successful();
    lock_directory(&folder, false);

    assert_eq!(Media::query().count().await?, 0);
    disk.assert_missing(&normal).await;
    disk.assert_exists(&stuck).await;

    app.travel(1.minute());
    app.command("queue:work --stop-when-empty").await.assert_successful();
    disk.assert_missing(&stuck).await;

    Ok(())
}

#[laravel::test(app = with_sync)]
async fn a_failed_sync_is_retried_later(app: Application) -> laravel::Result<()> {
    let _staging = storage::fake("local")?;
    let target = storage::fake("public")?;
    let root = target.path("")?.unwrap();
    std::fs::create_dir_all(&root)?;
    lock_directory(&root, true);

    let stored = store().await.store(&user(1), png("a.png"), &avatar(), 1).await?;
    lock_directory(&root, false);
    assert_eq!(media(stored.id).await.sync_status, SyncStatus::Failed);

    // Lo reciente se deja en paz: puede estar en ello un trabajo...
    app.command("files:retry")
        .await
        .assert_error_output_contains("0 archivo(s)");
    app.travel(61.minutes());
    app.command("files:retry")
        .await
        .assert_successful()
        .assert_error_output_contains("1 archivo(s)");

    let media = media(stored.id).await;
    assert_eq!((media.disk.as_str(), media.sync_status), ("public", SyncStatus::Synced));
    target.assert_exists(&media.path()).await;

    app.command("schedule:list").await.assert_output_contains("files:retry");

    Ok(())
}

#[laravel::test(app = with_compression)]
async fn work_lost_by_the_queue_is_picked_up(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let files = store().await;
    let fake = event::fake().only::<FileStored>();
    let stored = files.store(&user(1), png("a.png"), &portrait(), 1).await?;
    drop(fake);

    assert_eq!(media(stored.id).await.compression_status, CompressionStatus::Pending);

    app.command("files:retry --minutes=0").await.assert_successful();

    let media = media(stored.id).await;
    assert_eq!(media.compression_status, CompressionStatus::Done);
    assert_eq!(media.thumbnails.unwrap().len(), 2);

    Ok(())
}

#[laravel::test(app = files_on)]
async fn orphans_are_listed_and_deleted_only_when_asked(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let _public = storage::fake("public")?;
    let live = store().await.store(&user(1), png("a.png"), &portrait(), 1).await?;
    let live = media(live.id).await.path();
    let orphans = [
        format!("user/1/avatar/{}/a.png", laravel::str::uuid7()),
        format!("tenants/acme/user/1/avatar/{}/a.png", laravel::str::uuid7()),
    ];
    let foreign = "backups/2026/copia.zip";

    for path in orphans.iter().map(String::as_str).chain([foreign]) {
        disk.put(path, "x").await?;
    }

    // Recién escritos podrían ser de una subida a medias...
    app.command("files:orphans --delete").await.assert_successful();
    disk.assert_exists(&orphans[0]).await;

    app.travel(25.hours());
    app.command("files:orphans")
        .await
        .assert_successful()
        .assert_output_contains("tenants/acme/user/1/avatar/")
        .assert_error_output_contains("2 archivo(s) sin fila. Para borrarlos, --delete");
    disk.assert_exists(&orphans[0]).await;

    // Son mayoría, pero tan pocos que no dicen nada...
    app.command("files:orphans --delete").await.assert_successful();
    for orphan in &orphans {
        disk.assert_missing(orphan).await;
    }
    disk.assert_exists(&live).await;
    disk.assert_exists(foreign).await;

    Ok(())
}

#[laravel::test(app = files_on)]
async fn a_disk_of_another_database_is_not_emptied(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let public = storage::fake("public")?;
    let leftover = format!("user/1/avatar/{}/a.png", laravel::str::uuid7());

    for number in 0..30 {
        disk.put(&format!("user/{number}/avatar/{}/a.png", laravel::str::uuid7()), "x")
            .await?;
    }
    public.put(&leftover, "x").await?;
    app.travel(25.hours());

    app.command("files:orphans --delete")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("local: 30 archivo(s) sin fila y sólo 0 con ella")
        .assert_error_output_contains("--force");
    assert_eq!(disk.all_files("").try_collect::<Vec<_>>().await?.len(), 30);
    // El otro disco sí se limpia...
    public.assert_missing(&leftover).await;

    app.command("files:orphans --delete --force").await.assert_successful();
    assert!(disk.all_files("").try_collect::<Vec<_>>().await?.is_empty());

    Ok(())
}

/// Un trabajo de la aplicación que guarda un archivo.
#[derive(Queueable)]
struct StoreReport;

#[job]
impl StoreReport {
    async fn handle(self, files: Inject<dyn FileStore>) -> laravel::Result<()> {
        files
            .store(
                &FileOwner::new("report", 1),
                file("a.txt", "text/plain", "x"),
                &avatar(),
                1,
            )
            .await?;

        Ok(())
    }
}

#[laravel::test(app = with_database_queue)]
async fn the_tenant_of_the_context_decides_the_folder(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;

    StoreReport.dispatch().await?;
    context::add("tenant", "acme");
    StoreReport.dispatch().await?;
    context::forget("tenant");
    app.command("queue:work --stop-when-empty").await.assert_successful();

    let stored = Media::query().order_by(Media::id).get().await?;
    assert_eq!(stored[0].tenant_id, None);
    assert!(stored[0].path().starts_with("report/1/"));
    assert_eq!(stored[1].tenant_id.as_deref(), Some("acme"));
    assert!(stored[1].path().starts_with("tenants/acme/report/1/"));
    for media in &stored {
        disk.assert_exists(&media.path()).await;
    }

    context::add("tenant", "../globex");
    assert!(store().await.store(&user(1), png("a.png"), &avatar(), 1).await.is_err());

    Ok(())
}

fn turned_off() -> Application {
    with([("FILES_ENABLED", "false")])
}

#[laravel::test(app = turned_off)]
async fn turned_off_only_the_table_exists(app: Application) -> laravel::Result<()> {
    assert!(laravel::resolve::<dyn FileStore>().await.is_err());
    assert_eq!(Media::query().count().await?, 0);
    app.get("/files/1").await.assert_not_found();
    app.command("files:cleanup").await.assert_failed();
    app.command("schedule:list").await.assert_output_missing("files:");

    Ok(())
}

/// Un archivo guardado del que no ha corrido ningún trabajo.
async fn unprocessed(owner: u64) -> laravel::Result<Media> {
    let _fake = event::fake().only::<FileStored>();
    let stored = store().await.store(&user(owner), png("a.png"), &portrait(), 1).await?;

    Ok(media(stored.id).await)
}

async fn a_lost_file_is_noted_once(app: Application) -> laravel::Result<()> {
    let _public = storage::fake("public")?;
    let disk = storage::fake("local")?;
    let lost = unprocessed(1).await?;
    let fine = unprocessed(2).await?;
    disk.delete(&lost.path()).await?;

    app.command("files:retry --minutes=0")
        .await
        .assert_successful()
        .assert_error_output_contains("2 archivo(s) encolado(s)")
        .assert_error_output_contains("1 archivo(s) cuyo fichero ya no existe")
        .assert_output_contains(&lost.path());
    assert!(media(lost.id).await.missing_at.is_some());
    assert!(media(fine.id).await.missing_at.is_none());
    assert_eq!(media(fine.id).await.thumbnails.unwrap().len(), 2);

    // No se vuelve a intentar, y se sigue viendo...
    app.command("files:retry --minutes=0")
        .await
        .assert_successful()
        .assert_error_output_contains("0 archivo(s) encolado(s)")
        .assert_error_output_contains("1 archivo(s) cuyo fichero ya no existe");

    // ...hasta que alguien lo restaura y lo dice.
    storage::disk("local")?
        .put(&lost.path(), photo(ImageFormat::Png))
        .await?;
    app.command("files:retry --minutes=0 --missing")
        .await
        .assert_successful()
        .assert_error_output_contains("1 archivo(s) encolado(s)");
    let lost = media(lost.id).await;
    assert_eq!((lost.missing_at, lost.thumbnails.unwrap().len()), (None, 2));

    Ok(())
}

#[laravel::test(app = with_compression)]
async fn compressing_a_lost_file_notes_it(app: Application) -> laravel::Result<()> {
    a_lost_file_is_noted_once(app).await
}

#[laravel::test(app = files_on)]
async fn making_thumbnails_of_a_lost_file_notes_it(app: Application) -> laravel::Result<()> {
    a_lost_file_is_noted_once(app).await
}

#[laravel::test(app = with_sync)]
async fn syncing_a_lost_file_notes_it(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let _target = storage::fake("public")?;
    let fake = event::fake().only::<FileStored>();
    // Sin miniaturas, para que el primer paso sea subirlo...
    let stored = store().await.store(&user(1), png("a.png"), &avatar(), 1).await?;
    drop(fake);
    disk.delete(&media(stored.id).await.path()).await?;

    app.command("files:retry --minutes=0")
        .await
        .assert_successful()
        .assert_error_output_contains("1 archivo(s) cuyo fichero ya no existe");
    let media = media(stored.id).await;
    assert!(media.missing_at.is_some());
    assert_eq!(media.sync_status, SyncStatus::Local);

    Ok(())
}

#[laravel::test(app = with_sync)]
async fn a_disk_that_fails_does_not_lose_the_file(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let _target = storage::fake("public")?;
    let file = unprocessed(1).await?;
    let root = disk.path("")?.unwrap();
    let folder = disk.path(file.path().trim_end_matches("/a.png"))?.unwrap();
    let away = tempfile::tempdir()?;

    // Sin permiso para mirar, y con el volumen sin montar: el fichero sigue existiendo...
    set_mode(&folder, 0o000);
    app.command("files:retry --minutes=0").await.assert_exit_code(1);
    set_mode(&folder, 0o755);
    assert!(media(file.id).await.missing_at.is_none());

    std::fs::rename(root.join("user"), away.path().join("user"))?;
    app.command("files:retry --minutes=0").await.assert_exit_code(1);
    std::fs::rename(away.path().join("user"), root.join("user"))?;
    assert!(media(file.id).await.missing_at.is_none());

    // ...y se recupera solo.
    app.command("files:retry --minutes=0").await.assert_successful();
    assert_eq!(media(file.id).await.sync_status, SyncStatus::Synced);

    Ok(())
}

#[laravel::test(app = with_sync)]
async fn a_lost_thumbnail_does_not_stop_the_sync(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let target = storage::fake("public")?;
    let file = unprocessed(1).await?;

    db::query!("UPDATE media SET thumbnails = '[\"small\"]' WHERE id = {file.id}")
        .update()
        .await?;
    app.command("files:retry --minutes=0").await.assert_successful();

    assert_eq!(media(file.id).await.sync_status, SyncStatus::Synced);
    target.assert_exists(&file.path()).await;

    Ok(())
}

#[laravel::test(app = with_compression)]
async fn compression_alone_notes_a_lost_file(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let fake = event::fake().only::<FileStored>();
    let stored = store().await.store(&user(1), png("a.png"), &avatar(), 1).await?;
    drop(fake);
    disk.delete(&media(stored.id).await.path()).await?;

    app.command("files:retry --minutes=0")
        .await
        .assert_successful()
        .assert_error_output_contains("1 archivo(s) cuyo fichero ya no existe");

    Ok(())
}
