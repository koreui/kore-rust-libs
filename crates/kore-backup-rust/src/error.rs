use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;

/// Por qué no se hizo una copia. Ninguno lleva la dirección de la base: contiene la contraseña.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("BACKUP_DISKS está vacío: no hay dónde copiar")]
    NoDisks,
    #[error("no existe {}, que está en BACKUP_SOURCES: créala, aunque esté vacía, o quítala de la lista", .0.display())]
    MissingSource(PathBuf),
    #[error("{} está en BACKUP_SOURCES y sale de la raíz de la aplicación: usa una ruta relativa sin `..`", .0.display())]
    SourceOutsideBase(PathBuf),
    #[error("la copia de seguridad necesita una conexión de PostgreSQL por defecto")]
    NoPostgres,
    #[error("DATABASE_URL no es una dirección válida de PostgreSQL")]
    InvalidDatabaseUrl,
    #[error("no se pudo ejecutar {binary}: {source}")]
    DumpNotStarted { binary: String, source: io::Error },
    #[error("{binary} terminó con {status}: {stderr}")]
    DumpFailed {
        binary: String,
        status: ExitStatus,
        stderr: String,
    },
    #[error("{binary} no terminó en {minutes} minutos (BACKUP_DUMP_TIMEOUT_MINUTES)")]
    DumpTimedOut { binary: String, minutes: u32 },
    #[error("{0} terminó bien, pero el volcado está vacío")]
    EmptyDump(String),
    #[error("el zip no se puede leer entero después de escribirlo: {0}")]
    Unreadable(String),
    #[error("la copia se interrumpió antes de terminar")]
    Interrupted,
    #[error("BACKUP_DUMP_TIMEOUT_MINUTES tiene que estar entre 1 y {0}")]
    InvalidTimeout(u32),
}
