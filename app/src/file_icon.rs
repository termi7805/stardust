use std::{collections::HashMap, path::Path, sync::LazyLock};

struct Look {
    icon: &'static str,
    svg: &'static [u8],
    endings: &'static str,
    names: &'static str,
    starts: &'static str,
}

macro_rules! looks {
    ($($icon:literal: $endings:literal, $names:literal, $starts:literal;)*) => {
        &[$(Look {
            icon: concat!("file-", $icon),
            svg: include_bytes!(concat!("../icons/files/", $icon, ".svg")),
            endings: $endings,
            names: $names,
            starts: $starts,
        }),*]
    };
}

static LOOKS: &[Look] = looks! {
    "astro": "astro", "", "";
    "audio": "mp3 wav flac ogg oga opus m4a aac", "", "";
    "brackets-sky": "less", "", "";
    "brackets-yellow": "json jsonc json5 jsonl ndjson webmanifest", "", "";
    "bun": "", "bun.lock bun.lockb", "";
    "c": "c", "", "";
    "clojure": "clj cljs cljc edn", "", "";
    "cmake": "cmake", "cmakelists.txt", "";
    "code-blue": "css css.map", "", "";
    "code-gray": "asm s nasm wasm wat", "", "";
    "code-green": "groovy", "", "";
    "code-orange": "html htm xhtml", "", "";
    "compressed": "zip tar gz tgz xz bz2 zst 7z rar deb rpm", "", "";
    "cplus": "cpp cc cxx c++", "", "";
    "csharp": "cs csx", "", "";
    "csv": "csv tsv xlsx xls ods", "", "";
    "dart": "dart", "", "";
    "database": "sql sqlite sqlite3 db", "", "";
    "deno": "", "deno.json deno.jsonc deno.lock", "";
    "docker": "dockerfile containerfile", "dockerfile containerfile", "dockerfile. containerfile.";
    "docker-pink": "", "compose.yml compose.yaml", "docker-compose.";
    "editorconfig": "", ".editorconfig", "";
    "elixir": "ex exs eex heex", "", "";
    "erlang": "erl hrl", "", "";
    "eslint": "", "", ".eslintrc eslint.config.";
    "exe": "exe msi appimage", "", "";
    "font": "ttf otf woff woff2 ttc eot", "", "";
    "fsharp": "fs fsx fsi", "", "";
    "gear": "toml ini cfg conf config properties service desktop env mk just", ".envrc makefile gnumakefile justfile .justfile", ".env.";
    "gif": "gif", "", "";
    "git": "", ".gitignore .gitattributes .gitmodules .gitkeep .gitconfig .mailmap .git-blame-ignore-revs", "";
    "github": "", "", "";
    "gitlab": "gitlab-ci.yml", "", "";
    "gleam": "gleam", "", "";
    "go": "go", "go.mod go.sum go.work go.work.sum", "";
    "gradle": "gradle gradle.kts", "gradlew gradlew.bat gradle.properties", "";
    "graphql": "graphql gql", "", "";
    "h": "h hpp hh hxx h++", "", "";
    "haskell": "hs lhs", "", "";
    "ignore": "", ".dockerignore .containerignore", "";
    "image": "png jpg jpeg webp avif bmp ico icns tif tiff heic", "", "";
    "java": "java jar war", "", "";
    "jenkins": "", "jenkinsfile", "";
    "jest": "", "", "jest.config.";
    "js": "js mjs cjs js.map mjs.map cjs.map", "", "";
    "js-test": "test.js test.mjs test.cjs spec.js spec.mjs spec.cjs", "", "";
    "julia": "jl", "", "";
    "kotlin": "kt kts", "", "";
    "license": "", "license license.md license.txt licence licence.md licence.txt copying copying.txt notice", "license-";
    "lock": "lock pem key pub asc gpg crt cer cert pfx p12", "", "";
    "lua": "lua", "", "";
    "markdown": "md markdown rst adoc", "readme changelog changelog.md changes.md contributing.md", "readme.";
    "mdx": "mdx", "", "";
    "next": "", "", "next.config.";
    "nim": "nim nimble", "", "";
    "nix": "nix", "", "";
    "node": "", "package.json .nvmrc .node-version package-lock.json", "";
    "notebook": "ipynb", "", "";
    "ocaml": "ml mli", "", "";
    "patch": "diff patch", "", "";
    "pdf": "pdf", "", "";
    "perl": "pl pm", "", "";
    "php": "php", "", "";
    "pnpm": "", "pnpm-lock.yaml", "";
    "prettier": "", ".prettierignore", ".prettierrc prettier.config.";
    "prisma": "prisma", "", "";
    "proto": "proto", "", "";
    "python": "py pyi pyw", "pyproject.toml setup.cfg pipfile .python-version poetry.lock ruff.toml .ruff.toml", "requirements";
    "r": "r", ".rprofile", "";
    "react": "jsx", "", "";
    "react-test": "test.tsx spec.tsx test.jsx spec.jsx", "", "";
    "react-ts": "tsx", "", "";
    "ruby": "rb erb rake gemspec", "rakefile .ruby-version gemfile gemfile.lock", "";
    "rust": "rs ron", "cargo.toml cargo.lock rustfmt.toml .rustfmt.toml rust-toolchain rust-toolchain.toml clippy.toml .clippy.toml", "";
    "sass": "scss sass", "", "";
    "sbt": "sbt", "", "";
    "scala": "scala sc", "", "";
    "shell": "sh bash zsh fish ksh ps1 psm1 psd1 bat cmd", ".bashrc .bash_profile .profile .zshrc .zprofile .zshenv", "";
    "solidity": "sol", "", "";
    "svelte": "svelte", "", "";
    "svg": "svg", "", "";
    "swift": "swift", "", "";
    "tailwind": "", "", "tailwind.config.";
    "terraform": "tf tfvars hcl", "", "";
    "tex": "tex sty bib", "", "";
    "text": "txt log docx doc odt rtf vim", ".vimrc", "";
    "ts": "ts mts cts", "", "";
    "ts-test": "test.ts test.mts test.cts spec.ts spec.mts spec.cts", "", "";
    "ts-types": "d.ts d.mts d.cts", "", "";
    "tsconfig": "", "tsconfig.json jsconfig.json", "tsconfig.";
    "typst": "typ", "", "";
    "uv": "", "uv.lock", "";
    "video": "mp4 mkv webm mov avi m4v", "", "";
    "visual-studio": "sln slnx csproj fsproj vcxproj", "", "";
    "vite": "", "", "vite.config.";
    "vitest": "", "", "vitest.config. vitest.workspace.";
    "vue": "vue", "", "";
    "webgpu": "glsl wgsl hlsl vert frag comp metal", "", "";
    "xml": "xml xsd xsl xslt plist", "", "";
    "yaml": "yaml yml", "", "";
    "yarn": "", "yarn.lock", "";
    "zig": "zig zon", "", "";
};

struct Known {
    endings: HashMap<&'static str, &'static str>,
    names: HashMap<&'static str, &'static str>,
    starts: Vec<(&'static str, &'static str)>,
}

static KNOWN: LazyLock<Known> = LazyLock::new(|| {
    let pairs = |words: fn(&Look) -> &'static str| {
        LOOKS.iter().flat_map(move |look| words(look).split(' ').map(|word| (word, look.icon)))
    };
    let pairs = |words| pairs(words).filter(|(word, _)| !word.is_empty());
    Known {
        endings: pairs(|look| look.endings).collect(),
        names: pairs(|look| look.names).collect(),
        starts: pairs(|look| look.starts).collect(),
    }
});

pub fn svg(icon: &str) -> Option<&'static [u8]> {
    LOOKS.iter().find(|look| look.icon == icon).map(|look| look.svg)
}

pub fn of(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    let known = &*KNOWN;
    let start = || known.starts.iter().find(|(start, _)| name.starts_with(start));
    if let Some(icon) = known.names.get(&*name).or_else(|| start().map(|(_, icon)| icon)) {
        return Some(icon);
    }
    let dots = name.match_indices('.').map(|(at, _)| &name[at + 1..]);
    let icon = dots.filter_map(|ending| known.endings.get(ending)).next().copied()?;
    let workflow =
        icon == "file-yaml" && path.parent().is_some_and(|p| p.ends_with(".github/workflows"));
    Some(if workflow { "file-github" } else { icon })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn each_file_gets_the_icon_of_its_type() {
        for (path, icon) in [
            ("src/main.rs", "rust"),
            ("Cargo.toml", "rust"),
            ("deny.toml", "gear"),
            ("SRC/MAIN.PY", "python"),
            ("web/app.test.ts", "ts-test"),
            ("web/types.d.ts", "ts-types"),
            ("web/my.page.tsx", "react-ts"),
            ("web/tsconfig.app.json", "tsconfig"),
            ("Dockerfile", "docker"),
            ("Dockerfile.dev", "docker"),
            (".env", "gear"),
            (".env.local", "gear"),
            (".gitlab-ci.yml", "gitlab"),
            (".github/workflows/ci.yml", "github"),
            (".github/dependabot.yml", "yaml"),
            ("LICENSE-MIT", "license"),
            ("src/license.rs", "rust"),
            ("README.es.md", "markdown"),
            ("poetry.lock", "python"),
            ("flake.lock", "lock"),
            ("backup.tar.gz", "compressed"),
        ] {
            assert_eq!(of(Path::new(path)), Some(&*format!("file-{icon}")), "{path}");
        }
    }

    #[test]
    fn a_file_of_an_unknown_type_has_no_icon() {
        for path in ["", "/", "notes", "a.", ".hidden", "data.xyz", "rs", "ñ.ñ"] {
            assert_eq!(of(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn no_type_is_listed_twice() {
        let kinds: [fn(&Look) -> &str; 3] = [|l| l.endings, |l| l.names, |l| l.starts];
        for words in kinds {
            let mut seen = HashSet::new();
            let mut words =
                LOOKS.iter().flat_map(|l| words(l).split(' ')).filter(|w| !w.is_empty());
            assert_eq!(words.find(|word| !seen.insert(*word)), None);
        }
    }

    #[test]
    fn every_icon_can_be_drawn() {
        for look in LOOKS {
            let text = std::str::from_utf8(look.svg).unwrap();
            assert!(text.contains("<svg") && svg(look.icon).is_some(), "{}", look.icon);
        }
    }
}
