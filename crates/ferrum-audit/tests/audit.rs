use std::collections::BTreeMap;

use ferrum_audit::{Activity, AuditCauser, AuditServiceProvider, Causer, RememberCauser, audited};
use laravel::auth::{Authenticatable, RememberToken};
use laravel::db::{self, Json as JsonColumn};
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::model::{create, model, update};
use laravel::numeric::Decimal;
use laravel::queue::{Queueable, job};
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::{Date, Time};
use serde::{Deserialize, Serialize};

laravel::db::migrations!(fn test_migrations = "tests/migrations");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
enum Status {
    Active,
    Suspended,
}

#[model]
#[derive(Authenticatable)]
struct User {
    id: u64,
    name: String,
    email: String,
    #[serde(skip)]
    password: PasswordHash,
    #[serde(skip)]
    remember_token: Option<RememberToken>,
    permissions: JsonColumn<Vec<String>>,
    status: Status,
    created_at: Timestamp,
    updated_at: Timestamp,
}

audited!(User as "User", only: [name, permissions, status]);

impl AuditCauser for User {
    const KIND: &'static str = "User";

    fn causer_id(&self) -> u64 {
        self.id
    }
}

/// Un campo de cada tipo que admite una columna.
#[model]
struct Sample {
    id: u64,
    label: Option<String>,
    tags: JsonColumn<BTreeMap<String, u32>>,
    price: Decimal,
    ratio: f32,
    weight: f64,
    opens_at: Time,
    day: Date,
    seen_at: Option<Timestamp>,
    code: Uuid,
    active: bool,
    stock: i64,
    created_at: Timestamp,
    updated_at: Timestamp,
}

audited!(Sample as "Sample", only: [
    label, tags, price, ratio, weight, opens_at, day, seen_at, code, active, stock,
]);

#[derive(Queueable)]
struct SuspendUser {
    id: u64,
}

#[job]
impl SuspendUser {
    async fn handle(self) -> laravel::Result<()> {
        let mut user = User::find_or_fail(self.id).await?;

        update!(user {
            status: Status::Suspended
        })
        .await
    }
}

async fn rename(Params(id): Params<u64>) -> laravel::Result<&'static str> {
    let mut user = User::find_or_fail(id).await?;
    update!(user { name: "Ada Byron" }).await?;

    Ok("hecho")
}

async fn suspend_later(Params(id): Params<u64>) -> laravel::Result<&'static str> {
    SuspendUser { id }.dispatch().await?;

    Ok("en cola")
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("BCRYPT_ROUNDS", "4"), ("QUEUE_CONNECTION", "database")])
        .with_migrations(test_migrations())
        .with_providers(|providers| {
            providers.add(AuditServiceProvider);
        })
        .with_services(|app| {
            app.discover(env!("CARGO_CRATE_NAME"));
        })
        .with_auth(|auth, _| {
            auth.session::<laravel::model::Users<User>>();
        })
        .with_middleware(|middleware, _| {
            middleware.web(|web| {
                web.append(RememberCauser::<User>::new());
            });
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/rename/{id}", rename);
                route.get("/suspend/{id}", suspend_later);
            });
        })
        .refresh_database()
}

fn create() -> Application {
    configure().create()
}

fn turned_off() -> Application {
    configure().with_env("AUDIT_ENABLED", "false").create()
}

async fn user(name: &str) -> laravel::Result<User> {
    create!(User {
        name,
        email: format!("{name}@example.com"),
        password: "secreta-123",
        permissions: JsonColumn(vec!["users.view".to_owned()]),
        status: Status::Active,
    })
    .await
}

async fn last() -> laravel::Result<Activity> {
    Activity::query().order_by(Activity::id.desc()).first_or_fail().await
}

#[laravel::test(app = create)]
async fn a_model_leaves_a_line_when_it_is_created_changed_and_deleted(_app: Application) -> laravel::Result<()> {
    let mut user = user("Ada").await?;
    let created = last().await?;

    assert_eq!(
        (created.description.as_str(), created.subject_id),
        ("created", Some(user.id))
    );
    assert_eq!(created.subject_type.as_deref(), Some("User"));
    assert_eq!(created.log_name.as_deref(), Some("default"));
    assert_eq!((created.causer_type, created.causer_id), (None, None));
    assert_eq!(
        created.attribute_changes,
        Some(json!({ "attributes": { "name": "Ada", "permissions": ["users.view"], "status": "active" } }))
    );

    update!(user {
        name: "Ada Byron",
        status: Status::Suspended
    })
    .await?;
    assert_eq!(
        last().await?.attribute_changes,
        Some(json!({
            "attributes": { "name": "Ada Byron", "status": "suspended" },
            "old": { "name": "Ada", "status": "active" },
        }))
    );

    // Ni lo que no cambia ni lo que no está en la lista dejan rastro...
    let before = Activity::query().count().await?;
    let name = user.name.clone();
    update!(user { name }).await?;
    update!(user {
        password: "otra-clave-1"
    })
    .await?;
    assert_eq!(Activity::query().count().await?, before);

    user.delete().await?;
    let deleted = last().await?;

    assert_eq!(deleted.event.as_deref(), Some("deleted"));
    assert_eq!(
        deleted.attribute_changes,
        Some(json!({ "old": { "name": "Ada Byron", "permissions": ["users.view"], "status": "suspended" } }))
    );

    Ok(())
}

#[laravel::test(app = create)]
async fn permissions_in_a_json_column_keep_their_old_value(_app: Application) -> laravel::Result<()> {
    let mut user = user("Ada").await?;
    let permissions = JsonColumn(vec!["users.view".to_owned(), "users.edit".to_owned()]);

    update!(user { permissions }).await?;

    assert_eq!(
        last().await?.attribute_changes,
        Some(json!({
            "attributes": { "permissions": ["users.view", "users.edit"] },
            "old": { "permissions": ["users.view"] },
        }))
    );

    Ok(())
}

#[laravel::test(app = create)]
async fn every_column_type_keeps_its_old_value(_app: Application) -> laravel::Result<()> {
    let price = |text: &str| text.parse::<Decimal>().expect("un decimal");
    let first = Uuid::from_u128(1);
    let mut sample = create!(Sample {
        label: None::<String>,
        tags: JsonColumn(BTreeMap::from([("a".to_owned(), 1)])),
        price: price("10.50"),
        ratio: 0.5_f32,
        weight: 1.25,
        opens_at: laravel::time::civil::time(8, 30, 0, 0),
        day: laravel::time::civil::date(2026, 12, 1),
        seen_at: Timestamp::from_second(1_000).expect("una fecha"),
        code: first,
        active: true,
        stock: 3_i64,
    })
    .await?;

    update!(sample {
        label: "nueva",
        tags: JsonColumn(BTreeMap::from([("b".to_owned(), 2)])),
        price: price("11.75"),
        ratio: 0.25_f32,
        weight: 2.5,
        opens_at: laravel::time::civil::time(9, 0, 0, 0),
        day: laravel::time::civil::date(2026, 12, 2),
        seen_at: None::<Timestamp>,
        code: Uuid::from_u128(2),
        active: false,
        stock: 4_i64,
    })
    .await?;

    let changes = last().await?.attribute_changes.expect("los cambios");

    assert_eq!(
        changes["old"],
        json!({
            "label": null, "tags": { "a": 1 }, "price": "10.50", "ratio": 0.5, "weight": 1.25,
            "opens_at": "08:30:00", "day": "2026-12-01", "seen_at": "1970-01-01T00:16:40Z",
            "code": first, "active": true, "stock": 3,
        })
    );
    assert_eq!(changes["attributes"]["price"], json!("11.75"));
    assert_eq!(changes["attributes"]["seen_at"], json!(null));
    assert_eq!(changes["attributes"].as_object().map(|new| new.len()), Some(11));

    Ok(())
}

#[laravel::test(app = create)]
async fn the_line_is_undone_with_the_change(_app: Application) -> laravel::Result<()> {
    let mut user = user("Ada").await?;
    let before = Activity::query().count().await?;

    let undone: laravel::Result<()> = db::transaction(async |_| {
        update!(user { name: "Otra" }).await?;
        assert_eq!(Activity::query().count().await?, before + 1);

        Err(laravel::Error::msg("se deshace"))
    })
    .await;

    assert!(undone.is_err());
    assert_eq!(Activity::query().count().await?, before);

    Ok(())
}

#[laravel::test(app = create)]
async fn the_request_remembers_who_makes_it(app: Application) -> laravel::Result<()> {
    let admin = user("Grace").await?;
    let target = user("Ada").await?;

    app.get(format!("/rename/{}", target.id))
        .acting_as(&admin)
        .await
        .assert_ok();
    let line = last().await?;
    assert_eq!(
        (line.causer_type.as_deref(), line.causer_id),
        (Some("User"), Some(admin.id))
    );

    app.get(format!("/rename/{}", admin.id)).await.assert_ok();
    let line = last().await?;
    assert_eq!((line.subject_id, line.causer_id), (Some(admin.id), None));

    Ok(())
}

#[laravel::test(app = create)]
async fn a_queued_job_keeps_the_causer_of_who_queued_it(app: Application) -> laravel::Result<()> {
    let admin = user("Grace").await?;
    let target = user("Ada").await?;
    let anonymous = user("Joan").await?;

    app.get(format!("/suspend/{}", target.id))
        .acting_as(&admin)
        .await
        .assert_ok();
    app.get(format!("/suspend/{}", anonymous.id)).await.assert_ok();
    // Aún no ha corrido ninguno: lo hace el worker, fuera de la petición...
    assert_eq!(last().await?.event.as_deref(), Some("created"));

    app.command("queue:work --stop-when-empty").await.assert_successful();

    let lines = Activity::query()
        .filter(Activity::event.eq("updated"))
        .order_by(Activity::id.asc())
        .get()
        .await?;
    let causers: Vec<_> = lines.iter().map(|line| (line.subject_id, line.causer_id)).collect();

    assert_eq!(causers, [(Some(target.id), Some(admin.id)), (Some(anonymous.id), None)]);
    assert_eq!(lines[0].causer_type.as_deref(), Some("User"));

    Ok(())
}

#[laravel::test(app = create)]
async fn anything_can_be_recorded_by_hand(_app: Application) -> laravel::Result<()> {
    let properties = json!({ "keys": ["organization.phone"] });

    ferrum_audit::remember(&Causer::new("User", 7));
    Activity::record(
        "settings",
        "settings.updated",
        ferrum_audit::causer(),
        properties.clone(),
    )
    .await?;

    let line = last().await?;
    assert_eq!(line.log_name.as_deref(), Some("settings"));
    assert_eq!((line.causer_type.as_deref(), line.causer_id), (Some("User"), Some(7)));
    assert_eq!(line.properties, Some(properties));

    Activity::record("settings", "settings.reset", None, json!({})).await?;
    assert_eq!(last().await?.causer_id, None);

    Ok(())
}

#[laravel::test(app = create)]
async fn cleaning_deletes_only_what_is_old(app: Application) -> laravel::Result<()> {
    app.travel(-(400 * 24).hours());
    user("Ada").await?;
    app.travel_back();
    user("Grace").await?;

    app.command("activitylog:clean --days=500").await.assert_successful();
    app.command("activitylog:clean --dry-run")
        .await
        .assert_successful()
        .assert_error_output_contains("se borrarían 1");
    assert_eq!(Activity::query().count().await?, 2);

    app.command("activitylog:clean").await.assert_successful();
    assert_eq!(Activity::query().count().await?, 1);

    app.command("schedule:list")
        .await
        .assert_output_contains("activitylog:clean");

    Ok(())
}

#[laravel::test(app = turned_off)]
async fn turned_off_it_writes_nothing_and_has_no_command(app: Application) -> laravel::Result<()> {
    let user = user("Ada").await?;
    user.delete().await?;
    Activity::record("settings", "settings.updated", None, json!({})).await?;

    assert_eq!(Activity::query().count().await?, 0);
    app.command("activitylog:clean").await.assert_failed();
    app.command("schedule:list")
        .await
        .assert_output_missing("activitylog:clean");

    Ok(())
}

#[laravel::test]
async fn a_retention_of_zero_days_does_not_boot() {
    let error = configure()
        .with_env("AUDIT_RETENTION_DAYS", "0")
        .create()
        .boot()
        .await
        .expect_err("no debería arrancar");

    assert!(format!("{error:?}").contains("AUDIT_RETENTION_DAYS"));
}
