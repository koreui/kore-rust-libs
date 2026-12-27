//! La identificación por dominio, las rutas de cada lado y los comandos.

mod common;

use ferrum_tenancy::{Domain, Tenancy, Tenant, central_routes, tenant, tenant_id, tenant_routes};
use laravel::config::Config;
use laravel::model::create;
use laravel::prelude::*;
use laravel::testing::prelude::*;

/// Dos portadas en `/`, como las de una aplicación real.
fn routes(route: &mut Router, config: &Config) {
    central_routes(route, config, |route| {
        route.get("/", async || "portada central");
    });
    tenant_routes(route, config, |route| {
        route.get("/", async || -> laravel::Result<String> {
            Ok(tenant().await?.or_abort(404)?.name)
        });
        route.get("/panel", async || "panel");
    });
    route.get("/login", async || "login");
}

fn enabled() -> Application {
    common::configure()
        .with_envs([
            ("TENANCY_ENABLED", "true"),
            ("TENANCY_CENTRAL_DOMAINS", "localhost,central.test"),
        ])
        .with_routing(|routing, config| {
            let config = config.clone();
            routing.web(move |route| {
                routes(route, &config);
                route.get("/_test/tenant", async || {
                    tenant_id().unwrap_or_else(|| "central".into())
                });
            });
        })
        .create()
}

fn in_a_temporary_folder() -> Application {
    let folder = std::env::temp_dir().join(format!("ferrum-tenancy-{}", std::process::id()));

    common::configure()
        .with_env("APP_BASE_PATH", folder.to_string_lossy())
        .create()
}

async fn tenant_at(domain: &str) -> laravel::Result<Tenant> {
    let tenant = Tenant::factory().create().await?;
    create!(Domain {
        domain,
        tenant_id: tenant.id.clone(),
    })
    .await?;

    Ok(tenant)
}

#[laravel::test(app = enabled)]
async fn the_domain_decides_the_tenant(app: Application) -> laravel::Result<()> {
    let acme = tenant_at("acme.test").await?;
    let globex = tenant_at("shop.globex.example").await?;

    for (host, tenant) in [("acme.test", &acme), ("SHOP.globex.example:8443", &globex)] {
        app.get("/")
            .header("host", host)
            .await
            .assert_ok()
            .assert_see(&tenant.name);
        app.get("/_test/tenant")
            .header("host", host)
            .await
            .assert_see(&tenant.id);
    }

    Ok(())
}

#[laravel::test(app = enabled)]
async fn central_domains_have_no_tenant(app: Application) {
    for host in ["localhost", "central.test"] {
        app.get("/")
            .header("host", host)
            .await
            .assert_ok()
            .assert_see("portada central");
        app.get("/panel").header("host", host).await.assert_not_found();
        app.get("/login").header("host", host).await.assert_ok();
        app.get("/_test/tenant")
            .header("host", host)
            .await
            .assert_see("central");
    }
}

#[laravel::test(app = enabled)]
async fn an_unknown_domain_is_not_found(app: Application) {
    for path in ["/", "/login", "/_test/tenant"] {
        app.get(path).header("host", "nadie.test").await.assert_not_found();
    }
}

#[laravel::test(app = enabled)]
async fn tenants_are_created_from_the_console(app: Application) -> laravel::Result<()> {
    app.command("tenants:create Acme ACME.test --id=acme --plan=pro")
        .await
        .assert_successful();

    let tenant = Tenant::find_or_fail("acme".to_owned()).await?;
    assert_eq!((tenant.name.as_str(), tenant.plan.as_deref()), ("Acme", Some("pro")));
    app.get("/").header("host", "acme.test").await.assert_ok();

    for arguments in [
        "Otra acme.test",
        "Otra otra.test --id=acme",
        "Otra central.test",
        "Otra https://otra.test",
        "Otra otra.test --id=../otra",
    ] {
        app.command(&format!("tenants:create {arguments}"))
            .await
            .assert_failed();
    }

    assert_eq!(Tenant::query().count().await?, 1);
    assert_eq!(Domain::query().count().await?, 1);

    Ok(())
}

fn disabled() -> Application {
    common::configure()
        .with_routing(|routing, config| {
            let config = config.clone();
            routing.web(move |route| routes(route, &config));
        })
        .create()
}

#[laravel::test(app = disabled)]
async fn off_ignores_the_domain(app: Application) -> laravel::Result<()> {
    tenant_at("acme.test").await?;

    assert!(!app.config().section::<Tenancy>().enabled);
    app.get("/").await.assert_ok().assert_see("portada central");
    app.get("/panel").await.assert_not_found();
    app.command("tenants:create Otra otra.test").await.assert_failed();

    Ok(())
}

#[laravel::test(app = in_a_temporary_folder)]
async fn enabling_works_with_the_module_off(app: Application) -> laravel::Result<()> {
    let folder = app.config().app.base_path.clone();
    std::fs::create_dir_all(&folder)?;

    app.command("tenancy:enable").await.assert_failed();

    std::fs::write(folder.join(".env"), "APP_NAME=Ferrum\nTENANCY_ENABLED=false\n")?;
    app.command("tenancy:enable").await.assert_successful();
    let content = std::fs::read_to_string(folder.join(".env"))?;
    std::fs::remove_dir_all(&folder)?;

    assert_eq!(content, "APP_NAME=Ferrum\nTENANCY_ENABLED=true\n");

    Ok(())
}

#[laravel::test]
async fn messages_are_translated() {
    common::configure()
        .with_envs([("TENANCY_ENABLED", "true"), ("APP_LOCALE", "en")])
        .create()
        .command("tenants:create Otra localhost")
        .await
        .assert_failed()
        .assert_error_output_contains("localhost is a domain of the central application.");
}
