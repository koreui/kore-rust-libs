use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::event::{Event, listener};
use laravel::foundation::ServiceProvider;
use laravel::time::ToSpan;

use crate::catalog::Catalog;
use crate::commands::{DispatchWebhooks, ProcessWebhooks, PruneWebhooks};
use crate::config::{MAX_TIMEOUT_SECONDS, Webhooks};
use crate::delivery::deliver;
use crate::events::WebhookDeliveryQueued;
use crate::publisher::{OutboxWebhookPublisher, WebhookPublisher};
use crate::received::{ReceivedWebhookQueued, Source, Sources, WebhookProcessor, process};
use crate::retry::seconds;
use crate::target::WebhookClient;

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registra la librería. Con `WEBHOOKS_ENABLED=false` sólo quedan las migraciones, las traducciones
/// y las reglas de validación.
///
/// ```no_run
/// use ferrum_webhooks::WebhooksServiceProvider;
/// use laravel::Application;
///
/// const EVENTS: &[(&str, &str)] = &[("orders.order.created", "Se creó un pedido")];
///
/// Application::configure().with_providers(|providers| {
///     providers.add(WebhooksServiceProvider::new(EVENTS));
/// });
/// ```
pub struct WebhooksServiceProvider {
    catalog: Catalog,
    sources: Vec<Source>,
}

impl WebhooksServiceProvider {
    /// Con el catálogo de eventos publicables, `(nombre, descripción)`. Un nombre tiene como mucho
    /// 100 caracteres. Publicar uno que no está es un error.
    #[must_use]
    pub const fn new(events: &'static [(&'static str, &'static str)]) -> Self {
        Self {
            catalog: Catalog(events),
            sources: Vec::new(),
        }
    }

    /// Acepta los webhooks de un emisor en la ruta que monte [`receive`](crate::receive). `secret`
    /// lee su secreto de la configuración ya cargada; sin secreto, ese emisor responde 404.
    #[must_use]
    pub fn receive_from(
        mut self,
        name: &'static str,
        secret: impl Fn(&Config) -> Option<String> + Send + Sync + 'static,
        processor: impl WebhookProcessor + 'static,
    ) -> Self {
        self.sources.push(Source {
            name,
            secret: Arc::new(secret),
            processor: Arc::new(processor),
        });

        self
    }

    fn problem(&self, config: &Webhooks) -> Option<String> {
        for (variable, timeout) in [
            ("WEBHOOKS_TIMEOUT", config.timeout),
            ("WEBHOOKS_PROCESS_TIMEOUT", config.process_timeout),
        ] {
            if !(1..=MAX_TIMEOUT_SECONDS).contains(&seconds(timeout)) {
                return Some(format!(
                    "{variable} debe estar entre 1 y {MAX_TIMEOUT_SECONDS} segundos."
                ));
            }
        }

        if let Some((name, _)) = self.catalog.0.iter().find(|(name, _)| name.chars().count() > 100) {
            return Some(format!("El evento «{name}» pasa de 100 caracteres."));
        }

        let mut names: Vec<_> = self.sources.iter().map(|source| source.name).collect();
        names.sort_unstable();

        names
            .windows(2)
            .find(|pair| pair[0] == pair[1])
            .map(|pair| format!("El emisor de webhooks «{}» está registrado dos veces.", pair[0]))
    }
}

impl ServiceProvider for WebhooksServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.translations(laravel::embed!("lang"));
        app.instance(self.catalog);

        let config = app.config().section::<Webhooks>().clone();

        if !config.enabled {
            return;
        }

        let client = WebhookClient::new(&config, app.config().app.env.is_local());
        let sources = Sources::read(&self.sources, app.config());

        app.instance(client);
        app.instance(sources);
        app.instance_as(Arc::new(OutboxWebhookPublisher { catalog: self.catalog }) as Arc<dyn WebhookPublisher>);
        app.events().discover(env!("CARGO_CRATE_NAME"));
        app.commands().add::<DispatchWebhooks>().add::<PruneWebhooks>();

        // Un proceso que muere deja su candado puesto. Con plazo corto sólo se pierden unas pasadas,
        // y si dos coinciden no importa: cada fila se reserva...
        app.schedule()
            .command("webhooks:dispatch")
            .every_minute()
            .without_overlapping_for(5.minutes())
            .on_one_runner();
        app.schedule()
            .command("webhooks:prune")
            .daily_at("04:45")
            .without_overlapping_for(1.hours())
            .on_one_runner();

        if !self.sources.is_empty() {
            app.commands().add::<ProcessWebhooks>();
            app.schedule()
                .command("webhooks:process")
                .every_minute()
                .without_overlapping_for(5.minutes())
                .on_one_runner();
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config().section::<Webhooks>();

        match self.problem(config).filter(|_| config.enabled) {
            Some(problem) => Err(laravel::Error::msg(problem)),
            None => Ok(()),
        }
    }
}

#[listener(queued, tries = 1, timeout = 5.minutes())]
async fn dispatch_webhook_delivery(event: Event<WebhookDeliveryQueued>) -> laravel::Result<()> {
    deliver(event.delivery_id).await
}

#[listener(queued, tries = 1, timeout = 5.minutes())]
async fn process_received_webhook(event: Event<ReceivedWebhookQueued>) -> laravel::Result<()> {
    process(event.id).await
}
