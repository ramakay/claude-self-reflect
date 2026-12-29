// The machine as a line drawing: camera, moves and light. anatomy.js loads this file only when it is needed.
// Same geometry as the film's set (azimuth 58, elevation 26). tools/make-drawing.py writes machine.html and the numbers in D.

// Where the camera ends in each chapter. `at` is a point of the drawing, `box` is what must fit into the free space
// (width, height, in units of the drawing; the whole machine is 800 by 636). `lit` is the part that turns orange.
const D = {"W":1200,"H":720,"V":[0.4762882797120397,0.7622205798007393,0.4383711467890774],"EX":[1.7449281016367877,0.4779788969731271],"EY":[-1.0903520919981133,0.7649261329789852],"EZ":[0,-1.849342031518404],"camera":{"origin":[512.7535949181621,533.9806525238129],"k":2.0575815328696856,"cam":[0.8480480961564261,0.5299192642332049,0.4383711467890774,0.898794046299167]},"home":[193.65967110690815,54.994892700950174,993.2597513335116,690.6734876969576],"wallY":-22,"bays":[[-72,-3],[3,72],[78,147]],"cellZ":[18,180],"tierH":27,"lens":[51,-19,104.6],"ax0":40,"hx0":51,"zc0":112,"drives":[[-113,46],[-113,61],[-113,76],[-113,91],[-113,106]],"stale":[["1-4-2-3",33.2,137.59999999999997],["2-2-1-1",92.2,79.75],["1-1-3-5",49.2,60.45],["0-5-1-2",-49.8,160.74999999999997],["2-4-4-6",132.2,145.29999999999998],["1-2-5-0",9.2,95.15],["0-1-2-4",-33.8,56.60000000000001],["2-5-3-3",108.2,168.45],["1-3-0-7",65.2,102.9],["0-2-5-1",-57.8,95.15],["2-1-4-5",124.2,64.3]],"pieces":["door","patch","controller","top","hand","accessor","drives","store","stand"],"stagger":["door","patch","controller","top","hand","accessor","drives","store","stand"],"spring":{"stagger":0.035,"stiffness":64,"damping":14.2,"substeps":4},"focus":{"cap":[784.9714976344899,510.54188379970475],"drives":[408.05790881995665,320.36771555358865],"patch":[910.5972020913428,476.5190581970229],"printer":[792.8191146613585,284.2932224342808],"store":[603.0486088043178,357.7786406574873],"wall":[589.0891839912238,346.55744135562907],"codebay":[719.0890632214603,394.93082450317047],"screen":[787.1522018184862,399.9008516741619]},"picks":[["0-2-2-3",-41.8,83.60000000000001],["1-4-1-5",49.2,133.74999999999997],["0-1-3-6",-17.8,60.45],["1-3-2-1",17.2,110.60000000000001],["1-4-1-2",25.2,133.74999999999997]],"park":["1-3-2-2",25.2,110.60000000000001]};
const mix = (a, b, t) => a + (b - a) * t;
const F = D.focus;
const HOME = { at: [(D.home[0] + D.home[2]) / 2, (D.home[1] + D.home[3]) / 2], box: [(D.home[2] - D.home[0]) * 1.03, (D.home[3] - D.home[1]) * 1.03] };
const VIEWS = {
  whole: { ...HOME, lit: 'base', moves: 'open' },   // the film's drop stops on the base, so the orange starts there
  open: { ...HOME, lit: 'base', moves: 'open' },
  recall: { at: [mix(F.drives[0], F.store[0], .3), mix(F.drives[1], F.store[1], .3)], box: [400, 330], lit: 'drives', moves: 'recall' },
  recap: { at: [F.printer[0] - 10, F.printer[1] - 26], box: [330, 250], lit: 'printer', apart: { top: .32 }, moves: 'print' },
  dream: { at: F.wall, box: [430, 420], lit: 'imager', cut: ['door'], moves: 'dream' },
  pane: { at: F.screen, box: [290, 240], lit: 'screen', moves: 'console' },
  lessons: { at: [F.printer[0], F.printer[1] - 27], box: [240, 200], lit: 'printer', apart: { top: .32 }, moves: 'print' },
  bridge: { at: F.screen, box: [250, 210], lit: 'screen', moves: 'console' },
  usage: { at: F.screen, box: [270, 225], lit: 'screen', moves: 'console' },
  duck: { at: F.screen, box: [270, 225], lit: 'screen', moves: 'console' },
  compact: { at: F.screen, box: [270, 225], lit: 'screen', moves: 'console' },
};
// What stands on the machine's own small screen.
const CONSOLE = {
  pane: ['Same page?', 'Model’s read', 'Asked, not done', 'Context'],
  bridge: ['Claude Code leads', 'Codex', 'agy', 'Notes'],
  usage: ['Claude', 'Codex', 'Gemini', 'This week'],
  duck: ['New question', 'Sent', 'Checked', 'Verdict'],
  compact: ['Context full', 'A pause', 'Compact now?', 'Not now'],
};
const FULL = 10; // seconds: every move has ended by then

const GLSL_ISO = `precision highp float;
uniform vec2 uCanvas;
uniform vec2 uView;
uniform vec2 uOrigin;
uniform float uK;
uniform vec4 uCam;
uniform float uTime;
vec2 viewOf(vec2 frag){return vec2(frag.x,uCanvas.y-frag.y)*(uView.x/uCanvas.x);}
vec2 project(vec3 p){return uOrigin+uK*vec2(p.x*uCam.x-p.y*uCam.y,(p.x*uCam.y+p.y*uCam.x)*uCam.z-p.z*uCam.w);}
vec3 towardViewer(){return vec3(uCam.y*uCam.w,uCam.x*uCam.w,uCam.z);}
vec3 rayOf(vec2 vb){vec2 q=(vb-uOrigin)/uK;return vec3(q.x*uCam.x,-q.x*uCam.y,-q.y/uCam.w);}
float pixelOf(){return (uView.x/uCanvas.x)/uK;}
vec3 lightDir(){return normalize(vec3(-uCam.x,uCam.y,1.2));}
vec3 onFloor(vec2 vb,float h){vec2 q=(vb-uOrigin)/uK;float b=(q.y+h*uCam.w)/uCam.z;return vec3(q.x*uCam.x+b*uCam.y,-q.x*uCam.y+b*uCam.x,h);}
vec3 onWallY(vec2 vb,float y){vec2 q=(vb-uOrigin)/uK;float x=(q.x+y*uCam.y)/uCam.x;return vec3(x,y,((x*uCam.y+y*uCam.x)*uCam.z-q.y)/uCam.w);}
vec3 onWallX(vec2 vb,float x){vec2 q=(vb-uOrigin)/uK;float y=(x*uCam.x-q.x)/uCam.y;return vec3(x,y,((x*uCam.y+y*uCam.x)*uCam.z-q.y)/uCam.w);}
float hash12(vec2 p){vec3 q=fract(vec3(p.xyx)*.1031);q+=dot(q,q.yzx+33.33);return fract((q.x+q.y)*q.z);}
float hash13(vec3 p){p=fract(p*.1031);p+=dot(p,p.zyx+31.32);return fract((p.x+p.y)*p.z);}
float noise2(vec2 p){vec2 i=floor(p);vec2 f=fract(p);f=f*f*(3.-2.*f);return mix(mix(hash12(i),hash12(i+vec2(1.,0.)),f.x),mix(hash12(i+vec2(0.,1.)),hash12(i+vec2(1.,1.)),f.x),f.y);}
float noise3(vec3 p){vec3 i=floor(p);vec3 f=fract(p);f=f*f*(3.-2.*f);
  float a=mix(mix(hash13(i),hash13(i+vec3(1.,0.,0.)),f.x),mix(hash13(i+vec3(0.,1.,0.)),hash13(i+vec3(1.,1.,0.)),f.x),f.y);
  float b=mix(mix(hash13(i+vec3(0.,0.,1.)),hash13(i+vec3(1.,0.,1.)),f.x),mix(hash13(i+vec3(0.,1.,1.)),hash13(i+vec3(1.,1.,1.)),f.x),f.y);
  return mix(a,b,f.z);}
float fbm2(vec2 p){float s=0.;float a=.5;for(int i=0;i<4;i++){s+=a*noise2(p);p=p*2.07+vec2(17.1,9.2);a*=.5;}return s/.9375;}
float fbm3(vec3 p){float s=0.;float a=.5;for(int i=0;i<4;i++){s+=a*noise3(p);p=p*2.07+vec3(17.1,9.2,4.7);a*=.5;}return s/.9375;}
float window(float x,float a,float b,float soft){return smoothstep(a-soft,a+soft,x)*(1.-smoothstep(b-soft,b+soft,x));}
vec3 tonemap(vec3 c,float exposure){return 1.-exp(-c*exposure);}
`;

const VERTEX = 'attribute vec2 p;void main(){gl_Position=vec4(p,0.,1.);}';
const POOL = `
uniform vec4 uPool;
uniform vec4 uBayA;
uniform vec2 uBayB;
uniform float uDark;
const float WY=${D.wallY.toFixed(2)};
const float ZLO=${D.cellZ[0].toFixed(1)};
const float ZHI=${D.cellZ[1].toFixed(1)};
vec4 inkFor(vec3 seen){vec3 gone=1.-seen;float a=max(gone.r,max(gone.g,gone.b));return vec4(vec3(a)-gone,a);}
void main(){
  vec2 vb=viewOf(gl_FragCoord.xy);
  vec3 p=onWallY(vb,WY);
  float soft=.7*pixelOf()/uCam.w;
  float bay=max(window(p.x,uBayA.x,uBayA.y,soft),max(window(p.x,uBayA.z,uBayA.w,soft),window(p.x,uBayB.x,uBayB.y,soft)));
  float inside=bay*window(p.z,ZLO,ZHI,soft);
  vec2 d=vec2(p.x-uPool.x,p.z-uPool.y);
  float r=uPool.z;
  float spot=exp(-dot(d,d)/(r*r));
  float bar=exp(-pow(d.y/.85,2.))*exp(-pow(d.x/(r*1.7),2.));
  float e=1.-exp(-1.7*(spot*.9+bar*.55)*(.92+.08*noise2(p.xz*1.7)));
  vec4 paper=inkFor(mix(vec3(1.),vec3(.996,.431,.243),.8*e));
  vec4 night=vec4(vec3(.996,.431,.243)*.62*e,.35*e);
  vec4 ink=mix(paper,night,uDark)*inside*uPool.w;
  ink+=vec4((hash12(gl_FragCoord.xy)-.5)/255.)*smoothstep(0.,1.5/255.,ink.a);
  ink=max(ink,0.);
  ink.rgb=min(ink.rgb,vec3(ink.a));
  gl_FragColor=ink;
}`;

function lightPool(canvas) {
  const gl = canvas.getContext('webgl', { premultipliedAlpha: true, alpha: true, antialias: false });
  if (!gl) return null;
  const program = gl.createProgram();
  for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, GLSL_ISO + POOL]]) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) return null;
    gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  const corner = gl.getAttribLocation(program, 'p');
  gl.enableVertexAttribArray(corner);
  gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0);
  const at = {};
  const set = (name, ...v) => gl[`uniform${v.length}f`](at[name] ??= gl.getUniformLocation(program, name), ...v);
  const B = D.bays;
  set('uK', D.camera.k);
  set('uCam', ...D.camera.cam);
  set('uBayA', B[0][0], B[0][1], B[1][0], B[1][1]);
  set('uBayB', B[2][0], B[2][1]);
  let painted = false;
  return {
    draw(view, size, x, z, radius, strength, dark) {
      const ratio = Math.min(1.5, devicePixelRatio || 1);
      const w = Math.max(1, Math.round(size[0] * ratio)), h = Math.max(1, Math.round(size[1] * ratio));
      if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
      gl.viewport(0, 0, w, h);
      set('uCanvas', w, h);
      set('uView', view[2], view[3]);
      set('uOrigin', D.camera.origin[0] - view[0], D.camera.origin[1] - view[1]);
      set('uPool', x, z, radius, strength);
      set('uDark', dark ? 1 : 0);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      painted = true;
    },
    clear() {
      if (!painted) return;
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      painted = false;
    },
  };
}

/* ------------------------------------------------------------ paths the robot takes: [time, along, up, reach] */
const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
const ease = (a, b, x) => { const t = clamp((x - a) / (b - a), 0, 1); return t * t * t * (t * (t * 6 - 15) + 10); };
function along(keys, u) {
  if (u <= keys[0][0]) return keys[0].slice(1);
  for (let i = 1; i < keys.length; i++) if (u <= keys[i][0]) {
    const e = ease(keys[i - 1][0], keys[i][0], u);
    return [1, 2, 3].map((j) => mix(keys[i - 1][j], keys[i][j], e));
  }
  return keys.at(-1).slice(1);
}
const toCell = (c, reach = 0) => [c[1] - D.hx0, c[2] - D.zc0, reach];
const toDrive = (i, reach = 0) => [-113 - D.hx0, D.drives[i][1] - D.zc0, reach];
const PARK = [D.park[1] - D.hx0, D.park[2] - D.lens[2], 0];
const ZERO = [0, 0, 0];
const START = 1.2, PICK = 1.56;
const FETCH = [[0, ...PARK]];
D.picks.forEach((c, i) => {
  const t = START + i * PICK, last = FETCH.at(-1);
  FETCH.push([t, last[1], last[2], 0], [t + .5, ...toCell(c)], [t + .65, ...toCell(c, -1.2)], [t + .75, ...toCell(c, -1.2)], [t + .9, ...toCell(c)],
    [t + 1.4, ...toDrive(i)], [t + 1.48, ...toDrive(i, -.35)], [t + 1.56, ...toDrive(i)]);
});
const SIDES = [D.bays[0][0] + 4 - D.lens[0], D.bays[2][1] - 6 - D.lens[0]];
const SCAN = [[0, ...PARK], [1.2, SIDES[0], 150 - D.lens[2], 0]];
[150, 116, 82, 50].forEach((z, i) => {
  if (i) SCAN.push([SCAN.at(-1)[0] + .3, SIDES[i % 2], z - D.lens[2], 0]);
  SCAN.push([SCAN.at(-1)[0] + 1.7, SIDES[(i + 1) % 2], z - D.lens[2], 0]);
});
const SCANNED = SCAN.at(-1)[0];
const HIT = D.stale.map((c) => {
  for (let u = 1.2; u <= SCANNED; u += .02) {
    const [x, z] = along(SCAN, u);
    if (Math.hypot(D.lens[0] + x - c[1], D.lens[2] + z - c[2]) < 11) return u;
  }
  return Infinity;
});

// The state of every moving part `u` seconds into a chapter.
function moment(moves, u) {
  const m = { robot: PARK, cart: false, picks: 0, leds: 0, print: [0, 0, 0, 0], cards: 0, tabs: 0, pool: 0 };
  if (moves === 'open') {
    m.robot = along([[0, ...ZERO], [2.6, ...ZERO], [3.5, ...PARK]], u);
  } else if (moves === 'recall') {
    m.robot = along(FETCH, u);
    D.picks.forEach((_, i) => {
      const t = START + i * PICK;
      if (u >= t + .75) m.picks++;
      if (u >= t + 1.48) m.leds++;
      if (u >= t + .75 && u < t + 1.48) m.cart = true;
    });
  } else if (moves === 'print') {
    m.print = m.print.map((_, i) => clamp(u - 1.2 - i * 1.1, 0, 1));
  } else if (moves === 'dream') {
    m.robot = along(SCAN, u);
    m.pool = ease(1, 1.4, u) * (1 - ease(SCANNED, SCANNED + .5, u));
    m.tabs = u;
  } else if (moves === 'console') m.cards = clamp(Math.floor((u - .9) / .55) + 1, 0, 4);
  return m;
}

// A critically damped spring. It keeps its speed when the goal changes, so a new chapter never makes the camera jerk.
function follow(s, goal, dt, seconds) {
  const w = 1 / seconds, n = Math.max(1, Math.ceil(dt / .008)), h = dt / n;
  for (let i = 0; i < n; i++) { s.v += (w * w * (goal - s.x) - 2 * w * s.v) * h; s.x += s.v * h; }
}

/* ------------------------------------------------------------ the drawing on the page
   place(view) -> { size: [w, h], free: [x, y, w, h] } in pixels: the stage, and the part of it the camera may fill. */
export function machine(host, { place, calm }) {
  const $ = (s) => [...host.querySelectorAll(s)];
  const svgs = $('svg'), poolSpot = $('.an-tl-pool-e')[0], canvas = $('.an-tl-gl')[0];
  const layers = $('.an-tl-layer').map((el) => ({ el, order: null, nodes: [...el.children].map((g) => ({
    el: g, piece: g.dataset.piece, part: g.dataset.part || '', mv: g.dataset.mv || '', key: +g.dataset.k, m: g.dataset.m.split(',').map(Number), shown: '',
  })) }));
  const nodes = layers.flatMap((l) => l.nodes);
  const leds = $('.an-tl-led'), prints = $('.an-tl-print'), receipts = $('.an-tl-receipt'), cards = $('.an-tl-card'), words = $('.an-tl-cardtext');
  const tabs = $('.an-tl-tab').map((el) => [el, HIT[D.stale.findIndex((c) => c[0] === el.dataset.cell)] ?? Infinity]);
  prints.forEach((p) => p.setAttribute('pathLength', '1'));

  const C = D.camera;
  const spot = ([x, y, z]) => [C.origin[0] + C.k * (x * C.cam[0] - y * C.cam[1]), C.origin[1] + C.k * ((x * C.cam[1] + y * C.cam[0]) * C.cam[2] - z * C.cam[3])];
  const holes = D.picks.map(([, x, z]) => {
    const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    p.setAttribute('class', 'an-tl-mouth an-tl-hole');
    p.setAttribute('d', 'M' + [[-2.95, -1.15], [2.95, -1.15], [2.95, 1.15], [-2.95, 1.15]].map(([a, b]) => spot([x + a, D.wallY, z + b]).map((v) => v.toFixed(1)).join(' ')).join('L') + 'Z');
    $('.an-tl-over')[0].append(p);
    return p;
  });

  const light = lightPool(canvas);
  if (light) host.setAttribute('data-gl', '');
  const flag = (el, on, name = 'data-on') => { if (el.hasAttribute(name) !== !!on) el.toggleAttribute(name, !!on); };

  let view = 'whole', room = place('whole'), clock = 0, then, frame = 0, seen = false, still = false;
  let from = ZERO, robot = ZERO, box = [0, 0, 1, 1];
  const springs = Object.fromEntries(D.pieces.map((id) => [id, { x: 0, v: 0, goal: 0, wait: 0 }]));
  const cam = ['x', 'y', 'zoom', 'px', 'py'].reduce((o, k) => ({ ...o, [k]: { x: 0, v: 0 } }), {});
  const paper = [0, 0, 0, 0];

  // Pixels for each unit of the drawing are springs of their logarithm: a zoom then reads as one even move.
  function goal() {
    const { at, box: [bw, bh] } = VIEWS[view], [x, y, w, h] = room.free;
    return { x: at[0], y: at[1], zoom: Math.log(Math.min(w / bw, h / bh)), px: x + w / 2, py: y + h / 2 };
  }
  function aim() {
    const { lit, cut = [], apart = {} } = VIEWS[view];
    let up = 0, down = 0;
    for (const id of D.stagger) {
      const s = springs[id], want = apart[id] ?? 0;
      if (want === s.goal) continue;
      s.wait = (want > s.goal ? up++ : down++) * D.spring.stagger;
      s.goal = want;
    }
    for (const n of nodes) { flag(n.el, lit && n.part === lit); flag(n.el, cut.includes(n.piece), 'data-cut'); }
    const say = CONSOLE[view];
    if (say) words.forEach((w, i) => { w.textContent = say[i]; });
  }
  function snap() {
    const g = goal();
    for (const k in cam) { cam[k].x = g[k]; cam[k].v = 0; }
    for (const id in springs) { springs[id].x = springs[id].goal; springs[id].v = 0; springs[id].wait = 0; }
  }
  function step(dt) {
    let moving = false;
    const g = goal();
    for (const k in cam) {
      follow(cam[k], g[k], dt, .23);
      if (Math.abs(g[k] - cam[k].x) > (k === 'zoom' ? 4e-5 : .02) || Math.abs(cam[k].v) > .02) moving = true;
      else { cam[k].x = g[k]; cam[k].v = 0; }
    }
    for (const id in springs) {
      const s = springs[id];
      if (s.wait > 0) { s.wait -= dt; moving = true; continue; }
      for (let i = 0; i < 4; i++) { s.v += ((s.goal - s.x) * D.spring.stiffness - s.v * D.spring.damping) * dt / 4; s.x += s.v * dt / 4; }
      if (Math.abs(s.goal - s.x) < 2e-4 && Math.abs(s.v) < 2e-4) { s.x = s.goal; s.v = 0; } else moving = true;
    }
    return moving;
  }

  function draw(dt) {
    const s = Math.exp(cam.zoom.x), [sw, sh] = room.size;
    box = [cam.x.x - cam.px.x / s, cam.y.x - cam.py.x / s, sw / s, sh / s];
    const text = box.map((v) => v.toFixed(2)).join(' ');
    for (const svg of svgs) if (svg.getAttribute('viewBox') !== text) svg.setAttribute('viewBox', text);

    const m = moment(VIEWS[view].moves, clock);
    robot = m.robot.map((v, i) => mix(from[i], v, ease(0, 1, clock)));
    let moved = false;
    for (const n of nodes) {
      const share = springs[n.piece]?.x ?? 0;
      const o = n.m.map((v) => v * share);
      if (n.mv) { if (n.mv === 'x' || n.mv === 'xz' || n.mv === 'hand') o[0] += robot[0]; if (n.mv === 'xz' || n.mv === 'hand') o[2] += robot[1]; if (n.mv === 'hand') o[1] += robot[2]; }
      n.sort = n.key + o[0] * D.V[0] + o[1] * D.V[1] + o[2] * D.V[2];
      const x = D.EX[0] * o[0] + D.EY[0] * o[1] + D.EZ[0] * o[2], y = D.EX[1] * o[0] + D.EY[1] * o[1] + D.EZ[1] * o[2];
      const t = Math.abs(x) < .005 && Math.abs(y) < .005 ? '' : `translate(${x.toFixed(2)} ${y.toFixed(2)})`;
      if (t !== n.shown) { n.shown = t; moved = true; t ? n.el.setAttribute('transform', t) : n.el.removeAttribute('transform'); }
      if (n.part === 'cart') { const v = m.cart ? '' : 'hidden'; if (n.el.style.visibility !== v) n.el.style.visibility = v; }
    }
    // Draw from back to front again when a part has moved past another one.
    if (moved || !layers[0].order) for (const l of layers) {
      const next = l.nodes.slice().sort((a, b) => a.sort - b.sort);
      if (!l.order || next.some((n, i) => n !== l.order[i])) { l.el.append(...next.map((n) => n.el)); l.order = next; }
    }

    holes.forEach((el, i) => flag(el, i < m.picks));
    leds.forEach((el, i) => flag(el, i < m.leds));
    tabs.forEach(([el, t]) => flag(el, m.tabs >= t));
    cards.forEach((el, i) => flag(el, i < m.cards));
    // The paper prints line by line. When the chapter goes, the lines run back instead of vanishing.
    prints.forEach((el, i) => {
      paper[i] = calm() ? m.print[i] : Math.max(m.print[i], paper[i] - dt * 2.5);
      const v = (1 - paper[i]).toFixed(3);
      if (el.style.strokeDashoffset !== v) el.style.strokeDashoffset = v;
      if (receipts[i]) flag(receipts[i], paper[i] === 1);
    });

    const x = D.lens[0] + robot[0], z = D.lens[2] + robot[1];
    if (light) m.pool > .002 ? light.draw(box, room.size, x, z, 11, m.pool, document.documentElement.dataset.theme === 'dark') : light.clear();
    else for (const [k, v] of Object.entries({ cx: x, cy: -z, rx: 20.9, ry: 16.5, opacity: m.pool })) poolSpot.setAttribute(k, v.toFixed(3));
    return paper.some((v, i) => v > m.print[i]);
  }

  function tick(now) {
    frame = 0;
    const dt = then === undefined ? 0 : Math.min(.05, (now - then) / 1000);
    then = now;
    if (calm()) { clock = FULL; snap(); draw(0); still = true; return; }
    clock = Math.min(FULL, clock + dt);
    const moving = step(dt), printing = draw(dt);
    still = !(moving || printing || clock < FULL);
    if (still) then = undefined; else wake();
  }
  function wake() { if (seen && !document.hidden && !frame) frame = requestAnimationFrame(tick); }
  document.addEventListener('visibilitychange', () => { then = undefined; wake(); });

  aim(); snap(); draw(0);
  return {
    show(next) {
      if (next === view) return;
      const same = VIEWS[next].moves === VIEWS[view].moves && VIEWS[next].moves === 'open';
      view = next;
      room = place(view);
      if (!same) { clock = 0; from = robot; }
      if (still) then = undefined;
      still = false;
      aim();
      wake();
    },
    seen(on) { seen = on; then = undefined; if (on) wake(); },
    fit() { room = place(view); snap(); draw(0); wake(); },
    // The lit part on the screen, in pixels of the stage. Used by the checks.
    where: () => { const g = goal(); return { x: g.px, y: g.py, zoom: Math.exp(cam.zoom.x), still, view }; },
  };
}
