//! Archivos y carpetas que sólo lee su dueño, sea cual sea el `umask`: contienen la base sin cifrar.

use std::fs::{File, Permissions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use tempfile::TempDir;

pub fn file(path: &Path) -> io::Result<File> {
    File::options().write(true).create_new(true).mode(0o600).open(path)
}

/// Una carpeta que se borra con todo su contenido al soltarla.
pub fn temporary_directory(parent: &Path) -> io::Result<TempDir> {
    std::fs::create_dir_all(parent)?;
    std::fs::set_permissions(parent, Permissions::from_mode(0o700))?;

    tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(parent)
}
