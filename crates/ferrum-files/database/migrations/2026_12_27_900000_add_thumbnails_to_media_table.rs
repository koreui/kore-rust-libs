use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("media", |table| {
            // NULL es «pendientes de generar»; los archivos que ya existían no lo están...
            table.jsonb("thumbnails").nullable().default("[]");
        })
        .await
}
