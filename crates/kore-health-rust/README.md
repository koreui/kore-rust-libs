# kore-health-rust

Comprueba cada minuto que lo que rodea a la aplicación funciona, guarda el historial y avisa por correo. Cada proyecto añade sus comprobaciones.

## Instalación

```toml
[dependencies]
kore-health-rust = { git = "..." }
```

```rust
Application::configure().with_providers(|providers| {
    providers.add(kore_health::HealthServiceProvider);
})
```

Después, `migrate`: la librería trae la tabla `health_check_result_history_items`. Necesita PostgreSQL, un sistema Unix y MiniJinja en la aplicación (viene por defecto) para el correo.

## Configuración

Con `HEALTH_ENABLED=false` sólo queda la tabla. Cada variable es un campo de `HealthConfig`, que se puede cambiar en `with_config` con `config.section_mut::<HealthConfig>()`.

| Variable | Por defecto | Qué controla |
| --- | --- | --- |
| `HEALTH_ENABLED` | `true` | Si la librería está encendida |
| `HEALTH_SECRET_TOKEN` | | Lo que un monitor manda en `X-Secret-Token`. Sin él, `/health/json` responde 403 |
| `HEALTH_NOTIFICATION_MAIL` | | A quién se avisa. Sin él, no se avisa |
| `HEALTH_ALERT_EVERY_MINUTES` | 60 | Cada cuánto se repite el aviso, como mucho |
| `HEALTH_ALERT_FILE` | `storage/app/health-alert` | Dónde apunta cada servidor su último aviso |
| `SCHEDULE_HEARTBEAT_URL` | | Se visita con cada latido de la agenda |
| `HEALTH_CHECK_TIMEOUT_SECONDS` | 10 | Lo que puede tardar una comprobación |
| `HEALTH_HISTORY_DAYS` | 5 | Lo que se guarda el historial |
| `HEALTH_DISK_WARNING_PERCENT` | 70 | A partir de aquí, el disco avisa |
| `HEALTH_DISK_FAILURE_PERCENT` | 90 | A partir de aquí, falla |

## Comprobaciones

| Nombre | Falla cuando |
| --- | --- |
| `Database` | No responde a una consulta |
| `Cache` | No devuelve lo que se guarda |
| `UsedDiskSpace` | El disco pasa del límite |
| `Schedule` | La agenda lleva más de 5 minutos sin correr |
| `Queue` | Ningún worker atiende la cola por defecto desde hace más de 5 minutos |

Hay tres más que se añaden a mano: `checks::DebugMode` (`APP_DEBUG` en producción), `checks::Ping` (una dirección que tiene que responder 2xx) y `checks::Redis`, con la feature `redis`.

Para una propia, implementa `Check`:

```rust
use async_trait::async_trait;
use kore_health::{Check, Outcome, RegistersHealthChecks, checks::DebugMode};

struct Licencia;

#[async_trait]
impl Check for Licencia {
    fn name(&self) -> &str {
        "Licencia"
    }

    fn label(&self) -> String {
        laravel::lang::get!("Licencia")
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        Ok(Outcome::warning("Caduca", "La licencia caduca en tres días."))
    }
}

Application::configure().with_services(|app| {
    app.health_checks().add(Licencia).add(DebugMode).remove("Queue");
})
```

Corren todas a la vez. Un error, un pánico o pasarse de tiempo cuentan como `crashed`. Una con el nombre de otra la sustituye.

## Uso

- `GET /health/json`: la última pasada, o una nueva con `?fresh=1`. Responde 200 aunque algo falle: hay que mirar el `status` de cada una (`ok`, `warning`, `failed`, `crashed`). No usa sesión y responde aunque la base esté caída.
- `health:check`: cada minuto. `--fail-command-on-failing-check` devuelve 1 si algo falla y `--no-notification` no avisa.
- `health:schedule-check-heartbeat`: cada minuto apunta el latido de la agenda y encola el de los workers.
- `refresh()` y `latest()`: lo mismo desde el código, para una página propia. `refresh()` devuelve los resultados aunque no se hayan podido guardar.

## Avisos

El aviso sale aunque la base o la caché estén caídas. El límite de uno por hora se apunta en la caché, común a todos los servidores, y en un archivo de cada uno. Con la caché caída cada servidor avisa por su cuenta; si tampoco se puede escribir el archivo, sólo se avisa en el minuto 0 de cada hora. Si el correo no sale, se vuelve a intentar en la pasada siguiente.

## Límites

- Si se para la agenda, nadie comprueba nada ni sale ningún aviso. Para eso está `SCHEDULE_HEARTBEAT_URL`: un servicio externo avisa cuando dejan de llegar los latidos. Con la caché o la cola caídas, tampoco llegan.
- Un problema nuevo durante el silencio de otro no se avisa hasta que termina.
