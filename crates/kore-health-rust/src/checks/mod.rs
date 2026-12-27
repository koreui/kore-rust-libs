//! Comprobaciones listas para registrar. Las de siempre (`Database`, `Cache`, `UsedDiskSpace`,
//! `Schedule` y `Queue`) ya lo están; quítalas con [`HealthChecks::remove`](crate::HealthChecks::remove).

mod debug_mode;
mod defaults;
mod ping;
#[cfg(feature = "redis")]
mod redis;

pub use debug_mode::DebugMode;
pub(crate) use defaults::{Cache, Database, UsedDiskSpace};
pub use ping::Ping;
#[cfg(feature = "redis")]
pub use redis::Redis;
