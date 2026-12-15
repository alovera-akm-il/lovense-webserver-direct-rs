/* Interactive mockup. Everything here is simulated: no Bluetooth, no server.
 * localStorage stands in for ~/.config/lovense-webserver-direct-rs/ (see docs/DESIGN.md). */
'use strict';

const HZ = 10;                 // waveform samples per second
const LEVEL_MAX = 20;          // the toy's own range
const MAX_SECS = 1800;               // longest uploaded curve; an item loops it for as long as it plays
const MAX_ITEM = 8 * 3600;           // longest single playlist item
const LENGTHS = [0, 900, 1800, 2700, 3600, 5400, 7200, 10800, 14400, 21600, 28800];   // 0 = until stopped; the server allows up to 8 h
const KEY = 'lovense-mock-v2';
// `max` is the default ceiling; `ramp` limits how fast the output may change, in levels per second.
const MODELS = {
  edge: { label: 'Edge 2', motors: ['Top motor', 'Second motor'], max: LEVEL_MAX },
  hush: { label: 'Hush 2', motors: ['Motor'], max: LEVEL_MAX },
  machine: { label: 'Mini Sex Machine', motors: ['Thrust speed'], max: 8, ramp: 2 }
};
const worksOn = p => p.toys.map(m => MODELS[m].label).join(', ');

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const esc = s => String(s).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
const pad2 = n => String(n).padStart(2, '0');
const mmss = s => { s = Math.floor(s); const h = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60); return h ? `${h}:${pad2(m)}:${pad2(s % 60)}` : `${m}:${pad2(s % 60)}`; };
const lenLabel = s => (!s ? 'Until stop' : s < 3600 ? `${s / 60} min` : `${Math.floor(s / 3600)} h${s % 3600 ? ` ${s % 3600 / 60} min` : ''}`);
const stepFor = d => (d < 60 ? 5 : d < 600 ? 30 : 300);       // bigger steps for longer items
const slug = s => s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') || 'untitled';
const css = v => getComputedStyle(document.documentElement).getPropertyValue(v).trim();
const uid = () => Math.random().toString(36).slice(2, 9);

/* ---------- built-in library ---------- */
function gen(secs, f) { return Array.from({ length: secs * HZ }, (_, i) => Math.round(clamp(f(i / HZ), 0, 100))); }
function defaults() {
  const waveforms = [
    { id: 'steady', name: 'Steady', samples: gen(4, () => 70) },
    { id: 'pulse', name: 'Pulse', samples: gen(4, t => (t % 1 < 0.45 ? 100 : 0)) },
    { id: 'tide', name: 'Tide', samples: gen(12, t => 55 - 45 * Math.cos(2 * Math.PI * t / 12)) },
    { id: 'climb', name: 'Climb', samples: gen(10, t => 10 + 9 * Math.floor(t)) },
    { id: 'heartbeat', name: 'Heartbeat', samples: gen(3, t => (t < 0.2 ? 100 : t < 0.4 ? 0 : t < 0.6 ? 75 : 0)) },
    { id: 'ripple', name: 'Ripple', samples: gen(6, t => 50 + 35 * Math.sin(2 * Math.PI * t) + 15 * Math.sin(2 * Math.PI * t * 2.5)) },
    { id: 'tease', name: 'Tease', samples: gen(16, t => (t < 9 ? t * 11 : t < 12 ? 0 : (t % 1 < 0.5 ? 90 : 20))) },
    // for the machine: long steps, because a motor moving a rod cannot follow fast pulses
    { id: 'slow-build', name: 'Slow build', samples: gen(80, t => [3, 4, 5, 6, 7, 8, 10, 12][Math.floor(t / 10)] / 12 * 100) },
    { id: 'long-wave', name: 'Long wave', samples: gen(40, t => [4, 6, 8, 10, 10, 8, 6, 4][Math.floor(t / 5)] / 10 * 100) },
    { id: 'surges', name: 'Surges', samples: gen(32, t => (Math.floor(t / 4) % 4 === 3 ? 100 : 50)) }
  ];
  const p = (id, name, toys, ...tracks) => ({ id, name, toys, tracks: tracks.map(([wf, speed = 1, scale = 100]) => ({ wf, speed, scale })) });
  const patterns = [
    p('alternate', 'Alternate', ['edge'], ['tide'], ['tide', 1, 60]),
    p('chase', 'Chase', ['edge'], ['pulse'], ['heartbeat']),
    p('undertow', 'Undertow', ['edge'], ['climb'], ['ripple', 0.5, 70]),
    p('rolling', 'Rolling', ['hush', 'edge'], ['tide']),
    p('flutter', 'Flutter', ['hush'], ['ripple', 2]),
    p('steady', 'Steady', ['edge', 'hush'], ['steady']),
    p('beat', 'Heartbeat', ['edge', 'hush'], ['heartbeat']),
    p('tease', 'Tease', ['edge', 'hush'], ['tease']),
    p('slow-build', 'Slow build', ['machine'], ['slow-build']),
    p('long-wave', 'Long wave', ['machine'], ['long-wave']),
    p('surges', 'Surges', ['machine'], ['surges'])
  ];
  const item = (pat, dur, level = 0) => ({ id: uid(), pat, dur, level });
  const toy = (id, name, model, battery, rssi, items, base = 10) => ({
    id, name, model, battery, rssi, link: 'ok', max: MODELS[model].max,
    base: MODELS[model].motors.map(() => base), out: MODELS[model].motors.map(() => 0), history: [],
    pl: { name: '', dirty: true, mode: 'loop', items, index: 0, pos: 0, status: 'playing' }
  });
  return {
    waveforms, patterns,
    toys: [
      toy('edger', 'Edger', 'edge', 79, -67, [item('alternate', 30), item('chase', 20, 3), item('undertow', 40, -2)]),
      toy('hush', 'Hush2_17', 'hush', 21, -74, [item('rolling', 36), item('beat', 15, 2), item('flutter', 20)]),
      toy('machine', 'Mini machine', 'machine', 90, -70, [item('slow-build', 80), item('long-wave', 40), item('surges', 32)], 6)
    ],
    playlists: [{ name: 'Slow start', model: 'hush', mode: 'loop', items: [{ pat: 'rolling', dur: 60, level: -3 }, { pat: 'tease', dur: 45, level: 0 }] }],
    sessions: [],
    session: { name: '', length: 7200, status: 'running', elapsed: 0 },
    prefs: { theme: 'system', libDur: 30 }
  };
}

let S;
try { S = JSON.parse(localStorage.getItem(KEY)); } catch (e) { S = null; }
if (!S || !S.toys) S = defaults();
let speed = 1, shown = 'all', libKind = 'waveforms', libFilter = 'all', picked = null, preview = 0, saveTimer = 0;

function save() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    try { localStorage.setItem(KEY, JSON.stringify({ ...S, toys: S.toys.map(t => ({ ...t, history: [] })) })); } catch (e) { /* private window: keep in memory */ }
  }, 300);
}
const wf = id => S.waveforms.find(w => w.id === id);
const pat = id => S.patterns.find(p => p.id === id);
const toyById = id => S.toys.find(t => t.id === id);
const fits = (p, t) => p.toys.includes(t.model);

function toast(msg) {
  const el = $('#toast'); el.textContent = msg; el.hidden = false;
  clearTimeout(el.t); el.t = setTimeout(() => (el.hidden = true), 3500);
}

/* ---------- playback maths ---------- */
function trackAt(track, t) {
  const w = wf(track.wf); if (!w) return 0;
  const i = Math.floor(t * track.speed * HZ) % w.samples.length;
  return w.samples[i] * track.scale / 100;
}
/** Level (0..20) each motor of `toy` has `t` seconds into playlist item `item`. */
function levels(toy, item, t) {
  const p = item && pat(item.pat);
  return toy.base.map((base, m) => {
    if (!p) return 0;
    const track = p.tracks[Math.min(m, p.tracks.length - 1)];
    const strength = clamp(base + item.level, 0, toy.max);
    return Math.round(trackAt(track, t) / 100 * strength);
  });
}
/** What plays `ahead` seconds from now, following the playlist (shuffle is shown as list order). */
function future(toy, ahead) {
  const pl = toy.pl; let i = pl.index, t = pl.pos + (pl.status === 'playing' ? ahead : 0);
  for (let n = 0; n < 50 && pl.items[i]; n++) {
    if (t < pl.items[i].dur) return levels(toy, pl.items[i], t);
    t -= pl.items[i].dur; i++;
    if (i >= pl.items.length) { if (pl.mode === 'once') break; i = 0; }
  }
  return toy.base.map(() => 0);
}
const running = toy => toy.link === 'ok' && toy.pl.status === 'playing';
const outputNow = toy => (running(toy) ? toy.out.map(Math.round) : toy.base.map(() => 0));
/** Moves `from` toward `to`, no faster than the toy type allows. Stopping is never slowed: see tickOutput. */
function slew(toy, from, to) {
  const r = MODELS[toy.model].ramp;
  return to.map((v, m) => (r ? from[m] + clamp(v - from[m], -r / HZ, r / HZ) : v));
}
function tickOutput(toy) { toy.out = running(toy) ? slew(toy, toy.out, future(toy, 0)) : toy.base.map(() => 0); }
function forecast(toy, secs) {
  let v = toy.out;
  return Array.from({ length: secs * HZ + 1 }, (_, k) => (running(toy) ? (v = slew(toy, v, future(toy, k / HZ))).map(Math.round) : toy.base.map(() => 0)));
}

function step(toy, dir) {
  const pl = toy.pl, n = pl.items.length; if (!n) return;
  if (pl.mode === 'shuffle' && n > 1) { let i; do i = Math.floor(Math.random() * n); while (i === pl.index); pl.index = i; }
  else if (dir > 0 && pl.index === n - 1 && pl.mode === 'once') { pl.status = 'stopped'; pl.index = 0; }
  else { if (dir > 0 && pl.index === n - 1) pl.loops = (pl.loops || 0) + 1; pl.index = (pl.index + dir + n) % n; }
  pl.pos = 0;
}

/* ---------- actions ---------- */
function sessionStart() {
  const able = S.toys.filter(t => t.link === 'ok' && t.pl.items.length);
  if (!able.length) return toast('No connected toy has anything to play.');
  if (S.session.status === 'finished' || S.session.status === 'stopped') S.session.elapsed = 0;
  S.session.status = 'running';
  able.forEach(t => { t.pl.status = 'playing'; t.held = false; });
  if (able.every(t => t.base.every(b => !b))) toast('Every level is 0. Raise a level to feel anything.');
}
function sessionPause() { S.session.status = 'paused'; S.toys.forEach(t => t.pl.status === 'playing' && (t.pl.status = 'paused')); }
function sessionStop() { S.session.status = 'stopped'; S.session.elapsed = 0; S.toys.forEach(t => { t.pl.status = 'stopped'; t.pl.pos = 0; t.pl.index = 0; t.pl.loops = 0; }); }
function stopToy(t) { t.pl.status = 'stopped'; t.pl.pos = 0; t.pl.index = 0; t.pl.loops = 0; t.base = t.base.map(() => 0); t.out = t.base.map(() => 0); t.held = false; }
function stopAll() {
  sessionStop(); S.toys.forEach(stopToy); renderAll();
  toast(S.toys.some(t => t.link !== 'ok') ? 'Stop could NOT reach a disconnected toy. Hold its button.' : 'Stopped. Every level is 0.');
}
function drop(t) {
  if (t.link !== 'ok') return;
  t.link = 'lost'; if (t.pl.status === 'playing') t.pl.status = 'paused';
  renderAll(); toast(`Lost the link to ${t.name}.`);
}
function reconnect(t) {
  if (t.link === 'ok') return;
  t.link = 'ok'; t.held = true; t.pl.status = 'paused'; t.rssi = -70;
  renderAll(); toast(`${t.name} is back. It was sent a stop and stays quiet until you press Resume.`);
}

/* ---------- charts ---------- */
function size(c) {
  const r = window.devicePixelRatio || 1, w = c.clientWidth, h = c.clientHeight;
  if (c.width !== Math.round(w * r) || c.height !== Math.round(h * r)) { c.width = Math.round(w * r); c.height = Math.round(h * r); }
  const g = c.getContext('2d'); g.setTransform(r, 0, 0, r, 0, 0); g.clearRect(0, 0, w, h);
  return { g, w, h };
}
const PAD = { l: 44, r: 12, t: 12, b: 34 };
/** Time (x) against amplitude (y). `series`: [{color, at(seconds)}]. */
function chart(c, { from, to, yMax, yLabel, series, head, marks = [] }) {
  const { g, w, h } = size(c); if (!w) return;
  const x = t => PAD.l + (t - from) / (to - from) * (w - PAD.l - PAD.r);
  const y = v => h - PAD.b - v / yMax * (h - PAD.t - PAD.b);
  const font = `11px ${css('--font')}`;
  g.font = font; g.lineWidth = 1; g.strokeStyle = css('--scope-grid'); g.fillStyle = css('--scope-ink');
  g.textAlign = 'right'; g.textBaseline = 'middle';
  for (let i = 0; i <= 4; i++) { const v = yMax * i / 4; g.beginPath(); g.moveTo(PAD.l, y(v)); g.lineTo(w - PAD.r, y(v)); g.stroke(); g.fillText(String(Math.round(v)), PAD.l - 6, y(v)); }
  const span = to - from, tick = [0.5, 1, 2, 5, 10, 30, 60, 120, 300].find(s => span / s <= 10) || 600;
  g.textAlign = 'center'; g.textBaseline = 'top';
  for (let t = Math.ceil(from / tick) * tick; t <= to + 1e-6; t += tick) { g.beginPath(); g.moveTo(x(t), PAD.t); g.lineTo(x(t), h - PAD.b); g.stroke(); g.fillText(`${+t.toFixed(1)}s`, x(t), h - PAD.b + 5); }
  g.fillText('time', (PAD.l + w - PAD.r) / 2, h - 13);
  g.save(); g.translate(11, (PAD.t + h - PAD.b) / 2); g.rotate(-Math.PI / 2); g.textBaseline = 'middle'; g.fillText(yLabel, 0, 0); g.restore();
  const pts = Math.max(2, Math.floor(w - PAD.l - PAD.r));
  series.forEach(s => {
    g.beginPath();
    for (let i = 0; i <= pts; i++) { const t = from + span * i / pts, yy = y(s.at(Math.min(t, to - 1e-4))); i ? g.lineTo(x(t), yy) : g.moveTo(x(t), yy); }
    g.strokeStyle = s.color; g.lineWidth = 2; g.stroke();
    g.lineTo(x(to), y(0)); g.lineTo(x(from), y(0)); g.closePath();
    g.globalAlpha = 0.22; g.fillStyle = s.color; g.fill(); g.globalAlpha = 1;
  });
  marks.forEach(m => { g.setLineDash([4, 4]); g.strokeStyle = css('--scope-ink'); g.lineWidth = 1; g.beginPath(); g.moveTo(x(m.t), PAD.t); g.lineTo(x(m.t), h - PAD.b); g.stroke(); g.setLineDash([]); g.fillStyle = css('--scope-ink'); g.textAlign = 'left'; g.textBaseline = 'top'; g.fillText(m.label, x(m.t) + 4, PAD.t); });
  if (head != null) {
    g.fillStyle = 'rgba(8,18,22,.45)'; g.fillRect(PAD.l, PAD.t, x(head) - PAD.l, h - PAD.t - PAD.b);
    g.strokeStyle = '#fff'; g.lineWidth = 2; g.beginPath(); g.moveTo(x(head), PAD.t); g.lineTo(x(head), h - PAD.b); g.stroke();
  }
}
function spark(c, tracks, secs) {
  const { g, w, h } = size(c); if (!w) return;
  tracks.forEach((tr, m) => {
    g.beginPath(); g.moveTo(0, h);
    for (let i = 0; i <= w; i++) g.lineTo(i, h - trackAt(tr, secs * i / w) / 100 * (h - 4));
    g.lineTo(w, h); g.closePath();
    g.fillStyle = css(m ? '--m2' : '--m1'); g.globalAlpha = m ? 0.65 : 0.85; g.fill(); g.globalAlpha = 1;
  });
}
const patSecs = p => Math.max(1, ...p.tracks.map(t => wf(t.wf) ? wf(t.wf).samples.length / HZ / t.speed : 1));

/* ---------- console rendering ---------- */
function signalBars(rssi) {
  const n = rssi > -65 ? 4 : rssi > -75 ? 3 : rssi > -82 ? 2 : 1;
  return `<span class="bars ${rssi <= -80 ? 'weak' : ''}">${[4, 7, 10, 14].map((h, i) => `<i class="${i < n ? 'on' : ''}" style="height:${h}px"></i>`).join('')}</span>`;
}
function renderCards() {
  $('#toyCards').innerHTML = S.toys.map(t => `
    <section class="rail-sec" data-toy="${t.id}">
      <div class="toy-head">
        <div class="grow"><h2>${esc(t.name)}</h2><p class="fine">${MODELS[t.model].label} &middot; via this computer (hci0)${MODELS[t.model].ramp ? `<br>Limit ${t.max}, changes at most ${MODELS[t.model].ramp} levels a second. Not tested on real hardware.` : ''}</p></div>
        <button type="button" class="btn btn-sm btn-stop" data-act="stop-toy">Stop</button>
      </div>
      <div class="row between" style="margin-top:8px"><span class="fine"><span class="dot ${t.link === 'ok' ? '' : 'bad'}"></span> ${t.link === 'ok' ? 'Connected' : 'Link lost'}</span><span class="fine" data-live="rssi"></span></div>
      <div class="battery">Battery <div class="bar"><i style="width:${t.battery}%"></i></div><span>${t.battery}%</span></div>
      ${t.link !== 'ok' ? '<div class="alert" role="alert"><b>Connection lost.</b> It may still be running, and Stop cannot reach it. <b>Switch it off on the toy itself.</b></div>' : ''}
      ${t.link === 'ok' && t.held ? '<div class="alert held">Reconnected and stopped. Nothing resumes by itself.<br><button type="button" class="btn btn-sm btn-ink" data-act="resume">Resume</button></div>' : ''}
      ${MODELS[t.model].motors.map((m, i) => `
        <div class="motor" data-m="${i}">
          <div class="row between"><span class="label">${m}: base level</span><span class="fine" data-live="out${i}"></span></div>
          <div class="motor-body">
            <output class="num level">${t.base[i]}</output>
            <div><input type="range" min="0" max="${t.max}" value="${t.base[i]}" data-act="base" data-m="${i}" aria-label="${esc(t.name)} ${m} base level">
              <div class="steps">${[-5, -1, 1, 5].map(d => `<button type="button" class="btn btn-sm" data-act="bump" data-m="${i}" data-d="${d}">${d > 0 ? '+' : '&minus;'}${Math.abs(d)}</button>`).join('')}</div>
            </div>
          </div>
        </div>`).join('')}
    </section>`).join('');
}
function renderPanels() {
  $('#toySeg').innerHTML = [['all', 'All'], ...S.toys.map(t => [t.id, t.name])].map(([id, n]) => `<button type="button" data-show="${id}" class="${shown === id ? 'on' : ''}">${esc(n)}</button>`).join('');
  $('#toyPanels').innerHTML = S.toys.filter(t => shown === 'all' || shown === t.id).map(t => {
    const pl = t.pl, item = pl.items[pl.index], p = item && pat(item.pat), next = pl.items[(pl.index + 1) % pl.items.length];
    return `
    <section class="panel" data-toy="${t.id}">
      <div class="panel-head">
        <div><h2>${esc(t.name)}</h2><p class="fine">${MODELS[t.model].label} playlist${pl.name ? ` &middot; ${esc(pl.name)}${pl.dirty ? ' (edited)' : ''}` : ' &middot; not saved'}</p></div>
        <div class="row">
          <button type="button" class="btn btn-sm" data-act="prev" aria-label="Previous">&#9198;</button>
          <button type="button" class="btn btn-sm btn-ink" data-act="play">${pl.status === 'playing' ? '&#10074;&#10074; Pause' : '&#9654; Play'}</button>
          <button type="button" class="btn btn-sm" data-act="next" aria-label="Next">&#9197;</button>
        </div>
      </div>
      <div class="now">
        <div><div class="now-title">${p ? esc(p.name) : 'Nothing queued'}</div>
          <p class="fine">${p ? `Item ${pl.index + 1} of ${pl.items.length}. Next: ${esc(pat(next.pat)?.name || '-')}.` : 'Add a pattern to start.'}</p></div>
        <span class="num clock" data-live="itemClock"></span>
      </div>
      <div class="scope"><canvas data-live="scope" aria-label="Live waveform for ${esc(t.name)}: level against time"></canvas></div>
      <div class="scope-key">${MODELS[t.model].motors.map((m, i) => `<span class="key ${i ? 'm2' : ''}">${m}</span>`).join('')}<span>Left of the line is what was sent; right is what comes next.</span></div>
      <div class="pl-bar">
        <div class="seg" aria-label="Play order">${['once', 'loop', 'shuffle'].map(m => `<button type="button" data-act="mode" data-v="${m}" class="${pl.mode === m ? 'on' : ''}">${m[0].toUpperCase() + m.slice(1)}</button>`).join('')}</div>
        <div class="row">
          <details class="menu"><summary class="btn btn-sm">Saved playlists</summary><div class="menu-body">
            ${S.playlists.filter(x => x.model === t.model).map(x => `<div class="menu-item"><button type="button" data-act="pl-load" data-name="${esc(x.name)}">${esc(x.name)} <span class="fine">${x.items.length} items</span></button><button type="button" class="x" data-act="pl-del" data-name="${esc(x.name)}" aria-label="Delete">&#10005;</button></div>`).join('') || `<p class="fine">None saved for ${MODELS[t.model].label}.</p>`}
            <div class="menu-save"><input type="text" placeholder="Name" value="${esc(pl.name)}" aria-label="Playlist name"><button type="button" class="btn btn-sm" data-act="pl-save">Save</button></div>
          </div></details>
          <button type="button" class="btn btn-sm" data-act="add">+ Add pattern</button>
        </div>
      </div>
      ${pl.items.length ? `<ol class="pl-list">${pl.items.map((it, i) => `
        <li class="pl-row ${i === pl.index ? 'active' : ''}" draggable="true" data-i="${i}">
          <span class="grip" title="Drag to reorder">&#8942;&#8942;</span>
          <button type="button" class="idx" data-act="jump" title="Play this one">${i + 1}</button>
          <span class="pl-name"><strong>${esc(pat(it.pat)?.name || 'Missing')}</strong><span class="fine">${pat(it.pat) ? worksOn(pat(it.pat)) : ''}</span></span>
          <span class="strip"><canvas data-pat="${it.pat}"></canvas></span>
          <span class="stepper s-dur"><button type="button" data-act="dur" data-d="-5">&minus;</button><span>${mmss(it.dur)}</span><button type="button" data-act="dur" data-d="5">+</button></span>
          <span class="stepper s-lvl" title="Level added to the base"><button type="button" data-act="lvl" data-d="-1">&minus;</button><span>${it.level > 0 ? '+' : ''}${it.level} lvl</span><button type="button" data-act="lvl" data-d="1">+</button></span>
          <button type="button" class="x" data-act="remove" aria-label="Remove">&#10005;</button>
        </li>`).join('')}</ol>` : '<div class="empty">This playlist is empty. Add a pattern from the library.</div>'}
    </section>`;
  }).join('');
  $$('#toyPanels canvas[data-pat]').forEach(c => { const p = pat(c.dataset.pat); if (p) spark(c, p.tracks, patSecs(p) * 2); });
}
function renderSession() {
  const s = S.session;
  $('#sessLen').textContent = lenLabel(s.length);
  $('#sessSummary').textContent = `${s.name ? s.name : 'Not saved'}. ${S.toys.map(t => `${t.name} has ${t.pl.items.length} items`).join(', ')}.`;
  $('#btnSession').innerHTML = s.status === 'running' ? '&#10074;&#10074; Pause session' : s.status === 'paused' ? '&#9654; Resume session' : '&#9654; Start session';
  $('#sessMenu .menu-body').innerHTML = `${S.sessions.map(x => `<div class="menu-item"><button type="button" data-act="s-load" data-name="${esc(x.name)}">${esc(x.name)} <span class="fine">${x.toys.length} toys</span></button><button type="button" class="x" data-act="s-del" data-name="${esc(x.name)}" aria-label="Delete">&#10005;</button></div>`).join('') || '<p class="fine">No saved sessions yet. A session keeps every toy\'s playlist and base levels.</p>'}
    <div class="menu-save"><input type="text" placeholder="Name" value="${esc(s.name)}" aria-label="Session name"><button type="button" class="btn btn-sm" data-act="s-save">Save</button></div>`;
}
/* ---------- long sessions: the whole plan at a glance ---------- */
const TL_WINDOW = 4 * 3600;     // for "until stop", the timeline shows this much
const tlSpan = () => S.session.length || TL_WINDOW;
const total = t => t.pl.items.reduce((a, it) => a + it.dur, 0);
const hue = id => [...id].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7);
const shortLen = s => (s < 3600 ? `${Math.round(s / 60)}m` : `${+(s / 3600).toFixed(1)}h`);
/** Where `toy` is in its own play time: whole passes done, plus the item in progress. */
function playedSecs(t) { const pl = t.pl; return (pl.loops || 0) * total(t) + pl.items.slice(0, pl.index).reduce((a, it) => a + it.dur, 0) + pl.pos; }
function planNotes(t) {
  const L = S.session.length, tot = total(t), pl = t.pl;
  if (!tot) return { text: 'Nothing queued: this toy stays quiet.', warn: true };
  if (pl.mode === 'once') {
    if (L && tot < L) return { text: `Plays once and ends at ${mmss(tot)}, ${mmss(L - tot)} before the session ends. Then it stays quiet.`, warn: true };
    return { text: `Plays once, ${mmss(tot)} in all.`, warn: false };
  }
  const n = tlSpan() / tot;
  return { text: `${mmss(tot)} per pass, ${pl.mode === 'shuffle' ? 'shuffled each pass, ' : ''}repeating ${n < 10 ? n.toFixed(1) : Math.round(n)} times${L ? '' : ' in the first 4 h'}.`, warn: false };
}
function renderTimeline() {
  const L = S.session.length;
  const warns = [];
  $('#tlRows').innerHTML = S.toys.map(t => {
    const n = planNotes(t);
    if (n.warn) warns.push(`${t.name}: ${n.text}`);
    if (t.battery < 30 && (!L || L >= 1800)) warns.push(`${t.name}'s battery is ${t.battery}%. It may not last ${L ? `${lenLabel(L)}` : 'a long session'}.`);
    return `<div class="tl-row" data-tl="${t.id}"><div class="tl-name"><strong>${esc(t.name)}</strong><span class="fine">${MODELS[t.model].label}</span></div><canvas aria-label="${esc(t.name)}'s playlist laid out over the session"></canvas><p class="fine tl-note ${n.warn ? 'warn' : ''}">${esc(n.text)}</p></div>`;
  }).join('');
  $('#tlHint').textContent = L ? `Whole session, ${lenLabel(L)}.` : 'Until stopped. Showing the first 4 hours.';
  $('#sessWarn').innerHTML = warns.map(w => `<li>${esc(w)}</li>`).join('');
  $('#sessWarn').hidden = !warns.length;
}
function drawTimeline() {
  const span = tlSpan();
  $$('#tlRows .tl-row').forEach(row => {
    const t = toyById(row.dataset.tl), c = $('canvas', row), { g, w, h } = size(c); if (!w || !t) return;
    const x = sec => 4 + sec / span * (w - 8), top = 4, bar = h - 22;
    g.fillStyle = css('--paper'); g.fillRect(0, 0, w, h);
    const tot = total(t);
    if (tot) {
      const passes = t.pl.mode === 'once' ? 1 : Math.ceil(span / tot);
      for (let k = 0; k < passes; k++) {
        let at = k * tot;
        for (const it of t.pl.items) {
          if (at >= span) break;
          const x0 = x(at), x1 = Math.max(x0 + 1, x(Math.min(span, at + it.dur)) - 0.5);
          g.fillStyle = `hsl(${hue(it.pat)} 42% ${css('--scope-bg') === '#081216' ? 62 : 42}%)`;
          g.globalAlpha = t.pl.mode === 'shuffle' ? 0.55 : 0.9; g.fillRect(x0, top, x1 - x0, bar); g.globalAlpha = 1;
          at += it.dur;
        }
      }
    }
    // time axis
    const tick = [60, 300, 600, 900, 1800, 3600, 7200].find(v => span / v <= 8) || 14400;
    g.font = `11px ${css('--font')}`; g.fillStyle = css('--ink-2'); g.strokeStyle = css('--line-strong'); g.textBaseline = 'top'; g.textAlign = 'center'; g.lineWidth = 1;
    for (let v = 0; v <= span + 1; v += tick) { g.beginPath(); g.moveTo(x(v), top + bar); g.lineTo(x(v), top + bar + 4); g.stroke(); g.fillText(v ? shortLen(v) : '0', Math.min(w - 12, Math.max(10, x(v))), top + bar + 6); }
    if (t.pl.items.length && t.pl.mode !== 'shuffle') {
      const m = x(Math.min(span, playedSecs(t)));
      g.strokeStyle = css('--ink'); g.lineWidth = 2; g.beginPath(); g.moveTo(m, 0); g.lineTo(m, top + bar + 2); g.stroke();
    }
  });
}
function renderAll() { renderSession(); renderTimeline(); renderCards(); renderPanels(); live(); save(); }

function live() {
  const s = S.session, lost = S.toys.filter(t => t.link !== 'ok').length;
  $('#linkDot').className = 'dot' + (lost ? ' bad' : '');
  $('#linkTxt').textContent = `${S.toys.length - lost} of ${S.toys.length} toys connected`;
  $('#sessStatus').textContent = s.status[0].toUpperCase() + s.status.slice(1);
  $('#sessClock').textContent = s.length ? `${mmss(s.elapsed)} of ${mmss(s.length)}` : mmss(s.elapsed);
  $('#sessBar').style.width = s.length ? `${Math.min(100, s.elapsed / s.length * 100)}%` : '0';
  S.toys.forEach(t => {
    const card = $(`#toyCards [data-toy="${t.id}"]`), panel = $(`#toyPanels [data-toy="${t.id}"]`);
    if (card) {
      $('[data-live="rssi"]', card).innerHTML = t.link === 'ok' ? `${signalBars(t.rssi)} ${Math.round(t.rssi)} dBm` : 'no signal';
      outputNow(t).forEach((v, i) => ($(`[data-live="out${i}"]`, card).textContent = t.link === 'ok' ? `output now ${v}` : 'output unknown'));
    }
    if (!panel) return;
    const item = t.pl.items[t.pl.index];
    $('[data-live="itemClock"]', panel).textContent = item ? `${mmss(t.pl.pos)} of ${mmss(item.dur)}` : '';
    const past = 8, ahead = 22, marks = [];
    if (item && t.pl.status === 'playing' && item.dur - t.pl.pos < ahead && t.pl.mode !== 'shuffle') {
      const n = t.pl.items[(t.pl.index + 1) % t.pl.items.length];
      marks.push({ t: item.dur - t.pl.pos, label: pat(n.pat)?.name || '' });
    }
    const next = forecast(t, ahead);
    chart($('[data-live="scope"]', panel), {
      from: -past, to: ahead, yMax: LEVEL_MAX, yLabel: 'level (0-20)', head: 0, marks,
      series: t.base.map((_, m) => ({
        color: css(m ? '--scope-2' : '--scope-1'),
        at: x => (x < 0 ? (t.history[t.history.length + Math.floor(x * HZ)]?.[m] || 0) : next[Math.floor(x * HZ)]?.[m] || 0)
      }))
    });
  });
}

/* ---------- library ---------- */
function renderLibrary() {
  const isWf = libKind === 'waveforms';
  $('#btnNew').textContent = isWf ? '+ Draw a waveform' : '+ New pattern';
  $('#dropTitle').textContent = isWf ? 'Upload a waveform' : 'Upload a pattern';
  $('#dropHelp').textContent = isWf
    ? 'Drop a file here: CSV (time, level), .funscript, .json, or .txt with Lovense-style digits 0-9, one per half second.'
    : 'Drop a file here: CSV with time, motor1, motor2 columns, or a pattern .json. Its curves are saved as waveforms too.';
  $('#libFilter').hidden = isWf;
  $('#libFilter').innerHTML = [['all', 'All toys'], ...Object.entries(MODELS).map(([k, m]) => [k, m.label])].map(([k, n]) => `<button type="button" data-filter="${k}" class="${libFilter === k ? 'on' : ''}">${n}</button>`).join('');
  const list = isWf ? S.waveforms : S.patterns.filter(p => libFilter === 'all' || p.toys.includes(libFilter));
  $('#libGrid').innerHTML = list.map(x => `<button type="button" class="tile ${picked === x.id ? 'sel' : ''}" data-pick="${x.id}"><canvas></canvas><strong>${esc(x.name)}</strong><span class="fine">${isWf ? `${mmss(x.samples.length / HZ)} loop, peak ${Math.max(...x.samples)}%` : `Works on ${worksOn(x)}`}</span></button>`).join('');
  $$('#libGrid .tile').forEach(el => {
    const x = list.find(i => i.id === el.dataset.pick);
    const tracks = isWf ? [{ wf: x.id, speed: 1, scale: 100 }] : x.tracks;
    spark($('canvas', el), tracks, isWf ? x.samples.length / HZ : patSecs(x));
  });
  renderDetail();
}
function renderDetail() {
  const box = $('#detail'), x = S[libKind].find(i => i.id === picked);
  box.hidden = !x; if (!x) return;
  const isWf = libKind === 'waveforms';
  box.innerHTML = `
    <div class="panel-head">
      <label class="field"><span class="label">Name</span><input type="text" id="dName" value="${esc(x.name)}"></label>
      ${isWf ? '<p class="fine">Drag across the graph to draw the curve.</p>' : `<fieldset class="works"><legend class="label">Works on</legend>${Object.entries(MODELS).map(([k, m]) => `<label><input type="checkbox" data-toytype="${k}" ${x.toys.includes(k) ? 'checked' : ''}> ${m.label}</label>`).join('')}</fieldset>`}
    </div>
    <div class="chart ${isWf ? 'draw' : ''}"><canvas id="dChart" aria-label="Amplitude against time"></canvas></div>
    ${isWf ? '' : `<div class="scope-key">${x.tracks.map((_, i) => `<span class="key ${i ? 'm2' : ''}">${trackName(x, i)}</span>`).join('')}${x.tracks.length > 1 && x.toys.some(k => k !== 'edge') ? '<span>Toys with one motor use the first curve.</span>' : ''}</div>
    <div class="tracks">${x.tracks.map((tr, i) => `<div class="track" data-tr="${i}">
      <label class="field"><span class="label">${trackName(x, i)}</span><select data-k="wf">${S.waveforms.map(w => `<option value="${w.id}" ${w.id === tr.wf ? 'selected' : ''}>${esc(w.name)}</option>`).join('')}</select></label>
      <label class="field"><span class="label">Speed</span><select data-k="speed">${[0.5, 1, 1.5, 2].map(v => `<option ${v === tr.speed ? 'selected' : ''} value="${v}">${v}&times;</option>`).join('')}</select></label>
      <label class="field"><span class="label">Strength ${tr.scale}%</span><input type="range" min="10" max="100" step="5" value="${tr.scale}" data-k="scale"></label>
    </div>`).join('')}
    ${x.toys.includes('edge') ? `<div><button type="button" class="btn btn-sm" data-act="motors">${x.tracks.length > 1 ? 'Use one curve for both Edge motors' : '+ Separate curve for the second Edge motor'}</button></div>` : ''}</div>`}
    <div class="detail-foot">
      ${isWf ? '' : S.toys.filter(t => fits(x, t)).map(t => `<button type="button" class="btn btn-ink" data-act="to-list" data-to="${t.id}">Add to ${esc(t.name)}</button>`).join('')}
      ${isWf ? `<div class="field"><span class="label">Length</span><div class="stepper"><button type="button" data-act="w-len" data-d="-1">&minus;</button><span>${x.samples.length / HZ} s</span><button type="button" data-act="w-len" data-d="1">+</button></div></div>
        <button type="button" class="btn" data-act="w-smooth">Smooth</button>` : ''}
      <button type="button" class="btn" data-act="export">Download file</button>
      <button type="button" class="btn" data-act="delete">Delete</button>
    </div>`;
  if (isWf) wireDrawing(x);
}
const trackName = (p, i) => (p.tracks.length > 1 ? `Edge ${MODELS.edge.motors[i].toLowerCase()}` : 'Curve');
function drawDetail() {
  const c = $('#dChart'), x = S[libKind].find(i => i.id === picked);
  if (!c || !x || $('#viewLibrary').hidden) return;
  const tracks = libKind === 'waveforms' ? [{ wf: x.id, speed: 1, scale: 100 }] : x.tracks;
  const secs = libKind === 'waveforms' ? x.samples.length / HZ : patSecs(x);
  chart(c, { from: 0, to: secs, yMax: 100, yLabel: 'amplitude (%)', head: preview % secs, series: tracks.map((tr, m) => ({ color: css(m ? '--scope-2' : '--scope-1'), at: t => trackAt(tr, t) })) });
}
function wireDrawing(w) {
  const c = $('#dChart'); let last = null;
  const at = e => {
    const r = c.getBoundingClientRect();
    return {
      i: clamp(Math.floor((e.clientX - r.left - PAD.l) / (r.width - PAD.l - PAD.r) * w.samples.length), 0, w.samples.length - 1),
      v: Math.round(clamp((r.bottom - PAD.b - e.clientY) / (r.height - PAD.t - PAD.b) * 100, 0, 100))
    };
  };
  const paint = e => {
    const p = at(e), a = last || p, n = Math.abs(p.i - a.i);
    for (let k = 0; k <= n; k++) w.samples[a.i + Math.sign(p.i - a.i) * k] = Math.round(a.v + (p.v - a.v) * (n ? k / n : 1));
    last = p;
  };
  c.onpointerdown = e => { c.setPointerCapture(e.pointerId); last = null; paint(e); };
  c.onpointermove = e => e.buttons && paint(e);
  c.onpointerup = () => { last = null; renderLibrary(); renderPanels(); save(); };
}
function uniqueName(kind, name) { let n = name, i = 2; while (S[kind].some(x => x.name.toLowerCase() === n.toLowerCase())) n = `${name} ${i++}`; return n; }
function addWave(name, samples) { const n = uniqueName('waveforms', name); const w = { id: `${slug(n)}-${uid()}`, name: n, samples }; S.waveforms.push(w); return w; }
function addPattern(name, toys, curves) {
  const n = uniqueName('patterns', name);
  const tracks = curves.map((s, i) => ({ wf: addWave(curves.length > 1 ? `${n} motor ${i + 1}` : n, s).id, speed: 1, scale: 100 }));
  const p = { id: `${slug(n)}-${uid()}`, name: n, toys, tracks }; S.patterns.push(p); return p;
}

/* ---------- upload parsing (the server does the same checks) ---------- */
function resample(points, linear) {           // points: [[seconds, amplitude 0..100]]
  points = points.filter(p => p.every(Number.isFinite) && p[0] >= 0).sort((a, b) => a[0] - b[0]);
  if (!points.length) throw new Error('no usable rows');
  const t0 = points[0][0], gap = points.length > 1 ? (points.at(-1)[0] - t0) / (points.length - 1) : 1;
  const secs = points.at(-1)[0] - t0 + (linear ? 1 / HZ : gap || 1);
  if (secs > MAX_SECS) throw new Error('longer than 30 minutes');
  let j = 0;
  return Array.from({ length: Math.max(HZ, Math.round(secs * HZ)) }, (_, i) => {
    const t = t0 + i / HZ;
    while (j + 1 < points.length && points[j + 1][0] <= t + 1e-9) j++;
    const a = points[j], b = points[j + 1];
    const v = linear && b && b[0] > a[0] ? a[1] + (b[1] - a[1]) * clamp((t - a[0]) / (b[0] - a[0]), 0, 1) : a[1];
    return Math.round(clamp(v, 0, 100));
  });
}
function parseCsv(text) {
  const rows = text.trim().split(/\r?\n/).map(l => l.split(/[,;\t]/).map(s => s.trim()));
  const head = rows[0].some(c => c && isNaN(Number(c))) ? rows.shift().map(s => s.toLowerCase()) : null;
  let tCol = 0, vCols = rows[0].map((_, i) => i).slice(1);
  if (head) {
    tCol = ['second', 'seconds', 'time_s', 't', 'time'].map(n => head.indexOf(n)).find(i => i >= 0) ?? 0;
    const named = head.map((n, i) => (/^(level|amplitude|amp|value|motor ?\d|vibrate\d?)$/.test(n) ? i : -1)).filter(i => i >= 0);
    vCols = named.length ? named : head.map((_, i) => i).filter(i => i !== tCol);
  }
  vCols = vCols.slice(0, 2);
  if (!vCols.length) throw new Error('needs a time column and a level column');
  const peak = Math.max(...rows.flatMap(r => vCols.map(i => Number(r[i]) || 0)));
  const scale = peak <= LEVEL_MAX ? 100 / LEVEL_MAX : 1;   // 0..20 is read as toy levels, else percent
  return vCols.map(i => resample(rows.map(r => [Number(r[tCol]), Number(r[i]) * scale]), false));
}
/** Returns {name, curves: [samples, ...], model?}. */
function parseFile(name, text) {
  if (text.length > 1e6) throw new Error('larger than 1 MB');
  const base = name.replace(/\.[^.]+$/, ''), ext = name.split('.').pop().toLowerCase();
  if (ext === 'csv') return { name: base, curves: parseCsv(text) };
  if (ext === 'txt') {
    const d = text.replace(/P\d*:(\d+\/\d+:)?/g, '').replace(/[^0-9]/g, '');
    if (!d) throw new Error('no digits found');
    return { name: base, curves: [resample([...d].map((c, i) => [i / 2, Number(c) / 9 * 100]), false)] };
  }
  const j = JSON.parse(text);
  if (Array.isArray(j.actions)) return { name: base, curves: [resample(j.actions.map(a => [a.at / 1000, a.pos]), true)] };
  const clean = s => { if (!Array.isArray(s) || !s.length || s.length > MAX_SECS * HZ) throw new Error('bad samples'); return s.map(v => Math.round(clamp(Number(v) || 0, 0, 100))); };
  if (Array.isArray(j.samples)) return { name: String(j.name || base), curves: [clean(j.samples)] };
  if (Array.isArray(j.tracks)) return { name: String(j.name || base), toys: j.toys, curves: j.tracks.slice(0, 2).map(t => clean(t.samples)) };
  throw new Error('not a waveform or pattern file');
}
function importText(name, text) {
  try {
    const r = parseFile(name, text);
    if (libKind === 'waveforms') {
      const made = r.curves.map((c, i) => addWave(r.curves.length > 1 ? `${r.name} motor ${i + 1}` : r.name, c));
      picked = made[0].id;
    } else {
      // a file never enables the machine: the person ticks it
      const listed = Array.isArray(r.toys) ? r.toys.filter(k => k === 'edge' || k === 'hush') : [];
      picked = addPattern(r.name, listed.length ? listed : r.curves.length > 1 ? ['edge'] : ['edge', 'hush'], r.curves).id;
      libFilter = 'all';
    }
    toast(`Saved "${r.name}".`); renderLibrary(); save();
  } catch (e) { toast(`Could not read ${name}: ${e.message}`); }
}
function download(x) {
  const body = libKind === 'waveforms'
    ? { version: 1, name: x.name, samples: x.samples }
    : { version: 1, name: x.name, toys: x.toys, tracks: x.tracks.map(t => ({ samples: Array.from({ length: Math.round(wf(t.wf).samples.length / t.speed) }, (_, i) => Math.round(trackAt(t, i / HZ))) })) };
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([JSON.stringify(body)], { type: 'application/json' }));
  a.download = `${slug(x.name)}.json`; a.click(); URL.revokeObjectURL(a.href);
}

/* ---------- dialogs ---------- */
function confirmBox(title, text, yes, fn) {
  const d = $('#dlg');
  d.innerHTML = `<div class="dlg-head"><h2>${esc(title)}</h2></div><div class="dlg-body"><p>${esc(text)}</p><div class="row"><button type="button" class="btn btn-ink" id="cYes">${esc(yes)}</button><button type="button" class="btn" id="cNo">Cancel</button></div></div>`;
  $('#cYes').onclick = () => { d.close(); fn(); }; $('#cNo').onclick = () => d.close(); d.showModal();
}
function addSheet(t) {
  const d = $('#sheet'), list = S.patterns.filter(p => fits(p, t));
  d.innerHTML = `<div class="dlg-head"><h2>Add to ${esc(t.name)}</h2><button type="button" class="btn btn-sm" id="shClose">Close</button></div>
    <div class="dlg-body"><p class="fine">Only patterns that fit a ${MODELS[t.model].label} are listed.</p>
    <label class="row">Play each for <select id="shDur">${[15, 30, 60, 120, 300, 600, 1800, 3600].map(v => `<option value="${v}" ${v === S.prefs.libDur ? 'selected' : ''}>${mmss(v)}</option>`).join('')}</select></label>
    ${list.map(p => `<button type="button" class="tile" data-add="${p.id}"><canvas></canvas><strong>${esc(p.name)}</strong><span class="fine">Works on ${worksOn(p)}</span></button>`).join('')}</div>`;
  d.showModal();
  $$('.tile', d).forEach(el => spark($('canvas', el), pat(el.dataset.add).tracks, patSecs(pat(el.dataset.add))));
  d.onclick = e => {
    if (e.target.closest('#shClose') || e.target === d) return d.close();
    const b = e.target.closest('[data-add]'); if (!b) return;
    t.pl.items.push({ id: uid(), pat: b.dataset.add, dur: S.prefs.libDur, level: 0 }); t.pl.dirty = true; renderAll(); toast(`Added ${pat(b.dataset.add).name}.`);
  };
  $('#shDur').onchange = e => { S.prefs.libDur = Number(e.target.value); save(); };
}
function settings() {
  const d = $('#dlg');
  const config = {
    version: 1, port: 4100, bind: ['wifi', '127.0.0.1'], prefs: S.prefs,
    toys: S.toys.map(t => ({ id: t.id, name: t.name, model: t.model, maxLevel: t.max, rampPerSec: MODELS[t.model].ramp, link: 'local', address: 'AA:BB:CC:DD:EE:FF' })),
    links: [{ id: 'local', kind: 'bluez', adapter: 'AA:BB:CC:DD:EE:FF' }],
    library: Object.fromEntries(['waveforms', 'patterns', 'playlists', 'sessions'].map(k => [k, S[k].map(x => ({ name: x.name, slug: slug(x.name) }))]))
  };
  d.innerHTML = `<div class="dlg-head"><h2>Settings</h2><button type="button" class="btn btn-sm" id="stClose">Close</button></div>
    <div class="dlg-body">
      <div class="field"><h3>Theme</h3><div class="seg" id="stTheme">${['system', 'light', 'dark'].map(v => `<button type="button" data-v="${v}" class="${S.prefs.theme === v ? 'on' : ''}">${v}</button>`).join('')}</div></div>
      <div class="field"><h3>Max level for each toy</h3>${S.toys.map(t => `<label class="row between">${esc(t.name)} <input type="number" min="1" max="${LEVEL_MAX}" value="${t.max}" data-max="${t.id}"></label>`).join('')}<p class="fine">The server clamps every level to this. The page is never trusted.</p></div>
      <div class="field"><h3>Bluetooth links</h3><p class="row"><span class="dot"></span> This computer, adapter hci0</p><p class="row"><span class="dot warn"></span> ESP32 relay <span class="fine">Phase 2, not built</span></p></div>
      <details><summary>What would be saved in config.json</summary><pre>${esc(JSON.stringify(config, null, 2))}</pre></details>
    </div>`;
  d.showModal();
  $('#stClose').onclick = () => d.close();
  $('#stTheme').onclick = e => { const b = e.target.closest('button'); if (!b) return; S.prefs.theme = b.dataset.v; applyTheme(); d.close(); settings(); save(); };
  $$('[data-max]', d).forEach(i => (i.onchange = () => {
    const t = toyById(i.dataset.max); t.max = clamp(Math.round(Number(i.value)) || 1, 1, LEVEL_MAX);
    t.base = t.base.map(b => Math.min(b, t.max)); i.value = t.max; renderAll();
  }));
}
const ICONS = {
  moon: '<path d="M20 14.2A8.2 8.2 0 0 1 9.8 4a8.2 8.2 0 1 0 10.2 10.2z" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round"/>',
  sun: '<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4"/></g>'
};
function applyTheme() {
  const t = S.prefs.theme === 'system' ? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light') : S.prefs.theme;
  document.documentElement.dataset.theme = t;
  // the symbol shows the theme a press switches to
  const b = $('#btnTheme'), next = t === 'dark' ? 'light' : 'dark';
  b.innerHTML = `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true">${ICONS[t === 'dark' ? 'sun' : 'moon']}</svg>`;
  b.setAttribute('aria-label', `Switch to ${next} theme`); b.title = `Switch to ${next} theme`;
}

/* ---------- events ---------- */
const needsOk = (t, msg) => (t.link === 'ok' ? false : (toast(msg || `${t.name} is not connected.`), true));
document.addEventListener('click', e => {
  const b = e.target.closest('button'); if (!b) return;
  const host = b.closest('[data-toy]'), t = host && toyById(host.dataset.toy), act = b.dataset.act;
  const i = Number(b.closest('[data-i]')?.dataset.i), d = Number(b.dataset.d), name = b.dataset.name;
  if (b.id === 'btnStopAll') return stopAll();
  if (b.id === 'btnSettings') return settings();
  if (b.id === 'btnTheme') { S.prefs.theme = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark'; applyTheme(); return renderAll(), renderLibrary(); }
  if (b.id === 'btnSession') { S.session.status === 'running' ? sessionPause() : sessionStart(); return renderAll(); }
  if (b.id === 'btnSessionStop') { sessionStop(); return renderAll(); }
  if (b.id === 'simDrop') return drop(toyById('edger'));
  if (b.id === 'simBack') return S.toys.forEach(reconnect);
  if (b.id === 'simReset') { try { localStorage.removeItem(KEY); } catch (err) { /* nothing stored */ } S = defaults(); shown = 'all'; picked = null; applyTheme(); renderAll(); return renderLibrary(); }
  if (b.dataset.s) { speed = Number(b.dataset.s); return $$('#simSpeed button').forEach(x => x.classList.toggle('on', x === b)); }
  if (b.dataset.view) {
    $$('#viewSeg button').forEach(x => x.classList.toggle('on', x === b));
    $('#viewConsole').hidden = b.dataset.view !== 'console'; $('#viewLibrary').hidden = b.dataset.view !== 'library';
    return b.dataset.view === 'library' ? renderLibrary() : renderAll();
  }
  if (b.dataset.kind) { libKind = b.dataset.kind; picked = null; $$('#libSeg button').forEach(x => x.classList.toggle('on', x === b)); return renderLibrary(); }
  if (b.dataset.pick) { picked = b.dataset.pick; preview = 0; renderLibrary(); return $('#detail').scrollIntoView({ behavior: 'smooth', block: 'nearest' }); }
  if (b.dataset.filter) { libFilter = b.dataset.filter; picked = null; return renderLibrary(); }
  if (b.dataset.show) { shown = b.dataset.show; return renderPanels(); }
  if (b.id === 'btnScan') {
    b.disabled = true; $('#scanNote').textContent = 'Scanning...';
    return void setTimeout(() => { b.disabled = false; $('#scanNote').textContent = 'Found no other toys. Toys already added reconnect by themselves, without resuming.'; }, 2200);
  }
  if (b.id === 'btnSample') {
    return importText('sample-swell.csv', 'time,motor1,motor2\n' + Array.from({ length: 24 }, (_, k) => `${k},${Math.round(10 + 9 * Math.sin(k / 3.8))},${k % 4 < 2 ? 14 : 3}`).join('\n'));
  }
  if (b.id === 'btnNew') {
    picked = libKind === 'waveforms' ? addWave('New waveform', gen(8, () => 0)).id
      : (() => { const n = uniqueName('patterns', 'New pattern'); const p = { id: `p-${uid()}`, name: n, toys: ['edge'], tracks: [{ wf: 'tide', speed: 1, scale: 100 }, { wf: 'pulse', speed: 1, scale: 60 }] }; S.patterns.push(p); return p.id; })();
    renderLibrary(); return save();
  }
  /* library detail */
  const x = S[libKind].find(k => k.id === picked);
  if (act === 'export') return download(x);
  if (act === 'motors') { x.tracks = x.tracks.length > 1 ? [x.tracks[0]] : [x.tracks[0], { ...x.tracks[0] }]; renderLibrary(); return save(); }
  if (act === 'to-list') {
    const to = toyById(b.dataset.to); to.pl.items.push({ id: uid(), pat: x.id, dur: S.prefs.libDur, level: 0 }); to.pl.dirty = true; renderPanels(); save();
    return toast(`Added ${x.name} to ${to.name}.`);
  }
  if (act === 'w-len') { const n = clamp(x.samples.length + d * HZ, HZ, 120 * HZ); x.samples = Array.from({ length: n }, (_, k) => x.samples[k] ?? 0); renderLibrary(); return save(); }
  if (act === 'w-smooth') { x.samples = x.samples.map((_, k, a) => Math.round([-3, -2, -1, 0, 1, 2, 3].reduce((s, o) => s + a[(k + o + a.length) % a.length], 0) / 7)); renderLibrary(); return save(); }
  if (act === 'delete') {
    const used = libKind === 'waveforms' ? S.patterns.find(p => p.tracks.some(tr => tr.wf === x.id))
      : S.toys.find(k => k.pl.items.some(it => it.pat === x.id)) || S.playlists.find(k => k.items.some(it => it.pat === x.id));
    if (used) return toast(`Cannot delete: "${used.name}" uses it.`);
    return confirmBox('Delete', `Delete "${x.name}"? This cannot be undone.`, 'Delete', () => { S[libKind] = S[libKind].filter(k => k !== x); picked = null; renderLibrary(); save(); });
  }
  /* sessions */
  if (act === 's-save') {
    const n = b.previousElementSibling.value.trim(); if (!n) return toast('Give the session a name.');
    const rec = { name: n, length: S.session.length, toys: S.toys.map(k => ({ id: k.id, base: [...k.base], mode: k.pl.mode, items: k.pl.items.map(({ pat, dur, level }) => ({ pat, dur, level })) })) };
    const put = () => { S.sessions = [...S.sessions.filter(s => s.name !== n), rec]; S.session.name = n; renderAll(); toast(`Session "${n}" saved.`); };
    return S.sessions.some(s => s.name === n) ? confirmBox('Replace', `A session called "${n}" exists. Replace it?`, 'Replace', put) : put();
  }
  if (act === 's-load') {
    const rec = S.sessions.find(s => s.name === name);
    return confirmBox('Load session', 'This replaces every playlist and sets the base levels. Nothing starts playing.', 'Load', () => {
      sessionStop(); S.session.length = rec.length; S.session.name = rec.name;
      rec.toys.forEach(r => { const k = toyById(r.id); if (!k) return; k.base = r.base.map(v => Math.min(v, k.max)); k.pl = { name: '', dirty: false, mode: r.mode, items: r.items.map(it => ({ ...it, id: uid() })), index: 0, pos: 0, status: 'stopped' }; });
      renderAll();
    });
  }
  if (act === 's-del') return confirmBox('Delete session', `Delete "${name}"?`, 'Delete', () => { S.sessions = S.sessions.filter(s => s.name !== name); renderAll(); });
  if (act === 'len') { const at = Math.max(0, LENGTHS.indexOf(S.session.length)); S.session.length = LENGTHS[clamp(at + d, 0, LENGTHS.length - 1)]; return renderAll(); }
  if (!t) return;
  /* one toy */
  if (act === 'stop-toy') { stopToy(t); renderAll(); return toast(t.link === 'ok' ? `${t.name} stopped, level 0.` : `Stop could NOT reach ${t.name}. Hold its button.`); }
  if (act === 'resume') { t.held = false; t.pl.status = 'playing'; S.session.status = 'running'; }
  if (act === 'bump') t.base[b.dataset.m] = clamp(t.base[b.dataset.m] + d, 0, t.max);
  if (act === 'play') { if (needsOk(t)) return; if (!t.pl.items.length) return toast('Add a pattern first.'); t.pl.status = t.pl.status === 'playing' ? 'paused' : 'playing'; t.held = false; }
  if (act === 'next' || act === 'prev') step(t, act === 'next' ? 1 : -1);
  if (act === 'jump') { if (needsOk(t)) return; t.pl.index = i; t.pl.pos = 0; t.pl.loops = 0; t.pl.status = 'playing'; t.held = false; }
  if (act === 'mode') t.pl.mode = b.dataset.v;
  if (act === 'dur') { { const cur = t.pl.items[i].dur; t.pl.items[i].dur = clamp(cur + Math.sign(d) * stepFor(d < 0 ? cur - 1 : cur), 5, MAX_ITEM); } t.pl.dirty = true; }
  if (act === 'lvl') { t.pl.items[i].level = clamp(t.pl.items[i].level + d, -LEVEL_MAX, LEVEL_MAX); t.pl.dirty = true; }
  if (act === 'remove') { t.pl.items.splice(i, 1); if (i < t.pl.index) t.pl.index--; else if (i === t.pl.index) t.pl.pos = 0; t.pl.index = clamp(t.pl.index, 0, Math.max(0, t.pl.items.length - 1)); if (!t.pl.items.length) t.pl.status = 'stopped'; t.pl.dirty = true; }
  if (act === 'add') return addSheet(t);
  if (act === 'pl-save') {
    const n = b.previousElementSibling.value.trim(); if (!n) return toast('Give the playlist a name.');
    const rec = { name: n, model: t.model, mode: t.pl.mode, items: t.pl.items.map(({ pat, dur, level }) => ({ pat, dur, level })) };
    const put = () => { S.playlists = [...S.playlists.filter(p => slug(p.name) !== slug(n)), rec]; t.pl.name = n; t.pl.dirty = false; renderAll(); toast(`Playlist "${n}" saved.`); };
    // one file per name, so a name is shared by every toy type: never replace one without asking
    const old = S.playlists.find(p => slug(p.name) === slug(n));
    return old ? confirmBox('Replace', `"${old.name}" already exists as a ${MODELS[old.model].label} playlist. Replace it?`, 'Replace', put) : put();
  }
  if (act === 'pl-load') {
    const rec = S.playlists.find(p => p.name === name);
    const load = () => { t.pl = { name: rec.name, dirty: false, mode: rec.mode, items: rec.items.map(it => ({ ...it, id: uid() })), index: 0, pos: 0, status: 'stopped' }; renderAll(); toast('Loaded. Nothing starts until you press play.'); };
    return t.pl.dirty && t.pl.items.length ? confirmBox('Load playlist', 'The current list has unsaved changes. Replace it?', 'Replace', load) : load();
  }
  if (act === 'pl-del') return confirmBox('Delete playlist', `Delete "${name}"?`, 'Delete', () => { S.playlists = S.playlists.filter(p => p.name !== name); renderAll(); });
  if (act) renderAll();
});
document.addEventListener('input', e => {
  const el = e.target;
  if (el.dataset.act === 'base') {
    const t = toyById(el.closest('[data-toy]').dataset.toy); t.base[el.dataset.m] = Number(el.value);
    $('output', el.closest('.motor')).textContent = el.value; save();
  }
});
document.addEventListener('change', e => {
  const el = e.target, x = S[libKind].find(k => k.id === picked);
  if (el.id === 'dName' && x) { const n = el.value.trim(); if (n && n !== x.name) x.name = uniqueName(libKind, n); renderLibrary(); renderPanels(); save(); }
  if (el.dataset.toytype && x) {
    const k = el.dataset.toytype;
    if (!el.checked) {
      const user = S.toys.find(t => t.model === k && t.pl.items.some(it => it.pat === x.id)) || S.playlists.find(l => l.model === k && l.items.some(it => it.pat === x.id));
      if (user) toast(`Still in "${user.name}". Remove it from that playlist first.`);
      else if (x.toys.length === 1) toast('A pattern has to work on at least one toy.');
      else x.toys = x.toys.filter(v => v !== k);
    } else {
      x.toys = [...x.toys, k];
      if (k === 'machine') toast('Check the curve: a machine suits slow, gradual changes.');
    }
    renderLibrary(); renderPanels(); save();
  }
  if (el.dataset.k && x) { const tr = x.tracks[el.closest('[data-tr]').dataset.tr]; tr[el.dataset.k] = el.dataset.k === 'wf' ? el.value : Number(el.value); renderLibrary(); save(); }
  if (el.id === 'file') { [...el.files].forEach(f => f.text().then(s => importText(f.name, s))); el.value = ''; }
});
const zone = $('#drop');
['dragenter', 'dragover'].forEach(n => zone.addEventListener(n, e => { e.preventDefault(); zone.classList.add('over'); }));
['dragleave', 'drop'].forEach(n => zone.addEventListener(n, () => zone.classList.remove('over')));
zone.addEventListener('drop', e => { e.preventDefault(); [...e.dataTransfer.files].forEach(f => f.text().then(s => importText(f.name, s))); });
window.addEventListener('dragover', e => e.preventDefault());
window.addEventListener('drop', e => e.preventDefault());

let dragFrom = null;
const panels = $('#toyPanels');
panels.addEventListener('dragstart', e => { const r = e.target.closest('.pl-row'); if (!r) return; dragFrom = { toy: r.closest('[data-toy]').dataset.toy, i: Number(r.dataset.i) }; r.classList.add('drag'); e.dataTransfer.setData('text/plain', 'row'); });
panels.addEventListener('dragover', e => { const r = e.target.closest('.pl-row'); if (!r || !dragFrom) return; e.preventDefault(); $$('.over', panels).forEach(x => x.classList.remove('over')); r.classList.add('over'); });
panels.addEventListener('drop', e => {
  const r = e.target.closest('.pl-row'); if (!r || !dragFrom) return; e.preventDefault();
  const id = r.closest('[data-toy]').dataset.toy;
  if (id !== dragFrom.toy) return toast('Each toy has its own playlist.');
  const pl = toyById(id).pl, current = pl.items[pl.index], [moved] = pl.items.splice(dragFrom.i, 1);
  pl.items.splice(Number(r.dataset.i), 0, moved); pl.index = pl.items.indexOf(current); pl.dirty = true; renderAll();
});
panels.addEventListener('dragend', () => { dragFrom = null; renderPanels(); });
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') { $$('dialog[open]').forEach(d => d.close()); stopAll(); }
  if (e.code === 'Space' && !e.target.closest('input,select,button,summary,textarea')) { e.preventDefault(); S.session.status === 'running' ? sessionPause() : sessionStart(); renderAll(); }
});

/* ---------- the clock ---------- */
let prev = performance.now(), acc = 0, slow = 0, stale = false;
function frame(now) {
  const dt = Math.min(0.25, (now - prev) / 1000) * speed; prev = now; acc += dt; preview += dt / speed;
  let changed = false;
  while (acc >= 1 / HZ) {
    acc -= 1 / HZ;
    S.toys.forEach(t => {
      tickOutput(t); t.history.push(outputNow(t)); if (t.history.length > 100) t.history.shift();
      if (t.link !== 'ok' || t.pl.status !== 'playing') return;
      t.pl.pos += 1 / HZ;
      if (t.pl.items[t.pl.index] && t.pl.pos >= t.pl.items[t.pl.index].dur - 1e-6) { step(t, 1); changed = true; }
    });
    if (S.session.status === 'running') {
      S.session.elapsed += 1 / HZ;
      if (S.session.length && S.session.elapsed >= S.session.length) { sessionStop(); S.session.status = 'finished'; changed = true; }
    }
    if (++slow >= HZ) { slow = 0; S.toys.forEach(t => t.link === 'ok' && (t.rssi = clamp(t.rssi + (Math.random() - 0.5) * 3, -82, -62))); }
  }
  if (changed) stale = true;
  if (stale && !dragFrom && !$('.menu[open]')) { stale = false; renderSession(); renderPanels(); }
  if (!$('#viewConsole').hidden) { live(); drawTimeline(); } else drawDetail();
  requestAnimationFrame(frame);
}

applyTheme();
renderAll();
S.toys.forEach(t => (t.history = Array.from({ length: 80 }, (_, i) => (t.pl.status === 'playing' ? levels(t, t.pl.items[t.pl.index], i / HZ) : t.base.map(() => 0)))));
requestAnimationFrame(frame);
