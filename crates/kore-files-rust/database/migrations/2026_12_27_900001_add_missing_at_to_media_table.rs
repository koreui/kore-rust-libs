use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("media", |table| {
            table.timestamp("missing_at").nullable();
        })
        .await
}
