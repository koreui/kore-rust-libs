use std::time::{Duration, Instant};

use laravel::{db, task};

use crate::config::Webhooks;

/// Una pasada deja de empezar trabajo a los 45 segundos: la siguiente vuelve a repartir los turnos
/// entre todos los destinos.
const PASS: Duration = Duration::from_secs(45);

#[derive(Clone, Copy)]
pub enum Queue {
    Deliveries,
    Received,
}

#[derive(db::FromRow)]
pub struct Due {
    id: u64,
    lane: String,
}

#[derive(Clone, Copy, Default)]
pub struct Tally {
    pub attempted: usize,
    /// Los que no se pudieron ni intentar, por un fallo de aquí y no del otro lado.
    pub errors: usize,
}

/// Lo vencido, repartido: la primera fila de cada destino, luego la segunda de cada uno... Así un
/// destino con miles de filas atrasadas no llena el lote.
pub async fn due(queue: Queue, limit: u64) -> laravel::Result<Vec<Due>> {
    let now = laravel::now().timestamp();
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);

    match queue {
        Queue::Deliveries => {
            db::query!(
                "SELECT id, lane FROM (
                    SELECT id, endpoint_id::text AS lane, next_attempt_at,
                        row_number() OVER (PARTITION BY endpoint_id ORDER BY next_attempt_at NULLS FIRST, id) AS turn
                    FROM webhook_deliveries
                    WHERE status IN ('pending', 'failed') AND (next_attempt_at IS NULL OR next_attempt_at <= {now})
                ) AS due
                ORDER BY turn, next_attempt_at NULLS FIRST, id
                LIMIT {limit}"
            )
            .select_as()
            .await
        }
        Queue::Received => {
            db::query!(
                "SELECT id, lane FROM (
                    SELECT id, source AS lane, next_attempt_at,
                        row_number() OVER (PARTITION BY source ORDER BY next_attempt_at NULLS FIRST, id) AS turn
                    FROM received_webhooks
                    WHERE status IN ('pending', 'failed') AND (next_attempt_at IS NULL OR next_attempt_at <= {now})
                ) AS due
                ORDER BY turn, next_attempt_at NULLS FIRST, id
                LIMIT {limit}"
            )
            .select_as()
            .await
        }
    }
}

/// Atiende varios destinos a la vez y las filas de cada uno en orden: uno caído ocupa un solo
/// hueco. Un error con una fila no para a las demás.
pub async fn run(due: Vec<Due>, attempt: impl AsyncFn(u64) -> laravel::Result<()>) -> laravel::Result<Tally> {
    let concurrency = laravel::config().section::<Webhooks>().dispatch_concurrency.max(1);
    let started = Instant::now();
    let mut lanes: Vec<Vec<Due>> = Vec::new();

    for row in due {
        match lanes.iter_mut().find(|lane| lane[0].lane == row.lane) {
            Some(lane) => lane.push(row),
            None => lanes.push(vec![row]),
        }
    }

    let tallies = task::map(lanes, concurrency, async |lane| {
        let mut tally = Tally::default();

        for row in lane {
            if started.elapsed() >= PASS {
                break;
            }

            tally.attempted += 1;

            if let Err(error) = attempt(row.id).await {
                tally.errors += 1;
                tracing::error!(id = row.id, %error, "El barrido no pudo atender un webhook");
            }
        }

        Ok::<_, laravel::Error>(tally)
    })
    .await?;

    Ok(tallies.into_iter().fold(Tally::default(), |total, tally| Tally {
        attempted: total.attempted + tally.attempted,
        errors: total.errors + tally.errors,
    }))
}
