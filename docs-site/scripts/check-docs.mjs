import { readFileSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { join, relative } from 'node:path'
import { headingId, navigation, redirects } from '../src/content/index.js'

const root = fileURLToPath(new URL('../../', import.meta.url))
const content = join(root, 'docs-site/src/content')
const retired = [
  'why-csr', 'btw-these-too', 'upgrading', 'search-strategies', 'companion-views',
  'structure', 'enrichment', 'changelog', 'report-card', 'how-the-companion-thinks',
]
const entries = navigation.flatMap(group => group.items.map(item => item.href))
const routes = new Set(entries)
const sections = new Map()
const sources = new Map()
const faults = []
const home = '/docs/features'

function read(file) {
  return readFileSync(file, 'utf8').replaceAll('\r\n', '\n')
}

// Ignore example headings and links inside fenced Markdown code blocks.
function prose(markdown) {
  let fence = ''
  return markdown.split('\n').map(line => {
    const marker = line.match(/^\s*(`{3,}|~{3,})(.*)$/)
    if (!fence && marker) {
      fence = marker[1]
    } else if (fence && marker && !marker[2].trim() && marker[1].startsWith(fence)) {
      fence = ''
    } else if (!fence) {
      return line
    }
    return ''
  }).join('\n')
}

function markdownFiles(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const path = join(dir, entry.name)
    if (entry.isDirectory()) return path === join(content, 'v9') ? [] : markdownFiles(path)
    return entry.name.endsWith('.md') ? [path] : []
  })
}

if (entries.length !== 16) faults.push(`navigation has ${entries.length} entries, expected 16`)
for (const path of routes) {
  if (entries.indexOf(path) !== entries.lastIndexOf(path)) faults.push(`duplicate navigation entry ${path}`)
}

for (const file of markdownFiles(content)) {
  const name = relative(content, file)
  const route = '/docs/' + name.slice(0, -3)
  const body = prose(read(file))
  sources.set(relative(root, file), body)
  if (!routes.has(route)) faults.push(`${name}: no navigation entry`)
  if ([...body.matchAll(/^#\s+\S/gm)].length !== 1) faults.push(`${name}: expected exactly one H1`)
  const headings = [...body.matchAll(/^## (.+)$/gm)]
  const explicitIds = [...body.matchAll(/<[\w-]+\b[^>]*?\sid\s*=\s*["']([^"']+)["']/g)].map(match => match[1])
  // DocPage uses the same Markdown source line, including any inline formatting.
  sections.set(route, new Set([...explicitIds, ...headings.map(match => headingId(match[0]))]))
  const last = headings.at(-1)
  if (last?.[1] !== 'Where to go next') {
    faults.push(`${name}: missing final "Where to go next" section`)
  } else if (!/\[[^\]]+\]\([^\s)]+\)/.test(body.slice(last.index))) {
    faults.push(`${name}: next section needs a link`)
  }
}

for (const path of routes) {
  if (!sections.has(path)) faults.push(`${path}: no Markdown file`)
}
for (const slug of retired) {
  if (!Object.hasOwn(redirects, '/docs/' + slug)) faults.push(`${slug}: missing redirect`)
}

function checkRoute(target, source) {
  const fragment = target.indexOf('#')
  const route = target.split(/[?#]/)[0]
  const path = route === '/' ? home : route
  const anchor = fragment < 0 ? '' : target.slice(fragment + 1)
  if (!routes.has(path) || !sections.has(path)) faults.push(`${source}: missing page ${path}`)
  else if (anchor && !sections.get(path).has(anchor)) faults.push(`${source}: missing section ${target}`)
}

for (const [from, to] of Object.entries(redirects)) checkRoute(to, from)

for (const file of ['README.md', 'site/index.html', 'docs-site/src/components/Layout.jsx']) {
  const body = read(join(root, file))
  sources.set(file, file.endsWith('.md') ? prose(body) : body)
}
for (const [name, source] of sources) {
  // Check app routes in Markdown, HTML and the public site's hash links.
  const links = /\]\(<?([^\s)>]+)|\b(?:href|to)\s*=\s*(?:\{\s*)?["'`]([^"'`]+)["'`]|^\s*\[[^\]]+\]:\s*<?([^\s>]+)/gmi
  for (const match of source.matchAll(links)) {
    const href = match[1] ?? match[2] ?? match[3]
    const location = `${name}:${source.slice(0, match.index).split('\n').length}`
    if (name.startsWith('docs-site/src/content/') && /^#(?!\/)/.test(href)) {
      faults.push(`${location}: bare fragment ${href}; link through the docs route`)
      continue
    }
    if (/^(?:\w+:)?\/\//.test(href) && !href.startsWith('https://ramakay.github.io/claude-self-reflect/')) continue
    const hashRoute = href.indexOf('#/')
    const target = hashRoute >= 0 ? href.slice(hashRoute + 1) : href
    const path = target.split(/[?#]/)[0]
    if (path !== '/' && !path.startsWith('/docs/')) continue
    if (retired.includes(path.slice('/docs/'.length))) {
      faults.push(`${location}: link to retired route ${path}`)
    }
    const redirect = redirects[path]
    const fragment = target.indexOf('#')
    if (redirect && fragment >= 0) {
      checkRoute(redirect.split('#')[0] + target.slice(fragment), location)
    } else {
      checkRoute(redirect ?? target, location)
    }
  }
}

for (const fault of faults) console.error(fault)
console.log(`docs check: ${entries.length} pages, ${faults.length} faults`)
if (faults.length) process.exitCode = 1
