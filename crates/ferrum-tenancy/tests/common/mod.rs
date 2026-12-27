use ferrum_tenancy::TenancyProvider;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;

/// La aplicación mínima que instala la librería. `DATABASE_URL` llega del entorno.
pub fn configure() -> ApplicationBuilder {
    without_database().refresh_database()
}

/// La misma, sin preparar las tablas: `refresh_database` exige `APP_ENV=testing`.
pub fn without_database() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_LOCALE", "es"),
            ("APP_FALLBACK_LOCALE", "es"),
            ("CACHE_STORE", "memory"),
            ("QUEUE_CONNECTION", "sync"),
        ])
        .with_providers(|providers| {
            providers.add(TenancyProvider);
        })
}
