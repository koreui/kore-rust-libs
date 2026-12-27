use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("activity_log", |table| {
            table.id();
            table.string("log_name").nullable().index();
            table.text("description");
            table.nullable_morphs("subject");
            table.string("event").nullable();
            table.nullable_morphs("causer");
            table.json("attribute_changes").nullable();
            table.json("properties").nullable();
            table.timestamps();
        })
        .await
}
