//! Webhooks firmados para Laravel Rust: bandeja de salida transaccional con reintentos, protección
//! SSRF, verificación de firmas y registro opcional de los webhooks recibidos.
//!
//! La aplicación registra [`WebhooksServiceProvider`] con su catálogo de eventos y publica con
//! [`WebhookPublisher`]. El README explica la configuración.

mod catalog;
mod commands;
mod config;
mod delivery;
pub mod endpoints;
mod events;
mod models;
mod provider;
mod publisher;
mod received;
mod retry;
mod signature;
mod sweep;
mod target;

pub use self::catalog::{EventChoice, KnownEvent, UnknownEvent, event_choices};
pub use self::config::{BACKOFF, StatusList, Webhooks};
pub use self::delivery::retry_delivery;
pub use self::events::{WebhookDelivered, WebhookDeliveryFailed, WebhookDeliveryQueued};
pub use self::models::{
    DeliveryStatus, ReceivedStatus, ReceivedWebhook, Secret, UnreadableSecret, WebhookDelivery, WebhookDeliveryFactory,
    WebhookEndpoint, WebhookEndpointFactory,
};
pub use self::provider::WebhooksServiceProvider;
pub use self::publisher::WebhookPublisher;
pub use self::received::{WebhookProcessor, receive, reprocess};
pub use self::retry::RetryOutcome;
pub use self::signature::{DELIVERY_HEADER, EVENT_HEADER, SIGNATURE_HEADER, Signature, sign, webhook_signed};
pub use self::target::{PublicEndpoint, Rejection};
