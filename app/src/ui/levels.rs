use gpui::{
    Context, Div, FocusHandle, FontWeight, KeyDownEvent, Rgba, Role, SharedString, Stateful,
    Window, div, prelude::*,
};
use stardust_texts::t;

use super::{file_view::findings::color_of, stardome::StardomeView, widgets::*};
use crate::{
    review::Level,
    rules::{Change, From, Profile, Rules},
    theme::*,
};

const CHOSEN: Rgba = COLOR_ACCENT_CERENKOV;
const ICON: f32 = 34.;
const FADED: f32 = 0.55;

pub struct Levels {
    focus: [FocusHandle; 3],
    aimed: Option<Profile>,
}

pub fn title_of(profile: Profile) -> &'static str {
    match profile {
        Profile::Basic => t!(stardome.basic),
        Profile::Recommended => t!(stardome.recommended),
        Profile::Strict => t!(stardome.strict),
    }
}

fn note_of(profile: Profile) -> &'static str {
    match profile {
        Profile::Basic => t!(stardome.basic_note),
        Profile::Recommended => t!(stardome.recommended_note),
        Profile::Strict => t!(stardome.strict_note),
    }
}

fn icon_of(profile: Profile) -> &'static str {
    match profile {
        Profile::Basic => "finding-low-large",
        Profile::Recommended => "finding-medium",
        Profile::Strict => "finding-high",
    }
}

fn tint_of(profile: Profile, on: bool) -> Rgba {
    let color = color_of(match profile {
        Profile::Basic => Level::Low,
        Profile::Recommended => Level::Medium,
        Profile::Strict => Level::High,
    });
    if on { color } else { Rgba { a: FADED, ..color } }
}

pub fn blocks_of(profile: Profile) -> &'static str {
    match profile {
        Profile::Basic | Profile::Recommended => t!(stardome.block_high),
        Profile::Strict => t!(stardome.block_medium),
    }
}

fn beside(at: usize, key: &str) -> Option<usize> {
    match key {
        "left" | "up" => at.checked_sub(1),
        "right" | "down" => Some(at + 1).filter(|to| *to < Profile::ALL.len()),
        "home" => Some(0),
        "end" => Some(Profile::ALL.len() - 1),
        _ => None,
    }
}

fn told(rules: &Rules) -> String {
    let note = note_of(rules.profile);
    let note = match rules.apart() {
        0 => note.to_owned(),
        1 => t!(stardome.one_apart, note = note),
        n => t!(stardome.apart, note = note, n = n),
    };
    match rules.follows(rules.profile_from) {
        true => t!(stardome.by_default, what = note),
        false => note,
    }
}

impl Levels {
    pub fn new(cx: &mut Context<StardomeView>) -> Self {
        Self { focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)), aimed: None }
    }

    fn looked_at(&self, window: &Window) -> Option<Profile> {
        let by_keys = window.last_input_was_keyboard();
        let focused = || self.focus.iter().position(|one| by_keys && one.is_focused(window));
        self.aimed.or_else(|| focused().map(|at| Profile::ALL[at]))
    }
}

impl StardomeView {
    fn level(&self, at: usize, rules: &Rules, can: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let profile = Profile::ALL[at];
        let on = rules.profile == profile;
        let is_own = on && !rules.is_inherited(rules.profile_from);
        let text = if on { COLOR_TEXT_PRIMARY } else { COLOR_TEXT_MUTED };
        div()
            .id(("level-choice", at))
            .role(Role::RadioButton)
            .aria_label(SharedString::from(format!("{}. {}", title_of(profile), note_of(profile))))
            .aria_selected(on)
            .aria_position_in_set(at + 1)
            .aria_size_of_set(Profile::ALL.len())
            .track_focus(&self.levels.focus[at])
            .flex_1()
            .min_w_0()
            .pt_3()
            .pb_2()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(CHOSEN))
            .when(on, |tile| tile.bg(veil(0.11)))
            .when(!can, |tile| tile.opacity(0.45))
            .when(can && !is_own, |tile| tile.cursor_pointer())
            .when(can && !on, |tile| tile.hover(|s| s.bg(veil(0.06))))
            .child(glyph(icon_of(profile), ICON, tint_of(profile, on)))
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_color(text)
                    .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                    .child(title_of(profile)),
            )
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over || this.levels.aimed == Some(profile) {
                    this.levels.aimed = over.then_some(profile);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if let Some(to) = beside(at, &event.keystroke.key) {
                    this.levels.aimed = None;
                    window.focus(&this.levels.focus[to], cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if can && !is_own {
                    this.change(Change::Profile(Some(profile)), cx);
                }
            }))
    }

    pub fn levels(&self, rules: &Rules, can: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let looked_at = self.levels.looked_at(window).filter(|one| *one != rules.profile);
        let note = looked_at.map_or_else(|| told(rules), |one| note_of(one).to_owned());
        let back = rules.followed.as_ref().filter(|_| rules.profile_from == Some(From::Project));
        let back = back.map(|followed| {
            let label = t!(stardome.back_to_default, value = title_of(followed.profile));
            button("level-default", label, Look::Ghost, can).text_size(SMALL).on_click(cx.listener(
                move |this, _, _, cx| {
                    if can {
                        this.change(Change::Profile(None), cx);
                    }
                },
            ))
        });
        let tiles = [0, 1, 2].map(|at| self.level(at, rules, can, cx));
        div()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .id("levels")
                    .role(Role::RadioGroup)
                    .aria_label(t!(stardome.level))
                    .flex()
                    .gap_1()
                    .children(tiles),
            )
            .child(muted().px_2().pb_1().text_size(SMALL).text_center().child(note))
            .children(back.map(|back| div().pb_1().flex().justify_center().child(back)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrows_go_from_one_level_to_the_next_and_stop_at_the_ends() {
        for (at, key, to) in [
            (0, "right", Some(1)),
            (1, "down", Some(2)),
            (2, "right", None),
            (2, "left", Some(1)),
            (0, "up", None),
            (2, "home", Some(0)),
            (0, "end", Some(2)),
            (1, "enter", None),
        ] {
            assert_eq!(beside(at, key), to, "{at} {key}");
        }
    }
}
