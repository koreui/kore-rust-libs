//! El silencio que sigue a un aviso. Se apunta en la caché, que comparten todos los servidores, y en
//! un archivo de cada uno: lo que se avisa puede ser que la caché no funciona.

use std::path::PathBuf;
use std::time::Duration;

use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::{cache, task};

use crate::config::HealthConfig;

const KEY: &str = "health:alerted";
const CACHE_TIMEOUT: Duration = Duration::from_secs(5);

/// Si toca avisar. Si toca, empieza el silencio: llama a [`cancel`] si el aviso no sale.
pub async fn begin() -> bool {
    let minutes = i64::from(HealthConfig::current().alert_every_minutes);
    let now = laravel::now();
    let silent_since = now.timestamp() - minutes.minutes();

    if noted().await.is_some_and(|last| last > silent_since) {
        return false;
    }

    let shared = task::timeout(CACHE_TIMEOUT, cache::add(KEY, true, minutes.minutes()))
        .await
        .flatten();

    if matches!(shared, Ok(false)) {
        return false;
    }

    // Sin dónde apuntarlo, el límite es el reloj: un aviso por hora, en punto.
    note(now.timestamp()).await.is_ok() || shared.is_ok() || now.minute() == 0
}

pub async fn cancel() {
    let forgotten = task::timeout(CACHE_TIMEOUT, cache::forget(KEY)).await.flatten();

    if let Err(error) = forgotten {
        laravel::report(error);
    }

    let _ = tokio::fs::remove_file(file()).await;
}

async fn noted() -> Option<Timestamp> {
    tokio::fs::read_to_string(file()).await.ok()?.trim().parse().ok()
}

async fn note(now: Timestamp) -> std::io::Result<()> {
    let file = file();

    if let Some(directory) = file.parent() {
        tokio::fs::create_dir_all(directory).await?;
    }

    tokio::fs::write(file, now.to_string()).await
}

fn file() -> PathBuf {
    laravel::config().app.base_path.join(HealthConfig::current().alert_file)
}
