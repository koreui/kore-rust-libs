//! Cada forma que detecta `ferrum_tenancy::testing`, y el código correcto que no debe marcar.

#![allow(clippy::unwrap_used)]

use std::fs;

use ferrum_tenancy::testing::{UnscopedUse, assert_scoped, unscoped_uses};

const MODELS: &str = r#"
    #[model(hooks)]
    pub struct Order { pub id: u64, pub tenant_id: TenantId, pub code: String }
    belongs_to_tenant!(Order);

    #[model(table = "order_rows", hooks)]
    pub struct OrderLine { pub id: u64, pub tenant_id: TenantId }
    belongs_to_tenant!(OrderLine, own_hooks);
"#;

fn uses(files: &[(&str, &str)]) -> Vec<UnscopedUse> {
    let folder = tempfile::tempdir().unwrap();
    fs::create_dir(folder.path().join("models")).unwrap();
    fs::write(folder.path().join("models/order.rs"), MODELS).unwrap();

    for (name, code) in files {
        fs::write(folder.path().join(name), code).unwrap();
    }

    unscoped_uses(folder.path()).unwrap()
}

#[track_caller]
fn detected(code: &str) {
    let found = uses(&[("leak.rs", code)]);

    assert_eq!(found.len(), 1, "{code}\n{found:#?}");
}

#[track_caller]
fn accepted(code: &str) {
    assert_eq!(uses(&[("safe.rs", code)]), [], "{code}");
}

#[test]
fn functions_generated_by_the_model() {
    for function in [
        "query",
        "all",
        "find",
        "find_or_fail",
        "find_many",
        "first_where",
        "destroy",
        "first_or_create",
        "update_or_create",
        "upsert",
        "search",
    ] {
        detected(&format!("async fn f() {{ Order::{function}(1).await?; }}"));
    }

    detected("fn f() { crate::models::Order::query(); }");
    detected("fn f() { Order\n    ::query(); }");
    detected("fn f() { ids.map(Order::find); }");
    detected("fn f() { <Order>::query(); }");
    detected("fn f() { <crate::models::Order as Orders>::all(); }");
}

#[test]
fn code_inside_macros() {
    detected("fn f() { update!(Order::query() { total: 0 }).await?; }");
    detected("fn f() { json!({ \"total\": Order::query().count().await? }) }");
}

#[test]
fn aliases_from_use() {
    detected("use crate::models::Order as O;\nfn f() { O::query(); }");
    detected("use crate::models::{Tenant, order::{Order as O, Other}};\nfn f() { O::query(); }");
    detected("fn f() { use crate::models::Order as O; O::query(); }");
}

#[test]
fn aliases_from_type() {
    detected("type O = crate::models::Order;\nfn f() { O::query(); }");
    detected("use crate::models::Order as O; type P = O;\nfn f() { P::query(); }");
}

#[test]
fn public_aliases_reach_other_files() {
    let found = uses(&[
        ("alias.rs", "pub use crate::models::Order as Pedido;"),
        ("leak.rs", "use crate::alias::Pedido;\nfn f() { Pedido::query(); }"),
    ]);

    assert_eq!(found.len(), 1);
    assert!(found[0].file.ends_with("leak.rs"));
    assert_eq!((found[0].line, found[0].model.as_str()), (2, "Order"));
}

#[test]
fn self_inside_the_model() {
    detected("impl Order { fn f() { Self::query(); } }");
    detected("impl Report for Order { fn f() { Self::all(); } }");
}

#[test]
fn tables_in_the_query_builder() {
    detected("fn f() { db::table(\"orders\").count(); }");
    detected("fn f() { tx.table(\"orders as o\").count(); }");
    detected("fn f() { db::table(\"order_rows\").count(); }");
}

#[test]
fn joins_in_the_query_builder() {
    for join in ["join", "left_join", "right_join"] {
        detected(&format!(
            "fn f() {{ User::query().{join}(\"orders as o\", col(\"o.user_id\").eq(User::id)); }}"
        ));
    }

    detected("fn f() { db::table(\"sizes\").cross_join(\"orders\"); }");
}

#[test]
fn update_values_that_move_rows() {
    detected("fn f() { Order::scoped()?.update_values(values! { tenant_id: other }).await?; }");
    detected("fn f(order: Order) { order.update_values(values! { \"tenant_id\": other }).await?; }");
    detected("fn f() { Order::scoped()?.update_from(source, on, values! { tenant_id: other }).await?; }");
}

#[test]
fn raw_sql() {
    detected("fn f() { db::query!(\"SELECT * FROM orders WHERE id = {id}\"); }");
    detected("fn f() { db::query!(r#\"select 1 from users join \"orders\" o on o.user_id = users.id\"#); }");
    detected("fn f() { db::query!(\"UPDATE orders SET total = 0 \\\n        WHERE id = {id}\"); }");
    detected("fn f() { db::query!(\"delete from orders where id = {id}\"); }");
    detected("fn f() { raw(\"exists (select 1 from orders)\"); }");
}

#[test]
fn relations_without_a_filter() {
    detected("struct User { #[has_many] pub orders: HasMany<Order>, }");
    detected("struct User { #[has_one(latest_of_many)]\n    pub last: HasOne<Order>, }");
    detected("struct Line { #[belongs_to]\n #[serde(skip)]\n pub order: BelongsTo<Option<Order>> }");
}

#[test]
fn validation_rules_without_a_filter() {
    detected("struct Input { #[validate(required, unique(Order::code))] code: String }");
    detected("struct Input { #[validate(exists(\"orders\", \"id\"))] order: u64 }");
    detected("fn f() { Rule::unique(Order::code).ignore(1); }");
}

#[test]
fn files_that_cannot_be_read_are_not_ignored() {
    detected("fn f() { \"sin cerrar }");
}

#[test]
fn correct_code_is_not_flagged() {
    for code in [
        "fn f() { Order::scoped()?.find(id).await?; }",
        "fn f() { Order::upsert_scoped(rows, unique, updates); }",
        "fn f() { create!(Order { code: \"A\" }); Order::insert(rows); }",
        "fn f() { PurchaseOrder::query(); }",
        "fn f() { Order::code.eq(\"A\"); }",
        "/// `Order::query()` y `select * from orders` no filtran.\nfn f() {} // Order::query()",
        "/* Order::query() */",
        "fn f() { db::table(\"orders_archive\"); }",
        "fn f() { view(\"orders\"); route.get(\"/orders\", index); }",
        "fn f() { \"Import the invoices from orders\"; \"update orders now\"; }",
        "fn f() { db::query!(\"SELECT count(*) FROM orders WHERE tenant_id = {tenant}\"); }",
        "struct User { #[has_many(filter = Order::in_tenant())] pub orders: HasMany<Order>, }",
        "struct User { #[has_many] pub notes: HasMany<Note>, pub orders: Vec<Order> }",
        "async fn index(orders: Vec<Order>) {}",
        "impl Invoice { fn f() { Self::query(); } }",
        "impl From<Order> for Invoice { fn f() { Self::query(); } }",
        "use other::Thing as O;\nfn f() { O::query(); }",
        "struct Input { #[validate(unique(Order::code, filter = Order::in_tenant()))] code: String }",
        "fn f() { Rule::unique(Order::code).filter(Order::in_tenant()); db::exists(Order::scoped()?); }",
        "fn f() { Order::scoped()?.update_values(values! { total: 1 }); }",
        "fn f(order: Order) { Media::query().update_values(values! { tenant_id: id }); }",
    ] {
        accepted(code);
    }
}

#[test]
fn an_empty_or_missing_folder_is_an_error() {
    let folder = tempfile::tempdir().unwrap();

    assert!(unscoped_uses(folder.path()).is_err());
    assert!(unscoped_uses(folder.path().join("no-existe")).is_err());
}

#[test]
fn this_library_follows_its_own_rule() {
    assert_scoped("src");
}

#[test]
#[should_panic(expected = "leak.rs:1: Order: `query` no filtra por inquilino")]
fn the_assertion_names_the_place() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("models.rs"), MODELS).unwrap();
    fs::write(folder.path().join("leak.rs"), "fn f() { Order::query(); }").unwrap();

    assert_scoped(folder.path());
}
