# kore-backup-rust

Copia la base de datos (PostgreSQL) y los archivos locales a uno o varios discos, en un zip que se puede cifrar. Borra las copias que sobran y avisa por correo.

## Instalación

```toml
[dependencies]
kore-backup-rust = { git = "..." }
```

```rust
Application::configure().with_providers(|providers| {
    providers.add(kore_backup::BackupServiceProvider);
})
```

Necesita `pg_dump` en el servidor, de la versión de PostgreSQL o posterior, y MiniJinja en la aplicación (viene por defecto) para el correo. Sólo funciona en Unix.

## Configuración

Con `BACKUP_ENABLED=false` no existen los comandos ni la agenda. Cada variable es un campo de `BackupConfig`, que se puede cambiar en `with_config` con `config.section_mut::<BackupConfig>()`.

| Variable | Por defecto | Qué controla |
| --- | --- | --- |
| `BACKUP_ENABLED` | `false` | Si la librería está encendida |
| `BACKUP_NAME` | `APP_NAME` | La carpeta de las copias en cada disco |
| `BACKUP_DISKS` | `local` | Los destinos, separados por comas |
| `BACKUP_SOURCES` | `storage/app/public,storage/app/private` | Lo que se copia, relativo a la raíz. Si algo no existe, la copia falla |
| `BACKUP_ARCHIVE_PASSWORD` | | Cifra el zip con AES-256. Sin ella, no se cifra |
| `BACKUP_NOTIFICATION_MAIL` | `MAIL_FROM_ADDRESS` | Quién recibe los avisos |
| `BACKUP_MAX_AGE_DAYS` | 1 | Edad a partir de la que avisa `backup:monitor`, con una hora de margen |
| `BACKUP_MAX_MEGABYTES` | 5000 | Tamaño total por disco |
| `BACKUP_KEEP_MINIMUM` | 3 | Copias completas que no se borran por tamaño aunque no quepan |
| `BACKUP_KEEP_ALL_DAYS` | 7 | Días en que se conservan todas |
| `BACKUP_KEEP_DAILY_DAYS` | 16 | Después, una por día |
| `BACKUP_KEEP_WEEKLY_WEEKS` | 8 | Después, una por semana |
| `BACKUP_KEEP_MONTHLY_MONTHS` | 4 | Después, una por mes |
| `BACKUP_KEEP_YEARLY_YEARS` | 2 | Después, una por año |
| `BACKUP_PG_DUMP_BINARY` | `pg_dump` | El programa que hace el volcado |
| `BACKUP_DUMP_TIMEOUT_MINUTES` | 60 | Lo que puede tardar el volcado, de 1 a 600 |

## Comandos

| Comando | Agenda (UTC) | Qué hace |
| --- | --- | --- |
| `backup:clean` | 01:00 | Borra las que sobran |
| `backup:run` | 02:00 | Hace la copia. `--only-db`, `--only-files`, `--only-to-disk=` |
| `backup:monitor` | 03:30 | Avisa si falta una copia completa reciente u ocupan demasiado; devuelve 1 |
| `backup:list` | | Las que hay en cada disco |

Los tres primeros mandan un correo (`BackupAlert`) al terminar, salvo con `--disable-notifications`. Si un disco falla, siguen con los demás y terminan con error.

La fecha del nombre está en UTC. Las copias parciales acaban en `-db.zip` o `-files.zip`: no cuentan como recientes y nunca hacen borrar una completa. La completa más reciente no se borra nunca.

Antes de subirlo, el zip se lee entero para comprobar que está bien.

## Desde la aplicación

`status()` da la fecha de la última copia completa de cada disco, por ejemplo para una comprobación de salud:

```rust
let config = laravel::config();
let oldest = config
    .section::<BackupConfig>()
    .oldest_allowed(laravel::now().timestamp());

for disk in kore_backup::status().await {
    let recent = disk.newest_full?.is_some_and(|newest| newest >= oldest);
}
```

## Restaurar

Abre el zip con `7z x copia.zip`; `unzip` no entiende AES. Restaura la base en una vacía y copia `storage/` a su sitio:

```bash
psql "$DATABASE_URL" --set ON_ERROR_STOP=1 --single-transaction --quiet < db-dumps/database.sql
```

Guarda fuera del servidor `BACKUP_ARCHIVE_PASSWORD` y `APP_KEY`: sin la primera no se abren las copias y sin la segunda no se leen los datos cifrados de la base.

## Límites

- Sólo copia la conexión por defecto. Lo que esté en S3 no entra: protégelo con el versionado del bucket.
- Los nombres de los archivos no se cifran, sólo su contenido.
- Se siguen los enlaces simbólicos de `BACKUP_SOURCES`, pero no los que haya dentro: se omiten y queda en el log.
- El volcado sin cifrar pasa por `storage/app/backup-temp`, que sólo puede leer su dueño. Se borra al terminar, también con Ctrl+C o `SIGTERM`. Si el proceso muere con `SIGKILL`, lo borra la primera copia que se haga pasadas 12 horas.
- `schedule:work` espera a que la copia termine y no le pasa la señal: si el contenedor se para a mitad, la copia muere con `SIGKILL` al acabar el plazo.
