#![allow(dead_code)]

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use ferrum_health::{Check, HealthServiceProvider, Outcome};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;

pub const TOKEN: &str = "un-token-secreto";
pub const GUARD: &str = "guardia@example.com";
pub const NOWHERE: &str = "postgres://nadie@127.0.0.1:1/nada";

/// Con una raíz propia: el archivo del último aviso no se comparte entre tests.
pub fn without_database() -> ApplicationBuilder {
    let base = tempfile::Builder::new()
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .keep();

    Application::configure()
        .for_testing(base)
        .with_envs([("APP_LOCALE", "es"), ("APP_FALLBACK_LOCALE", "es")])
        .with_providers(|providers| {
            providers.add(HealthServiceProvider);
        })
}

pub fn configure() -> ApplicationBuilder {
    without_database().refresh_database()
}

/// Ni la base ni la caché responden.
pub fn broken() -> Application {
    without_database()
        .with_envs([
            ("DATABASE_URL", NOWHERE),
            ("CACHE_STORE", "database"),
            ("HEALTH_NOTIFICATION_MAIL", GUARD),
            ("HEALTH_SECRET_TOKEN", TOKEN),
        ])
        .create()
}

pub fn alert_file(app: &Application) -> PathBuf {
    Path::new(&app.config().app.base_path).join("storage/app/health-alert")
}

type Body = fn() -> laravel::Result<Outcome>;

/// Una comprobación que hace lo que se le diga.
pub struct Custom(pub &'static str, pub Body);

#[async_trait]
impl Check for Custom {
    fn name(&self) -> &str {
        self.0
    }

    fn label(&self) -> String {
        self.0.to_lowercase()
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        (self.1)()
    }
}

/// Una comprobación que no acaba nunca.
pub struct Stuck;

#[async_trait]
impl Check for Stuck {
    fn name(&self) -> &str {
        "Atascada"
    }

    fn label(&self) -> String {
        "Atascada".into()
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        std::future::pending().await
    }
}
