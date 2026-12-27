use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mx_states", |table| {
            table.id();
            // Clave SAT/INEGI con su cero delante: '01'..'32'.
            table.string("code").unique();
            table.string("name");
            table.string("abbreviation");
        })
        .await
}
