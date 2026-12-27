//! Simultaneidad con conexiones y transacciones de verdad: `refresh_database` mete cada test en una
//! sola transacción, donde nadie espera a nadie.

#![allow(clippy::panic, clippy::unwrap_used)]

mod common;

use std::path::Path;

use common::{avatar, builder, encoded, fake_ghostscript, file, noise, png, portrait, store};
use ferrum_files::{FileOwner, Media};
use image::ImageFormat;
use laravel::foundation::ApplicationBuilder;
use laravel::stream::TryStreamExt;
use laravel::testing::prelude::*;
use laravel::{db, storage, task};
use tokio::sync::{Mutex, MutexGuard};

static DATABASE: Mutex<()> = Mutex::const_new(());

/// La base conserva lo que se confirme y `files:retry` la recorre entera: los tests van de uno en
/// uno, y cada uno empieza sin lo que dejara otro que falló.
async fn database(app: &Application) -> MutexGuard<'static, ()> {
    let guard = DATABASE.lock().await;

    app.command("migrate --force").await.assert_successful();
    db::query!("DELETE FROM media").delete().await.unwrap();

    guard
}

const OWNER: FileOwner = FileOwner::new("race", 1);

fn configure() -> ApplicationBuilder {
    builder().with_env("QUEUE_CONNECTION", "sync")
}

fn plain() -> Application {
    configure().create()
}

fn synced() -> Application {
    configure()
        .with_env("FILES_SYNC", "true")
        .with_env("FILES_DISK", "public")
        .create()
}

async fn until(what: &str, mut ready: impl AsyncFnMut() -> bool) {
    for _ in 0..200 {
        if ready().await {
            return;
        }
        task::sleep(50.milliseconds()).await;
    }

    panic!("no llegó a pasar: {what}");
}

async fn contents(disk: &str) -> Vec<String> {
    storage::disk(disk).unwrap().all_files("").try_collect().await.unwrap()
}

#[laravel::test(app = plain)]
async fn simultaneous_uploads_leave_one_current_version(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _database = database(&app).await;
    let owner = OWNER;
    let files = store().await;

    task::map(0..6, 6, async |number| {
        let file = file(&format!("{number}.txt"), "text/plain", "x");

        files.store(&owner, file, &avatar(), 1).await
    })
    .await?;

    let history = files.history(&owner, &avatar()).await?;

    assert_eq!(
        history.iter().map(|file| file.version).collect::<Vec<_>>(),
        [6, 5, 4, 3, 2, 1]
    );
    assert_eq!(history.iter().filter(|file| file.is_current).count(), 1);

    files.delete_for(&owner).await?;

    Ok(())
}

#[laravel::test(app = plain)]
async fn the_database_refuses_a_second_current_version(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _database = database(&app).await;
    let owner = OWNER;
    let files = store().await;

    for name in ["a.txt", "b.txt"] {
        files.store(&owner, file(name, "text/plain", "x"), &avatar(), 1).await?;
    }

    let forced = db::query!("UPDATE media SET is_current = true WHERE model_type = 'race' AND model_id = {owner.id}")
        .update()
        .await;
    assert!(forced.is_err());

    files.delete_for(&owner).await?;

    Ok(())
}

/// Un Ghostscript que avisa al empezar y no acaba hasta que se le dice.
fn slow_ghostscript(directory: &Path) -> String {
    let path = directory.display();

    fake_ghostscript(
        directory,
        &format!("touch '{path}/started'\nwhile [ ! -e '{path}/go' ]; do sleep 0.05; done\nprintf '%%PDF' > \"$out\""),
    )
}

#[laravel::test]
async fn a_file_deleted_while_it_is_compressed_does_not_come_back() -> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let app = configure()
        .with_env("FILES_COMPRESSION", "true")
        .with_env("FILES_GHOSTSCRIPT_BINARY", slow_ghostscript(directory.path()))
        .create();

    app.scope(async || {
        let _disk = storage::fake("local")?;
        let _database = database(&app).await;
        let owner = OWNER;
        let files = store().await;
        let pdf = file("a.pdf", "application/pdf", vec![b' '; 1_000]);

        let delete = async {
            until("empieza a comprimir", async || {
                directory.path().join("started").exists()
            })
            .await;
            let deleted = files.delete_for(&owner).await;
            std::fs::write(directory.path().join("go"), "")?;

            deleted
        };
        let slot = avatar();
        let (stored, deleted) = tokio::join!(files.store(&owner, pdf, &slot, 1), delete);

        stored?;
        assert_eq!(deleted?, 1);
        assert_eq!(contents("local").await, Vec::<String>::new());

        Ok(())
    })
    .await
}

/// Borra el archivo mientras `work` espera a su fila, que es cuando ya ha hecho su trabajo.
async fn delete_under(owner: &FileOwner, work: impl Future<Output = laravel::Result<()>>) -> laravel::Result<()> {
    let files = store().await;
    let locked = tokio::sync::Notify::new();

    let delete = db::transaction(async |tx| {
        Media::query()
            .filter(Media::model_type.eq(owner.kind))
            .filter(Media::model_id.eq(owner.id))
            .lock_for_update()
            .get()
            .await?;
        locked.notify_one();

        for _ in 0..200 {
            let waiting = db::query!(
                tx,
                "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE NOT granted AND pg_backend_pid() = ANY (pg_blocking_pids(pid)))"
            )
            .scalar::<bool>()
            .await?;

            if waiting == Some(true) {
                files.delete_for(owner).await?;

                return Ok(());
            }
            task::sleep(50.milliseconds()).await;
        }

        Err(laravel::Error::msg("nadie llegó a esperar la fila"))
    });
    let work = async {
        locked.notified().await;
        work.await
    };
    let (deleted, worked) = tokio::join!(delete, work);

    deleted?;
    worked
}

#[laravel::test]
async fn a_file_deleted_while_it_is_synced_leaves_no_copy() -> laravel::Result<()> {
    let app = synced();

    app.scope(async || {
        let _staging = storage::fake("local")?;
        let _target = storage::fake("public")?;
        let _database = database(&app).await;
        let owner = OWNER;
        let files = store().await;

        // Se guarda sin que corra el trabajo, y se relanza con la fila bloqueada...
        let fake = laravel::event::fake().only::<ferrum_files::FileStored>();
        files.store(&owner, png("a.png"), &avatar(), 1).await?;
        drop(fake);

        delete_under(&owner, async {
            app.command("files:retry --minutes=0").await.assert_successful();

            Ok(())
        })
        .await?;

        assert_eq!(contents("local").await, Vec::<String>::new());
        assert_eq!(contents("public").await, Vec::<String>::new());

        Ok(())
    })
    .await
}

#[laravel::test(app = plain)]
async fn a_file_deleted_while_its_thumbnails_are_made_leaves_none(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _database = database(&app).await;
    let files = store().await;
    // Grande, para que al borrarla todavía se esté decodificando...
    let photo = file("a.png", "image/png", encoded(&noise(2_000, 2_000), ImageFormat::Png));

    let delete = async {
        until("se guarda la fila", async || Media::query().count().await.unwrap() == 1).await;
        task::sleep(50.milliseconds()).await;

        files.delete_for(&OWNER).await
    };
    let slot = portrait();
    let (stored, deleted) = tokio::join!(files.store(&OWNER, photo, &slot, 1), delete);

    stored?;
    assert_eq!(deleted?, 1);
    assert_eq!(contents("local").await, Vec::<String>::new());

    Ok(())
}
