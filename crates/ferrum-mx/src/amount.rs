//! El importe en letra de un documento mexicano: «UN MIL DOSCIENTOS PESOS 56/100 M.N.».
//!
//! Los millares llevan siempre su «UN»: un hueco delante de «MIL» permitiría alterar el importe.

use laravel::errors::Status;
use laravel::numeric::Decimal;

/// El mayor importe entero que se puede escribir. Admite además sus centavos.
pub const MAX_AMOUNT: u64 = 999_999_999_999;

const UP_TO_TWENTY_NINE: [&str; 30] = [
    "CERO",
    "UN",
    "DOS",
    "TRES",
    "CUATRO",
    "CINCO",
    "SEIS",
    "SIETE",
    "OCHO",
    "NUEVE",
    "DIEZ",
    "ONCE",
    "DOCE",
    "TRECE",
    "CATORCE",
    "QUINCE",
    "DIECISÉIS",
    "DIECISIETE",
    "DIECIOCHO",
    "DIECINUEVE",
    "VEINTE",
    "VEINTIÚN",
    "VEINTIDÓS",
    "VEINTITRÉS",
    "VEINTICUATRO",
    "VEINTICINCO",
    "VEINTISÉIS",
    "VEINTISIETE",
    "VEINTIOCHO",
    "VEINTINUEVE",
];

const TENS: [&str; 10] = [
    "",
    "DIEZ",
    "VEINTE",
    "TREINTA",
    "CUARENTA",
    "CINCUENTA",
    "SESENTA",
    "SETENTA",
    "OCHENTA",
    "NOVENTA",
];

const HUNDREDS: [&str; 10] = [
    "",
    "CIENTO",
    "DOSCIENTOS",
    "TRESCIENTOS",
    "CUATROCIENTOS",
    "QUINIENTOS",
    "SEISCIENTOS",
    "SETECIENTOS",
    "OCHOCIENTOS",
    "NOVECIENTOS",
];

/// Cómo se nombra la moneda. Las unidades son masculinas: «UN», «VEINTIÚN».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Currency<'a> {
    pub singular: &'a str,
    pub plural: &'a str,
    /// Lo que sigue a los centavos. Puede ir vacío.
    pub suffix: &'a str,
}

impl Currency<'static> {
    pub const MXN: Self = Self {
        singular: "PESO",
        plural: "PESOS",
        suffix: "M.N.",
    };
    pub const USD: Self = Self {
        singular: "DÓLAR",
        plural: "DÓLARES",
        suffix: "USD",
    };
}

/// El importe es negativo o pasa de [`MAX_AMOUNT`].
#[derive(Debug, PartialEq, Eq, thiserror::Error, Status)]
#[error("El importe en letra va de 0 a {MAX_AMOUNT} y recibió {0}")]
#[status(422)]
pub struct AmountOutOfRange(pub Decimal);

/// El importe en letra, con los centavos redondeados a dos cifras: medio centavo sube.
///
/// ```
/// use ferrum_mx::{Currency, amount_in_words};
///
/// let words = amount_in_words(&"1200.5".parse()?, &Currency::MXN)?;
/// assert_eq!(words, "UN MIL DOSCIENTOS PESOS 50/100 M.N.");
/// # Ok::<_, Box<dyn std::error::Error>>(())
/// ```
pub fn amount_in_words(amount: &Decimal, currency: &Currency<'_>) -> Result<String, AmountOutOfRange> {
    // Antes de redondear: -0.001 daría «CERO»...
    let cents = Some(amount)
        .filter(|amount| **amount >= Decimal::from(0))
        .and_then(|amount| (amount.round(2) * Decimal::from(100)).to_i64())
        .and_then(|cents| u64::try_from(cents).ok())
        .filter(|cents| cents / 100 <= MAX_AMOUNT)
        .ok_or_else(|| AmountOutOfRange(amount.clone()))?;

    let units = cents / 100;
    let name = match units {
        1 => currency.singular.to_owned(),
        // «UN MILLÓN DE PESOS», pero «UN MILLÓN UN PESOS»...
        units if units > 0 && units % 1_000_000 == 0 => format!("DE {}", currency.plural),
        _ => currency.plural.to_owned(),
    };
    let words = format!("{} {name} {:02}/100 {}", spell(units), cents % 100, currency.suffix);

    Ok(words.trim_end().to_owned())
}

fn spell(number: u64) -> String {
    match number {
        0..30 => word(&UP_TO_TWENTY_NINE, number),
        30..100 => match number % 10 {
            0 => word(&TENS, number / 10),
            unit => format!("{} Y {}", word(&TENS, number / 10), spell(unit)),
        },
        100 => "CIEN".to_owned(),
        101..1_000 => followed_by(word(&HUNDREDS, number / 100), number % 100),
        1_000..1_000_000 => followed_by(format!("{} MIL", spell(number / 1_000)), number % 1_000),
        1_000_000..2_000_000 => followed_by("UN MILLÓN".to_owned(), number % 1_000_000),
        _ => followed_by(format!("{} MILLONES", spell(number / 1_000_000)), number % 1_000_000),
    }
}

fn word(words: &[&str], index: u64) -> String {
    words[index as usize].to_owned()
}

fn followed_by(words: String, rest: u64) -> String {
    match rest {
        0 => words,
        rest => format!("{words} {}", spell(rest)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pesos(amount: &str) -> String {
        amount_in_words(&amount.parse().expect("a decimal"), &Currency::MXN).expect("in range")
    }

    #[test]
    fn spells_every_scale() {
        for (amount, words) in [
            ("0", "CERO PESOS 00/100"),
            ("0.5", "CERO PESOS 50/100"),
            ("0.99", "CERO PESOS 99/100"),
            ("1", "UN PESO 00/100"),
            ("1.5", "UN PESO 50/100"),
            ("2", "DOS PESOS 00/100"),
            ("15", "QUINCE PESOS 00/100"),
            ("16", "DIECISÉIS PESOS 00/100"),
            ("20", "VEINTE PESOS 00/100"),
            ("21", "VEINTIÚN PESOS 00/100"),
            ("22", "VEINTIDÓS PESOS 00/100"),
            ("29", "VEINTINUEVE PESOS 00/100"),
            ("30", "TREINTA PESOS 00/100"),
            ("31", "TREINTA Y UN PESOS 00/100"),
            ("99", "NOVENTA Y NUEVE PESOS 00/100"),
            ("100", "CIEN PESOS 00/100"),
            ("101", "CIENTO UN PESOS 00/100"),
            ("115", "CIENTO QUINCE PESOS 00/100"),
            ("200", "DOSCIENTOS PESOS 00/100"),
            ("500", "QUINIENTOS PESOS 00/100"),
            ("999", "NOVECIENTOS NOVENTA Y NUEVE PESOS 00/100"),
            ("1000", "UN MIL PESOS 00/100"),
            ("1001", "UN MIL UN PESOS 00/100"),
            ("1234.56", "UN MIL DOSCIENTOS TREINTA Y CUATRO PESOS 56/100"),
            ("15000", "QUINCE MIL PESOS 00/100"),
            ("21000", "VEINTIÚN MIL PESOS 00/100"),
            ("100000", "CIEN MIL PESOS 00/100"),
            (
                "999999",
                "NOVECIENTOS NOVENTA Y NUEVE MIL NOVECIENTOS NOVENTA Y NUEVE PESOS 00/100",
            ),
            ("1000000", "UN MILLÓN DE PESOS 00/100"),
            ("1000001", "UN MILLÓN UN PESOS 00/100"),
            ("2000000", "DOS MILLONES DE PESOS 00/100"),
            ("21000000", "VEINTIÚN MILLONES DE PESOS 00/100"),
            ("1000000000", "UN MIL MILLONES DE PESOS 00/100"),
            ("1000000.5", "UN MILLÓN DE PESOS 50/100"),
            ("1001000", "UN MILLÓN UN MIL PESOS 00/100"),
            ("1000000001", "UN MIL MILLONES UN PESOS 00/100"),
            ("101000000", "CIENTO UN MILLONES DE PESOS 00/100"),
            (
                "999999999.99",
                "NOVECIENTOS NOVENTA Y NUEVE MILLONES NOVECIENTOS NOVENTA Y NUEVE MIL \
                 NOVECIENTOS NOVENTA Y NUEVE PESOS 99/100",
            ),
        ] {
            assert_eq!(pesos(amount), format!("{words} M.N."), "{amount}");
        }
    }

    #[test]
    fn rounds_half_a_cent_up() {
        assert!(pesos("1234.567").ends_with("57/100 M.N."));
        assert!(pesos("1.005").ends_with("01/100 M.N."));
        assert_eq!(pesos("0.999"), "UN PESO 00/100 M.N.");
        assert_eq!(pesos("0.004"), "CERO PESOS 00/100 M.N.");
        assert_eq!(pesos("999999.995"), "UN MILLÓN DE PESOS 00/100 M.N.");
    }

    #[test]
    fn the_caller_chooses_the_currency() -> Result<(), AmountOutOfRange> {
        let euros = Currency {
            singular: "EURO",
            plural: "EUROS",
            suffix: "",
        };

        assert_eq!(
            amount_in_words(&Decimal::from(1), &Currency::USD)?,
            "UN DÓLAR 00/100 USD"
        );
        assert_eq!(
            amount_in_words(&Decimal::from(100), &Currency::USD)?,
            "CIEN DÓLARES 00/100 USD"
        );
        assert_eq!(amount_in_words(&Decimal::from(100), &euros)?, "CIEN EUROS 00/100");

        Ok(())
    }

    #[test]
    fn rejects_what_it_cannot_name() {
        for amount in [
            "-1",
            "-0.001",
            "999999999999.995",
            "1000000000000",
            "99999999999999999999999",
            "1e1000",
        ] {
            let amount: Decimal = amount.parse().expect("a decimal");

            assert_eq!(amount_in_words(&amount, &Currency::MXN), Err(AmountOutOfRange(amount)));
        }

        assert!(pesos("999999999999.99").ends_with("99/100 M.N."));
    }
}
