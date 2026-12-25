//! The people of a shared folder. A shared folder is a vault of its own, and
//! what a person may do there is in signed grants. This module makes and
//! reads what an owner device seals and signs about a person: the name and
//! the role of an invitation, and the label of the grant of each device.
//!
//! The label of the grant of a person has four lines: the name of the device,
//! the name of the person, the member identifier and the role. The label of a
//! device of the owner has one.

use std::collections::BTreeMap;

use drive_archive::model::{caps, Grant};
use drive_archive::{crypto, ArchiveError, Digest, Id};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::pairing::{Approval, PairingRequest};
use crate::{Result, Session};

/// The most bytes of the name of a person or a device in a label.
const NAME_BYTES: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Read,
    Contribute,
    Manage,
}

impl Role {
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "read" => Ok(Self::Read),
            "contribute" => Ok(Self::Contribute),
            "manage" => Ok(Self::Manage),
            _ => Err(ArchiveError::invalid(
                "the role is read, contribute or manage",
            )),
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Contribute => "contribute",
            Self::Manage => "manage",
        }
    }

    pub fn caps(self) -> u64 {
        match self {
            Self::Read => caps::READ,
            Self::Contribute => caps::READ | caps::CONTRIBUTE,
            Self::Manage => caps::ALL,
        }
    }
}

/// The label of a grant, taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub device: String,
    /// The person, the member identifier and the role; none for a device of
    /// the owner.
    pub person: Option<(String, Id, Role)>,
}

impl Label {
    pub fn parse(text: &str) -> Self {
        let lines: Vec<&str> = text.split('\n').collect();
        if let [device, name, id, role] = lines[..] {
            if let (Ok(id), Ok(role)) = (Id::parse_hex(id), Role::parse(role)) {
                return Self {
                    device: device.into(),
                    person: Some((name.into(), id, role)),
                };
            }
        }
        Self {
            device: one_line(text),
            person: None,
        }
    }

    fn text(&self) -> String {
        match &self.person {
            None => self.device.clone(),
            Some((name, id, role)) => {
                format!("{}\n{name}\n{id}\n{}", self.device, role.word())
            }
        }
    }

    /// As the lists show it: the person with the device.
    pub fn shown(&self) -> String {
        match &self.person {
            None => self.device.clone(),
            Some((name, ..)) => format!("{name}: {}", self.device),
        }
    }
}

/// A name without line breaks or other control characters.
pub(crate) fn one_line(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    text.trim().to_string()
}

fn name_of_person(text: &str) -> Result<String> {
    let name = one_line(text);
    if name.is_empty() || name.len() > NAME_BYTES {
        return Err(ArchiveError::invalid(
            "name the person, with at most 200 bytes",
        ));
    }
    Ok(name)
}

/// What an owner device seals into an invitation. It binds the role and the
/// member to the name, so that the service cannot exchange them.
#[derive(Serialize, Deserialize)]
struct Sealed {
    name: String,
    member: String,
    role: String,
}

/// An invitation that this device made. The service gets everything but the
/// secret.
pub struct Invitation {
    pub member: Id,
    pub role: Role,
    pub label: Vec<u8>,
    pub secret: Zeroizing<[u8; 32]>,
    vault: Id,
}

impl Invitation {
    pub fn secret_digest(&self) -> Digest {
        Digest::of(&self.secret[..])
    }

    /// The code that the owner gives to the person.
    pub fn code(&self) -> String {
        format!("share-{}-{}", self.vault, hex::encode(&self.secret[..]))
    }
}

/// The vault and the secret of the code of an invitation. White space from a
/// message does not count.
pub fn parse_code(code: &str) -> Result<(Id, Zeroizing<String>)> {
    let wrong = || ArchiveError::invalid("this is not the code of an invitation");
    let code: Zeroizing<String> =
        Zeroizing::new(code.chars().filter(|c| !c.is_whitespace()).collect());
    let rest = code.strip_prefix("share-").ok_or_else(wrong)?;
    let (vault, secret) = rest.split_once('-').ok_or_else(wrong)?;
    if secret.len() != 64 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(wrong());
    }
    Ok((
        Id::parse_hex(vault).map_err(|_| wrong())?,
        Zeroizing::new(secret.to_ascii_lowercase()),
    ))
}

/// A person as the signed history knows them: every device that ever had a
/// grant with their identifier.
#[derive(Clone, Debug)]
pub struct Person {
    pub member: Id,
    pub name: String,
    pub role: Role,
    /// Each device with its name and whether it has access now.
    pub devices: Vec<(Id, String, bool)>,
}

impl Session {
    /// Makes the invitation of a person. Only an owner device can.
    pub fn invite(&self, name: &str, role: Role) -> Result<Invitation> {
        if self.keys.owner.is_none() {
            return Err(ArchiveError::auth(
                "only a device with full access invites people",
            ));
        }
        let member = Id::random();
        let mut secret = Zeroizing::new([0u8; 32]);
        secret[..16].copy_from_slice(&Id::random().0);
        secret[16..].copy_from_slice(&Id::random().0);
        let sealed = Sealed {
            name: name_of_person(name)?,
            member: member.hex(),
            role: role.word().into(),
        };
        let text = serde_json::to_vec(&sealed).expect("a label");
        Ok(Invitation {
            member,
            role,
            label: crypto::seal(&text, &[&self.keys.catalog.recipient()]),
            secret,
            vault: self.state.vault(),
        })
    }

    /// The name of an invited person. A label that this vault did not seal for
    /// this member with this role is refused.
    pub fn open_invitation(&self, label: &[u8], member: Id, role: Role) -> Result<String> {
        let text = self.open_with_catalog(label, 4096)?;
        let s: Sealed = serde_json::from_slice(&text)
            .map_err(|_| ArchiveError::malformed("the name of an invited person"))?;
        if s.member != member.hex() || s.role != role.word() {
            return Err(ArchiveError::auth(
                "the service names another role or person than the owner invited",
            ));
        }
        Ok(one_line(&s.name))
    }

    /// Approves a device of an invited person, as
    /// [`Session::approve_pairing`], with exactly the capabilities of the role
    /// that the owner gave.
    pub fn approve_member(
        &mut self,
        request: &PairingRequest,
        typed_fingerprint: &str,
        device: &str,
        invitation: (&[u8], Id, Role),
    ) -> Result<Approval> {
        let (label, member, role) = invitation;
        let name = self.open_invitation(label, member, role)?;
        if request.capabilities != role.caps() {
            return Err(ArchiveError::invalid(
                "the device asks for other rights than its person was invited with",
            ));
        }
        let mut device = one_line(device);
        if device.is_empty() {
            device = "device".into();
        }
        let label = Label {
            device,
            person: Some((name, member, role)),
        };
        self.approve_labelled(request, typed_fingerprint, &label.text(), role.caps())
    }

    fn label_of(&self, grant: &Grant) -> Result<Label> {
        let text = self.open_with_catalog(&grant.label, 4096)?;
        Ok(Label::parse(&String::from_utf8_lossy(&text)))
    }

    /// Who this device belongs to: none for a device of the owner.
    pub fn own_person(&self) -> Option<(String, Id, Role)> {
        let me = self.state.device();
        let grants = &self.history.head()?.state.grants;
        let mut mine = grants.values().filter(|g| g.grant.device_id == me);
        mine.find_map(|g| self.label_of(&g.grant).ok()?.person)
    }

    /// The people of the signed history.
    pub fn people(&self) -> Vec<Person> {
        let mut out: BTreeMap<Id, Person> = BTreeMap::new();
        let grants = self.history.head().map(|h| &h.state.grants);
        for g in grants.into_iter().flat_map(|g| g.values()) {
            let Ok(Label {
                device,
                person: Some((name, member, role)),
            }) = self.label_of(&g.grant)
            else {
                continue;
            };
            let p = out.entry(member).or_insert_with(|| Person {
                member,
                name,
                role,
                devices: Vec::new(),
            });
            let now = g.revoked_at.is_none();
            match p.devices.iter_mut().find(|d| d.0 == g.grant.device_id) {
                Some(d) => d.2 |= now,
                None => p.devices.push((g.grant.device_id, device, now)),
            }
        }
        out.into_values().collect()
    }

    /// Revokes every device of a person in one revision and starts a new
    /// access epoch. It returns how many grants ended; none is no error,
    /// because an invited person may have no device yet.
    pub fn remove_person(&mut self, member: Id) -> Result<usize> {
        if self.own_person().is_some_and(|p| p.1 == member) {
            return Err(ArchiveError::invalid("a person does not remove themselves"));
        }
        let mut theirs = Vec::new();
        let grants = self.history.head().map(|h| &h.state.grants);
        for g in grants.into_iter().flat_map(|g| g.values()) {
            if g.revoked_at.is_some() {
                continue;
            }
            // A device that nobody can place is never left out in silence.
            let label = self.label_of(&g.grant).map_err(|_| {
                ArchiveError::invalid(format!(
                    "the name of the device {} cannot be read, so it may belong to this person; remove that device first",
                    g.grant.device_id
                ))
            })?;
            if label.person.is_some_and(|p| p.1 == member) {
                theirs.push(g.grant.device_id);
            }
        }
        if theirs.is_empty() {
            return Ok(0);
        }
        self.revoke(|g| theirs.contains(&g.device_id))
    }

    /// What a person with manage may not do although the format allows it: the
    /// removal of a device of the owner, and everything about the recovery
    /// key. The service refuses the same.
    pub(crate) fn only_people(&self, which: impl Fn(&Grant) -> bool) -> Result<()> {
        if self.own_person().is_none() {
            return Ok(());
        }
        let grants = self.history.head().map(|h| &h.state.grants);
        for g in grants.into_iter().flat_map(|g| g.values()) {
            let of_person = || self.label_of(&g.grant).is_ok_and(|l| l.person.is_some());
            if g.revoked_at.is_none() && which(&g.grant) && !of_person() {
                return Err(ArchiveError::auth(
                    "only the owner of the folder removes a device of the owner",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_come_apart_only_when_they_name_a_person() {
        let id = Id::random();
        let l = Label {
            device: "laptop".into(),
            person: Some(("Ann".into(), id, Role::Contribute)),
        };
        assert_eq!(Label::parse(&l.text()), l);
        assert_eq!(l.shown(), "Ann: laptop");
        for plain in ["laptop", "a\nb", "a\nb\nc\nread", ""] {
            let l = Label::parse(plain);
            assert_eq!(l.person, None);
            assert!(!l.device.contains('\n'));
        }
    }

    #[test]
    fn codes_survive_a_message_and_nothing_else() {
        let (vault, secret) = (Id::random(), "ab".repeat(32));
        let code = format!(" share-{vault}-\n{secret} ");
        let (v, s) = parse_code(&code).unwrap();
        assert_eq!((v, s.as_str()), (vault, secret.as_str()));
        for bad in ["", "share-", "share-ab-cd", &format!("share-{vault}-abcd")] {
            assert!(parse_code(bad).is_err(), "{bad}");
        }
    }
}
