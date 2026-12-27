use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenants", |table| {
            table.string("id").primary();
            table.string("name");
            table.string("plan").nullable();
            table.json("data").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("domains", |table| {
            table.id();
            table.string("domain").unique();
            table.string("tenant_id");
            table.timestamps();

            table
                .foreign("tenant_id")
                .references("tenants", "id")
                .cascade_on_update()
                .cascade_on_delete();
            table.index("tenant_id");
        })
        .await
}
