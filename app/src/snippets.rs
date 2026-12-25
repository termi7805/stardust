use std::{collections::HashMap, ops::Range, sync::Arc};

use gpui::{App, EntityId, HighlightStyle};

use crate::{
    ink::{Code, Ink, style},
    page::Page,
    syntax::Lang,
};

#[derive(Default)]
pub struct Snippets(HashMap<(u64, usize), (Ink<Code>, bool)>);

impl Snippets {
    pub fn sweep(&mut self) {
        self.0.retain(|_, (_, used)| std::mem::take(used));
    }

    pub fn styles(
        &mut self,
        place: (u64, usize),
        text: &str,
        label: &str,
        view: EntityId,
        cx: &mut App,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let first = text.lines().next().unwrap_or_default();
        let Some(lang) = Lang::labelled(label, first) else { return vec![] };
        let page = || Page::new(text.into());
        let fresh = || (Ink::new(Code::new(Arc::new(page()), lang)), true);
        let (ink, used) = self.0.entry(place).or_insert_with(fresh);
        *used = true;
        if !ink.shows(text, lang) {
            ink.update(page(), lang);
        }
        let page = ink.source().page.clone();
        ink.look(0..page.len(), view, cx);
        let line = |line: usize| {
            let (start, spans) = (page.start_of(line), ink.line(line));
            spans.into_iter().map(move |(range, tint)| {
                (start + range.start as usize..start + range.end as usize, style(tint))
            })
        };
        (0..page.len()).flat_map(line).collect()
    }
}
