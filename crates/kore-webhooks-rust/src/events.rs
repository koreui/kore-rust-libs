use laravel::event::Event;
use laravel::queue::Queueable;

/// Hay una entrega lista para salir. Se anuncia al confirmar la transacción que la escribió.
#[derive(Clone, Debug, Event, Queueable)]
pub struct WebhookDeliveryQueued {
    pub delivery_id: u64,
    pub event: String,
}

/// El receptor contestó con un 2xx.
#[derive(Clone, Debug, Event, Queueable)]
pub struct WebhookDelivered {
    pub delivery_id: u64,
    pub endpoint_id: u64,
    pub event: String,
    pub attempts: u16,
    pub response_status: u16,
}

/// La entrega se cerró sin llegar: agotó los intentos, el receptor contestó un estado que no se
/// reintenta o el endpoint estaba desactivado. No se anuncia en cada intento fallido.
#[derive(Clone, Debug, Event, Queueable)]
pub struct WebhookDeliveryFailed {
    pub delivery_id: u64,
    pub endpoint_id: u64,
    pub event: String,
    pub attempts: u16,
    pub response_status: Option<u16>,
    pub error: String,
}
