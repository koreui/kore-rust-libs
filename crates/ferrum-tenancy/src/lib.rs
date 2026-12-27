//! Inquilinos por dominio y aislamiento de sus filas en una sola base.
//!
//! El inquilino vive en el contexto de cada petición, comando o trabajo: sale en los logs, lo
//! heredan los trabajos que se encolan y dos peticiones simultáneas nunca comparten el suyo.
//!
//! Un modelo se adopta con [`belongs_to_tenant!`] y se consulta con
//! [`scoped()`](BelongsToTenant::scoped). El README explica qué protege cada barrera.

mod commands;
mod config;
mod context;
mod for_tenants;
mod guard;
mod isolation;
mod middleware;
mod models;
mod provider;
mod routes;
mod sql;
#[cfg(feature = "testing")]
pub mod testing;

pub use config::{Tenancy, central_domains};
pub use context::{NoTenant, cache_key, central, identify, is_valid_id, path_of, storage_path, tenant, tenant_id};
pub use for_tenants::ForTenants;
pub use guard::UnscopedQuery;
pub use isolation::{BelongsToTenant, ForeignTenant, TenantId, creating, deleting, is_foreign, updating};
pub use middleware::{identify_tenant, tenants_only};
pub use models::{Domain, Tenant, TenantFactory};
pub use provider::TenancyProvider;
pub use routes::{central_routes, tenant_routes};

/// Lo que necesita `belongs_to_tenant!` al expandirse en otro crate.
#[doc(hidden)]
pub mod __private {
    pub use inventory;

    pub use crate::guard::TenantTable;
    pub use crate::isolation::{require_tenant, require_tenant_in};
}
