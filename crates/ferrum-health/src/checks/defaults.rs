use async_trait::async_trait;
use laravel::prelude::*;
use laravel::{cache, db, lang, str, task};
use serde_json::json;

use crate::check::{Check, Outcome};
use crate::config::HealthConfig;

pub struct Database;

#[async_trait]
impl Check for Database {
    fn name(&self) -> &str {
        "Database"
    }

    fn label(&self) -> String {
        lang::get!("Base de datos")
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        db::query!("SELECT 1").scalar::<i32>().await?;

        Ok(Outcome::ok("Ok"))
    }
}

pub struct Cache;

#[async_trait]
impl Check for Cache {
    fn name(&self) -> &str {
        "Cache"
    }

    fn label(&self) -> String {
        lang::get!("Caché")
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        let key = format!("health:check:{}", str::uuid());
        cache::put(&key, true, 1.minute()).await?;

        Ok(if cache::pull::<bool>(&key).await? == Some(true) {
            Outcome::ok("Ok")
        } else {
            Outcome::failed(
                lang::get!("No guarda"),
                lang::get!("La caché no devuelve lo que se guarda en ella."),
            )
        })
    }
}

pub struct UsedDiskSpace;

#[async_trait]
impl Check for UsedDiskSpace {
    fn name(&self) -> &str {
        "UsedDiskSpace"
    }

    fn label(&self) -> String {
        lang::get!("Disco")
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        let path = laravel::config().app.base_path.clone();
        // Un disco de red caído puede dejar la llamada colgada.
        let stat = task::spawn_blocking(move || rustix::fs::statvfs(&path)).await??;

        Ok(disk_usage(
            &HealthConfig::current(),
            stat.f_blocks,
            stat.f_bfree,
            stat.f_bavail,
        ))
    }
}

/// Como `df`: el espacio reservado a root no cuenta como disponible.
fn disk_usage(config: &HealthConfig, total: u64, free: u64, available: u64) -> Outcome {
    let used = total.saturating_sub(free);
    let percent = (used * 100).div_ceil((used + available).max(1));
    let summary = format!("{percent}%");
    let message = || lang::get!("El disco está al :percent%.", percent = percent);

    let outcome = if percent > config.disk_failure_percent {
        Outcome::failed(summary, message())
    } else if percent > config.disk_warning_percent {
        Outcome::warning(summary, message())
    } else {
        Outcome::ok(summary)
    };

    outcome.meta(json!({ "disk_space_used_percentage": percent }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HealthServiceProvider, HealthStatus};

    fn create() -> laravel::Application {
        laravel::Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_providers(|providers| {
                providers.add(HealthServiceProvider);
            })
            .create()
    }

    #[laravel::test(app = create)]
    async fn the_disk_warns_before_it_fails(_app: laravel::Application) {
        for (used, status) in [
            (70, HealthStatus::Ok),
            (71, HealthStatus::Warning),
            (90, HealthStatus::Warning),
            (91, HealthStatus::Failed),
        ] {
            let outcome = disk_usage(&HealthConfig::current(), 100, 100 - used, 100 - used);

            assert_eq!(outcome.status, status, "{used}%");
        }
    }
}
