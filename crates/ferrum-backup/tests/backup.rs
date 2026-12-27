#![allow(clippy::unwrap_used)]

mod common;

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::symlink;
use std::time::{Duration, SystemTime};

use common::{Base, SECRET};
use ferrum_backup::{BackupAlert, BackupConfig};
use laravel::console::Signal;
use laravel::mail;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

const COPIES: &str = "storage/app/private/copias";
const FILES: &str = "backup:run --only-files --disable-notifications";
const DATABASE: &str = "backup:run --only-db --disable-notifications";

fn read(archive: &mut zip::ZipArchive<File>, name: &str) -> String {
    let mut contents = String::new();
    archive.by_name(name).unwrap().read_to_string(&mut contents).unwrap();

    contents
}

#[laravel::test]
async fn nothing_exists_when_it_is_off() {
    let base = Base::new();
    let app = base.configure().with_env("BACKUP_ENABLED", "false").create();

    for command in ["backup:run", "backup:clean", "backup:monitor", "backup:list"] {
        app.command(command).await.assert_failed();
    }

    app.command("schedule:list").await.assert_output_missing("backup:");
}

#[laravel::test]
async fn it_is_scheduled_when_it_is_on() {
    let app = Base::new().configure().create();

    app.command("schedule:list")
        .await
        .assert_output_contains("backup:clean")
        .assert_output_contains("backup:run")
        .assert_output_contains("backup:monitor");
}

#[laravel::test]
async fn the_archive_is_encrypted_with_a_password() {
    let base = Base::new();
    base.write("storage/app/public/nota.txt", "contenido de prueba");
    let app = base.configure().with_env("BACKUP_ARCHIVE_PASSWORD", SECRET).create();

    app.command(FILES).await.assert_successful();

    let mut archive = base.only_copy(COPIES);
    let name = "storage/app/public/nota.txt";
    assert!(archive.by_name(name).is_err());

    let mut contents = String::new();
    archive
        .by_name_decrypt(name, SECRET.as_bytes())
        .unwrap()
        .read_to_string(&mut contents)
        .unwrap();
    assert_eq!(contents, "contenido de prueba");
}

#[laravel::test]
async fn without_a_password_the_archive_is_in_the_clear() {
    let base = Base::new();
    base.write("storage/app/public/nota.txt", "contenido de prueba");
    let app = base.configure().create();

    app.command(FILES).await.assert_successful();

    let mut archive = base.only_copy(COPIES);
    assert_eq!(read(&mut archive, "storage/app/public/nota.txt"), "contenido de prueba");
}

#[laravel::test]
async fn the_configuration_does_not_print_the_password() {
    let app = Base::new()
        .configure()
        .with_env("BACKUP_ARCHIVE_PASSWORD", SECRET)
        .create();

    assert!(!format!("{:?}", app.config().section::<BackupConfig>()).contains(SECRET));
}

#[laravel::test]
async fn the_database_password_is_not_an_argument() {
    for url in [
        "postgres://app:s3creta@db/tienda",
        "postgres://app@db/tienda?password=s3creta&ssl-mode=require&statement_cache_capacity=0",
        "postgres:///tienda?host=/run/postgresql&password=s3creta",
    ] {
        let base = Base::new();
        let binary = base.pg_dump("echo \"args: $@\"\necho \"password: $PGPASSWORD\"");
        let app = base
            .configure()
            .with_envs([("DATABASE_URL", url), ("BACKUP_PG_DUMP_BINARY", &binary)])
            .create();

        app.command(DATABASE).await.assert_successful();

        let dump = read(&mut base.only_copy(COPIES), "db-dumps/database.sql");
        let (arguments, password) = dump.split_once("password: ").unwrap();
        assert_eq!(password.trim(), "s3creta", "{url}");
        assert!(!arguments.contains("s3creta"), "{arguments}");
    }
}

/// La carpeta y el volcado contienen la base sin cifrar.
#[laravel::test]
async fn only_the_owner_can_read_the_dump() {
    let base = Base::new();
    let temporary = base.path("storage/app/backup-temp");
    let binary = base.pg_dump(&format!("find '{}' -exec ls -ldn {{}} \\;", temporary.display()));
    let app = base.configure().with_env("BACKUP_PG_DUMP_BINARY", binary).create();

    app.command(DATABASE).await.assert_successful();

    let listing = read(&mut base.only_copy(COPIES), "db-dumps/database.sql");
    let modes: Vec<&str> = listing
        .lines()
        .filter(|line| line.starts_with(['-', 'd']))
        .map(|line| &line[1..10])
        .collect();
    assert_eq!(modes.len(), 3, "{listing}");
    assert!(modes.iter().all(|mode| mode.ends_with("------")), "{listing}");
    assert!(listing.contains("-rw-------"), "{listing}");
}

#[laravel::test]
async fn a_failed_dump_is_reported_and_stores_nothing() {
    for (script, reason) in [
        ("echo 'server version mismatch' >&2; exit 1", "server version mismatch"),
        ("exit 0", "vacío"),
    ] {
        let base = Base::new();
        let binary = base.pg_dump(script);
        let app = base.configure().with_env("BACKUP_PG_DUMP_BINARY", binary).create();
        let mail = app.scope(async || mail::fake()).await;

        app.command("backup:run").await.assert_failed();

        mail.assert_sent_where::<BackupAlert>(|sent| sent.mailable().lines[0].contains(reason));
        assert!(base.copies(COPIES).is_empty());
        assert!(base.copies("storage/app/backup-temp").is_empty());
    }
}

#[laravel::test]
async fn a_dump_that_never_ends_is_stopped() {
    let base = Base::new();
    let binary = base.pg_dump("exec sleep 600");
    let app = base.configure().with_env("BACKUP_PG_DUMP_BINARY", binary).create();
    let mail = app.scope(async || mail::fake()).await;
    // Con el reloj en pausa, Tokio salta al siguiente plazo en cuanto no hay nada que hacer.
    tokio::time::pause();

    app.command("backup:run --only-db").await.assert_failed();

    mail.assert_sent_where::<BackupAlert>(|sent| sent.mailable().lines[0].contains("BACKUP_DUMP_TIMEOUT_MINUTES"));
    assert!(base.copies("storage/app/backup-temp").is_empty());
}

#[laravel::test]
async fn an_impossible_timeout_stops_the_application_from_booting() {
    for minutes in ["0", "601"] {
        let builder = Base::new().configure().with_env("BACKUP_DUMP_TIMEOUT_MINUTES", minutes);
        let error = builder.create().boot().await.expect_err("debería fallar");

        assert!(error.to_string().contains("BACKUP_DUMP_TIMEOUT_MINUTES"), "{error}");
    }
}

#[laravel::test]
async fn a_signal_deletes_the_dump() {
    let base = Base::new();
    let binary = base.pg_dump("echo datos; exec sleep 600");
    let app = base.configure().with_env("BACKUP_PG_DUMP_BINARY", binary).create();
    let mail = app.scope(async || mail::fake()).await;

    app.command("backup:run")
        .sends_signal(Signal::Terminate)
        .await
        .assert_exit_code(130);

    assert!(base.copies("storage/app/backup-temp").is_empty());
    assert!(base.copies(COPIES).is_empty());
    mail.assert_sent_where::<BackupAlert>(|sent| sent.mailable().lines[0].contains("interrumpió"));
}

#[laravel::test]
async fn a_failing_disk_does_not_stop_the_others() {
    let base = Base::new();
    base.write("storage/app/public/nota.txt", "nota");
    let app = base.configure().with_env("BACKUP_DISKS", "no-existe,local").create();
    let mail = app.scope(async || mail::fake()).await;

    app.command("backup:run --only-files").await.assert_failed();

    assert_eq!(base.copies(COPIES).len(), 1);
    mail.assert_sent_where::<BackupAlert>(|sent| {
        let lines = &sent.mailable().lines;

        sent.subject().contains("no llegó a todos los discos")
            && lines[0].starts_with("no-existe: falló")
            && lines[1].starts_with("local: copia guardada")
    });
}

#[laravel::test]
async fn a_failing_disk_does_not_stop_the_cleaning_of_the_others() {
    let base = Base::new();
    let recent = base.store(COPIES, 2, "");
    let ancient = base.store(COPIES, 24 * 365 * 4, "");
    let app = base.configure().with_env("BACKUP_DISKS", "no-existe,local").create();

    app.command("backup:clean --disable-notifications")
        .await
        .assert_failed();

    assert!(recent.exists());
    assert!(!ancient.exists());
}

#[laravel::test]
async fn a_linked_source_is_followed() {
    let base = Base::new();
    base.write("volumen/nota.txt", "en otro volumen");
    fs::remove_dir(base.path("storage/app/public")).unwrap();
    symlink(base.path("volumen"), base.path("storage/app/public")).unwrap();
    let app = base.configure().create();

    app.command(FILES).await.assert_successful();

    let mut archive = base.only_copy(COPIES);
    assert_eq!(read(&mut archive, "storage/app/public/nota.txt"), "en otro volumen");
}

#[laravel::test]
async fn a_missing_source_is_an_error() {
    let base = Base::new();
    fs::remove_dir(base.path("storage/app/public")).unwrap();
    let app = base.configure().create();

    app.command(FILES)
        .await
        .assert_failed()
        .assert_error_output_contains("no existe storage/app/public");

    assert!(base.copies(COPIES).is_empty());
}

#[laravel::test]
async fn a_source_cannot_leave_the_application() {
    for source in ["../otra", "/etc"] {
        let base = Base::new();
        let app = base.configure().with_env("BACKUP_SOURCES", source).create();

        app.command(FILES).await.assert_failed();
    }
}

/// Ni las de antes de cambiar el nombre ni las que hay en un disco local que no está en `BACKUP_DISKS`.
#[laravel::test]
async fn a_copy_never_includes_others() {
    let base = Base::new();
    base.write("storage/app/private/nota.txt", "nota");
    // Se llama como una copia, pero no lo es.
    base.write("storage/app/private/2026-01-01-00-00-00.zip", "un archivo del usuario");
    base.write("storage/app/private/.laravel-storage-01ABC", "una subida a medias");

    let before = base.configure().with_env("BACKUP_NAME", "nombre-anterior").create();
    before.command(FILES).await.assert_successful();
    before
        .command(&format!("{FILES} --only-to-disk=remoto"))
        .await
        .assert_successful();

    base.configure().create().command(FILES).await.assert_successful();

    let archive = base.only_copy(COPIES);
    let mut names: Vec<_> = archive.file_names().map(|name| name.unwrap().into_owned()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "storage/app/private/2026-01-01-00-00-00.zip",
            "storage/app/private/nota.txt"
        ]
    );
}

#[laravel::test]
async fn a_partial_copy_is_not_a_complete_one() {
    let base = Base::new();
    let binary = base.pg_dump("echo datos");
    let app = base.configure().with_env("BACKUP_PG_DUMP_BINARY", binary).create();
    let newest = async || -> Option<Timestamp> { ferrum_backup::status().await.remove(0).newest_full.unwrap() };

    app.command(FILES).await.assert_successful();
    app.command(DATABASE).await.assert_successful();
    app.command("backup:monitor --disable-notifications")
        .await
        .assert_failed();
    assert_eq!(app.scope(newest).await, None);

    app.command("backup:run --disable-notifications")
        .await
        .assert_successful();
    app.command("backup:monitor --disable-notifications")
        .await
        .assert_successful();
    assert!(app.scope(newest).await.is_some());
    app.command("backup:list")
        .await
        .assert_successful()
        .assert_output_contains("Completa")
        .assert_output_contains("Sólo la base")
        .assert_output_contains("Sólo archivos");
}

#[laravel::test]
async fn the_monitor_wants_a_recent_copy() {
    let base = Base::new();
    let app = base.configure().create();
    let mail = app.scope(async || mail::fake()).await;

    app.command("backup:monitor").await.assert_failed();

    base.store(COPIES, 48, "");
    app.command("backup:monitor").await.assert_failed();

    base.store(COPIES, 3, "");
    app.command("backup:monitor").await.assert_successful();

    mail.assert_sent_times::<BackupAlert>(3);
}

#[laravel::test]
async fn cleaning_only_removes_expired_backups() {
    let base = Base::new();
    let recent = base.store(COPIES, 2, "");
    let ancient = base.store(COPIES, 24 * 365 * 4, "");
    let foreign = base.write("storage/app/private/copias/notas.txt", "ajeno");
    let app = base.configure().create();

    app.command("backup:clean --disable-notifications")
        .await
        .assert_successful();

    assert!(recent.exists());
    assert!(!ancient.exists());
    assert!(foreign.exists());
}

#[laravel::test]
async fn cleaning_warns_when_the_kept_copies_do_not_fit() {
    let base = Base::new();
    let copies: Vec<_> = (1..=5).map(|hours| base.store(COPIES, hours, "")).collect();
    let app = base.configure().with_env("BACKUP_MAX_MEGABYTES", "0").create();
    let mail = app.scope(async || mail::fake()).await;

    app.command("backup:clean").await.assert_successful();

    let survived: Vec<bool> = copies.iter().map(|copy| copy.exists()).collect();
    assert_eq!(survived, [true, true, true, false, false]);
    mail.assert_sent_where::<BackupAlert>(|sent| {
        sent.subject().contains("necesitan atención") && sent.mailable().lines[0].contains("el máximo es 0")
    });
}

#[laravel::test]
async fn an_interrupted_copy_leaves_no_dump_behind() {
    let base = Base::new();
    base.write("storage/app/backup-temp/abandonada/database.sql", "datos");
    base.write("storage/app/backup-temp/en-marcha/database.sql", "datos");
    let (abandoned, running) = (
        base.path("storage/app/backup-temp/abandonada"),
        base.path("storage/app/backup-temp/en-marcha"),
    );
    File::open(&abandoned)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    let app = base.configure().create();

    app.command(FILES).await.assert_successful();

    assert!(!abandoned.exists());
    assert!(running.exists());
}

#[laravel::test]
async fn the_alerts_are_translated() {
    let app = Base::new().configure().with_env("APP_LOCALE", "en").create();
    let mail = app.scope(async || mail::fake()).await;

    app.command("backup:monitor").await.assert_failed();

    mail.assert_sent_where::<BackupAlert>(|sent| {
        sent.subject().contains("Backups need attention") && sent.html().is_some_and(|html| html.contains("no full"))
    });
}

/// Como cuando se mata el planificador a mitad de la copia: el bloqueo se queda puesto.
#[laravel::test]
async fn a_dead_process_does_not_cost_the_next_copy() {
    let base = Base::new();
    let binary = base.pg_dump("exec sleep 600");
    let app = base.configure().with_env("BACKUP_PG_DUMP_BINARY", binary).create();
    app.travel_to("2027-01-01T02:00:00Z".parse::<Timestamp>().unwrap());

    let run = async { app.command("schedule:run").await };
    assert!(tokio::time::timeout(Duration::from_secs(2), run).await.is_err());

    let locked = r#""has_mutex":true"#;
    app.command("schedule:list --json").await.assert_output_contains(locked);

    app.travel_to("2027-01-02T01:59:00Z".parse::<Timestamp>().unwrap());
    app.command("schedule:list --json").await.assert_output_missing(locked);
}

/// Un proceso muerto no manda ningún correo: quien lo cuenta es la revisión de esa misma noche.
#[laravel::test]
async fn the_scheduled_monitor_notices_a_missed_night() {
    let base = Base::new();
    base.write(&format!("{COPIES}/2027-01-01-02-00-05.zip"), "zip");
    let app = base.configure().create();
    let mail = app.scope(async || mail::fake()).await;

    for time in ["03:00:01", "03:30:01"] {
        app.travel_to(format!("2027-01-02T{time}Z").parse::<Timestamp>().unwrap());
        app.command("schedule:run").await;
    }

    mail.assert_sent_times::<BackupAlert>(1);
    mail.assert_sent_where::<BackupAlert>(|sent| sent.subject().contains("necesitan atención"));
}
