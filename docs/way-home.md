# From a koppi to your own computer

`ssh laptop` in a koppi, when the laptop has no open port, is often behind another network, and its tailnet asks for an approval in
the browser each time:

```sh
way-home/setup.sh main koppi-host    # on the laptop: the koppi, and the ssh host of its substrate
```

- The laptop keeps one ssh connection to the substrate (`koppi-way-home.service`), and comes back by itself after a break or a sleep.
- Over it goes a Unix socket in the home of the substrate, `~/.local/state/koppi/home/ssh.sock`, which leads to an `sshd` of the user on
  the laptop. systemd starts one for each session. Nothing listens on the network.
- That `sshd` takes one key only. It is made in the koppi and stays there. It is no root: `sudo` asks as always.
- Whoever can use the koppi can now use the laptop as you. An isolated agent (`koppi --`) cannot: it has neither the socket nor the key.

```sh
systemctl --user disable --now koppi-way-home.service koppi-way-home-ssh.socket    # to end it
```
