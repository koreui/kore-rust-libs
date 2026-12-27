use std::time::Duration;

use laravel::mail::{self, Mailable};
use laravel::task;

use crate::config::BackupConfig;

/// Lo que se espera al correo cuando el proceso ya tiene orden de parar.
const FAREWELL: Duration = Duration::from_secs(5);

/// El correo que cuenta cómo fue una copia, una limpieza o una revisión. La aplicación puede cambiar
/// la vista en `resources/views/vendor/ferrum-backup/alert.html`.
#[derive(Mailable)]
#[mail(subject = "{title}", view = "ferrum-backup::alert")]
pub struct BackupAlert {
    pub title: String,
    pub lines: Vec<String>,
}

/// Se manda en el acto y no en cola: puede que nadie la atienda. Un correo que no sale no puede tapar
/// el fallo que anunciaba.
pub async fn send(title: String, lines: Vec<String>, failed: bool) -> laravel::Result<()> {
    let config = laravel::config();
    let backup = BackupConfig::current();
    let to = backup.recipient().unwrap_or_else(|| config.mail.from.email());
    let title = format!("{}: {title}", config.app.name);

    match mail::to(to).send(BackupAlert { title, lines }).await {
        Err(error) if failed => {
            laravel::report(error);
            Ok(())
        }
        result => result.map(drop),
    }
}

pub async fn send_before_exit(title: String, lines: Vec<String>) {
    if let Err(error) = task::timeout(FAREWELL, send(title, lines, true)).await {
        laravel::report(error);
    }
}
