use std::time::Duration;

use laravel::console::{Console, clap};
use laravel::http::client;
use laravel::prelude::*;
use laravel::{cache, task};

use crate::config::HealthConfig;
use crate::heartbeat::{Heartbeat, QueueHeartbeat};
use crate::{alert, results};

const CLAIM_TIMEOUT: Duration = Duration::from_secs(5);

/// Ejecuta las comprobaciones de salud y guarda sus resultados.
#[derive(clap::Parser)]
#[command(name = "health:check")]
pub struct CheckHealth {
    /// Devuelve 1 si alguna falla.
    #[arg(long)]
    fail_command_on_failing_check: bool,
    /// No manda avisos.
    #[arg(long)]
    no_notification: bool,
}

#[laravel::console::command]
impl CheckHealth {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let report = results::refresh().await?;

        console.table(
            ["Comprobación", "Estado", "Resumen", "Mensaje"],
            report.results.iter().map(|result| {
                [
                    result.check_label.clone(),
                    format!("{:?}", result.status),
                    result.short_summary.clone(),
                    result.notification_message.clone(),
                ]
            }),
        );

        if !self.no_notification {
            alert::notify(&report).await?;
        }

        if let Some(error) = report.not_stored {
            return Err(error);
        }

        let failing = report.results.iter().any(|result| result.status.is_failure());

        Ok(u8::from(failing && self.fail_command_on_failing_check))
    }
}

/// Si le toca a este servidor comprobar en este minuto. Hace lo mismo que `on_one_runner`, que con la
/// caché caída no deja correr la tarea: entonces comprueban todos.
pub async fn claim_minute() -> bool {
    let minute = laravel::now().timestamp().as_second().div_euclid(60);
    let key = format!("health:run:{minute}");

    task::timeout(CLAIM_TIMEOUT, cache::add(&key, true, 5.minutes()))
        .await
        .flatten()
        .unwrap_or(true)
}

/// Deja constancia de que la agenda sigue corriendo y de que hay un worker atendiendo la cola.
#[derive(clap::Parser)]
#[command(name = "health:schedule-check-heartbeat")]
pub struct Beat {}

#[laravel::console::command]
impl Beat {
    async fn handle(self) -> laravel::Result<()> {
        Heartbeat::Schedule.beat().await?;
        QueueHeartbeat {}.dispatch().await?;

        if let Some(url) = HealthConfig::current().heartbeat_url() {
            // El error del cliente lleva la dirección, y quien la conozca puede fingir el latido.
            let reached = client::get(url).await.is_ok_and(|response| response.successful());

            if !reached {
                return Err(laravel::Error::msg("SCHEDULE_HEARTBEAT_URL no aceptó el latido"));
            }
        }

        Ok(())
    }
}
