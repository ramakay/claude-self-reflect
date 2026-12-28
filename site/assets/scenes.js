// The moving scenes. See scenes.css.
// A scene runs while it is in view. Without data-run the CSS shows the finished still.
(() => {
  const motion = matchMedia('(prefers-reduced-motion: no-preference)');
  const scenes = [...document.querySelectorAll('[data-sc]')];
  if (!('IntersectionObserver' in window)) return;
  const seen = new Set();
  const owner = new Map();
  const set = (s, on) => s.toggleAttribute('data-run', on && motion.matches);
  const io = new IntersectionObserver((entries) => entries.forEach(({ target, isIntersecting }) => {
    const s = owner.get(target);
    isIntersecting ? seen.add(s) : seen.delete(s);
    set(s, isIntersecting);
  }), { rootMargin: '-10% 0px -20% 0px' });
  scenes.forEach((s) => {
    // data-sc-watch names the part that must be on screen before a one-shot run starts.
    const part = s.querySelector('[data-sc-watch]') || s;
    owner.set(part, s);
    io.observe(part);
    s.querySelector('.sc-replay')?.addEventListener('click', () => {
      set(s, false); void s.offsetWidth; set(s, true);
    });
  });
  motion.addEventListener('change', () => scenes.forEach((s) => set(s, seen.has(s))));
})();

// Tabs: one panel at a time, arrow keys move. Without JS all panels show.
// Under data-tabs each panel has its own address: a link to it, or to a row inside it, opens it.
(() => {
  document.querySelectorAll('.sc-xc, [data-tabs]').forEach((root) => {
    const list = root.querySelector('[role="tablist"]');
    const tabs = [...list.querySelectorAll('[role="tab"]')];
    const panel = (t) => document.getElementById(t.getAttribute('aria-controls'));
    const linked = root.hasAttribute('data-tabs');
    const pick = (tab, focus) => {
      tabs.forEach((t) => {
        const on = t === tab;
        t.setAttribute('aria-selected', on);
        t.tabIndex = on ? 0 : -1;
        panel(t).hidden = !on;
      });
      if (focus) tab.focus();
    };
    const press = (tab, focus) => {
      pick(tab, focus);
      if (linked) history.replaceState(history.state, '', '#' + panel(tab).id);
    };
    tabs.forEach((tab, i) => {
      tab.addEventListener('click', () => press(tab));
      tab.addEventListener('keydown', (e) => {
        const to = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        press(tabs[(to + tabs.length) % tabs.length], true);
      });
    });
    const follow = () => {
      const goal = document.getElementById(location.hash.slice(1));
      const tab = goal && tabs.find((t) => panel(t).contains(goal));
      if (!tab) return;
      pick(tab);
      if (goal.matches('details')) goal.open = true;
      goal.scrollIntoView({ block: goal === panel(tab) || goal.matches('details') ? 'start' : 'center' });
    };
    list.hidden = false;
    pick(tabs[0]);
    if (!linked) return;
    follow();
    addEventListener('hashchange', follow);
    addEventListener('click', (e) => { if (e.target.closest('a')?.hash === location.hash && location.hash) follow(); });
  });
})();

// The ceiling is the session's tokens divided by ten (docs: how-the-companion-thinks, "What it costs").
(() => {
  document.querySelectorAll('.sc-co-calc').forEach((form) => {
    const input = form.querySelector('input');
    const n = (v) => v.toLocaleString('en-US');
    const run = () => {
      form.querySelector('.sc-co-in').textContent = n(+input.value);
      form.querySelector('.sc-co-max').textContent = n(Math.round(input.value / 10));
    };
    input.addEventListener('input', run);
    run();
  });
})();

