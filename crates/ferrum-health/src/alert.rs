use std::time::Duration;

use laravel::mail::{self, Mailable};
use laravel::{lang, task};

use crate::config::HealthConfig;
use crate::model::HealthStatus;
use crate::results::Report;
use crate::silence;

const MAIL_TIMEOUT: Duration = Duration::from_secs(30);

/// El correo que dice qué no va bien. La aplicación puede cambiar la vista en
/// `resources/views/vendor/ferrum-health/alert.html`.
#[derive(Mailable)]
#[mail(subject = "{title}", view = "ferrum-health::alert")]
pub struct HealthAlert {
    pub title: String,
    pub lines: Vec<String>,
}

/// Avisa de lo que no va bien, en el acto y no en cola: puede ser que la cola no funciona. Después
/// calla durante `HEALTH_ALERT_EVERY_MINUTES`.
pub async fn notify(report: &Report) -> laravel::Result<()> {
    let config = HealthConfig::current();
    let Some(to) = config.recipient() else {
        return Ok(());
    };

    let mut lines: Vec<String> = report
        .results
        .iter()
        .filter(|result| result.status != HealthStatus::Ok)
        .map(|result| format!("{}: {}", result.check_label, result.notification_message))
        .collect();

    if let Some(error) = &report.not_stored {
        lines.push(lang::get!("No se guardaron los resultados: :error", error = error));
    }

    if lines.is_empty() || !silence::begin().await {
        return Ok(());
    }

    let title = lang::get!(":app: hay comprobaciones que fallan", app = laravel::config().app.name);
    let sent = task::timeout(MAIL_TIMEOUT, mail::to(to).send(HealthAlert { title, lines }))
        .await
        .flatten();

    if sent.is_err() {
        silence::cancel().await;
    }

    sent.map(drop)
}
