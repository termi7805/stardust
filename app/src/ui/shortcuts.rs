use gpui::{
    Action, App, KeyBinding, KeyBindingContextPredicate, Modifiers, NoAction, SharedString,
};
use stardust_texts::t;

use super::terminals::{self, ScrollBy, ScrollTo};
use super::{
    CloseWindow, Confirm, Dismiss, FindFile, FindInTalk, FindText, FocusNext, FocusPrevious, Hide,
    HideOthers, LargerText, Minimize, NewSession, OpenInEditor, OpenPalette, Quit, ReopenFile,
    ReplaceText, SelectDown, SelectUp, ShowFiles, ShowGraph, ShowHome, ShowSettings, ShowWork,
    SmallerText, ToggleChanges, ToggleEvents, ToggleFullScreen, ToggleProject, ToggleTerminal,
    UsualText, composer,
    context_menu::OpenMenu,
    diff_list::{Annotate, ExtendDown, ExtendUp, NextFinding, PreviousFinding},
    explorer::{
        self, Discard, Enter, First, Last, Leave, Refresh, Rename,
        contents::{LeaveOut, MatchCase, ReplacePicked, UseExpression, WholeWord},
    },
    file_view::{
        CloseFile, DeleteNextWord, Down, Duplicate, DuplicateUp, Find, GoToLine, Indent, LeaveBack,
        LeaveText, Next, NextFile, Outdent, Previous, PreviousFile, Save, SwitchReading,
        ToggleComment, Up,
    },
    input::{
        Backspace, Copy, Cut, Delete, DeleteWord, Move, Newline, Paste, PasteText, Redo, SelectAll,
        Undo,
    },
};
use crate::sheet::Motion;

struct Shortcut {
    place: &'static str,
    keys: String,
    action: Box<dyn Action>,
}

macro_rules! shortcuts {
    ($($place:literal { $($keys:literal => $action:expr,)+ })+) => {
        vec![$($(Shortcut {
            place: $place,
            keys: $keys.into(),
            action: Box::new($action),
        },)+)+]
    };
}

fn common() -> Vec<Shortcut> {
    shortcuts! {
        "" {
            "secondary-k" => OpenPalette,
            "secondary-n" => NewSession,
            "secondary-t" => ShowWork,
            "secondary-," => ShowSettings,
            "secondary-g" => ShowGraph,
            "secondary-e" => ShowFiles,
            "secondary-p" => FindFile,
            "secondary-f" => FindInTalk,
            "secondary-shift-f" => FindText,
            "secondary-shift-t" => ReopenFile,
            "secondary-shift-o" => OpenInEditor,
            "secondary-j" => ToggleEvents,
            "secondary-r" => ToggleProject,
            "secondary-shift-j" => ToggleTerminal,
            "secondary-d" => ToggleChanges,
            "secondary-+" => LargerText,
            "secondary-=" => LargerText,
            "secondary--" => SmallerText,
            "secondary-0" => UsualText,
            "tab" => FocusNext,
            "shift-tab" => FocusPrevious,
            "escape" => Dismiss,
        }
        "Palette" {
            "up" => SelectUp,
            "down" => SelectDown,
            "enter" => Confirm,
        }
        "Form" {
            "secondary-enter" => Confirm,
        }
        "Menu > TextInput" {
            "enter" => Confirm,
        }
        "TextInput" {
            "backspace" => Backspace,
            "delete" => Delete,
            "secondary-a" => SelectAll,
            "secondary-v" => Paste,
            "secondary-shift-v" => PasteText,
            "secondary-c" => Copy,
            "secondary-x" => Cut,
            "secondary-z" => Undo,
            "secondary-shift-z" => Redo,
        }
        "TextArea" {
            "enter" => Newline,
        }
        "FileView" {
            "secondary-f" => Find,
            "secondary-l" => GoToLine,
            "f3" => Next,
            "shift-f3" => Previous,
            "ctrl-tab" => NextFile,
            "ctrl-shift-tab" => PreviousFile,
            "secondary-w" => CloseFile,
            "secondary-s" => Save,
            "shift-f10" => OpenMenu,
            "menu" => OpenMenu,
            "secondary-shift-m" => SwitchReading,
        }
        "FileBar > TextInput" {
            "enter" => Next,
            "shift-enter" => Previous,
        }
        "FileText" {
            "secondary-c" => Copy,
            "secondary-a" => SelectAll,
            "secondary-x" => Cut,
            "secondary-v" => Paste,
            "secondary-shift-v" => PasteText,
            "secondary-z" => Undo,
            "secondary-shift-z" => Redo,
            "backspace" => Backspace,
            "shift-backspace" => Backspace,
            "delete" => Delete,
            "enter" => Newline,
            "shift-enter" => Newline,
            "tab" => Indent,
            "shift-tab" => Outdent,
            "f6" => LeaveText,
            "shift-f6" => LeaveBack,
            "secondary-/" => ToggleComment,
            "alt-up" => Up,
            "alt-down" => Down,
            "shift-alt-down" => Duplicate,
            "shift-alt-up" => DuplicateUp,
        }
        "FilePage" {
            "secondary-c" => Copy,
            "secondary-a" => SelectAll,
            "up" => Move(Motion::Up, false),
            "down" => Move(Motion::Down, false),
            "pageup" => Move(Motion::PageUp, false),
            "pagedown" => Move(Motion::PageDown, false),
            "home" => Move(Motion::Top, false),
            "end" => Move(Motion::Bottom, false),
        }
        "Terminal" {
            "ctrl-tab" => terminals::Next,
            "ctrl-shift-tab" => terminals::Previous,
            "shift-pageup" => ScrollBy(true),
            "shift-pagedown" => ScrollBy(false),
            "shift-home" => ScrollTo(true),
            "shift-end" => ScrollTo(false),
            "shift-f10" => OpenMenu,
        }
        "Question" {
            "enter" => Confirm,
        }
        "Explorer" {
            "up" => SelectUp,
            "down" => SelectDown,
            "pageup" => explorer::PageUp,
            "pagedown" => explorer::PageDown,
            "enter" => Confirm,
            "secondary-f" => FindFile,
            "f5" => Refresh,
            "shift-f10" => OpenMenu,
            "menu" => OpenMenu,
            "f2" => Rename,
        }
        "Projects" {
            "up" => SelectUp,
            "down" => SelectDown,
            "pageup" => explorer::PageUp,
            "pagedown" => explorer::PageDown,
            "enter" => Confirm,
            "f5" => Refresh,
        }
        "Contents" {
            "up" => SelectUp,
            "down" => SelectDown,
            "pageup" => explorer::PageUp,
            "pagedown" => explorer::PageDown,
            "f5" => Refresh,
        }
        "Contents > TextInput" {
            "enter" => Confirm,
            "alt-enter" => ReplacePicked,
        }
        "Tree" {
            "secondary-x" => Cut,
            "secondary-c" => Copy,
            "secondary-v" => Paste,
            "right" => Enter,
            "left" => Leave,
            "home" => First,
            "end" => Last,
        }
        "ContextMenu" {
            "up" => SelectUp,
            "down" => SelectDown,
            "home" => First,
            "end" => Last,
            "enter" => Confirm,
            "space" => Confirm,
        }
        "Sidebar" {
            "shift-f10" => OpenMenu,
            "menu" => OpenMenu,
        }
        "Talk" {
            "secondary-c" => Copy,
            "f3" => Next,
            "shift-f3" => Previous,
        }
        "Changes" {
            "secondary-f" => NoAction {},
            "f8" => NextFinding,
            "shift-f8" => PreviousFinding,
        }
        "DiffList" {
            "up" => SelectUp,
            "down" => SelectDown,
            "pageup" => explorer::PageUp,
            "pagedown" => explorer::PageDown,
            "home" => First,
            "end" => Last,
            "enter" => Confirm,
            "shift-up" => ExtendUp,
            "shift-down" => ExtendDown,
            "c" => Annotate,
        }
        "Composer > TextArea" {
            "enter" => composer::Send,
            "shift-enter" => Newline,
        }
        "Commands > TextArea" {
            "up" => SelectUp,
            "down" => SelectDown,
            "enter" => Confirm,
            "tab" => Confirm,
        }
    }
}

fn mac() -> Vec<Shortcut> {
    shortcuts! {
        "" {
            "cmd-shift-h" => ShowHome,
            "cmd-shift-r" => ReplaceText,
            "cmd-w" => CloseWindow,
            "cmd-m" => Minimize,
            "ctrl-cmd-f" => ToggleFullScreen,
            "cmd-h" => Hide,
            "alt-cmd-h" => HideOthers,
            "cmd-q" => Quit,
        }
        "Terminal" {
            "cmd-c" => Copy,
            "cmd-v" => Paste,
            "cmd-a" => SelectAll,
            "cmd-t" => terminals::New,
            "cmd-w" => terminals::Close,
        }
        "TextInput" {
            "alt-backspace" => DeleteWord,
        }
        "FileText" {
            "alt-backspace" => DeleteWord,
            "alt-delete" => DeleteNextWord,
        }
        "FilePage" {
            "cmd-up" => Move(Motion::Top, false),
            "cmd-down" => Move(Motion::Bottom, false),
        }
        "Contents" {
            "alt-cmd-c" => MatchCase,
            "alt-cmd-w" => WholeWord,
            "alt-cmd-r" => UseExpression,
            "alt-cmd-x" => LeaveOut,
        }
        "Tree" {
            "cmd-backspace" => Discard,
            "delete" => Discard,
        }
    }
}

fn others() -> Vec<Shortcut> {
    shortcuts! {
        "" {
            "ctrl-h" => ShowHome,
            "ctrl-shift-h" => ReplaceText,
            "ctrl-add" => LargerText,
            "ctrl-subtract" => SmallerText,
        }
        "Terminal" {
            "ctrl-shift-c" => Copy,
            "ctrl-shift-v" => Paste,
            "shift-insert" => Paste,
            "ctrl-shift-a" => SelectAll,
            "ctrl-shift-t" => terminals::New,
            "ctrl-shift-w" => terminals::Close,
            "ctrl-shift-k" => OpenPalette,
        }
        "TextInput" {
            "ctrl-y" => Redo,
            "ctrl-backspace" => DeleteWord,
        }
        "FileText" {
            "ctrl-y" => Redo,
            "ctrl-backspace" => DeleteWord,
            "ctrl-delete" => DeleteNextWord,
        }
        "FilePage" {
            "ctrl-home" => Move(Motion::Top, false),
            "ctrl-end" => Move(Motion::Bottom, false),
        }
        "Contents" {
            "alt-c" => MatchCase,
            "alt-w" => WholeWord,
            "alt-r" => UseExpression,
            "alt-x" => LeaveOut,
        }
        "Tree" {
            "delete" => Discard,
        }
    }
}

fn motions(is_mac: bool) -> impl Iterator<Item = (&'static str, Motion)> {
    let common = [
        ("left", Motion::Left),
        ("right", Motion::Right),
        ("up", Motion::Up),
        ("down", Motion::Down),
        ("pageup", Motion::PageUp),
        ("pagedown", Motion::PageDown),
        ("home", Motion::Home),
        ("end", Motion::End),
    ];
    let own: &[_] = match is_mac {
        true => &[
            ("alt-left", Motion::WordLeft),
            ("alt-right", Motion::WordRight),
            ("cmd-left", Motion::Home),
            ("cmd-right", Motion::End),
            ("cmd-up", Motion::Top),
            ("cmd-down", Motion::Bottom),
        ],
        false => &[
            ("ctrl-left", Motion::WordLeft),
            ("ctrl-right", Motion::WordRight),
            ("ctrl-home", Motion::Top),
            ("ctrl-end", Motion::Bottom),
        ],
    };
    common.into_iter().chain(own.iter().copied())
}

fn moves(place: &'static str, keys: &str, motion: Motion) -> [Shortcut; 2] {
    [(keys.to_owned(), false), (format!("shift-{keys}"), true)].map(|(keys, extends)| Shortcut {
        place,
        keys,
        action: Box::new(Move(motion, extends)),
    })
}

fn stays_with_the_app(key: &str) -> bool {
    matches!(key, "," | "+" | "=" | "-" | "0" | "add" | "subtract")
}

fn left_to_the_shell(is_mac: bool) -> impl Iterator<Item = Shortcut> {
    let own = if is_mac { mac() } else { others() };
    let app = common().into_iter().chain(own).filter(|shortcut| shortcut.place.is_empty());
    let types = |keys: &str| matches!(keys, "tab" | "shift-tab" | "escape");
    let chord = move |keys: &str| {
        let main = keys.strip_prefix("secondary-").or_else(|| keys.strip_prefix("ctrl-"));
        !is_mac && main.is_some_and(|key| !key.starts_with("shift-") && !stays_with_the_app(key))
    };
    app.filter(move |shortcut| types(&shortcut.keys) || chord(&shortcut.keys)).map(|shortcut| {
        Shortcut { place: "Terminal", keys: shortcut.keys, action: Box::new(NoAction {}) }
    })
}

fn all(is_mac: bool) -> impl Iterator<Item = Shortcut> {
    let own = if is_mac { mac() } else { others() };
    let in_field = move |(keys, motion)| {
        let place = match motion {
            Motion::PageUp | Motion::PageDown => return None,
            Motion::Up | Motion::Down | Motion::Top | Motion::Bottom => "TextArea",
            _ => "TextInput",
        };
        Some(moves(place, keys, motion))
    };
    let in_field = motions(is_mac).filter_map(in_field).flatten();
    let in_file = motions(is_mac).flat_map(|(keys, motion)| moves("FileText", keys, motion));
    in_field.chain(common()).chain(own).chain(in_file).chain(left_to_the_shell(is_mac))
}

pub fn init(cx: &mut App) {
    let bindings: Vec<_> = all(cx.platform_info().is_mac())
        .map(|Shortcut { place, keys, action }| {
            let place = (!place.is_empty()).then(|| {
                KeyBindingContextPredicate::parse(place).expect("el sitio está bien escrito")
            });
            KeyBinding::load(&keys, action, place.map(Into::into), false, None, cx)
                .expect("el atajo está bien escrito")
        })
        .collect();
    cx.bind_keys(bindings);
}

pub fn shortcut(action: &dyn Action, cx: &App) -> SharedString {
    find(action, |_| true, cx)
}

pub fn shortcut_in(place: &str, action: &dyn Action, cx: &App) -> SharedString {
    let here = |binding: &KeyBinding| {
        binding.predicate().is_some_and(|predicate| predicate.to_string() == place)
    };
    find(action, here, cx)
}

fn find(action: &dyn Action, wanted: impl Fn(&KeyBinding) -> bool, cx: &App) -> SharedString {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut bindings = keymap.bindings_for_action(action).filter(|binding| wanted(binding));
    let Some([keys]) = bindings.next().map(KeyBinding::keystrokes) else {
        return SharedString::default();
    };
    label(keys.modifiers(), keys.key(), cx.platform_info().is_mac()).into()
}

fn label(modifiers: &Modifiers, key: &str, is_mac: bool) -> String {
    let Modifiers { control, alt, shift, platform, .. } = *modifiers;
    let names = match is_mac {
        true => [(control, "⌃"), (alt, "⌥"), (shift, "⇧"), (platform, "⌘")],
        false => [(control, "Ctrl"), (alt, "Alt"), (shift, "Shift"), (platform, "Super")],
    };
    let key = match key {
        "backspace" if is_mac => "⌫".into(),
        "delete" if is_mac => "⌦".into(),
        "delete" => t!(explorer.delete_key).into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        key => key.to_uppercase(),
    };
    let mut parts: Vec<_> = names.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect();
    parts.push(&key);
    parts.join(if is_mac { "" } else { " " })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui::{Keystroke, OperatingSystem};

    use super::*;

    const SYSTEMS: [OperatingSystem; 3] =
        [OperatingSystem::Mac, OperatingSystem::Linux, OperatingSystem::Windows];

    fn read(os: OperatingSystem) -> Vec<(&'static str, Keystroke, Box<dyn Action>)> {
        all(os == OperatingSystem::Mac)
            .map(|Shortcut { place, keys, action }| {
                KeyBindingContextPredicate::parse(if place.is_empty() { "Root" } else { place })
                    .unwrap();
                (place, Keystroke::parse_with_os(&keys, os).unwrap(), action)
            })
            .collect()
    }

    fn on(os: OperatingSystem, action: &dyn Action) -> String {
        let all = read(os);
        let (_, keys, _) = all.iter().find(|(_, _, own)| own.partial_eq(action)).unwrap();
        label(&keys.modifiers, &keys.key, os == OperatingSystem::Mac)
    }

    #[test]
    fn no_shortcut_hides_another_in_the_same_place() {
        for os in SYSTEMS {
            let mut seen = HashSet::new();
            for (place, keys, _) in read(os) {
                assert!(seen.insert((place, keys.unparse(os))), "{os:?}: {keys:?} en {place}");
            }
        }
    }

    #[test]
    fn each_system_uses_its_own_main_key() {
        for (_, keys, action) in read(OperatingSystem::Mac) {
            let kept = action.partial_eq(&NextFile)
                || action.partial_eq(&PreviousFile)
                || action.partial_eq(&terminals::Next)
                || action.partial_eq(&terminals::Previous)
                || action.partial_eq(&ToggleFullScreen);
            assert!(kept || !keys.modifiers.control, "{keys:?}");
        }
        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            for (_, keys, _) in read(os) {
                assert!(!keys.modifiers.platform, "{keys:?}");
            }
        }
    }

    #[test]
    fn in_a_terminal_control_belongs_to_the_shell() {
        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            let all = read(os);
            for (_, keys, _) in all.iter().filter(|(place, ..)| place.is_empty()) {
                let held = keys.modifiers;
                let typed = !held.shift && held.control && !stays_with_the_app(&keys.key);
                if !typed && !["tab", "escape"].contains(&keys.key.as_str()) {
                    continue;
                }
                let mut here =
                    all.iter().filter(|(place, own, _)| *place == "Terminal" && own == keys);
                let (.., action) = here.next().expect("el intérprete la recibe");
                assert!(action.partial_eq(&NoAction {}), "{keys:?}");
            }
        }
        let mac = read(OperatingSystem::Mac);
        let given = mac
            .iter()
            .filter(|(place, _, action)| *place == "Terminal" && action.partial_eq(&NoAction {}));
        assert_eq!(given.count(), 3, "en macOS solo tab, shift-tab y escape");
    }

    #[test]
    fn the_text_grows_with_plus_or_equals_wherever_the_keyboard_has_them() {
        for os in SYSTEMS {
            let all = read(os);
            for (keys, action) in [
                ("secondary-+", &LargerText as &dyn Action),
                ("secondary-=", &LargerText),
                ("secondary--", &SmallerText),
                ("secondary-0", &UsualText),
            ] {
                let keys = Keystroke::parse_with_os(keys, os).unwrap();
                let mut own = all.iter().filter(|(_, own, _)| *own == keys);
                let (place, _, does) = own.next().unwrap();
                assert!(place.is_empty() && does.partial_eq(action), "{os:?}: {keys:?}");
                assert!(own.next().is_none(), "{os:?}: {keys:?}");
            }
        }
    }

    #[test]
    fn a_list_open_over_a_field_keeps_its_arrows() {
        for os in SYSTEMS {
            let all = read(os);
            let last = |place: &str, key: &str| {
                let is = |(at, keys, _): &(&str, Keystroke, _)| *at == place && keys.key == key;
                all.iter().rposition(is).unwrap()
            };
            for key in ["up", "down"] {
                assert!(last("Commands > TextArea", key) > last("TextArea", key), "{os:?}: {key}");
            }
        }
    }

    #[test]
    fn fields_and_files_undo_and_move_with_the_same_keys() {
        for os in SYSTEMS {
            let all = read(os);
            let keys = |field: bool, action: &dyn Action| {
                let here = |place: &str| match field {
                    true => ["TextInput", "TextArea"].contains(&place),
                    false => place == "FileText",
                };
                let found =
                    all.iter().filter(|(place, _, own)| here(place) && own.partial_eq(action));
                found.map(|(_, keys, _)| keys.unparse(os)).collect::<HashSet<_>>()
            };
            let same = |action: &dyn Action| {
                assert!(!keys(true, action).is_empty(), "{os:?}: {}", action.name());
                assert_eq!(keys(true, action), keys(false, action), "{os:?}: {}", action.name());
            };
            same(&Undo);
            same(&Redo);
            for motion in [Motion::WordLeft, Motion::WordRight, Motion::Up, Motion::Down] {
                same(&Move(motion, false));
                same(&Move(motion, true));
            }
        }
    }

    #[test]
    fn shortcuts_are_written_the_way_each_system_does() {
        use OperatingSystem::{Linux, Mac, Windows};
        assert_eq!(
            [Mac, Linux, Windows].map(|os| on(os, &OpenPalette)),
            ["⌘K", "Ctrl K", "Ctrl K"]
        );
        assert_eq!([Mac, Linux].map(|os| on(os, &ShowHome)), ["⇧⌘H", "Ctrl H"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &ShowSettings)), ["⌘,", "Ctrl ,"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Discard)), ["⌘⌫", t!(explorer.delete_key)]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Refresh)), ["F5", "F5"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &FindText)), ["⇧⌘F", "Ctrl Shift F"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &FindInTalk)), ["⌘F", "Ctrl F"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &ReplaceText)), ["⇧⌘R", "Ctrl Shift H"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &MatchCase)), ["⌥⌘C", "Alt C"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &ToggleTerminal)), ["⇧⌘J", "Ctrl Shift J"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Redo)), ["⇧⌘Z", "Ctrl Shift Z"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &ReopenFile)), ["⇧⌘T", "Ctrl Shift T"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &OpenInEditor)), ["⇧⌘O", "Ctrl Shift O"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &ToggleComment)), ["⌘/", "Ctrl /"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Up)), ["⌥↑", "Alt ↑"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Duplicate)), ["⌥⇧↓", "Alt Shift ↓"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &LeaveText)), ["F6", "F6"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &LargerText)), ["⌘+", "Ctrl +"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &SmallerText)), ["⌘-", "Ctrl -"]);
    }
}
