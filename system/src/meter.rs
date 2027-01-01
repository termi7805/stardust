use std::collections::HashMap;

#[cfg_attr(target_os = "linux", path = "meter/linux.rs")]
#[cfg_attr(target_os = "macos", path = "meter/macos.rs")]
#[cfg_attr(windows, path = "meter/windows.rs")]
mod reading;
#[cfg(unix)]
pub(crate) mod tree;

#[cfg(windows)]
pub use reading::job;
pub use reading::memory;

type Id = (u32, u64);

const MB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub available_mb: u64,
    pub total_mb: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub busy: u64,
    pub all: u64,
    pub used_mb: u64,
    pub total_mb: u64,
    pub agents: Option<Agents>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Agents {
    pub us: u64,
    pub mb: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Spent {
    id: Id,
    parent: u32,
    own_us: u64,
    waited_us: u64,
    bytes: u64,
}

#[derive(Default)]
pub struct Meter {
    processor: reading::Processor,
    service: Option<u32>,
    tally: Tally,
}

impl Meter {
    pub fn read(&mut self, service: Option<u32>) -> Option<Reading> {
        let (busy, all) = self.processor.read()?;
        let Memory { available_mb, total_mb } = memory();
        if self.service != service {
            (self.service, self.tally) = (service, Tally::default());
        }
        let agents = service.map(|service| {
            let known: Vec<Id> = self.tally.last.iter().flat_map(HashMap::keys).copied().collect();
            let spent = reading::spent(service, &known);
            let mb = spent.iter().map(|one| one.bytes).sum::<u64>() / MB;
            Agents { us: self.tally.add(spent), mb }
        });
        let used_mb = total_mb.saturating_sub(available_mb);
        Some(Reading { busy, all, used_mb, total_mb, agents })
    }
}

#[derive(Default)]
struct Tally {
    last: Option<HashMap<Id, Seen>>,
    us: u64,
}

#[derive(Clone, Copy)]
struct Seen {
    spent: Spent,
    owed_us: u64,
}

impl Tally {
    fn add(&mut self, now: Vec<Spent>) -> u64 {
        let first = self.last.is_none();
        let last = self.last.take().unwrap_or_default();
        let mut seen: HashMap<Id, Seen> =
            now.into_iter().map(|spent| (spent.id, Seen { spent, owed_us: 0 })).collect();
        let mut owed: HashMap<Id, u64> = HashMap::new();
        for (id, old) in &last {
            let (heir, debt) = match seen.contains_key(id) {
                true => (Some(*id), old.owed_us),
                false => {
                    let all = old.spent.own_us + old.spent.waited_us + old.owed_us;
                    (heir(old.spent.parent, &last, &seen), all)
                }
            };
            if let Some(heir) = heir {
                *owed.entry(heir).or_default() += debt;
            }
        }
        for (id, new) in &mut seen {
            let Spent { own_us, waited_us, .. } = new.spent;
            let Some(Seen { spent: old, .. }) = last.get(id) else {
                self.us += if first { 0 } else { own_us + waited_us };
                continue;
            };
            let own = if own_us < old.own_us { own_us } else { own_us - old.own_us };
            let waited = waited_us.saturating_sub(old.waited_us);
            let owed = owed.get(id).copied().unwrap_or_default();
            self.us += own + waited.saturating_sub(owed);
            new.owed_us = owed.saturating_sub(waited);
        }
        self.last = Some(seen);
        self.us
    }
}

fn heir(parent: u32, last: &HashMap<Id, Seen>, now: &HashMap<Id, Seen>) -> Option<Id> {
    let mut pid = parent;
    for _ in 0..=last.len() {
        let (id, above) = last.iter().find(|(id, _)| pid != 0 && id.0 == pid)?;
        if now.contains_key(id) {
            return Some(*id);
        }
        pid = above.spent.parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use std::{thread::sleep, time::Duration};

    use super::*;

    fn one(pid: u32, parent: u32, own_us: u64, waited_us: u64) -> Spent {
        Spent { id: (pid, 1), parent, own_us, waited_us, bytes: 0 }
    }

    #[test]
    fn the_memory_of_this_computer_is_known() {
        let memory = memory();
        assert!(memory.total_mb >= 1024, "{memory:?}");
        assert!((1..=memory.total_mb).contains(&memory.available_mb), "{memory:?}");
    }

    #[test]
    fn only_what_is_spent_while_looking_counts() {
        let mut tally = Tally::default();
        assert_eq!(tally.add(vec![one(5, 1, 900, 100)]), 0);
        assert_eq!(tally.add(vec![one(5, 1, 950, 100)]), 50);
        assert_eq!(tally.add(vec![one(5, 1, 950, 100), one(6, 5, 30, 0)]), 80);
    }

    #[test]
    fn a_process_that_ends_is_not_counted_twice_nor_taken_away() {
        let mut tally = Tally::default();
        tally.add(vec![one(5, 1, 0, 0), one(6, 5, 400, 0), one(7, 6, 100, 0)]);
        assert_eq!(tally.add(vec![one(5, 1, 0, 0), one(6, 5, 500, 0), one(7, 6, 100, 0)]), 100);
        assert_eq!(tally.add(vec![one(5, 1, 0, 0)]), 100, "sin recoger todavía");
        assert_eq!(tally.add(vec![one(5, 1, 0, 650)]), 150, "solo lo que no se había visto");
        assert_eq!(tally.add(vec![one(5, 1, 0, 700)]), 200);
        assert_eq!(tally.add(vec![]), 200);
        assert_eq!(tally.add(vec![one(8, 1, 40, 0)]), 240);
    }

    #[test]
    fn the_same_number_can_be_another_process() {
        let mut tally = Tally::default();
        tally.add(vec![one(5, 1, 900, 0)]);
        let other = Spent { id: (5, 2), ..one(5, 1, 10, 0) };
        assert_eq!(tally.add(vec![other]), 10);
        assert_eq!(tally.add(vec![Spent { own_us: 4, ..other }]), 14);
    }

    #[test]
    fn this_computer_can_be_read() {
        let mut meter = Meter::default();
        let first = meter.read(None).unwrap();
        assert!(first.total_mb > first.used_mb && first.used_mb > 0, "{first:?}");
        assert_eq!(first.agents, None);
        sleep(Duration::from_millis(300));
        let second = meter.read(None).unwrap();
        let (busy, all) = (second.busy - first.busy, second.all - first.all);
        assert!(all > 0 && busy <= all, "{first:?} {second:?}");
    }
}
