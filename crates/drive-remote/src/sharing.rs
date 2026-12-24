//! The people of a shared folder at the service. The service keeps a list as
//! a second line; who may do what is in the signed grants.

use drive_archive::{ArchiveError, Id};
use drive_client::sharing::{parse_code, Invitation, Role};
use drive_client::{Result, Session};
use drive_protocol as wire;
use serde_json::{json, Value};

use crate::{closed, deliver_approval, pairing_request, Failure, RemoteStore};

impl RemoteStore {
    /// The vaults that the account owns or is a member of.
    pub fn memberships(&self) -> Result<Vec<wire::Membership>> {
        let m: wire::Memberships = self
            .retrying(|| self.send("GET", &Self::path("/memberships"), &[]))
            .map_err(Failure::into_error)?;
        Ok(m.vaults)
    }

    /// Makes this account a member, with the code that the owner gave.
    pub fn accept_invitation(&self, code: &str) -> Result<wire::Membership> {
        let (vault, secret) = parse_code(code)?;
        let req = wire::AcceptInvitation {
            vault_id: vault.hex(),
            secret: secret.to_string(),
        };
        self.retrying(|| self.json("POST", &Self::path("/invitations/accept"), &req))
            .map_err(|e: Failure| match &e {
                Failure::Problem(p) if p.code == "notFound" => ArchiveError::missing(
                    "the invitation is wrong, was used or has ended; ask the owner for a new one",
                ),
                _ => e.into_error(),
            })
    }

    /// Gives up the membership of this account.
    pub fn leave(&self, vault: Id) -> Result<()> {
        let path = Self::path(&format!("/vaults/{vault}/leave"));
        self.retrying(|| self.json::<wire::MemberRemoved>("POST", &path, &json!({})))
            .map(|_| ())
            .map_err(Failure::into_error)
    }

    pub fn members(&self, vault: Id) -> Result<wire::Members> {
        let path = Self::path(&format!("/vaults/{vault}/members"));
        self.retrying(|| self.send("GET", &path, &[]))
            .map_err(Failure::into_error)
    }

    pub fn invite(&self, vault: Id, i: &Invitation) -> Result<wire::Invited> {
        let req = wire::InviteMember {
            member_id: i.member.hex(),
            role: i.role.word().into(),
            label: i.label.clone(),
            secret_digest: i.secret_digest().hex(),
        };
        let path = Self::path(&format!("/vaults/{vault}/members"));
        self.retrying(|| self.json("POST", &path, &req))
            .map_err(Failure::into_error)
    }

    pub fn end_membership(&self, vault: Id, member: Id) -> Result<String> {
        let path = Self::path(&format!("/vaults/{vault}/members/{member}/remove"));
        self.retrying(|| self.json::<wire::MemberRemoved>("POST", &path, &json!({})))
            .map(|r| r.state)
            .map_err(Failure::into_error)
    }
}

fn member_of(m: &wire::MemberInfo) -> Result<(Id, Role)> {
    Ok((Id::parse_hex(&m.member_id)?, Role::parse(&m.role)?))
}

/// Approves the request of a device in a shared folder. The name and the role
/// come from the invitation that an owner device sealed.
pub fn approve_member(
    s: &mut Session,
    remote: &RemoteStore,
    request: Id,
    code: &str,
    device: &str,
) -> Result<Id> {
    let info = remote.get_pairing(request)?;
    if info.state != "pending" {
        return Err(closed(&info.state));
    }
    let asked = pairing_request(&info)?;
    let member = info
        .member
        .as_deref()
        .ok_or_else(|| ArchiveError::invalid("this is a device of the owner"))?;
    let list = remote.members(s.state.vault())?.members;
    let m = list
        .iter()
        .find(|m| m.member_id == member && m.state == "active")
        .ok_or_else(|| ArchiveError::missing("the person is no longer a member"))?;
    let (id, role) = member_of(m)?;
    let approval = s.approve_member(&asked, code, device, (&m.label, id, role))?;
    deliver_approval(s, remote, &asked, &approval)?;
    Ok(approval.grant_id)
}

/// Removes a person: first the signed revocation of every device, which is
/// what counts, and then the membership at the service.
pub fn remove_person(s: &mut Session, remote: &RemoteStore, member: Id) -> Result<usize> {
    let ended = s.remove_person(member)?;
    remote
        .end_membership(s.state.vault(), member)
        .map_err(|e| {
            ArchiveError::access(format!(
                "every device of the person is removed, but the service did not end the membership ({}); remove the person again",
                e.message
            ))
        })?;
    Ok(ended)
}

/// Who has access: the people of the signed history with those that the
/// service lists. `differs` marks what the two do not agree on: the devices
/// of a person who left still have to be removed.
pub fn people(s: &Session, remote: &RemoteStore) -> Result<Value> {
    let list = remote.members(s.state.vault())?;
    let mut signed = s.people();
    let mut out = Vec::new();
    for m in &list.members {
        let Ok((id, role)) = member_of(m) else {
            continue;
        };
        let known = signed.iter().position(|p| p.member == id);
        let known = known.map(|i| signed.remove(i));
        let devices = known.as_ref().map(|p| p.devices.as_slice()).unwrap_or(&[]);
        let has_access = devices.iter().any(|d| d.2);
        let ended = matches!(m.state.as_str(), "removed" | "left" | "expired");
        if ended && !has_access && m.state != "expired" {
            continue;
        }
        let name = match &known {
            Some(p) => Ok(p.name.clone()),
            None => s.open_invitation(&m.label, id, role),
        };
        out.push(json!({
            "member": m.member_id,
            "name": name.as_ref().ok(),
            "problem": name.as_ref().err().map(|e| &e.message),
            // What a grant signed counts before what the service says.
            "role": known.as_ref().map_or(role, |p| p.role).word(),
            "state": m.state, "expiresAt": m.expires_at, "me": m.me,
            "devices": devices.iter().filter(|d| d.2).map(|d| json!({
                "device": d.0.hex(), "label": d.1,
            })).collect::<Vec<_>>(),
            "mustRemove": ended && has_access,
        }));
    }
    // A person with access whom the service does not list.
    for p in signed.iter().filter(|p| p.devices.iter().any(|d| d.2)) {
        out.push(json!({
            "member": p.member.hex(), "name": p.name, "role": p.role.word(),
            "state": "unlisted", "me": false,
            "devices": p.devices.iter().filter(|d| d.2).map(|d| json!({
                "device": d.0.hex(), "label": d.1,
            })).collect::<Vec<_>>(),
            "mustRemove": true,
        }));
    }
    let me = s.own_person();
    Ok(json!({
        "shared": list.shared,
        "people": out,
        "role": me.as_ref().map_or("owner", |p| p.2.word()),
    }))
}
