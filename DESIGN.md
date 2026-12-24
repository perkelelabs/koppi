# How peti is built

A peti is one big, long-lived Ubuntu container that is used like a computer. Agents live in
it, `apt install` stays in it, and it can move between hosts. KISS: no recipes, no Nix, no
traits, no apt traps.

## Parts

| Part | What it is | What it does not know |
|---|---|---|
| substrate | any Linux with ssh and podman | everything else |
| peti | the Ubuntu container and the small CLI that makes, saves and moves it | pytty |
| tyttyy | keeps sessions alive inside the peti | that it is in a container |
| pytty | windows, spaces, tabs | how a peti is made |
| web version of pytty | the same windows in a browser, for the phone too | how a peti is made |

## Decisions

- Home is not in the image: it is a directory of the host, mounted at the same path.
- Move = stop, `podman commit`, copy the image, start. Processes do not move; agents
  continue with `--resume`.
- `peti connect <name>` runs `tyttyy serve` in the peti wherever it is. pytty uses it as
  the `transport` of a `[[hosts]]` entry, so its config survives a move.
- The peti gets the podman socket of the substrate user, who owns nothing else there.
- Each machine has its own spaces, and spaces are priority lists. pytty lists the machines
  above the spaces, and a new tab starts on the machine on screen (pytty ADR 0037).
- The web page is reachable in the tailnet only, never through Funnel, and checks the
  Tailscale user.

## Not done

Shared spaces and seen state between machines, notifications, and a check of the machines list of pytty
on macOS (the code is there for Linux and Windows).
