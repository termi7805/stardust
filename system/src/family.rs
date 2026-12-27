#[cfg_attr(target_os = "linux", path = "family/linux.rs")]
#[cfg_attr(target_os = "macos", path = "family/macos.rs")]
#[cfg_attr(windows, path = "family/windows.rs")]
mod kind;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod ps;
#[cfg(unix)]
mod unix;

const HELPERS: [&str; 5] =
    ["conhost.exe", "OpenConsole.exe", "wsl.exe", "wslhost.exe", "wslrelay.exe"];
const PROMPT_HELPER: &str = "gitstatusd";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Process {
    pid: u32,
    parent: u32,
    group: u32,
    place: String,
    foreground: bool,
    alive: bool,
    name: String,
}

#[derive(Clone, Debug)]
pub struct Family {
    root: u32,
    place: String,
}

impl Family {
    pub fn of(root: u32) -> Self {
        Self { root, place: kind::place(root) }
    }

    pub fn members(&self) -> Vec<u32> {
        self.within(&kind::all()).map(|process| process.pid).collect()
    }

    pub fn running(&self) -> Vec<String> {
        self.working(&kind::all(), kind::talks(self.root))
    }

    pub fn end(&self) {
        kind::end(self);
    }

    fn within<'a>(&self, all: &'a [Process]) -> impl Iterator<Item = &'a Process> {
        let mut found = vec![self.root];
        let mut next = 0;
        while next < found.len() {
            for process in all {
                let here = !self.place.is_empty() && process.place == self.place;
                if (process.parent == found[next] || here) && !found.contains(&process.pid) {
                    found.push(process.pid);
                }
            }
            next += 1;
        }
        let root = self.root;
        all.iter().filter(move |p| p.alive && p.pid != root && found.contains(&p.pid))
    }

    fn working(&self, all: &[Process], talks: impl Fn(u32) -> Option<bool>) -> Vec<String> {
        let family: Vec<_> = self.within(all).collect();
        let shell = all.iter().find(|p| p.pid == self.root).map(|p| p.name.as_str());
        let own = |p: &Process| {
            Some(&*p.name) == shell && (p.place != self.place || talks(p.pid).is_none())
        };
        let known = |p: &Process| {
            HELPERS.contains(&p.name.as_str()) || p.name.starts_with(PROMPT_HELPER) || own(p)
        };
        let quiet = |p: &Process| !p.foreground && known(p) || self.serves(p, &family, &talks);
        let mut found: Vec<_> = family.iter().filter(|p| !quiet(p)).copied().cloned().collect();
        found.sort_by_key(|p| !p.foreground);
        let mut names = Vec::new();
        for process in found {
            if !names.contains(&process.name) {
                names.push(process.name);
            }
        }
        names
    }

    fn serves(
        &self,
        process: &Process,
        family: &[&Process],
        talks: impl Fn(u32) -> Option<bool>,
    ) -> bool {
        let mut first = process;
        for _ in family {
            first = family.iter().find(|p| p.pid == first.parent).unwrap_or(&first);
        }
        let mut group = family.iter().filter(|p| p.group == process.group);
        first.parent != self.root && group.any(|p| talks(p.pid) == Some(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, place: &str, name: &str) -> Process {
        let (place, name) = (place.into(), name.into());
        Process { pid, parent, group: pid, place, foreground: false, alive: true, name }
    }

    fn shell() -> Family {
        Family { root: 10, place: "10".into() }
    }

    #[test]
    fn a_family_is_what_descends_or_shares_the_terminal() {
        let mut all = vec![
            process(1, 0, "1", "init"),
            process(10, 1, "10", "bash"),
            process(11, 10, "10", "npm"),
            process(12, 11, "12", "node"),
            process(13, 1, "10", "huérfano"),
            process(14, 1, "14", "otro"),
        ];
        all.push(Process { alive: false, ..process(15, 10, "10", "zombi") });
        let pids: Vec<_> = shell().within(&all).map(|p| p.pid).collect();
        assert_eq!(pids, [11, 12, 13]);
        all.retain(|p| p.pid != 10);
        assert_eq!(shell().within(&all).count(), 3, "también sin el intérprete");
    }

    #[test]
    fn without_a_known_terminal_strangers_are_left_alone() {
        let all = [process(10, 1, "", "pwsh"), process(11, 10, "", "vim"), process(20, 1, "", "x")];
        let family = Family { root: 10, place: String::new() };
        assert_eq!(family.within(&all).map(|p| p.pid).collect::<Vec<_>>(), [11]);
    }

    #[test]
    fn helpers_of_the_shell_are_not_work() {
        let unknown = |_| None;
        let mut all = vec![
            process(10, 1, "10", "zsh"),
            process(11, 10, "10", "zsh"),
            process(12, 10, "12", "gitstatusd-linu"),
        ];
        assert!(shell().working(&all, unknown).is_empty());
        all.push(process(13, 11, "10", "sleep"));
        all.push(process(14, 11, "10", "sleep"));
        all.push(Process { foreground: true, ..process(15, 10, "10", "vim") });
        assert_eq!(shell().working(&all, unknown), ["vim", "sleep"]);
        all[1].foreground = true;
        let working = shell().working(&all, unknown);
        assert_eq!(working, ["zsh", "vim", "sleep"], "un guion en primer plano");
    }

    #[test]
    fn what_was_let_loose_and_talks_to_the_shell_serves_it() {
        let talks = |pid| Some([20, 30].contains(&pid));
        let mut all = vec![
            process(10, 1, "10", "zsh"),
            process(20, 1, "10", "zsh"),
            Process { group: 20, ..process(21, 20, "10", "ayudante") },
            Process { group: 20, ..process(22, 1, "10", "vigilante") },
            process(40, 10, "40", "zsh"),
        ];
        assert!(shell().working(&all, talks).is_empty());
        all.push(process(30, 10, "10", "coproceso"));
        all.push(process(31, 1, "10", "suelto"));
        all.push(process(32, 10, "10", "zsh"));
        assert_eq!(shell().working(&all, talks), ["coproceso", "suelto", "zsh"]);
    }
}
