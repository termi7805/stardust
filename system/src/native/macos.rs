#![allow(unsafe_code)]

use std::{
    ffi::{CString, c_int},
    mem::{MaybeUninit, size_of},
    ptr,
    sync::OnceLock,
};

use crate::meter::tree::Process;

const ZOMBIE: u32 = 5;
const SPARE: usize = 64;

#[derive(Clone, Copy, Debug)]
pub struct Usage {
    pub born: u64,
    pub own_us: u64,
    pub waited_us: u64,
    pub bytes: u64,
}

pub fn number(name: &str) -> Option<u64> {
    let name = CString::new(name).ok()?;
    let mut value = [0u8; 8];
    let mut size = value.len();
    let read = unsafe {
        libc::sysctlbyname(name.as_ptr(), value.as_mut_ptr().cast(), &mut size, ptr::null_mut(), 0)
    };
    (read == 0 && matches!(size, 4 | 8)).then(|| u64::from_le_bytes(value))
}

#[allow(deprecated)]
pub fn ticks() -> Option<[u32; 4]> {
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });
    let mut ticks = [0u32; libc::HOST_CPU_LOAD_INFO_COUNT as usize];
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    let read = unsafe {
        libc::host_statistics(host, libc::HOST_CPU_LOAD_INFO, ticks.as_mut_ptr().cast(), &mut count)
    };
    (read == libc::KERN_SUCCESS && count == libc::HOST_CPU_LOAD_INFO_COUNT).then_some(ticks)
}

pub fn processes() -> Vec<Process> {
    let room = unsafe { libc::proc_listallpids(ptr::null_mut(), 0) };
    let mut pids: Vec<c_int> = vec![0; usize::try_from(room).unwrap_or_default() + SPARE];
    let size = (pids.len() * size_of::<c_int>()) as c_int;
    let found = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(found).unwrap_or_default());
    pids.into_iter().filter(|pid| *pid > 0).filter_map(process).collect()
}

fn process(pid: c_int) -> Option<Process> {
    let mut info = MaybeUninit::<libc::proc_bsdshortinfo>::zeroed();
    let size = size_of::<libc::proc_bsdshortinfo>() as c_int;
    let info = unsafe {
        let info_ptr = info.as_mut_ptr().cast();
        let read = libc::proc_pidinfo(pid, libc::PROC_PIDT_SHORTBSDINFO, 0, info_ptr, size);
        if read != size {
            return None;
        }
        info.assume_init()
    };
    (info.pbsi_status != ZOMBIE).then_some(Process {
        pid: info.pbsi_pid,
        parent: info.pbsi_ppid,
        group: info.pbsi_pgid,
    })
}

pub fn usage(pid: u32) -> Option<Usage> {
    let mut info = MaybeUninit::<libc::rusage_info_v2>::zeroed();
    let info = unsafe {
        let info_ptr = info.as_mut_ptr().cast();
        if libc::proc_pid_rusage(pid.try_into().ok()?, libc::RUSAGE_INFO_V2, info_ptr) != 0 {
            return None;
        }
        info.assume_init()
    };
    Some(Usage {
        born: info.ri_proc_start_abstime,
        own_us: microseconds(info.ri_user_time.saturating_add(info.ri_system_time)),
        waited_us: microseconds(info.ri_child_user_time.saturating_add(info.ri_child_system_time)),
        bytes: info.ri_phys_footprint,
    })
}

#[allow(deprecated)]
fn microseconds(time: u64) -> u64 {
    static RATIO: OnceLock<(u32, u32)> = OnceLock::new();
    let (numer, denom) = *RATIO.get_or_init(|| {
        let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
        let read = unsafe { libc::mach_timebase_info(&mut base) };
        if read == libc::KERN_SUCCESS && base.denom > 0 { (base.numer, base.denom) } else { (1, 1) }
    });
    (u128::from(time) * u128::from(numer) / u128::from(denom) / 1000) as u64
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn the_names_of_the_system_have_a_number() {
        assert!(number("hw.memsize").unwrap() >= 1 << 30);
        assert!((1..=100).contains(&number("kern.memorystatus_level").unwrap()));
        assert_eq!(number("stardust.nothing"), None);
        assert_eq!(number("kern.ostype"), None);
    }

    #[test]
    fn this_program_is_in_the_list_with_its_parent() {
        let me = std::process::id();
        let all = processes();
        let found = all.iter().find(|p| p.pid == me).unwrap();
        assert_eq!(found.parent, std::os::unix::process::parent_id());
        assert!(usage(me).unwrap().bytes > 0 && usage(u32::MAX).is_none());
    }

    #[test]
    fn the_time_of_a_process_is_in_microseconds() {
        let me = std::process::id();
        let (start, before) = (Instant::now(), usage(me).unwrap());
        while start.elapsed() < Duration::from_secs(1) {
            std::hint::black_box(0);
        }
        let after = usage(me).unwrap();
        assert_eq!(before.born, after.born);
        assert!(after.own_us - before.own_us > 150_000, "{before:?} {after:?}");
    }
}
