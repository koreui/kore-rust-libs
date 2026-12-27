use laravel::db::Json;
use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::str;
use laravel::time::Timestamp;
use serde_json::Value;

/// Un inquilino. Se le reconoce por el dominio de la petición.
#[model]
pub struct Tenant {
    pub id: String,
    pub name: String,
    pub plan: Option<String>,
    /// Atributos libres de cada inquilino.
    pub data: Option<Json<Value>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[has_many]
    pub domains: HasMany<Domain>,
}

#[model]
pub struct Domain {
    pub id: u64,
    /// En minúsculas y sin puerto.
    pub domain: String,
    pub tenant_id: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub tenant: BelongsTo<Tenant>,
}

#[factory(Tenant)]
pub struct TenantFactory;

impl TenantFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Tenant> {
        create!(Tenant {
            id: str::uuid().to_string(),
            name: fake.sentence(),
        })
    }
}
