# The recipe of a machine

This is for the machines of `koppi new`, which move to pata. The image in which agents run is in [image.md](image.md).

A koppi is a recipe plus a home. All that is installed comes from the recipe, and all that is yours
(projects, conversations, logins, settings) is in the home. So a koppi can be made again at any time,
on any host, for amd64 and arm64, and nothing is lost but the programs that run.

## Two layers

1. **The base**, `image/` in this repository: Ubuntu with development tools, Claude Code, Codex and
   tyttyy, and the services of a koppi. It is in the `koppi` program.
2. **Your own layer** (optional): a directory with a `Containerfile`, best a git repository.
   `koppi` finds it at `~/.config/koppi/recipe` (a link is fine) or in `KOPPI_RECIPE`.

```sh
mkdir -p ~/koppi-recipe ~/.config/koppi && ln -s ~/koppi-recipe ~/.config/koppi/recipe
```

```dockerfile
ARG KOPPI_BASE
FROM ${KOPPI_BASE}
RUN apt-get update && apt-get install -y gh just && apt-get clean
RUN echo 'gh --version' >> /usr/local/lib/koppi/checks
```

The rules:

- `KOPPI_BASE` is the base for your user. `KOPPI_USER`, `KOPPI_UID`, `KOPPI_HOME` and `KOPPI_DAY` are there too, when you
  write `ARG` for them.
- Programs go to `/usr/local/bin`, never to the home: the home can be the same on computers with
  different CPUs. In the koppi, `~/.local/bin` is a directory of the container with links to
  `/usr/local/bin`, because hooks and settings often name that path.
- A new home gets the files of `/etc/skel`.
- `/usr/local/lib/koppi/checks` has a command on each line that must work in a new koppi before it is
  trusted. Add yours.
- Services of the user go to `/etc/systemd/user` (`systemctl --global enable`). Those in the home do not start.
- A download that no package source signs goes into a `pins` file with a version and a checksum:
  `COPY pins /tmp/pins` and `RUN /usr/local/lib/koppi/fetch /tmp/pins <name> <file>`.
  `image/update-pins image/pins ~/koppi-recipe/pins` writes the newest versions.
- An executable file `prepare` runs on your computer before each build. It can make what git does not have,
  such as archives of private sources.
- No secrets: everybody who has the image can read them.

## Rebuild

```sh
koppi diff main                # what you installed by hand: put it in the recipe, or let it go
koppi rebuild main             # build, check, and swap when no session works
koppi rebuild main --swap      # swap now; takes the image that an earlier rebuild made ready
koppi back main                # the koppi from before the swap; again: the new one
```

The koppi works on while the new image is built and checked. The check starts a koppi from it with an
empty home and no network: systemd must be up with no failed unit, tyttyy must answer, and each line
of `checks` must work. Then `koppi` lists the sessions. A session **works** when its agent reports
`working`, or, without a report, when something else than a shell is in the foreground. An
agent that is idle or waits for you does not work. A swap ends all sessions; agents
continue with `--resume`. When the sessions cannot be read, only `--swap` swaps.

The swap runs on the host to its end, also when your connection breaks. When the new koppi does not start,
the old one comes back. The container from before the last swap stays as `koppi-<name>-old`.

Packages are those of the day of the build. `substrate/koppi-rebuild.timer` builds each week without a swap.

## Another host, another CPU

`koppi new <name> <host>` builds the recipe there. To build it somewhere else:

```sh
koppi image build --machine --arch arm64 my-mac          # a host with podman or docker
koppi image send my-arm-host --from my-mac     # podman save, ssh, podman load: no registry
koppi new main my-arm-host                     # finds the image and does not build
koppi image export koppi.tar.zst --arch arm64 --from my-mac
```

`export` writes the files of the system as one archive, for a virtual machine such as that of the
iPhone app, and `koppi.tar.zst.json` with `format`, `arch`, `recipe`, `user`, `uid`, `home`,
`size_unpacked` and `sha256`. The image is for the user of the computer where you run `koppi`. A build for
another CPU than that of the host needs emulation there, and is slow.

## pytty and tyttyy as services

- `tyttyy-listen.service` starts when the tyttyy of the recipe has `listen`.
- `pytty.service` starts when `/usr/local/lib/pytty/bin/pytty-headless` is there. Your layer brings it:
  the whole folder `build/headless` that `just web build` of pytty makes, for the CPU of the image.
  Settings are in `~/.config/pytty/config.toml`: `[web]` and `[cluster]` are off without it.

Both ask tailscaled of the host who a visitor is, through `/run/tailscale/tailscaled.sock`, and both
listen on 127.0.0.1. `substrate/serve.sh`, once on the host, brings them to the tailnet.
