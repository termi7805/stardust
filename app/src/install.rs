use std::{
    env, fmt,
    fs::{self, File, TryLockError},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use stardust_system::{
    files::private_folder,
    process::{Group, own_group},
};
use stardust_texts::t;

use crate::{
    review::{self, Busy, MAX_TEXT, Trouble, file_name},
    rules::{LIMIT, Snag, ask},
    supplies::Progress,
    text::clean,
};

pub const HOME: &str = "github.com/termi7805/stardome";
const API: &str = "https://api.github.com/repos/termi7805/stardome/releases/latest";
const FILES: &str = "https://github.com/termi7805/stardome/releases/download";
const HOSTS: [&str; 2] = ["release-assets.githubusercontent.com", "objects.githubusercontent.com"];
const NAME: &str = "stardome";
const LOCK: &str = ".lock";
const DRAFT: &str = ".new-";
const ASIDE: &str = ".old-";
const MOST_ANSWER: u64 = 4 << 20;
const MOST_SUMS: u64 = 64 << 10;
const MOST_PROGRAM: u64 = 200 << 20;
const MOST_ADDRESS: u64 = 16 << 10;
const SHORT: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(1800);
const PAUSE: Duration = Duration::from_millis(50);
const TRIES: u32 = if cfg!(windows) { 10 } else { 1 };
const BETWEEN: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    numbers: [u32; 3],
    last: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Stopped,
    NoCurl,
    NoSystem,
    NoBuild(Version),
    Offline,
    Insecure,
    Limited,
    Unexpected(String),
    Elsewhere,
    TooLarge,
    Cut,
    NoSum,
    WrongSum,
    Disk(String),
    Full,
    Taken,
    Incompatible(Version),
    Unusable(String),
    NotReplaced(String),
    NotRemoved(String),
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    next: String,
}

struct Site {
    api: String,
    files: String,
    hosts: Vec<String>,
    scheme: &'static str,
    curl: PathBuf,
    system: Option<&'static str>,
    version_of: fn(&Path) -> Result<String, Trouble>,
}

impl Version {
    pub fn read(text: &str) -> Option<Self> {
        let text = text.split_once('+').map_or(text, |(text, _)| text);
        let (numbers, last) = text.split_once('-').map_or((text, true), |(text, _)| (text, false));
        let number = |text: &str| {
            let plain = text.bytes().all(|byte| byte.is_ascii_digit());
            let plain = plain && (text == "0" || !text.starts_with('0'));
            text.parse().ok().filter(|_| plain)
        };
        let numbers: Vec<u32> = numbers.split('.').map(number).collect::<Option<_>>()?;
        Some(Self { numbers: numbers.try_into().ok()?, last })
    }

    fn of_tag(tag: &str) -> Option<Self> {
        Self::read(tag.strip_prefix('v')?)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.numbers;
        write!(f, "{major}.{minor}.{patch}")
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Self::Stopped => t!(install.stopped).into(),
            Self::NoCurl => t!(install.no_curl).into(),
            Self::NoSystem => t!(install.no_system, system = here()),
            Self::NoBuild(version) => t!(install.no_build, version = version, system = here()),
            Self::Offline => t!(install.offline).into(),
            Self::Insecure => t!(install.insecure).into(),
            Self::Limited => t!(install.limited).into(),
            Self::Unexpected(what) => t!(install.unexpected, what = what),
            Self::Elsewhere => t!(install.elsewhere).into(),
            Self::TooLarge => t!(install.too_large).into(),
            Self::Cut => t!(install.cut).into(),
            Self::NoSum => t!(install.no_sum).into(),
            Self::WrongSum => t!(install.wrong_sum).into(),
            Self::Disk(reason) => t!(install.disk, reason = reason),
            Self::Full => t!(install.full).into(),
            Self::Taken => t!(install.taken).into(),
            Self::Incompatible(version) => t!(install.incompatible, version = version),
            Self::Unusable(reason) => t!(install.unusable, reason = reason),
            Self::NotReplaced(reason) => t!(install.not_replaced, reason = reason),
            Self::NotRemoved(reason) => t!(install.not_removed, reason = reason),
        })
    }
}

impl From<io::Error> for Fault {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::Full,
            _ => Self::Disk(told(&e)),
        }
    }
}

fn told(e: &impl fmt::Display) -> String {
    clean(&e.to_string(), MAX_TEXT)
}

fn here() -> String {
    format!("{} {}", env::consts::OS, env::consts::ARCH)
}

fn system(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        ("macos", "aarch64") => "macos-aarch64",
        ("windows", "x86_64") => "windows-x86_64.exe",
        ("windows", "aarch64") => "windows-aarch64.exe",
        _ => return None,
    })
}

pub fn is_possible() -> bool {
    system(env::consts::OS, env::consts::ARCH).is_some()
}

fn curl() -> Option<PathBuf> {
    let folder = match env::consts::OS {
        "macos" => Some("/usr/bin".into()),
        "windows" => env::var_os("SYSTEMROOT").map(|root| PathBuf::from(root).join("System32")),
        _ => None,
    };
    review::tool("curl", folder)
}

fn own_folder() -> Result<PathBuf, Fault> {
    review::own_folder().ok_or_else(|| Fault::Disk(t!(install.no_folder).into()))
}

pub fn latest(stop: &AtomicBool) -> Result<Option<Release>, Fault> {
    Site::github()?.latest(stop)
}

pub fn install(
    release: &Release,
    stop: &AtomicBool,
    tell: impl FnMut(Progress),
) -> Result<(), Fault> {
    Site::github()?.install(&own_folder()?, release, stop, tell)
}

pub fn recover() {
    if let Some(folder) = review::own_folder().filter(|folder| folder.is_dir())
        && let Ok(_held) = hold(&folder)
    {
        tidy(&folder);
    }
}

pub fn remove(history: bool) -> Result<(), Fault> {
    let folder = own_folder()?;
    let refused = |snag: Snag| Fault::NotRemoved(snag.to_string());
    let run = |args: &[&str]| match review::own_program() {
        Some(program) => {
            ask(Command::new(program), &env::temp_dir(), args, LIMIT).map(drop).map_err(refused)
        }
        None => Ok(()),
    };
    let works = review::own_program().is_some_and(|program| review::version_at(&program).is_ok());
    if works && review::brought(None).is_none() {
        if history {
            run(&["history", "delete", "--all"])?;
        }
        run(&["download", "--remove"])?;
    }
    take_away(&folder)
}

fn take_away(folder: &Path) -> Result<(), Fault> {
    let held = hold(folder)?;
    tidy(folder);
    match patiently(|| fs::remove_file(folder.join(file_name(NAME)))) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(Fault::NotRemoved(told(&e)));
        }
        _ => {}
    }
    drop(held);
    let _ = fs::remove_file(folder.join(LOCK));
    let _ = fs::remove_dir(folder);
    Ok(())
}

struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn hold(folder: &Path) -> Result<Held, Fault> {
    let lock = File::options().create(true).truncate(false).write(true).open(folder.join(LOCK))?;
    match lock.try_lock() {
        Ok(()) => Ok(Held(lock)),
        Err(TryLockError::WouldBlock) => Err(Fault::Taken),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn tidy(folder: &Path) {
    let place = folder.join(file_name(NAME));
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let named = |path: &Path, start: &str| {
        path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(start))
    };
    let mut old: Vec<_> = vec![];
    for path in entries.map(|entry| entry.path()) {
        if named(&path, DRAFT) {
            let _ = fs::remove_dir_all(path);
        } else if named(&path, ASIDE) {
            old.push(path);
        }
    }
    old.sort();
    if fs::symlink_metadata(&place).is_err()
        && let Some(last) = old.pop()
    {
        let _ = fs::rename(last, &place);
    }
    for path in old {
        let _ = fs::remove_file(path);
    }
}

fn patiently<T>(mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut tries = 1;
    loop {
        match act() {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < TRIES => {
                tries += 1;
                thread::sleep(BETWEEN);
            }
            done => return done,
        }
    }
}

fn replace(
    new: &Path,
    place: &Path,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), Fault> {
    let failed = |e: io::Error| Fault::NotReplaced(told(&e));
    let Err(first) = rename(new, place) else { return Ok(()) };
    if fs::symlink_metadata(place).is_err() {
        return Err(failed(first));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let aside = place.with_file_name(format!("{ASIDE}{:039}", now.as_nanos()));
    rename(place, &aside).map_err(|_| failed(first))?;
    if let Err(e) = rename(new, place) {
        rename(&aside, place).map_err(failed)?;
        return Err(failed(e));
    }
    let _ = fs::remove_file(aside);
    Ok(())
}

fn sum_of(text: &str, file: &str) -> Option<String> {
    let lines = text.lines().filter_map(|line| line.split_once("  "));
    let mut sums = lines.filter(|(_, name)| *name == file).map(|(sum, _)| sum);
    let sum = sums
        .next()
        .filter(|sum| sum.len() == 64 && sum.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
    sums.next().is_none().then(|| sum.to_ascii_lowercase())
}

fn sum(path: &Path) -> io::Result<String> {
    let (mut file, mut hasher) = (File::open(path)?, Sha256::new());
    let mut piece = vec![0; 1 << 20];
    loop {
        match file.read(&mut piece)? {
            0 => break,
            read => hasher.update(&piece[..read]),
        }
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn allow(program: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(program, fs::Permissions::from_mode(0o700))?;
    }
    File::open(program)?.sync_all().or_else(|e| if cfg!(windows) { Ok(()) } else { Err(e) })
}

fn fault_of(code: Option<i32>) -> Fault {
    match code {
        Some(5..=7 | 28 | 52 | 55 | 56 | 92 | 95 | 96) => Fault::Offline,
        Some(18) => Fault::Cut,
        Some(23) => Fault::Disk(t!(install.not_written).into()),
        Some(35 | 51 | 53 | 54 | 58..=60 | 66 | 77 | 80 | 82 | 83 | 90 | 91) => Fault::Insecure,
        Some(63) => Fault::TooLarge,
        Some(code) => Fault::Unexpected(format!("curl {code}")),
        None => Fault::Unexpected("curl".into()),
    }
}

impl Site {
    fn github() -> Result<Self, Fault> {
        Ok(Self {
            api: API.into(),
            files: FILES.into(),
            hosts: HOSTS.map(str::to_owned).into(),
            scheme: "https",
            curl: curl().ok_or(Fault::NoCurl)?,
            system: system(env::consts::OS, env::consts::ARCH),
            version_of: review::version_at,
        })
    }

    fn latest(&self, stop: &AtomicBool) -> Result<Option<Release>, Fault> {
        let system = self.system.ok_or(Fault::NoSystem)?;
        let draft = tempfile::Builder::new().prefix("stardust-install-").tempdir()?;
        let file = draft.path().join("latest.json");
        let answer = self.get(&self.api, &file, MOST_ANSWER, SHORT, stop, |_| {})?;
        match answer.status {
            200 => {}
            404 => return Ok(None),
            429 => return Err(Fault::Limited),
            403 if is_limit(&fs::read(&file).unwrap_or_default()) => return Err(Fault::Limited),
            300..=399 => return Err(Fault::Elsewhere),
            status => return Err(Fault::Unexpected(status.to_string())),
        }
        let odd = || Fault::Unexpected(t!(install.odd_answer).into());
        let latest: Latest = serde_json::from_slice(&fs::read(&file)?).map_err(|_| odd())?;
        if latest.draft || latest.prerelease {
            return Ok(None);
        }
        let version = Version::of_tag(&latest.tag_name).ok_or_else(odd)?;
        if !version.last {
            return Ok(None);
        }
        let name = format!("{NAME}-{version}-{system}");
        let asset = latest.assets.iter().find(|asset| asset.name == name);
        let size = asset.ok_or(Fault::NoBuild(version))?.size;
        match size {
            0 => Err(odd()),
            1..=MOST_PROGRAM => Ok(Some(Release { version, size })),
            _ => Err(Fault::TooLarge),
        }
    }

    fn install(
        &self,
        folder: &Path,
        release: &Release,
        stop: &AtomicBool,
        mut tell: impl FnMut(Progress),
    ) -> Result<(), Fault> {
        let Release { version, size } = *release;
        let system = self.system.ok_or(Fault::NoSystem)?;
        private_folder(folder)?;
        let _held = hold(folder)?;
        tidy(folder);
        let place = folder.join(file_name(NAME));
        let now = (self.version_of)(&place).ok().and_then(|now| Version::read(&now));
        if now.is_some_and(|now| now >= version) {
            return Ok(());
        }
        let draft = tempfile::Builder::new().prefix(DRAFT).tempdir_in(folder)?;
        let name = format!("{NAME}-{version}-{system}");
        let address = |name: &str| format!("{}/v{version}/{name}", self.files);

        let sums = draft.path().join("SHA256SUMS");
        let listed = address(&format!("{NAME}-{version}-SHA256SUMS"));
        match self.bring(&listed, &sums, MOST_SUMS, SHORT, stop, |_| {})? {
            200 => {}
            404 => return Err(Fault::NoSum),
            status => return Err(Fault::Unexpected(status.to_string())),
        }
        let expected = sum_of(&String::from_utf8_lossy(&fs::read(&sums)?), &name);
        let expected = expected.ok_or(Fault::NoSum)?;

        let program = draft.path().join(&name);
        let mut told = |done| tell(Progress { what: String::new(), done, total: size });
        told(0);
        match self.bring(&address(&name), &program, size, LONG, stop, &mut told)? {
            200 => {}
            404 => return Err(Fault::NoBuild(version)),
            status => return Err(Fault::Unexpected(status.to_string())),
        }
        if program.metadata()?.len() != size {
            return Err(Fault::Cut);
        }
        told(size);
        if sum(&program)? != expected {
            return Err(Fault::WrongSum);
        }
        allow(&program)?;
        match (self.version_of)(&program) {
            Ok(own) if Version::read(&own) == Some(version) => {}
            Ok(_) | Err(Trouble::OtherFormat) => return Err(Fault::Incompatible(version)),
            Err(trouble) => return Err(Fault::Unusable(trouble.to_string())),
        }
        if stop.load(Ordering::Relaxed) {
            return Err(Fault::Stopped);
        }
        replace(&program, &place, |from, to| patiently(|| fs::rename(from, to)))
    }

    fn bring(
        &self,
        address: &str,
        to: &Path,
        most: u64,
        limit: Duration,
        stop: &AtomicBool,
        mut watch: impl FnMut(u64),
    ) -> Result<u16, Fault> {
        let answer = self.get(address, to, most, limit, stop, &mut watch)?;
        if !(300..=399).contains(&answer.status) {
            return Ok(answer.status);
        }
        if !self.is_known(&answer.next) {
            return Err(Fault::Elsewhere);
        }
        let answer = self.get(&answer.next, to, most, limit, stop, &mut watch)?;
        match answer.status {
            300..=399 => Err(Fault::Elsewhere),
            status => Ok(status),
        }
    }

    fn is_known(&self, address: &str) -> bool {
        let rest = address.strip_prefix(self.scheme).and_then(|rest| rest.strip_prefix("://"));
        let host = rest.and_then(|rest| rest.split(['/', '?', '#']).next());
        let plain = address.bytes().all(|byte| byte.is_ascii_graphic());
        plain && host.is_some_and(|host| self.hosts.iter().any(|known| known == host))
    }

    fn get(
        &self,
        address: &str,
        to: &Path,
        most: u64,
        limit: Duration,
        stop: &AtomicBool,
        mut watch: impl FnMut(u64),
    ) -> Result<Answer, Fault> {
        let _busy = Busy::new();
        let stopped = || stop.load(Ordering::Relaxed) || review::is_leaving();
        if stopped() {
            return Err(Fault::Stopped);
        }
        let _ = fs::remove_file(to);
        let mut command = Command::new(&self.curl);
        command.args(["-q", "--silent", "--globoff", "--tlsv1.2"]);
        command.arg("--proto").arg(format!("={}", self.scheme));
        command.args(["--connect-timeout", "20", "--speed-limit", "500", "--speed-time", "30"]);
        command.arg("--max-time").arg(limit.as_secs().to_string());
        command.arg("--max-filesize").arg(most.to_string()).arg("--output").arg(to);
        command.args(["--write-out", "%{http_code} %{redirect_url}", "--url", address]);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        command.current_dir(to.parent().unwrap_or(Path::new("/")));
        own_group(&mut command);
        let mut child = command.spawn().map_err(|e| Fault::Unexpected(told(&e)))?;
        let group = Group::of(Some(child.id()));
        let start = Instant::now();
        let end = loop {
            if let Some(status) = child.try_wait()? {
                break Ok(status);
            }
            let size = to.metadata().map_or(0, |meta| meta.len());
            if stopped() {
                break Err(Fault::Stopped);
            }
            if size > most {
                break Err(Fault::TooLarge);
            }
            if start.elapsed() > limit + SHORT {
                break Err(Fault::Offline);
            }
            watch(size);
            thread::sleep(PAUSE);
        };
        let status = match end {
            Ok(status) => status,
            Err(fault) => {
                drop(group);
                let _ = child.wait();
                return Err(fault);
            }
        };
        group.ended();
        if !status.success() {
            return Err(fault_of(status.code()));
        }
        let mut answer = String::new();
        if let Some(output) = child.stdout.take() {
            output.take(MOST_ADDRESS).read_to_string(&mut answer)?;
        }
        let (code, next) = answer.split_once(' ').unwrap_or((&answer, ""));
        let status = code.parse().map_err(|_| Fault::Unexpected("curl".into()))?;
        Ok(Answer { status, next: next.to_owned() })
    }
}

fn is_limit(body: &[u8]) -> bool {
    String::from_utf8_lossy(body).to_lowercase().contains("rate limit")
}

#[cfg(test)]
mod tests;
