use laravel::config::{Config, Section};
use laravel::http::client::reqwest::Url;

/// La configuración de la librería. La aplicación la cambia con `config.section_mut::<Tenancy>()`.
#[derive(Debug, Clone, Section)]
pub struct Tenancy {
    /// Apagada no hay middleware, rutas de inquilino ni `tenants:create`; las tablas existen igual.
    #[env("TENANCY_ENABLED", default = false)]
    pub enabled: bool,
    /// Los dominios de la aplicación central, donde no hay inquilino. El de `APP_URL` siempre lo es.
    #[env("TENANCY_CENTRAL_DOMAINS", separator = ",", default = vec!["127.0.0.1".to_owned(), "localhost".to_owned()])]
    pub central_domains: Vec<String>,
    /// Rechazar en ejecución las consultas a modelos de inquilino que no filtran. Sin valor, se
    /// rechazan en cualquier entorno menos producción.
    #[env("TENANCY_GUARD")]
    pub guard: Option<bool>,
}

impl Tenancy {
    pub(crate) fn guards(config: &Config) -> bool {
        config
            .section::<Self>()
            .guard
            .unwrap_or_else(|| !config.app.env.is_production())
    }
}

/// Los dominios centrales de `TENANCY_CENTRAL_DOMAINS` y el de `APP_URL`, en minúsculas.
pub fn central_domains(config: &Config) -> Vec<String> {
    let app_url = Url::parse(&config.app.url).ok();
    let app_host = app_url.as_ref().and_then(Url::host_str);

    let mut domains: Vec<String> = config
        .section::<Tenancy>()
        .central_domains
        .iter()
        .map(String::as_str)
        .chain(app_host)
        .map(|domain| domain.trim().to_ascii_lowercase())
        .filter(|domain| !domain.is_empty())
        .collect();

    domains.sort();
    domains.dedup();

    domains
}

/// El dominio normalizado, o `None` si no es un nombre de host sin esquema, puerto ni ruta.
pub(crate) fn normalize(domain: &str) -> Option<String> {
    let domain = domain.trim().to_ascii_lowercase();
    let is_label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };

    (domain.len() <= 253 && domain.split('.').all(is_label)).then_some(domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_host_names_are_domains() {
        assert_eq!(normalize(" Acme.Example.COM ").as_deref(), Some("acme.example.com"));

        for domain in [
            "",
            "https://acme.test",
            "acme.test:8000",
            "acme.test/x",
            "acme..test",
            "-a.test",
        ] {
            assert_eq!(normalize(domain), None, "{domain}");
        }
    }
}
