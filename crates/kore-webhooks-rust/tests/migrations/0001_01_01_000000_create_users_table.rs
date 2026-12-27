use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
        })
        .await?;

    tx.schema()
        .create("orders", |table| {
            table.id();
            table.string("external_id");
        })
        .await
}
