// The bar at the top: its menu and the light or dark button. Every page loads this one file.
(() => {
  const root = document.documentElement;
  const bar = document.querySelector('.bar');
  const menu = document.querySelector('.menu-btn');
  const film = document.querySelector('.film');
  if (film) new IntersectionObserver(([e]) => root.toggleAttribute('data-past-film', !e.isIntersecting), { rootMargin: '-270px 0px 0px 0px' }).observe(film);
  const open = (on, back) => {
    bar.toggleAttribute('data-open', on);
    menu.setAttribute('aria-expanded', String(on));
    if (!on && back) menu.focus();
  };
  menu.addEventListener('click', () => open(!bar.hasAttribute('data-open')));
  addEventListener('keydown', (e) => { if (e.key === 'Escape' && bar.hasAttribute('data-open')) open(false, true); });
  addEventListener('click', (e) => { if (!e.target.closest('.bar') || e.target.closest('.links a')) open(false); });
  bar.addEventListener('focusout', (e) => { if (e.relatedTarget && !bar.contains(e.relatedTarget)) open(false); });

  const toggle = document.querySelector('.theme-btn');
  const say = () => toggle.setAttribute('aria-label', root.dataset.theme === 'dark' ? 'Use light colours' : 'Use dark colours');
  toggle.addEventListener('click', () => {
    root.dataset.theme = root.dataset.theme === 'dark' ? 'light' : 'dark';
    try { localStorage.setItem('csr-theme', root.dataset.theme); } catch { /* private window */ }
    say();
  });
  say();
})();
