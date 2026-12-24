//! The numbers for the operator. Needs DRIVE_TEST_DATABASE_URL; see
//! `common`.

mod common;

use std::collections::BTreeMap;

use common::*;
use drive_client::media::IMAGE_PREVIEWS;
use drive_remote::media_job;

fn table(port: u16) -> String {
    format!("[metrics]\nlisten = \"127.0.0.1:{port}\"\n")
}

fn read(port: u16) -> Option<String> {
    let r = ureq::get(&format!("http://127.0.0.1:{port}/metrics")).call();
    r.ok()?.into_string().ok()
}

/// Every line with a value, as its name with labels.
fn values(text: &str) -> BTreeMap<String, f64> {
    let lines = text.lines().filter(|l| !l.starts_with('#'));
    lines
        .map(|l| {
            let (name, v) = l.rsplit_once(' ').expect(l);
            (name.to_string(), v.parse().expect(l))
        })
        .collect()
}

#[test]
fn the_numbers_name_no_vault_account_device_or_file() {
    let port = free_port();
    let disk = tempfile::tempdir().unwrap();
    let more = format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"second\"\nroot = \"{}\"\nreplica = true\n\
         cache_bytes = 100000\n",
        disk.path().join("second").display()
    ) + &table(port);
    let Some(w) = World::with_targets(&more) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "Steuer.jpg", &sample(50_000, "a"));
    let node = s.resolve("/Steuer.jpg").unwrap();
    let version = s.catalog.nodes[&node].versions[0].clone();
    let content = drive_archive::model::SidecarContent {
        content_type: "image/jpeg".into(),
        width: 10,
        height: 10,
        payload: sample(1000, "preview"),
    };
    let key = media_job(&version, IMAGE_PREVIEWS).key();
    let record = s.seal_sidecar(&version, IMAGE_PREVIEWS, "thumbnail", key, &content);
    let dev = device_store(&w, &s);
    dev.publish_sidecars(vault, vec![record]).unwrap();
    until("the copies", || {
        let c = dev.coverage(vault).unwrap();
        c.targets[1].lag == 0 && c.targets[1].space.is_some()
    });

    // A look at the database serves for some seconds.
    let text = until_ok("the numbers of now", || {
        let text = read(port).ok_or("no answer")?;
        let v = values(&text);
        let ready = v.contains_key("drive_preview_median_seconds")
            && v.get("drive_target_lag_revisions{target=\"second\"}") == Some(&0.0)
            && v.get("drive_target_up{target=\"second\"}") == Some(&1.0);
        if ready {
            Ok(text)
        } else {
            Err(text)
        }
    });
    let v = values(&text);
    let of = |name: &str| v[&format!("drive_{name}")];
    assert!(of("target_stored_bytes{target=\"local-1\"}") > 50_000.0);
    assert!(of("target_bytes_total{target=\"second\",direction=\"written\"}") > 50_000.0);
    assert!(of("target_free_bytes{target=\"second\"}") > 0.0);
    assert!(of("target_confirmed_lag_revisions{target=\"second\"}") >= 1.0);
    assert!(of("target_room_used_bytes{target=\"second\",room=\"cache\"}") > 1000.0);
    assert!(of("requests_total{result=\"good\"}") > 0.0);
    assert_eq!(of("export_waiting_revisions"), 0.0);
    // No restore test ran, which is not the same as one just now.
    assert!(!v.contains_key("drive_restore_test_age_seconds"), "{text}");

    // Each label is a word of a fixed list or a target of the configuration.
    let known = [
        "local-1",
        "second",
        "read",
        "written",
        "good",
        "refused",
        "throttled",
        "failed",
        "data",
        "staging",
        "cache",
    ];
    for name in v.keys() {
        let Some((_, labels)) = name.split_once('{') else {
            continue;
        };
        for label in labels.trim_end_matches('}').split(',') {
            let (key, value) = label.split_once('=').unwrap();
            assert!(
                ["target", "direction", "result", "room"].contains(&key),
                "{name}"
            );
            assert!(known.contains(&value.trim_matches('"')), "{name}");
        }
    }
    let lower = text.to_lowercase();
    let mut secret = vec!["steuer".to_string(), "http".into()];
    secret.extend([vault.hex(), node.hex(), version.version_id.hex()]);
    secret.push(query(&w, "SELECT account FROM vaults"));
    secret.push(query(
        &w,
        "SELECT encode(device_id, 'hex') FROM upload_sessions LIMIT 1",
    ));
    secret.push(query(
        &w,
        "SELECT encode(object_id, 'hex') FROM receipts LIMIT 1",
    ));
    for x in &secret {
        assert!(!x.is_empty() && !lower.contains(&x.to_lowercase()), "{x}");
    }
    let hex = |c: char| c.is_ascii_hexdigit();
    let longest = lower.split(|c| !hex(c)).map(str::len).max();
    assert!(longest < Some(20), "an identifier: {longest:?}");
}

#[test]
fn the_numbers_are_off_by_default_and_never_at_the_public_address() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let public = |w: &World| {
        let r = ureq::get(&format!("{}/metrics", w.service.url)).call();
        matches!(r, Err(ureq::Error::Status(404, _)))
    };
    assert!(public(&w));
    assert!(read(9464).is_none_or(|t| !t.contains("drive_target_up{target=\"local-1\"}")));
    // An address that is taken costs the numbers and not the service.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    w.service.stop();
    change_config(&w, "[limits]\n", &format!("{}[limits]\n", table(port)));
    w.service.restart("");
    assert!(public(&w));
    // The port of the service itself is refused.
    let own = w.service.url.rsplit(':').next().unwrap().to_string();
    change_config(&w, &format!(":{port}\""), &format!(":{own}\""));
    let (ok, text) = service_command(&w, &["test-alert"]);
    assert!(!ok && text.contains("a port of its own"), "{text}");
}
