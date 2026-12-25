#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Code,
    Json,
    Toml,
    Yaml,
    Css,
    Shell,
    Markdown,
    Markup,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Quote {
    pub open: &'static str,
    pub close: &'static str,
    pub escapes: bool,
    pub multi: bool,
    pub hole: Option<(&'static str, u8, u8)>,
}

pub struct Grammar {
    pub names: &'static str,
    pub files: &'static str,
    pub prefixes: &'static str,
    pub shape: Shape,
    pub line: &'static [&'static str],
    pub block: Option<(&'static str, &'static str)>,
    pub nests: bool,
    pub quotes: &'static [Quote],
    pub words: &'static [&'static str],
    pub dash: bool,
    pub script: bool,
    pub jsx: bool,
    pub any_case: bool,
}

const fn quote(open: &'static str, escapes: bool, multi: bool) -> Quote {
    Quote { open, close: open, escapes, multi, hole: None }
}

const DOUBLE: Quote = quote("\"", true, false);
const SINGLE: Quote = quote("'", true, false);
pub const TAG_QUOTES: [Quote; 2] = [quote("\"", false, true), quote("'", false, true)];
const C_QUOTES: &[Quote] = &[DOUBLE, SINGLE];
const PYTHON_QUOTES: &[Quote] =
    &[quote("\"\"\"", true, true), quote("'''", true, true), DOUBLE, SINGLE];
const TOML_QUOTES: &[Quote] =
    &[quote("\"\"\"", true, true), quote("'''", false, true), DOUBLE, quote("'", false, false)];
const JS_QUOTES: &[Quote] = &[
    DOUBLE,
    SINGLE,
    Quote { open: "`", close: "`", escapes: true, multi: true, hole: Some(("${", b'{', b'}')) },
];
const SHELL_QUOTES: &[Quote] = &[
    Quote { open: "\"", close: "\"", escapes: true, multi: true, hole: Some(("$(", b'(', b')')) },
    quote("'", false, true),
];

const PLAIN: Grammar = Grammar {
    names: "",
    files: "",
    prefixes: "",
    shape: Shape::Code,
    line: &["//"],
    block: Some(("/*", "*/")),
    nests: false,
    quotes: C_QUOTES,
    words: &[],
    dash: false,
    script: false,
    jsx: false,
    any_case: false,
};

const JS_WORDS: &str = "\
    async await break case catch class const continue debugger default delete do else export \
    extends false finally for from function get if import in instanceof let new null of return \
    set static super switch this throw true try typeof undefined var void while with yield";

const TS_WORDS: &str = "\
    abstract any as asserts bigint boolean declare enum implements infer interface is keyof \
    namespace never number object private protected public readonly satisfies string symbol \
    type unique unknown";

pub const GRAMMARS: &[Grammar] = &[
    Grammar {
        names: "rust rs",
        words: &["as async await bool break char const continue crate dyn else enum \
            extern f32 f64 false fn for i128 i16 i32 i64 i8 if impl in isize let loop \
            macro_rules match mod move mut pub ref return Self self static str struct \
            super trait true type u128 u16 u32 u64 u8 unsafe use usize where \
            while"],
        prefixes: "b c r br cr",
        nests: true,
        quotes: &[Quote { multi: true, ..DOUBLE }],
        ..PLAIN
    },
    Grammar {
        names: "python py pyi pyw python3",
        words: &["and as assert async await break case class cls continue def del elif else \
            except False finally for from global if import in is lambda match None \
            nonlocal not or pass raise return self True try while with yield"],
        line: &["#"],
        block: None,
        prefixes: "r b f u t rb br fr rf",
        quotes: PYTHON_QUOTES,
        ..PLAIN
    },
    Grammar {
        names: "javascript js mjs cjs jsx node",
        words: &[JS_WORDS],
        quotes: JS_QUOTES,
        script: true,
        jsx: true,
        ..PLAIN
    },
    Grammar {
        names: "typescript ts mts cts deno",
        words: &[JS_WORDS, TS_WORDS],
        quotes: JS_QUOTES,
        script: true,
        ..PLAIN
    },
    Grammar {
        names: "tsx",
        words: &[JS_WORDS, TS_WORDS],
        quotes: JS_QUOTES,
        script: true,
        jsx: true,
        ..PLAIN
    },
    Grammar {
        names: "json jsonc json5 webmanifest",
        files: ".babelrc .prettierrc .eslintrc composer.lock flake.lock deno.lock",
        words: &["false null true"],
        shape: Shape::Json,
        quotes: &[DOUBLE],
        ..PLAIN
    },
    Grammar {
        names: "toml",
        files: "cargo.lock poetry.lock uv.lock pdm.lock pipfile",
        words: &["false inf nan true"],
        shape: Shape::Toml,
        line: &["#"],
        block: None,
        quotes: TOML_QUOTES,
        dash: true,
        ..PLAIN
    },
    Grammar {
        names: "yaml yml",
        files: ".clang-format .clangd",
        words: &["False false No no Null null off on True true Yes yes"],
        shape: Shape::Yaml,
        line: &["#"],
        block: None,
        quotes: &[Quote { multi: true, ..DOUBLE }, quote("'", false, true)],
        dash: true,
        ..PLAIN
    },
    Grammar { names: "css", shape: Shape::Css, line: &[], dash: true, ..PLAIN },
    Grammar { names: "scss sass less", shape: Shape::Css, dash: true, ..PLAIN },
    Grammar {
        names: "shell sh bash zsh ksh fish ash dash console shellscript",
        files: ".bashrc .bash_profile .bash_aliases .bash_logout \
            .profile .zshrc .zshenv .zprofile .envrc .env pkgbuild",
        words: &["break case continue declare do done elif else esac eval exec exit export \
            false fi for function if in local readonly return select set shift source \
            then trap true typeset unset until while"],
        shape: Shape::Shell,
        line: &["#"],
        block: None,
        quotes: SHELL_QUOTES,
        dash: true,
        ..PLAIN
    },
    Grammar {
        names: "markdown md mdx mkd",
        shape: Shape::Markdown,
        line: &[],
        block: Some(("<!--", "-->")),
        quotes: &[],
        ..PLAIN
    },
    Grammar {
        names: "html htm xhtml xml svg vue svelte xsd xsl plist",
        shape: Shape::Markup,
        line: &[],
        block: Some(("<!--", "-->")),
        quotes: &[],
        ..PLAIN
    },
    Grammar {
        names: "c h",
        words: &["auto bool break case char const continue default define do double elif \
            else endif enum extern false float for goto if ifdef ifndef include inline \
            int long NULL pragma register restrict return short signed sizeof static \
            struct switch true typedef undef union unsigned void volatile while"],
        ..PLAIN
    },
    Grammar {
        names: "cpp c++ cc cxx hpp hh hxx",
        words: &["alignas alignof auto bool break case catch char class co_await co_return \
            co_yield concept const const_cast consteval constexpr constinit continue \
            decltype default define delete do double dynamic_cast elif else endif enum \
            explicit export extern false final float for friend goto if ifdef ifndef \
            include inline int long mutable namespace new noexcept NULL nullptr \
            operator override pragma private protected public register \
            reinterpret_cast requires restrict return short signed sizeof static \
            static_assert static_cast struct switch template this throw true try \
            typedef typeid typename undef union unsigned using virtual void volatile \
            while"],
        ..PLAIN
    },
    Grammar {
        names: "go golang",
        words: &["any bool break byte case chan const continue default defer else error \
            fallthrough false float32 float64 for func go goto if import int int16 \
            int32 int64 int8 interface iota map nil package range return rune select \
            string struct switch true type uint uint16 uint32 uint64 uint8 uintptr var"],
        quotes: &[DOUBLE, SINGLE, quote("`", false, true)],
        ..PLAIN
    },
    Grammar {
        names: "java",
        words: &["abstract assert boolean break byte case catch char class const continue \
            default do double else enum extends false final finally float for if \
            implements import instanceof int interface long native new null package \
            permits private protected public record return sealed short static \
            strictfp super switch synchronized this throw throws transient true try \
            var void volatile while yield"],
        quotes: &[quote("\"\"\"", true, true), DOUBLE, SINGLE],
        ..PLAIN
    },
    Grammar {
        names: "sql psql postgres postgresql mysql sqlite",
        words: &["add all alter and any as asc begin between bigint boolean by cascade case \
            char check column commit constraint create cross database date decimal \
            default delete desc distinct drop else end exists false foreign from full \
            function grant group having if in index inner insert int integer into is \
            join json jsonb key left like limit not null numeric offset on or order \
            outer primary procedure real references replace returning right rollback \
            select serial set smallint table text then timestamp timestamptz \
            transaction trigger true union unique update using uuid values varchar \
            view when where with"],
        line: &["--"],
        quotes: &[quote("'", false, true), quote("\"", false, false)],
        any_case: true,
        ..PLAIN
    },
];
