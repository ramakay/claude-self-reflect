// The two clay pictures that move: a dream asks, the Duck carries it.
// Each plays once, when more than half of it is in view. Without JS, or with reduced motion, the still picture stays.
(() => {
  if (!('IntersectionObserver' in window)) return;
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  const clamp = (v) => Math.min(1, Math.max(0, v));
  const span = (t, a, b) => clamp((t - a) / (b - a));
  const soft = (u) => u * u * (3 - 2 * u);
  const mix = (a, b, u) => a.map((v, i) => v + (b[i] - v) * u);

  // The Duck: walks in with the question, drops it in the slot, the button lights.
  function duck($) {
    const [bird, shadow, held, card, lamp] = ['.dk-bird', '.dk-shadow', '.dk-held', '.dk-card', '.dk-lamp'].map($);
    // The card, four corners: in the bill, then upright over the slot.
    const flat = [612, 418, 727, 345, 827, 396, 718, 474];
    const up = [842, 432, 975, 466, 975, 574, 842, 540];
    const WALK = 2.6, STEPS = 7, LET = 2.95, OVER = 3.5, IN = 3.95, LIT = 4.1, END = 4.7, STOP = 58;
    const lean = (t) => Math.sin(span(t, WALK, OVER) * Math.PI) * 5;
    // Where the card is at the moment the bill lets go: the duck has stopped and leans by lean(LET).
    const a = lean(LET) * Math.PI / 180, [c, s] = [Math.cos(a), Math.sin(a)];
    const freed = flat.map((v, i) => { const x = flat[i - i % 2] - 480, y = flat[i - i % 2 + 1] - 685; return i % 2 ? x * s + y * c + 685 : x * c - y * s + 480 + STOP; });
    return [END, (t) => {
      const w = span(t, 0, WALK);
      const go = w < .8 ? w * 1.111 : 1 - (1 - w) ** 2 * 2.778;                 // even steps, soft last one
      const x = -760 + (760 + STOP) * go;
      const beat = go * STEPS * Math.PI, sway = Math.sin(beat) * 5 * (1 - span(go, .93, 1));
      const hop = Math.abs(Math.sin(beat)) * 9 * (1 - span(go, .93, 1));
      bird.setAttribute('transform', `translate(${x} ${-hop}) rotate(${sway + lean(t)} 480 685)`);
      shadow.setAttribute('transform', `translate(${x} 0)`);
      const u = soft(span(t, LET, OVER)), drop = 84 * span(t, OVER, IN) ** 2;
      const p = mix(freed, up, u).map((v, i) => (i % 2 ? v - Math.sin(u * Math.PI) * 26 + drop : v));
      card.setAttribute('points', p.join(' '));
      held.style.display = t < LET ? '' : 'none';
      card.style.display = t < LET ? 'none' : '';
      lamp.style.opacity = soft(span(t, IN, LIT));
    }];
  }

  // The dream: the card comes down from the cloud, swings and hangs still. Then one more peg sinks, and its place turns orange.
  function dreams($) {
    const [card, rest, peg, hole] = ['.dr-card', '.dr-rest', '.dr-peg', '.dr-hole'].map($);
    const DOWN = .35, FALL = .75, REST = 3.1, HANG = 3.5, SINK = 3.7, GONE = 4.35, END = 4.8;
    return [END, (t) => {
      const fall = soft(span(t, DOWN, DOWN + FALL)), since = Math.max(0, t - DOWN - FALL * .55);
      const swing = since ? 13 * Math.exp(-1.5 * since) * Math.sin(since * 5.4) : 0;
      card.setAttribute('transform', `rotate(${swing * (1 - span(t, REST - .5, REST))} 696 372) translate(0 ${-215 * (1 - fall)})`);
      rest.style.opacity = soft(span(t, REST, HANG));                          // the still itself, with the card's own shadow
      card.style.opacity = t < HANG ? 1 : 0;
      const down = soft(span(t, SINK, GONE));
      hole.style.opacity = t >= SINK ? 1 : 0;
      peg.style.opacity = t >= SINK && down < 1 ? 1 : 0;
      peg.setAttribute('transform', `translate(0 ${46 * down})`);
    }];
  }

  const scenes = { duck, dreams };
  document.querySelectorAll('[data-art]').forEach((root) => {
    const parts = [...root.querySelectorAll('image[data-href]')];
    const [END, draw] = scenes[root.dataset.art]((s) => root.querySelector(s));
    let from = 0, run = 0, ready = null;
    const tick = (now) => { const t = (now - from) / 1000; draw(Math.min(t, END)); run = t < END ? requestAnimationFrame(tick) : 0; };
    const still = () => { cancelAnimationFrame(run); root.removeAttribute('data-live'); };
    // Loaded first, shown second: the still never flashes away. The parts come when the picture is near, not with the page.
    const load = () => ready ??= Promise.all(parts.map((i) => { const p = new Image(); p.src = i.dataset.href; return p.decode().then(() => i.setAttribute('href', i.dataset.href)); }));
    const play = () => load().then(() => { if (calm.matches) return; draw(0); root.setAttribute('data-live', ''); from = performance.now(); run = requestAnimationFrame(tick); }, () => {});
    root.artAt = (t) => load().then(() => { cancelAnimationFrame(run); draw(t); root.setAttribute('data-live', ''); });   // for the picture test
    new IntersectionObserver(([e], o) => { if (e.isIntersecting && !calm.matches) { o.disconnect(); load().catch(() => {}); } }, { rootMargin: '700px 0px' }).observe(root);
    new IntersectionObserver(([e], o) => { if (e.isIntersecting && !calm.matches) { o.disconnect(); play(); } }, { threshold: .55 }).observe(root);
    calm.addEventListener('change', () => { if (calm.matches) still(); });
  });
})();
