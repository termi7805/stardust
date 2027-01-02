use std::io;

use winsafe::{HSTD, SysResult, co};

pub type Mode = co::CONSOLE;

pub fn read() -> io::Result<Mode> {
    told(keyboard().and_then(|keyboard| keyboard.GetConsoleMode()))
}

pub fn hide(before: &Mode) -> io::Result<()> {
    restore(&(*before & !co::CONSOLE::ENABLE_ECHO_INPUT))
}

pub fn restore(mode: &Mode) -> io::Result<()> {
    told(keyboard().and_then(|keyboard| keyboard.SetConsoleMode(*mode)))
}

fn keyboard() -> SysResult<HSTD> {
    HSTD::GetStdHandle(co::STD_HANDLE::INPUT).map(|mut keyboard| keyboard.leak())
}

fn told<T>(result: SysResult<T>) -> io::Result<T> {
    result.map_err(|e| io::Error::from_raw_os_error(e.raw() as i32))
}
