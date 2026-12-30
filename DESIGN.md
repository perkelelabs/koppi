# How koppi is built

Koppi isolates an agent (docs/isolation.md). The rest of this text is about the machines, which move to pata.

- **Always a container.** The directory says what is in it: a project, `~/dev` or the whole home. An agent never runs
  without one just because of the place where it started.
- **What decides over koppis is never in one**, also not in one with the whole home: a program there could say yes to itself.
  A mount alone is not enough, because the directory above it can be renamed and another one can take its place, which is the one
  that koppi outside reads. The directory of a mount cannot be renamed, so each one on the way is a mount too.
- **An own image**, without users and services, so that koppi needs no machine and no recipe of one.

A koppi is one big Ubuntu container that is used like a computer. It is a recipe plus a home:
agents live in it, and it is made again from its recipe regularly. KISS: the recipe is a
Containerfile. No Nix, no traits, no apt traps.

## Parts

| Part | What it is | What it does not know |
|---|---|---|
| substrate | any Linux with ssh and podman | everything else |
| koppi | the Ubuntu container and its recipe, and the small CLI that makes it, checks it and swaps it | pytty |
| tyttyy | keeps sessions alive inside the koppi | that it is in a container |
| pytty | windows, spaces, tabs, and the same in a browser | how a koppi is made |

## Decisions

- Home is not in the image: it is a directory of the host, mounted at the same path.
- **A koppi is a recipe plus a home** (docs/recipe.md). This replaces "no recipes", with
  `podman commit` as the way to keep and move the installed system. A container that only grows
  becomes a mess of `curl | bash` and `apt install` that nobody can describe, and it cannot go to a
  computer with another CPU. `apt install` in a koppi is still allowed, and `koppi diff` shows it, but only the
  recipe stays. So `save` and `move` are gone: on another host, `koppi new` makes the same koppi.
- The base is public and the layer of a user is a directory of their own, because it names private
  programs. Both are plain Containerfiles.
- All is from signed package sources or has a checksum. Agents do not update themselves.
- Programs are never in the home, because the home is the same on computers with different CPUs.
  `~/.local/bin` in a koppi is a volume of the container that hides the one of the home, since the
  settings of agents name that path.
- A new koppi is checked with an empty home and no network before the swap, so that the test
  cannot answer for the live one or change its files.
- A swap ends the programs, so it happens only on request or when no session works. It runs as a
  unit on the host, because a broken connection must not leave the koppi stopped.
- The koppi sees `/run` of the host, read-only, for the socket of tailscaled. A mount of only
  `/run/tailscale` breaks with each restart of tailscaled, which makes that directory again.
- `koppi connect <name>` runs `tyttyy serve` in the koppi wherever it is. pytty uses it as
  the `transport` of a `[[hosts]]` entry, so its config survives a change of the host.
- The koppi gets the podman socket of the substrate user, who owns nothing else there.
- Each machine has its own spaces, and spaces are priority lists. pytty lists the machines
  above the spaces, and a new tab starts on the machine on screen (pytty ADR 0037).
- The web page is a part of pytty, which runs in the koppi without a window. It is reachable in the
  tailnet only, never through Funnel, and checks the Tailscale user.

## Not done

A registry for images (they go over ssh), notifications, and a check of the machines list of pytty
on macOS (the code is there for Linux and Windows).
