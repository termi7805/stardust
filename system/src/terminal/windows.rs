use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    os::windows::fs::FileExt,
    path::Path,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    event::WindowSize,
    tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options, Pty, Shell},
};

use winsafe::{HPROCESS, co};

use super::lines::Lines;
use crate::family::Family;

const SIZE: WindowSize =
    WindowSize { num_lines: 50, num_cols: 4000, cell_width: 1, cell_height: 1 };
const STEP: Duration = Duration::from_millis(10);
const WINDOWS_GUI: u16 = 2;
const LAST_WORDS: Duration = Duration::from_millis(500);

pub struct Terminal {
    console: Pty,
    root: u32,
    typed: Receiver<Vec<u8>>,
    keys: Sender<Vec<u8>>,
    unsent: Vec<u8>,
    ready: Vec<u8>,
    lines: Lines,
    ended: Option<(bool, Instant)>,
}

pub struct Keyboard(Sender<Vec<u8>>);

impl Write for Keyboard {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.send(bytes.into()).map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Terminal {
    pub fn start(
        program: &Path,
        args: &[&str],
        place: &str,
        variables: &[(&str, &OsStr)],
    ) -> io::Result<Self> {
        let text = |text: &OsStr| text.to_str().map(str::to_owned);
        let text = |value| text(value).ok_or(io::ErrorKind::InvalidFilename);
        let mut env = HashMap::from([(place.to_owned(), "CONOUT$".to_owned())]);
        for (name, value) in variables {
            env.insert((*name).to_owned(), text(value)?);
        }
        let program = format!("\"{}\"", text(program.as_os_str())?);
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        let options = Options {
            shell: Some(Shell::new(program, args)),
            working_directory: std::env::home_dir(),
            drain_on_exit: true,
            env,
            escape_args: true,
        };
        let console = tty::new(&options, SIZE, 0)?;
        let root = console.child_watcher().pid().map_or(0, Into::into);
        let (keys, typed) = channel();
        Ok(Self {
            console,
            root,
            typed,
            keys,
            unsent: vec![],
            ready: vec![],
            lines: Lines::default(),
            ended: None,
        })
    }

    pub fn keyboard(&self) -> io::Result<Keyboard> {
        Ok(Keyboard(self.keys.clone()))
    }

    pub fn read(&mut self, buffer: &mut [u8], wait: Duration) -> io::Result<Option<usize>> {
        let started = Instant::now();
        loop {
            self.unsent.extend(self.typed.try_iter().flatten());
            let sent = self.console.writer().write(&self.unsent)?;
            self.unsent.drain(..sent);
            let read = self.console.reader().read(buffer)?;
            self.ready.extend(self.lines.read(&buffer[..read]));
            if !self.ready.is_empty() {
                let length = self.ready.len().min(buffer.len());
                buffer[..length].copy_from_slice(&self.ready[..length]);
                self.ready.drain(..length);
                return Ok(Some(length));
            } else if read > 0 {
                continue;
            } else if started.elapsed() >= wait {
                return Ok(None);
            } else {
                thread::sleep(STEP);
            }
        }
    }

    pub fn ended(&mut self) -> Option<bool> {
        if self.ended.is_none()
            && let Some(ChildEvent::Exited(status)) = self.console.next_child_event()
        {
            let success = status.is_some_and(|status| status.success());
            self.ended = Some((success, Instant::now()));
        }
        let (success, at) = self.ended?;
        (at.elapsed() >= LAST_WORDS).then_some(success)
    }

    pub fn kill(self) {
        end(self.root);
        let family = Family::of(self.root);
        for _ in 0..100 {
            let mut left = family.members();
            left.retain(|pid| !has_windows(*pid));
            if left.is_empty() {
                break;
            }
            left.into_iter().for_each(end);
            thread::sleep(STEP);
        }
    }
}

fn end(pid: u32) {
    if let Ok(process) = HPROCESS::OpenProcess(co::PROCESS::TERMINATE, false, pid) {
        let _ = process.TerminateProcess(1);
    }
}

fn has_windows(pid: u32) -> bool {
    let access = co::PROCESS::QUERY_LIMITED_INFORMATION;
    let program = HPROCESS::OpenProcess(access, false, pid)
        .and_then(|process| process.QueryFullProcessImageName(co::PROCESS_NAME::WIN32));
    program.is_ok_and(|path| subsystem(Path::new(&path)).is_ok_and(|kind| kind == WINDOWS_GUI))
}

fn subsystem(program: &Path) -> io::Result<u16> {
    let file = File::open(program)?;
    let (mut header, mut kind) = ([0; 4], [0; 2]);
    file.seek_read(&mut header, 0x3c)?;
    file.seek_read(&mut kind, u64::from(u32::from_le_bytes(header)) + 92)?;
    Ok(u16::from_le_bytes(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_with_windows_is_told_from_one_of_the_console() {
        let system = Path::new(&std::env::var_os("SYSTEMROOT").unwrap()).join("System32");
        assert_eq!(subsystem(&system.join("notepad.exe")).unwrap(), WINDOWS_GUI);
        assert_ne!(subsystem(&system.join("cmd.exe")).unwrap(), WINDOWS_GUI);
    }
}
