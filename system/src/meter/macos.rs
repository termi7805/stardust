use super::{Id, Memory, Spent, tree};
use crate::native;

#[derive(Default)]
pub struct Processor {
    last: Option<[u32; 4]>,
    busy: u64,
    all: u64,
}

impl Processor {
    pub fn read(&mut self) -> Option<(u64, u64)> {
        self.add(native::ticks()?);
        Some((self.busy, self.all))
    }

    fn add(&mut self, now: [u32; 4]) {
        let last = self.last.replace(now).unwrap_or(now);
        let [user, system, idle, nice] =
            [0, 1, 2, 3].map(|n| u64::from(now[n].wrapping_sub(last[n])));
        self.busy += user + system + nice;
        self.all += user + system + nice + idle;
    }
}

pub fn memory() -> Memory {
    let read = || Some((native::number("hw.memsize")?, native::number("kern.memorystatus_level")?));
    read().map_or_else(Memory::default, |(bytes, free)| share(bytes, free))
}

fn share(bytes: u64, free: u64) -> Memory {
    let total_mb = bytes / super::MB;
    Memory { available_mb: total_mb * free.min(100) / 100, total_mb }
}

pub fn spent(service: u32, known: &[Id]) -> Vec<Spent> {
    let known = tree::same(known, |pid| Some(native::usage(pid)?.born));
    let found =
        tree::below(service, &native::processes(), &known).into_iter().filter_map(|process| {
            let usage = native::usage(process.pid)?;
            Some(Spent {
                id: (process.pid, usage.born),
                parent: process.parent,
                own_us: usage.own_us,
                waited_us: usage.waited_us,
                bytes: usage.bytes,
            })
        });
    found.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_system_calls_free_is_available() {
        assert_eq!(share(17_179_869_184, 45), Memory { available_mb: 7372, total_mb: 16_384 });
        assert_eq!(share(17_179_869_184, 101).available_mb, 16_384);
    }

    #[test]
    fn the_counters_of_the_processor_can_start_again() {
        let mut processor = Processor::default();
        processor.add([u32::MAX - 4, 10, u32::MAX, 0]);
        assert_eq!((processor.busy, processor.all), (0, 0));
        processor.add([5, 20, 79, 0]);
        assert_eq!((processor.busy, processor.all), (20, 100));
    }
}
