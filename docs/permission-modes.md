# Choosing what an agent may do

Every session and workflow works in one of four modes. **Sandbox** is the default, and nothing leaves it unless you choose so.

| Mode | What it means |
|---|---|
| **Sandbox** | The agent works locked inside your project. It does not ask, because it cannot reach the rest |
| **Ask** | No sandbox. The agent asks for your permission before acting |
| **Automatic** | No sandbox. The agent checks its own actions and asks you when in doubt |
| **Full access** | No sandbox and no questions |

What each mode protects and what it does not, for each agent and system, is in the [threat model](./security.md#permission-modes). Read it before leaving the sandbox.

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
- **macOS and Windows:** the sandbox is part of the system and there is nothing to install. Restart the Stardust service from Settings and try again.

If it still fails, you can choose another mode, knowing that it works without a sandbox.
