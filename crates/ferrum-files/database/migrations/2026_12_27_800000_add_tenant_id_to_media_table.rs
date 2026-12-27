use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("media", |table| {
            table.string("tenant_id").nullable();
        })
        .await
}
