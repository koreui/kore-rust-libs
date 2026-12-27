use laravel::lang;
use laravel::model::{FoundOrCreated, create};
use laravel::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::Sources;
use super::process::announce;
use crate::config::Webhooks;
use crate::models::{ReceivedStatus, ReceivedWebhook};
use crate::signature::authenticate;

/// El identificador sale del cuerpo y no de `X-Kore-Delivery`: la firma no cubre las cabeceras, y
/// quien repitiera la petición con otra se saltaría el control de repetidos.
#[derive(Deserialize)]
struct Envelope {
    id: String,
    event: String,
    #[serde(default)]
    data: Value,
}

impl Envelope {
    fn is_storable(&self) -> bool {
        [&self.id, &self.event]
            .into_iter()
            .all(|text| !text.is_empty() && text.chars().count() <= 255 && !text.contains('\0'))
    }
}

/// Recibe un webhook, lo guarda y lo deja en la cola. Móntalo en la aplicación, en el grupo `api`:
///
/// ```ignore
/// route.post("/hooks/{source}", ferrum_webhooks::receive);
/// ```
///
/// Responde 202 si es nuevo, 200 si ya se tenía, 401 si la firma no vale, 422 si el cuerpo no es un
/// webhook y 404 si el emisor no existe, no tiene secreto o los webhooks están apagados.
///
/// # Errors
///
/// Los estados anteriores, o 500 si no se pudo guardar: el emisor debe reintentarlo.
pub async fn receive(Params(source): Params<String>, request: Request) -> laravel::Result<StatusCode> {
    let config = laravel::config();
    let config = config.section::<Webhooks>();

    if !config.enabled {
        laravel::abort!(404);
    }

    let sources = laravel::resolve::<Sources>().await?;

    let Some(secret) = sources.find(&source).and_then(|sender| sender.secret.as_deref()) else {
        laravel::abort!(404);
    };

    authenticate(&request, secret, config.tolerance_seconds)?;

    let envelope = request
        .content()
        .and_then(|body| serde_json::from_slice::<Envelope>(body.as_ref()).ok())
        .filter(Envelope::is_storable);

    let Some(envelope) = envelope else {
        laravel::abort!(422, lang::get!("El cuerpo del webhook no tiene el formato esperado."));
    };

    let webhook = ReceivedWebhook::first_or_create(
        ReceivedWebhook::source.eq(source) & ReceivedWebhook::external_id.eq(envelope.id),
        create!(ReceivedWebhook {
            event: envelope.event,
            payload: envelope.data,
            status: ReceivedStatus::Pending,
            ..
        }),
    )
    .found_or_created()
    .await?;

    match webhook {
        FoundOrCreated::Created(webhook) => {
            announce(webhook.id).await?;

            Ok(StatusCode::ACCEPTED)
        }
        FoundOrCreated::Found(_) => Ok(StatusCode::OK),
    }
}
