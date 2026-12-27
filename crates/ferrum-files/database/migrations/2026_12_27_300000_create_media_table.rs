use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("media", |table| {
            table.id();
            table.string("model_type");
            table.big_integer("model_id");
            table.uuid("uuid").unique();
            table.string("collection_name");
            table.text("slot_fingerprint");
            table.jsonb("slot_key").default("{}");
            table.integer("version");
            table.boolean("is_current");
            table.string("file_name");
            table.string("mime_type").nullable();
            table.string("disk");
            table.big_integer("size");
            table.big_integer("uploaded_by").nullable();
            table.string("compression_status");
            table.string("sync_status");
            table.string("sync_target_disk");
            table.timestamp("replaced_at").nullable().index();
            table.timestamps();
            table
                .unique(["model_type", "model_id", "slot_fingerprint", "version"])
                .name("media_slot_version_unique");
        })
        .await?;

    // Un slot tiene como mucho una versión vigente, pase lo que pase en el código...
    tx.query(
        "CREATE UNIQUE INDEX media_slot_current_unique \
         ON media (model_type, model_id, slot_fingerprint) WHERE is_current",
    )
    .statement()
    .await?;

    Ok(())
}
