use laravel::db::Condition;
use laravel::model::model;
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ReceivedStatus {
    /// Sin procesar.
    Pending,
    /// Falló y tiene un reintento programado.
    Failed,
    Processed,
    /// Agotó los intentos. Sólo sale de aquí con [`reprocess`](crate::reprocess).
    Exhausted,
}

impl ReceivedStatus {
    pub const OPEN: [Self; 2] = [Self::Pending, Self::Failed];
    pub const CLOSED: [Self; 2] = [Self::Processed, Self::Exhausted];
}

/// Un webhook recibido y verificado. `(source, external_id)` es único.
#[model]
pub struct ReceivedWebhook {
    pub id: u64,
    /// El nombre del emisor, como se registró en el proveedor.
    pub source: String,
    /// El `id` del cuerpo firmado, igual en todos los reintentos del emisor.
    pub external_id: String,
    pub event: String,
    /// El `data` del cuerpo.
    pub payload: Value,
    #[default]
    pub attempts: u16,
    #[default]
    pub status: ReceivedStatus,
    #[serde(skip)]
    pub claim: Option<Uuid>,
    pub next_attempt_at: Option<Timestamp>,
    pub processed_at: Option<Timestamp>,
    pub last_error: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ReceivedWebhook {
    pub(crate) fn is_due() -> Condition {
        Self::status.is_in(ReceivedStatus::OPEN)
            & (Self::next_attempt_at.is_null() | Self::next_attempt_at.le(laravel::now()))
    }
}
