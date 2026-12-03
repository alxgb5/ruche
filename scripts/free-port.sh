#!/usr/bin/env bash
# Prints a TCP port that is free on the loopback now: the kernel chooses it. A number drawn at
# random can be in use, which made the checks that start Ruche fail from time to time.
exec python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
