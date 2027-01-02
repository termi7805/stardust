#![allow(unsafe_code)]

use std::{
    ffi::c_void, io, mem::size_of, net::TcpStream, os::windows::io::AsRawSocket, time::Duration,
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE},
        Networking::WinSock::{
            POLLRDNORM, SIO_AF_UNIX_GETPEERPID, SOCKET, WSAIoctl, WSAPOLLFD, WSAPoll,
        },
        System::{
            JobObjects::{
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECTINFOCLASS,
                JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList, OpenJobObjectW,
                QueryInformationJobObject,
            },
            Threading::GetSystemTimes,
        },
    },
    core::HSTRING,
};

const QUERY: u32 = 0x4;
const PIDS: usize = 4096;
const HEAD: usize = 8 / size_of::<usize>();

pub fn times() -> Option<(u64, u64, u64)> {
    let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let whole = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Some((whole(idle), whole(kernel), whole(user)))
}

pub fn peer(stream: &TcpStream) -> Option<u32> {
    let (mut pid, mut written) = (0u32, 0u32);
    let read = unsafe {
        WSAIoctl(
            SOCKET(stream.as_raw_socket() as usize),
            SIO_AF_UNIX_GETPEERPID,
            None,
            0,
            Some((&raw mut pid).cast()),
            size_of::<u32>() as u32,
            &mut written,
            None,
            None,
        )
    };
    (read == 0).then_some(pid)
}

pub fn has_news(stream: &TcpStream, wait: Duration) -> io::Result<bool> {
    let fd = SOCKET(stream.as_raw_socket() as usize);
    let mut asked = WSAPOLLFD { fd, events: POLLRDNORM, revents: Default::default() };
    match unsafe { WSAPoll(&mut asked, 1, wait.as_millis().max(1) as i32) } {
        ..0 => Err(io::Error::last_os_error()),
        ready => Ok(ready > 0),
    }
}

struct Job(HANDLE);

impl Drop for Job {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Job {
    fn ask(&self, class: JOBOBJECTINFOCLASS, into: *mut c_void, size: usize) -> Option<()> {
        unsafe { QueryInformationJobObject(Some(self.0), class, into, size as u32, None) }.ok()
    }
}

pub fn job(name: &str) -> Option<(u64, Vec<u32>)> {
    let job = Job(unsafe { OpenJobObjectW(QUERY, false, &HSTRING::from(name)) }.ok()?);
    let mut spent = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    let size = size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>();
    job.ask(JobObjectBasicAccountingInformation, (&raw mut spent).cast(), size)?;
    let mut list = vec![0usize; HEAD + PIDS];
    let size = size_of_val(&list[..]);
    let listed = job.ask(JobObjectBasicProcessIdList, list.as_mut_ptr().cast(), size);
    let pids = match listed {
        Some(()) => list[HEAD..].iter().take_while(|pid| **pid != 0).map(|pid| *pid as u32),
        None => return Some((time(&spent), vec![])),
    };
    Some((time(&spent), pids.collect()))
}

fn time(spent: &JOBOBJECT_BASIC_ACCOUNTING_INFORMATION) -> u64 {
    (spent.TotalUserTime.max(0) as u64 + spent.TotalKernelTime.max(0) as u64) / 10
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_that_does_not_exist_has_nothing() {
        assert!(job("Local\\stardust-nothing").is_none());
        let (idle, kernel, user) = times().unwrap();
        assert!(kernel >= idle && user > 0);
    }
}
