use async_trait::async_trait;
use laravel::db::{self, Json, col};
use laravel::model::create;
use laravel::str;
use serde_json::Value;

use crate::catalog::Catalog;
use crate::events::WebhookDeliveryQueued;
use crate::models::{DeliveryStatus, WebhookDelivery, WebhookEndpoint};

/// Encola la entrega de un evento a los endpoints suscritos.
///
/// Se resuelve del contenedor, y sólo existe con los webhooks encendidos. Llámalo dentro de la
/// `db::transaction` que cambia los datos: las entregas se confirman o se revierten con ella.
#[async_trait]
pub trait WebhookPublisher: Send + Sync {
    /// # Errors
    ///
    /// [`UnknownEvent`](crate::UnknownEvent) si el evento no está en el catálogo, o el error de la
    /// base de datos.
    async fn publish(&self, event: &str, payload: Value) -> laravel::Result<()>;
}

/// Escribe una fila por endpoint activo y suscrito. Un endpoint apagado no acumula cola.
pub(crate) struct OutboxWebhookPublisher {
    pub catalog: Catalog,
}

/// Lo justo para decidir a quién se le manda: el secreto no hace falta hasta el envío.
#[derive(db::FromRow)]
struct Subscriber {
    id: u64,
    subscribed_events: Json<Vec<String>>,
}

#[async_trait]
impl WebhookPublisher for OutboxWebhookPublisher {
    async fn publish(&self, event: &str, payload: Value) -> laravel::Result<()> {
        self.catalog.ensure(event)?;

        // Fuera de otra transacción, o se escriben las filas de todos o la de ninguno...
        db::transaction(async |_| {
            let subscribers: Vec<Subscriber> = db::table("webhook_endpoints")
                .filter(col("active").eq(true))
                .select(["id", "subscribed_events"])
                .order_by(col("id").asc())
                .get()
                .await?;

            for subscriber in &subscribers {
                if !WebhookEndpoint::includes(&subscriber.subscribed_events, event) {
                    continue;
                }

                let delivery = create!(WebhookDelivery {
                    uuid: str::uuid(),
                    endpoint_id: subscriber.id,
                    event,
                    payload: payload.clone(),
                    status: DeliveryStatus::Pending,
                })
                .await?;

                announce(delivery.id, delivery.event).await?;
            }

            Ok(())
        })
        .await
    }
}

/// Avisa a la cola al confirmar. Si la cola no responde se anota y ya está: la fila está guardada y
/// la recoge `webhooks:dispatch`, así que no es un fallo de quien publicó.
pub(crate) async fn announce(delivery_id: u64, event: String) -> laravel::Result<()> {
    db::after_commit(async move || {
        if let Err(error) = (WebhookDeliveryQueued { delivery_id, event }).dispatch().await {
            tracing::error!(delivery_id, %error, "No se pudo encolar el webhook; lo enviará el barrido");
        }

        Ok(())
    })
    .await
}
