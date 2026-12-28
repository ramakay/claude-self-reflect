export const navigation = [
  {
    label: 'Start',
    items: [
      { label: 'Why Self-Reflect', href: '/docs/why-csr' },
      { label: 'Quick start', href: '/docs/quickstart' },
      { label: 'Installation', href: '/docs/installation' },
      { label: 'Features', href: '/docs/features' },
      { label: 'Recover a turn', href: '/docs/recovery' },
      { label: 'What’s new in 10.1', href: '/docs/whats-new' },
    ],
  },
  {
    label: 'How it works',
    items: [
      { label: 'Architecture', href: '/docs/architecture' },
      { label: 'Search', href: '/docs/search' },
      { label: 'Search benchmarks', href: '/docs/recall-eval' },
      { label: 'Hooks', href: '/docs/hooks' },
      { label: 'The Bridge', href: '/docs/bridge' },
      { label: 'Companion', href: '/docs/companion' },
      { label: 'Which view to use', href: '/docs/companion-views' },
      { label: 'Compaction', href: '/docs/compaction' },
      { label: 'How the companion thinks', href: '/docs/how-the-companion-thinks' },
      { label: 'Enrichment pipeline', href: '/docs/enrichment' },
    ],
  },
  {
    label: 'Reference',
    items: [
      { label: 'MCP tools', href: '/docs/mcp-tools' },
      { label: 'Command line', href: '/docs/cli' },
      { label: 'Configuration', href: '/docs/configuration' },
      { label: 'Privacy and remote calls', href: '/docs/privacy' },
    ],
  },
  {
    label: 'Guides',
    items: [
      { label: 'Search strategies', href: '/docs/search-strategies' },
      { label: 'Upgrading', href: '/docs/upgrading' },
      { label: 'Troubleshooting', href: '/docs/troubleshooting' },
      { label: 'btw, these too', href: '/docs/btw-these-too' },
      { label: 'What we’re working on', href: '/docs/report-card' },
      { label: 'Changelog', href: '/docs/changelog' },
    ],
  },
  {
    label: 'Contributing',
    items: [
      { label: 'Development setup', href: '/docs/dev-setup' },
      { label: 'Project structure', href: '/docs/structure' },
    ],
  },
]

export const redirects = {}

export function headingId(text) {
  return text.toLowerCase().replace(/[^a-z0-9 -]/g, '').trim().replace(/\s+/g, '-')
}

export function loadPages() {
  const files = import.meta.glob('./*.md', { eager: true, query: '?raw', import: 'default' })
  return Object.fromEntries(navigation.flatMap(group => group.items).map(({ href }) => {
    const slug = href.slice('/docs/'.length)
    const [heading, description, ...sections] = files[`./${slug}.md`].trim().split('\n\n')
    return [href, { path: href, title: heading.slice(2), description, content: sections.join('\n\n') }]
  }))
}
