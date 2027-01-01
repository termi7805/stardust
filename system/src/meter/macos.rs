use std::{
    process::{Command, Stdio},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use super::{Memory, Reading};

const LASTS: Duration = Duration::from_secs(1);

pub fn read() -> Option<Reading> {
    None
}

pub fn memory() -> Memory {
    static LAST: Mutex<Option<(Instant, Memory)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, memory)) = last.filter(|(at, _)| at.elapsed() < LASTS) {
        return memory;
    }
    let memory = ask().unwrap_or_default();
    *last = Some((Instant::now(), memory));
    memory
}

fn ask() -> Option<Memory> {
    let asked = Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.memsize", "kern.memorystatus_level"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse(&String::from_utf8_lossy(&asked.stdout))
}

fn parse(text: &str) -> Option<Memory> {
    let mut numbers = text.lines().map(|line| line.trim().parse::<u64>().ok());
    let (bytes, free) = (numbers.next()??, numbers.next()??);
    let total_mb = bytes / 1024 / 1024;
    Some(Memory { available_mb: total_mb * free.min(100) / 100, total_mb })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_system_calls_free_is_available() {
        let memory = parse("17179869184\n45\n").unwrap();
        assert_eq!(memory, Memory { available_mb: 7372, total_mb: 16_384 });
        assert_eq!(parse("17179869184\n"), None);
        assert_eq!(parse(""), None);
    }
}
