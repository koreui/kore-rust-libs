# kore-tenancy-rust

Reconoce al inquilino por el dominio de la petición y aísla sus filas en una sola base PostgreSQL. No cubre una base por inquilino.

## Instalación

```toml
[dependencies]
kore-tenancy-rust = { git = "https://github.com/koreui/kore-rust-libs", branch = "0.x" }

[dev-dependencies]
kore-tenancy-rust = { git = "https://github.com/koreui/kore-rust-libs", branch = "0.x", features = ["testing"] }
```

```rust
// src/app.rs
.with_providers(|providers| {
    providers.add(kore_tenancy::TenancyProvider);
})
```

```rust
// tests/architecture.rs
#[test]
fn tenant_models_are_only_queried_through_their_scope() {
    kore_tenancy::testing::assert_scoped("src");
}
```

| Variable | Por defecto | Para qué |
|---|---|---|
| `TENANCY_ENABLED` | `false` | Enciende la identificación por dominio, las rutas de inquilino y `tenants:create` |
| `TENANCY_CENTRAL_DOMAINS` | `127.0.0.1,localhost` | Dominios sin inquilino. El de `APP_URL` lo es siempre |
| `TENANCY_GUARD` | `true`, también en producción | Rechaza en ejecución las consultas sin filtrar |

La aplicación las cambia con `config.section_mut::<kore_tenancy::Tenancy>()`. Las tablas `tenants` y `domains` existen aunque esté apagada.

```bash
tenancy:enable                                   # escribe TENANCY_ENABLED=true en .env; siempre disponible
tenants:create "Acme" acme.example.com --plan=pro
```

## Rutas

```rust
.with_routing(|routing, config| {
    let config = config.clone();
    routing.web(move |route| {
        central_routes(route, &config, |route| { route.get("/", landing::show); });
        tenant_routes(route, &config, |route| { route.get("/", pages::home); });
    });
})
```

| Dominio | Qué ocurre |
|---|---|
| Central | Sin inquilino. Las rutas de `tenant_routes` son un 404 |
| De un inquilino (tabla `domains`) | El inquilino queda en el contexto |
| Cualquier otro | 404. Sustituye a la lista de hosts de confianza del framework |

Las rutas sin ninguno de los dos grupos responden en todos los dominios conocidos.

`tenant_id()` y `tenant()` dan el inquilino en cualquier punto, y lo heredan `laravel::task::spawn` y los trabajos en cola. `tokio::spawn` no: ahí `tenant_id()` entra en pánico.

## Un modelo de inquilino

```rust
#[model(hooks)]
pub struct Order {
    pub id: u64,
    pub tenant_id: TenantId,
    pub code: String,

    #[has_many(filter = OrderLine::in_tenant())]
    pub order_lines: HasMany<OrderLine>,
}

belongs_to_tenant!(Order);
```

```rust
let orders = Order::scoped()?.filter(Order::code.starts_with("A")).get().await?;
update!(Order::scoped()? { archived: true }).await?;
create!(Order { code: "A1" }).await?; // tenant_id se rellena solo
Order::upsert_scoped(rows, (Order::tenant_id, Order::code), [Order::total]).await?;
central(async { Order::scoped()?.count().await }).await?; // todos los inquilinos
```

En la migración, `tenant_id` va en las claves únicas y en las foráneas entre modelos de inquilino: `foreign(["tenant_id", "order_id"])`.

Con hooks propios, `belongs_to_tenant!(Order, own_hooks)` y se llama desde ellos a `creating`, `updating` y `deleting`. En una validación, `unique(Order::code, filter = Order::in_tenant())`.

## Qué lo protege

| Barrera | Qué hace | Cuándo |
|---|---|---|
| `scoped()` | Filtra. Sin inquilino es un error | Siempre |
| `TenantId` | Leer, crear, modificar o borrar un modelo de otro inquilino falla; por la web es un 404 | Siempre |
| Rechazo en ejecución | Una consulta que alcanza la tabla sin filtrar falla con `UnscopedQuery` antes de enviarse, venga de `Order::query()`, `db::table` o `db::query!` | Según `TENANCY_GUARD` |
| `assert_scoped` | Lo mismo en el código fuente, aunque ningún test lo ejecute | En los tests |

`Order::find(id)` y el argumento de ruta `order: Order` se admiten en ejecución porque leen la fila entera y `TenantId` la comprueba. `assert_scoped` rechaza `Order::find`.

Con el rechazo activo, en migraciones, seeders y tests que toquen filas de inquilinos sin tener uno, usa `central`: `central(app.assert_database_count("orders", 2).into_future()).await`.

### Límites

El rechazo en ejecución mira el SQL, no los valores:

- `tenant_id = $1` cuenta como filtro aunque el valor sea de otro inquilino.
- `order.update_values(..)` se rechaza, porque no pasa por los hooks y su SQL es igual al de una consulta por clave. Usa `update!` o `Order::scoped()?.filter(Order::id.eq(order.id))`.
- `db::table("orders")` que pida la columna `orders.tenant_id` por su nombre se toma por la lectura de un modelo.
- No ve lo que hagan vistas, funciones o disparadores de la base.
- Ante SQL que no entiende sobre una tabla de inquilino, rechaza.

`assert_scoped` mira el texto. Reconoce las funciones sin filtro del modelo, alias de `use` y `type`, `Self`, código dentro de macros, tablas en `table` y `join`, `update_values` y `update_from` con `tenant_id`, SQL literal, relaciones y reglas de validación sin filtro. No ve una función genérica (`M::query()`), SQL compuesto a trozos ni un nombre de tabla en una variable.

## Trabajos y comandos

Un trabajo en cola corre con el inquilino que lo encoló. Un comando no tiene; `ForTenants` le añade `--tenants=acme,globex` (por defecto, todos) y lo repite por cada uno en su propio contexto:

```rust
#[derive(clap::Parser)]
#[command(name = "orders:remind")]
pub struct Remind {
    #[command(flatten)]
    tenants: ForTenants,
}

#[laravel::console::command]
impl Remind {
    async fn handle(self, app: &Application, console: &mut Console) -> laravel::Result<u8> {
        self.tenants.run(app, console, async |tenant| remind(&tenant).await).await
    }
}
```

## Caché y archivos

No se separan solos: `cache_key("informe")` da `tenant:acme:informe` y `storage_path("a.pdf")` da `tenants/acme/a.pdf`.
