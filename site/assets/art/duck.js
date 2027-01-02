// The duck walks from the cloud to the console and back, through both windows, for ever.
// It moves only while the pictures are in view. Without JS, with reduced motion or on a thrifty link, the still stays: one frame of the same loop.
(() => {
  const art = document.querySelector('.art'), walk = art?.querySelector('.art-walk');
  if (!walk || !('IntersectionObserver' in window)) return;
  const STILL = 136 / 30;                                  // the still is frame 136 of 345, at 30 a second
  const video = walk.querySelector('video'), [left, right] = art.querySelectorAll('.art-stage'), root = document.documentElement;
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  const thrifty = () => Boolean(navigator.connection?.saveData) || /(2g|3g)$/.test(navigator.connection?.effectiveType ?? '');
  const av1 = video.canPlayType('video/mp4; codecs="av01.0.08M.08"') !== '';
  const file = () => `assets/art/duck-${root.dataset.theme === 'dark' ? 'night' : 'day'}${av1 ? '.av1' : ''}.mp4`;
  let near = false, seen = false, name = '';

  // Two rounded windows, cut out of one video. Measured, because the gap and the corners change with the page.
  const cut = () => {
    const o = art.getBoundingClientRect(), r = parseFloat(getComputedStyle(left).borderTopLeftRadius);
    const pane = (el) => { const b = el.getBoundingClientRect(), x = b.left - o.left, [w, h] = [b.width, b.height];
      return `M${x + r} 0H${x + w - r}A${r} ${r} 0 0 1 ${x + w} ${r}V${h - r}A${r} ${r} 0 0 1 ${x + w - r} ${h}H${x + r}A${r} ${r} 0 0 1 ${x} ${h - r}V${r}A${r} ${r} 0 0 1 ${x + r} 0Z`; };
    walk.style.height = `${left.getBoundingClientRect().height}px`;
    walk.style.clipPath = `path("${pane(left)}${pane(right)}")`;
  };

  const go = () => {
    if (calm.matches || thrifty()) { video.pause(); walk.removeAttribute('data-live'); return; }
    if (near && name !== file()) {                         // first time, or the theme changed: go on from the same moment
      const at = name ? video.currentTime : STILL;
      walk.removeAttribute('data-live');
      video.src = name = file(); video.preload = 'auto';
      video.addEventListener('loadedmetadata', () => { video.currentTime = at; }, { once: true });
    }
    if (!name) return;
    if (seen && !document.hidden) video.play().catch(() => {}); else video.pause();
  };
  // Shown only once it really runs, so the still never flashes away.
  video.addEventListener('playing', () => walk.setAttribute('data-live', ''));
  new ResizeObserver(cut).observe(art);
  new IntersectionObserver(([e]) => { near = e.isIntersecting; go(); }, { rootMargin: '700px 0px' }).observe(art);
  new IntersectionObserver(([e]) => { seen = e.isIntersecting; go(); }, { threshold: .25 }).observe(art);
  new MutationObserver(go).observe(root, { attributeFilter: ['data-theme'] });
  document.addEventListener('visibilitychange', go);
  calm.addEventListener('change', go);
})();
