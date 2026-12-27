use std::fmt;

use laravel::config::Section;

/// La configuración de las comprobaciones. Cada campo se puede cambiar en `with_config` con
/// `config.section_mut::<HealthConfig>()`.
#[derive(Clone, Section)]
pub struct HealthConfig {
    /// Apagada no existen la ruta, los comandos ni la agenda.
    #[env("HEALTH_ENABLED", default = true)]
    pub enabled: bool,
    /// Lo que un monitor manda en `X-Secret-Token` a `/health/json`. Sin él, esa ruta responde 403.
    #[env("HEALTH_SECRET_TOKEN")]
    pub secret_token: Option<String>,
    /// A quién se avisa cuando algo no va bien. Sin él, no se avisa.
    #[env("HEALTH_NOTIFICATION_MAIL")]
    pub notification_mail: Option<String>,
    /// Cada cuánto se repite el aviso, como mucho.
    #[env("HEALTH_ALERT_EVERY_MINUTES", default = 60)]
    pub alert_every_minutes: u32,
    /// Dónde se apunta el último aviso, relativo a la raíz de la aplicación. Limita los avisos de este
    /// servidor cuando la caché no responde.
    #[env("HEALTH_ALERT_FILE", default = "storage/app/health-alert")]
    pub alert_file: String,
    /// Dirección que se visita con cada latido de la agenda: un servicio externo avisa si dejan de
    /// llegar, aunque se haya caído el servidor entero.
    #[env("SCHEDULE_HEARTBEAT_URL")]
    pub schedule_heartbeat_url: Option<String>,
    /// Lo que puede tardar una comprobación. Corren a la vez, cada minuto: déjalo muy por debajo de 60.
    #[env("HEALTH_CHECK_TIMEOUT_SECONDS", default = 10)]
    pub check_timeout_seconds: u32,
    #[env("HEALTH_HISTORY_DAYS", default = 5)]
    pub history_days: u32,
    #[env("HEALTH_DISK_WARNING_PERCENT", default = 70)]
    pub disk_warning_percent: u64,
    #[env("HEALTH_DISK_FAILURE_PERCENT", default = 90)]
    pub disk_failure_percent: u64,
}

impl HealthConfig {
    pub(crate) fn token(&self) -> Option<&str> {
        filled(self.secret_token.as_deref())
    }

    pub(crate) fn recipient(&self) -> Option<&str> {
        filled(self.notification_mail.as_deref())
    }

    pub(crate) fn heartbeat_url(&self) -> Option<&str> {
        filled(self.schedule_heartbeat_url.as_deref())
    }

    pub(crate) fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }
}

/// Sin el token ni la dirección del latido, que quien la conozca puede visitar.
impl fmt::Debug for HealthConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HealthConfig")
            .field("enabled", &self.enabled)
            .field("has_secret_token", &self.token().is_some())
            .field("notification_mail", &self.notification_mail)
            .finish_non_exhaustive()
    }
}

fn filled(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}
