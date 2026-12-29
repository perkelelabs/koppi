# koppi

Koppi isolates a program, such as a coding agent, in a container that sees only its project. All else that is yours is closed
until you say yes.

```sh
koppi image build             # once: the image with the tools and the agents
cd ~/dev/shop && koppi -- claude
koppi list                    # the koppis that run
koppi asks; koppi allow       # what they ask for
```

[docs/box.md](docs/box.md) says what a koppi sees, how it asks and what it does not protect, and [docs/image.md](docs/image.md)
how to add your own programs.

# Machines

Koppi also makes the machine in which all this runs: one big Ubuntu container that is used like a computer. **This part moves to
pata**, and its commands stay until then. In the rest of this text, "a koppi" is such a machine. Agents and shells live there and
not on the laptop: pytty and the phone only show them. It is a recipe plus your home, so it can be made again at any time and on
any host.

## Parts

- **koppi**: a podman container with systemd, `apt`, your home and your agents. All that is installed
  comes from a recipe: the base here, and your own layer on it ([docs/recipe.md](docs/recipe.md)).
- **substrate**: the host of koppis. Any Linux with ssh, podman and the same user (name, uid,
  home path). `substrate/` makes a thin VM for it on Proxmox.
- [pytty](https://github.com/perkelelabs/pytty) runs in the koppi too, without a window, and gives the
  phone and any browser the same tabs.
- [tyttyy](https://github.com/perkelelabs/tyttyy) in the koppi keeps the sessions alive.

## From nothing

You need a computer with podman, and a Linux host that you reach with ssh, with podman and a user of
the same name. It can also be the same computer: leave `my-host` out.

```sh
git clone https://github.com/perkelelabs/koppi && koppi/build.sh install     # -> ~/.local/bin/koppi
git clone https://github.com/perkelelabs/tyttyy && tyttyy/scripts/build.sh install-static
koppi new main my-host        # builds the image on the host, which takes a while
koppi shell main              # claude and codex are there: log in
```

Then [pytty](https://github.com/perkelelabs/pytty) shows it (below), and a browser (Web).
**[docs/guide.md](docs/guide.md) is the long version**, with the host, the phone, the sync and what to do
when something does not work.

[agent-status](https://github.com/perkelelabs/agent-status) is a status line for the agents.
[git-home](https://github.com/perkelelabs/git-home) keeps a copy of all your git projects.

## Use

```sh
koppi new main my-host        # the first one builds the image, a few minutes
koppi shell main              # a login shell
koppi diff main               # what you installed by hand and the recipe does not have
koppi rebuild main            # a new one from the recipe; swaps when no session works
koppi back main               # the one from before the swap
koppi list
```

In pytty: Preferences > Machines > Add Machine, name `main`, command `koppi connect main`. The
koppi is then in the machines list of the sidebar, with its own spaces. In the config file:

```toml
[[hosts]]
name = "main"
transport = ["koppi", "connect", "main"]
```

## What to know

- **The home is not in the image.** It is a directory of the host, at the same path inside.
- **`apt install` works, but only the recipe stays.** A rebuild drops the rest, and `koppi diff`
  shows it before. `~/.local/bin` belongs to the container as well.
- **Services in `~/.config/systemd/user` do not start in a koppi**: they belong to the computer
  whose home it is. Services of a koppi go to `/etc/systemd/user` inside it.
- `podman` inside is that of the host: containers run next to the koppi, not in it.
- USB devices of the host are at `/dev/serial/by-id/` and `/dev/bus/usb/`, and all others in `/run/koppi-dev/`.
  [ubik](https://github.com/perkelelabs/ubik) brings those of your laptop there. For `podman --device` leave out
  `--group-add keep-groups`: it does not work from a koppi, and is not needed.
- The koppi has the network of its host: a server on `localhost:3000` is on the host too.
- A swap ends all programs. Agents continue with their `--resume`. The old container stays as
  `koppi-<name>-old`, as a way back.
- A koppi is not a wall. A program in it can do what you can do on the host. `koppi -- <command>` runs one, such as an
  agent, that sees only its own project ([docs/box.md](docs/box.md)).
- `ssh <your laptop>` works in a koppi through a connection that the laptop keeps open
  ([docs/way-home.md](docs/way-home.md)).

## Web

pytty in the koppi serves its web page and talks to your other pyttys, and `tyttyy listen` gives them
the sessions. Both come with the recipe ([docs/recipe.md](docs/recipe.md)) and answer only the devices of
your Tailscale user. `substrate/serve.sh`, once on the host, brings them to the tailnet. Never put them behind
Funnel.

## Copies from the laptop

- [osmosis](../osmosis/docs/sync.md) keeps `~/dev` and the conversations of Claude, Codex and agy the same on
  both sides, within seconds. Left out: builds, what git ignores (not `.env`), and old projects
  (`~/.config/osmosis/left-out`; `koppi-sync add <project>` takes one in, and so does a Claude session in it).
  `osmosis status` says what needs a person.
- `sync/setup.sh`, `sync/koppi-sync`: what osmosis does not know about the agents and the browser profiles of web3.
  The conversations of agy are SQLite databases, so osmosis never touches them: `koppi-sync agy`
  makes whole copies (the backup function of SQLite) when a conversation changes, takes the longer one of two when agy does
  not have it open, and merges the rows of the list of conversations. A replaced one stays in
  `~/.local/state/koppi-sync/versions` only when it has something that the new one does not.
  `koppi-sync move` moves the agents of a pytty tab: it ends them on one side, syncs the project
  and the conversation, and says which command continues them there. pytty runs it
  (`move_command = ["koppi-sync", "move"]` in `[[hosts]]`) when a tab is dropped on a machine. All that
  can fail comes before the agents end, and after a late failure they continue where they were.
- `sync/push.sh`: git projects, one way, without what git ignores.
- `sync/histories.sh`: conversations of the agents, without logins.

## Development

`./build.sh check` runs the tests in a container, `./build.sh install` installs to `~/.local/bin`.

License: GPL-2.0-or-later.
