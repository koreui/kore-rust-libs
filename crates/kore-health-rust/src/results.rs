use std::sync::Arc;
use std::time::Duration;

use laravel::model::row;
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::{lang, str, task};
use serde::Serialize;
use serde_json::Value;

use crate::check::{Check, HealthChecks, Outcome};
use crate::config::HealthConfig;
use crate::model::{HealthCheckResult, HealthStatus};

/// Lo que se espera a la base para guardar: `health:check` corre cada minuto y tiene que avisar.
const STORE_TIMEOUT: Duration = Duration::from_secs(10);
/// Lo que cabe en las columnas de texto corto.
const SHORT_TEXT: usize = 255;

/// El resultado de una comprobación. Se serializa con los nombres de las columnas del historial.
#[derive(Clone, Debug, Serialize)]
pub struct CheckResult {
    pub check_name: String,
    pub check_label: String,
    pub status: HealthStatus,
    pub notification_message: String,
    pub short_summary: String,
    pub meta: Value,
    pub ended_at: Timestamp,
}

impl CheckResult {
    fn new(check: &dyn Check, outcome: Outcome) -> Self {
        // PostgreSQL no admite el carácter nulo.
        let text = |text: &str| text.replace('\0', "");
        let short = |value: &str| text(value).chars().take(SHORT_TEXT).collect();

        Self {
            check_name: short(check.name()),
            check_label: short(&check.label()),
            status: outcome.status,
            notification_message: text(&outcome.message),
            short_summary: short(&outcome.summary),
            meta: outcome.meta,
            ended_at: laravel::now().timestamp(),
        }
    }
}

impl From<HealthCheckResult> for CheckResult {
    fn from(result: HealthCheckResult) -> Self {
        Self {
            check_name: result.check_name,
            check_label: result.check_label,
            status: result.status,
            notification_message: result.notification_message,
            short_summary: result.short_summary,
            meta: result.meta,
            ended_at: result.ended_at,
        }
    }
}

/// Una pasada. Hay resultados aunque no se hayan podido guardar.
#[derive(Debug)]
pub struct Report {
    pub results: Vec<CheckResult>,
    /// Por qué no se guardaron.
    pub not_stored: Option<laravel::Error>,
}

/// Ejecuta las comprobaciones y guarda sus resultados.
///
/// # Errors
///
/// Sólo si [`HealthServiceProvider`](crate::HealthServiceProvider) no está registrado. Que la base no
/// responda no es un error: queda en [`Report::not_stored`].
pub async fn refresh() -> laravel::Result<Report> {
    let results = run().await?;
    let not_stored = task::timeout(STORE_TIMEOUT, store(&results)).await.flatten().err();

    Ok(Report { results, not_stored })
}

/// Los de la última pasada.
///
/// # Errors
///
/// Si la base no responde.
pub async fn latest() -> laravel::Result<Vec<CheckResult>> {
    let Some(last) = HealthCheckResult::query()
        .order_by(HealthCheckResult::id.desc())
        .first()
        .await?
    else {
        return Ok(Vec::new());
    };

    let results = HealthCheckResult::query()
        .filter(HealthCheckResult::batch.eq(last.batch))
        .order_by(HealthCheckResult::id.asc())
        .get()
        .await?;

    Ok(results.into_iter().map(CheckResult::from).collect())
}

/// Ejecuta las comprobaciones a la vez, sin guardar nada.
pub async fn run() -> laravel::Result<Vec<CheckResult>> {
    let checks = laravel::resolve::<HealthChecks>().await?.all();
    let limit = Duration::from_secs(u64::from(HealthConfig::current().check_timeout_seconds));
    let deadline = tokio::time::Instant::now() + limit;
    // En tareas propias, para que el pánico de una no se lleve a las demás.
    let running: Vec<_> = checks
        .into_iter()
        .map(|check| {
            let handle = task::spawn({
                let check = Arc::clone(&check);
                async move { check.run().await }
            });

            (check, handle)
        })
        .collect();
    let mut results = Vec::new();

    for (check, mut handle) in running {
        let crashed = |message: String| Outcome::new(HealthStatus::Crashed, lang::get!("No terminó"), message);

        let outcome = match tokio::time::timeout_at(deadline, &mut handle).await {
            Ok(Ok(Ok(outcome))) => outcome,
            Ok(Ok(Err(error))) => crashed(error.to_string()),
            Ok(Err(_)) => crashed(lang::get!("La comprobación se rompió: mira el log.")),
            Err(_) => {
                handle.abort();
                crashed(lang::get!(
                    "No respondió en :seconds segundos.",
                    seconds = limit.as_secs()
                ))
            }
        };

        results.push(CheckResult::new(check.as_ref(), outcome));
    }

    Ok(results)
}

async fn store(results: &[CheckResult]) -> laravel::Result<()> {
    let batch = str::uuid();
    let now = laravel::now();

    // En una sola sentencia: quien lea la última pasada la ve entera o no la ve.
    HealthCheckResult::insert(results.iter().cloned().map(|result| {
        row!(HealthCheckResult {
            check_name: result.check_name,
            check_label: result.check_label,
            status: result.status,
            notification_message: result.notification_message,
            short_summary: result.short_summary,
            meta: result.meta,
            batch: batch,
            ended_at: result.ended_at,
        })
    }))
    .await?;

    HealthCheckResult::query()
        .filter(HealthCheckResult::created_at.lt(now - (i64::from(HealthConfig::current().history_days) * 24).hours()))
        .delete()
        .await?;

    Ok(())
}
