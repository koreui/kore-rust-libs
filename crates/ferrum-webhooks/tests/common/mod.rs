#![allow(dead_code, reason = "cada archivo de tests usa una parte")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ferrum_webhooks::{WebhookDelivery, WebhookDeliveryQueued, WebhookPublisher, WebhooksServiceProvider};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const EVENT: &str = "tests.event.happened";
pub const EVENTS: &[(&str, &str)] = &[(EVENT, "Pasó algo")];

laravel::db::migrations!(fn migrations = "tests/migrations");

/// La aplicación mínima. Sin `refresh_database`, para los tests que confirman de verdad.
pub fn bare(provider: WebhooksServiceProvider) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("WEBHOOKS_ENABLED", "true"),
            ("WEBHOOKS_RETRY_JITTER", "0"),
            ("CACHE_STORE", "memory"),
            ("QUEUE_CONNECTION", "sync"),
            ("APP_LOCALE", "es"),
        ])
        .with_migrations(migrations())
        .with_providers(move |providers| {
            providers.add(provider);
        })
}

pub fn configure() -> ApplicationBuilder {
    bare(WebhooksServiceProvider::new(EVENTS)).refresh_database()
}

pub fn enabled() -> Application {
    configure().create()
}

/// Para hablar con los servidores de prueba, que escuchan sin TLS en esta máquina.
pub const LOCAL_NETWORK: [(&str, &str); 2] = [
    ("WEBHOOKS_ALLOW_PRIVATE_NETWORKS", "true"),
    ("WEBHOOKS_REQUIRE_HTTPS", "false"),
];

pub fn local_network() -> Application {
    configure().with_envs(LOCAL_NETWORK).create()
}

pub async fn publish(event: &str) -> laravel::Result<()> {
    laravel::resolve::<dyn WebhookPublisher>()
        .await?
        .publish(event, json!({ "id": 7, "total": "10.00" }))
        .await
}

/// Lo que hace la cola con una entrega.
pub async fn attempt(delivery: &WebhookDelivery) -> laravel::Result<WebhookDelivery> {
    WebhookDeliveryQueued {
        delivery_id: delivery.id,
        event: delivery.event.clone(),
    }
    .dispatch()
    .await?;

    WebhookDelivery::find_or_fail(delivery.id).await
}

/// Un receptor de verdad en un puerto libre. Contesta a cada petición lo que decida `answer`, que
/// recibe su número de orden desde cero.
pub struct Receiver {
    pub port: u16,
    hits: Arc<AtomicUsize>,
}

impl Receiver {
    pub async fn start<F, Fut>(answer: F) -> laravel::Result<Self>
    where
        F: Fn(usize, TcpStream) -> Fut + Clone + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let hit = counter.fetch_add(1, Ordering::SeqCst);
                let answer = answer.clone();

                tokio::spawn(async move {
                    let mut request = vec![0; 16 * 1024];
                    let _ = stream.read(&mut request).await;
                    answer(hit, stream).await;
                });
            }
        });

        Ok(Self { port, hits })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/hooks", self.port)
    }

    /// Conexiones aceptadas.
    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

pub async fn reply(mut stream: TcpStream, status: u16) {
    let response = format!("HTTP/1.1 {status} Prueba\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    let _ = stream.write_all(response.as_bytes()).await;
}
