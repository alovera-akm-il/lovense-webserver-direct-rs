/* The page. It has no commands of its own: everything goes through the HTTP API (docs/API.md), and what it shows comes
 * from the server's event stream. Nothing here is simulated. */
'use strict';

const API = '/api/v1';
const HZ = 10;
const LENGTHS = [0, 900, 1800, 2700, 3600, 5400, 7200, 10800, 14400, 21600, 28800];   // 0 = until stopped
const MODELS = { edge: 'Edge 2', hush: 'Hush 2', machine: 'Mini Sex Machine' };
const SCOPE_SECS = 30;
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
const pad2 = n => String(n).padStart(2, '0');
const mmss = s => { s = Math.floor(s); const h = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60); return h ? `${h}:${pad2(m)}:${pad2(s % 60)}` : `${m}:${pad2(s % 60)}`; };
const lenLabel = s => (!s ? 'Until stopped' : s < 3600 ? `${s / 60} min` : `${Math.floor(s / 3600)} h${s % 3600 ? ` ${s % 3600 / 60} min` : ''}`);
const stepFor = d => (d < 60 ? 5 : d < 600 ? 30 : 300);
const slug = s => s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 60) || 'untitled';
const css = v => getComputedStyle(document.documentElement).getPropertyValue(v).trim();
const sleep = ms => new Promise(r => setTimeout(r, ms));
const hue = s => { let h = 0; for (const c of s) h = (h * 31 + c.charCodeAt(0)) % 360; return h; };

const S = {
  st: null,                       // the server's state
  lib: { waveforms: [], patterns: [], playlists: [], sessions: [] },
  wf: {}, pat: {}, pl: {},        // saved files, by slug
  hist: {},                       // recent output of each toy, for the graph
  shown: null, view: 'console', kind: 'waveforms', filter: 'all', picked: null,
  online: false, theme: 'system', busy: new Set()
};
const last = {};
const TOKEN_KEY = 'lovense-token';
let token = sessionStorage.getItem(TOKEN_KEY) || localStorage.getItem(TOKEN_KEY) || '';
/** Keeps the access token for this tab, or (when asked to remember) for this browser; '' forgets it. */
function keepToken(t, remember) {
  token = t;
  sessionStorage.removeItem(TOKEN_KEY); localStorage.removeItem(TOKEN_KEY);
  if (t) (remember ? localStorage : sessionStorage).setItem(TOKEN_KEY, t);
}
const tokenRemembered = () => !!localStorage.getItem(TOKEN_KEY);

/* ---------- talking to the server ---------- */
class ApiErr extends Error { constructor(code, msg, info) { super(msg); this.code = code; this.info = info || {}; } }

async function api(method, path, body, opts = {}) {
  const headers = {};
  if (token) headers.Authorization = 'Bearer ' + token;
  let payload;
  if (body !== undefined) {
    if (opts.raw) payload = body; else { headers['Content-Type'] = 'application/json'; payload = JSON.stringify(body); }
  }
  const sent = token;
  let r;
  try { r = await fetch(API + path, { method, headers, body: payload }); }
  catch { throw new ApiErr('unreachable', 'The server cannot be reached.'); }
  if (r.status === 401 && !opts.retried) {
    await reauth(sent);
    return api(method, path, body, { ...opts, retried: true });
  }
  const j = await r.json().catch(() => null);
  if (!r.ok) throw new ApiErr(j?.error?.code || 'error', j?.error?.message || r.statusText, j?.error);
  return j;
}

/** The server refused the token `sent`: drop it if it is still the one held, and ask for the right one. */
async function reauth(sent) {
  if (token !== sent) return;           // someone already signed in again while this request was in flight
  keepToken('', false);
  await signIn(sent ? 'The token this page had was refused, so it was forgotten.' : '');
}
let signing = null;
/** Asks for the access token in a dialog that stays until the server accepts one. Many callers share one dialog. */
function signIn(why) {
  if (signing) return signing;
  signing = new Promise(res => {
    const d = $('#signin');
    d.innerHTML = `<form method="dialog"><div class="dlg-head"><h3>Sign in</h3></div><div class="dlg-body">
      <p>This server needs its access token before it will show or drive the toys.${why ? ' ' + esc(why) : ''}</p>
      <label class="field"><span class="label">Access token</span><input type="password" id="siTok" autocomplete="current-password" spellcheck="false"></label>
      <label class="row"><input type="checkbox" id="siRem"> <span>Remember it on this device</span></label>
      <p class="fine err" id="siErr" role="alert" hidden></p></div>
      <div class="dlg-foot"><button class="btn btn-ink" id="siGo" value="ok">Sign in</button></div></form>`;
    const input = $('#siTok', d), err = $('#siErr', d), go = $('#siGo', d);
    const fail = m => { err.textContent = m; err.hidden = false; go.disabled = false; input.select(); };
    d.oncancel = e => e.preventDefault();
    d.querySelector('form').onsubmit = async ev => {
      ev.preventDefault();
      const t = input.value.trim();
      if (!t) return;
      go.disabled = true; err.hidden = true;
      let r;
      try { r = await fetch(API + '/state', { headers: { Authorization: 'Bearer ' + t } }); }
      catch { return fail('The server cannot be reached.'); }
      if (r.status === 401) return fail('That is not the token.');
      keepToken(t, $('#siRem', d).checked);
      d.oncancel = null; d.close(); res(true);
    };
    d.showModal(); input.focus();
  }).finally(() => { signing = null; });
  return signing;
}

let toastTimer;
function toast(msg, bad) {
  const t = $('#toast');
  t.textContent = msg; t.className = 'toast' + (bad ? ' bad' : ''); t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, bad ? 8000 : 3500);
}
/** Runs a request; on failure shows the server's message and returns null. */
async function run(fn, ok) {
  try { const r = await fn(); if (ok) toast(ok); return r ?? true; }
  catch (e) { toast(e.message, true); return null; }
}

/* ---------- dialogs ---------- */
function dialog(html, sheet) {
  const d = $(sheet ? '#sheet' : '#dlg');
  d.innerHTML = html;
  d.onclick = null; d.oncancel = null; d.onclose = null; d.onchange = null;
  if (!d.open) d.showModal();
  return d;
}
const ask = (message, okLabel = 'OK') => new Promise(res => {
  const d = dialog(`<div class="dlg-body"><p>${esc(message)}</p></div><div class="dlg-foot"><button type="button" class="btn" data-r="0">Cancel</button><button type="button" class="btn btn-ink" data-r="1">${esc(okLabel)}</button></div>`);
  d.onclick = e => { const b = e.target.closest('[data-r]'); if (b) { d.close(); res(b.dataset.r === '1'); } };
  d.onclose = () => res(false);
});
const askName = (title, value = '', okLabel = 'Save') => new Promise(res => {
  const d = dialog(`<form method="dialog"><div class="dlg-head"><h3>${esc(title)}</h3></div><div class="dlg-body"><input type="text" id="nm" maxlength="80" value="${esc(value)}" autocomplete="off"></div><div class="dlg-foot"><button type="button" class="btn" data-r="0">Cancel</button><button class="btn btn-ink" value="ok">${esc(okLabel)}</button></div></form>`);
  const input = $('#nm', d); input.select();
  let done = false;
  const fin = v => { if (!done) { done = true; res(v); } };
  d.onclick = e => { if (e.target.closest('[data-r]')) { d.close(); fin(null); } };
  d.querySelector('form').onsubmit = () => fin(input.value.trim() || null);
  d.onclose = () => fin(null);
});

/* ---------- theme ---------- */
const SUN = '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></g></svg>';
const MOON = '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M20.5 14.5A8.5 8.5 0 0 1 9.5 3.5a8.5 8.5 0 1 0 11 11z" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round"/></svg>';
const effectiveTheme = () => (S.theme === 'system' ? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light') : S.theme);
function applyTheme() {
  const t = effectiveTheme();
  document.documentElement.dataset.theme = t;
  $('#btnTheme').innerHTML = t === 'dark' ? SUN : MOON;
  $('#btnTheme').title = t === 'dark' ? 'Switch to the light theme' : 'Switch to the dark theme';
  redrawAll();
}

/* ---------- the event stream ---------- */
async function events() {
  for (;;) {
    try {
      const sent = token;
      const r = await fetch(API + '/events', { headers: sent ? { Authorization: 'Bearer ' + sent } : {} });
      if (r.status === 401) { await reauth(sent); await sleep(500); continue; }
      if (!r.ok || !r.body) throw new Error('no stream');
      setOnline(true);
      const reader = r.body.getReader(), dec = new TextDecoder();
      let buf = '';
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        let i;
        while ((i = buf.indexOf('\n\n')) >= 0) { handleEvent(buf.slice(0, i)); buf = buf.slice(i + 2); }
      }
    } catch { /* fall through and reconnect */ }
    setOnline(false);
    await sleep(1500);
  }
}
function handleEvent(block) {
  let ev = 'message', data = '';
  for (const line of block.split('\n')) {
    if (line.startsWith('event:')) ev = line.slice(6).trim();
    else if (line.startsWith('data:')) data += line.slice(5).trim();
  }
  if (!data) return;
  let d; try { d = JSON.parse(data); } catch { return; }
  if (ev === 'state') onState(d); else if (ev === 'tick') onTick(d); else if (ev === 'notice') toast(d.message, d.level === 'warn');
}
function setOnline(on) {
  S.online = on;
  const s = $('#linkStatus');
  s.classList.toggle('off', !on);
  $('#linkDot').className = 'dot' + (on ? '' : ' bad');
  $('#linkTxt').textContent = on ? (S.st?.link === 'simulated' ? 'Simulated toys' : 'Server connected') : 'Server not reachable';
}

function onState(d) {
  S.st = d; S.stAt = performance.now();
  if (d.ui && d.ui.theme !== S.theme) { S.theme = d.ui.theme; applyTheme(); }
  const on = d.toys.filter(t => !t.folded);
  if (!S.shown || !on.some(t => t.id === S.shown)) S.shown = on[0]?.id ?? null;
  setOnline(true);
  renderAll();
}
function onTick(d) {
  if (!S.st) return;
  const now = performance.now() / 1000;
  for (const t of d.toys) {
    const live = S.st.toys.find(x => x.id === t.id);
    if (!live) continue;
    Object.assign(live, { output: t.output, hold: t.hold, atBase: t.atBase, playlist: { ...live.playlist, index: t.index, pos: t.pos, status: t.status } });
    const h = S.hist[t.id] ||= [];
    h.push({ t: now, out: t.output });
    while (h.length && now - h[0].t > SCOPE_SECS + 2) h.shift();
  }
  Object.assign(S.st.session, d.session);
  updateLive();
}

/* ---------- drawing ---------- */
function fit(c) {
  const r = c.getBoundingClientRect(), dpr = window.devicePixelRatio || 1;
  const w = Math.max(1, Math.round(r.width * dpr)), h = Math.max(1, Math.round(r.height * dpr));
  if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
  const ctx = c.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  return { ctx, w: r.width, h: r.height };
}
const PAD = { l: 38, r: 10, t: 10, b: 24 };
/** Time (x) against amplitude (y). series: [{vals: [0..100 ...], color}]; `secs` is the width of the time axis. */
function plot(canvas, series, secs, opts = {}) {
  const { ctx, w, h } = fit(canvas);
  const ink = css('--scope-ink'), grid = css('--scope-grid');
  ctx.clearRect(0, 0, w, h);
  const pw = w - PAD.l - PAD.r, ph = h - PAD.t - PAD.b;
  ctx.font = '11px sans-serif'; ctx.fillStyle = ink; ctx.strokeStyle = grid; ctx.lineWidth = 1;
  for (const v of [0, 25, 50, 75, 100]) {
    const y = PAD.t + ph * (1 - v / 100);
    ctx.beginPath(); ctx.moveTo(PAD.l, y); ctx.lineTo(w - PAD.r, y); ctx.stroke();
    ctx.textAlign = 'right'; ctx.textBaseline = 'middle'; ctx.fillText(v + '%', PAD.l - 6, y);
  }
  const ticks = secs <= 20 ? 1 : secs <= 60 ? 5 : secs <= 300 ? 30 : 60;
  ctx.textAlign = 'center'; ctx.textBaseline = 'top';
  for (let s = 0; s <= secs + 1e-6; s += ticks) {
    const x = PAD.l + pw * s / secs;
    ctx.beginPath(); ctx.moveTo(x, PAD.t); ctx.lineTo(x, PAD.t + ph); ctx.stroke();
    ctx.fillText(s >= 60 ? mmss(s) : s + 's', x, h - PAD.b + 6);
  }
  for (const s of series) {
    ctx.strokeStyle = s.color; ctx.lineWidth = 2; ctx.lineJoin = 'round'; ctx.beginPath();
    s.vals.forEach((v, i) => { const x = PAD.l + pw * (i / HZ) / secs, y = PAD.t + ph * (1 - v / 100); i ? ctx.lineTo(x, y) : ctx.moveTo(x, y); });
    ctx.stroke();
  }
  canvas._geom = { pw, ph, secs };
}
/** A small sparkline of one or two curves, for tiles and playlist rows. */
function spark(canvas, curves) {
  const { ctx, w, h } = fit(canvas);
  ctx.clearRect(0, 0, w, h);
  curves.forEach((vals, k) => {
    if (!vals?.length) return;
    ctx.strokeStyle = k ? css('--m2') : css('--m1'); ctx.lineWidth = 1.6; ctx.beginPath();
    const n = vals.length;
    vals.forEach((v, i) => { const x = 3 + (w - 6) * i / Math.max(1, n - 1), y = 3 + (h - 6) * (1 - v / 100); i ? ctx.lineTo(x, y) : ctx.moveTo(x, y); });
    ctx.stroke();
  });
}
/** What a pattern looks like for each of its tracks, with speed and strength applied, over `secs` seconds. */
function trackCurves(p, secs) {
  return p.tracks.map(t => {
    const w = S.wf[t.wf]; if (!w) return [];
    const n = Math.round(secs * HZ);
    return Array.from({ length: n }, (_, i) => Math.round(w.samples[Math.floor(i * t.speed) % w.samples.length] * t.scale / 100));
  });
}
const patSecs = p => Math.max(...p.tracks.map(t => (S.wf[t.wf] ? S.wf[t.wf].samples.length / HZ / t.speed : 1)), 1);

function drawScope(canvas, t) {
  const { ctx, w, h } = fit(canvas);
  const grid = css('--scope-grid'), ink = css('--scope-ink');
  ctx.clearRect(0, 0, w, h);
  const pw = w - PAD.l - PAD.r, ph = h - PAD.t - PAD.b, max = 20;
  ctx.font = '11px sans-serif'; ctx.lineWidth = 1; ctx.strokeStyle = grid; ctx.fillStyle = ink;
  for (const v of [0, 5, 10, 15, 20]) {
    const y = PAD.t + ph * (1 - v / max);
    ctx.beginPath(); ctx.moveTo(PAD.l, y); ctx.lineTo(w - PAD.r, y); ctx.stroke();
    ctx.textAlign = 'right'; ctx.textBaseline = 'middle'; ctx.fillText(v, PAD.l - 6, y);
  }
  ctx.textAlign = 'center'; ctx.textBaseline = 'top';
  for (let s = 0; s <= SCOPE_SECS; s += 5) ctx.fillText(s === SCOPE_SECS ? 'now' : `−${SCOPE_SECS - s}s`, PAD.l + pw * s / SCOPE_SECS, h - PAD.b + 6);
  if (t.cap < max) {
    const y = PAD.t + ph * (1 - t.cap / max);
    ctx.setLineDash([4, 4]); ctx.strokeStyle = css('--caution'); ctx.beginPath(); ctx.moveTo(PAD.l, y); ctx.lineTo(w - PAD.r, y); ctx.stroke(); ctx.setLineDash([]);
  }
  const h0 = S.hist[t.id] || [], now = performance.now() / 1000;
  if (t.link !== 'connected') {
    ctx.fillStyle = ink; ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
    ctx.fillText(t.link === 'lost' ? 'Link lost: output unknown' : 'Not connected', PAD.l + pw / 2, PAD.t + ph / 2);
    return;
  }
  for (let m = 0; m < t.motors.length; m++) {
    ctx.strokeStyle = css(m ? '--scope-2' : '--scope-1'); ctx.lineWidth = 2; ctx.lineJoin = 'round'; ctx.beginPath();
    let started = false, prevY = 0;
    for (const p of h0) {
      if (!p.out) continue;
      const x = PAD.l + pw * (1 - (now - p.t) / SCOPE_SECS), y = PAD.t + ph * (1 - p.out[m] / max);
      if (x < PAD.l) { prevY = y; continue; }
      if (!started) { ctx.moveTo(PAD.l, prevY || y); started = true; }
      ctx.lineTo(x, prevY || y); ctx.lineTo(x, y); prevY = y;
    }
    if (started) { ctx.lineTo(PAD.l + pw, prevY); ctx.stroke(); }
  }
}

/* ---------- rendering ---------- */
function renderAll() {
  if (!S.st) return;
  renderCards(); renderSession(); renderTimeline(); renderPanels();
  if (S.view === 'library') renderLibrary();
  updateLive();
}
function redrawAll() { if (S.st) { drawTimeline(); drawScopes(); drawStrips(); } if (S.view === 'library') { drawTiles(); drawDetail(); } }

const toy = id => S.st?.toys.find(t => t.id === id);
/* The toys on the page; one that has been offline for the set time is folded into the list below them. */
const onPage = () => S.st.toys.filter(t => !t.folded);
/* How long ago, from seconds: "5 min", "2 h 10 min", "3 days". */
function ago(secs) {
  const m = Math.floor(secs / 60);
  if (m < 1) return 'less than a minute';
  if (m < 60) return `${m} min`;
  if (m < 2880) return `${Math.floor(m / 60)} h${m % 60 ? ` ${m % 60} min` : ''}`;
  return `${Math.floor(m / 1440)} days`;
}
const offlineFor = t => (t.offlineSecs ?? 0) + (performance.now() - S.stAt) / 1000;
const patName = s => S.pat[s]?.name ?? s;

/* -- toy cards -- */
function cardHtml(t) {
  const motors = t.motors.map((name, m) => `
    <div class="motor" data-m="${m}">
      <div class="row between"><span class="label">${esc(name)}: base level</span><span class="fine">output <span class="num" data-out="${m}">–</span></span></div>
      <div class="motor-body"><span class="level num" data-lv="${m}">0</span><input type="range" min="0" max="${t.cap}" step="1" value="0" data-base="${m}" aria-label="${esc(name)} base level"></div>
      <div class="steps">${[-5, -1, 1, 5].map(d => `<button type="button" class="btn" data-act="step" data-m="${m}" data-d="${d}">${d > 0 ? '+' : '−'}${Math.abs(d)}</button>`).join('')}</div>
    </div>`).join('');
  const off = '<button type="button" class="btn btn-sm" data-act="off">I\u2019ve switched it off</button>';
  const wd = t.watchdog || { state: 'ok' };
  const alert = wd.state === 'emergency' ? `<div class="alert"><b>${esc(t.name)} stopped answering ${wd.silentSecs} s ago.</b> ${wd.wasRunning ? 'It cannot be stopped from here, and every other toy has been stopped.' : 'It was not running.'} Switch it off with its own button now.<br>${off}</div>`
    : wd.state === 'reconnecting' ? `<div class="alert held"><b>${esc(t.name)} is not answering.</b> Its link is up but it has said nothing for ${wd.silentSecs} s. Reconnecting it. If it stays silent, ${wd.wasRunning ? 'every toy will be stopped' : 'you will be told'}.</div>`
    : t.link === 'lost' ? `<div class="alert"><b>${esc(t.name)} lost its Bluetooth link.</b> It may still be running. Switch it off on the toy. The program keeps trying to reconnect and will tell it to stop.${t.mayBeRunning ? '<br>' + off : ''}</div>`
    : t.mayBeRunning ? `<div class="alert held"><b>${esc(t.name)} may still be running.</b> Its link dropped earlier. Switch it off on the toy if it is.<br>${off}</div>` : '';
  const canConnect = t.link === 'disconnected' || t.link === 'lost';
  return `<section class="rail-sec" data-toy="${esc(t.id)}">
    <div class="toy-head"><div class="grow"><h3><span class="led" data-led role="img"></span>${esc(t.name)}</h3><p class="fine">${esc(t.modelLabel)}${t.placement ? ` · ${esc(t.placement)}, up to ${t.cap}` : ''}</p></div>
      <span class="bars" data-bars title="Signal strength"><i style="height:4px"></i><i style="height:7px"></i><i style="height:10px"></i><i style="height:14px"></i></span>
      <button type="button" class="btn btn-sm" data-act="edit">Edit</button></div>
    <div class="battery"><span data-batt-txt>Battery –</span><div class="bar"><i data-batt></i></div></div>
    ${alert}<p class="held-note" data-held hidden></p>${motors}
    <div class="toy-actions">
      ${canConnect ? '<button type="button" class="btn btn-sm btn-ink" data-act="connect">Connect</button>' : t.link === 'connected' ? '<button type="button" class="btn btn-sm" data-act="disconnect">Disconnect</button>' : '<button type="button" class="btn btn-sm" disabled>Connecting…</button>'}
      <button type="button" class="btn btn-sm" data-act="stoptoy">Stop this toy</button>
    </div></section>`;
}
/* The toys that have been offline for the set time: one line each, closed until opened. */
function foldedHtml(toys) {
  const rows = toys.map(t => `<li data-toy="${esc(t.id)}"><div class="grow"><span class="led ${light(t).cls}" role="img" aria-label="${light(t).text}" title="${light(t).text}"></span><strong>${esc(t.name)}</strong>
      <span class="fine" data-off>offline ${ago(offlineFor(t))}</span>${t.mayBeRunning ? ' <span class="fine">· may still be running</span>' : ''}</div>
      ${t.mayBeRunning ? '<button type="button" class="btn btn-sm" data-act="off" title="Say you have switched it off">Switched off</button>' : ''}
      <button type="button" class="btn btn-sm btn-ink" data-act="connect">Connect</button><button type="button" class="btn btn-sm" data-act="edit">Edit</button></li>`).join('');
  return `<details class="rail-sec offline"${S.offlineOpen ? ' open' : ''}><summary>Offline toys (${toys.length})</summary><ul>${rows}</ul></details>`;
}
function renderCards() {
  const toys = onPage(), folded = S.st.toys.filter(t => t.folded);
  const sig = toys.map(t => [t.id, t.name, t.model, t.link, t.cap, t.placement, t.mayBeRunning, t.autoConnect, t.resume?.on, t.watchdog?.state].join('|')).join('#');
  if (sig !== last.cards) {
    last.cards = sig;
    $('#toyCards').innerHTML = toys.length ? toys.map(cardHtml).join('')
      : `<section class="rail-sec"><p class="fine">${folded.length ? 'No toy is connected. The ones set up here are in the list below.' : 'No toys yet. Switch one on and press “Look for toys”.'}</p></section>`;
  }
  const fsig = folded.map(t => [t.id, t.name, t.link, t.mayBeRunning, t.searching].join('|')).join('#');
  if (fsig !== last.fold) {
    last.fold = fsig;
    $('#offlineToys').innerHTML = folded.length ? foldedHtml(folded) : '';
  }
  const seg = toys.map(t => `<button type="button" data-toy="${esc(t.id)}" class="${t.id === S.shown ? 'on' : ''}"><span class="led ${light(t).cls}" role="img" aria-label="${light(t).text}" title="${light(t).text}"></span>${esc(t.name)}${t.battery != null ? ` <span class="seg-batt num">${t.battery}%</span>` : ''}</button>`).join('');
  if (seg !== last.seg) { last.seg = seg; $('#toySeg').innerHTML = seg; }
}
/* The status light: green connected, yellow being connected or looked for, red not connected or link lost. */
function light(t) {
  if (t.link === 'connected') return { cls: 'green', text: 'Connected' };
  if (t.link === 'lost') return { cls: 'red lost', text: 'Link lost' };
  if (t.searching || t.link === 'connecting') return { cls: 'yellow', text: 'Looking for it' };
  return { cls: 'red', text: 'Not connected' };
}
function battery(t) {
  if (t.battery == null) return 'Battery –';
  const note = t.model === 'machine' ? ' · mains powered' : t.link === 'connected' ? '' : ' · last seen';
  return `Battery ${t.battery} %${note}`;
}
function bars(rssi) { return rssi == null ? 0 : rssi >= -65 ? 4 : rssi >= -75 ? 3 : rssi >= -85 ? 2 : 1; }
function updateCards() {
  for (const card of $$('#toyCards [data-toy]')) {
    const t = toy(card.dataset.toy); if (!t) continue;
    const led = $('[data-led]', card), st = light(t);
    led.className = 'led ' + st.cls; led.title = st.text; led.setAttribute('aria-label', st.text);
    const n = bars(t.link === 'connected' ? t.rssi : null), bb = $('[data-bars]', card);
    bb.classList.toggle('weak', n <= 2);
    $$('i', bb).forEach((i, k) => i.classList.toggle('on', k < n));
    bb.title = t.rssi != null && t.link === 'connected' ? `Signal ${t.rssi} dBm` : 'No signal reading';
    $('[data-batt-txt]', card).textContent = battery(t);
    const fill = $('[data-batt]', card);
    fill.style.width = (t.battery ?? 0) + '%';
    fill.classList.toggle('low', t.battery != null && t.battery < 25);
    fill.closest('.battery').classList.toggle('stale', t.link !== 'connected');
    t.motors.forEach((_, m) => {
      const sl = $(`[data-base="${m}"]`, card);
      if (document.activeElement !== sl && !S.busy.has(t.id)) sl.value = t.base[m];
      $(`[data-lv="${m}"]`, card).textContent = sl.value;
      $(`[data-out="${m}"]`, card).textContent = t.output ? t.output[m] : '?';
    });
  }
}

/* -- session -- */
function renderSession() {
  const s = S.st.session, toys = onPage();
  const connected = toys.filter(t => t.link === 'connected');
  $('#sessLen').textContent = lenLabel(s.length);
  $('#sessSummary').textContent = (s.name ? `Loaded: ${s.name}. ` : '') + (connected.length ? `${connected.length} of ${toys.length} toys connected.` : 'No toy is connected.');
  const b = $('#btnSession');
  b.textContent = s.status === 'running' ? '❚❚ Pause' : s.status === 'paused' ? '▶ Resume' : '▶ Start session';
  const warns = [...(S.st.warnings || [])];
  if (S.st.awake === 'failed') warns.push({ message: 'The computer may sleep during a session: the system would not give a sleep lock.' });
  const ul = $('#sessWarn');
  ul.hidden = !warns.length;
  ul.innerHTML = warns.map(w => `<li>${esc(w.message)}</li>`).join('');
  renderSessMenu();
}
function renderSessMenu() {
  const menu = $('#sessMenu');
  const html = `${S.lib.sessions.length ? S.lib.sessions.map(e => `<div class="menu-item"><button type="button" data-load="${esc(e.slug)}">${esc(e.name)}</button><button type="button" class="x" data-del="${esc(e.slug)}" aria-label="Delete ${esc(e.name)}">✕</button></div>`).join('') : '<p class="fine" style="padding:6px 10px">Nothing saved yet.</p>'}
    <form class="menu-save"><input type="text" placeholder="Name this session" maxlength="80" required><button class="btn btn-sm btn-ink">Save</button></form>`;
  if (html !== last.sessMenu && !menu.contains(document.activeElement)) { last.sessMenu = html; $('.menu-body', menu).innerHTML = html; }
}
function updateSession() {
  const s = S.st.session;
  $('#sessClock').textContent = mmss(s.elapsed) + (s.length ? ' / ' + mmss(s.length) : '');
  $('#sessStatus').textContent = { running: 'Running', paused: 'Paused', stopped: 'Stopped' }[s.status];
  $('#sessBar').style.width = (s.length ? clamp(s.elapsed / s.length * 100, 0, 100) : 0) + '%';
}

/* -- plan -- */
function renderTimeline() {
  const toys = onPage(), s = S.st.session;
  $('#tlHint').textContent = s.length ? `The whole session, ${lenLabel(s.length)}.` : 'Until stopped: the first 4 hours.';
  const sig = toys.map(t => t.id + t.name).join('|');
  if (sig !== last.tl) {
    last.tl = sig;
    $('#tlRows').innerHTML = toys.length ? toys.map(t => `<div class="tl-row" data-toy="${esc(t.id)}"><div class="tl-name"><strong>${esc(t.name)}</strong><span class="fine" data-mode></span></div><canvas></canvas><p class="fine tl-note"></p></div>`).join('') : '<p class="empty-hint">Add a toy to plan a session.</p>';
  }
  drawTimeline();
}
function drawTimeline() {
  const s = S.st.session;
  const T = s.length || 4 * 3600;
  for (const row of $$('#tlRows .tl-row')) {
    const t = toy(row.dataset.toy); if (!t) continue;
    const items = t.playlist.items, cycle = items.reduce((a, i) => a + i.dur, 0), mode = t.playlist.mode;
    $('[data-mode]', row).textContent = { once: 'plays once', loop: 'loops', shuffle: 'shuffled' }[mode];
    const canvas = $('canvas', row), { ctx, w, h } = fit(canvas);
    const note = $('.tl-note', row); note.className = 'fine tl-note'; note.textContent = '';
    // the bars only change when the playlist does, so they are drawn once and copied each tick
    const sig = JSON.stringify([items, mode, T, w, h, document.documentElement.dataset.theme]);
    if (row._sig !== sig) {
      row._sig = sig;
      const off = document.createElement('canvas'); off.width = Math.max(1, Math.round(w)); off.height = Math.max(1, Math.round(h));
      const o = off.getContext('2d');
      o.fillStyle = css('--sunk'); o.fillRect(0, 0, off.width, off.height);
      if (items.length && cycle) {
        let at = 0;
        o.globalAlpha = mode === 'shuffle' ? 0.45 : 1;
        outer: for (let pass = 0; pass < 100000; pass++) {
          for (const it of items) {
            if (at >= T) break outer;
            const x0 = at / T * off.width, x1 = Math.min(T, at + it.dur) / T * off.width;
            o.fillStyle = `hsl(${hue(it.pat)} 52% 48%)`; o.fillRect(x0, 0, Math.max(1, x1 - x0 - 1), off.height);
            at += it.dur;
          }
          if (mode === 'once') break;
        }
      }
      row._bar = off;
    }
    ctx.clearRect(0, 0, w, h);
    ctx.drawImage(row._bar, 0, 0, w, h);
    if (!items.length || !cycle) { note.textContent = 'Nothing in its playlist.'; continue; }
    if (mode === 'once' && s.length && cycle < s.length) { note.className = 'fine tl-note warn'; note.textContent = `Plays once and ends after ${mmss(cycle)}; then the toy goes quiet.`; }
    // where it is now
    let pos = null;
    if (mode !== 'shuffle') {
      if (s.status !== 'stopped') pos = s.elapsed;
      else if (t.playlist.status !== 'stopped') pos = items.slice(0, t.playlist.index).reduce((a, i) => a + i.dur, 0) + t.playlist.pos;
    }
    if (pos != null && pos <= T) { const x = pos / T * w; ctx.fillStyle = '#fff'; ctx.fillRect(x - 1, 0, 2, h); ctx.strokeStyle = '#000'; ctx.strokeRect(x - 1.5, 0.5, 3, h - 1); }
  }
}

/* -- toy panels -- */
function panelHtml(t) {
  const pl = t.playlist, playing = pl.status === 'playing';
  const rows = pl.items.map((it, i) => `<li class="pl-row${i === pl.index && pl.status !== 'stopped' ? ' active' : ''}" draggable="true" data-i="${i}">
      <span class="grip" title="Drag to reorder">⋮⋮</span>
      <button type="button" class="idx" data-act="jump" title="Play this one">${i + 1}</button>
      <div class="pl-name"><strong>${esc(patName(it.pat))}</strong><span class="fine">${S.pat[it.pat] ? S.pat[it.pat].tracks.length + (S.pat[it.pat].tracks.length > 1 ? ' tracks' : ' track') : 'missing'}</span></div>
      <div class="strip"><canvas data-strip="${esc(it.pat)}"></canvas></div>
      <div class="stepper s-dur"><button type="button" data-act="dur" data-d="-1" aria-label="Shorter">−</button><span>${mmss(it.dur)}</span><button type="button" data-act="dur" data-d="1" aria-label="Longer">+</button></div>
      <div class="stepper s-lvl" title="Added to the base level"><button type="button" data-act="lvl" data-d="-1" aria-label="Lower">−</button><span>${it.level > 0 ? '+' : ''}${it.level}</span><button type="button" data-act="lvl" data-d="1" aria-label="Higher">+</button></div>
      <button type="button" class="x" data-act="rm" aria-label="Remove">✕</button></li>`).join('');
  return `<section class="panel" data-toy="${esc(t.id)}">
    <div class="panel-head"><div><h2>${esc(t.name)}</h2><p class="fine">${esc(t.modelLabel)}. Output = pattern × (base + item offset), at most ${t.cap}.</p></div>
      <details class="menu" data-menu="pl"><summary class="btn">Saved playlists</summary><div class="menu-body"></div></details></div>
    <div class="now"><div class="now-title" data-now></div><span class="num fine" data-nowpos></span></div>
    <div class="scope"><canvas></canvas></div>
    <div class="scope-key">${t.motors.map((m, i) => `<span class="key${i ? ' m2' : ''}">${esc(m)}</span>`).join('')}</div>
    <div class="pl-bar"><div class="row">
        <button type="button" class="btn btn-ink" data-act="play">${playing ? '❚❚ Pause' : '▶ Play'}</button>
        <button type="button" class="btn btn-sm" data-act="prev" aria-label="Previous">⏮</button><button type="button" class="btn btn-sm" data-act="next" aria-label="Next">⏭</button></div>
      <div class="seg">${['once', 'loop', 'shuffle'].map(m => `<button type="button" data-mode="${m}" class="${pl.mode === m ? 'on' : ''}">${m[0].toUpperCase() + m.slice(1)}</button>`).join('')}</div>
      <button type="button" class="btn" data-act="add">＋ Add pattern</button></div>
    ${pl.items.length ? `<ul class="pl-list">${rows}</ul>` : '<p class="empty">The playlist is empty. Add a pattern.</p>'}
  </section>`;
}
function renderPanels() {
  const t = toy(S.shown), host = $('#toyPanels');
  if (!t) { host.innerHTML = `<p class="empty-hint">${S.st.toys.length ? 'No toy is on the page: they are all in the offline list.' : 'No toys yet.'}</p>`; last.panel = null; return; }
  const sig = JSON.stringify([t.id, t.name, t.link, t.cap, t.playlist.items, t.playlist.mode, t.playlist.status === 'playing', Object.keys(S.pat).length]);
  if (sig !== last.panel && !dragging) { last.panel = sig; host.innerHTML = panelHtml(t); drawStrips(); renderPlMenu(); }
  else if (!dragging) renderPlMenu();
}
function renderPlMenu() {
  const t = toy(S.shown), menu = $('#toyPanels [data-menu="pl"]');
  if (!t || !menu || menu.contains(document.activeElement)) return;
  const mine = S.lib.playlists.filter(e => S.pl[e.slug]?.model === t.model);
  const html = `${mine.length ? mine.map(e => `<div class="menu-item"><button type="button" data-load="${esc(e.slug)}">${esc(e.name)}</button><button type="button" class="x" data-del="${esc(e.slug)}" aria-label="Delete ${esc(e.name)}">✕</button></div>`).join('') : `<p class="fine" style="padding:6px 10px">No saved playlists for ${esc(t.modelLabel)}.</p>`}
    <form class="menu-save"><input type="text" placeholder="Name this playlist" maxlength="80" required><button class="btn btn-sm btn-ink">Save</button></form>`;
  if (menu.dataset.html !== html) { menu.dataset.html = html; $('.menu-body', menu).innerHTML = html; }
}
function drawStrips() {
  for (const c of $$('#toyPanels canvas[data-strip]')) {
    const p = S.pat[c.dataset.strip]; if (!p) continue;
    spark(c, trackCurves(p, patSecs(p)));
  }
}
function drawScopes() { const t = toy(S.shown), c = $('#toyPanels .scope canvas'); if (t && c) drawScope(c, t); }

/* fast-changing things, on every tick */
function updateLive() {
  if (!S.st) return;
  updateSession(); updateCards(); Holds.paint(); drawTimeline(); drawScopes();
  const t = toy(S.shown), panel = $('#toyPanels [data-toy]');
  if (t && panel) {
    const pl = t.playlist, it = pl.items[pl.index];
    $$('.pl-row', panel).forEach((r, i) => r.classList.toggle('active', i === pl.index && pl.status !== 'stopped'));
    const title = $('[data-now]', panel);
    title.textContent = pl.status === 'stopped' ? (t.activity === 'run' ? 'Running at set levels' : 'Stopped') : it ? `${patName(it.pat)}${pl.status === 'paused' ? ' (paused)' : ''}` : '';
    $('[data-nowpos]', panel).textContent = pl.status !== 'stopped' && it ? `item ${pl.index + 1} of ${pl.items.length} · ${mmss(pl.pos)} / ${mmss(it.dur)}` : '';
  }
}

/* ---------- actions ---------- */
let dragging = false;
const card = el => el.closest('[data-toy]')?.dataset.toy;

async function toyClick(e) {
  const b = e.target.closest('[data-act]'); if (!b) return;
  const id = card(b), t = toy(id); if (!t) return;
  const act = b.dataset.act;
  if (act === 'connect') { toast(`Connecting to ${t.name}…`); await run(() => api('POST', `/toys/${id}/connect`), `${t.name} is connected.`); }
  else if (act === 'disconnect') await run(() => api('POST', `/toys/${id}/disconnect`));
  else if (act === 'stoptoy') await stopResult(await run(() => api('POST', `/toys/${id}/stop`)));
  else if (act === 'edit') editToy(t);
  else if (act === 'off') await run(() => api('POST', `/toys/${id}/switched-off`), `${t.name} is no longer thought to be running.`);
  else if (act === 'step') {
    const sl = $(`[data-base="${b.dataset.m}"]`, b.closest('[data-toy]'));
    sl.value = clamp(+sl.value + +b.dataset.d, 0, t.cap);
    await sendBase(b.closest('[data-toy]'));
  }
}
$('#toyCards').addEventListener('click', toyClick);
$('#offlineToys').addEventListener('click', toyClick);
$('#offlineToys').addEventListener('toggle', e => { S.offlineOpen = e.target.open; }, true);
/* "2 h 10 min" keeps counting between the server's updates */
setInterval(() => { if (S.st) for (const el of $$('#offlineToys [data-off]')) { const t = toy(el.closest('[data-toy]')?.dataset.toy); if (t) el.textContent = 'offline ' + ago(offlineFor(t)); } }, 30000);
$('#toyCards').addEventListener('input', e => { if (e.target.matches('[data-base]')) { const c = e.target.closest('[data-toy]'); $(`[data-lv="${e.target.dataset.base}"]`, c).textContent = e.target.value; } });
$('#toyCards').addEventListener('change', e => { if (e.target.matches('[data-base]')) sendBase(e.target.closest('[data-toy]')); });
const baseSending = new Set();
async function sendBase(c) {
  const id = c.dataset.toy;
  S.busy.add(id);
  if (baseSending.has(id)) return;          // the one in flight will look again when it is done
  baseSending.add(id);
  try {
    for (let again = true, guard = 0; again && guard < 50; guard++) {
      const levels = $$('[data-base]', c).map(s => +s.value);
      const t = toy(id);
      const r = await run(() => api('PUT', `/toys/${id}/base`, { levels }));
      if (r && r.clamped && t) toast(`${t.name}'s limit is ${t.cap}.`);
      if (r && r.applied && t) t.base = r.applied;
      again = $$('[data-base]', c).some((s, i) => +s.value !== levels[i]);
    }
  } finally { baseSending.delete(id); S.busy.delete(id); }
  updateCards();
}
/** Says plainly when a stop did not reach a toy. */
async function stopResult(r) {
  if (!r) return;
  const bad = (r.stopped || []).filter(s => !s.reached);
  if (!bad.length) { toast('Stopped.'); return; }
  const names = bad.map(s => toy(s.toy)?.name ?? s.toy).join(', ');
  toast(`The stop did not reach ${names}: it is not connected and may still be running. Switch it off on the toy.`, true);
}
$('#btnStopAll').onclick = stopAll;
async function stopAll() { await stopResult(await run(() => api('POST', '/stop'))); }

/* The choices for where a toy is being used; one that placements.json no longer has stays listed, so that it shows. */
function placementOptions(t) {
  const all = S.st.placements || {};
  const names = Object.keys(all);
  if (t.placement && !(t.placement in all)) names.push(t.placement);
  return ['<option value="">None</option>', ...names.map(n => `<option value="${esc(n)}" ${n === t.placement ? 'selected' : ''}>${esc(n)} (${n in all ? `up to ${all[n]}` : 'missing'})</option>`)].join('');
}
function editToy(t) {
  const d = dialog(`<form method="dialog"><div class="dlg-head"><h3>${esc(t.name)}</h3><button type="button" class="x" data-r="0" aria-label="Close">✕</button></div>
    <div class="dlg-body">
      <label class="field"><span class="label">Name</span><input type="text" id="en" maxlength="40" value="${esc(t.name)}"></label>
      <label class="field"><span class="label">Highest level it may ever be given (0 to 20)</span><input type="number" id="em" min="0" max="20" value="${t.maxLevel}"></label>
      <label class="field"><span class="label">Placement, which may limit it further</span><select id="ep">${placementOptions(t)}</select></label>
      <label class="row"><input type="checkbox" id="ea" ${t.autoConnect ? 'checked' : ''}> <span>Connect it by itself whenever it is switched on and in range, including when this program starts. It is always told to stop first.</span></label>
      <label class="row"><input type="checkbox" id="er" ${t.resume?.on ? 'checked' : ''}> <span>If its Bluetooth link drops while its playlist is playing and comes back in time, carry on with the playlist by itself. It is always told to stop first, then climbs back from nothing. Never after a Backoff, Defer or Cooldown, a Stop, or a timed run.</span></label>
      <label class="field"><span class="label">Carry on only if the link is back within (seconds, 1 to 3600)</span><input type="number" id="erw" min="1" max="3600" value="${t.resume?.withinSecs ?? 60}"></label>
      <label class="field"><span class="label">Climb back over (seconds, 0 to 120)</span><input type="number" id="err" min="0" max="120" value="${t.resume?.rampSecs ?? 5}"></label>
      <p class="fine">${esc(t.modelLabel)}. Address ${esc(t.address)}. Saved, so it is remembered next time.</p>
      <button type="button" class="btn" data-act="forget" style="justify-self:start">Forget this toy</button>
    </div><div class="dlg-foot"><button type="button" class="btn" data-r="0">Cancel</button><button class="btn btn-ink" value="ok">Save</button></div></form>`);
  d.onclick = async e => {
    if (e.target.closest('[data-r]')) d.close();
    if (e.target.closest('[data-act="forget"]')) {
      if (await ask(`Forget ${t.name}? It must be disconnected first.`, 'Forget')) { if (await run(() => api('DELETE', `/toys/${t.id}`), 'Forgotten.')) closeDlg(); } else editToy(t);
    }
  };
  d.querySelector('form').onsubmit = async () => {
    const body = { name: $('#en').value, maxLevel: +$('#em').value, autoConnect: $('#ea').checked, resume: { on: $('#er').checked, withinSecs: +$('#erw').value, rampSecs: +$('#err').value } };
    if ($('#ep').value !== (t.placement || '')) body.placement = $('#ep').value;
    await run(() => api('PATCH', `/toys/${t.id}`, body), 'Saved.');
  };
}
function closeDlg() { $$('dialog').forEach(d => d.open && d.close()); }

$('#btnScan').onclick = async () => {
  $('#btnScan').disabled = true; $('#scanNote').textContent = 'Looking for toys (about 8 seconds)…';
  const r = await run(() => api('POST', '/toys/scan', { secs: 8 }));
  $('#btnScan').disabled = false;
  $('#scanNote').textContent = 'Switch a toy on so that its light blinks, then look for it.';
  if (!r) return;
  if (!r.found.length) { toast('No toys heard. Is it switched on, and close to the computer?', true); return; }
  const rows = r.found.map((f, i) => `<div class="found" data-i="${i}">
      <div><strong>${esc(f.name || 'Unnamed toy')}</strong><p class="fine">${esc(f.address)} · ${f.rssi != null ? f.rssi + ' dBm' : 'no signal reading'}</p></div>
      ${f.known ? '<span class="badge connected">Added</span>' : '<button type="button" class="btn btn-sm btn-ink" data-add>Add</button>'}
      ${f.known ? '' : `<div class="row" style="grid-column:1/-1"><input type="text" data-name maxlength="40" value="${esc(f.name || '')}" placeholder="Name"><select data-model>${f.model ? '' : '<option value="">Which model?</option>'}${Object.entries(MODELS).map(([k, v]) => `<option value="${k}"${f.model === k ? ' selected' : ''}>${v}</option>`).join('')}</select></div>`}</div>`).join('');
  const d = dialog(`<div class="dlg-head"><h3>Toys heard</h3><button type="button" class="x" data-r="0" aria-label="Close">✕</button></div><div class="dlg-body">${rows}</div>`);
  d.onclick = async e => {
    if (e.target.closest('[data-r]')) d.close();
    const add = e.target.closest('[data-add]'); if (!add) return;
    const row = add.closest('.found'), f = r.found[+row.dataset.i];
    const model = $('[data-model]', row).value;
    if (!model) { toast('Say which model it is.', true); return; }
    if (await run(() => api('POST', '/toys', { address: f.address, name: $('[data-name]', row).value || f.name || 'Toy', model }), 'Added. Press Connect on its card.')) d.close();
  };
};

/* session */
$('#lenDown').onclick = () => stepLen(-1);
$('#lenUp').onclick = () => stepLen(1);
async function stepLen(d) {
  const cur = S.st.session.length, i = LENGTHS.findIndex(x => x >= cur);
  const j = clamp((i < 0 ? LENGTHS.length - 1 : i) + d, 0, LENGTHS.length - 1);
  S.st.session.length = LENGTHS[j];          // shown at once, so quick clicks add up
  $('#sessLen').textContent = lenLabel(LENGTHS[j]);
  await run(() => api('PUT', '/session', { length: LENGTHS[j] }));
}
$('#btnSession').onclick = () => run(() => (S.st.session.status === 'running' ? api('POST', '/session/pause') : api('POST', '/session/start')));
$('#btnSessionStop').onclick = () => run(async () => stopResult(await api('POST', '/session/stop')));

/* menus for saved sessions and playlists (one handler for both) */
document.addEventListener('click', async e => {
  const menu = e.target.closest('.menu');
  if (!menu) { $$('details.menu[open]').forEach(m => { m.open = false; }); return; }
  const isSess = menu.id === 'sessMenu', t = toy(S.shown);
  const load = e.target.closest('[data-load]'), del = e.target.closest('[data-del]');
  if (load) {
    menu.open = false;
    if (isSess) await run(() => api('POST', `/library/sessions/${load.dataset.load}/load`), 'Loaded. Nothing has started.');
    else if (t) {
      if (t.playlist.items.length && !(await ask(`Replace ${t.name}'s playlist with “${load.textContent}”?`, 'Replace'))) return;
      await run(() => api('POST', `/library/playlists/${load.dataset.load}/load?toy=${encodeURIComponent(t.id)}`), 'Loaded. Nothing has started.');
    }
  } else if (del) {
    const kind = isSess ? 'sessions' : 'playlists';
    if (await ask(`Delete the saved ${isSess ? 'session' : 'playlist'} “${(S.lib[kind].find(x => x.slug === del.dataset.del) || {}).name}”?`, 'Delete')) { await run(() => api('DELETE', `/library/${kind}/${del.dataset.del}`)); await loadLib(); }
  }
});
document.addEventListener('submit', async e => {
  const form = e.target.closest('.menu-save'); if (!form) return;
  e.preventDefault();
  const menu = form.closest('.menu'), isSess = menu.id === 'sessMenu', name = $('input', form).value.trim();
  const t = toy(S.shown);
  const call = replace => (isSess ? api('POST', '/session/save', { name, replace }) : api('POST', `/toys/${t.id}/playlist/save`, { name, replace }));
  try { await call(false); toast('Saved.'); }
  catch (err) {
    if (err.code === 'conflict') { if (await ask(`“${name}” already exists. Replace it?`, 'Replace')) await run(() => call(true), 'Saved.'); }
    else toast(err.message, true);
  }
  last.sessMenu = null; menu.open = false; $('input', form).value = ''; await loadLib();
});

/* toy selector and panels */
$('#toySeg').addEventListener('click', e => { const b = e.target.closest('[data-toy]'); if (b) { S.shown = b.dataset.toy; last.panel = null; last.seg = null; renderAll(); redrawAll(); } });
$('#toyPanels').addEventListener('click', async e => {
  const id = S.shown, t = toy(id); if (!t) return;
  const m = e.target.closest('[data-mode]');
  if (m && m.dataset.mode) { await run(() => api('PUT', `/toys/${id}/playlist/mode`, { mode: m.dataset.mode })); return; }
  const b = e.target.closest('[data-act]'); if (!b) return;
  const row = b.closest('.pl-row'), i = row ? +row.dataset.i : -1, it = t.playlist.items[i];
  switch (b.dataset.act) {
    case 'play': await run(() => api('POST', `/toys/${id}/playlist/${t.playlist.status === 'playing' ? 'pause' : 'play'}`)); break;
    case 'prev': case 'next': await run(() => api('POST', `/toys/${id}/playlist/${b.dataset.act}`)); break;
    case 'jump': await run(() => api('POST', `/toys/${id}/playlist/jump`, { index: i })); break;
    case 'rm': await run(() => api('DELETE', `/toys/${id}/playlist/items/${i}`)); break;
    case 'dur': { const step = stepFor(it.dur), d = it.dur + +b.dataset.d * step; await run(() => api('PATCH', `/toys/${id}/playlist/items/${i}`, { dur: Math.max(5, Math.round(d / step) * step) })); break; }
    case 'lvl': await run(() => api('PATCH', `/toys/${id}/playlist/items/${i}`, { level: clamp(it.level + +b.dataset.d, -20, 20) })); break;
    case 'add': addSheet(t); break;
  }
});
function addSheet(t) {
  const mine = S.lib.patterns.filter(e => S.pat[e.slug]?.toys.includes(t.model));
  const d = dialog(`<div class="dlg-head"><h3>Add to ${esc(t.name)}</h3><button type="button" class="x" data-r="0" aria-label="Close">✕</button></div><div class="dlg-body">
    ${mine.length ? mine.map(e => `<div class="pick"><div><strong>${esc(e.name)}</strong><p class="fine">${patSecs(S.pat[e.slug]).toFixed(0)} s, ${S.pat[e.slug].tracks.length} track${S.pat[e.slug].tracks.length > 1 ? 's' : ''}</p></div><button type="button" class="btn btn-sm btn-ink" data-pat="${esc(e.slug)}">Add</button><canvas data-strip="${esc(e.slug)}"></canvas></div>`).join('') : `<p class="fine">No pattern works on ${esc(t.modelLabel)} yet. Make one in the Library, or upload one.</p>`}</div>`, true);
  $$('canvas[data-strip]', d).forEach(c => { const p = S.pat[c.dataset.strip]; spark(c, trackCurves(p, patSecs(p))); });
  d.onclick = async e => {
    if (e.target.closest('[data-r]')) d.close();
    const b = e.target.closest('[data-pat]');
    if (b && await run(() => api('POST', `/toys/${t.id}/playlist/items`, { pat: b.dataset.pat, dur: 60, level: 0 }))) toast(`Added ${patName(b.dataset.pat)}.`);
  };
}
/* drag to reorder: moves the item and what is playing keeps playing */
const panelHost = $('#toyPanels');
panelHost.addEventListener('dragstart', e => { const r = e.target.closest('.pl-row'); if (!r) return; dragging = true; r.classList.add('drag'); e.dataTransfer.setData('text/plain', r.dataset.i); e.dataTransfer.effectAllowed = 'move'; });
panelHost.addEventListener('dragover', e => { const r = e.target.closest('.pl-row'); if (!r || !dragging) return; e.preventDefault(); $$('.over', panelHost).forEach(x => x.classList.remove('over')); r.classList.add('over'); });
panelHost.addEventListener('dragend', () => { dragging = false; $$('.drag, .over', panelHost).forEach(x => x.classList.remove('drag', 'over')); last.panel = null; renderPanels(); });
panelHost.addEventListener('drop', async e => {
  const r = e.target.closest('.pl-row'); if (!r) return;
  e.preventDefault();
  const from = +e.dataTransfer.getData('text/plain'), to = +r.dataset.i;
  dragging = false;
  if (from !== to) await run(() => api('POST', `/toys/${S.shown}/playlist/move`, { from, to }));
  last.panel = null; renderPanels();
});

/* ---------- library ---------- */
async function loadLib() {
  try {
    const kinds = ['waveforms', 'patterns', 'playlists', 'sessions'];
    const lists = await Promise.all(kinds.map(k => api('GET', '/library/' + k)));
    kinds.forEach((k, i) => { S.lib[k] = lists[i].items; });
    const caches = { waveforms: S.wf, patterns: S.pat, playlists: S.pl };
    for (const k of Object.keys(caches)) {
      const live = new Set(S.lib[k].map(e => e.slug));
      for (const s of Object.keys(caches[k])) if (!live.has(s)) delete caches[k][s];
    }
    await Promise.all(Object.entries(caches).flatMap(([k, c]) => S.lib[k].map(async e => { c[e.slug] = await api('GET', `/library/${k}/${e.slug}`).catch(() => c[e.slug] ?? null); })));
  } catch (e) { toast(e.message, true); }
  last.sessMenu = null; last.panel = null;
  renderAll(); redrawAll();
}
$('#viewSeg').addEventListener('click', e => { const b = e.target.closest('[data-view]'); if (b) setView(b.dataset.view); });
function setView(v) {
  S.view = v;
  $$('#viewSeg button').forEach(b => b.classList.toggle('on', b.dataset.view === v));
  $('#viewConsole').hidden = v !== 'console'; $('#viewLibrary').hidden = v !== 'library';
  if (v === 'library') renderLibrary(); else redrawAll();
}
$('#libSeg').addEventListener('click', e => { const b = e.target.closest('[data-kind]'); if (b) { S.kind = b.dataset.kind; S.picked = null; renderLibrary(); } });
$('#libFilter').addEventListener('click', e => { const b = e.target.closest('[data-f]'); if (b) { S.filter = b.dataset.f; renderLibrary(); } });

function renderLibrary() {
  const wfs = S.kind === 'waveforms';
  $$('#libSeg button').forEach(b => b.classList.toggle('on', b.dataset.kind === S.kind));
  $('#btnNew').textContent = wfs ? '＋ New waveform' : '＋ New pattern';
  $('#dropTitle').textContent = wfs ? 'Upload a waveform' : 'Upload a pattern';
  $('#dropHelp').textContent = 'Drop a file here: CSV (time, level), .funscript, .json, or .txt with Lovense-style digits 0–9, one per half second. Up to 1 MB and 30 minutes. A file never enables the machine.';
  const f = $('#libFilter'); f.hidden = wfs;
  f.innerHTML = [['all', 'All'], ...Object.entries(MODELS)].map(([k, v]) => `<button type="button" data-f="${k}" class="${S.filter === k ? 'on' : ''}">${v}</button>`).join('');
  const list = S.lib[S.kind].filter(e => wfs || S.filter === 'all' || S.pat[e.slug]?.toys.includes(S.filter));
  $('#libGrid').innerHTML = list.length ? list.map(e => {
    const p = S.pat[e.slug];
    return `<button type="button" class="tile${S.picked === e.slug ? ' sel' : ''}" data-slug="${esc(e.slug)}"><canvas data-tile="${esc(e.slug)}"></canvas><strong>${esc(e.name)}</strong>${wfs ? `<span class="fine">${((S.wf[e.slug]?.samples.length || 0) / HZ).toFixed(0)} s</span>` : `<span class="fine">${p ? p.toys.map(m => MODELS[m]).join(', ') || 'no toy ticked' : ''}</span>`}</button>`;
  }).join('') : '<p class="empty-hint">Nothing here yet. Upload a file or make a new one.</p>';
  drawTiles(); renderDetail();
}
function drawTiles() {
  for (const c of $$('#libGrid canvas[data-tile]')) {
    const s = c.dataset.tile;
    if (S.kind === 'waveforms') spark(c, [S.wf[s]?.samples]);
    else if (S.pat[s]) spark(c, trackCurves(S.pat[s], patSecs(S.pat[s])));
  }
}
$('#libGrid').addEventListener('click', e => { const t = e.target.closest('[data-slug]'); if (t) { S.picked = t.dataset.slug; renderLibrary(); $('#detail').scrollIntoView({ block: 'nearest', behavior: 'smooth' }); } });

function renderDetail() {
  const host = $('#detail'), slugName = S.picked;
  const obj = slugName && (S.kind === 'waveforms' ? S.wf : S.pat)[slugName];
  host.hidden = !obj;
  if (!obj) return;
  const wfs = S.kind === 'waveforms';
  let html = `<div class="panel-head"><div><label class="field"><span class="label">Name</span><input type="text" id="dName" maxlength="80" value="${esc(obj.name)}"></label><p class="fine">File name: ${esc(slugName)}.json (stays the same if you rename it).</p></div>
    <div class="row"><button type="button" class="btn" id="dDownload">Download</button><button type="button" class="btn" id="dDelete">Delete</button></div></div>
    <div class="chart${wfs ? ' draw' : ''}"><canvas id="dChart"></canvas></div>`;
  if (wfs) html += `<p class="note">Drag on the graph to draw. Changes are saved when you let go. Time runs left to right; the curve repeats for as long as an item plays.</p>`;
  else {
    html += `<fieldset class="works detail-foot"><legend class="label">Works on</legend>${Object.entries(MODELS).map(([k, v]) => `<label><input type="checkbox" data-toy="${k}"${obj.toys.includes(k) ? ' checked' : ''}> ${v}</label>`).join('')}</fieldset>
      <div class="tracks">${obj.tracks.map((t, i) => `<div class="track" data-t="${i}"><label class="field"><span class="label">${obj.tracks.length > 1 ? (i ? 'Second motor' : 'First motor') : 'Waveform'}</span><select data-f="wf">${S.lib.waveforms.map(w => `<option value="${esc(w.slug)}"${w.slug === t.wf ? ' selected' : ''}>${esc(w.name)}</option>`).join('')}</select></label>
        <label class="field"><span class="label">Speed ×</span><input type="number" data-f="speed" min="0.1" max="10" step="0.1" value="${t.speed}" style="width:90px"></label>
        <label class="field"><span class="label">Strength %</span><input type="number" data-f="scale" min="0" max="100" step="5" value="${t.scale}" style="width:90px"></label></div>`).join('')}
        <div class="row">${obj.tracks.length < 2 ? '<button type="button" class="btn btn-sm" id="dAddTrack">＋ Second motor track (Edge 2)</button>' : '<button type="button" class="btn btn-sm" id="dRmTrack">Remove second track</button>'}</div></div>`;
  }
  host.innerHTML = html;
  host.onchange = null;
  drawDetail();
  $('#dName').onchange = e => saveObj({ name: e.target.value.trim() || obj.name });
  $('#dDelete').onclick = async () => { if (await ask(`Delete “${obj.name}”?`, 'Delete') && await run(() => api('DELETE', `/library/${S.kind}/${slugName}`), 'Deleted.')) { S.picked = null; await loadLib(); } };
  $('#dDownload').onclick = () => download(obj);
  if (wfs) attachDraw($('#dChart'), obj);
  else {
    host.onchange = e => {
      const tr = e.target.closest('.track'), f = e.target.dataset.f;
      if (e.target.dataset.toy) saveObj({ toys: $$('[data-toy]', host).filter(c => c.checked).map(c => c.dataset.toy) });
      else if (tr && f) { const tracks = obj.tracks.map(t => ({ ...t })), t = tracks[+tr.dataset.t]; t[f] = f === 'wf' ? e.target.value : +e.target.value; saveObj({ tracks }); }
    };
    $('#dAddTrack') && ($('#dAddTrack').onclick = () => saveObj({ tracks: [...obj.tracks, { ...obj.tracks[0] }] }));
    $('#dRmTrack') && ($('#dRmTrack').onclick = () => saveObj({ tracks: obj.tracks.slice(0, 1) }));
  }
}
function drawDetail() {
  const c = $('#dChart'), obj = S.picked && (S.kind === 'waveforms' ? S.wf : S.pat)[S.picked];
  if (!c || !obj) return;
  if (S.kind === 'waveforms') plot(c, [{ vals: obj.samples, color: css('--scope-1') }], Math.max(1, obj.samples.length / HZ));
  else { const secs = Math.min(120, patSecs(obj)); plot(c, trackCurves(obj, secs).map((v, i) => ({ vals: v, color: css(i ? '--scope-2' : '--scope-1') })), secs); }
}
async function saveObj(change) {
  const kind = S.kind, s = S.picked, obj = (kind === 'waveforms' ? S.wf : S.pat)[s];
  const r = await run(() => api('PUT', `/library/${kind}/${s}`, { ...obj, ...change }));
  const cache = kind === 'waveforms' ? S.wf : S.pat;
  if (r && r !== true) cache[s] = r;
  await loadLib();
}
function attachDraw(c, w) {
  let lastPt = null, dirty = false;
  const at = e => {
    const r = c.getBoundingClientRect(), g = c._geom;
    return { i: clamp(Math.floor((e.clientX - r.left - PAD.l) / g.pw * w.samples.length), 0, w.samples.length - 1), v: Math.round(clamp((r.bottom - PAD.b - e.clientY) / g.ph * 100, 0, 100)) };
  };
  const paint = e => {
    const p = at(e), a = lastPt || p, n = Math.abs(p.i - a.i);
    for (let k = 0; k <= n; k++) w.samples[a.i + Math.sign(p.i - a.i) * k] = Math.round(a.v + (p.v - a.v) * (n ? k / n : 1));
    lastPt = p; dirty = true; drawDetail();
  };
  c.onpointerdown = e => { c.setPointerCapture(e.pointerId); lastPt = null; paint(e); };
  c.onpointermove = e => e.buttons && paint(e);
  c.onpointerup = async () => { lastPt = null; if (dirty) { dirty = false; await saveObj({ samples: w.samples }); } };
}
function download(obj) {
  const body = S.kind === 'waveforms' ? { version: 1, name: obj.name, samples: obj.samples }
    : { version: 1, name: obj.name, toys: obj.toys, tracks: trackCurves(obj, patSecs(obj)).map(v => ({ samples: v })) };
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([JSON.stringify(body)], { type: 'application/json' }));
  a.download = slug(obj.name) + '.json'; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 2000);
}
$('#btnNew').onclick = async () => {
  const name = await askName(S.kind === 'waveforms' ? 'New waveform' : 'New pattern'); if (!name) return;
  const s = slug(name);
  if (S.lib[S.kind].some(e => e.slug === s)) { toast(`There is already one called “${name}”. Choose another name.`, true); return; }
  const body = S.kind === 'waveforms' ? { name, samples: Array(100).fill(50) } : { name, toys: ['edge', 'hush'], tracks: [{ wf: S.lib.waveforms[0]?.slug, speed: 1, scale: 100 }] };
  if (S.kind === 'patterns' && !body.tracks[0].wf) { toast('Make a waveform first.', true); return; }
  if (await run(() => api('PUT', `/library/${S.kind}/${s}`, body))) { S.picked = s; await loadLib(); }
};
/* uploads: the server reads and checks the file */
const drop = $('#drop');
['dragover', 'dragenter'].forEach(ev => drop.addEventListener(ev, e => { e.preventDefault(); drop.classList.add('over'); }));
['dragleave', 'drop'].forEach(ev => drop.addEventListener(ev, () => drop.classList.remove('over')));
drop.addEventListener('drop', e => { e.preventDefault(); upload([...e.dataTransfer.files]); });
$('#file').onchange = e => { upload([...e.target.files]); e.target.value = ''; };
async function upload(files) {
  for (const f of files) {
    const ext = f.name.split('.').pop().toLowerCase(), name = f.name.replace(/\.[^.]+$/, '');
    if (!['csv', 'funscript', 'json', 'txt'].includes(ext)) { toast(`${f.name}: only csv, funscript, json and txt files are read.`, true); continue; }
    const text = await f.text();
    const q = replace => `/library/${S.kind}/import?format=${ext}&name=${encodeURIComponent(name)}${replace ? '&replace=1' : ''}`;
    try {
      let r;
      try { r = await api('POST', q(false), text, { raw: true }); }
      catch (e) { if (e.code === 'conflict' && await ask(`${e.message} Replace it?`, 'Replace')) r = await api('POST', q(true), text, { raw: true }); else throw e; }
      toast(`Saved “${name}”.`);
      S.picked = S.kind === 'patterns' ? r.pattern : r.waveforms[0];
    } catch (e) { toast(`Could not read ${f.name}: ${e.message}`, true); }
  }
  await loadLib();
}

/* ---------- the access token ---------- */
const randomToken = () => btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(24)))).replace(/\+/g, '-').replace(/\//g, '_');
const goodToken = t => /^[\x21-\x7e]{8,}$/.test(t);
function changeToken(had) {
  const d = dialog(`<form method="dialog"><div class="dlg-head"><h3>${had ? 'Change' : 'Set'} the access token</h3><button type="button" class="x" data-r="0" aria-label="Close">✕</button></div><div class="dlg-body">
    <p class="fine">Every page and script that drives the toys must send this token. Copy it somewhere safe: it is not shown again.${had ? ' Anyone signed in with the old one will be asked again.' : ''}</p>
    <label class="field"><span class="label">Token (at least 8 characters, no spaces)</span><input type="text" id="tkNew" autocomplete="off" spellcheck="false"></label>
    <div class="row"><button type="button" class="btn" data-a="gen">Make a random one</button></div>
    <p class="fine err" id="tkErr" role="alert" hidden></p></div>
    <div class="dlg-foot"><button type="button" class="btn" data-r="0">Cancel</button><button class="btn btn-ink" value="ok">Save</button></div></form>`);
  const input = $('#tkNew', d), err = $('#tkErr', d);
  input.focus();
  const back = () => $('#btnSettings').click();
  d.onclick = e => {
    if (e.target.closest('[data-r]')) { d.close(); back(); }
    else if (e.target.closest('[data-a="gen"]')) { input.value = randomToken(); err.hidden = true; input.select(); }
  };
  d.querySelector('form').onsubmit = async ev => {
    ev.preventDefault();
    const t = input.value.trim();
    if (!goodToken(t)) { err.textContent = 'Use at least 8 letters, digits or symbols, and no spaces.'; err.hidden = false; return; }
    const keep = tokenRemembered();
    if (await run(() => api('PATCH', '/settings', { token: t }))) {
      keepToken(t, keep);
      toast('The access token is changed. Other pages and scripts need the new one.');
      d.close(); back();
    }
  };
}
async function removeToken(bind) {
  const open = bind.some(a => !/^(127\.|::1$|localhost$)/.test(a));
  const msg = 'Remove the access token? Anyone who can reach this address will be able to drive the toys.' + (open ? ' The program listens beyond this computer, so a session will not start until you set a token again, listen only on this computer, or allow it in Settings.' : '');
  const yes = await ask(msg, 'Remove it');
  if (yes && await run(() => api('PATCH', '/settings', { token: '' }), 'The access token is removed.')) keepToken('', false);
  $('#btnSettings').click();
}

/* ---------- settings, theme, keys ---------- */
$('#btnTheme').onclick = async () => { S.theme = effectiveTheme() === 'dark' ? 'light' : 'dark'; applyTheme(); await run(() => api('PATCH', '/settings', { ui: { theme: S.theme } })); };
$('#btnSettings').onclick = async () => {
  const [set, paths] = await Promise.all([run(() => api('GET', '/settings')), run(() => api('GET', '/paths'))]); if (!set || set === true) return;
  const d = dialog(`<div class="dlg-head"><h3>Settings</h3><button type="button" class="x" data-r="0" aria-label="Close">✕</button></div><div class="dlg-body">
    <label class="field"><span class="label">Theme</span><select id="sTheme">${['system', 'light', 'dark'].map(v => `<option${set.ui.theme === v ? ' selected' : ''}>${v}</option>`).join('')}</select></label>
    <label class="field"><span class="label">Fold a toy into the offline list after it has been offline for (minutes, 0 for never)</span><input type="number" id="sFold" min="0" max="10080" value="${set.ui.foldOfflineMins}"></label>
    <label class="field"><span class="label">Reconnect a toy that has said nothing for this many seconds (6 to 120, 0 for off)</span><input type="number" id="sSilent" min="0" max="120" value="${set.safety.silentSecs}"></label>
    <label class="field"><span class="label">Stop every toy if it is still silent after this many seconds, in all</span><input type="number" id="sEsc" min="11" max="600" value="${set.safety.escalateSecs}"></label>
    <label class="row"><input type="checkbox" id="sOpen"${set.safety.allowOpenAccess ? ' checked' : ''}> <span>Let a session start even though the program can be reached from the network and has no access token</span></label>
    <label class="row"><input type="checkbox" id="sStop"${set.safety.stopOnStart ? ' checked' : ''}> <span>When the program starts, connect the saved toys that are set to connect by themselves, and stop them</span></label>
    <label class="row"><input type="checkbox" id="sAwake"${set.safety.keepAwake ? ' checked' : ''}> <span>Keep the computer awake while a toy is playing</span></label>
    <div class="field"><span class="label">Access token</span>
      <p class="fine">${set.token ? 'A token is set: every page and script must send it.' : 'There is no token: anyone who can reach this address can drive the toys.'}</p>
      <div class="row"><button type="button" class="btn" data-a="tok">${set.token ? 'Change the token…' : 'Set a token…'}</button>${set.token ? '<button type="button" class="btn" data-a="rm">Remove the token…</button>' : ''}${token ? '<button type="button" class="btn" data-a="out">Sign out of this browser</button>' : ''}</div></div>
    <p class="fine">Listening on port ${set.port} (${set.bind.map(esc).join(', ')}). Port and addresses change in preferences.json and apply at the next start.</p>
    <p class="fine">Saved in ${esc(paths?.config || '')}</p></div>`);
  d.onclick = e => {
    if (e.target.closest('[data-r]')) { d.close(); return; }
    const a = e.target.closest('[data-a]')?.dataset.a;
    if (a === 'tok') changeToken(!!set.token);
    else if (a === 'rm') removeToken(set.bind);
    else if (a === 'out') { keepToken('', false); location.reload(); }
  };
  d.onchange = async () => { await run(() => api('PATCH', '/settings', { ui: { theme: $('#sTheme').value, foldOfflineMins: Math.max(0, Math.round(+$('#sFold').value || 0)) }, safety: { stopOnStart: $('#sStop').checked, keepAwake: $('#sAwake').checked, silentSecs: Math.max(0, Math.round(+$('#sSilent').value || 0)), escalateSecs: Math.max(0, Math.round(+$('#sEsc').value || 0)), allowOpenAccess: $('#sOpen').checked } })); };
};
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') { stopAll(); return; }
  if (e.key === ' ' && !/INPUT|SELECT|TEXTAREA|BUTTON|SUMMARY/.test(document.activeElement.tagName) && S.view === 'console' && !$$('dialog').some(d => d.open)) { e.preventDefault(); $('#btnSession').click(); }
});
window.addEventListener('resize', () => redrawAll());
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => S.theme === 'system' && applyTheme());

/* ---------- start ---------- */
applyTheme();
loadLib();
events();
