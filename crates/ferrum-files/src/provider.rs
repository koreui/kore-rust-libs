use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::http::middleware::ValidateSignature;

use crate::config::FilesConfig;
use crate::contract::FileStore;
use crate::serve;
use crate::store::{SlotFileStore, TenantResolver};
use crate::thumbnails::{Catalog, Thumbnail};

laravel::db::migrations!(fn migrations = "database/migrations");

/// Lo que registra la librería y lo que necesita de la aplicación.
///
/// ```no_run
/// use ferrum_files::{FilesServiceProvider, Thumbnail};
///
/// # fn tenant_id() -> Option<String> { None }
/// laravel::Application::configure().with_providers(|providers| {
///     providers.add(
///         FilesServiceProvider::new()
///             .tenant(tenant_id)
///             .thumbnails("avatar", [Thumbnail::cover("small", 96, 96)]),
///     );
/// });
/// ```
#[derive(Default)]
pub struct FilesServiceProvider {
    tenant: Option<TenantResolver>,
    catalog: Catalog,
}

impl FilesServiceProvider {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// El inquilino actual, si lo hay: decide la carpeta. Se llama al guardar, en el contexto de
    /// la petición, el comando o el trabajo que guarda.
    #[must_use]
    pub fn tenant(mut self, tenant: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        self.tenant = Some(Arc::new(tenant));
        self
    }

    /// Las miniaturas que se generan para los JPEG y PNG de una colección.
    #[must_use]
    pub fn thumbnails(
        mut self,
        collection: impl Into<String>,
        thumbnails: impl IntoIterator<Item = Thumbnail>,
    ) -> Self {
        self.catalog.0.entry(collection.into()).or_default().extend(thumbnails);
        self
    }
}

impl ServiceProvider for FilesServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.translations(laravel::embed!("lang"));
        // También apagada: puede quedar en la cola algún trabajo que lo pida...
        app.instance(self.catalog.clone());

        if !app.config().section::<FilesConfig>().enabled {
            return;
        }

        app.discover(env!("CARGO_CRATE_NAME"));
        app.instance_as(Arc::new(SlotFileStore {
            tenant: self.tenant.clone(),
            catalog: self.catalog.clone(),
        }) as Arc<dyn FileStore>);

        app.routing().web(|route| {
            route
                .get("/files/{file}", serve::show)
                .middleware(serve::throttle_by_ip)
                .middleware(ValidateSignature);
            route
                .get("/files/{file}/thumbnails/{thumbnail}", serve::thumbnail)
                .middleware(serve::throttle_by_ip)
                .middleware(ValidateSignature);
        });

        let schedule = app.schedule();

        // A las 04:30, detrás de un respaldo nocturno que conserve una noche más lo que se purgue...
        schedule
            .command("files:cleanup --days=30")
            .daily_at("04:30")
            .without_overlapping()
            .on_one_runner();
        schedule
            .command("files:retry")
            .hourly()
            .without_overlapping()
            .on_one_runner();
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        self.catalog.validate()?;

        Ok(())
    }
}
