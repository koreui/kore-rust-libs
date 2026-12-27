use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("received_webhooks", |table| {
            table.id();
            table.string("source").length(100);
            table.string("external_id");
            table.string("event");
            table.json("payload");
            table.small_integer("attempts").default(0);
            table.string("status").length(20).default("pending");
            table.uuid("claim").nullable();
            table.timestamp("next_attempt_at").nullable();
            table.timestamp("processed_at").nullable();
            table.text("last_error").nullable();
            table.timestamps();

            table.unique(["source", "external_id"]);
            table.index(["status", "next_attempt_at"]);
        })
        .await
}
