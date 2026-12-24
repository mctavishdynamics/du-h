//! What a person sees who has no credential file yet, or half of one.

use std::process::Command;

fn message(home: &std::path::Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_drive-recover"))
        .args(["inspect", "--source", "s3://my-bucket/vault"])
        // Nothing listens here, and nothing gets as far as asking.
        .args(["--endpoint", "http://127.0.0.1:9", "--key-file"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/archives/history/vault.kit"
        ))
        .env_clear()
        .env("HOME", home)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(11));
    String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned()
}

#[test]
fn a_missing_credential_says_what_to_write_and_where() {
    let home = std::env::temp_dir().join(format!("drive-credentials-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".aws")).unwrap();
    let file = home.join(".aws/credentials");
    let mut texts = vec![message(&home)];
    for half in [
        "[other]\naws_access_key_id = A\n",
        "[default]\naws_access_key_id = A\n",
        "[default]\naws_secret_access_key = S\n",
    ] {
        std::fs::write(&file, half).unwrap();
        texts.push(message(&home));
    }
    std::fs::remove_dir_all(&home).unwrap();
    for text in texts {
        assert!(text.contains(file.to_str().unwrap()), "{text}");
        for line in [
            "[default]\n",
            "aws_access_key_id = YOUR-ACCESS-KEY\n",
            "aws_secret_access_key = YOUR-SECRET-KEY\n",
        ] {
            assert!(text.contains(line), "{line} is not in: {text}");
        }
    }
}
