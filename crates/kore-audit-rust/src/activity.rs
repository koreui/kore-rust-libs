use laravel::model::{create, model};
use laravel::time::Timestamp;
use serde_json::Value;

use crate::causer::Causer;
use crate::config::is_enabled;

/// Una línea de la auditoría: quién hizo qué y sobre qué.
#[model(table = "activity_log")]
pub struct Activity {
    pub id: u64,
    pub log_name: Option<String>,
    pub description: String,
    pub subject_type: Option<String>,
    pub subject_id: Option<u64>,
    pub event: Option<String>,
    pub causer_type: Option<String>,
    pub causer_id: Option<u64>,
    /// `attributes` con lo nuevo y `old` con lo anterior.
    pub attribute_changes: Option<Value>,
    pub properties: Option<Value>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Activity {
    /// Registra algo que no es el cambio de un modelo. Para el causante de la petición o del
    /// trabajo en curso, pasa [`causer()`](crate::causer()).
    pub async fn record(
        log_name: &str,
        description: &str,
        causer: Option<Causer>,
        properties: Value,
    ) -> laravel::Result<()> {
        if !is_enabled()? {
            return Ok(());
        }

        let (causer_type, causer_id) = Causer::columns(causer);

        create!(Self {
            log_name,
            description,
            causer_type,
            causer_id,
            properties,
        })
        .await?;

        Ok(())
    }
}
