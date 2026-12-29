use super::*;

const RULES: &str = r#"{"format":1,"file":"stardome.toml","base":"main","stamp":"0123456789abcdef",
    "mistakes":["bad\u202e"],"baseMistakes":[],"rules":[
        {"id":"use-https","text":"http://","when":"added","in":["src/**","web"],
         "severity":"medium","message":"Use https","fix":null,"bad":["a http://b"],"good":[],
         "state":"applied","trial":{"state":"right","quiet":[],"loud":[]}},
        {"id":"--expect","text":"x","when":"added","in":[],"severity":"low","message":"m",
         "fix":null,"bad":[],"good":[],"state":"applied","trial":{"state":"untested"}},
        {"id":"odd","pattern":"a\u202eb","when":"removed","in":[],"severity":"high",
         "message":"Hidden","fix":"Fix","bad":[],"good":["x"],"state":"pending",
         "trial":{"state":"wrong"}}]}"#;

const MODULES: &str = r#"{"format":1,"base":"main","stamp":"0123456789abcdef","modules":[
        {"name":"team:licenses","state":"pending","since":null,"inBase":true,"inFolder":true,
         "text":"Waits\u202e","command":["python3","a b.py"],"files":["x.txt"],"from":null,
         "commit":null,"in":["src"],"network":true,"sites":["a.example.com"],"lastApproval":null,
         "changed":null,"changedParts":null},
        {"name":"--confirm","state":"approved","since":null,"inBase":true,"inFolder":true,
         "text":null,"command":["x"],"files":[],"from":null,"commit":null,"in":[],
         "network":false,"sites":null,"lastApproval":null},
        {"name":"team:odd","state":"later","since":null,"inBase":false,"inFolder":true,
         "text":"No","command":["x","\\u{202e}"],"files":[],"from":null,"commit":null,"in":[],
         "network":true,"sites":null,"lastApproval":"2026-12-12"}]}"#;

const OFFER: &str = r#"{"format":1,"state":"offered","name":"team:licenses","inBase":true,
    "from":null,"commit":null,"command":["python3","a.py"],"program":"/usr/bin/python3.13",
    "files":[{"path":"a.py","size":10,"sha256":"00"},{"path":"b.bin","size":3,"sha256":"01"}],
    "leftOut":[],"changed":["a.py"],"changedParts":["files","later"],"lastApproval":"2026-12-12",
    "network":false,"sites":null,"in":[],"warnings":["Careful\u001b[2J"],"code":"0123456789abcdef",
    "text":"…"}"#;

fn piece(content: &str) -> Piece {
    let content = Some(content.to_owned());
    Piece { format: 1, path: "a.py".into(), binary: false, cut: false, content }
}

fn review() -> Review {
    Review::new(Offer::parse(OFFER.as_bytes()).unwrap())
}

#[test]
fn rules_and_modules_are_read_and_odd_names_are_left_out() {
    let own = Own::parse(RULES.as_bytes(), MODULES.as_bytes()).unwrap();
    assert!(!own.mistakes[0].contains('\u{202e}'));
    let ids: Vec<_> = own.rules.iter().map(|rule| &rule.id[..]).collect();
    assert_eq!(ids, ["use-https", "odd"]);
    let names: Vec<_> = own.modules.iter().map(|module| &module.name[..]).collect();
    assert_eq!(names, ["team:licenses", "team:odd"]);
    assert_eq!(own.modules[0].net(), Net::Sites(vec!["a.example.com".into()]));
    assert!(!own.modules[0].text.as_ref().unwrap().contains('\u{202e}'));
    assert_eq!((own.modules[1].state, own.modules[1].net()), (State::Unusable, Net::Open));
}

#[test]
fn other_answers_are_an_error() {
    let newer = RULES.replacen("\"format\":1", "\"format\":2", 1);
    let marked = RULES.replace("0123456789abcdef", "--x");
    for rules in ["", "{}", &newer, &marked] {
        assert!(Own::parse(rules.as_bytes(), MODULES.as_bytes()).is_err(), "{rules}");
    }
    for (from, to) in [
        ("\"code\":\"0", "\"code\":\"--"),
        ("team:licenses", "--confirm"),
        ("\"format\":1", "\"format\":2"),
        ("[\"python3\",\"a.py\"]", "[]"),
    ] {
        assert!(Offer::parse(OFFER.replacen(from, to, 1).as_bytes()).is_err(), "{to}");
    }
}

#[test]
fn a_rule_goes_back_as_it_came_and_a_hidden_text_is_not_edited() {
    let own = Own::parse(RULES.as_bytes(), MODULES.as_bytes()).unwrap();
    let [plain, odd] = &own.rules[..] else { panic!("{:?}", own.rules) };
    assert!(plain.can_edit() && !odd.can_edit());
    let given = json!({"id": "use-https", "text": "http://", "in": ["src/**", "web"],
        "severity": "medium", "message": "Use https", "bad": ["a http://b"], "good": []});
    assert_eq!(plain.given(), given);
    assert_eq!(odd.given()["when"], "removed");
    let comma = Rule { places: vec!["a, b".into()], ..plain.clone() };
    let gone = Rule { state: Standing::Removed, ..plain.clone() };
    assert!(!comma.can_edit() && !gone.can_edit());
}

#[test]
fn a_module_goes_back_as_it_came() {
    let own = Own::parse(RULES.as_bytes(), MODULES.as_bytes()).unwrap();
    let draft = own.modules[0].draft().unwrap();
    let given = json!({"name": "team:licenses", "command": ["python3", "a b.py"],
        "files": ["x.txt"], "in": ["src"], "network": ["a.example.com"]});
    assert_eq!(draft.given(), given);
    assert_eq!(own.modules[1].draft(), None);
    let from_git = Draft { from_git: true, net: Net::Closed, ..draft };
    assert_eq!(from_git.given(), json!({"in": ["src"]}));
}

#[test]
fn a_command_is_split_into_words() {
    for (text, expected) in [
        ("python3  a.py", &["python3", "a.py"][..]),
        ("run \"a b\" 'c \"d'", &["run", "a b", "c \"d"]),
        ("run \"\" x\" y\"", &["run", "", "x y"]),
        ("  ", &[]),
    ] {
        assert_eq!(words(text), expected, "{text}");
        assert_eq!(words(&joined(&words(text))), expected, "{text}");
    }
}

#[test]
fn nothing_is_approved_until_everything_was_opened_and_a_moment_passes() {
    let mut review = review();
    let start = Instant::now();
    review.ask(start);
    assert!(!review.is_asking() && !review.can_approve(start + PAUSE));
    review.saw(0, &piece("x"));
    assert_eq!(review.left(), 1);
    let binary = Piece { binary: true, content: None, ..piece("") };
    let cut = Piece { cut: true, ..piece("x") };
    review.saw(1, &binary);
    review.saw(1, &cut);
    assert!(!review.has_seen(1) && review.left() == 1);
    review.ask(start);
    assert!(!review.is_asking());
    review.go_blind(1);
    assert_eq!((review.left(), review.unread()), (0, vec!["b.bin"]));
    assert!(!review.can_approve(start + PAUSE));
    review.ask(start);
    assert!(!review.can_approve(start) && !review.can_approve(start + PAUSE / 2));
    assert!(review.can_approve(start + PAUSE));
    review.unask();
    assert!(!review.can_approve(start + PAUSE));
}

#[test]
fn a_change_starts_the_review_again() {
    let mut review = review();
    review.saw(0, &piece("x"));
    review.go_blind(1);
    review.ask(Instant::now());
    let offer = review.offer.clone();
    review.renew(offer);
    assert!(review.renewed && !review.is_asking());
    assert_eq!((review.left(), review.unread().len()), (2, 0));
    assert!(review.has_changed("a.py") && !review.has_changed("b.bin"));
    assert_eq!(review.offer.changed_parts, Some(vec![Part::Files, Part::Other]));
    assert!(!review.offer.warnings[0].contains('\u{1b}'));
}

#[test]
fn nothing_of_the_code_is_hidden() {
    let far = format!("x = 1{}evil()", " ".repeat(500));
    let rows = piece(&far).rows(40);
    assert!(rows.len() > 10 && rows.iter().all(|row| row.text.chars().count() <= 40));
    assert_eq!(rows.iter().map(|row| &row.text[..]).collect::<String>(), far);
    assert_eq!(rows.iter().filter(|row| row.number.is_some()).count(), 1);

    let hostile = "a\u{1b}]0;evil()\u{7}b\rc\u{202e}d\n\n漢字漢字漢字";
    let rows = piece(hostile).rows(80);
    assert!(rows[0].text.contains("evil()") && rows[0].text.contains("‹U+001B›"));
    assert!(rows[0].text.contains('␍') && rows[0].text.contains("‹U+202E›"));
    assert_eq!((rows[1].number, &rows[1].text[..]), (Some(2), ""));
    assert_eq!(piece("漢字漢字漢字").rows(8).len(), 2);
    assert!(piece("").rows(80).is_empty());
}

#[test]
fn a_trial_says_what_happened() {
    let told = |text: &str| read::<Tried>(text.as_bytes(), |tried| tried.format);
    let tried = told(
        r#"{"format":1,"mistakes":[],"trial":{"state":"right","bad":[true],"good":[]},
        "project":{"count":1,"places":[{"path":"a.js","line":3}],"complete":true},"slow":false}"#,
    )
    .unwrap();
    assert!(matches!(tried.project, Some(Matches::Found { count: 1, .. })));
    let failed = told(r#"{"format":1,"mistakes":[],"trial":null,"project":{"error":"x"}}"#);
    assert!(matches!(failed.unwrap().project, Some(Matches::Failed { .. })));
    assert_eq!(told(r#"{"format":1,"mistakes":["no"]}"#).unwrap().mistakes, ["no"]);
}
