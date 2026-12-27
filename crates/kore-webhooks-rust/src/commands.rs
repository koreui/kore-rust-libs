use laravel::console::{Console, clap};

use crate::config::Webhooks;
use crate::models::{ReceivedWebhook, WebhookDelivery};
use crate::sweep::{Queue, Tally, due, run};
use crate::{delivery, received};

/// Entrega los webhooks pendientes cuyo reintento ya venció.
#[derive(clap::Parser)]
#[command(name = "webhooks:dispatch")]
pub struct DispatchWebhooks {
    /// Cuántas entregas como máximo (por defecto, WEBHOOKS_DISPATCH_BATCH).
    #[arg(long)]
    limit: Option<u64>,
    /// Enseña lo que haría y no manda nada.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl DispatchWebhooks {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let limit = batch(self.limit);
        let due = due(Queue::Deliveries, limit).await?;

        if self.dry_run {
            console.warn(format!(
                "Simulacro (--dry-run): se intentarían {} entrega(s) vencida(s) (tope {limit}).",
                due.len(),
            ));

            return Ok(());
        }

        let tally = run(due, delivery::deliver).await?;
        console.success(format!("{} entrega(s) intentada(s).", tally.attempted));

        ensure_clean(tally)
    }
}

/// Procesa los webhooks recibidos que siguen pendientes.
#[derive(clap::Parser)]
#[command(name = "webhooks:process")]
pub struct ProcessWebhooks {
    /// Cuántos como máximo (por defecto, WEBHOOKS_DISPATCH_BATCH).
    #[arg(long)]
    limit: Option<u64>,
    /// Enseña lo que haría y no procesa nada.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl ProcessWebhooks {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let limit = batch(self.limit);
        let due = due(Queue::Received, limit).await?;

        if self.dry_run {
            console.warn(format!(
                "Simulacro (--dry-run): se procesarían {} webhook(s) recibido(s) (tope {limit}).",
                due.len(),
            ));

            return Ok(());
        }

        let tally = run(due, received::process).await?;
        console.success(format!("{} webhook(s) recibido(s) intentado(s).", tally.attempted));

        ensure_clean(tally)
    }
}

/// Borra las filas ya cerradas, enviadas y recibidas, más antiguas que --days.
#[derive(clap::Parser)]
#[command(name = "webhooks:prune")]
pub struct PruneWebhooks {
    /// Días de retención (por defecto, WEBHOOKS_PRUNE_DAYS).
    #[arg(long)]
    days: Option<u32>,
    /// Enseña lo que haría y no borra nada.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl PruneWebhooks {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let retention = laravel::config().section::<Webhooks>().prune_after_days;
        let days = self.days.unwrap_or(retention).max(1);
        let sent = WebhookDelivery::query().filter(delivery::prunable(days));
        let received = ReceivedWebhook::query().filter(received::prunable(days));

        if self.dry_run {
            console.warn(format!(
                "Simulacro (--dry-run): se borrarían {} entrega(s) cerrada(s) y {} webhook(s) recibido(s) con más de {days} día(s).",
                sent.count().await?,
                received.count().await?,
            ));

            return Ok(());
        }

        console.success(format!(
            "{} entrega(s) y {} webhook(s) recibido(s) borrados con más de {days} día(s).",
            sent.delete().await?,
            received.delete().await?,
        ));

        Ok(())
    }
}

fn batch(limit: Option<u64>) -> u64 {
    limit
        .unwrap_or(laravel::config().section::<Webhooks>().dispatch_batch)
        .max(1)
}

fn ensure_clean(tally: Tally) -> laravel::Result<()> {
    if tally.errors == 0 {
        return Ok(());
    }

    Err(laravel::Error::msg(format!(
        "{} webhook(s) no se pudieron atender; el registro tiene el detalle.",
        tally.errors
    )))
}
