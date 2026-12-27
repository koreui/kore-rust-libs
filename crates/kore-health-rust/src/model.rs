use laravel::model::model;
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Warning,
    Failed,
    /// La comprobación no llegó a terminar.
    Crashed,
}

impl HealthStatus {
    pub const fn is_failure(self) -> bool {
        matches!(self, Self::Failed | Self::Crashed)
    }
}

/// Una fila del historial. Las de una misma pasada comparten `batch`.
#[model(table = "health_check_result_history_items")]
pub struct HealthCheckResult {
    pub id: u64,
    pub check_name: String,
    pub check_label: String,
    pub status: HealthStatus,
    pub notification_message: String,
    pub short_summary: String,
    pub meta: Value,
    pub batch: Uuid,
    pub ended_at: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
