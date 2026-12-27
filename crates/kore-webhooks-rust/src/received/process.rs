use laravel::db::{self, Builder, Condition};
use laravel::event::Event;
use laravel::model::update;
use laravel::queue::Queueable;
use laravel::str::{self, Uuid};
use laravel::task;
use laravel::time::{Timestamp, ToSpan};

use super::Sources;
use crate::config::Webhooks;
use crate::models::{ReceivedStatus, ReceivedWebhook};
use crate::retry::{RetryOutcome, attempts_ran_out, lease, next_attempt, shorten};

/// Hay un webhook recibido por procesar.
#[derive(Event, Queueable)]
pub struct ReceivedWebhookQueued {
    pub id: u64,
}

/// Como en los envíos, si la cola no responde lo recoge el barrido: ya está guardado, y al emisor
/// se le puede contestar que sí.
pub async fn announce(id: u64) -> laravel::Result<()> {
    db::after_commit(async move || {
        if let Err(error) = (ReceivedWebhookQueued { id }).dispatch().await {
            tracing::error!(id, %error, "No se pudo encolar el webhook recibido; lo procesará el barrido");
        }

        Ok(())
    })
    .await
}

/// Procesa una fila una vez y anota el resultado.
pub async fn process(id: u64) -> laravel::Result<()> {
    let Some(claim) = claim(id).await? else {
        return Ok(());
    };

    let Some(webhook) = claimed(id, claim).first().await? else {
        return Ok(());
    };

    if let Err(error) = run(&webhook, claim).await {
        fail(&webhook, claim, &error).await?;
    }

    Ok(())
}

/// El intento se cuenta al reservar: un webhook que tumba el proceso también agota los suyos.
async fn claim(id: u64) -> laravel::Result<Option<Uuid>> {
    let claim = str::uuid();
    let until = lease(laravel::config().section::<Webhooks>().process_timeout);

    let claimed = update!(ReceivedWebhook::query()
        .filter(ReceivedWebhook::id.eq(id))
        .filter(ReceivedWebhook::is_due()) {
        attempts += 1,
        claim: claim,
        next_attempt_at: until,
    })
    .await?;

    Ok((claimed == 1).then_some(claim))
}

fn claimed(id: u64, claim: Uuid) -> Builder<ReceivedWebhook> {
    ReceivedWebhook::query()
        .filter(ReceivedWebhook::id.eq(id))
        .filter(ReceivedWebhook::claim.eq(claim))
        .filter(ReceivedWebhook::status.is_in(ReceivedStatus::OPEN))
}

async fn run(webhook: &ReceivedWebhook, claim: Uuid) -> laravel::Result<()> {
    let config = laravel::config();
    let config = config.section::<Webhooks>();

    // Sólo se pasa del tope si el proceso murió en el último intento...
    if u32::from(webhook.attempts) > config.max_attempts.max(1) {
        return Err(laravel::Error::msg("El último intento se interrumpió sin terminar."));
    }

    let sources = laravel::resolve::<Sources>().await?;
    let Some(sender) = sources.find(&webhook.source) else {
        return Err(laravel::Error::msg(format!(
            "El emisor «{}» ya no está registrado.",
            webhook.source
        )));
    };

    let work = db::transaction(async |_| {
        sender.processor.process(webhook).await?;

        let saved = update!(claimed(webhook.id, claim) {
            status: ReceivedStatus::Processed,
            claim: None::<Uuid>,
            next_attempt_at: None::<Timestamp>,
            processed_at: laravel::now(),
            last_error: None::<String>,
        })
        .await?;

        if saved == 0 {
            return Err(laravel::Error::msg("Se perdió la reserva mientras se procesaba."));
        }

        Ok(())
    });

    task::timeout(config.process_timeout, work).await?
}

/// Si la transacción ya se confirmó y lo que falló vino después, la reserva no existe y aquí no
/// cambia nada: el webhook sigue procesado.
async fn fail(webhook: &ReceivedWebhook, claim: Uuid, error: &laravel::Error) -> laravel::Result<()> {
    let config = laravel::config();
    let config = config.section::<Webhooks>();
    let closes = attempts_ran_out(config, webhook.attempts);

    tracing::error!(id = webhook.id, source = webhook.source, closes, %error, "Falló un webhook recibido");

    update!(claimed(webhook.id, claim) {
        status: if closes {
            ReceivedStatus::Exhausted
        } else {
            ReceivedStatus::Failed
        },
        claim: None::<Uuid>,
        next_attempt_at: (!closes).then(|| next_attempt(config, webhook.attempts, None)),
        last_error: shorten(&error.to_string()),
    })
    .await?;

    Ok(())
}

/// Vuelve a encolar un webhook recibido que no se llegó a procesar, con todos sus intentos.
///
/// # Errors
///
/// Si falla la base de datos o el webhook ya no existe.
pub async fn reprocess(webhook: &ReceivedWebhook) -> laravel::Result<RetryOutcome> {
    let free = ReceivedWebhook::claim.is_null() | ReceivedWebhook::next_attempt_at.le(laravel::now());

    let queued = update!(ReceivedWebhook::query()
        .filter(ReceivedWebhook::id.eq(webhook.id))
        .filter(ReceivedWebhook::status.ne(ReceivedStatus::Processed))
        .filter(free) {
        attempts: 0_u16,
        status: ReceivedStatus::Pending,
        claim: None::<Uuid>,
        next_attempt_at: None::<Timestamp>,
    })
    .await?;

    if queued == 0 {
        let current = ReceivedWebhook::find_or_fail(webhook.id).await?;

        return Ok(if current.status == ReceivedStatus::Processed {
            RetryOutcome::AlreadyDone
        } else {
            RetryOutcome::InProgress
        });
    }

    announce(webhook.id).await?;

    Ok(RetryOutcome::Queued)
}

pub fn prunable(days: u32) -> Condition {
    let cutoff = laravel::now() - (i64::from(days.max(1)) * 24).hours();

    ReceivedWebhook::status.is_in(ReceivedStatus::CLOSED) & ReceivedWebhook::created_at.lt(cutoff)
}
