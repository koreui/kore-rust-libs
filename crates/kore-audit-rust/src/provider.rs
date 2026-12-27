use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::config::{AuditConfig, ConfigError};

laravel::db::migrations!(fn migrations = "database/migrations");

#[derive(Debug)]
pub struct AuditServiceProvider;

impl ServiceProvider for AuditServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());

        if !app.config().section::<AuditConfig>().enabled {
            return;
        }

        app.discover(env!("CARGO_CRATE_NAME"));
        app.schedule()
            .command("activitylog:clean")
            .daily()
            .without_overlapping()
            .on_one_runner();
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        if app.config().section::<AuditConfig>().retention_days == 0 {
            return Err(ConfigError::Retention.into());
        }

        Ok(())
    }
}
