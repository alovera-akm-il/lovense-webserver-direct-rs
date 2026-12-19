# lovensectl: control the Lovense web server from a terminal or from Python

`lovensectl.py` does everything the web page does, over the server's HTTP API
([docs/API.md](../docs/API.md)). The page and the script always agree: change
something in one and the other shows it.

It needs only **Python 3.8 or newer**. There is nothing to install: it is one
file, and it uses only the standard library. Use it two ways:

- **as a command**, from a shell or a cron job: `lovensectl.py base edger 5`
- **as a library**, from your own Python: `import lovensectl`

Read this once: the commands drive devices that touch a body. Start low, and keep
`stop` in mind (see [Safety](#safety)).

## Contents

- [Quick start](#quick-start)
- [Connecting to the server](#connecting-to-the-server)
- [Safety](#safety)
- [Writing times, levels and names](#writing-times-levels-and-names)
- [Commands](#commands)
- [Using it in Python](#using-it-in-python)
- [Using it in shell scripts](#using-it-in-shell-scripts)
- [Following the Coyote console](#following-the-coyote-console)
- [Exit codes](#exit-codes)
- [Troubleshooting](#troubleshooting)
- [How it works](#how-it-works)
- [Tests](#tests)

## Quick start

The server must be running (`cargo run --release`, or the
[service](../README.md#running-as-a-service)). Then:

```sh
lovensectl.py status                         # what is going on
lovensectl.py scan                           # look for toys (they must be on, and not connected to another app)
lovensectl.py add AA:BB:CC:DD:EE:FF          # add one that was found (named as it advertises, or give a name)
lovensectl.py connect edger                  # connect it; it is stopped on connecting
lovensectl.py base edger 5                   # set its base level (5,3 sets the two motors of an Edge apart)
lovensectl.py run edger 5 30s                # 5 for 30 seconds, then it stops by itself
lovensectl.py playlist set edger --mode loop alternate:30 chase:30:+2
lovensectl.py session length 2h
lovensectl.py session start                  # every connected toy's playlist, together
lovensectl.py stop                           # stops everything, and tells you if it could not reach a toy
```

The examples write `lovensectl.py` for `scripts/lovensectl.py`. To run it from
anywhere: `ln -s "$PWD/scripts/lovensectl.py" ~/.local/bin/lovensectl.py`.

A toy can be given as its id (`edger`), its name (`Edger`), or the start of either
(`ed`). Put `--json` before or after any command to get the server's reply
instead of a sentence. `lovensectl.py COMMAND --help` explains a command, and
`lovensectl.py manual` prints this file.

## Connecting to the server

By default it talks to the server on this computer, using the port (and token,
if there is one) in `~/.config/lovense-webserver-direct/preferences.json`. To
say otherwise, use the first of these that is set:

| What | Option | Environment | Otherwise |
|---|---|---|---|
| Address | `--url http://host:4100` | `LOVENSE_URL` | the port in `preferences.json`, else `http://127.0.0.1:4100` |
| Token | `--token abc` | `LOVENSE_TOKEN` | the token in `preferences.json`, **only when no address was given** |
| Wait for each reply | `--request-timeout 15` | | 15 seconds (`scan` and `connect` allow longer) |

The token from this computer's `preferences.json` is used only for this
computer's server. If you name another address, it is **not** sent there; give
`--token` or `LOVENSE_TOKEN` for it. With a token set on the server, everything
but `/health` needs it; a wrong or missing one is exit status 2 with a message
that says so.

Anyone who can reach the server's port can drive the toys unless a token is set
(see the main README). `lovensectl.py settings set token SECRET` sets one.

## Safety

- **Stop always works as far as it can**, and says so. `stop` lists every toy
  and whether the stop **reached** it. A toy that was not connected cannot be
  stopped: it is shown as `NOT REACHED`, the exit status is 4, and a person should
  check it.
- **Nothing starts by itself.** Loading a playlist or a session, connecting a toy,
  or a toy reconnecting never starts output. Only `base`, `run`, `play` and
  `session start` do, and a reconnecting toy is stopped first by the server.
- **High levels need `--yes`.** A level above 12 (of 20) for `base` or `run` is
  refused unless you add `--yes`. Changing `bind` (who can reach the server) and
  disconnecting a toy that is running need it too. The server also clamps every
  level to the toy's `max` (`lovensectl.py max edger 8`), whatever a script sends.
- **It checks before it says it worked.** After `connect`, `disconnect`, `base`,
  `play`, `pause`, `mode` and `session start` it looks at the toy again and
  reports an error if the change did not show.
- **Ctrl-C and `kill` stop the toy** for `run --wait`. In your own scripts use
  [`safely()`](#stopping-when-a-script-ends) to get that.
- **Nothing is ever retried by itself.** If a request times out, the command
  may or may not have arrived: `lovensectl.py status` shows what is true.
- A script that just exits does **not** stop the toys. The server keeps the last
  level until something stops it.

## Writing times, levels and names

| What | Written as | Examples |
|---|---|---|
| Time | seconds, `90s`, `5m`, `1h30m`, `1.5h`, `1:30`, `1:30:00` | `30`, `90s`, `2m`, `1h30m` |
| Session length | a time, or `0` for until stopped (up to 8 hours) | `session length 2h`, `session length 0` |
| Level | a whole number 0 to 20; **one number applies to every motor**, or one for each motor | `5`, `5,3`, `5 3` |
| Item offset | added to the base level; sign optional (the API calls it `level`, and `--level` and `PATTERN:TIME:LEVEL` in `--help` mean the same) | `+3`, `-2`, `0` |
| Playlist item | `PATTERN:TIME` or `PATTERN:TIME:OFFSET` | `alternate:30`, `chase:2m:+2` |
| Pattern | its slug or its name, or the start of either | `slow-build`, `"Slow build"`, `slow` |
| Item number | from 1 (the API itself counts from 0) | `playlist remove edger 1` |

A time such as `1:30` has a colon, so in an item write it as `chase:90s` and not
`chase:1:30`.

## Commands

Options for every command, before or after it:

| Option | Does |
|---|---|
| `--url`, `--token`, `--request-timeout` | See [Connecting](#connecting-to-the-server) |
| `--json` | Print the server's reply as JSON instead of a sentence |
| `-y`, `--yes` | Allow what is otherwise refused (see [Safety](#safety)) |

### Looking

| Command | Does |
|---|---|
| `info` | The server's name, version and API version |
| `status [--full]` | Session, every toy (link, battery, signal, base, what it is being sent, playlist) and warnings. `--full` lists each playlist |
| `watch [--ticks] [--count N] [--for SECS]` | Follows the live events until Ctrl-C, or N events, or SECS seconds. With `--json`, one JSON line per event |
| `paths` | Where the server keeps its files |
| `manual` | Prints this manual |

### Toys

| Command | Does |
|---|---|
| `scan [SECS]` | Looks for toys (default 8 seconds) and lists them |
| `found` | Lists what the last scan found |
| `add ADDRESS [NAME] [--model edge\|hush\|machine]` | Adds a found toy, and **saves** it: next time the server starts, or the toy is switched on, it is found and connected by itself (see `auto`). The name defaults to the one it advertises; the model is worked out from what it offers |
| `connect TOY` | Connects, and waits for the result (up to three tries, about ten seconds). The toy is stopped on connecting |
| `disconnect TOY` | Disconnects. Refused for a toy that is running, unless `--yes` |
| `switched-off TOY` | Says a toy that lost its link, or stopped answering, has been switched off by hand, which clears its warning |
| `forget TOY` | Removes a toy from the list (it must be disconnected) |
| `rename TOY NAME` | Renames it |
| `auto TOY [on\|off]` | Whether a saved toy is connected by itself whenever it is found (at start, and when it is switched on later). With no value, shows the setting. On by default |
| `resume TOY [on\|off] [--within SECS] [--ramp SECS]` | Whether that toy carries on with its playlist by itself when its link comes back after dropping while it was playing (off by default; `on` needs `--yes`). It is told to stop first, climbs back from nothing over `--ramp` seconds (0 to 120, default 5), and only does so if the link is back within `--within` seconds (1 to 3600, default 60). Never after a Backoff, Defer or Cooldown, a Stop or a timed run. With no value, shows the setting |
| `max TOY LEVEL` | The highest level that toy will ever be sent |
| `placements` | The placements, their highest levels and which toys are there |
| `placements NAME LIMIT` | Adds or changes a placement (a level from 0 to 20); `none` as the limit removes it, if no toy uses it |
| `placement TOY [NAME]` | Where a toy is being used, which caps it: a placement's name or `none`. With no name, shows it |

### Levels

| Command | Does |
|---|---|
| `base TOY LEVELS...` | Sets the base level, which playlists add their offsets to. `base edger 5`, `base edger 5,3` |
| `run TOY LEVELS TIME [--wait]` | Runs at exact levels for a time, then the toy stops by itself, and takes the toy over from its playlist meanwhile. With `--wait` the command waits for it to finish, and Ctrl-C or `kill` stops the toy |
| `stop [TOY...]` | Stops the toys named, or all of them. Prints, per toy, whether the stop reached it. **Exit status 4** if any was not reached |

### Backoff, Defer and Cooldown

Ease toys off for a while without touching their playlists. Without `TOY` they act
on every connected toy. Pressing one that is already in effect does nothing.

| Command | Does |
|---|---|
| `backoff [TOY]` | Off for 60 s, then base until the item ends |
| `defer [TOY]` | A set amount below (or above) the current level for a while, then 30 s back. Needs `--yes` if "above" would pass level 12 |
| `cooldown [TOY]` | Down to base for a while, then 30 s back |
| `end-early [TOY]` | Ends a Backoff (after 10 s), Defer or Cooldown early. Ending a Backoff with base above 12 needs `--yes` |
| `holds` | What they are set to, and what is held |
| `holds dir above`, `holds amount 3`, `holds dur 45s`, `holds cool 120` | Changes a setting: amount 0 to 5, dur up to 2 minutes, cool 90, 120 or 180 |

### Playlists

`playlist SUBCOMMAND TOY ...`. Only `play` starts a playlist. `next`, `prev` and
`jump` move to another item, and on a playlist that is not playing they only move
the place.

| Command | Does |
|---|---|
| `playlist show TOY` | The items, and which one is playing |
| `playlist set TOY [--mode once\|loop\|shuffle] [--file F] [ITEM...]` | **Replaces** the whole list. Items are `PATTERN:TIME[:OFFSET]`. `--file` reads `{"mode": ..., "items": [{"pat", "dur", "level"}]}` or just the list of items from a JSON file (`-` for standard input) |
| `playlist clear TOY` | Empties it |
| `playlist add TOY PATTERN TIME [--level +N]` | Adds an item at the end |
| `playlist edit TOY ITEM [--time T] [--level +N]` | Changes one item |
| `playlist remove TOY ITEM` | Removes one item |
| `playlist move TOY FROM TO` | Moves an item; what is playing keeps playing |
| `playlist mode TOY once\|loop\|shuffle` | Sets how it repeats |
| `playlist jump TOY ITEM` | Plays that item |
| `playlist play\|pause\|next\|prev TOY` | Transport. Also available without the word `playlist`: `play edger` |
| `playlist save TOY NAME [--replace]` | Saves this playlist in the library |
| `playlist load TOY SLUG` | Puts a saved playlist on the toy. Starts nothing |

A pattern a toy type cannot do (for example `slow-build` on an Edge) is refused
with `unsupported_pattern`, exit status 2.

### Session

The session runs every connected toy's playlist together.

| Command | Does |
|---|---|
| `session show` | Status, length, elapsed, warnings (a playlist that ends early, a low battery) |
| `session length TIME` | `90m`, `2h`, or `0` for until stopped |
| `session start` | Starts every connected toy that has something in its playlist, and says which toys were left out |
| `session pause` | Pauses it |
| `session stop` | Stops everything; the same as `stop` |
| `session save NAME [--replace]` | Saves the session (each toy's playlist and base level) |
| `session new NAME --toy TOY --base LEVELS [--length TIME] [--placement P] [--mode M] [--replace\|--add] ITEM...` | Writes a saved session without touching any toy (below) |
| `session load SLUG` | Loads a saved session: sets playlists and base levels, starts nothing. Refused (`toy_missing`) if it needs a toy that is not connected |
| `session wait stopped\|running\|paused [--timeout S]` | Waits for the session to be in that state |

`session new` makes a session without building it on the toys first, so it can be
used while something is playing:

```sh
lovensectl.py session new evening --toy edger --base 8 --length 1h rolling:45m tease:15m:-3
lovensectl.py session new evening --add --toy hush --base 4 rolling:1h
```

Items are `PATTERN:TIME[:OFFSET]`, as for `playlist set`. Each pattern must be
listed for that toy's type. `--add` puts another toy into a saved session, or
writes that toy's part again. Without `--length` a new session runs until
stopped. Without `--placement` the toy keeps whatever placement it has when the
session is loaded. A base level above 12 needs `--yes`.

### Library

Kinds: `waveforms`, `patterns`, `playlists`, `sessions`.

| Command | Does |
|---|---|
| `library list KIND` | What is saved |
| `library show KIND SLUG [-o FILE]` | Prints one saved file (as JSON), or writes it to a file |
| `library put KIND SLUG FILE` | Creates or replaces a saved file from a JSON file (`-` for standard input) |
| `library delete KIND SLUG` | Deletes it. Refused (`in_use`) while a playlist or pattern uses it |
| `library import KIND FILE [--format F] [--name N] [--replace]` | Imports a `csv`, `funscript`, `json` or `txt` file as a waveform, or as a pattern with its waveforms. The format comes from the file's extension, the name from the file's name. An existing name is refused unless `--replace`. A pattern made from an upload never works on the machine |

### Settings

| Command | Does |
|---|---|
| `settings show` | The settings |
| `settings set KEY VALUE` | Changes one and saves it. Keys: `theme`, `libDur`, `foldOfflineMins` (minutes a toy may be offline before the page folds it away; `0` never), `stopOnStart`, `keepAwake`, `silentSecs` (seconds a connected toy may say nothing before it is reconnected; 0 is off), `escalateSecs` (seconds in all before every toy is stopped), `allowOpenAccess` (needs `--yes`), `maxTotalMb`, `maxFileMb`, `eventsFile` (where each Backoff, Defer and Cooldown is written down; empty is off), `placementFile` (where each toy's placement is kept for the audit; empty is off), `port`, `bind`, `token`. On/off keys take `on` or `off`; `bind` takes a comma list (and needs `--yes`); an empty `token` removes it. `port`, `bind`, `maxTotalMb`/`maxFileMb`, `eventsFile` and `placementFile` need a restart of the server, and it says so |

### Waiting

| Command | Does |
|---|---|
| `wait TOY STATE [--timeout S]` | Waits until a toy is `idle`, `connected`, `disconnected`, `playing`, `paused` or `stopped`. Exit status 1 if the time runs out |

## Using it in Python

The same file is the library. Put it next to your script, or on `PYTHONPATH`:

```python
import lovensectl

api = lovensectl.Client()                          # or Client("http://host:4100", token="...")
print(api.state()["session"])
```

### Stopping when a script ends

The server keeps a toy's last level if your script just stops. `safely()` is a
block that **sends a stop when it ends, however it ends**: it finishes, raises
an error, gets Ctrl-C, or is killed with SIGTERM.

```python
import lovensectl

api = lovensectl.Client()
with api.safely():                                 # stops every toy at the end
    api.base("edger", 4)
    api.run("hush2-17", 5, 20)
    api.wait_toy("hush2-17", lambda t: t["activity"] == "idle", timeout=40)
```

- If the stop **does not reach** a toy, a warning is printed to standard error
  and, when the block itself had no error, `StopNotReached` is raised. It lists the
  toys, which may still be running.
- An error in your block is never replaced by an error from the stop.
- `api.safely(["edger"])` stops only those toys. `api.safely(warn=my_function)`
  sends warnings to your function.

### Waiting for something

`wait_until(test, timeout=None)` calls `test(state)` on the current state and then
on each change the server announces, and returns the state that passed.
`wait_toy(toy_id, test, timeout)` does it for one toy. Both raise `WaitTimeout`.

```python
api.set_playlist("edger", [{"pat": "alternate", "dur": 20, "level": 0}], "once")
api.play("edger")
api.wait_toy("edger", lambda t: t["playlist"]["status"] == "stopped", timeout=60)
```

### Reading the live event stream

```python
for event in api.events():                         # Event(name, data): "state", "tick" or "notice"
    if event.name == "notice":
        print(event.data["message"])
    elif event.name == "state":
        print(event.data["session"]["status"])
```

The first event is the whole state. A stream that goes quiet for 40 seconds has
died, and `ServerUnreachable` is raised: open it again.

### Errors

| Raised | When |
|---|---|
| `ApiError` | The server answered with an error. `.code` is the stable part (`link_lost`, `unsupported_pattern`, `in_use`, ...), also `.status`, `.message`, `.extra` (for example `{"toy": "edger"}`) |
| `ServerUnreachable` | There was no answer. **Nothing is known about whether the request arrived** |
| `StopNotReached` | A stop did not reach a toy (`.toys`) |
| `WaitTimeout` | A wait ran out of time |
| `Usage`, `Refused` | A value could not be read, or the command line refused something (the library raises `Usage` from `find_toy`) |

All of them are subclasses of `LovenseError`. The codes are listed in
[docs/API.md](../docs/API.md#errors).

```python
try:
    api.base("edger", 6)
except lovensectl.ApiError as e:
    if e.code == "link_lost":
        ...                                        # the toy is not connected; it may still be running
```

### Everything the client can do

Each method returns the server's reply as parsed JSON. `toy_id` is the id
(`api.find_toy("ed")["id"]` finds it from a name or the start of one).

| Group | Methods |
|---|---|
| Reading | `info()`, `health()`, `state()`, `toys()`, `toy(id)`, `find_toy(ref)` |
| Finding toys | `scan(secs)`, `scan_results()`, `add_toy(address, name, model=None)`, `connect(id)`, `disconnect(id)`, `switched_off(id)`, `forget(id)`, `patch_toy(id, name=, max_level=, auto_connect=, placement=, resume=)` (`resume` is `{"on": True, "withinSecs": 60, "rampSecs": 5}`, any of the three) |
| Placements | `placements()`, `set_placements({name: limit})` (`None` removes one), `patch_toy(id, placement=)` (`""` for none) |
| Levels | `base(id, levels)`, `run(id, levels, secs)`, `stop(id)`, `stop_all()` |
| Holds | `press_hold(kind, id=None)`, `end_holds(id=None)`, `hold_settings()`, `set_hold_settings(...)` |
| Playlists | `playlist(id)`, `set_playlist(id, items, mode)`, `set_mode(id, mode)`, `add_item(id, pat, dur, level)`, `patch_item(id, index, dur=, level=)`, `delete_item(id, index)`, `move_item(id, from, to)`, `play(id)`, `pause(id)`, `next(id)`, `prev(id)`, `jump(id, index)`, `save_playlist(id, name, replace)` |
| Session | `session()`, `set_length(secs)`, `start_session()`, `pause_session()`, `stop_session()`, `save_session(name, replace)` |
| Library | `library(kind)`, `get(kind, slug)`, `put(kind, slug, obj)`, `delete(kind, slug)`, `import_file(kind, data, fmt, name, replace)`, `load_playlist(slug, id)`, `load_session(slug)` |
| Settings | `settings()`, `patch_settings(ui={...}, safety={...}, ...)`, `paths()` |
| Live | `events()`, `wait_until(test, timeout)`, `wait_toy(id, test, timeout)`, `safely(toys, warn)` |
| Helpers | `unreached(stop_reply)`, `toy_of(state, id)`, `parse_duration(text)`, `parse_levels(words)`, `discover()` |

Levels are one number (every motor) or a list (one per motor). Playlist indexes
in the library count from 0, as in the API. `request(method, path, body=None,
query=None, data=None)` sends anything else; paths are relative to `/api/v1`.

## Using it in shell scripts

`--json` prints the reply, so `jq` or Python can read it:

```sh
lovensectl.py --json status | jq -r '.toys[] | "\(.name) \(.link) \(.battery)"'

# run something, and make sure it is stopped however the script ends
trap 'lovensectl.py stop' EXIT
lovensectl.py base edger 4
sleep 600

# do not start a session unless every toy you need is connected
lovensectl.py wait edger connected --timeout 30 || exit 1
lovensectl.py session start

# alert when a stop does not arrive (exit status 4)
lovensectl.py stop
[ $? -eq 4 ] && notify-send "a toy was not stopped"
```

(The `trap` line is the shell's `safely`: with `trap ... EXIT` the stop is sent
even when the script fails.)

## Following the Coyote console

`coyote_bridge.py` makes a press of **Backoff, Defer or Cooldown on the Coyote
console** (the DG-LAB console, `dg-lab-websocket-rs`) press the same button on
every connected Lovense toy, so one press eases both devices off. It watches the
console's live feed, the WebSocket its page uses, and calls `POST /holds` here.

```sh
python3 scripts/coyote_bridge.py                       # console on this computer, port 4000
python3 scripts/coyote_bridge.py --coyote http://192.168.1.133:4000
python3 scripts/coyote_bridge.py --dry-run             # say what it would press, press nothing
```

`--coyote` is also `$COYOTE_URL`. The Lovense server and its token are found as
for `lovensectl.py` (`--url`, `--token`, `$LOVENSE_URL`, `$LOVENSE_TOKEN`, else
this computer's `preferences.json`). It needs nothing but Python and
`lovensectl.py` beside it, runs until stopped, and keeps trying if either side
goes away.

- **Only presses are copied, and only one way.** A channel on any box going into
  a hold, or into a stronger one, presses that button (the strongest, if several
  at once). Ending a hold early or letting it run out is not copied: each side
  keeps its own timer. Pressing on the Lovense side does nothing to the Coyote.
- **It only ever asks the toys to do less**, and the server's usual rules apply
  (a toy already held by the same or a stronger button is left as it is).
- **What is already held when it connects is not pressed**, and neither is
  anything it finds again after a reconnect: it acts only on what it sees begin.
- If no toy is connected, or the server refuses, it says so in its output and
  carries on watching.
- Each press it makes is written to the event record like any other (see
  `log.eventsFile` in `docs/API.md`).

To keep it running, a user service such as this (adjust the paths) does it:

```ini
# ~/.config/systemd/user/coyote-bridge.service
[Unit]
Description=Press the Lovense toys' Backoff, Defer and Cooldown when the Coyote's is pressed
After=network-online.target

[Service]
ExecStart=/usr/bin/python3 %h/lovense-webserver-direct-rs/scripts/coyote_bridge.py --coyote http://192.168.1.133:4000
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
```

Then `systemctl --user daemon-reload && systemctl --user enable --now coyote-bridge`.

## Exit codes

| Code | Means |
|---|---|
| 0 | Done |
| 1 | Not done, or the state did not change: a toy is not connected (`link_lost`), nothing to play (`empty`), a name is taken (`conflict`), still in use (`in_use`), a connect failed, a wait timed out |
| 2 | A bad request: a value that cannot be read or is out of range, an unknown toy or pattern, a pattern the toy cannot do, something refused without `--yes`, a missing or wrong token |
| 3 | The server could not be reached |
| 4 | A stop did not reach every toy: those toys may still be running |
| 130 | Interrupted with Ctrl-C |

Error messages go to standard error; results go to standard output.

## Troubleshooting

- **`cannot reach http://127.0.0.1:4100`** (exit 3): the server is not running, or
  is on another port. `systemctl --user status lovense-webserver-direct`, or
  `--url`. If you started it with `--port`, the script does not know: give `--url`.
- **`unauthorized`**: the server has a token. Give `--token` or `LOVENSE_TOKEN`.
- **`there is no toy called ...`**: it lists the known toys. A toy must be added
  (`scan`, then `add`) before it can be used.
- **`connect_failed`**: the toy is off, out of range, or connected to another
  app (a toy takes one connection). Switch it off and on, and try again. The
  server keeps trying in the background when it says so.
- **`link_lost`**: the toy dropped its connection and **may still be running**.
  `connect` it again, which stops it, or use its own button.
- **`open_network`**: a start was refused because the program can be reached from
  the network and has no token. Set one (`settings set token SECRET`), listen only
  on this computer (`settings set bind loopback --yes`), or accept it
  (`settings set allowOpenAccess on --yes`). Stopping is never refused.
- **`status` says `NOT ANSWERING`**: the toy's link is up but it has stopped
  replying. It is being reconnected; if it says `SWITCH IT OFF`, every toy has been
  stopped and the toy has to be switched off with its own button, after which
  `switched-off TOY` clears the warning.
- **A command timed out**: the command may have arrived. Look with `status`
  before sending it again.
- **`unsupported_pattern`**: that pattern does not work on that type of toy.
  `library show patterns SLUG` shows which toys (`toys`) it works on.

## How it works

- Plain HTTP with the standard library (`urllib` for requests, `http.client` for
  the live event stream, which is Server-Sent Events). There is no WebSocket and
  nothing to install.
- Every command is one or two requests to the API. Where a change matters
  (connect, base level, play), a second request reads the toy back before the
  command says it worked.
- The `--yes` ceiling, the toy and pattern lookup by name, and the time and level
  formats are in the script; every other rule is the server's, and a script
  cannot get around them.
- The script does not keep any state of its own.

## Tests

```sh
python3 scripts/test_lovensectl.py
```

94 tests: parsing, errors and exit codes, address and token rules, and the whole
client and command line against the real server with **simulated toys**
(`--sim`), on a free port and in a temporary settings folder. The server tests
use `target/release/lovense-webserver-direct`, else `target/debug/...`, else
`$LOVENSE_BIN`, and are skipped with a message if there is none: run `cargo build`
first. No Bluetooth and none of your settings are touched.

`python3 scripts/test_coyote_bridge.py` tests the bridge: how it reads the
console's messages, and then the bridge itself against a stand-in for the console
and the real server with simulated toys.

These scripts have been tested against simulated toys only. The server
underneath them has driven real toys.

The systemd installer scripts are in [`service/`](service/) and described in the
[main README](../README.md#running-as-a-service).
