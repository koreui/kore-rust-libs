//! Con conexiones de verdad: lo que un cliente falso no puede probar.

mod common;

use std::process::Command;
use std::sync::Arc;

use common::{LOCAL_NETWORK, Receiver, attempt, configure, enabled, local_network, reply};
use ferrum_webhooks::{DeliveryStatus, WebhookDelivery, WebhookEndpoint};
use laravel::task;
use laravel::testing::prelude::*;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

fn impatient() -> Application {
    configure()
        .with_envs(LOCAL_NETWORK)
        .with_env("WEBHOOKS_TIMEOUT", "3")
        .create()
}

async fn delivery_to(url: &str) -> laravel::Result<WebhookDelivery> {
    let endpoint = WebhookEndpoint::factory().create().url(url).await?;

    WebhookDelivery::factory()
        .for_(WebhookDelivery::endpoint, &endpoint)
        .create()
        .await
}

/// La comprobación al conectar: las filas ya están guardadas y nadie valida la URL antes.
#[laravel::test(app = enabled)]
async fn an_internal_address_never_receives_a_connection(_app: Application) -> laravel::Result<()> {
    let receiver = Receiver::start(async |_, stream| reply(stream, 200).await).await?;

    for host in [
        "127.0.0.1",
        "2130706433",
        "[::1]",
        "[::ffff:127.0.0.1]",
        "[::ffff:7f00:1]",
        "[64:ff9b::7f00:1]",
        "localhost",
    ] {
        let delivery = delivery_to(&format!("https://{host}:{}/hooks", receiver.port)).await?;

        let delivery = attempt(&delivery).await?;

        assert_eq!(delivery.status, DeliveryStatus::Failed, "{host}");
        assert!(
            delivery.last_error.is_some_and(|error| error.contains("red interna")),
            "{host}"
        );
    }

    assert_eq!(receiver.hits(), 0);

    Ok(())
}

#[laravel::test(app = local_network)]
async fn a_redirect_is_not_followed(_app: Application) -> laravel::Result<()> {
    let hidden = Receiver::start(async |_, stream| reply(stream, 200).await).await?;
    let location = hidden.url();
    let receiver = Receiver::start(move |_, mut stream| {
        let location = location.clone();

        async move {
            let response = format!("HTTP/1.1 307 Prueba\r\nlocation: {location}\r\ncontent-length: 0\r\n\r\n");
            let _ = stream.write_all(response.as_bytes()).await;
        }
    })
    .await?;

    let delivery = attempt(&delivery_to(&receiver.url()).await?).await?;

    assert_eq!(delivery.last_error.as_deref(), Some("HTTP 307"));
    assert_eq!((receiver.hits(), hidden.hits()), (1, 0));

    Ok(())
}

/// El proxy se lee del entorno del proceso, así que la entrega se hace en otro.
#[laravel::test(app = enabled)]
async fn the_proxy_of_the_environment_is_ignored(_app: Application) -> laravel::Result<()> {
    let proxy = Receiver::start(async |_, stream| reply(stream, 502).await).await?;
    let address = format!("http://127.0.0.1:{}", proxy.port);

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "delivers_behind_a_proxy", "--ignored", "--nocapture"])
        .env("HTTPS_PROXY", &address)
        .env("ALL_PROXY", &address)
        .output()
        .unwrap();

    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("1 passed"), "{printed}");
    assert_eq!(proxy.hits(), 0);

    Ok(())
}

#[laravel::test(app = enabled)]
#[ignore = "lo lanza the_proxy_of_the_environment_is_ignored"]
async fn delivers_behind_a_proxy(_app: Application) -> laravel::Result<()> {
    let delivery = attempt(&delivery_to("https://receptor.invalid/hooks").await?).await?;

    assert!(delivery.last_error.is_some_and(|error| error.contains("no resuelve")));

    Ok(())
}

/// Un cuerpo que no se acaba ni agota la memoria ni convierte un 200 en un fallo.
#[laravel::test(app = impatient)]
async fn an_endless_body_is_not_read(_app: Application) -> laravel::Result<()> {
    let receiver = Receiver::start(async |_, mut stream| {
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1000000000000\r\n\r\n")
            .await;

        while stream.write_all(&[b'x'; 64 * 1024]).await.is_ok() {}
    })
    .await?;

    let delivery = attempt(&delivery_to(&receiver.url()).await?).await?;

    assert_eq!(delivery.status, DeliveryStatus::Delivered);
    assert_eq!(delivery.response_status, Some(200));

    Ok(())
}

/// El destino lento no contesta hasta que el otro ha recibido todo lo suyo. En serie, agotaría el
/// plazo esperando.
#[laravel::test(app = impatient)]
async fn a_slow_destination_does_not_delay_the_others(app: Application) -> laravel::Result<()> {
    let received = Arc::new(Semaphore::new(0));

    let done = Arc::clone(&received);
    let slow = Receiver::start(move |_, stream| {
        let done = Arc::clone(&done);

        async move {
            let _ = done.acquire_many(3).await;
            reply(stream, 503).await;
        }
    })
    .await?;

    let counter = Arc::clone(&received);
    let healthy = Receiver::start(move |_, stream| {
        let counter = Arc::clone(&counter);

        async move {
            counter.add_permits(1);
            reply(stream, 200).await;
        }
    })
    .await?;

    let delayed = delivery_to(&slow.url()).await?;
    let endpoint = WebhookEndpoint::factory().create().url(healthy.url()).await?;
    WebhookDelivery::factory()
        .for_(WebhookDelivery::endpoint, &endpoint)
        .count(3)
        .create()
        .await?;

    app.command("webhooks:dispatch").await.assert_successful();

    assert_eq!(healthy.hits(), 3);
    let delayed = WebhookDelivery::find_or_fail(delayed.id).await?;
    assert_eq!(delayed.last_error.as_deref(), Some("HTTP 503"));

    Ok(())
}

/// El agendador muere a mitad de un barrido y deja su candado puesto: los reintentos siguen en
/// minutos, no al día siguiente.
#[laravel::test(app = local_network)]
async fn a_crashed_sweep_does_not_stop_the_retries(app: Application) -> laravel::Result<()> {
    let receiver = Receiver::start(async |hit, stream| {
        if hit == 0 {
            std::future::pending::<()>().await;
        }

        reply(stream, 200).await;
    })
    .await?;
    let delivery = delivery_to(&receiver.url()).await?;

    // Cortarlo mientras espera al receptor es lo más parecido a matarlo...
    let crashed = task::timeout(1.seconds(), async { app.command("schedule:run").await }).await;
    assert!(crashed.is_err());
    assert_eq!(receiver.hits(), 1);

    app.travel(6.minutes());
    app.command("schedule:run").await.assert_successful();

    assert_eq!(receiver.hits(), 2);
    let delivery = WebhookDelivery::find_or_fail(delivery.id).await?;
    assert_eq!(delivery.status, DeliveryStatus::Delivered);

    Ok(())
}
