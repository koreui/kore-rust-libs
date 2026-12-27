//! Simultaneidad real: cada proceso usa su propia conexión y confirma lo que escribe. El framework
//! envuelve los demás tests en una sola transacción, donde nada de esto se puede probar.

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::{EVENTS, LOCAL_NETWORK, Receiver, attempt, bare, reply};
use ferrum_webhooks::{
    DeliveryStatus, ReceivedStatus, ReceivedWebhook, RetryOutcome, WebhookDelivery, WebhookEndpoint, WebhookProcessor,
    WebhooksServiceProvider, receive, retry_delivery, sign,
};
use laravel::db::{self, col, values};
use laravel::testing::prelude::*;
use laravel::{str, task};
use tokio::sync::{Mutex, Notify, Semaphore};

/// Comparten la base: van de uno en uno.
static DATABASE: Mutex<()> = Mutex::const_new(());

const SECRET: &str = "secreto-del-emisor";

struct SaveOrder;

#[async_trait]
impl WebhookProcessor for SaveOrder {
    async fn process(&self, webhook: &ReceivedWebhook) -> laravel::Result<()> {
        db::table("orders")
            .insert(values! { external_id: webhook.external_id.clone() })
            .await?;
        task::sleep(20.milliseconds()).await;

        Ok(())
    }
}

fn committing() -> Application {
    let provider = WebhooksServiceProvider::new(EVENTS).receive_from("tienda", |_| Some(SECRET.into()), SaveOrder);

    bare(provider)
        .with_envs(LOCAL_NETWORK)
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/hooks/{source}", receive);
            });
        })
        .create()
}

async fn clean(app: &Application) -> laravel::Result<()> {
    app.command("migrate --force").await.assert_successful();
    db::table("webhook_endpoints").delete().await?;
    db::table("received_webhooks").delete().await?;
    db::table("orders").delete().await?;

    Ok(())
}

async fn deliveries_to(url: &str, count: usize) -> laravel::Result<Vec<WebhookDelivery>> {
    let endpoint = WebhookEndpoint::factory().create().url(url).await?;

    WebhookDelivery::factory()
        .for_(WebhookDelivery::endpoint, &endpoint)
        .count(count)
        .create()
        .await
}

/// La cola está enviando y el barrido llega mientras el receptor aún no ha contestado.
#[laravel::test(app = committing)]
async fn a_reserved_delivery_is_not_sent_again(app: Application) -> laravel::Result<()> {
    let _turn = DATABASE.lock().await;
    clean(&app).await?;
    let (arrived, answer) = (Arc::new(Notify::new()), Arc::new(Semaphore::new(0)));
    let receiver = Receiver::start({
        let (arrived, answer) = (Arc::clone(&arrived), Arc::clone(&answer));

        move |_, stream| {
            let (arrived, answer) = (Arc::clone(&arrived), Arc::clone(&answer));

            async move {
                arrived.notify_one();
                let _ = answer.acquire().await;
                reply(stream, 200).await;
            }
        }
    })
    .await?;
    let delivery = deliveries_to(&receiver.url(), 1).await?.remove(0);

    let (sent, ()) = task::try_join!(attempt(&delivery), async {
        arrived.notified().await;

        // Con la reserva puesta, nadie más la coge...
        let second = task::timeout(3.seconds(), attempt(&delivery)).await;
        let retried = retry_delivery(&delivery).await;
        app.command("webhooks:dispatch").await.assert_successful();
        answer.add_permits(10);

        assert!(second.is_ok(), "el segundo proceso también la envió");
        assert_eq!(retried?, RetryOutcome::InProgress);

        Ok(())
    })?;

    assert_eq!((sent.status, sent.attempts), (DeliveryStatus::Delivered, 1));
    assert_eq!(receiver.hits(), 1);

    clean(&app).await
}

/// Colas y barridos a la vez sobre las mismas filas: cada una sale una vez.
#[laravel::test(app = committing)]
async fn many_processes_send_each_delivery_once(app: Application) -> laravel::Result<()> {
    let _turn = DATABASE.lock().await;
    clean(&app).await?;
    let receiver = Receiver::start(async |_, stream| {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        reply(stream, 200).await;
    })
    .await?;
    let deliveries = deliveries_to(&receiver.url(), 10).await?;

    let queue = task::map(deliveries.iter().cycle().take(40), 8, async |delivery| {
        attempt(delivery).await.map(drop)
    });
    let sweeps = task::map(0..4, 4, async |_| {
        app.command("webhooks:dispatch").await.assert_successful();

        Ok::<_, laravel::Error>(())
    });
    task::try_join!(queue, sweeps)?;

    assert_eq!(receiver.hits(), 10);
    let delivered = WebhookDelivery::query()
        .filter(WebhookDelivery::status.eq(DeliveryStatus::Delivered))
        .filter(WebhookDelivery::attempts.eq(1_u16))
        .count()
        .await?;
    assert_eq!(delivered, 10);

    clean(&app).await
}

/// El primero tarda más que su reserva; otro entrega entretanto y el fallo del primero llega tarde.
#[laravel::test(app = committing)]
async fn a_late_failure_does_not_undo_a_delivery(app: Application) -> laravel::Result<()> {
    let _turn = DATABASE.lock().await;
    clean(&app).await?;
    let (arrived, answer) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let receiver = Receiver::start({
        let (arrived, answer) = (Arc::clone(&arrived), Arc::clone(&answer));

        move |hit, stream| {
            let (arrived, answer) = (Arc::clone(&arrived), Arc::clone(&answer));

            async move {
                if hit > 0 {
                    return reply(stream, 200).await;
                }

                arrived.notify_one();
                answer.notified().await;
                reply(stream, 503).await;
            }
        }
    })
    .await?;
    let delivery = deliveries_to(&receiver.url(), 1).await?.remove(0);

    let (last, ()) = task::try_join!(attempt(&delivery), async {
        arrived.notified().await;
        app.travel(6.minutes());
        let second = attempt(&delivery).await?;
        assert_eq!(second.status, DeliveryStatus::Delivered);
        answer.notify_one();

        Ok(())
    })?;

    assert_eq!(receiver.hits(), 2);
    assert_eq!((last.status, last.attempts), (DeliveryStatus::Delivered, 1));
    assert_eq!((last.response_status, last.last_error), (Some(200), None));

    clean(&app).await
}

/// El emisor repite el mismo webhook a la vez: se guarda y se procesa uno.
#[laravel::test(app = committing)]
async fn a_webhook_repeated_at_once_is_processed_once(app: Application) -> laravel::Result<()> {
    let _turn = DATABASE.lock().await;
    clean(&app).await?;
    let id = str::uuid().to_string();
    let body = json!({ "id": id, "event": "orders.created", "data": { "total": 7 } }).to_string();
    let signature = sign(SECRET, laravel::now().timestamp().as_second(), body.as_bytes())?;

    let statuses = task::map(0..8, 8, async |_| {
        let response = app
            .post("/api/hooks/tienda")
            .header("x-kore-signature", &signature)
            .header("content-type", "application/json")
            .body(body.clone())
            .await;

        Ok::<_, laravel::Error>(response.status().as_u16())
    })
    .await?;

    assert_eq!(statuses.iter().filter(|status| **status == 202).count(), 1);
    assert_eq!(statuses.iter().filter(|status| **status == 200).count(), 7);
    let orders = db::table("orders").filter(col("external_id").eq(id)).count().await?;
    assert_eq!(orders, 1);
    assert_eq!(
        ReceivedWebhook::query().first_or_fail().await?.status,
        ReceivedStatus::Processed
    );

    clean(&app).await
}
