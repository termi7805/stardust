#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Code,
    Suffix,
    Option,
    Plus,
    Vim,
    Neovide,
    Notepad,
}

impl Way {
    pub fn opens_folders(self) -> bool {
        !matches!(self, Self::Plus | Self::Notepad)
    }
}

pub struct Editor {
    pub id: &'static str,
    pub name: &'static str,
    pub way: Way,
    pub terminal: bool,
    pub commands: &'static [&'static str],
    pub beside: &'static [&'static str],
    pub linux: &'static [&'static str],
    pub mac: &'static [&'static str],
    pub windows: &'static [&'static str],
}

pub struct Terminal {
    pub name: &'static str,
    pub before: &'static [&'static str],
    pub expands: bool,
}

const fn terminal(name: &'static str, before: &'static [&'static str]) -> Terminal {
    Terminal { name, before, expands: false }
}

pub const TERMINALS: &[Terminal] = &[
    Terminal { name: "konsole", before: &["-e"], expands: true },
    terminal("gnome-terminal", &["--"]),
    terminal("kgx", &["--"]),
    terminal("xfce4-terminal", &["-x"]),
    terminal("kitty", &["--"]),
    terminal("alacritty", &["-e"]),
    terminal("foot", &["--"]),
    terminal("wezterm", &["start", "--"]),
    terminal("xterm", &["-e"]),
];

pub const LINUX_FOLDERS: &[&str] = &[
    "~/.local/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/snap/bin",
    "~/.local/share/JetBrains/Toolbox/scripts",
];

pub const MAC_FOLDERS: &[&str] = &[
    "~/.local/bin",
    "/usr/local/bin",
    "/opt/homebrew/bin",
    "/usr/bin",
    "~/Library/Application Support/JetBrains/Toolbox/scripts",
];

const PLAIN: Editor = Editor {
    id: "",
    name: "",
    way: Way::Plus,
    terminal: false,
    commands: &[],
    beside: &[],
    linux: &[],
    mac: &[],
    windows: &[],
};

macro_rules! flatpak {
    ($id:literal) => {
        &[
            concat!("/var/lib/flatpak/exports/bin/", $id),
            concat!("~/.local/share/flatpak/exports/bin/", $id),
        ]
    };
}

macro_rules! code {
    ($id:literal, $name:literal, $commands:expr, $app:literal, $folder:literal, $exe:literal, $flatpak:literal) => {
        Editor {
            id: $id,
            name: $name,
            way: Way::Code,
            commands: $commands,
            linux: flatpak!($flatpak),
            mac: &[concat!("{apps}/", $app, ".app/Contents/Resources/app/bin/", $id)],
            windows: &[
                concat!("{local}/Programs/", $folder, "/", $exe, ".exe"),
                concat!("{files}/", $folder, "/", $exe, ".exe"),
            ],
            ..PLAIN
        }
    };
}

macro_rules! jetbrains {
    ($id:literal, $name:literal, $commands:expr) => {
        Editor {
            id: $id,
            name: $name,
            way: Way::Option,
            commands: $commands,
            linux: &[
                concat!("~/.local/share/JetBrains/Toolbox/apps/*/bin/", $id),
                concat!("/opt/*/bin/", $id),
                concat!("/opt/*/bin/", $id, ".sh"),
            ],
            mac: &[concat!("{apps}/", $name, "*.app")],
            windows: &[
                concat!("{local}/Programs/*/bin/", $id, "64.exe"),
                concat!("{files}/JetBrains/*/bin/", $id, "64.exe"),
                concat!("{local}/JetBrains/Toolbox/apps/*/ch-*/*/bin/", $id, "64.exe"),
            ],
            ..PLAIN
        }
    };
}

pub const EDITORS: &[Editor] = &[
    code!(
        "code",
        "Visual Studio Code",
        &["code"],
        "Visual Studio Code",
        "Microsoft VS Code",
        "Code",
        "com.visualstudio.code"
    ),
    code!(
        "code-insiders",
        "VS Code Insiders",
        &["code-insiders"],
        "Visual Studio Code - Insiders",
        "Microsoft VS Code Insiders",
        "Code - Insiders",
        "com.visualstudio.code.insiders"
    ),
    code!(
        "codium",
        "VSCodium",
        &["codium", "vscodium"],
        "VSCodium",
        "VSCodium",
        "VSCodium",
        "com.vscodium.codium"
    ),
    code!("cursor", "Cursor", &["cursor"], "Cursor", "cursor", "Cursor", "com.cursor.Cursor"),
    code!(
        "windsurf",
        "Windsurf",
        &["windsurf"],
        "Windsurf",
        "Windsurf",
        "Windsurf",
        "com.codeium.windsurf"
    ),
    code!(
        "antigravity",
        "Antigravity",
        &["antigravity"],
        "Antigravity",
        "Antigravity",
        "Antigravity",
        "com.google.antigravity"
    ),
    Editor {
        id: "zed",
        name: "Zed",
        way: Way::Suffix,
        commands: &["zeditor", "zedit", "zed"],
        beside: &["libexec/zed-editor", "lib/zed/zed-editor"],
        linux: flatpak!("dev.zed.Zed"),
        mac: &["{apps}/Zed.app/Contents/MacOS/cli"],
        windows: &["{local}/Programs/Zed/bin/zed.exe", "{files}/Zed/bin/zed.exe"],
        ..PLAIN
    },
    Editor {
        id: "sublime",
        name: "Sublime Text",
        way: Way::Suffix,
        commands: &["subl"],
        linux: &["/opt/sublime_text/sublime_text"],
        mac: &["{apps}/Sublime Text.app/Contents/SharedSupport/bin/subl"],
        windows: &["{files}/Sublime Text/subl.exe", "{files}/Sublime Text 3/subl.exe"],
        ..PLAIN
    },
    jetbrains!(
        "idea",
        "IntelliJ IDEA",
        &["idea", "intellij-idea-ultimate", "intellij-idea-community"]
    ),
    jetbrains!("pycharm", "PyCharm", &["pycharm", "pycharm-professional", "pycharm-community"]),
    jetbrains!("webstorm", "WebStorm", &["webstorm"]),
    jetbrains!("phpstorm", "PhpStorm", &["phpstorm"]),
    jetbrains!("rubymine", "RubyMine", &["rubymine"]),
    jetbrains!("goland", "GoLand", &["goland"]),
    jetbrains!("clion", "CLion", &["clion"]),
    jetbrains!("rider", "Rider", &["rider"]),
    jetbrains!("rustrover", "RustRover", &["rustrover"]),
    Editor {
        id: "studio",
        name: "Android Studio",
        way: Way::Option,
        commands: &["android-studio"],
        linux: &["/opt/android-studio/bin/studio", "/opt/android-studio/bin/studio.sh"],
        mac: &["{apps}/Android Studio*.app"],
        windows: &["{files}/Android/Android Studio/bin/studio64.exe"],
        ..PLAIN
    },
    Editor {
        id: "kate",
        name: "Kate",
        way: Way::Option,
        commands: &["kate"],
        linux: flatpak!("org.kde.kate"),
        windows: &["{files}/Kate/bin/kate.exe"],
        ..PLAIN
    },
    Editor {
        id: "gnome-text-editor",
        name: "GNOME Text Editor",
        commands: &["gnome-text-editor"],
        linux: flatpak!("org.gnome.TextEditor"),
        ..PLAIN
    },
    Editor { id: "gedit", name: "gedit", commands: &["gedit"], ..PLAIN },
    Editor {
        id: "notepad++",
        name: "Notepad++",
        way: Way::Notepad,
        windows: &["{files}/Notepad++/notepad++.exe"],
        ..PLAIN
    },
    Editor {
        id: "gvim",
        name: "gVim",
        way: Way::Vim,
        commands: &["gvim", "mvim"],
        mac: &["{apps}/MacVim.app/Contents/bin/mvim"],
        windows: &["{files}/Vim/*/gvim.exe"],
        ..PLAIN
    },
    Editor {
        id: "neovide",
        name: "Neovide",
        way: Way::Neovide,
        commands: &["neovide"],
        mac: &["{apps}/Neovide.app/Contents/MacOS/neovide"],
        windows: &["{files}/Neovide/neovide.exe"],
        ..PLAIN
    },
    Editor {
        id: "nvim",
        name: "Neovim",
        way: Way::Vim,
        terminal: true,
        commands: &["nvim"],
        ..PLAIN
    },
    Editor { id: "vim", name: "Vim", way: Way::Vim, terminal: true, commands: &["vim"], ..PLAIN },
    Editor {
        id: "helix",
        name: "Helix",
        way: Way::Suffix,
        terminal: true,
        commands: &["hx", "helix"],
        ..PLAIN
    },
    Editor { id: "nano", name: "nano", terminal: true, commands: &["nano"], ..PLAIN },
];
