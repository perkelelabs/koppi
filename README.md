# koppi

Its name was peti until 2026-12-26. A machine that exists keeps the old name in its container (`peti-<name>`), its paths and
its image, and `~/.config/peti` still works.

One big Ubuntu container that is used like a computer. Agents and shells live there and not on
the laptop: pytty and the phone only show them. A koppi is a recipe plus your home, so it can be
made again at any time and on any host.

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
- The koppi has the network of its host: a server on `localhost:3000` is on the host too.
- A swap ends all programs. Agents continue with their `--resume`. The old container stays as
  `peti-<name>-old`, as a way back.
- A koppi is not a wall. A program in it can do what you can do on the host. `koppi box` runs a command, such as an
  agent, that sees only its own project ([docs/box.md](docs/box.md)).

## Web

pytty in the koppi serves its web page and talks to your other pyttys, and `tyttyy listen` gives them
the sessions. Both come with the recipe ([docs/recipe.md](docs/recipe.md)) and answer only the devices of
your Tailscale user. `substrate/serve.sh`, once on the host, brings them to the tailnet. Never put them behind
Funnel.

## Copies from the laptop

- `sync/setup.sh`, `sync/peti-sync`: two-way sync of `~/dev` and of the conversations of Claude,
  Codex and agy, with Syncthing over the tailnet. Left out: builds, what git ignores (not `.env`),
  programs for one CPU, since the computers can differ, and
  old projects (`~/.config/peti-sync/old`; `peti-sync add <project>` takes one in, and so does
  a Claude session in it). Replaced and deleted files stay in `~/.local/state/peti-sync/versions`
  for 30 days. Work on one project on one computer at a time: two at once make
  `*.sync-conflict-*` copies, which `peti-sync status` lists.
  The conversations of agy are SQLite databases, so Syncthing never touches them: `peti-sync agy`
  makes whole copies (the backup function of SQLite) when a conversation changes, takes the longer one of two when agy does
  not have it open, and merges the rows of the list of conversations.
  `peti-sync move` moves the agents of a pytty tab: it ends them on one side, waits until the other
  side has the project and the conversation, and says which command continues them there. pytty runs it
  (`move_command = ["peti-sync", "move"]` in `[[hosts]]`) when a tab is dropped on a machine. All that
  can fail comes before the agents end, and after a late failure they continue where they were.
- `sync/push.sh`: git projects, one way, without what git ignores.
- `sync/histories.sh`: conversations of the agents, without logins.

## Development

`./build.sh check` runs the tests in a container, `./build.sh install` installs to `~/.local/bin`.

License: GPL-2.0-or-later.
