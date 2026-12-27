use async_trait::async_trait;
use laravel::config::app::Environment;
use laravel::lang;

use crate::check::{Check, Outcome};

/// Falla si `APP_DEBUG` está encendido en producción: los errores enseñan el código y la configuración.
pub struct DebugMode;

#[async_trait]
impl Check for DebugMode {
    fn name(&self) -> &str {
        "DebugMode"
    }

    fn label(&self) -> String {
        lang::get!("Modo de depuración")
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        let app = &laravel::config().app;

        Ok(if app.debug && matches!(app.env, Environment::Production) {
            Outcome::failed(
                lang::get!("Encendido"),
                lang::get!("APP_DEBUG está encendido en producción."),
            )
        } else {
            Outcome::ok("Ok")
        })
    }
}
