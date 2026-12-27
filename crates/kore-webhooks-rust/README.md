# kore-webhooks-rust

Envía y recibe webhooks firmados en Laravel Rust. La firma y las cabeceras `X-Kore-*` son las de kore-laravel, así que una instalación de cada uno puede hablar con la otra.

- **Envío:** bandeja de salida en la misma transacción que el cambio, reintentos y protección contra destinos internos (SSRF).
- **Recepción:** un middleware que verifica la firma y, si se quiere, un registro que guarda cada webhook y lo procesa una vez.

## Instalación

Requiere PostgreSQL y una tabla `users` con `id`, a la que apunta `webhook_endpoints.created_by`.

```rust
// src/config/webhooks.rs: {dominio}.{recurso}.{verbo en pasado} y su descripción
pub const EVENTS: &[(&str, &str)] = &[("orders.order.created", "Se creó un pedido")];

// src/app.rs
.with_providers(|providers| {
    providers.add(WebhooksServiceProvider::new(EVENTS));
})
```

Hacen falta el agendador (`schedule:run`), un trabajador de la cola y un almacén de caché compartido.

## Variables

| Variable | Por defecto | Qué controla |
|---|---|---|
| `WEBHOOKS_ENABLED` | false | Apagado no hay comandos, agenda, entregas ni recepción; las tablas existen siempre |
| `WEBHOOKS_TIMEOUT` | 10 | Segundos para que el receptor conteste, de 1 a 240 |
| `WEBHOOKS_CONNECT_TIMEOUT` | 5 | Segundos para conectar |
| `WEBHOOKS_MAX_ATTEMPTS` | 6 | Intentos por entrega y por webhook recibido, contando el primero |
| `WEBHOOKS_RETRY_JITTER` | 20 | Porcentaje de la espera que se suma al azar, de 0 a 100 |
| `WEBHOOKS_RETRY_AFTER_MAX` | 43200 | Tope en segundos de lo que se respeta `Retry-After` |
| `WEBHOOKS_NO_RETRY_STATUSES` | 410 | Respuestas, separadas por comas, que cierran la entrega; `0` para ninguna |
| `WEBHOOKS_DISPATCH_BATCH` | 100 | Filas vencidas por barrido |
| `WEBHOOKS_DISPATCH_CONCURRENCY` | 10 | Destinos que un barrido atiende a la vez |
| `WEBHOOKS_PRUNE_DAYS` | 30 | Días que se guardan las filas cerradas |
| `WEBHOOKS_TOLERANCE` | 300 | Ventana de la firma, en segundos y en ambos sentidos |
| `WEBHOOKS_INBOUND_SECRET` | | Secreto de `webhook_signed` |
| `WEBHOOKS_PROCESS_TIMEOUT` | 60 | Segundos para procesar un webhook recibido, de 1 a 240 |
| `WEBHOOKS_REQUIRE_HTTPS` | true | Exige `https` salvo con `APP_ENV=local` |
| `WEBHOOKS_ALLOW_PRIVATE_NETWORKS` | false | Permite destinos internos y desactiva toda la protección SSRF |

Desde código, `config.section_mut::<Webhooks>()` en `with_config`.

## Publicar

Publica dentro de la transacción que cambia los datos. Si se revierte no sale nada, y si publicar falla se revierte el cambio:

```rust
db::transaction(async |_| {
    let order = create!(Order { total }).await?;

    laravel::resolve::<dyn WebhookPublisher>()
        .await?
        .publish("orders.order.created", json!({ "id": order.id }))
        .await?;

    Ok(order)
})
.await?;
```

Para publicar desde un listener, márcalo `#[listener(at_dispatch)]` y despacha el evento **dentro** de la transacción. Sin `db::transaction`, el cambio y la entrega se confirman por separado y un fallo entre los dos pierde el aviso.

Se escribe una fila por endpoint activo y suscrito. Un evento que no está en el catálogo es un error (`UnknownEvent`). Apagada la librería, `WebhookPublisher` no se puede resolver: comprueba antes `Webhooks::enabled`.

## Endpoints

`endpoints::create`, `endpoints::update`, `endpoints::rotate_secret` y `retry_delivery` son las acciones de una pantalla de administración. Las dos primeras devuelven `Rejection` o `UnknownEvent` (422), que se distinguen con `downcast_ref`. Para validar un formulario están las reglas `PublicEndpoint` y `KnownEvent`, y `event_choices()` da las opciones.

El secreto se cifra en la base y se lee con `endpoint.secret.reveal()`. Si `APP_KEY` cambió y no se puede descifrar, el endpoint se carga igual, sus entregas fallan con ese motivo y `rotate_secret` lo arregla.

## La petición

`POST` con `{id, event, created_at, attempt, data}` y estas cabeceras:

| Cabecera | Contenido |
|---|---|
| `X-Kore-Signature` | `t=<epoch>,v1=<hex>`: HMAC-SHA256 de `"{t}.{cuerpo}"`, renovada en cada intento |
| `X-Kore-Event` | El evento |
| `X-Kore-Delivery` | El UUID de la entrega, igual en todos los reintentos |

Un 2xx cierra la entrega; cualquier otra respuesta, incluida una redirección, es un fallo. El cuerpo de la respuesta no se lee. Se reintenta al cabo de 1 m, 5 m, 30 m, 2 h y 12 h, más la espera al azar; `Retry-After` puede alargarla.

Al cerrarse, la entrega despacha `WebhookDelivered` o `WebhookDeliveryFailed` (sólo en el fallo definitivo). Si el proceso muere justo después de guardar el resultado, ese evento no sale.

| Comando | Agenda | Opciones |
|---|---|---|
| `webhooks:dispatch` | Cada minuto | `--limit`, `--dry-run` |
| `webhooks:process` | Cada minuto, si hay emisores | `--limit`, `--dry-run` |
| `webhooks:prune` | 04:45 | `--days`, `--dry-run` |

Un barrido deja de empezar trabajo a los 45 segundos y reparte el lote entre los destinos; las entregas de un mismo destino van de una en una.

## Recibir

Sólo verificar la firma, con `WEBHOOKS_INBOUND_SECRET`:

```rust
route.post("/hooks/orders", orders::hook).middleware(webhook_signed);
```

Responde 404 sin secreto y 401 si la firma no vale.

Para guardar lo recibido y procesarlo en la cola, declara cada emisor con su secreto y monta la ruta en el grupo `api`:

```rust
struct OnShopWebhook;

#[async_trait]
impl WebhookProcessor for OnShopWebhook {
    async fn process(&self, webhook: &ReceivedWebhook) -> laravel::Result<()> {
        create!(Order { external_id: webhook.external_id.clone() }).await?;
        Ok(())
    }
}

providers.add(
    WebhooksServiceProvider::new(EVENTS)
        .receive_from("shop", |config| config.section::<Shop>().webhook_secret.clone(), OnShopWebhook),
);

route.post("/hooks/{source}", kore_webhooks::receive);
```

Responde 202 si es nuevo, 200 si es repetido, 401 si la firma no vale, 422 si el cuerpo no tiene `id` y `event`, y 404 si el emisor no existe o no tiene secreto.

`(emisor, id)` es único. El `id` sale del cuerpo, que va firmado, y no de `X-Kore-Delivery`. `process` corre en una transacción que también marca el webhook como procesado: lo que escribe en la base se confirma una sola vez. Lo que hace fuera de ella puede repetirse. Si falla se reintenta con las mismas esperas, y `reprocess` repite a mano uno agotado.

## Límites

- La entrega es de al menos una vez: si el proceso muere tras el envío y antes de anotarlo, se repite a los 5 minutos. El receptor descarta repetidos con `X-Kore-Delivery`.
- Los relojes de los servidores deben ir sincronizados.
- Sólo se reciben webhooks con la firma y el cuerpo descritos aquí, no los de Stripe o GitHub.
- Un webhook repetido después de podarse se procesa otra vez.
- Lo enviado y lo recibido se guarda sin cifrar.
