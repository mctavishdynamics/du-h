//! The plan of an upload: large folders, and the fixed passphrase cost.

mod common;

use common::*;
use drive_client::stage::{plan_listing, ListedEntry};
use drive_client::StagedVersion;

fn entry(path: &[&str], is_dir: bool) -> ListedEntry {
    ListedEntry {
        path: path.iter().map(|p| p.as_bytes().to_vec()).collect(),
        is_dir,
        len: 1,
        mtime_ns: 0,
    }
}

#[test]
fn a_folder_of_fifty_thousand_files_is_planned_at_once() {
    let mut listing = vec![entry(&["photos"], true)];
    for i in 0..50_000 {
        listing.push(entry(&["photos", &format!("photo-{i:05}.jpg")], false));
    }
    let start = std::time::Instant::now();
    let plan = plan_listing(&listing, |_| "x".into()).unwrap();
    let took = start.elapsed();
    assert_eq!(plan.len(), 50_001);
    // One list for the whole folder, not one for each file.
    assert!(plan[1..]
        .iter()
        .all(|p| std::sync::Arc::ptr_eq(&p.siblings, &plan[1].siblings)));
    assert_eq!(plan[1].siblings.len(), 50_000);
    // The old way took minutes; the margin is for a busy machine.
    assert!(took.as_secs() < 10, "{took:?}");
}

#[test]
fn a_plan_keeps_its_rules() {
    let plan = |l: &[ListedEntry]| plan_listing(l, |e| format!("{:?}", e.path));
    let twice = [entry(&["a"], false), entry(&["a"], false)];
    assert!(plan(&twice).unwrap_err().message.contains("listed twice"));
    let early = [entry(&["d", "a"], false), entry(&["d"], true)];
    assert!(plan(&early)
        .unwrap_err()
        .message
        .contains("before its folder"));
    let in_file = [entry(&["d"], false), entry(&["d", "a"], false)];
    assert!(plan(&in_file).is_err());

    // Names that fold alike may come from one source folder together, but
    // not meet one that the vault has already.
    let (_, mut a, _) = vault();
    let mut add = |names: &[&str]| {
        let list: Vec<_> = names.iter().map(|n| entry(&[n], false)).collect();
        a.upload_plan("/", &plan(&list).unwrap(), &mut |s,
                                                        e|
         -> Result<
            StagedVersion,
            _,
        > {
            s.stage_bytes(b"x", 0, e.name())
        })
    };
    assert_eq!(add(&["Read.txt", "read.txt"]).unwrap().files, 2);
    let e = add(&["READ.txt"]).unwrap_err();
    assert!(e.message.contains("name collision"), "{e}");
    let r = add(&["Read.txt", "new.txt"]).unwrap();
    assert_eq!((r.files, r.new_versions), (1, 1));
}

#[test]
fn a_passphrase_costs_the_same_on_a_busy_machine() {
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|t| {
        for _ in 0..8 {
            t.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop()
                }
            });
        }
        let (_, a, kit) = vault();
        let sealed = a.state.seal("x".to_string().into(), None);
        let header = String::from_utf8_lossy(&sealed[..200]).to_string();
        let kit = kit.render(Some("x".to_string().into()), None);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let line = header.lines().nth(1).unwrap().to_string();
        assert!(
            line.starts_with("-> scrypt ") && line.ends_with(" 18"),
            "{line}"
        );
        assert!(kit.contains("BEGIN"));
        let e = drive_archive::kit::Kit::parse(&kit).unwrap();
        let drive_archive::kit::KitFile::Protected(block) = e else {
            panic!("not protected")
        };
        let header = String::from_utf8_lossy(&block[..200]).to_string();
        assert!(header.lines().nth(1).unwrap().ends_with(" 18"), "{header}");
    });
}
