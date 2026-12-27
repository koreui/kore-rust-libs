use std::num::ParseIntError;
use std::str::FromStr;

use laravel::config::Section;
use laravel::time::ExactDuration;

/// Configuración de los webhooks. La aplicación puede cambiarla con
/// `config.section_mut::<Webhooks>()`.
#[derive(Clone, Section)]
pub struct Webhooks {
    /// Apagado no hay comandos, agenda, entregas ni recepción. Las tablas existen siempre.
    #[env("WEBHOOKS_ENABLED", default = false)]
    pub enabled: bool,
    /// Plazo para que el receptor conteste, conexión incluida. Entre 1 y 240 segundos.
    #[env("WEBHOOKS_TIMEOUT", seconds, default = 10)]
    pub timeout: ExactDuration,
    #[env("WEBHOOKS_CONNECT_TIMEOUT", seconds, default = 5)]
    pub connect_timeout: ExactDuration,
    /// Intentos totales, contando el primero, de cada entrega y de cada webhook recibido.
    #[env("WEBHOOKS_MAX_ATTEMPTS", default = 6)]
    pub max_attempts: u32,
    /// Porcentaje de la espera que se le suma al azar, para que los reintentos no salgan a la vez.
    #[env("WEBHOOKS_RETRY_JITTER", default = 20)]
    pub retry_jitter: u32,
    /// Tope de lo que un receptor puede aplazar el reintento con `Retry-After`.
    #[env("WEBHOOKS_RETRY_AFTER_MAX", seconds, default = 43_200)]
    pub retry_after_max: ExactDuration,
    /// Respuestas HTTP que cierran la entrega sin más intentos.
    #[env("WEBHOOKS_NO_RETRY_STATUSES", default = StatusList(vec![410]))]
    pub no_retry_statuses: StatusList,
    /// Cuántas filas vencidas recoge cada barrido.
    #[env("WEBHOOKS_DISPATCH_BATCH", default = 100)]
    pub dispatch_batch: u64,
    /// Cuántos destinos atiende a la vez un barrido. Cada destino recibe de una en una.
    #[env("WEBHOOKS_DISPATCH_CONCURRENCY", default = 10)]
    pub dispatch_concurrency: usize,
    /// Días que se guardan las filas cerradas, enviadas y recibidas.
    #[env("WEBHOOKS_PRUNE_DAYS", default = 30)]
    pub prune_after_days: u32,
    /// Ventana de la firma, en segundos y en los dos sentidos.
    #[env("WEBHOOKS_TOLERANCE", default = 300)]
    pub tolerance_seconds: u64,
    /// Secreto de `webhook_signed`. Sin él, el middleware responde 404.
    #[env("WEBHOOKS_INBOUND_SECRET")]
    pub inbound_secret: Option<String>,
    /// Plazo de la aplicación para procesar un webhook recibido. Entre 1 y 240 segundos.
    #[env("WEBHOOKS_PROCESS_TIMEOUT", seconds, default = 60)]
    pub process_timeout: ExactDuration,
    /// No se aplica con `APP_ENV=local`.
    #[env("WEBHOOKS_REQUIRE_HTTPS", default = true)]
    pub require_https: bool,
    #[env("WEBHOOKS_ALLOW_PRIVATE_NETWORKS", default = false)]
    pub allow_private_networks: bool,
}

/// Segundos hasta cada reintento: 1 m, 5 m, 30 m, 2 h y 12 h. Si se acaba, se repite el último.
pub const BACKOFF: [i64; 5] = [60, 300, 1_800, 7_200, 43_200];

/// Caracteres de `last_error` que se guardan.
pub(crate) const ERROR_MAX_LENGTH: usize = 500;

pub(crate) const USER_AGENT: &str = "ferrum-webhooks/1";

/// Lo más que pueden durar un envío o un proceso: con esto caben en la reserva, en el trabajo de la
/// cola y en el candado de la agenda, que duran cinco minutos.
pub(crate) const MAX_TIMEOUT_SECONDS: i64 = 240;

/// Códigos HTTP separados por comas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusList(pub Vec<u16>);

impl FromStr for StatusList {
    type Err = ParseIntError;

    fn from_str(list: &str) -> Result<Self, Self::Err> {
        list.split(',')
            .map(str::trim)
            .filter(|status| !status.is_empty())
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map(Self)
    }
}
