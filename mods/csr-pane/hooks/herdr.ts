// One Self-Reflect pane per session. Setup installs both panes: the herdr pane (drawn by the
// engine in a herdr split, opened by the csr-companion plugin) and this mod's pane. Inside herdr,
// where the herdr pane is live or about to open, the mod opens no pane by itself; a `/csr-pane` the
// person types still opens it. The band above the prompt is for a session with no pane in view:
// while the herdr pane is on screen it is not drawn, whoever asked for what.
import type { EngineInterface } from 'claude-code'

/** The `pane` option: who shows Self-Reflect's pane in this session. */
export type PaneChoice = 'auto' | 'mod' | 'herdr'

/** How long, after a session starts inside herdr, the mod waits for the herdr pane to appear. */
export const HERDR_GRACE_MS = 20_000

/** Where this session runs, read once when it starts. */
export type Place = {
  /** This session runs inside a herdr pane (its variables are set). */
  inHerdr: boolean
  /** The herdr pane this session runs in, and the herdr program. */
  pane: string
  bin: string
  home: string
}

/** What the mod knows of the herdr pane for this session. */
export type HerdrSight = {
  /** This session runs inside a herdr pane. */
  inHerdr: boolean
  /** The Self-Reflect pane for this session runs: its record names a living process. */
  live: boolean
  /** That pane is on screen beside this session: in the same tab, nothing zoomed over it. */
  visible: boolean
  /** The pid the record named at the last full look, and when that was. */
  pid?: number
  at?: number
}

export const NOWHERE: Place = { inHerdr: false, pane: '', bin: 'herdr', home: '' }
export const UNSEEN: HerdrSight = { inHerdr: false, live: false, visible: false }

/**
 * Whether the mod stands down: `herdr` always, `mod` never; `auto` inside herdr while the herdr
 * pane is live, or while it may still be opening (the first `HERDR_GRACE_MS` of the session).
 */
export function standsDown(choice: PaneChoice, sight: Pick<HerdrSight, 'inHerdr' | 'live'>, sinceStart: number): boolean {
  if (choice === 'herdr') return true
  if (choice === 'mod') return false
  if (!sight.inHerdr) return false
  return sight.live || sinceStart < HERDR_GRACE_MS
}

/** The pid in a herdr pane's pid file (`{"pid":77287}`), or undefined. */
export function pidOf(text: string): number | undefined {
  try {
    const pid = (JSON.parse(text) as { pid?: unknown }).pid
    return typeof pid === 'number' && Number.isInteger(pid) && pid > 1 ? pid : undefined
  } catch {
    return undefined
  }
}

// A running pane touches its record every 5 s, asleep or awake. A record touched this lately has
// a living pane behind it, and no process is started to ask.
const FRESH_MS = 15_000
// How long an answer about the same pid stands. Between two full looks only the record is read,
// so a pane that closes (it takes its record with it) or opens is seen at the next look.
const RELOOK_MS = 10_000
// `ps` counts whole seconds.
const SLACK_MS = 2000

/** The seconds in `ps -o etime=`: "03:53", "20:33:34", "1-20:33:34". */
export function etimeSeconds(text: string): number | undefined {
  const m = /^\s*(?:(?:(\d+)-)?(\d+):)?(\d+):(\d+)\s*$/.exec(text)
  if (!m) return undefined
  const [d, h, min, s] = m.slice(1).map(v => Number(v ?? 0))
  return (((d ?? 0) * 24 + (h ?? 0)) * 60 + (min ?? 0)) * 60 + (s ?? 0)
}

/** Reads this session's place from its environment. */
export async function placeOf($: EngineInterface): Promise<Place> {
  // Each name spelled out: the engine lists what a mod reads from the environment.
  const [pane, session, socket, bin, home] = await Promise.all([
    $.env.get('HERDR_PANE_ID').catch(() => undefined),
    $.env.get('HERDR_SESSION').catch(() => undefined),
    $.env.get('HERDR_SOCKET_PATH').catch(() => undefined),
    $.env.get('HERDR_BIN_PATH').catch(() => undefined),
    $.env.get('HOME').catch(() => undefined),
  ])
  return { inHerdr: !!(pane || session || socket), pane: pane ?? '', bin: bin || 'herdr', home: home ?? '' }
}

async function answerOf($: EngineInterface, argv: string[]): Promise<string | undefined> {
  const out = await $.process.run(argv, { timeoutMs: 2000 }).catch(() => undefined)
  return out?.exitCode === 0 ? out.stdout : undefined
}

/**
 * Whether the process the record names is the pane that wrote it. What the program is called does
 * not matter. A record a crash left behind goes stale, and a later process that took its pid
 * started after the record was last touched.
 */
async function lives($: EngineInterface, record: string, pid: number, now: number): Promise<boolean> {
  const beat = (await $.fs.stat(record).catch(() => undefined))?.mtimeMs
  if (beat === undefined) return false
  if (now - beat < FRESH_MS) return true
  const ran = etimeSeconds((await answerOf($, ['/bin/ps', '-p', String(pid), '-o', 'etime='])) ?? '')
  return ran !== undefined && now - ran * 1000 <= beat + SLACK_MS
}

type Listed = { result?: { panes?: { pane_id?: string; agent_session?: { value?: string } | null }[] } }
type Layout = { result?: { layout?: { zoomed?: boolean; panes?: { pane_id?: string }[] } } }
type Processes = { result?: { process_info?: { foreground_processes?: { pid?: number }[] } } }

/** Whether the pane is on screen beside this session. Where herdr does not say, a living pane is. */
async function inView($: EngineInterface, place: Place, sid: string, pid: number): Promise<boolean> {
  const ask = async (...what: string[]): Promise<unknown> => {
    try {
      return JSON.parse((await answerOf($, [place.bin, 'pane', ...what])) ?? '')
    } catch {
      return undefined
    }
  }
  // The pane herdr shows this session in. The variable alone can name another one: a session kept
  // in the background is shown where the person opens it. It counts where herdr knows no other.
  const listed = ((await ask('list')) as Listed | undefined)?.result?.panes ?? []
  const own = listed.find(p => p.agent_session?.value === sid) ?? listed.find(p => p.pane_id === place.pane && !p.agent_session?.value)
  if (!own?.pane_id) return true
  const mine = own.pane_id
  const layout = ((await ask('layout', '--pane', mine)) as Layout | undefined)?.result?.layout
  if (!layout?.panes) return true
  if (layout.zoomed) return false
  const others = layout.panes.map(p => p.pane_id ?? '').filter(id => id !== '' && id !== mine)
  const held = await Promise.all(others.map(async id => ((await ask('process-info', '--pane', id)) as Processes | undefined)?.result?.process_info?.foreground_processes))
  return held.some(ps => !ps || ps.some(p => p.pid === pid))
}

/**
 * Looks for this session's pane by its record
 * (`~/.claude-self-reflect/csr-companion/panes/<sid>.json`, one per session, written by the pane
 * and removed when it exits), then for the process it names, then for where herdr shows it.
 */
export async function lookForHerdr($: EngineInterface, place: Place, sid: string, last: HerdrSight): Promise<HerdrSight> {
  const none: HerdrSight = { inHerdr: place.inHerdr, live: false, visible: false }
  if (!place.inHerdr || place.home === '' || sid === '') return none
  const record = `${place.home}/.claude-self-reflect/csr-companion/panes/${sid}.json`
  const text = await $.fs.read(record).catch(() => '')
  const pid = pidOf(typeof text === 'string' ? text : '')
  if (pid === undefined) return none
  const now = await $.clock.now()
  if (last.pid === pid && last.at !== undefined && now - last.at < RELOOK_MS) return last
  const live = await lives($, record, pid, now)
  return { inHerdr: true, live, visible: live && (await inView($, place, sid, pid)), pid, at: now }
}
