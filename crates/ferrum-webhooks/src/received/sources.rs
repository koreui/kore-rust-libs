use std::sync::Arc;

use async_trait::async_trait;
use laravel::config::Config;

use crate::ReceivedWebhook;

/// Lo que hace la aplicación con los webhooks de un emisor.
#[async_trait]
pub trait WebhookProcessor: Send + Sync {
    /// Corre en la cola, dentro de una `db::transaction` que también marca el webhook como
    /// procesado: lo que escribas en la base se confirma una sola vez, y se revierte si devuelves
    /// un error. Los efectos fuera de la base (una petición HTTP, por ejemplo) pueden repetirse.
    async fn process(&self, webhook: &ReceivedWebhook) -> laravel::Result<()>;
}

type SecretReader = dyn Fn(&Config) -> Option<String> + Send + Sync;

/// Un emisor, tal como lo declara el proveedor.
#[derive(Clone)]
pub(crate) struct Source {
    pub name: &'static str,
    pub secret: Arc<SecretReader>,
    pub processor: Arc<dyn WebhookProcessor>,
}

/// Un emisor con su secreto ya leído de la configuración.
pub(crate) struct Sender {
    name: &'static str,
    pub secret: Option<String>,
    pub processor: Arc<dyn WebhookProcessor>,
}

pub(crate) struct Sources(Vec<Sender>);

impl Sources {
    pub fn read(sources: &[Source], config: &Config) -> Self {
        Self(
            sources
                .iter()
                .map(|source| Sender {
                    name: source.name,
                    secret: (source.secret)(config).filter(|secret| !secret.is_empty()),
                    processor: Arc::clone(&source.processor),
                })
                .collect(),
        )
    }

    pub fn find(&self, name: &str) -> Option<&Sender> {
        self.0.iter().find(|sender| sender.name == name)
    }
}
