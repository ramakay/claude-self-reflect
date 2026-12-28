#!/usr/bin/env node
// Draws the docs diagrams from diagram-facts.json.
//   node scripts/draw-diagrams.mjs          write the SVG files
//   node scripts/draw-diagrams.mjs --check  exit 1 when a file differs
// Every word and number a drawing shows stands in the facts file. This file
// holds only the look and the layout.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const FACTS = JSON.parse(readFileSync(path.join(here, "diagram-facts.json"), "utf8"));
const OUT = path.join(here, "..", "public", "images", "diagrams");

// ---------------------------------------------------------------- colours

const THEMES = {
  light: {
    ground: "#F0EFEB", well: "#E1DFDA", hi: "#FFFFFF", hiOp: 0.9,
    shade: "#A29D94", shadeOp: 0.42, ink: "#1B231F", quiet: "#4C4F4A",
    accentText: "#9A3A12", line: "#8B877F",
  },
  dark: {
    ground: "#262421", well: "#1B1A18", hi: "#4A4640", hiOp: 0.75,
    shade: "#080706", shadeOp: 0.75, ink: "#F0EFEB", quiet: "#C3BFB7",
    accentText: "#FF9060", line: "#857F75",
  },
};
const ACCENT = "#FE6E3E";
const ACCENT_LIT = "#FF9060";
const ON_ACCENT = "#1B231F";

const SANS = 'ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif';
const MONO = "ui-monospace, Menlo, monospace";

// ---------------------------------------------------------------- text width

// Advance widths in thousandths of an em (a sans close to Helvetica).
const WIDTH = {};
const widths = {
  222: "ijl’", 278: " !.,:;/\\[]ft|I·", 333: "()-r“”`", 389: "*\"{}",
  500: "cksvxyzJ", 556: "abdeghnopqu0123456789$#?_L", 584: "+<=>~",
  611: "FTZ", 667: "ABEKPSVXY&", 722: "CDHNRUw", 778: "GOQ", 833: "mM",
  944: "W", 191: "'", 1000: "…", 1015: "@",
};
for (const [w, chars] of Object.entries(widths)) for (const c of chars) WIDTH[c] = Number(w);

const RESERVE = 1.1;

function measure(text, size, { weight = 400, mono = false } = {}) {
  if (mono) return text.length * size * 0.61 * RESERVE;
  let sum = 0;
  for (const c of text) {
    if (!(c in WIDTH)) throw new Error(`no width for "${c}" in "${text}"`);
    sum += WIDTH[c];
  }
  return (sum / 1000) * size * (weight >= 600 ? 1.06 : 1) * RESERVE;
}

const esc = (s) =>
  String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const n = (v) => Number(v.toFixed(1));

// ---------------------------------------------------------------- scene

const overlap = (a, b, pad = 0) =>
  a.x < b.x + b.w + pad && b.x < a.x + a.w + pad && a.y < b.y + b.h + pad && b.y < a.y + a.h + pad;
const contains = (a, b, pad = 0) =>
  b.x >= a.x + pad && b.y >= a.y + pad && b.x + b.w <= a.x + a.w - pad && b.y + b.h <= a.y + a.h - pad;

class Scene {
  constructor(width, { phone = false, theme }) {
    this.W = width;
    this.phone = phone;
    this.t = THEMES[theme];
    this.minSize = phone ? 15 : 18;
    this.back = [];
    this.wires = [];
    this.front = [];
    this.boxes = [];
    this.texts = [];
    this.segments = [];
  }

  // ---- shapes

  // kind: panel (raised), well (sunk), accent (lit), line (thin outline)
  box(x, y, w, h, { kind = "panel", r = 20, dashed = false } = {}) {
    const t = this.t;
    const at = `x="${n(x)}" y="${n(y)}" width="${n(w)}" height="${n(h)}" rx="${r}"`;
    let el;
    if (kind === "panel") el = `<rect ${at} fill="${t.ground}" filter="url(#raise)"/>`;
    else if (kind === "well") el = `<rect ${at} fill="${t.well}" filter="url(#sink)"/>`;
    else if (kind === "accent") el = `<rect ${at} fill="url(#lit)" filter="url(#raise)"/>`;
    else el = `<rect ${at} fill="none" stroke="${t.line}" stroke-width="1.5"${dashed ? ' stroke-dasharray="2 7" stroke-linecap="round"' : ""}/>`;
    const box = { x, y, w, h, kind };
    for (const other of this.boxes) {
      if (!overlap(box, other, 6)) continue;
      if (contains(other, box, 6) || contains(box, other, 6)) continue;
      throw new Error(`boxes overlap: ${JSON.stringify(box)} and ${JSON.stringify(other)}`);
    }
    this.boxes.push(box);
    this.back.push(el);
    return box;
  }

  wrap(text, size, max, opts) {
    const lines = [];
    let line = "";
    for (const word of text.split(" ")) {
      if (measure(word, size, opts) > max) throw new Error(`word "${word}" does not fit ${max}`);
      const next = line ? `${line} ${word}` : word;
      if (measure(next, size, opts) > max) {
        lines.push(line);
        line = word;
      } else line = next;
    }
    lines.push(line);
    return lines;
  }

  height(lines, size) {
    return size * 1.0 + (lines - 1) * size * 1.3;
  }

  // Text whose top edge is y. Returns the bottom edge.
  text(str, x, y, o = {}) {
    const {
      size = this.phone ? 15 : 18, weight = 400, tone = "quiet", anchor = "middle",
      mono = false, max = this.W - 32, lines: most = 1,
    } = o;
    if (size < this.minSize) throw new Error(`text "${str}" is under ${this.minSize}`);
    const lines = this.wrap(str, size, max, { weight, mono });
    if (lines.length > most) throw new Error(`"${str}" needs ${lines.length} lines in ${max}, allowed ${most}`);
    const fill = { ink: this.t.ink, quiet: this.t.quiet, accent: this.t.accentText, onAccent: ON_ACCENT }[tone];
    const family = mono ? MONO : SANS;
    lines.forEach((line, i) => {
      const w = measure(line, size, { weight, mono });
      const top = y + i * size * 1.3;
      const left = anchor === "middle" ? x - w / 2 : anchor === "end" ? x - w : x;
      const box = { x: left, y: top, w, h: size, str: line };
      for (const other of this.texts)
        if (overlap(box, other, 1)) throw new Error(`texts overlap: "${line}" and "${other.str}"`);
      this.texts.push(box);
      this.front.push(
        `<text x="${n(x)}" y="${n(top + size * 0.8)}" font-family='${family}' font-size="${size}" font-weight="${weight}" fill="${fill}" text-anchor="${anchor}">${esc(line)}</text>`,
      );
    });
    return y + this.height(lines.length, size);
  }

  // A box with a label and a note, centred both ways.
  block(x, y, w, h, label, note, o = {}) {
    const {
      kind = "panel", r = 20, size = this.phone ? 17 : 21, mono = false, pad = 12,
      labelLines = 2, noteLines = 2, noteSize = this.phone ? 15 : 18,
    } = o;
    if (label && label.split(" ").length > 4) throw new Error(`label too long: ${label}`);
    if (note && note.split(" ").length > 9) throw new Error(`note too long: ${note}`);
    this.box(x, y, w, h, { kind, r });
    const max = w - pad * 2;
    const l = label ? this.wrap(label, size, max, { weight: 640, mono }).length : 0;
    const m = note ? this.wrap(note, noteSize, max, {}).length : 0;
    const gap = l && m ? (this.phone ? 6 : 8) : 0;
    const total = (l ? this.height(l, size) : 0) + gap + (m ? this.height(m, noteSize) : 0);
    if (total > h - 12) throw new Error(`"${label} / ${note}" is ${n(total)} high in ${h}`);
    let top = y + (h - total) / 2;
    const lit = kind === "accent";
    if (l)
      top = this.text(label, x + w / 2, top, { size, weight: 640, tone: lit ? "onAccent" : "ink", max, lines: labelLines, mono }) + gap;
    if (m) this.text(note, x + w / 2, top, { size: noteSize, tone: lit ? "onAccent" : "quiet", max, lines: noteLines });
  }

  // A run of straight pieces with round corners.
  wire(points, { accent = false, dashed = false, start = false, end = "chevron" } = {}) {
    const t = this.t;
    const R = 12;
    let d = `M${n(points[0][0])} ${n(points[0][1])}`;
    for (let i = 1; i < points.length; i++) {
      const [ax, ay] = points[i - 1];
      const [bx, by] = points[i];
      if (ax !== bx && ay !== by) throw new Error(`wire is not straight: ${JSON.stringify(points)}`);
      this.segments.push({ x: Math.min(ax, bx) - 1, y: Math.min(ay, by) - 1, w: Math.abs(bx - ax) + 2, h: Math.abs(by - ay) + 2 });
      const next = points[i + 1];
      if (!next) d += `L${n(bx)} ${n(by)}`;
      else {
        const into = Math.hypot(bx - ax, by - ay);
        const out = Math.hypot(next[0] - bx, next[1] - by);
        const r = Math.min(R, into / 2, out / 2);
        const p = [bx - ((bx - ax) / into) * r, by - ((by - ay) / into) * r];
        const q = [bx + ((next[0] - bx) / out) * r, by + ((next[1] - by) / out) * r];
        d += `L${n(p[0])} ${n(p[1])}Q${n(bx)} ${n(by)} ${n(q[0])} ${n(q[1])}`;
      }
    }
    const colour = accent ? ACCENT : t.line;
    const width = accent ? 3.5 : 2;
    const dash = dashed ? ' stroke-dasharray="1 8"' : "";
    const stroke = `fill="none" stroke="${colour}" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round"`;
    let el = `<path d="${d}" ${stroke}${dash}/>`;
    if (end === "chevron") {
      const [ax, ay] = points[points.length - 2];
      const [bx, by] = points[points.length - 1];
      const len = Math.hypot(bx - ax, by - ay);
      const [ux, uy] = [(bx - ax) / len, (by - ay) / len];
      const s = 6;
      el += `<path d="M${n(bx - ux * s - uy * s)} ${n(by - uy * s + ux * s)}L${n(bx)} ${n(by)}L${n(bx - ux * s + uy * s)} ${n(by - uy * s - ux * s)}" ${stroke}/>`;
    }
    if (start) el += `<circle cx="${n(points[0][0])}" cy="${n(points[0][1])}" r="${accent ? 4.5 : 3.5}" fill="${colour}"/>`;
    // The accent path lies on top of the quiet ones.
    if (accent) this.wires.push(el);
    else this.wires.unshift(el);
  }

  dot(x, y, r, { accent = false, hollow = false } = {}) {
    this.front.push(
      hollow
        ? `<circle cx="${n(x)}" cy="${n(y)}" r="${r}" fill="${this.t.ground}" stroke="${this.t.line}" stroke-width="2"/>`
        : `<circle cx="${n(x)}" cy="${n(y)}" r="${r}" fill="${accent ? ACCENT : this.t.quiet}"/>`,
    );
  }

  // A thin rule between table rows.
  rule(x1, x2, y) {
    this.back.push(`<path d="M${n(x1)} ${n(y)}H${n(x2)}" stroke="${this.t.line}" stroke-opacity=".35" stroke-width="1"/>`);
  }

  svg(H, meta, id) {
    const W = this.W;
    if (!this.phone && (W !== 960 || H > 900)) throw new Error(`${id}: wide canvas is ${W}x${H}`);
    const canvas = { x: 0, y: 0, w: W, h: H };
    for (const b of this.boxes) if (!contains(canvas, b, 14)) throw new Error(`${id}: box leaves the canvas ${JSON.stringify(b)}`);
    for (const x of this.texts) if (!contains(canvas, x, 8)) throw new Error(`${id}: text leaves the canvas "${x.str}"`);
    for (const x of this.texts) {
      for (const s of this.segments)
        if (overlap(x, s, 3)) throw new Error(`${id}: a wire crosses "${x.str}"`);
      for (const b of this.boxes)
        if (overlap(x, b) && !contains(b, x, 2)) throw new Error(`${id}: "${x.str}" touches the edge of a box`);
    }
    const t = this.t;
    const region = `filterUnits="userSpaceOnUse" x="0" y="0" width="${W}" height="${H}" color-interpolation-filters="sRGB"`;
    const drop = (dx, blur, colour, op) =>
      `<feDropShadow in="SourceGraphic" dx="${dx}" dy="${dx}" stdDeviation="${blur}" flood-color="${colour}" flood-opacity="${op}"/>`;
    const k = this.phone ? 4 : 5;
    const inner = (name, d, colour, op) =>
      `<feFlood flood-color="${colour}" flood-opacity="${op}"/><feComposite in2="SourceAlpha" operator="out"/>` +
      `<feOffset dx="${d}" dy="${d}"/><feGaussianBlur stdDeviation="${Math.abs(d)}"/><feComposite in2="SourceAlpha" operator="in" result="${name}"/>`;
    const defs =
      `<filter id="raise" ${region}>` +
      drop(k, k + 1, t.shade, t.shadeOp).replace("/>", ' result="a"/>') +
      drop(-k, k, t.hi, t.hiOp).replace("/>", ' result="b"/>') +
      `<feMerge><feMergeNode in="b"/><feMergeNode in="a"/><feMergeNode in="SourceGraphic"/></feMerge></filter>` +
      `<filter id="sink" ${region}>` +
      inner("a", 4, t.shade, t.shadeOp + 0.1) +
      inner("b", -4, t.hi, t.hiOp) +
      `<feMerge><feMergeNode in="SourceGraphic"/><feMergeNode in="a"/><feMergeNode in="b"/></feMerge></filter>` +
      `<linearGradient id="lit" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${ACCENT_LIT}"/><stop offset="1" stop-color="${ACCENT}"/></linearGradient>`;
    return (
      `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-labelledby="t d">\n` +
      `<title id="t">${esc(meta.title.text)}</title>\n<desc id="d">${esc(meta.desc.text)}</desc>\n` +
      `<defs>${defs}</defs>\n${[...this.back, ...this.wires, ...this.front].join("\n")}\n</svg>\n`
    );
  }
}

// ---------------------------------------------------------------- drawings
// Each returns the canvas height. F is the drawing's part of the facts.

const T = (F, key) => F[key].text;

const DRAW = {};

DRAW.system = {
  wide(s, F) {
    const agents = ["claude", "codex", "agy"];
    const col = [56, 292, 528];
    const cw = 212;

    // Outside the machine.
    s.text(T(F, "outside"), 40, 22, { anchor: "start", weight: 640 });
    s.block(56, 56, 652, 90, T(F, "model"), T(F, "modelNote"));
    s.block(732, 56, 204, 90, null, null);
    s.text(T(F, "download"), 834, 74, { size: 20, weight: 640, tone: "ink", max: 190 });
    s.text(T(F, "hf"), 834, 108, { max: 190 });

    // The machine.
    s.box(24, 190, 912, 686, { kind: "line", r: 26 });
    s.text(T(F, "machine"), 48, 204, { anchor: "start", size: 20, weight: 640, tone: "ink" });

    agents.forEach((a, i) => {
      s.block(col[i], 250, cw, 82, T(F, a), T(F, "agentNote"));
      s.wire([[col[i] + cw - 44, 250], [col[i] + cw - 44, 146]], { dashed: true, start: true });
    });

    // Transcripts go in, answers come out.
    const binY = 414;
    agents.forEach((a, i) => {
      const x = col[i] + cw / 2;
      s.wire([[x - 58, 332], [x - 58, binY - 6]], { start: true });
      s.wire([[x + 58, binY], [x + 58, 340]], { accent: true, start: true });
    });
    s.text(T(F, "in"), col[0] + cw / 2 - 46, 364, { anchor: "start", max: 110 });
    s.text(T(F, "out"), col[1] + cw / 2 + 46, 364, { anchor: "end", tone: "accent", weight: 640, max: 100 });

    // The download, into the binary.
    s.wire([[834, 146], [834, binY - 6]], { dashed: true, start: true });

    s.box(44, binY, 872, 278, { kind: "well", r: 26 });
    s.text(T(F, "binary"), 72, binY + 22, { anchor: "start", size: 22, weight: 700, tone: "ink", mono: true });
    s.text(T(F, "binaryNote"), 232, binY + 24, { anchor: "start" });
    const cells = [
      ["import", "parts", "chunks", "git"],
      ["server", "hooks", "companion", "bridge"],
    ];
    cells.forEach((row, r) =>
      row.forEach((k, i) => {
        s.block(68 + i * 210, binY + 68 + r * 100, 194, 82, T(F, k), T(F, `${k}Note`), {
          kind: k === "server" ? "accent" : "panel", r: 18, size: 20, pad: 6, noteLines: 1, labelLines: 1,
        });
      }),
    );

    // Store.
    s.wire([[480, 724], [480, 697]], { accent: true, start: true });
    s.box(150, 724, 660, 128, { kind: "panel", r: 24 });
    s.text(T(F, "store"), 480, 742, { size: 22, weight: 640, tone: "ink" });
    ["db", "idx", "copies"].forEach((k, i) =>
      s.block(170 + i * 210, 782, 200, 52, null, T(F, k), { kind: "well", r: 18, pad: 6, noteLines: 1 }),
    );
    return 896;
  },

  phone(s, F) {
    s.text(T(F, "outside"), 20, 18, { anchor: "start", weight: 640 });
    s.block(20, 48, 320, 70, T(F, "download"), T(F, "downloadNote"));
    s.block(20, 136, 288, 74, T(F, "model"), T(F, "modelNote"));

    // Machine outline. The download wire runs down its right margin.
    s.box(14, 244, 332, 832, { kind: "line", r: 26 });
    s.text(T(F, "machine"), 32, 260, { anchor: "start", size: 17, weight: 640, tone: "ink" });

    // The three agents stand together: one way in, one way out.
    s.box(26, 292, 284, 90, { r: 22 });
    [["claude", 38, 112], ["codex", 156, 70], ["agy", 232, 66]].forEach(([a, x, w]) => {
      s.block(x, 304, w, 66, T(F, a), null, { kind: "well", size: 16, pad: 3, r: 18 });
    });
    s.wire([[176, 292], [176, 216]], { dashed: true, start: true });

    s.wire([[70, 382], [70, 438]], { start: true });
    s.wire([[266, 444], [266, 390]], { accent: true, start: true });
    s.text(T(F, "in"), 82, 400, { anchor: "start", max: 90 });
    s.text(T(F, "out"), 254, 400, { anchor: "end", tone: "accent", weight: 640, max: 90 });

    s.box(24, 444, 304, 444, { kind: "well", r: 24 });
    s.text(T(F, "binary"), 176, 462, { size: 19, weight: 700, tone: "ink", mono: true });
    s.text(T(F, "binaryNote"), 176, 490, {});
    const keys = ["import", "parts", "chunks", "git", "server", "hooks", "companion", "bridge"];
    keys.forEach((k, i) => {
      s.block(36 + (i % 2) * 146, 524 + Math.floor(i / 2) * 90, 134, 76, T(F, k), T(F, `${k}Note`), {
        kind: k === "server" ? "accent" : "panel", r: 18, size: 16, pad: 3, labelLines: 2, noteLines: 2,
      });
    });

    s.wire([[322, 118], [322, 438]], { dashed: true, start: true });

    s.wire([[176, 918], [176, 893]], { accent: true, start: true });
    s.box(30, 918, 300, 138, { r: 22 });
    s.text(T(F, "store"), 180, 934, { size: 17, weight: 640, tone: "ink" });
    ["db", "idx", "copies"].forEach((k, i) => s.text(T(F, k), 180, 966 + i * 27, {}));
    return 1096;
  },
};

DRAW.question = {
  kinds: ["text", "thinking", "call", "result"],

  wide(s, F) {
    s.box(300, 24, 360, 92);
    s.text(T(F, "question"), 480, 42, { size: 22, weight: 640, tone: "ink" });
    s.text(T(F, "tool"), 480, 78, { mono: true });

    // Side branch.
    s.box(716, 34, 220, 72, { kind: "well" });
    s.text(T(F, "notReady"), 826, 46, { size: 20, weight: 640, tone: "ink", max: 204 });
    s.text(T(F, "earlier"), 826, 76, { max: 204 });
    s.wire([[660, 70], [710, 70]], { dashed: true });

    const x = [24, 256, 488, 720];
    const cw = 216;
    this.kinds.forEach((k, i) => {
      const cx = x[i] + cw / 2;
      s.wire([[480, 116], [480, 142], [cx, 142], [cx, 170]], { accent: true });
      s.box(x[i], 176, cw, 238, { r: 22 });
      s.text(T(F, k), cx, 196, { size: 21, weight: 640, tone: "ink", max: cw - 20 });
      s.text(T(F, `${k}Note`), cx, 226, { max: cw - 16 });
      s.block(x[i] + 18, 262, cw - 36, 44, null, T(F, "byWords"), { kind: "well", r: 18, noteLines: 1 });
      s.block(x[i] + 18, 316, cw - 36, 44, null, T(F, "byMeaning"), { kind: "well", r: 18, noteLines: 1 });
      s.text(T(F, "join"), cx, 378, { max: cw - 16 });
      s.wire([[cx, 414], [cx, 458], [132, 458], [132, 496]], { accent: true, end: i ? "none" : "chevron" });
    });

    const bx = [24, 262, 500, 738];
    const bw = 198;
    [["pool", "panel"], ["rerank", "panel"], ["results", "panel"], ["page", "accent"]].forEach(([k, kind], i) => {
      s.block(bx[i], 502, bw, 126, T(F, k), T(F, `${k}Note`), { kind, size: 22 });
      if (i) s.wire([[bx[i - 1] + bw, 565], [bx[i] - 4, 565]], { accent: true });
    });
    return 652;
  },

  phone(s, F) {
    s.box(20, 20, 320, 74, {});
    s.text(T(F, "question"), 180, 34, { size: 18, weight: 640, tone: "ink" });
    s.text(T(F, "tool"), 180, 64, { mono: true });

    s.box(70, 124, 270, 68, { kind: "well" });
    s.text(T(F, "notReady"), 205, 136, { size: 16, weight: 640, tone: "ink" });
    s.text(T(F, "earlier"), 205, 162, { max: 250 });
    s.wire([[205, 94], [205, 118]], { dashed: true });

    // One column, fed from a rail on the left.
    this.kinds.forEach((k, i) => {
      const y = 222 + i * 144;
      s.box(48, y, 296, 128, { r: 20 });
      s.text(T(F, k), 62, y + 14, { anchor: "start", size: 17, weight: 640, tone: "ink" });
      s.text(T(F, `${k}Note`), 62, y + 40, { anchor: "start" });
      s.block(60, y + 66, 132, 36, null, T(F, "byWords"), { kind: "well", r: 18, noteLines: 1 });
      s.block(200, y + 66, 132, 36, null, T(F, "byMeaning"), { kind: "well", r: 18, noteLines: 1 });
      s.text(T(F, "join"), 330, y + 15, { anchor: "end" });
      s.wire([[24, y + 84], [46, y + 84]], { accent: true, end: "none" });
    });
    // The main path: down the left rail, past every kind, into the pool.
    s.wire([[40, 94], [40, 108], [24, 108], [24, 808], [180, 808], [180, 832]], { accent: true });

    const chain = [["pool", "panel"], ["rerank", "panel"], ["results", "panel"], ["page", "accent"]];
    chain.forEach(([k, kind], i) => {
      const y = 838 + i * 108;
      s.block(40, y, 280, 82, T(F, k), T(F, `${k}Note`), { kind, size: 18 });
      if (i) s.wire([[180, y - 26], [180, y - 4]], { accent: true });
    });
    return 1268;
  },
};

DRAW.network = {
  groups: [["onceHead", "once", "stop"], ["onHead", "on", "stop"], ["offHead", "off", "start"]],

  wide(s, F) {
    s.text(T(F, "colWhat"), 48, 16, { anchor: "start" });
    s.text(T(F, "colTo"), 366, 16, { anchor: "start" });
    s.text(T(F, "colStop"), 626, 16, { anchor: "start" });
    let y = 50;
    for (const [head, key, verb] of this.groups) {
      const rows = F[key];
      const h = 52 + rows.length * 35 + 6;
      s.box(24, y, 912, h, { r: 22 });
      s.text(T(F, head), 48, y + 18, { anchor: "start", size: 21, weight: 640, tone: head === "onHead" ? "accent" : "ink" });
      s.text(T(F, verb), 626, y + 20, { anchor: "start" });
      let ry = y + 52;
      for (const row of rows) {
        s.rule(48, 912, ry);
        const [what, to, sw] = row.text;
        s.text(what, 48, ry + 9, { anchor: "start", tone: "ink", size: 18, max: 306 });
        s.text(to, 366, ry + 9, { anchor: "start", max: 250 });
        s.text(sw, 626, ry + 9, { anchor: "start", tone: "ink", mono: /[_=]|^companion /.test(sw), max: 292 });
        ry += 35;
      }
      y += h + 22;
    }
    return y + 2;
  },

  phone(s, F) {
    let y = 20;
    for (const [head, key, verb] of this.groups) {
      const rows = F[key];
      const h = 54 + rows.length * 76;
      s.box(16, y, 328, h, { r: 22 });
      s.text(T(F, head), 32, y + 18, { anchor: "start", size: 18, weight: 640, tone: head === "onHead" ? "accent" : "ink" });
      s.text(T(F, verb), 328, y + 20, { anchor: "end" });
      let ry = y + 52;
      for (const row of rows) {
        s.rule(32, 328, ry);
        const [what, to, sw] = row.text;
        s.text(what, 32, ry + 10, { anchor: "start", tone: "ink", size: 16, weight: 640, max: 300 });
        s.text(to, 32, ry + 32, { anchor: "start", max: 300 });
        s.text(sw, 32, ry + 53, { anchor: "start", tone: "ink", mono: /[_=]|^companion /.test(sw), max: 300 });
        ry += 76;
      }
      y += h + 20;
    }
    return y + 2;
  },
};

DRAW.transcript = {
  wide(s, F) {
    s.text(T(F, "now"), 40, 20, { anchor: "start", size: 21, weight: 640, tone: "ink" });
    s.block(40, 62, 240, 118, T(F, "live"), T(F, "liveNote"));
    s.box(360, 62, 300, 144, { r: 22 });
    s.text(T(F, "copy"), 510, 80, { size: 21, weight: 640, tone: "ink" });
    let y = s.text(T(F, "copyNote"), 510, 114, { max: 280, lines: 2 });
    s.text(T(F, "copyNote2"), 510, y + 8, { max: 280, lines: 2 });
    s.wire([[280, 121], [354, 121]], { accent: true, start: true });

    s.block(736, 54, 184, 68, T(F, "parts"), null, { size: 20 });
    s.block(736, 146, 184, 68, T(F, "chunks"), null, { size: 20 });
    s.wire([[240, 62], [240, 38], [700, 38], [700, 88], [730, 88]], { start: true });
    s.wire([[700, 88], [700, 180], [730, 180]]);

    // Later.
    s.text(T(F, "later"), 40, 274, { anchor: "start", size: 21, weight: 640, tone: "ink" });
    s.box(40, 316, 240, 118, { kind: "line", dashed: true });
    s.text(T(F, "gone"), 160, 340, { size: 21, weight: 640, max: 220 });
    s.text(T(F, "goneNote"), 160, 372, { max: 220, lines: 2 });
    s.block(360, 316, 300, 118, T(F, "kept"), null, { kind: "well" });
    s.wire([[510, 206], [510, 310]], { accent: true });
    s.box(736, 316, 184, 118, { kind: "accent" });
    s.text(T(F, "read"), 828, 342, { size: 20, weight: 640, tone: "onAccent", max: 170, lines: 2 });
    s.text(T(F, "readTool"), 828, 396, { tone: "onAccent", mono: true, max: 176 });
    s.wire([[660, 375], [730, 375]], { accent: true });

    // What a copy holds.
    s.text(T(F, "holds"), 40, 470, { anchor: "start", size: 20, weight: 640, tone: "ink" });
    s.block(40, 508, 430, 92, T(F, "fullHead"), T(F, "full"), { kind: "well", size: 20 });
    s.block(490, 508, 430, 92, T(F, "trimHead"), T(F, "trim"), { kind: "well", size: 20 });
    return 624;
  },

  phone(s, F) {
    s.text(T(F, "now"), 20, 18, { anchor: "start", size: 18, weight: 640, tone: "ink" });
    s.block(60, 52, 260, 76, T(F, "live"), T(F, "liveNote"));
    s.wire([[190, 128], [190, 158]], { accent: true, start: true });
    s.box(60, 164, 260, 112, { r: 22 });
    s.text(T(F, "copy"), 190, 180, { size: 17, weight: 640, tone: "ink" });
    const y = s.text(T(F, "copyNote"), 190, 208, { max: 244, lines: 2 });
    s.text(T(F, "copyNote2"), 190, y + 6, { max: 244, lines: 2 });
    s.block(60, 320, 124, 60, T(F, "parts"), null, { size: 16, pad: 6 });
    s.block(196, 320, 124, 60, T(F, "chunks"), null, { size: 16, pad: 6 });
    s.wire([[60, 90], [28, 90], [28, 302], [122, 302], [122, 314]], { start: true });
    s.wire([[122, 302], [258, 302], [258, 314]]);

    s.text(T(F, "later"), 20, 408, { anchor: "start", size: 18, weight: 640, tone: "ink" });
    s.box(60, 442, 260, 76, { kind: "line", dashed: true });
    s.text(T(F, "gone"), 190, 455, { size: 17, weight: 640 });
    s.text(T(F, "goneNote"), 190, 484, { max: 250 });
    s.block(60, 548, 260, 62, T(F, "kept"), null, { kind: "well" });
    s.wire([[320, 225], [340, 225], [340, 579], [326, 579]], { accent: true });
    s.wire([[190, 610], [190, 642]], { accent: true });
    s.box(60, 648, 260, 80, { kind: "accent" });
    s.text(T(F, "read"), 190, 664, { size: 18, weight: 640, tone: "onAccent" });
    s.text(T(F, "readTool"), 190, 696, { tone: "onAccent", mono: true });

    s.text(T(F, "holds"), 20, 756, { anchor: "start", size: 17, weight: 640, tone: "ink" });
    s.block(20, 790, 320, 72, T(F, "fullHead"), T(F, "full"), { kind: "well" });
    s.block(20, 876, 320, 92, T(F, "trimHead"), T(F, "trim"), { kind: "well" });
    return 990;
  },
};

DRAW["edit-check"] = {
  wide(s, F) {
    const x = [24, 344, 664];
    const w = 272;
    s.box(x[0], 40, w, 160, {});
    s.text(T(F, "edit"), 160, 60, { size: 21, weight: 640, tone: "ink" });
    s.text(T(F, "editNote"), 160, 92, { max: 250 });
    s.block(x[0] + 56, 134, w - 112, 46, null, null, { kind: "well", r: 18 });
    s.text(T(F, "code"), 160, 148, { mono: true, tone: "ink" });
    s.block(x[1], 40, w, 160, T(F, "commit"), T(F, "commitNote"));
    s.block(x[2], 40, w, 160, T(F, "compare"), T(F, "compareNote"));
    s.wire([[296, 120], [338, 120]], { accent: true });
    s.wire([[616, 120], [658, 120]], { accent: true });

    // The marks.
    s.wire([[800, 200], [800, 234], [480, 234], [480, 272]], { accent: true });
    s.box(196, 278, 568, 168, { r: 24 });
    s.text(T(F, "markHead"), 480, 298, { size: 21, weight: 640, tone: "ink" });
    [["evolved", 216], ["stale", 486]].forEach(([k, bx]) => {
      s.box(bx, 338, 258, 88, { kind: "well", r: 18 });
      s.text(T(F, k), bx + 129, 354, { mono: true, size: 20, weight: 700, tone: "accent" });
      s.text(T(F, `${k}Note`), bx + 129, 390, {});
    });

    s.block(196, 508, 344, 104, T(F, "lift"), T(F, "liftNote"));
    s.wire([[368, 446], [368, 502]], { accent: true });
    s.block(580, 508, 184, 104, T(F, "unsure"), T(F, "unsureNote"), { kind: "well" });
    s.wire([[920, 200], [920, 560], [770, 560]], { dashed: true });
    return 644;
  },

  phone(s, F) {
    s.box(40, 20, 280, 148, {});
    s.text(T(F, "edit"), 180, 36, { size: 17, weight: 640, tone: "ink" });
    s.text(T(F, "editNote"), 180, 64, { max: 264 });
    s.box(100, 100, 160, 46, { kind: "well", r: 18 });
    s.text(T(F, "code"), 180, 115, { mono: true, tone: "ink" });
    s.block(40, 200, 280, 82, T(F, "commit"), T(F, "commitNote"));
    s.block(40, 314, 280, 82, T(F, "compare"), T(F, "compareNote"));
    s.wire([[180, 168], [180, 194]], { accent: true });
    s.wire([[180, 282], [180, 308]], { accent: true });
    s.wire([[180, 396], [180, 424]], { accent: true });

    s.box(40, 430, 280, 214, { r: 22 });
    s.text(T(F, "markHead"), 180, 446, { size: 17, weight: 640, tone: "ink" });
    [["evolved", 478], ["stale", 558]].forEach(([k, y]) => {
      s.box(58, y, 244, 68, { kind: "well", r: 18 });
      s.text(T(F, k), 180, y + 12, { mono: true, size: 17, weight: 700, tone: "accent" });
      s.text(T(F, `${k}Note`), 180, y + 40, {});
    });
    s.wire([[180, 644], [180, 672]], { accent: true });
    s.block(40, 678, 280, 82, T(F, "lift"), T(F, "liftNote"));
    s.block(40, 792, 280, 72, T(F, "unsure"), T(F, "unsureNote"), { kind: "well" });
    s.wire([[320, 355], [342, 355], [342, 828], [326, 828]], { dashed: true });
    return 888;
  },
};

DRAW.bridge = {
  wide(s, F) {
    s.box(24, 24, 912, 572, { kind: "well", r: 26 });
    s.text(T(F, "room"), 52, 44, { anchor: "start", size: 22, weight: 640, tone: "ink" });

    s.box(330, 90, 300, 112, {});
    s.text(T(F, "lead"), 480, 106, { size: 21, weight: 640, tone: "accent" });
    s.text(T(F, "leadAgent"), 480, 138, { tone: "ink", size: 20 });
    s.text(T(F, "leadNote"), 480, 170, { max: 284 });

    s.block(52, 290, 180, 112, T(F, "a"), T(F, "member"), { size: 22 });
    s.block(728, 290, 180, 112, T(F, "b"), T(F, "member"), { size: 22 });
    s.wire([[330, 146], [142, 146], [142, 290]], { end: "none" });
    s.wire([[630, 146], [818, 146], [818, 290]], { end: "none" });

    s.block(316, 284, 260, 124, T(F, "kept"), T(F, "keptNote"), { size: 20 });
    s.wire([[232, 346], [310, 346]], { accent: true, start: true });
    s.wire([[576, 346], [722, 346]], { accent: true });
    s.text(T(F, "note"), 272, 312, { tone: "accent", weight: 640, max: 80 });
    s.text(T(F, "next"), 650, 312, { tone: "accent", weight: 640, max: 130 });
    s.text(T(F, "nextNote"), 650, 362, { max: 130 });

    s.block(52, 456, 300, 112, T(F, "kinds"), T(F, "noteKind"), { kind: "well", size: 20 });
    s.box(688, 456, 220, 112, { kind: "accent" });
    s.text(T(F, "pull"), 798, 478, { mono: true, weight: 700, tone: "onAccent", max: 210 });
    s.text(T(F, "pullNote"), 798, 512, { tone: "onAccent", max: 196, lines: 2 });
    s.wire([[818, 402], [818, 450]], { accent: true });
    return 620;
  },

  phone(s, F) {
    s.box(14, 14, 332, 810, { kind: "well", r: 24 });
    s.text(T(F, "room"), 180, 32, { size: 18, weight: 640, tone: "ink" });
    s.box(40, 70, 280, 98, {});
    s.text(T(F, "lead"), 180, 84, { size: 17, weight: 640, tone: "accent" });
    s.text(T(F, "leadAgent"), 180, 112, { tone: "ink", size: 17 });
    s.text(T(F, "leadNote"), 180, 140, { max: 266 });

    s.block(40, 204, 134, 74, T(F, "a"), T(F, "member"));
    s.block(186, 204, 134, 74, T(F, "b"), T(F, "member"));
    s.wire([[107, 204], [107, 186], [253, 186], [253, 204]], { end: "none" });
    s.wire([[180, 168], [180, 186]], { end: "none" });

    // Codex sends; agy gets.
    s.text(T(F, "note"), 119, 296, { anchor: "start", tone: "accent", weight: 640, max: 80 });
    s.wire([[107, 278], [107, 330]], { accent: true, start: true });
    s.block(40, 336, 280, 88, T(F, "kept"), T(F, "keptNote"));
    s.wire([[180, 424], [180, 450]], { accent: true });
    s.block(40, 456, 280, 80, T(F, "next"), T(F, "nextNotePhone"));
    s.wire([[180, 536], [180, 562]], { accent: true });
    s.box(40, 568, 280, 86, { kind: "accent" });
    s.text(T(F, "pull"), 180, 584, { mono: true, weight: 700, tone: "onAccent", size: 17 });
    s.text(T(F, "pullNote"), 180, 618, { tone: "onAccent", max: 264 });
    s.block(40, 690, 280, 106, T(F, "kinds"), T(F, "noteKind"));
    return 840;
  },
};

DRAW.hooks = {
  wide(s, F) {
    const rows = F.rows;
    s.text(T(F, "codexCol"), 802, 20, { tone: "ink", weight: 640 });
    s.text(T(F, "agyCol"), 888, 20, { tone: "ink", weight: 640 });
    s.text(T(F, "optin"), 845, 48, {});
    const top = 82;
    const step = 82;
    s.box(744, top - 4, 184, rows.length * step, { kind: "well", r: 24 });
    const cy = (i) => top + i * step + 37;
    // Time runs down.
    s.wire([[38, cy(0) - 26], [38, cy(rows.length - 1) + 26]]);
    rows.forEach((row, i) => {
      const [event, cmd, what] = row.text;
      const y = top + i * step;
      s.box(70, y, 650, 66, { r: 18 });
      const same = i && rows[i - 1].text[0] === event;
      if (!same) s.text(event, 92, y + 13, { anchor: "start", size: 20, weight: 640, tone: "ink", max: 220 });
      s.text(cmd, 92, y + (same ? 24 : 39), { anchor: "start", mono: true, max: 220 });
      s.text(what, 344, y + 24, { anchor: "start", tone: "ink", max: 364 });
      s.dot(38, cy(i), row.into ? 9 : 6, row.into ? { accent: true } : { hollow: true });
      for (const [on, x] of [[row.codex, 802], [row.agy, 888]]) if (on) s.dot(x, cy(i) - 4, 7);
    });
    const end = top + rows.length * step;
    s.dot(82, end + 24, 9, { accent: true });
    s.text(T(F, "legend"), 102, end + 15, { anchor: "start" });
    s.dot(470, end + 24, 7);
    s.text(T(F, "legendOpt"), 488, end + 15, { anchor: "start" });
    return end + 52;
  },

  phone(s, F) {
    const rows = F.rows;
    const step = 116;
    const top = 20;
    const cy = (i) => top + i * step + 50;
    s.wire([[24, cy(0)], [24, cy(rows.length - 1)]], { end: "none" });
    rows.forEach((row, i) => {
      const [event, cmd, what] = row.text;
      const y = top + i * step;
      s.box(46, y, 298, 100, { r: 18 });
      s.text(event, 60, y + 13, { anchor: "start", size: 17, weight: 640, tone: "ink", max: 270 });
      s.text(cmd, 60, y + 39, { anchor: "start", mono: true, max: 190 });
      s.text(what, 60, y + 68, { anchor: "start", tone: "ink", max: 274 });
      const tags = [row.codex && T(F, "codexCol"), row.agy && T(F, "agyCol")].filter(Boolean).join(" · ");
      if (tags) s.text(tags, 330, y + 39, { anchor: "end" });
      s.dot(24, cy(i), row.into ? 8 : 5.5, row.into ? { accent: true } : { hollow: true });
    });
    const end = top + rows.length * step;
    s.dot(26, end + 14, 8, { accent: true });
    s.text(T(F, "legend"), 46, end + 6, { anchor: "start" });
    s.text(`${T(F, "codexCol")}, ${T(F, "agyCol")}: ${T(F, "optin")}`, 46, end + 34, { anchor: "start" });
    return end + 64;
  },
};

// The group counts must add up to the number the drawing states.
function folderCount(F) {
  const all = F.groups.flatMap((g) => g.folders);
  const said = parseInt(F.rootNote.text, 10);
  if (all.length !== said || new Set(all).size !== said)
    throw new Error(`modules: ${all.length} folders listed, ${said} stated`);
}

DRAW.modules = {
  wide(s, F) {
    folderCount(F);
    s.block(300, 20, 360, 84, T(F, "root"), T(F, "rootNote"), { mono: true, size: 20 });
    let y = 130;
    for (const g of F.groups) {
      const [name, note] = g.text;
      // folder chips, wrapped into the well
      const chips = [];
      let x = 0;
      let line = 0;
      for (const f of g.folders) {
        const w = measure(f, 18, { mono: true }) + 24;
        if (x + w > 504) {
          x = 0;
          line++;
        }
        chips.push({ f, x, line, w });
        x += w + 10;
      }
      const h = line ? 104 : 66;
      s.box(24, y, 912, h, { r: 20 });
      s.text(name, 46, y + h / 2 - 11, { anchor: "start", size: 22, weight: 640, tone: "ink", max: 90 });
      s.text(note, 144, y + h / 2 - (measure(note, 18) > 232 ? 21 : 9), { anchor: "start", max: 232, lines: 2 });
      for (const c of chips) {
        const cy = y + 15 + c.line * 40;
        s.box(400 + c.x, cy, c.w, line ? 34 : 36, { kind: "well", r: 18 });
        s.text(c.f, 400 + c.x + c.w / 2, cy + (line ? 8 : 9), { mono: true, tone: "ink" });
      }
      y += h + 14;
    }
    return y + 4;
  },

  phone(s, F) {
    folderCount(F);
    s.block(40, 18, 280, 72, T(F, "root"), T(F, "rootNote"), { mono: true });
    let y = 116;
    for (const g of F.groups) {
      const [name, note] = g.text;
      const chips = [];
      let x = 0;
      let line = 0;
      for (const f of g.folders) {
        const w = measure(f, 15, { mono: true }) + 18;
        if (x + w > 292) {
          x = 0;
          line++;
        }
        chips.push({ f, x, line, w });
        x += w + 9;
      }
      const noteLines = s.wrap(note, 15, 292, {}).length;
      const chipTop = 46 + noteLines * 20 + 6;
      const h = chipTop + (line + 1) * 40 + 6;
      s.box(16, y, 328, h, { r: 20 });
      s.text(name, 32, y + 16, { anchor: "start", size: 18, weight: 640, tone: "ink" });
      s.text(note, 32, y + 44, { anchor: "start", max: 292, lines: 2 });
      for (const c of chips) {
        const cy = y + chipTop + c.line * 40;
        s.box(32 + c.x, cy, c.w, 34, { kind: "well", r: 18 });
        s.text(c.f, 32 + c.x + c.w / 2, cy + 8, { mono: true, tone: "ink" });
      }
      y += h + 14;
    }
    return y + 6;
  },
};

// ---------------------------------------------------------------- output

const check = process.argv.includes("--check");
const files = [];
for (const [name, drawing] of Object.entries(DRAW)) {
  const F = FACTS[name];
  if (!F) throw new Error(`no facts for ${name}`);
  for (const phone of [false, true])
    for (const theme of ["light", "dark"]) {
      const scene = new Scene(phone ? 360 : 960, { phone, theme });
      const file = `${name}${phone ? "-phone" : ""}-${theme}.svg`;
      let svg;
      try {
        const height = drawing[phone ? "phone" : "wide"](scene, F);
        svg = scene.svg(height, F, name);
      } catch (e) {
        throw new Error(`${file}: ${e.message}`);
      }
      files.push([file, svg]);
    }
}

if (check) {
  const bad = files.filter(([file, svg]) => {
    try {
      return readFileSync(path.join(OUT, file), "utf8") !== svg;
    } catch {
      return true;
    }
  });
  for (const [file] of bad) console.error(`differs: ${file}`);
  console.log(`${files.length - bad.length}/${files.length} drawings match`);
  process.exit(bad.length ? 1 : 0);
} else {
  mkdirSync(OUT, { recursive: true });
  for (const [file, svg] of files) writeFileSync(path.join(OUT, file), svg);
  console.log(`wrote ${files.length} files`);
}
