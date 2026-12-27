use laravel::db::seeder;
use laravel::model::{BelongsTo, model, row};

/// Clave SAT/INEGI, nombre oficial y abreviatura.
const STATES: [(&str, &str, &str); 32] = [
    ("01", "Aguascalientes", "AGS"),
    ("02", "Baja California", "BC"),
    ("03", "Baja California Sur", "BCS"),
    ("04", "Campeche", "CAMP"),
    ("05", "Coahuila de Zaragoza", "COAH"),
    ("06", "Colima", "COL"),
    ("07", "Chiapas", "CHIS"),
    ("08", "Chihuahua", "CHIH"),
    ("09", "Ciudad de México", "CDMX"),
    ("10", "Durango", "DGO"),
    ("11", "Guanajuato", "GTO"),
    ("12", "Guerrero", "GRO"),
    ("13", "Hidalgo", "HGO"),
    ("14", "Jalisco", "JAL"),
    ("15", "México", "MEX"),
    ("16", "Michoacán de Ocampo", "MICH"),
    ("17", "Morelos", "MOR"),
    ("18", "Nayarit", "NAY"),
    ("19", "Nuevo León", "NL"),
    ("20", "Oaxaca", "OAX"),
    ("21", "Puebla", "PUE"),
    ("22", "Querétaro", "QRO"),
    ("23", "Quintana Roo", "QROO"),
    ("24", "San Luis Potosí", "SLP"),
    ("25", "Sinaloa", "SIN"),
    ("26", "Sonora", "SON"),
    ("27", "Tabasco", "TAB"),
    ("28", "Tamaulipas", "TAMPS"),
    ("29", "Tlaxcala", "TLAX"),
    ("30", "Veracruz de Ignacio de la Llave", "VER"),
    ("31", "Yucatán", "YUC"),
    ("32", "Zacatecas", "ZAC"),
];

/// Una entidad federativa.
#[model(table = "mx_states")]
pub struct MxState {
    pub id: u64,
    /// Clave SAT/INEGI con su cero delante: `01` a `32`.
    pub code: String,
    pub name: String,
    pub abbreviation: String,
}

impl MxState {
    /// Deja las 32 entidades al día. Se puede repetir.
    pub async fn seed() -> laravel::Result<()> {
        let states = STATES.map(|(code, name, abbreviation)| {
            row!(Self {
                code,
                name,
                abbreviation
            })
        });

        Self::upsert(states, [Self::code], (Self::name, Self::abbreviation)).await?;

        Ok(())
    }
}

/// `db:seed mx_states`. La aplicación lo descubre con `seeders.discover("ferrum_mx")`; la importación
/// también siembra los estados.
#[seeder]
pub async fn mx_states() -> laravel::Result<()> {
    MxState::seed().await
}

/// Un asentamiento del catálogo de SEPOMEX.
#[model(table = "mx_postal_codes")]
pub struct MxPostalCode {
    pub id: u64,
    pub postal_code: String,
    pub settlement: String,
    pub settlement_type: String,
    pub municipality: String,
    pub city: Option<String>,
    pub state_code: String,
    #[belongs_to(foreign_key = "state_code", owner_key = "code")]
    pub state: BelongsTo<MxState>,
}
