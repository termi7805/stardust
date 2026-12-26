# Showing the work of another program

Any program on this computer can show its work in Stardust and receive what the person asks for: a deployment, a local CI or an agent of your own. Stardust always shows it as **external**, with the name the program gave itself, and never runs it.

The simplest way is `stardust report`: it reads messages from its input, one per line, and writes what Stardust answers to its output. It stays open for as long as the work lasts.

## Complete example

A shell script with no libraries. It asks for permission before publishing, and does what the person says:

```sh
#!/bin/sh
set -eu
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkfifo "$dir/said" "$dir/heard"
stardust report <"$dir/said" >"$dir/heard" &
exec 3>"$dir/said" 4<"$dir/heard"

say() { printf '%s\n' "$1" >&3; }
hear() { IFS= read -r heard <&4; }

say '{"type":"open","version":1,"program":"deploy","title":"Publish the website","can":{"approve":true,"cancel":true}}'
hear
case $heard in
*'"type":"opened"'*) ;;
*) exit 1 ;;
esac

say '{"type":"step","step":{"id":"web","name":"Website","kind":"command"}}'
say '{"type":"started","step":"web","attempt":1}'
say '{"type":"write","step":"web","attempt":1,"write":{"type":"entry","position":0,"id":"m0","change":{"type":"add","content":{"type":"agent","text":"Ready to publish to https://example.com"}}}}'
say '{"type":"need","step":"web","attempt":1,"need":{"id":"publish","ask":{"type":"approve"}}}'

outcome=stopped
while hear; do
    case $heard in
    '{"type":"order","order":{"type":"approve"'*) outcome=done; break ;;
    '{"type":"order","order":{"type":"reject"'* | '{"type":"order","order":{"type":"cancel"'*) break ;;
    '{"type":"rejected"'*) printf '%s\n' "$heard" >&2 ;;
    esac
done

say '{"type":"settled","step":"web","attempt":1,"need":"publish"}'
say '{"type":"ended","step":"web","attempt":1,"outcome":"'"$outcome"'"}'
say '{"type":"closed"}'
exec 3>&-
wait $!
echo "$outcome"
```

Stardust's tests run this very script (`daemon/tests/externals.rs`).

`stardust report` exits with 0 once Stardust has saved everything. If the connection drops, it comes back on its own with its key and repeats whatever was missing. If its input ends while disconnected, it keeps trying for 30 more seconds and then exits with an error.

## Connecting directly

Without `stardust report`, a program can open the `stardust/external.sock` socket in the private runtime folder: `$XDG_RUNTIME_DIR` on Linux, `~/Library/Application Support` on macOS and `%LOCALAPPDATA%` on Windows. This entrance is separate from the one the app uses and does not understand its commands. Each connection carries a single run. Messages are JSON objects, one per line, in UTF-8.

Stardust greets with its version. The first message from the program opens a run or returns to one of its own, and has to arrive within 10 seconds:

```json
{"type":"open","version":1,"program":"ci","title":"Tests","can":{"say":true,"interrupt":true,"answer":true,"approve":true,"retry":true,"cancel":true}}
{"type":"resume","version":1,"run":7,"key":"the key it was given"}
```

`can` states what the program supports. Anything missing is unsupported, and Stardust neither offers nor sends it. It can be changed when returning.

### What Stardust answers

```json
{"type":"hello","version":1}
{"type":"opened","run":7,"key":"64 hexadecimal digits"}
{"type":"resumed","run":7,"steps":[{"step":"tests","attempt":1,"next":3,"started":true,"ended":false}]}
{"type":"refused","reason":"bad_key"}
{"type":"rejected","line":4,"reason":{"gap":{"expected":3}}}
{"type":"saved","line":9}
{"type":"order","order":{"type":"say","step":"tests","text":"Try it on ARM too"}}
{"type":"order","order":{"type":"interrupt","step":"tests"}}
{"type":"order","order":{"type":"answer","step":"tests","need":"branch","text":"main"}}
{"type":"order","order":{"type":"approve","step":"tests","need":"publish","commit":null}}
{"type":"order","order":{"type":"reject","step":"tests","need":"publish","reason":"The changelog is missing"}}
{"type":"order","order":{"type":"retry","step":"tests"}}
{"type":"order","order":{"type":"cancel"}}
{"type":"deleted"}
```

- `refused` closes the connection. `rejected` discards a single message and carries on; `line` is its number, where the first message is 1. `stardust report` does not count empty lines.
- `saved` confirms that everything up to that line is on disk. `stardust report` takes care of `hello`, `saved` and reconnections, and does not print them.
- `deleted` means the person has removed the run. There is no way back to it.
- A program should ignore any type it does not know.

### What the program tells

```json
{"type":"title","title":"Tests of the main branch"}
{"type":"step","step":{"id":"tests","name":"Tests","kind":"agent"}}
{"type":"step","step":{"id":"lint","name":"Style","kind":"command","parent":{"step":"tests","attempt":1}}}
{"type":"link","link":{"from":"build","to":"tests"}}
{"type":"queued","step":"tests","attempt":1}
{"type":"started","step":"tests","attempt":1,"at":1767225600000}
{"type":"progress","step":"tests","attempt":1,"model":"local","tokens":1200,"cost_usd":0.02}
{"type":"write","step":"tests","attempt":1,"write":{"type":"turn_started","turn":1}}
{"type":"write","step":"tests","attempt":1,"write":{"type":"entry","position":0,"id":"m0","change":{"type":"add","content":{"type":"person","text":"Run the tests"}}}}
{"type":"write","step":"tests","attempt":1,"write":{"type":"entry","position":1,"id":"m1","change":{"type":"add","content":{"type":"agent","text":"On"}}}}
{"type":"write","step":"tests","attempt":1,"write":{"type":"entry","position":1,"id":"m1","change":{"type":"text","offset":2,"text":" it"}}}
{"type":"write","step":"tests","attempt":1,"write":{"type":"entry","position":2,"id":"m2","change":{"type":"add","content":{"type":"tool","kind":"run","tool":"sh","detail":"make test"}}}}
{"type":"write","step":"tests","attempt":1,"write":{"type":"entry","position":2,"id":"m2","change":{"type":"tool_ended","end":{"failed":false}}}}
{"type":"write","step":"tests","attempt":1,"write":{"type":"turn_ended","turn":1,"outcome":"done"}}
{"type":"need","step":"tests","attempt":1,"need":{"id":"branch","ask":{"type":"questions","questions":["Which branch?"]}}}
{"type":"need","step":"tests","attempt":1,"need":{"id":"publish","ask":{"type":"approve"}}}
{"type":"settled","step":"tests","attempt":1,"need":"branch"}
{"type":"ended","step":"tests","attempt":1,"outcome":"failed","error":[{"other":{"detail":"2 tests fail"}}],"result":"98 of 100"}
{"type":"closed"}
```

- The `kind` of a step is `agent`, `command` or `gate`. The person can only talk to `agent` steps.
- `outcome` is `done`, `failed`, `stopped`, `limit` or `skipped`.
- `at` is optional, in milliseconds since 1970. A date in the future becomes the current one.
- The entries of an attempt are numbered from 0 with `position`. `offset` counts bytes of the text already saved. When something does not fit, `gap` says what was expected.
- **Repeating a message changes nothing**, so when in doubt, repeat it. To retry a step, use the next `attempt`.
- An order is a request. The program decides, and tells the result: after an approval, `settled`.

## Key and reconnection

The key is handed over only once, on opening. Stardust keeps nothing but its SHA-256 digest. It is needed to come back, and is valid for that run and no other. Whoever holds it can pass for the program: keep it out of logs and command arguments.

If the program disconnects without sending `closed`, its run is left "disconnected", not failed. When it returns with `resume`, Stardust says how far each step had got. While the previous connection is still open, the new one gets `busy`.

## Limits

| What | Limit |
| --- | --- |
| A message | 256 KiB; an entry, 64 KiB |
| Pace | 50 messages per second, with bursts of 200; larger messages count for more, one extra per 4 KiB. Beyond that, Stardust reads more slowly |
| A run | 4 MiB in total; 128 KiB of steps, links and requests; 512 KiB of conversation per attempt, after which the oldest part is forgotten |
| A program | 20 runs, 8 of them connected, and 10 new ones per minute. At 20, the oldest closed one makes room |
| All programs | 100 runs and 32 connections |
| Retention | 30 days since the last change |

Text is cleaned on arrival: terminal sequences are removed and deceptive characters are made visible. Only `https` links can be opened.

An external program cannot name projects, worktrees, commits, accounts or files, nor see or change other runs. What this entrance protects against, and what it does not, is in [security](./security.md#programas-externos).
