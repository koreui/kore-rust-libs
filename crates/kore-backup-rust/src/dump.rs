use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::error::BackupError;
use crate::{connection, private};

/// Vuelca la base de datos por defecto en `path`, como SQL.
pub async fn write(binary: &str, minutes: u32, path: &Path) -> laravel::Result<()> {
    let environment = connection::environment().await?;
    let binary = || binary.to_owned();

    // Soltar el proceso, por el plazo o por una señal, lo mata.
    let dump = Command::new(binary())
        .args(["--no-owner", "--no-acl", "--no-password"])
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(private::file(path)?)
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|source| BackupError::DumpNotStarted {
            binary: binary(),
            source,
        })?
        .wait_with_output();

    let output = tokio::time::timeout(Duration::from_secs(u64::from(minutes) * 60), dump)
        .await
        .map_err(|_| BackupError::DumpTimedOut {
            binary: binary(),
            minutes,
        })??;

    if !output.status.success() {
        return Err(BackupError::DumpFailed {
            binary: binary(),
            status: output.status,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        }
        .into());
    }

    if tokio::fs::metadata(path).await?.len() == 0 {
        return Err(BackupError::EmptyDump(binary()).into());
    }

    Ok(())
}
