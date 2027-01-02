#![allow(unsafe_code)]

use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use stardust_core::Problem;
use stardust_system::meter::job;
use tokio::fs::File as TokioFile;
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
            ERROR_PATH_NOT_FOUND, ERROR_PIPE_CONNECTED, GENERIC_WRITE, GetLastError, HANDLE,
            HANDLE_FLAG_INHERIT, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation,
            WAIT_OBJECT_0,
        },
        Security::Isolation::{
            CreateAppContainerProfile, DeleteAppContainerProfile,
            DeriveAppContainerSidFromAppContainerName,
        },
        Security::{
            ACCESS_ALLOWED_ACE, ACCESS_DENIED_ACE, ACE_FLAGS, ACE_HEADER, ACL,
            ACL_SIZE_INFORMATION, AclSizeInformation,
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                ConvertStringSidToSidW, DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS,
                GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetEntriesInAclW,
                SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
            },
            CONTAINER_INHERIT_ACE, CreateWellKnownSid, DACL_SECURITY_INFORMATION, DeleteAce,
            EqualSid, FreeSid, GetAce, GetAclInformation, GetTokenInformation, OBJECT_INHERIT_ACE,
            OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
            SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
            WinCapabilityInternetClientServerSid, WinCapabilityInternetClientSid,
        },
        Storage::FileSystem::{
            CreateFileW, DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED,
            FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
            FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, FindClose, FindFirstFileW,
            GetFileAttributesW, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
            PIPE_ACCESS_OUTBOUND, ReadFile, WIN32_FIND_DATAW, WriteFile,
        },
        System::{
            IO::{
                CancelIoEx, CreateIoCompletionPort, DeviceIoControl, GetOverlappedResult,
                GetQueuedCompletionStatus, OVERLAPPED, PostQueuedCompletionStatus,
            },
            Ioctl::FSCTL_SET_REPARSE_POINT,
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
                JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS,
                JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
                JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
                JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_UI_RESTRICTIONS,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectAssociateCompletionPortInformation,
                JobObjectBasicProcessIdList, JobObjectBasicUIRestrictions,
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
                SetInformationJobObject, TerminateJobObject,
            },
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW,
                CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
                GetCurrentProcess, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
                LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, OpenProcessToken,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, ResumeThread, STARTF_USESTDHANDLES,
                STARTUPINFOEXW, SetEvent, TerminateProcess, UpdateProcThreadAttribute,
                WaitForMultipleObjects, WaitForSingleObject,
            },
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

use super::super::{
    Quota, Stream,
    win_plan::{AclAccess, build_junction_reparse_buffer},
};
use crate::problem::Because;

const SE_GROUP_ENABLED: u32 = 0x0000_0004;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const STILL_ACTIVE: u32 = 259;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const JOB_MSG_ACTIVE_PROCESS_LIMIT: u32 = 3;
const JOB_MSG_PROCESS_MEMORY_LIMIT: u32 = 9;
const JOB_MSG_JOB_MEMORY_LIMIT: u32 = 10;
const LAST_BREATH: Duration = Duration::from_secs(5);
const MOST_MEMBERS: usize = 4096;

static ACL_LOCK: Mutex<()> = Mutex::new(());
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetAccess {
    None,
    ClientOnly,
    ClientAndLocalServer,
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn check_no_reparse_point(path: &Path) -> Result<()> {
    let w = wide(path.as_os_str());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        let err = unsafe { GetLastError() };
        if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        return Err(Problem::BadSandboxPath { path: path.into() }.into());
    }
    ensure!(
        attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        Problem::BadSandboxPath { path: path.into() }
    );
    Ok(())
}

pub fn is_junction(path: &Path) -> bool {
    let linked = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    if !linked {
        return false;
    }
    let w = wide(path.as_os_str());
    let mut found = WIN32_FIND_DATAW::default();
    let Ok(search) = (unsafe { FindFirstFileW(PCWSTR(w.as_ptr()), &mut found) }) else {
        return true;
    };
    unsafe {
        let _ = FindClose(search);
    }
    found.dwReserved0 != IO_REPARSE_TAG_SYMLINK
}

pub fn create_junction(link: &Path, target: &Path) -> Result<()> {
    let buffer = build_junction_reparse_buffer(target)?;
    fs::create_dir(link).because(Problem::SandboxFiles)?;
    let w_link = wide(link.as_os_str());
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w_link.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    let handle = match handle {
        Ok(h) => h,
        Err(err) => {
            let _ = fs::remove_dir(link);
            return Err(err).because(Problem::SandboxFiles);
        }
    };
    let mut returned: u32 = 0;
    let res = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            Some(buffer.as_ptr().cast()),
            buffer.len() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if let Err(err) = res {
        let _ = fs::remove_dir(link);
        return Err(err).because(Problem::SandboxFiles);
    }
    Ok(())
}

pub fn is_owned_by_current_user(path: &Path) -> Result<bool> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .because(Problem::SandboxAcl { path: path.into() })?;

    let mut needed: u32 = 0;
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        unsafe {
            let _ = CloseHandle(token);
        }
        return Ok(false);
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), needed, &mut needed)
    };
    unsafe {
        let _ = CloseHandle(token);
    }
    if ok.is_err() {
        return Ok(false);
    }
    let user_sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };

    let w_path = wide(path.as_os_str());
    let mut owner_sid = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let err = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(w_path.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner_sid),
            None,
            None,
            None,
            &mut sd,
        )
    };
    if err.is_err() {
        if !sd.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(sd.0)));
            }
        }
        return Ok(false);
    }
    let same = unsafe { EqualSid(owner_sid, user_sid) }.is_ok();
    if !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    Ok(same)
}

pub struct AppContainer {
    name: String,
    sid: PSID,
    sid_string: String,
}

unsafe impl Send for AppContainer {}
unsafe impl Sync for AppContainer {}

impl AppContainer {
    pub fn create(name: &str) -> Result<Self> {
        let w_name = wide_str(name);
        let w_display = wide_str("Stardust Sandbox");
        let w_desc = wide_str("Stardust isolated execution container");
        let sid = match unsafe {
            CreateAppContainerProfile(
                PCWSTR(w_name.as_ptr()),
                PCWSTR(w_display.as_ptr()),
                PCWSTR(w_desc.as_ptr()),
                None,
            )
        } {
            Ok(sid) => sid,
            Err(err) => {
                let already = windows::core::HRESULT::from_win32(ERROR_ALREADY_EXISTS.0);
                if err.code() == already {
                    unsafe { DeriveAppContainerSidFromAppContainerName(PCWSTR(w_name.as_ptr())) }
                        .because(Problem::SandboxContainer)?
                } else {
                    return Err(err).because(Problem::SandboxContainer);
                }
            }
        };
        let sid_string = sid_to_string(sid).because(Problem::SandboxContainer)?;
        Ok(Self { name: name.to_owned(), sid, sid_string })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn sid_string(&self) -> &str {
        &self.sid_string
    }

    pub fn sid_ptr(&self) -> PSID {
        self.sid
    }

    pub fn delete_profile(name: &str) {
        let w_name = wide_str(name);
        let _ = unsafe { DeleteAppContainerProfile(PCWSTR(w_name.as_ptr())) };
    }
}

impl Drop for AppContainer {
    fn drop(&mut self) {
        if !self.sid.0.is_null() {
            unsafe {
                let _ = FreeSid(self.sid);
            }
            self.sid = PSID::default();
        }
    }
}

fn sid_to_string(sid: PSID) -> Result<String> {
    let mut raw = PWSTR::null();
    unsafe { ConvertSidToStringSidW(sid, &mut raw) }?;
    let text = unsafe { raw.to_string() }?;
    unsafe {
        let _ = LocalFree(Some(HLOCAL(raw.0 as _)));
    }
    Ok(text)
}

pub fn apply_acl(path: &Path, sid: PSID, access: AclAccess, inherit: bool) -> Result<()> {
    let _guard = ACL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let w_path = wide(path.as_os_str());
    let mut old_dacl: *mut ACL = ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let err = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(w_path.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_dacl),
            None,
            &mut sd,
        )
    };
    ensure!(err.is_ok(), Problem::SandboxAcl { path: path.into() });

    let (mode, mask) = match access {
        AclAccess::TraverseOnly => (GRANT_ACCESS, FILE_TRAVERSE.0 | FILE_READ_ATTRIBUTES.0),
        AclAccess::ReadOnly => (GRANT_ACCESS, FILE_GENERIC_READ.0),
        AclAccess::ReadExecute => (GRANT_ACCESS, FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0),
        AclAccess::ReadWrite => (
            GRANT_ACCESS,
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | FILE_GENERIC_EXECUTE.0 | DELETE.0,
        ),
        AclAccess::DenyWrite => (
            DENY_ACCESS,
            FILE_WRITE_DATA.0
                | FILE_APPEND_DATA.0
                | FILE_WRITE_EA.0
                | FILE_WRITE_ATTRIBUTES.0
                | FILE_DELETE_CHILD.0
                | DELETE.0,
        ),
        AclAccess::DenyDeleteRename => (DENY_ACCESS, DELETE.0),
        AclAccess::DenyDeleteChild => (DENY_ACCESS, FILE_DELETE_CHILD.0),
    };
    let inheritance =
        if inherit { CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE } else { ACE_FLAGS(0) };
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: Default::default(),
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: PWSTR(sid.0 as *mut u16),
        },
    };
    let mut new_dacl: *mut ACL = ptr::null_mut();
    let set_err = unsafe { SetEntriesInAclW(Some(&[ea]), Some(old_dacl), &mut new_dacl) };
    let apply_res = if set_err.is_ok() {
        let mut w_mut = w_path;
        let res = unsafe {
            SetNamedSecurityInfoW(
                PWSTR(w_mut.as_mut_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(new_dacl),
                None,
            )
        };
        unsafe {
            let _ = LocalFree(Some(HLOCAL(new_dacl as _)));
        }
        res.is_ok()
    } else {
        false
    };
    if !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    ensure!(apply_res, Problem::SandboxAcl { path: path.into() });
    Ok(())
}

pub fn apply_acl_sid_string(
    path: &Path,
    sid_string: &str,
    access: AclAccess,
    inherit: bool,
) -> Result<()> {
    let w_sid = wide_str(sid_string);
    let mut sid = PSID::default();
    unsafe { ConvertStringSidToSidW(PCWSTR(w_sid.as_ptr()), &mut sid) }
        .because(Problem::SandboxAcl { path: path.into() })?;
    let res = apply_acl(path, sid, access, inherit);
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sid.0)));
    }
    res
}

pub fn revert_acl(path: &Path, sid_string: &str) -> Result<()> {
    let _guard = ACL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match path.try_exists() {
        Ok(false) => return Ok(()),
        Ok(true) => {}
        Err(_) => return Err(Problem::SandboxAclRevert { path: path.into() }.into()),
    }
    let w_sid = wide_str(sid_string);
    let mut sid = PSID::default();
    unsafe { ConvertStringSidToSidW(PCWSTR(w_sid.as_ptr()), &mut sid) }
        .because(Problem::SandboxAclRevert { path: path.into() })?;

    let w_path = wide(path.as_os_str());
    let mut old_dacl: *mut ACL = ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let get_err = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(w_path.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_dacl),
            None,
            &mut sd,
        )
    };
    let mut ok = false;
    if get_err.is_ok() {
        if old_dacl.is_null() {
            ok = true;
        } else {
            let mut info = ACL_SIZE_INFORMATION::default();
            let got_info = unsafe {
                GetAclInformation(
                    old_dacl,
                    (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                )
            };
            if got_info.is_ok() {
                let mut changed = false;
                let mut walk_ok = true;
                for idx in (0..info.AceCount).rev() {
                    let mut ace_ptr = ptr::null_mut();
                    if unsafe { GetAce(old_dacl, idx, &mut ace_ptr) }.is_err() {
                        walk_ok = false;
                        break;
                    }
                    let header = unsafe { *(ace_ptr as *const ACE_HEADER) };
                    let ace_sid = match header.AceType {
                        ACCESS_ALLOWED_ACE_TYPE => {
                            let ace = ace_ptr as *const ACCESS_ALLOWED_ACE;
                            Some(PSID(unsafe { (&raw const (*ace).SidStart).cast_mut().cast() }))
                        }
                        ACCESS_DENIED_ACE_TYPE => {
                            let ace = ace_ptr as *const ACCESS_DENIED_ACE;
                            Some(PSID(unsafe { (&raw const (*ace).SidStart).cast_mut().cast() }))
                        }
                        _ => None,
                    };
                    if let Some(ace_sid) = ace_sid
                        && unsafe { EqualSid(ace_sid, sid) }.is_ok()
                    {
                        if unsafe { DeleteAce(old_dacl, idx) }.is_err() {
                            walk_ok = false;
                            break;
                        }
                        changed = true;
                    }
                }
                if walk_ok {
                    if changed {
                        let mut w_mut = w_path;
                        let res = unsafe {
                            SetNamedSecurityInfoW(
                                PWSTR(w_mut.as_mut_ptr()),
                                SE_FILE_OBJECT,
                                DACL_SECURITY_INFORMATION,
                                None,
                                None,
                                Some(old_dacl),
                                None,
                            )
                        };
                        ok = res.is_ok();
                    } else {
                        ok = true;
                    }
                }
            }
        }
        if !sd.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(sd.0)));
            }
        }
    }
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sid.0)));
    }
    ensure!(ok, Problem::SandboxAclRevert { path: path.into() });
    Ok(())
}

pub struct StopEvent(HANDLE);

unsafe impl Send for StopEvent {}
unsafe impl Sync for StopEvent {}

impl StopEvent {
    pub fn new() -> Result<Self> {
        let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .because(Problem::SandboxFailed)?;
        Ok(Self(handle))
    }

    pub fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for StopEvent {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = INVALID_HANDLE_VALUE;
        }
    }
}

pub fn create_restricted_named_pipe(
    pipe_name: &str,
    sddl: &str,
    outbound: bool,
) -> Result<OwnedHandle> {
    let w_name = wide_str(pipe_name);
    let w_sddl = wide_str(sddl);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(w_sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .because(Problem::SandboxContainer)?;

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    let open_mode = if outbound {
        PIPE_ACCESS_OUTBOUND | FILE_FLAG_OVERLAPPED
    } else {
        PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED
    };
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(w_name.as_ptr()),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            65536,
            65536,
            0,
            Some(&sa),
        )
    };
    if !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    ensure!(!handle.is_invalid(), Problem::SandboxFailed);
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

fn finish_overlapped(
    raw: HANDLE,
    ov: &mut OVERLAPPED,
    stop: &StopEvent,
    timeout_ms: u32,
) -> Result<u32> {
    let handles = [ov.hEvent, stop.raw()];
    let wait = unsafe { WaitForMultipleObjects(&handles, false, timeout_ms) };
    if wait == WAIT_OBJECT_0 {
        let mut transferred = 0u32;
        let res = unsafe { GetOverlappedResult(raw, ov, &mut transferred, false) };
        res.because(Problem::SandboxFailed)?;
        return Ok(transferred);
    }
    let _ = unsafe { CancelIoEx(raw, Some(ov)) };
    let mut transferred = 0u32;
    let _ = unsafe { GetOverlappedResult(raw, ov, &mut transferred, true) };
    Err(Problem::SandboxFailed.into())
}

pub fn connect_named_pipe_cancellable(
    handle: &OwnedHandle,
    stop: &StopEvent,
    timeout_ms: u32,
) -> Result<()> {
    let raw = HANDLE(handle.as_raw_handle());
    let io_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .because(Problem::SandboxFailed)?;
    let mut ov = OVERLAPPED { hEvent: io_event, ..Default::default() };
    let res = match unsafe { ConnectNamedPipe(raw, Some(&mut ov)) } {
        Ok(()) => Ok(()),
        Err(err) if err.code() == windows::core::HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) => {
            Ok(())
        }
        Err(err) if err.code() == windows::core::HRESULT::from_win32(ERROR_IO_PENDING.0) => {
            finish_overlapped(raw, &mut ov, stop, timeout_ms).map(|_| ())
        }
        Err(err) => Err(err).because(Problem::SandboxFailed),
    };
    unsafe {
        let _ = CloseHandle(io_event);
    }
    res
}

pub fn pipe_write_all_cancellable(
    handle: &OwnedHandle,
    mut data: &[u8],
    stop: &StopEvent,
) -> Result<()> {
    let raw = HANDLE(handle.as_raw_handle());
    let io_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .because(Problem::SandboxFailed)?;
    let mut res = Ok(());
    while !data.is_empty() {
        let mut ov = OVERLAPPED { hEvent: io_event, ..Default::default() };
        let mut written = 0u32;
        let step = match unsafe { WriteFile(raw, Some(data), Some(&mut written), Some(&mut ov)) } {
            Ok(()) => Ok(written as usize),
            Err(err) if err.code() == windows::core::HRESULT::from_win32(ERROR_IO_PENDING.0) => {
                finish_overlapped(raw, &mut ov, stop, INFINITE).map(|n| n as usize)
            }
            Err(err) => Err(err).because(Problem::SandboxFailed),
        };
        match step {
            Ok(0) => {
                res = Err(Problem::SandboxFailed.into());
                break;
            }
            Ok(n) => data = &data[n..],
            Err(err) => {
                res = Err(err);
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(io_event);
    }
    res
}

pub fn pipe_read_cancellable(
    handle: &OwnedHandle,
    buf: &mut [u8],
    stop: &StopEvent,
) -> Result<usize> {
    let raw = HANDLE(handle.as_raw_handle());
    let io_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .because(Problem::SandboxFailed)?;
    let mut ov = OVERLAPPED { hEvent: io_event, ..Default::default() };
    let mut read = 0u32;
    let res = match unsafe { ReadFile(raw, Some(buf), Some(&mut read), Some(&mut ov)) } {
        Ok(()) => Ok(read as usize),
        Err(err) if err.code() == windows::core::HRESULT::from_win32(ERROR_IO_PENDING.0) => {
            finish_overlapped(raw, &mut ov, stop, INFINITE).map(|n| n as usize)
        }
        Err(_) => Ok(0),
    };
    unsafe {
        let _ = CloseHandle(io_event);
    }
    res
}

struct SendHandle(HANDLE);
unsafe impl Send for SendHandle {}

pub struct JobObject {
    handle: HANDLE,
    iocp: HANDLE,
    hit_memory: Arc<AtomicBool>,
    hit_tasks: Arc<AtomicBool>,
    monitor: Option<JoinHandle<()>>,
}

unsafe impl Send for JobObject {}
unsafe impl Sync for JobObject {}

fn new_job() -> windows::core::Result<HANDLE> {
    for name in job(std::process::id()) {
        let Ok(handle) = (unsafe { CreateJobObjectW(None, &HSTRING::from(name)) }) else {
            continue;
        };
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            return Ok(handle);
        }
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
    unsafe { CreateJobObjectW(None, PCWSTR::null()) }
}

impl JobObject {
    pub fn create(quota: Quota, extra_tasks: u32) -> Result<Self> {
        let handle = new_job().because(Problem::SandboxJob)?;
        let memory_limit = (quota.memory_mb as usize).saturating_mul(1024 * 1024);
        let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        ext.JobMemoryLimit = memory_limit;
        ext.BasicLimitInformation.ActiveProcessLimit =
            quota.max_tasks.max(1).saturating_add(extra_tasks);
        let set_ext = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&ext as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if let Err(err) = set_ext {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(err).because(Problem::SandboxJob);
        }

        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                | JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_EXITWINDOWS
                | JOB_OBJECT_UILIMIT_GLOBALATOMS
                | JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
        };
        let set_ui = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectBasicUIRestrictions,
                (&ui as *const JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
            )
        };
        if let Err(err) = set_ui {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(err).because(Problem::SandboxJob);
        }

        let iocp = match unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1) } {
            Ok(port) => port,
            Err(err) => {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(err).because(Problem::SandboxJob);
            }
        };
        let assoc = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: std::ptr::dangling_mut::<std::ffi::c_void>(),
            CompletionPort: iocp,
        };
        let set_port = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectAssociateCompletionPortInformation,
                (&assoc as *const JOBOBJECT_ASSOCIATE_COMPLETION_PORT).cast(),
                std::mem::size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
            )
        };
        if let Err(err) = set_port {
            unsafe {
                let _ = CloseHandle(iocp);
                let _ = CloseHandle(handle);
            }
            return Err(err).because(Problem::SandboxJob);
        }

        let hit_memory = Arc::new(AtomicBool::new(false));
        let hit_tasks = Arc::new(AtomicBool::new(false));
        let mem_bg = Arc::clone(&hit_memory);
        let tasks_bg = Arc::clone(&hit_tasks);
        let iocp_bg = SendHandle(iocp);
        let monitor = std::thread::Builder::new()
            .name("stardust-job-iocp".into())
            .spawn(move || {
                let port = iocp_bg;
                loop {
                    let mut msg = 0u32;
                    let mut key = 0usize;
                    let mut overlapped: *mut OVERLAPPED = ptr::null_mut();
                    let ok = unsafe {
                        GetQueuedCompletionStatus(
                            port.0,
                            &mut msg,
                            &mut key,
                            &mut overlapped,
                            INFINITE,
                        )
                    };
                    if ok.is_err() || key == 0 {
                        break;
                    }
                    if msg == JOB_MSG_JOB_MEMORY_LIMIT || msg == JOB_MSG_PROCESS_MEMORY_LIMIT {
                        mem_bg.store(true, Ordering::Release);
                    } else if msg == JOB_MSG_ACTIVE_PROCESS_LIMIT {
                        tasks_bg.store(true, Ordering::Release);
                    }
                }
            })
            .ok();

        Ok(Self { handle, iocp, hit_memory, hit_tasks, monitor })
    }

    pub fn assign(&self, process: HANDLE) -> Result<()> {
        unsafe { AssignProcessToJobObject(self.handle, process) }.because(Problem::SandboxJob)
    }

    pub fn terminate(&self) {
        let started = Instant::now();
        loop {
            let members = self.members();
            unsafe {
                let _ = TerminateJobObject(self.handle, 1);
            }
            for member in &members {
                let left = LAST_BREATH.saturating_sub(started.elapsed());
                unsafe { WaitForSingleObject(member.0, left.as_millis() as u32) };
            }
            if members.is_empty() || started.elapsed() >= LAST_BREATH {
                return;
            }
        }
    }

    fn members(&self) -> Vec<ProcessHandle> {
        const HEAD: usize = 8 / size_of::<usize>();
        let mut list = vec![0usize; HEAD + MOST_MEMBERS];
        let size = size_of_val(&list[..]) as u32;
        let class = JobObjectBasicProcessIdList;
        let into = list.as_mut_ptr().cast();
        let _ = unsafe { QueryInformationJobObject(Some(self.handle), class, into, size, None) };
        let pids = list[HEAD..].iter().take_while(|pid| **pid != 0);
        let open = |pid: &usize| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, *pid as u32) };
        pids.filter_map(|pid| open(pid).ok().map(ProcessHandle)).collect()
    }

    pub fn hit_memory_limit(&self) -> bool {
        self.hit_memory.load(Ordering::Acquire)
    }

    pub fn hit_task_limit(&self) -> bool {
        self.hit_tasks.load(Ordering::Acquire)
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        if !self.iocp.is_invalid() {
            unsafe {
                let _ = PostQueuedCompletionStatus(self.iocp, 0, 0, None);
            }
            if let Some(monitor) = self.monitor.take() {
                let _ = monitor.join();
            }
            unsafe {
                let _ = CloseHandle(self.iocp);
            }
            self.iocp = INVALID_HANDLE_VALUE;
        }
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = INVALID_HANDLE_VALUE;
        }
    }
}

pub struct ProcessHandle(HANDLE);

unsafe impl Send for ProcessHandle {}
unsafe impl Sync for ProcessHandle {}

impl ProcessHandle {
    pub fn wait_exit(&self) -> Result<Option<i32>> {
        let wait = unsafe { WaitForSingleObject(self.0, INFINITE) };
        ensure!(wait == WAIT_OBJECT_0, Problem::SandboxFailed);
        let mut code = STILL_ACTIVE;
        unsafe { GetExitCodeProcess(self.0, &mut code) }.because(Problem::SandboxFailed)?;
        Ok(Some(code as i32))
    }

    pub fn terminate(&self) {
        unsafe {
            let _ = TerminateProcess(self.0, 1);
        }
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = INVALID_HANDLE_VALUE;
        }
    }
}

pub struct ChildIo {
    pub stdin: Option<TokioFile>,
    pub stdout: Option<TokioFile>,
    pub stderr: Option<TokioFile>,
}

pub struct Spawned {
    pub process: ProcessHandle,
    pub io: ChildIo,
}

fn open_nul(write: bool) -> Result<OwnedHandle> {
    let file =
        OpenOptions::new().read(!write).write(write).open("NUL").because(Problem::SandboxFailed)?;
    Ok(OwnedHandle::from(file))
}

fn set_inheritable(handle: &OwnedHandle, inherit: bool) -> Result<HANDLE> {
    let raw = HANDLE(handle.as_raw_handle());
    let flags = if inherit { HANDLE_FLAG_INHERIT } else { Default::default() };
    unsafe { SetHandleInformation(raw, HANDLE_FLAG_INHERIT.0, flags) }
        .because(Problem::SandboxFailed)?;
    Ok(raw)
}

fn prepare_stdin(stream: Stream) -> Result<(OwnedHandle, Option<TokioFile>)> {
    match stream {
        Stream::Null => Ok((open_nul(false)?, None)),
        Stream::Piped => {
            let (reader, writer) = std::io::pipe().because(Problem::SandboxFailed)?;
            let parent = TokioFile::from_std(fs::File::from(OwnedHandle::from(writer)));
            Ok((OwnedHandle::from(reader), Some(parent)))
        }
        Stream::Writer(_) => Err(Problem::SandboxFailed.into()),
    }
}

fn prepare_output(stream: Stream) -> Result<(OwnedHandle, Option<TokioFile>)> {
    match stream {
        Stream::Null => Ok((open_nul(true)?, None)),
        Stream::Piped => {
            let (reader, writer) = std::io::pipe().because(Problem::SandboxFailed)?;
            let parent = TokioFile::from_std(fs::File::from(OwnedHandle::from(reader)));
            Ok((OwnedHandle::from(writer), Some(parent)))
        }
        Stream::Writer(writer) => Ok((OwnedHandle::from(writer), None)),
    }
}

pub struct SpawnSpec<'a> {
    pub app: &'a Path,
    pub command_line: &'a str,
    pub cwd: &'a Path,
    pub env_block: &'a [u16],
    pub container: &'a AppContainer,
    pub job: &'a JobObject,
    pub net: NetAccess,
}

pub fn spawn_in_appcontainer(
    spec: &SpawnSpec<'_>,
    stdin: Stream,
    stdout: Stream,
    stderr: Stream,
) -> Result<Spawned> {
    let (child_in, parent_in) = prepare_stdin(stdin)?;
    let (child_out, parent_out) = prepare_output(stdout)?;
    let (child_err, parent_err) = prepare_output(stderr)?;

    let mut cap_sid_buf = [0u8; 68];
    let mut cap_sid_size = cap_sid_buf.len() as u32;
    let mut cap_attr;
    let mut sec_caps = SECURITY_CAPABILITIES {
        AppContainerSid: spec.container.sid_ptr(),
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let cap_kind = match spec.net {
        NetAccess::None => None,
        NetAccess::ClientOnly => Some(WinCapabilityInternetClientSid),
        NetAccess::ClientAndLocalServer => Some(WinCapabilityInternetClientServerSid),
    };
    if let Some(kind) = cap_kind {
        let cap_psid = PSID(cap_sid_buf.as_mut_ptr().cast());
        unsafe { CreateWellKnownSid(kind, None, Some(cap_psid), &mut cap_sid_size) }
            .because(Problem::SandboxContainer)?;
        cap_attr = SID_AND_ATTRIBUTES { Sid: cap_psid, Attributes: SE_GROUP_ENABLED };
        sec_caps.Capabilities = &mut cap_attr;
        sec_caps.CapabilityCount = 1;
    }

    let w_app = wide(spec.app.as_os_str());
    let mut w_cmd = wide_str(spec.command_line);
    let w_cwd = wide(spec.cwd.as_os_str());
    let mut pi = PROCESS_INFORMATION::default();

    let created = {
        let _spawn_guard = SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let h_in = set_inheritable(&child_in, true)?;
        let h_out = set_inheritable(&child_out, true)?;
        let h_err = set_inheritable(&child_err, true)?;
        let mut inherited = vec![h_in];
        if h_out != h_in {
            inherited.push(h_out);
        }
        if h_err != h_in && h_err != h_out {
            inherited.push(h_err);
        }

        let mut attr_size: usize = 0;
        let _ = unsafe { InitializeProcThreadAttributeList(None, 2, Some(0), &mut attr_size) };
        if attr_size == 0 {
            let _ = set_inheritable(&child_in, false);
            let _ = set_inheritable(&child_out, false);
            let _ = set_inheritable(&child_err, false);
            return Err(Problem::SandboxContainer.into());
        }
        let mut attr_buf = vec![0u8; attr_size];
        let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr().cast());
        let init_res = unsafe {
            InitializeProcThreadAttributeList(Some(attr_list), 2, Some(0), &mut attr_size)
        };
        if let Err(err) = init_res {
            let _ = set_inheritable(&child_in, false);
            let _ = set_inheritable(&child_out, false);
            let _ = set_inheritable(&child_err, false);
            return Err(err).because(Problem::SandboxContainer);
        }

        let upd_caps = unsafe {
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                Some((&sec_caps as *const SECURITY_CAPABILITIES).cast()),
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
                None,
                None,
            )
        };
        let upd_handles = if upd_caps.is_ok() {
            unsafe {
                UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(inherited.as_ptr().cast()),
                    inherited.len() * std::mem::size_of::<HANDLE>(),
                    None,
                    None,
                )
            }
        } else {
            upd_caps
        };

        let created = if let Err(err) = upd_handles {
            Err(err).because(Problem::SandboxContainer)
        } else {
            let mut si = STARTUPINFOEXW::default();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = h_in;
            si.StartupInfo.hStdOutput = h_out;
            si.StartupInfo.hStdError = h_err;
            si.lpAttributeList = attr_list;

            unsafe {
                CreateProcessW(
                    PCWSTR(w_app.as_ptr()),
                    Some(PWSTR(w_cmd.as_mut_ptr())),
                    None,
                    None,
                    true,
                    CREATE_SUSPENDED
                        | EXTENDED_STARTUPINFO_PRESENT
                        | CREATE_NO_WINDOW
                        | CREATE_UNICODE_ENVIRONMENT,
                    Some(spec.env_block.as_ptr().cast()),
                    PCWSTR(w_cwd.as_ptr()),
                    &si.StartupInfo,
                    &mut pi,
                )
            }
            .because(Problem::SandboxFailed)
        };
        unsafe { DeleteProcThreadAttributeList(attr_list) };
        let _ = set_inheritable(&child_in, false);
        let _ = set_inheritable(&child_out, false);
        let _ = set_inheritable(&child_err, false);
        drop((child_in, child_out, child_err));
        created
    };
    created?;

    if let Err(err) = spec.job.assign(pi.hProcess) {
        unsafe {
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
        return Err(err);
    }

    let resumed = unsafe { ResumeThread(pi.hThread) };
    unsafe {
        let _ = CloseHandle(pi.hThread);
    }
    if resumed == u32::MAX {
        unsafe {
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = CloseHandle(pi.hProcess);
        }
        return Err(Problem::SandboxFailed.into());
    }

    Ok(Spawned {
        process: ProcessHandle(pi.hProcess),
        io: ChildIo { stdin: parent_in, stdout: parent_out, stderr: parent_err },
    })
}

pub struct DirectSpawnSpec<'a> {
    pub app: &'a Path,
    pub command_line: &'a str,
    pub cwd: &'a Path,
    pub env_block: &'a [u16],
    pub job: &'a JobObject,
}

pub fn spawn_in_job(
    spec: &DirectSpawnSpec<'_>,
    stdin: Stream,
    stdout: Stream,
    stderr: Stream,
) -> Result<Spawned> {
    let (child_in, parent_in) = prepare_stdin(stdin)?;
    let (child_out, parent_out) = prepare_output(stdout)?;
    let (child_err, parent_err) = prepare_output(stderr)?;

    let w_app = wide(spec.app.as_os_str());
    let mut w_cmd = wide_str(spec.command_line);
    let w_cwd = wide(spec.cwd.as_os_str());
    let mut pi = PROCESS_INFORMATION::default();

    let created = {
        let _spawn_guard = SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let h_in = set_inheritable(&child_in, true)?;
        let h_out = set_inheritable(&child_out, true)?;
        let h_err = set_inheritable(&child_err, true)?;
        let mut inherited = vec![h_in];
        if h_out != h_in {
            inherited.push(h_out);
        }
        if h_err != h_in && h_err != h_out {
            inherited.push(h_err);
        }

        let mut attr_size: usize = 0;
        let _ = unsafe { InitializeProcThreadAttributeList(None, 1, Some(0), &mut attr_size) };
        if attr_size == 0 {
            let _ = set_inheritable(&child_in, false);
            let _ = set_inheritable(&child_out, false);
            let _ = set_inheritable(&child_err, false);
            return Err(Problem::SandboxJob.into());
        }
        let mut attr_buf = vec![0u8; attr_size];
        let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr().cast());
        let init_res = unsafe {
            InitializeProcThreadAttributeList(Some(attr_list), 1, Some(0), &mut attr_size)
        };
        if let Err(err) = init_res {
            let _ = set_inheritable(&child_in, false);
            let _ = set_inheritable(&child_out, false);
            let _ = set_inheritable(&child_err, false);
            return Err(err).because(Problem::SandboxJob);
        }

        let upd_handles = unsafe {
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(inherited.as_ptr().cast()),
                inherited.len() * std::mem::size_of::<HANDLE>(),
                None,
                None,
            )
        };

        let created = if let Err(err) = upd_handles {
            Err(err).because(Problem::SandboxJob)
        } else {
            let mut si = STARTUPINFOEXW::default();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = h_in;
            si.StartupInfo.hStdOutput = h_out;
            si.StartupInfo.hStdError = h_err;
            si.lpAttributeList = attr_list;

            unsafe {
                CreateProcessW(
                    PCWSTR(w_app.as_ptr()),
                    Some(PWSTR(w_cmd.as_mut_ptr())),
                    None,
                    None,
                    true,
                    CREATE_SUSPENDED
                        | EXTENDED_STARTUPINFO_PRESENT
                        | CREATE_NO_WINDOW
                        | CREATE_UNICODE_ENVIRONMENT,
                    Some(spec.env_block.as_ptr().cast()),
                    PCWSTR(w_cwd.as_ptr()),
                    &si.StartupInfo,
                    &mut pi,
                )
            }
            .because(Problem::SandboxFailed)
        };
        unsafe { DeleteProcThreadAttributeList(attr_list) };
        let _ = set_inheritable(&child_in, false);
        let _ = set_inheritable(&child_out, false);
        let _ = set_inheritable(&child_err, false);
        drop((child_in, child_out, child_err));
        created
    };
    created?;

    if let Err(err) = spec.job.assign(pi.hProcess) {
        unsafe {
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
        return Err(err);
    }

    let resumed = unsafe { ResumeThread(pi.hThread) };
    unsafe {
        let _ = CloseHandle(pi.hThread);
    }
    if resumed == u32::MAX {
        unsafe {
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = CloseHandle(pi.hProcess);
        }
        return Err(Problem::SandboxFailed.into());
    }

    Ok(Spawned {
        process: ProcessHandle(pi.hProcess),
        io: ChildIo { stdin: parent_in, stdout: parent_out, stderr: parent_err },
    })
}
