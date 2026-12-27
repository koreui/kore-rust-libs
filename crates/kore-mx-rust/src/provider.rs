use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

use crate::commands::ImportSepomex;
use crate::config::Mx;

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registra la configuración, las tablas, las traducciones y `mx:sepomex:import`.
pub struct MxProvider;

impl ServiceProvider for MxProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.translations(laravel::embed!("lang"));

        if app.config().section::<Mx>().enabled {
            app.commands().add::<ImportSepomex>();
        }
    }
}
