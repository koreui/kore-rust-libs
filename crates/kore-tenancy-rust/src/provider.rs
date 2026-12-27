use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::commands::CreateTenant;
use crate::config::Tenancy;
use crate::guard;
use crate::middleware::identify_tenant;

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registra la configuración, las tablas, la identificación por dominio y los comandos.
pub struct TenancyProvider;

impl ServiceProvider for TenancyProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.translations(laravel::embed!("lang"));
        // Sólo `tenancy:enable`, que tiene que estar disponible para poder encender el resto...
        app.discover(env!("CARGO_CRATE_NAME"));

        if app.config().section::<Tenancy>().enabled {
            app.middleware().trust_hosts(["*"]).append(identify_tenant);
            app.commands().add::<CreateTenant>();
        }
    }

    /// También apagada: los modelos de inquilino siguen sin poder leerse de otra forma.
    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        if Tenancy::guards(app.config()) {
            guard::install();
        }

        Ok(())
    }
}
