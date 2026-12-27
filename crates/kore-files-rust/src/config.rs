use laravel::config::Section;

/// Se cambia desde la aplicación con `config.section_mut::<FilesConfig>()`.
#[derive(Debug, Clone, Section)]
pub struct FilesConfig {
    /// Apagada no hay contrato, rutas, comandos ni agenda. La tabla existe siempre.
    #[env("FILES_ENABLED", default = false)]
    pub enabled: bool,
    /// Disco de los archivos privados, los que sólo se alcanzan por URL firmada.
    #[env("FILES_DISK", default = "local")]
    pub disk: String,
    /// Disco de los huecos públicos.
    #[env("FILES_PUBLIC_DISK", default = "public")]
    pub public_disk: String,
    /// Disco local de paso mientras el archivo espera a subir. Sólo con `sync`.
    #[env("FILES_STAGING_DISK", default = "local")]
    pub staging_disk: String,
    #[env("FILES_URL_TTL_MINUTES", default = 30)]
    pub url_ttl_minutes: u32,
    /// Peticiones por minuto e IP que acepta `/files/{file}`. Un listado pide una por fila, y una
    /// oficina entera puede compartir IP.
    #[env("FILES_THROTTLE", default = 600)]
    pub throttle: u32,
    #[env("FILES_MAX_UPLOAD_KB", default = 51200)]
    pub max_upload_kb: u64,
    /// Comprime en cola cada archivo guardado. Los PDF necesitan Ghostscript.
    #[env("FILES_COMPRESSION", default = false)]
    pub compression: bool,
    /// De 1 a 100. Vale también para las miniaturas.
    #[env("FILES_IMAGE_QUALITY", default = 85)]
    pub image_quality: u8,
    /// Una imagen con más píxeles no se decodifica: ni se comprime ni tiene miniaturas.
    #[env("FILES_IMAGE_MAX_PIXELS", default = 40_000_000)]
    pub image_max_pixels: u64,
    /// Memoria que puede ocupar una imagen decodificada. Cuenta por trabajo simultáneo.
    #[env("FILES_IMAGE_MAX_MEMORY_MB", default = 256)]
    pub image_max_memory_mb: u64,
    #[env("FILES_GHOSTSCRIPT_BINARY", default = "gs")]
    pub ghostscript_binary: String,
    /// Directorio de los temporales de la compresión; sin él, el del sistema.
    #[env("FILES_TMP_DIR")]
    pub tmp_dir: Option<String>,
    /// Sube en cola del disco de paso al de destino. Enciéndelo cuando el destino sea remoto.
    #[env("FILES_SYNC", default = false)]
    pub sync: bool,
}

pub(crate) fn files() -> FilesConfig {
    laravel::config().section::<FilesConfig>().clone()
}
