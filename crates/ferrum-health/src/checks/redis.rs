use async_trait::async_trait;
use laravel::redis;

use crate::check::{Check, Outcome};

/// Falla si la conexión por defecto de Redis no responde.
pub struct Redis;

#[async_trait]
impl Check for Redis {
    fn name(&self) -> &str {
        "Redis"
    }

    fn label(&self) -> String {
        "Redis".into()
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        redis::exists("health:ping").await?;

        Ok(Outcome::ok("Ok"))
    }
}
