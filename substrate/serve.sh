#!/bin/sh
# Brings the pytty and the sessions of a koppi to your tailnet. Run it once on the host, with the
# right to change Tailscale: ssh <host> 'sudo sh -s' < substrate/serve.sh
# Without HTTPS in the tailnet, the first line prints a link to turn it on.
set -eu
tailscale serve --bg --https=443 http://127.0.0.1:9090                       # the web page of pytty
for port in 9091 9092; do                               # the other pyttys, and tyttyy
  tailscale serve --bg --tcp="$port" --proxy-protocol=2 "tcp://127.0.0.1:$port"
done
