use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, Instant},
};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use stardust_core::{Level, text::is_deceptive};
use stardust_texts::t;

use crate::{
    review::{MAX_NAME, MAX_TEXT},
    rules::{FORMAT, LIMIT, Snag, ask_with, command, is_module, told},
    text::{clean, clean_block, reveal},
};

const EDITING: u32 = 1;
const BRINGING: Duration = Duration::from_secs(300);
pub const PAUSE: Duration = Duration::from_millis(700);
const MOST: usize = 200;
const MOST_MISTAKES: usize = 10;
const MOST_FILES: usize = 2000;
const MOST_PLACES: usize = 50;
const ESCAPED: &str = "\\u{";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    #[serde(default)]
    own_editing: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    #[default]
    Added,
    Removed,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Applied,
    Pending,
    Changed,
    Removed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Trial {
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Rule {
    pub id: String,
    pub text: Option<String>,
    pub pattern: Option<String>,
    pub when: When,
    #[serde(rename = "in")]
    pub places: Vec<String>,
    pub severity: Level,
    pub message: String,
    pub fix: Option<String>,
    pub bad: Vec<String>,
    pub good: Vec<String>,
    pub state: Standing,
    #[serde(default)]
    pub trial: Trial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Approved,
    Pending,
    Changed,
    Missing,
    #[serde(other)]
    Unusable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Source,
    Command,
    Program,
    Network,
    In,
    Files,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Module {
    pub name: String,
    pub state: State,
    pub in_base: bool,
    pub in_folder: bool,
    pub text: Option<String>,
    pub command: Option<Vec<String>>,
    pub files: Vec<String>,
    pub from: Option<String>,
    pub commit: Option<String>,
    #[serde(rename = "in")]
    pub places: Vec<String>,
    pub network: bool,
    pub sites: Option<Vec<String>>,
    pub last_approval: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rules {
    format: u32,
    stamp: String,
    base: Option<String>,
    mistakes: Vec<String>,
    rules: Vec<Rule>,
}

#[derive(Deserialize)]
struct Modules {
    format: u32,
    modules: Vec<Module>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    pub stamp: String,
    pub base: Option<String>,
    pub mistakes: Vec<String>,
    pub rules: Vec<Rule>,
    pub modules: Vec<Module>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Spot {
    pub path: String,
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Matches {
    Failed { error: String },
    Found { count: usize, places: Vec<Spot>, complete: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Examples {
    pub bad: Vec<bool>,
    pub good: Vec<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Tried {
    format: u32,
    pub mistakes: Vec<String>,
    pub trial: Option<Examples>,
    pub project: Option<Matches>,
    #[serde(default)]
    pub slow: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct File {
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    format: u32,
    pub name: String,
    pub in_base: bool,
    pub from: Option<String>,
    pub commit: Option<String>,
    pub command: Vec<String>,
    pub program: Option<String>,
    pub files: Vec<File>,
    pub changed: Option<Vec<String>>,
    pub changed_parts: Option<Vec<Part>>,
    pub last_approval: Option<String>,
    pub network: bool,
    pub sites: Option<Vec<String>>,
    #[serde(rename = "in")]
    pub places: Vec<String>,
    pub warnings: Vec<String>,
    code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Piece {
    format: u32,
    path: String,
    pub binary: bool,
    pub cut: bool,
    pub content: Option<String>,
}

pub enum Answer<T> {
    Good(T),
    Renewed(Box<Offer>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub number: Option<usize>,
    pub text: String,
}

pub struct Review {
    pub offer: Offer,
    pub renewed: bool,
    seen: BTreeSet<usize>,
    blind: BTreeSet<usize>,
    asked: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Net {
    Closed,
    Sites(Vec<String>),
    Open,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub name: String,
    pub command: Vec<String>,
    pub files: Vec<String>,
    pub places: Vec<String>,
    pub net: Net,
    pub from_git: bool,
}

fn other_format() -> Snag {
    Snag::Failed(t!(findings.other_format).into())
}

fn run(folder: &Path, args: &[&str], input: Option<&Value>) -> Result<Vec<u8>, Snag> {
    let input = input.map(Value::to_string);
    let limit = if args.first() == Some(&"add") { BRINGING } else { LIMIT };
    let args = [args, &["--format", "json"]].concat();
    ask_with(command(folder)?, folder, &args, input.as_deref().map(str::as_bytes), limit)
}

fn read<T: DeserializeOwned>(answer: &[u8], format: fn(&T) -> u32) -> Result<T, Snag> {
    let answer: T = told(answer)?;
    if format(&answer) == FORMAT { Ok(answer) } else { Err(other_format()) }
}

fn is_word(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_".contains(&byte);
    !text.is_empty() && !text.starts_with('-') && text.bytes().all(plain)
}

fn shorten(texts: &mut Vec<String>, most: usize) {
    texts.truncate(most);
    texts.iter_mut().for_each(|text| *text = clean(text, MAX_TEXT));
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect()
}

pub fn parts(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|one| !one.is_empty()).map(str::to_owned).collect()
}

fn is_listed(texts: &[String]) -> bool {
    parts(&texts.join(", ")) == texts
}

fn is_clear(text: &str) -> bool {
    !text.chars().any(is_deceptive)
}

pub fn words(text: &str) -> Vec<String> {
    let (mut words, mut quote) = (vec![], None);
    let mut word: Option<String> = None;
    for letter in text.chars() {
        match quote {
            Some(open) if letter == open => quote = None,
            None if letter == '"' || letter == '\'' => {
                quote = Some(letter);
                word.get_or_insert_default();
            }
            None if letter.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(letter),
        }
    }
    words.extend(word);
    words
}

pub fn joined(words: &[String]) -> String {
    let one = |word: &String| {
        let odd = |letter: char| letter.is_whitespace() || letter == '\'' || letter == '"';
        match word.is_empty() || word.contains(odd) {
            true if word.contains('"') => format!("'{word}'"),
            true => format!("\"{word}\""),
            false => word.clone(),
        }
    };
    words.iter().map(one).collect::<Vec<_>>().join(" ")
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KiB", bytes.div_ceil(1024)),
        _ => format!("{} MiB", bytes.div_ceil(1_048_576)),
    }
}

impl Rule {
    pub fn what(&self) -> &str {
        self.text.as_ref().or(self.pattern.as_ref()).map_or("", String::as_str)
    }

    pub fn can_edit(&self) -> bool {
        let one =
            [Some(&self.message), self.text.as_ref(), self.pattern.as_ref(), self.fix.as_ref()];
        let mut all =
            one.into_iter().flatten().chain(&self.places).chain(&self.bad).chain(&self.good);
        let gone = self.state == Standing::Removed;
        !gone && is_listed(&self.places) && all.all(|text| is_clear(text))
    }

    pub fn given(&self) -> Value {
        let mut given = json!({
            "id": self.id,
            "in": self.places,
            "severity": self.severity,
            "message": self.message,
            "bad": self.bad,
            "good": self.good,
        });
        for (key, value) in [("text", &self.text), ("pattern", &self.pattern), ("fix", &self.fix)] {
            if let Some(value) = value {
                given[key] = value.clone().into();
            }
        }
        match self.when {
            When::Added => {}
            When::Removed => given["when"] = "removed".into(),
            When::Missing => given["when"] = "missing".into(),
        }
        given
    }
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            id: String::new(),
            text: Some(String::new()),
            pattern: None,
            when: When::Added,
            places: vec![],
            severity: Level::Medium,
            message: String::new(),
            fix: None,
            bad: vec![],
            good: vec![],
            state: Standing::Pending,
            trial: Trial::default(),
        }
    }
}

impl Module {
    pub fn net(&self) -> Net {
        match &self.sites {
            Some(sites) => Net::Sites(sites.clone()),
            None if self.network => Net::Open,
            None => Net::Closed,
        }
    }

    pub fn waits(&self) -> bool {
        matches!(self.state, State::Pending | State::Changed)
    }

    pub fn draft(&self) -> Option<Draft> {
        let draft = Draft {
            name: self.name.clone(),
            command: self.command.clone().unwrap_or_default(),
            files: self.files.clone(),
            places: self.places.clone(),
            net: self.net(),
            from_git: self.from.is_some(),
        };
        let mut all = draft.command.iter().chain(&draft.files).chain(&draft.places);
        let clear = all.all(|text| is_clear(text) && !text.contains(ESCAPED));
        let same = words(&joined(&draft.command)) == draft.command;
        let listed = is_listed(&draft.files) && is_listed(&draft.places);
        (self.in_folder && clear && same && listed).then_some(draft)
    }
}

impl Draft {
    fn given(&self) -> Value {
        let mut given = json!({"in": self.places});
        match &self.net {
            Net::Closed => {}
            Net::Sites(sites) => given["network"] = sites.clone().into(),
            Net::Open => given["network"] = true.into(),
        }
        if !self.from_git {
            given["name"] = self.name.clone().into();
            given["command"] = self.command.clone().into();
            given["files"] = self.files.clone().into();
        }
        given
    }
}

impl Own {
    pub fn read(folder: &Path) -> Result<Self, Snag> {
        let info: Info = told(&ask_with(command(folder)?, folder, &["info"], None, LIMIT)?)?;
        match info.own_editing {
            EDITING => {}
            0 => return Err(Snag::Older),
            _ => return Err(other_format()),
        }
        Self::parse(&run(folder, &["rules"], None)?, &run(folder, &["modules"], None)?)
    }

    fn parse(rules: &[u8], modules: &[u8]) -> Result<Self, Snag> {
        let Rules { stamp, base, mut mistakes, mut rules, .. } =
            read(rules, |rules: &Rules| rules.format)?;
        let Modules { mut modules, .. } = read(modules, |modules: &Modules| modules.format)?;
        if !is_word(&stamp) {
            return Err(other_format());
        }
        shorten(&mut mistakes, MOST_MISTAKES);
        rules.retain(|rule| is_word(&rule.id));
        rules.truncate(MOST);
        modules.retain(|module| is_module(&module.name));
        modules.truncate(MOST);
        for module in &mut modules {
            let texts = [&mut module.from, &mut module.commit, &mut module.last_approval];
            let texts = texts.into_iter().chain([&mut module.text]).flatten();
            texts.for_each(|text| *text = clean(text, MAX_TEXT));
            module.text = module.text.take().map(|text| capital(&text));
        }
        let base = base.map(|base| clean(&base, MAX_NAME));
        Ok(Self { stamp, base, mistakes, rules, modules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.modules.is_empty()
    }
}

pub fn attempt(folder: &Path, rule: &Value) -> Result<Tried, Snag> {
    let answer = run(folder, &["rules", "try"], Some(rule))?;
    let mut tried = read(&answer, |tried: &Tried| tried.format)?;
    shorten(&mut tried.mistakes, MOST_MISTAKES);
    match &mut tried.project {
        Some(Matches::Failed { error }) => *error = clean_block(error, MAX_TEXT),
        Some(Matches::Found { places, .. }) => {
            places.truncate(MOST_PLACES);
            places.iter_mut().for_each(|place| place.path = clean(&place.path, MAX_TEXT));
        }
        None => {}
    }
    Ok(tried)
}

fn save(
    folder: &Path,
    [kind, stamp]: [&str; 2],
    old: Option<&str>,
    given: &Value,
) -> Result<(), Snag> {
    let expected = format!("--expect={stamp}");
    let args: Vec<_> = [kind, "put"].into_iter().chain(old).chain([&expected[..]]).collect();
    run(folder, &args, Some(given)).map(drop)
}

fn remove(folder: &Path, [kind, stamp]: [&str; 2], name: &str) -> Result<(), Snag> {
    run(folder, &[kind, "remove", name, &format!("--expect={stamp}")], None).map(drop)
}

pub fn save_rule(folder: &Path, stamp: &str, old: Option<&str>, rule: &Rule) -> Result<(), Snag> {
    save(folder, ["rules", stamp], old, &rule.given())
}

pub fn remove_rule(folder: &Path, stamp: &str, id: &str) -> Result<(), Snag> {
    remove(folder, ["rules", stamp], id)
}

pub fn save_module(
    folder: &Path,
    stamp: &str,
    old: Option<&str>,
    draft: &Draft,
) -> Result<(), Snag> {
    save(folder, ["modules", stamp], old, &draft.given())
}

pub fn remove_module(folder: &Path, stamp: &str, name: &str) -> Result<(), Snag> {
    remove(folder, ["modules", stamp], name)
}

pub fn bring(folder: &Path, from: Option<(&str, &str)>) -> Result<(), Snag> {
    let Some((from, commit)) = from else { return run(folder, &["add"], None).map(drop) };
    if from.starts_with('-') {
        return Err(Snag::Refused(t!(own.wrong_origin).into()));
    }
    let commit = (!commit.is_empty()).then(|| format!("--commit={commit}"));
    let args: Vec<_> = ["add", from].into_iter().chain(commit.as_deref()).collect();
    run(folder, &args, None).map(drop)
}

pub fn revoke(folder: &Path, name: &str) -> Result<(), Snag> {
    run(folder, &["revoke", name], None).map(drop)
}

impl Offer {
    pub fn read(folder: &Path, name: &str) -> Result<Self, Snag> {
        let offer = Self::parse(&run(folder, &["approve", name], None)?)?;
        if offer.name == name { Ok(offer) } else { Err(other_format()) }
    }

    fn parse(answer: &[u8]) -> Result<Self, Snag> {
        let mut offer = read(answer, |offer: &Self| offer.format)?;
        let sound = is_module(&offer.name) && is_word(&offer.code);
        if !sound || offer.files.len() > MOST_FILES || offer.command.is_empty() {
            return Err(other_format());
        }
        for text in
            [&mut offer.from, &mut offer.commit, &mut offer.program, &mut offer.last_approval]
        {
            text.iter_mut().for_each(|text| *text = clean(text, MAX_TEXT));
        }
        offer.warnings.iter_mut().for_each(|text| *text = clean_block(text, MAX_TEXT));
        Ok(offer)
    }

    fn or_renewed<T>(&self, folder: &Path, done: Result<T, Snag>) -> Result<Answer<T>, Snag> {
        let refused = match done {
            Ok(done) => return Ok(Answer::Good(done)),
            Err(snag @ Snag::Refused(_)) => snag,
            Err(snag) => return Err(snag),
        };
        match Self::read(folder, &self.name) {
            Ok(now) if now.code != self.code => Ok(Answer::Renewed(Box::new(now))),
            _ => Err(refused),
        }
    }

    pub fn piece(&self, folder: &Path, at: usize) -> Result<Answer<Piece>, Snag> {
        let path = &self.files.get(at).ok_or_else(other_format)?.path;
        let (show, code) = (format!("--show={path}"), format!("--code={}", self.code));
        let piece = run(folder, &["approve", &self.name, &show, &code], None);
        let piece = piece.and_then(|answer| read(&answer, |piece: &Piece| piece.format));
        if piece.as_ref().is_ok_and(|piece| piece.path != *path) {
            return Err(other_format());
        }
        self.or_renewed(folder, piece)
    }

    pub fn again(&self, folder: &Path) -> Result<Answer<()>, Snag> {
        let now = Self::read(folder, &self.name)?;
        Ok(if now.code == self.code { Answer::Good(()) } else { Answer::Renewed(Box::new(now)) })
    }

    pub fn approve(&self, folder: &Path) -> Result<Answer<()>, Snag> {
        let confirm = format!("--confirm={}", self.code);
        let done = run(folder, &["approve", &self.name, &confirm], None).map(drop);
        self.or_renewed(folder, done)
    }
}

impl Piece {
    pub fn is_whole(&self) -> bool {
        !self.binary && !self.cut && self.content.is_some()
    }

    pub fn rows(&self, columns: usize) -> Vec<Row> {
        let columns = columns.max(8);
        let content = self.content.as_deref().unwrap_or_default();
        let mut rows = vec![];
        for (ix, line) in content.lines().enumerate() {
            let (mut number, mut text, mut wide) = (Some(ix + 1), String::new(), 0);
            for letter in reveal(line).chars() {
                let width = if letter.is_ascii() { 1 } else { 2 };
                if wide + width > columns {
                    let text = std::mem::take(&mut text);
                    rows.push(Row { number: number.take(), text });
                    wide = 0;
                }
                text.push(letter);
                wide += width;
            }
            rows.push(Row { number, text });
        }
        rows
    }
}

impl Review {
    pub fn new(offer: Offer) -> Self {
        let (seen, blind) = (BTreeSet::new(), BTreeSet::new());
        Self { offer, renewed: false, seen, blind, asked: None }
    }

    pub fn renew(&mut self, offer: Offer) {
        *self = Self { renewed: true, ..Self::new(offer) };
    }

    pub fn saw(&mut self, at: usize, piece: &Piece) {
        if piece.is_whole() {
            self.seen.insert(at);
        }
    }

    pub fn go_blind(&mut self, at: usize) {
        self.blind.insert(at);
    }

    pub fn has_seen(&self, at: usize) -> bool {
        self.seen.contains(&at)
    }

    pub fn is_blind(&self, at: usize) -> bool {
        self.blind.contains(&at)
    }

    pub fn left(&self) -> usize {
        let is_left = |at: &usize| !self.has_seen(*at) && !self.is_blind(*at);
        (0..self.offer.files.len()).filter(is_left).count()
    }

    pub fn unread(&self) -> Vec<&str> {
        self.blind.iter().filter_map(|at| self.offer.files.get(*at)).map(|f| &f.path[..]).collect()
    }

    pub fn ask(&mut self, now: Instant) {
        self.asked = (self.left() == 0).then_some(now);
    }

    pub fn unask(&mut self) {
        self.asked = None;
    }

    pub fn is_asking(&self) -> bool {
        self.asked.is_some()
    }

    pub fn can_approve(&self, now: Instant) -> bool {
        self.left() == 0 && self.asked.is_some_and(|asked| now.duration_since(asked) >= PAUSE)
    }

    pub fn has_changed(&self, path: &str) -> bool {
        self.offer.changed.iter().flatten().any(|changed| changed == path)
    }
}

#[cfg(test)]
mod tests;
