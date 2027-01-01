use std::{thread, time::Instant};

use stardust_system::meter::{self, Agents, Reading};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu: Option<f32>,
    pub used_mb: u64,
    pub total_mb: u64,
    pub agents_cpu: Option<f32>,
    pub agents_mb: Option<u64>,
}

#[derive(Default)]
pub struct Meter {
    system: meter::Meter,
    last: Option<(Instant, Reading)>,
}

impl Meter {
    pub fn read(&mut self, service: Option<u32>) -> Option<Usage> {
        let now = self.system.read(service)?;
        let at = Instant::now();
        let last = self.last.replace((at, now));
        let cores = thread::available_parallelism().map_or(1, |n| n.get()) as f32;
        Some(Usage {
            cpu: last.and_then(|(_, old)| {
                share(now.busy, old.busy, now.all.saturating_sub(old.all) as f32)
            }),
            used_mb: now.used_mb,
            total_mb: now.total_mb,
            agents_cpu: last.and_then(|(then, old)| {
                let time = (at - then).as_micros() as f32 * cores;
                share(now.agents?.us, old.agents?.us, time)
            }),
            agents_mb: now.agents.map(|Agents { mb, .. }| mb),
        })
    }
}

fn share(now: u64, old: u64, whole: f32) -> Option<f32> {
    (whole > 0.).then(|| (now.saturating_sub(old) as f32 / whole).min(1.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_reading_has_nothing_to_compare_with() {
        let mut meter = Meter::default();
        let first = meter.read(None).unwrap_or_default();
        assert_eq!((first.cpu, first.agents_cpu), (None, None));
        assert_eq!(share(30, 10, 40.), Some(0.5));
        assert_eq!(share(5, 10, 40.), Some(0.), "un agente que se ha ido no resta");
        assert_eq!(share(9, 0, 0.), None);
    }
}
