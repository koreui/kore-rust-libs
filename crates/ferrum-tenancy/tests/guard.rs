//! El rechazo en ejecución: ninguna consulta sin filtrar llega a la base, y las correctas no notan nada.

#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

mod common;

use ferrum_tenancy::{BelongsToTenant, Domain, Tenant, TenantId, UnscopedQuery, belongs_to_tenant, central, identify};
use laravel::db::{self, col, values};
use laravel::model::{BelongsTo, HasMany, HasOne, Hooks, create, model, row, update};
use laravel::prelude::*;
use laravel::stream::TryStreamExt;
use laravel::testing::prelude::*;

#[model(hooks)]
pub struct Order {
    pub id: u64,
    pub tenant_id: TenantId,
    pub code: String,
    pub total: i64,

    #[has_many(filter = OrderLine::in_tenant())]
    pub order_lines: HasMany<OrderLine>,
    #[has_one(latest_of_many, filter = OrderLine::in_tenant())]
    pub last_line: HasOne<OrderLine>,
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

    #[belongs_to(filter = Order::in_tenant())]
    pub order: BelongsTo<Order>,
}

belongs_to_tenant!(OrderLine, own_hooks);

/// Se olvidó de llamar a `updating` y `deleting`.
impl Hooks for OrderLine {
    async fn creating(line: &mut laravel::model::Draft<Self>) -> laravel::Result<()> {
        ferrum_tenancy::creating(line)
    }
}

#[laravel::input]
#[validate(anyone)]
struct NewOrder {
    #[validate(unique(Order::code))]
    code: String,
}

#[laravel::input]
#[validate(anyone)]
struct NewScopedOrder {
    #[validate(unique(Order::code, filter = Order::in_tenant()))]
    code: String,
}

fn enabled() -> Application {
    common::configure()
        .with_env("TENANCY_ENABLED", "true")
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/unscoped", async |input: Valid<NewOrder>| input.0.code);
                route.post("/scoped", async |input: Valid<NewScopedOrder>| input.0.code);
            });
        })
        .create()
}

fn without_guard() -> Application {
    common::configure().with_env("TENANCY_GUARD", "false").create()
}

fn in_production(guard: &'static str) -> Application {
    common::without_database()
        .with_envs([
            ("APP_ENV", "production"),
            ("APP_DEBUG", "false"),
            ("TENANCY_GUARD", guard),
        ])
        .create()
}

/// Acme tiene A1 y A2; Globex, G1. Cada pedido, una línea.
async fn world() -> laravel::Result<Vec<Order>> {
    let connection = db::default_connection()?;
    connection
        .schema()
        .create("orders", |table| {
            table.id();
            table.string("tenant_id");
            table.string("code");
            table.big_integer("total");
            table.unique(["tenant_id", "code"]);
        })
        .await?;
    connection
        .schema()
        .create("order_lines", |table| {
            table.id();
            table.string("tenant_id");
            table.foreign_id("order_id");
            table.string("sku");
        })
        .await?;

    central(async {
        let mut orders = Vec::new();

        for (id, codes) in [("acme", vec!["A1", "A2"]), ("globex", vec!["G1"])] {
            let tenant = create!(Tenant { id, name: id }).await?;
            create!(Domain {
                domain: format!("{id}.test"),
                tenant_id: id
            })
            .await?;

            for code in codes {
                let tenant_id = TenantId::of(&tenant)?;
                let order = create!(Order {
                    tenant_id: &tenant_id,
                    code,
                    total: 10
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
        }

        Ok(orders)
    })
    .await
}

#[track_caller]
fn rejected<T: std::fmt::Debug>(result: laravel::Result<T>, table: &str) {
    let error = result.expect_err("la consulta debería rechazarse");
    let Some(unscoped) = error.downcast_ref::<UnscopedQuery>() else {
        panic!("otro error: {error:#}");
    };

    assert_eq!(unscoped.table(), table);
    assert!(unscoped.to_string().contains("tests/guard.rs:"), "{unscoped}");
}

#[laravel::test(app = enabled)]
async fn bulk_queries_without_a_scope_never_reach_the_database(_app: Application) -> laravel::Result<()> {
    let orders = world().await?;
    let id = orders[2].id;
    identify("acme")?;

    rejected(Order::query().count().await, "orders");
    rejected(Order::query().exists().await, "orders");
    rejected(Order::query().sum::<i64>(Order::total).await, "orders");
    rejected(Order::query().pluck(Order::code).await, "orders");
    rejected(Order::query().paginate(10).await, "orders");
    rejected(
        Order::query().filter(Order::id.eq(id)).value(Order::code).await,
        "orders",
    );
    rejected(update!(Order::query() { total: 0 }).await, "orders");
    rejected(Order::query().increment(Order::total, 1).await, "orders");
    rejected(Order::query().update_values(values! { total: 0 }).await, "orders");
    rejected(Order::query().delete().await, "orders");
    rejected(Order::query().limit(1).delete().await, "orders");
    // Por la clave de una fila ajena, que es la fuga más fácil de escribir...
    rejected(Order::query().filter(Order::id.eq(id)).delete().await, "orders");
    rejected(
        update!(Order::query().filter(Order::id.eq(id)) { total: 0 }).await,
        "orders",
    );
    rejected(db::table("orders").count().await, "orders");
    rejected(db::table("orders").get::<(u64, String)>().await, "orders");
    rejected(db::table("orders").truncate().await, "orders");
    // Sin comillas, PostgreSQL no distingue mayúsculas...
    rejected(
        db::query!("SELECT count(*) FROM ORDERS WHERE ID = {id}")
            .scalar::<i64>()
            .await,
        "orders",
    );
    rejected(
        db::query!("DELETE FROM orders WHERE id = {id}").delete().await,
        "orders",
    );
    rejected(
        Tenant::query()
            .join("orders", col("orders.tenant_id").eq(Tenant::id))
            .pluck(Tenant::name)
            .await,
        "orders",
    );

    assert_eq!(
        central(async { Order::scoped()?.sum(Order::total).await }).await?,
        Some(30)
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn rows_do_not_change_tenant_in_bulk(_app: Application) -> laravel::Result<()> {
    let orders = world().await?;
    identify("acme")?;

    rejected(
        Order::scoped()?.update_values(values! { tenant_id: "globex" }).await,
        "orders",
    );

    let tenant_id = TenantId::current()?;
    let stolen = [row!(Order {
        id: orders[2].id,
        tenant_id: &tenant_id,
        code: "Z",
        total: 0
    })];
    rejected(
        Order::upsert(stolen, [Order::id], (Order::tenant_id, Order::total)).await,
        "orders",
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn unfiltered_relations_are_rejected_when_they_only_count(_app: Application) -> laravel::Result<()> {
    world().await?;
    identify("acme")?;

    rejected(
        Order::scoped()?.with_count(Order::unfiltered_lines).get().await,
        "order_lines",
    );
    rejected(Order::scoped()?.has(Order::unfiltered_lines).get().await, "order_lines");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn own_hooks_that_forget_the_tenant_are_noticed(_app: Application) -> laravel::Result<()> {
    world().await?;
    identify("acme")?;

    let mut line = OrderLine::scoped()?.first_or_fail().await?;
    rejected(update!(line { sku: "Z" }).await, "order_lines");
    rejected(line.delete().await, "order_lines");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_permit_is_spent_by_its_own_write(_app: Application) -> laravel::Result<()> {
    let mut orders = world().await?;
    identify("acme")?;
    let foreign = orders[2].id;

    update!(orders[0] { total: 11 }).await?;
    rejected(
        update!(Order::query().filter(Order::id.eq(foreign)) { total: 0 }).await,
        "orders",
    );
    orders.remove(0).delete().await?;
    rejected(Order::query().filter(Order::id.eq(foreign)).delete().await, "orders");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn correct_queries_are_not_affected(app: Application) -> laravel::Result<()> {
    let orders = world().await?;
    identify("acme")?;
    let scoped = Order::scoped;

    assert_eq!(scoped()?.count().await?, 2);
    assert_eq!(scoped()?.paginate(1).await?.total(), 2);
    assert_eq!(scoped()?.simple_paginate(1).await?.items().len(), 1);
    assert_eq!(scoped()?.cursor_paginate(1).await?.items().len(), 1);
    assert_eq!(scoped()?.chunk_by_id(1).try_collect::<Vec<_>>().await?.len(), 2);
    assert_eq!(scoped()?.cursor().try_collect::<Vec<_>>().await?.len(), 2);
    assert_eq!(scoped()?.has(Order::order_lines).count().await?, 2);

    let loaded = scoped()?
        .with(Order::order_lines)
        .with(Order::last_line)
        .with_count(Order::order_lines)
        .get()
        .await?;
    assert_eq!(loaded.len(), 2);
    let lines = OrderLine::scoped()?.with(OrderLine::order).get().await?;
    assert_eq!(lines[0].order.code, lines[0].sku);
    assert_eq!(
        scoped()?
            .join(
                "order_lines",
                col("order_lines.order_id").eq(Order::id) & col("order_lines.tenant_id").eq(Order::tenant_id),
            )
            .count()
            .await?,
        2
    );

    // Buscar por la clave no filtra, pero leer la fila comprueba de quién es...
    assert!(Order::find(orders[0].id).await?.is_some());
    assert!(orders[0].fresh().await?.is_some());

    let mut order = scoped()?.first_or_fail().await?;
    update!(order { total: 5 }).await?;
    order.increment(Order::total, 1).await?;
    order.refresh().await?;
    assert_eq!(order.total, 6);
    let mut same = order.clone();
    let mut other = scoped()?.filter(Order::id.ne(order.id)).first_or_fail().await?;
    let (first, second) = tokio::join!(update!(same { total: 7 }), update!(other { total: 8 }));
    first.and(second)?;

    assert_eq!(scoped()?.order_by(Order::id).limit(1).delete().await?, 1);
    assert_eq!(update!(scoped()?.order_by(Order::id).limit(1) { total: 9 }).await?, 1);
    Order::first_or_create(
        Order::in_tenant() & Order::code.eq("N"),
        create!(Order { code: "N", total: 1 }),
    )
    .await?;
    Order::destroy([other.id]).await?;

    let tenant = "acme";
    let total: Option<i64> = db::query!("SELECT count(*) FROM orders WHERE tenant_id = {tenant}")
        .scalar()
        .await?;
    assert_eq!(total, Some(1));
    central(app.assert_database_count("orders", 2).into_future()).await;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_unique_rule_needs_the_filter_too(app: Application) -> laravel::Result<()> {
    world().await?;

    app.post("/api/unscoped")
        .json(json!({ "code": "G1" }))
        .header("host", "acme.test")
        .await
        .assert_server_error();
    // El código de otro inquilino no está ocupado para éste...
    app.post("/api/scoped")
        .json(json!({ "code": "G1" }))
        .header("host", "acme.test")
        .await
        .assert_ok();
    app.post("/api/scoped")
        .json(json!({ "code": "A1" }))
        .header("host", "acme.test")
        .await
        .assert_unprocessable();

    Ok(())
}

#[laravel::test(app = without_guard)]
async fn the_guard_can_be_turned_off(_app: Application) -> laravel::Result<()> {
    world().await?;

    assert_eq!(Order::query().count().await?, 3);

    Ok(())
}

/// Aquí la tabla no existe: quien contesta es la base o, si rechaza la consulta, la librería.
#[laravel::test]
async fn production_only_guards_when_asked() {
    for (guard, is_rejected) in [("", false), ("true", true)] {
        let error = in_production(guard)
            .scope(async || Order::query().count().await)
            .await
            .unwrap_err();

        assert_eq!(error.is::<UnscopedQuery>(), is_rejected, "{guard:?}: {error:#}");
    }
}
