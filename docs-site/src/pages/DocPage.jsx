import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import rehypeRaw from 'rehype-raw'
import { Link } from 'react-router'
import { ChevronRight } from 'lucide-react'
import { headingId } from '../content'
import { versions, sameIn, imageUrl, homeOf } from '../content/versions'

function findAdjacent(currentPath, navigation) {
  const all = navigation.flatMap(g => g.items)
  const idx = all.findIndex(i => i.href === currentPath)
  return {
    prev: idx > 0 ? all[idx - 1] : null,
    next: idx < all.length - 1 ? all[idx + 1] : null,
  }
}

function cleanMarkdownInline(raw) {
  return raw
    .replace(/^#{1,6}\s+/, '')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/[*_~]/g, '')
    .trim()
}

function tableRegionLabel(sourceLines, node, fallbackTitle) {
  const startLine = node?.position?.start?.line
  let heading = ''
  let firstHeaderCell = ''
  if (typeof startLine === 'number' && startLine >= 1) {
    const headerLine = sourceLines[startLine - 1]?.trim() ?? ''
    if (headerLine.includes('|')) {
      const cells = headerLine.replace(/^\||\|$/g, '').split('|').map(cleanMarkdownInline)
      firstHeaderCell = cells[0] || ''
    }
    for (let i = Math.min(sourceLines.length - 1, startLine - 1); i >= 0; i--) {
      const line = sourceLines[i].trim()
      if (/^#{1,6}\s+\S/.test(line)) {
        heading = cleanMarkdownInline(line)
        break
      }
    }
  }
  const section = heading || fallbackTitle?.trim() || 'Documentation'
  const base = firstHeaderCell && !section.toLowerCase().includes(firstHeaderCell.toLowerCase())
    ? `${section} — ${firstHeaderCell}`
    : section
  return /\btable$/i.test(base) ? base : `${base} table`
}

// A drawing exists for light, dark and phones; the page names one file and the right one is shown.
// The Companion pictures come from the real pane. A panel-NAME.webp exists as -light and -dark; the classic cards are light only.
function Picture({ src, alt }) {
  const pane = src?.startsWith('images/pane/')
  const name = /^images\/diagrams\/([\w-]+)\.svg$/.exec(src || '')?.[1]
  const panel = /^images\/pane\/(panel-[\w-]+)\.webp$/.exec(src || '')?.[1]
  const tall = panel === 'panel-usage' ? 1952 : 1440
  if (panel) {
    return (
      <span className="figure figure-pane figure-panel">
        {['light', 'dark'].map(theme => (
          <img key={theme} className={`only-${theme}`} src={imageUrl(`images/pane/${panel}-${theme}.webp`)} width="960" height={tall} alt={alt} loading="lazy" />
        ))}
      </span>
    )
  }
  if (!name) {
    const img = <img src={imageUrl(src)} alt={alt} loading="lazy" />
    return pane ? <span className="figure figure-pane">{img}</span> : img
  }
  const url = part => imageUrl(`images/diagrams/${name}-${part}.svg`)
  return (
    <span className="figure figure-diagrams">
      {['light', 'dark'].map(theme => (
        <picture key={theme} className={`only-${theme}`}>
          <source media="(max-width: 760px)" srcSet={url(`phone-${theme}`)} />
          <img src={url(theme)} alt={alt} loading="lazy" />
        </picture>
      ))}
    </span>
  )
}

export default function DocPage({ title, description, content, path, version = 'current' }) {
  const v = versions[version]
  const { prev, next } = findAdjacent(path, v.navigation)
  const sourceLines = content.split('\n')

  return (
    <article data-doc-path={path}>
      <nav className="crumbs" aria-label="You are here">
        <Link to={homeOf(v)}>{version === 'current' ? 'Docs' : '9.x docs'}</Link>
        <ChevronRight size={13} aria-hidden="true" />
        <span>{v.navigation.find(g => g.items.some(i => i.href === path))?.label}</span>
      </nav>

      {/* An older version says so, and points at the same page in the current one */}
      {version !== 'current' && (
        <p className="old-version" role="note">You are reading the 9.x docs. <Link to={sameIn(versions.current, path)}>10.1 is current</Link></p>
      )}

      <h1>{title}</h1>
      {description && (
        <div className="lead"><ReactMarkdown remarkPlugins={[remarkGfm]}>{description}</ReactMarkdown></div>
      )}

      <div className="prose">
        <ReactMarkdown
          remarkPlugins={[remarkGfm]}
          rehypePlugins={[rehypeRaw]}
          components={{
            ...(version === 'current' && { h2: ({ children, node }) => (
              <h2 id={headingId(sourceLines[node.position.start.line - 1])}>{children}</h2>
            ) }),
            table: ({ node, children, ...props }) => (
              <div className="table" role="region" tabIndex={0} aria-label={tableRegionLabel(sourceLines, node, title)}>
                <table {...props}>{children}</table>
              </div>
            ),
            a: ({ href, children }) => {
              if (href?.startsWith('/claude-self-reflect/')) {
                return <Link to={href.replace('/claude-self-reflect/', `${v.prefix}/docs/`)}>{children}</Link>
              }
              // A page link inside an older version stays in that version.
              if (href?.startsWith('#/docs/') || href?.startsWith('/docs/')) {
                return <Link to={`${v.prefix}${href.replace(/^#/, '')}`}>{children}</Link>
              }
              return <a href={href} target={href?.startsWith('http') ? '_blank' : undefined} rel="noopener noreferrer">{children}</a>
            },
            img: ({ src, alt }) => <Picture src={src} alt={alt} />,
          }}
        >
          {content}
        </ReactMarkdown>
      </div>

      <nav className="step" aria-label="Next and previous page">
        {prev ? <Link to={prev.href}><span>Previous</span>{prev.label}</Link> : <i />}
        {next ? <Link to={next.href} className="step-next"><span>Next</span>{next.label}</Link> : <i />}
      </nav>
    </article>
  )
}
