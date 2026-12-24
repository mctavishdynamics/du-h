//! Shared folders in the browser. Each one is a vault of its own with a
//! worker of its own; what is here is about the account, the people of the
//! open vault, and the one secret that seals the devices of this browser in
//! its shared folders.

use base64::Engine;
use drive_archive::{crypto, ArchiveError, Id};
use drive_client::sharing::Role;
use drive_client::{Result, Session};
use drive_remote::{sharing, RemoteStore};
use serde_json::{json, Value};

use crate::connected::Connection;
use crate::{bytes, secret, text, work_factor, B64};

/// Operations of the account and of this browser, which need no vault.
/// `Ok(None)` when the operation is none of them.
pub fn account_op(c: &Connection, op: &str, req: &Value) -> Result<Option<Value>> {
    let shown = |m: &drive_protocol::Membership| json!({ "vaultId": m.vault_id, "role": m.role });
    Ok(Some(match op {
        // The shared folders of the account, also those of other people.
        "memberships" => {
            let list = c.remote().memberships()?;
            let shared: Vec<Value> = list.iter().filter(|m| m.shared).map(shown).collect();
            json!({ "shared": shared })
        }
        "acceptInvitation" => shown(&c.remote().accept_invitation(text(req, "code")?.trim())?),
        "leaveVault" => {
            c.remote().leave(Id::parse_hex(text(req, "vaultId")?)?)?;
            json!({})
        }
        // The secret that seals the shared folders of this browser, sealed
        // with the unlock passphrase.
        "sealRing" => {
            let pass = secret(req, "passphrase")
                .ok_or_else(|| ArchiveError::invalid("the request needs a passphrase"))?;
            let sealed =
                crypto::seal_passphrase(text(req, "secret")?.as_bytes(), pass, work_factor(req));
            json!({ "sealed": B64.encode(sealed) })
        }
        "openRing" => {
            let pass = secret(req, "passphrase")
                .ok_or_else(|| ArchiveError::invalid("the request needs a passphrase"))?;
            let plain = crypto::open_passphrase(&bytes(req, "sealed")?, pass, 1 << 24)?;
            let plain = std::str::from_utf8(&plain)
                .map_err(|_| ArchiveError::malformed("the secret of the shared folders"))?;
            json!({ "secret": plain })
        }
        _ => return Ok(None),
    }))
}

/// Operations on the people of the open vault.
pub fn vault_op(
    s: &mut Session,
    remote: &RemoteStore,
    op: &str,
    req: &Value,
) -> Result<Option<Value>> {
    Ok(Some(match op {
        "people" => sharing::people(s, remote)?,
        // The answer has the code, which nobody can see again.
        "invite" => {
            let i = s.invite(text(req, "name")?, Role::parse(text(req, "role")?)?)?;
            let made = remote.invite(s.state.vault(), &i)?;
            json!({ "code": i.code(), "member": i.member.hex(), "expiresAt": made.expires_at })
        }
        "removePerson" => {
            let member = Id::parse_hex(text(req, "member")?)?;
            json!({ "devices": sharing::remove_person(s, remote, member)? })
        }
        _ => return Ok(None),
    }))
}
