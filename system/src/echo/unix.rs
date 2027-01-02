use std::io::{self, stdin};

use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};

pub type Mode = Termios;

pub fn read() -> io::Result<Mode> {
    Ok(tcgetattr(stdin())?)
}

pub fn hide(before: &Mode) -> io::Result<()> {
    let mut mode = before.clone();
    mode.local_modes.remove(LocalModes::ECHO);
    restore(&mode)
}

pub fn restore(mode: &Mode) -> io::Result<()> {
    Ok(tcsetattr(stdin(), OptionalActions::Now, mode)?)
}
