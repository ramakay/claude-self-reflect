import { Link, useOutletContext } from 'react-router'
import { Search } from 'lucide-react'
import { versions, LANDING_URL } from '../content/versions'

const PAPER_URL = 'https://github.com/ramakay/claude-self-reflect/blob/main/docs/plans/annaswamy-2026-similarity-drowns-intent.pdf'

const slug = s => s.toLowerCase().replace(/[^a-z0-9]+/g, '-')

// The first four things a person comes for.
const TASKS = [
  ['/docs/quickstart', 'Get the first answer', 'Install it, then ask about last week.'],
  ['/docs/search', 'Find a decision', 'Ask in your own words and check the source.'],
  ['/docs/bridge', 'Let your agents work together', 'One room for Claude Code, Codex and agy.'],
  ['/docs/privacy', 'See what leaves your machine', 'Every call, who pays and how to stop it.'],
]

/** The docs index: what the docs app shows at its root. The homepage lives at LANDING_URL. */
export default function DocsHome({ version = 'current' }) {
  const v = versions[version]
  const { openSearch } = useOutletContext() ?? {}
  const current = version === 'current'
  const page = href => v.pages[href]
  const tasks = TASKS.map(([href, title, line]) => [`${v.prefix}${href}`, title, line]).filter(([href]) => page(href))

  return (
    <article className="home">
      {!current && (
        <p className="old-version" role="note">You are reading the 9.x docs. <Link to="/">10.1 is current</Link></p>
      )}

      <h1>{current ? 'Self-Reflect docs' : 'Self-Reflect 9.x docs'}</h1>
      <p className="lead">
        {current
          ? 'Claude Code, Codex and agy look back at their own work and find what you decided.'
          : 'How to install Self-Reflect, how it works, and every tool, command and setting.'}
      </p>

      <button type="button" className="home-find" onClick={() => openSearch?.()}>
        <Search size={19} aria-hidden="true" />
        <span>Search the docs</span>
        <kbd>/</kbd>
      </button>

      <ul className="home-tasks">
        {tasks.map(([href, title, line]) => (
          <li key={href}><Link to={href}><strong>{title}</strong><span>{line}</span></Link></li>
        ))}
      </ul>

      <div className="home-groups">
        {v.navigation.map(g => (
          <section key={g.label} aria-labelledby={`grp-${slug(g.label)}`}>
            <h2 id={`grp-${slug(g.label)}`}>{g.label}</h2>
            <ul>
              {g.items.map(i => (
                <li key={i.href}>
                  <Link to={i.href}>{i.label}</Link>
                  {page(i.href)?.description && <span>{page(i.href).description}</span>}
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>

      <p className="home-more">
        <a href={LANDING_URL}>See the homepage and the film</a>
        <a href={PAPER_URL}>Read the paper: Similarity Drowns Intent (PDF)</a>
      </p>
    </article>
  )
}
