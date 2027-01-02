// The benchmark page reads without this file: the still of the race, five open rows and their tables. It adds the race, the moving pegs and the clip.
(() => {
  const $ = (s, el = document) => el.querySelector(s);
  const $$ = (s, el = document) => [...el.querySelectorAll(s)];
  const root = document.documentElement;
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  const thrifty = () => Boolean(navigator.connection?.saveData) || /(2g|3g)$/.test(navigator.connection?.effectiveType ?? '');
  root.classList.add('js');

  /* ------------------------------------------------------------ the race */
  // It plays once when it is in view and stays on its last frame. The scores count with the landings; the times are race.py's own.
  {
    const box = $('.race-film'), film = $('video', box), again = $('.race-foot .btn'), [us, them] = $$('.race-score dd');
    const FIRST = 1, HOP = .345, SLAB = 26;
    const tall = matchMedia('(max-aspect-ratio: 1/1)');
    const av1 = film.canPlayType('video/mp4; codecs="av01.0.08M.08"') !== '';
    const file = () => `race-${tall.matches ? 'tall' : 'wide'}-${root.dataset.theme === 'dark' ? 'night' : 'day'}${av1 ? '.av1' : ''}.mp4`;
    let name = '', seen = false, done = false, raf = 0;
    const count = (t) => {
      const n = Math.max(0, Math.floor((t - FIRST) / HOP + .02));
      us.textContent = Math.min(17, n) * SLAB;
      const roll = Math.min(1, Math.max(0, (t - FIRST - 11 * HOP - .12) / .8));
      them.textContent = n < 11 ? n * SLAB : 286 + Math.round(9 * roll);
    };
    const end = () => { done = true; cancelAnimationFrame(raf); us.textContent = us.dataset.to; them.textContent = them.dataset.to; again.removeAttribute('data-off'); };
    const tick = () => { if (done) return; if (film.readyState > 1) count(film.currentTime); raf = requestAnimationFrame(tick); };
    const still = () => { film.pause(); delete box.dataset.live; delete box.dataset.wait; end(); };
    const play = () => { if (!document.hidden && seen && !done) film.play().catch((e) => { if (e.name !== 'AbortError') still(); }); };   // a pause or a new file also ends a play call: that is no fault
    const start = () => {
      done = false;
      if (name !== file()) { film.src = name = file(); film.load(); }
      film.currentTime = 0;
      count(0);
      again.setAttribute('data-off', '');
      play();
    };
    film.addEventListener('playing', () => { box.dataset.live = ''; delete box.dataset.wait; cancelAnimationFrame(raf); tick(); });
    film.addEventListener('ended', end);
    film.addEventListener('error', () => { if (film.src) still(); });
    if (!calm.matches && !thrifty()) again.setAttribute('data-off', '');   // away from the start, so it does not show and fade
    again.hidden = false;
    again.addEventListener('click', start);
    // Another light or another shape of window: the same moment in the other file. After the end that is its still.
    const change = () => {
      if (!name || name === file()) return;
      if (done) { delete box.dataset.live; return; }
      const at = film.currentTime;
      box.dataset.wait = ''; delete box.dataset.live;
      film.src = name = file();
      film.addEventListener('loadedmetadata', () => { film.currentTime = at; }, { once: true });
      play();                                     // the file is fetched by the play call, not before it
    };
    tall.addEventListener('change', change);
    new MutationObserver(change).observe(root, { attributeFilter: ['data-theme'] });
    document.addEventListener('visibilitychange', () => (document.hidden ? film.pause() : play()));
    if (!calm.matches && !thrifty()) {
      box.dataset.wait = '';                      // not the end first: the film shows itself, or the still does after a moment
      setTimeout(() => { if (box.dataset.live === undefined) delete box.dataset.wait; }, 2500);
      let begun = false;
      new IntersectionObserver(([e]) => {
        seen = e.isIntersecting;
        if (seen && !begun) { begun = true; start(); } else if (seen) play(); else film.pause();
      }, { threshold: .2 }).observe(box);
    }
  }

  /* ------------------------------------------------------------ the board: 676 pegs for each search, one place for each row */
  {
    const D = JSON.parse($('#ranks').textContent), N = D.set.length;
    const rail = $('.rail'), stage = $('.rail-stage'), canvas = $('canvas', stage), wells = $('.rail-wells'), labels = $('.rail-labels');
    const rows = $$('.rail .an-row'), reach = $('#reach'), said = $('.reach output');
    const g = canvas.getContext('2d');
    const num = (s) => [...s].map(Number);
    const SET = num(D.set), SR = num(D.sr), QUICK = num(D.quick), FUNES = num(D.funes);
    const first = (list) => list.filter((r) => r === 1).length, within = (list, k) => list.filter((r) => r && r <= k).length;
    const OFF = 0, US = 1, PALE = 2, THEM = 3, GONE = 4, WAS = 5;
    const pinned = matchMedia('(min-width: 1000px), (min-width: 860px) and (max-height: 620px)');
    let W = 0, H = 0, view = '', k = 1, colours = [], touched = false, timer = 0;
    stage.hidden = false;
    $('.reach').hidden = false;

    // A peg for question i is peg i in the first search and peg N + i in the second.
    const now = new Float32Array(N * 2 * 4), from = new Float32Array(N * 2 * 4), to = new Float32Array(N * 2 * 4);   // x, y, size, light
    const was = new Uint8Array(N * 2).fill(OFF), is = new Uint8Array(N * 2).fill(OFF), wait = new Float32Array(N * 2);
    const put = (p, x, y, r, c) => { to[p * 4] = x; to[p * 4 + 1] = y; to[p * 4 + 2] = r; to[p * 4 + 3] = c === GONE ? 0 : 1; next[p] = c; };
    let next = new Uint8Array(N * 2);

    const byRank = (list) => [...list.keys()].sort((a, b) => (list[a] || 9) - (list[b] || 9) || a - b);
    const tag = (cls, n, name, sub = '') => ({ cls, html: `<b>${n}</b><span>${name}</span>${sub ? `<em>${sub}</em>` : ''}` });

    // Pegs in reading order on one board. Returns the board's well.
    const board = (order, base, colour, x, y, cols, p) => {
      order.forEach((i, at) => put(base + i, x + (at % cols + .5) * p, y + (Math.floor(at / cols) + .5) * p, p * .315, colour(i)));
      const pad = p * .55, lines = Math.ceil(order.length / cols);
      return { x: x - pad, y: y - pad, w: cols * p + pad * 2, h: lines * p + pad * 2, r: Math.max(8, Math.min(24, p * 1.5)) };
    };

    // Two boards side by side, with a big number over each.
    const pair = (a, b, la, lb) => {
      const gap = W * .055, top = Math.min(146, Math.max(108, H * .2)), size = Math.min((W - gap) / 2, H - top), p = size / 27.1, left = (W - size * 2 - gap) / 2, y = top + (H - top - size) * (W < 620 ? .3 : .5) + p * .55;
      const x1 = left + p * .55, x2 = x1 + size + gap, n = Math.min(104, Math.max(44, H * .125, W * .07));
      return {
        wells: [board(a.order, 0, a.colour, x1, y, 26, p), board(b.order, N, b.colour, x2, y, 26, p)],
        labels: [{ ...la, x: left, y: y - p * .55 - top + 4, w: size, n, h: top }, { ...lb, x: left + size + gap, y: y - p * .55 - top + 4, w: size, n, h: top }],
      };
    };

    const VIEWS = {
      depth() {
        const colour = (list, on) => (i) => (list[i] && list[i] <= k ? on : OFF);
        const upto = k === 1 ? 'in the first result' : k === 8 ? 'in the first 8. Too close to call.' : `in the first ${k}`;
        return pair({ order: byRank(SR), colour: colour(SR, US) }, { order: byRank(FUNES), colour: colour(FUNES, THEM) },
          tag('us', within(SR, k), 'Self-Reflect', upto), tag('them', within(FUNES, k), 'Funes 1.14.0', upto));
      },
      sets() {
        // One size of peg for all sets, so a small set is a small board.
        const sizes = D.sets.map((_, s) => SET.filter((x) => x === s).length), cols = sizes.map((n) => Math.ceil(Math.sqrt(n)));
        const wide = W > 500, small = W < 720, per = wide ? 3 : 2, lines = [];
        if (wide) lines.push([0, 1, 2], [4, 5, 3]); else lines.push([0, 1], [2, 3], [4, 5]);
        const across = (l) => l.reduce((sum, s) => sum + cols[s] * 2 + 3.4, 0), down = (l) => Math.max(...l.map((s) => Math.ceil(sizes[s] / cols[s]))) + 1.2;
        const head = small ? 52 : 74, gap = wide ? 26 : 8, side = wide ? (small ? 20 : 30) : 16;
        const p = Math.min(...lines.map((l) => (W - side * (per - 1)) / across(l)), (H - lines.length * head - gap * (lines.length - 1)) / lines.reduce((s, l) => s + down(l), 0), 19);
        const all = { wells: [], labels: [] };
        let y = Math.max(0, (H - lines.reduce((s, l) => s + down(l) * p + head, 0) - gap * (lines.length - 1)) / 2);
        for (const l of lines) {
          const room = (W - across(l) * p) / (per - 1 || 1);
          let x = 0;
          for (const s of l) {
            const mine = [...SET.keys()].filter((i) => SET[i] === s), order = (list) => [...mine].sort((a, b) => (list[a] !== 1) - (list[b] !== 1) || a - b), c = cols[s];
            const x1 = x + p * .55, x2 = x1 + (c + 1.9) * p, top = y + head + p * .55;
            all.wells.push(board(order(SR), 0, (i) => (SR[i] === 1 ? US : OFF), x1, top, c, p), board(order(FUNES), N, (i) => (FUNES[i] === 1 ? THEM : OFF), x2, top, c, p));
            const a = mine.filter((i) => SR[i] === 1).length, b = mine.filter((i) => FUNES[i] === 1).length;
            const need = Math.max((c * 2 + 3) * p, 100), end = wide ? small && s === 3 : s === l[1];
            all.labels.push({ cls: 'us', x: end ? W - need : x, y, w: need, n: 30, html: `<div class="name${end ? ' end' : ''}">${small ? D.sets[s].short : D.sets[s].name}${small ? '' : `<em>${D.sets[s].lang}, ${mine.length}${(c * 2 + 3) * p > 190 ? ' questions' : ''}</em>`}</div>`, h: head });
            all.labels.push({ cls: 'us', x: x + p * .2, y: y + head + down(l) * p - (down(l) - Math.ceil(sizes[s] / c) - 1.2) * p, w: c * p, n: 0, html: '', h: 0, num: a, left: x1 - p * .55 });
            all.labels.push({ cls: 'them', x: x2, y: 0, w: c * p, n: 0, html: '', h: 0, num: b, left: x2 - p * .55 });
            x += (c * 2 + 3.4) * p + (wide ? room : 0);
            if (!wide) x = W - (cols[l[1]] * 2 + 3.4) * p + p * .4;
          }
          y += down(l) * p + head + gap;
        }
        // Each score stands over the left end of its own board; a small board keeps them apart.
        all.labels = all.labels.reduce((out, lab, i, list) => {
          if (i % 3) return out;
          const [a, b] = [list[i + 1].num, list[i + 2].num];
          const second = Math.min(lab.w - 42, Math.max(list[i + 1].left - lab.x + 48, list[i + 2].left - lab.x)), one = Math.min(list[i + 1].left - lab.x, second - 48);
          out.push({ ...lab, html: `${lab.html}<div class="row at"><span class="us" style="left:${one.toFixed(1)}px">${a}</span><span class="them" style="left:${second.toFixed(1)}px">${b}</span></div>` });
          return out;
        }, []);
        return all;
      },
      apart() {
        const kind = (i) => (SR[i] === 1 ? (FUNES[i] === 1 ? 0 : 1) : FUNES[i] === 1 ? 2 : 3);
        const order = [...SR.keys()].sort((a, b) => kind(a) - kind(b) || a - b), side = W > 560 ? Math.min(250, Math.max(200, W * .3)) : 0;
        const size = Math.min(W - side, H - (side ? 0 : 64)), p = size / 27.1, left = side ? (W - size - side) / 2 : (W - size) / 2, y = (side ? (H - size) / 2 : 62) + p * .55;
        const well = board(order, 0, (i) => [PALE, US, THEM, OFF][kind(i)], left + p * .55, y, 26, p);
        order.forEach((i, at) => put(N + i, left + p * .55 + (at % 26 + .5) * p, y + (Math.floor(at / 26) + .5) * p, p * .315, GONE));
        const n = [0, 1, 2, 3].map((q) => order.filter((i) => kind(i) === q).length), names = [['pale', 'Both'], ['us', 'Only Self-Reflect'], ['them', 'Only Funes'], ['none', 'Neither']];
        let done = 0;
        return {
          wells: [well],
          labels: names.map(([cls, name], q) => {
            const mid = y + (done + n[q] / 2) / 26 * p;
            done += n[q];
            if (!side) return { cls, x: left + q * size / 4, y: 0, w: size / 4 - 6, n: 30, h: 60, html: `<b>${n[q]}</b><em>${name.replace('Self-Reflect', 'ours')}</em>` };
            // Eight pegs are a third of a line: that label moves down a little, off its neighbour.
            return { ...tag(cls, n[q], name), x: left + size + 34, y: mid - 40 + (q === 2 ? 24 : q === 3 ? 34 : q === 1 ? -14 : 0), w: side - 34, n: Math.min(58, H * .085), h: 70 };
          }),
        };
      },
      machine() {
        const colour = (list) => (i) => (list[i] === 1 ? US : list[i] ? PALE : OFF);
        return pair({ order: byRank(QUICK), colour: colour(QUICK) }, { order: byRank(SR), colour: colour(SR) },
          tag('us', first(QUICK), 'Quick ranking', `<i class="dot"></i>${within(QUICK, 8)} in the first eight`), tag('us', first(SR), 'Full ranking', `<i class="dot"></i>${within(SR, 8)} in the first eight`));
      },
      private() {
        const M = 101, cells = [['In one project', 47, 26], ['Across all projects', 31, 20]], all = { wells: [], labels: [] }, C = 11;
        const stack = W < 560, head = stack ? 54 : 128, gap = stack ? 14 : W * .06;
        const p = stack ? Math.min((W - 20) / 25, (H - head * 2 - gap) / 22.4) : Math.min((W - gap) / 2 / 24.9, (H - head) / 11.2), wide = 24.9 * p, tall = 11.2 * p;
        cells.forEach(([name, a, b], q) => {
          const x0 = stack ? (W - wide) / 2 : (W - wide * 2 - gap) / 2 + q * (wide + gap), y0 = (stack ? q * (tall + head + gap) : (H - tall - head) / 2) + head;
          [[0, a, US], [N, b, WAS]].forEach(([base, score, on], j) => {
            const mine = [...Array(M).keys()].map((i) => i + q * M);
            all.wells.push(board(mine, base, (i) => (i - q * M < score ? on : OFF), x0 + p * .55 + j * (C + 1.9) * p, y0 + p * .55, C, p));
          });
          all.labels.push({ cls: 'us', x: x0, y: y0 - head, w: wide, n: 30, h: head, html: stack ? `<div class="name">${name}</div><div class="row"><span class="us">New ${a}</span><span class="was">Earlier ${b}</span></div>` : `<div class="name">${name}<em>101 questions</em></div>` });
          if (!stack) {
            all.labels.push({ ...tag('us', a, 'New search'), x: x0, y: y0 - 84, w: wide / 2, n: 42, h: 80 });
            all.labels.push({ ...tag('was', b, 'Earlier search'), x: x0 + (C + 1.9) * p, y: y0 - 84, w: wide / 2, n: 42, h: 80 });
          }
        });
        const cx = W / 2, cy = H / 2;
        for (const base of [0, N]) for (let i = M * 2; i < N; i++) put(base + i, cx + (i % 26 - 13) * 16, cy + (Math.floor(i / 26) - 13) * 16, 1, GONE);
        return all;
      },
    };

    // A peg is one small picture for each colour, made once for a size.
    let pictures = new Map(), ratio = 1;
    const peg = (c, r) => {
      const key = `${c} ${r.toFixed(1)}`;
      if (pictures.has(key)) return pictures.get(key);
      const s = Math.ceil((r * 2 + 8) * ratio), o = Object.assign(document.createElement('canvas'), { width: s, height: s }), q = o.getContext('2d');
      q.scale(ratio, ratio);
      const m = s / ratio / 2;
      q.shadowColor = colours.shade; q.shadowBlur = r * .5 * ratio; q.shadowOffsetX = r * .22 * ratio; q.shadowOffsetY = r * .32 * ratio;
      q.fillStyle = colours[c]; q.beginPath(); q.arc(m, m, r, 0, 7); q.fill();
      q.shadowColor = 'transparent';
      const light = q.createLinearGradient(m - r, m - r, m + r, m + r);
      light.addColorStop(0, 'rgb(255 255 255 / .28)'); light.addColorStop(.5, 'rgb(255 255 255 / 0)'); light.addColorStop(1, 'rgb(0 0 0 / .1)');
      q.fillStyle = light; q.beginPath(); q.arc(m, m, r, 0, 7); q.fill();
      const made = { o, size: s / ratio };
      pictures.set(key, made);
      return made;
    };
    const ink = () => {
      const css = getComputedStyle(root), v = (n) => css.getPropertyValue(n).trim();
      colours = [v('--peg'), v('--accent'), v('--pale'), v('--other'), v('--peg'), v('--old')];
      colours.shade = `color-mix(in srgb, ${v('--shade')} 80%, transparent)`;
      if (root.dataset.theme === 'dark') { colours[OFF] = '#3c3934'; colours.shade = 'rgb(8 7 6 / .7)'; }
      else colours[OFF] = '#f4f2ee', colours.shade = 'rgb(120 112 100 / .55)';
      pictures = new Map();
    };
    const stamp = (c, x, y, r, a) => { if (a <= .01) return; const s = peg(c, r); g.globalAlpha = a; g.drawImage(s.o, x - s.size / 2, y - s.size / 2, s.size, s.size); };

    const SPAN = 760;
    let begun = 0, raf = 0;
    const draw = (t) => {
      const gone = t - begun;
      let busy = false;
      g.setTransform(ratio, 0, 0, ratio, 0, 0);
      g.clearRect(0, 0, W, H);
      for (let p = 0; p < N * 2; p++) {
        const u = Math.min(1, Math.max(0, (gone - wait[p]) / SPAN)), e = u < .5 ? 4 * u * u * u : 1 - (-2 * u + 2) ** 3 / 2, q = p * 4;
        if (u < 1) busy = true;
        for (let j = 0; j < 4; j++) now[q + j] = from[q + j] + (to[q + j] - from[q + j]) * e;
        const r = Math.round(now[q + 2] * 5) / 5, a = now[q + 3];
        if (r < .4) continue;
        if (was[p] === is[p] || e >= 1) stamp(is[p], now[q], now[q + 1], r, a);
        else { stamp(was[p], now[q], now[q + 1], r, a); stamp(is[p], now[q], now[q + 1], r, a * e); }
      }
      g.globalAlpha = 1;
      if (busy) raf = requestAnimationFrame(draw); else { was.set(is); raf = 0; }
    };

    const keep = (host, list, make, name) => {
      while (host.children.length < list.length) host.append(document.createElement(name));
      [...host.children].forEach((el, i) => { el.toggleAttribute('data-on', i < list.length); if (list[i]) make(el, list[i]); });
    };
    let first_ = true;
    const arrange = (jump = false) => {
      if (!W) return;
      from.set(now);
      const mid = raf ? null : is;
      if (mid) was.set(is);
      next = new Uint8Array(N * 2);
      const { wells: w, labels: l } = VIEWS[view]();
      if (first_) { from.set(to); for (let p = 0; p < N * 2; p++) from[p * 4 + 3] = 0; was.set(next); first_ = false; }
      // A peg that was away comes up where it stands, not from across the board.
      for (let p = 0; p < N * 2; p++) if (from[p * 4 + 3] < .02) { from[p * 4] = to[p * 4]; from[p * 4 + 1] = to[p * 4 + 1]; if (next[p] !== GONE) was[p] = next[p]; }
      for (let p = 0; p < N * 2; p++) { if (next[p] === GONE) next[p] = was[p]; wait[p] = jump ? 0 : to[p * 4 + 1] / H * 260 + to[p * 4] / W * 90; }
      is.set(next);
      stage.style.setProperty('--h', H);
      keep(wells, w, (el, b) => { el.style.cssText = `transform:translate(${b.x}px,${b.y}px);width:${b.w}px;height:${b.h}px;--r:${b.r}px${jump ? ';transition:none' : ''}`; }, 'i');
      keep(labels, l, (el, b) => { el.className = b.cls; el.style.cssText = `transform:translate(${b.x}px,${b.y}px);width:${b.w}px;--n:${b.n}px`; if (el.innerHTML !== b.html) el.innerHTML = b.html; }, 'div');
      cancelAnimationFrame(raf);
      begun = jump || calm.matches ? -1e6 : performance.now();
      raf = requestAnimationFrame(draw);
    };

    const fit = () => {
      const css = getComputedStyle(stage), b = stage.getBoundingClientRect();
      const narrow = !pinned.matches, side = narrow ? parseFloat(getComputedStyle(rail).getPropertyValue('--gutter')) || 20 : 0, top = narrow ? 84 : 0;
      const pad = narrow ? Math.max(20, innerWidth * .05) : 0;
      W = b.width - pad * 2; H = b.height - top - (narrow ? 6 : 0);
      for (const el of [canvas, wells, labels]) { el.style.position = 'absolute'; el.style.left = `${pad}px`; el.style.top = `${top}px`; el.style.width = `${W}px`; el.style.height = `${H}px`; }
      ratio = Math.min(2, devicePixelRatio || 1);
      canvas.width = Math.round(W * ratio); canvas.height = Math.round(H * ratio);
      pictures = new Map();
      if (view) arrange(true);
    };

    // The first row reads on by itself once, from one result to eight, unless you take the handle.
    const reading = () => {
      clearTimeout(timer);
      if (touched || calm.matches || view !== 'depth' || k >= 8) return;
      timer = setTimeout(() => { if (!touched && view === 'depth') { set(k + 1); reading(); } }, k === 1 ? 2600 : 900);
    };
    const set = (v) => { k = v; reach.value = v; said.textContent = v; if (view === 'depth') arrange(); };
    reach.addEventListener('input', () => { touched = true; clearTimeout(timer); set(+reach.value); });

    const show = (row) => {
      if (row.dataset.view === view) return;
      view = row.dataset.view;
      if (pinned.matches) { rows.forEach((r) => { r.open = r === row; }); row.parentNode.scrollTop = 0; }
      arrange();
      reading();
    };
    const sync = () => {
      queued = false;
      const b = rail.getBoundingClientRect();
      if (b.top > innerHeight || b.bottom < 0) return clearTimeout(timer);
      if (pinned.matches) return show(rows[Math.min(4, Math.max(0, Math.floor(-b.top / (b.height - innerHeight) * 5)))]);
      const line = stage.getBoundingClientRect().bottom + innerHeight * .2;
      show(rows.filter((r) => r.getBoundingClientRect().top < line).at(-1) ?? rows[0]);
    };
    let queued = false;
    const queue = () => { if (!queued) { queued = true; requestAnimationFrame(sync); } };
    addEventListener('scroll', queue, { passive: true });
    const go = (row, behavior = calm.matches ? 'instant' : 'smooth') => {
      const b = rail.getBoundingClientRect();
      if (pinned.matches) scrollTo({ top: scrollY + b.top + (b.height - innerHeight) * (rows.indexOf(row) + .5) / 5, behavior });
      else scrollTo({ top: scrollY + row.getBoundingClientRect().top - stage.offsetHeight - 24, behavior });
    };
    rail.addEventListener('click', (e) => {
      const sum = e.target.closest('summary'), row = sum?.parentNode;
      if (!row?.matches('.an-row')) return;
      e.preventDefault();
      if (pinned.matches) go(row);
    });
    const follow = () => { const row = rows.find((r) => `#${r.id}` === location.hash); if (row) go(row, 'instant'); };
    addEventListener('hashchange', follow);

    const layout = () => { rows.forEach((r) => { r.open = !pinned.matches || r.dataset.view === (view || 'depth'); }); };
    pinned.addEventListener('change', () => { layout(); fit(); queue(); });
    new ResizeObserver(fit).observe(stage);
    new MutationObserver(() => { ink(); arrange(true); }).observe(root, { attributeFilter: ['data-theme'] });
    ink(); layout(); fit();
    addEventListener('load', () => { follow(); queue(); });
    queue();
  }

  /* ------------------------------------------------------------ the clip: nothing is fetched before someone asks for it */
  {
    const clip = $('.b-clip video'), play = $('.b-clip button');
    play.hidden = false;
    const start = () => clip.play().then(() => { play.hidden = true; }, () => {});
    play.addEventListener('click', () => {
      if (!clip.src) clip.src = clip.canPlayType('video/mp4; codecs="av01.0.08M.08, mp4a.40.2"') ? 'score.av1.mp4' : 'score.mp4';
      start();
    });
    clip.addEventListener('error', () => { if (clip.src.endsWith('.av1.mp4')) { clip.src = 'score.mp4'; start(); } });
    clip.addEventListener('click', () => { if (clip.src && !clip.paused) clip.pause(); });
    clip.addEventListener('pause', () => { play.textContent = clip.ended ? 'Play again' : 'Go on'; play.hidden = false; });
    document.addEventListener('visibilitychange', () => { if (document.hidden) clip.pause(); });
    new IntersectionObserver(([e]) => { if (!e.isIntersecting) clip.pause(); }).observe(clip);
  }
})();
