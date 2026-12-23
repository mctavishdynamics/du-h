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
    script(
        w,
        "ALTER SCHEMA public RENAME TO newer; CREATE SCHEMA public;",
    );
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
    let (mut s, _kit, vault) = new_vault(&w);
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
    let old = s.resolve("/old.bin").unwrap();
    let version = s.catalog.nodes[&old].versions[0].clone();
    assert_eq!(s.read_version(&version).unwrap(), data);

    // A second start changes nothing.
    let used = dev.usage(vault).unwrap();
    w.service.restart("");
    assert_eq!(dev.usage(vault).unwrap(), used);
}

/// The lookups of each request and of each object use an index.
#[test]
fn what_is_looked_up_often_has_an_index() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    script(
        &w,
        "INSERT INTO vaults VALUES ('\\x01', 'a', '\\x01', '\\x01', '\\x01');
         INSERT INTO revisions SELECT '\\x01', n, int8send(n), '\\x00', int8send(n), '\\x00', '', '\\x00', 'visible'
           FROM generate_series(1, 20000) n;
         INSERT INTO sidecars SELECT '\\x01', int8send(n), int8send(n), '\\x01', 'key' || n, '\\x01', '\\x01'
           FROM generate_series(1, 20000) n;
         INSERT INTO upload_sessions (session_id, vault_id, operation_id, device_id, bounds, target_id, state)
           VALUES ('\\x01', '\\x01', '\\x01', '\\x01', '{}', 'local-1', 'committed');
         INSERT INTO receipts (session_id, segment_index, attempt_id, object_id, length, digest, target_id)
           SELECT '\\x01', n, '\\x01', int8send(n), 7, int8send(n), 'local-1' FROM generate_series(1, 100000) n;
         INSERT INTO staging_removed SELECT int8send(n), '\\x01', 'key' || n FROM generate_series(1, 20000) n;
         ANALYZE;",
    );
    for (sql, index) in [
        (
            "SELECT number FROM revisions WHERE vault_id = '\\x01' AND state <> 'visible' ORDER BY number",
            "revisions_unsettled",
        ),
        (
            "SELECT number FROM revisions WHERE vault_id = '\\x01' AND state = 'visible' \
             ORDER BY number DESC LIMIT 1",
            "revisions_pkey",
        ),
        (
            "SELECT c.length FROM receipts c JOIN upload_sessions s ON s.session_id = c.session_id \
             WHERE s.vault_id = '\\x01' AND c.object_id = ANY(ARRAY[int8send(7), int8send(8)])",
            "receipts_by_object",
        ),
        ("SELECT count(*) FROM sidecars WHERE record_key = 'key7'", "sidecars_by_key"),
        ("SELECT signer_key FROM sidecars WHERE job_id = '\\x07'", "sidecars_by_job"),
        ("SELECT count(*) FROM staging_removed WHERE key = 'key7'", "staging_removed_by_key"),
    ] {
        let plan: Vec<String> = w._rt.block_on(async {
            let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {sql}")))
                .fetch_all(&pool)
                .await
                .unwrap()
        });
        let plan = plan.join("\n");
        assert!(plan.contains(index) && !plan.contains("Seq Scan on receipts") && (index == "receipts_by_object" || !plan.contains("Seq Scan")), "{sql}: {plan}");
    }
}
