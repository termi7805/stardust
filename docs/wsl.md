# Stardust in WSL 2

WSL 2 is another way to use Stardust on a Windows computer: the Linux package, with the Linux sandbox. The Windows app is another thing: it runs the agents on Windows itself, [without a sandbox for now](permission-modes.md#on-windows), does not need WSL and does not connect to it ([#63](https://github.com/termi7805/stardust/issues/63)).

**It has not been tried yet.** These are the requirements that come from the package and from the documentation of Microsoft.

## What it needs

- **WSL 2**, not WSL 1: the sandbox uses namespaces, cgroups and overlays of the Linux kernel. `wsl --list --verbose` shows the version of each distribution.
- **Ubuntu 26.04 or Debian 13**, or later. Ubuntu 24.04 is not enough: its `bubblewrap` and its `passt` are too old, and `apt` refuses to install the package.
- **systemd**, for the limits of the agents and to stop them completely. [Ubuntu has it on by default](https://learn.microsoft.com/windows/wsl/systemd). In any case, `/etc/wsl.conf` has to say:

  ```ini
  [boot]
  systemd=true
  ```

  After changing it, run `wsl --shutdown` in Windows and open the distribution again. Without systemd, Stardust does not start the agents and says why.
- **WSLg**, for the window. It comes with WSL on Windows 11 and on [Windows 10 build 19044](https://learn.microsoft.com/windows/wsl/tutorials/gui-apps) or later; `wsl --update` brings it to an older WSL.
- **Vulkan or OpenGL.** The package recommends `mesa-vulkan-drivers`, which `apt` installs unless it is told not to. It includes `lavapipe`, which draws with the processor if there is no graphics card within reach.

## Install

In PowerShell:

```powershell
wsl --update
wsl --install -d Ubuntu-26.04
```

Inside Ubuntu, in the folder with the package:

```sh
sudo apt update && sudo apt install ./stardust_0.1.0_amd64.deb
systemctl --user is-system-running    # running or degraded: systemd is on
stardust-app
```

Install the agents inside WSL too, not in Windows, and keep the repositories in the Linux folders (`~/`), not in `/mnt/c`.

## What may not work

Opening the Windows browser to sign in, pasting images and dragging files from the Explorer. If the browser does not open, the sign-in window shows the address. `wsl --shutdown` also ends the service and its agents.
