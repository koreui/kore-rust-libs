//! El aislamiento de filas con modelos de inquilino que sólo existen aquí.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::LazyLock;

use ferrum_tenancy::{
    BelongsToTenant, Domain, ForTenants, NoTenant, Tenant, TenantId, belongs_to_tenant, cache_key, central, identify,
    storage_path, tenant_id,
};
use laravel::console::{Console, clap};
use laravel::event::{Event, listener};
use laravel::model::{Draft, HasMany, Hooks, create, model, row, update};
use laravel::prelude::*;
use laravel::queue::{Queueable, job};
use laravel::stream::StreamExt;
use laravel::testing::prelude::*;
use laravel::{cache, db, task};
use serde_json::json;
use tokio::sync::Barrier;

#[model(hooks)]
pub struct Order {
    pub id: u64,
    pub tenant_id: TenantId,
    pub code: String,
    pub total: i64,

    #[has_many(filter = OrderLine::in_tenant())]
    pub order_lines: HasMany<OrderLine>,
    #[has_many]
    pub unfiltered_lines: HasMany<OrderLine>,
}

belongs_to_tenant!(Order);

#[model(hooks)]
pub struct OrderLine {
    pub id: u64,
    pub tenant_id: TenantId,
    pub order_id: u64,
    pub sku: String,
}

belongs_to_tenant!(OrderLine, own_hooks);

impl Hooks for OrderLine {
    async fn creating(line: &mut Draft<Self>) -> laravel::Result<()> {
        ferrum_tenancy::creating(line)
    }
}

/// Todas las peticiones de `concurrent_requests_do_not_mix` esperan aquí, ya identificadas.
static ARRIVED: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(8));

async fn show(order: Order) -> Json<Order> {
    Json(order)
}

async fn index() -> laravel::Result<Json<Vec<String>>> {
    Ok(Json(Order::scoped()?.pluck(Order::code).await?))
}

async fn interleaved() -> laravel::Result<Json<Vec<String>>> {
    ARRIVED.wait().await;
    let spawned = task::spawn(async { Order::scoped()?.pluck(Order::code).await }).await??;
    let loaded = Order::scoped()?.get().await?;
    assert_eq!(loaded.into_iter().map(|order| order.code).collect::<Vec<_>>(), spawned);

    Ok(Json(spawned))
}

#[derive(Queueable)]
struct CountOrders;

#[job]
impl CountOrders {
    async fn handle(self) -> laravel::Result<()> {
        let codes = Order::scoped()?.pluck(Order::code).await?;

        cache::put("job", (tenant_id(), codes), 1.minute()).await
    }
}

#[derive(Event, Queueable)]
struct OrderPlaced {
    order: Order,
}

#[listener(queued)]
async fn note_placed_orders(event: Event<OrderPlaced>) -> laravel::Result<()> {
    cache::put("listener", (tenant_id(), &event.order.code), 1.minute()).await
}

async fn place() -> laravel::Result<&'static str> {
    let order = create!(Order {
        code: "NUEVO",
        total: 1
    })
    .await?;
    CountOrders.dispatch().await?;
    OrderPlaced { order }.dispatch().await?;

    Ok("ok")
}

#[derive(clap::Parser)]
#[command(name = "orders:audit")]
struct Audit {
    #[command(flatten)]
    tenants: ForTenants,
}

#[laravel::console::command]
impl Audit {
    async fn handle(self, app: &Application, console: &mut Console) -> laravel::Result<u8> {
        self.tenants
            .run(app, console, async |tenant| {
                if tenant.plan.as_deref() == Some("roto") {
                    return Err(laravel::Error::msg("sin datos"));
                }

                let codes = Order::scoped()?.pluck(Order::code).await?;
                CountOrders.dispatch().await?;

                cache::put(&format!("audit:{}", tenant.id), codes, 1.minute()).await
            })
            .await
    }
}

mod jobs {
    laravel::queue::tables!();
}

fn configured(tenancy: &'static str, queue: &'static str) -> Application {
    common::configure()
        .with_envs([("TENANCY_ENABLED", tenancy), ("QUEUE_CONNECTION", queue)])
        .with_events(|events, _| {
            events.discover(env!("CARGO_CRATE_NAME"));
        })
        .with_commands(|commands, _| {
            commands.add::<Audit>();
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/_test/orders", index);
                route.get("/_test/orders/{order}", show);
                route.get("/_test/interleaved", interleaved);
                route.get("/_test/place", place);
            });
            routing.api(|route| {
                route.get("/_test/orders/{order}", show);
            });
        })
        .create()
}

fn enabled() -> Application {
    configured("true", "sync")
}

fn with_worker() -> Application {
    configured("true", "database")
}

fn disabled() -> Application {
    configured("false", "sync")
}

struct World {
    acme: Order,
    globex: Order,
}

/// Acme tiene A1 y A2; Globex, G1. Cada pedido, una línea.
async fn world() -> laravel::Result<World> {
    let connection = db::default_connection()?;
    connection
        .schema()
        .create("orders", |table| {
            table.id();
            table.string("tenant_id");
            table.string("code");
            table.big_integer("total");
            table
                .foreign("tenant_id")
                .references("tenants", "id")
                .cascade_on_delete();
            table.unique(["tenant_id", "code"]);
            table.unique(["tenant_id", "id"]);
        })
        .await?;
    connection
        .schema()
        .create("order_lines", |table| {
            table.id();
            table.string("tenant_id");
            table.foreign_id("order_id");
            table.string("sku");
            table
                .foreign(["tenant_id", "order_id"])
                .references("orders", ["tenant_id", "id"])
                .cascade_on_delete();
        })
        .await?;

    for id in ["acme", "globex"] {
        create!(Tenant { id, name: id }).await?;
        create!(Domain {
            domain: format!("{id}.test"),
            tenant_id: id
        })
        .await?;
    }

    central(async {
        let mut orders = Vec::new();

        for (tenant, code, total) in [("acme", "A1", 10), ("acme", "A2", 20), ("globex", "G1", 40)] {
            let tenant_id = TenantId::of(&Tenant::find_or_fail(tenant).await?)?;
            let order = create!(Order {
                tenant_id: &tenant_id,
                code,
                total
            })
            .await?;
            create!(OrderLine {
                tenant_id,
                order_id: order.id,
                sku: code
            })
            .await?;
            orders.push(order);
        }

        let globex = orders.remove(2);
        let acme = orders.remove(0);

        Ok(World { acme, globex })
    })
    .await
}

async fn all_codes() -> Vec<String> {
    central(async { Order::scoped().unwrap().order_by(Order::code).pluck(Order::code).await })
        .await
        .unwrap()
}

fn is_foreign<T: std::fmt::Debug>(result: laravel::Result<T>) -> bool {
    ferrum_tenancy::is_foreign(&result.unwrap_err())
}

#[laravel::test(app = enabled)]
async fn without_a_tenant_nothing_is_returned(_app: Application) -> laravel::Result<()> {
    let world = world().await?;

    assert!(Order::scoped().is_err());
    assert_eq!(Order::query().filter(Order::in_tenant()).count().await?, 0);
    assert!(Order::query().get().await.is_err());
    assert!(Order::find(world.acme.id).await.is_err());
    assert!(create!(Order { code: "X", total: 1 }).await.is_err());
    assert!(world.acme.clone().delete().await.is_err());
    assert!(TenantId::current().is_err());

    // `central` es la vía explícita, y no alcanza a lo que se lance en otra tarea...
    assert_eq!(all_codes().await, ["A1", "A2", "G1"]);
    let spawned = central(async { task::spawn(async { Order::scoped().is_err() }).await }).await?;
    assert!(spawned);
    assert!(Order::scoped().is_err());

    Ok(())
}

#[laravel::test(app = enabled)]
async fn reads_only_see_the_current_tenant(_app: Application) -> laravel::Result<()> {
    let world = world().await?;
    identify("acme")?;
    let orders = || Order::scoped();

    assert_eq!(orders()?.order_by(Order::code).pluck(Order::code).await?, ["A1", "A2"]);
    assert_eq!(orders()?.get().await?.len(), 2);
    assert_eq!(orders()?.count().await?, 2);
    assert_eq!(orders()?.sum(Order::total).await?, Some(30));
    assert_eq!(orders()?.max(Order::total).await?, Some(20));
    assert!(!orders()?.filter(Order::code.eq("G1")).exists().await?);
    // Un `|` del llamador no escapa del filtro...
    assert_eq!(
        orders()?
            .filter(Order::code.eq("G1") | Order::total.gt(0))
            .count()
            .await?,
        2
    );
    assert_eq!(orders()?.paginate(10).await?.total(), 2);

    assert!(orders()?.find(world.acme.id).await?.is_some());
    assert!(orders()?.find(world.globex.id).await?.is_none());

    Ok(())
}

#[laravel::test(app = enabled)]
async fn unscoped_reads_of_foreign_rows_fail(_app: Application) -> laravel::Result<()> {
    let world = world().await?;
    identify("acme")?;

    assert!(Order::find(world.acme.id).await?.is_some());
    assert!(is_foreign(Order::find(world.globex.id).await));
    assert!(is_foreign(Order::all().await));
    assert!(is_foreign(Order::first_where(Order::code.eq("G1")).await));
    assert!(is_foreign(Order::destroy([world.globex.id]).await));
    assert!(is_foreign(world.globex.fresh().await));
    assert_eq!(all_codes().await, ["A1", "A2", "G1"]);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn route_binding_hides_foreign_rows(app: Application) -> laravel::Result<()> {
    let world = world().await?;
    let at = |prefix: &str, id: u64| format!("{prefix}/_test/orders/{id}");

    app.get(at("", world.acme.id))
        .header("host", "acme.test")
        .await
        .assert_ok()
        .assert_see("A1");
    app.get("/_test/orders")
        .header("host", "globex.test")
        .await
        .assert_exact_json(json!(["G1"]));

    // Ajeno e inexistente responden lo mismo: la respuesta no delata qué ids existen...
    for prefix in ["", "/api"] {
        let foreign = app
            .get(at(prefix, world.globex.id))
            .header("host", "acme.test")
            .header("accept", "application/json")
            .await;
        let missing = app
            .get(at(prefix, 999_999))
            .header("host", "acme.test")
            .header("accept", "application/json")
            .await;
        foreign.assert_not_found();
        missing.assert_not_found();
        assert_eq!(foreign.text(), missing.text());
    }

    // En un dominio central no hay inquilino que valga...
    app.get("/_test/orders").await.assert_server_error();
    app.get(at("", world.acme.id)).await.assert_server_error();

    Ok(())
}

#[laravel::test(app = enabled)]
async fn creating_fills_the_tenant_and_rejects_another(_app: Application) -> laravel::Result<()> {
    let world = world().await?;
    let globex = world.globex.tenant_id.clone();
    identify("acme")?;

    let order = create!(Order { code: "A3", total: 1 }).await?;
    assert_eq!(order.tenant_id.as_str(), "acme");
    // El mismo código que Globex: la unicidad es por inquilino...
    create!(Order { code: "G1", total: 1 }).await?;

    assert!(is_foreign(
        create!(Order {
            tenant_id: &globex,
            code: "X",
            total: 1
        })
        .await
    ));
    assert!(is_foreign(TenantId::of(&Tenant::find_or_fail("globex").await?)));

    let line = create!(world.acme.order_lines() { sku: "L" }).await?;
    assert_eq!(line.tenant_id.as_str(), "acme");
    // La clave compuesta impide colgar una línea propia de un pedido ajeno...
    assert!(
        create!(OrderLine {
            order_id: world.globex.id,
            sku: "L"
        })
        .await
        .is_err()
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn updates_and_deletes_stay_in_the_tenant(_app: Application) -> laravel::Result<()> {
    let mut world = world().await?;
    let globex = world.globex.tenant_id.clone();
    identify("acme")?;

    assert_eq!(update!(Order::scoped()? { total: 0 }).await?, 2);
    assert!(is_foreign(update!(world.globex { total: 0 }).await));
    assert!(is_foreign(update!(world.acme { tenant_id: globex }).await));
    assert!(is_foreign(world.globex.clone().delete().await));
    update!(world.acme { code: "A9" }).await?;
    world.acme.delete().await?;
    assert_eq!(Order::scoped()?.delete().await?, 1);

    let left = central(async { Order::scoped()?.get().await }).await?;
    assert_eq!(
        left.iter()
            .map(|order| (order.code.as_str(), order.total))
            .collect::<Vec<_>>(),
        [("G1", 40)]
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn bulk_writes_stay_in_the_tenant(_app: Application) -> laravel::Result<()> {
    let world = world().await?;
    identify("acme")?;
    let tenant_id = TenantId::current()?;

    let rows = |code: &'static str, total: i64| {
        [row!(Order {
            tenant_id: &tenant_id,
            code,
            total
        })]
    };
    assert_eq!(Order::insert(rows("A3", 1)).await?, 1);

    // El G1 de Globex no se toca: el conflicto se busca dentro del inquilino...
    Order::upsert_scoped(rows("G1", 5), (Order::tenant_id, Order::code), [Order::total]).await?;
    Order::upsert_scoped(rows("G1", 6), (Order::tenant_id, Order::code), [Order::total]).await?;
    assert_eq!(
        Order::scoped()?
            .filter(Order::code.eq("G1"))
            .pluck(Order::total)
            .await?,
        [6]
    );

    // Por `id` a secas pisaría la fila de cualquiera...
    let stolen = [row!(Order {
        id: world.globex.id,
        tenant_id: &tenant_id,
        code: "Z",
        total: 0
    })];
    assert!(Order::upsert_scoped(stolen, [Order::id], [Order::total]).await.is_err());

    let foreign = central(async { Order::find_or_fail(world.globex.id).await }).await?;
    assert_eq!((foreign.code.as_str(), foreign.total), ("G1", 40));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn relations_stay_in_the_tenant(_app: Application) -> laravel::Result<()> {
    let world = world().await?;
    identify("acme")?;

    let orders = Order::scoped()?
        .with(Order::order_lines)
        .with_count(Order::order_lines)
        .get()
        .await?;
    assert!(orders.iter().all(|order| order.order_lines.len() == 1));

    // Aun con un pedido ajeno en la mano, sus líneas no salen: con `filter` no hay filas y sin él
    // leerlas falla...
    assert_eq!(world.globex.order_lines().count().await?, 0);
    assert!(world.globex.order_lines().get().await?.is_empty());
    assert!(is_foreign(world.globex.unfiltered_lines().get().await));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn concurrent_requests_do_not_mix(app: Application) -> laravel::Result<()> {
    world().await?;

    let requests = (0..8).map(|index| {
        let (host, codes) = if index % 2 == 0 {
            ("acme.test", json!(["A1", "A2"]))
        } else {
            ("globex.test", json!(["G1"]))
        };
        let request = app.get("/_test/interleaved").header("host", host);

        async move {
            request.await.assert_ok().assert_exact_json(codes);
        }
    });
    laravel::stream::iter(requests)
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;

    assert_eq!(tenant_id(), None);

    Ok(())
}

#[laravel::test(app = with_worker)]
async fn queued_work_runs_as_the_tenant_that_dispatched_it(app: Application) -> laravel::Result<()> {
    world().await?;
    db::transaction(jobs::migrate).await?;

    for (tenant, codes) in [("acme", vec!["A1", "A2", "NUEVO"]), ("globex", vec!["G1", "NUEVO"])] {
        app.get("/_test/place")
            .header("host", format!("{tenant}.test"))
            .await
            .assert_ok();
        assert!(!cache::has("job").await?);

        app.command("queue:work --stop-when-empty").await.assert_successful();

        let (ran_as, mut seen): (Option<String>, Vec<String>) = cache::pull("job").await?.unwrap();
        seen.sort();
        assert_eq!(
            (ran_as.as_deref(), seen),
            (Some(tenant), codes.into_iter().map(str::to_owned).collect())
        );
        let listened: (Option<String>, String) = cache::pull("listener").await?.unwrap();
        assert_eq!(listened, (Some(tenant.to_owned()), "NUEVO".to_owned()));
    }

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_job_without_a_tenant_fails(_app: Application) -> laravel::Result<()> {
    world().await?;

    assert!(CountOrders.dispatch_sync().await.unwrap_err().is::<NoTenant>());

    Ok(())
}

#[laravel::test(app = enabled)]
async fn commands_run_once_per_tenant(app: Application) -> laravel::Result<()> {
    world().await?;

    app.command("orders:audit").await.assert_successful();
    assert_eq!(cache::pull::<Vec<String>>("audit:acme").await?.unwrap().len(), 2);
    assert_eq!(cache::pull::<Vec<String>>("audit:globex").await?.unwrap(), ["G1"]);
    // El último trabajo encolado llevaba el inquilino de su vuelta...
    let (ran_as, _): (Option<String>, Vec<String>) = cache::pull("job").await?.unwrap();
    assert_eq!(ran_as.as_deref(), Some("globex"));

    app.command("orders:audit --tenants=globex").await.assert_successful();
    assert!(!cache::has("audit:acme").await?);
    assert!(cache::has("audit:globex").await?);

    app.command("orders:audit --tenants=globex,nadie").await.assert_failed();

    // El fallo de uno no deja sin turno al siguiente...
    cache::forget("audit:globex").await?;
    let mut acme = Tenant::find_or_fail("acme").await?;
    update!(acme { plan: "roto" }).await?;
    app.command("orders:audit").await.assert_failed();
    assert!(cache::has("audit:globex").await?);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_context_never_changes_tenant(_app: Application) -> laravel::Result<()> {
    assert_eq!((cache_key("k"), storage_path("a/b")), ("k".into(), "a/b".into()));

    for id in ["", "../otro", "a:b", "Acme", "a/b"] {
        assert!(identify(id).is_err(), "{id}");
    }

    identify("acme")?;
    identify("acme")?;
    assert!(identify("globex").is_err());
    assert_eq!(tenant_id().as_deref(), Some("acme"));
    assert_eq!(
        (cache_key("k"), storage_path("a/b")),
        ("tenant:acme:k".into(), "tenants/acme/a/b".into())
    );

    Ok(())
}

#[laravel::test(app = disabled)]
async fn off_the_domain_gives_no_access_to_tenant_rows(app: Application) -> laravel::Result<()> {
    world().await?;

    app.get("/_test/orders")
        .header("host", "acme.test")
        .await
        .assert_server_error();
    app.command("orders:audit").await.assert_failed();

    Ok(())
}
