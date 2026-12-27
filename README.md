# kore-rust-libs

Librerías para [Laravel Rust](https://laravel.com/rust/docs) que comparten los proyectos creados con Kore Rust. Requieren PostgreSQL.

| Librería | Qué hace |
|---|---|
| `kore-tenancy-rust` | Inquilinos por dominio y aislamiento de filas en una sola base |
| `kore-audit-rust` | Registro de quién cambió qué |
| `kore-files-rust` | Archivos por hueco con versiones, compresión y subida en cola |
| `kore-backup-rust` | Copias cifradas de la base y los archivos |
| `kore-health-rust` | Comprobaciones de salud y avisos |
| `kore-webhooks-rust` | Envío y recepción de webhooks firmados |
| `kore-mx-rust` | Estados, códigos postales SEPOMEX e importe en letra |

## Instalar

```toml
kore-files-rust = { git = "https://github.com/koreui/kore-rust-libs", branch = "0.x" }
```

En el código se importan sin el sufijo: `use kore_files::FileStore;`. Cómo se registra cada una está en su README.

## Actualizar

```shell
cargo update -p kore-files-rust
```

`Cargo.lock` fija el commit exacto, así que nada cambia hasta entonces. Todas salen del mismo commit: actualizar una actualiza las siete.

## Publicar un cambio

`main` es el desarrollo y `0.x` lo que reciben los proyectos. Con la CI de `main` en verde:

```shell
git push origin main:0.x
```

Un cambio que obligue a tocar los proyectos va en una rama nueva (`1.x`), no en `0.x`.
