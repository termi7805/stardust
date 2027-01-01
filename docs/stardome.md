# Reviewing with Stardome

[Stardome](https://github.com/termi7805/stardome) is a separate, optional program that reviews the security of the changes on your computer, without AI. Stardust works the same without it.

## Turning it on

Press **Install** in **Settings > Security**, and then turn it on there. The changes of a session are then reviewed when its agent finishes. You can also ask for a review from the menu of the session or the palette.

## Installing, updating and removing it

Nothing is asked of the Internet until you press a button. **Install** asks GitHub for the latest version of [termi7805/stardome](https://github.com/termi7805/stardome/releases) and shows which one it is, how much space it takes and where it comes from. Only then you decide whether to download it. Only final, published versions count, never drafts or pre-releases. There are none yet, and until there is one it says so.

**Check for updates** does the same when it is already installed. It never goes back to an earlier version, and if the download fails or you cancel it, the one you had stays. If a version does not work with your Stardust, it says so and does not use it.

- **Systems.** Linux, macOS and Windows, on x86_64 and arm64. It is downloaded with `curl`, which comes with macOS and Windows. Some Linux distributions do not bring it, and then you are asked to install it.
- **Where it is kept.** In the `stardome` folder of Stardust's data, and only Stardust uses it: it is not added to your `PATH`.

  | System | Folder |
  |---|---|
  | Linux | `~/.local/share/stardust/stardome`, or the one in `$XDG_DATA_HOME` |
  | macOS | `~/Library/Application Support/stardust/stardome` |
  | Windows | `%LOCALAPPDATA%\stardust\stardome` |

- **If you already have it.** The copy that you installed is the one used, and Stardust never changes or removes it. Stardust looks in your `PATH`, `~/.local/bin` and `~/.cargo/bin`, and on Windows also in `%LOCALAPPDATA%\Programs\Stardome`. If there is a newer version, it tells you, and you update it the way you installed it. Its own copy is only used if you have none.
- **Removing it.** **Remove** only takes away the copy that Stardust installed, with the dependency data it had downloaded, and turns the reviews off. It asks whether to keep or delete the [history](https://github.com/termi7805/stardome/blob/main/docs/history.md). Your default rules, and what is in each project, stay. Uninstalling Stardust does not remove it, so press **Remove** first if you do not want to keep it.

What is checked before running it is in [Security](security.md#installing-stardome).

## Findings

The session only shows a small sign if there are findings or the review could not finish, and it leads to them. Changes shows each finding next to its line, and `F8` goes from one to the next.

You can ask the agent to fix one from there, or all of them from the menu of the session or the palette. The request is written in the message box, and you send it. When the agent finishes, Changes says what is solved, what is left and what is new.

What a workflow leaves for approval is reviewed too.

Findings only warn, unless the rules that the project or you have chosen make them block: then approving asks for confirmation. The rules can be the same for all your projects, and each project can set its own.

## The security phase of a workflow

Add it from the menu of the workflow or the palette, and choose how many fixes it can ask for. Stardome reviews the changes before the approval, an agent fixes only what blocks and Stardome reviews again. If that is not enough, or the review fails, it stops and asks you.

To have it from the start in new workflows, choose it in **Settings > Security > Set up**, under **New workflows**, for all your projects or for each one.

## What it covers

No findings does not mean that the code is secure. [What is reviewed and what is not](security.md#reviewing-with-stardome).
