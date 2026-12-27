use laravel::db::Transaction;

/// Una fila por asentamiento: un código postal tiene varias colonias.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mx_postal_codes", |table| {
            table.id();
            table.string("postal_code");
            // «Ánimas» va junto a la A, también donde el sistema no trae locales (postgres:alpine).
            table.string("settlement").collation("es-x-icu");
            table.string("settlement_type");
            table.string("municipality");
            table.string("city").nullable();
            table.string("state_code");
            table
                .foreign("state_code")
                .references("mx_states", "code")
                .cascade_on_update()
                .restrict_on_delete();
            // Encabezado por postal_code: sirve también a la única consulta del módulo.
            table.unique(["postal_code", "settlement", "settlement_type"]);
        })
        .await
}
