# The image of a koppi

`koppi -- <command>` runs in an image with development tools, Claude Code and Codex. It has no user, no services and no
secrets: koppi makes the user `agent` at each start, and what is yours comes from outside. Its systemd runs only in a koppi with
`systemd = true`.

```sh
koppi image build        # Ubuntu, the tools and the agents, and then your own layer
```

A koppi takes the newest image of this command. Where there is none, it takes that of a machine (docs/recipe.md), as before.
A koppi that runs keeps the image that it began with.

Rust is in it, the newest of the day of the build, with clippy and rustfmt. What `rustup` adds in a koppi, such as a target or
another version, is gone when the koppi ends: put what you always need into your own layer.

## Your own layer

A directory with a `Containerfile`, best a git repository: `~/.config/koppi/image` (a link is fine) or `KOPPI_IMAGE`.

```dockerfile
ARG KOPPI_BASE
FROM ${KOPPI_BASE}
RUN apt-get update && apt-get install -y gh just && apt-get clean
COPY pins /tmp/pins
RUN /usr/local/lib/koppi/fetch /tmp/pins agy /tmp/agy.tar.gz && ...
```

- Programs go to `/usr/local/bin`. `~/.local/bin` in a koppi leads there, because hooks and settings often name that path.
- `pass`, `tokenhub`, `mailbox`, `web3`, `agentleman`, `wl-paste` and `wl-copy` need not be in it: koppi brings its own, which ask outside.
- A download that no package source signs goes into a `pins` file with a version and a checksum. `fetch` checks it, and
  `image/update-pins <file>` writes the newest versions.
- An executable file `prepare` runs on your computer before each build, to make what git does not have.
- No secrets: everybody who has the image can read them.
