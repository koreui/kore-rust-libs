use laravel::db::Condition;
use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::prelude::*;
use laravel::str::{self, Uuid};
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::WebhookEndpoint;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    /// Sin intentar, o reencolada a mano.
    Pending,
    /// Falló y tiene un reintento programado.
    Failed,
    Delivered,
    /// Agotó los intentos. Sólo sale de aquí con un reintento manual.
    Exhausted,
}

impl DeliveryStatus {
    pub const ALL: [Self; 4] = [Self::Pending, Self::Failed, Self::Delivered, Self::Exhausted];
    /// Siguen en juego: las recoge `webhooks:dispatch`.
    pub const OPEN: [Self; 2] = [Self::Pending, Self::Failed];
    /// Cerradas: se las puede llevar `webhooks:prune`.
    pub const CLOSED: [Self; 2] = [Self::Delivered, Self::Exhausted];

    pub fn is_open(self) -> bool {
        Self::OPEN.contains(&self)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pendiente",
            Self::Failed => "Reintentando",
            Self::Delivered => "Entregado",
            Self::Exhausted => "Agotado",
        }
    }
}

/// Una fila del outbox: un evento para un endpoint, con el cuerpo congelado al publicarlo.
#[model(route_key = "uuid")]
pub struct WebhookDelivery {
    #[serde(skip)]
    pub id: u64,
    /// Viaja en `X-Kore-Delivery` y no cambia entre reintentos: el receptor descarta con él los
    /// duplicados.
    pub uuid: Uuid,
    #[serde(skip)]
    pub endpoint_id: u64,
    pub event: String,
    pub payload: Value,
    #[default]
    pub attempts: u16,
    #[default]
    pub status: DeliveryStatus,
    /// Quién la está enviando. Con una reserva, `next_attempt_at` es cuándo vence.
    #[serde(skip)]
    pub claim: Option<Uuid>,
    /// Sin fecha, le toca ya.
    pub next_attempt_at: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
    pub last_error: Option<String>,
    pub response_status: Option<u16>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub endpoint: BelongsTo<WebhookEndpoint>,
}

impl WebhookDelivery {
    pub fn is_due() -> Condition {
        Self::status.is_in(DeliveryStatus::OPEN)
            & (Self::next_attempt_at.is_null() | Self::next_attempt_at.le(laravel::now()))
    }
}

#[factory(WebhookDelivery)]
pub struct WebhookDeliveryFactory;

impl WebhookDeliveryFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<WebhookDelivery> {
        create!(WebhookDelivery {
            uuid: str::uuid(),
            endpoint: WebhookEndpoint::factory(),
            event: "tests.event.happened",
            payload: json!({ "user": { "id": 1 } }),
            status: DeliveryStatus::Pending,
            next_attempt_at: laravel::now(),
        })
    }

    pub fn delivered(self, days_ago: i64) -> Self {
        self.state(move |delivery, _| {
            let then = (laravel::now() - (days_ago * 24).hours()).timestamp();

            delivery
                .status(DeliveryStatus::Delivered)
                .attempts(1_u16)
                .next_attempt_at(None::<Timestamp>)
                .delivered_at(then)
                .response_status(200_u16)
                .created_at(then)
        })
    }

    pub fn exhausted(self, days_ago: i64) -> Self {
        self.state(move |delivery, _| {
            delivery
                .status(DeliveryStatus::Exhausted)
                .attempts(6_u16)
                .next_attempt_at(None::<Timestamp>)
                .last_error("HTTP 500")
                .response_status(500_u16)
                .created_at(laravel::now() - (days_ago * 24).hours())
        })
    }

    pub fn retrying_in(self, seconds: i64) -> Self {
        self.state(move |delivery, _| {
            delivery
                .status(DeliveryStatus::Failed)
                .attempts(1_u16)
                .next_attempt_at(laravel::now() + seconds.seconds())
                .last_error("HTTP 503")
                .response_status(503_u16)
        })
    }
}
