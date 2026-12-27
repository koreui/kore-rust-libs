use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::time::ToSpan;

use crate::commands::{ABANDONED_AFTER_HOURS, CleanBackups, ListBackups, MonitorBackups, RunBackup};
use crate::config::BackupConfig;
use crate::error::BackupError;

/// Por debajo de [`ABANDONED_AFTER_HOURS`], para que nadie tome por abandonado un volcado en marcha.
const MAX_DUMP_MINUTES: u32 = 600;

/// Registra los comandos y la agenda. Con `BACKUP_ENABLED=false` no registra nada de eso.
pub struct BackupServiceProvider;

impl ServiceProvider for BackupServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.translations(laravel::embed!("lang"));
        app.views()
            .namespace("ferrum-backup", laravel::embed!("resources/views"));

        if !app.config().section::<BackupConfig>().enabled {
            return;
        }

        app.commands()
            .add::<RunBackup>()
            .add::<CleanBackups>()
            .add::<MonitorBackups>()
            .add::<ListBackups>();

        // Primero se limpia, para que quepa la nueva; después se copia y, por último, se comprueba.
        let schedule = app.schedule();
        schedule.command("backup:clean").daily_at("01:00").on_one_runner();
        schedule
            .command("backup:run")
            .daily_at("02:00")
            // Las 24 horas que dura por defecto se comerían la copia siguiente si el proceso muere.
            .without_overlapping_for(ABANDONED_AFTER_HOURS.hours())
            .on_one_runner();
        // Más tarde que el margen de `oldest_allowed`: a las 03:00, la de ayer aún pasaría por reciente
        // aunque hoy no se hubiera hecho ninguna.
        schedule.command("backup:monitor").daily_at("03:30").on_one_runner();
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config().section::<BackupConfig>();

        if config.enabled && !(1..=MAX_DUMP_MINUTES).contains(&config.dump_timeout_minutes) {
            return Err(BackupError::InvalidTimeout(MAX_DUMP_MINUTES).into());
        }

        Ok(())
    }
}
