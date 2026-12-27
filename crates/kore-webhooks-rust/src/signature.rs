//! Los dos lados de un webhook comparten la firma, que es la misma que usa kore-laravel: una
//! instalación de cada uno puede hablar con la otra.
//!
//! Se firma `"{timestamp}.{cuerpo}"` con los bytes exactos que viajan, y la cabecera es
//! `X-Kore-Signature: t=<epoch>,v1=<hex>`.

use hmac::digest::InvalidLength;
use hmac::{Hmac, KeyInit, Mac};
use laravel::http::{Next, Request, Response, middleware};
use laravel::lang;
use sha2::Sha256;

use crate::config::Webhooks;

pub const SIGNATURE_HEADER: &str = "x-kore-signature";
pub const EVENT_HEADER: &str = "x-kore-event";
pub const DELIVERY_HEADER: &str = "x-kore-delivery";

const SCHEME: &str = "v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signature<'a> {
    pub timestamp: &'a str,
    pub hex: &'a str,
}

impl<'a> Signature<'a> {
    /// Acepta cualquier orden e ignora los esquemas que no conoce.
    pub fn parse(header: &'a str) -> Option<Self> {
        let part = |name: &str| {
            header
                .split(',')
                .filter_map(|part| part.trim().split_once('='))
                .rfind(|(key, _)| *key == name)
                .map(|(_, value)| value)
                .filter(|value| !value.is_empty())
        };

        Some(Self {
            timestamp: part("t")?,
            hex: part(SCHEME)?,
        })
    }

    /// Si es de este cuerpo y su fecha está a menos de `tolerance` segundos de `now`. La
    /// comparación tarda lo mismo acierte o falle.
    pub fn verifies(&self, secret: &str, body: &[u8], tolerance: u64, now: i64) -> bool {
        if !self.timestamp.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }

        let in_time = self
            .timestamp
            .parse::<i64>()
            .is_ok_and(|timestamp| now.abs_diff(timestamp) <= tolerance);

        in_time
            && hex::decode(self.hex).is_ok_and(|signature| {
                mac(secret, self.timestamp, body).is_ok_and(|mac| mac.verify_slice(&signature).is_ok())
            })
    }
}

/// La cabecera completa para un cuerpo firmado en ese momento.
pub fn sign(secret: &str, timestamp: i64, body: &[u8]) -> laravel::Result<String> {
    let signature = mac(secret, &timestamp.to_string(), body)?.finalize().into_bytes();

    Ok(format!("t={timestamp},{SCHEME}={}", hex::encode(signature)))
}

fn mac(secret: &str, timestamp: &str, body: &[u8]) -> Result<Hmac<Sha256>, InvalidLength> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);

    Ok(mac)
}

/// Protege una ruta que recibe webhooks de otra instalación, con `WEBHOOKS_INBOUND_SECRET`.
/// Responde 404 sin secreto o con los webhooks apagados, y 401 si la firma no vale.
#[middleware]
pub async fn webhook_signed(mut request: Request, next: Next) -> laravel::Result<Response> {
    let config = laravel::config().section::<Webhooks>().clone();
    let secret = config.inbound_secret.filter(|secret| !secret.is_empty());

    let Some(secret) = secret.filter(|_| config.enabled) else {
        laravel::abort!(404);
    };

    request.load_input().await?;
    authenticate(&request, &secret, config.tolerance_seconds)?;

    Ok(next.run(request).await)
}

/// Exige una firma vigente del cuerpo exacto, que ya tiene que estar cargado.
pub(crate) fn authenticate(request: &Request, secret: &str, tolerance: u64) -> laravel::Result<()> {
    let Some(signature) = request.header(SIGNATURE_HEADER).and_then(Signature::parse) else {
        laravel::abort!(401, lang::get!("Firma ausente o mal formada."));
    };

    let valid = request.content().is_some_and(|body| {
        signature.verifies(secret, body.as_ref(), tolerance, laravel::now().timestamp().as_second())
    });

    if !valid {
        laravel::abort!(401, lang::get!("Firma inválida o fuera de tiempo."));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "secreto-compartido-de-prueba";
    const BODY: &[u8] = br#"{"id":"abc","event":"orders.created"}"#;
    const SIGNED_AT: i64 = 1_772_668_800;

    fn verifies(header: &str, secret: &str, body: &[u8], now: i64) -> bool {
        Signature::parse(header).is_some_and(|signature| signature.verifies(secret, body, 300, now))
    }

    #[test]
    fn the_signature_is_the_one_kore_computes() {
        // Calculada con `hash_hmac` de PHP...
        assert_eq!(
            sign(SECRET, SIGNED_AT, BODY).unwrap(),
            "t=1772668800,v1=5d49eac074ede776ff3791e92e8111bea88ccafd6dd894ecb763e52b5a501f94"
        );
    }

    #[test]
    fn only_the_signed_body_and_secret_verify_inside_the_window() {
        let header = sign(SECRET, SIGNED_AT, BODY).unwrap();

        assert!(verifies(&header, SECRET, BODY, SIGNED_AT + 30));
        assert!(verifies(&header, SECRET, BODY, SIGNED_AT + 300));
        assert!(!verifies(&header, SECRET, BODY, SIGNED_AT + 301));
        assert!(!verifies(&header, SECRET, BODY, SIGNED_AT - 301));
        assert!(!verifies(&header, "otro-secreto", BODY, SIGNED_AT));
        assert!(!verifies(&header, SECRET, b"{}", SIGNED_AT));

        let moved = header.replace("t=1772668800", "t=1772668801");
        assert!(!verifies(&moved, SECRET, BODY, SIGNED_AT));
    }

    #[test]
    fn a_malformed_header_is_rejected() {
        for header in ["", "t=1772668800", "v1=abc", "t=,v1=abc", "t=1,v1=", "sin formato"] {
            assert_eq!(Signature::parse(header), None, "{header}");
        }

        assert!(!verifies("t=-1772668800,v1=ab", SECRET, BODY, SIGNED_AT));
        assert!(!verifies("t=1772668800,v1=no-es-hex", SECRET, BODY, SIGNED_AT));
    }

    #[test]
    fn the_order_and_unknown_schemes_do_not_matter() {
        assert_eq!(
            Signature::parse("v2=zzz, v1=abc, t=17"),
            Some(Signature {
                timestamp: "17",
                hex: "abc",
            }),
        );
    }
}
