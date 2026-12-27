//! Con conexiones de verdad: el framework envuelve los demás tests en una transacción, y ahí nadie
//! ve los datos de otro a medias. Usa una base que crea y borra.

#![allow(clippy::unwrap_used)]

mod common;

use kore_health::{latest, refresh};
use laravel::db::{self, AssertSqlSafe};
use laravel::task;
use laravel::testing::prelude::*;

const CHECKS: usize = 5;

#[laravel::test]
async fn the_latest_results_are_never_incomplete() {
    let url = std::env::var_os("DATABASE_URL")
        .expect("hace falta DATABASE_URL")
        .into_string()
        .unwrap();
    let (host, _) = url.rsplit_once('/').unwrap();
    let name = format!("kore_rust_libs_ops_salud_{}", std::process::id());
    let server = common::without_database().create();
    let app = common::without_database()
        .with_env("DATABASE_URL", format!("{host}/{name}"))
        .create();
    let on_server = async |sql: String| {
        server
            .scope(async || db::connection("postgres")?.query(AssertSqlSafe(sql)).statement().await)
            .await
            .unwrap();
    };

    on_server(format!("CREATE DATABASE {name}")).await;
    app.command("migrate --force").await.assert_successful();
    let seen = app.scope(watch).await;
    on_server(format!("DROP DATABASE {name} WITH (FORCE)")).await;

    let seen = seen.unwrap();
    assert!(seen.iter().all(|count| [0, CHECKS].contains(count)), "{seen:?}");
    assert_eq!(seen.first(), Some(&0));
    assert_eq!(seen.last(), Some(&CHECKS));
}

/// Cuántos resultados tiene la última pasada mientras se guarda, a 50 ms por fila.
async fn watch() -> laravel::Result<Vec<usize>> {
    db::query!(
        "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN PERFORM pg_sleep(0.05); RETURN NEW; END';
         CREATE TRIGGER slow AFTER INSERT ON health_check_result_history_items FOR EACH ROW EXECUTE FUNCTION slow();"
    )
    .unprepared()
    .await?;

    let saving = task::spawn(refresh());
    let mut seen = Vec::new();

    while !saving.is_finished() {
        seen.push(latest().await?.len());
    }

    let not_stored = saving.await??.not_stored;
    assert!(not_stored.is_none(), "{not_stored:?}");
    seen.push(latest().await?.len());

    Ok(seen)
}
