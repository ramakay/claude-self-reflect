// The band beside a Self-Reflect pane: while a pane for this session is open and in view, the
// band is not drawn; when the pane goes, or cannot be seen, the band is back.
import { describe, expect, mock, test } from 'claude-code/testing'
import type { TestBody } from 'claude-code/testing'

import { BAND_TARGET, engine, SUMMARY } from './kit'

const START = { cwd: '/repo', surface: 'terminal', isInteractive: true } as const
const NOW = Date.parse('2026-12-25T17:00:00Z')
const PID = 4242

type Kit = Parameters<TestBody>[0]
type On = Parameters<TestBody>[1]

/** One machine: the pane records on disk, the processes that live, and what herdr answers. */
type World = {
  inHerdr: boolean
  /** The pid in each session's record; a session not here has no record. */
  records: Record<string, number>
  /** When the record was last touched: a running pane touches it every 5 s. */
  beat: () => number
  /** When each living process started. */
  alive: Record<number, number>
  zoomed: boolean
  /** The panes of this session's tab, and the process in each. */
  tab: Record<string, number>
  /** The session herdr says each pane runs, where it knows. */
  sessions: Record<string, string>
  herdrAnswers: boolean
  ran: string[]
}

function world(on: On, given: Partial<World> = {}) {
  const clock = mock.clock(on, { now: NOW })
  const w: World = {
    inHerdr: true,
    records: { 'sid-1': PID },
    beat: () => clock.now() - 3000,
    // No name anywhere: the check may not hang on what the pane's program is called.
    alive: { [PID]: NOW - 600_000 },
    zoomed: false,
    tab: { 'w1:p1': 100, 'w1:p2': PID },
    sessions: {},
    herdrAnswers: true,
    ran: [],
    ...given,
  }
  mock.env(on, { HOME: '/home/me', ...(w.inHerdr ? { HERDR_PANE_ID: 'w1:p1', HERDR_BIN_PATH: '/opt/herdr' } : {}) })
  const sidOf = (path: string) => /\/csr-companion\/panes\/([^/]+)\.json$/.exec(path)?.[1]
  on('fs.read', (_, e) => {
    const pid = w.records[sidOf((e as { path: string }).path) ?? '']
    return (pid === undefined ? { deny: 'missing' } : { value: JSON.stringify({ pid }) }) as never
  })
  const run = (argv: readonly string[]) => {
    w.ran.push(argv.join(' '))
    if (argv[0] === '/bin/ps') {
      const started = w.alive[Number(argv[argv.indexOf('-p') + 1])]
      if (started === undefined) return { exitCode: 1, stderr: '', stdout: '' }
      const s = Math.round((clock.now() - started) / 1000)
      const two = (n: number) => String(n).padStart(2, '0')
      const etime = `${two(Math.floor(s / 60))}:${two(s % 60)}`
      // Asked for its command, the process says a path no one knows.
      return argv.some(a => a.startsWith('etime')) ? `   ${etime}\n` : '/somewhere/a-pane --watch\n'
    }
    if (argv[0] === '/opt/herdr') {
      if (!w.herdrAnswers) return { exitCode: 1, stderr: 'no server', stdout: '' }
      if (argv[2] === 'list') {
        const ids = new Set([...Object.keys(w.tab), ...Object.keys(w.sessions), 'w1:p1'])
        return JSON.stringify({ result: { panes: [...ids].map(id => ({ pane_id: id, agent_session: w.sessions[id] ? { value: w.sessions[id] } : null })) } })
      }
      if (argv[2] === 'layout') {
        // Another pane than those of the tab sits in a tab of its own.
        const asked = argv[argv.indexOf('--pane') + 1] ?? ''
        if (!(asked in w.tab)) return JSON.stringify({ result: { layout: { panes: [{ pane_id: asked }], zoomed: false } } })
        const panes = Object.keys(w.tab).map(pane_id => ({ pane_id }))
        return JSON.stringify({ result: { layout: { panes, zoomed: w.zoomed } } })
      }
      const pid = w.tab[argv[argv.indexOf('--pane') + 1] ?? '']
      return JSON.stringify({ result: { process_info: { shell_pid: 1, foreground_processes: [{ pid }] } } })
    }
    return SUMMARY
  }
  engine(on, false, run, { clock: true, beat: path => (sidOf(path) ? w.beat() : 0) })
  return { w, clock }
}

/** Whether the band is on screen now. */
async function band($: Kit): Promise<boolean> {
  const ui = await $.ui.mount(BAND_TARGET)
  const button = await ui.find({ type: 'Button', key: 'open' })
  await ui.unmount()
  return button !== undefined
}

/** The session's start, then the time the band holds back while a pane may still be opening. */
async function started($: Kit, clock: { advance: (ms: number) => Promise<void> }) {
  await $.session.start(START)
  await clock.advance(24_000)
}

describe('the band beside an open pane', () => {
  test('a pane open beside the session, whatever its program is called: no band', async ($, on) => {
    const { clock } = world(on)
    await started($, clock)
    expect(await band($)).toBe(false)
  })

  test('a pane opened after the session started: the band goes', async ($, on) => {
    const { w, clock } = world(on, { records: {} })
    await started($, clock)
    expect(await band($)).toBe(true)
    w.records['sid-1'] = PID
    await clock.advance(4000)
    expect(await band($)).toBe(false)
  })

  test('the pane closed while the session runs: the band is back', async ($, on) => {
    const { w, clock } = world(on)
    await started($, clock)
    expect(await band($)).toBe(false)
    delete w.records['sid-1']
    delete w.alive[PID]
    await clock.advance(4000)
    expect(await band($)).toBe(true)
  })

  test('a pane asleep is still in view: no band', async ($, on) => {
    // A resting pane keeps its record and its beat; here the whole machine slept, so the beat is old.
    const { clock } = world(on, { beat: () => NOW - 60_000 })
    await started($, clock)
    expect(await band($)).toBe(false)
  })

  test('a record left by a crash: the band shows', async ($, on) => {
    const { clock } = world(on, { beat: () => NOW - 60_000, alive: {} })
    await started($, clock)
    expect(await band($)).toBe(true)
  })

  test('a record left by a crash, its pid taken by a later process: the band shows', async ($, on) => {
    const { clock } = world(on, { beat: () => NOW - 60_000, alive: { [PID]: NOW - 30_000 } })
    await started($, clock)
    expect(await band($)).toBe(true)
  })

  test('two sessions side by side: the other one’s pane does not count', async ($, on) => {
    const { clock } = world(on, { records: { 'sid-2': PID } })
    await started($, clock)
    expect(await band($)).toBe(true)
  })

  test('the pane zoomed away: the band shows, and goes when the pane is in view again', async ($, on) => {
    const { w, clock } = world(on, { zoomed: true })
    await started($, clock)
    expect(await band($)).toBe(true)
    w.zoomed = false
    await clock.advance(12_000)
    expect(await band($)).toBe(false)
  })

  test('the pane in another tab: the band shows', async ($, on) => {
    const { clock } = world(on, { tab: { 'w1:p1': 100, 'w1:p3': 300 } })
    await started($, clock)
    expect(await band($)).toBe(true)
  })

  test('the session is shown in another herdr pane than its variable names, the pane beside it: no band', async ($, on) => {
    const { clock } = world(on, { tab: { 'w2:p1': 100, 'w2:p2': PID }, sessions: { 'w2:p1': 'sid-1' } })
    await started($, clock)
    expect(await band($)).toBe(false)
  })

  test('herdr shows another session in the pane the variable names: a living pane means no band', async ($, on) => {
    const { clock } = world(on, { tab: { 'w2:p1': 100, 'w2:p2': PID }, sessions: { 'w1:p1': 'sid-2' } })
    await started($, clock)
    expect(await band($)).toBe(false)
  })

  test('herdr does not answer, the pane lives: no band', async ($, on) => {
    const { clock } = world(on, { herdrAnswers: false })
    await started($, clock)
    expect(await band($)).toBe(false)
  })

  test('the person asked for this pane once: a pane in view still means no band', async ($, on) => {
    const { clock } = world(on)
    await started($, clock)
    await $.command.run({ command: 'csr-pane', args: '' } as never)
    await clock.advance(4000)
    expect(await band($)).toBe(false)
  })

  test('with pane set to mod, a pane in view still means no band', { options: { pane: 'mod' } }, async ($, on) => {
    const { clock } = world(on)
    await started($, clock)
    expect(await band($)).toBe(false)
  })
})

describe('the band drawn before the session’s start', () => {
  // Claude Code draws above the prompt before it raises session.start; one drawing stays mounted.
  const shows = async (ui: { find: (what: { type: 'Button'; key: string }) => Promise<unknown> }) => (await ui.find({ type: 'Button', key: 'open' })) !== undefined

  test('beside an open pane it is never drawn', async ($, on) => {
    const { clock } = world(on)
    const ui = await $.ui.mount(BAND_TARGET)
    expect(await shows(ui)).toBe(false)
    await started($, clock)
    expect(await shows(ui)).toBe(false)
    await ui.unmount()
  })

  test('in herdr with no pane it comes once the hold-back is over', async ($, on) => {
    const { clock } = world(on, { records: {} })
    const ui = await $.ui.mount(BAND_TARGET)
    await $.session.start(START)
    await clock.advance(10_000)
    expect(await shows(ui)).toBe(false)
    await clock.advance(14_000)
    expect(await shows(ui)).toBe(true)
    await ui.unmount()
  })

  test('with no herdr it is there as soon as the session has started', async ($, on) => {
    const { clock } = world(on, { inHerdr: false })
    const ui = await $.ui.mount(BAND_TARGET)
    await $.session.start(START)
    await clock.settle()
    expect(await shows(ui)).toBe(true)
    await ui.unmount()
  })
})

describe('the band with no pane open', () => {
  test('no herdr: the band shows, and nothing is looked up', async ($, on) => {
    const { w, clock } = world(on, { inHerdr: false })
    await started($, clock)
    expect(await band($)).toBe(true)
    expect(w.ran.filter(a => a.startsWith('/bin/ps') || a.startsWith('/opt/herdr'))).toEqual([])
  })

  test('in herdr with no pane: the band shows', async ($, on) => {
    const { clock } = world(on, { records: {} })
    await started($, clock)
    expect(await band($)).toBe(true)
  })
})

describe('what the look costs', () => {
  test('beside an open pane, one full look in 10 s: three short herdr calls, no ps', async ($, on) => {
    const { w, clock } = world(on)
    await started($, clock)
    w.ran.length = 0
    await clock.advance(60_000)
    expect(w.ran.filter(a => a.startsWith('/bin/ps'))).toEqual([])
    expect(w.ran.filter(a => a.startsWith('/opt/herdr pane layout')).length).toBe(6)
    expect(w.ran.filter(a => a.startsWith('/opt/herdr')).length).toBe(18)
  })
})
