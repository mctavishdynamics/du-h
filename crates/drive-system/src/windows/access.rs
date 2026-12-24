//! Access lists that name this user alone.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    LocalFree, GENERIC_EXECUTE, GENERIC_READ, GENERIC_WRITE, HANDLE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, SDDL_REVISION_1, SE_FILE_OBJECT, TRUSTEE_IS_SID,
};
use windows_sys::Win32::Security::{
    GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
    TokenUser, ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use super::{code, done, from_wide, text, wide};

/// Memory that the system gave and takes back.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call that says to free it so.
        unsafe { LocalFree(self.0) };
    }
}

/// The text of a SID.
pub(crate) fn sid_text(sid: PSID) -> io::Result<String> {
    let mut out = null_mut();
    // SAFETY: the SID is valid by the callers, and the text ends with a zero.
    unsafe {
        done(ConvertSidToStringSidW(sid, &mut out))?;
        let _free = Local(out.cast());
        let len = (0..).take_while(|i| *out.add(*i) != 0).count();
        Ok(from_wide(std::slice::from_raw_parts(out, len)))
    }
}

fn user_of(process: HANDLE) -> io::Result<String> {
    // SAFETY: the buffer is as long as the call is told and aligned for the
    // structure at its start.
    unsafe {
        let mut token = null_mut();
        done(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        let token = OwnedHandle::from_raw_handle(token);
        let mut buf = [0u64; 32];
        let (at, size) = (buf.as_mut_ptr().cast(), size_of_val(&buf) as u32);
        let mut used = 0;
        done(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            at,
            size,
            &mut used,
        ))?;
        sid_text((*at.cast::<TOKEN_USER>()).User.Sid)
    }
}

/// The SID of this user.
pub fn me() -> io::Result<String> {
    // SAFETY: the pseudo handle needs no closing.
    user_of(unsafe { GetCurrentProcess() })
}

/// The SID of the user of a process.
pub fn user_of_process(pid: u32) -> io::Result<String> {
    // SAFETY: the handle is closed by its owner.
    let process = unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(h)
    };
    user_of(process.as_raw_handle())
}

/// A security descriptor made from its text.
pub struct Descriptor(Local);

impl Descriptor {
    pub fn parse(sddl: &str) -> io::Result<Self> {
        let mut out = null_mut();
        let sddl = text(sddl);
        // SAFETY: the text ends with a zero.
        done(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut out,
                null_mut(),
            )
        })?;
        Ok(Self(Local(out)))
    }

    /// Everything for this user, nothing for anybody else, and nothing from
    /// the folder above. `inherit` hands it on to what is in a folder.
    pub fn mine(inherit: bool) -> io::Result<Self> {
        let flags = if inherit { "OICI" } else { "" };
        Self::parse(&format!("D:P(A;{flags};FA;;;{})", me()?))
    }

    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0 .0,
            bInheritHandle: 0,
        }
    }

    fn dacl(&self) -> io::Result<*mut ACL> {
        let (mut there, mut acl, mut by_default) = (0, null_mut(), 0);
        // SAFETY: the descriptor lives as long as this borrow.
        unsafe {
            done(GetSecurityDescriptorDacl(
                self.0 .0,
                &mut there,
                &mut acl,
                &mut by_default,
            ))?;
        }
        Ok(acl)
    }
}

pub(crate) fn create_dir(path: &Path) -> io::Result<()> {
    let d = Descriptor::mine(true)?;
    let path = wide(path)?;
    // SAFETY: the path ends with a zero, and the descriptor lives here.
    done(unsafe { CreateDirectoryW(path.as_ptr(), &d.attributes()) })
}

pub(crate) fn create_new(path: &Path) -> io::Result<File> {
    let d = Descriptor::mine(false)?;
    let path = wide(path)?;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let access = GENERIC_READ | GENERIC_WRITE;
    let how = FILE_ATTRIBUTE_NORMAL;
    // SAFETY: as above; the file owns the handle.
    unsafe {
        let a = d.attributes();
        let h = CreateFileW(
            path.as_ptr(),
            access,
            share,
            &a,
            CREATE_NEW,
            how,
            null_mut(),
        );
        match h == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            true => Err(io::Error::last_os_error()),
            false => Ok(File::from_raw_handle(h)),
        }
    }
}

/// Closes a file or a folder that exists to everybody else.
pub fn only_me(path: &Path) -> io::Result<()> {
    set(path, &Descriptor::mine(path.is_dir())?)
}

/// Gives a file or a folder this list, and nothing from above.
pub fn set(path: &Path, d: &Descriptor) -> io::Result<()> {
    let path = wide(path)?;
    let what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    // SAFETY: the list lives in the descriptor, which outlives the call.
    code(unsafe {
        let (none, acl) = (null_mut(), d.dacl()?);
        SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, what, none, none, acl, null())
    })
}

/// Lets every app container read a program beside those who may already.
pub(crate) fn let_apps_read(path: &Path) -> io::Result<()> {
    const APPS: &str = "S-1-15-2-1";
    if list(path)?.who.iter().any(|w| w == APPS) {
        return Ok(());
    }
    let path = wide(path)?;
    let more = Descriptor::parse(&format!("D:(A;;GRGX;;;{APPS})"))?;
    let (mut old, mut d): (*mut ACL, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    let mut new: *mut ACL = null_mut();
    let (none, what) = (null_mut(), DACL_SECURITY_INFORMATION);
    // SAFETY: each list lies in memory that is freed at the end, and the SID
    // in the descriptor that is made here.
    unsafe {
        let name = path.as_ptr();
        code(GetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            what,
            none,
            none,
            &mut old,
            null_mut(),
            &mut d,
        ))?;
        let _old = Local(d);
        let mut ace = null_mut();
        done(GetAce(more.dacl()?, 0, &mut ace))?;
        let mut e: EXPLICIT_ACCESS_W = std::mem::zeroed();
        e.grfAccessPermissions = GENERIC_READ | GENERIC_EXECUTE;
        e.grfAccessMode = GRANT_ACCESS;
        e.Trustee.TrusteeForm = TRUSTEE_IS_SID;
        e.Trustee.ptstrName = (&raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
        code(SetEntriesInAclW(1, &e, old, &mut new))?;
        let _new = Local(new.cast());
        code(SetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            what,
            null_mut(),
            null_mut(),
            new,
            null(),
        ))
    }
}

/// Who may do something with a file.
#[derive(Debug)]
pub struct List {
    /// It takes nothing over from the folder above.
    pub protected: bool,
    pub who: Vec<String>,
}

pub fn list(path: &Path) -> io::Result<List> {
    let path = wide(path)?;
    let (mut acl, mut d): (*mut ACL, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    // SAFETY: the list lies in the descriptor, which is freed at the end.
    unsafe {
        let (none, all) = (null_mut(), &mut acl);
        let what = DACL_SECURITY_INFORMATION;
        code(GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            what,
            none,
            none,
            all,
            null_mut(),
            &mut d,
        ))?;
        let _free = Local(d);
        let (mut control, mut revision) = (0, 0);
        done(GetSecurityDescriptorControl(d, &mut control, &mut revision))?;
        if acl.is_null() {
            // No list at all lets everybody in.
            return Ok(List {
                protected: false,
                who: vec!["S-1-1-0".into()],
            });
        }
        let mut who = Vec::new();
        for i in 0..u32::from((*acl).AceCount) {
            let mut ace = null_mut();
            done(GetAce(acl, i, &mut ace))?;
            let sid = &raw const (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart;
            who.push(sid_text(sid.cast_mut().cast())?);
        }
        who.sort();
        who.dedup();
        Ok(List {
            protected: control & SE_DACL_PROTECTED != 0,
            who,
        })
    }
}
