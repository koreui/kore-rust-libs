# kore-audit-rust

Registro de quién cambió qué, en la tabla `activity_log` (PostgreSQL). Cada línea se escribe en la misma transacción que el cambio: o se guardan los dos o ninguno.

## Instalación

```toml
kore-audit-rust = { git = "https://github.com/koreui/kore-rust-libs", branch = "0.x" }
```

```rust
use kore_audit::{AuditCauser, AuditServiceProvider, RememberCauser};

impl AuditCauser for User {
    const KIND: &'static str = "User";

    fn causer_id(&self) -> u64 {
        self.id
    }
}

Application::configure()
    .with_providers(|providers| {
        providers.add(AuditServiceProvider);
    })
    .with_middleware(|middleware, _| {
        middleware
            .web(|web| { web.append(RememberCauser::<User>::new()); })
            .api(|api| { api.append(RememberCauser::<User>::new()); });
    })
```

| Variable | Por defecto | Qué hace |
|---|---|---|
| `AUDIT_ENABLED` | `true` | Apagada no se registra nada, ni hay comando ni agenda. La tabla existe siempre |
| `AUDIT_RETENTION_DAYS` | `365` | Días que conserva `activitylog:clean`; al menos 1 |

Desde código, `config.section_mut::<AuditConfig>()`.

## Auditar un modelo

```rust
kore_audit::audited!(User as "User", only: [name, email, role, permissions]);
```

La lista es cerrada y obligatoria: lo que no está en ella no se guarda. Un nombre que no sea una columna no compila, y tampoco un secreto del framework (`PasswordHash`, `Encrypted`…). `#[serde(skip)]` no filtra: lo que se nombra en la lista se guarda.

Se conserva el valor anterior de cualquier tipo de columna:

```json
{ "attributes": { "role": "admin" }, "old": { "role": "user" } }
```

## Registrar otra cosa

```rust
use kore_audit::{Activity, Causer, causer};

Activity::record("settings", "settings.updated", causer(), json!({ "keys": keys })).await?;
Activity::record("settings", "settings.reset", Some(Causer::new("User", 7)), json!({})).await?;
```

`causer()` es quien hace la petición, también dentro de los trabajos que encole. En un comando se fija con `remember(&Causer::new("User", id))`.

## Limpieza

`activitylog:clean [--days=N] [--dry-run]` borra lo antiguo; la agenda lo lanza cada día.

## Límites

- El modelo necesita `id: u64`.
- `audited!` va en la aplicación, no en otra librería: el framework descubre ahí sus listeners.
- Las escrituras que no pasan por un modelo (`update!` sobre una consulta, `insert`, `upsert`, `quietly()`) no emiten eventos y no se registran.
