# Packages and updates

## Installing

The [line of the README](../README.md#try-it) runs [`install.sh`](../install.sh) or [`install.ps1`](../install.ps1). They take the latest version or, while there is none, the newest test version. To choose one:

```sh
curl -fsSL https://raw.githubusercontent.com/termi7805/stardust/main/install.sh | STARDUST_VERSION=0.1.0 sh
```

```powershell
$env:STARDUST_VERSION = "0.1.0"; irm https://raw.githubusercontent.com/termi7805/stardust/main/install.ps1 | iex
```

| System | Where | Permissions |
|---|---|---|
| Linux | The `.deb`, with `apt` | Asks for your password with `sudo` |
| macOS | `/Applications`, or `~/Applications` if you cannot write there | Yours |
| Windows | `%LOCALAPPDATA%\Programs\Stardust`, with its setup program | Yours |

The packages are not signed. If you download them with a browser, macOS and Windows warn when you open them: on macOS, allow it in System Settings > Privacy & Security; on Windows, choose More info > Run anyway.

## Building the packages

These scripts build them from the source.

| System | Script, on that system | Result in `dist/` | State |
|---|---|---|---|
| Linux with `.deb` packages | `packaging/linux.sh` | `stardust_<version>_<architecture>.deb` | Works on the [tested system](building.md#requirements) |
| macOS | `packaging/macos.sh` | Unsigned `.dmg` | Not tested on a real machine |
| Windows | `packaging/windows.ps1` | Unsigned `.exe` installer | Not tested on a real machine |

They use the Rust of the repository (`CARGO` chooses another one) and the date of the last commit, so that the same code gives the same Linux package. The Windows one uses the `cargo` in the `PATH`. The macOS and Windows ones are not signed: the system warns when they are opened.

## Linux

It needs what [building](building.md#build-it) needs, and `dpkg-dev`.

```sh
packaging/linux.sh
sudo apt install ./dist/stardust_0.1.0_amd64.deb    # installs, and also updates
```

The package requires bubblewrap 0.11.0 and passt 2025_04_15, or later: `apt` refuses to install it on a system where they are older. [Why](building.md#requirements).

In WSL 2, use this same package, inside the distribution: [Stardust in WSL 2](wsl.md).

It needs libraries at least as recent as those of the computer that built it. To install it on another distribution, build it there.

## Updating

Updating or uninstalling does not touch the sessions, the settings or the accounts, which live outside the program:

| System | Folder |
|---|---|
| Linux | `~/.local/share/stardust` and `~/.local/state/stardust` |
| macOS | `~/Library/Application Support/stardust` |
| Windows | `%LOCALAPPDATA%\stardust` |

On Linux and macOS, the previous service keeps running until it is restarted. When the app opens and the service runs another program than the one that came with the app, a notice offers to restart it; it asks first if agents are working. It can also be restarted from Settings or with `stardust shutdown`.

```sh
scripts/test-update old.deb new.deb    # checks, without installing, that everything is kept
```

## Icons

`scripts/icons` rebuilds `app.png` and the icons of Linux, macOS and Windows from `app.svg`, `app-small.svg` and `app-mini.svg`, in `app/icons`.
