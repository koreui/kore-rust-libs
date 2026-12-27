use std::collections::{BTreeMap, HashMap};
use std::string::FromUtf8Error;

use laravel::lang;

/// El catálogo de SEPOMEX, ya sin repetidos.
#[derive(Default)]
pub struct Catalog {
    pub settlements: BTreeMap<Key, Location>,
    pub repeated: usize,
    pub skipped: usize,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub postal_code: String,
    pub settlement: String,
    pub settlement_type: String,
}

pub struct Location {
    pub municipality: String,
    pub city: Option<String>,
    pub state_code: String,
}

/// Por qué un archivo no se puede importar.
#[derive(Debug, PartialEq, Eq)]
pub enum InvalidCatalog {
    Encoding,
    MissingHeader,
    MissingColumns(String),
    Truncated,
    Empty,
}

impl InvalidCatalog {
    pub fn message(&self) -> String {
        match self {
            Self::Encoding => lang::get!(
                "El archivo no está en ISO-8859-1 ni en UTF-8, o mezcla los dos: conviértelo a UTF-8 y repite."
            ),
            Self::MissingHeader => lang::get!("No se encontró la cabecera de SEPOMEX: falta d_codigo."),
            Self::MissingColumns(columns) => {
                lang::get!("Al CSV le faltan columnas de SEPOMEX: :columns.", columns = columns)
            }
            Self::Truncated => lang::get!("La última línea está cortada: el archivo no llegó entero."),
            Self::Empty => lang::get!("El archivo no trae ningún asentamiento válido."),
        }
    }
}

const REQUIRED_COLUMNS: [&str; 5] = ["d_codigo", "d_asenta", "d_tipo_asenta", "d_mnpio", "c_estado"];

/// Admite el archivo oficial (`|`, ISO-8859-1) y las copias convertidas a coma y UTF-8.
pub fn parse(contents: Vec<u8>) -> Result<Catalog, InvalidCatalog> {
    let text = decode(contents)?;
    // El oficial trae una línea de aviso antes de la cabecera.
    let mut lines = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .skip_while(|line| !line.to_lowercase().contains("d_codigo"));
    let header = lines.next().ok_or(InvalidCatalog::MissingHeader)?;
    let delimiter = if header.matches('|').count() > header.matches(',').count() {
        b'|'
    } else {
        b','
    };
    let header = split(header, delimiter);
    let columns: HashMap<String, usize> = header
        .iter()
        .enumerate()
        .map(|(index, name)| (name.trim().to_lowercase(), index))
        .collect();
    let missing: Vec<_> = REQUIRED_COLUMNS
        .into_iter()
        .filter(|&column| !columns.contains_key(column))
        .collect();

    if !missing.is_empty() {
        return Err(InvalidCatalog::MissingColumns(missing.join(", ")));
    }

    let mut catalog = Catalog::default();
    let mut is_whole = true;

    for line in lines {
        let record = split(line, delimiter);
        // Con menos campos que la cabecera no se sabe dónde se cortó: un estado `15` pasaría por `01`...
        is_whole = record.len() >= header.len();

        match settlement(&record, &columns).filter(|_| is_whole) {
            Some((key, location)) => {
                if catalog.settlements.insert(key, location).is_some() {
                    catalog.repeated += 1;
                }
            }
            None => catalog.skipped += 1,
        }
    }

    if !is_whole {
        return Err(InvalidCatalog::Truncated);
    }
    if catalog.settlements.is_empty() {
        return Err(InvalidCatalog::Empty);
    }

    Ok(catalog)
}

/// El oficial viene en ISO-8859-1, donde cada byte es el carácter Unicode con ese número: cualquier
/// archivo «se puede leer» así, y hay que reconocer los que en realidad vienen en otra cosa.
fn decode(contents: Vec<u8>) -> Result<String, InvalidCatalog> {
    let text = match String::from_utf8(contents) {
        Ok(text) => text.trim_start_matches('\u{feff}').to_owned(),
        // UTF-8 correcto hasta un carácter partido al final...
        Err(error) if error.utf8_error().error_len().is_none() && has_multibyte(&error) => {
            return Err(InvalidCatalog::Truncated);
        }
        Err(error) => error.into_bytes().into_iter().map(char::from).collect(),
    };

    if is_garbled(&text) {
        return Err(InvalidCatalog::Encoding);
    }

    Ok(text)
}

fn has_multibyte(error: &FromUtf8Error) -> bool {
    !error.as_bytes()[..error.utf8_error().valid_up_to()].is_ascii()
}

/// Restos de leer un texto con la codificación equivocada: caracteres de control (Windows-1252,
/// CP850, UTF-16), el de sustitución, o «Ã¡» donde había una «á».
fn is_garbled(text: &str) -> bool {
    let mut previous = ' ';

    text.chars().any(|char| {
        let is_control = char.is_control() && !['\n', '\r', '\t'].contains(&char);
        let is_utf8_as_latin1 = ['Ã', 'Â'].contains(&previous) && ('\u{80}'..='\u{bf}').contains(&char);
        previous = char;

        is_control || is_utf8_as_latin1 || char == char::REPLACEMENT_CHARACTER
    })
}

/// Línea a línea, para que unas comillas sin cerrar no se traguen el resto del archivo.
fn split(line: &str, delimiter: u8) -> csv::StringRecord {
    csv::ReaderBuilder::new()
        .has_headers(false)
        .delimiter(delimiter)
        .buffer_capacity(512)
        .from_reader(line.as_bytes())
        .into_records()
        .next()
        .and_then(Result::ok)
        .unwrap_or_default()
}

fn settlement(record: &csv::StringRecord, columns: &HashMap<String, usize>) -> Option<(Key, Location)> {
    let get = |column: &str| {
        columns
            .get(column)
            .and_then(|&index| record.get(index))
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };

    // Una hoja de cálculo convierte 01000 en 1000: aquí sí se reponen los ceros.
    let postal_code = format!("{:0>5}", get("d_codigo")?);
    let state_code = format!("{:0>2}", get("c_estado")?);
    let is_code = |code: &str, length| code.len() == length && code.bytes().all(|byte| byte.is_ascii_digit());

    if !is_code(&postal_code, 5) || !is_code(&state_code, 2) || !("01"..="32").contains(&state_code.as_str()) {
        return None;
    }

    Some((
        Key {
            postal_code,
            settlement: get("d_asenta")?.to_owned(),
            settlement_type: get("d_tipo_asenta").unwrap_or("Colonia").to_owned(),
        },
        Location {
            municipality: get("d_mnpio")?.to_owned(),
            city: get("d_ciudad").map(str::to_owned),
            state_code,
        },
    ))
}
