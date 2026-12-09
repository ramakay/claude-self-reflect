export const navigation = [
  {
    label: 'Start',
    icon: 'Book',
    items: [
      { label: 'Start here', href: '/docs/features' },
      { label: 'Install, upgrade or remove', href: '/docs/installation' },
      { label: 'Read your first turn', href: '/docs/quickstart' },
    ],
  },
  {
    label: 'Do the work',
    icon: 'Zap',
    items: [
      { label: 'Recover interrupted work', href: '/docs/recovery' },
      { label: 'Find a turn', href: '/docs/search' },
      { label: 'Hand off work', href: '/docs/bridge' },
      { label: 'Read the pane', href: '/docs/companion' },
    ],
  },
  {
    label: 'Understand',
    icon: 'Compass',
    items: [
      { label: 'Privacy and spend', href: '/docs/privacy' },
      { label: 'Trace capture and indexing', href: '/docs/architecture' },
      { label: 'Hooks by host', href: '/docs/hooks' },
    ],
  },
  {
    label: 'Reference',
    icon: 'Wrench',
    items: [
      { label: 'Command reference', href: '/docs/cli' },
      { label: 'Tool reference', href: '/docs/mcp-tools' },
      { label: 'Operator settings', href: '/docs/configuration' },
    ],
  },
  {
    label: 'Help',
    icon: 'Users',
    items: [
      { label: 'Troubleshoot a problem', href: '/docs/troubleshooting' },
      { label: 'Release evidence', href: '/docs/whats-new' },
      { label: 'Contribute', href: '/docs/dev-setup' },
    ],
  },
]

export const redirects = {
  '/docs/why-csr': '/docs/features#read-back-a-decision',
  '/docs/btw-these-too': '/docs/features#explore-tools-and-controls',
  '/docs/upgrading': '/docs/installation#upgrade-within-10x',
  '/docs/search-strategies': '/docs/search#start-with-a-clue',
  '/docs/companion-views': '/docs/companion#choose-a-view',
  '/docs/structure': '/docs/architecture#find-the-source-modules',
  '/docs/enrichment': '/docs/architecture#follow-the-enrichment-stages',
  '/docs/changelog': '/docs/whats-new#read-the-release-history',
  '/docs/report-card': '/docs/whats-new#compare-the-measurements',
  '/docs/how-the-companion-thinks': '/docs/privacy#check-live-companion-looks',
}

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
