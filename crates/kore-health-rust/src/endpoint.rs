use laravel::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::HealthConfig;
use crate::results::{self, CheckResult};

#[laravel::query]
pub struct Freshness {
    /// Con cualquier valor, repite las comprobaciones en vez de leer las últimas.
    fresh: Option<String>,
}

/// `GET /health/json`, para un monitor que manda `HEALTH_SECRET_TOKEN` en `X-Secret-Token`.
///
/// Responde 200 aunque algo falle: quien decide es el `status` de cada comprobación. Un monitor que
/// recibe otro código sabe que lo caído es la aplicación.
pub async fn json(freshness: Query<Freshness>, request: Request) -> laravel::Result<Json<Value>> {
    if !authorized(request.header("x-secret-token")) {
        laravel::abort!(403);
    }

    let results = if freshness.fresh.is_some() {
        fresh().await?
    } else {
        match results::latest().await {
            Ok(results) => results,
            // Sin base no hay últimas; las comprobaciones dirán que es ella la que falla.
            Err(error) => {
                laravel::report(error);
                results::run().await?
            }
        }
    };

    Ok(Json(json!({
        "finishedAt": results.last().map(|result| result.ended_at.as_second()),
        "checkResults": results.iter().map(|result| json!({
            "name": result.check_name,
            "label": result.check_label,
            "notificationMessage": result.notification_message,
            "shortSummary": result.short_summary,
            "status": result.status,
            "meta": result.meta,
        })).collect::<Vec<_>>(),
    })))
}

async fn fresh() -> laravel::Result<Vec<CheckResult>> {
    let report = results::refresh().await?;

    if let Some(error) = report.not_stored {
        laravel::report(error);
    }

    Ok(report.results)
}

/// Se comparan los hashes, que miden lo mismo, para no revelar tampoco la longitud del token.
fn authorized(given: Option<&str>) -> bool {
    let config = HealthConfig::current();

    match (config.token(), given) {
        (Some(expected), Some(given)) => Sha256::digest(expected).ct_eq(&Sha256::digest(given)).into(),
        _ => false,
    }
}
