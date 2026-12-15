# lovense-webserver-direct
A webserver for  lovense toys but controlled direcly over bluetooth bypassing lovesense app


## Docs

- [HTTP API for scripts](docs/API.md)
- [Design](docs/DESIGN.md), with an interactive mockup: open `mockups/console.html` in a browser
- [Controlling a Lovense Edge 2 over Bluetooth LE](docs/edge2.md)
- [Lovense Bluetooth LE protocol research](docs/protocol-research.md)

## Running

```sh
cargo run --release                 # Bluetooth, on the first adapter
cargo run --release -- --adapter hci0   # or an adapter's address
cargo run --release -- --sim        # two simulated toys, no hardware
cargo test                          # unit tests, and the whole program over HTTP with simulated toys
```

Then open <http://localhost:4100/>. Everything is saved in
`~/.config/lovense-webserver-direct/` (see [docs/DESIGN.md](docs/DESIGN.md)).
**There is no password**: with `wifi` in `bind` (the default), anyone on the
network can drive the toys. Set a `token` in `preferences.json` or change `bind`
to `["127.0.0.1"]` if that is not what you want.

Stop (the button, or `Esc`) is always on screen. On `Ctrl-C` or `SIGTERM` every
toy that can be reached is told to stop before the program exits.
