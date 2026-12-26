#[cfg_attr(target_os = "linux", path = "family/linux.rs")]
#[cfg_attr(target_os = "macos", path = "family/macos.rs")]
#[cfg_attr(windows, path = "family/windows.rs")]
mod kind;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod ps;
#[cfg(unix)]
mod unix;

const HELPERS: [&str; 6] =
    ["gitstatusd", "conhost.exe", "OpenConsole.exe", "wsl.exe", "wslhost.exe", "wslrelay.exe"];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Process {
    pid: u32,
    parent: u32,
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
        self.working(&kind::all())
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

    fn working(&self, all: &[Process]) -> Vec<String> {
        let shell = all.iter().find(|p| p.pid == self.root).map(|p| p.name.as_str());
        let quiet = |p: &Process| HELPERS.contains(&p.name.as_str()) || Some(&*p.name) == shell;
        let mut found: Vec<_> =
            self.within(all).filter(|p| p.foreground || !quiet(p)).cloned().collect();
        found.sort_by_key(|p| !p.foreground);
        let mut names = Vec::new();
        for process in found {
            if !names.contains(&process.name) {
                names.push(process.name);
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, place: &str, name: &str) -> Process {
        let (place, name) = (place.into(), name.into());
        Process { pid, parent, place, foreground: false, alive: true, name }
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
        let mut all = vec![
            process(10, 1, "10", "zsh"),
            process(11, 10, "10", "zsh"),
            process(12, 10, "12", "gitstatusd"),
        ];
        assert!(shell().working(&all).is_empty());
        all.push(process(13, 11, "10", "sleep"));
        all.push(process(14, 11, "10", "sleep"));
        all.push(Process { foreground: true, ..process(15, 10, "10", "vim") });
        assert_eq!(shell().working(&all), ["vim", "sleep"]);
        all[1].foreground = true;
        assert_eq!(shell().working(&all), ["zsh", "vim", "sleep"], "un guion en primer plano");
    }
}
