//! Comprobaciones de la instalación: qué funciona, qué no y a quién avisar.
//!
//! Registra [`HealthServiceProvider`] y añade las comprobaciones de tu proyecto en `with_services`:
//!
//! ```no_run
//! use async_trait::async_trait;
//! use ferrum_health::{Check, HealthServiceProvider, Outcome, RegistersHealthChecks};
//! use laravel::Application;
//!
//! struct Licencia;
//!
//! #[async_trait]
//! impl Check for Licencia {
//!     fn name(&self) -> &str {
//!         "Licencia"
//!     }
//!
//!     fn label(&self) -> String {
//!         "Licencia".into()
//!     }
//!
//!     async fn run(&self) -> laravel::Result<Outcome> {
//!         Ok(Outcome::warning("Caduca", "La licencia caduca en tres días."))
//!     }
//! }
//!
//! Application::configure()
//!     .with_providers(|providers| {
//!         providers.add(HealthServiceProvider);
//!     })
//!     .with_services(|app| {
//!         app.health_checks().add(Licencia);
//!     });
//! ```

mod alert;
mod check;
pub mod checks;
mod commands;
mod config;
mod endpoint;
mod heartbeat;
mod model;
mod provider;
mod results;
mod silence;

pub use alert::HealthAlert;
pub use check::{Check, HealthChecks, Outcome, RegistersHealthChecks};
pub use config::HealthConfig;
pub use endpoint::json;
pub use model::{HealthCheckResult, HealthStatus};
pub use provider::HealthServiceProvider;
pub use results::{CheckResult, Report, latest, refresh};
