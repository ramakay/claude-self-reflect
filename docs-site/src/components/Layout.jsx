import { useState, useEffect, useRef, useMemo, useCallback } from 'react'
import { Outlet, Link, useLocation, useNavigate } from 'react-router'
import { Github, Menu, X, ArrowLeft, Sun, Moon, Search } from 'lucide-react'
import { versions, versionOf, sameIn, homeOf, LANDING_URL } from '../content/versions'
import BrandMark from './BrandMark'

// Build search index from the page content of one version
function buildIndex(pages) {
  return Object.entries(pages).map(([path, page]) => {
    const headings = page.content.split('\n').flatMap(line => line.match(/^#{1,3}\s+(.+)/)?.[1] ?? [])
    // Plain text for matching (strip markdown syntax)
    const plain = page.content
      .replace(/```[\s\S]*?```/g, '')
      .replace(/[#*`\[\]()>|~]/g, ' ')
      .replace(/\s+/g, ' ')
    return { path, title: page.title, description: page.description || '', headings, plain, normalized: plain.toLowerCase() }
  })
}

function SearchDialog({ open, onClose, pages }) {
  const [query, setQuery] = useState('')
  const inputRef = useRef(null)
  const dialogRef = useRef(null)
  const navigate = useNavigate()
  const index = useMemo(() => buildIndex(pages), [pages])

  useEffect(() => {
    if (!open) return
    const trigger = document.activeElement
    setQuery('')
    inputRef.current?.focus()
    return () => trigger?.focus({ preventScroll: true })
  }, [open])

  const results = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (q.length < 2) return []
    const terms = q.split(/\s+/)
    const scored = index.map(entry => {
      let score = 0
      for (const term of terms) {
        if (entry.title.toLowerCase().includes(term)) score += 10
        if (entry.description.toLowerCase().includes(term)) score += 5
        if (entry.headings.some(h => h.toLowerCase().includes(term))) score += 3
        if (entry.normalized.includes(term)) score += 1
      }
      const at = score > 0 ? entry.normalized.indexOf(terms[0]) : -1
      const start = Math.max(0, at - 40)
      const end = Math.min(entry.plain.length, at + 80)
      const snippet = at < 0 ? '' : (start > 0 ? '…' : '') + entry.plain.slice(start, end).trim() + (end < entry.plain.length ? '…' : '')
      return { ...entry, score, snippet }
    })
    return scored.filter(r => r.score > 0).sort((a, b) => b.score - a.score).slice(0, 8)
  }, [query, index])

  const go = useCallback((path) => {
    navigate(path)
    onClose()
  }, [navigate, onClose])

  useEffect(() => {
    if (!open) return
    const onKey = e => { if (e.key === 'Escape') onClose() }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, onClose])

  // Focus trap: Tab cycles within dialog
  const onDialogKey = useCallback((e) => {
    if (e.key !== 'Tab' || !dialogRef.current) return
    const focusable = dialogRef.current.querySelectorAll('input, button')
    if (!focusable.length) return
    const first = focusable[0], last = focusable[focusable.length - 1]
    if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus() }
    else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus() }
  }, [])

  if (!open) return null

  return (
    <div className="find" onClick={onClose} role="presentation">
      <div ref={dialogRef} className="find-box" role="dialog" aria-modal="true" aria-label="Search the docs" onClick={e => e.stopPropagation()} onKeyDown={onDialogKey}>
        <div className="find-row">
          <Search size={18} aria-hidden="true" />
          <input ref={inputRef} type="text" placeholder="Search the docs" aria-label="Search the docs" value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={e => { if (e.key === 'Enter' && results.length) { e.preventDefault(); go(results[0].path) } }} />
          <button type="button" className="find-close" onClick={onClose}>Close</button>
        </div>
        <div aria-live="polite" aria-atomic="true" className="sr-only">
          {query.length >= 2 ? (results.length ? `${results.length} results` : `No results for ${query}`) : ''}
        </div>
        {results.length > 0 && (
          <ul className="find-list">
            {results.map(r => (
              <li key={r.path}>
                <button type="button" onClick={() => go(r.path)}>
                  <strong>{r.title}</strong>
                  {r.snippet && <span>{r.snippet}</span>}
                </button>
              </li>
            ))}
          </ul>
        )}
        {query.length >= 2 && results.length === 0 && <p className="find-none">Nothing found for “{query}”.</p>}
      </div>
    </div>
  )
}

function getTheme() {
  const saved = localStorage.getItem('csr-theme')
  if (saved === 'light' || saved === 'dark') return saved
  return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

// Pick 10.1 (current) or 9.x (previous); the same page in the other version when it has one.
function VersionSwitcher({ location }) {
  const navigate = useNavigate()
  const active = versionOf(location.pathname)
  return (
    <label className="version">
      <span className="sr-only">Docs version</span>
      <select value={active.id} onChange={e => navigate(sameIn(versions[e.target.value], location.pathname))}>
        {Object.values(versions).map(v => <option key={v.id} value={v.id}>{v.label}</option>)}
      </select>
    </label>
  )
}

export default function Layout() {
  const location = useLocation()
  const version = versionOf(location.pathname)
  const [sideOpen, setSideOpen] = useState(false)
  const [searchOpen, setSearchOpen] = useState(false)
  const [theme, setTheme] = useState(getTheme)
  const closeSearch = useCallback(() => setSearchOpen(false), [])
  const current = version.id === 'current'

  useEffect(() => { document.documentElement.dataset.theme = theme }, [theme])

  useEffect(() => {
    setSideOpen(false)
    const title = version.pages[location.pathname]?.title
    const name = current ? 'Self-Reflect docs' : 'Self-Reflect 9.x docs'
    document.title = title ? `${title} | ${name}` : name
  }, [location.pathname, location.hash, version, current])

  // Cmd+K or / opens search; Escape closes the menu
  useEffect(() => {
    function onKey(e) {
      const typing = ['INPUT', 'TEXTAREA', 'SELECT'].includes(e.target.tagName)
      if ((e.metaKey || e.ctrlKey) && e.key === 'k') { e.preventDefault(); setSearchOpen(true) }
      else if (e.key === '/' && !typing) { e.preventDefault(); setSearchOpen(true) }
      else if (e.key === 'Escape') setSideOpen(false)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  const toggleTheme = () => {
    const next = theme === 'dark' ? 'light' : 'dark'
    localStorage.setItem('csr-theme', next)
    setTheme(next)
  }

  return (
    <div className="docs">
      <SearchDialog open={searchOpen} onClose={closeSearch} pages={version.pages} />

      <header className="bar">
        <button type="button" className="icon-btn bar-menu" onClick={() => setSideOpen(!sideOpen)} aria-expanded={sideOpen} aria-controls="side" aria-label="Pages">
          {sideOpen ? <X size={20} aria-hidden="true" /> : <Menu size={20} aria-hidden="true" />}
        </button>
        {/* The logo goes to the homepage; "Docs" goes to this app's index */}
        <a className="brand" href={LANDING_URL} aria-label="Self-Reflect homepage">
          <BrandMark size={27} />
          <span>Self-Reflect</span>
        </a>
        <nav className="bar-links" aria-label="Primary">
          <Link to={homeOf(version)}>Docs</Link>
          <Link to={`${version.prefix}/docs/architecture`}>Architecture</Link>
          <Link to={`${version.prefix}/docs/mcp-tools`}>Tools</Link>
          {current && <Link to="/docs/recall-eval">Benchmark</Link>}
          {current && <Link to="/docs/whats-new">What’s new</Link>}
        </nav>
        <div className="bar-side">
          <button type="button" className="bar-find" onClick={() => setSearchOpen(true)} aria-label="Search the docs">
            <Search size={17} aria-hidden="true" /><span>Search</span><kbd>/</kbd>
          </button>
          <button type="button" className="icon-btn" onClick={toggleTheme} aria-label={theme === 'dark' ? 'Use light colours' : 'Use dark colours'}>
            {theme === 'dark' ? <Sun size={19} aria-hidden="true" /> : <Moon size={19} aria-hidden="true" />}
          </button>
          <a className="icon-btn bar-git" aria-label="GitHub" href="https://github.com/ramakay/claude-self-reflect" target="_blank" rel="noopener"><Github size={19} aria-hidden="true" /></a>
        </div>
      </header>

      <div className="docs-body">
        <aside id="side" className="side" data-open={sideOpen || undefined}>
          <a href={LANDING_URL} className="side-home"><ArrowLeft size={14} aria-hidden="true" /> Homepage</a>
          <VersionSwitcher location={location} />
          <nav aria-label="Docs pages">
            {version.navigation.map(group => (
              <section key={`${version.id}-${group.label}`}>
                <h2>{group.label}</h2>
                <ul>
                  {group.items.map(item => (
                    <li key={item.href}>
                      <Link to={item.href} aria-current={location.pathname === item.href ? 'page' : undefined}>{item.label}</Link>
                    </li>
                  ))}
                </ul>
              </section>
            ))}
          </nav>
        </aside>
        {sideOpen && <div className="side-cover" onClick={() => setSideOpen(false)} />}
        <main className="docs-main">
          <Outlet context={{ openSearch: () => setSearchOpen(true) }} />
        </main>
      </div>
    </div>
  )
}
