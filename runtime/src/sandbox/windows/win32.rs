#![allow(unsafe_code)]

use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
};

use anyhow::{Result, ensure};
use stardust_core::Problem;
use tokio::fs::File as TokioFile;
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL,
            INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation, WAIT_OBJECT_0,
        },
        Security::{
            ACE_FLAGS, ACL,
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSidToSidW, DENY_ACCESS, EXPLICIT_ACCESS_W,
                GRANT_ACCESS, GetNamedSecurityInfoW, REVOKE_ACCESS, SE_FILE_OBJECT,
                SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN,
                TRUSTEE_W,
            },
            CONTAINER_INHERIT_ACE, CreateWellKnownSid, DACL_SECURITY_INFORMATION, FreeSid,
            OBJECT_INHERIT_ACE, PSECURITY_DESCRIPTOR, PSID, SECURITY_CAPABILITIES,
            SID_AND_ATTRIBUTES, WinCapabilityInternetClientSid,
        },
        Security::Isolation::{
            CreateAppContainerProfile, DeleteAppContainerProfile,
            DeriveAppContainerSidFromAppContainerName,
        },
        Storage::FileSystem::{
            DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
            FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
            FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA,
            GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        },
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
                JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS,
                JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
                JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
                JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
                DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
                INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
                TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::super::{Quota, Stream, win_plan::AclAccess};
use crate::problem::Because;

const SE_GROUP_ENABLED: u32 = 0x0000_0004;
const STILL_ACTIVE: u32 = 259;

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
        return Ok(());
    }
    ensure!(
        attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        Problem::BadSandboxPath { path: path.into() }
    );
    Ok(())
}

pub fn create_junction(link: &Path, target: &Path) -> Result<()> {
    let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into());
    let status = std::process::Command::new(comspec)
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .because(Problem::SandboxFiles)?;
    ensure!(status.success(), Problem::SandboxFiles);
    Ok(())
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
    };
    let inheritance = if inherit {
        CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
    } else {
        ACE_FLAGS(0)
    };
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

pub fn revert_acl(path: &Path, sid_string: &str) -> Result<()> {
    if !path.exists() {
        return Ok(());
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
        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: 0,
            grfAccessMode: REVOKE_ACCESS,
            grfInheritance: ACE_FLAGS(0),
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
        if set_err.is_ok() {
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
            ok = res.is_ok();
            unsafe {
                let _ = LocalFree(Some(HLOCAL(new_dacl as _)));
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

pub struct JobObject {
    handle: HANDLE,
    memory_limit: usize,
}

unsafe impl Send for JobObject {}
unsafe impl Sync for JobObject {}

impl JobObject {
    pub fn create(quota: Quota) -> Result<Self> {
        let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
            .because(Problem::SandboxJob)?;
        let memory_limit = (quota.memory_mb as usize).saturating_mul(1024 * 1024);
        let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        ext.JobMemoryLimit = memory_limit;
        ext.BasicLimitInformation.ActiveProcessLimit = quota.max_tasks.max(1);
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

        Ok(Self { handle, memory_limit })
    }

    pub fn assign(&self, process: HANDLE) -> Result<()> {
        unsafe { AssignProcessToJobObject(self.handle, process) }.because(Problem::SandboxJob)
    }

    pub fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.handle, 1);
        }
    }

    pub fn hit_memory_limit(&self) -> bool {
        let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                Some(self.handle),
                JobObjectExtendedLimitInformation,
                (&mut ext as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                None,
            )
        };
        ok.is_ok() && self.memory_limit > 0 && ext.PeakJobMemoryUsed >= self.memory_limit
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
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
    let file = OpenOptions::new()
        .read(!write)
        .write(write)
        .open("NUL")
        .because(Problem::SandboxFailed)?;
    Ok(OwnedHandle::from(file))
}

fn make_inheritable(handle: &OwnedHandle) -> Result<HANDLE> {
    let raw = HANDLE(handle.as_raw_handle());
    unsafe { SetHandleInformation(raw, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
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

pub fn spawn_in_appcontainer(
    app: &Path,
    command_line: &str,
    cwd: &Path,
    env_block: &[u16],
    container: &AppContainer,
    job: &JobObject,
    network: bool,
    stdin: Stream,
    stdout: Stream,
    stderr: Stream,
) -> Result<Spawned> {
    let (child_in, parent_in) = prepare_stdin(stdin)?;
    let (child_out, parent_out) = prepare_output(stdout)?;
    let (child_err, parent_err) = prepare_output(stderr)?;

    let h_in = make_inheritable(&child_in)?;
    let h_out = make_inheritable(&child_out)?;
    let h_err = make_inheritable(&child_err)?;
    let mut inherited = vec![h_in];
    if h_out != h_in {
        inherited.push(h_out);
    }
    if h_err != h_in && h_err != h_out {
        inherited.push(h_err);
    }

    let mut cap_sid_buf = [0u8; 68];
    let mut cap_sid_size = cap_sid_buf.len() as u32;
    let mut cap_attr;
    let mut sec_caps = SECURITY_CAPABILITIES {
        AppContainerSid: container.sid_ptr(),
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    if network {
        let cap_psid = PSID(cap_sid_buf.as_mut_ptr().cast());
        unsafe { CreateWellKnownSid(WinCapabilityInternetClientSid, None, Some(cap_psid), &mut cap_sid_size) }
            .because(Problem::SandboxContainer)?;
        cap_attr = SID_AND_ATTRIBUTES { Sid: cap_psid, Attributes: SE_GROUP_ENABLED };
        sec_caps.Capabilities = &mut cap_attr;
        sec_caps.CapabilityCount = 1;
    }

    let mut attr_size: usize = 0;
    let _ = unsafe { InitializeProcThreadAttributeList(None, 2, Some(0), &mut attr_size) };
    ensure!(attr_size > 0, Problem::SandboxContainer);
    let mut attr_buf = vec![0u8; attr_size];
    let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr().cast());
    unsafe { InitializeProcThreadAttributeList(Some(attr_list), 2, Some(0), &mut attr_size) }
        .because(Problem::SandboxContainer)?;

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
    if let Err(err) = upd_caps {
        unsafe { DeleteProcThreadAttributeList(attr_list) };
        return Err(err).because(Problem::SandboxContainer);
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
    if let Err(err) = upd_handles {
        unsafe { DeleteProcThreadAttributeList(attr_list) };
        return Err(err).because(Problem::SandboxContainer);
    }

    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = h_in;
    si.StartupInfo.hStdOutput = h_out;
    si.StartupInfo.hStdError = h_err;
    si.lpAttributeList = attr_list;

    let w_app = wide(app.as_os_str());
    let mut w_cmd = wide_str(command_line);
    let w_cwd = wide(cwd.as_os_str());
    let mut pi = PROCESS_INFORMATION::default();

    let created = unsafe {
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
            Some(env_block.as_ptr().cast()),
            PCWSTR(w_cwd.as_ptr()),
            &si.StartupInfo,
            &mut pi,
        )
    };
    unsafe { DeleteProcThreadAttributeList(attr_list) };
    drop((child_in, child_out, child_err));
    created.because(Problem::SandboxFailed)?;

    if let Err(err) = job.assign(pi.hProcess) {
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
