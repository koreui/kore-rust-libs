use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

use crate::check::RegistersHealthChecks;
use crate::checks::{Cache, Database, UsedDiskSpace};
use crate::commands::{Beat, CheckHealth, claim_minute};
use crate::config::HealthConfig;
use crate::endpoint;
use crate::heartbeat::Heartbeat;

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registra la tabla del historial, `/health/json`, los comandos y la agenda. Con
/// `HEALTH_ENABLED=false`, sólo la tabla.
pub struct HealthServiceProvider;

impl ServiceProvider for HealthServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.translations(laravel::embed!("lang"));
        app.views()
            .namespace("ferrum-health", laravel::embed!("resources/views"));
        app.health_checks()
            .add_default(Database)
            .add_default(Cache)
            .add_default(UsedDiskSpace)
            .add_default(Heartbeat::Schedule)
            .add_default(Heartbeat::Queue);

        if !app.config().section::<HealthConfig>().enabled {
            return;
        }

        // Fuera del grupo `web`: con la sesión en la base, su caída impediría contarla.
        app.routing().routes(|route| {
            route.get("/health/json", endpoint::json);
        });
        app.commands().add::<CheckHealth>().add::<Beat>();

        let schedule = app.schedule();
        // Sin `without_overlapping` ni `on_one_runner`, que no dejan correr nada con la caché caída.
        // Cada paso tiene su límite de tiempo, así que una pasada acaba antes de la siguiente.
        schedule.command("health:check").every_minute().when(claim_minute);
        schedule
            .command("health:schedule-check-heartbeat")
            .every_minute()
            .on_one_runner();
    }
}
