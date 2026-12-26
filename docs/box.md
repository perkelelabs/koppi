# A box: an agent that sees only its own project

A koppi is not a wall: a program in it can read all projects and use all logins. `koppi box` runs one command, such as an
agent, in a small container of its own. It starts with everything closed, like a chat on a phone, in about a second.

```sh
cd ~/dev/shop && koppi box -- claude
```

| In the box | |
|---|---|
| The user | `agent`, with `sudo` without a password. What it installs is gone at the end |
| `/w` | the project of the directory, to read and write |
| `/p` | other projects that it may see (`~/dev` leads there too) |
| `/home/agent` | an own home for each project, which stays (`~/.local/state/koppi/box`) |
| The rules and skills of the agents | to read |
| The model, through `tokenhub run` | yes |
| `git` with the GitHub repository of the project | yes, without a login in the box |
| All else: network, tailnet, `pass`, tokens, SSH, podman, other sessions | no |

## The rights of a directory

`~/dev/agents/koppi/rights` says what each directory below `~/dev` gets. A section is for all below it too.

```toml
[shop]
pass = ["shop/stripe", "shop/mail/*"]  # these keys of pass
token = ["cloudflare/me"]              # these accounts of tokenhub
repo = ["me/shop-docs"]                # GitHub repositories besides its own
see = ["perkelelabs/web-kit"]          # other projects, to read
change = ["shop-docs"]                 # other projects, to read and write, with their repositories
net = ["*.crates.io", "example.org:8443"]  # the web (443 and 80); "*" is all of the internet
give = ["name"]                        # own kinds, see below
runtime = ["vm"]                       # a virtual machine, see below. Without it: ["podman"]
```

A box can only read this file, also in a box for `~/dev/agents`. `see` and `change` work from the next start, all others
at once. A mistake in the file is an error, and the box does not start.

`~/dev/agents/koppi/gives` adds kinds, one on a line: `name = command {}`, where `{}` is the word after the name. No shell
reads it.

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

It is [libkrun](https://github.com/containers/libkrun) 2, which podman and others use too. Compared with Firecracker it shares
directories, needs no image of a disk and no network of the host.

## A question

What the file does not have, the box can ask for. The command waits for the answer.

```sh
pass shop/other                      # in the box
tokenhub lease google/me --print-token
koppi ask net example.org
koppi ask repo me/other
```

```sh
koppi asks                # outside: the questions that wait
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
| `question`, `secret` | what the box asked for and got. Not the secret itself |
| `start`, `end`, `stopped` | |

The first process of the box holds each program until the log has it. `sudo` cannot kill or debug that process, and the
box ends with it. A box also ends when its log cannot be written.

`~/dev/agents/koppi/stops` has the limits. A box that goes over one is killed at once, before the program starts:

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
- An open address is a way out for what the box has read, and so is the model.
- The log has the command lines, with any secret in them. Only the user can read it, and nothing deletes it.
- The log does not have the files that a program reads. Changes are in git and in the versions of `osmosis`.
- Only Claude gets its login. Codex and agy do not work in a box yet.
- There is no podman in a box: that of a koppi is the one of the host.
- A linked git worktree has its repository elsewhere, so git does not work there.
