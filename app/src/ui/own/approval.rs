use std::{cell::Cell, ops::Range, path::PathBuf, rc::Rc, time::Instant};

use gpui::{
    ClickEvent, Context, Div, EventEmitter, FontWeight, Pixels, SharedString, Task, TextRun,
    Window, canvas, div, font, prelude::*, uniform_list,
};
use stardust_texts::t;

use super::reach;
use crate::{
    own::{Answer, Offer, PAUSE, Part, Piece, Review, Row, joined, size},
    review::MAX_TEXT,
    rules::Snag,
    text::{clean, reveal},
    theme::*,
    ui::widgets::*,
};

const SHOWN: f32 = 300.;
const FILES: f32 = 320.;
const NUMBER: f32 = 48.;
const USUAL: usize = 64;

pub enum Ended {
    Closed,
    Approved,
    Failed,
}

struct Shown {
    at: usize,
    piece: Piece,
    rows: Rc<Vec<Row>>,
    columns: usize,
}

pub struct Approval {
    folder: PathBuf,
    project: String,
    base: Option<String>,
    review: Review,
    shown: Option<Shown>,
    failed: Option<Snag>,
    doing: Option<Task<()>>,
    waking: Option<Task<()>>,
    width: Rc<Cell<Pixels>>,
}

impl EventEmitter<Ended> for Approval {}

fn part_label(part: &Part) -> &'static str {
    match part {
        Part::Source => t!(own.part_source),
        Part::Command => t!(own.part_command),
        Part::Program => t!(own.part_program),
        Part::Network => t!(own.part_network),
        Part::In => t!(own.part_in),
        Part::Files => t!(own.part_files),
        Part::Other => t!(own.part_other),
    }
}

fn block(icon: &'static str, title: &'static str) -> (Div, Div) {
    let icon = div().flex_none().pt(px(2.)).child(glyph(icon, 16., COLOR_TEXT_MUTED));
    let body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().font_weight(FontWeight::MEDIUM).child(title));
    (div().flex().gap_3().child(icon), body)
}

fn columns(width: Pixels, window: &Window) -> usize {
    let run = TextRun {
        len: 10,
        font: font(mono()),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let ten = window.text_system().shape_line("0000000000".into(), code_small(), &[run], None);
    let room = width - px(NUMBER) - px(24.);
    match f32::from(ten.width) {
        ten if ten > 0. && room > px(0.) => (f32::from(room) * 10. / ten) as usize,
        _ => USUAL,
    }
}

impl Approval {
    pub fn new((folder, project): (PathBuf, String), base: Option<String>, offer: Offer) -> Self {
        Self {
            folder,
            project,
            base,
            review: Review::new(offer),
            shown: None,
            failed: None,
            doing: None,
            waking: None,
            width: Rc::default(),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.doing.is_some()
    }

    fn act<T: Send + 'static>(
        &mut self,
        what: impl FnOnce(&Offer, &PathBuf) -> Result<Answer<T>, Snag> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.failed = None;
        let (offer, folder) = (self.review.offer.clone(), self.folder.clone());
        let done = cx.background_spawn(async move { what(&offer, &folder) });
        self.doing = Some(cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                this.doing = None;
                match done {
                    Ok(Answer::Good(done)) => then(this, done, cx),
                    Ok(Answer::Renewed(offer)) => {
                        this.review.renew(*offer);
                        this.shown = None;
                    }
                    Err(snag) => {
                        this.review.unask();
                        this.failed = Some(snag);
                        cx.emit(Ended::Failed);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.shown.as_ref().is_some_and(|shown| shown.at == at) {
            self.shown = None;
            cx.notify();
            return;
        }
        let read = move |offer: &Offer, folder: &PathBuf| {
            Ok(match offer.piece(folder, at)? {
                Answer::Good(piece) => {
                    let rows = piece.rows(USUAL);
                    Answer::Good((piece, rows))
                }
                Answer::Renewed(offer) => Answer::Renewed(offer),
            })
        };
        let open =
            move |this: &mut Self, (piece, rows): (Piece, Vec<Row>), _: &mut Context<Self>| {
                this.review.saw(at, &piece);
                this.shown = Some(Shown { at, piece, rows: Rc::new(rows), columns: USUAL });
            };
        self.act(read, open, cx);
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.review.left() > 0 {
            return;
        }
        let ask = |this: &mut Self, (), cx: &mut Context<Self>| {
            this.shown = None;
            this.review.ask(Instant::now());
            this.waking = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PAUSE + PAUSE / 10).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        };
        self.act(|offer, folder| offer.again(folder), ask, cx);
    }

    fn approve(&mut self, ev: &ClickEvent, cx: &mut Context<Self>) {
        if ev.click_count() > 1 || !self.review.can_approve(Instant::now()) {
            return;
        }
        let ended = |_: &mut Self, (), cx: &mut Context<Self>| cx.emit(Ended::Approved);
        self.act(|offer, folder| offer.approve(folder), ended, cx);
    }

    fn code(&self) -> Option<Div> {
        let shown = self.shown.as_ref().filter(|shown| !shown.piece.binary)?;
        let rows = shown.rows.clone();
        let width = self.width.clone();
        let list = uniform_list(
            ("piece", shown.at),
            rows.len(),
            move |range: Range<usize>, _: &mut Window, _: &mut gpui::App| {
                let row = |ix: usize| {
                    let Row { number, text } = &rows[ix];
                    let number = number.map(|n| n.to_string()).unwrap_or_default();
                    let side = div().flex_none().w(px(NUMBER)).pr_3().text_right();
                    div()
                        .h(code_row())
                        .flex()
                        .whitespace_nowrap()
                        .child(side.text_color(COLOR_SYNTAX_COMMENT).child(number))
                        .child(div().child(text.clone()))
                };
                range.map(row).collect()
            },
        );
        let measure = canvas(
            move |bounds, window: &mut Window, _| {
                if width.replace(bounds.size.width) != bounds.size.width {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        );
        let empty = shown.piece.is_whole() && shown.rows.is_empty();
        Some(
            div()
                .relative()
                .py_2()
                .rounded(px(RADIUS_PANEL_CONTROL))
                .border_1()
                .border_color(COLOR_BORDER_SUBTLE)
                .bg(COLOR_SURFACE_VOID)
                .child(measure.absolute().inset_0())
                .when(empty, |d| d.px_3().child(muted().text_size(SMALL).child(t!(own.empty_file))))
                .when(!shown.rows.is_empty(), |d| {
                    let tall = code_row() * shown.rows.len() as f32;
                    d.child(
                        div()
                            .h(tall.min(px(SHOWN)))
                            .overflow_hidden()
                            .font_family(mono())
                            .text_size(code_small())
                            .child(list.size_full()),
                    )
                }),
        )
    }

    fn fit(&mut self, window: &Window) {
        let width = self.width.get();
        if let Some(shown) = self.shown.as_mut().filter(|_| width > px(0.)) {
            let columns = columns(width, window);
            if shown.columns != columns {
                (shown.columns, shown.rows) = (columns, Rc::new(shown.piece.rows(columns)));
            }
        }
    }

    fn unreadable(&self, cx: &mut Context<Self>) -> Option<Div> {
        let shown = self.shown.as_ref().filter(|shown| !shown.piece.is_whole())?;
        let at = shown.at;
        let text = if shown.piece.cut { t!(own.cut) } else { t!(own.binary) };
        let accept = button("go-blind", t!(own.go_blind), Look::Soft, true).on_click(cx.listener(
            move |this, _, _, cx| {
                this.review.go_blind(at);
                this.shown = None;
                cx.notify();
            },
        ));
        let accept = (!self.review.is_blind(at)).then_some(accept);
        Some(
            waiting_card()
                .p_3()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w(px(200.)).text_size(SMALL).child(text))
                .children(accept),
        )
    }

    fn file(&self, at: usize, cx: &mut Context<Self>) -> Div {
        let file = &self.review.offer.files[at];
        let is_open = self.shown.as_ref().is_some_and(|shown| shown.at == at);
        let (icon, color, told) = match (self.review.has_seen(at), self.review.is_blind(at)) {
            (true, _) => ("check", COLOR_SEMANTIC_VERIFIED, None),
            (_, true) => ("alert", COLOR_SEMANTIC_CHECKPOINT, Some(t!(own.not_read))),
            _ => ("file", COLOR_TEXT_MUTED, None),
        };
        let changed = self.review.has_changed(&file.path);
        let can = !self.is_busy();
        let label = if is_open { t!(own.hide_code) } else { t!(own.see_code) };
        let path = SharedString::from(clean(&reveal(&file.path), MAX_TEXT));
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(SMALL)
            .child(glyph(icon, 14., color))
            .child(div().flex_1().min_w_0().font_family(mono()).child(path.clone()))
            .children(changed.then(|| badge(t!(own.file_changed), COLOR_SEMANTIC_CHECKPOINT)))
            .children(told.map(|told| badge(told, COLOR_SEMANTIC_CHECKPOINT)))
            .child(muted().flex_none().child(size(file.size)))
            .child(
                button(("see", at), label, Look::Ghost, can)
                    .aria_label(format!("{label}: {path}"))
                    .h(px(24.))
                    .px_1p5()
                    .text_size(SMALL)
                    .text_color(COLOR_ACCENT_CERENKOV)
                    .on_click(cx.listener(move |this, _, _, cx| this.show(at, cx))),
            )
    }

    fn runs(&self, cx: &mut Context<Self>) -> Div {
        let offer = &self.review.offer;
        let (row, body) = block("terminal", t!(own.runs));
        let command = reveal(&joined(&offer.command));
        let base = self.base.clone().unwrap_or_default();
        let place = match (&offer.from, offer.in_base) {
            (Some(from), _) => {
                let commit = offer.commit.clone().unwrap_or_default();
                t!(own.from_git, from = from, commit = commit)
            }
            (None, true) if self.base.is_some() => t!(own.from_base, base = base),
            (None, _) => t!(own.from_folder).to_owned(),
        };
        let program = offer.program.as_ref().map(|one| t!(own.with_program, program = one));
        let shown = self.shown.as_ref().map(|shown| shown.at);
        let files = (0..offer.files.len()).flat_map(|at| {
            let here = shown == Some(at);
            let code = here.then(|| self.code()).flatten();
            let unreadable = here.then(|| self.unreadable(cx)).flatten();
            [Some(self.file(at, cx)), unreadable, code]
        });
        let files: Vec<_> = files.flatten().collect();
        let tall = offer.files.len() > 10;
        row.child(
            body.child(div().font_family(mono()).text_size(SMALL).child(command))
                .children(program.map(|text| muted().text_size(SMALL).child(text)))
                .child(muted().text_size(SMALL).child(place))
                .child(
                    div()
                        .id("files")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(tall, |d| d.max_h(px(FILES + SHOWN)).overflow_y_scroll())
                        .children(files),
                ),
        )
    }

    fn changes(&self) -> Option<Div> {
        let offer = &self.review.offer;
        let date = offer.last_approval.as_ref()?;
        let parts = offer.changed_parts.as_ref().map(|parts| {
            let labels: Vec<_> = parts.iter().map(part_label).collect();
            labels.join(", ")
        });
        let text = match parts.filter(|parts| !parts.is_empty()) {
            Some(parts) => t!(own.changed_since, date = date, parts = parts),
            None => t!(own.changed_unknown, date = date),
        };
        Some(waiting_card().p_3().text_size(SMALL).child(text))
    }

    fn close(&self, id: &'static str, look: Look, cx: &mut Context<Self>) -> impl IntoElement {
        button(id, t!(common.cancel), look, true).on_click(cx.listener(|this, _, _, cx| {
            if this.review.is_asking() {
                this.review.unask();
                cx.notify();
            } else {
                cx.emit(Ended::Closed);
            }
        }))
    }

    fn question(&self, cx: &mut Context<Self>) -> Div {
        let can = !self.is_busy() && self.review.can_approve(Instant::now());
        let unread = self.review.unread();
        let unread = (!unread.is_empty()).then(|| {
            let files = unread.iter().map(|path| reveal(path)).collect::<Vec<_>>().join(", ");
            div()
                .text_size(SMALL)
                .text_color(COLOR_SEMANTIC_CHECKPOINT)
                .child(t!(own.unread, files = clean(&files, MAX_TEXT)))
        });
        let sure = button(
            "approve-this",
            t!(own.approve_this),
            Look::Solid(COLOR_SEMANTIC_CHECKPOINT),
            can,
        );
        let sure = sure.on_click(cx.listener(|this, ev, _, cx| this.approve(ev, cx)));
        let note = t!(own.sure_note, project = self.project);
        waiting_card()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .child(div().font_weight(FontWeight::MEDIUM).child(t!(own.sure)))
                    .child(muted().text_size(SMALL).child(note)),
            )
            .children(unread)
            .child(div().flex().justify_between().gap_3().child(sure).child(self.close(
                "not-this",
                Look::Soft,
                cx,
            )))
    }

    fn foot(&self, cx: &mut Context<Self>) -> Div {
        let left = self.review.left();
        let can = left == 0 && !self.is_busy();
        let told = match left {
            0 => t!(own.all_seen).to_owned(),
            1 => t!(own.one_left).to_owned(),
            n => t!(own.some_left, n = n),
        };
        let look = Look::Solid(COLOR_ACCENT_CERENKOV);
        let approve = button("approve", t!(own.approve), look, can).on_click(cx.listener(
            |this, ev: &ClickEvent, _, cx| {
                if ev.click_count() == 1 {
                    this.ask(cx);
                }
            },
        ));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(muted().flex_1().min_w(px(180.)).text_size(SMALL).child(told))
            .child(self.close("leave", Look::Ghost, cx))
            .child(approve)
    }
}

impl Render for Approval {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit(window);
        let offer = &self.review.offer;
        let first = match offer.last_approval {
            None => Some(muted().text_size(SMALL).child(t!(own.never_run))),
            Some(_) => None,
        };
        let renewed = self.review.renewed.then(|| warning(t!(own.renewed)));
        let warnings = offer.warnings.iter().map(|one| muted().text_size(SMALL).child(one.clone()));
        let warnings: Vec<_> = warnings.collect();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(renewed)
            .children(self.failed.as_ref().map(|snag| fault(&snag.to_string())))
            .children(first)
            .children(self.changes())
            .child(self.runs(cx))
            .children(reach(&offer.places, offer.network, offer.sites.as_deref()))
            .child(div().flex().flex_col().gap_1().children(warnings))
            .child(if self.review.is_asking() { self.question(cx) } else { self.foot(cx) })
    }
}
