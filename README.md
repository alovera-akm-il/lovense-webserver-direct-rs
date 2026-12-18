# lovense-webserver-direct
A webserver for  lovense toys but controlled direcly over bluetooth bypassing lovesense app


## Docs

- [HTTP API for scripts](docs/API.md)
- [`lovensectl.py`: control everything from a terminal or from Python](scripts/README.md)
- [Design](docs/DESIGN.md), with an interactive mockup: open `mockups/console.html` in a browser
- [Controlling a Lovense Edge 2 over Bluetooth LE](docs/edge2.md)
- [Controlling a Lovense Mini Sex Machine over Bluetooth LE](docs/mini-sex-machine.md)
- [Lovense Bluetooth LE protocol research](docs/protocol-research.md)

## Running

```sh
cargo run --release                 # Bluetooth, on the first adapter
cargo run --release -- --adapter hci0   # or an adapter's address
cargo run --release -- --sim        # two simulated toys, no hardware
cargo test                          # unit tests, and the whole program over HTTP with simulated toys
```

Then open <http://localhost:4100/>. A toy you add is **saved**: next time, the
program finds it again by itself whenever it is switched on and in range, connects
it and tells it to stop (switch that off per toy with `auto TOY off`, or in the
toy's edit dialog). Everything is saved in
`~/.config/lovense-webserver-direct/` (see [docs/DESIGN.md](docs/DESIGN.md)).
It listens on **every network interface** (`0.0.0.0`, port 4100), so the page is
also at `http://<this computer's address>:4100/` from other devices; the address is
printed when it starts. **There is no password**: anyone on the network can drive
the toys. Set a `token` (in the page's Settings under Access token, or
`lovensectl.py settings set token SECRET`); the page then asks for it in a sign-in
dialog, and can remember it on that device. Or listen only
on this computer with `--bind loopback` (or `"bind": ["127.0.0.1"]` in
`preferences.json`), if that is not what you want.

**Placement limits** cap a toy by where it is being used, and warn about
playlist items that ask for more; see
[docs/API.md](docs/API.md#placement-limits).

**Backoff, Defer and Cooldown** ease every toy off for a while without touching its
playlist, from the page or `lovensectl.py`; see
[docs/API.md](docs/API.md#backoff-defer-and-cooldown).

## Running as a service

A systemd **user** service keeps it running, starts it at login (or at boot), and
restarts it 5 seconds after a crash. Nothing needs root.

```sh
scripts/service/install.sh                 # builds, installs to ~/.local/bin, enables and starts it
scripts/service/install.sh --adapter hci0  # pick a Bluetooth adapter
scripts/service/install.sh --linger        # also start at boot, without logging in
scripts/service/install.sh --dry-run       # show what would be done, change nothing
scripts/service/install.sh -- --bind 127.0.0.1   # anything after -- goes to the program
scripts/service/uninstall.sh               # remove it; your settings and saved files are kept
scripts/service/test_service.sh            # test the scripts against a fake systemctl
```

Run `install.sh` again after pulling changes to update. Settings stay in
`~/.config/lovense-webserver-direct/` and logs in `~/.logs/lovense-webserver-direct/`
(they rotate, and never take more than 100 MB in all).
`systemctl --user status lovense-webserver-direct` and
`journalctl --user -u lovense-webserver-direct -f` show how it is doing. The
installer warns if another `lovense*` service is running, because a toy takes one
Bluetooth connection at a time and two programs would fight over it.

## Controlling it from a terminal or a script

[`scripts/lovensectl.py`](scripts/README.md) does everything the page does, over
HTTP, with nothing to install but Python 3.8 or newer. It is also a Python library.

```sh
scripts/lovensectl.py status
scripts/lovensectl.py base edger 5
scripts/lovensectl.py playlist set edger --mode loop alternate:30 chase:30:+2
scripts/lovensectl.py session start
scripts/lovensectl.py stop              # exit status 4 if a stop did not reach a toy
python3 scripts/test_lovensectl.py      # tests it against the real server with simulated toys
```

```python
import lovensectl
api = lovensectl.Client()
with api.safely():                      # a stop is sent when the block ends, however it ends
    api.run("edger", 5, 30)
```

Stop (the button, or `Esc`) is always on screen. On `Ctrl-C` or `SIGTERM` every
toy that can be reached is told to stop before the program exits.
