#![allow(clippy::panic, clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Custom, GUARD, Stuck, TOKEN, alert_file};
use ferrum_health::checks::{DebugMode, Ping};
use ferrum_health::{
    Check, HealthAlert, HealthCheckResult, HealthConfig, HealthStatus, Outcome, RegistersHealthChecks, latest, refresh,
};
use laravel::config::app::Environment;
use laravel::config::mail::MailerConfig;
use laravel::http::client;
use laravel::mail::{Email, SentMessage, Transport};
use laravel::testing::prelude::*;
use laravel::{cache, mail};

fn create() -> Application {
    common::configure().create()
}

fn with_token() -> Application {
    common::configure().with_env("HEALTH_SECRET_TOKEN", TOKEN).create()
}

fn with_alerts() -> Application {
    common::configure().with_env("HEALTH_NOTIFICATION_MAIL", GUARD).create()
}

/// Un proveedor de correo que rechaza el primer envío.
#[derive(Default)]
struct Flaky(AtomicUsize);

impl Transport for Flaky {
    async fn send(&self, _email: &Email) -> laravel::Result<SentMessage> {
        match self.0.fetch_add(1, Ordering::Relaxed) {
            0 => Err(laravel::Error::msg("el proveedor no responde")),
            sent => Ok(SentMessage::new(sent.to_string())),
        }
    }
}

fn with_a_flaky_mailer() -> Application {
    common::configure()
        .with_envs([("HEALTH_NOTIFICATION_MAIL", GUARD), ("MAIL_MAILER", "flaky")])
        .with_config(|config, _| {
            config.mail.add_mailer("flaky", MailerConfig::custom("flaky"));
        })
        .with_services(|app| {
            app.mail().extend("flaky", async |_, _| Ok(Flaky::default()));
        })
        .create()
}

fn with_external_heartbeat() -> Application {
    common::configure()
        .with_env("SCHEDULE_HEARTBEAT_URL", "https://latidos.example.com/abc")
        .create()
}

fn with_custom_checks() -> Application {
    common::configure()
        .with_env("HEALTH_CHECK_TIMEOUT_SECONDS", "1")
        .with_services(|app| {
            app.health_checks()
                .remove("Queue")
                .add(Custom("Cache", || Ok(Outcome::ok("Sustituida"))))
                .add(Custom("Error", || Err(laravel::Error::msg("se cayó"))))
                .add(Custom("Panico", || panic!("pánico de prueba")))
                .add(Custom("Texto", || {
                    Ok(Outcome::warning("a".repeat(300), "con un\0nulo"))
                }))
                .add(Stuck);
        })
        .create()
}

async fn status_of(name: &str) -> laravel::Result<HealthStatus> {
    let result = HealthCheckResult::query()
        .filter(HealthCheckResult::check_name.eq(name))
        .order_by(HealthCheckResult::id.desc())
        .first_or_fail()
        .await?;

    Ok(result.status)
}

#[laravel::test]
async fn only_the_table_exists_when_it_is_off() {
    let app = common::configure()
        .with_envs([("HEALTH_ENABLED", "false"), ("HEALTH_SECRET_TOKEN", TOKEN)])
        .create();

    app.command("health:check").await.assert_failed();
    app.command("schedule:list").await.assert_output_missing("health:");
    app.get("/health/json")
        .header("X-Secret-Token", TOKEN)
        .await
        .assert_not_found();
    app.assert_database_empty("health_check_result_history_items").await;
}

#[laravel::test(app = with_token)]
async fn the_json_requires_the_secret_token(app: Application) {
    app.get("/health/json").await.assert_forbidden();
    app.get("/health/json")
        .header("X-Secret-Token", "otro")
        .await
        .assert_forbidden();

    app.get("/health/json?fresh=1")
        .header("X-Secret-Token", TOKEN)
        .await
        .assert_ok()
        .assert_json_path("checkResults.0.name", "Database")
        .assert_json_path("checkResults.0.status", "ok");
    app.get("/health/json")
        .header("X-Secret-Token", TOKEN)
        .await
        .assert_ok()
        .assert_json_path("checkResults.4.name", "Queue");
}

#[laravel::test]
async fn without_a_configured_token_the_json_is_closed() {
    for token in ["", "  "] {
        let app = common::configure().with_env("HEALTH_SECRET_TOKEN", token).create();

        app.get("/health/json").await.assert_forbidden();
        app.get("/health/json")
            .header("X-Secret-Token", token)
            .await
            .assert_forbidden();
    }
}

#[laravel::test(app = with_token)]
async fn the_configuration_does_not_print_the_token(app: Application) {
    assert!(!format!("{:?}", app.config().section::<HealthConfig>()).contains(TOKEN));
}

#[laravel::test(app = create)]
async fn a_stopped_schedule_or_queue_is_noticed(app: Application) -> laravel::Result<()> {
    app.command("health:check").await.assert_successful();
    assert_eq!(status_of("Schedule").await?, HealthStatus::Failed);
    assert_eq!(status_of("Queue").await?, HealthStatus::Failed);
    app.command("health:check --fail-command-on-failing-check")
        .await
        .assert_failed();

    app.command("health:schedule-check-heartbeat").await.assert_successful();
    app.command("health:check").await.assert_successful();
    assert_eq!(status_of("Schedule").await?, HealthStatus::Ok);
    assert_eq!(status_of("Queue").await?, HealthStatus::Ok);

    app.travel(7.minutes());
    app.command("health:check").await.assert_successful();
    assert_eq!(status_of("Schedule").await?, HealthStatus::Failed);

    Ok(())
}

#[laravel::test(app = with_external_heartbeat)]
async fn the_heartbeat_reaches_the_external_monitor(app: Application) {
    let http = client::fake();

    app.command("health:schedule-check-heartbeat").await.assert_successful();

    http.assert_sent(|request| request.url() == "https://latidos.example.com/abc");
}

#[laravel::test(app = with_external_heartbeat)]
async fn a_failed_heartbeat_does_not_reveal_its_address(app: Application) {
    let _http = client::fake().with("latidos.example.com/*", client::failed_connection());

    app.command("health:schedule-check-heartbeat")
        .await
        .assert_failed()
        .assert_error_output_contains("SCHEDULE_HEARTBEAT_URL")
        .assert_error_output_missing("latidos.example.com");
}

#[laravel::test(app = with_alerts)]
async fn failures_are_mailed_once_an_hour(app: Application) {
    let mail = mail::fake();

    app.command("health:check --no-notification").await.assert_successful();
    mail.assert_nothing_sent();

    app.command("health:check").await.assert_successful();
    app.command("health:check").await.assert_successful();
    mail.assert_sent_times::<HealthAlert>(1);
    mail.assert_sent_to::<HealthAlert>(GUARD);

    app.travel(61.minutes());
    app.command("health:check").await.assert_successful();
    mail.assert_sent_times::<HealthAlert>(2);
}

/// Otro servidor ya avisó: comparten la caché, pero no el archivo.
#[laravel::test(app = with_alerts)]
async fn the_silence_is_shared_through_the_cache(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    cache::add("health:alerted", true, 60.minutes()).await?;

    app.command("health:check").await.assert_successful();

    mail.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = with_a_flaky_mailer)]
async fn an_alert_that_was_not_sent_does_not_silence_the_next(app: Application) -> laravel::Result<()> {
    app.command("health:check").await.assert_failed();
    assert_eq!(cache::get::<bool>("health:alerted").await?, None);
    assert!(!alert_file(&app).exists());

    app.command("health:check").await.assert_successful();
    assert_eq!(cache::get::<bool>("health:alerted").await?, Some(true));
    assert!(alert_file(&app).exists());

    Ok(())
}

#[laravel::test(app = common::broken)]
async fn it_alerts_without_database_or_cache_and_without_flooding(app: Application) {
    let mail = mail::fake();

    app.command("health:check").await.assert_failed();
    app.command("health:check").await.assert_failed();

    mail.assert_sent_times::<HealthAlert>(1);
    mail.assert_sent_where::<HealthAlert>(|sent| {
        let text = sent.mailable().lines.join("\n");

        text.contains("Base de datos") && text.contains("Caché") && text.contains("No se guardaron")
    });

    app.travel(61.minutes());
    app.command("health:check").await.assert_failed();
    mail.assert_sent_times::<HealthAlert>(2);
}

/// `without_overlapping` y `on_one_runner` necesitan la caché: con ella caída, la tarea no corre.
#[laravel::test(app = common::broken)]
async fn the_schedule_checks_without_the_cache(app: Application) {
    let mail = mail::fake();

    app.command("schedule:run").await;

    mail.assert_sent_times::<HealthAlert>(1);
}

/// Con el disco lleno tampoco se puede apuntar el aviso en el archivo.
#[laravel::test]
async fn with_nowhere_to_note_the_alert_it_goes_out_on_the_hour() {
    let app = common::without_database()
        .with_envs([
            ("DATABASE_URL", common::NOWHERE),
            ("CACHE_STORE", "database"),
            ("HEALTH_NOTIFICATION_MAIL", GUARD),
            ("HEALTH_ALERT_FILE", "."),
        ])
        .create();
    let mail = app.scope(async || mail::fake()).await;

    for (time, sent) in [
        ("2027-01-01T10:59:00Z", 0),
        ("2027-01-01T11:00:00Z", 1),
        ("2027-01-01T11:01:00Z", 1),
    ] {
        app.travel_to(time.parse::<laravel::time::Timestamp>().unwrap());
        app.command("health:check").await.assert_failed();
        mail.assert_sent_times::<HealthAlert>(sent);
    }
}

#[laravel::test(app = common::broken)]
async fn the_json_answers_without_the_database(app: Application) {
    for path in ["/health/json", "/health/json?fresh=1"] {
        app.get(path)
            .header("X-Secret-Token", TOKEN)
            .await
            .assert_ok()
            .assert_json_path("checkResults.0.name", "Database")
            .assert_json_path("checkResults.0.status", "crashed");
    }
}

#[laravel::test(app = create)]
async fn only_one_server_checks_each_minute(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    app.command("schedule:run").await.assert_successful();
    app.command("schedule:run").await.assert_successful();
    assert_eq!(HealthCheckResult::query().count().await?, 5);

    app.travel(1.minute());
    app.command("schedule:run").await.assert_successful();
    assert_eq!(HealthCheckResult::query().count().await?, 10);

    Ok(())
}

#[laravel::test(app = with_custom_checks)]
async fn each_project_registers_its_own_checks(_app: Application) -> laravel::Result<()> {
    let report = refresh().await?;
    assert!(report.not_stored.is_none(), "{:?}", report.not_stored);

    let stored = latest().await?;
    let summary: Vec<_> = stored
        .iter()
        .filter(|result| result.check_name != "UsedDiskSpace")
        .map(|result| (result.check_name.as_str(), result.status))
        .collect();
    assert_eq!(
        summary,
        [
            ("Database", HealthStatus::Ok),
            ("Cache", HealthStatus::Ok),
            ("Schedule", HealthStatus::Failed),
            ("Error", HealthStatus::Crashed),
            ("Panico", HealthStatus::Crashed),
            ("Texto", HealthStatus::Warning),
            ("Atascada", HealthStatus::Crashed),
        ]
    );
    assert_eq!(stored[1].short_summary, "Sustituida");
    assert_eq!(stored[4].notification_message, "se cayó");
    assert_eq!(stored[7].notification_message, "No respondió en 1 segundos.");

    Ok(())
}

#[laravel::test(app = create)]
async fn the_history_is_kept_for_five_days(app: Application) -> laravel::Result<()> {
    app.command("health:check").await.assert_successful();
    let checks = HealthCheckResult::query().count().await?;

    app.travel(121.hours());
    app.command("health:check").await.assert_successful();

    assert_eq!(HealthCheckResult::query().count().await?, checks);

    Ok(())
}

#[laravel::test]
async fn debug_mode_only_fails_in_production() {
    for (environment, status) in [
        (Environment::Local, HealthStatus::Ok),
        (Environment::Production, HealthStatus::Failed),
    ] {
        let app = common::without_database()
            .with_config(move |config, _| config.app.env = environment.clone())
            .create();

        let outcome = app.scope(async || DebugMode.run().await).await.unwrap();
        assert_eq!(outcome.status, status);
    }
}

#[laravel::test(app = create)]
async fn a_ping_does_not_reveal_the_address(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("bien.example.com/*", 204)
        .with("mal.example.com/*", 503)
        .with("nada.example.com/*", client::failed_connection());
    let ping = async |host: &str| {
        Ping::new("Pagos", "Pagos", format!("https://{host}.example.com/secreto"))
            .run()
            .await
    };

    assert_eq!(ping("bien").await?.status, HealthStatus::Ok);
    assert_eq!(ping("mal").await?.message, "Respondió con el código 503.");
    assert_eq!(ping("nada").await?.message, "No hubo respuesta.");

    Ok(())
}

#[cfg(feature = "redis")]
#[laravel::test]
async fn redis_crashes_when_it_does_not_answer() {
    let app = common::without_database()
        .with_env("REDIS_URL", "redis://127.0.0.1:1")
        .create();

    assert!(
        app.scope(async || ferrum_health::checks::Redis.run().await)
            .await
            .is_err()
    );
}
