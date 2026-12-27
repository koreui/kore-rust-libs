//! Datos de México: los 32 estados, los códigos postales de SEPOMEX y el importe en letra.

mod amount;
mod commands;
mod config;
mod models;
mod postal_codes;
mod provider;
mod sepomex;

pub use amount::{AmountOutOfRange, Currency, MAX_AMOUNT, amount_in_words};
pub use config::Mx;
pub use models::{MxPostalCode, MxState, mx_states};
pub use postal_codes::{PostalCode, Settlement, State, forget_lookups, is_well_formed, lookup};
pub use provider::MxProvider;
