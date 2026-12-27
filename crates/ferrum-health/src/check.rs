use std::sync::Arc;

use async_trait::async_trait;
use laravel::container::Registrar;
use serde_json::{Value, json};

use crate::model::HealthStatus;

/// Algo que se puede comprobar. Corre cada minuto, a la vez que las demás y con un límite de tiempo.
#[async_trait]
pub trait Check: Send + Sync {
    /// La identifica en el historial y en `/health/json`. No la cambies ni la traduzcas.
    fn name(&self) -> &str;

    /// Cómo se llama para las personas, en el idioma actual.
    fn label(&self) -> String;

    /// Un error, un pánico o pasarse de tiempo cuentan como [`HealthStatus::Crashed`]. El mensaje se
    /// manda por correo: que no lleve secretos.
    async fn run(&self) -> laravel::Result<Outcome>;
}

/// Cómo fue una comprobación.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub status: HealthStatus,
    /// Un par de palabras o una cifra.
    pub summary: String,
    /// Qué pasa o qué hacer. Vacío si todo va bien.
    pub message: String,
    /// Datos para un monitor.
    pub meta: Value,
}

impl Outcome {
    pub fn ok(summary: impl Into<String>) -> Self {
        Self::new(HealthStatus::Ok, summary, "")
    }

    /// Conviene mirarlo, pero todavía funciona.
    pub fn warning(summary: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(HealthStatus::Warning, summary, message)
    }

    pub fn failed(summary: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(HealthStatus::Failed, summary, message)
    }

    #[must_use]
    pub fn meta(mut self, meta: Value) -> Self {
        self.meta = meta;
        self
    }

    pub(crate) fn new(status: HealthStatus, summary: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            summary: summary.into(),
            message: message.into(),
            meta: json!({}),
        }
    }
}

/// Las comprobaciones registradas, en el orden en que se enseñan.
#[derive(Default)]
pub struct HealthChecks {
    checks: Vec<Arc<dyn Check>>,
}

impl HealthChecks {
    /// Añade una comprobación. Si ya hay otra con ese nombre, ocupa su lugar.
    pub fn add(&mut self, check: impl Check + 'static) -> &mut Self {
        let check: Arc<dyn Check> = Arc::new(check);

        match self.checks.iter_mut().find(|existing| existing.name() == check.name()) {
            Some(existing) => *existing = check,
            None => self.checks.push(check),
        }

        self
    }

    /// Quita una comprobación por su nombre.
    pub fn remove(&mut self, name: &str) -> &mut Self {
        self.checks.retain(|check| check.name() != name);
        self
    }

    /// Las de la librería no pisan las que otro proveedor registró antes.
    pub(crate) fn add_default(&mut self, check: impl Check + 'static) -> &mut Self {
        if self.checks.iter().any(|existing| existing.name() == check.name()) {
            return self;
        }

        self.add(check)
    }

    pub(crate) fn all(&self) -> Vec<Arc<dyn Check>> {
        self.checks.clone()
    }
}

/// Da acceso a las comprobaciones desde `with_services` o desde el `register` de un proveedor.
pub trait RegistersHealthChecks {
    fn health_checks(&mut self) -> &mut HealthChecks;
}

impl RegistersHealthChecks for Registrar {
    fn health_checks(&mut self) -> &mut HealthChecks {
        self.builder()
    }
}
