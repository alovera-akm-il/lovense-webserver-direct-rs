/* Backoff, Defer and Cooldown: the panel, the pinned "End early" bar, and the marks on a held toy. The server does the
 * holding and all the timing (src/hold.rs): the countdowns, levels and "End early" here are what it last sent. Laid out as in
 * the DG-LAB console. Loaded after app.js, whose helpers it uses. */
'use strict';

const Holds = (() => {
  const NAME = { backoff: 'Backoff', defer: 'Defer', cooldown: 'Cooldown' }, RANK = { defer: 1, cooldown: 2, backoff: 3 };
  const THEN = { base: 'straight to base', next: 'straight to the next item', finished: 'the playlist is finished' };
  const set = (el, text) => { if (el.textContent !== text) el.textContent = text; };
  const left = s => mmss(Math.ceil(Math.max(0, s)));
  const levels = v => v.join(' / ');

  /** Defer's time: single seconds when short, then 5 s steps, then 15 s. */
  const stepDur = (v, d) => clamp(v + d * (d > 0 ? (v < 10 ? 1 : v < 60 ? 5 : 15) : (v <= 10 ? 1 : v <= 60 ? 5 : 15)), 1, 120);

  function rowText(t) {
    const h = t.hold, s = S.st.holdSettings;
    if (h.kind === 'backoff') return `Backoff: off, then ${THEN[h.then]}`;
    if (h.phase === 'ramp') return `${NAME[h.kind]}: going back, at ${levels(h.output)}` + (h.then === 'level' ? ` of ${levels(h.to)}` : `, then ${THEN[h.then]}`);
    return `${NAME[h.kind]}: at ${levels(h.output)}${h.kind === 'defer' ? ` (${s.amount} ${s.dir})` : ''}`
      + (h.then === 'climb' ? ', then 30 s back' : `, until the item ends, then ${THEN[h.then]}`);
  }

  function paintBar() {
    const held = S.st.toys.filter(t => t.hold);
    $('#holdStatus').hidden = !held.length;
    document.body.classList.toggle('holding', !!held.length);
    const rows = $('#holdRows'), key = held.map(t => t.id).join(' ');
    if (rows.dataset.key !== key) {
      rows.dataset.key = key;
      rows.innerHTML = held.map(t => `<div class="hold-row"><span class="num hold-left"></span><span><strong>${esc(t.name)}</strong><span class="hold-text"></span></span></div>`).join('');
    }
    held.forEach((t, i) => {
      const r = rows.children[i];
      set($('.hold-left', r), left(t.hold.left));
      set($('.hold-text', r), rowText(t));
    });
    // named after what it ends and, for a Backoff not yet ten seconds old, counting down to when it can be used
    const open = held.filter(t => t.hold.canEnd), waiting = held.filter(t => t.hold.kind === 'backoff' && !t.hold.canEnd);
    const one = open.length && open.every(t => t.hold.kind === open[0].hold.kind);
    const b = $('#holdEnd');
    b.hidden = !open.length && !waiting.length;
    b.disabled = !open.length;
    set(b, open.length ? (one ? `End ${NAME[open[0].hold.kind]} early` : 'End early')
      : waiting.length ? `End early in ${left(Math.min(...waiting.map(t => t.hold.endIn)))}` : '');
  }

  function paintPanel() {
    const s = S.st.holdSettings, up = S.st.toys.filter(t => t.link === 'connected');
    for (const b of $$('#holds .act')) {
      const k = b.dataset.hold;
      // pressing what is already in effect, or something weaker, does nothing: shown by greying it out
      b.disabled = !up.length || up.every(t => t.hold && RANK[t.hold.kind] >= RANK[k]);
      b.dataset.on = String(S.st.toys.some(t => t.hold?.kind === k));
    }
    set($('#tip-defer'), `${s.amount} ${s.dir} the current level for ${mmss(s.dur)}, then 30 s back`);
    set($('#tip-cooldown'), `Down to base for ${s.cool} s, then 30 s back`);
    for (const b of $$('#hsDir button')) b.classList.toggle('on', b.dataset.v === s.dir);
    for (const b of $$('#hsCool button')) b.classList.toggle('on', +b.dataset.v === s.cool);
    set($('#hsAmt span'), String(s.amount));
    set($('#hsDur span'), mmss(s.dur));
  }

  /** A held toy's card says so, and what would raise it is greyed out. */
  function paintCards() {
    for (const card of $$('#toyCards [data-toy]')) {
      const t = toy(card.dataset.toy), note = $('[data-held]', card); if (!t || !note) continue;
      note.hidden = !t.hold && !(t.atBase && t.playlist.status !== 'stopped');
      set(note, t.hold ? `Held by ${NAME[t.hold.kind]}: nothing can raise it until it ends.` : 'Staying at base until this item ends.');
      for (const b of $$('[data-act="step"]', card)) b.disabled = !!t.hold && +b.dataset.d > 0;
    }
  }

  function paint() {
    if (!S.st?.holdSettings) return;
    paintPanel(); paintBar(); paintCards();
  }

  async function change(patch) {
    if (!S.st) return;
    Object.assign(S.st.holdSettings, patch);        // shown at once, so a second press steps on from it
    paint();
    await run(() => api('PATCH', '/holds/settings', patch));
  }

  $('#holds').addEventListener('click', async e => {
    const act = e.target.closest('.act');
    if (act) { await run(() => api('POST', '/holds', { kind: act.dataset.hold })); return; }
    const b = e.target.closest('button'); if (!b || !S.st) return;
    const s = S.st.holdSettings, group = b.parentElement.id;
    if (group === 'hsDir') change({ dir: b.dataset.v });
    if (group === 'hsCool') change({ cool: +b.dataset.v });
    if (group === 'hsAmt') change({ amount: clamp(s.amount + +b.dataset.dir, 0, 5) });
    if (group === 'hsDur') change({ dur: stepDur(s.dur, +b.dataset.dir) });
  });
  $('#holdEnd').addEventListener('click', () => run(() => api('POST', '/holds/end')));

  return { paint };
})();
