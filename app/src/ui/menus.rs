use gpui::{App, Menu, MenuItem, OsAction, SystemMenuType, Window};
use stardust_texts::t;

use super::{
    CloseWindow, FindFile, FindInTalk, FindText, Hide, HideOthers, LargerText, Minimize,
    NewProject, NewSession, OpenInEditor, OpenPalette, OpenWindow, Quit, ReopenFile, ReplaceText,
    ShowAll, ShowFiles, ShowHome, ShowSettings, ShowWork, SmallerText, ToggleChanges, ToggleEvents,
    ToggleFullScreen, ToggleProject, ToggleTerminal, UsualText, Zoom, act, desk,
    file_view::{Down, Duplicate, Save, ToggleComment, Up},
    input::{Copy, Cut, Paste, Redo, SelectAll, Undo},
};
use crate::{
    scale::{self, Part, Step},
    text::live,
};

pub fn init(cx: &mut App) {
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| on_active(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| on_active(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ToggleFullScreen, cx| on_active(cx, |window| window.toggle_fullscreen()));
    cx.on_action(|_: &LargerText, cx| resize_text(Step::Larger, cx));
    cx.on_action(|_: &SmallerText, cx| resize_text(Step::Smaller, cx));
    cx.on_action(|_: &UsualText, cx| resize_text(Step::Usual, cx));
    cx.on_action(|_: &Quit, cx| {
        cx.defer(|cx| match desk::main(cx) {
            Some(main) => drop(main.update(cx, |main, window, cx| main.close(window, cx))),
            None => cx.quit(),
        });
    });
    set(cx);
}

fn resize_text(step: Step, cx: &mut App) {
    let Err(error) = scale::change(&Part::ALL, step, cx) else { return };
    if let Some(post) = desk::all(cx).first() {
        act(&post.desk.model, cx, |m| m.fail(live!(settings.not_saved, error = error)));
    }
}

fn on_active(cx: &mut App, run: impl FnOnce(&mut Window) + 'static) {
    cx.defer(|cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| run(window));
        }
    });
}

pub fn set(cx: &App) {
    if cx.platform_info().is_mac() {
        cx.set_menus(menus());
    }
}

fn menus() -> [Menu; 5] {
    let line = MenuItem::separator;
    [
        Menu::new("Stardust").items([
            MenuItem::action(t!(menu.settings), ShowSettings),
            line(),
            MenuItem::os_submenu(t!(menu.services), SystemMenuType::Services),
            line(),
            MenuItem::action(t!(menu.hide), Hide),
            MenuItem::action(t!(menu.hide_others), HideOthers),
            MenuItem::action(t!(menu.show_all), ShowAll),
            line(),
            MenuItem::action(t!(menu.quit), Quit),
        ]),
        Menu::new(t!(menu.file)).items([
            MenuItem::action(t!(nav.new_session), NewSession),
            MenuItem::action(t!(nav.new_project), NewProject),
            line(),
            MenuItem::action(t!(palette.find_file), FindFile),
            MenuItem::action(t!(palette.find_text), FindText),
            MenuItem::action(t!(palette.replace_text), ReplaceText),
            MenuItem::action(t!(palette.window), OpenWindow),
            MenuItem::action(t!(viewer.reopen), ReopenFile),
            MenuItem::action(t!(viewer.save), Save),
            MenuItem::action(t!(editor.open), OpenInEditor),
            line(),
            MenuItem::action(t!(menu.close_window), CloseWindow),
        ]),
        Menu::new(t!(menu.edit)).items([
            MenuItem::os_action(t!(menu.undo), Undo, OsAction::Undo),
            MenuItem::os_action(t!(menu.redo), Redo, OsAction::Redo),
            line(),
            MenuItem::os_action(t!(explorer.cut_it), Cut, OsAction::Cut),
            MenuItem::os_action(t!(explorer.copy), Copy, OsAction::Copy),
            MenuItem::os_action(t!(explorer.paste), Paste, OsAction::Paste),
            MenuItem::os_action(t!(menu.select_all), SelectAll, OsAction::SelectAll),
            line(),
            MenuItem::action(t!(finding.open), FindInTalk),
            line(),
            MenuItem::action(t!(palette.comment), ToggleComment),
            MenuItem::action(t!(palette.move_up), Up),
            MenuItem::action(t!(palette.move_down), Down),
            MenuItem::action(t!(palette.duplicate), Duplicate),
        ]),
        Menu::new(t!(menu.view)).items([
            MenuItem::action(t!(nav.search), OpenPalette),
            line(),
            MenuItem::action(t!(nav.home), ShowHome),
            MenuItem::action(t!(nav.work), ShowWork),
            MenuItem::action(t!(nav.files), ShowFiles),
            line(),
            MenuItem::action(t!(palette.changes), ToggleChanges),
            MenuItem::action(t!(palette.project_output), ToggleProject),
            MenuItem::action(t!(palette.terminal), ToggleTerminal),
            MenuItem::action(t!(palette.events), ToggleEvents),
            line(),
            MenuItem::action(t!(palette.larger_text), LargerText),
            MenuItem::action(t!(palette.smaller_text), SmallerText),
            MenuItem::action(t!(palette.usual_text), UsualText),
            line(),
            MenuItem::action(t!(menu.full_screen), ToggleFullScreen),
        ]),
        Menu::new(t!(menu.window)).items([
            MenuItem::action(t!(window.minimize), Minimize),
            MenuItem::action(t!(menu.zoom), Zoom),
        ]),
    ]
}
