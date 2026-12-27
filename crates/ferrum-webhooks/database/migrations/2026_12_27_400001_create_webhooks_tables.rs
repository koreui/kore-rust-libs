use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("webhook_endpoints", |table| {
            table.id();
            table.uuid("uuid").unique();
            table.string("name");
            table.string("url").length(2048);
            table.text("secret");
            table.json("subscribed_events");
            table.boolean("active").default(true).index();
            table
                .foreign_id("created_by")
                .nullable()
                .references("users")
                .null_on_delete();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("webhook_deliveries", |table| {
            table.id();
            table.uuid("uuid").unique();
            table
                .foreign_id("endpoint_id")
                .references("webhook_endpoints")
                .cascade_on_delete();
            table.string("event").length(100);
            table.json("payload");
            table.small_integer("attempts").default(0);
            table.string("status").length(20).default("pending");
            table.timestamp("next_attempt_at").nullable();
            table.timestamp("delivered_at").nullable();
            table.text("last_error").nullable();
            table.small_integer("response_status").nullable();
            table.timestamps();

            table.index(["status", "next_attempt_at"]);
            table.index(["endpoint_id", "created_at"]);
        })
        .await
}
