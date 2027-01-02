// Self-Reflect homepage. Every section reads without this file; it adds the switches and the drawing. The film is in film.js.
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const root = document.documentElement;
const calm = matchMedia('(prefers-reduced-motion: reduce)');

/* ------------------------------------------------------------ pull the cable */
(() => {
  const cable = $('.cable');
  const button = $('.cable-btn');
  const net = $('.net');
  const agent = $('[data-agent]');
  const place = $('[data-place]');
  let touched = false;
  const set = (plugged) => {
    cable.toggleAttribute('data-in', plugged);
    button.textContent = plugged ? 'Pull the cable' : 'Plug it back in';
    net.textContent = plugged ? 'Network on' : 'Network off';
    $('.led', agent).toggleAttribute('data-on', plugged);
    $('span:last-child', agent).textContent = plugged ? 'connected' : 'waiting';
    place.textContent = plugged ? 'network on' : 'network off';
    cable.removeAttribute('data-asking');
    void cable.offsetWidth;
    cable.setAttribute('data-asking', '');
  };
  button.hidden = false;
  button.addEventListener('click', () => { touched = true; set(!cable.hasAttribute('data-in')); });
  if (calm.matches) return;
  set(true);
  new IntersectionObserver(([e], o) => {
    if (!e.isIntersecting) return;
    o.disconnect();
    setTimeout(() => { if (!touched) set(false); }, 1100);
  }, { threshold: 0.45 }).observe(cable);
})();

/* ------------------------------------------------------------ the 676 questions */
// Both boards fill in reading order and at one pace, and each number counts its own lit pegs. Once, when they come into view.
(() => {
  const bench = $('.bench');
  if (calm.matches || bench.getBoundingClientRect().top < innerHeight) return;
  const STEP = 4.4, NS = 'http://www.w3.org/2000/svg';
  const sides = $$('.board', bench).map((board) => {
    const spots = $$('.pegs.on', board).flatMap((use) => [...$(use.getAttribute('href')).getAttribute('d').matchAll(/M(\d+) (\d+)/g)].map(([, x, y]) => [+x, +y, (y - 10) / 20 * 26 + (x - 10) / 20]));
    return { svg: $('svg', board), count: $('.score b', board), spots: spots.sort((a, b) => a[2] - b[2]) };
  });
  bench.classList.add('wait');
  new IntersectionObserver(([e], o) => {
    if (!e.isIntersecting) return;
    o.disconnect();
    if (calm.matches) return bench.classList.remove('wait');
    const groups = sides.map(({ svg, spots }) => {
      const g = document.createElementNS(NS, 'g');
      g.append(...spots.map(([cx, cy, i]) => {
        const c = document.createElementNS(NS, 'circle');
        for (const [k, v] of Object.entries({ class: 'lit', cx, cy, r: 6.25, style: `--i:${i}` })) c.setAttribute(k, v);
        return c;
      }));
      svg.append(g);
      return g;
    });
    bench.classList.replace('wait', 'go');
    const start = performance.now(), end = Math.max(...sides.map((s) => s.spots.at(-1)[2])) * STEP + 420;
    const tick = (now) => {
      const gone = now - start;
      for (const s of sides) s.count.textContent = gone >= end ? s.spots.length : s.spots.filter(([, , i]) => i * STEP + 120 <= gone).length;
      if (gone < end) return requestAnimationFrame(tick);
      bench.classList.remove('go');
      groups.forEach((g) => g.remove());
    };
    requestAnimationFrame(tick);
  }, { threshold: 0.45 }).observe(bench);
})();

/* ------------------------------------------------------------ ask the session */
// On a phone the thread scrolls by itself: the answer comes into its middle and the page stays still.
{
  const talk = $('.talk');
  const show = (behavior) => {
    const hit = $('[data-hit]', talk);
    talk.scrollTo({ top: hit.offsetTop - (talk.clientHeight - hit.offsetHeight) / 2, behavior });
  };
  $$('.asks button').forEach((b) => b.addEventListener('click', () => {
    $$('.asks button').forEach((x) => x.setAttribute('aria-pressed', String(x === b)));
    $$('li', talk).forEach((li) => li.toggleAttribute('data-hit', li.id === b.getAttribute('aria-controls')));
    show(calm.matches ? 'auto' : 'smooth');
  }));
  show('auto');
}

/* ------------------------------------------------------------ disk use
   The measured sizes. null = not measured: the page then says so and draws nothing for that part.
   When every size is in: set draft to false. perSession is MB for one session, fixed is MB in all. */
const DISK = {
  draft: false,
  parts: {
    database: { perSession: 2.218877972 },
    messages: { perSession: 0.399362719 },
    vectors: { perSession: 0.201562288 },   // one copy; a rebuild keeps two for a while
    copies: { perSession: 1.394182548 },
    models: { fixed: 960 },          // Mac with a supported GPU, English prompts: docs, "What the first run downloads"
  },
};
(() => {
  const box = $('.need-disk');
  const day = $('#fp-day');
  const month = $('#fp-mon');
  const LAST = +month.max;
  const known = (p) => p.fixed != null || p.perSession != null;
  const count = (m) => Math.round(+day.value * m * 365 / 12);
  const mb = (p, m) => (p.fixed ?? 0) + (p.perSession ?? 0) * count(m);
  const words = (v) => v >= 1000 ? `${(v / 1000).toLocaleString('en-US', { maximumFractionDigits: v < 10000 ? 1 : 0 })} GB` : `${Math.round(v)} MB`;
  const tell = (out, v) => { out.textContent = v == null ? 'not measured yet' : `about ${words(v)}`; out.toggleAttribute('data-gb', v != null); };
  const draw = () => {
    const m = +month.value;
    const parts = Object.entries(DISK.parts);
    // One scale for all five drawings, so their heights can be compared.
    const top = Math.max(5000, ...parts.map(([, p]) => mb(p, LAST) * 1.08));
    const area = (p, to) => `M0 40V${(40 - mb(p, 0) / top * 40).toFixed(1)}L${(to / LAST * 240).toFixed(1)} ${(40 - mb(p, to) / top * 40).toFixed(1)}V40Z`;
    parts.forEach(([key, p]) => {
      const row = $(`[data-part="${key}"]`, box);
      $('.far', row).setAttribute('d', known(p) ? area(p, LAST) : '');
      $('.now', row).setAttribute('d', known(p) ? area(p, m) : '');
      tell($('output', row), known(p) ? mb(p, m) : null);
    });
    tell($('#fp-sum'), parts.every(([, p]) => known(p)) ? parts.reduce((sum, [, p]) => sum + mb(p, m), 0) : null);
    $('#fp-day-n').textContent = day.value;
    $('#fp-mon-n').textContent = month.value;
    $('#fp-find').textContent = count(m).toLocaleString('en-US');
    $('#fp-when').textContent = `after ${m} ${m === 1 ? 'month' : 'months'}`;
    $('#fp-top').textContent = `Each drawing is ${words(top)} high.`;
    $('.draft', box).hidden = !DISK.draft;
  };
  [day, month].forEach((x) => x.addEventListener('input', draw));
  $('.need-set', box).hidden = false;
  $('.need-axis', box).hidden = false;
  draw();
})();

/* ------------------------------------------------------------ copy */
$$('[data-copy]').forEach((b) => b.addEventListener('click', async () => {
  const line = document.getElementById(b.dataset.copy);
  try {
    await navigator.clipboard.writeText(line.textContent.trim());
    b.textContent = 'Copied';
  } catch {
    getSelection().selectAllChildren(line);
    b.textContent = 'Selected';
  }
  setTimeout(() => { b.textContent = 'Copy'; }, 1800);
}));

