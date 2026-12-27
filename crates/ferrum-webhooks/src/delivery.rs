use laravel::db::{Builder, Condition};
use laravel::http::client::Error;
use laravel::model::update;
use laravel::str::{self, Uuid};
use laravel::time::{Timestamp, ToSpan};
use serde::Serialize;
use serde_json::Value;

use crate::config::Webhooks;
use crate::events::{WebhookDelivered, WebhookDeliveryFailed};
use crate::models::{DeliveryStatus, WebhookDelivery};
use crate::publisher::announce;
use crate::retry::{RetryOutcome, attempts_ran_out, lease, next_attempt, shorten};
use crate::signature::{DELIVERY_HEADER, EVENT_HEADER, SIGNATURE_HEADER, sign};
use crate::target::{WebhookClient, explain};

#[derive(Serialize)]
struct Envelope<'a> {
    id: String,
    event: &'a str,
    created_at: String,
    attempt: u16,
    data: &'a Value,
}

/// Lo único que interesa de la respuesta. El cuerpo no se lee: lo elige el receptor, y podría no
/// acabar nunca.
struct Answer {
    status: u16,
    successful: bool,
    retry_after: Option<String>,
}

struct Failure {
    error: String,
    status: Option<u16>,
    retry_after: Option<String>,
    /// No tiene sentido volver a intentarlo.
    closes: bool,
    /// Si llegó a intentarse.
    attempted: bool,
}

/// Intenta entregar una fila una vez y anota el resultado. Que el receptor falle no es un error
/// del trabajo: el reintento lo lleva `next_attempt_at`, no la cola.
pub(crate) async fn deliver(delivery_id: u64) -> laravel::Result<()> {
    let Some(claim) = claim(delivery_id).await? else {
        return Ok(());
    };

    let Some(delivery) = claimed(delivery_id, claim)
        .with(WebhookDelivery::endpoint)
        .first()
        .await?
    else {
        return Ok(());
    };

    if !delivery.endpoint.active {
        return fail(
            &delivery,
            claim,
            Failure {
                error: "El endpoint está desactivado.".into(),
                status: None,
                retry_after: None,
                closes: true,
                attempted: false,
            },
        )
        .await;
    }

    match send(&delivery).await {
        Ok(answer) if answer.successful => succeed(&delivery, claim, answer.status).await,
        Ok(answer) => {
            let closes = laravel::config()
                .section::<Webhooks>()
                .no_retry_statuses
                .0
                .contains(&answer.status);

            fail(
                &delivery,
                claim,
                Failure {
                    error: format!("HTTP {}", answer.status),
                    status: Some(answer.status),
                    retry_after: answer.retry_after,
                    closes,
                    attempted: true,
                },
            )
            .await
        }
        Err(error) => {
            fail(
                &delivery,
                claim,
                Failure {
                    error: describe(&error),
                    status: None,
                    retry_after: None,
                    closes: false,
                    attempted: true,
                },
            )
            .await
        }
    }
}

/// Reserva la fila antes de enviarla. La cola y el barrido pueden cogerla a la vez, y sólo uno la
/// encuentra vencida; si ese proceso muere a medias, la reserva vence y el barrido la reintenta.
async fn claim(delivery_id: u64) -> laravel::Result<Option<Uuid>> {
    let claim = str::uuid();
    let until = lease(laravel::config().section::<Webhooks>().timeout);

    let claimed = update!(WebhookDelivery::query()
        .filter(WebhookDelivery::id.eq(delivery_id))
        .filter(WebhookDelivery::is_due()) {
        claim: claim,
        next_attempt_at: until,
    })
    .await?;

    Ok((claimed == 1).then_some(claim))
}

/// La fila mientras la reserva siga siendo de quien pregunta. El resultado sólo se guarda a través
/// de aquí: quien llega tarde no pisa lo que ya anotó otro.
fn claimed(delivery_id: u64, claim: Uuid) -> Builder<WebhookDelivery> {
    WebhookDelivery::query()
        .filter(WebhookDelivery::id.eq(delivery_id))
        .filter(WebhookDelivery::claim.eq(claim))
        .filter(WebhookDelivery::status.is_in(DeliveryStatus::OPEN))
}

async fn send(delivery: &WebhookDelivery) -> laravel::Result<Answer> {
    let secret = delivery.endpoint.secret.reveal().inspect_err(|_| {
        tracing::error!(
            endpoint_id = delivery.endpoint_id,
            "No se pudo descifrar el secreto del endpoint"
        );
    })?;
    let client = laravel::resolve::<WebhookClient>().await?;
    let now = laravel::now().timestamp();

    // Se serializa una vez: se firma y se manda la misma cadena...
    let body = serde_json::to_string(&Envelope {
        id: delivery.uuid.to_string(),
        event: &delivery.event,
        created_at: delivery.created_at.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string(),
        attempt: delivery.attempts + 1,
        data: &delivery.payload,
    })?;
    let signature = sign(secret, now.as_second(), body.as_bytes())?;

    let response = client
        .post(&delivery.endpoint.url)?
        .header(SIGNATURE_HEADER, signature)
        .header(EVENT_HEADER, delivery.event.as_str())
        .header(DELIVERY_HEADER, delivery.uuid.to_string())
        .body(body, "application/json")
        .stream()
        .await?;

    Ok(Answer {
        status: response.status().as_u16(),
        successful: response.successful(),
        retry_after: response.header("retry-after").map(ToOwned::to_owned),
    })
}

fn describe(error: &laravel::Error) -> String {
    error
        .downcast_ref::<Error>()
        .map_or_else(|| error.to_string(), |error| explain(error))
}

async fn succeed(delivery: &WebhookDelivery, claim: Uuid, status: u16) -> laravel::Result<()> {
    let attempts = delivery.attempts + 1;

    let saved = update!(claimed(delivery.id, claim) {
        attempts,
        status: DeliveryStatus::Delivered,
        claim: None::<Uuid>,
        delivered_at: laravel::now(),
        next_attempt_at: None::<Timestamp>,
        last_error: None::<String>,
        response_status: status,
    })
    .await?;

    if saved == 0 {
        warn_late(delivery.id);

        return Ok(());
    }

    let event = WebhookDelivered {
        delivery_id: delivery.id,
        endpoint_id: delivery.endpoint_id,
        event: delivery.event.clone(),
        attempts,
        response_status: status,
    };

    report_listener(delivery.id, event.dispatch().await);

    Ok(())
}

async fn fail(delivery: &WebhookDelivery, claim: Uuid, failure: Failure) -> laravel::Result<()> {
    let config = laravel::config();
    let config = config.section::<Webhooks>();
    let attempts = delivery.attempts + u16::from(failure.attempted);
    let closes = failure.closes || attempts_ran_out(config, attempts);
    let error = shorten(&failure.error);

    let saved = update!(claimed(delivery.id, claim) {
        attempts,
        status: if closes {
            DeliveryStatus::Exhausted
        } else {
            DeliveryStatus::Failed
        },
        claim: None::<Uuid>,
        next_attempt_at: (!closes).then(|| next_attempt(config, attempts, failure.retry_after.as_deref())),
        last_error: error.clone(),
        response_status: failure.status,
    })
    .await?;

    if saved == 0 {
        warn_late(delivery.id);

        return Ok(());
    }

    if closes {
        let event = WebhookDeliveryFailed {
            delivery_id: delivery.id,
            endpoint_id: delivery.endpoint_id,
            event: delivery.event.clone(),
            attempts,
            response_status: failure.status,
            error,
        };

        report_listener(delivery.id, event.dispatch().await);
    }

    Ok(())
}

fn warn_late(delivery_id: u64) {
    tracing::warn!(
        delivery_id,
        "El envío terminó con la reserva perdida; se descarta su resultado"
    );
}

/// El resultado ya está guardado: que falle un listener de la aplicación no cambia la entrega.
fn report_listener(delivery_id: u64, outcome: laravel::Result<()>) {
    if let Err(error) = outcome {
        tracing::error!(delivery_id, %error, "Falló un listener del resultado de un webhook");
    }
}

/// Reencola a mano una entrega y le devuelve todos sus intentos.
///
/// # Errors
///
/// Si falla la base de datos o la entrega ya no existe.
pub async fn retry_delivery(delivery: &WebhookDelivery) -> laravel::Result<RetryOutcome> {
    let free = WebhookDelivery::claim.is_null() | WebhookDelivery::next_attempt_at.le(laravel::now());

    let queued = update!(WebhookDelivery::query()
        .filter(WebhookDelivery::id.eq(delivery.id))
        .filter(WebhookDelivery::status.ne(DeliveryStatus::Delivered))
        .filter(free) {
        attempts: 0_u16,
        status: DeliveryStatus::Pending,
        claim: None::<Uuid>,
        next_attempt_at: None::<Timestamp>,
        response_status: None::<u16>,
    })
    .await?;

    if queued == 0 {
        let current = WebhookDelivery::find_or_fail(delivery.id).await?;

        return Ok(if current.status == DeliveryStatus::Delivered {
            RetryOutcome::AlreadyDone
        } else {
            RetryOutcome::InProgress
        });
    }

    announce(delivery.id, delivery.event.clone()).await?;

    Ok(RetryOutcome::Queued)
}

/// Las entregas cerradas que pasaron el plazo. Lo que sigue en juego no caduca.
pub(crate) fn prunable(days: u32) -> Condition {
    let cutoff = laravel::now() - (i64::from(days.max(1)) * 24).hours();

    WebhookDelivery::status.is_in(DeliveryStatus::CLOSED) & WebhookDelivery::created_at.lt(cutoff)
}
