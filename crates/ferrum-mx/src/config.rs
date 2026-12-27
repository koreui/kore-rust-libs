use laravel::config::Section;
use laravel::time::ExactDuration;

/// La configuración de la librería. La aplicación la cambia con `config.section_mut::<Mx>()`.
#[derive(Debug, Clone, Section)]
pub struct Mx {
    /// Apagada no hay comando de importación; las tablas existen igual.
    #[env("MX_ENABLED", default = false)]
    pub enabled: bool,
    /// Cuánto pasa en caché la consulta de un código postal.
    #[env("MX_CACHE_TTL", seconds, default = 86400)]
    pub cache_ttl: ExactDuration,
    /// Un store aparte se puede vaciar sin tocar el resto de la caché.
    #[env("MX_CACHE_STORE")]
    pub cache_store: Option<String>,
}
