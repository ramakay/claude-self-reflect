// The machine, part by part. The rows and their order are in the HTML (.an-row); nothing to change here for a new one.
// One row is open at a time. It says which part of the machine lights up and which picture stands beside it.
// The drawing (machine.js, machine.html) and the panel pictures load only when they are needed.

/* Timing of the light, in ms. Chosen by eye: long enough to read a panel, never a flash. The change itself takes 1.8 s (--an-fade), of which the eye sees about 0.8 s. */
const FIRST = 3200;   // the first picture stands still for this long
const OTHER = 3800;   // then the other light stays for this long
const AGAIN = 5600;   // and the first one again, before it goes round once more
const CHANGE = 1800;

const root = document.querySelector('.an');
const $ = (s) => root.querySelector(s);
const html = document.documentElement;
const stage = $('.an-stage'), draw = $('.an-draw'), free = $('.an-free'), desk = $('.an-desk'), read = $('.an-read'), pick = $('.an-pick'), said = $('.an-said');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');
const calm = () => reduced.matches;
const theme = () => (html.dataset.theme === 'dark' ? 'dark' : 'light');
const other = (l) => (l === 'dark' ? 'light' : 'dark');

/* ------------------------------------------------------------ one figure for each chapter */
const note = $('.an-side .an-note');
const folder = root.dataset.pictures, kind = root.dataset.kind || 'webp';
const ratio = (size) => { const [w, h] = size.split('x').map(Number); return { w, h }; };
{ const { w, h } = ratio(root.dataset.size); root.style.setProperty('--an-ratio', `${w} / ${h}`); root.style.setProperty('--an-w', w / h); }
const chapters = [...root.querySelectorAll('.an-row')].map((el) => {
  const { w, h } = ratio(el.dataset.size || root.dataset.size);
  // data-ends="798": the picture ends at that line, with a margin of its own ground under it. Light and dark alike.
  const ends = +el.dataset.ends || h, tail = ends < h ? 34 : 0, tall = ends + tail;
  const fig = document.createElement('figure');
  fig.className = 'an-fig';
  fig.dataset.light = theme();
  fig.style.setProperty('--an-ratio', `${w} / ${tall}`);
  fig.style.setProperty('--an-tail', `${tail / w * 100}%`);
  const panel = document.createElement('div');
  panel.className = 'an-panel';
  panel.setAttribute('role', 'img');
  panel.setAttribute('aria-label', el.dataset.alt);
  const imgs = ['light', 'dark'].map((l) => Object.assign(new Image(w, h), { className: `an-${l}`, alt: '', decoding: 'async', draggable: false }));
  panel.append(...imgs);
  const cap = document.createElement('figcaption');
  cap.className = 'an-note';
  cap.textContent = note.textContent;
  fig.append(panel, cap);
  // A picture taller than the frame (Usage) gets more height on the desk, see [data-tall] in the style sheet.
  const long = tall / w > ratio(root.dataset.size).h / ratio(root.dataset.size).w * 1.02;
  if (long) fig.dataset.tall = '';
  return { el, fig, imgs, long, part: el.dataset.part, name: el.dataset.picture, share: long ? 1 : tall / h, load: null };
});

function load(c) {
  if (!c) return Promise.resolve();
  return c.load ??= Promise.all(c.imgs.map((img, i) => {
    img.src = `${folder}${c.name}-${i ? 'dark' : 'light'}.${kind}`;
    return img.decode();
  })).then(() => { c.fig.dataset.ready = ''; if (now !== c) return; if (layout === 'wide') turnPage(c); rest(FIRST); }, () => { c.load = null; });
}

/* ------------------------------------------------------------ layout: the style sheet decides, this file reads it */
let layout = '', line = .5;
function place(view) {
  const s = stage.getBoundingClientRect(), f = free.getBoundingClientRect();
  if (view !== 'whole' || layout === 'narrow') return { size: [s.width, s.height - (layout === 'narrow' ? pick.offsetHeight : 0)], free: [f.x - s.x, f.y - s.y, f.width, f.height] };
  // Before the first stop the whole machine stands beside the first slide's words.
  const top = parseFloat(getComputedStyle(stage).paddingTop), side = Math.max(24, s.width * .04), words = $('.an-hook-agent .an-text').getBoundingClientRect(), from = words.right - s.x + 28;
  return { size: [s.width, s.height], free: [from, top, s.width - side - from, s.height - top - 30] };
}
function arrange() {
  const css = getComputedStyle(root), next = css.getPropertyValue('--an-layout').trim();
  line = parseFloat(css.getPropertyValue('--an-line'));
  if (next !== layout) {
    layout = next;
    for (const c of chapters) {
      (layout === 'wide' ? desk : c.el.querySelector('.an-body')).append(c.fig);
      delete c.fig.dataset.up;
      c.fig.style.zIndex = '';
      settle(c.fig, light);
    }
    now = null;
    (layout === 'wide' ? $('.an-side') : stage).append(pick);
  }
  drawing?.fit();
}

/* ------------------------------------------------------------ the light */
let mode = 'both', picked = false, light = theme(), now = null, timer = 0, turned = -CHANGE, near = false;

function settle(fig, to, how = '') { fig.dataset.how = how; fig.dataset.light = to; }
function rest(ms) {
  clearTimeout(timer);
  if (mode !== 'both' || layout === 'narrow' || calm() || !now || !near || document.hidden) return;
  timer = setTimeout(turn, ms);
}
function turn() {
  if (!now) return;
  const r = now.fig.firstChild.getBoundingClientRect();
  if (r.top < -r.height / 3 || r.bottom > innerHeight + r.height / 3) return rest(FIRST);   // half out of sight: wait
  light = other(light);
  turned = performance.now();
  settle(now.fig, light, 'ease');
  desk.dataset.light = light;
  rest(CHANGE + (light === theme() ? AGAIN : OTHER));
}
// Only the picture you are looking at changes. Any other one waits in the visitor's own light.
function look(c) {
  if (c === now) return;
  now = c;
  clearTimeout(timer);
  if (layout === 'wide') {
    // The light had only just begun to turn: the next page keeps the light the eye still sees.
    if (c && mode === 'both' && performance.now() - turned < CHANGE / 2) { light = other(light); turned = -CHANGE; }
    turnPage(c);
  } else if (c) light = c.fig.dataset.light;
  if (c?.fig.dataset.ready !== undefined) rest(FIRST);
  else if (c && layout !== 'wide') load(c);
}
// On the desk the next page comes up over the last one. Pages lie in a pile, so a quick scroll, or a turn back in the
// middle of a change, never makes a picture jump: it only goes on coming up, or goes back down.
let pile = 0, tidy = 0;
// A jump (Home, a link, a hard flick) goes straight to where it lands: while the page flies, the picture on the desk
// stays, and the pages passed on the way are never laid on it.
let flying = false, lastY = scrollY, lastT = 0, landed = 0;
function pace() {
  const t = performance.now(), y = scrollY, dt = t - lastT;
  if (dt < 200 && Math.abs(y - lastY) / Math.max(dt, 16) > 1.8) flying = true;
  lastY = y; lastT = t;
  clearTimeout(landed);
  if (flying) landed = setTimeout(() => { flying = false; if (layout === 'wide') turnPage(now); }, 140);
}
addEventListener('scroll', pace, { passive: true });
function turnPage(c) {
  if (!c || flying) return;
  // Over more than one chapter: only the picture shown and the target take part, one fading out as the other comes.
  const shown = chapters.filter((x) => x.fig.dataset.up !== undefined).sort((a, b) => b.fig.style.zIndex - a.fig.style.zIndex)[0];
  if (shown && Math.abs(chapters.indexOf(shown) - chapters.indexOf(c)) > 1) {
    for (const x of chapters) if (x !== c) delete x.fig.dataset.up;
    if (c.fig.dataset.ready !== undefined) c.fig.style.zIndex = ++pile;
  }
  const up = chapters.filter((x) => x.fig.dataset.up !== undefined), height = (x) => +x.fig.style.zIndex;
  desk.parentNode.style.setProperty('--an-share', c.share);
  $('.an-side').toggleAttribute('data-tall', c.long);
  desk.dataset.light = light;
  clearTimeout(tidy);
  tidy = setTimeout(() => { for (const x of chapters) if (x !== now) delete x.fig.dataset.up; }, 460);
  if (c.fig.dataset.ready === undefined) { for (const x of up) delete x.fig.dataset.up; return; }
  if (up.includes(c)) { for (const x of up) if (height(x) > height(c)) delete x.fig.dataset.up; return; }
  if (c.fig.dataset.light !== light) settle(c.fig, light);     // the new page has the light the panel has at this moment
  if (!up.every((x) => height(x) < height(c))) c.fig.style.zIndex = ++pile;
  c.fig.dataset.up = '';
}
function choose(value) {
  mode = value;
  picked = mode !== 'both';
  clearTimeout(timer);
  if (mode === 'both') { said.textContent = 'The picture changes between light and dark.'; rest(FIRST / 2); return; }
  light = mode;
  desk.dataset.light = light;
  for (const c of chapters) settle(c.fig, mode, c === now && !calm() ? 'pick' : '');
  said.textContent = `The pictures stay ${mode}.`;
}
pick.addEventListener('change', (e) => choose(e.target.value));

function comfort() {               // reduced motion: no fade, only the choice
  const both = pick.querySelector('[value="both"]');
  both.closest('label').hidden = calm();
  if (calm() && mode === 'both') { mode = theme(); clearTimeout(timer); pick.querySelector(`[value="${mode}"]`).checked = true; light = mode; for (const c of chapters) settle(c.fig, light); }
}
reduced.addEventListener('change', comfort);

// The visitor changes the page's theme: the pictures follow, unless the visitor chose a light for them.
new MutationObserver(() => {
  if (picked) return drawing?.fit();
  if (mode !== 'both') { mode = theme(); pick.querySelector(`[value="${mode}"]`).checked = true; }
  desk.dataset.light = light = theme();
  for (const c of chapters) settle(c.fig, light, c === now && !calm() ? 'pick' : '');
  rest(FIRST);
  drawing?.fit();
}).observe(html, { attributes: true, attributeFilter: ['data-theme'] });
document.addEventListener('visibilitychange', () => rest(FIRST));

/* ------------------------------------------------------------ the chapter you are in */
let drawing = null, view = '', active = null, soon = 0, queued = false;
const rows = $('.an-ex'), who = $('.an-who'), sets = [...rows.querySelectorAll('.an-set')];
let open = chapters.find((c) => c.el.open);

function unfold(c) {                // one row of a set is open; the others close
  for (const x of chapters) if (x !== c && x.el.parentNode === c.el.parentNode) x.el.open = false;
  c.el.open = true;
  open = c;
  queue();
}
function side(name) {
  for (const s of sets) s.hidden = s.dataset.side !== name;
  who.querySelector(`[value="${name}"]`).checked = true;
  const mine = chapters.filter((c) => c.el.parentNode.dataset.side === name);
  unfold(mine.find((c) => c.el.open) ?? mine[0]);
}
who.addEventListener('change', (e) => side(e.target.value));
rows.addEventListener('click', (e) => {
  const sum = e.target.closest('summary'), c = sum && chapters.find((x) => x.el === sum.parentNode);
  if (!c || c.el.open) return;      // an open row closes by itself
  e.preventDefault();
  const y = sum.getBoundingClientRect().top;
  unfold(c);
  // Under a tall picture that has just closed, the row you pressed would run away: it stays under the finger.
  if (layout !== 'wide') scrollBy({ top: sum.getBoundingClientRect().top - y, behavior: 'instant' });
});
// A link to a feature chooses its set and opens its row.
function follow() {
  const to = location.hash.length > 1 && document.getElementById(location.hash.slice(1));
  const c = to && chapters.find((x) => x.el === to);
  if (c) { side(c.el.parentNode.dataset.side); unfold(c); }
  else if (to === rows) side('you');
  if (c || to === rows) (c && layout !== 'wide' ? c.el : rows).scrollIntoView({ behavior: 'instant' });
}
addEventListener('hashchange', follow);
// The browser goes to a link's target once more when the page has loaded. Then the whole screen comes back, unless somebody has moved.
const hands = new AbortController();
for (const e of ['wheel', 'touchstart', 'keydown', 'pointerdown']) addEventListener(e, () => hands.abort(), { passive: true, signal: hands.signal });
addEventListener('load', () => requestAnimationFrame(() => setTimeout(() => { if (!hands.signal.aborted) follow(); hands.abort(); }, 60)), { signal: hands.signal });

function sync() {
  queued = false;
  // The rows are taken a little early, so the big machine has moved aside before the text gets there.
  const h = innerHeight, top = rows.getBoundingClientRect().top;
  root.toggleAttribute('data-you', layout === 'narrow' && top < stage.getBoundingClientRect().bottom);   // on a phone the machine steps aside
  const c = top <= h * (line + (layout === 'narrow' ? 0 : .15)) ? open : null;
  const next = c ? c.part : 'whole';
  if (next !== view || c !== active) {
    view = next;
    active = c;
    stage.toggleAttribute('data-taken', !!c);
    root.toggleAttribute('data-taken', !!c);
    if (c) read.textContent = c.el.dataset.machine;
    drawing?.show(view);
    // The next row's pair comes when this one is there.
    clearTimeout(soon);
    const after = c && chapters[chapters.indexOf(c) + 1];
    if (c) soon = setTimeout(() => load(c).then(() => { if (active === c) load(after); }), 0);
  }
  // The first pair comes when the section comes into view, not with the page.
  if (!c && root.getBoundingClientRect().top < h - 2) load(open);
  if (layout === 'wide') return look(c);
  const r = open.fig.firstChild.getBoundingClientRect(), share = (Math.min(r.bottom, h) - Math.max(r.top, 0)) / Math.min(r.height || 1, h);
  // Out of sight: back to the visitor's own light, so it starts there when it comes again.
  if (share <= 0 && mode === 'both' && open.fig.dataset.light !== theme()) settle(open.fig, theme());
  look(share > .6 ? open : null);
}
function queue() { if (!queued) { queued = true; requestAnimationFrame(sync); } }

new IntersectionObserver(([e]) => {
  near = e.isIntersecting;
  drawing?.seen(near);
  if (near) { addEventListener('scroll', queue, { passive: true }); bring(); queue(); rest(FIRST); }
  else { removeEventListener('scroll', queue); clearTimeout(timer); queue(); }
}).observe(root);
new ResizeObserver(() => { arrange(); queue(); }).observe(stage);

/* ------------------------------------------------------------ the drawing: 145 KB packed, after the page has loaded */
let coming = null;
function bring() {
  return coming ??= Promise.all([import('./machine.js'), fetch(new URL('./machine.html', import.meta.url)).then((r) => (r.ok ? r.text() : Promise.reject(r.status)))]).then(([m, svg]) => {
    draw.innerHTML = svg;
    drawing = m.machine(draw, { place, calm });
    if (view) drawing.show(view);
    if (calm()) drawing.fit();
    drawing.seen(near);
    stage.setAttribute('data-drawn', '');
    root.anDrawing = drawing;
  }).catch(() => { coming = null; });
}
const idle = window.requestIdleCallback ?? ((f) => setTimeout(f, 300));
const after = () => idle(() => { if (!navigator.connection?.saveData) bring(); });
document.readyState === 'complete' ? after() : addEventListener('load', after, { once: true });

stage.hidden = false;
who.hidden = false;
arrange();
comfort();
side('you');
follow();
sync();
