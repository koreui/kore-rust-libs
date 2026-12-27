use laravel::cache::{self, Repository};
use laravel::str;
use serde::{Deserialize, Serialize};

use crate::config::Mx;
use crate::models::MxPostalCode;

/// Lo que se sabe de un código postal, listo para responder en JSON.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PostalCode {
    pub postal_code: String,
    pub state: State,
    pub municipality: String,
    pub city: Option<String>,
    pub settlements: Vec<Settlement>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct State {
    pub code: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settlement {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// Cinco dígitos. No rellena con ceros: `1000` es un dato mal copiado, no un código al que le falte uno.
pub fn is_well_formed(code: &str) -> bool {
    code.len() == 5 && code.bytes().all(|byte| byte.is_ascii_digit())
}

/// Busca un código postal; `None` si no existe o no está bien formado.
///
/// También guarda en caché los que no existen, para que probar inventados no llegue a la base.
pub async fn lookup(code: &str) -> laravel::Result<Option<PostalCode>> {
    if !is_well_formed(code) {
        return Ok(None);
    }

    let (store, mx) = store()?;
    let edition: String = store
        .remember(EDITION, mx.cache_ttl, async || Ok(str::uuid().to_string()))
        .await?;

    store
        .remember(&format!("mx:postal-code:{edition}:{code}"), mx.cache_ttl, async || {
            find(code).await
        })
        .await
}

/// Olvida todas las consultas guardadas. La importación ya lo hace; llámala si cambias el catálogo
/// por otro camino.
pub async fn forget_lookups() -> laravel::Result<()> {
    let (store, _) = store()?;
    store.forget(EDITION).await?;

    Ok(())
}

/// La edición del catálogo va en cada clave: al cambiarla, las anteriores dejan de usarse sin tener
/// que borrarlas una a una.
const EDITION: &str = "mx:catalog-edition";

fn store() -> laravel::Result<(Repository, Mx)> {
    let config = laravel::config();
    let mx = config.section::<Mx>().clone();
    let store = cache::store(mx.cache_store.as_deref().unwrap_or(&config.cache.default))?;

    Ok((store, mx))
}

async fn find(code: &str) -> laravel::Result<Option<PostalCode>> {
    let rows = MxPostalCode::query()
        .with(MxPostalCode::state)
        .filter(MxPostalCode::postal_code.eq(code))
        .order_by(MxPostalCode::settlement.asc())
        .get()
        .await?;

    let Some(first) = rows.first() else {
        return Ok(None);
    };

    Ok(Some(PostalCode {
        postal_code: first.postal_code.clone(),
        state: State {
            code: first.state_code.clone(),
            name: first.state.name.clone(),
        },
        municipality: first.municipality.clone(),
        city: first.city.clone(),
        settlements: rows
            .iter()
            .map(|row| Settlement {
                name: row.settlement.clone(),
                kind: row.settlement_type.clone(),
            })
            .collect(),
    }))
}
