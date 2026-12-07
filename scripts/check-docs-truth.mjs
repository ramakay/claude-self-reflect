#!/usr/bin/env node

/**
 * Verifies that README.md names every non-excluded card drawn by the companion pane,
 * mirroring `readme_names_every_card_the_pane_draws` in `csr-engine/tests/docs_truth.rs`
 * without requiring Cargo.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");

const INSTRUMENT_PATH = path.join(
  REPO_ROOT,
  "csr-engine/src/companion/render/instrument.rs",
);
const RENDER_DIR = path.join(REPO_ROOT, "csr-engine/src/companion/render");
const SAME_PAGE_PATH = path.join(
  REPO_ROOT,
  "csr-engine/src/companion/same_page.rs",
);

// Region names that are layout parts, not cards a person sees.
const NOT_CARDS = new Set([
  "header",
  "hero",
  "stack",
  "figure facts",
  "notice",
  "agents",
  "help",
]);

function parseArgs(argv) {
  let readmeArg = "README.md";
  let seenReadme = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--readme") {
      if (i + 1 >= argv.length) {
        throw new Error("--readme requires a file path argument");
      }
      readmeArg = argv[i + 1];
      seenReadme = true;
      i += 1;
    } else if (arg.startsWith("--readme=")) {
      readmeArg = arg.slice("--readme=".length);
      if (!readmeArg) {
        throw new Error("--readme= requires a non-empty file path");
      }
      seenReadme = true;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  const readmePath = seenReadme
    ? path.resolve(process.cwd(), readmeArg)
    : path.join(REPO_ROOT, "README.md");

  return { readmeArg, readmePath };
}

/**
 * Strip Rust `//` and block comments while preserving string literals.
 */
function stripRustComments(src) {
  let out = "";
  let i = 0;
  let blockDepth = 0;
  let inString = false;

  while (i < src.length) {
    const ch = src[i];
    const next = src[i + 1];

    if (inString) {
      out += ch;
      if (ch === "\\") {
        if (i + 1 < src.length) {
          out += src[i + 1];
          i += 2;
          continue;
        }
      } else if (ch === '"') {
        inString = false;
      }
      i += 1;
      continue;
    }

    if (blockDepth > 0) {
      if (ch === "/" && next === "*") {
        blockDepth += 1;
        i += 2;
      } else if (ch === "*" && next === "/") {
        blockDepth -= 1;
        i += 2;
      } else {
        if (ch === "\n") {
          out += "\n";
        }
        i += 1;
      }
      continue;
    }

    if (ch === '"') {
      inString = true;
      out += ch;
      i += 1;
      continue;
    }

    if (ch === "/" && next === "/") {
      while (i < src.length && src[i] !== "\n") {
        i += 1;
      }
      continue;
    }

    if (ch === "/" && next === "*") {
      blockDepth = 1;
      i += 2;
      continue;
    }

    out += ch;
    i += 1;
  }

  return out;
}

/**
 * Given the index of an opening delimiter (`[` or `{`), return the slice
 * between it and its matching closing delimiter, respecting string literals.
 */
function extractBalanced(src, openIdx, openChar, closeChar) {
  let depth = 0;
  let inString = false;

  for (let i = openIdx; i < src.length; i += 1) {
    const ch = src[i];
    if (inString) {
      if (ch === "\\") {
        i += 1;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }

    if (ch === '"') {
      inString = true;
    } else if (ch === openChar) {
      depth += 1;
    } else if (ch === closeChar) {
      depth -= 1;
      if (depth === 0) {
        return src.slice(openIdx + 1, i);
      }
    }
  }

  throw new Error(`Unclosed '${openChar}' starting at index ${openIdx}`);
}

/**
 * Split a comma-separated Rust slice/list at depth 0, respecting strings and nested delimiters.
 */
function splitTopLevelCommas(src) {
  const items = [];
  let start = 0;
  let depth = 0;
  let inString = false;

  for (let i = 0; i < src.length; i += 1) {
    const ch = src[i];
    if (inString) {
      if (ch === "\\") {
        i += 1;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }

    if (ch === '"') {
      inString = true;
    } else if (ch === "[" || ch === "{" || ch === "(") {
      depth += 1;
    } else if (ch === "]" || ch === "}" || ch === ")") {
      depth -= 1;
    } else if (ch === "," && depth === 0) {
      const part = src.slice(start, i).trim();
      if (part.length > 0) {
        items.push(part);
      }
      start = i + 1;
    }
  }

  const tail = src.slice(start).trim();
  if (tail.length > 0) {
    items.push(tail);
  }

  return items;
}

function unescapeRustString(raw) {
  let out = "";
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (ch !== "\\") {
      out += ch;
      continue;
    }
    i += 1;
    if (i >= raw.length) {
      throw new Error(`Trailing backslash in Rust string literal: "${raw}"`);
    }
    const esc = raw[i];
    if (esc === '"') out += '"';
    else if (esc === "\\") out += "\\";
    else if (esc === "n") out += "\n";
    else if (esc === "r") out += "\r";
    else if (esc === "t") out += "\t";
    else if (esc === "0") out += "\0";
    else if (esc === "u" && raw[i + 1] === "{") {
      const closeBrace = raw.indexOf("}", i + 2);
      if (closeBrace === -1) {
        throw new Error(`Invalid unicode escape in Rust string: "${raw}"`);
      }
      const codePoint = Number.parseInt(raw.slice(i + 2, closeBrace), 16);
      out += String.fromCodePoint(codePoint);
      i = closeBrace;
    } else {
      throw new Error(`Unsupported escape \\${esc} in Rust string: "${raw}"`);
    }
  }
  return out;
}

const fileCache = new Map();
function readRustStripped(filePath) {
  if (!fileCache.has(filePath)) {
    const raw = fs.readFileSync(filePath, "utf8");
    fileCache.set(filePath, stripRustComments(raw));
  }
  return fileCache.get(filePath);
}

function resolveStringConst(filePath, constName) {
  const src = readRustStripped(filePath);
  const pattern = new RegExp(
    `(?:pub(?:\\([^)]*\\))?\\s+)?const\\s+${constName}\\s*:\\s*&(?:'[a-z_]+\\s+)?str\\s*=\\s*"((?:[^"\\\\]|\\\\.)*)"\\s*;`,
  );
  const match = pattern.exec(src);
  if (!match) {
    throw new Error(
      `Could not resolve string constant '${constName}' in ${path.relative(REPO_ROOT, filePath)}`,
    );
  }
  return unescapeRustString(match[1]);
}

function resolveTitleToken(token, currentFilePath) {
  const strMatch = /^"((?:[^"\\]|\\.)*)"$/.exec(token);
  if (strMatch) {
    return unescapeRustString(strMatch[1]);
  }

  const superMatch = /^super::([a-zA-Z0-9_]+)::([A-Z0-9_]+)$/.exec(token);
  if (superMatch) {
    const [, modName, constName] = superMatch;
    const modPath = path.join(RENDER_DIR, `${modName}.rs`);
    return resolveStringConst(modPath, constName);
  }

  if (/^[A-Z][A-Z0-9_]*$/.test(token)) {
    return resolveStringConst(currentFilePath, token);
  }

  throw new Error(
    `Unrecognized title token '${token}' in ${path.relative(REPO_ROOT, currentFilePath)}`,
  );
}

function extractTitlesFromCardSpecBody(specBody, filePath) {
  const titlesMatch = /titles\s*:\s*&\[/.exec(specBody);
  if (!titlesMatch) {
    throw new Error(
      `CardSpec missing 'titles: &[...]' in ${path.relative(REPO_ROOT, filePath)}`,
    );
  }
  const openBracketIdx = titlesMatch.index + titlesMatch[0].length - 1;
  const inner = extractBalanced(specBody, openBracketIdx, "[", "]");
  const tokens = splitTopLevelCommas(inner);
  if (tokens.length === 0) {
    throw new Error(
      `Empty 'titles' array in CardSpec in ${path.relative(REPO_ROOT, filePath)}`,
    );
  }
  return tokens.map((tok) => resolveTitleToken(tok, filePath));
}

function extractRegistryTitles() {
  const instrumentSrc = readRustStripped(INSTRUMENT_PATH);
  const regMatch = /pub\s+const\s+CARD_REGISTRY\s*:\s*&\[CardSpec\]\s*=\s*&\[/.exec(
    instrumentSrc,
  );
  if (!regMatch) {
    throw new Error(
      `Could not find CARD_REGISTRY in ${path.relative(REPO_ROOT, INSTRUMENT_PATH)}`,
    );
  }

  const openBracketIdx = regMatch.index + regMatch[0].length - 1;
  const regBody = extractBalanced(instrumentSrc, openBracketIdx, "[", "]");
  const entries = splitTopLevelCommas(regBody);
  if (entries.length === 0) {
    throw new Error("CARD_REGISTRY is empty");
  }

  const titles = [];
  for (const entry of entries) {
    const specRefMatch = /^super::([a-zA-Z0-9_]+)::([A-Z0-9_]+)$/.exec(entry);
    if (specRefMatch) {
      const [, modName, specName] = specRefMatch;
      const modPath = path.join(RENDER_DIR, `${modName}.rs`);
      const modSrc = readRustStripped(modPath);
      const constSpecMatch = new RegExp(
        `(?:pub(?:\\([^)]*\\))?\\s+)?const\\s+${specName}\\s*:\\s*CardSpec\\s*=\\s*CardSpec\\s*\\{`,
      ).exec(modSrc);
      if (!constSpecMatch) {
        throw new Error(
          `Could not resolve CardSpec '${entry}' in ${path.relative(REPO_ROOT, modPath)}`,
        );
      }
      const openBraceIdx =
        constSpecMatch.index + constSpecMatch[0].length - 1;
      const specBody = extractBalanced(modSrc, openBraceIdx, "{", "}");
      titles.push(...extractTitlesFromCardSpecBody(specBody, modPath));
      continue;
    }

    const inlineSpecMatch = /^CardSpec\s*\{/.exec(entry);
    if (inlineSpecMatch) {
      const openBraceIdx = entry.indexOf("{");
      const specBody = extractBalanced(entry, openBraceIdx, "{", "}");
      titles.push(...extractTitlesFromCardSpecBody(specBody, INSTRUMENT_PATH));
      continue;
    }

    throw new Error(`Unrecognized CARD_REGISTRY entry: ${entry}`);
  }

  // The card that stands in for "What confused the agent" when the dreamer has a reading.
  titles.push(resolveStringConst(SAME_PAGE_PATH, "TITLE"));

  return titles;
}

function main() {
  const { readmeArg, readmePath } = parseArgs(process.argv.slice(2));
  const readme = fs.readFileSync(readmePath, "utf8");
  const allTitles = extractRegistryTitles();

  const missing = [];
  let checked = 0;

  for (const title of allTitles) {
    if (NOT_CARDS.has(title)) {
      continue;
    }
    checked += 1;
    if (!readme.includes(title)) {
      missing.push(title);
    }
  }

  if (checked < 10) {
    console.error(
      `docs-truth: the registry lists fewer cards than expected: ${checked}`,
    );
    process.exit(1);
  }

  if (missing.length > 0) {
    console.error(
      `docs-truth: ${readmeArg} does not name these pane cards: ${JSON.stringify(missing)}`,
    );
    process.exit(1);
  }

  console.log(
    `docs-truth: checked ${checked} pane card titles against ${readmeArg} — ok`,
  );
}

try {
  main();
} catch (err) {
  console.error(`docs-truth: ${err instanceof Error ? err.message : String(err)}`);
  process.exit(1);
}
