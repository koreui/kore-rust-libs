# kore-files-rust

Archivos por hueco (PostgreSQL): subir otro al mismo hueco archiva el anterior como versión. Se sirven con URL firmada y, en cola, se comprimen, se les hacen miniaturas y se suben a su disco.

## Instalación

```toml
kore-files-rust = { git = "https://github.com/koreui/kore-rust-libs", branch = "0.x" }
```

```rust
use kore_files::{FilesServiceProvider, Thumbnail};

providers.add(
    FilesServiceProvider::new()
        // Opcional: Fn() -> Option<String>. Decide la carpeta `tenants/{id}/…`.
        .tenant(current_tenant_id)
        // Opcional: miniaturas por colección, para JPEG y PNG.
        .thumbnails("avatar", [Thumbnail::cover("small", 96, 96)]),
);
```

`tenant` se llama al guardar, también dentro de un trabajo en cola: debe leer el contexto, no la petición.

| Variable | Por defecto | Qué hace |
|---|---|---|
| `FILES_ENABLED` | `false` | Apagada no hay contrato, rutas, comandos ni agenda. La tabla `media` existe siempre |
| `FILES_DISK` | `local` | Disco de los archivos privados |
| `FILES_PUBLIC_DISK` | `public` | Disco de los huecos públicos |
| `FILES_STAGING_DISK` | `local` | Disco de paso mientras espera a subir. Sólo con `FILES_SYNC` |
| `FILES_SYNC` | `false` | Sube en cola al disco de destino. Para destinos remotos |
| `FILES_URL_TTL_MINUTES` | `30` | Duración mínima de las URL |
| `FILES_THROTTLE` | `600` | Peticiones por minuto e IP a `/files/…` |
| `FILES_MAX_UPLOAD_KB` | `51200` | Tamaño máximo |
| `FILES_COMPRESSION` | `false` | Comprime JPEG, PNG y PDF (este con Ghostscript) |
| `FILES_IMAGE_QUALITY` | `85` | De 1 a 100. También para miniaturas |
| `FILES_IMAGE_MAX_PIXELS` | `40000000` | Una imagen mayor no se decodifica |
| `FILES_IMAGE_MAX_MEMORY_MB` | `256` | Memoria de una imagen decodificada, por trabajo simultáneo |
| `FILES_GHOSTSCRIPT_BINARY` | `gs` | |
| `FILES_TMP_DIR` | el del sistema | Temporales de la compresión de PDF |

Desde código, `config.section_mut::<FilesConfig>()`.

## Uso

```rust
use kore_files::{FileOwner, FileSlot, FileStore, NewFile};

async fn upload(files: Inject<dyn FileStore>, Valid(input): Valid<Upload>) -> laravel::Result<()> {
    let owner = FileOwner::new("invoice", 7);
    let slot = FileSlot::new("documents").key("type", "contract");

    // Se lee por partes del temporal de la subida, sin cargarlo en memoria.
    let stored = files.store(&owner, NewFile::from_upload(&input.file), &slot, user_id).await?;
    let url = files.url(stored.id, None).await?;

    Ok(())
}
```

- `NewFile::from_bytes` y `from_path` guardan lo que no viene de una subida.
- `current`, `current_for` (una página de dueños, con sus URL y miniaturas en una consulta) e `history` leen; `archive` retira el vigente sin borrarlo.
- `thumbnail_url` devuelve la URL del original mientras la miniatura no exista.
- `delete` borra uno. `delete_for(&owner)` borra todos los de un dueño, o ninguno: llámalo en la transacción que borra al dueño.
- Un archivo demasiado grande es un `FileTooLarge` (413).
- `FileStored` se emite al guardar. Un listener que falla se registra, pero no hace fallar la subida.

La librería no comprueba permisos: quien emite la URL decide quién puede ver el archivo.

## Comandos

| Comando | Agenda | Qué hace |
|---|---|---|
| `files:cleanup [--days=30] [--dry-run]` | 04:30 | Borra las versiones archivadas hace más de N días |
| `files:retry [--minutes=60] [--missing]` | cada hora | Vuelve a encolar lo que quedó sin comprimir, sin miniaturas o sin subir, y lista los archivos cuyo fichero ya no existe |
| `files:orphans [--hours=24] [--disk=…] [--delete [--force]]` | no | Lista los ficheros sin fila; con `--delete`, los borra. Deja fuera lo reciente y lo que no tenga la forma de ruta de la librería |
| `files:thumbnails` | no | Encola las miniaturas que falten, p. ej. tras declarar una nueva |

`files:orphans --delete` no borra nada de un disco, y termina con error, si tiene más de 20 archivos sin fila y son más que los que sí la tienen: suele significar que la base no es la de ese disco. `--force` lo borra igualmente.

Si un trabajo descubre que el fichero ya no existe, lo anota en `media.missing_at` y `files:retry` deja de reintentarlo. Un disco que falla, o cuya raíz local está vacía (un volumen sin montar), no cuenta como fichero perdido y se sigue reintentando. Tras restaurar ficheros, `files:retry --missing` los comprueba y los retoma.

## Límites

- Una URL vale entre lo pedido y la mitad más: la caducidad se redondea para que se repita y el navegador la guarde.
- El fichero se borra en un trabajo con 8 intentos, encolado al confirmarse la transacción. Si el proceso muere justo entre medias, o se agotan los intentos, queda para `files:orphans`.
- `files:orphans` recorre el disco entero. Si dos aplicaciones comparten disco, dales raíces distintas: para una, los ficheros de la otra son huérfanos.
- Una compresión fallida no se reintenta: se conserva el original.
- El original conserva su EXIF salvo que la compresión lo sustituya; las miniaturas nunca lo llevan.
- Cambiar el tamaño de una miniatura ya declarada no regenera las existentes; dale otro nombre.
- De un PNG animado la miniatura es el primer fotograma, y no se comprime.
