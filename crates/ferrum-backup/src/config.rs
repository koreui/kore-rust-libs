use std::fmt;

use laravel::config::Section;
use laravel::time::{SignedDuration, Timestamp};

/// Lo que tarda la copia en escribirse: sin este margen, la de ayer parecería antigua justo antes de
/// terminar la de hoy.
const WRITING_MARGIN_HOURS: i64 = 1;

/// La configuración de las copias. Cada campo se puede cambiar en `with_config` con
/// `config.section_mut::<BackupConfig>()`.
#[derive(Clone, Section)]
pub struct BackupConfig {
    /// Apagada no existen los comandos ni la agenda.
    #[env("BACKUP_ENABLED", default = false)]
    pub enabled: bool,
    /// La carpeta de las copias en cada disco. Sin ella, el nombre de la aplicación.
    #[env("BACKUP_NAME")]
    pub name: Option<String>,
    /// Discos de destino.
    #[env("BACKUP_DISKS", separator = ",", default = vec!["local".to_owned()])]
    pub disks: Vec<String>,
    /// Archivos y carpetas que se copian, relativos a la raíz de la aplicación. Tienen que existir.
    #[env("BACKUP_SOURCES", separator = ",", default = vec!["storage/app/public".to_owned(), "storage/app/private".to_owned()])]
    pub sources: Vec<String>,
    /// Con contraseña, el zip se cifra con AES-256.
    #[env("BACKUP_ARCHIVE_PASSWORD")]
    pub archive_password: Option<String>,
    /// Quién recibe los avisos. Sin él, el remitente de la aplicación.
    #[env("BACKUP_NOTIFICATION_MAIL")]
    pub notification_mail: Option<String>,
    #[env("BACKUP_MAX_AGE_DAYS", default = 1)]
    pub max_age_days: u32,
    /// Por encima, `backup:clean` borra las más antiguas y `backup:monitor` avisa.
    #[env("BACKUP_MAX_MEGABYTES", default = 5000)]
    pub max_megabytes: u64,
    /// Las copias completas más recientes que no se borran por tamaño aunque no quepan.
    #[env("BACKUP_KEEP_MINIMUM", default = 3)]
    pub keep_minimum: u32,
    #[env("BACKUP_KEEP_ALL_DAYS", default = 7)]
    pub keep_all_days: u32,
    #[env("BACKUP_KEEP_DAILY_DAYS", default = 16)]
    pub keep_daily_days: u32,
    #[env("BACKUP_KEEP_WEEKLY_WEEKS", default = 8)]
    pub keep_weekly_weeks: u32,
    #[env("BACKUP_KEEP_MONTHLY_MONTHS", default = 4)]
    pub keep_monthly_months: u32,
    #[env("BACKUP_KEEP_YEARLY_YEARS", default = 2)]
    pub keep_yearly_years: u32,
    /// Tiene que ser de la misma versión mayor que el servidor, o de una posterior.
    #[env("BACKUP_PG_DUMP_BINARY", default = "pg_dump")]
    pub pg_dump_binary: String,
    /// Cuánto puede tardar `pg_dump`. De 1 a 600.
    #[env("BACKUP_DUMP_TIMEOUT_MINUTES", default = 60)]
    pub dump_timeout_minutes: u32,
}

impl BackupConfig {
    /// La fecha a partir de la que una copia es reciente: `BACKUP_MAX_AGE_DAYS` y una hora de margen.
    /// Es el criterio de `backup:monitor`.
    pub fn oldest_allowed(&self, now: Timestamp) -> Timestamp {
        let hours = i64::from(self.max_age_days) * 24 + WRITING_MARGIN_HOURS;

        now.checked_sub(SignedDuration::from_hours(hours))
            .unwrap_or(Timestamp::MIN)
    }

    /// Si las copias van cifradas.
    pub fn encrypts(&self) -> bool {
        self.password().is_some()
    }

    pub(crate) fn directory(&self, app_name: &str) -> String {
        filled(self.name.as_deref())
            .unwrap_or(app_name)
            .replace(['/', '\\'], "-")
    }

    pub(crate) fn disks(&self) -> impl Iterator<Item = &str> {
        entries(&self.disks)
    }

    pub(crate) fn sources(&self) -> impl Iterator<Item = &str> {
        entries(&self.sources)
    }

    pub(crate) fn password(&self) -> Option<&str> {
        filled(self.archive_password.as_deref())
    }

    pub(crate) fn recipient(&self) -> Option<&str> {
        filled(self.notification_mail.as_deref())
    }

    pub(crate) fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }
}

/// Sin la contraseña del zip.
impl fmt::Debug for BackupConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BackupConfig")
            .field("enabled", &self.enabled)
            .field("name", &self.name)
            .field("disks", &self.disks)
            .field("sources", &self.sources)
            .field("encrypts", &self.encrypts())
            .finish_non_exhaustive()
    }
}

fn entries(list: &[String]) -> impl Iterator<Item = &str> {
    list.iter().map(|entry| entry.trim()).filter(|entry| !entry.is_empty())
}

fn filled(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}
