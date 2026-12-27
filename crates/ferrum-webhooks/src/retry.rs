use laravel::time::{ExactDuration, Timestamp, ToSpan};

use crate::config::{BACKOFF, ERROR_MAX_LENGTH, Webhooks};

/// Qué pasó al pedir que se repita una fila a mano.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryOutcome {
    /// Vuelve a la cola con todos sus intentos.
    Queued,
    /// Ya se entregó o se procesó.
    AlreadyDone,
    /// Otro proceso la está intentando ahora mismo.
    InProgress,
}

/// Lo que tarda en vencer una reserva. Deja un minuto de margen sobre el plazo más largo.
pub fn lease(timeout: ExactDuration) -> Timestamp {
    (laravel::now() + (seconds(timeout) + 60).max(300).seconds()).timestamp()
}

/// Cuándo toca el siguiente intento. `Retry-After` alarga la espera, nunca la acorta.
pub fn next_attempt(config: &Webhooks, attempts: u16, retry_after: Option<&str>) -> Timestamp {
    let step = backoff(attempts);
    let asked = retry_after
        .and_then(|value| parse_retry_after(value, laravel::now().timestamp().as_second()))
        .unwrap_or(0)
        .min(seconds(config.retry_after_max));
    let jitter = step * i64::from(config.retry_jitter.min(100)) / 100;

    (laravel::now() + (step.max(asked) + rand::random_range(0..=jitter)).seconds()).timestamp()
}

pub fn attempts_ran_out(config: &Webhooks, attempts: u16) -> bool {
    u32::from(attempts) >= config.max_attempts.max(1)
}

pub fn shorten(error: &str) -> String {
    // PostgreSQL no admite el carácter nulo en una columna de texto...
    error.replace('\0', "").chars().take(ERROR_MAX_LENGTH).collect()
}

pub fn seconds(duration: ExactDuration) -> i64 {
    std::time::Duration::from(duration)
        .as_secs()
        .try_into()
        .unwrap_or(i64::MAX)
}

fn backoff(attempts: u16) -> i64 {
    let position = usize::from(attempts).clamp(1, BACKOFF.len());

    BACKOFF[position - 1]
}

/// Segundos que pide la cabecera, que puede traer un número o una fecha.
fn parse_retry_after(value: &str, now: i64) -> Option<i64> {
    let value = value.trim();

    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(value.parse().unwrap_or(i64::MAX));
    }

    let date = httpdate::parse_http_date(value).ok()?;
    let date = date.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();

    Some(i64::try_from(date).ok()?.saturating_sub(now).max(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_repeats_its_last_step() {
        assert_eq!(backoff(1), 60);
        assert_eq!(backoff(2), 300);
        assert_eq!(backoff(5), 43_200);
        assert_eq!(backoff(40), 43_200);
    }

    #[test]
    fn retry_after_admits_seconds_and_dates() {
        let now = 784_111_770;

        assert_eq!(parse_retry_after(" 7 ", now), Some(7));
        assert_eq!(parse_retry_after("Sun, 06 Nov 1994 08:49:37 GMT", now), Some(7));
        assert_eq!(parse_retry_after("Sun, 06 Nov 1994 08:49:29 GMT", now), Some(0));
        assert_eq!(parse_retry_after("99999999999999999999999", now), Some(i64::MAX));

        for value in ["", "-1", "1.5", "mañana"] {
            assert_eq!(parse_retry_after(value, now), None, "{value}");
        }
    }
}
