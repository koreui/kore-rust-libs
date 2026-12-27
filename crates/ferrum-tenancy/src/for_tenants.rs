use laravel::console::{Console, clap};
use laravel::{Application, lang};

use crate::config::Tenancy;
use crate::context::identify;
use crate::models::Tenant;

/// La opción `--tenants` de un comando que trabaja inquilino por inquilino:
///
/// ```ignore
/// #[derive(clap::Parser)]
/// #[command(name = "orders:remind")]
/// pub struct Remind {
///     #[command(flatten)]
///     tenants: ForTenants,
/// }
/// ```
#[derive(clap::Args)]
pub struct ForTenants {
    /// Sólo estos inquilinos, separados por comas (por defecto, todos).
    #[arg(long, value_delimiter = ',')]
    tenants: Vec<String>,
}

impl ForTenants {
    /// Ejecuta `work` una vez por inquilino, cada una en su propio contexto. Que uno falle no
    /// detiene a los demás; el código de salida lo cuenta.
    pub async fn run(
        &self,
        app: &Application,
        console: &mut Console,
        work: impl AsyncFn(Tenant) -> laravel::Result<()>,
    ) -> laravel::Result<u8> {
        if !app.config().section::<Tenancy>().enabled {
            console.error(lang::get!("Los inquilinos están apagados (TENANCY_ENABLED)."));

            return Ok(1);
        }

        let query = Tenant::query().order_by(Tenant::id);
        let tenants = if self.tenants.is_empty() {
            query.get().await?
        } else {
            query.filter(Tenant::id.is_in(&self.tenants)).get().await?
        };

        if let Some(unknown) = self
            .tenants
            .iter()
            .find(|id| tenants.iter().all(|tenant| tenant.id != **id))
        {
            console.error(lang::get!("No hay ningún inquilino :id.", id = unknown));

            return Ok(1);
        }

        let mut code = 0;

        for tenant in tenants {
            let id = tenant.id.clone();
            let done = app
                .scope(async || {
                    identify(&tenant.id)?;

                    work(tenant).await
                })
                .await;

            match done {
                Ok(()) => console.line(lang::get!(":id: hecho", id = id)),
                Err(error) => {
                    code = 1;
                    console.error(format!("{id}: {error:#}"));
                }
            }
        }

        Ok(code)
    }
}
