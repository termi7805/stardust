use std::{
    cell::Cell,
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

use super::*;

const SYSTEM: &str = "linux-x86_64";
const LATEST: &str = "/latest";
const NEVER: &str = "never run this";

#[derive(Clone)]
enum Reply {
    Whole(u16, Vec<u8>),
    Short(Vec<u8>, usize),
    Slow(Vec<u8>),
    Endless,
    To(String),
}

struct Server {
    at: String,
    asked: Arc<Mutex<Vec<String>>>,
    replies: Arc<Mutex<HashMap<String, Reply>>>,
}

fn answer(
    mut stream: TcpStream,
    server: &Mutex<HashMap<String, Reply>>,
    asked: &Mutex<Vec<String>>,
) {
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let Some(Ok(first)) = lines.next() else { return };
    while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
    let reply = server.lock().unwrap().get(&path).cloned();
    asked.lock().unwrap().push(path);
    let head = |status: u16, length: usize, more: &str| {
        format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {length}\r\nConnection: close\r\n{more}\r\n"
        )
    };
    let _ = match reply.unwrap_or(Reply::Whole(404, b"{}".into())) {
        Reply::Whole(status, body) => {
            let _ = stream.write_all(head(status, body.len(), "").as_bytes());
            stream.write_all(&body)
        }
        Reply::Short(body, size) => {
            let _ = stream.write_all(head(200, size, "").as_bytes());
            stream.write_all(&body)
        }
        Reply::Slow(body) => {
            let _ = stream.write_all(head(200, body.len(), "").as_bytes());
            let _ = stream.write_all(&body[..body.len() / 2]);
            thread::sleep(Duration::from_secs(20));
            Ok(())
        }
        Reply::Endless => {
            let _ = stream.write_all(b"HTTP/1.1 200 X\r\nConnection: close\r\n\r\n");
            while stream.write_all(&[b'x'; 4096]).is_ok() {}
            Ok(())
        }
        Reply::To(next) => {
            stream.write_all(head(302, 0, &format!("Location: {next}\r\n")).as_bytes())
        }
    };
}

impl Server {
    fn new() -> Self {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = door.local_addr().unwrap().to_string();
        let (asked, replies) =
            (Arc::<Mutex<Vec<_>>>::default(), Arc::<Mutex<HashMap<_, _>>>::default());
        let (log, known) = (asked.clone(), replies.clone());
        thread::spawn(move || {
            for stream in door.incoming().flatten() {
                let (log, known) = (log.clone(), known.clone());
                thread::spawn(move || answer(stream, &known, &log));
            }
        });
        Self { at, asked, replies }
    }

    fn says(&self, path: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(path.into(), reply);
    }

    fn site(&self) -> Site {
        Site {
            api: format!("http://{}{LATEST}", self.at),
            files: format!("http://{}/files", self.at),
            hosts: vec![self.at.clone()],
            scheme: "http",
            curl: curl().expect("curl"),
            system: Some(SYSTEM),
            version_of: |program| {
                let text =
                    fs::read_to_string(program).map_err(|e| Trouble::Failed(e.to_string()))?;
                assert!(!text.starts_with(NEVER));
                text.strip_prefix("stardome ").map(str::to_owned).ok_or(Trouble::OtherFormat)
            },
        }
    }

    fn release(&self, version: &str, program: &str) -> Release {
        let name = format!("stardome-{version}-{SYSTEM}");
        let sum = hex(program.as_bytes());
        self.says(&format!("/files/v{version}/{name}"), Reply::Whole(200, program.into()));
        self.sums(version, &format!("{sum}  {name}\n{sum}  stardome-{version}-LICENSES.txt\n"));
        Release { version: Version::read(version).unwrap(), size: program.len() as u64 }
    }

    fn sums(&self, version: &str, text: &str) {
        let path = format!("/files/v{version}/stardome-{version}-SHA256SUMS");
        self.says(&path, Reply::Whole(200, text.into()));
    }

    fn latest(&self, version: &str, more: serde_json::Value) -> Result<Option<Release>, Fault> {
        let mut told = serde_json::json!({
            "tag_name": format!("v{version}"), "draft": false, "prerelease": false,
            "assets": [{"name": format!("stardome-{version}-{SYSTEM}"), "size": 9}],
        });
        let more = more.as_object().unwrap().clone();
        told.as_object_mut().unwrap().extend(more);
        self.says(LATEST, Reply::Whole(200, told.to_string().into()));
        self.site().latest(&AtomicBool::new(false))
    }
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Home(tempfile::TempDir);

impl Home {
    fn new(now: Option<&str>) -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        if let Some(now) = now {
            fs::write(home.program(), now).unwrap();
        }
        home
    }

    fn program(&self) -> PathBuf {
        self.0.path().join(file_name(NAME))
    }

    fn names(&self) -> Vec<String> {
        let all = fs::read_dir(self.0.path()).unwrap().flatten();
        let names = all.map(|entry| entry.file_name().into_string().unwrap());
        let mut names: Vec<_> = names.filter(|name| name != LOCK).collect();
        names.sort();
        names
    }

    fn holds(&self, text: &str) {
        assert_eq!(self.names(), [file_name(NAME)]);
        assert_eq!(fs::read_to_string(self.program()).unwrap(), text);
    }

    fn install(&self, site: &Site, release: &Release) -> Result<(), Fault> {
        site.install(self.0.path(), release, &AtomicBool::new(false), |_| {})
    }
}

const OLD: &str = "stardome 0.1.0";
const NEW: &str = "stardome 0.2.0";

#[test]
fn versions_are_compared_in_order() {
    let read = |text| Version::read(text).unwrap();
    let order = ["0.1.0-rc.1", "0.1.0", "0.1.1", "0.2.0", "0.10.0", "1.0.0-rc.1", "1.0.0"];
    assert!(order.map(read).is_sorted_by(|one, next| one < next));
    assert_eq!(read("1.2.3+abc"), read("1.2.3"));
    for odd in
        ["", "1", "1.2", "1.2.3.4", "1.2.x", "01.2.3", "+1.2.3", "1.2.-3", "v1.2.3", "1. 2.3"]
    {
        assert_eq!(Version::read(odd), None, "{odd}");
    }
    assert_eq!(Version::of_tag("v0.2.0"), Some(read("0.2.0")));
    assert_eq!(Version::of_tag("0.2.0"), None);
}

#[test]
fn each_system_has_its_file() {
    for (os, arch, end) in [
        ("linux", "x86_64", "linux-x86_64"),
        ("linux", "aarch64", "linux-aarch64"),
        ("macos", "x86_64", "macos-x86_64"),
        ("macos", "aarch64", "macos-aarch64"),
        ("windows", "x86_64", "windows-x86_64.exe"),
        ("windows", "aarch64", "windows-aarch64.exe"),
    ] {
        assert_eq!(system(os, arch), Some(end));
    }
    assert_eq!((system("linux", "riscv64"), system("freebsd", "x86_64")), (None, None));
    let server = Server::new();
    let site = Site { system: None, ..server.site() };
    assert_eq!(site.latest(&AtomicBool::new(false)), Err(Fault::NoSystem));
    assert!(server.asked.lock().unwrap().is_empty());
}

#[test]
fn only_the_expected_places_are_asked() {
    let site = Site::github().unwrap();
    assert!(site.api.starts_with("https://api.github.com/repos/termi7805/stardome/"));
    assert!(site.files.starts_with("https://github.com/termi7805/stardome/"));
    assert_eq!(site.scheme, "https");
    assert!(site.is_known("https://release-assets.githubusercontent.com/a?b=c"));
    for odd in [
        "",
        "http://release-assets.githubusercontent.com/a",
        "https://release-assets.githubusercontent.com.evil.example/a",
        "https://release-assets.githubusercontent.com@evil.example/a",
        "https://release-assets.githubusercontent.com:8443/a",
        "https://evil.example\\@release-assets.githubusercontent.com/a",
        "https://evil.example/release-assets.githubusercontent.com",
        "https://release-assets.githubusercontent.com/a b",
        "file:///etc/passwd",
    ] {
        assert!(!site.is_known(odd), "{odd}");
    }
}

#[test]
fn only_published_final_versions_count() {
    use serde_json::json;
    let server = Server::new();
    assert_eq!(server.site().latest(&AtomicBool::new(false)), Ok(None), "sin versiones");
    let found = server.latest("0.2.0", json!({})).unwrap().unwrap();
    assert_eq!((found.version.to_string().as_str(), found.size), ("0.2.0", 9));
    assert_eq!(server.latest("0.2.0", json!({"prerelease": true})), Ok(None));
    assert_eq!(server.latest("0.2.0", json!({"draft": true})), Ok(None));
    assert_eq!(server.latest("0.2.0-rc.1", json!({})), Ok(None));
    assert_eq!(server.latest("0.2.0", json!({"assets": []})), Err(Fault::NoBuild(found.version)));
    let large =
        json!({"assets": [{"name": format!("stardome-0.2.0-{SYSTEM}"), "size": 1u64 << 40}]});
    assert_eq!(server.latest("0.2.0", large), Err(Fault::TooLarge));
    assert!(matches!(server.latest("x", json!({})), Err(Fault::Unexpected(_))));
}

#[test]
fn what_github_refuses_is_told() {
    let server = Server::new();
    let latest = |reply| {
        server.says(LATEST, reply);
        server.site().latest(&AtomicBool::new(false))
    };
    let limit = br#"{"message":"API rate limit exceeded for 1.2.3.4"}"#;
    assert_eq!(latest(Reply::Whole(403, limit.into())), Err(Fault::Limited));
    assert_eq!(latest(Reply::Whole(429, vec![])), Err(Fault::Limited));
    assert_eq!(latest(Reply::Whole(403, b"no".into())), Err(Fault::Unexpected("403".into())));
    assert_eq!(latest(Reply::Whole(500, vec![])), Err(Fault::Unexpected("500".into())));
    assert_eq!(latest(Reply::To(format!("http://{}/other", server.at))), Err(Fault::Elsewhere));
    assert!(matches!(latest(Reply::Whole(200, b"<html>".into())), Err(Fault::Unexpected(_))));
    assert_eq!(latest(Reply::Endless), Err(Fault::TooLarge));
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let site = Site { api: format!("http://{closed}/"), ..server.site() };
    assert_eq!(site.latest(&AtomicBool::new(false)), Err(Fault::Offline));
}

#[test]
fn it_is_installed_and_updated_but_never_goes_back() {
    let (server, home) = (Server::new(), Home::new(None));
    let site = server.site();
    let (old, new) = (server.release("0.1.0", OLD), server.release("0.2.0", NEW));
    let mut seen = vec![];
    let done = site.install(home.0.path(), &old, &AtomicBool::new(false), |now| seen.push(now));
    assert_eq!(done, Ok(()));
    home.holds(OLD);
    assert_eq!(seen.last().map(|now| (now.done, now.total)), Some((old.size, old.size)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(home.program().metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
    assert_eq!(home.install(&site, &new), Ok(()));
    home.holds(NEW);
    server.asked.lock().unwrap().clear();
    for same_or_older in [&new, &old] {
        assert_eq!(home.install(&site, same_or_older), Ok(()));
    }
    home.holds(NEW);
    assert!(server.asked.lock().unwrap().is_empty(), "no se descarga nada");
}

#[test]
fn a_wrong_or_missing_sum_leaves_the_version_that_was_there() {
    let (server, home) = (Server::new(), Home::new(Some(OLD)));
    let site = server.site();
    let new = server.release("0.2.0", NEVER);
    let name = format!("stardome-0.2.0-{SYSTEM}");
    let (right, other) = (hex(NEVER.as_bytes()), hex(b"other"));
    for (sums, fault) in [
        (format!("{other}  {name}\n"), Fault::WrongSum),
        (format!("{right}  {name}.sig\n"), Fault::NoSum),
        (format!("{right}  {name}\n{other}  {name}\n"), Fault::NoSum),
        (format!("{}  {name}\n", &right[1..]), Fault::NoSum),
        (String::new(), Fault::NoSum),
    ] {
        server.sums("0.2.0", &sums);
        assert_eq!(home.install(&site, &new), Err(fault), "{sums}");
        home.holds(OLD);
    }
    server.says("/files/v0.2.0/stardome-0.2.0-SHA256SUMS", Reply::Whole(404, vec![]));
    assert_eq!(home.install(&site, &new), Err(Fault::NoSum));
    home.holds(OLD);
}

#[test]
fn what_does_not_arrive_whole_is_not_used() {
    let (server, home) = (Server::new(), Home::new(Some(OLD)));
    let site = server.site();
    let new = server.release("0.2.0", NEVER);
    let file = format!("/files/v0.2.0/stardome-0.2.0-{SYSTEM}");
    for (reply, fault) in [
        (Reply::Short(NEVER[..5].into(), NEVER.len()), Fault::Cut),
        (Reply::Whole(200, NEVER[..5].into()), Fault::Cut),
        (Reply::Whole(200, [NEVER, NEVER].concat().into()), Fault::TooLarge),
        (Reply::Endless, Fault::TooLarge),
        (Reply::Whole(404, vec![]), Fault::NoBuild(new.version)),
        (Reply::To("http://localhost:1/x".into()), Fault::Elsewhere),
        (Reply::To("https://evil.example/x".into()), Fault::Elsewhere),
        (Reply::To(format!("http://{}{file}", server.at)), Fault::Elsewhere),
    ] {
        server.says(&file, reply);
        assert_eq!(home.install(&site, &new), Err(fault));
        home.holds(OLD);
    }
}

#[test]
fn a_known_redirection_is_followed_once() {
    let (server, home) = (Server::new(), Home::new(None));
    let new = server.release("0.2.0", NEW);
    server.says("/assets/x?a=[1]&b={2}", Reply::Whole(200, NEW.into()));
    let next = format!("http://{}/assets/x?a=[1]&b={{2}}", server.at);
    server.says(&format!("/files/v0.2.0/stardome-0.2.0-{SYSTEM}"), Reply::To(next));
    assert_eq!(home.install(&server.site(), &new), Ok(()));
    home.holds(NEW);
}

#[test]
fn canceling_leaves_the_version_that_was_there() {
    let (server, home) = (Server::new(), Home::new(Some(OLD)));
    let long = NEVER.repeat(50_000);
    let new = server.release("0.2.0", &long);
    let file = format!("/files/v0.2.0/stardome-0.2.0-{SYSTEM}");
    server.says(&file, Reply::Slow(long.into()));
    let (stop, start) = (AtomicBool::new(false), Instant::now());
    let done = server.site().install(home.0.path(), &new, &stop, |now| {
        stop.store(now.done > 0, Ordering::Relaxed);
    });
    assert_eq!(done, Err(Fault::Stopped));
    assert!(start.elapsed() < Duration::from_secs(15));
    home.holds(OLD);
}

#[test]
fn a_version_that_this_stardust_does_not_understand_is_not_used() {
    let (server, home) = (Server::new(), Home::new(Some(OLD)));
    for program in ["another format", "stardome 0.3.0"] {
        let new = server.release("0.2.0", program);
        let done = home.install(&server.site(), &new);
        assert_eq!(done, Err(Fault::Incompatible(new.version)));
        home.holds(OLD);
    }
}

#[test]
fn two_do_not_install_at_once() {
    let (server, home) = (Server::new(), Home::new(Some(OLD)));
    let new = server.release("0.2.0", NEW);
    let held = hold(home.0.path()).unwrap();
    assert_eq!(home.install(&server.site(), &new), Err(Fault::Taken));
    assert_eq!(take_away(home.0.path()), Err(Fault::Taken));
    drop(held);
    home.holds(OLD);
}

#[test]
fn a_failed_replacement_leaves_the_version_that_was_there() {
    let home = Home::new(Some(OLD));
    let new = home.0.path().join("new");
    fs::write(&new, NEW).unwrap();
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let place = home.program();
    let tries = Cell::new(0);
    let in_use = |from: &Path, to: &Path| {
        tries.set(tries.get() + 1);
        if to.exists() { Err(denied()) } else { fs::rename(from, to) }
    };
    let never = |from: &Path, to: &Path| if from == new { Err(denied()) } else { in_use(from, to) };
    assert!(matches!(replace(&new, &place, never), Err(Fault::NotReplaced(_))));
    assert_eq!(fs::read_to_string(&place).unwrap(), OLD);
    assert_eq!(home.names().len(), 2, "vuelve a su sitio");
    assert!(matches!(replace(&new, &place, |_, _| Err(denied())), Err(Fault::NotReplaced(_))));
    assert_eq!(fs::read_to_string(&place).unwrap(), OLD);

    tries.set(0);
    assert_eq!(replace(&new, &place, in_use), Ok(()));
    assert_eq!(tries.get(), 3);
    home.holds(NEW);
}

#[test]
fn what_was_left_halfway_is_put_right() {
    let home = Home::new(None);
    let at = |name: &str| home.0.path().join(name);
    fs::write(at(".old-1"), "older").unwrap();
    fs::write(at(".old-2"), OLD).unwrap();
    fs::create_dir(at(".new-x")).unwrap();
    fs::write(at(".new-x/part"), "half").unwrap();
    tidy(home.0.path());
    home.holds(OLD);
    fs::write(at(".old-3"), "older").unwrap();
    tidy(home.0.path());
    home.holds(OLD);
}

#[test]
fn removing_leaves_nothing() {
    let home = Home::new(Some(OLD));
    let folder = home.0.path().to_owned();
    fs::create_dir(folder.join(".new-x")).unwrap();
    assert_eq!(take_away(&folder), Ok(()));
    assert!(!folder.exists());
}

#[test]
fn what_curl_says_has_its_words() {
    for (code, fault) in [
        (6, Fault::Offline),
        (28, Fault::Offline),
        (60, Fault::Insecure),
        (18, Fault::Cut),
        (63, Fault::TooLarge),
    ] {
        assert_eq!(fault_of(Some(code)), fault);
    }
    assert!(matches!(fault_of(Some(23)), Fault::Disk(_)));
    assert_eq!(Fault::from(io::Error::from(io::ErrorKind::StorageFull)), Fault::Full);
}
