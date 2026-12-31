# Open in another editor

Stardust reviews and retouches code. For everything else, it opens the file, the folder or the worktree in the editor you already use.

## How to use it

Choose the editor in Settings > Another editor. If you have not chosen one, the first time you open something Stardust takes you there.

"Open in another editor" is in the menu (right click) of:

- a file or a folder of the explorer, and its empty space, which opens the whole folder;
- the tab of an open file, which opens at the line of the cursor;
- a line of the changes, which opens at that line;
- a session, in the sidebar and in its own menu, which opens its worktree.

`Ctrl+Shift+O` (`Cmd+Shift+O` on macOS) opens whatever has the keyboard: the file and its line, what is selected in the explorer, the line of the changes or the picked result of a search in the files. Otherwise, it opens the file shown and, without one, the folder of the session or project. The palette offers the file and the folder apart.

What opens is what is saved: unsaved changes of the Stardust editor are not sent.

## Editors it knows

They are searched for in the `PATH` and in the usual folders of each system, without running them. The list is in `system/src/editor/catalog.rs`.

| Editor | Linux | macOS | Windows |
|---|---|---|---|
| Visual Studio Code, VS Code Insiders, VSCodium, Cursor, Windsurf, Antigravity | Yes | Yes | Yes |
| Zed, Sublime Text | Yes | Yes | Yes |
| IntelliJ IDEA, PyCharm, WebStorm, PhpStorm, RubyMine, GoLand, CLion, Rider, RustRover, Android Studio | Yes | Yes | Yes |
| gVim (MacVim on macOS), Neovide | Yes | Yes | Yes |
| Kate | Yes | No | Yes |
| GNOME Text Editor, gedit | Yes, files only | No | No |
| Notepad++ | No | No | Yes, files only |
| Neovim, Vim, Helix, nano (files only) | Yes, in a terminal | No | No |

The editors of the terminal are only offered on Linux, when there is a terminal that receives each argument separately: Konsole, GNOME Terminal, Console, Xfce Terminal, kitty, Alacritty, foot, WezTerm or xterm. On macOS and Windows the usual terminals only take a line of text for a shell, so they are not offered.

With WSL:

- Stardust on Windows and the project inside WSL: Visual Studio Code and its relatives open it inside its distribution, which needs their WSL extension. The rest receive the `\\wsl.localhost\…` path.
- Stardust inside WSL: it uses the editors of the distribution and, if one is missing, the one of Windows, with the path translated.

## Own command

For any other editor, choose "Own command" and write:

- **Program**: its name, if it is in the `PATH`, or its whole path. `~/` is your home folder.
- **Arguments**, one per line, without quotes. `{path}` is the file or folder and `{line}` is the line.

If no argument has `{path}`, it is added at the end. When there is no line, `{path}:{line}` is only the path and any other `{line}` is 1.

For example, Emacs in its server (`emacsclient`):

```
--no-wait
+{line}
{path}
```

Neovim in a terminal that is not in the list (`my-terminal`):

```
-e
nvim
+{line}
--
{path}
```

## What it protects

- The path is always whole and travels as an argument of its own. Stardust never builds a line for a shell, so spaces, quotes, line breaks, `$()` or a leading `-` in a name are only part of the name. The command of some editors is a script: it receives those same arguments.
- On Windows, `.cmd` and `.bat` files are not used, because `cmd.exe` reads their arguments again. The `.exe` of the editor is started directly.
- The editor and the command come only from your settings. Nothing in a repository can choose them.
- A program inside one of your projects or worktrees is not run, even if it has the name of an editor and is in the `PATH` or behind a symbolic link. The relative folders of the `PATH` are ignored, and the editor does not receive them either. The exception is a project that contains your whole home folder, because your programs live there.
- A symbolic link that leaves the project is not opened, as in the viewer. If you chose "Open anyway" there, that file can also be opened outside.
- A project can bring settings for an editor, and each editor decides whether to trust them. Stardust does not change that.

The editor is independent: closing Stardust does not close it. If it cannot be opened, or it closes with an error during its first five seconds, Stardust says why.

## Limits

- Visual Studio Code and its relatives read `name:12` as line 12. A path with `:` opens well, but without going to the line.
- Windows programs cannot receive, from WSL, a path with characters that Windows does not allow in a name.
- macOS, Windows and WSL are covered by automatic tests of the search and of the arguments, but have not been tried on a real machine.
