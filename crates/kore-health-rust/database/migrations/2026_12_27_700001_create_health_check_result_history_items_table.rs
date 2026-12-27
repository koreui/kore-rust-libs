use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("health_check_result_history_items", |table| {
            table.id();
            table.string("check_name");
            table.string("check_label");
            table.string("status").length(20);
            table.text("notification_message");
            table.string("short_summary");
            table.json("meta");
            table.uuid("batch");
            table.timestamp("ended_at");
            table.timestamps();

            table.index(["batch"]);
            table.index(["created_at"]);
        })
        .await
}
