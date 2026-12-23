//! The database of an earlier service: each start brings it up to date and
//! keeps what it holds. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use common::*;

/// The schema before the first step, as it shipped.
const FIRST: &str = include_str!("fixtures/schema-1.sql");

/// Runs a script of several statements in the service's database.
fn script(w: &World, sql: &str) {
    w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&pool)
            .await
            .unwrap();
    });
}

/// Gives the database of a stopped service the first schema again, with the
/// rows that it holds, as if a service from before the steps had written it.
fn back_to_the_first_schema(w: &World) {
    let tables: String = query(
        w,
        "SELECT string_agg(tablename, ' ') FROM pg_tables WHERE schemaname = 'public'",
    );
    script(w, "ALTER SCHEMA public RENAME TO newer; CREATE SCHEMA public;");
    script(w, FIRST);
    // The columns that both have. Sessions that ended were still open.
    let mut copy = String::from("SET session_replication_role = replica;\n");
    for t in tables.split(' ').filter(|t| *t != "schema_version") {
        let columns = query(
            w,
            &format!(
                "SELECT string_agg(quote_ident(a.column_name), ', ') FROM information_schema.columns a \
                 JOIN information_schema.columns b USING (table_name, column_name) \
                 WHERE a.table_schema = 'public' AND b.table_schema = 'newer' AND table_name = '{t}'"
            ),
        );
        if !columns.is_empty() {
            let from = columns.replace(
                "state",
                match t {
                    "upload_sessions" => "replace(state, 'committed', 'open')",
                    _ => "state",
                },
            );
            copy += &format!("INSERT INTO public.{t} ({columns}) SELECT {from} FROM newer.{t};\n");
        }
    }
    copy += "DELETE FROM service_state WHERE name = 'schema_step'; DROP SCHEMA newer CASCADE;";
    script(w, &copy);
}

#[test]
fn a_database_of_the_first_schema_goes_on() {
    let Some(mut w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, vault) = new_vault(&w);
    let data = sample(1_500_000, "old");
    add_file(&mut s, "old.bin", &data);
    add_file(&mut s, "purged.bin", &sample(100_000, "purged"));
    let dev = device_store(&w, &s);
    let all = dev.usage(vault).unwrap().used_bytes;
    w.service.stop();
    back_to_the_first_schema(&w);
    // An older service finished a plan and cleaned an upload up.
    let last = "SELECT encode(object_id, 'hex') FROM receipts ORDER BY verified_at DESC LIMIT 1";
    let object = query(&w, last);
    script(
        &w,
        &format!(
            "INSERT INTO deletion_plans (plan_id, vault_id, number, signer_device, reason, plan, \
               signature, state, execute_after, report) VALUES ('\\x01', '\\x{vault}', 1, '\\x01', '', \
               '\\x01', '\\x01', 'done', now(), '{{}}'); \
             INSERT INTO deletion_log (plan_id, vault_id, target_id, key, result) VALUES \
               ('\\x01', '\\x{vault}', 'local-1', 'archive/objects/{vault}/{object}', 'deleted');"
        ),
    );

    w.service.restart("");
    let now = dev.usage(vault).unwrap();
    assert_eq!(now.reserved_bytes, 0, "a finished upload reserves nothing");
    assert!(
        (100_000..110_000).contains(&(all - now.used_bytes)),
        "{all} {now:?}"
    );
    let states = "SELECT string_agg(DISTINCT state, ',') FROM upload_sessions";
    assert_eq!(query(&w, states), "committed");
    s.reload().unwrap();
    add_file(&mut s, "new.bin", b"after the update");
    assert_eq!(restore_from_root(&w, &kit, "old.bin"), data);

    // A second start changes nothing.
    let used = dev.usage(vault).unwrap();
    w.service.restart("");
    assert_eq!(dev.usage(vault).unwrap(), used);
}
