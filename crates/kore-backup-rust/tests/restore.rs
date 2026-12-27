//! Un ciclo real de copia y restauración, con dos bases que el test crea y borra. Necesita `psql` y
//! `pg_dump` de la versión del servidor o posterior, en el `PATH` o en `PG_BIN`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{Base, SECRET};
use laravel::testing::prelude::*;

const HOMEBREW: &str = "/opt/homebrew/opt/libpq/bin";

fn binary(name: &str) -> PathBuf {
    let directory = std::env::var_os("PG_BIN").unwrap_or_else(|| OsString::from(HOMEBREW));
    let path = Path::new(&directory).join(name);

    if path.exists() { path } else { name.into() }
}

fn psql(url: &str, arguments: &[&str]) -> String {
    let output = Command::new(binary("psql"))
        .args([url, "-X", "-At", "--set", "ON_ERROR_STOP=1"])
        .args(arguments)
        .output()
        .expect("hace falta psql");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    String::from_utf8(output.stdout).unwrap()
}

/// Una base que se borra al salir, también si el test falla.
struct Database {
    server: String,
    name: String,
}

impl Database {
    fn create(name: &str) -> Self {
        let server = std::env::var_os("DATABASE_URL")
            .expect("hace falta DATABASE_URL")
            .into_string()
            .unwrap();
        let name = format!("kore_rust_libs_ops_{name}_{}", std::process::id());
        psql(&server, &["-c", &format!("CREATE DATABASE {name}")]);

        Self { server, name }
    }

    fn url(&self) -> String {
        let (server, _) = self.server.rsplit_once('/').unwrap();

        format!("{server}/{}", self.name)
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let _ = Command::new(binary("psql"))
            .args([&self.server, "-c", &format!("DROP DATABASE {} WITH (FORCE)", self.name)])
            .output();
    }
}

#[laravel::test]
async fn a_copy_restores_the_database_and_the_files() {
    let base = Base::new();
    let (original, restored) = (Database::create("original"), Database::create("restaurada"));
    base.write("storage/app/private/facturas/1.txt", "factura uno");
    psql(
        &original.url(),
        &[
            "-c",
            "CREATE TABLE clientes (id bigserial PRIMARY KEY, nombre text NOT NULL, datos jsonb)",
        ],
    );
    psql(
        &original.url(),
        &[
            "-c",
            "INSERT INTO clientes (nombre, datos) SELECT 'Peñón ' || n, jsonb_build_object('n', n) FROM generate_series(1, 5000) n",
        ],
    );
    let app = base
        .configure()
        .with_envs([
            ("DATABASE_URL", original.url()),
            ("BACKUP_ARCHIVE_PASSWORD", SECRET.to_owned()),
            ("BACKUP_PG_DUMP_BINARY", binary("pg_dump").to_str().unwrap().to_owned()),
        ])
        .create();

    app.command("backup:run --disable-notifications")
        .await
        .assert_successful();

    let mut archive = base.only_copy("storage/app/private/copias");
    for index in 0..archive.len() {
        let mut file = archive.by_index_decrypt(index, SECRET.as_bytes()).unwrap();
        let path = base.path("restore").join(file.enclosed_name().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::io::copy(&mut file, &mut std::fs::File::create(path).unwrap()).unwrap();
    }
    let dump = base.path("restore/db-dumps/database.sql");
    psql(
        &restored.url(),
        &["--single-transaction", "--quiet", "-f", dump.to_str().unwrap()],
    );

    let summary =
        "SELECT count(*), md5(string_agg(c::text, '' ORDER BY id)), nextval('clientes_id_seq') FROM clientes c";
    assert_eq!(
        psql(&restored.url(), &["-c", summary]),
        psql(&original.url(), &["-c", summary])
    );
    assert_eq!(
        std::fs::read_to_string(base.path("restore/storage/app/private/facturas/1.txt")).unwrap(),
        "factura uno"
    );
}
