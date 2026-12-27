//! Registro de quién cambió qué, en la tabla `activity_log`.
//!
//! Se registra [`AuditServiceProvider`], se pone [`RememberCauser`] en los grupos de rutas y cada
//! modelo se adopta con [`audited!`].

mod activity;
mod audited;
mod causer;
mod commands;
mod config;
mod provider;

pub use activity::Activity;
#[doc(hidden)]
pub use audited::__private;
pub use audited::Audited;
pub use causer::{AuditCauser, Causer, RememberCauser, causer, causer_id, remember};
pub use config::AuditConfig;
pub use provider::AuditServiceProvider;
