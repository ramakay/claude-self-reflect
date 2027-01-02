/* The headline takes turns, round after round: you, your agents, your agent team, each with another feature.
   A click on a line goes to the part of the page that shows it. The line under it is drawn from right to left.
   A mouse on the headline, or the button the keyboard reaches, stops the change. A reader with reduced motion,
   a screen reader and a page without JavaScript keep the first pair. After the first round (data-said) film.js may start the film;
   the headline fades, and goes on when the film is over. */
(() => {
  const film = document.getElementById('top'), h1 = document.getElementById('hero-h');
  const hold = document.querySelector('.say-hold');
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  if (!film || !h1 || !hold || !h1.animate) return;
  const to = h1.querySelector('.say'), who = h1.querySelector('.say-who'), does = h1.querySelector('.say-does');
  const START = [who.textContent, does.textContent, to.hash];
  const ROUNDS = [
    [['You', 'see what needs you.', '#day-home'], ['Your agents', 'remember why.', '#your-agent'], ['Your agent team', 'hands work over.', '#day-room']],
    [['You', 'see limits coming.', '#day-usage'], ['Your agents', 'read deleted chats.', '#keep'], ['Your agent team', 'passes the lead on.', '#day-bridge']],
    [['You', 'see what they missed.', '#day-pane'], ['Your agents', 'answer “What if?”', '#day-duck'], ['Your agent team', 'shares one room.', '#team']],
  ];
  // Each visit begins with the next round, so a short look is not always the same look.
  let first = 0;
  try { first = (+localStorage.getItem('say') || 0) % ROUNDS.length; localStorage.setItem('say', first + 1); } catch { /* no storage: the first round */ }
  const LINES = [START, ...ROUNDS.slice(first).flat(), ...ROUNDS.slice(0, first).flat()];
  const [FIRST, STAY, ROUND] = [1900, 2300, 3];
  let at = 0, timer = 0, busy = false, held = false, over = false, seen = true;

  const spoken = document.createElement('span');
  spoken.className = 'sr-only';
  spoken.textContent = START.slice(0, 2).join(' ');

  const move = (el, from, end, ms, delay, ease, pseudoElement) =>
    el.animate([from, end], { duration: ms, delay, easing: ease, fill: 'both', pseudoElement }).finished;
  const IN = { opacity: 1, transform: 'none' };
  // The line comes in at the right end and leaves at the left end. The extra room keeps its thickness uncut.
  const NONE_YET = { clipPath: 'inset(-.2em 0 -.4em 100%)' }, WHOLE = { clipPath: 'inset(-.2em 0 -.4em 0)' }, GONE = { clipPath: 'inset(-.2em 100% -.4em 0)' };
  const draw = (delay) => move(does, NONE_YET, WHOLE, 620, delay, 'cubic-bezier(.6,0,.2,1)', '::after');
  const free = () => !held && !over && seen && !calm.matches && !document.hidden && !document.documentElement.hasAttribute('data-away') && film.dataset.state === 'still';
  const write = () => { [who.textContent, does.textContent, to.hash] = LINES[at]; does.dataset.line = LINES[at][1]; };

  async function next() {
    if (!free() || busy) return;
    if (at === ROUND && !('said' in film.dataset)) { film.dataset.said = ''; plan(); return; }   // the film's moment; without a film the turns go on
    busy = true;
    const up = { opacity: 0, transform: 'translateY(-.28em)' }, low = { opacity: 0, transform: 'translateY(.34em)' };
    await move(does, WHOLE, GONE, 300, 0, 'cubic-bezier(.6,0,.6,1)', '::after');
    await Promise.all([move(who, IN, up, 190, 0, 'ease-in'), move(does, IN, up, 190, 50, 'ease-in')]);
    at = (at + 1) % LINES.length;
    write();
    draw(300);
    await Promise.all([move(who, low, IN, 460, 0, 'cubic-bezier(.2,.8,.2,1)'), move(does, low, IN, 460, 90, 'cubic-bezier(.2,.8,.2,1)')]);
    busy = false;
    plan();
  }
  function plan() { clearTimeout(timer); if (free()) timer = setTimeout(next, at ? STAY : FIRST); }

  function dress() {
    hold.hidden = calm.matches;
    if (calm.matches) { at = 0; write(); }
    plan();
  }
  // The changing link is for the hand. Its places are all on the page, so the keyboard and a screen reader lose nothing.
  h1.prepend(spoken);
  to.ariaHidden = 'true';
  to.tabIndex = -1;
  h1.classList.add('says');
  write();
  if (!calm.matches) draw(500);
  to.addEventListener('pointerenter', (e) => { if (e.pointerType === 'mouse') { over = true; plan(); } });
  to.addEventListener('pointerleave', () => { over = false; plan(); });
  // The second click on the same place opens it again.
  to.addEventListener('click', () => { if (location.hash === to.hash) dispatchEvent(new HashChangeEvent('hashchange')); });
  hold.addEventListener('click', () => {
    held = !held;
    hold.toggleAttribute('data-held', held);
    hold.setAttribute('aria-label', held ? 'Start the changing headline' : 'Pause the changing headline');
    plan();
  });
  new IntersectionObserver(([e]) => { seen = e.isIntersecting; plan(); }).observe(h1);
  new MutationObserver(plan).observe(film, { attributeFilter: ['data-state'] });
  document.addEventListener('visibilitychange', plan);
  for (const e of ['blur', 'focus', 'pointerdown']) addEventListener(e, plan); // film.js has marked the page by then
  calm.addEventListener('change', dress);
  dress();
})();
