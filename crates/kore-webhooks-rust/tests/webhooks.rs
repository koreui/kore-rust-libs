mod common;

use common::{EVENT, EVENTS, attempt, configure, enabled, publish};
use kore_webhooks::{
    BACKOFF, DeliveryStatus, Rejection, RetryOutcome, Signature, UnknownEvent, UnreadableSecret, WebhookDelivered,
    WebhookDelivery, WebhookDeliveryFailed, WebhookDeliveryQueued, WebhookEndpoint, WebhookPublisher, Webhooks,
    WebhooksServiceProvider, endpoints, retry_delivery, sign, webhook_signed,
};
use laravel::db::{self, col, values};
use laravel::event::{self, Event};
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::Value;

const INBOUND_SECRET: &str = "secreto-del-emisor";

/// Admite cualquier destino, para que guardar un endpoint no dependa del DNS.
fn internal_network() -> Application {
    configure().with_env("WEBHOOKS_ALLOW_PRIVATE_NETWORKS", "true").create()
}

fn three_attempts() -> Application {
    configure().with_env("WEBHOOKS_MAX_ATTEMPTS", "3").create()
}

fn batches_of_two() -> Application {
    configure().with_env("WEBHOOKS_DISPATCH_BATCH", "2").create()
}

fn with_jitter() -> Application {
    configure().with_env("WEBHOOKS_RETRY_JITTER", "50").create()
}

fn custom_statuses() -> Application {
    configure().with_env("WEBHOOKS_NO_RETRY_STATUSES", "404, 422").create()
}

/// La tabla de trabajos no existe: encolar falla.
fn without_a_queue() -> Application {
    configure().with_env("QUEUE_CONNECTION", "database").create()
}

fn disabled() -> Application {
    configure().with_env("WEBHOOKS_ENABLED", "false").create()
}

#[derive(Event)]
struct OrderPlaced {
    webhook: &'static str,
}

/// Como el listener de `ApiTokenIssued` en Kore Rust: publica al despachar, no al confirmar.
fn publishing_from_a_listener() -> Application {
    configure()
        .with_events(|events, _| {
            events.listen_at_dispatch(async |event: Event<OrderPlaced>| publish(event.webhook).await);
        })
        .create()
}

fn english() -> Application {
    configure().with_env("APP_LOCALE", "en").create()
}

fn receiver(enabled: &'static str, secret: &'static str) -> Application {
    configure()
        .with_envs([("WEBHOOKS_ENABLED", enabled), ("WEBHOOKS_INBOUND_SECRET", secret)])
        .with_routing(|routing, _| {
            routing.api(|route| {
                route
                    .post("/_test/hooks", async || "recibido")
                    .middleware(webhook_signed);
            });
        })
        .create()
}

fn receiving() -> Application {
    receiver("true", INBOUND_SECRET)
}

fn receiving_without_a_secret() -> Application {
    receiver("true", "")
}

fn receiving_with_the_module_off() -> Application {
    receiver("false", INBOUND_SECRET)
}

async fn status_of(delivery: &WebhookDelivery) -> laravel::Result<DeliveryStatus> {
    Ok(WebhookDelivery::find_or_fail(delivery.id).await?.status)
}

async fn break_secret(endpoint_id: u64) -> laravel::Result<()> {
    db::table("webhook_endpoints")
        .filter(col("id").eq(endpoint_id.cast_signed()))
        .update(values! { secret: "cifrado con otra APP_KEY" })
        .await?;

    Ok(())
}

fn data(url: &str, events: &[&str]) -> endpoints::EndpointData {
    endpoints::EndpointData {
        name: "Panel central".into(),
        url: url.into(),
        events: events.iter().map(ToString::to_string).collect(),
        active: true,
    }
}

mod outbox {
    use super::*;

    #[laravel::test(app = enabled)]
    async fn writes_a_row_per_active_and_subscribed_endpoint(_app: Application) -> laravel::Result<()> {
        let events = event::fake().only::<WebhookDeliveryQueued>();
        let all = WebhookEndpoint::factory().create().await?;
        let exact = WebhookEndpoint::factory().subscribed_to(&[EVENT]).create().await?;
        WebhookEndpoint::factory()
            .subscribed_to(&["orders.paid"])
            .create()
            .await?;
        WebhookEndpoint::factory().inactive().create().await?;

        publish(EVENT).await?;

        let deliveries = WebhookDelivery::query()
            .order_by(WebhookDelivery::id.asc())
            .get()
            .await?;
        let endpoints: Vec<_> = deliveries.iter().map(|delivery| delivery.endpoint_id).collect();
        assert_eq!(endpoints, [all.id, exact.id]);

        for delivery in &deliveries {
            assert_eq!((delivery.status, delivery.attempts), (DeliveryStatus::Pending, 0));
            assert_eq!(delivery.event, EVENT);
            assert_eq!(delivery.payload, json!({ "id": 7, "total": "10.00" }));
            assert_eq!(delivery.next_attempt_at, None);
        }

        events.assert_dispatched_times::<WebhookDeliveryQueued>(2);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn rejects_an_event_outside_the_catalog(_app: Application) -> laravel::Result<()> {
        WebhookEndpoint::factory().create().await?;

        let error = publish("orders.inventado").await.unwrap_err();

        assert!(error.downcast_ref::<UnknownEvent>().is_some());
        assert_eq!(WebhookDelivery::query().count().await?, 0);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn is_rolled_back_with_the_transaction(_app: Application) -> laravel::Result<()> {
        let http = client::fake();
        WebhookEndpoint::factory().create().await?;

        let result: laravel::Result<()> = db::transaction(async |_| {
            publish(EVENT).await?;

            Err(laravel::Error::msg("el pedido falló después de publicar"))
        })
        .await;

        assert!(result.is_err());
        assert_eq!(WebhookDelivery::query().count().await?, 0);
        http.assert_nothing_sent();

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn delivers_only_after_the_commit(_app: Application) -> laravel::Result<()> {
        let http = client::fake();
        WebhookEndpoint::factory().create().await?;

        db::transaction(async |_| {
            publish(EVENT).await?;
            http.assert_nothing_sent();

            Ok(())
        })
        .await?;

        http.assert_sent_count(1);

        Ok(())
    }

    async fn place_order(external_id: &str, webhook: &'static str) -> laravel::Result<()> {
        db::transaction(async |_| {
            db::table("orders").insert(values! { external_id: external_id }).await?;

            OrderPlaced { webhook }.dispatch().await
        })
        .await
    }

    /// Lo que documenta el README: el cambio, el evento y la entrega van en la misma transacción.
    #[laravel::test(app = publishing_from_a_listener)]
    async fn the_change_and_the_delivery_go_together(_app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", 200);
        WebhookEndpoint::factory().create().await?;

        place_order("a-1", EVENT).await?;
        assert_eq!(db::table("orders").count().await?, 1);
        assert_eq!(WebhookDelivery::query().count().await?, 1);

        assert!(place_order("a-2", "orders.inventado").await.is_err());
        assert_eq!(db::table("orders").count().await?, 1);
        assert_eq!(WebhookDelivery::query().count().await?, 1);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn an_unreadable_endpoint_does_not_stop_the_others(_app: Application) -> laravel::Result<()> {
        let http = client::fake().with("example.test/*", 200);
        let broken = WebhookEndpoint::factory().create().await?;
        let healthy = WebhookEndpoint::factory().create().await?;
        break_secret(broken.id).await?;

        publish(EVENT).await?;

        let of = |endpoint: &WebhookEndpoint| {
            WebhookDelivery::query()
                .filter(WebhookDelivery::endpoint_id.eq(endpoint.id))
                .first_or_fail()
        };
        assert_eq!(of(&healthy).await?.status, DeliveryStatus::Delivered);
        http.assert_sent_count(1);

        // El evento del roto se conserva, con el motivo anotado, hasta que se arregle...
        let kept = of(&broken).await?;
        assert_eq!(kept.status, DeliveryStatus::Failed);
        assert!(kept.last_error.is_some_and(|error| error.contains("APP_KEY")));

        Ok(())
    }

    /// Una cola que no responde no deshace el cambio ni hace fallar a quien publicó.
    #[laravel::test(app = without_a_queue)]
    async fn a_queue_that_fails_leaves_the_delivery_to_the_sweep(app: Application) -> laravel::Result<()> {
        let http = client::fake().with("example.test/*", 200);
        WebhookEndpoint::factory().create().await?;

        db::transaction(async |_| publish(EVENT).await).await?;
        http.assert_nothing_sent();

        app.command("webhooks:dispatch").await.assert_successful();
        http.assert_sent_count(1);

        Ok(())
    }
}

mod delivering {
    use super::*;

    #[laravel::test(app = enabled)]
    async fn a_2xx_closes_the_delivery(_app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", 204);
        let delivery = WebhookDelivery::factory().create().await?;

        let delivery = attempt(&delivery).await?;

        assert_eq!((delivery.status, delivery.attempts), (DeliveryStatus::Delivered, 1));
        assert_eq!(delivery.response_status, Some(204));
        assert!(delivery.delivered_at.is_some());
        assert_eq!((delivery.next_attempt_at, delivery.last_error), (None, None));

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn the_request_is_signed_and_identifies_the_delivery(_app: Application) -> laravel::Result<()> {
        let http = client::fake().with("example.test/*", 200);
        let delivery = WebhookDelivery::factory().create().await?;
        let endpoint = WebhookEndpoint::find_or_fail(delivery.endpoint_id).await?;

        attempt(&delivery).await?;

        http.assert_sent(|request| {
            let body: Value = request.json().unwrap();
            let signature = Signature::parse(request.header("X-Kore-Signature").unwrap()).unwrap();
            let now = laravel::now().timestamp().as_second();

            request.method() == "POST"
                && request.url() == endpoint.url
                && request.has_header("content-type", "application/json")
                && request.has_header("X-Kore-Event", EVENT)
                && request.has_header("X-Kore-Delivery", &delivery.uuid.to_string())
                && body["id"] == delivery.uuid.to_string()
                && body["event"] == EVENT
                && body["attempt"] == 1
                && body["data"] == delivery.payload
                && body["created_at"].as_str().unwrap().ends_with("+00:00")
                && signature.verifies(endpoint.secret.reveal().unwrap(), request.body(), 300, now)
        });

        Ok(())
    }

    #[laravel::test(app = three_attempts)]
    async fn a_failure_backs_off_until_the_attempts_run_out(app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", 503);
        app.freeze_second();
        let delivery = WebhookDelivery::factory().create().await?;

        let first = attempt(&delivery).await?;
        assert_eq!((first.status, first.attempts), (DeliveryStatus::Failed, 1));
        assert_eq!(first.response_status, Some(503));
        assert_eq!(first.last_error.as_deref(), Some("HTTP 503"));
        assert_eq!(first.next_attempt_at, Some((laravel::now() + 60.seconds()).timestamp()));

        app.travel(60.seconds());
        let second = attempt(&delivery).await?;
        assert_eq!(second.attempts, 2);
        assert_eq!(
            second.next_attempt_at,
            Some((laravel::now() + 300.seconds()).timestamp())
        );

        app.travel(300.seconds());
        let third = attempt(&delivery).await?;
        assert_eq!((third.status, third.attempts), (DeliveryStatus::Exhausted, 3));
        assert_eq!(third.next_attempt_at, None);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn an_unreadable_secret_does_not_stop_the_others(app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", 200);
        let broken = WebhookDelivery::factory().create().await?;
        let healthy = WebhookDelivery::factory().create().await?;
        break_secret(broken.endpoint_id).await?;

        app.command("webhooks:dispatch").await.assert_successful();

        assert_eq!(status_of(&healthy).await?, DeliveryStatus::Delivered);
        let broken = WebhookDelivery::find_or_fail(broken.id).await?;
        assert_eq!((broken.status, broken.attempts), (DeliveryStatus::Failed, 1));
        assert!(broken.next_attempt_at.is_some_and(|at| at > laravel::now().timestamp()));

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn a_connection_error_is_noted_without_failing_the_job(_app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", client::failed_connection());
        let delivery = WebhookDelivery::factory().create().await?;

        let delivery = attempt(&delivery).await?;

        assert_eq!((delivery.status, delivery.attempts), (DeliveryStatus::Failed, 1));
        assert_eq!(delivery.response_status, None);
        assert!(delivery.last_error.is_some_and(|error| !error.is_empty()));

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn a_redirect_is_a_failure(_app: Application) -> laravel::Result<()> {
        let http = client::fake().with(
            "example.test/*",
            client::response()
                .status(302)
                .header("location", "https://169.254.169.254/"),
        );
        let delivery = WebhookDelivery::factory().create().await?;

        let delivery = attempt(&delivery).await?;

        assert_eq!(delivery.last_error.as_deref(), Some("HTTP 302"));
        http.assert_sent_count(1);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn an_internal_address_is_never_contacted(_app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let endpoint = WebhookEndpoint::factory()
            .create()
            .url("https://169.254.169.254/latest/meta-data/")
            .await?;
        let delivery = WebhookDelivery::factory()
            .for_(WebhookDelivery::endpoint, &endpoint)
            .create()
            .await?;

        let delivery = attempt(&delivery).await?;

        assert_eq!(delivery.status, DeliveryStatus::Failed);
        assert!(
            delivery
                .last_error
                .is_some_and(|error| error.contains("169.254.169.254"))
        );
        http.assert_nothing_sent();

        Ok(())
    }

    /// Sin fake: el nombre resuelve a una dirección interna y el cliente se niega a conectar.
    #[laravel::test(app = enabled)]
    async fn a_name_that_resolves_to_an_internal_address_is_refused(_app: Application) -> laravel::Result<()> {
        let endpoint = WebhookEndpoint::factory()
            .create()
            .url("https://localhost:1/hooks")
            .await?;
        let delivery = WebhookDelivery::factory()
            .for_(WebhookDelivery::endpoint, &endpoint)
            .create()
            .await?;

        let delivery = attempt(&delivery).await?;

        assert_eq!(delivery.status, DeliveryStatus::Failed);
        assert!(delivery.last_error.is_some_and(|error| error.contains("red interna")));

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn a_closed_or_missing_delivery_is_not_sent(_app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let delivery = WebhookDelivery::factory().delivered(0).create().await?;

        attempt(&delivery).await?;
        WebhookDeliveryQueued {
            delivery_id: 9_999,
            event: EVENT.into(),
        }
        .dispatch()
        .await?;

        http.assert_nothing_sent();

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn a_disabled_endpoint_closes_it_without_spending_attempts(_app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let endpoint = WebhookEndpoint::factory().inactive().create().await?;
        let delivery = WebhookDelivery::factory()
            .for_(WebhookDelivery::endpoint, &endpoint)
            .create()
            .await?;

        let delivery = attempt(&delivery).await?;

        http.assert_nothing_sent();
        assert_eq!((delivery.status, delivery.attempts), (DeliveryStatus::Exhausted, 0));
        assert!(delivery.last_error.is_some_and(|error| error.contains("desactivado")));

        Ok(())
    }

    /// La cola puede llegar tarde o repetir el trabajo: sólo vale lo que está vencido.
    #[laravel::test(app = enabled)]
    async fn a_delivery_that_is_not_due_is_left_alone(_app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let delivery = WebhookDelivery::factory().retrying_in(60).create().await?;

        let after = attempt(&delivery).await?;

        assert_eq!((after.status, after.attempts), (DeliveryStatus::Failed, 1));
        http.assert_nothing_sent();

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn retry_after_lengthens_the_wait_up_to_a_limit(app: Application) -> laravel::Result<()> {
        app.freeze_second();

        for (header, wait) in [("600", 600), ("5", 60), ("99999999", 43_200), ("nada", 60)] {
            let _http = client::fake().with(
                "example.test/*",
                client::response().status(429).header("retry-after", header),
            );
            let delivery = WebhookDelivery::factory().create().await?;

            let delivery = attempt(&delivery).await?;

            assert_eq!(delivery.status, DeliveryStatus::Failed);
            assert_eq!(
                delivery.next_attempt_at,
                Some((laravel::now() + wait.seconds()).timestamp()),
                "{header}"
            );
        }

        Ok(())
    }

    #[laravel::test(app = with_jitter)]
    async fn the_wait_is_random_but_never_shorter(app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", 503);
        app.freeze_second();
        let mut waits = Vec::new();

        for _ in 0..30 {
            let delivery = attempt(&WebhookDelivery::factory().create().await?).await?;
            let at = delivery.next_attempt_at.unwrap();
            waits.push(at.as_second() - laravel::now().timestamp().as_second());
        }

        assert!(waits.iter().all(|wait| (60..=90).contains(wait)), "{waits:?}");
        assert!(waits.iter().any(|wait| *wait != waits[0]), "{waits:?}");

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn a_410_closes_the_delivery_at_once(_app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", 410);

        let delivery = attempt(&WebhookDelivery::factory().create().await?).await?;

        assert_eq!((delivery.status, delivery.attempts), (DeliveryStatus::Exhausted, 1));
        assert_eq!((delivery.next_attempt_at, delivery.response_status), (None, Some(410)));

        Ok(())
    }

    #[laravel::test(app = custom_statuses)]
    async fn the_statuses_without_retry_are_configurable(_app: Application) -> laravel::Result<()> {
        for (status, expected) in [
            (404, DeliveryStatus::Exhausted),
            (422, DeliveryStatus::Exhausted),
            (410, DeliveryStatus::Failed),
        ] {
            let _http = client::fake().with("example.test/*", status);

            let delivery = attempt(&WebhookDelivery::factory().create().await?).await?;

            assert_eq!(delivery.status, expected, "{status}");
        }

        Ok(())
    }

    #[laravel::test(app = three_attempts)]
    async fn the_outcome_is_announced_once(app: Application) -> laravel::Result<()> {
        let events = event::fake().only::<WebhookDelivered>().only::<WebhookDeliveryFailed>();
        let delivered = WebhookDelivery::factory().create().await?;
        let failing = WebhookDelivery::factory().create().await?;

        {
            let _http = client::fake().with("example.test/*", 201);
            attempt(&delivered).await?;
        }
        events.assert_dispatched_where::<WebhookDelivered>(|event| {
            event.delivery_id == delivered.id && event.response_status == 201 && event.attempts == 1
        });

        let _http = client::fake().with("example.test/*", 500);
        for _ in 0..2 {
            attempt(&failing).await?;
            events.assert_not_dispatched::<WebhookDeliveryFailed>();
            app.travel(1.hours());
        }
        attempt(&failing).await?;
        events.assert_dispatched_where::<WebhookDeliveryFailed>(|event| {
            event.delivery_id == failing.id
                && event.attempts == 3
                && event.response_status == Some(500)
                && event.error == "HTTP 500"
        });
        events.assert_dispatched_times::<WebhookDeliveryFailed>(1);
        events.assert_dispatched_times::<WebhookDelivered>(1);

        Ok(())
    }

    /// Una URL guardada cuando se admitía `http` no sale sin cifrar después de exigir `https`.
    #[laravel::test(app = enabled)]
    async fn https_is_also_required_when_sending(_app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let endpoint = WebhookEndpoint::factory()
            .create()
            .url("http://example.test/hooks")
            .await?;
        let delivery = WebhookDelivery::factory()
            .for_(WebhookDelivery::endpoint, &endpoint)
            .create()
            .await?;

        let delivery = attempt(&delivery).await?;

        assert!(delivery.last_error.is_some_and(|error| error.contains("https")));
        http.assert_nothing_sent();

        Ok(())
    }
}

mod commands {
    use super::*;

    #[laravel::test(app = enabled)]
    async fn dispatch_sends_only_what_is_due(app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let due = WebhookDelivery::factory().create().await?;
        let later = WebhookDelivery::factory().retrying_in(3_600).create().await?;
        WebhookDelivery::factory().delivered(0).create().await?;
        WebhookDelivery::factory().exhausted(0).create().await?;

        app.command("webhooks:dispatch").await.assert_successful();

        http.assert_sent_count(1);
        assert_eq!(status_of(&due).await?, DeliveryStatus::Delivered);
        assert_eq!(status_of(&later).await?, DeliveryStatus::Failed);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn dispatch_can_be_rehearsed(app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let delivery = WebhookDelivery::factory().create().await?;

        app.command("webhooks:dispatch --dry-run")
            .await
            .assert_successful()
            .assert_error_output_contains("se intentarían 1 entrega(s)");

        http.assert_nothing_sent();
        assert_eq!(status_of(&delivery).await?, DeliveryStatus::Pending);

        Ok(())
    }

    #[laravel::test(app = batches_of_two)]
    async fn dispatch_respects_the_batch(app: Application) -> laravel::Result<()> {
        let http = client::fake();
        WebhookDelivery::factory().count(5).create().await?;

        app.command("webhooks:dispatch").await.assert_successful();
        http.assert_sent_count(2);

        app.command("webhooks:dispatch --limit=1").await.assert_successful();
        http.assert_sent_count(3);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn prune_takes_only_old_closed_deliveries(app: Application) -> laravel::Result<()> {
        WebhookDelivery::factory().delivered(40).create().await?;
        WebhookDelivery::factory().exhausted(40).create().await?;
        let recent = WebhookDelivery::factory().delivered(5).create().await?;
        let open = WebhookDelivery::factory()
            .retrying_in(600)
            .create()
            .created_at(laravel::now() - (40 * 24).hours())
            .await?;

        app.command("webhooks:prune --dry-run")
            .await
            .assert_successful()
            .assert_error_output_contains("se borrarían 2 entrega(s) cerrada(s)");
        assert_eq!(WebhookDelivery::query().count().await?, 4);

        app.command("webhooks:prune").await.assert_successful();
        let left = WebhookDelivery::query()
            .order_by(WebhookDelivery::id.asc())
            .pluck(WebhookDelivery::id)
            .await?;
        assert_eq!(left, [recent.id, open.id]);

        app.command("webhooks:prune --days=3").await.assert_successful();
        app.assert_model_missing(&recent).await;
        app.assert_model_exists(&open).await;

        Ok(())
    }

    /// Las cinco del primero vencieron antes, y aun así no llenan el lote.
    #[laravel::test(app = batches_of_two)]
    async fn dispatch_shares_the_batch_between_endpoints(app: Application) -> laravel::Result<()> {
        let _http = client::fake();
        let busy = WebhookEndpoint::factory().create().await?;
        WebhookDelivery::factory()
            .for_(WebhookDelivery::endpoint, &busy)
            .retrying_in(-3_600)
            .count(5)
            .create()
            .await?;
        let other = WebhookDelivery::factory().create().await?;

        app.command("webhooks:dispatch").await.assert_successful();

        assert_eq!(status_of(&other).await?, DeliveryStatus::Delivered);

        Ok(())
    }
}

mod receiving {
    use super::*;

    const BODY: &str = r#"{"event": "orders.created",  "name": "  con espacios  "}"#;

    fn header(secret: &str, offset: i64) -> laravel::Result<String> {
        sign(secret, laravel::now().timestamp().as_second() + offset, BODY.as_bytes())
    }

    async fn post(app: &Application, header: &str, body: &'static str) -> laravel::testing::TestResponse {
        app.post("/api/_test/hooks")
            .header("x-kore-signature", header)
            .header("content-type", "application/json")
            .body(body)
            .await
    }

    #[laravel::test(app = receiving)]
    async fn only_a_fresh_signature_of_the_exact_body_gets_in(app: Application) -> laravel::Result<()> {
        post(&app, &header(INBOUND_SECRET, 0)?, BODY).await.assert_ok();

        post(&app, &header("otro-secreto", 0)?, BODY)
            .await
            .assert_unauthorized();
        post(&app, &header(INBOUND_SECRET, 0)?, r#"{"event":"orders.deleted"}"#)
            .await
            .assert_unauthorized();
        post(&app, &header(INBOUND_SECRET, -600)?, BODY)
            .await
            .assert_unauthorized();
        post(&app, &header(INBOUND_SECRET, 600)?, BODY)
            .await
            .assert_unauthorized();
        post(&app, "sin formato", BODY).await.assert_unauthorized();
        app.post("/api/_test/hooks").await.assert_unauthorized();

        Ok(())
    }

    #[laravel::test(app = receiving_without_a_secret)]
    async fn without_a_secret_the_route_does_not_exist(app: Application) -> laravel::Result<()> {
        post(&app, &header(INBOUND_SECRET, 0)?, BODY).await.assert_not_found();

        Ok(())
    }

    #[laravel::test(app = receiving_with_the_module_off)]
    async fn with_the_module_off_the_route_does_not_exist(app: Application) -> laravel::Result<()> {
        post(&app, &header(INBOUND_SECRET, 0)?, BODY).await.assert_not_found();

        Ok(())
    }
}

mod managing {
    use super::*;

    #[laravel::test(app = internal_network)]
    async fn the_secret_is_generated_and_encrypted(_app: Application) -> laravel::Result<()> {
        let endpoint = endpoints::create(data("https://hub.example.test/hooks", &["*"]), None).await?;

        let secret = endpoint.secret.reveal()?;
        assert_eq!(secret.len(), 48);
        assert!(!format!("{endpoint:?}").contains(secret));
        assert!(json!(endpoint).get("secret").is_none());

        let stored: Option<String> = db::table("webhook_endpoints").value("secret").await?;
        assert!(stored.is_some_and(|stored| !stored.contains(secret)));

        let loaded = WebhookEndpoint::find_or_fail(endpoint.id).await?;
        assert_eq!(loaded.secret.reveal()?, secret);

        Ok(())
    }

    /// El formato cifrado es el de `Encrypted<String>`, con el que se escribieron los existentes.
    #[laravel::test(app = enabled)]
    async fn existing_secrets_can_be_read(_app: Application) -> laravel::Result<()> {
        let endpoint = WebhookEndpoint::factory().create().await?;
        db::table("webhook_endpoints")
            .update(values! { secret: laravel::crypt::encrypt_string("el de antes")? })
            .await?;

        let loaded = WebhookEndpoint::find_or_fail(endpoint.id).await?;
        assert_eq!(loaded.secret.reveal()?, "el de antes");

        Ok(())
    }

    #[laravel::test(app = internal_network)]
    async fn editing_keeps_the_secret(_app: Application) -> laravel::Result<()> {
        let endpoint = WebhookEndpoint::factory().create().await?;
        let mut data = data("https://otro.example.test/hooks", &[EVENT]);
        data.active = false;

        endpoints::update(endpoint.clone(), data).await?;

        let updated = WebhookEndpoint::find_or_fail(endpoint.id).await?;
        assert_eq!(updated.name, "Panel central");
        assert_eq!(updated.url, "https://otro.example.test/hooks");
        assert_eq!(*updated.subscribed_events, [EVENT]);
        assert!(!updated.active);
        assert_eq!(updated.secret.reveal()?, endpoint.secret.reveal()?);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn rotating_repairs_an_unreadable_secret(_app: Application) -> laravel::Result<()> {
        let endpoint = WebhookEndpoint::factory().create().await?;
        break_secret(endpoint.id).await?;
        let broken = WebhookEndpoint::find_or_fail(endpoint.id).await?;
        assert!(matches!(broken.secret.reveal(), Err(UnreadableSecret)));

        endpoints::rotate_secret(broken).await?;

        let rotated = WebhookEndpoint::find_or_fail(endpoint.id).await?;
        assert_eq!(rotated.secret.reveal()?.len(), 48);
        assert_ne!(rotated.secret.reveal()?, endpoint.secret.reveal()?);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn unknown_events_and_http_are_rejected(_app: Application) -> laravel::Result<()> {
        let error = endpoints::create(data("https://8.8.8.8/hooks", &["orders.inventado"]), None)
            .await
            .unwrap_err();
        assert!(error.downcast_ref::<UnknownEvent>().is_some());

        let error = endpoints::create(data("http://8.8.8.8/hooks", &["*"]), None)
            .await
            .unwrap_err();
        assert!(matches!(error.downcast_ref(), Some(Rejection::Insecure)));

        assert_eq!(WebhookEndpoint::query().count().await?, 0);

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn an_endpoint_cannot_point_to_the_internal_network(_app: Application) -> laravel::Result<()> {
        for (url, reason) in [
            ("https://127.0.0.1/hooks", "127.0.0.1"),
            ("https://127.1.2.3/hooks", "127.1.2.3"),
            ("https://0x7f.1/hooks", "127.0.0.1"),
            ("https://2130706433/hooks", "127.0.0.1"),
            ("https://[::1]/hooks", "::1"),
            ("https://169.254.169.254/latest/meta-data/", "169.254.169.254"),
            ("https://[fe80::1]/hooks", "fe80::1"),
            ("https://10.0.0.5/hooks", "10.0.0.5"),
            ("https://172.16.31.9/hooks", "172.16.31.9"),
            ("https://192.168.1.10/hooks", "192.168.1.10"),
            ("https://100.64.0.1/hooks", "100.64.0.1"),
            ("https://[fd00::1]/hooks", "fd00::1"),
            ("https://0.0.0.0/hooks", "0.0.0.0"),
            ("https://[::ffff:127.0.0.1]/hooks", "::ffff:127.0.0.1"),
            ("https://[64:ff9b::7f00:1]/hooks", "64:ff9b::"),
            ("https://[2002:7f00:1::]/hooks", "2002:7f00:1::"),
            ("https://localhost/hooks", "red interna"),
            ("https://receptor.invalid/hooks", "no resuelve"),
        ] {
            let error = endpoints::create(data(url, &["*"]), None).await.unwrap_err();

            assert!(error.downcast_ref::<Rejection>().is_some(), "{url}");
            assert!(error.to_string().contains(reason), "{url}: {error}");
        }

        let endpoint = WebhookEndpoint::factory().create().await?;
        assert!(
            endpoints::update(endpoint, data("https://127.0.0.1:9200/_search", &["*"]))
                .await
                .is_err()
        );

        for url in ["https://8.8.8.8/hooks", "https://[2606:4700:4700::1111]/hooks"] {
            endpoints::create(data(url, &["*"]), None).await?;
        }

        Ok(())
    }
}

#[laravel::test(app = english)]
async fn the_messages_are_translated(_app: Application) {
    assert_eq!(
        laravel::lang::get!("Firma ausente o mal formada."),
        "Missing or malformed signature."
    );
}

mod retrying {
    use super::*;

    #[laravel::test(app = enabled)]
    async fn an_exhausted_delivery_is_queued_again(_app: Application) -> laravel::Result<()> {
        let events = event::fake().only::<WebhookDeliveryQueued>();
        let delivery = WebhookDelivery::factory().exhausted(0).create().await?;

        assert_eq!(retry_delivery(&delivery).await?, RetryOutcome::Queued);

        let queued = WebhookDelivery::find_or_fail(delivery.id).await?;
        assert_eq!((queued.status, queued.attempts), (DeliveryStatus::Pending, 0));
        assert_eq!(queued.response_status, None);
        assert!(queued.last_error.is_some());
        events.assert_dispatched_times::<WebhookDeliveryQueued>(1);

        Ok(())
    }

    /// Manda lo que dice la base, no la copia que tenía quien pulsó el botón.
    #[laravel::test(app = enabled)]
    async fn a_delivery_that_arrived_meanwhile_is_not_reopened(_app: Application) -> laravel::Result<()> {
        let _http = client::fake().with("example.test/*", 200);
        let stale = WebhookDelivery::factory().create().await?;
        attempt(&stale).await?;

        assert_eq!(retry_delivery(&stale).await?, RetryOutcome::AlreadyDone);
        assert_eq!(status_of(&stale).await?, DeliveryStatus::Delivered);

        Ok(())
    }
}

mod toggle {
    use super::*;

    #[laravel::test(app = disabled)]
    async fn off_leaves_only_the_tables(app: Application) -> laravel::Result<()> {
        let http = client::fake();
        let delivery = WebhookDelivery::factory().create().await?;

        app.command("webhooks:dispatch").await.assert_failed();
        app.command("webhooks:prune").await.assert_failed();
        assert!(laravel::resolve::<dyn WebhookPublisher>().await.is_err());
        attempt(&delivery).await?;

        http.assert_nothing_sent();
        app.command("schedule:list")
            .await
            .assert_successful()
            .assert_output_missing("webhooks:");

        Ok(())
    }

    #[laravel::test(app = enabled)]
    async fn on_schedules_the_commands(app: Application) -> laravel::Result<()> {
        app.command("schedule:list")
            .await
            .assert_successful()
            .assert_output_contains("webhooks:dispatch")
            .assert_output_contains("webhooks:prune")
            .assert_output_missing("webhooks:process");

        Ok(())
    }

    #[laravel::test]
    async fn the_defaults_are_safe() {
        let app = laravel::Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_providers(|providers| {
                providers.add(WebhooksServiceProvider::new(EVENTS));
            })
            .create();
        let config = app.config().section::<Webhooks>();

        assert!(!config.enabled);
        assert!(config.require_https);
        assert!(!config.allow_private_networks);
        assert_eq!(config.inbound_secret, None);
        assert_eq!(config.tolerance_seconds, 300);
        assert!(BACKOFF.is_sorted());
        assert!(config.max_attempts as usize > BACKOFF.len());
    }

    #[laravel::test]
    async fn a_timeout_longer_than_the_reservation_does_not_start() {
        for (variable, value) in [("WEBHOOKS_TIMEOUT", "241"), ("WEBHOOKS_PROCESS_TIMEOUT", "0")] {
            let error = configure()
                .with_env(variable, value)
                .create()
                .boot()
                .await
                .err()
                .map(|error| error.to_string());

            assert!(error.is_some_and(|error| error.contains(variable)), "{variable}");
        }
    }
}
