# Choosing what an agent may do

Every session and workflow works in one of four modes. On Linux and macOS, **Sandbox** is the default, and nothing leaves it unless you choose so. [On Windows](#on-windows) it is not available yet, and the default is **Ask**.

| Mode | What it means |
|---|---|
| **Sandbox** | The agent works locked inside your project. It does not ask, because it cannot reach the rest |
| **Ask** | No sandbox. The agent asks for your permission before acting |
| **Automatic** | No sandbox. The agent checks its own actions and asks you when in doubt |
| **Full access** | No sandbox and no questions |

What each mode protects and what it does not, for each agent and system, is in the [threat model](./security.md#permission-modes). Read it before leaving the sandbox.

## On Windows

There is no sandbox on Windows yet ([#253](https://github.com/termi7805/stardust/issues/253)). The mode is shown but cannot be chosen, and the service and the command line refuse it too. Agents work as your user: what you allow, and everything in Automatic and Full access, can reach any of your files, your network and Stardust itself.

- The default is **Ask**. Stardust never chooses Automatic or Full access for you.
- What was saved with Sandbox (the default, a project, a session or an unfinished workflow) changes to Ask, and Stardust says so.
- The commands of a project (Setup, Check and Start) also run as your user. In Ask, Stardust asks before running them.

If you want the sandbox on a Windows computer, use the Linux package [inside WSL 2](./wsl.md).

## On macOS, with the Claude Code session of the computer

If you have not signed in to Claude Code in Stardust, Stardust uses the session that Claude Code already has on your Mac. The sandbox hides the Keychain, where that session is, so Claude Code cannot work in it:

- **Sandbox** is shown but cannot be chosen for Claude Code. The menu says why and has a button to sign in. Once you do, Sandbox is available and is the default again.
- Meanwhile, a new session of Claude Code starts in **Ask** when its default would be the Sandbox of Settings. So does a new workflow, if all its agents are Claude Code. What you start this way stays in Ask after you sign in, until you change it.
- A session, project or workflow that already had Sandbox keeps it. It does not start: sign in, or choose another mode.

The other agents do not change. [What agents can reach with each session](./security.md#the-claude-code-session-of-the-computer).

## OpenCode on macOS

OpenCode does not work in the sandbox of macOS yet. It talks to itself through a local port that changes every time, and the sandbox closes all of them, so that an agent cannot reach other programs of your Mac. Sandbox is shown but cannot be chosen for OpenCode, and what is new starts in **Ask** when its default would be the Sandbox of Settings. Stardust also asks it for its list of models without the sandbox, in an empty folder and without your keys.

## Where to choose it

- **In a session**, to the left of the model, in the message box. Also before starting it. It can change when the agent is not working.
- **In a workflow**, in its header.
- **In a project**, in its settings.
- **For everything else**, in Settings → Agent permissions. It also says what each agent offers on this computer.

The closest choice wins: the session or workflow, then its project, then Settings. The menu says where the current one comes from, and its last option goes back to the inherited one. Changing the default of a project or of Settings also changes the sessions and workflows that already exist and have nothing else chosen.

The command palette has the same options.

A mode that an agent does not offer is shown but cannot be chosen, with the reason. OpenCode has no Automatic mode.

The first time you choose each mode without a sandbox, Stardust explains what it means and asks you to confirm. Changing a default always asks.

## Answering a request

The request appears above the message box and in Pending, with everything the agent wants to do. If the text is too long to arrive whole, the card says so: do not allow what you cannot see.

- **Allow once** allows only that request.
- **Allow … in the session** also allows what the button says. Some agents do not offer it, and in OpenCode and Antigravity it is the agent that decides which requests are similar, and it can remember it for longer.
- **Do not allow** rejects it, and the agent goes on without it.

A request that nobody answers in five minutes is rejected. So are all of them if you close Stardust. The buttons take a moment to work after a request appears, so that a click meant for something else does not allow it, and no keyboard shortcut answers one.

## If the sandbox does not start

The agent does not start either, and Stardust never changes the mode on its own. The message says what failed.

- **Linux:** install `bwrap` (package `bubblewrap`) and `pasta` (package `passt`). If they are installed, the system may be blocking user namespaces: on Ubuntu 24.04 and later, AppArmor needs a profile that allows them for `bwrap`.
- **macOS:** the sandbox is part of the system and there is nothing to install. Restart the Stardust service from Settings and try again.

If it still fails, you can choose another mode, knowing that it works without a sandbox.
