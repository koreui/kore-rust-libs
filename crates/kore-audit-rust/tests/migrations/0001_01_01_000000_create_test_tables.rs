use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email");
            table.string("password");
            table.string("remember_token").nullable();
            table.jsonb("permissions").default("[]");
            table.string("status");
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("samples", |table| {
            table.id();
            table.string("label").nullable();
            table.jsonb("tags").default("{}");
            table.decimal("price", 12, 2);
            table.double("ratio");
            table.double("weight");
            table.time("opens_at");
            table.date("day");
            table.timestamp("seen_at").nullable();
            table.uuid("code");
            table.boolean("active");
            table.big_integer("stock");
            table.timestamps();
        })
        .await?;

    // El constructor de tablas no tiene `real`...
    tx.query("ALTER TABLE samples ALTER COLUMN ratio TYPE real").statement().await?;

    Ok(())
}
