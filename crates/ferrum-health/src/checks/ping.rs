use async_trait::async_trait;
use laravel::http::client;
use laravel::lang;

use crate::check::{Check, Outcome};

/// Falla si una dirección no responde con un código 2xx.
pub struct Ping {
    name: String,
    label: String,
    url: String,
}

impl Ping {
    /// La dirección no aparece en los resultados ni en los avisos.
    pub fn new(name: impl Into<String>, label: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            url: url.into(),
        }
    }
}

#[async_trait]
impl Check for Ping {
    fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        let message = match client::get(&self.url).await {
            Ok(response) if response.successful() => return Ok(Outcome::ok("Ok")),
            Ok(response) => lang::get!("Respondió con el código :status.", status = response.status().as_u16()),
            Err(_) => lang::get!("No hubo respuesta."),
        };

        Ok(Outcome::failed(lang::get!("No responde"), message))
    }
}
