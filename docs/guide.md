# Guide: agents that live on another computer

This guide goes from nothing to this setup: your shells and coding agents run on a computer that is
always on, and the laptop, another computer and the phone only show them. You can close the laptop,
and the agent works on. Each step works without the steps after it, so you can stop where you have
enough.

| Part | What it does | Needed |
|---|---|---|
| [koppi](https://github.com/perkelelabs/koppi) | One big Ubuntu container that you use like a computer | yes |
| [tyttyy](https://github.com/perkelelabs/tyttyy) | Keeps terminal sessions alive in the koppi when nobody looks | yes |
| [pytty](https://github.com/perkelelabs/pytty) | The terminal app, and the same in a browser | one of them |
| [git-home](https://github.com/perkelelabs/git-home) | A private git server with a copy of all your projects | no |
| [agent-status](https://github.com/perkelelabs/agent-status) | A status line in Claude Code, agy and Codex | no |

```
 laptop: pytty ───────── ssh ─────┐
                                  ├──> host ──> koppi "main" ──> tyttyy ──> claude, codex, zsh ...
 phone or any browser ─ tailnet ──┘
```

## What you need

- **A laptop with Linux** and podman. `koppi` runs on Linux only. The machines list of pytty is on
  Linux only so far too. On a Mac or on Windows, do the setup on the host itself (step 1b), and use the
  browser (step 4).
- **A host**: any Linux (x86-64 or arm64) that is always on, such as a virtual machine or an old computer. 4 cores, 16 GB of
  memory and 100 GB of disk are a good start.
- **[Tailscale](https://tailscale.com)** on the laptop, the phone and the host, for the browser and the
  sync. pytty alone needs only ssh.

You can also try all of this with no host: leave out the host in step 2, and the koppi runs on the laptop.

## 1. The host

The host needs podman, a user, and an ssh key of yours. **The user must have the same name, the same
uid (`id -u`, often 1000) and the same home path as on the laptop**: an image can then go from one to
the other, and paths in the conversations of agents stay right.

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

Log in to the host, and do step 2 there with no host name (`koppi new main`). For step 4 the host also
needs ssh to itself.

## 2. The koppi

On the laptop:

```sh
git clone https://github.com/perkelelabs/koppi
git clone https://github.com/perkelelabs/tyttyy
koppi/build.sh install                      # -> ~/.local/bin/koppi
tyttyy/scripts/build.sh install-static     # -> ~/.local/bin/tyttyy

koppi new main my-host                      # builds the image there: about half an hour
koppi shell main
```

Both builds run in containers, so you need no Rust. The first build of tyttyy also makes its build
image, which takes a while. `~/.local/bin` must be in your `PATH`.

You are now in the koppi. It is an Ubuntu computer of yours, with `claude` and `codex`. Start them once
and log in. `sudo apt install` works, but it lasts only until the next rebuild: what you want to keep goes in
your own layer of the recipe ([recipe.md](recipe.md)).

Log in again in the koppi. Do not copy the login files of the agents from the laptop: their tokens are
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

Then **Preferences > Machines > Add Machine**: the name is `main`, and the command is `koppi connect main`.
The sidebar shows the machine above the spaces. Click it, and each new tab starts in the koppi.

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

pytty can also run in the koppi without a window. It then serves the same tabs as a web page, and your
other pyttys show them too. The recipe has the service, and your own layer brings the program
([recipe.md](recipe.md), "pytty and tyttyy as services"). In `~/.config/pytty/config.toml` of the koppi:

```toml
[web]
enabled = true

[cluster]
enabled = true
```

Bring it to your tailnet, once, in the folder of koppi:

```sh
ssh my-host 'sudo sh -s' < substrate/serve.sh
```

When your tailnet has no HTTPS yet, Tailscale prints a link to turn it on: open it, and run it again. The
page is at `https://my-host.<your tailnet>.ts.net`. On an iPhone, use Share > Add to Home Screen,
and it opens like an app.

**The page is a shell on your host.** Only the devices of your Tailscale user get in,
and when `~/.config/tyttyy/devices` exists in the koppi, only those that it lists. Never put it
behind Tailscale Funnel or another public address.

## 5. The same projects on both sides (optional)

Without this step, clone your projects in the koppi and work there. With it, `~/dev` and the
conversations of Claude, Codex and agy are the same on the laptop and on the host. osmosis does the
work, over the ssh connection of koppi.

It syncs `~/dev` only, and it changes files on both sides. **Have a backup of `~/dev` first.** The recipe
puts `osmosis` into the koppi. On the laptop:

```sh
(cd ../osmosis && scripts/build.sh && scripts/install-sync.sh)   # runs from now on
sync/setup.sh my-host                                           # the conversations of agy, and moves
osmosis status                                                   # what needs you
```

- What git ignores and build folders stay out, but `.env` files are synced. Projects that must stay on the
  laptop go to `~/.config/osmosis/left-out`, one path below `~/dev` on each line.
- Work on different files or branches on both sides comes together. When both change the same file, the
  project stops, nothing is written, and a notification says so: `osmosis sync --use here` or `--use there`.
- What a sync replaces stays for 30 days: `osmosis undo <project>`.

Now you can also **move an agent while you talk to it**. In Preferences > Machines > main, set
**Move command** to `koppi-sync move`. Then drag a tab from this computer onto `main` in the sidebar. The agent
ends here and continues the same conversation there.

## 6. A git server of your own (optional)

git-home copies all your projects to a private Forgejo every ten minutes, also those that are not on
GitHub. It needs **a machine of its own**, not the host of the koppi: it takes the name `git` in the
tailnet. Its [README](https://github.com/perkelelabs/git-home) has the steps.

## 7. A status line for the agents (optional)

Build it in your own layer of the recipe, so that it is there after a rebuild:

```dockerfile
FROM docker.io/library/rust:1-bookworm AS status
RUN cargo install --locked --root /out --git https://github.com/perkelelabs/agent-status --rev <commit>
# and after your FROM ${KOPPI_BASE}:
COPY --from=status /out/bin/ /usr/local/bin/
```

Then `agent-status install` in the koppi, once.

It shows the project, the branch, the model and how much of the context and of your limits is used.

## Every day

```sh
koppi list                                  # where they are, and if they run
koppi shell main                            # a shell with no pytty
koppi diff main                             # what you installed and the recipe does not have
koppi rebuild main                          # a new koppi from the recipe, when no session works
koppi back main                             # the one from before
```

- **The home is on the host, not in the koppi.** Make backups of the home as of any computer.
- A swap ends the programs. Start the agents again with `claude --resume`.
- The network is that of the host: a server on `localhost:3000` in the koppi is there on the host too.
- `podman` in the koppi starts containers next to it, on the host.
- A koppi is not a wall. An agent in it can do all that your user can do on the host, so do not keep
  other important things there.

## When something does not work

| What you see | What to do |
|---|---|
| The machine is `offline` in pytty | Run `koppi connect main` in a terminal. It prints the reason, or waits when all is well (Ctrl+C) |
| `not a usable user (root?)` | The ssh user is root. Use your own user |
| The new koppi is bad | `koppi back main` |
| The koppi is gone after a restart of the host | `sudo loginctl enable-linger $USER` on the host |
| The page does not open | `koppi run main -- journalctl --user -u pytty`, and `tailscale serve status` on the host |
