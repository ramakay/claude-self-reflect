// `claude plugin test` cases for the generated relay (hooks/register.js), run by
// csr-engine/tests/companion.rs beside a fresh emit. The engine is a script here: `$.http.fetch`
// answers from `engine(path, body)` and `$.process.spawn` is a child the test controls.
import { expect, mock, test } from 'claude-code/testing'
import type { MockClock } from 'claude-code/testing'
import type { On } from 'claude-code'

type Body = Record<string, any>
type Engine = (path: string, body: Body) => Body | undefined | Promise<Body | undefined>
type Child = (spawned: number, clock: MockClock) => AsyncGenerator<{ stream: 'stdout' | 'stderr'; text: string }, { code: number | null; signal: string | null }>

const SID = 'sess-12345678'
const START = { cwd: '/repo', surface: 'terminal' as const, isInteractive: true, startedAt: 0 }
const BAND = {
  plugin: 'csr-companion',
  surface: 'terminal' as const,
  component: 'AbovePrompt' as const,
  props: { hasSurvey: false, isWorking: false, maxRows: 24, bodyColumns: 100, scroll: { offset: 0, bodyRows: 24 } } as never,
}
const READY = { stream: 'stdout' as const, text: 'ready\n' }
const alive: Child = async function* () {
  yield READY
  await new Promise<void>(() => {})
  return { code: 0, signal: null }
}

// The world beneath the relay: one scripted engine, every `$` call it makes recorded.
function world(on: On, engine: Engine, child: Child = alive, options: { spawnFails?: boolean; fetchFails?: boolean; fetchHangs?: boolean } = {}) {
  const clock = mock.clock(on, { now: 1_000_000 })
  const posts: Array<{ path: string; body: Body; socket: string | undefined }> = []
  const spawned: string[][] = []
  const seen = { toasts: [] as string[], filled: [] as string[], submitted: [] as string[], usage: 0, tools: 0 }
  on('session.start', async (_$, e) => ({ cwd: e.cwd }))
  on('session.id', async () => ({ value: SID }))
  on('session.cwd', async () => ({ value: '/repo' }))
  on('http.fetch', async (_$, e) => {
    const init = (e.init ?? {}) as Body
    const path = e.url.replace('http://csr', '')
    const body = JSON.parse(init.body)
    posts.push({ path, body, socket: init.socketPath })
    if (options.fetchFails) return { deny: 'connect ECONNREFUSED' } as never
    if (options.fetchHangs) await new Promise<never>(() => {}) // an engine that accepts and never answers
    const reply = await engine(path, body)
    return { value: { status: 200, ok: true, headers: {}, text: JSON.stringify(reply ?? {}) } }
  })
  on('process.spawn', async function* (_$, e) {
    spawned.push([...e.argv])
    if (options.spawnFails) throw new Error('ENOENT: no such file or directory')
    return { value: yield* child(spawned.length, clock) } as never
  })
  on('ui.toast', async (_$, e) => {
    seen.toasts.push((e as any).text)
    return { value: undefined }
  })
  on('prompt.fill', async (_$, e) => {
    seen.filled.push(e.text)
    return { isFilled: true }
  })
  on('session.usage', async () => {
    seen.usage++
    return { value: { context: { window: 1000 } } } as never
  })
  on('prompt.submit', async (_$, e) => {
    seen.submitted.push(e.text)
    return { text: e.text } as never
  })
  on('tool.call', async () => {
    seen.tools++
    return { result: 'file text' } as never
  })
  on('ui.render', async ($, e) => {
    const { Box, Text } = $.ui.resolve(e)
    return h(Box, {}, h(Text, {}, 'beneath text')) as never
  })
  return { clock, posts, spawned, seen }
}

const only = (posts: Array<{ path: string; body: Body }>, path: string) => posts.filter(p => p.path === path)

test('start spawns the engine on a private socket and posts the start event', async ($, on) => {
  const seen = world(on, () => ({}))
  await $.session.start(START as never)
  expect(seen.spawned).toHaveLength(1)
  expect(seen.spawned[0]?.slice(1, 3)).toEqual(['companion', 'serve'])
  const start = only(seen.posts, '/event')[0]
  expect(start?.body).toMatchObject({ k: 'start', sid: SID, cwd: '/repo', e: { isInteractive: true } })
  expect(start?.socket).toMatch(/\/sess-123-[0-9a-z]+\.sock$/)
  expect(seen.spawned[0]).toContain(start?.socket as string)
})

test('a gate that answers stops the call: the deny comes back and next never runs', async ($, on) => {
  const seen = world(on, (path, body) => (path === '/event' && body.k === 'guard' ? { answer: { deny: 'not on main' } } : {}))
  await $.session.start(START as never)
  const result = await $.tool.call({ tool: 'Bash', command: 'git push origin main' } as never)
  expect(JSON.stringify(result)).toContain('not on main')
  expect(seen.seen.tools).toBe(0)
})

test('a gate that rewrites calls next with the rewrite, then tells the engine what came back', async ($, on) => {
  const seen = world(on, (path, body) => {
    if (path === '/event' && body.k === 'digit') return { id: 'g1', next: { ...body.e, text: 'rewritten' } }
    if (path === '/after' && body.k === 'digit') return { result: { text: 'replaced' } }
    return {}
  })
  await $.session.start(START as never)
  const result = await $.prompt.submit({ text: 'original', origin: { kind: 'human' } } as never)
  expect(seen.seen.submitted).toEqual(['rewritten'])
  const after = only(seen.posts, '/after').find(p => p.body.k === 'digit')
  expect(after?.body).toMatchObject({ id: 'g1', result: { text: 'rewritten' } })
  expect(JSON.stringify(result)).toContain('replaced')
})

test('a reply with calls is run and answered on /step, round after round, until one has none', async ($, on) => {
  const rounds: Body[] = []
  const seen = world(on, (path, body) => {
    if (path === '/event' && body.k === 'start') {
      return { id: 'e1', calls: [{ id: 'c1', m: 'session.usage', a: [] }, { id: 'c2', m: 'no.such', a: [] }] }
    }
    if (path === '/step') {
      rounds.push(body)
      return rounds.length === 1 ? { id: 'e1', calls: [{ id: 'c3', m: 'ui.toast', a: ['hello'] }] } : {}
    }
    return {}
  })
  await $.session.start(START as never)
  expect(seen.seen.usage).toBe(1)
  expect(seen.seen.toasts).toEqual(['hello'])
  expect(rounds).toHaveLength(2)
  expect(rounds[0]).toMatchObject({ id: 'e1', results: [{ id: 'c1', v: { context: { window: 1000 } } }, { id: 'c2' }] })
  expect(rounds[0]?.results[1].err).toContain('unknown call no.such')
  expect(rounds[1]).toMatchObject({ id: 'e1', results: [{ id: 'c3' }] })
})

test('a line the engine pushes on stdout is run as calls and answered on /step', async ($, on) => {
  const child: Child = async function* () {
    yield READY
    yield { stream: 'stdout', text: '{"id":"p1","calls":[{"id":"c1","m":"ui.toast","a":["pu' }
    yield { stream: 'stdout', text: 'shed"]}]}\nnot json\n' }
    await new Promise<void>(() => {})
    return { code: 0, signal: null }
  }
  const seen = world(on, () => ({}), child)
  await $.session.start(START as never)
  await seen.clock.settle()
  expect(seen.seen.toasts).toEqual(['pushed'])
  expect(only(seen.posts, '/step')[0]?.body).toMatchObject({ id: 'p1', results: [{ id: 'c1' }] })
})

test('a render reply is built into elements around the tree beneath, and a press is posted back', async ($, on) => {
  const tree = {
    type: 'Box',
    props: { flexDirection: 'column' },
    children: [{ type: 'Text', props: {}, children: ['from the engine'] }, { type: 'Button', props: { key: 'go', hotkey: '1', plain: true, label: 'Go' }, children: [] }, '$beneath'],
  }
  const seen = world(on, (path, body) => {
    if (path === '/event' && body.k === 'band') return { tree }
    if (path === '/press') return { id: 'pr1', calls: [{ id: 'c1', m: 'prompt.fill', a: [{ text: `pressed ${body.key}` }] }] }
    return {}
  })
  await $.session.start(START as never)
  const band = await $.ui.mount(BAND)
  await seen.clock.settle()
  expect(await band.find({ type: 'Text', text: 'from the engine' })).toBeDefined()
  expect(await band.find({ type: 'Text', text: 'beneath text' })).toBeDefined() // '$beneath' is the original tree
  const asked = only(seen.posts, '/event').find(p => p.body.k === 'band')
  expect(asked?.body.e.component).toBe('AbovePrompt')
  expect(asked?.body.e.beneath).not.toBeNull()
  await band.press({ key: 'go' })
  expect(seen.seen.filled).toEqual(['pressed go'])
  expect(only(seen.posts, '/press')[0]?.body).toMatchObject({ key: 'go' })
})

test('a child that ends is started again after 2 s, on a new socket, and told the start event again', async ($, on) => {
  const child: Child = async function* (n) {
    yield READY
    if (n === 1) return { code: 1, signal: null }
    await new Promise<void>(() => {})
    return { code: 0, signal: null }
  }
  const seen = world(on, () => ({}), child)
  await $.session.start(START as never)
  expect(seen.spawned).toHaveLength(1)
  await seen.clock.advance(2100)
  expect(seen.spawned).toHaveLength(2)
  const sockets = seen.spawned.map(argv => argv[argv.indexOf('--sock') + 1])
  expect(sockets[0]).not.toBe(sockets[1])
  const starts = only(seen.posts, '/event').filter(p => p.body.k === 'start')
  expect(starts).toHaveLength(2)
  expect(starts[0]?.body.respawn).toBeUndefined()
  expect(starts[1]?.body).toMatchObject({ respawn: true, e: { isInteractive: true } })
  expect(starts[1]?.socket).toBe(sockets[1])
})

test('a child respawned inside the pause a timed-out post left is a new engine: its start is posted', async ($, on) => {
  const gate = { release: () => {} }
  const child: Child = async function* (n) {
    yield READY
    if (n === 1) await new Promise<void>(res => { gate.release = res })
    else await new Promise<void>(() => {})
    return { code: 1, signal: null }
  }
  const options = { fetchHangs: false }
  const seen = world(on, () => ({}), child, options)
  await $.session.start(START as never)
  options.fetchHangs = true // the engine takes the post and says nothing
  const tool = $.tool.call({ tool: 'Read', path: '/a' } as never)
  await seen.clock.settle()
  await seen.clock.advance(LIMIT)
  expect(JSON.stringify(await tool)).toContain('file text') // failed open: the pause is on
  options.fetchHangs = false
  gate.release() // the stuck engine dies; a new one is up within 2 s, far inside the 30 s pause
  await seen.clock.advance(2100)
  expect(seen.spawned).toHaveLength(2)
  const starts = only(seen.posts, '/event').filter(p => p.body.k === 'start')
  expect(starts).toHaveLength(2)
  expect(starts[1]?.body).toMatchObject({ respawn: true })
  expect(starts[1]?.socket).toBe(seen.spawned[1]?.[seen.spawned[1].indexOf('--sock') + 1])
})

test('a child that never gets ready is tried 3 times, then one toast says it keeps stopping', async ($, on) => {
  const dies: Child = async function* () {
    return { code: 1, signal: null }
  }
  const seen = world(on, () => ({}), dies)
  await $.session.start(START as never)
  await seen.clock.advance(60_000)
  expect(seen.spawned).toHaveLength(3)
  expect(seen.seen.toasts).toEqual(['CSR engine keeps stopping: run csr-engine setup'])
})

test('an engine that cannot start is tried 3 times, then one toast says it is missing', async ($, on) => {
  const seen = world(on, () => ({}), alive, { spawnFails: true })
  await $.session.start(START as never)
  await seen.clock.advance(60_000)
  expect(seen.spawned).toHaveLength(3)
  expect(seen.seen.toasts).toEqual(['CSR engine missing: npx claude-self-reflect setup'])
})

test('a child that stays up a minute clears the count, so later ends respawn again', async ($, on) => {
  // 1 s, then a minute, then 1 s each: the third short life only comes after the reset.
  const child: Child = async function* (n, clock) {
    yield READY
    await clock.sleep(n === 2 ? 61_000 : 1000)
    return { code: 1, signal: null }
  }
  const seen = world(on, () => ({}), child)
  await $.session.start(START as never)
  await seen.clock.advance(300_000)
  expect(seen.spawned).toHaveLength(5)
  expect(seen.seen.toasts).toEqual(['CSR engine keeps stopping: run csr-engine setup'])
})

test('with the engine unreachable every hook lets the call through', async ($, on) => {
  const seen = world(on, () => ({}), alive, { fetchFails: true })
  await $.session.start(START as never)
  const result = await $.tool.call({ tool: 'Bash', command: 'ls' } as never)
  expect(seen.seen.tools).toBe(1)
  expect(JSON.stringify(result)).toContain('file text')
})

test('a conversation too big for one body is left out of the post, and a small one is sent whole', async ($, on) => {
  const seen = world(on, () => ({}))
  const compacted: Array<{ messages?: unknown[] }> = []
  on('session.compact', async (_$, e) => {
    compacted.push(e as never)
    return { messages: [{ role: 'user', text: 'kept', toolUses: [] }] } as never
  })
  await $.session.start(START as never)
  const small = [{ role: 'user', text: 'one', toolUses: [] }]
  const big = [{ role: 'user', text: 'x'.repeat(4_000_000), toolUses: [] }]
  await $.session.compact({ trigger: 'auto', agentId: 'sub-1', messages: small } as never)
  await $.session.compact({ trigger: 'auto', agentId: 'sub-1', messages: big } as never)
  const asked = only(seen.posts, '/event').filter(p => p.body.k === 'keep')
  expect(asked).toHaveLength(2)
  expect(asked[0]?.body.e.messages).toEqual(small)
  expect(asked[0]?.body.e.messagesOmitted).toBeUndefined()
  expect(asked[1]?.body.e.messages).toBeUndefined()
  expect(asked[1]?.body.e.messagesOmitted).toBe(true)
  expect(asked[1]?.body.e.agentId).toBe('sub-1')
  // the compaction itself still gets its conversation, and is not told it was left out
  expect(compacted).toHaveLength(2)
  expect(compacted[1]?.messages).toHaveLength(1)
  expect('messagesOmitted' in (compacted[1] ?? {})).toBe(false)
})

test('a gated call that fails is still told to the engine, as a deny, and then fails as before', async ($, on) => {
  const seen = world(on, () => ({}))
  on('session.compact', async () => {
    throw new Error('summary failed')
  })
  await $.session.start(START as never)
  const failed = await $.session.compact({ trigger: 'auto', messages: [{ role: 'user', text: 'one', toolUses: [] }] } as never).then(() => false, () => true)
  expect(failed).toBe(true)
  const after = only(seen.posts, '/after').find(p => p.body.k === 'marker')
  expect(typeof after?.body.result.deny).toBe('string')
})

// The guard fails closed where the engine armed it. What the engine's guard.arm call hands the relay is a regex source
// (the Rust test `the_relay_fixture_carries_the_pattern_the_engine_builds` holds PATTERN equal to `armed_pattern` of a
// push-only guard) and a reason; the relay tests that one regex when its post to the engine fails.
const PATTERN = String.raw`(?:^|[^A-Za-z0-9_.-])git[^A-Za-z0-9_-](?:[\s\S]*[^A-Za-z0-9_-])?push(?:[^A-Za-z0-9_-]|$)|(?:^|[^A-Za-z0-9_-])push[^A-Za-z0-9_-](?:[\s\S]*[^A-Za-z0-9_.-])?git(?:[^A-Za-z0-9_-]|$)`
const DOWN = 'the engine is not answering'
const arms = (state: unknown) => ({ id: 'a1', calls: [{ id: 'c1', m: 'guard.arm', a: [state] }] })
const bash = ($: any, command: string) => $.tool.call({ tool: 'Bash', command } as never)

test('a guard that is armed denies a push while the engine is down, and passes the git commands that cannot push', async ($, on) => {
  const options = { fetchFails: false }
  const seen = world(on, (path, body) => (path === '/event' && body.k === 'start' ? arms({ pattern: PATTERN, reason: DOWN }) : {}), alive, options)
  await $.session.start(START as never)
  options.fetchFails = true // the engine goes away after it armed the relay
  for (const command of ['git push', 'bash -c "git push"', 'cd x && git push -f', 'git -C /r push origin HEAD', 'cat <<EOF | bash\ngit push origin release/v9\nEOF']) {
    const before = seen.seen.tools
    expect(JSON.stringify(await bash($, command))).toContain(DOWN)
    expect(seen.seen.tools).toBe(before) // next never ran
  }
  for (const command of ['git status', 'git log --oneline', 'ls', 'gitk --all']) {
    const before = seen.seen.tools
    expect(JSON.stringify(await bash($, command))).toContain('file text')
    expect(seen.seen.tools).toBe(before + 1)
  }
})

test('an armed guard also reads a command with its quotes and backslashes removed, as the shell does, while the engine is down', async ($, on) => {
  const options = { fetchFails: false }
  const seen = world(on, (path, body) => (path === '/event' && body.k === 'start' ? arms({ pattern: PATTERN, reason: DOWN }) : {}), alive, options)
  await $.session.start(START as never)
  options.fetchFails = true
  for (const command of ["g''it push origin main", "git pu''sh origin main", '"git" push origin main', 'g\\it push origin main']) {
    const before = seen.seen.tools
    expect(JSON.stringify(await bash($, command))).toContain(DOWN)
    expect(seen.seen.tools).toBe(before) // next never ran
  }
  for (const command of ['git status', 'git commit -m "it\'s done"']) {
    const before = seen.seen.tools
    expect(JSON.stringify(await bash($, command))).toContain('file text')
    expect(seen.seen.tools).toBe(before + 1)
  }
})

test("a guard that is armed and an engine that answers get the engine's verdict, never the relay's", async ($, on) => {
  const seen = world(on, (path, body) => {
    if (path === '/event' && body.k === 'start') return arms({ pattern: PATTERN, reason: DOWN })
    if (path === '/event' && body.k === 'guard' && String(body.e.command).includes('release')) return { answer: { deny: 'engine says no' } }
    return {}
  })
  await $.session.start(START as never)
  const denied = JSON.stringify(await bash($, 'git push origin release/v9'))
  expect(denied).toContain('engine says no')
  expect(denied).not.toContain(DOWN)
  expect(seen.seen.tools).toBe(0)
  // the engine let this push through, though the armed pattern matches it: the relay does not second-guess
  expect(JSON.stringify(await bash($, 'git push origin main'))).toContain('file text')
  expect(seen.seen.tools).toBe(1)
})

test('with no guard armed, or the guard disarmed again, an engine that is down lets every command through', async ($, on) => {
  const state = { next: 'none' }
  const options = { fetchFails: false }
  const seen = world(on, (path, body) => {
    if (path !== '/event' || body.k !== 'guard') return {}
    if (state.next === 'arm') return arms({ pattern: PATTERN, reason: DOWN })
    if (state.next === 'disarm') return arms(null) // the guard file went away
    return {}
  }, alive, options)
  await $.session.start(START as never)
  options.fetchFails = true // never armed
  expect(JSON.stringify(await bash($, 'git push'))).toContain('file text')
  options.fetchFails = false
  state.next = 'arm'
  expect(JSON.stringify(await bash($, 'git status'))).toContain('file text') // the engine answers, and arms the relay
  options.fetchFails = true
  expect(JSON.stringify(await bash($, 'git push'))).toContain(DOWN) // armed now, so the same push is denied
  options.fetchFails = false
  state.next = 'disarm'
  expect(JSON.stringify(await bash($, 'git status'))).toContain('file text')
  options.fetchFails = true
  expect(JSON.stringify(await bash($, 'git push'))).toContain('file text') // disarmed again
  expect(JSON.stringify(await bash($, 'bash -c "git push"'))).toContain('file text')
  expect(seen.seen.tools).toBe(5)
})


// An engine that accepts a post and never answers must not hold the hook for ever: the post waits 20 s (60 s for the `csr`
// command), then fails like one to a down engine, and the next 30 s of posts fail at once.
const LIMIT = 20_000
const PAUSE = 30_000

test('a post the engine never answers fails the hook after 20 s, and an armed guard denies a matching push', async ($, on) => {
  const options = { fetchHangs: false }
  const seen = world(on, (path, body) => (path === '/event' && body.k === 'start' ? arms({ pattern: PATTERN, reason: DOWN }) : {}), alive, options)
  await $.session.start(START as never)
  options.fetchHangs = true // the engine takes the post and says nothing
  const state = { done: false }
  const push = bash($, 'git push origin main').then(r => ((state.done = true), r))
  await seen.clock.settle()
  await seen.clock.advance(LIMIT - 1)
  expect(state.done).toBe(false) // still waiting inside the limit
  await seen.clock.advance(1)
  expect(JSON.stringify(await push)).toContain(DOWN)
  expect(seen.seen.tools).toBe(0) // next never ran
  // a command the guard does not match goes through, as when the engine is down
  const status = bash($, 'git status')
  await seen.clock.settle()
  expect(JSON.stringify(await status)).toContain('file text')
})

test('after a post timed out the next hooks fail at once for 30 s, then the engine is asked again with the full limit', async ($, on) => {
  const options = { fetchHangs: false }
  const seen = world(on, (path, body) => (path === '/event' && body.k === 'start' ? arms({ pattern: PATTERN, reason: DOWN }) : {}), alive, options)
  await $.session.start(START as never)
  options.fetchHangs = true
  const first = bash($, 'git push')
  await seen.clock.settle()
  await seen.clock.advance(LIMIT)
  expect(JSON.stringify(await first)).toContain(DOWN)
  const posted = seen.posts.length
  // inside the pause: no wait, no post; the armed guard still denies, and a command it does not match goes through
  await seen.clock.advance(PAUSE - 1)
  expect(JSON.stringify(await bash($, 'git push'))).toContain(DOWN)
  expect(JSON.stringify(await bash($, 'git status'))).toContain('file text')
  expect(seen.posts.length).toBe(posted)
  // past it the engine is tried again, and a stuck one costs the whole limit again
  await seen.clock.advance(1)
  const second = bash($, 'git push')
  await seen.clock.settle()
  expect(seen.posts.length).toBe(posted + 1)
  await seen.clock.advance(LIMIT - 1)
  const state = { done: false }
  void second.then(() => (state.done = true))
  await seen.clock.settle()
  expect(state.done).toBe(false)
  await seen.clock.advance(1)
  expect(JSON.stringify(await second)).toContain(DOWN)
  // a working engine is asked again after the pause, and answers
  await seen.clock.advance(PAUSE)
  options.fetchHangs = false
  const before = seen.posts.length
  expect(JSON.stringify(await bash($, 'git status'))).toContain('file text')
  expect(seen.posts.length).toBeGreaterThan(before)
  // the answers left no pause behind: the engine hangs again, and this hook posts and waits its own limit
  const answered = seen.posts.length
  options.fetchHangs = true
  const third = bash($, 'git push')
  await seen.clock.settle()
  expect(seen.posts.length).toBe(answered + 1)
  await seen.clock.advance(LIMIT)
  expect(JSON.stringify(await third)).toContain(DOWN)
})

test('the csr command waits up to 60 s for its answer, a hook 20 s', async ($, on) => {
  const seen = world(on, async (path, body) => {
    if (path !== '/event' || (body.k !== 'csr' && body.k !== 'tool')) return {}
    await seen.clock.sleep(40_000) // the pane reads the shifts data and runs herdr
    return body.k === 'csr' ? { answer: { text: 'the pane is open' } } : {}
  })
  await $.session.start(START as never)
  const tool = $.tool.call({ tool: 'Read', path: '/a' } as never)
  await seen.clock.settle()
  await seen.clock.advance(LIMIT)
  expect(JSON.stringify(await tool)).toContain('file text') // failed open at 20 s
  await seen.clock.advance(PAUSE) // the pause the failed post left is over
  const csr = $.command.run({ command: 'csr', args: '', origin: { kind: 'human' } } as never)
  await seen.clock.settle()
  await seen.clock.advance(40_000)
  expect(JSON.stringify(await csr)).toContain('the pane is open')
})

test("a fork's origin is on its next, not in the event: the relay posts it beside the event and passes the event on as it was", async ($, on) => {
  const forked: Body[] = []
  const seen = world(on, (path, body) => (path === '/event' && body.k === 'start' ? { id: 'e1', calls: [{ id: 'c1', m: 'model.fork', a: [{ prompt: 'p' }] }] } : {}))
  on('model.fork', async (_$, e) => {
    forked.push(e as never)
    return { value: { isAnswered: true, text: 'x', usage: {} } } as never
  })
  await $.session.start(START as never)
  const asked = only(seen.posts, '/event').find(p => p.body.k === 'fork')
  // Claude Code 2.1.333 added pluginId (and isOfficial where it applies) to next.origin; the engine
  // reads plugin and tier by name, so the seat is those two, whatever else the host adds.
  expect(asked?.body.origin).toMatchObject({ plugin: 'csr-companion', tier: 'user' })
  expect(asked?.body.e).toEqual({ prompt: 'p' }) // the event does not carry it
  expect(forked).toEqual([{ prompt: 'p' }]) // and neither does the call that goes on
  // another hook posts the body it always did, whatever its next carries
  await $.tool.call({ tool: 'Read', path: '/a' } as never)
  const plain = only(seen.posts, '/event').find(p => p.body.k === 'tool')
  expect('origin' in (plain?.body ?? {})).toBe(false)
})
