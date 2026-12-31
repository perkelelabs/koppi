# A koppi: an agent that sees only its own project

`koppi -- <command>` runs one command, such as an agent, in a small container of its own: a koppi. The web is open, and
all that is yours is closed until you say yes. It starts in about a second.

```sh
cd ~/dev/shop && koppi -- claude
```

The directory where it starts says what it sees. It is a container in each case:

| Started in | Sees |
|---|---|
| a project, such as `~/dev/shop` | the project, and what its `koppi.toml` names |
| a directory of projects, such as `~/dev/company` | all projects in it, to read and write, see below |
| `~/dev` | all projects, to read and write |
| `~` | the whole home, to read and write |
| a directory with settings such as `~/.config`, or one outside of the home | it does not start |

Its host name is the machine and the path, such as `x-dev-shop`, and `KOPPI` is set in it.

The `/tmp` of a koppi is its own, but one directory in it is also on the computer, at the same path: `/tmp/<host name>`, such as
`/tmp/x-dev-shop`, and `KOPPI_TMP` names it. It is for what goes between the two without being in the project: a script that you
run, a screenshot, an output. All koppis of the project share it, only your user can open it, and it stays when the koppi ends,
until the computer cleans its `/tmp`. In a machine of koppi it is in
`~/.local/state/koppi/tmp`, and the path in `/tmp` is a link to it, because podman runs outside of the machine. The agent can change what is in it at any time, as with the files of the project.
The rest of this text is about a project. [The image](image.md) is the same for all.

| In the koppi | |
|---|---|
| The user | `agent`, with `sudo` without a password. What it installs is gone at the end |
| The project of the directory | at its own path, to read and write. `/w` leads there too |
| Other projects that it may see | at their own paths. `/p` is `~/dev` |
| The home | an own one for each project, which stays (`~/.local/state/koppi/homes`) |
| The rules and skills of the agents | to read |
| The model of Claude, Codex or agy, through `tokenhub run` | yes |
| `podman` | an own one, with the network of the koppi |
| `mailbox`, `web3` | what `koppi.toml` names, see below |
| MCP servers of the computer, with `koppi mcp` | those that take part, with the rights in `koppi.toml` |
| The images of the clipboard, with `wl-paste` | yes, to paste a screenshot. No text |
| Text into the clipboard, with `wl-copy` | with `clipboard = true` in `koppi.toml` |
| `git` with the GitHub repository of the project | yes, without a login in the koppi |
| The web (443 and 80) | yes |
| All else: other ports, the home network, the tailnet, `pass`, tokens, SSH, the podman of the computer, other sessions | no |

## koppi.toml

What a koppi may use without a question is in `koppi.toml`, in the directory of the project. Koppi makes the file when it is
not there, and most projects need nothing in it.

```toml
passwords = ["shop/stripe", "shop/mail/*"]  # these keys of pass
files = ["~/.config/shop/key"]              # files of the computer, to read with koppi ask file
read = ["~/dev/web-kit"]                    # other projects, to read
write = ["~/dev/shop-docs"]                 # other projects, to read and write, with their repositories
logins = ["cloudflare/me"]                  # these accounts of tokenhub
repos = ["me/shop-docs"]                    # GitHub repositories besides its own
mail = ["me@example.org"]                   # reads this account with mailbox; "*" is all
browser = ["none", "me@example.org"]        # web3: a browser without logins, or this profile
mcp = ["shop/orders:read"]                  # a right of the MCP server shop, see below
hosts = ["example.org:8443"]                # besides the web
commands = ["./build.sh install"]           # these run outside, in the directory of the project
internet = false                            # closes the web: only the hosts are open
clipboard = true                            # puts text into the clipboard with wl-copy
vm = true                                   # a virtual machine, see below
systemd = true                              # services, see below
```

- `~/.config/koppi/koppi.toml` counts for all koppis of this computer, also those of `~/dev` and the home.
- A file in a directory above counts too, such as `~/dev/company/koppi.toml` for all projects in `~/dev/company`. The lists
  add up. For `internet`, `clipboard`, `vm` and `systemd` the nearest file wins.
- The koppi of a project sees its file and cannot change it. It does not see `~/.config/koppi/koppi.toml`: `koppi rights` in it
  shows what counts now, of all files and of what you said yes to.
- A file that koppi did not write counts only after you saw it, such as one that came with a repository or that you changed by
  hand: the next `koppi` in a terminal shows what is new, and asks. Until then it gives nothing, but `internet = false`,
  `clipboard = false`, `vm = true` and `systemd = false` work at once. What you said yes to is in `~/.local/state/koppi/approved`.
- "Always" as the answer to a question writes the line, without another question.
- git does not show the file: koppi adds it to `.git/info/exclude`. It can have names of secrets, so think before you add it with
  `git add -f`. A `git pull` that changes it works only outside of the koppi.
- `read`, `write`, `vm` and `systemd` work from the next start, all others at once. A mistake in the file is an error, and the koppi does
  not start.

## A directory of projects

A directory such as `~/dev/company`, whose own repository has no remote, can have projects in it, up to three levels down. A
koppi that starts there works in all of them:

- `git push` works to the GitHub repositories of the projects. The next `koppi` in a terminal shows the new ones and asks once,
  because an agent can make a project with any address.
- What the `koppi.toml` of each project gives counts too, after your yes to that file. `internet = false`, `clipboard = false`,
  `systemd = false` and `vm = true` of one close it for all, and `clipboard = true`, `systemd = true` and `commands` do not count: name a command from here, such as `shop/build.sh install`.
- The settings and hooks of their repositories and their `koppi.toml` are only to read. Those of a project that the agent makes are
  so from the next start.
- "Always" writes to the `koppi.toml` of the directory, which is for all projects in it.

## All projects, or the whole home

A koppi of `~/dev` or the home has the same programs, web, questions and log as another one. **The agent
can read and change all files there**, in the home also your keys and logins. Koppi warns about it at the start.

- Not in it, also not to read: the answers, the log and the sockets of koppi (`~/.local/state/koppi`), and the terminals of `tyttyy`,
  where a program could type `koppi allow`. `~/.config/koppi` is there to read. The directories on the way to them cannot be
  renamed.
- `~/.local/bin` leads to the programs of the image. Those of the computer are neither seen nor changed.
- A socket in the home that a program outside listens on when the koppi starts is closed. One that comes later is not.
- "Always" there writes to `~/.config/koppi/dev.toml` or `home.toml`, which count only for a koppi of `~/dev` or the home. A line
  in `~/dev/koppi.toml` is for all projects, so only you write it.
- It has no repository of its own, so `git push` asks: `koppi ask repo <owner>/<name>`.
- What it changes can run outside later, with all rights: `.zshrc`, a systemd unit, a git hook, a script. This cannot be closed
  while the home is there to write.

## As the default

`koppi --default -- <command>` is for scripts that always want a koppi, such as the `c`, `x` and `a` of the user. It runs the
command as it is when this is a koppi already, when `NO_KOPPI` is set, and in a place outside of the home or a directory of
settings such as `~/.config`, which it says. All else that fails is an error: it never leaves a koppi out in silence.

- `--resume <id>` finds a conversation that began outside of a koppi when it belongs to the project. Those of Codex are in
  `~/.codex/sessions/koppi/<project>`, and those of agy go to the ones outside as the koppi ends.
- The hooks of `agentleman` work: it runs outside with `AGENTLEMAN_KOPPI_PID` and `AGENTLEMAN_KOPPI_ARGS`, the process of the koppi and its
  command. No other program of outside gets hooks.

## Mail and the browser

`mailbox` and `web3` in a koppi are requests to the ones outside, where the logins stay. Files go along with the request and the
answer: no path of the koppi is used outside.

- `mailbox`: `accounts`, `search`, `read`, `attachment`, `fetch-code`, `drafts` and `calendar` with `mail`. `send` and a change of
  the calendar ask the user each time, with all that get it.
- `web3`: the web and the page, with `browser`. Each koppi has a browser of its own, which ends with it and sees no files of the
  computer. No `cookies`, `attach`, uploads or `file:`.
- `browser` opens more than `hosts`: the browser reaches the internet and the networks of the computer. What the koppi has read can go out
  through it, and a profile acts as the user.

## MCP servers

A program outside can hold logins and data for many koppis and give each one only its part. It listens on
`$XDG_RUNTIME_DIR/mcpd/<name>.sock` and speaks MCP, one JSON message on a line. `koppi mcp <name>` in a koppi is that server on stdin
and stdout, for a command line or for the settings of an agent.

- The first line that the server gets is from koppi and not from the agent:
  `{"method":"caller","params":{"project":"company/shop","grants":["orders:read"]}}`. Later ones like it count for nothing.
- `mcp = ["shop/orders:read"]` gives `orders:read` of the server `shop`. **What it means is for the server**, which has to refuse all else:
  each koppi can connect to each server in that directory, also without a right. `*` at the end is all that begins so.
- `koppi ask mcp shop/orders:read -- <why>` asks the user. A new right counts from the next connection.
- The static programs in `~/.local/share/mcpd/bin` are in each koppi: the command lines of these servers.
- The log has each connection as `mcp`, and not what goes through it.
- A server can let the user approve what an agent asked for, on the computer. The judge never answers a command with `approve` or
  `mcpd` in it, or in a script that it names. This is for the plain cases: read what you allow with `koppi allow`.

## The clipboard

The terminal pastes text into a koppi by itself. An image is another thing: the agent takes it from the clipboard with `wl-paste`,
which in a koppi is a request to the one outside. It gives only images, never text, which could be a copied password. A program in
the koppi can ask at any time, not only when the user pastes, so each image that a koppi gets is in the log as `clipboard`.

With `clipboard = true` the koppi can also put text into the clipboard: `wl-copy some words`, or `wl-copy < file`. To have it in
all koppis of a computer, write the line to `~/.config/koppi/koppi.toml`; a project closes it with `clipboard = false`. The koppi can
do this at any time and what was in the clipboard is gone, so look at what you paste into a shell. It is only plain text of up to 1 MB, without
control characters, which could end a paste in a terminal and type the rest. The log has the size as `copy`, not the text.

## Podman

The one in the koppi is without root, and its images stay in the home of the koppi. Its containers have the network of the koppi, so a
build downloads only from what the koppi may reach. There are no limits of memory (cgroups) for them and no own network.

## With systemd

With `systemd = true` in `koppi.toml`, or once `koppi --systemd -- claude`, the first process of the koppi is systemd, as on a
computer. The agent can do all there: `sudo apt install postgresql` starts the database, and `systemctl`, `systemctl --user`,
timers, `journalctl` and the limits of a service (`MemoryMax`) work. It needs an image that `koppi image build` made with this version.

- What the koppi sees and reaches is the same as without it: the network, git, secrets, questions and the limits are outside.
- **There is no `exec` in the log.** What Claude says and calls is there, with its own commands, but not what a script
  starts, and nothing of the commands of Codex. The start says so, and a file that you did not approve cannot turn it on.
- The agent comes with `podman exec` into the container that runs. When it ends, the container ends within about a second, with all services.
- Services get the proxy of the koppi from `/etc/systemd/system.conf.d/koppi.conf`, so they reach the web too. What is installed is gone
  at the end, as in each koppi.
- The root of the koppi has no `CAP_SYS_ADMIN`: with it, the agent could mount again, to write, what is only there to read. So `mount` and
  `hostname` do not work, and systemd leaves out `PrivateTmp`, `ProtectSystem` and the like of a service **without saying so**.
- `vm = true` in a file wins over it.

**One koppi for all agents of a directory.** The next `koppi` in the same directory brings its agent into the one that runs, so they
share services, `localhost` and what is installed. It ends with its last agent.

- Each agent has its own terminal and exit code, and its questions come into its own conversation. A question whose agent is gone shows
  in all of them.
- **The agents are not apart from each other**: each can read the logins of the others and end them. Codex uses the login of the
  first running agent that brought one, agy that of the home, and Claude its own.
- What you allow "until this koppi ends", the limits and `koppi kill`, also the one in pytty, are for all agents of it.
- An agent that comes later does not find a conversation of Codex or agy that began outside of the koppi (`--resume`).
- A change of `read`, `write` or of the projects counts when all agents ended. An agent that comes in between is told so.
- When a terminal closes, its agent ends, but what it started in the background goes on until the koppi ends.

## A virtual machine

A container has the kernel of the host, and a hole in that kernel is a way out. For code that nobody knows, a koppi can be a
virtual machine with a kernel of its own: `vm = true` in `koppi.toml`, or once `koppi --vm -- claude` (`--podman` for the
other way). All else is the same: `/w`, `/p`, the rights, the questions, the log and the limits.

```sh
sudo substrate/kvm.sh    # once, on the host: the user of the koppis may open /dev/kvm
vm/build.sh              # once, in the koppi: libkrun and its kernel -> ~/.local/share/koppi/vm (amd64 only)
```

- The machine runs in the container of the koppi, so a hole in the machine leads only there. Without `/dev/kvm` the koppi does not
  start: it never becomes a container in silence.
- It has no network card. One port of vsock leads to the socket of the koppi, and nothing else goes out.
- The files are those of the container, over virtio-fs: what a koppi may only read stays so. Many small files are slower than in a
  container. `/tmp` is in memory, except `KOPPI_TMP`. A Unix socket of the host does not work through it.
- It can use up to 16 processors and half of the memory of the host, and gives back the memory that it does not use.
- Root in the machine has no more capabilities than in a container and cannot change `/proc/sys` or `/sys`, so that the log stays
  complete. Even without the log, the limits and logins are outside.

On a computer with a systemd session, a koppi runs in `app.slice` and not in `user.slice`, where podman puts containers: when
builds fill the processors, a machine there needs 45 seconds to open, and in `app.slice` two.

It is [libkrun](https://github.com/containers/libkrun) 2, which podman and others use too. Compared with Firecracker it shares
directories, needs no image of a disk and no network of the host.

## A question

What the file does not have, the koppi can ask for. The command waits for the answer.

```sh
pass shop/other                      # in the koppi
tokenhub lease google/me --print-token
koppi ask net example.org
koppi ask repo me/other
koppi ask file /home/me/.config/shop/key
koppi ask run install the new version -- './sign.sh && xdg-open out.xpi'
koppi ask repo me/other -- to push the fix of the parser
koppi ask --always run install after each change -- './build.sh install'
koppi ask --session run try the parser on the real files -- 'cd test && ./try.sh "a b"'
koppi ask write ~/dev/shop-docs -- the docs change with the code
```

- The words after the last ` -- ` say why (for `run` they come before the command). They are those of the agent, and the question
  shows them, who asks, what a yes gives, and what can go wrong with it.
- `--always` proposes to allow it for good. You say so with one key, and nobody edits a file. It is for all that `koppi.toml` has as a
  list, and `clipboard`. `read` and `write` name another project, and are always for good: it is there from the next start.
- `--session` proposes to allow it until the koppi ends. You can also say so to a question without it.
- When the judge allows a proposed one, the agent goes on at once, and the question stays for you as an offer.

- `run` runs one command on the computer, in the directory of the project, and gives back what it says. The words before `--` tell
  the user why: they are those of the agent, and only the command is what runs. It is for what a koppi cannot do,
  such as to sign with a key or to install into the browser: the key stays outside. The command can use
  files that the koppi wrote, so a yes trusts these too.
- "Always" writes the command to `commands`, and from then on it runs without a question, such as an install that you want after
  each change. It counts word for word, with any reason, and each run is in the log as `outside`. Koppi keeps the files
  of the project and of its shared `/tmp` that the command names, as they are when you say always. **When one of them changes, it
  asks again** and shows what changed. The judge can allow the new one for this time. What these files use is not watched, such
  as the source that a build script builds: say always only where you trust the agent that much. A command with `cd`, quotes,
  variables or `*`, or with a program of the project that is no text, can hide its files and is only for one time.
- "Until this koppi ends" (`s`) is between one time and always, for a command, a password, a login or a file. Nothing is written
  to `koppi.toml`, and the next koppi asks again. It works for each command, also one with `cd` or quotes. When a file of the
  project that the command names changes, it asks again and shows what changed, but in such a command koppi cannot see
  all files. For an address, a repository, a mail account, a browser profile and an MCP server the plain yes is until the end already.
- A question is for the files as they were when it was asked. When one changes while it waits, it goes away and a new one comes.
- `koppi rights` outside, in the project, shows what is there for good, and `koppi rights drop <number>` takes one back at once.
- A line in the file of the computer or in a directory above is for all projects below it. A command with one of `" # , [ ] \` cannot be in
  the list: make it a script.
- A question stays for 30 minutes, also when the command that asked is gone. The same command again gets the answer.

```sh
koppi asks                # outside: the questions that wait
koppi allow               # shows each one in words and takes the answer
koppi allow 1             # a command or a secret: this time. An address or a repository: until the koppi ends
koppi allow 1 --session   # a command or a secret: until the koppi ends
koppi allow 1 --always    # and write it to koppi.toml
koppi deny 1
```

In [pytty](https://github.com/perkelelabs/pytty) the questions are cards in the conversation of the agent, in the browser and on
the phone, and its bar shows and gives rights.

### The judge

With `~/.config/koppi/judge.md` a model answers first, and you get only what it leaves to you. The file is your policy in your own
words, and a line `@~/path` names the guide that your agents read.

```markdown
@~/dev/agents/koppi.md

- Building and installing my own projects is fine, also again and again.
- Ask me before anything is published, released or deployed.
```

- It answers `net`, `repo` and `run`: yes, no with a reason for the agent, or ask the user. Passwords, logins, files, mail,
  MCP servers and profiles of the browser are always yours, and so is a command that names the settings of koppi.
- It sees the question, your policy and guide, `.git/config`, the last questions of the project, and the files of the project that
  the command names. These go to the model. It runs outside.
- The model is the one with the most quota by `tokenhub recommend`: Claude, Codex or Antigravity. When it fails, or has not
  answered in 12 seconds, the next one gets the question too, and the first answer counts. Each has 40 seconds. Without
  `tokenhub` it is the first of `claude`, `codex` and `agy` that is there.
- None of them has a tool that reaches a file, a command or the internet: `claude` runs with an empty list of tools, `codex` without
  its features for them, and `agy` with an agent that has none. With a false model that tries to run a command, `codex` 0.180 and
  `agy` refused it. Try this again when a new version changes its tools.
- No answer of any model, an unclear one, or a file that changed meanwhile: you get the question. So do you after 60 in one koppi.
- **It is a model, and it can be wrong or be fooled.** It reads what a script says, not all that the script builds or starts, and a
  yes to `run` is outside of the koppi, with your rights. Each answer is in the log as `judge`. Without the file there is no judge.
- `koppi judge` shows its last ten answers in all projects, with the reasons and what you said to those that it left to you.
  `koppi judge all` shows all of them.
- `koppi judge 'run <why> -- <command>'` shows what it would say, and runs nothing.

When a koppi ends, it also reads the lines of the log that tell of questions, refusals and missing programs, and notes what koppis
lack: a program, a right, a wrong guide, a bug, each with a fix. The next koppi says how many there are.

```sh
koppi notes               # what it found, and how often
koppi notes look          # read the newest log of this project now
koppi notes done 2        # or: all
```

### For another program

The command that `koppi` runs outside has `TYTTYY_CONTROL=<path>` in its environment, the Unix socket of this one koppi. It takes
one line of JSON and gives one back. `tyttyy` 1.7 carries the lines from another machine.

| `do` | Has | Answer |
|---|---|---|
| `state` | `known`, the `is` of the last answer; `wait`, up to 20000 ms for another one | `is`, `project`, `repo`, `questions` (`number`, `kind`, `what`, `why`, `means`, `wish`: `always`, `session`, `offer` or nothing, and `session`: whether it takes that answer), `rights` (`right`, `what`, `always`), `wrong` (a mistake in the file) |
| `answer` | `number`, `yes`, and `session` or `always` | `done` |
| `give` | `right`, `what`, `always`. `see` and `change` only with `always` | `done` |
| `kill` | | `done` |

With `systemd = true` each agent has a socket of its own with its own questions, and `agents` in the state says how many use the koppi.

A mistake is `{"error": "..."}`. The koppi itself cannot reach this socket.

## Logins

A token of GitHub is for all repositories of the user, so a koppi never gets one. Its git talks to a port in the koppi. Outside,
the request is read, and only git requests for a repository that the koppi may use get the login. The repository of
the project is the `origin` in `.git/config`, which the koppi cannot change. `gh` and the API of GitHub do not work.

A key of `pass` or another token does go into the koppi when `koppi.toml` names it.

## The log

All that a koppi does is in `~/.local/state/koppi/log/<project>/<start>-<koppi>.jsonl`, one JSON line for each event. It is written
outside, so the koppi cannot change it.

```sh
koppi log [<project>] [--follow]
koppi list
koppi kill <koppi>|all
```

| Event | |
|---|---|
| `exec` | each program that starts, with its arguments, directory, and whether it is root |
| `said`, `call` | what the model says and which tools it calls, from its own answers |
| `connect`, `git`, `refused` | addresses and repositories |
| `clipboard` | an image of the clipboard, or the list of its types, that the koppi got |
| `copy` | the size of a text that the koppi put into the clipboard |
| `judge` | what the judge said to a question, and why |
| `question`, `secret` | what the koppi asked for and got. Not the secret itself |
| `start`, `end`, `stopped` | |

Except with `systemd = true`, the first process of the koppi holds each program until the log has it. `sudo` cannot kill or debug that process, and the
koppi ends with it. A koppi also ends when its log cannot be written.

A koppi is killed when it goes over a limit: 100 closed addresses and repositories in a minute, 30 secrets in a minute, or 1 GB
to the internet, without the model.

## Limits

- What a project says to run runs with all rights when *you* run it outside: a `Makefile`, `.envrc`, or
  `.claude/settings.local.json`. Only `.git/config` and `.git/hooks` are read-only, so `git config` and `git remote add` do
  not work in a koppi.
- The web is a way out for what the koppi has read, and so is the model. For code that nobody knows, close it: `internet = false`.
- The log has the command lines, with any secret in them. Only the user can read it, and nothing deletes it.
- The log does not have the files that a program reads. Changes are in git and in the versions of `osmosis`.
- A koppi has the login of its own agent. The one of Codex is a token for some hours that the koppi can read, and its talk with the
  model is encrypted: the log has no `said` and `call` of it.
- A koppi of a linked git worktree can write to the whole repository of it, but not to its settings and hooks.
