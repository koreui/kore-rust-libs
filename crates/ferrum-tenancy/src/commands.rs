use laravel::console::{Console, clap, command};
use laravel::model::create;
use laravel::{db, lang, str};
use tokio::fs;

use crate::config::{central_domains, normalize};
use crate::context::is_valid_id;
use crate::models::{Domain, Tenant};

const VARIABLE: &str = "TENANCY_ENABLED=";

/// Enciende los inquilinos: escribe TENANCY_ENABLED=true en .env.
#[command("tenancy:enable")]
pub async fn enable(console: &mut Console) -> laravel::Result<u8> {
    let path = laravel::config().app.base_path.join(".env");

    if !fs::try_exists(&path).await? {
        console.warn(lang::get!("No se encontró .env: añade TENANCY_ENABLED=true a mano."));

        return Ok(1);
    }

    let content = fs::read_to_string(&path).await?;
    fs::write(&path, enabled(&content)).await?;

    console.success(lang::get!("TENANCY_ENABLED=true escrito en .env."));
    console.line(lang::get!("Próximos pasos:"));
    console.line(lang::get!(
        "1. Pon los dominios de la aplicación central en TENANCY_CENTRAL_DOMAINS."
    ));
    console.line(lang::get!(
        "2. Ejecuta `migrate` si aún no existen las tablas, y reinicia el servidor y la cola."
    ));
    console.line(lang::get!(
        "3. Crea el primer inquilino: tenants:create \"Acme\" acme.example.com"
    ));

    Ok(0)
}

fn enabled(content: &str) -> String {
    let mut found = false;
    let mut lines: Vec<String> = content
        .lines()
        .map(|line| {
            if line.trim_start().starts_with(VARIABLE) {
                found = true;
                format!("{VARIABLE}true")
            } else {
                line.to_owned()
            }
        })
        .collect();

    if !found {
        lines.push(format!("{VARIABLE}true"));
    }

    lines.join("\n") + "\n"
}

/// Da de alta un inquilino con su dominio.
#[derive(clap::Parser)]
#[command(name = "tenants:create")]
pub struct CreateTenant {
    /// El nombre del inquilino.
    name: String,
    /// El dominio por el que se le reconoce, sin esquema ni puerto.
    domain: String,
    /// Su identificador (por defecto, un UUID).
    #[arg(long)]
    id: Option<String>,
    /// El nombre de su plan.
    #[arg(long)]
    plan: Option<String>,
}

#[laravel::console::command]
impl CreateTenant {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let Some(domain) = normalize(&self.domain) else {
            console.error(lang::get!("«:domain» no es un dominio válido.", domain = self.domain));

            return Ok(1);
        };

        if central_domains(&laravel::config()).contains(&domain) {
            console.error(lang::get!(
                ":domain es un dominio de la aplicación central.",
                domain = domain
            ));

            return Ok(1);
        }

        if Domain::first_where(Domain::domain.eq(&domain)).await?.is_some() {
            console.error(lang::get!(":domain ya es de otro inquilino.", domain = domain));

            return Ok(1);
        }

        let id = self.id.unwrap_or_else(|| str::uuid().to_string());

        if !is_valid_id(&id) {
            console.error(lang::get!(
                "«:id» no es un identificador válido: usa a-z, 0-9, - y _.",
                id = id
            ));

            return Ok(1);
        }

        if Tenant::find(id.clone()).await?.is_some() {
            console.error(lang::get!("Ya hay un inquilino con el identificador :id.", id = id));

            return Ok(1);
        }

        db::transaction(async |_| {
            create!(Tenant {
                id: id.clone(),
                name: self.name.clone(),
                plan: self.plan.clone(),
            })
            .await?;
            create!(Domain {
                domain: domain.clone(),
                tenant_id: id.clone(),
            })
            .await?;

            Ok(())
        })
        .await?;

        console.success(lang::get!("Inquilino :id creado en :domain.", id = id, domain = domain));

        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variable_is_replaced_or_added() {
        assert_eq!(
            enabled("A=1\nTENANCY_ENABLED=false\nB=2\n"),
            "A=1\nTENANCY_ENABLED=true\nB=2\n"
        );
        assert_eq!(enabled("A=1"), "A=1\nTENANCY_ENABLED=true\n");
        assert_eq!(
            enabled("# TENANCY_ENABLED=false\n"),
            "# TENANCY_ENABLED=false\nTENANCY_ENABLED=true\n"
        );
    }
}
