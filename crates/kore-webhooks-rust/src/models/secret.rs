use std::fmt;

use laravel::crypt;
use laravel::db::{Decode, Row, Value};
use laravel::model::FillValue;

/// El secreto de un endpoint, cifrado en la base con `APP_KEY`. A diferencia de
/// `Encrypted<String>`, leer la fila no falla si no se puede descifrar: falla [`Secret::reveal`].
#[derive(Clone)]
pub struct Secret {
    plain: Option<String>,
    payload: String,
}

/// `APP_KEY` cambió sin `APP_PREVIOUS_KEYS`. Se arregla recuperando la clave o rotando el secreto.
#[derive(Debug, thiserror::Error)]
#[error("No se pudo leer el secreto del endpoint: revisa APP_KEY.")]
pub struct UnreadableSecret;

impl Secret {
    fn encrypt(plain: String) -> laravel::Result<Self> {
        Ok(Self {
            payload: crypt::encrypt_string(&plain)?,
            plain: Some(plain),
        })
    }

    /// El secreto en claro.
    ///
    /// # Errors
    ///
    /// [`UnreadableSecret`] si ninguna clave de la aplicación lo descifra.
    pub fn reveal(&self) -> Result<&str, UnreadableSecret> {
        self.plain.as_deref().ok_or(UnreadableSecret)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret([oculto])")
    }
}

impl Decode for Secret {
    fn decode(row: &Row, index: usize) -> laravel::Result<Self> {
        let payload = String::decode(row, index)?;

        Ok(Self {
            plain: crypt::decrypt_string(&payload).ok(),
            payload,
        })
    }
}

impl From<Secret> for Value<'_> {
    fn from(secret: Secret) -> Self {
        secret.payload.into()
    }
}

impl From<&Secret> for Value<'_> {
    fn from(secret: &Secret) -> Self {
        secret.payload.clone().into()
    }
}

impl FillValue<Secret> for String {
    async fn fill(self) -> laravel::Result<Secret> {
        Secret::encrypt(self)
    }
}
