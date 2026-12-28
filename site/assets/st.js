// Style pieces. Load with defer, after site.js. Adds its own elements; needs no change to the page's markup.
(() => {
  const bar = document.querySelector('.bar');
  if (bar && !document.querySelector('.nav-glow')) {
    bar.insertAdjacentHTML('beforebegin', '<div class="nav-glow" aria-hidden="true"><i></i><i></i><i></i><i></i></div>');
  }
  const film = document.querySelector('.film');
  if (film && !document.querySelector('.st-handoff')) {
    film.insertAdjacentHTML('afterend', '<div class="st-handoff" aria-hidden="true"></div>');
  }

  // Cards rise once as they arrive, as on the live page. Without motion they are simply there.
  if ('IntersectionObserver' in window && matchMedia('(prefers-reduced-motion: no-preference)').matches) {
    const rise = new IntersectionObserver((entries, observer) => {
      entries.filter((e) => e.isIntersecting).forEach(({ target }, i) => {
        target.animate([{ opacity: 0, transform: 'translateY(10px)' }, { opacity: 1, transform: 'none' }],
          { duration: 340, delay: Math.min(i, 3) * 55, easing: 'ease-out', fill: 'backwards' });
        observer.unobserve(target);
      });
    });
    document.querySelectorAll('.steps > li, .more .group').forEach((card) => {
      if (card.getBoundingClientRect().top > innerHeight) rise.observe(card);
    });
  }

  // Narrow screens: each group of smaller features folds under its heading; the first starts open.
  const narrow = matchMedia('(max-width: 700px)');
  const groups = [...document.querySelectorAll('.more .group')];
  const folds = () => groups.forEach((group, i) => {
    const h = group.querySelector('h3');
    let button = h.querySelector('button');
    if (narrow.matches && !button) {
      button = document.createElement('button');
      button.type = 'button';
      button.className = 'fold';
      button.textContent = h.textContent;
      const list = group.querySelector('ul');
      list.id = list.id || `${h.id}-list`;
      button.setAttribute('aria-controls', list.id);
      const set = (open) => { button.setAttribute('aria-expanded', String(open)); group.toggleAttribute('data-closed', !open); };
      button.addEventListener('click', () => set(group.hasAttribute('data-closed')));
      set(i === 0);
      h.replaceChildren(button);
    } else if (!narrow.matches && button) {
      h.textContent = button.textContent;
      group.removeAttribute('data-closed');
    }
  });
  folds();
  narrow.addEventListener('change', folds);

  // Click a Companion picture to see it at full size. Escape or a click outside closes it.
  const pictures = document.querySelectorAll('.companion figure img');
  if (!pictures.length || typeof HTMLDialogElement !== 'function') return;
  const box = document.createElement('dialog');
  box.className = 'st-box';
  box.setAttribute('aria-label', 'Enlarged picture');
  box.innerHTML = '<form method="dialog"><button class="btn" autofocus>Close</button></form><img alt=""><p></p>';
  document.body.append(box);
  const big = box.querySelector('img');
  box.addEventListener('click', (e) => { if (e.target === box) box.close(); });
  pictures.forEach((img) => {
    const open = document.createElement('button');
    open.type = 'button';
    // The light and dark pictures swap by class, so the button takes the class too.
    open.className = `st-zoom ${img.className}`;
    open.setAttribute('aria-label', `Enlarge: ${img.alt}`);
    img.replaceWith(open);
    open.append(img);
    open.addEventListener('click', () => {
      big.src = img.currentSrc || img.src;
      big.alt = img.alt;
      box.querySelector('p').textContent = img.closest('figure').querySelector('figcaption')?.textContent ?? '';
      box.showModal();
    });
  });
})();
