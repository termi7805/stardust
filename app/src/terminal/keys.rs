use alacritty_terminal::term::TermMode;
use gpui::{Keystroke, MouseButton};

const START: &str = "\x1b[200~";
const END: &str = "\x1b[201~";

pub fn encode(keystroke: &Keystroke, mode: TermMode, is_mac: bool) -> Option<Vec<u8>> {
    let held = keystroke.modifiers;
    if held.platform || held.function && keystroke.key_char.is_some() {
        return None;
    }
    let key = keystroke.key.as_str();
    let level = 1 + held.shift as u8 + 2 * held.alt as u8 + 4 * held.control as u8;
    let application = mode.contains(TermMode::APP_CURSOR);
    let letter = |end: char| match (level, application) {
        (1, true) => format!("\x1bO{end}"),
        (1, false) => format!("\x1b[{end}"),
        _ => format!("\x1b[1;{level}{end}"),
    };
    let number = |n: u8| match level {
        1 => format!("\x1b[{n}~"),
        _ => format!("\x1b[{n};{level}~"),
    };
    let function = |end: char| match level {
        1 => format!("\x1bO{end}"),
        _ => format!("\x1b[1;{level}{end}"),
    };
    let meta = |text: &str| if held.alt { format!("\x1b{text}") } else { text.to_owned() };
    let sequence = match key {
        "up" => letter('A'),
        "down" => letter('B'),
        "right" => letter('C'),
        "left" => letter('D'),
        "home" => letter('H'),
        "end" => letter('F'),
        "insert" => number(2),
        "delete" => number(3),
        "pageup" => number(5),
        "pagedown" => number(6),
        "f1" => function('P'),
        "f2" => function('Q'),
        "f3" => function('R'),
        "f4" => function('S'),
        "f5" => number(15),
        "f6" => number(17),
        "f7" => number(18),
        "f8" => number(19),
        "f9" => number(20),
        "f10" => number(21),
        "f11" => number(23),
        "f12" => number(24),
        "enter" if mode.contains(TermMode::LINE_FEED_NEW_LINE) => meta("\r\n"),
        "enter" => meta("\r"),
        "tab" if held.shift => "\x1b[Z".into(),
        "tab" => meta("\t"),
        "escape" => meta("\x1b"),
        "backspace" if held.control => meta("\x08"),
        "backspace" => meta("\x7f"),
        "space" if held.control => meta("\0"),
        _ => return chord(keystroke, is_mac),
    };
    Some(sequence.into_bytes())
}

fn chord(keystroke: &Keystroke, is_mac: bool) -> Option<Vec<u8>> {
    let held = keystroke.modifiers;
    let written = keystroke.key_char.as_deref().filter(|text| !text.contains(char::is_control));
    let key = if keystroke.key == "space" { " " } else { keystroke.key.as_str() };
    let mut letters = key.chars();
    let letter = letters.next().filter(|_| letters.next().is_none())?;
    if held.control {
        if held.alt && written.is_some() {
            return None;
        }
        let code = match letter.to_ascii_lowercase() {
            letter @ 'a'..='z' => letter as u8 & 0x1f,
            '@' | '2' => 0,
            '[' | '3' => 0x1b,
            '\\' | '4' => 0x1c,
            ']' | '5' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '-' | '/' | '7' => 0x1f,
            '?' | '8' => 0x7f,
            _ => return None,
        };
        return Some(if held.alt { vec![0x1b, code] } else { vec![code] });
    }
    if !held.alt || is_mac {
        return None;
    }
    let text = match written {
        Some(text) => text.to_owned(),
        None if held.shift => letter.to_uppercase().collect(),
        None => letter.to_string(),
    };
    Some(format!("\x1b{text}").into_bytes())
}

pub struct Paste {
    pub bytes: Vec<u8>,
    pub lines: usize,
    pub risky: bool,
}

pub fn paste(text: &str, mode: TermMode) -> Paste {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    let text: String =
        text.chars().filter(|c| matches!(c, '\r' | '\t') || !c.is_control()).collect();
    let lines = text.strip_suffix('\r').unwrap_or(&text).matches('\r').count() + 1;
    let together = mode.contains(TermMode::BRACKETED_PASTE);
    let risky = !together && text.contains('\r');
    let text = if together && !text.is_empty() { format!("{START}{text}{END}") } else { text };
    Paste { bytes: text.into_bytes(), lines, risky }
}

pub fn text(text: &str) -> Vec<u8> {
    text.chars().filter(|c| !c.is_control()).collect::<String>().into_bytes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touch {
    Down(MouseButton),
    Up(MouseButton),
    Drag(Option<MouseButton>),
    Wheel { up: bool },
}

pub fn touch(
    touch: Touch,
    (row, column): (usize, usize),
    held: gpui::Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let number = |button| match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    };
    let (code, release) = match touch {
        _ if !mode.intersects(TermMode::MOUSE_MODE) => return None,
        Touch::Down(button) => (number(button)?, false),
        Touch::Up(button) => (number(button)?, true),
        Touch::Drag(None) if !mode.contains(TermMode::MOUSE_MOTION) => return None,
        Touch::Drag(None) => (35, false),
        Touch::Drag(Some(_)) if !mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG) => {
            return None;
        }
        Touch::Drag(Some(button)) => (32 + number(button)?, false),
        Touch::Wheel { up } => (if up { 64 } else { 65 }, false),
    };
    let code = code + 8 * held.alt as u8 + 16 * held.control as u8;
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{};{}{end}", column + 1, row + 1).into_bytes());
    }
    let code = if release { 3 + (code & 24) } else { code };
    let place = |n: usize| u8::try_from(n + 33).ok();
    Some(vec![0x1b, b'[', b'M', 32 + code, place(column)?, place(row)?])
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, OperatingSystem};

    use super::*;

    fn press(keys: &str, mode: TermMode) -> Option<String> {
        let keystroke = Keystroke::parse_with_os(keys, OperatingSystem::Linux).unwrap();
        encode(&keystroke, mode, false).map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn keys_reach_the_shell_as_it_expects() {
        let plain = TermMode::default();
        for (keys, sent) in [
            ("ctrl-c", "\x03"),
            ("ctrl-d", "\x04"),
            ("ctrl-z", "\x1a"),
            ("ctrl-k", "\x0b"),
            ("ctrl-space", "\0"),
            ("ctrl-[", "\x1b"),
            ("ctrl-\\", "\x1c"),
            ("ctrl-alt-e", "\x1b\x05"),
            ("alt-b", "\x1bb"),
            ("alt-shift-b", "\x1bB"),
            ("alt-ñ", "\x1bñ"),
            ("enter", "\r"),
            ("alt-enter", "\x1b\r"),
            ("tab", "\t"),
            ("shift-tab", "\x1b[Z"),
            ("escape", "\x1b"),
            ("backspace", "\x7f"),
            ("up", "\x1b[A"),
            ("ctrl-left", "\x1b[1;5D"),
            ("delete", "\x1b[3~"),
            ("shift-f5", "\x1b[15;2~"),
            ("f1", "\x1bOP"),
        ] {
            assert_eq!(press(keys, plain).as_deref(), Some(sent), "{keys}");
        }
        assert_eq!(press("up", plain | TermMode::APP_CURSOR).as_deref(), Some("\x1bOA"));
        for text in ["a", "ñ", "cmd-c", "dead_acute", "space"] {
            assert_eq!(press(text, plain), None, "{text}");
        }
    }

    #[test]
    fn what_another_key_writes_is_text() {
        let control = Modifiers { control: true, alt: true, ..Modifiers::default() };
        let at = Keystroke { modifiers: control, key: "q".into(), key_char: Some("@".into()) };
        assert_eq!(encode(&at, TermMode::default(), false), None, "AltGr en Windows");
        let alt = Modifiers::alt();
        let at = Keystroke { modifiers: alt, key: "2".into(), key_char: Some("@".into()) };
        assert_eq!(encode(&at, TermMode::default(), true), None, "Opción en macOS");
    }

    #[test]
    fn a_paste_cannot_end_itself_nor_press_keys() {
        let sent = |text: &str, mode| {
            let paste = paste(text, mode);
            (String::from_utf8(paste.bytes).unwrap(), paste.lines, paste.risky)
        };
        let (plain, together) = (TermMode::default(), TermMode::BRACKETED_PASTE);
        let evil = "a\x1b[201~\u{9b}201~\x03\nrm -rf x\r\n";
        assert_eq!(sent(evil, plain), ("a[201~201~\rrm -rf x\r".into(), 2, true));
        let (text, lines, risky) = sent(evil, together);
        assert_eq!(text, "\x1b[200~a[201~201~\rrm -rf x\r\x1b[201~");
        assert_eq!((lines, risky), (2, false));
        assert_eq!(sent("ls\t-l", plain), ("ls\t-l".into(), 1, false));
        assert_eq!(sent("ls\n", plain), ("ls\r".into(), 1, true), "se ejecutaría sola");
        assert_eq!(sent("", together).0, "");
    }

    #[test]
    fn the_mouse_is_only_told_to_who_asks() {
        let left = Touch::Down(MouseButton::Left);
        let held = Modifiers::default();
        let told = |what, mode| {
            touch(what, (4, 9), held, mode).map(|bytes| String::from_utf8(bytes).unwrap())
        };
        assert_eq!(told(left, TermMode::default()), None);
        let clicks = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(told(left, clicks).as_deref(), Some("\x1b[M *%"));
        assert_eq!(told(Touch::Up(MouseButton::Left), clicks).as_deref(), Some("\x1b[M#*%"));
        let modern = clicks | TermMode::SGR_MOUSE;
        assert_eq!(told(left, modern).as_deref(), Some("\x1b[<0;10;5M"));
        assert_eq!(told(Touch::Wheel { up: true }, modern).as_deref(), Some("\x1b[<64;10;5M"));
        assert_eq!(told(Touch::Drag(Some(MouseButton::Left)), modern), None);
        let drags = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        let drag = told(Touch::Drag(Some(MouseButton::Left)), drags);
        assert_eq!(drag.as_deref(), Some("\x1b[<32;10;5M"));
        assert_eq!(touch(left, (4, 900), held, clicks), None, "no cabe en el modo antiguo");
    }
}
