mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use common::{EVENTS, bare};
use ferrum_webhooks::{
    ReceivedStatus, ReceivedWebhook, RetryOutcome, WebhookProcessor, WebhooksServiceProvider, receive, reprocess, sign,
};
use laravel::db::{self, col, values};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::{event, task};
use serde_json::Value;

const SHOP: &str = "secreto-de-la-tienda";
const BANK: &str = "secreto-del-banco";

/// Guarda el pedido y falla las primeras veces que se le diga, después de haber escrito.
struct SaveOrder {
    failures: Arc<AtomicUsize>,
}

#[async_trait]
impl WebhookProcessor for SaveOrder {
    async fn process(&self, webhook: &ReceivedWebhook) -> laravel::Result<()> {
        assert_eq!(webhook.source, "tienda");
        db::table("orders")
            .insert(values! { external_id: webhook.external_id.clone() })
            .await?;

        if webhook.payload["slow"] == true {
            task::sleep(30.seconds()).await;
        }

        let left = self.failures.load(Ordering::SeqCst);

        if left > 0 {
            self.failures.store(left - 1, Ordering::SeqCst);

            return Err(laravel::Error::msg("la tienda no está lista"));
        }

        Ok(())
    }
}

struct Ignore;

#[async_trait]
impl WebhookProcessor for Ignore {
    async fn process(&self, _webhook: &ReceivedWebhook) -> laravel::Result<()> {
        Ok(())
    }
}

fn failing(times: usize) -> ApplicationBuilder {
    let failures = Arc::new(AtomicUsize::new(times));
    let provider = WebhooksServiceProvider::new(EVENTS)
        .receive_from("tienda", |_| Some(SHOP.into()), SaveOrder { failures })
        .receive_from("banco", |_| Some(BANK.into()), Ignore)
        .receive_from("sin-secreto", |_| Some(String::new()), Ignore);

    bare(provider)
        .with_envs([("WEBHOOKS_MAX_ATTEMPTS", "3"), ("WEBHOOKS_PROCESS_TIMEOUT", "1")])
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/hooks/{source}", receive);
            });
        })
        .refresh_database()
}

fn receiving() -> Application {
    failing(0).create()
}

fn failing_once() -> Application {
    failing(1).create()
}

fn always_failing() -> Application {
    failing(usize::MAX).create()
}

fn disabled() -> Application {
    failing(0).with_env("WEBHOOKS_ENABLED", "false").create()
}

fn order(id: &str) -> Value {
    json!({ "id": id, "event": "orders.created", "attempt": 1, "data": { "total": "10.00" } })
}

async fn post(app: &Application, source: &str, secret: &str, body: &Value) -> laravel::Result<TestResponse> {
    let body = body.to_string();
    let signature = sign(secret, laravel::now().timestamp().as_second(), body.as_bytes())?;

    Ok(app
        .post(format!("/api/hooks/{source}"))
        .header("x-kore-signature", signature)
        .header("content-type", "application/json")
        .body(body)
        .await)
}

async fn stored() -> laravel::Result<ReceivedWebhook> {
    ReceivedWebhook::query().first_or_fail().await
}

async fn orders() -> laravel::Result<i64> {
    Ok(db::table("orders").count().await?.try_into()?)
}

#[laravel::test(app = receiving)]
async fn a_webhook_is_stored_and_processed(app: Application) -> laravel::Result<()> {
    post(&app, "tienda", SHOP, &order("a-1")).await?.assert_status(202);

    let webhook = stored().await?;
    assert_eq!(
        (webhook.source.as_str(), webhook.external_id.as_str()),
        ("tienda", "a-1")
    );
    assert_eq!(webhook.event, "orders.created");
    assert_eq!(webhook.payload, json!({ "total": "10.00" }));
    assert_eq!((webhook.status, webhook.attempts), (ReceivedStatus::Processed, 1));
    assert!(webhook.processed_at.is_some());
    assert_eq!(orders().await?, 1);

    Ok(())
}

/// Ni repetir la petición ni cambiarle la cabecera, que no va firmada, lo procesa otra vez.
#[laravel::test(app = receiving)]
async fn a_repeated_webhook_is_processed_once(app: Application) -> laravel::Result<()> {
    post(&app, "tienda", SHOP, &order("a-1")).await?.assert_status(202);

    let mut second = order("a-1");
    second["attempt"] = json!(2);
    post(&app, "tienda", SHOP, &second).await?.assert_status(200);

    let body = order("a-1").to_string();
    app.post("/api/hooks/tienda")
        .header(
            "x-kore-signature",
            sign(SHOP, laravel::now().timestamp().as_second(), body.as_bytes())?,
        )
        .header("x-kore-delivery", "otro-identificador")
        .header("content-type", "application/json")
        .body(body)
        .await
        .assert_status(200);

    assert_eq!(ReceivedWebhook::query().count().await?, 1);
    assert_eq!(orders().await?, 1);

    // El identificador sólo es único dentro de su emisor...
    post(&app, "banco", BANK, &order("a-1")).await?.assert_status(202);
    assert_eq!(ReceivedWebhook::query().count().await?, 2);

    Ok(())
}

#[laravel::test(app = receiving)]
async fn each_sender_has_its_own_secret(app: Application) -> laravel::Result<()> {
    post(&app, "tienda", BANK, &order("a-1")).await?.assert_unauthorized();
    post(&app, "banco", SHOP, &order("a-1")).await?.assert_unauthorized();
    post(&app, "sin-secreto", "", &order("a-1")).await?.assert_not_found();
    post(&app, "desconocido", SHOP, &order("a-1")).await?.assert_not_found();
    app.post("/api/hooks/tienda").await.assert_unauthorized();

    assert_eq!(ReceivedWebhook::query().count().await?, 0);

    Ok(())
}

#[laravel::test(app = receiving)]
async fn a_body_that_is_not_a_webhook_is_rejected(app: Application) -> laravel::Result<()> {
    for body in [
        json!([1, 2]),
        json!({ "event": "orders.created" }),
        json!({ "id": "", "event": "orders.created" }),
        json!({ "id": "a".repeat(256), "event": "orders.created" }),
        json!({ "id": "a\u{0}b", "event": "orders.created" }),
    ] {
        post(&app, "tienda", SHOP, &body).await?.assert_status(422);
    }

    assert_eq!(ReceivedWebhook::query().count().await?, 0);

    Ok(())
}

/// Lo que escribió el intento fallido se revierte, y el barrido lo repite cuando toca.
#[laravel::test(app = failing_once)]
async fn a_failure_is_undone_and_retried_by_the_sweep(app: Application) -> laravel::Result<()> {
    post(&app, "tienda", SHOP, &order("a-1")).await?.assert_status(202);

    let failed = stored().await?;
    assert_eq!((failed.status, failed.attempts), (ReceivedStatus::Failed, 1));
    assert_eq!(failed.last_error.as_deref(), Some("la tienda no está lista"));
    assert_eq!(orders().await?, 0);

    app.command("webhooks:process").await.assert_successful();
    assert_eq!(stored().await?.attempts, 1);

    app.travel(61.seconds());
    app.command("webhooks:process --dry-run")
        .await
        .assert_successful()
        .assert_error_output_contains("se procesarían 1 webhook(s)");
    app.command("webhooks:process").await.assert_successful();

    let processed = stored().await?;
    assert_eq!((processed.status, processed.attempts), (ReceivedStatus::Processed, 2));
    assert_eq!(processed.last_error, None);
    assert_eq!(orders().await?, 1);

    Ok(())
}

#[laravel::test(app = always_failing)]
async fn the_attempts_run_out(app: Application) -> laravel::Result<()> {
    post(&app, "tienda", SHOP, &order("a-1")).await?;

    for _ in 0..4 {
        app.travel(1.hours());
        app.command("webhooks:process").await.assert_successful();
    }

    let webhook = stored().await?;
    assert_eq!((webhook.status, webhook.attempts), (ReceivedStatus::Exhausted, 3));
    assert_eq!(webhook.next_attempt_at, None);

    let events = event::fake();
    assert_eq!(reprocess(&webhook).await?, RetryOutcome::Queued);
    drop(events);
    assert_eq!(stored().await?.status, ReceivedStatus::Pending);

    Ok(())
}

/// El proceso murió con la reserva puesta. Al vencer se repite, y no más veces de la cuenta.
#[laravel::test(app = receiving)]
async fn an_interrupted_attempt_is_picked_up_until_the_limit(app: Application) -> laravel::Result<()> {
    {
        let _events = event::fake();
        post(&app, "tienda", SHOP, &order("a-1")).await?.assert_status(202);
    }
    let interrupt = async |attempts: i64| {
        db::table("received_webhooks")
            .filter(col("external_id").eq("a-1"))
            .update(values! {
                attempts: attempts,
                status: "failed",
                claim: laravel::str::uuid(),
                next_attempt_at: (laravel::now() + 5.minutes()).timestamp(),
            })
            .await
    };

    interrupt(3).await?;
    app.command("webhooks:process").await.assert_successful();
    assert_eq!(stored().await?.status, ReceivedStatus::Failed);

    app.travel(6.minutes());
    app.command("webhooks:process").await.assert_successful();
    assert_eq!(stored().await?.status, ReceivedStatus::Exhausted);

    interrupt(1).await?;
    app.travel(6.minutes());
    app.command("webhooks:process").await.assert_successful();
    assert_eq!(stored().await?.status, ReceivedStatus::Processed);
    assert_eq!(orders().await?, 1);
    assert_eq!(reprocess(&stored().await?).await?, RetryOutcome::AlreadyDone);

    Ok(())
}

#[laravel::test(app = receiving)]
async fn a_processor_that_hangs_is_cut_off(app: Application) -> laravel::Result<()> {
    let mut body = order("a-1");
    body["data"]["slow"] = json!(true);

    post(&app, "tienda", SHOP, &body).await?.assert_status(202);

    assert_eq!(stored().await?.status, ReceivedStatus::Failed);
    assert_eq!(orders().await?, 0);

    Ok(())
}

#[laravel::test(app = receiving)]
async fn prune_takes_only_old_closed_webhooks(app: Application) -> laravel::Result<()> {
    post(&app, "tienda", SHOP, &order("procesado")).await?;
    {
        let _events = event::fake();
        post(&app, "tienda", SHOP, &order("pendiente")).await?;
    }

    app.command("webhooks:prune").await.assert_successful();
    assert_eq!(ReceivedWebhook::query().count().await?, 2);

    app.travel(31.days());
    app.command("webhooks:prune").await.assert_successful();
    assert_eq!(stored().await?.external_id, "pendiente");

    Ok(())
}

#[laravel::test(app = receiving)]
async fn the_sweep_is_scheduled_only_with_senders(app: Application) {
    app.command("schedule:list")
        .await
        .assert_successful()
        .assert_output_contains("webhooks:process");
}

#[laravel::test(app = disabled)]
async fn off_the_route_does_not_exist(app: Application) -> laravel::Result<()> {
    post(&app, "tienda", SHOP, &order("a-1")).await?.assert_not_found();
    app.command("webhooks:process").await.assert_failed();

    Ok(())
}

#[laravel::test]
async fn a_sender_registered_twice_does_not_start() {
    let provider = WebhooksServiceProvider::new(EVENTS)
        .receive_from("banco", |_| None, Ignore)
        .receive_from("banco", |_| None, Ignore);

    let error = bare(provider)
        .create()
        .boot()
        .await
        .err()
        .map(|error| error.to_string());

    assert!(error.is_some_and(|error| error.contains("dos veces")));
}
