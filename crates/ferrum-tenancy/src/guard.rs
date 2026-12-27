//! El rechazo en ejecución de las consultas que se saltan el inquilino.
//!
//! `DatabaseManager::before_executing` recibe el SQL de cada consulta antes de enviarlo, venga de un
//! modelo, de `db::table` o de `db::query!`, y puede impedirlo.

use std::panic::Location;
use std::sync::{LazyLock, Mutex, PoisonError};

use laravel::context::{self, Context};
use laravel::db;
use laravel::errors::Status;
use laravel::model::Model;
use serde::{Deserialize, Serialize};

use crate::context::is_central;
use crate::sql::{self, Problem};

const KEY: &str = "ferrum_tenancy.writes";

/// La tabla de un modelo adoptado. La registra `belongs_to_tenant!`.
#[derive(Clone, Copy, Debug)]
pub struct TenantTable {
    pub(crate) name: &'static str,
    pub(crate) key: fn() -> &'static str,
}

impl TenantTable {
    pub const fn of<M: Model>() -> Self {
        Self {
            name: M::META.table,
            key: || M::META.key.name(),
        }
    }
}

inventory::collect!(TenantTable);

static TABLES: LazyLock<Vec<sql::Table>> = LazyLock::new(|| {
    inventory::iter::<TenantTable>
        .into_iter()
        .map(|table| sql::Table {
            name: table.name.to_owned(),
            key: (table.key)().to_owned(),
        })
        .collect()
});

/// Una consulta a un modelo de inquilino que podría leer o escribir filas de otro. No se ha enviado.
#[derive(Debug, thiserror::Error, Status)]
#[error("{at}: {problem}")]
#[status(500)]
pub struct UnscopedQuery {
    problem: Problem,
    at: &'static Location<'static>,
}

impl UnscopedQuery {
    /// La tabla del modelo de inquilino.
    pub fn table(&self) -> &str {
        self.problem.table()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Write {
    Update,
    Delete,
}

pub fn install() {
    db::manager().before_executing(|query| {
        if is_central() {
            return Ok(());
        }

        check(&query.sql).map_err(|problem| {
            UnscopedQuery {
                problem,
                at: query.location,
            }
            .into()
        })
    });
}

fn check(statement: &str) -> Result<(), Problem> {
    // Casi ninguna consulta nombra una tabla de inquilino: el resto no se analiza...
    let lowercase = statement.to_lowercase();
    if !TABLES
        .iter()
        .any(|table| lowercase.contains(&table.name.to_lowercase()))
    {
        return Ok(());
    }

    let report = sql::inspect(statement, &TABLES);

    if let Some(problem) = report.problems.into_iter().next() {
        return Err(problem);
    }

    for (table, write) in report.by_key {
        if !spend(&table, write) {
            return Err(Problem::ByKey { table, write });
        }
    }

    Ok(())
}

/// `order.delete()` y `Order::query().filter(Order::id.eq(id)).delete()` envían el mismo SQL. Sólo el
/// primero pasa antes por los hooks, que ya han comprobado de quién es la fila: dejan constancia
/// aquí y la consulta la gasta.
///
/// Va en el contexto para que dos peticiones no se presten permisos; el cerrojo cubre a las tareas
/// que lo comparten.
static WRITES: Mutex<()> = Mutex::new(());

pub fn permit(table: &str, write: Write) {
    if is_central() {
        return;
    }

    let _held = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut writes = permits();
    writes.push((table.to_owned(), write));
    context::add_hidden(KEY, writes);
}

fn spend(table: &str, write: Write) -> bool {
    if Context::current().is_none() {
        return false;
    }

    let _held = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut writes = permits();
    let Some(index) = writes.iter().position(|(name, kind)| name == table && *kind == write) else {
        return false;
    };
    writes.swap_remove(index);

    if writes.is_empty() {
        context::forget_hidden(KEY);
    } else {
        context::add_hidden(KEY, writes);
    }

    true
}

fn permits() -> Vec<(String, Write)> {
    context::get_hidden(KEY).unwrap_or_default()
}
