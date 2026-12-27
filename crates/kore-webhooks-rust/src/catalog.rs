use laravel::errors::Status;
use laravel::validation::{Field, RuleError, ValidationRule};
use serde::Serialize;

use crate::WebhookEndpoint;

/// Los eventos publicables que declaró la aplicación: `(nombre, descripción)`.
#[derive(Clone, Copy)]
pub(crate) struct Catalog(pub &'static [(&'static str, &'static str)]);

impl Catalog {
    pub fn ensure(self, event: &str) -> Result<(), UnknownEvent> {
        if self.0.iter().any(|(name, _)| *name == event) {
            Ok(())
        } else {
            Err(UnknownEvent(event.to_owned()))
        }
    }

    pub fn ensure_subscribable(self, event: &str) -> Result<(), UnknownEvent> {
        if event == WebhookEndpoint::ALL_EVENTS {
            return Ok(());
        }

        self.ensure(event)
    }
}

/// El evento no está en el catálogo que se pasó a `WebhooksServiceProvider`.
#[derive(Debug, thiserror::Error, Status)]
#[error("El evento «{0}» no está en el catálogo de webhooks.")]
#[status(422)]
pub struct UnknownEvent(pub String);

/// Regla de validación: un evento del catálogo, o el comodín.
pub struct KnownEvent;

impl ValidationRule for KnownEvent {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let catalog = laravel::resolve::<Catalog>().await?;
        let event = field.value.and_then(|value| value.as_str());

        if event.is_some_and(|event| catalog.ensure_subscribable(event).is_ok()) {
            return Ok(());
        }

        Err(field.reject("El evento elegido no está en el catálogo."))
    }
}

/// Una opción del formulario de suscripción.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct EventChoice {
    pub value: &'static str,
    pub label: &'static str,
}

/// El comodín y los eventos del catálogo, para el formulario.
pub async fn event_choices() -> laravel::Result<Vec<EventChoice>> {
    let catalog = laravel::resolve::<Catalog>().await?;
    let all = EventChoice {
        value: WebhookEndpoint::ALL_EVENTS,
        label: "Todos los eventos, incluidos los que se añadan más adelante",
    };

    Ok(std::iter::once(all)
        .chain(catalog.0.iter().map(|&(value, label)| EventChoice { value, label }))
        .collect())
}
