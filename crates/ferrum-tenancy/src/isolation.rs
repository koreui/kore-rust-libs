use std::fmt;

use laravel::db::{self, Builder, Condition, Decode, Row, Value};
use laravel::errors::Status;
use laravel::model::{Changes, Column, Columns, Draft, IntoRow, Model};
use serde::Serialize;

use crate::context::{Misuse, NoTenant, is_central, tenant_id};
use crate::guard;
use crate::models::Tenant;

/// Para quien pregunta, una fila de otro inquilino no existe.
#[derive(Debug, thiserror::Error, Status)]
#[error("la fila es de otro inquilino")]
#[status(404)]
pub struct ForeignTenant;

/// `ForeignTenant` al leer una fila. El framework envuelve los errores de lectura en un tipo privado
/// y sólo conserva sus causas, así que va como causa.
#[derive(Debug, thiserror::Error)]
#[error("no se puede leer la fila")]
struct Unreadable(#[source] ForeignTenant);

/// Si el error se debe a una fila de otro inquilino.
pub fn is_foreign(error: &laravel::Error) -> bool {
    error.chain().any(|cause| cause.is::<ForeignTenant>())
}

/// El tipo de la columna `tenant_id` de un modelo de inquilino.
///
/// Leer una fila la decodifica, y decodificar la de otro inquilino falla: da igual por qué camino
/// haya llegado (búsqueda, ruta, relación o trabajo en cola). No se construye a partir de un texto
/// ni se deserializa de una petición.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct TenantId(String);

impl TenantId {
    pub fn current() -> Result<Self, NoTenant> {
        tenant_id().map(Self).ok_or(NoTenant)
    }

    /// Para crear filas desde `central`; fuera, sólo vale el inquilino actual.
    pub fn of(tenant: &Tenant) -> laravel::Result<Self> {
        Self(tenant.id.clone()).allowed()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn allowed(self) -> laravel::Result<Self> {
        if is_central() || Self::current()? == self {
            Ok(self)
        } else {
            Err(ForeignTenant.into())
        }
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Decode for TenantId {
    fn decode(row: &Row, index: usize) -> laravel::Result<Self> {
        Self(row.try_get(index)?)
            .allowed()
            .map_err(|error| match error.downcast_ref() {
                Some(ForeignTenant) => Unreadable(ForeignTenant).into(),
                None => error,
            })
    }
}

impl From<TenantId> for Value<'_> {
    fn from(id: TenantId) -> Self {
        id.0.into()
    }
}

impl From<&TenantId> for Value<'_> {
    fn from(id: &TenantId) -> Self {
        id.0.clone().into()
    }
}

/// Un modelo cuyas filas son de un inquilino. Se adopta con [`belongs_to_tenant!`](crate::belongs_to_tenant).
///
/// `query()` y las demás funciones que genera `#[model]` no filtran: el código parte siempre de
/// `scoped()`.
pub trait BelongsToTenant: Model {
    const TENANT_ID: Column<Self, TenantId>;

    /// Las filas del inquilino actual o, dentro de `central`, todas.
    fn scoped() -> Result<Builder<Self>, NoTenant>;

    /// El `filter` de las relaciones hacia este modelo. Sin inquilino no deja pasar ninguna fila.
    fn in_tenant() -> Condition {
        if is_central() {
            return db::all([] as [Condition; 0]);
        }

        match TenantId::current() {
            Ok(id) => Self::TENANT_ID.eq(id),
            Err(NoTenant) => db::any([] as [Condition; 0]),
        }
    }

    /// Un `upsert` que no puede pisar filas ajenas: `unique_by` tiene que incluir `tenant_id`.
    fn upsert_scoped<V: IntoRow<Self>>(
        rows: impl IntoIterator<Item = V> + Send,
        unique_by: impl Columns<Self> + Clone + Send,
        updates: impl Columns<Self> + Send,
    ) -> impl Future<Output = laravel::Result<u64>> + Send;
}

/// Adopta [`BelongsToTenant`] en un `#[model(hooks)]` con una columna `tenant_id: TenantId`.
///
/// ```ignore
/// #[model(hooks)]
/// pub struct Order {
///     pub id: u64,
///     pub tenant_id: TenantId,
/// }
///
/// belongs_to_tenant!(Order);
/// ```
///
/// Con `belongs_to_tenant!(Order, own_hooks)` el modelo escribe su propio `impl Hooks`, que llama a
/// [`creating`](crate::creating), [`updating`](crate::updating) y [`deleting`](crate::deleting).
#[macro_export]
macro_rules! belongs_to_tenant {
    ($model:ident) => {
        $crate::belongs_to_tenant!($model, own_hooks);

        impl ::laravel::model::Hooks for $model {
            async fn creating(draft: &mut ::laravel::model::Draft<Self>) -> ::laravel::Result<()> {
                $crate::creating(draft)
            }

            async fn updating(&mut self, changes: &::laravel::model::Changes<Self>) -> ::laravel::Result<()> {
                $crate::updating(self, changes)
            }

            async fn deleting(&self) -> ::laravel::Result<()> {
                $crate::deleting(self)
            }
        }
    };
    ($model:ident, own_hooks) => {
        impl $crate::BelongsToTenant for $model {
            const TENANT_ID: ::laravel::model::Column<Self, $crate::TenantId> = $model::tenant_id;

            fn scoped() -> ::core::result::Result<::laravel::db::Builder<Self>, $crate::NoTenant> {
                $crate::__private::require_tenant()?;

                Ok($model::query().filter(<Self as $crate::BelongsToTenant>::in_tenant()))
            }

            async fn upsert_scoped<V: ::laravel::model::IntoRow<Self>>(
                rows: impl ::core::iter::IntoIterator<Item = V> + Send,
                unique_by: impl ::laravel::model::Columns<Self> + Clone + Send,
                updates: impl ::laravel::model::Columns<Self> + Send,
            ) -> ::laravel::Result<u64> {
                $crate::__private::require_tenant_in(unique_by.clone())?;

                $model::upsert(rows, unique_by, updates).await
            }
        }

        $crate::__private::inventory::submit! {
            $crate::__private::TenantTable::of::<$model>()
        }
    };
}

pub fn require_tenant() -> Result<(), NoTenant> {
    if is_central() {
        return Ok(());
    }

    TenantId::current().map(drop)
}

/// Sin `tenant_id` en la clave, el conflicto podría ser con la fila de otro inquilino.
pub fn require_tenant_in<M: BelongsToTenant>(unique_by: impl Columns<M>) -> laravel::Result<()> {
    if unique_by.names().contains(&M::TENANT_ID.name()) {
        return Ok(());
    }

    Err(Misuse("`upsert_scoped` necesita `tenant_id` entre las columnas únicas".to_owned()).into())
}

/// Rellena `tenant_id` al crear y rechaza el de otro inquilino.
pub fn creating<M: BelongsToTenant>(draft: &mut Draft<M>) -> laravel::Result<()> {
    let id = match draft.get(M::TENANT_ID) {
        Some(id) => id.clone().allowed()?,
        None => TenantId::current()?,
    };
    draft.set(M::TENANT_ID, id);

    Ok(())
}

/// Una fila no cambia de inquilino, ni se escribe desde el contexto de otro.
pub fn updating<M: BelongsToTenant>(model: &M, changes: &Changes<M>) -> laravel::Result<()> {
    if changes.has(M::TENANT_ID) && !is_central() {
        return Err(ForeignTenant.into());
    }

    writing(model, guard::Write::Update)
}

/// Una fila no se borra desde el contexto de otro inquilino.
pub fn deleting<M: BelongsToTenant>(model: &M) -> laravel::Result<()> {
    writing(model, guard::Write::Delete)
}

fn writing<M: BelongsToTenant>(model: &M, write: guard::Write) -> laravel::Result<()> {
    M::TENANT_ID.get(model).clone().allowed()?;
    guard::permit(M::META.table, write);

    Ok(())
}
