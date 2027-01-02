// The film on the homepage.
//
// still: the headline takes turns on the waiting frame (say.js). play: the headline fades and the film runs. end: the end card
// opens over the last frame, where a tile can play a small film of its own, and stays until the film is out of sight; then the headline comes back. The film starts by itself once, after one round of the headline; after that, with its button.
//
// The film has one or two parts on one timeline (data-parts in index.html). The first is the hook. The second,
// the chapters, is fetched only once the hook has run for a while, or when someone picks a chapter.
// Words and chapter names come from two WebVTT files with times of the whole film. No time stands in this file.
(() => {
  const VOICE = ''; // the narration is inside the film files; '-name' picks hero-1080-name.mp4 and so on
  const FETCH_REST = 0.4; // the share of the hook that has to run before the rest is fetched

  const $ = (s, el = document) => el.querySelector(s);
  const root = document.documentElement;
  const film = $('.film');
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  const upright = matchMedia('(max-aspect-ratio: 1/1)');
  const videos = [...film.querySelectorAll('.film-video')];
  const names = film.dataset.parts.split(' ');
  const parts = names.map((name, i) => ({ name, video: videos[i] }));
  const idle = $('.film-idle', film);
  const poster = $('.film-poster', film);
  const play = $('.film-play', film);
  const playWord = $('span', play);
  const sound = $('.film-sound', film);
  const soundWord = $('span', sound);
  const caption = $('.film-caption', film);
  const line = $('.film-line', film);
  const chapterName = $('.film-now', film);
  const introLink = $('.film-intro a', film);
  const endCard = $('.film-end', film);
  const ambient = $('.film-ambient', film).getContext('2d', { willReadFrequently: true });

  let at = 0; // the part on screen
  let words = [];
  let chapters = [];
  let invited = false;
  let still = 0;
  let waiting = 0;
  let watching = false;
  let extra = null; // the end-card film on screen, or null for the big one
  const big = {};
  const asked = new URLSearchParams(location.search).get('t'); // ?t=12 holds one frame, for checks
  let hold = asked !== null && Number.isFinite(+asked) ? Math.max(0, +asked) : null;

  const video = () => parts[at].video;
  // Someone who asks to save data, or is on a 2g or 3g link, gets the still picture until they press Play.
  const thrifty = () => Boolean(navigator.connection?.saveData) || /(2g|3g)$/.test(navigator.connection?.effectiveType ?? '');
  // AV1 first, H.264 where it cannot play. One file is picked before anything is fetched, so only one is.
  let av1 = document.createElement('video').canPlayType('video/mp4; codecs="av01.0.08M.10, mp4a.40.2"') !== '';
  const file = (part) => `assets/film/${part.name}-${upright.matches ? 'phone' : '1080'}${VOICE}${av1 ? '.av1' : ''}.mp4`;
  const idleFile = () => {
    const h264 = upright.matches ? idle.dataset.idlePhone : idle.dataset.idle;
    return av1 && h264 ? h264.replace(/\.mp4$/, '.av1.mp4') : h264;
  };
  const starts = (i) => (i === 0 ? 0 : parts[0].video.duration || Infinity);
  const time = () => (at === 0 ? 0 : starts(at)) + video().currentTime;
  const length = () => chapters.at(-1)?.end ?? parts[0].video.duration ?? 0;
  const running = () => !video().paused && !video().ended;

  // Out of sight, in a tab nobody looks at, or behind the window in use, nothing plays and nothing is drawn. A film that ran goes
  // on from the same frame. One that plays with sound goes on behind another window: someone is listening.
  let inView = true;
  let held = false; // the film was stopped here, not by the person
  let away = false; // the person works in another window
  let back = -Infinity; // when they came back
  const heard = () => running() && !video().muted;
  const unseen = () => !inView || document.hidden || (away && !heard());
  const loopIdle = () => {
    if (idle.getAttribute('src') && film.dataset.state === 'still' && !unseen() && !calm.matches) idle.play().catch(() => {});
    else idle.pause();
  };
  const rest = () => {
    if (unseen()) {
      if (running()) { held = true; video().pause(); }
    } else if (held) {
      held = false;
      if (film.dataset.state === 'play' && !calm.matches) video().play().catch(() => {});
    }
    loopIdle();
  };

  /* ---------------------------------------------------------------- files */
  const seconds = (s) => s.split(':').reduce((sum, x) => sum * 60 + Number(x), 0);
  const cues = async (url) => {
    if (!url) return [];
    try {
      const reply = await fetch(url);
      if (!reply.ok) return [];
      return (await reply.text()).replace(/\r/g, '').split(/\n{2,}/).flatMap((block) => {
        const rows = block.split('\n');
        const i = rows.findIndex((row) => row.includes('-->'));
        if (i < 0) return [];
        const [start, end] = rows[i].split('-->').map((x) => seconds(x.trim().split(/\s/)[0]));
        const text = rows.slice(i + 1).join(' ').split('<').map((x, n) => (n ? x.slice(x.indexOf('>') + 1) : x)).join('').trim();
        return text && end > start ? [{ start, end, text }] : [];
      });
    } catch { return []; }
  };
  const load = (part) => {
    if (part.video.getAttribute('src')) return;
    part.video.preload = 'auto';
    part.video.muted = parts[0].video.muted;
    part.video.src = file(part);
  };

  /* ---------------------------------------------------------------- what is on screen */
  const state = (name) => {
    film.dataset.state = name;
    introLink.tabIndex = name === 'still' ? 0 : -1;
    endCard.inert = name !== 'end';
  };
  const bring = (i) => { // show one part; the other keeps its place but leaves the screen
    at = i;
    parts.forEach((part, k) => part.video.toggleAttribute('data-frame', k === i && part.video.readyState >= 2));
  };
  // Behind the picture, on wide windows: the film itself, small and lined up with it, which the style sheet blurs. The bar takes its ink
  // from the strip of picture under it. Upright screens get the average colour of the frame's corners: there the words
  // stand on the fill, so each row gets one colour, far enough from grey to read on, and the ink of the words follows the lower row.
  const strip = Object.assign(document.createElement('canvas'), { width: 8, height: 1 }).getContext('2d', { willReadFrequently: true });
  const inks = {};
  let rows = null;
  const picture = $('.film-box', film);
  const small = Object.assign(document.createElement('canvas'), { width: 128, height: 72 }).getContext('2d');
  const [SIDE, FOOT] = [0.03, 0.05]; // the slice of the picture that fills a side, and the strip under it
  let drawn = 0;
  // At most 10 drawings a second while the film runs, none while it is out of sight. A pause or a seek draws once.
  const soften = (from, w, h) => {
    const c = ambient.canvas;
    if (c.width !== 64) [c.width, c.height] = [64, 36];
    if (calm.matches) { // no moving picture behind: one flat colour of the frame
      strip.drawImage(from, 0, 0, w, h, 0, 0, 8, 1);
      ambient.fillStyle = `rgb(${mean(strip.getImageData(0, 0, 8, 1).data).map(Math.round).join(' ')})`;
      ambient.fillRect(0, 0, 64, 36);
      return;
    }
    // Lined up with the picture: past each edge, its outermost slice, mirrored and stretched to the end.
    const [P, K] = [picture.getBoundingClientRect(), c.getBoundingClientRect()];
    const [x0, x1] = [P.left, P.right].map((v) => (v - K.left) * (64 / K.width));
    const [y0, y1] = [P.top, P.bottom].map((v) => (v - K.top) * (36 / K.height));
    small.drawImage(from, 0, 0, w, h, 0, 0, 128, 72);
    const [ex, ey] = [128 * SIDE, 72 * FOOT];
    // Source start and size, target start and size, mirrored. Across, nothing but the two edge slices, also under the
    // picture, so that the blur cannot drag what stands further in out to the sides.
    const mid = (x0 + x1) / 2;
    const across = [[0, ex, 0, x0 + 0.5, true], [0, ex, x0, mid - x0 + 0.5, false], [128 - ex, ex, mid, x1 - mid, false], [128 - ex, ex, x1 - 0.5, 64.5 - x1, true]];
    const down = [[0, ey, 0, y0 + 0.5, true], [72 - ey, ey, y1 - 0.5, 36.5 - y1, true], [0, 72, y0, y1 - y0, false]];
    for (const [sy, sh, ty, th, flipY] of down) for (const [sx, sw, tx, tw, flipX] of across) {
      if (tw <= 0.5 || th <= 0.5) continue;
      ambient.setTransform(flipX ? -1 : 1, 0, 0, flipY ? -1 : 1, flipX ? tx + tw : tx, flipY ? ty + th : ty);
      ambient.drawImage(small.canvas, sx, sy, sw, sh, 0, 0, tw, th);
    }
    ambient.setTransform(1, 0, 0, 1, 0, 0);
  };
  const light = (c) => c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11;
  const mean = (px) => [0, 1, 2].map((k) => { let sum = 0; for (let i = k; i < px.length; i += 4) sum += px[i]; return sum / (px.length / 4); });
  const ink = (name, l) => { // a small gap between the two limits keeps the ink from flickering
    inks[name] = l < (inks[name] === 'dark' ? 138 : 118) ? 'dark' : 'pale';
    return inks[name];
  };
  const paint = () => {
    const live = video().hasAttribute('data-frame');
    const [from, w, h] = live ? [video(), video().videoWidth, video().videoHeight] : [poster, poster.naturalWidth, poster.naturalHeight];
    const now = performance.now();
    if (!w || unseen() || (running() && now - drawn < 98)) return; // each look reads the picture back from the graphics chip
    drawn = now;
    try {
      const [cw, ch] = [w * 0.07, h * 0.1];
      if (!upright.matches) {
        rows = null;
        film.removeAttribute('data-foot');
        soften(from, w, h);
        strip.drawImage(from, 0, h * 0.03, w, ch, 0, 0, 8, 1);
        root.dataset.film = ink('top', light(mean(strip.getImageData(0, 0, 8, 1).data)));
        return;
      }
      if (ambient.canvas.width !== 2) [ambient.canvas.width, ambient.canvas.height] = [2, 2];
      for (const x of [0, 1]) for (const y of [0, 1]) ambient.drawImage(from, x * (w - cw), y * (h - ch), cw, ch, x, y, 1, 1);
      const next = [0, 1].map((y) => {
        const c = mean(ambient.getImageData(0, y, 2, 1).data);
        const l = light(c);
        if (ink(y ? 'foot' : 'top', l) === 'dark') return c.map((v) => v * Math.min(1, 92 / l));
        const up = Math.max(0, (164 - l) / (255 - l));
        return c.map((v) => v + (255 - v) * up);
      });
      const pace = rows && running() ? 0.4 : 1;
      rows = next.map((c, y) => c.map((v, k) => (rows ? rows[y][k] + (v - rows[y][k]) * pace : v)));
      rows.forEach((c, y) => { ambient.fillStyle = `rgb(${c.map(Math.round).join(' ')})`; ambient.fillRect(0, y, 2, 1); });
      root.dataset.film = inks.top;
      film.dataset.foot = inks.foot;
    } catch { // a page opened from a file may not read pixels: the plain flat ground stays
      ambient.clearRect(0, 0, ambient.canvas.width, ambient.canvas.height);
    }
  };
  const put = (el, text) => { if (el.textContent !== text) el.textContent = text; };
  const show = () => {
    const now = film.dataset.state;
    const t = time();
    if (!caption.dataset.note) put(caption, (now === 'play' && words.find((c) => t >= c.start && t < c.end)?.text) || '');
    put(playWord, now === 'end' ? 'Play again' : now === 'still' || !running() ? 'Play film' : 'Pause film');
    play.toggleAttribute('data-running', running());
    const here = now === 'still' ? -1 : now === 'end' ? chapters.length - 1 : chapters.findLastIndex((c) => t >= c.start - 0.05);
    chapters.forEach((c, i) => {
      const share = now === 'still' ? 0 : now === 'end' ? 1 : Math.min(1, Math.max(0, (t - c.start) / (c.end - c.start)));
      c.fill.style.transform = `scaleX(${share})`;
      if (i === here) c.button.setAttribute('aria-current', 'true'); else c.button.removeAttribute('aria-current');
    });
    put(chapterName, here > 0 || (here === 0 && now === 'play') ? chapters[here].text : '');
    paint();
  };
  const watch = () => {
    show();
    watching = running();
    if (!watching) return;
    if (video().requestVideoFrameCallback) video().requestVideoFrameCallback(watch);
    else setTimeout(watch, 80);
  };
  new IntersectionObserver(([e]) => { inView = e.isIntersecting; if (!inView) reopen(); rest(); if (inView) show(); }).observe(film);
  document.addEventListener('visibilitychange', () => { rest(); if (!document.hidden) show(); });
  const leave = (gone) => {
    if (gone === away) return;
    away = gone;
    if (!gone && held) back = performance.now();
    root.toggleAttribute('data-away', gone);
    rest();
    if (!gone) show();
  };
  addEventListener('blur', () => leave(!document.hasFocus()));
  addEventListener('focus', () => leave(false));
  addEventListener('pointerdown', () => leave(false));
  // The menu links and the chapter names stand back while the film runs and nobody moves.
  const moved = () => {
    root.removeAttribute('data-quiet');
    clearTimeout(still);
    still = setTimeout(() => root.toggleAttribute('data-quiet', film.dataset.state === 'play' && running()), 1800);
  };
  for (const e of ['pointermove', 'pointerdown', 'keydown', 'scroll']) addEventListener(e, moved, { passive: true });

  /* ---------------------------------------------------------------- playing */
  const go = async (t) => { // play from this second of the whole film
    clearTimeout(waiting);
    load(parts[0]);
    const i = parts.length > 1 && t >= starts(1) - 0.05 ? 1 : 0;
    const part = parts[i];
    load(part);
    if (part.video.readyState < 1) await new Promise((r) => part.video.addEventListener('loadedmetadata', r, { once: true }));
    parts.forEach((p) => { if (p !== part) p.video.pause(); });
    part.video.currentTime = Math.max(0, t - (i ? starts(1) : 0));
    if (part.video.readyState >= 2 || i === at) bring(i); else at = i;
    try { await part.video.play(); } catch { // the browser said no: the headline stays
      if (part.video.paused) { state('still'); show(); }
      return;
    }
    state('play');
    rest();
    show();
    moved();
    if (invited || !part.video.muted || calm.matches) return;
    invited = true;
    sound.setAttribute('data-invite', '');
  };
  // A tile with data-film plays its own small film in the same frame, then the card comes back and offers its part of the page.
  // Without this script, or before a film exists, the tile is a plain link to that part.
  const more = $('.film-more', film);
  const swap = async (tile) => {
    const v = parts[0].video;
    if (!extra) Object.assign(big, { words, chapters, more: big.more ?? more.innerHTML });
    extra = tile;
    v.pause();
    v.removeAttribute('data-frame');
    at = 0;
    parts[0].name = tile ? tile.dataset.film : names[0];
    words = tile ? [] : big.words;
    chapters = tile ? [{ start: 0, end: +tile.dataset.seconds, text: $('b', tile).textContent }] : big.chapters;
    drawChapters();
    v.src = file(parts[0]);
    if (!tile) { more.innerHTML = big.more; return; }
    const link = Object.assign(document.createElement('a'), { href: tile.hash, textContent: tile.dataset.read ?? `Read about ${$('b', tile).textContent}` });
    more.replaceChildren(link, ', or pick another.');
    const [w, c] = await Promise.all([cues(`assets/film/${tile.dataset.film}.en.vtt`), cues(tile.dataset.chapters)]);
    if (extra !== tile) return;
    words = w;
    if (c.length > 1) { chapters = c; drawChapters(); }
    show();
  };
  endCard.addEventListener('click', (e) => {
    const tile = e.target.closest('a[data-film]');
    if (!tile || calm.matches || e.metaKey || e.ctrlKey || e.shiftKey) return;
    e.preventDefault();
    swap(tile);
    go(0);
    play.focus({ preventScroll: true });
  });
  // Back to the headline, once nobody can see the end card.
  const reopen = () => {
    if (film.dataset.state !== 'end' || calm.matches) return;
    parts.forEach((p) => { p.video.pause(); p.video.removeAttribute('data-frame'); });
    at = 0;
    if (extra) swap(null);
    state('still');
    if (parts[0].video.readyState) parts[0].video.currentTime = 0;
    loopIdle();
    show();
  };
  // A film with no sound must not look like a broken button.
  const silent = (v) => {
    if ('webkitAudioDecodedByteCount' in v) return v.webkitAudioDecodedByteCount === 0;
    if ('mozHasAudio' in v) return !v.mozHasAudio;
    return v.audioTracks ? v.audioTracks.length === 0 : false;
  };
  const setSound = (on) => {
    parts.forEach((p) => { p.video.muted = !on; });
    sound.setAttribute('aria-pressed', String(on));
    soundWord.textContent = on ? 'Sound is on' : 'Turn on sound';
  };

  parts.forEach((part, i) => {
    const v = part.video;
    for (const e of ['seeked', 'playing']) v.addEventListener(e, () => { if (i === at && (film.dataset.state !== 'still' || !v.paused)) bring(i); show(); });
    v.addEventListener('playing', () => { if (!watching) watch(); });
    for (const e of ['timeupdate', 'pause']) v.addEventListener(e, () => { if (i === at) show(); });
    v.addEventListener('ended', () => {
      if (i !== at) return;
      if (i + 1 < parts.length) { go(starts(i + 1)); return; }
      state('end');
      show();
      moved();
      if (!inView) reopen();
    });
    v.addEventListener('error', () => {
      if (!v.getAttribute('src')) return;
      if (v.getAttribute('src').endsWith('.av1.mp4')) return; // not lost yet: the H.264 file is tried below
      v.removeAttribute('data-frame');
      if (i > 0) { parts.length = i; bring(i - 1); state('end'); } else state('still'); // no second part: the hook stands alone
      show();
    });
  });
  // The rest of the film, only for someone who keeps watching.
  parts[0].video.addEventListener('timeupdate', () => {
    const v = parts[0].video;
    if (parts.length > 1 && !v.paused && v.currentTime > v.duration * FETCH_REST) load(parts[1]);
  });

  play.addEventListener('click', () => {
    if (film.dataset.state !== 'play') { if (parts[0].video.error) parts[0].video.removeAttribute('src'); if (extra) swap(null); go(0); }
    else if (running()) { if (performance.now() - back > 600) video().pause(); } // the click that brought the window back already started it
    else { held = false; video().play(); }
  });
  sound.addEventListener('animationend', (e) => { if (e.target === sound) sound.removeAttribute('data-invite'); });
  sound.addEventListener('click', () => {
    invited = true;
    sound.removeAttribute('data-invite');
    const on = sound.getAttribute('aria-pressed') !== 'true';
    setSound(on);
    delete caption.dataset.note;
    if (!on) { show(); return; }
    // The narration starts at its beginning; someone deep in the chapters keeps the place.
    const t = film.dataset.state === 'play' && at > 0 ? chapters.findLast((c) => time() >= c.start - 0.05)?.start ?? 0 : 0;
    go(t);
    setTimeout(() => {
      const v = video();
      if (v.muted || v.paused || v.currentTime < 0.8 || !silent(v)) return;
      setSound(false);
      caption.dataset.note = 'on';
      caption.textContent = 'This cut of the film has no sound yet.';
    }, 2200);
  });
  upright.addEventListener('change', () => { // the phone was turned
    const [t, on] = [video().currentTime, running()];
    for (const p of parts) if (p.video.getAttribute('src')) { p.video.removeAttribute('data-frame'); p.video.src = file(p); }
    if (idle.getAttribute('src')) { // the waiting loop has two shapes too
      idle.removeAttribute('data-frame');
      idle.src = idleFile();
      loopIdle();
    }
    show();
    video().addEventListener('loadedmetadata', () => { video().currentTime = t; if (on) video().play(); }, { once: true });
  });
  calm.addEventListener('change', () => {
    show();
    if (!calm.matches) return;
    video().pause();
    idle.pause();
  });

  // A browser that says it plays AV1 and then does not: take the H.264 file, once, at the same second.
  for (const el of [idle, ...parts.map((p) => p.video)]) el.addEventListener('error', () => {
    if (!el.getAttribute('src')?.endsWith('.av1.mp4')) return;
    const [t, on] = [el.currentTime, !el.paused];
    av1 = false;
    el.src = el === idle ? idleFile() : file(parts.find((p) => p.video === el));
    el.addEventListener('loadedmetadata', () => { el.currentTime = t; if (el === idle) loopIdle(); else if (on) el.play().catch(() => {}); }, { once: true });
  });

  /* ---------------------------------------------------------------- the chapter line and the words */
  const clock = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;
  const drawChapters = () => {
    if (!chapters.length) chapters = [{ start: 0, end: parts[0].video.duration || 1, text: '' }];
    line.replaceChildren(...chapters.map((c, i) => {
      const li = document.createElement('li');
      li.style.flexGrow = c.end - c.start;
      c.button = document.createElement('button');
      c.button.type = 'button';
      c.button.setAttribute('aria-label', c.text ? `Chapter ${i + 1} of ${chapters.length}: ${c.text}, ${clock(c.start)}` : 'Play the film from the start');
      const name = document.createElement('span');
      name.textContent = c.text;
      c.button.title = c.text;
      const track = document.createElement('i');
      c.fill = document.createElement('b');
      track.append(c.fill);
      c.button.append(name, track);
      c.button.addEventListener('click', () => go(c.start));
      li.append(c.button);
      return li;
    }));
    line.toggleAttribute('data-named', chapters.length > 1);
  };
  const list = $('.film-text ol');
  const writeWords = () => list.replaceChildren(...words.map((c) => {
    const li = document.createElement('li');
    const t = document.createElement('time');
    t.textContent = clock(c.start);
    const w = document.createElement('span');
    w.textContent = c.text;
    li.append(t, w);
    return li;
  }));

  /* ---------------------------------------------------------------- start */
  play.hidden = sound.hidden = false;
  state('still');
  drawChapters();
  show();
  poster.addEventListener('load', show); // also after a turn: the other shape
  new ResizeObserver(([e]) => film.style.setProperty('--say', `${Math.ceil(e.borderBoxSize?.[0].blockSize ?? e.contentRect.height)}px`)).observe($('.film-intro', film));
  addEventListener('resize', () => requestAnimationFrame(show));
  parts[0].video.addEventListener('loadedmetadata', () => { if (chapters.length === 1 && !chapters[0].text) { drawChapters(chapters.length = 0); show(); } });
  Promise.all([cues(film.dataset.words), cues(film.dataset.chapters)]).then(([w, c]) => {
    words = w;
    writeWords();
    if (c.length > 1) { chapters = c; drawChapters(); }
    show();
  });
  if (hold !== null) {
    const t = hold;
    hold = null;
    load(parts[0]);
    parts[0].video.addEventListener('loadeddata', () => {
      const i = parts.length > 1 && t >= starts(1) ? 1 : 0;
      const v = parts[i].video;
      load(parts[i]);
      const seek = () => { at = i; state(t >= (length() || v.duration) ? 'end' : 'play'); root.setAttribute('data-quiet', ''); v.currentTime = Math.min(t - (i ? starts(1) : 0), v.duration - 0.04); };
      if (v.readyState) seek(); else v.addEventListener('loadedmetadata', seek, { once: true });
    }, { once: true });
  } else if (!calm.matches && !thrifty()) {
    load(parts[0]);
    const loop = idleFile();
    if (loop) {
      idle.src = loop;
      idle.addEventListener('playing', () => { if (film.dataset.state === 'still') idle.setAttribute('data-frame', ''); });
      loopIdle();
    }
    // After one round of the headline (say.js says so), and only for someone who is looking at it.
    const ready = () => {
      if (film.dataset.state !== 'still' || running()) return;
      const seen = !document.hidden && !away && film.getBoundingClientRect().bottom > innerHeight * 0.5;
      if ('said' in film.dataset && seen && parts[0].video.readyState >= 3) go(0);
      else waiting = setTimeout(ready, 400);
    };
    waiting = setTimeout(ready, 400);
  }
})();
