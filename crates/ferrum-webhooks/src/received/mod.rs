//! Registro de los webhooks recibidos: se guardan antes de procesarlos y cada uno se procesa una
//! vez, aunque el emisor lo repita.

mod process;
mod receive;
mod sources;

pub use process::reprocess;
pub(crate) use process::{ReceivedWebhookQueued, process, prunable};
pub use receive::receive;
pub use sources::WebhookProcessor;
pub(crate) use sources::{Source, Sources};
