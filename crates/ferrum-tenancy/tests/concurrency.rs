//! Peticiones simultáneas de verdad: cada una con su conexión y su transacción, en varios hilos.
//!
//! Va en su propio archivo porque confirma filas, y no comparte tablas con los demás tests.

use std::sync::LazyLock;

use ferrum_tenancy::{BelongsToTenant, Domain, Tenant, TenantId, belongs_to_tenant, central};
use laravel::model::{create, model, update};
use laravel::prelude::*;
use laravel::testing::prelude::*;
use laravel::{db, task};
use tokio::sync::Barrier;

const REQUESTS: usize = 8;

#[model(table = "tenancy_tickets", hooks)]
pub struct Ticket {
    pub id: u64,
    pub tenant_id: TenantId,
    pub total: i64,
}

belongs_to_tenant!(Ticket);

/// Todas tienen ya su inquilino, su conexión y su transacción abierta cuando cruzan.
static ARRIVED: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(REQUESTS));

async fn add() -> laravel::Result<Json<Vec<String>>> {
    db::transaction(async |_| {
        let mut ticket = create!(Ticket { total: 1 }).await?;
        ARRIVED.wait().await;
        update!(ticket { total: 2 }).await?;

        let seen = Ticket::scoped()?.get().await?;

        Ok(Json(
            seen.into_iter().map(|ticket| ticket.tenant_id.to_string()).collect(),
        ))
    })
    .await
}

fn create() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("TENANCY_ENABLED", "true")
        .with_providers(|providers| {
            providers.add(ferrum_tenancy::TenancyProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/add", add);
            });
        })
        .create()
}

async fn clean() -> laravel::Result<()> {
    db::default_connection()?
        .schema()
        .drop_if_exists("tenancy_tickets")
        .await?;
    Tenant::query().filter(Tenant::id.starts_with("real-")).delete().await?;

    Ok(())
}

#[laravel::test(app = create)]
async fn requests_with_their_own_connections_do_not_mix(app: Application) -> laravel::Result<()> {
    db::migrate().await?;
    clean().await?;
    db::default_connection()?
        .schema()
        .create("tenancy_tickets", |table| {
            table.id();
            table.string("tenant_id");
            table.big_integer("total");
        })
        .await?;
    for id in ["real-a", "real-b"] {
        create!(Tenant { id, name: id }).await?;
        create!(Domain {
            domain: format!("{id}.test"),
            tenant_id: id
        })
        .await?;
    }

    let requests: Vec<_> = (0..REQUESTS)
        .map(|index| {
            let id = if index % 2 == 0 { "real-a" } else { "real-b" };
            let request = app.get("/add").header("host", format!("{id}.test"));

            task::spawn(async move {
                let response = request.await;
                response.assert_ok();
                let seen: Vec<String> = serde_json::from_value(response.json()).unwrap();

                (id, seen)
            })
        })
        .collect();
    let mut answers = Vec::new();
    for request in requests {
        answers.push(request.await?);
    }

    let totals = central(async { Ticket::scoped()?.pluck(Ticket::total).await }).await?;
    clean().await?;

    for (id, seen) in answers {
        assert!(
            !seen.is_empty() && seen.iter().all(|tenant| tenant == id),
            "{id}: {seen:?}"
        );
    }
    assert_eq!(totals, [2; REQUESTS]);

    Ok(())
}
