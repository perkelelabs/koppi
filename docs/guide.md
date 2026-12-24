# Guide: agents that live on another computer

This guide goes from nothing to this setup: your shells and coding agents run on a computer that is
always on, and the laptop, another computer and the phone only show them. You can close the laptop,
and the agent works on. Each step works without the steps after it, so you can stop where you have
enough.

| Part | What it does | Needed |
|---|---|---|
| [peti](https://github.com/perkelelabs/peti) | One big Ubuntu container that you use like a computer | yes |
| [tyttyy](https://github.com/perkelelabs/tyttyy) | Keeps terminal sessions alive in the peti when nobody looks | yes |
| [pytty](https://github.com/perkelelabs/pytty) | The terminal app, and `pytty-web`, the same in a browser | one of them |
| [git-home](https://github.com/perkelelabs/git-home) | A private git server with a copy of all your projects | no |
| [agent-status](https://github.com/perkelelabs/agent-status) | A status line in Claude Code, agy and Codex | no |

```
 laptop: pytty ───────── ssh ─────┐
                                  ├──> host ──> peti "main" ──> tyttyy ──> claude, codex, zsh ...
 phone or any browser ─ tailnet ──┘
```

## What you need

- **A laptop with Linux** and podman. `peti` runs on Linux only. The machines list of pytty is on
  Linux only so far too. On a Mac or on Windows, do the setup on the host itself (step 1b), and use the
  browser (step 4).
- **A host**: any x86-64 Linux that is always on, such as a virtual machine or an old computer. 4 cores, 16 GB of
  memory and 100 GB of disk are a good start.
- **[Tailscale](https://tailscale.com)** on the laptop, the phone and the host, for the browser and the
  sync. pytty alone needs only ssh.

You can also try all of this with no host: leave out the host in step 2, and the peti runs on the laptop.

## 1. The host

The host needs podman, a user, and an ssh key of yours. **The user must have the same name, the same
uid (`id -u`, often 1000) and the same home path as on the laptop**: a peti can then move between them,
and paths in the conversations of agents stay right.

On Ubuntu or Debian:

```sh
ssh my-host
sudo apt install podman uidmap passt rsync git python3
sudo loginctl enable-linger $USER          # your services run when you are not logged in
curl -fsSL https://tailscale.com/install.sh | sh && sudo tailscale up
```

On Proxmox, `substrate/user-data.yaml` and `substrate/create-proxmox.sh` make a small virtual machine
with all of this. Their first lines say what to fill in.

`my-host` is a name from your `~/.ssh/config`. `ssh my-host true` must work without a question.

### 1b. Without a Linux laptop

Log in to the host, and do step 2 there with no host name (`peti new main`). For step 4 the host also
needs ssh to itself.

## 2. The peti

On the laptop:

```sh
git clone https://github.com/perkelelabs/peti
git clone https://github.com/perkelelabs/tyttyy
peti/build.sh install                      # -> ~/.local/bin/peti
tyttyy/scripts/build.sh install-static     # -> ~/.local/bin/tyttyy
ssh my-host mkdir -p .local/bin && scp ~/.local/bin/tyttyy my-host:.local/bin/

peti new main my-host                      # the first one builds an image, some minutes
peti shell main
```

Both builds run in containers, so you need no Rust. The first build of tyttyy also makes its build
image, which takes a while. `~/.local/bin` must be in your `PATH`.

You are now in the peti. It is an Ubuntu computer of yours: `sudo apt install` works and stays. Install
your agents and log in to them here, for example:

```sh
curl -fsSL https://claude.ai/install.sh | bash
claude
```

Log in again in the peti. Do not copy the login files of the agents from the laptop: their tokens are
renewed all the time, and two copies log each other out.

## 3. pytty on the laptop

Take the package of the newest build (you need [gh](https://cli.github.com) and a login to GitHub):

```sh
gh run download -R perkelelabs/pytty -n pytty-linux-flatpak-x64 -D pytty-package
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user --bundle pytty-package/*.flatpak
```

Packages for arm64 and for Fedora (`rpm`) and Ubuntu 26.04 (`deb`) are there with the same kind of name.
To build it yourself: `just install` in the pytty repository
([building](https://github.com/perkelelabs/pytty/blob/main/docs/building.md)).

Then **Preferences > Machines > Add Machine**: the name is `main`, and the command is `peti connect main`.
The sidebar shows the machine above the spaces. Click it, and each new tab starts in the peti.

How to think about it: **a machine has spaces, a space has tabs.** The sidebar shows the spaces of the
machine on screen, and the agents of the space on screen.

| Keys | |
|---|---|
| Ctrl+F, then Space | Go to the agent that needs you most, on any machine |
| Ctrl+F, then A | The next agent |
| Ctrl+F, then M | The next machine |
| Ctrl+Shift+Z, Ctrl+Shift+X | Your previous and next message in the conversation of an agent |

The symbol of an agent: `×` needs you, `!` failed, `✓` finished and you did not see it yet, `●` works, `○`
idle. Claude Code reports this by itself. Other agents can report it with a hook
([user guide](https://github.com/perkelelabs/pytty/blob/main/docs/user-guide.md)). Click the word
`grouped` above the agents to get the ones that need you first.

Close pytty or the laptop when you like. The programs go on, and pytty finds them again.

## 4. The browser and the phone

Build the page on the laptop. The first build takes a quarter of an hour or more (it needs [just](https://just.systems) 1.42 or later and the `docker`
command, which the package `podman-docker` gives):

```sh
git clone https://github.com/perkelelabs/pytty
cd pytty && just web build                 # -> build/web
```

Tell the host who you are. The login is the one that `tailscale whois $(tailscale ip -4)` shows on
your laptop as the name of the user:

```sh
ssh my-host 'mkdir -p ~/.config/peti && echo "PETI_OWNER=you@example.com" > ~/.config/peti/hub.env'
```

Then, in the folder of peti:

```sh
substrate/deploy.sh ../pytty/build/web main my-host
```

The script uses `sudo tailscale serve` on the host, so sudo must work there without a password. When
your tailnet has no HTTPS yet, Tailscale prints a link to turn it on: open it, and run the script again.

The page is at `https://my-host.<your tailnet>.ts.net`. On a computer it looks like pytty. On an iPhone,
use Share > Add to Home Screen, and it opens like an app:

- Swipe left or right to go to the next terminal.
- `+` starts a new agent, and the box with a plus starts a new shell. The agent is `claude`; for another
  one, add the line `PETI_AGENT=<command>` to `hub.env` and run the script again.
- `▲ me` goes back to your previous message: good when the agent wrote a lot and you forgot the question.
- A tap opens a link. A link to `http://127.0.0.1:<port>/`, a server that an agent started, also
  opens: it goes through the host.

**The page is a shell on your host.** Only your Tailscale login gets in, and all others get an error.
Never put it behind Tailscale Funnel or another public address.

## 5. The same projects on both sides (optional)

Without this step, clone your projects in the peti and work there. With it, `~/dev` and the
conversations of Claude, Codex and agy are the same on the laptop and on the host. Syncthing does the
work, inside the tailnet.

It syncs `~/dev` only, and it changes files on both sides. **Have a backup of `~/dev` first.** Both
computers need the package `syncthing`. In the folder of peti:

```sh
sync/setup.sh start my-host                # the first sync: the laptop sends
peti-sync status                           # wait until there are no files left to get
sync/setup.sh finish my-host               # from now on both sides send
```

- What git ignores and build folders stay out, but `.env` files are synced.
- Work on one project on one side at a time. Two at once make `*.sync-conflict-*` files, and
  `peti-sync status` lists them.
- Replaced and deleted files stay in `~/.local/state/peti-sync/versions` for 30 days.

Now you can also **move an agent while you talk to it**. In Preferences > Machines > main, set
**Move command** to `peti-sync move`. Then drag a tab from this computer onto `main` in the sidebar. The agent
ends here and continues the same conversation there.

## 6. A git server of your own (optional)

git-home copies all your projects to a private Forgejo every ten minutes, also those that are not on
GitHub. It needs **a machine of its own**, not the host of the peti: it takes the name `git` in the
tailnet. Its [README](https://github.com/perkelelabs/git-home) has the steps.

## 7. A status line for the agents (optional)

In the peti, with Rust (`rustup default stable` once):

```sh
git clone https://github.com/perkelelabs/agent-status && agent-status/install.sh
```

It shows the project, the branch, the model and how much of the context and of your limits is used.

## Every day

```sh
peti list                                  # where they are, and if they run
peti shell main                            # a shell with no pytty
peti save main                             # after you installed something large
peti move main other-host                  # the whole computer to another host
```

- **The home is on the host, not in the peti.** `peti save` and `peti move` take the installed system.
  Make backups of the home as of any computer.
- `peti move` ends the programs. Start the agents again with `claude --resume`.
- The network is that of the host: a server on `localhost:3000` in the peti is there on the host too.
- `podman` in the peti starts containers next to it, on the host.
- A peti is not a wall. An agent in it can do all that your user can do on the host, so do not keep
  other important things there.

## When something does not work

| What you see | What to do |
|---|---|
| The machine is `offline` in pytty | Run `peti connect main` in a terminal. It prints the reason, or waits when all is well (Ctrl+C) |
| `not a usable user (root?)` | The ssh user is root. Use your own user |
| `the user must be the same on both hosts` | The name, uid or home path differs (step 1) |
| `tyttyy` is not found | It is not in `~/.local/bin` on the host (step 2) |
| The peti is gone after a restart of the host | `sudo loginctl enable-linger $USER` on the host |
| The page gives 403 | `PETI_OWNER` is not your Tailscale login. Correct `hub.env` and run `deploy.sh` again |
| The page does not open at all | `peti run main -- journalctl --user -u pytty-web`, and `tailscale serve status` on the host |
| The New Agent button opens only a shell | The agent is not installed in the peti, or `PETI_AGENT` is wrong |
