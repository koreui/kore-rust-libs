use laravel::context;
use laravel::errors::Status;

use crate::models::Tenant;

const KEY: &str = "tenant";

tokio::task_local! {
    /// Lo pone `central`. No pasa a las tareas de `task::spawn`: ahí vuelve a haber aislamiento.
    static CENTRAL: ();
}

/// Se ha pedido el inquilino donde no lo hay.
#[derive(Debug, thiserror::Error, Status)]
#[error(
    "no hay inquilino en el contexto: usa las rutas de inquilino, `ForTenants` en un comando o `ferrum_tenancy::central`"
)]
#[status(500)]
pub struct NoTenant;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Misuse(pub String);

/// Fija el inquilino de esta petición, comando o trabajo. Cambiarlo a mitad es un error: lo que
/// ya corre en paralelo dentro del mismo contexto pasaría a otro inquilino.
pub fn identify(id: &str) -> laravel::Result<()> {
    if !is_valid_id(id) {
        return Err(Misuse(format!("«{id}» no es un identificador de inquilino válido")).into());
    }

    match tenant_id() {
        Some(current) if current != id => Err(Misuse(format!(
            "el contexto ya es del inquilino {current}: no puede pasar a {id}"
        ))
        .into()),
        _ => {
            context::add(KEY, id);

            Ok(())
        }
    }
}

/// Va en claves de caché y en rutas de archivos: ni separadores, ni mayúsculas que un disco sin
/// distinción de caja confunda.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
}

/// El inquilino actual; `None` en la aplicación central y con la librería apagada.
///
/// # Panics
///
/// Fuera de un contexto de la aplicación, como en una tarea de `tokio::spawn`. Usa `laravel::task::spawn`.
pub fn tenant_id() -> Option<String> {
    context::get(KEY)
}

/// La fila del inquilino actual.
pub async fn tenant() -> laravel::Result<Option<Tenant>> {
    match tenant_id() {
        Some(id) => Tenant::find(id).await,
        None => Ok(None),
    }
}

/// La única forma de trabajar con las filas de todos los inquilinos a la vez.
pub async fn central<F: Future>(work: F) -> F::Output {
    CENTRAL.scope((), work).await
}

pub(crate) fn is_central() -> bool {
    CENTRAL.try_with(|()| ()).is_ok()
}

/// La clave de caché, de bloqueo o de límite, separada por inquilino. Sin inquilino no cambia.
pub fn cache_key(key: &str) -> String {
    match tenant_id() {
        Some(id) => format!("tenant:{id}:{key}"),
        None => key.to_owned(),
    }
}

/// La ruta dentro de un disco, en la carpeta del inquilino. Sin inquilino no cambia.
pub fn storage_path(path: &str) -> String {
    path_of(tenant_id().as_deref(), path)
}

/// Como [`storage_path`], para un inquilino que no es el actual.
pub fn path_of(tenant_id: Option<&str>, path: &str) -> String {
    match tenant_id {
        Some(id) => format!("tenants/{id}/{path}"),
        None => path.to_owned(),
    }
}
