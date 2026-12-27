use laravel::console::{Console, command};
use laravel::prelude::*;

use crate::activity::Activity;
use crate::config::AuditConfig;

/// Borra las entradas de la auditoría con más de N días.
#[command("activitylog:clean")]
async fn clean_activity_log(
    /// Días que se conservan; por defecto, AUDIT_RETENTION_DAYS.
    #[arg(long, value_parser = laravel::console::clap::value_parser!(u32).range(1..))]
    days: Option<u32>,
    /// Cuenta lo que borraría, sin borrarlo.
    #[arg(long)]
    dry_run: bool,
    config: laravel::config::Section<AuditConfig>,
    console: &mut Console,
) -> laravel::Result<()> {
    let days = days.unwrap_or(config.retention_days);
    let cutoff = laravel::now() - (i64::from(days) * 24).hours();
    let old = Activity::query().filter(Activity::created_at.lt(cutoff));

    if dry_run {
        let count = old.count().await?;
        console.info(format!(
            "Simulacro: se borrarían {count} entrada(s) de la auditoría de hace más de {days} días."
        ));
    } else {
        let count = old.delete().await?;
        console.success(format!("{count} entrada(s) de la auditoría borrada(s)."));
    }

    Ok(())
}
