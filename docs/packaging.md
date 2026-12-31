# Packages and updates

There are no published versions yet. These scripts build the packages from the source.

| System | Script, on that system | Result in `dist/` | State |
|---|---|---|---|
| Linux with `.deb` packages | `packaging/linux.sh` | `stardust_<version>_<architecture>.deb` | Works on the [tested system](building.md#requirements) |
| macOS | `packaging/macos.sh` | Unsigned `.dmg` | Not tested on a real machine; it cannot run agents yet |
| Windows | `packaging/windows.ps1` | Unsigned `.exe` installer | Not tested on a real machine; it cannot run agents yet |

They use the Rust of the repository (`CARGO` chooses another one) and the date of the last commit, so that the same code gives the same Linux package. The Windows one uses the `cargo` in the `PATH`. The macOS and Windows ones are not signed and their name says so: the system warns when they are opened.

## Linux

It needs what [building](building.md#build-it) needs, and `dpkg-dev`.

```sh
packaging/linux.sh
sudo apt install ./dist/stardust_0.1.0_amd64.deb    # installs, and also updates
```

The package requires bubblewrap 0.11.0 and passt 2025_04_15, or later: `apt` refuses to install it on a system where they are older. [Why](building.md#requirements).

In WSL 2, use this same package, inside the distribution.

It needs libraries at least as recent as those of the computer that built it. To install it on another distribution, build it there.

## Updating

Updating or uninstalling does not touch the sessions, the settings or the accounts, which live outside the program:

| System | Folder |
|---|---|
| Linux | `~/.local/share/stardust` and `~/.local/state/stardust` |
| macOS | `~/Library/Application Support/stardust` |
| Windows | `%LOCALAPPDATA%\stardust` |

On Linux and macOS, the previous service keeps running until it is restarted, from Settings or with `stardust shutdown`.

```sh
scripts/test-update old.deb new.deb    # checks, without installing, that everything is kept
```

## Icons

`scripts/icons` rebuilds `app.png` and the icons of Linux, macOS and Windows from `app.svg`, `app-small.svg` and `app-mini.svg`, in `app/icons`.
