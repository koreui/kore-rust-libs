use laravel::model::{Changes, Model, create};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::activity::Activity;
use crate::causer::{Causer, causer};
use crate::config::is_enabled;

/// Un modelo cuyos cambios se registran. Se implementa con [`audited!`](crate::audited).
pub trait Audited: Model {
    /// Lo que se guarda en `subject_type`.
    const SUBJECT: &'static str;

    fn subject_id(&self) -> u64;

    /// El valor de cada columna de la lista.
    fn attributes(&self) -> laravel::Result<Map<String, Value>>;

    /// Las columnas de la lista que cambiaron: lo nuevo y lo anterior.
    fn changed(changes: &Changes<Self>) -> laravel::Result<(Map<String, Value>, Map<String, Value>)>;
}

/// Registra en `activity_log` las altas, cambios y bajas de un modelo:
///
/// ```ignore
/// ferrum_audit::audited!(User as "User", only: [name, email, role, permissions]);
/// ```
///
/// La lista es cerrada y obligatoria: una columna que no esté en ella no se guarda nunca. Vale
/// cualquier tipo que implemente `Serialize`; los secretos del framework (`PasswordHash`,
/// `Encrypted`...) no lo hacen y no compilan. Un `#[serde(skip)]` del modelo no la filtra: lo que
/// se nombra aquí se guarda.
///
/// Se usa una vez por modelo, en la aplicación y no en otra librería, porque sus listeners los
/// descubre el framework en ella. Corren dentro de la transacción del cambio: o se guardan los dos
/// o ninguno. El modelo necesita `id: u64`.
#[macro_export]
macro_rules! audited {
    ($model:ty as $subject:literal, only: [$($column:ident),+ $(,)?]) => {
        const _: () = {
            impl $crate::Audited for $model {
                const SUBJECT: &'static str = $subject;

                fn subject_id(&self) -> u64 {
                    self.id
                }

                fn attributes(&self) -> ::laravel::Result<$crate::__private::Attributes> {
                    let mut attributes = $crate::__private::Attributes::new();
                    $(
                        let column = <$model>::$column;
                        $crate::__private::insert(&mut attributes, column.name(), column.get(self))?;
                    )+

                    ::core::result::Result::Ok(attributes)
                }

                fn changed(
                    changes: &::laravel::model::Changes<Self>,
                ) -> ::laravel::Result<($crate::__private::Attributes, $crate::__private::Attributes)> {
                    let mut new = $crate::__private::Attributes::new();
                    let mut old = $crate::__private::Attributes::new();
                    $(
                        let column = <$model>::$column;

                        if changes.has(column) {
                            $crate::__private::insert(&mut new, column.name(), changes.new(column))?;
                            $crate::__private::insert(&mut old, column.name(), changes.old(column))?;
                        }
                    )+

                    ::core::result::Result::Ok((new, old))
                }
            }

            #[::laravel::event::listener(at_dispatch)]
            async fn log_created(
                event: ::laravel::event::Event<::laravel::model::Created<$model>>,
            ) -> ::laravel::Result<()> {
                $crate::__private::created(&event.model).await
            }

            #[::laravel::event::listener(at_dispatch)]
            async fn log_updated(
                event: ::laravel::event::Event<::laravel::model::Updated<$model>>,
            ) -> ::laravel::Result<()> {
                $crate::__private::updated(&event.model, &event.changes).await
            }

            #[::laravel::event::listener(at_dispatch)]
            async fn log_deleted(
                event: ::laravel::event::Event<::laravel::model::Deleted<$model>>,
            ) -> ::laravel::Result<()> {
                $crate::__private::deleted(&event.model).await
            }
        };
    };
}

/// Lo que usa la expansión de [`audited!`](crate::audited). No es API.
#[doc(hidden)]
pub mod __private {
    use super::*;

    pub type Attributes = Map<String, Value>;

    pub fn insert(attributes: &mut Attributes, column: &str, value: &impl Serialize) -> laravel::Result<()> {
        attributes.insert(column.to_owned(), serde_json::to_value(value)?);

        Ok(())
    }

    pub async fn created<M: Audited>(model: &M) -> laravel::Result<()> {
        record(model, "created", json!({ "attributes": model.attributes()? })).await
    }

    pub async fn updated<M: Audited>(model: &M, changes: &Changes<M>) -> laravel::Result<()> {
        let (attributes, old) = M::changed(changes)?;

        if attributes.is_empty() {
            return Ok(());
        }

        record(model, "updated", json!({ "attributes": attributes, "old": old })).await
    }

    pub async fn deleted<M: Audited>(model: &M) -> laravel::Result<()> {
        record(model, "deleted", json!({ "old": model.attributes()? })).await
    }

    async fn record<M: Audited>(model: &M, event: &str, changes: Value) -> laravel::Result<()> {
        if !is_enabled()? {
            return Ok(());
        }

        let (causer_type, causer_id) = Causer::columns(causer());

        create!(Activity {
            log_name: "default",
            description: event,
            event,
            subject_type: M::SUBJECT,
            subject_id: model.subject_id(),
            causer_type,
            causer_id,
            attribute_changes: changes,
        })
        .await?;

        Ok(())
    }
}
