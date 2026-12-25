//! How a vault is deployed (DeploymentProfiles): what each profile promises,
//! which ones fit the storage of the service, and whether the owner agreed to
//! depend on it while no way to the storage without it passed its check. The
//! browser and the desktop daemon run the same code. The choice is about
//! words and never makes anything recoverable: that is derived.

use drive_archive::model::caps;
use drive_archive::{ArchiveError, ErrorKind};
use drive_client::view::{commit_all, has_caps};
use drive_client::{Result, Session};
use serde_json::{json, Value};

use crate::limit::{put_system_file, system_file};

/// The file in the system folder that holds the choice.
pub const PROFILE_NAME: &str = "deployment-profile";

/// One way to deploy. A new one is one more entry of [`PROFILES`].
pub struct Profile {
    pub id: &'static str,
    pub title: &'static str,
    /// What brings the files back, and with what.
    pub guarantee: &'static str,
    /// The kind of storage that it stands on, as the service names it.
    pub storage: &'static str,
}

/// The profiles that exist. Nothing else is offered.
pub const PROFILES: &[Profile] = &[
    Profile {
        id: "selfHostedOwnerS3",
        title: "A bucket that you control",
        guarantee: "The files are in S3 storage under your own account. With read access to the \
                    bucket and the recovery kit you restore them, also when the server is gone.",
        storage: "s3",
    },
    Profile {
        id: "localEncryptedStore",
        title: "The disk of the server",
        guarantee: "The files are in a folder on the server. With a copy of that folder and the \
                    recovery kit you restore them. Losing the only disk loses the only copy, so \
                    keep a second copy elsewhere.",
        storage: "local",
    },
    Profile {
        id: "hostedCustomerBucket",
        title: "A bucket of yours, written by the provider",
        guarantee: "A change counts as saved when it is in your own bucket. With your read access \
                    to it and the recovery kit you restore every saved file, also when the \
                    provider is gone.",
        storage: "hosted-bucket",
    },
    Profile {
        id: "hostedWithMirror",
        title: "The provider, with a mirror of yours",
        guarantee: "The provider keeps the files and copies them, encrypted, to a storage of \
                    yours. With that mirror and the recovery kit you restore what it holds. What \
                    was not copied yet is lost with the provider.",
        storage: "hosted-mirror",
    },
    Profile {
        id: "hostedProviderOnly",
        title: "The provider alone",
        guarantee: "Only the provider has the files. When it is gone, you restore what you \
                    exported before into a folder or a storage of your own, with the recovery kit.",
        storage: "hosted-provider",
    },
];

/// What the owner agrees to before a vault depends on its service.
pub const DEPENDS: &str = "Recovery depends on whoever runs this service until a copy of the \
    storage, or a way to read it without the service, is yours and has passed its check. A link \
    that a service issued does not work when that service no longer exists.";

/// The refusal of a choice that nobody agreed to.
pub const AGREE: &str = "the owner has to agree first";

fn by_id(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

/// The profile that the storage shows, by its first place.
fn fitting(kinds: &[String]) -> Option<&'static Profile> {
    let of = |k: &String| PROFILES.iter().find(|p| p.storage == k);
    kinds.iter().find_map(of)
}

/// The choice as the vault holds it. One that this client does not know
/// keeps its name, so that an older client never takes it for none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub id: Option<String>,
    pub agreed: bool,
}

/// Reads the choice. Storage that does not answer is an error.
pub fn choice(s: &Session) -> Result<Choice> {
    let Some((_, v)) = system_file(s, PROFILE_NAME) else {
        return Ok(Choice::default());
    };
    let bytes = match s.read_version(v) {
        Ok(b) => b,
        Err(e) if matches!(e.kind, ErrorKind::Access | ErrorKind::Missing) => {
            return Err(e.context("the deployment of the vault cannot be read now"))
        }
        Err(_) => return Ok(Choice::default()),
    };
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    Ok(Choice {
        id: v["profile"].as_str().map(str::to_string),
        agreed: v["agreed"] == true,
    })
}

/// What can be chosen, before there is a vault or later: `kinds` are the
/// kinds of the storage of the service.
pub fn offer(kinds: &[String]) -> Value {
    let one = |p: &Profile| {
        json!({ "id": p.id, "title": p.title, "guarantee": p.guarantee,
                "fits": kinds.iter().any(|k| k == p.storage) })
    };
    json!({
        "choices": PROFILES.iter().map(one).collect::<Vec<_>>(),
        "suggested": fitting(kinds).map(|p| p.id),
        "depends": DEPENDS,
    })
}

/// The choice beside what is known. `independent` says that a check of this
/// device, through a path without the service, passed and is still valid.
/// The word of the service never counts for it.
pub fn standing(choice: &Choice, kinds: &[String], independent: bool) -> Value {
    let known = choice.id.as_deref().and_then(by_id);
    let mut v = offer(kinds);
    v["profile"] = json!(choice.id);
    v["title"] = json!(known.map(|p| p.title));
    v["guarantee"] = json!(known.map(|p| p.guarantee));
    v["agreed"] = json!(choice.agreed);
    v["independent"] = json!(independent);
    // A vault from before the choice keeps working; the owner is only asked.
    v["waits"] = json!(choice.id.is_none() || !(choice.agreed || independent));
    // The storage moved since, or the choice was never true.
    let differs = known.is_some_and(|p| !kinds.is_empty() && !kinds.iter().any(|k| k == p.storage));
    v["differs"] = json!(differs);
    v
}

/// Whether this profile may be chosen for such a storage.
pub fn check(id: &str, agree: bool, kinds: &[String], independent: bool) -> Result<()> {
    let p = by_id(id)
        .ok_or_else(|| ArchiveError::invalid(format!("there is no deployment profile {id}")))?;
    if !kinds.iter().any(|k| k == p.storage) {
        let there: Vec<&str> = kinds
            .iter()
            .map(|k| match k.strip_prefix("hosted-") {
                Some("bucket") => "a provider with a bucket of yours",
                Some("mirror") => "a provider with a mirror of yours",
                Some(_) => "a provider alone",
                None => k.as_str(),
            })
            .collect();
        return Err(ArchiveError::invalid(format!(
            "{:?} does not fit: the service keeps the files in storage of the kind {}",
            p.title,
            there.join(" and ")
        )));
    }
    if !agree && !independent {
        return Err(ArchiveError::invalid(format!("{AGREE}: {DEPENDS}")));
    }
    Ok(())
}

/// Keeps the choice in the vault, for every device.
pub fn set(
    s: &mut Session,
    id: &str,
    agree: bool,
    kinds: &[String],
    independent: bool,
) -> Result<()> {
    let owner = |s: &Session| match has_caps(s, caps::MANAGE) {
        true => Ok(()),
        false => Err(ArchiveError::invalid(
            "only a device with full access chooses how the vault is deployed",
        )),
    };
    owner(s)?;
    check(id, agree, kinds, independent)?;
    let new = Choice {
        id: Some(id.into()),
        agreed: agree,
    };
    if choice(s)? == new {
        return Ok(());
    }
    let text = json!({ "profile": id, "agreed": agree }).to_string();
    let now = (s.clock)() as i64 * 1_000_000_000;
    let staged = s.stage_bytes(text.as_bytes(), now, PROFILE_NAME)?;
    commit_all(s, std::slice::from_ref(&staged), |s| {
        owner(s)?;
        Ok(vec![put_system_file(s, PROFILE_NAME, &staged)])
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(k: &[&str]) -> Vec<String> {
        k.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn a_label_never_stands_for_a_check() {
        let chosen = |agreed| Choice {
            id: Some("selfHostedOwnerS3".into()),
            agreed,
        };
        let s3 = kinds(&["s3"]);
        // Not agreed, and nothing passed: the owner is asked.
        let v = standing(&chosen(false), &s3, false);
        assert_eq!(
            (&v["independent"], &v["waits"]),
            (&json!(false), &json!(true))
        );
        // Agreed is not independent.
        let v = standing(&chosen(true), &s3, false);
        assert_eq!(
            (&v["independent"], &v["waits"]),
            (&json!(false), &json!(false))
        );
        // A check that passed needs no consent, until it expires.
        assert_eq!(standing(&chosen(false), &s3, true)["waits"], false);
        // The storage is another one than the choice says.
        assert_eq!(
            standing(&chosen(true), &kinds(&["local"]), true)["differs"],
            true
        );
        // Without a choice the vault only asks.
        let v = standing(&Choice::default(), &kinds(&["local"]), true);
        assert_eq!(
            (&v["waits"], &v["suggested"]),
            (&json!(true), &json!("localEncryptedStore"))
        );
    }

    #[test]
    fn a_choice_fits_the_storage_and_is_agreed_to() {
        let (s3, local) = (kinds(&["s3"]), kinds(&["local"]));
        assert!(check("selfHostedOwnerS3", true, &s3, false).is_ok());
        assert!(check("selfHostedOwnerS3", false, &s3, true).is_ok());
        let why = |r: Result<()>| r.unwrap_err().message;
        assert!(why(check("selfHostedOwnerS3", false, &s3, false)).starts_with(AGREE));
        assert!(why(check("selfHostedOwnerS3", true, &local, false)).contains("does not fit"));
        assert!(why(check("ofTheMoon", true, &s3, false)).contains("no deployment"));
    }

    /// At a provider only the arrangement fits that the account has, and none
    /// of them is independent by its name.
    #[test]
    fn a_hosted_profile_fits_its_arrangement_alone() {
        for (id, arrangement) in [
            ("hostedCustomerBucket", "bucket"),
            ("hostedWithMirror", "mirror"),
            ("hostedProviderOnly", "provider"),
        ] {
            let now = vec![crate::hosting::kind_of(arrangement)];
            let offer = offer(&now);
            let fits: Vec<&Value> = (offer["choices"].as_array().unwrap().iter())
                .filter(|c| c["fits"] == true)
                .collect();
            assert_eq!((fits.len(), &fits[0]["id"]), (1, &json!(id)));
            assert_eq!(offer["suggested"], id);
            let why = check(id, false, &now, false).unwrap_err().message;
            assert!(why.starts_with(AGREE), "{why}");
            let chosen = Choice {
                id: Some(id.into()),
                agreed: false,
            };
            let v = standing(&chosen, &now, false);
            assert_eq!(
                (&v["independent"], &v["waits"]),
                (&json!(false), &json!(true))
            );
            let other = vec![crate::hosting::kind_of("other")];
            assert_eq!(standing(&chosen, &other, true)["differs"], true);
        }
    }

    #[test]
    fn a_choice_of_a_later_client_is_not_none() {
        let later = Choice {
            id: Some("ofTheMoon".into()),
            agreed: true,
        };
        let v = standing(&later, &kinds(&["s3"]), false);
        assert_eq!(
            (&v["profile"], &v["waits"]),
            (&json!("ofTheMoon"), &json!(false))
        );
        assert!(v["title"].is_null());
    }
}
