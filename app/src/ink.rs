use std::{
    cell::RefCell,
    ops::Range,
    path::Path,
    rc::{Rc, Weak},
    sync::Arc,
};

use gpui::{App, EntityId, HighlightStyle, Rgba, Task, prelude::*};

use crate::{
    page::Page,
    syntax::{Here, Lang, Remark, Spans, State, Tint},
    theme::*,
};

const EVERY: usize = 500;
const LEAP: usize = 16 * EVERY;
const MARGIN: usize = 200;
const NEAR: usize = 40;

pub trait Source: Send + Sync + 'static {
    type State: Clone + Send + 'static;

    fn len(&self) -> usize;
    fn begin(&self, line: usize) -> Self::State;
    fn paint(&self, line: usize, state: &mut Self::State, out: &mut Spans);
}

pub struct Code {
    pub page: Arc<Page>,
    lang: Lang,
}

impl Code {
    pub fn new(page: Arc<Page>, lang: Lang) -> Arc<Self> {
        Arc::new(Self { page, lang })
    }

    pub fn of(page: &Arc<Page>, path: &Path) -> Option<Arc<Self>> {
        let lang = Lang::of(path, &page.text[page.line(0)])?;
        Some(Self::new(page.clone(), lang))
    }
}

impl Source for Code {
    type State = State;

    fn len(&self) -> usize {
        self.page.len()
    }

    fn begin(&self, _: usize) -> State {
        State::new(self.lang)
    }

    fn paint(&self, line: usize, state: &mut State, out: &mut Spans) {
        state.paint(&self.page.text[self.page.line(line)], out);
    }
}

struct Job<S: Source> {
    source: Arc<S>,
    at: usize,
    state: Option<S::State>,
    goal: Range<usize>,
}

struct Done<T> {
    marks: Vec<T>,
    lines: Vec<Spans>,
}

impl<S: Source> Job<S> {
    fn run(self) -> Done<S::State> {
        let Self { source, at, state, goal } = self;
        let mut state = state.unwrap_or_else(|| source.begin(at));
        let (mut marks, mut lines) = (vec![], Vec::with_capacity(goal.len()));
        for line in at..goal.end {
            let mut spans = vec![];
            source.paint(line, &mut state, &mut spans);
            if line >= goal.start {
                lines.push(spans);
            }
            if (line + 1).is_multiple_of(EVERY) {
                marks.push(state.clone());
            }
        }
        Done { marks, lines }
    }
}

pub struct Splice {
    line: usize,
    from: usize,
    to: usize,
    end: usize,
    removed: usize,
    added: usize,
}

impl Splice {
    pub fn new(old: &Page, new: &Page, range: &Range<usize>, added: usize) -> Self {
        let (line, last) = (old.line_of(range.start), old.line_of(range.end));
        let end = range.start + added;
        let start = old.start_of(line);
        Self {
            line,
            from: range.start - start,
            to: range.end - start,
            end: end - start,
            removed: last - line,
            added: new.line_of(end) - line,
        }
    }
}

#[derive(Clone)]
pub struct Colors<T> {
    marks: Vec<T>,
    first: usize,
    lines: Vec<Spans>,
    sure: bool,
}

impl<T: Clone + Send + 'static> Colors<T> {
    fn new(source: &impl Source<State = T>) -> Self {
        Self { marks: vec![source.begin(0)], first: 0, lines: vec![], sure: false }
    }

    fn range(&self) -> Range<usize> {
        self.first..self.first + self.lines.len()
    }

    fn mark(&self, line: usize) -> (usize, T) {
        let ix = (line / EVERY).min(self.marks.len() - 1);
        (ix * EVERY, self.marks[ix].clone())
    }

    fn learn(&mut self, at: usize, marks: Vec<T>) {
        let known = self.marks.len() - 1 - at / EVERY;
        self.marks.extend(marks.into_iter().skip(known));
    }

    fn show(&mut self, first: usize, lines: Vec<Spans>, sure: bool) {
        (self.first, self.lines, self.sure) = (first, lines, sure);
    }

    fn keep(&mut self, line: usize, column: usize) {
        self.marks.truncate(line / EVERY + 1);
        self.lines.truncate((line + 1).saturating_sub(self.first));
        if self.range().contains(&line)
            && let Some(last) = self.lines.last_mut()
        {
            last.retain(|(range, _)| range.end as usize <= column);
        }
        self.sure = false;
    }

    fn splice(&mut self, at: &Splice) {
        self.marks.truncate(at.line / EVERY + 1);
        self.sure = false;
        let last = at.line + at.removed;
        if last < self.first {
            self.first = self.first + at.added - at.removed;
            return;
        }
        let Some(ix) = at.line.checked_sub(self.first) else {
            self.lines.clear();
            return;
        };
        let Some(line) = self.lines.get_mut(ix) else { return };
        let (from, to, end) = (at.from as u32, at.to as u32, at.end as u32);
        let joined = at.removed == 0 && at.added == 0;
        let place = |(range, tint): (Range<u32>, Tint)| {
            let starts = match range.start {
                start if start < from => start,
                start => end + start.saturating_sub(to),
            };
            let ends = match range.end {
                last if joined && last >= to => end + last - to,
                last => last.min(from),
            };
            (starts < ends).then_some((starts..ends, tint))
        };
        *line = std::mem::take(line).into_iter().filter_map(place).collect();
        let gone = ix + 1..(ix + 1 + at.removed).min(self.lines.len());
        self.lines.splice(gone, std::iter::repeat_n(vec![], at.added));
    }

    fn fill<S: Source<State = T>>(&mut self, source: &Arc<S>, seen: Range<usize>) {
        let goal = around(&seen, MARGIN, source.len());
        let (at, state) = self.mark(goal.start);
        let sure = goal.start - at <= LEAP;
        let (at, state) = match sure {
            true => (at, Some(state)),
            false => (goal.start.saturating_sub(MARGIN), None),
        };
        let done = Job { source: source.clone(), at, state, goal: goal.clone() }.run();
        if sure {
            self.learn(at, done.marks);
        }
        self.show(goal.start, done.lines, sure);
    }
}

impl Colors<State> {
    pub fn first(code: &Arc<Code>, line: usize) -> Self {
        let mut colors = Self::new(&**code);
        colors.fill(code, line..line + 1);
        colors
    }

    pub fn follow(mut self, old: &Code, new: &Arc<Code>, line: usize) -> Self {
        if old.lang != new.lang {
            return Self::first(new, line);
        }
        let (changed, column) = change(&old.page, &new.page);
        self.keep(changed, column);
        self.fill(new, line..line + 1);
        self
    }
}

fn change(old: &Page, new: &Page) -> (usize, usize) {
    let same = old.text.bytes().zip(new.text.bytes()).take_while(|(a, b)| a == b).count();
    let line = old.line_of(same);
    (line, same - old.start_of(line))
}

fn around(seen: &Range<usize>, more: usize, len: usize) -> Range<usize> {
    seen.start.min(len).saturating_sub(more)..(seen.end + more).min(len)
}

struct Inner<S: Source> {
    source: Arc<S>,
    colors: Colors<S::State>,
    goal: Range<usize>,
    task: Option<Task<()>>,
}

pub struct Ink<S: Source>(Rc<RefCell<Inner<S>>>);

impl<S: Source> Clone for Ink<S> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<S: Source> Ink<S> {
    pub fn new(source: Arc<S>) -> Self {
        let colors = Colors::new(&*source);
        Self::with(source, colors)
    }

    pub fn with(source: Arc<S>, colors: Colors<S::State>) -> Self {
        Self(Rc::new(RefCell::new(Inner { source, colors, goal: 0..0, task: None })))
    }

    pub fn source(&self) -> Arc<S> {
        self.0.borrow().source.clone()
    }

    pub fn colors(&self) -> Colors<S::State> {
        self.0.borrow().colors.clone()
    }

    pub fn line(&self, line: usize) -> Spans {
        let colors = &self.0.borrow().colors;
        let ix = line.checked_sub(colors.first);
        ix.and_then(|ix| colors.lines.get(ix)).cloned().unwrap_or_default()
    }

    pub fn stop(&self) {
        let mut ink = self.0.borrow_mut();
        (ink.goal, ink.task) = (0..0, None);
    }

    pub fn look(&self, seen: Range<usize>, view: EntityId, cx: &mut App) {
        let Some(goal) = self.wants(seen) else { return };
        let weak = Rc::downgrade(&self.0);
        let task = cx.spawn(async move |cx| {
            let (work, shown) = (cx.clone(), cx.clone());
            let run = async |job: Job<S>| work.background_spawn(async move { job.run() }).await;
            walk(weak, goal, run, || shown.update(|cx| cx.notify(view))).await;
        });
        self.0.borrow_mut().task = Some(task);
    }

    fn wants(&self, seen: Range<usize>) -> Option<Range<usize>> {
        let mut ink = self.0.borrow_mut();
        let len = ink.source.len();
        let near = around(&seen, NEAR, len);
        let shown = ink.colors.range();
        let covered = |by: &Range<usize>| by.start <= near.start && near.end <= by.end;
        if covered(&ink.goal) || (ink.goal.is_empty() && ink.colors.sure && covered(&shown)) {
            return None;
        }
        ink.goal = around(&seen, MARGIN, len);
        Some(ink.goal.clone())
    }
}

impl Ink<Code> {
    pub fn paint(&self, lines: Range<usize>) -> Vec<Spans> {
        let ink = self.0.borrow();
        let (at, state) = ink.colors.mark(lines.start);
        let (at, state) = match lines.start - at <= EVERY {
            true => (at, Some(state)),
            false => (lines.start.saturating_sub(MARGIN), None),
        };
        Job { source: ink.source.clone(), at, state, goal: lines }.run().lines
    }

    fn before(&self, line: usize) -> State {
        let ink = self.0.borrow();
        let (at, state) = ink.colors.mark(line);
        let (at, mut state) = match line - at <= EVERY {
            true => (at, state),
            false => (line.saturating_sub(MARGIN), ink.source.begin(line)),
        };
        let mut spans = vec![];
        for line in at..line {
            ink.source.paint(line, &mut state, &mut spans);
            spans.clear();
        }
        state
    }

    pub fn here(&self, at: usize) -> Here {
        let page = self.source().page.clone();
        let line = page.line_of(at);
        self.before(line).here(&page.text[page.start_of(line)..at])
    }

    pub fn remark(&self, line: usize) -> Option<Remark> {
        self.before(line).remark()
    }

    pub fn shows(&self, text: &str, lang: Lang) -> bool {
        let source = &self.0.borrow().source;
        source.lang == lang && source.page.text == text
    }

    pub fn edit(&self, page: Arc<Page>, splice: &Splice) {
        let mut ink = self.0.borrow_mut();
        ink.colors.splice(splice);
        let lang = ink.source.lang;
        (ink.source, ink.goal, ink.task) = (Code::new(page, lang), 0..0, None);
    }

    pub fn update(&self, page: Page, lang: Lang) {
        let mut ink = self.0.borrow_mut();
        let code = Code::new(Arc::new(page), lang);
        match ink.source.lang == lang {
            true => {
                let (line, column) = change(&ink.source.page, &code.page);
                ink.colors.keep(line, column);
            }
            false => ink.colors = Colors::new(&*code),
        }
        (ink.source, ink.goal, ink.task) = (code, 0..0, None);
    }
}

async fn walk<S: Source>(
    ink: Weak<RefCell<Inner<S>>>,
    goal: Range<usize>,
    run: impl AsyncFn(Job<S>) -> Done<S::State>,
    shown: impl Fn(),
) {
    let put = |change: &mut dyn FnMut(&mut Inner<S>)| {
        let ink = ink.upgrade()?;
        let mut ink = ink.borrow_mut();
        (ink.goal == goal).then(|| change(&mut ink))
    };
    let Some(ink) = ink.upgrade() else { return };
    let (source, (mut at, mut state)) =
        (ink.borrow().source.clone(), ink.borrow().colors.mark(goal.start));
    drop(ink);
    let job = |at, state, goal| run(Job { source: source.clone(), at, state, goal });
    if goal.start - at > LEAP {
        let from = goal.start.saturating_sub(MARGIN);
        let mut lines = job(from, None, goal.clone()).await.lines;
        let guess = &mut |ink: &mut Inner<S>| {
            ink.colors.show(goal.start, std::mem::take(&mut lines), false);
        };
        if put(guess).is_none() {
            return;
        }
        shown();
    }
    while goal.start - at > LEAP {
        let to = at + LEAP;
        let mut marks = job(at, Some(state), to..to).await.marks;
        let Some(last) = marks.last().cloned() else { return };
        if put(&mut |ink| ink.colors.learn(at, std::mem::take(&mut marks))).is_none() {
            return;
        }
        (at, state) = (to, last);
    }
    let mut done = job(at, Some(state), goal.clone()).await;
    let finish = &mut |ink: &mut Inner<S>| {
        ink.colors.learn(at, std::mem::take(&mut done.marks));
        ink.colors.show(goal.start, std::mem::take(&mut done.lines), true);
        (ink.goal, ink.task) = (0..0, None);
    };
    if put(finish).is_some() {
        shown();
    }
}

impl Tint {
    pub fn color(self) -> Rgba {
        match self {
            Self::Keyword => COLOR_SYNTAX_KEYWORD,
            Self::Function => COLOR_SYNTAX_FUNCTION,
            Self::String => COLOR_SYNTAX_STRING,
            Self::Number => COLOR_SYNTAX_NUMBER,
            Self::Comment => COLOR_SYNTAX_COMMENT,
        }
    }
}

pub fn clip(spans: &Spans, part: Range<usize>) -> impl Iterator<Item = (Range<usize>, Tint)> {
    spans.iter().filter_map(move |(range, tint)| {
        let (from, to) = (part.start.max(range.start as usize), part.end.min(range.end as usize));
        (from < to).then(|| (from - part.start..to - part.start, *tint))
    })
}

pub fn style(tint: Tint) -> HighlightStyle {
    HighlightStyle { color: Some(tint.color().into()), ..Default::default() }
}

#[cfg(test)]
impl<T: Clone + Send + 'static> Colors<T> {
    pub fn whole(source: &Arc<impl Source<State = T>>) -> Self {
        let mut colors = Self::new(&**source);
        colors.fill(source, 0..source.len());
        colors
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        future::{Future, poll_fn},
        pin::{Pin, pin},
        task::{Context, Poll, Waker},
    };

    use super::*;

    fn code(text: String) -> Arc<Code> {
        Code::of(&Arc::new(Page::new(text)), Path::new("a.rs")).unwrap()
    }

    fn lines(n: usize) -> String {
        format!("/*\n{}*/\nlet x = 1;", "let y = 2;\n".repeat(n - 3))
    }

    async fn later(job: Job<Code>, jobs: &Cell<usize>) -> Done<State> {
        let mut waited = false;
        poll_fn(|_| match std::mem::replace(&mut waited, true) {
            true => Poll::Ready(()),
            false => Poll::Pending,
        })
        .await;
        jobs.set(jobs.get() + 1);
        job.run()
    }

    fn poll(walk: Pin<&mut impl Future<Output = ()>>) -> bool {
        walk.poll(&mut Context::from_waker(Waker::noop())).is_ready()
    }

    fn tints(ink: &Ink<Code>, line: usize) -> Vec<Tint> {
        ink.line(line).into_iter().map(|(_, tint)| tint).collect()
    }

    #[test]
    fn a_far_place_is_guessed_first_and_corrected_later() {
        let ink = Ink::new(code(lines(100_000)));
        let goal = ink.wants(90_000..90_050).unwrap();
        assert_eq!((goal.clone(), ink.wants(90_000..90_050)), (89_800..90_250, None));
        let (jobs, shown) = (Cell::new(0), Cell::new(0));
        let run = async |job| later(job, &jobs).await;
        let mut walk = pin!(walk(Rc::downgrade(&ink.0), goal, run, || shown.set(shown.get() + 1)));
        assert!(!poll(walk.as_mut()) && !poll(walk.as_mut()));
        assert_eq!((jobs.get(), shown.get()), (1, 1));
        assert_eq!(tints(&ink, 90_000), [Tint::Keyword, Tint::Number]);
        assert!(!ink.colors().sure);
        while !poll(walk.as_mut()) {}
        assert_eq!((shown.get(), tints(&ink, 90_000)), (2, vec![Tint::Comment]));
        let colors = ink.colors();
        assert_eq!((colors.sure, colors.range(), colors.marks.len()), (true, 89_800..90_250, 181));
        assert_eq!(ink.wants(90_100..90_150), None);
        assert_eq!(ink.wants(90_200..90_250), Some(90_000..90_450));
    }

    #[test]
    fn a_known_place_goes_on_from_the_nearest_saved_state() {
        let source = code(lines(20_000));
        let mut colors = Colors::whole(&source);
        assert_eq!((colors.marks.len(), colors.lines.len()), (41, 20_000));
        let (at, state) = colors.mark(10_250);
        assert_eq!((at, state == source.begin(0)), (10_000, false));
        colors.fill(&source, 10_200..10_250);
        assert_eq!((colors.range(), colors.marks.len()), (10_000..10_450, 41));
        assert!(colors.lines.iter().flatten().all(|(_, tint)| *tint == Tint::Comment));
    }

    #[test]
    fn a_change_is_read_again_only_from_its_first_line() {
        let old = code(lines(20_000));
        let text = old.page.text.clone();
        let mut colors = Colors::whole(&old);
        assert_eq!(change(&old.page, &Page::new(text.clone() + "//")), (19_999, 10));
        let at = old.page.start_of(10_300) + 4;
        let new = code(format!("{}*/{}", &text[..at], &text[at..]));
        assert_eq!(change(&old.page, &new.page), (10_300, 4));
        colors.keep(10_300, 4);
        assert_eq!((colors.marks.len(), colors.range(), colors.sure), (21, 0..10_301, false));
        assert_eq!((colors.lines[10_299].len(), colors.lines[10_300].len()), (1, 0));
        let followed = colors.follow(&old, &new, 10_300);
        let whole = Colors::whole(&new);
        assert_eq!(followed.lines, whole.lines[followed.range()]);
        assert_eq!(followed.marks[..], whole.marks[..followed.marks.len()]);
        let below = code(text.replace("/*", "//"));
        let mut colors = Colors::first(&old, 10_300);
        colors.keep(0, 1);
        assert_eq!((colors.marks.len(), colors.lines.len()), (1, 0));
        assert_eq!(Colors::first(&old, 0).follow(&old, &below, 5).lines[5].len(), 2);
    }

    #[test]
    fn an_edit_keeps_the_colours_around_it() {
        let text = "let a = 1; // uno\nlet b = 2;\nlet c = 3;\n";
        let spans = |ink: &Ink<Code>, line| -> Vec<String> {
            let page = &ink.source().page;
            let text = &page.text[page.line(line)];
            let span =
                |(range, _): (Range<u32>, _)| &text[range.start as usize..range.end as usize];
            ink.line(line).into_iter().map(|spanned| span(spanned).to_owned()).collect()
        };
        let edit = |range: Range<usize>, new: &str| {
            let source = code(text.into());
            let ink = Ink::with(source.clone(), Colors::whole(&source));
            let page = Arc::new(source.page.edited(range.clone(), new));
            let splice = Splice::new(&source.page, &page, &range, new.len());
            ink.edit(page, &splice);
            [0, 1, 2].map(|line| spans(&ink, line))
        };
        let owned = |all: &[&str]| -> Vec<String> { all.iter().map(|s| (*s).to_owned()).collect() };
        let (second, third) = (owned(&["let", "2"]), owned(&["let", "3"]));
        for (range, new, first) in [
            (4..5, "ñu", &["let", "1", "// uno"][..]),
            (14..15, "dos ", &["let", "1", "// dos no"]),
            (0..4, "", &["1", "// uno"]),
            (17..17, "s", &["let", "1", "// unos"]),
        ] {
            let expected = [owned(first), second.clone(), third.clone()];
            assert_eq!(edit(range.clone(), new), expected, "{range:?} {new:?}");
        }
        assert_eq!(edit(9..9, "\n"), [owned(&["let", "1"]), vec![], second.clone()]);
        assert_eq!(edit(17..18, ""), [owned(&["let", "1", "// uno"]), third.clone(), vec![]]);

        let source = code(lines(20_000));
        let mut colors = Colors::first(&source, 10_300);
        let (first, shown) = (colors.first, colors.lines.clone());
        let page = source.page.edited(0..0, "\n\n");
        colors.splice(&Splice::new(&source.page, &page, &(0..0), 2));
        assert_eq!((colors.first, colors.lines.clone(), colors.sure), (first + 2, shown, false));
        colors.splice(&Splice::new(&source.page, &page, &(0..source.page.text.len()), 0));
        assert_eq!(colors.lines.len(), 0);
    }

    #[test]
    fn closing_or_leaving_stops_the_reading() {
        for close in [true, false] {
            let ink = Ink::new(code(lines(200_000)));
            let goal = ink.wants(190_000..190_050).unwrap();
            let jobs = Cell::new(0);
            let run = async |job| later(job, &jobs).await;
            let mut walk = pin!(walk(Rc::downgrade(&ink.0), goal, run, || {}));
            for _ in 0..4 {
                assert!(!poll(walk.as_mut()));
            }
            let done = jobs.get();
            match close {
                true => drop(ink),
                false => ink.stop(),
            }
            assert!(poll(walk.as_mut()));
            assert_eq!(jobs.get(), done + 1);
        }
    }

    #[test]
    fn a_row_takes_its_part_of_the_colors() {
        let spans = vec![(0..4, Tint::Keyword), (6..20, Tint::String)];
        let clip = |part| clip(&spans, part).collect::<Vec<_>>();
        assert_eq!(clip(2..10), [(0..2, Tint::Keyword), (4..8, Tint::String)]);
        assert_eq!(clip(4..6), []);
    }
}
