# HTTP API: design and what scripts need

**Status: built** in `src/api.rs` and tested through HTTP (`tests/api.rs`). The
Python client and command-line tool, [`scripts/lovensectl.py`](../scripts/README.md),
are built too. This says what the API offers so that scripts, in Python or
anything else, can do everything the web page does. See [DESIGN.md](DESIGN.md)
for the program around it.

## Goals

1. **Everything the page does, a script can do.** The page is just another client
   of this API. There are no page-only commands.
2. **Usable with `curl` and with Python's standard library alone.** Plain HTTP and
   JSON, and a one-way event stream that needs no WebSocket library.
3. **A script cannot get around the safety rules.** Every limit is enforced by the
   server, whoever is asking.
4. **Honest answers.** A reply says what was actually done, not only that the
   request was understood.
5. **Stable.** Scripts written today should keep working.

(The DG-LAB console's `dgctl.py` talks to the page's WebSocket and has to carry
its own WebSocket client. Plain HTTP avoids that.)

## Conventions

| | |
|---|---|
| Base URL | `http://127.0.0.1:4100/api/v1` (the port is in `preferences.json`) |
| Format | JSON, UTF-8, in and out. Imports send the file as the body |
| Times | Seconds, as whole numbers. Session and item lengths up to 28800 (8 hours) |
| Levels | Whole numbers, 0 to 20, as the toy counts them |
| Names | Saved things are named by **slug**, which never changes, even if the name does |
| Toys | Identified by a stable `id` (a slug), not by Bluetooth address |
| Unknown fields | Ignored when sent; new fields may appear in replies |
| Content type | A JSON body is read whatever its `Content-Type` is, so `curl -d '{...}'` works without `-H` |
| Trailing slash | Not accepted: `/api/v1/state`, not `/api/v1/state/` |
| Version | In the path (`/api/v1`). Within a version, changes only add |
| Auth | None by default, like the DG-LAB console. If `token` is set in `preferences.json`, send `Authorization: Bearer <token>`. The page asks for it in a sign-in dialog (it can remember it on that device) and Settings can set, change or remove it; `GET /settings` says only whether one is set, never what it is. `/health` needs none |

**Who can reach it** is set by `bind` in `preferences.json`, as for the page. The
default is `["0.0.0.0"]`: every network interface, so anyone on the network can
drive the toys unless a `token` is set. `["127.0.0.1"]` (or `--bind loopback`)
limits it to this computer; `"wifi"` is the Wi-Fi interface's address only.

## Safety rules the server enforces

- **Levels are clamped** to the toy's `maxLevel`, and to the machine's change
  limit. A reply gives the level actually applied, with `"clamped": true` when it
  differs from what was asked.
- **Stop always works** as far as it can. It never fails because something else
  is busy, and it tells you, toy by toy, whether it **reached** the toy. A level
  still waiting to be written when a stop is sent is dropped.
- **Nothing raises a held toy** (see [Backoff, Defer and Cooldown](#backoff-defer-and-cooldown)).
- **A lost link is an error, not a silent success.** The toy is shown as `lost` with `mayBeRunning: true`, its playlist is paused, and it is reconnected and stopped, never resumed, when it comes back. Commands for a toy that is
  not connected are refused with `link_lost`.
- **A toy that stops answering is not trusted** (the watchdog, [below](#safety-checks)).
- **Nothing starts while the program is open to the network and unprotected**
  (`open_network`, [below](#safety-checks)).
- **Nothing starts by itself.** Loading a playlist, a session or a pattern, and a
  toy reconnecting, never start output. Only `start`, `play` and `run` do.
- **Reconnecting a toy sends it a stop first.**
- **Uploads never enable the machine** for a pattern. Setting `toys` explicitly
  on a saved pattern can.
- A script that exits does not stop the toys by itself. Scripts should send a stop
  when they finish (see [What a script needs](#what-a-script-needs)).

## Reading state

| Request | Returns |
|---|---|
| `GET /` | `{ "apiVersion": 1, "program": "...", "version": "..." }` |
| `GET /health` | `{ "ok": true }`. Cheap, for scripts and service checks |
| `GET /state` | Everything: toys, session, links, limits |
| `GET /toys`, `GET /toys/{id}` | One entry per toy (below) |
| `GET /events` | Live stream (below) |

A toy:

```json
{
  "id": "edger", "name": "Edger", "model": "edge",
  "motors": ["Top motor", "Second motor"],
  "link": "connected", "searching": false,
  "battery": 79, "rssi": -67,
  "maxLevel": 20, "autoConnect": true,
  "resume": { "on": false, "withinSecs": 60, "rampSecs": 5 },
  "placement": null, "placementLimit": null, "cap": 20,
  "base": [10, 10],
  "output": [4, 3],
  "activity": "playlist",
  "playlist": { "status": "playing", "mode": "loop", "index": 0, "pos": 2.5,
                "items": [{ "pat": "alternate", "dur": 30, "level": 0 }] },
  "lastReply": "OK;"
}
```

- `link` is `connected`, `lost` or `disconnected`.
- `searching` is true while the server is trying to reach a toy that is not
  connected. The web page shows each toy's state as a light: green when connected,
  yellow while searching or connecting, red when not connected, and blinking red
  when the link was lost.
- `battery` is the last percentage the toy reported, so it can be old when the toy
  is not connected. A mains-powered machine always reports 100.
- `activity` is `idle`, `playlist` or `run`.
- `hold` is `null`, or the Backoff, Defer or Cooldown in effect (below). `atBase`
  is true when a Backoff has run its time and the current item stays at base.
  `deferTo` is where a Defer pressed now would put each motor.
- `output` is what the toy is being sent now, per motor.
- `lastReply` is the toy's last answer, so a script can tell a command arrived.
- `watchdog` is `{ "state", "silentSecs", "wasRunning" }`: `state` is `ok`,
  `reconnecting` or `emergency` ([below](#safety-checks)); the other two are `null`
  and `false` while it is `ok`.
- `offlineSecs` is how long the toy has been offline: `null` while it is connected,
  otherwise the seconds since it was last connected (since the program started, if
  it has not been). It starts again from 0 at each connection.
- `folded` is true when the page should fold the toy away: it has been offline for
  the time in `ui.foldOfflineMins` (60 minutes unless changed; 0 never folds). The
  toy is still there, and every call works on it as before. **A toy whose link
  dropped while it was playing or running is not folded** until it is connected
  again or `switched-off` is called, so the warning stays in view.

## Live events

`GET /events` is a Server-Sent Events stream: ordinary HTTP that stays open. `curl -N`
and Python's `urllib` can read it. Each message has a name and a JSON body:

| Event | When | Body |
|---|---|---|
| `state` | On connecting, and whenever anything other than the clocks changes | The same as `GET /state` |
| `tick` | Four times a second | Session clock, and for each toy `output`, `pos`, `index`, `status`, `hold`, `atBase` |
| `notice` | Something worth telling | `{ "level": "warn", "toy": "edger", "code": "link_lost", "message": "..." }` |

A comment line (`: ping`) arrives every 15 seconds, so a quiet stream is not a
dead one. After a dropped connection, reconnect and the first message is the whole
state again.

## Placement limits

A **placement** is a name for where a toy is being used, with the highest level a
toy there is ever given. They are kept in `placements.json`, beside
`preferences.json`:

```json
{ "version": 1, "placements": { "inner": 13, "outer": 18 } }
```

A toy's `cap` is the lower of its own `maxLevel` and its placement's limit. It
applies to base levels, `run`, items' offsets and holds, and a lower limit takes
effect at once, also on a toy that is running.

| Request | Does |
|---|---|
| `GET /placements` | `{ "inner": 13, "outer": 18 }` |
| `PATCH /placements` `{"inner": 12, "outer": null}` | Adds or changes; `null` removes (refused while a toy uses it) |
| `PATCH /toys/{id}` `{"placement": "inner"}` | Puts a toy there; `""` for none |

- **Warnings.** While an item in a toy's playlist asks for more than its
  placement allows (base plus the item's offset), `warnings` in `GET /state` says
  so, with code `over_placement_limit` and the item numbers. The toy is held at
  the limit; nothing is refused.
- **A name that is not in the file holds the toy at level 0**, with the warning
  `placement_unknown`. So does a file that cannot be read, which is also never
  written over.
- A saved session records each toy's placement. Loading it puts the toys back
  there, and is refused (`placement_missing`) if a placement no longer exists. A
  toy saved without one keeps the placement it has.
- A change that would raise the cap of a held toy is refused (`conflict`).
- The file is read at start and again before a change made through
  `PATCH /placements`, so restart the server after editing it by hand.

### The placement file for the audit

So that a compliance audit can check what a session asked of each toy against where
the toy was, the server keeps one small file that always says where each toy is, in
`log.placementFile` (default `~/.denial/placement_session_metadata.json`; empty
turns it off; `--placement-file` overrides it for one run, `none` turns it off, and
`--sim` writes nothing unless given one):

```json
{
  "edger": { "placement": "internal-prostate", "standing_max": 13 },
  "hush2-17": { "placement": "outer", "standing_max": 5 }
}
```

The keys are toy ids and `standing_max` is the placement's limit in levels, not the
toy's own `maxLevel`. A toy with no placement is left out, and a placement that
`placements.json` no longer has is written as `standing_max` 0, as it is when levels
are worked out. With no toy in a placement the file is `{}`, so an old answer cannot
be mistaken for a current one.

It is rewritten at start, whenever a toy's placement or a placement's limit changes
(including by loading a session), and every time a session, a playlist or a `run`
starts, even if nothing changed, so the file's own time says when the last one began.
It is written whole and put in place in one step, so a reader never sees half of it.
A write that fails is logged once and never holds up a toy. Nothing about it is
history: for what was pressed, see the [event record](#backoff-defer-and-cooldown).

## Backoff, Defer and Cooldown

Three buttons that ease a toy off for a while without touching its base levels or
playlist. They work as in the DG-LAB console, with its amounts brought down from 200
levels to 20. A hold replaces the level the toy would be given (base plus the
item's offset); the waveform still shapes it.

| Button | What it does | How it ends |
|---|---|---|
| `backoff` | Off at once for 60 s, then base | The current item stays at base until it ends. If it ends first, so does the Backoff, but the toy is always off for at least 10 s |
| `defer` | `amount` below (or above) the current level for `dur` seconds | Climbs back over 30 s along an S-shaped curve |
| `cooldown` | Down to base for `cool` seconds, never raising a toy that is already lower | The same climb |

| Request | Does |
|---|---|
| `POST /holds` `{"kind": "backoff"}` | Presses the button on every connected toy |
| `POST /toys/{id}/holds` `{"kind": "defer"}` | On one toy |
| `POST /holds/end`, `POST /toys/{id}/holds/end` | Ends early what can be ended: a Defer or Cooldown starts its climb; a Backoff older than 10 s goes to base |
| `GET /holds/settings` | `{ "dir": "below", "amount": 2, "dur": 60, "cool": 90 }` (the defaults) |
| `PATCH /holds/settings` | Changes any of them: `dir` `below`/`above`, `amount` 0 to 5, `dur` 1 to 120, `cool` 90, 120 or 180. Applies at once, also to a running hold |

A press replies `{"kind": "...", "held": ["edger"], "kept": [{"toy": "hush2-17", "kind": "backoff"}]}`.

**The record.** Each press, and each early end, is also appended as one JSON line
to `log.eventsFile` (default `~/.denial/lovense-events.jsonl`; empty turns it off;
`--events-file` overrides it for one run, and `--sim` writes nothing unless given
one), for an audit to read. A press that changed nothing (`kept`) is not written,
and neither is a hold that ran its time out. One line per toy:

```json
{"ts":"2026-12-17T21:10:03.512044+00:00","source":"lovense-webserver-direct","event":"defer","base":[8],"levelAfter":[16],"levelBefore":[18],"name":"Hush2_17","toy":"hush2-17"}
```

`event` is `backoff`, `defer` or `cooldown` for a press and `backoff_ended`,
`defer_ended` or `cooldown_ended` for an early end. A toy that carried on by itself
after a dropped link is written as `resumed`, with `toy` and a `message` and none
of the level fields. A hold does not change the
base, so `base` is given once; `levelBefore` and `levelAfter` are what the toy was
being sent just before and just after. A write that fails is logged once and
never holds up a toy.

- **Pressing what is already in effect does nothing**, and the time is not started
  again. A stronger button takes over (Backoff over Cooldown over Defer); a weaker
  one does nothing. Those toys are listed in `kept`.
- **Item timers and the session clock keep running.** A Defer or Cooldown ends
  when the toy's item ends, is skipped or is replaced. Pausing does not stop a
  hold's time.
- **While a toy is held**, `run`, raising its base and loading a session over a
  Backoff are refused with `conflict` (409). Lowering still works. A press ends a
  `run` that is going on.
- **Stop** ends a Defer or Cooldown. A Backoff keeps counting through it, so
  nothing can start the toy again until its minute is over.
- The settings are saved in `preferences.json` and with a saved session.

A toy's `hold`:

```json
{ "kind": "cooldown", "phase": "hold", "free": false,
  "elapsed": 4.2, "left": 85.8, "endIn": 0, "canEnd": true,
  "then": "climb", "output": [8, 8], "to": [14, 14] }
```

`phase` is `hold` or `ramp` (climbing back). `left` is the seconds left of it, and
`then` what follows: `climb`, `level`, `base`, `next` or `finished`. `output` is
the level asked for now and `to` the item's own level. `free` is a Backoff that a
Stop has been through.

## Controlling toys

| Request | Does |
|---|---|
| `POST /toys/{id}/run` `{"levels": [8, 5], "secs": 30}` | Runs the toy at **absolute** levels for `secs`, then stops it. One number applies to every motor. Takes the toy over from its playlist for that time |
| `PUT /toys/{id}/base` `{"levels": [8, 5]}` | Sets base levels, which playlists add their offsets to |
| `POST /toys/{id}/stop` | Stops this toy: ends a run, stops its playlist, sets base levels to 0 |
| `POST /stop` | Does that to every toy |
| `PATCH /toys/{id}` `{"name": "...", "maxLevel": 12, "autoConnect": false, "resume": {"on": true}}` | Renames, lowers or raises the limit, sets whether the toy is connected by itself (see [Saved toys](#saved-toys)), or sets whether it carries on after a dropped link (see [Carrying on after a dropped link](#carrying-on-after-a-dropped-link)). Any of the three |

Reply to `run` and `base`:

```json
{ "toy": "edger", "applied": [8, 5], "clamped": false, "secs": 30 }
```

Reply to a stop (every toy listed, even those it could not reach):

```json
{ "stopped": [
  { "toy": "edger", "reached": true },
  { "toy": "hush",  "reached": false }
] }
```

`reached: false` means the toy was not connected, so **the stop did not arrive**
and the toy may still be running. A script should treat that as needing a person.

### Finding and connecting toys

| Request | Does |
|---|---|
| `POST /toys/scan` `{"secs": 10}` | Looks for toys; `GET /toys/scan` lists what was found |
| `POST /toys` `{"address": "...", "name": "..."}` | Adds a found toy |
| `POST /toys/{id}/connect`, `.../disconnect` | Connects (and waits for the result) or disconnects. A connect tries up to three times, a second apart, because the first attempt often fails on BlueZ and the next works; if all fail it answers `connect_failed` (502, with `retrying: true` while the toy keeps trying in the background). A toy that is connected or reconnects is **told to stop first** |
| `POST /toys/{id}/switched-off` | Says a toy that lost its link has been switched off by hand: clears `mayBeRunning`, and lets the page fold the toy away once it has been offline long enough. It does not stop the toy, which cannot be reached; it only takes back the warning. Answers with the toy |
| `DELETE /toys/{id}` | Forgets a toy (refused while it is connected) |

#### Saved toys

A toy that has been added is **saved** in `preferences.json` with its name, model,
limit and Bluetooth address, so it is there next time without scanning again
(`GET /toys` lists saved toys, connected or not). Each has `autoConnect`, on by default.

- **At start**, with `stopOnStart` on (the default), every saved toy with
  `autoConnect` on is looked for and connected, and **told to stop first**, so a
  toy left running by a crash is quietened if it can be reached.
- **A toy that is off or out of range** is looked for again, quickly at first and
  then every 5, 10 and 15 seconds (it is logged once, not every time), and is
  connected, and stopped, as soon as it is found. Nothing starts by itself.
- **`autoConnect: false`** saves a toy that is only connected when asked
  (`POST /toys/{id}/connect`). Changing the setting acts only when it changes: switching it
  **on** for a disconnected toy starts looking for it now; switching it **off**
  stops looking, and never disconnects a toy that is connected.
- **A link that was lost is always retried**, whatever `autoConnect` says, until the
  toy is disconnected on purpose: the toy may still be running.
- `POST /toys/{id}/disconnect` lasts until the program restarts.

### Carrying on after a dropped link

By default a toy whose link drops comes back **stopped**, whatever it was doing.
Each toy can be set to carry on instead, in `PATCH /toys/{id}` as
`"resume": {"on": true, "withinSecs": 60, "rampSecs": 5}` (any of the three; what
is left out stays as it was). It is off unless asked for, is saved with the toy,
and is the toy's own: it is not a setting of the program. `withinSecs` is 1 to
3600 and `rampSecs` is 0 to 120; a value outside them is refused and nothing is
changed.

When the link comes back, **the toy is told to stop first**, as always. Then, if
every one of these holds, its playlist plays again from where it was, with the
level climbing from nothing over `rampSecs`:

- it was set to carry on when the link dropped, and its **playlist was playing**
  then (a timed `run` is not picked up);
- the link is back within `withinSecs` of dropping (a later link starts it
  stopped, as does a toy that someone disconnected on purpose);
- **no Backoff, Defer or Cooldown** was in effect when it dropped, and none was
  pressed for every toy while it was away (it would otherwise come back at full
  level among toys that are held);
- nobody pressed Stop while it was away, and the watchdog had not already found it
  silent (a toy that went quiet with its link up is reconnected, and stays stopped).

The program says so when it happens (a `resumed` notice, and a line in the
program's log), and the event record gets a `resumed` line. Turning the setting
off while the link is down cancels it for that drop; turning it on while the link
is down does not apply to that drop.

## Playlists

| Request | Does |
|---|---|
| `GET /toys/{id}/playlist` | The playlist and where it is |
| `PUT /toys/{id}/playlist` `{"mode": "loop", "items": [...]}` | **Replaces** the whole list. Never starts it |
| `POST /toys/{id}/playlist/items` | Adds an item at the end |
| `PATCH` / `DELETE /toys/{id}/playlist/items/{index}` | Changes or removes one item |
| `POST /toys/{id}/playlist/play`, `pause`, `next`, `prev` | Transport |
| `POST /toys/{id}/playlist/jump` `{"index": 2}` | Plays that item |
| `POST /toys/{id}/playlist/move` `{"from": 3, "to": 0}` | Moves an item. What is playing keeps playing |
| `PUT /toys/{id}/playlist/mode` `{"mode": "shuffle"}` | `once`, `loop` or `shuffle` |

An item is `{ "pat": "<slug>", "dur": 30, "level": 0 }` (`dur` in seconds, `level` added to the base). A pattern that the
toy's type does not support is refused with `unsupported_pattern`.

## Session

| Request | Does |
|---|---|
| `GET /session` | Status, length, elapsed, name |
| `PUT /session` `{"length": 7200}` | Length in seconds; 0 means until stopped; up to 28800 |
| `POST /session/start`, `pause`, `stop` | Runs every connected toy's playlist together |

`stop` is the same as `POST /stop`. Starting needs at least one connected toy with something in its playlist (`empty` otherwise); toys that are not connected are left out.

## Library

Kinds: `waveforms`, `patterns`, `playlists`, `sessions`. They are the folders under
`library/` and `sessions/` in the config directory ([DESIGN.md](DESIGN.md)).

| Request | Does |
|---|---|
| `GET /library/{kind}` | `{ "items": [{ "name": "...", "slug": "..." }] }` |
| `GET /library/{kind}/{slug}` | The saved file, as JSON |
| `PUT /library/{kind}/{slug}` | Creates or replaces, with the file's JSON as the body |
| `DELETE /library/{kind}/{slug}` | Deletes. Refused with `in_use` if something refers to it |
| `POST /library/{waveforms\|patterns}/import?format=csv&name=Swell` | Reads an uploaded file (the body) in `csv`, `funscript`, `json` or `txt`, and saves it. Replies `{"waveforms": ["swell"]}`, and for a pattern also `"pattern": "swell"` |
| `POST /library/playlists/{slug}/load?toy={id}` | Puts a saved playlist on a toy. Starts nothing |
| `POST /library/sessions/{slug}/load` | Replaces every toy's playlist and sets base levels. Starts nothing |
| `POST /toys/{id}/playlist/save` `{"name": "..."}` | Saves a toy's current playlist |
| `POST /session/save` `{"name": "..."}` | Saves the session |

- File formats are those in [DESIGN.md](DESIGN.md), and the same checks apply: at
  most 1 MB and 30 minutes, values clamped.
- `import` refuses a name that already exists (`conflict`) unless `&replace=1`.
- Loading a session that uses a toy that is not connected is refused
  (`toy_missing`, naming it), and loads nothing.

## Settings

| Request | Does |
|---|---|
| `GET /settings`, `PATCH /settings` | Preferences and safety settings (`stopOnStart`, `keepAwake`). Changes are saved |
| `GET /paths` | Where files are kept |

Command-line flags are not settable here, and never saved, as for the page.

## Errors

Every error has the same shape and a matching HTTP status:

```json
{ "error": { "code": "link_lost", "message": "Edger is not connected", "toy": "edger" } }
```

`code` is the stable part, for scripts to test. `message` is for people and may be
reworded. Extra fields give detail.

| Status | `code` | Meaning |
|---|---|---|
| 400 | `bad_request` | Not valid JSON, or the wrong kind of body |
| 401 | `unauthorized` | A token is set and was not sent or was wrong |
| 404 | `not_found` | No such toy, pattern, file or route |
| 405 | `method_not_allowed` | |
| 409 | `link_lost` | The toy is not connected |
| 502 | `connect_failed` | A connection could not be made (`message` says why) |
| 502 | `link_error` | The Bluetooth adapter could not be used (scanning) |
| 409 | `conflict` | The name already exists |
| 409 | `in_use` | Something still refers to it |
| 409 | `toy_missing` | A session needs a toy that is not connected |
| 409 | `empty` | Nothing to play |
| 409 | `open_network` | A start was refused: the program listens beyond this computer and no token is set (`listening` lists the addresses) |
| 413 | `too_large` | Over 1 MB |
| 422 | `invalid` | A value is out of range or the wrong type |
| 422 | `invalid_file` | An upload could not be read |
| 422 | `unsupported_format` | An upload format that is not read |
| 422 | `unsupported_pattern` | The pattern does not work on this toy type |
| 500 | `internal` | A fault in the program; it is logged |

## Safety checks

**The watchdog.** The program asks every connected toy for its battery every 3
seconds, and any answer counts as a sign of life. A toy whose link is up but which
has said nothing for `safety.silentSecs` (10 seconds) is in the state
`reconnecting`: the program drops the link and connects again, and says so as a
`notice` (`toy_silent`) and a warning. Connecting again does not end it; **only an
answer does**, and the toy is then told to stop (`notice` `toy_answers`).

If it is still silent after `safety.escalateSecs` (30 seconds in all) its state is
`emergency` (`notice` and warning `toy_unreachable`). If it was playing or running
when it went quiet (`wasRunning`), **every toy is stopped**, and the message says
to switch it off with its own button. Such a toy is never folded away on the page.
`POST /toys/{id}/switched-off` ends it once you have. These are different things:

| What | When | What happens |
|---|---|---|
| Not answering | link up, no answer for `silentSecs` | reconnect it |
| Link lost | the link dropped | reconnect, say it may still be running |
| Emergency | no answer for `escalateSecs` after it was running | stop everything, tell the person to use the toy's button |

`silentSecs` is 6 to 120, or 0 for off; `escalateSecs` is at least 5 more, up to
600. Both apply at once.

**The check before a session starts.** `POST /session/start`, `POST
/toys/{id}/playlist/play` and `POST /toys/{id}/run` answer `409 open_network` when the
program is listening on any address beyond this computer (a Wi-Fi address, `0.0.0.0`
and so on) and **no `token` is set**. Either set a token, listen only on this
computer (`bind` of `loopback`), or turn on `safety.allowOpenAccess` to say you know.
Stop, base levels and everything that only quiets a toy are never refused. The
warning `open_network` is in `warnings` while this is so. The check looks at the
addresses the program is really listening on; a proxy that forwards to this computer
(such as `tailscale serve`) cannot be seen, and counts as local.

**Logs.** The program logs to `~/.logs/lovense-webserver-direct/` in files of at
most `log.maxFileMb` (10) and never more than `log.maxTotalMb` (100) in all: the oldest
files go first. The watchdog's steps, a refused start and a change to
`allowOpenAccess` are logged. Changing `log` needs a restart.

## What a script needs

These were the requirements for the Python client, and any other.
[`scripts/lovensectl.py`](../scripts/README.md) meets them; `curl` and any other
language can use the API directly.

**The API provides**

- Every action in the page, as an HTTP request.
- A full state snapshot, so a script can check what is true rather than guess.
- The live event stream, so a script can wait for something without polling.
- Errors that can be told apart by `code`.
- Answers that include what was applied and whether a stop reached the toy.

**The Python client (`lovensectl.Client`)**

- Needs only Python 3.8 or newer and no installed packages.
- Takes the address and token from arguments or from `LOVENSE_URL` and
  `LOVENSE_TOKEN`, and otherwise from this computer's `preferences.json`
  (the token only when no address was given).
- Turns an error reply into `ApiError`, which carries `code`, `message`, `status`
  and the extra fields, and an unreachable server into `ServerUnreachable`.
- Offers **`safely()`, a block that sends a stop when it ends**, however it ends:
  a finished script, an error, Ctrl-C or SIGTERM. It warns, and raises
  `StopNotReached`, when a stop did not reach a toy.
- Offers `wait_until` and `wait_toy`, using the event stream, and `events()`, which
  gives each event as a name and a parsed body.
- Uploads a file for import, and reads one item of the library, not all of it.
- Follows the same safety rules: it never starts from a load, and never retries a
  command that might have worked.

**The command line (`lovensectl.py`)**

- Has one command for each thing in the API.
- Prints one plain line for what happened, and `--json` prints the reply.
- Exit codes: 0 done, 1 not done or the state did not change, 2 a bad request,
  3 could not reach the server, 4 a stop did not reach a toy.
- Reads the state back before saying a change happened (`connect`, `base`,
  `play`, `pause`, `mode`, `session start`).

## Not decided

- Whether one request may carry several commands, so a script can change two toys
  at the same moment.
- Whether `run` should also take a pattern, to play one pattern once without a
  playlist.
- A limit on requests per second.
- Whether the event stream should also be offered as a WebSocket.
