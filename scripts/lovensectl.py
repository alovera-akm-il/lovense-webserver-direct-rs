#!/usr/bin/env python3
"""lovensectl: control lovense-webserver-direct from a terminal, or from your own Python.

It talks to the running web server over plain HTTP (the API in docs/API.md), so it can do everything the web page can.
It needs nothing but Python 3.8 or newer. Two ways to use it:

  * as a command:   lovensectl.py status
                    lovensectl.py base edger 5
                    lovensectl.py playlist set edger --mode loop alternate:30 chase:30:+2
                    lovensectl.py session start
                    lovensectl.py stop

  * as a library:   import lovensectl
                    api = lovensectl.Client()                 # address and token as for the command
                    with api.safely():                        # a stop is sent when the block ends, however it ends
                        api.run("edger", [5, 5], 30)
                        api.wait_until(lambda s: lovensectl.toy_of(s, "edger")["activity"] == "idle")

`lovensectl.py manual` prints the full manual (scripts/README.md). `lovensectl.py <command> --help` explains one command.
"""
import argparse
import contextlib
import http.client
import json
import os
import re
import signal
import socket
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections import namedtuple

DEFAULT_URL = "http://127.0.0.1:4100"
API_PATH = "/api/v1"

# The server's limits (src/model.rs). The server enforces them; these let the command line say so before sending.
LEVEL_MAX = 20
MAX_ITEM_SECS = 28800
MAX_SESSION_SECS = 28800

# A command that sets a level above this needs --yes. Stop is always allowed.
BIG_LEVEL = 12

# Backoff, Defer and Cooldown (src/hold.rs).
HOLD_NAME = {"backoff": "Backoff", "defer": "Defer", "cooldown": "Cooldown"}
MAX_DEFER_AMOUNT, MAX_DEFER_SECS, COOLDOWN_SECS = 5, 120, (90, 120, 180)

EXIT_OK, EXIT_FAILED, EXIT_USAGE, EXIT_NO_SERVER, EXIT_NOT_STOPPED = 0, 1, 2, 3, 4

# Errors the server gives for a request that is wrong rather than a toy or state that is not ready (exit status 2).
BAD_REQUEST_CODES = {"bad_request", "unauthorized", "not_found", "method_not_allowed", "too_large", "invalid",
                     "invalid_file", "unsupported_format", "unsupported_pattern"}


# ---------------------------------------------------------------------------------------------------------------------
# Errors
# ---------------------------------------------------------------------------------------------------------------------


class LovenseError(Exception):
    """Base of everything this module raises on purpose."""


class ServerUnreachable(LovenseError):
    """The server could not be reached, or stopped answering. Nothing is known about what happened to the request."""


class ApiError(LovenseError):
    """The server answered with an error. `code` is the stable part (see docs/API.md); `extra` has any further fields."""

    def __init__(self, status, code, message, extra=None):
        super().__init__("%s: %s" % (code, message))
        self.status = status
        self.code = code
        self.message = message
        self.extra = extra or {}


class StopNotReached(LovenseError):
    """A stop did not reach every toy: those in `toys` were not connected and may still be running."""

    def __init__(self, toys):
        super().__init__("the stop did not reach: %s. They may still be running; check them." % ", ".join(toys))
        self.toys = list(toys)


class WaitTimeout(LovenseError):
    """The state did not become what was waited for in time."""


class Usage(LovenseError):
    """The command line is wrong."""


class Refused(LovenseError):
    """A safe reason not to send the command."""


# ---------------------------------------------------------------------------------------------------------------------
# Small helpers that are useful in scripts too
# ---------------------------------------------------------------------------------------------------------------------

Event = namedtuple("Event", "name data")


def parse_duration(text, allow_zero=False):
    """'90', '90s', '5m', '1h30m', '1.5h', '1:30', '1:30:00' -> whole seconds."""
    s = str(text).strip().lower().replace(" ", "")
    if allow_zero and s in ("0", "off", "none", "forever", "until-stopped"):
        return 0
    if not s:
        raise Usage("a time is needed, like 90s, 5m or 1h30m")
    if ":" in s:
        parts = s.split(":")
        if len(parts) not in (2, 3) or not all(p.isdigit() for p in parts):
            raise Usage("cannot read %r as a time (use 1:30 or 1:30:00)" % text)
        nums = [int(p) for p in parts]
        secs = nums[0] * 60 + nums[1] if len(nums) == 2 else nums[0] * 3600 + nums[1] * 60 + nums[2]
    elif re.fullmatch(r"\d+(\.\d+)?", s):
        secs = float(s)
    elif re.fullmatch(r"(\d+(\.\d+)?[hms])+", s):
        secs = sum(float(n) * {"h": 3600, "m": 60, "s": 1}[u] for n, u in re.findall(r"(\d+(?:\.\d+)?)([hms])", s))
    else:
        raise Usage("cannot read %r as a time (use 90s, 5m, 1h30m or 1:30)" % text)
    secs = int(round(secs))
    if secs < 0 or (secs == 0 and not allow_zero):
        raise Usage("the time must be more than zero")
    return secs


def parse_levels(words):
    """['5'] -> 5 (every motor); ['5', '3'] or ['5,3'] -> [5, 3] (one for each motor). Levels are 0 to 20."""
    if isinstance(words, (int, float)):
        words = [str(int(words))]
    parts = []
    for w in words if isinstance(words, (list, tuple)) else [words]:
        parts += [p for p in re.split(r"[,\s]+", str(w).strip()) if p]
    if not parts:
        raise Usage("a level is needed, like 5, or 5,3 for two motors")
    out = []
    for p in parts:
        if not re.fullmatch(r"\d+", p):
            raise Usage("cannot read %r as a level (a whole number, 0 to %d)" % (p, LEVEL_MAX))
        n = int(p)
        if n > LEVEL_MAX:
            raise Usage("level %d is above the most a toy takes (%d)" % (n, LEVEL_MAX))
        out.append(n)
    return out[0] if len(out) == 1 else out


def parse_offset(text):
    """A playlist item's level, added to the base: '+3', '-2' or '0'."""
    if not re.fullmatch(r"[+-]?\d+", str(text).strip()):
        raise Usage("cannot read %r as a level offset (like +3, -2 or 0)" % text)
    return int(text)


def parse_item(text):
    """'alternate:30', 'alternate:90s:+2' -> (pattern, seconds, offset). The pattern may be a name or a slug."""
    parts = str(text).split(":")
    if len(parts) < 2 or len(parts) > 3 or not parts[0].strip():
        raise Usage("an item is PATTERN:TIME or PATTERN:TIME:LEVEL, like alternate:30 or chase:2m:+2 (got %r)" % text)
    return parts[0].strip(), parse_duration(parts[1]), parse_offset(parts[2]) if len(parts) == 3 else 0


def slug_of(name):
    """The file name the server would give this name: lower case letters, digits and single dashes."""
    return "-".join(re.findall(r"[a-z0-9]+", name.lower()))[:60].strip("-")


def fmt_ago(seconds):
    """'40 s', '5 min', '2 h 10 min', '3 days': how long something has been so."""
    s = int(max(0, seconds or 0))
    m = s // 60
    if m < 1:
        return "%d s" % s
    if m < 60:
        return "%d min" % m
    if m < 2880:
        return "%d h%s" % (m // 60, " %d min" % (m % 60) if m % 60 else "")
    return "%d days" % (m // 1440)


def fmt_time(seconds):
    s = int(max(0, round(seconds or 0)))
    return "%d:%02d:%02d" % (s // 3600, s % 3600 // 60, s % 60) if s >= 3600 else "%d:%02d" % (s // 60, s % 60)


def toy_of(state, toy_id):
    """The entry for one toy in a state (or None)."""
    for t in state.get("toys", []):
        if t.get("id") == toy_id:
            return t
    return None


def unreached(reply):
    """The ids of the toys a stop reply says it did not reach. A script should treat any as needing a person."""
    return [x.get("toy") for x in reply.get("stopped", []) if not x.get("reached")]


def discover(config_dir=None):
    """The port and token the server on this machine uses, read from its preferences.json (or {} if not readable)."""
    root = config_dir or os.environ.get("LOVENSE_CONFIG_DIR") or os.path.join(
        os.environ.get("XDG_CONFIG_HOME") or os.path.join(os.path.expanduser("~"), ".config"), "lovense-webserver-direct")
    try:
        with open(os.path.join(root, "preferences.json"), encoding="utf-8") as f:
            prefs = json.load(f)
        return {"port": prefs.get("port"), "token": prefs.get("token")}
    except (OSError, ValueError):
        return {}


# ---------------------------------------------------------------------------------------------------------------------
# The client: one method for each thing the API does
# ---------------------------------------------------------------------------------------------------------------------


class Client:
    """A connection to the server. Every method returns the server's reply as parsed JSON, and raises ApiError for an error
    reply or ServerUnreachable for no reply. Nothing is retried: a command that may have worked is never sent twice.

    url and token default to LOVENSE_URL and LOVENSE_TOKEN, then to what this machine's preferences.json says.
    """

    def __init__(self, url=None, token=None, timeout=15.0):
        url = url or os.environ.get("LOVENSE_URL")
        # what this machine's preferences.json says is used only when no address was given, so its token is never sent elsewhere
        found = discover() if not url else {}
        url = url or ("http://127.0.0.1:%s" % found["port"] if found.get("port") else DEFAULT_URL)
        if "://" not in url:
            url = "http://" + url
        url = url.rstrip("/")
        if url.endswith(API_PATH):
            url = url[: -len(API_PATH)]
        self.url = url
        self.token = token or os.environ.get("LOVENSE_TOKEN") or found.get("token") or None
        self.timeout = timeout

    # ---- plumbing

    def _headers(self, extra=None):
        h = {"Accept": "application/json"}
        if self.token:
            h["Authorization"] = "Bearer " + self.token
        h.update(extra or {})
        return h

    @staticmethod
    def _seg(x):
        return urllib.parse.quote(str(x), safe="")

    def request(self, method, path, body=None, query=None, data=None, content_type=None, timeout=None):
        """Sends one request. `body` is sent as JSON; `data` (bytes) is sent as it is, for uploads."""
        url = self.url + API_PATH + path
        if query:
            url += "?" + urllib.parse.urlencode({k: v for k, v in query.items() if v is not None})
        headers = self._headers()
        payload = None
        if data is not None:
            payload = data
            headers["Content-Type"] = content_type or "application/octet-stream"
        elif body is not None:
            payload = json.dumps(body).encode("utf-8")
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=payload, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=timeout or self.timeout) as r:
                raw = r.read()
        except urllib.error.HTTPError as e:
            try:
                raise self._api_error(e.code, e.read()) from None
            finally:
                e.close()
        except (urllib.error.URLError, OSError, http.client.HTTPException) as e:
            reason = getattr(e, "reason", e)
            raise ServerUnreachable("cannot reach %s (%s)" % (self.url, reason)) from None
        try:
            return json.loads(raw.decode("utf-8")) if raw.strip() else {}
        except ValueError:
            raise LovenseError("the server sent something that is not JSON (is %s the right address?)" % self.url) from None

    @staticmethod
    def _api_error(status, raw):
        try:
            err = json.loads(raw.decode("utf-8"))["error"]
            extra = {k: v for k, v in err.items() if k not in ("code", "message")}
            return ApiError(status, err.get("code", "error"), err.get("message", ""), extra)
        except (ValueError, KeyError, TypeError, AttributeError):
            return ApiError(status, "http_%d" % status, "the server answered %d" % status)

    def _get(self, path, **kw):
        return self.request("GET", path, **kw)

    def _post(self, path, body=None, **kw):
        return self.request("POST", path, body=body, **kw)

    def _put(self, path, body=None, **kw):
        return self.request("PUT", path, body=body, **kw)

    # ---- reading

    def info(self):
        """{"apiVersion", "program", "version"}"""
        return self._get("")

    def health(self):
        """True when the server answers."""
        return bool(self._get("/health").get("ok"))

    def state(self):
        """Everything: toys, session, warnings, settings that the page shows."""
        return self._get("/state")

    def toys(self):
        """A list with one entry for each toy."""
        return self._get("/toys")["toys"]

    def toy(self, toy_id):
        return self._get("/toys/%s" % self._seg(toy_id))

    def find_toy(self, ref):
        """The toy for an id, a name, or a prefix of either (case does not matter). Raises Usage if it is not exactly one."""
        toys = self.toys()
        want = str(ref).strip().casefold()
        for key in ("id", "name"):
            hit = [t for t in toys if str(t.get(key, "")).casefold() == want]
            if len(hit) == 1:
                return hit[0]
        hit = [t for t in toys if str(t["id"]).casefold().startswith(want) or str(t.get("name", "")).casefold().startswith(want)]
        if len(hit) == 1:
            return hit[0]
        known = ", ".join("%s (%s)" % (t["id"], t["name"]) for t in toys) or "none yet; use `scan` and `add`"
        raise Usage(("%r matches more than one toy" if hit else "there is no toy called %r") % ref + ". Known toys: " + known)

    # ---- finding and connecting toys

    def scan(self, secs=None):
        """Looks for toys for `secs` seconds (the server's default is 8). Returns {"found": [...]}."""
        return self._post("/toys/scan", {"secs": secs} if secs is not None else None, timeout=max(self.timeout, (secs or 8) + 15))

    def scan_results(self):
        return self._get("/toys/scan")

    def add_toy(self, address, name, model=None):
        return self._post("/toys", {"address": address, "name": name, **({"model": model} if model else {})})

    def connect(self, toy_id):
        """Connects and waits for the result (up to three tries). Stops the toy first. Raises ApiError connect_failed."""
        return self._post("/toys/%s/connect" % self._seg(toy_id), timeout=max(self.timeout, 45.0))

    def disconnect(self, toy_id):
        return self._post("/toys/%s/disconnect" % self._seg(toy_id))

    def switched_off(self, toy_id):
        """Says a toy that lost its link has been switched off by hand: it is no longer thought to be running."""
        return self._post("/toys/%s/switched-off" % self._seg(toy_id))

    def forget(self, toy_id):
        return self.request("DELETE", "/toys/%s" % self._seg(toy_id))

    def patch_toy(self, toy_id, name=None, max_level=None, auto_connect=None, placement=None, resume=None):
        """Renames a toy, changes its highest level, sets whether it is connected by itself whenever it is found, or what it
        does when its link comes back after dropping (`resume`: a dict with any of on, withinSecs and rampSecs)."""
        body = {}
        if name is not None:
            body["name"] = name
        if max_level is not None:
            body["maxLevel"] = max_level
        if auto_connect is not None:
            body["autoConnect"] = bool(auto_connect)
        if placement is not None:
            body["placement"] = placement  # "" for none
        if resume is not None:
            body["resume"] = resume
        return self.request("PATCH", "/toys/%s" % self._seg(toy_id), body=body)

    # ---- placements

    def placements(self):
        """Each placement's name and the highest level a toy there is given."""
        return self._get("/placements")

    def set_placements(self, limits):
        """Adds or changes placements from {name: limit}; a limit of None removes one."""
        return self.request("PATCH", "/placements", body=limits)

    # ---- levels

    def base(self, toy_id, levels):
        """Sets the base levels (one number for every motor, or one for each). Playlists add their offsets to it."""
        return self._put("/toys/%s/base" % self._seg(toy_id), {"levels": levels})

    def run(self, toy_id, levels, secs):
        """Runs the toy at these absolute levels for `secs` seconds, then stops it."""
        return self._post("/toys/%s/run" % self._seg(toy_id), {"levels": levels, "secs": int(secs)})

    def stop(self, toy_id):
        """Stops one toy. Returns {"stopped": [{"toy", "reached"}]}; see unreached()."""
        return self._post("/toys/%s/stop" % self._seg(toy_id))

    def stop_all(self):
        """Stops every toy. Returns {"stopped": [{"toy", "reached"}, ...]} listing every toy, reached or not."""
        return self._post("/stop")

    # ---- Backoff, Defer and Cooldown

    def press_hold(self, kind, toy_id=None):
        """Presses "backoff", "defer" or "cooldown" on one toy, or on every connected toy. A toy already held by the same
        or a stronger one is left as it is. Returns {"kind", "held": [ids], "kept": [{"toy", "kind"}]}."""
        path = "/holds" if toy_id is None else "/toys/%s/holds" % self._seg(toy_id)
        return self._post(path, {"kind": kind})

    def end_holds(self, toy_id=None):
        """Ends early what can be ended (a Backoff only after 10 s). Returns {"ended": [ids]}."""
        return self._post("/holds/end" if toy_id is None else "/toys/%s/holds/end" % self._seg(toy_id))

    def hold_settings(self):
        return self._get("/holds/settings")

    def set_hold_settings(self, **changes):
        """dir ("below"/"above"), amount (0-5), dur (Defer, seconds), cool (Cooldown: 90, 120 or 180)."""
        return self.request("PATCH", "/holds/settings", body=changes)

    # ---- playlists

    def playlist(self, toy_id):
        return self._get("/toys/%s/playlist" % self._seg(toy_id))

    def set_playlist(self, toy_id, items, mode="loop"):
        """Replaces the whole list. Items are {"pat": slug, "dur": seconds, "level": offset}. Starts nothing."""
        return self._put("/toys/%s/playlist" % self._seg(toy_id), {"mode": mode, "items": items})

    def set_mode(self, toy_id, mode):
        return self._put("/toys/%s/playlist/mode" % self._seg(toy_id), {"mode": mode})

    def add_item(self, toy_id, pat, dur, level=0):
        return self._post("/toys/%s/playlist/items" % self._seg(toy_id), {"pat": pat, "dur": int(dur), "level": int(level)})

    def patch_item(self, toy_id, index, dur=None, level=None):
        body = {}
        if dur is not None:
            body["dur"] = int(dur)
        if level is not None:
            body["level"] = int(level)
        return self.request("PATCH", "/toys/%s/playlist/items/%d" % (self._seg(toy_id), index), body=body)

    def delete_item(self, toy_id, index):
        return self.request("DELETE", "/toys/%s/playlist/items/%d" % (self._seg(toy_id), index))

    def move_item(self, toy_id, src, dst):
        return self._post("/toys/%s/playlist/move" % self._seg(toy_id), {"from": src, "to": dst})

    def play(self, toy_id):
        return self._post("/toys/%s/playlist/play" % self._seg(toy_id))

    def pause(self, toy_id):
        return self._post("/toys/%s/playlist/pause" % self._seg(toy_id))

    def next(self, toy_id):
        return self._post("/toys/%s/playlist/next" % self._seg(toy_id))

    def prev(self, toy_id):
        return self._post("/toys/%s/playlist/prev" % self._seg(toy_id))

    def jump(self, toy_id, index):
        return self._post("/toys/%s/playlist/jump" % self._seg(toy_id), {"index": int(index)})

    def save_playlist(self, toy_id, name, replace=False):
        return self._post("/toys/%s/playlist/save" % self._seg(toy_id), {"name": name, "replace": bool(replace)})

    # ---- session

    def session(self):
        return self._get("/session")

    def set_length(self, secs):
        """The session's length in seconds; 0 means until stopped."""
        return self._put("/session", {"length": int(secs)})

    def start_session(self):
        """Runs every connected toy's playlist together. Raises ApiError `empty` if there is nothing to play."""
        return self._post("/session/start")

    def pause_session(self):
        return self._post("/session/pause")

    def stop_session(self):
        """The same as stop_all()."""
        return self._post("/session/stop")

    def save_session(self, name, replace=False):
        return self._post("/session/save", {"name": name, "replace": bool(replace)})

    # ---- library: kinds are waveforms, patterns, playlists, sessions

    def library(self, kind):
        """[{"name", "slug"}, ...]"""
        return self._get("/library/%s" % self._seg(kind))["items"]

    def get(self, kind, slug):
        """One saved file, as the JSON the server keeps."""
        return self._get("/library/%s/%s" % (self._seg(kind), self._seg(slug)))

    def put(self, kind, slug, obj):
        """Creates or replaces a saved file."""
        return self._put("/library/%s/%s" % (self._seg(kind), self._seg(slug)), obj)

    def delete(self, kind, slug):
        """Deletes it. Raises ApiError in_use if something still refers to it."""
        return self.request("DELETE", "/library/%s/%s" % (self._seg(kind), self._seg(slug)))

    def import_file(self, kind, data, fmt, name=None, replace=False):
        """Uploads a waveform or pattern file (bytes) in csv, funscript, json or txt, and saves it."""
        return self._post("/library/%s/import" % self._seg(kind), data=data, content_type="application/octet-stream",
                          query={"format": fmt, "name": name, "replace": "1" if replace else None})

    def load_playlist(self, slug, toy_id):
        """Puts a saved playlist on a toy. Starts nothing."""
        return self._post("/library/playlists/%s/load" % self._seg(slug), query={"toy": toy_id})

    def load_session(self, slug):
        """Replaces every toy's playlist and sets base levels. Starts nothing. Raises ApiError toy_missing."""
        return self._post("/library/sessions/%s/load" % self._seg(slug))

    # ---- settings

    def settings(self):
        return self._get("/settings")

    def patch_settings(self, **changes):
        """For example patch_settings(ui={"theme": "dark"}, safety={"keepAwake": False}). Some need a restart."""
        return self.request("PATCH", "/settings", body=changes)

    def paths(self):
        return self._get("/paths")

    # ---- the live event stream

    def events(self, idle_timeout=40.0):
        """Yields Event(name, data) for each message on /events: `state`, `tick` and `notice`. The first is the whole state.
        The server pings every 15 seconds, so a stream that is quiet for `idle_timeout` seconds has died and
        ServerUnreachable is raised. Use as `for ev in api.events(): ...` and break when done."""
        u = urllib.parse.urlparse(self.url)
        cls = http.client.HTTPSConnection if u.scheme == "https" else http.client.HTTPConnection
        conn = cls(u.hostname, u.port, timeout=idle_timeout)
        try:
            try:
                conn.request("GET", API_PATH + "/events", headers=self._headers({"Accept": "text/event-stream"}))
                resp = conn.getresponse()
                if resp.status != 200:
                    raise self._api_error(resp.status, resp.read())
                name, data = None, []
                while True:
                    line = resp.readline()
                    if not line:
                        raise ServerUnreachable("the event stream from %s closed" % self.url)
                    text = line.decode("utf-8").rstrip("\r\n")
                    if text == "":
                        if data:
                            yield Event(name or "message", json.loads("\n".join(data)))
                        name, data = None, []
                    elif text.startswith(":"):
                        continue
                    elif text.startswith("event:"):
                        name = text[6:].strip()
                    elif text.startswith("data:"):
                        data.append(text[5:][1:] if text[5:6] == " " else text[5:])
            except (OSError, http.client.HTTPException) as e:
                raise ServerUnreachable("lost the event stream from %s (%s)" % (self.url, e)) from None
        finally:
            conn.close()

    def wait_until(self, test, timeout=None):
        """Waits until test(state) is true, and returns that state. Looks at the state now, then at each `state` event.
        Raises WaitTimeout after `timeout` seconds (never, if None). If the stream drops it is opened again."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            st = self.state()
            if test(st):
                return st
            try:
                for ev in self.events(idle_timeout=40.0 if deadline is None else max(1.0, min(40.0, deadline - time.monotonic()))):
                    if deadline is not None and time.monotonic() > deadline:
                        break
                    if ev.name == "state" and test(ev.data):
                        return ev.data
            except ServerUnreachable:
                if deadline is None or time.monotonic() < deadline:
                    time.sleep(1.0)
            if deadline is not None and time.monotonic() > deadline:
                raise WaitTimeout("the state did not change as expected within %s seconds" % timeout)

    def wait_toy(self, toy_id, test, timeout=None):
        """Waits until test(toy) is true for that toy, and returns the toy."""
        st = self.wait_until(lambda s: toy_of(s, toy_id) is not None and test(toy_of(s, toy_id)), timeout)
        return toy_of(st, toy_id)

    # ---- the safe way to run a script

    @contextlib.contextmanager
    def safely(self, toys=None, warn=None):
        """Sends a stop when the block ends, however it ends: finished, an error, Ctrl-C, or SIGTERM.

            with api.safely():
                api.run("edger", 5, 30)

        `toys` limits the stop to those ids; by default every toy is stopped. If the stop does not reach a toy, `warn`
        (default: print to stderr) is called with a message, and when the block itself had no error StopNotReached is raised.
        An error from the block is never replaced by one from the stop."""
        warn = warn or (lambda msg: print("lovensectl: " + msg, file=sys.stderr))
        old = None
        if hasattr(signal, "SIGTERM"):
            try:
                old = signal.signal(signal.SIGTERM, lambda *_: sys.exit(128 + signal.SIGTERM))
            except ValueError:  # not the main thread
                old = None
        try:
            try:
                yield self
            except BaseException:
                self._final_stop(toys, warn)
                raise
            missed, error = self._final_stop(toys, warn)
            if error:
                raise error
            if missed:
                raise StopNotReached(missed)
        finally:
            if old is not None:
                signal.signal(signal.SIGTERM, old)

    def _final_stop(self, toys, warn):
        missed, error = [], None
        try:
            if toys is None:
                missed = unreached(self.stop_all())
            else:
                for t in toys:
                    missed += unreached(self.stop(t))
        except LovenseError as e:
            error = e
            warn("could NOT send the final stop (%s). Toys may still be running; check them." % e)
        if missed:
            warn("the final stop did not reach: %s. They may still be running; check them." % ", ".join(missed))
        return missed, error


# ---------------------------------------------------------------------------------------------------------------------
# The command line
# ---------------------------------------------------------------------------------------------------------------------


class Out:
    """What the commands print: plain lines, or with --json the server's reply."""

    def __init__(self, as_json):
        self.as_json = as_json

    def line(self, text=""):
        if not self.as_json:
            print(text)

    def data(self, obj):
        if self.as_json:
            print(json.dumps(obj, indent=2, sort_keys=True))


def toy_summary(t):
    """One or two lines about a toy, from its state entry."""
    link = t.get("link", "?")
    bits = [link]
    if link == "connected":
        if t.get("battery") is not None:
            bits.append("battery %d%%" % t["battery"])
        if t.get("rssi") is not None:
            bits.append("%d dBm" % t["rssi"])
    elif t.get("mayBeRunning"):
        bits.append("MAY STILL BE RUNNING: use the toy's own button")
    wd = t.get("watchdog") or {}
    if wd.get("state") == "reconnecting":
        bits.append("NOT ANSWERING for %d s, being reconnected" % wd.get("silentSecs", 0))
    elif wd.get("state") == "emergency":
        bits.append("NOT ANSWERING for %d s: SWITCH IT OFF with its own button" % wd.get("silentSecs", 0))
    if link != "connected" and t.get("offlineSecs") is not None:
        bits.append("offline %s%s" % (fmt_ago(t["offlineSecs"]), ", folded away on the page" if t.get("folded") else ""))
    head = "%s (%s)  %s  %s  max %s" % (t.get("name"), t.get("id"), t.get("modelLabel", t.get("model")), ", ".join(bits), t.get("maxLevel"))
    pl = t.get("playlist") or {}
    act = t.get("activity", "idle")
    where = ""
    if pl.get("items"):
        i = pl.get("index", 0)
        cur = pl["items"][i] if 0 <= i < len(pl["items"]) else None
        where = "  playlist %s (%s), %d item%s" % (pl.get("status"), pl.get("mode"), len(pl["items"]), "" if len(pl["items"]) == 1 else "s")
        if cur and pl.get("status") in ("playing", "paused"):
            where += ", on %d: %s %s of %s" % (i + 1, cur["pat"], fmt_time(pl.get("pos")), fmt_time(cur["dur"]))
    out = t.get("output")
    if t.get("hold"):
        h = t["hold"]
        where += "\n    held by %s, %s left%s" % (HOLD_NAME[h["kind"]], fmt_time(h["left"]), " (climbing back)" if h["phase"] == "ramp" else "")
    elif t.get("atBase") and pl.get("status") != "stopped":
        where += "\n    staying at base until this item ends"
    return "%s\n    %s  base %s  sending %s%s%s" % (
        head, act, ",".join(map(str, t.get("base", []))) or "-", ",".join(map(str, out)) if out else "-", where,
        ("" if t.get("autoConnect", True) else "  (not connected by itself)")
        + ("\n    placement %s, up to level %s" % (t["placement"], t.get("cap")) if t.get("placement") else "")
        + ("\n    carries on by itself after a dropped link (within %d s)" % t["resume"]["withinSecs"] if t.get("resume", {}).get("on") else ""))


def warning_text(w):
    if isinstance(w, str):
        return w
    if isinstance(w, dict):
        return w.get("message") or json.dumps(w, sort_keys=True)
    return str(w)


def session_summary(s):
    text = "session %s, %s of %s" % (s.get("status"), fmt_time(s.get("elapsed")), fmt_time(s["length"]) if s.get("length") else "until stopped")
    return text + (" (%s)" % s["name"] if s.get("name") else "")


class Cli:
    def __init__(self, args):
        self.args = args
        self.api = Client(args.url, args.token, args.request_timeout)
        self.out = Out(args.json)

    def toy(self, ref):
        return self.api.find_toy(ref)["id"]

    def confirm(self, toy_id, test, what):
        """Looks at the toy again and checks the change is really there, before saying it happened."""
        for _ in range(8):
            t = self.api.toy(toy_id)
            if test(t):
                return t
            time.sleep(0.15)
        raise LovenseError("the server accepted it, but %s did not show in the toy's state" % what)

    def guard(self, levels, what):
        top = max(levels) if isinstance(levels, list) else levels
        if top > BIG_LEVEL and not self.args.yes:
            raise Refused("%s would set level %d, above %d. Add --yes if you mean it." % (what, top, BIG_LEVEL))

    def pattern(self, text):
        """A pattern's slug, from a slug or a name."""
        items = self.api.library("patterns")
        want = text.strip().casefold()
        for key in ("slug", "name"):
            hit = [i for i in items if i[key].casefold() == want]
            if hit:
                return hit[0]["slug"]
        hit = [i for i in items if i["slug"].startswith(want) or i["name"].casefold().startswith(want)]
        if len(hit) == 1:
            return hit[0]["slug"]
        raise Usage("%s pattern %r. Patterns: %s" % ("more than one" if hit else "no", text, ", ".join(i["slug"] for i in items)))


# ---- reading

def cmd_info(c):
    info = c.api.info()
    info["healthy"] = c.api.health()
    c.out.data(info)
    c.out.line("%s %s, API v%s, at %s" % (info.get("program"), info.get("version"), info.get("apiVersion"), c.api.url))


def cmd_status(c):
    st = c.api.state()
    c.out.data(st)
    c.out.line(session_summary(st["session"]))
    if not st["toys"]:
        c.out.line("no toys yet: `scan`, then `add ADDRESS NAME`, then `connect NAME`")
    for t in st["toys"]:
        c.out.line(toy_summary(t))
        if c.args.full and t.get("playlist", {}).get("items"):
            for n, it in enumerate(t["playlist"]["items"]):
                c.out.line("      %d. %s  %s  level %+d" % (n + 1, it["pat"], fmt_time(it["dur"]), it.get("level", 0)))
    for w in st.get("warnings", []):
        c.out.line("warning: " + warning_text(w))
    if st.get("awake") == "failed":
        c.out.line("warning: the computer is not being kept awake (the sleep lock was refused)")


def cmd_watch(c):
    deadline = time.monotonic() + c.args.seconds if c.args.seconds else None
    seen = 0
    try:
        for ev in c.api.events():
            if deadline and time.monotonic() >= deadline:
                break
            if ev.name == "tick" and not c.args.ticks:
                continue
            seen += 1
            if c.args.json:
                print(json.dumps({"event": ev.name, "data": ev.data}, sort_keys=True), flush=True)
            elif ev.name == "state":
                print("state: %s | %s" % (session_summary(ev.data["session"]), "; ".join(
                    "%s %s %s%s" % (t["name"], t["link"], t["activity"], " out " + ",".join(map(str, t["output"])) if t.get("output") else "")
                    for t in ev.data["toys"]) or "no toys"), flush=True)
            elif ev.name == "notice":
                d = ev.data
                print("notice [%s] %s%s: %s" % (d.get("level"), d.get("toy") + " " if d.get("toy") else "", d.get("code", ""), d.get("message", "")), flush=True)
            else:
                print("tick: %s" % json.dumps(ev.data, sort_keys=True), flush=True)
            if (c.args.count and seen >= c.args.count) or (deadline and time.monotonic() >= deadline):
                break
    except KeyboardInterrupt:
        pass


# ---- toys

def cmd_scan(c):
    r = c.api.scan(c.args.secs)
    c.out.data(r)
    print_found(c, r)


def print_found(c, r):
    found = r.get("found", [])
    if not found:
        c.out.line("no toys found. Is the toy on, in range, and not connected to another app?")
    for f in found:
        c.out.line("%s  %-12s %-8s %4s dBm  %s" % (f["address"], f.get("name"), f.get("model"), f.get("rssi", "?"), "(already added)" if f.get("known") else ""))


def cmd_found(c):
    r = c.api.scan_results()
    c.out.data(r)
    print_found(c, r)


def cmd_add(c):
    a = c.args
    name = a.name
    if not name:
        found = [f for f in c.api.scan_results().get("found", []) if f["address"].casefold() == a.address.casefold()]
        name = found[0]["name"] if found else None
    if not name:
        raise Usage("give the toy a name: add ADDRESS NAME (it was not in the last scan)")
    t = c.api.add_toy(a.address, name, a.model)
    c.out.data(t)
    c.out.line("added %s as '%s' (%s) and saved it: it is connected by itself whenever it is on, next time too. Now: connect %s" % (a.address, t["name"], t["id"], t["id"]))


def cmd_connect(c):
    tid = c.toy(c.args.toy)
    c.out.line("connecting to %s (this can take a few seconds)..." % tid)
    c.api.connect(tid)
    t = c.confirm(tid, lambda t: t["link"] == "connected", "the connection")
    c.out.data(t)
    c.out.line("%s connected" % t["name"] + (", battery %d%%" % t["battery"] if t.get("battery") is not None else "") + ". It was stopped on connecting; nothing runs until you start it.")


def cmd_switched_off(c):
    tid = c.toy(c.args.toy)
    t = c.api.switched_off(tid)
    c.out.data(t)
    c.out.line("%s is no longer thought to be running" % t["name"])


def cmd_disconnect(c):
    tid = c.toy(c.args.toy)
    t = c.api.toy(tid)
    if t.get("activity") != "idle" and not c.args.yes:
        raise Refused("%s is not idle. Stop it first, or add --yes to disconnect anyway." % t["name"])
    r = c.api.disconnect(tid)
    c.confirm(tid, lambda t: t["link"] == "disconnected", "the disconnection")
    c.out.data(r)
    c.out.line("%s disconnected" % t["name"])


def cmd_forget(c):
    tid = c.toy(c.args.toy)
    r = c.api.forget(tid)
    c.out.data(r)
    c.out.line("forgot %s" % tid)


def cmd_rename(c):
    tid = c.toy(c.args.toy)
    t = c.api.patch_toy(tid, name=c.args.name)
    c.out.data(t)
    c.out.line("%s is now called '%s'" % (tid, t["name"]))


def cmd_auto(c):
    tid = c.toy(c.args.toy)
    if c.args.state is None:
        t = c.api.toy(tid)
        c.out.data(t)
        c.out.line("%s is %s" % (t["name"], "connected by itself whenever it is found" if t.get("autoConnect") else "only connected when you ask"))
        return
    on = c.args.state == "on"
    t = c.api.patch_toy(tid, auto_connect=on)
    c.confirm(tid, lambda x: x.get("autoConnect") == on, "the setting")
    c.out.data(t)
    c.out.line("%s %s" % (t["name"], "will be connected by itself whenever it is on and in range (and at start)" if on else "will only be connected when you ask. A link that is lost is still retried"))


def resume_text(r):
    if not r.get("on"):
        return "stays stopped when its link comes back after a drop"
    return "carries on with its playlist when its link comes back within %d s of a drop (told to stop first, then climbs back over %d s)" % (r["withinSecs"], r["rampSecs"])


def cmd_resume(c):
    tid = c.toy(c.args.toy)
    a = c.args
    if a.state is None and a.within is None and a.ramp is None:
        t = c.api.toy(tid)
        c.out.data(t)
        c.out.line("%s %s" % (t["name"], resume_text(t["resume"])))
        return
    patch = {}
    if a.state is not None:
        patch["on"] = a.state == "on"
    if a.within is not None:
        patch["withinSecs"] = a.within
    if a.ramp is not None:
        patch["rampSecs"] = a.ramp
    if a.state == "on" and not a.yes:
        raise Refused("this lets a toy start again by itself after its link drops, with nobody pressing anything. It never does after "
                      "a Backoff, Defer or Cooldown, a Stop or a timed run, and always climbs back from nothing. Add --yes if you mean it.")
    t = c.api.patch_toy(tid, resume=patch)
    c.confirm(tid, lambda x: all(x["resume"].get(k) == v for k, v in patch.items()), "the setting")
    c.out.data(t)
    c.out.line("%s %s" % (t["name"], resume_text(t["resume"])))


def cmd_max(c):
    tid = c.toy(c.args.toy)
    if not 0 <= c.args.level <= LEVEL_MAX:
        raise Usage("the limit is 0 to %d" % LEVEL_MAX)
    t = c.api.patch_toy(tid, max_level=c.args.level)
    c.out.data(t)
    c.out.line("%s will never be sent more than level %d" % (t["name"], t["maxLevel"]))


# ---- placements

def cmd_placements(c):
    name, limit = c.args.name, c.args.limit
    if name is None:
        all_ = c.api.placements()
        c.out.data(all_)
        if not all_:
            c.out.line("no placements yet: `placements NAME LIMIT` adds one")
        users = c.api.toys()
        for n, v in sorted(all_.items()):
            here = [t["name"] for t in users if t.get("placement") == n]
            c.out.line("%s: up to level %d%s" % (n, v, "  (%s)" % ", ".join(here) if here else ""))
        return
    if limit is None:
        raise Usage("say the highest level, like `placements %s 10`, or `none` to remove it" % name)
    if limit != "none" and not (limit.isdigit() and int(limit) <= LEVEL_MAX):
        raise Usage("a limit is a level from 0 to %d, or `none` to remove the placement" % LEVEL_MAX)
    if limit == "none" and name not in c.api.placements():
        raise Usage("there is no placement called %r" % name)
    r = c.api.set_placements({name: None if limit == "none" else int(limit)})
    c.out.data(r)
    c.out.line("%s removed" % name if limit == "none" else "%s: up to level %d" % (name, r[name]))


def cmd_placement(c):
    tid = c.toy(c.args.toy)
    if c.args.name is None:
        t = c.api.toy(tid)
    else:
        t = c.api.patch_toy(tid, placement="" if c.args.name == "none" else c.args.name)
    c.out.data(t)
    where = "has no placement" if not t.get("placement") else "is placed as %s" % t["placement"]
    c.out.line("%s %s, and is given at most level %d" % (t["name"], where, t["cap"]))


# ---- levels

def cmd_base(c):
    tid = c.toy(c.args.toy)
    levels = parse_levels(c.args.levels)
    c.guard(levels, "this")
    r = c.api.base(tid, levels)
    t = c.confirm(tid, lambda t: t["base"] == r["applied"], "the new base level")
    c.out.data(r)
    c.out.line("%s base level is now %s%s" % (t["name"], ",".join(map(str, r["applied"])), "  (limited: you asked for more than it takes)" if r.get("clamped") else ""))


def cmd_run(c):
    tid = c.toy(c.args.toy)
    levels = parse_levels(c.args.levels)
    c.guard(levels, "this")
    secs = parse_duration(c.args.time)
    if secs > MAX_ITEM_SECS:
        raise Usage("a run is at most %s" % fmt_time(MAX_ITEM_SECS))
    if c.args.wait:
        with c.api.safely([tid]):
            r = c.api.run(tid, levels, secs)
            c.out.line("running %s at %s for %s; waiting (Ctrl-C stops it)..." % (tid, ",".join(map(str, r["applied"])), fmt_time(secs)))
            c.api.wait_toy(tid, lambda t: t.get("activity") != "run", timeout=secs + 15)
        c.out.data(r)
        c.out.line("done: %s ran for %s and was stopped" % (tid, fmt_time(secs)))
    else:
        r = c.api.run(tid, levels, secs)
        c.out.data(r)
        c.out.line("running %s at %s for %s, then it stops by itself" % (tid, ",".join(map(str, r["applied"])), fmt_time(secs)) + ("  (limited)" if r.get("clamped") else ""))


def report_stop(c, r):
    c.out.data(r)
    for x in r.get("stopped", []):
        c.out.line("%s: %s" % (x["toy"], "stopped" if x.get("reached") else "NOT REACHED: it is not connected and may still be running. Check it."))
    if not r.get("stopped"):
        c.out.line("there are no toys to stop")
    miss = unreached(r)
    if miss:
        raise StopNotReached(miss)


def cmd_stop(c):
    if c.args.toys:
        r = {"stopped": []}
        for ref in c.args.toys:
            r["stopped"] += c.api.stop(c.toy(ref))["stopped"]
    else:
        r = c.api.stop_all()
    report_stop(c, r)


# ---- Backoff, Defer and Cooldown

def cmd_hold(kind):
    def go(c):
        tid = c.toy(c.args.toy) if c.args.toy else None
        cfg = c.api.hold_settings()
        if kind == "defer" and cfg["dir"] == "above":
            # the one press that can raise a level
            for t in c.api.toys():
                if (tid is None or t["id"] == tid) and t["link"] == "connected" and not t.get("hold"):
                    c.guard(t["deferTo"], "Defer on %s" % t["name"])
        r = c.api.press_hold(kind, tid)
        c.out.data(r)
        what = {"backoff": "off for 60 s, then base until the item ends",
                "defer": "%d %s the current level for %s, then 30 s back" % (cfg["amount"], cfg["dir"], fmt_time(cfg["dur"])),
                "cooldown": "down to base for %d s, then 30 s back" % cfg["cool"]}[kind]
        if r["held"]:
            c.out.line("%s on %s: %s" % (HOLD_NAME[kind], ", ".join(r["held"]), what))
        for k in r["kept"]:
            c.out.line("nothing changed on %s: %s is already in effect" % (k["toy"], HOLD_NAME[k["kind"]]))
    return go


def cmd_end_early(c):
    tid = c.toy(c.args.toy) if c.args.toy else None
    held = [t for t in c.api.toys() if t.get("hold") and (tid is None or t["id"] == tid)]
    if not held:
        raise Refused("nothing is held, so there is nothing to end. Nothing was sent.")
    open_ = [t for t in held if t["hold"]["canEnd"]]
    if not open_:
        waits = [t["hold"]["endIn"] for t in held if t["hold"]["kind"] == "backoff"]
        if waits:
            raise Refused("a Backoff is off at least 10 s: it can be ended in %s. Nothing was sent." % fmt_time(max(1, min(waits))))
        raise Refused("it is already on its way back. Nothing was sent.")
    # ending a Backoff puts the toy straight back to its base level
    for t in open_:
        if t["hold"]["kind"] == "backoff":
            c.guard(t["base"], "ending the Backoff on %s" % t["name"])
    r = c.api.end_holds(tid)
    c.out.data(r)
    c.out.line("ended early on %s" % ", ".join(r["ended"]) if r["ended"] else "nothing was ended")


def cmd_holds(c):
    key, value = c.args.key, c.args.value
    if key is None:
        cfg = c.api.hold_settings()
        c.out.data(cfg)
        c.out.line("Defer goes %d %s the current level for %s; Cooldown lasts %d s. Backoff is 60 s." % (cfg["amount"], cfg["dir"], fmt_time(cfg["dur"]), cfg["cool"]))
        for t in c.api.toys():
            if t.get("hold"):
                c.out.line("%s: held by %s, %s left" % (t["name"], HOLD_NAME[t["hold"]["kind"]], fmt_time(t["hold"]["left"])))
        return
    if value is None:
        raise Usage("say what to set it to, like `holds %s %s`" % (key, {"dir": "below", "amount": "2", "dur": "60s", "cool": "90"}[key]))
    if key == "dir":
        if value not in ("below", "above"):
            raise Usage("dir is below or above")
        v = value
    elif key == "dur":
        v = parse_duration(value)
        if v > MAX_DEFER_SECS:
            raise Usage("a Defer lasts at most %s" % fmt_time(MAX_DEFER_SECS))
    else:
        if not value.isdigit():
            raise Usage("cannot read %r as a number" % value)
        v = int(value)
        if key == "amount" and v > MAX_DEFER_AMOUNT:
            raise Usage("a Defer moves at most %d levels" % MAX_DEFER_AMOUNT)
        if key == "cool" and v not in COOLDOWN_SECS:
            raise Usage("a Cooldown lasts %s seconds" % ", ".join(map(str, COOLDOWN_SECS)))
    r = c.api.set_hold_settings(**{key: v})
    c.out.data(r)
    c.out.line("%s set to %s" % (key, r[key]))


# ---- playlists

def show_playlist(c, tid):
    pl = c.api.playlist(tid)
    c.out.data(pl)
    c.out.line("playlist %s, %s, %d item%s" % (pl["status"], pl["mode"], len(pl["items"]), "" if len(pl["items"]) == 1 else "s"))
    for n, it in enumerate(pl["items"]):
        mark = ">" if n == pl["index"] and pl["status"] in ("playing", "paused") else " "
        c.out.line(" %s %d. %s  %s  level %+d" % (mark, n + 1, it["pat"], fmt_time(it["dur"]), it.get("level", 0)))


def idx(text, what="item number"):
    if not re.fullmatch(r"\d+", str(text)) or int(text) < 1:
        raise Usage("%s must be 1 or more (items are numbered from 1)" % what)
    return int(text) - 1


def cmd_pl_show(c):
    show_playlist(c, c.toy(c.args.toy))


def cmd_pl_set(c):
    tid = c.toy(c.args.toy)
    if c.args.file:
        with (sys.stdin if c.args.file == "-" else open(c.args.file, encoding="utf-8")) as f:
            doc = json.load(f)
        items = doc["items"] if isinstance(doc, dict) else doc
        mode = c.args.mode or (doc.get("mode") if isinstance(doc, dict) else None) or "loop"
    else:
        items = []
        for spec in c.args.items:
            pat, dur, lvl = parse_item(spec)
            items.append({"pat": c.pattern(pat), "dur": dur, "level": lvl})
        mode = c.args.mode or "loop"
    pl = c.api.set_playlist(tid, items, mode)
    c.out.data(pl)
    c.out.line("%s has %d item%s, %s. Nothing is playing." % (tid, len(pl["items"]), "" if len(pl["items"]) == 1 else "s", pl["mode"]))


def cmd_pl_clear(c):
    tid = c.toy(c.args.toy)
    pl = c.api.set_playlist(tid, [], c.api.playlist(tid)["mode"])
    c.out.data(pl)
    c.out.line("%s's playlist is empty" % tid)


def cmd_pl_add(c):
    tid = c.toy(c.args.toy)
    r = c.api.add_item(tid, c.pattern(c.args.pattern), parse_duration(c.args.time), parse_offset(c.args.level))
    c.out.data(r)
    c.out.line("added as item %d" % (r["index"] + 1))


def cmd_pl_edit(c):
    tid = c.toy(c.args.toy)
    if c.args.time is None and c.args.level is None:
        raise Usage("say what to change: --time and/or --level")
    pl = c.api.patch_item(tid, idx(c.args.item), parse_duration(c.args.time) if c.args.time else None,
                          parse_offset(c.args.level) if c.args.level is not None else None)
    c.out.data(pl)
    c.out.line("item %s changed" % c.args.item)


def cmd_pl_remove(c):
    tid = c.toy(c.args.toy)
    pl = c.api.delete_item(tid, idx(c.args.item))
    c.out.data(pl)
    c.out.line("item %s removed; %d left" % (c.args.item, len(pl["items"])))


def cmd_pl_move(c):
    tid = c.toy(c.args.toy)
    pl = c.api.move_item(tid, idx(c.args.src, "the first number"), idx(c.args.dst, "the second number"))
    c.out.data(pl)
    c.out.line("moved item %s to position %s" % (c.args.src, c.args.dst))


def cmd_pl_mode(c):
    tid = c.toy(c.args.toy)
    pl = c.api.set_mode(tid, c.args.mode)
    c.confirm(tid, lambda t: t["playlist"]["mode"] == c.args.mode, "the mode")
    c.out.data(pl)
    c.out.line("%s plays %s" % (tid, c.args.mode))


def transport(name, verb, want):
    def go(c):
        tid = c.toy(c.args.toy)
        pl = getattr(c.api, name)(tid)
        if want:
            c.confirm(tid, lambda t: t["playlist"]["status"] in want, "the playlist %s" % verb)
        c.out.data(pl)
        c.out.line("%s: playlist %s (item %d of %d)" % (tid, pl["status"], pl["index"] + 1, len(pl["items"])))
    return go


def cmd_pl_jump(c):
    tid = c.toy(c.args.toy)
    pl = c.api.jump(tid, idx(c.args.item))
    c.out.data(pl)
    c.out.line("%s: on item %d (%s)" % (tid, pl["index"] + 1, pl["status"]))


def cmd_pl_save(c):
    tid = c.toy(c.args.toy)
    r = c.api.save_playlist(tid, c.args.name, c.args.replace)
    c.out.data(r)
    c.out.line("saved playlist '%s' as %s" % (c.args.name, r["slug"]))


def cmd_pl_load(c):
    tid = c.toy(c.args.toy)
    pl = c.api.load_playlist(c.args.slug, tid)
    c.out.data(pl)
    c.out.line("loaded '%s' onto %s (%d items). Nothing is playing." % (c.args.slug, tid, len(pl["items"])))


# ---- session

def cmd_session_show(c):
    s = c.api.session()
    c.out.data(s)
    c.out.line(session_summary(s))
    for w in s.get("warnings", []):
        c.out.line("warning: " + warning_text(w))


def cmd_session_length(c):
    secs = parse_duration(c.args.time, allow_zero=True)
    if secs > MAX_SESSION_SECS:
        raise Usage("a session is at most %s" % fmt_time(MAX_SESSION_SECS))
    s = c.api.set_length(secs)
    c.out.data(s)
    c.out.line("session length is %s" % (fmt_time(secs) if secs else "until stopped"))


def cmd_session_start(c):
    st = c.api.state()
    ready = [t for t in st["toys"] if t["link"] == "connected" and t["playlist"]["items"]]
    left = [t["name"] for t in st["toys"] if t not in ready]
    s = c.api.start_session()
    c.confirm(ready[0]["id"], lambda t: t["activity"] == "playlist", "the playlist running") if ready else None
    c.out.data(s)
    c.out.line("session started with %s%s" % (", ".join(t["name"] for t in ready) or "nobody", "; left out (not connected or nothing to play): " + ", ".join(left) if left else ""))


def cmd_session_pause(c):
    s = c.api.pause_session()
    c.out.data(s)
    c.out.line("session %s" % s["status"])


def cmd_session_save(c):
    r = c.api.save_session(c.args.name, c.args.replace)
    c.out.data(r)
    c.out.line("saved session '%s' as %s" % (c.args.name, r["slug"]))


def cmd_session_load(c):
    r = c.api.load_session(c.args.slug)
    c.out.data(r)
    c.out.line("loaded session '%s'. Base levels are set; nothing is playing. Start it with `session start`." % c.args.slug)


def cmd_session_new(c):
    """Writes a saved session from the command line. Nothing on any toy is read into it, changed or started."""
    a = c.args
    name = a.name.strip()
    slug = slug_of(name)
    if not slug:
        raise Usage("a session's name needs at least one letter or digit")
    toy = c.api.find_toy(a.toy)
    motors = len(toy["motors"])
    base = parse_levels(a.base)
    base = base if isinstance(base, list) else [base] * motors
    if len(base) != motors:
        raise Usage("%s takes %s" % (toy["name"], "one level" if motors == 1 else "1 or %d levels" % motors))
    c.guard(base, "this session")

    items = []
    for spec in a.items:
        ref, dur, level = parse_item(spec)
        pat = c.pattern(ref)
        # the server saves a session without looking, and only refuses it when it is loaded
        if toy["model"] not in c.api.get("patterns", pat)["toys"]:
            raise Usage("the pattern %s is not listed for %s (a %s)" % (pat, toy["name"], toy["model"]))
        items.append({"pat": pat, "dur": dur, "level": level})
    entry = {"toy": toy["id"], "base": base, "mode": a.mode, "items": items}
    if a.placement is not None:
        if a.placement not in c.api.placements():
            raise Usage("there is no placement called %r" % a.placement)
        entry["placement"] = a.placement

    length = None if a.length is None else parse_duration(a.length, allow_zero=True)
    if length is not None and length > MAX_SESSION_SECS:
        raise Usage("a session is at most %s" % fmt_time(MAX_SESSION_SECS))

    exists = any(i["slug"] == slug for i in c.api.library("sessions"))
    if a.add:
        if not exists:
            raise Usage("there is no saved session %s to add to" % slug)
        doc = c.api.get("sessions", slug)
        doc["toys"] = [t for t in doc["toys"] if t["toy"] != toy["id"]] + [entry]
        if length is not None:
            doc["length"] = length
    else:
        if exists and not a.replace:
            raise Refused("a session %s is already saved; --replace overwrites it, --add puts this toy into it" % slug)
        doc = {"name": name, "length": length or 0, "toys": [entry]}

    saved = c.api.put("sessions", slug, doc)
    c.out.data(saved)
    who = ", ".join(t["toy"] for t in saved["toys"])
    c.out.line("saved session %s for %s, %s. Nothing was loaded or started; `session load %s` loads it."
               % (slug, who, fmt_time(saved["length"]) if saved["length"] else "until stopped", slug))


def cmd_session_wait(c):
    st = c.api.wait_until(lambda s: s["session"]["status"] == c.args.state, c.args.timeout)
    c.out.data(st["session"])
    c.out.line(session_summary(st["session"]))


# ---- library

def cmd_lib_list(c):
    items = c.api.library(c.args.kind)
    c.out.data(items)
    for i in items:
        c.out.line("%-24s %s" % (i["slug"], i["name"]))
    if not items:
        c.out.line("nothing saved in %s" % c.args.kind)


def cmd_lib_show(c):
    obj = c.api.get(c.args.kind, c.args.slug)
    if c.args.output:
        with open(c.args.output, "w", encoding="utf-8") as f:
            json.dump(obj, f, indent=2, sort_keys=True)
            f.write("\n")
        c.out.line("saved to %s" % c.args.output)
    else:
        print(json.dumps(obj, indent=2, sort_keys=True))


def cmd_lib_put(c):
    with (sys.stdin if c.args.file == "-" else open(c.args.file, encoding="utf-8")) as f:
        obj = json.load(f)
    r = c.api.put(c.args.kind, c.args.slug, obj)
    c.out.data(r)
    c.out.line("saved %s/%s" % (c.args.kind, c.args.slug))


def cmd_lib_delete(c):
    r = c.api.delete(c.args.kind, c.args.slug)
    c.out.data(r)
    c.out.line("deleted %s/%s" % (c.args.kind, c.args.slug))


IMPORT_FORMATS = {".csv": "csv", ".txt": "txt", ".funscript": "funscript", ".json": "json"}


def cmd_lib_import(c):
    a = c.args
    fmt = a.format or IMPORT_FORMATS.get(os.path.splitext(a.file)[1].lower())
    if not fmt:
        raise Usage("cannot tell the format from the name; add --format csv|funscript|json|txt")
    name = a.name or os.path.splitext(os.path.basename(a.file))[0]
    with open(a.file, "rb") as f:
        data = f.read()
    r = c.api.import_file(a.kind, data, fmt, name, a.replace)
    c.out.data(r)
    if r.get("pattern"):
        c.out.line("imported %s as pattern '%s' (with waveform%s %s)" % (a.file, r["pattern"], "" if len(r.get("waveforms", [])) == 1 else "s", ", ".join(r.get("waveforms", []))))
    else:
        c.out.line("imported %s as waveform%s %s" % (a.file, "" if len(r.get("waveforms", [])) == 1 else "s", ", ".join(r.get("waveforms", [])) or name))


# ---- settings

def parse_bool(text):
    t = text.strip().lower()
    if t in ("on", "true", "yes", "1"):
        return True
    if t in ("off", "false", "no", "0"):
        return False
    raise Usage("cannot read %r as on or off" % text)


SETTING_KEYS = {
    "theme": (("ui", "theme"), str), "libDur": (("ui", "libDur"), int), "foldOfflineMins": (("ui", "foldOfflineMins"), int),
    "stopOnStart": (("safety", "stopOnStart"), parse_bool), "keepAwake": (("safety", "keepAwake"), parse_bool),
    "silentSecs": (("safety", "silentSecs"), int), "escalateSecs": (("safety", "escalateSecs"), int),
    "allowOpenAccess": (("safety", "allowOpenAccess"), parse_bool),
    "maxTotalMb": (("log", "maxTotalMb"), int), "maxFileMb": (("log", "maxFileMb"), int),
    "eventsFile": (("log", "eventsFile"), str),
    "placementFile": (("log", "placementFile"), str),
    "port": ((None, "port"), int), "bind": ((None, "bind"), lambda v: [x for x in re.split(r"[,\s]+", v) if x]),
    "token": ((None, "token"), lambda v: v or None),
}


def cmd_settings_show(c):
    s = c.api.settings()
    c.out.data(s)
    for k, v in sorted(s.items()):
        c.out.line("%-8s %s" % (k, json.dumps(v)))


def cmd_settings_set(c):
    key = c.args.key
    if key not in SETTING_KEYS:
        raise Usage("settings you can change: %s" % ", ".join(sorted(SETTING_KEYS)))
    (group, name), conv = SETTING_KEYS[key]
    try:
        value = conv(c.args.value)
    except ValueError:
        raise Usage("cannot read %r for %s" % (c.args.value, key)) from None
    if key == "bind" and not c.args.yes:
        raise Refused("bind decides who can reach the toys (wifi means anyone on the network). Add --yes if you mean it.")
    if key == "allowOpenAccess" and value and not c.args.yes:
        raise Refused("this lets a session start although anyone who can reach the program could drive the toys. Add --yes if you mean it.")
    r = c.api.patch_settings(**({group: {name: value}} if group else {name: value}))
    c.out.data(r)
    c.out.line("%s set" % key)
    if r.get("restartNeeded"):
        c.out.line("restart the server for that to take effect")
    if key == "token":
        c.out.line("from now on, send the token: --token, or LOVENSE_TOKEN" if value else "the server no longer asks for a token")


def cmd_paths(c):
    p = c.api.paths()
    c.out.data(p)
    for k, v in sorted(p.items()):
        c.out.line("%-12s %s" % (k, v))


# ---- waiting

def cmd_wait(c):
    tid = c.toy(c.args.toy)
    tests = {
        "idle": lambda t: t.get("activity") == "idle",
        "connected": lambda t: t.get("link") == "connected",
        "disconnected": lambda t: t.get("link") == "disconnected",
        "playing": lambda t: t["playlist"]["status"] == "playing",
        "paused": lambda t: t["playlist"]["status"] == "paused",
        "stopped": lambda t: t["playlist"]["status"] == "stopped",
    }
    t = c.api.wait_toy(tid, tests[c.args.state], c.args.timeout)
    c.out.data(t)
    c.out.line("%s is %s" % (t["name"], c.args.state))


def cmd_manual(c):
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "README.md")
    try:
        with open(path, encoding="utf-8") as f:
            sys.stdout.write(f.read())
    except OSError:
        raise LovenseError("the manual (README.md) is not next to this script") from None


# ---- the parser

def build_parser():
    p = argparse.ArgumentParser(prog="lovensectl.py", description=__doc__.split("\n\n")[0],
                                epilog="`lovensectl.py manual` prints the full manual. Exit codes: 0 done, 1 not done, 2 bad request, "
                                       "3 server not reachable, 4 a stop did not reach a toy.")
    p.add_argument("--url", help="the server (default: $LOVENSE_URL, else the port in preferences.json, else %s)" % DEFAULT_URL)
    p.add_argument("--token", help="the bearer token, if the server has one (default: $LOVENSE_TOKEN, else preferences.json)")
    p.add_argument("--json", action="store_true", help="print the server's reply as JSON instead of a sentence")
    p.add_argument("--request-timeout", type=float, default=15.0, help="seconds to wait for each reply (default 15; scan and connect allow longer)")
    p.add_argument("-y", "--yes", action="store_true", help="allow what is otherwise refused: levels above %d, changing bind, disconnecting a busy toy" % BIG_LEVEL)
    # the same options may also come after the command (`status --json`); SUPPRESS keeps them from overwriting what came first
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--url", default=argparse.SUPPRESS, help=argparse.SUPPRESS)
    common.add_argument("--token", default=argparse.SUPPRESS, help=argparse.SUPPRESS)
    common.add_argument("--json", action="store_true", default=argparse.SUPPRESS, help=argparse.SUPPRESS)
    common.add_argument("--request-timeout", type=float, default=argparse.SUPPRESS, help=argparse.SUPPRESS)
    common.add_argument("-y", "--yes", action="store_true", default=argparse.SUPPRESS, help=argparse.SUPPRESS)
    sub = p.add_subparsers(dest="command", metavar="COMMAND")
    sub.required = True

    def cmd(name, func, help_, *args, parent=sub, **kw):
        sp = parent.add_parser(name, help=help_, description=help_, parents=[common], **kw)
        for a, k in args:
            sp.add_argument(*a if isinstance(a, tuple) else (a,), **k)
        sp.set_defaults(func=func)
        return sp

    A = lambda *a, **k: (a, k)  # noqa: E731
    toy = A("toy", help="the toy: its id, its name, or the start of either")

    cmd("info", cmd_info, "the server's name, version and API version")
    cmd("status", cmd_status, "toys, session and warnings", A("--full", action="store_true", help="also list each playlist"))
    cmd("watch", cmd_watch, "follow the live events until Ctrl-C", A("--ticks", action="store_true", help="also show the four-a-second ticks"),
        A("--count", type=int, help="stop after this many events"), A("--for", dest="seconds", type=float, help="stop after this many seconds"))
    cmd("manual", cmd_manual, "print the full manual")

    cmd("scan", cmd_scan, "look for toys", A("secs", nargs="?", type=float, help="how long, in seconds (default 8)"))
    cmd("found", cmd_found, "the toys found by the last scan")
    cmd("add", cmd_add, "add a found toy", A("address"), A("name", nargs="?", help="default: the name it advertises"), A("--model", choices=["edge", "hush", "machine"]))
    cmd("connect", cmd_connect, "connect a toy (waits up to ~10 seconds); it is stopped on connecting", toy)
    cmd("disconnect", cmd_disconnect, "disconnect a toy", toy)
    cmd("switched-off", cmd_switched_off, "say a toy that lost its link has been switched off by hand (clears its warning)", toy)
    cmd("forget", cmd_forget, "forget a toy (it must be disconnected)", toy)
    cmd("rename", cmd_rename, "rename a toy", toy, A("name"))
    cmd("auto", cmd_auto, "whether a saved toy is connected by itself whenever it is found (on or off; no value shows it)", toy, A("state", nargs="?", choices=["on", "off"]))
    cmd("resume", cmd_resume, "whether a toy carries on with its playlist by itself when its link comes back after a drop (on needs --yes; no value shows it)",
        toy, A("state", nargs="?", choices=["on", "off"]), A("--within", type=int, help="carry on only if the link is back within this many seconds (1 to 3600)"),
        A("--ramp", type=int, help="climb back from nothing over this many seconds (0 to 120)"))
    cmd("max", cmd_max, "set the highest level a toy will ever be sent", toy, A("level", type=int))

    cmd("placements", cmd_placements, "the placements and their highest levels; add, change or remove one",
        A("name", nargs="?"), A("limit", nargs="?", help="a level from 0 to 20, or none to remove"))
    cmd("placement", cmd_placement, "say where a toy is being used (a placement's name, or none; no value shows it)", toy, A("name", nargs="?"))

    cmd("base", cmd_base, "set base levels (one number for every motor, or one for each: 5 or 5,3)", toy, A("levels", nargs="+"))
    cmd("run", cmd_run, "run at exact levels for a time, then stop (5 30s, or 5,3 2m)", toy, A("levels"), A("time"),
        A("--wait", action="store_true", help="wait until it has finished; Ctrl-C stops the toy"))
    cmd("stop", cmd_stop, "stop toys (all, or the ones named). Exit status 4 if a stop did not reach a toy", A("toys", nargs="*", metavar="toy"))

    which = A("toy", nargs="?", help="one toy; without it, every connected toy")
    cmd("backoff", cmd_hold("backoff"), "off for 60 s, then base until the item ends", which)
    cmd("defer", cmd_hold("defer"), "a set amount below (or above) the current level for a while, then 30 s back", which)
    cmd("cooldown", cmd_hold("cooldown"), "down to base for a while, then 30 s back", which)
    cmd("end-early", cmd_end_early, "end a Backoff (after 10 s), Defer or Cooldown early", which)
    cmd("holds", cmd_holds, "show what Backoff, Defer and Cooldown are doing and set to; or change a setting",
        A("key", nargs="?", choices=["dir", "amount", "dur", "cool"]), A("value", nargs="?"))

    pl = sub.add_parser("playlist", help="a toy's playlist", description="a toy's playlist", parents=[common])
    plsub = pl.add_subparsers(dest="sub", metavar="SUBCOMMAND")
    plsub.required = True
    cmd("show", cmd_pl_show, "show the playlist", toy, parent=plsub)
    sp = cmd("set", cmd_pl_set, "replace the playlist (nothing starts). Items are PATTERN:TIME[:LEVEL]", toy,
             A("items", nargs="*", metavar="ITEM"), A("--mode", choices=["once", "loop", "shuffle"]),
             A("--file", help="read {\"mode\", \"items\"} or a list of items from a JSON file (- for stdin)"), parent=plsub)
    cmd("clear", cmd_pl_clear, "empty the playlist", toy, parent=plsub)
    cmd("add", cmd_pl_add, "add an item at the end", toy, A("pattern"), A("time"), A("--level", default="0", help="offset added to the base, like +3 or -2"), parent=plsub)
    cmd("edit", cmd_pl_edit, "change an item's time or level", toy, A("item", help="item number, from 1"), A("--time"), A("--level"), parent=plsub)
    cmd("remove", cmd_pl_remove, "remove an item", toy, A("item"), parent=plsub)
    cmd("move", cmd_pl_move, "move an item; what is playing keeps playing", toy, A("src", metavar="from"), A("dst", metavar="to"), parent=plsub)
    cmd("mode", cmd_pl_mode, "once, loop or shuffle", toy, A("mode", choices=["once", "loop", "shuffle"]), parent=plsub)
    cmd("jump", cmd_pl_jump, "play this item now", toy, A("item"), parent=plsub)
    cmd("save", cmd_pl_save, "save the playlist in the library", toy, A("name"), A("--replace", action="store_true"), parent=plsub)
    cmd("load", cmd_pl_load, "put a saved playlist on a toy (nothing starts)", toy, A("slug"), parent=plsub)
    for name, verb, want in (("play", "playing", ("playing",)), ("pause", "paused", ("paused",)), ("next", "moved on", None), ("prev", "moved back", None)):
        help_ = {"play": "start (or resume) the playlist", "pause": "pause the playlist", "next": "go to the next item", "prev": "go to the previous item"}[name]
        cmd(name, transport(name, verb, want), help_, toy, parent=plsub)
        cmd(name, transport(name, verb, want), help_ + " (same as playlist %s)" % name, toy)

    se = sub.add_parser("session", help="the session: every toy's playlist together", description="the session", parents=[common])
    sesub = se.add_subparsers(dest="sub", metavar="SUBCOMMAND")
    sesub.required = True
    cmd("show", cmd_session_show, "the session's state", parent=sesub)
    cmd("length", cmd_session_length, "set the length (90m, 2h, or 0 for until stopped)", A("time"), parent=sesub)
    cmd("start", cmd_session_start, "start every connected toy's playlist", parent=sesub)
    cmd("pause", cmd_session_pause, "pause the session", parent=sesub)
    cmd("stop", cmd_stop, "stop everything (the same as `stop`)", A("toys", nargs="*", metavar="toy"), parent=sesub)
    cmd("save", cmd_session_save, "save the session", A("name"), A("--replace", action="store_true"), parent=sesub)
    sn = cmd("new", cmd_session_new, "write a saved session without loading or starting anything. Items are PATTERN:TIME[:LEVEL]", A("name"),
             A("items", nargs="+", metavar="ITEM"), A("--toy", required=True, help="the toy the items are for"),
             A("--base", required=True, help="its base level: 5, or 5,3 for two motors"),
             A("--length", help="90m, 2h, or 0 for until stopped (the default)"),
             A("--placement", help="without it the toy keeps the placement it has when the session is loaded"),
             A("--mode", choices=["once", "loop", "shuffle"], default="loop"), parent=sesub)
    over = sn.add_mutually_exclusive_group()
    over.add_argument("--replace", action="store_true", help="overwrite a saved session of this name")
    over.add_argument("--add", action="store_true", help="put this toy into a saved session, keeping its other toys")
    cmd("load", cmd_session_load, "load a saved session (nothing starts)", A("slug"), parent=sesub)
    cmd("wait", cmd_session_wait, "wait until the session is stopped, running or paused", A("state", choices=["stopped", "running", "paused"]),
        A("--timeout", type=float, help="give up after this many seconds (exit status 1)"), parent=sesub)

    lib = sub.add_parser("library", help="saved waveforms, patterns, playlists and sessions", description="the library", parents=[common])
    kinds = ["waveforms", "patterns", "playlists", "sessions"]
    libsub = lib.add_subparsers(dest="sub", metavar="SUBCOMMAND")
    libsub.required = True
    cmd("list", cmd_lib_list, "list what is saved", A("kind", choices=kinds), parent=libsub)
    cmd("show", cmd_lib_show, "print one saved file", A("kind", choices=kinds), A("slug"), A("-o", "--output", help="write it to this file instead"), parent=libsub)
    cmd("put", cmd_lib_put, "create or replace a saved file from JSON", A("kind", choices=kinds), A("slug"), A("file", help="a JSON file (- for stdin)"), parent=libsub)
    cmd("delete", cmd_lib_delete, "delete a saved file (refused while something uses it)", A("kind", choices=kinds), A("slug"), parent=libsub)
    cmd("import", cmd_lib_import, "import a csv, funscript, json or txt file as a waveform or pattern", A("kind", choices=["waveforms", "patterns"]),
        A("file"), A("--format", choices=["csv", "funscript", "json", "txt"]), A("--name"), A("--replace", action="store_true"), parent=libsub)

    st = sub.add_parser("settings", help="the server's settings", description="the server's settings", parents=[common])
    stsub = st.add_subparsers(dest="sub", metavar="SUBCOMMAND")
    stsub.required = True
    cmd("show", cmd_settings_show, "show the settings", parent=stsub)
    cmd("set", cmd_settings_set, "change one: %s" % ", ".join(sorted(SETTING_KEYS)), A("key"), A("value", help="on/off, a number, text; for bind a comma list; for token empty text removes it"), parent=stsub)
    cmd("paths", cmd_paths, "where the files are kept")

    cmd("wait", cmd_wait, "wait until a toy is idle, connected, disconnected, playing, paused or stopped", toy,
        A("state", choices=["idle", "connected", "disconnected", "playing", "paused", "stopped"]), A("--timeout", type=float, help="give up after this many seconds (exit status 1)"))
    return p


def explain(e):
    """The message to print for an error, and the exit status."""
    if isinstance(e, StopNotReached):
        return str(e), EXIT_NOT_STOPPED
    if isinstance(e, ServerUnreachable):
        return "%s. Is the server running? (systemctl --user status lovense-webserver-direct)" % e, EXIT_NO_SERVER
    if isinstance(e, ApiError):
        text = e.message or e.code
        if e.code == "unauthorized":
            text += " (use --token or LOVENSE_TOKEN)"
        elif e.code == "link_lost":
            text += ". The toy may still be running; `connect` it again (that stops it)."
        elif e.code == "connect_failed" and e.extra.get("retrying"):
            text += " (the server keeps trying in the background)"
        return "%s [%s]" % (text, e.code), EXIT_USAGE if e.code in BAD_REQUEST_CODES else EXIT_FAILED
    if isinstance(e, (Usage, Refused)):
        return str(e), EXIT_USAGE
    return str(e), EXIT_FAILED


def main(argv=None):
    try:
        args = build_parser().parse_args(argv)
    except SystemExit as e:             # argparse has already said what is wrong; --help (status 0) goes through as it is
        if e.code in (0, None):
            raise
        return EXIT_USAGE
    try:
        args.func(Cli(args))
    except LovenseError as e:
        msg, code = explain(e)
        print("lovensectl: " + msg, file=sys.stderr)
        return code
    except (FileNotFoundError, PermissionError, IsADirectoryError) as e:
        print("lovensectl: cannot read or write %s: %s" % (e.filename, e.strerror), file=sys.stderr)
        return EXIT_USAGE
    except json.JSONDecodeError as e:
        print("lovensectl: that is not valid JSON (%s)" % e, file=sys.stderr)
        return EXIT_USAGE
    except KeyboardInterrupt:
        print("lovensectl: interrupted", file=sys.stderr)
        return 130
    except BrokenPipeError:
        with contextlib.suppress(Exception):
            sys.stdout = None
        return EXIT_OK
    return EXIT_OK


if __name__ == "__main__":
    sys.exit(main())
