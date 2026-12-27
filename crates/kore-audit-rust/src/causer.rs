use std::fmt;
use std::marker::PhantomData;

use laravel::auth::Authenticatable;
use laravel::context;
use laravel::http::{Middleware, Next};
use laravel::prelude::*;
use serde::{Deserialize, Serialize};

const KEY: &str = "audit.causer";

/// Quién provocó un cambio, p. ej. `Causer::new("User", 7)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Causer {
    pub kind: String,
    pub id: u64,
}

impl Causer {
    pub fn new(kind: impl Into<String>, id: u64) -> Self {
        Self { kind: kind.into(), id }
    }

    pub fn of<U: AuditCauser>(user: &U) -> Self {
        Self::new(U::KIND, user.causer_id())
    }

    pub(crate) fn columns(causer: Option<Self>) -> (Option<String>, Option<u64>) {
        causer.map_or((None, None), |causer| (Some(causer.kind), Some(causer.id)))
    }
}

/// La cuenta con la que se entra en la aplicación, vista por la auditoría.
pub trait AuditCauser: Authenticatable {
    /// Lo que se guarda en `causer_type`.
    const KIND: &'static str;

    fn causer_id(&self) -> u64;
}

/// Recuerda quién hace la petición. Va en los grupos `web` y `api`, detrás de la autenticación:
/// `web.append(RememberCauser::<User>::new())`.
pub struct RememberCauser<U>(PhantomData<fn() -> U>);

impl<U> RememberCauser<U> {
    #[must_use]
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<U> Default for RememberCauser<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> fmt::Debug for RememberCauser<U> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RememberCauser")
    }
}

impl<U: AuditCauser> Middleware for RememberCauser<U> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(user) = request.user::<U>().await? {
            remember(&Causer::of(&user));
        }

        Ok(next.run(request).await)
    }
}

/// Fija el causante de lo que queda de petición, comando o trabajo. El contexto viaja también a
/// los trabajos que se encolen desde aquí.
pub fn remember(causer: &Causer) {
    context::add_hidden(KEY, causer);
}

/// `None` sin sesión ni token.
pub fn causer() -> Option<Causer> {
    context::get_hidden(KEY)
}

pub fn causer_id() -> Option<u64> {
    causer().map(|causer| causer.id)
}
