# Publishing a version

A `v*` tag starts [`release.yml`](../.github/workflows/release.yml). It ends in a **draft** release: nobody sees it until a person publishes it. Nothing else starts it.

| Job | What it does | If it fails |
|---|---|---|
| `version` | The tag matches `Cargo.toml`, has notes and, unless it is a rehearsal, is in `main` | Nothing is built |
| `linux` | Clippy and tests, on x86_64 and arm64 | There is no draft |
| `linux-package` | The `.deb`, built on Ubuntu 24.04 so that it works with older libraries, and installed in clean Debian 13 and Ubuntu 26.04 containers | There is no draft |
| `macos-windows` | Tests and installers of macOS and Windows. The Windows one is also installed, opened, asked for its sessions and uninstalled | There is no draft |
| `draft` | `SHA256SUMS`, the notes with the table of files, and the draft | The draft is deleted |

A version has the files of every system or it is not a version: if one fails, there is no draft.

## Before the first one

**0.1.0 is not published until the sandbox has been tried on a real Mac and the app on a real Windows:** [#64](https://github.com/termi7805/stardust/issues/64) and [#246](https://github.com/termi7805/stardust/issues/246). Windows is published without a sandbox ([#253](https://github.com/termi7805/stardust/issues/253)). Then, change what its notes say about them. While the notes have a line with `PENDING:`, only rehearsals are accepted.

The repository has to be public: only then are these runners free, and the links of the notes work. In Settings > Actions > General, the actions of `actions/*` must be allowed.

## Steps

1. Set the version in `Cargo.toml`, run `scripts/cargo check` to update `Cargo.lock`, and write `docs/releases/<version>.md`. The table of files, the sums and the commit are added by the workflow. Merge it.
2. Rehearse, with the commit of `main` that will be published:

   ```sh
   git switch main && git pull
   git tag v0.1.0-rc.1 && git push origin v0.1.0-rc.1
   gh run watch
   ```

   A `-rc.<number>` tag makes a draft marked as a prerelease, never as the latest one. The packages inside carry the final version, so do not give them to anyone.
3. Look at every job, also the green ones: `Isolation with the default restriction of Ubuntu` only informs. Download the files, check them and open them on each system you can:

   ```sh
   gh release download v0.1.0-rc.1 --dir /tmp/rc && cd /tmp/rc && sha256sum --check SHA256SUMS
   ```

4. Install the `.deb` in WSL 2, following [the steps for WSL](wsl.md), on Ubuntu 26.04 and on Debian 13. No job does it: GitHub [does not support](https://docs.github.com/en/actions/concepts/runners/github-hosted-runners) the nested virtualization that WSL 2 needs in its runners, and there are [jobs that freeze](https://github.com/actions/runner-images/issues/14938). Check that:
   - the window opens from the terminal and from the Start menu;
   - `stardust list` answers, and a session of an agent starts, edits a file and stops;
   - signing in to an agent opens the browser or shows the address;
   - with `systemd=false` in `/etc/wsl.conf`, starting an agent says that systemd is missing;
   - the service and the sessions are still right after `wsl --shutdown`.

   Until it is done, the notes have to say that WSL has not been tried.
5. Delete the rehearsal, draft and tag, and correct what was wrong. Each new rehearsal uses the next number.

   ```sh
   gh release delete v0.1.0-rc.1 --cleanup-tag --yes
   ```

6. Tag the version and wait for its draft:

   ```sh
   git tag v0.1.0 && git push origin v0.1.0
   ```

7. Read the draft, check its files as in step 3 and publish it:

   ```sh
   gh release edit v0.1.0 --draft=false --latest
   ```

If a job fails for a reason that is not in the code, `gh run rerun <run> --failed` repeats it. If the tag already has a release, even a draft, the workflow fails and replaces nothing: delete the draft first.

## Undoing it

- **Still a draft:** `gh release delete v0.1.0 --cleanup-tag --yes`, correct it and tag again.
- **Published:** do not move the tag or replace files, because somebody may have them and their sums. Say what happens at the top of its notes, hide it from the latest ones and publish the next version:

  ```sh
  gh release edit v0.1.0 --prerelease --notes-file notes.md
  ```

  If the files are dangerous, delete them with `gh release delete-asset v0.1.0 <file>`, and leave the tag and the explanation. What was downloaded cannot be recalled.

## Trying the parts on a computer

`packaging/linux.sh` builds the `.deb`, with the libraries of that computer. `packaging/try-linux.sh <package> debian:13 ubuntu:26.04` installs it in containers (`DOCKER=podman` also works). `packaging/release.py notes` writes the sums and the notes of a folder that already has the files. `packaging/draft.sh` talks to GitHub: do not run it by hand.

## Third-party licenses

`packaging/licenses.py <target> <file>` gathers the licenses of what each program contains, from `Cargo.lock`, and fails if one is missing or is not in its list. Some crates do not carry their text: it is in `packaging/licenses/`, with its origin in `sources.json`. After adding a dependency, run it for the five systems:

```sh
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc; do
    packaging/licenses.py $target /tmp/$target.txt
done
```
