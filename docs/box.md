# A box: an agent that sees only its own project

A koppi is not a wall: a program in it can read all projects and use all logins. `koppi box` runs one command, such as an
agent, in a small container of its own. The web is open, and
all that is yours is closed until you say yes. It starts in about a second.

```sh
cd ~/dev/shop && koppi box -- claude
```

| In the box | |
|---|---|
| The user | `agent`, with `sudo` without a password. What it installs is gone at the end |
| The project of the directory | at its own path, to read and write. `/w` leads there too |
| Other projects that it may see | at their own paths. `/p` is `~/dev` |
| The home | an own one for each project, which stays (`~/.local/state/koppi/box`) |
| The rules and skills of the agents | to read |
| The model of Claude, Codex or agy, through `tokenhub run` | yes |
| `podman` | an own one, with the network of the box |
| `mailbox`, `web3` | what the rights name, see below |
| The images of the clipboard, with `wl-paste` | yes, to paste a screenshot. No text |
| `git` with the GitHub repository of the project | yes, without a login in the box |
| The web (443 and 80) | yes |
| All else: other ports, the home network, the tailnet, `pass`, tokens, SSH, the podman of the computer, other sessions | no |

## The rights of a directory

`~/.config/koppi/rights` says what each directory below `~/dev` gets. A section is for all below it too.

```toml
[shop]
pass = ["shop/stripe", "shop/mail/*"]  # these keys of pass
token = ["cloudflare/me"]              # these accounts of tokenhub
repo = ["me/shop-docs"]                # GitHub repositories besides its own
see = ["perkelelabs/web-kit"]          # other projects, to read
change = ["shop-docs"]                 # other projects, to read and write, with their repositories
mail = ["me@example.org"]               # reads this account with mailbox; "*" is all
web = ["none", "me@example.org"]       # web3: a browser without logins, or this profile
file = ["/home/me/.config/shop/key"]   # files of the computer, to read with koppi ask file
net = ["example.org:8443"]             # besides the web. With "none" only what is named here
give = ["name"]                        # own kinds, see below
runtime = ["vm"]                       # a virtual machine, see below. Without it: ["podman"]
```

No box sees this file. `~/.config/koppi` can be a git repository of its own. A file that is not there is read from
`~/dev/agents/koppi`, the place before. `see` and `change` work from the next start, all others
at once. A mistake in the file is an error, and the box does not start.

`~/.config/koppi/gives` adds kinds, one on a line: `name = command {}`, where `{}` is the word after the name. No shell
reads it.

## As the default

`koppi box --default -- <command>` is for scripts that always want a box, such as the `c`, `x` and `a` of the user. It runs the
command as it is when this is a box already, when `KOPPI_NO_BOX` is set, and in a directory that cannot have a box (the home,
`~/dev`, or a place outside of the home), which it says. All else that fails is an error: it never leaves a box out in silence.

- `--resume <id>` finds a conversation that began outside of a box when it belongs to the project. Those of Codex are in
  `~/.codex/sessions/koppi/<project>`, and those of agy go to the ones outside as the box ends.
- The hooks of `agentleman` work: it runs outside with `AGENTLEMAN_BOX_PID` and `AGENTLEMAN_BOX_ARGS`, the process of the box and its
  command. No other program of outside gets hooks.

## Mail and the browser

`mailbox` and `web3` in a box are requests to the ones outside, where the logins stay. Files go along with the request and the
answer: no path of the box is used outside.

- `mailbox`: `accounts`, `search`, `read`, `attachment`, `fetch-code`, `drafts` and `calendar` with the right `mail`. `send` and a change of
  the calendar ask the user each time, with all that get it.
- `web3`: the web and the page, with the right `web`. Each box has a browser of its own, which ends with it and sees no files of the
  computer. No `cookies`, `attach`, uploads or `file:`.
- `web` opens more than `net`: the browser reaches the internet and the networks of the computer. What the box has read can go out
  through it, and a profile acts as the user.

## The clipboard

The terminal pastes text into a box by itself. An image is another thing: the agent takes it from the clipboard with `wl-paste`,
which in a box is a request to the one outside. It gives only images, never text, which could be a copied password. A program in
the box can ask at any time, not only when the user pastes, so each image that a box gets is in the log as `clipboard`.

## Podman

The one in the box is without root, and its images stay in the home of the box. Its containers have the network of the box, so a
build downloads only from what `net` names. There are no limits of memory (cgroups) for them and no own network.

## A virtual machine

A container has the kernel of the host, and a hole in that kernel is a way out. For code that nobody knows, a box can be a
virtual machine with a kernel of its own: `runtime = ["vm"]` in the rights, or once `koppi box --vm -- claude` (`--podman` for the
other way). All else is the same: `/w`, `/p`, the rights, the questions, the log and the limits.

```sh
sudo substrate/kvm.sh    # once, on the host: the user of the koppis may open /dev/kvm
vm/build.sh              # once, in the koppi: libkrun and its kernel -> ~/.local/share/koppi/vm (amd64 only)
```

- The machine runs in the container of the box, so a hole in the machine leads only there. Without `/dev/kvm` the box does not
  start: it never becomes a container in silence.
- It has no network card. One port of vsock leads to the socket of the box, and nothing else goes out.
- The files are those of the container, over virtio-fs: what a box may only read stays so. Many small files are slower than in a
  container. `/tmp` is in memory. A Unix socket of the host does not work through it.
- It can use up to 16 processors and half of the memory of the host, and gives back the memory that it does not use.
- Root in the machine has no more capabilities than in a container and cannot change `/proc/sys` or `/sys`, so that the log stays
  complete. Even without the log, the limits and logins are outside.

On a computer with a systemd session, a box runs in `app.slice` and not in `user.slice`, where podman puts containers: when
builds fill the processors, a machine there needs 45 seconds to open, and in `app.slice` two.

It is [libkrun](https://github.com/containers/libkrun) 2, which podman and others use too. Compared with Firecracker it shares
directories, needs no image of a disk and no network of the host.

## A question

What the file does not have, the box can ask for. The command waits for the answer.

```sh
pass shop/other                      # in the box
tokenhub lease google/me --print-token
koppi ask net example.org
koppi ask repo me/other
koppi ask file /home/me/.config/shop/key
koppi ask run './sign.sh && xdg-open out.xpi'
```

- `run` runs one command on the computer, in the directory of the project, and gives back what it says. It is for what a box cannot do,
  such as to sign with a key or to install into the browser: the key stays outside. It is asked each time. The command can use
  files that the box wrote, so a yes trusts these too.
- A question stays for 30 minutes, also when the command that asked is gone. The same command again gets the answer.

```sh
koppi asks                # outside: the questions that wait
koppi allow               # shows each one in words and takes y or n
koppi allow 1             # a secret: this time. An address or a repository: until the box ends
koppi allow 1 --always    # and write it to the rights
koppi deny 1
```

In [pytty](https://github.com/perkelelabs/pytty) the questions are cards in the conversation of the agent, in the browser and on
the phone, and its bar shows and gives rights.

### For another program

The command that `koppi box` runs outside has `TYTTYY_CONTROL=<path>` in its environment, the Unix socket of this one box. It takes
one line of JSON and gives one back. `tyttyy` 1.7 carries the lines from another machine.

| `do` | Has | Answer |
|---|---|---|
| `state` | `known`, the `is` of the last answer; `wait`, up to 20000 ms for another one | `is`, `project`, `repo`, `questions` (`number`, `kind`, `what`), `rights` (`right`, `what`, `always`), `wrong` (a mistake in the file) |
| `answer` | `number`, `yes`, `always` | `done` |
| `give` | `right`, `what`, `always`. `see` and `change` only with `always` | `done` |
| `kill` | | `done` |

A mistake is `{"error": "..."}`. The box itself cannot reach this socket.

## Logins

A token of GitHub is for all repositories of the user, so a box never gets one. Its git talks to a port in the box. Outside,
the request is read, and only git requests for a repository that the box may use get the login. The repository of
the project is the `origin` in `.git/config`, which the box cannot change. `gh` and the API of GitHub do not work.

A key of `pass` or another token does go into the box when the rights name it.

## The log

All that a box does is in `~/.local/state/koppi/log/<project>/<start>-<box>.jsonl`, one JSON line for each event. It is written
outside, so the box cannot change it.

```sh
koppi log [<project>] [--follow]
koppi boxes
koppi kill <box>|all
```

| Event | |
|---|---|
| `exec` | each program that starts, with its arguments, directory, and whether it is root |
| `said`, `call` | what the model says and which tools it calls, from its own answers |
| `connect`, `git`, `refused` | addresses and repositories |
| `clipboard` | an image of the clipboard, or the list of its types, that the box got |
| `question`, `secret` | what the box asked for and got. Not the secret itself |
| `start`, `end`, `stopped` | |

The first process of the box holds each program until the log has it. `sudo` cannot kill or debug that process, and the
box ends with it. A box also ends when its log cannot be written.

`~/.config/koppi/stops` has the limits. A box that goes over one is killed at once, before the program starts:

```toml
refused = 100       # closed addresses and repositories in a minute
secrets = 30        # in a minute
sent = 1G           # to the internet, in all, without the model
call = *rm -rf /p*  # a program or a call of the model like this. * is any text. Can be there many times
```

These are the defaults, without a `call`. A `call` finds accidents: a program can do the same with other words. What holds is
that the rest is closed.

## What it does not do

- What a project says to run runs with all rights when *you* run it outside: a `Makefile`, `.envrc`, or
  `.claude/settings.local.json`. Only `.git/config` and `.git/hooks` are read-only, so `git config` and `git remote add` do
  not work in a box.
- The web is a way out for what the box has read, and so is the model. For code that nobody knows, close it: `net = ["none"]`.
- The log has the command lines, with any secret in them. Only the user can read it, and nothing deletes it.
- The log does not have the files that a program reads. Changes are in git and in the versions of `osmosis`.
- A box has the login of its own agent. The one of Codex is a token for some hours that the box can read, and its talk with the
  model is encrypted: the log has no `said` and `call` of it.
- A box of a linked git worktree can write to the whole repository of it, but not to its settings and hooks.
