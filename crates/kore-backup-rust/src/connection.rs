//! Cómo se conecta `pg_dump`. Todo va en su entorno: los argumentos de un proceso los ve cualquier
//! usuario de la máquina, y libpq rechaza los parámetros de la dirección que no conoce.

use std::ffi::OsString;
use std::path::PathBuf;

use laravel::config::database::{ConnectionConfig, Host, PasswordRequest, PostgresOptions, Source, SslMode};
use laravel::http::client::reqwest::Url;
use percent_encoding::percent_decode_str;

use crate::error::BackupError;

/// Las variables de libpq con las que se entra en la base por defecto, la de escritura si hay varias.
pub async fn environment() -> laravel::Result<Vec<(&'static str, OsString)>> {
    let config = laravel::config();
    let connection = config
        .database
        .connections
        .get(&config.database.default)
        .ok_or(BackupError::NoPostgres)?;
    let mut options = options(connection)?;

    if let Some(provider) = &connection.password_provider {
        let host = match &options.socket {
            Some(socket) => socket.display().to_string(),
            None => options.host.clone(),
        };
        let request = PasswordRequest::new(host, options.port, options.username.clone());
        options.password = Some(tokio::time::timeout(*connection.acquire_timeout, provider.password(request)).await??);
    }

    Ok(variables(&options, has_default_root_certificate()))
}

fn options(connection: &ConnectionConfig) -> Result<PostgresOptions, BackupError> {
    let writer = connection
        .write
        .iter()
        .flat_map(|write| &write.hosts)
        .find_map(|host| match host {
            Host::Url(url) => Some(url),
            Host::Address(_) => None,
        });

    match (writer, &connection.source) {
        (Some(url), _) | (None, Source::Url(url)) => parse(url),
        (None, Source::Postgres(options)) => Ok(options.clone()),
        _ => Err(BackupError::NoPostgres),
    }
}

/// Lee la dirección igual que el framework, que no ofrece la suya: acepta `ssl-mode`, contraseñas en
/// los parámetros y sockets sin host, e ignora lo que no conoce.
fn parse(url: &str) -> Result<PostgresOptions, BackupError> {
    let invalid = || BackupError::InvalidDatabaseUrl;
    let url = Url::parse(url).map_err(|_| invalid())?;

    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Err(BackupError::NoPostgres);
    }

    let decode = |value: &str| percent_decode_str(value).decode_utf8_lossy().into_owned();
    let mut options = PostgresOptions::new();

    if let Some(host) = url.host_str().filter(|host| !host.is_empty()) {
        options.host = decode(host.trim_start_matches('[').trim_end_matches(']'));
    }
    if let Some(port) = url.port() {
        options.port = port;
    }
    if !url.username().is_empty() {
        options.username = decode(url.username());
    }
    options.password = url.password().map(decode);
    options.database = Some(url.path().trim_start_matches('/'))
        .filter(|name| !name.is_empty())
        .map(decode);

    let mut ssl_mode = None;

    for (key, value) in url.query_pairs() {
        let value = value.into_owned();

        match key.as_ref() {
            "host" if value.starts_with('/') => options.socket = Some(value.into()),
            "host" if !value.is_empty() => options.host = value,
            "port" => options.port = value.parse().map_err(|_| invalid())?,
            "user" => options.username = value,
            "password" => options.password = Some(value),
            "dbname" => options.database = Some(value),
            "sslmode" | "ssl-mode" => ssl_mode = Some(value.parse().map_err(|_| invalid())?),
            "sslrootcert" => options.ssl_root_cert = Some(value.into()),
            "sslcert" => options.ssl_client_cert = Some(value.into()),
            "sslkey" => options.ssl_client_key = Some(value.into()),
            "options" => options.options = Some(value),
            _ => {}
        }
    }

    let trusts_system = options
        .ssl_root_cert
        .as_ref()
        .is_some_and(|root| root.as_os_str() == "system");
    options.ssl_mode = ssl_mode.unwrap_or(if trusts_system {
        SslMode::VerifyFull
    } else {
        SslMode::default()
    });

    Ok(options)
}

fn variables(options: &PostgresOptions, has_default_root_certificate: bool) -> Vec<(&'static str, OsString)> {
    let host = match &options.socket {
        Some(socket) => socket.into(),
        None => OsString::from(&options.host),
    };
    let database = options.database.as_ref().unwrap_or(&options.username);
    let mut variables = vec![
        ("PGHOST", host),
        ("PGPORT", options.port.to_string().into()),
        ("PGUSER", OsString::from(&options.username)),
        ("PGDATABASE", OsString::from(database)),
        ("PGSSLMODE", options.ssl_mode.as_str().into()),
    ];

    // libpq no recurre a los certificados del sistema por su cuenta; la aplicación sí.
    let system = || (options.ssl_mode == SslMode::VerifyFull && !has_default_root_certificate).then(|| "system".into());

    let optional = [
        ("PGPASSWORD", options.password.as_ref().map(OsString::from)),
        ("PGOPTIONS", options.options.as_ref().map(OsString::from)),
        (
            "PGSSLROOTCERT",
            options.ssl_root_cert.as_ref().map(OsString::from).or_else(system),
        ),
        ("PGSSLCERT", options.ssl_client_cert.as_ref().map(OsString::from)),
        ("PGSSLKEY", options.ssl_client_key.as_ref().map(OsString::from)),
    ];
    variables.extend(optional.into_iter().filter_map(|(name, value)| Some((name, value?))));

    variables
}

/// Si libpq encuentra un certificado raíz sin que se lo digan.
fn has_default_root_certificate() -> bool {
    std::env::var_os("PGSSLROOTCERT").is_some_and(|root| !root.is_empty())
        || std::env::home_dir()
            .map(|home: PathBuf| home.join(".postgresql/root.crt"))
            .is_some_and(|root| root.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variable(url: &str, name: &str) -> Option<String> {
        variables(&parse(url).unwrap(), false)
            .into_iter()
            .find(|(variable, _)| *variable == name)
            .map(|(_, value)| value.into_string().unwrap())
    }

    #[test]
    fn the_address_becomes_libpq_variables() {
        let url = "postgres://app:s%40creta@db:6432/tienda";

        for (name, value) in [
            ("PGHOST", "db"),
            ("PGPORT", "6432"),
            ("PGUSER", "app"),
            ("PGPASSWORD", "s@creta"),
            ("PGDATABASE", "tienda"),
            ("PGSSLMODE", "prefer"),
        ] {
            assert_eq!(variable(url, name).as_deref(), Some(value), "{name}");
        }
    }

    #[test]
    fn parameters_that_only_the_framework_knows_are_accepted() {
        let url = "postgres://app@db/tienda?password=s%40creta&ssl-mode=require&statement_cache_capacity=0";

        assert_eq!(variable(url, "PGPASSWORD").as_deref(), Some("s@creta"));
        assert_eq!(variable(url, "PGSSLMODE").as_deref(), Some("require"));
    }

    #[test]
    fn a_socket_needs_no_host() {
        let url = "postgres:///tienda?host=/var/run/postgresql&user=app";

        assert_eq!(variable(url, "PGHOST").as_deref(), Some("/var/run/postgresql"));
        assert_eq!(variable(url, "PGUSER").as_deref(), Some("app"));
    }

    #[test]
    fn the_root_certificate_is_always_respected() {
        for mode in ["require", "verify-ca", "verify-full"] {
            let url = format!("postgres://app@db/tienda?sslmode={mode}&sslrootcert=/etc/ssl/ca.pem");

            assert_eq!(variable(&url, "PGSSLMODE").as_deref(), Some(mode));
            assert_eq!(variable(&url, "PGSSLROOTCERT").as_deref(), Some("/etc/ssl/ca.pem"));
        }
    }

    #[test]
    fn the_system_certificates_verify_the_server() {
        let system = "postgres://app@db/tienda?sslrootcert=system";
        let verify = "postgres://app@db/tienda?sslmode=verify-full";

        for url in [system, verify] {
            assert_eq!(variable(url, "PGSSLMODE").as_deref(), Some("verify-full"));
            assert_eq!(variable(url, "PGSSLROOTCERT").as_deref(), Some("system"));
        }
        assert!(
            !variables(&parse(verify).unwrap(), true)
                .iter()
                .any(|(name, _)| *name == "PGSSLROOTCERT")
        );
    }

    #[test]
    fn an_invalid_address_does_not_show_the_password() {
        for url in [
            "postgres://app:s3creta@db:puerto/tienda",
            "postgres://app:s3creta@db/x?port=no",
        ] {
            assert!(!parse(url).unwrap_err().to_string().contains("s3creta"));
        }
    }

    #[test]
    fn writes_go_to_the_writer() {
        let mut connection = ConnectionConfig::new("postgres://app@replica/tienda");
        connection.write = Some(laravel::config::database::Endpoint::new(
            "postgres://app@primaria/tienda",
        ));

        assert_eq!(options(&connection).unwrap().host, "primaria");
    }
}
