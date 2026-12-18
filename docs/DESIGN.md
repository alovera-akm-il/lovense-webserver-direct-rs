# Lovense console: design

A web console for Lovense toys, driven directly over Bluetooth by one Rust
program, with no Lovense app. It follows the structure and look of
`dg-lab-websocket-rs`. The interactive mockup (the page started from it) is
[mockups/console.html](../mockups/console.html); open it in a browser.

```text
Browser <--http/ws--> this program <--Bluetooth (BlueZ, hci0)--> toys
                                 \--Wi-Fi--> ESP32 relay --BLE--> toys     (phase 2)
```

Background: [protocol research](protocol-research.md), [Edge 2 test notes](edge2.md), [Mini Sex Machine test notes](mini-sex-machine.md). For scripts: [HTTP API](API.md).

## Words used

| Term | Meaning |
|---|---|
| **Waveform** | One curve of amplitude (0–100 %) over time, 10 samples a second, looping |
| **Pattern** | One or two waveforms, each with its own speed and strength, and the list of toy types it works on. A second curve is for the Edge 2's second motor |
| **Playlist** | An ordered list of patterns for **one toy**, each with a duration and a level offset; played once, looped or shuffled |
| **Session** | Every toy's playlist and base levels, plus a length |

**Level sent to a motor** = `waveform(t) % × clamp(base + item offset, 0, max)`,
rounded to 0–20. `base` is per motor, `max` is per toy.

## Toy types

| Type | Outputs | Default limit | Sent as |
|---|---|---|---|
| Edge 2 (`edge`) | Two motors | 20 | `Vibrate1:n;`, `Vibrate2:n;` |
| Hush 2 (`hush`) | One motor | 20 | `Vibrate:n;` |
| Mini Sex Machine (`machine`) | Thrust speed | 8, changing at most 2 levels a second | `Vibrate:n;` ([accepted on a real one](mini-sex-machine.md), movement not observed) |

A pattern can only be added to the playlist of a toy type it lists. A new or
uploaded pattern never lists the machine: the person ticks it. The rate limit
applies while playing; a stop is immediate. These limits are proposals.

## Screens

- **Console:** a card for each toy (link, signal, battery, base level per motor,
  its own Stop), the session, and for each toy a live graph (time against level)
  and its playlist.
- **Library:** waveforms and patterns; upload, draw, edit, download, delete.
- **Settings:** theme, max level for each toy, Bluetooth links, and how long a toy may be offline before the page folds it into a list of its own (a toy that dropped while running is not folded, so its warning stays).
- **Stop** is always on screen and is also the `Esc` key. It stops every toy and
  sets every base level to 0. `Space` starts or pauses the session.

## Placement limits

`max` in the formula above is the toy's `cap`: the lower of its own limit and the
limit of the placement it is assigned to (`src/placement.rs`; routes and rules in
[API.md](API.md#placement-limits)). Limits are levels, not percentages.

- The cap is applied where levels are worked out, and again on everything sent.
- It fails closed: an unknown placement or an unreadable file means level 0.
- Changing a placement cannot raise a held toy.
- Items that ask for more than the cap are warned about, and held at it.
- **The placement file** (`log.placementFile`, `~/.denial/placement_session_metadata.json`) keeps
  `{toy id: {placement, standing_max}}` for each toy that has a placement, so the
  compliance audit can check item levels against it when a session starts. It follows
  every change and is rewritten each time a session, playlist or `run` starts
  (`src/audit.rs`; see [API.md](API.md#the-placement-file-for-the-audit)).

## Backoff, Defer and Cooldown

Copied from the DG-LAB console (`src/hold.rs` there and here), with amounts scaled
from 200 levels to 20. The routes and rules are in [API.md](API.md#backoff-defer-and-cooldown).

- A hold replaces the level a toy is given, `clamp(base + item offset, 0, max)`;
  the waveform still multiplies it. Base and playlist are never edited, so there is
  always something to go back to.
- Each is pressed once: a repeat, or a weaker one, does nothing. This differs from
  the DG-LAB console, where pressing again starts the time again.
- A reduction takes effect at once, also on the machine; only the climb back obeys
  its 2 levels a second.
- **Cooldown goes down to base**, so it changes nothing on an item whose offset is
  0 or negative.
- The server keeps the time, so a closed page or a finished script does not strand
  a hold, and Stop can cancel it.

## Pattern and waveform files

A pattern holds no samples. It points to waveforms (by slug), in `library/patterns/<slug>.json`:

```json
{
  "version": 1,
  "name": "Undertow",
  "toys": ["edge"],
  "tracks": [
    { "wf": "climb", "speed": 1, "scale": 100 },
    { "wf": "ripple", "speed": 0.5, "scale": 70 }
  ]
}
```

and each curve is in `library/waveforms/<slug>.json`, 10 samples a second, 0–100:

```json
{ "version": 1, "name": "Climb", "samples": [8, 8, 8] }
```

- Playlists refer to a pattern by its slug, which stays the same when it is renamed.
- Edits in the library are saved as they are made; there is no Save button.
- **Download** writes a self-contained file instead: the curves' samples with
  speed and strength applied, for copying elsewhere. Uploading it never ticks
  the machine, so tick it again if needed.

## Playlist files

A playlist is saved when you ask, one file each, as `library/playlists/<slug>.json`:

```json
{
  "version": 1,
  "name": "Slow start",
  "model": "hush",
  "mode": "loop",
  "items": [
    { "pat": "rolling", "dur": 60, "level": -3 },
    { "pat": "tease", "dur": 45, "level": 0 }
  ]
}
```

- `model` is the toy type, so any toy of that type can load it.
- `items[].pat` is a pattern's slug; `dur` is seconds; `level` is added to the base.
- No base levels and no toy address. Sessions keep the base levels.
- Names are unique across toy types. Replacing one asks first.
- The playlists in use, saved or not, are kept in `workspace.json`.

## Uploads

| File | Read as |
|---|---|
| `.csv` | A time column and one or two level columns. Values up to 20 are toy levels, otherwise percent |
| `.funscript` | `actions: [{at, pos}]`, interpolated |
| `.txt` | Digits 0–9, one per half second, as in the toy's own stored patterns |
| `.json` | `{name, samples}` (waveform) or `{name, toys, tracks:[{samples}]}` (pattern) |

The server parses and checks every upload: at most 1 MB and 30 minutes, values
clamped, and a file never chooses its own name on disk.

## Saved files and settings

Same rules as the DG-LAB console, in `~/.config/lovense-webserver-direct/`
(directories 0700, files 0600). Each saved item is its own file, named by the
slug of its name, and `preferences.json` keeps the index of them all:

| Path | What |
|---|---|
| `preferences.json` | Settings, preferences, known toys, links, and the index (name and slug) of every saved file |
| `sessions/` | One file per session |
| `library/waveforms/` | One file per waveform |
| `library/patterns/` | One file per pattern |
| `library/playlists/` | One file per playlist |
| `workspace.json` | Where you left off: the playlists in use and the session length. Restored stopped, with no levels |

- **The slug is the id.** Files refer to each other by slug (a pattern to its
  waveforms, a playlist or a session to its patterns). Renaming changes only the
  name shown; the slug and file name stay, so nothing breaks.
- Names that give the same slug count as the same name.
- **A session file holds each toy's playlist itself** (mode and items, with the
  patterns by slug), not a reference to a saved playlist, so a session can be
  saved and loaded without saving every playlist first.
- Writes are atomic (temporary file, then rename). `preferences.json` keeps a `.bak`.
- An unreadable `preferences.json` is moved aside (`preferences.json.corrupt-<time>`), never overwritten.
- Out-of-range values are clamped on load, including values in hand-edited waveforms.
- The index is reconciled with the folders at start, so a file copied in by hand
  is picked up.
- The built-in waveforms and patterns are written once, into empty folders.
  Deleting one afterwards sticks.
- Command-line flags apply to that run only and are never written back.
- **Loading never starts anything.** Only loading a session sets base levels.
- Deleting something that another saved item or a playlist in use refers to is refused.

`preferences.json` (JSON, like every other saved file and the API, so there is
one format to read; it has no comments):

```json
{
  "version": 1,
  "port": 4100,
  "bind": ["0.0.0.0"],
  "token": null,
  "ui": { "theme": "system", "libDur": 30, "foldOfflineMins": 60 },
  "toys": [{ "id": "edger", "name": "Edger", "model": "edge", "maxLevel": 20,
             "link": "local", "address": "AA:BB:CC:DD:EE:FF", "autoConnect": true }],
  "links": [{ "id": "local", "kind": "bluez", "adapter": "" }],
  "safety": { "stopOnStart": true, "keepAwake": true, "silentSecs": 10, "escalateSecs": 30, "allowOpenAccess": false },
  "log": { "maxTotalMb": 100, "maxFileMb": 10, "eventsFile": "~/.denial/lovense-events.jsonl", "placementFile": "~/.denial/placement_session_metadata.json" },
  "library": { "waveforms": [], "patterns": [], "playlists": [], "sessions": [] },
  "seededDefaults": true
}
```

Each `library` entry is `{ "name", "slug" }`. Port 4100 keeps it clear of the
DG-LAB console on 4000. `links[].adapter` is a Bluetooth adapter's address (hci
numbering can change, the address does not) or empty for the first one.

## Long sessions

A session can run for hours. The length goes up to 8 hours (as in the DG-LAB
console) or until stopped, and a single playlist item can last as long.

- **Plan view:** a bar for each toy shows its playlist laid out across the whole
  session, with a line for where it is now. For "until stopped" it shows the first
  4 hours. A shuffled playlist is drawn in its listed order, faded, with no line.
- **Warnings before you start:** a playlist set to play once that ends before the
  session does (the toy then goes quiet), and a toy with a low battery.
- **Clock:** the server keeps time from a monotonic clock and plans each item from
  the session's start, so it does not drift however long it runs.
- **Saved while running:** the session's progress goes to `workspace.json` every
  few seconds after a change. After a restart it comes back **stopped**, never running.
- **Logs:** one line when something changes, not one a second, so a long session
  stays inside the 100 MB cap.
- **Preview:** the mockup's 60× speed button lets you watch hours go by in minutes.

**The risk is a program failure.** If the program dies, or the computer sleeps,
mid-session, the toys keep whatever level they last had, and nothing can reach
them. For phase 1:

- **Run as a service that restarts**, and stop every toy it can reach when it
  starts again (below).
- **Keep the computer awake** while a session runs (below).

### Staying up

- **Service:** a systemd user service, installed by `scripts/service/install.sh`
  (removed by `uninstall.sh`; see the README): restarted 5 seconds after a crash,
  and given up on after five quick failures in two minutes instead of looping.
  It is given 15 seconds to stop, because a stop on shutdown tells every toy to
  stop first (up to 6 seconds).
- **Stop on startup (`stopOnStart`, default on):** after starting, the program
  looks for each saved toy in `preferences.json` that has `autoConnect` on,
  connects it, sends `Vibrate:0;` and logs it. This is also how a saved toy is
  "used next time": there is nothing to pair or scan again. A toy that is off,
  out of range, or connected to something else cannot be reached, and the log
  says so once. It is then looked for again, quickly at first and then every 5,
  10 and 15 seconds, and connected (and stopped) as soon as it appears.
- **Saved toys (`autoConnect`, default on for each toy):** a toy with it off is
  saved but only connected when asked. A lost link is always retried, whatever
  the setting, because the toy may still be running. Lovense toys are not paired
  with the computer (no bonding); the address in `preferences.json` is the whole of
  what is remembered.
- **Stop on shutdown:** on SIGINT or SIGTERM, every connected toy is sent
  `Vibrate:0;` before the program exits. The DG-LAB console cannot do this for
  its box; here it can, because the program owns the link.
- **No sleep (`keepAwake`, default on):** while any toy is playing, the program
  holds a sleep inhibitor lock from logind (`org.freedesktop.login1`, "sleep",
  "block"), and releases it when everything stops. The screen may still lock.
- Starting the program never starts a toy, and toys that reconnect stay stopped, unless that toy was set to carry on and its link only dropped.

Phase 2's relay watchdog closes this gap: it stops the toys when the server goes
quiet.

**Battery:** during our tests the Edge 2 fell from 79 % to 44 % in under half an
hour, but those readings were taken with the motors running hard, so it is no
guide to a real rate. The server should log the battery every few minutes and
warn when a toy's charge looks too low for the time left.

## Safety

- The server clamps every level. The page is never trusted.
- **Lost link:** the toy's playlist pauses and the page says the toy may still be
  vibrating, and to use its button. Stop says so too if it cannot reach a toy.
- **On reconnect:** send `Vibrate:0;` first. Resume only when the person asks, or
  when that toy has been set to carry on (`resume`, off by default, a setting of
  each toy and not of the program). Then its playlist, if it was playing when the
  link dropped, plays again from where it was, climbing back from nothing, but only
  if the link is back within `withinSecs`, and never after a Backoff, Defer or
  Cooldown (in effect when it dropped, or pressed for every toy while it was away),
  a Stop, a timed `run`, a disconnect on purpose, or a watchdog reconnect. The stop
  is still sent first and nothing is written until it has gone. It is logged, shown
  as a notice and written to the event record as `resumed`.
- Stop all toys on shutdown (SIGINT and SIGTERM).
- A stop discards any level still waiting to be written, so nothing can follow it
  and restart a toy.
- A command counts as delivered only when the toy replies (`OK;` or an echo).
- There is no password, as in the DG-LAB console: the default `bind` is `0.0.0.0`
  (every network interface), so anyone on the network can drive the toys unless a
  `token` is set or `bind` is `["127.0.0.1"]`. The page signs in with a dialog that
  checks the token against the server before keeping it (for the tab, or for the
  browser if asked), forgets one the server refuses, and Settings can make, change
  or remove the token; the server only ever says whether one is set.
- **Nothing starts while it is open and unprotected.** A session, a playlist or a
  `run` is refused (`open_network`) when the program listens on any address beyond
  this computer and there is no `token`, unless `safety.allowOpenAccess` is on.
  It looks at the addresses it is really listening on, so `bind` is not trusted
  to say. A reverse proxy such as `tailscale serve` that forwards to this computer
  cannot be seen, and counts as local.
- **The watchdog** catches a toy whose link is up but which has stopped answering.
  The program asks every connected toy for its battery every 3 seconds, and any
  answer counts. After `silentSecs` (10) of nothing it drops the link and connects
  again. If the toy has still not answered after `escalateSecs` (30) in all, and it
  was playing or running when it went quiet, **every toy is stopped**, the page
  and the log say to switch it off with its own button, and the toy is kept in
  view. Connecting again is not proof that it is back: only an answer is, and it
  is then told to stop. Three cases are told apart: *not answering* (link up, no
  reply: the watchdog), *link lost* (the link dropped: reconnect, and tell the
  person it may still be running) and *emergency* (still silent at `escalateSecs`
  after it was running). A toy that was idle when it went quiet is reconnected and
  reported, and nothing else is stopped.
- **Logs** go to `~/.logs/lovense-webserver-direct/`, one line when something
  changes, in files of at most 10 MB. The oldest are deleted so that the folder
  never holds more than 100 MB, including files from earlier runs. Both limits are
  settings (`log.maxFileMb`, `log.maxTotalMb`). The watchdog's steps, a refused
  start and a change to `allowOpenAccess` are all logged.
- **The event record** (`src/audit.rs`) is separate from the logs: each Backoff,
  Defer or Cooldown pressed, or ended early, is appended as one JSON line to
  `log.eventsFile` (`~/.denial/lovense-events.jsonl`), in the shape of the other
  files there, so that the compliance audit can read what was asked of the toys.
  A toy that carried on by itself after a dropped link is written too (`resumed`).
  It is never rotated or trimmed. It is off with `--sim`, so that a trial run
  cannot put made-up events in a real audit.

## Program layout

| Path | What |
|---|---|
| `src/link/mod.rs` | `ToyLink` trait: scan, connect, write, replies, signal |
| `src/link/bluez.rs` | Local Bluetooth with `btleplug`, on the adapter chosen by address; signal strength of a live link read through a raw HCI socket |
| `src/link/scan_gate.rs` | One Bluetooth scan shared by every toy and request that needs one, stopped when the last is done, even if its task is cancelled. Without it, two toys searching at once, or a scan request given up on half way, left the adapter refusing every later scan with "Operation already in progress" |
| `src/link/sim.rs` | Simulated toys, for tests and `--sim` |
| `src/protocol.rs` | Lovense commands and replies, service UUID matching |
| `src/model.rs` | Toy types, waveforms, patterns, playlists, slugs |
| `src/engine.rs` | Playlists, sessions, levels, the schedule. Knows nothing of Bluetooth: it is told the time and what happened, and answers with writes |
| `src/app.rs` | The running program: one task for each toy's link, the 10 Hz clock, the event stream, saving. The API is a thin layer over it |
| `src/config.rs`, `src/store.rs`, `src/defaults.rs` | `preferences.json`, the saved files, the built-in library |
| `src/upload.rs` | Parsing and checking uploaded files |
| `src/awake.rs` | The sleep inhibitor, held while a toy plays |
| `src/api.rs`, `src/error.rs` | The HTTP API and its event stream ([API.md](API.md)); the one error shape |
| `src/logging.rs`, `src/net.rs` | Rotating logs (from the DG-LAB console); finding the Wi-Fi address |
| `scripts/coyote_bridge.py` | Copies a Backoff, Defer or Cooldown pressed on the Coyote console to the toys |
| `src/audit.rs` | What an audit reads: the event record (one JSON line per Backoff, Defer, Cooldown or resume) and the placement file (where each toy is) |
| `web/` | The page, built into the binary in release builds. It has no commands of its own: everything it does goes through the API |
| `tests/api.rs` | The whole program with simulated toys, driven through HTTP as a script would |

**Sending to a toy.** The engine works out levels ten times a second but writes
only when a level changes, with at most one write in flight for each toy; a newer
level replaces one still waiting. A stop goes ahead of everything.

## Phase 2: ESP32 relay

An ESP32 near the toys holds the Bluetooth link and talks to the server over
Wi-Fi, for places the computer's adapter cannot reach.

Decide now, so phase 2 does not need a rewrite:

- The engine talks only to `ToyLink`. A relay is one more implementation.
- A toy's identity is its own, separate from which link reaches it. `preferences.json`
  already has `links` and `toys[].link`.
- Messages are small and level-based, not timing-critical:
  `{set, toy, levels:[..], seq}`, `{stop}`, `{heartbeat}` one way;
  `{ack, seq}`, `{battery}`, `{rssi}`, `{lost}`, `{found}` the other.
- Signal and connection state come from the link, not from the computer.
- **The relay needs its own watchdog:** if it hears nothing from the server for
  2 seconds, it sends `Vibrate:0;` to every toy. This covers a lost server or
  Wi-Fi. It cannot cover a lost link between the relay and a toy.
- A relay must prove who it is (a shared token) before the server uses it.

## Status

Built and tested with simulated toys (`cargo test`: unit tests, and `tests/api.rs`
through HTTP) and in a browser against the simulator: the engine, saved files,
uploads, the API, the event stream and the page.

Tried on a real Hush 2 and a real Edge 2 over `hci0`: finding each by its
service, connecting (once the first attempt failed with "abort by local" and the
automatic retry worked), model and firmware, battery, live signal strength, the
stop sent on connecting, levels on each motor of the Edge on its own, playlists,
per-toy stop, stop-all, and the stop sent on shutdown. Both toys were also
connected, driven and stopped at the same time from one adapter, each running its
own playlist in one session.

The Python client and command line (`scripts/lovensectl.py`, documented in
`scripts/README.md`) are built, and tested against the real server with simulated
toys (75 tests); they have not been run against real toys. The systemd user service and its installer (`scripts/service/`) are built and
tested against a fake `systemctl`, and the program was run under the user manager
(scan and a clean stop). Installing it for real, and a toy driven by the service,
has not been done yet.

Saved toys (`autoConnect`: found and connected again by themselves, at start and
whenever they are switched on later, with a slower search the longer a toy stays
away) are tested with simulated toys, including a restart with one toy off and
then switched on. That has not yet been tried on the real toys.

Not built yet: the ESP32 relay (phase 2), and the items below.

## Not yet verified

1. Whether links, adapters and batteries hold for hours: all testing so far was under 10 minutes at a time.
2. Whether a stop on startup reaches a toy that lost its link while it was running. Once, a toy kept vibrating on and off after its link was lost, and no stop could reach it.
3. How often a toy accepts commands. Ten a second is assumed only as an upper
   bound; testing so far wrote at most about once a second.
4. How the Mini Sex Machine actually moves at each level. It was tried once: it is
   model `FS` (firmware 04), advertises `46530001-0023-4bd4-bbd5-a6920e4c5653`,
   acknowledged `Vibrate:n;` at 4, 8, 12, 16 and 20, and reports its battery as
   `s100;` while running (it runs on mains power, so it always reads 100). Its
   owner reports that it already moves at level 1; whether 20 is its full speed
   still has to be watched. See the [test notes](mini-sex-machine.md).
5. How many toys an ESP32 can hold at once, and its range here.

## Not in this design yet

Overrides, Backoff, Defer and Cooldown from the DG-LAB console.
