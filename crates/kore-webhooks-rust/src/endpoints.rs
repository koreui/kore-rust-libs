//! Alta, edición y rotación del secreto de un endpoint: las acciones de una pantalla.

use laravel::model::{create, update};
use laravel::str;

use crate::WebhookEndpoint;
use crate::catalog::Catalog;
use crate::target::check;

/// Lo que se elige de un endpoint. El secreto lo genera siempre la librería.
#[derive(Clone, Debug)]
pub struct EndpointData {
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub active: bool,
}

/// Da de alta un endpoint. El secreto se lee una vez con `endpoint.secret.reveal()`.
///
/// # Errors
///
/// [`Rejection`](crate::Rejection) si el destino no se admite y [`UnknownEvent`](crate::UnknownEvent)
/// si un evento no está en el catálogo; ambos se distinguen con `downcast_ref`.
pub async fn create(data: EndpointData, created_by: Option<u64>) -> laravel::Result<WebhookEndpoint> {
    ensure_events(&data.events).await?;
    check(&data.url).await?;

    create!(WebhookEndpoint {
        uuid: str::uuid(),
        name: data.name,
        url: data.url,
        secret: WebhookEndpoint::generate_secret(),
        subscribed_events: data.events,
        active: data.active,
        created_by,
    })
    .await
}

/// Cambia un endpoint sin tocar su secreto. El destino se comprueba si cambió.
///
/// # Errors
///
/// Los mismos que [`create`].
pub async fn update(mut endpoint: WebhookEndpoint, data: EndpointData) -> laravel::Result<WebhookEndpoint> {
    ensure_events(&data.events).await?;

    if endpoint.url != data.url {
        check(&data.url).await?;
    }

    update!(endpoint {
        name: data.name,
        url: data.url,
        subscribed_events: data.events,
        active: data.active,
    })
    .await?;

    Ok(endpoint)
}

/// Sin periodo de gracia: se rota cuando la clave anterior se considera comprometida.
pub async fn rotate_secret(mut endpoint: WebhookEndpoint) -> laravel::Result<WebhookEndpoint> {
    update!(endpoint {
        secret: WebhookEndpoint::generate_secret()
    })
    .await?;

    Ok(endpoint)
}

async fn ensure_events(events: &[String]) -> laravel::Result<()> {
    let catalog = laravel::resolve::<Catalog>().await?;

    for event in events {
        catalog.ensure_subscribable(event)?;
    }

    Ok(())
}
