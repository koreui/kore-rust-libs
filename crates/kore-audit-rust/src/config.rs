use laravel::config::Section;

/// Se cambia desde la aplicación con `config.section_mut::<AuditConfig>()`.
#[derive(Debug, Clone, Section)]
pub struct AuditConfig {
    /// Apagada no se registra nada, ni hay comando ni agenda.
    #[env("AUDIT_ENABLED", default = true)]
    pub enabled: bool,
    /// Días que conserva `activitylog:clean` si no se le dice otra cosa.
    #[env("AUDIT_RETENTION_DAYS", default = 365)]
    pub retention_days: u32,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ConfigError {
    #[error("falta registrar `AuditServiceProvider` en `with_providers`")]
    MissingProvider,
    #[error("AUDIT_RETENTION_DAYS tiene que ser al menos 1")]
    Retention,
}

pub(crate) fn is_enabled() -> laravel::Result<bool> {
    let config = laravel::config();
    let config = config.get::<AuditConfig>().ok_or(ConfigError::MissingProvider)?;

    Ok(config.enabled)
}
