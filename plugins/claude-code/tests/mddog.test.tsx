import { expect, mock, test } from 'claude-code/testing'
import type { Child, ChildPiece, On } from 'claude-code'
import { PROTOCOL, tooOld, type Ask, type Out, type Picture } from '../hooks/headless'
import { register } from '../hooks/register'
import { png, webp } from './headless.fixture'

const PANE = {
  plugin: 'mddog',
  component: 'Pane',
  requestId: 'mddog',
  surface: 'terminal',
  props: {
    title: 'doc.md',
    isFocused: false,
    bodyColumns: 40,
    placement: 'dock',
    scroll: { offset: 0, bodyRows: 20 },
    view: {},
  },
} as const

type Tile = Picture & { rows: number; small?: Picture }
type Page = { tiles: Tile[]; keep?: number }

const line = ({ keep = 1000, tiles }: Page, drawn: number[], page = 1) =>
  `${JSON.stringify({
    protocol: PROTOCOL,
    keep,
    page,
    rows: tiles.reduce((n, t) => n + t.rows, 0),
    tileRows: tiles[0]?.rows ?? 1,
    width: tiles[0]?.width ?? 640,
    rowHeight: (tiles[0]?.height ?? 0) / (tiles[0]?.rows ?? 1) || 32,
    tiles: drawn.flatMap(tile => {
      const { rows: _, ...t } = tiles[tile] ?? { file: '', rows: 0 }
      return t.file ? [{ tile, ...t }] : []
    }),
  } satisfies Out)}\n`

// mdd as the plugin meets it: `answer` gives what each child prints at the start (no request) and for each request.
function child(on: On, answer: (want: number[] | undefined, argv: string[], line?: number) => string | undefined, onOpen = () => {}) {
  const log = { argv: [] as string[][], asked: [] as number[][], lines: [] as number[], print: (_text: string) => {}, exit: () => {} }
  type Pipe = { argv: string[]; token?: Child; pieces: ChildPiece[]; wake?: () => void }
  const pipes: Pipe[] = []
  // The runtime makes the token after the open is answered, so a child gets its own at the first use.
  const pipe = (e: { token: Child; subject: { argv: readonly string[] } }) => {
    const p = pipes.find(p => p.token === e.token) ?? pipes.find(p => !p.token && p.argv.join() === e.subject.argv.join())
    if (!p) throw new Error('no such child')
    p.token = e.token
    return p
  }
  const say = (p: Pipe, piece: ChildPiece) => {
    p.pieces.push(piece)
    p.wake?.()
  }
  on('process.open', (_, e) => {
    const p: Pipe = { argv: [...e.argv], pieces: [] }
    log.argv.push(p.argv)
    onOpen()
    pipes.push(p)
    log.print = text => say(p, { stream: 'stdout', text })
    log.exit = () => say(p, { exit: { code: 0, signal: null } })
    const text = answer(undefined, p.argv)
    if (text) log.print(text)
    return { value: {} }
  })
  on('process.send', (_, e) => {
    const p = pipe(e)
    const { want, line } = JSON.parse(e.text) as Ask
    if (line === undefined) log.asked.push(want)
    else log.lines.push(line)
    const text = answer(want, p.argv, line)
    if (text) say(p, { stream: 'stdout', text })
    return { value: undefined }
  })
  on('process.read', async (_, e) => {
    const p = pipe(e)
    if (p.pieces.length === 0) await new Promise<void>(wake => (p.wake = wake))
    return { value: p.pieces.shift() ?? { exit: { code: 0, signal: null } } }
  })
  on('process.close', (_, e) => {
    pipe(e).wake?.()
    return { value: undefined }
  })
  return log
}

const mdd = (on: On, page: Page, onOpen?: () => void) => child(on, want => line(page, want ?? []), onOpen)

const mddog = (args: string) =>
  ({ command: 'mddog', args, origin: { kind: 'composer' }, presentation: { isFullscreen: true, columns: 160 } }) as const

test('/mddog shows the tiles mddog prints and tells the model the file', async ($, on) => {
  const clock = mock.clock(on)
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', (_, e) => ({ value: e.path.endsWith('doc.md') }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  const page = { tiles: [{ file: '/tmp/t/1-0.png', rows: 100 }, { file: '/tmp/t/1-1.png', rows: 7 }] }
  const run = child(on, want => (want ? line(page, want) : line(page, []).slice(0, 40)))

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  expect((await $.command.run(mddog('typo.md'))).text).toContain('does not exist')
  const ran = await $.command.run(mddog('doc.md'))
  expect(ran.context?.join(' ')).toContain('doc.md')
  expect((await $.command.run(mddog('@doc.md'))).text).toBe('Opened doc.md in the mddog pane.')

  const ui = await $.ui.mount(PANE)
  expect(await ui.find({ type: 'Text', text: /Rendering/ })).toBeTruthy()
  run.print(line(page, []).slice(40))
  await clock.settle()
  expect(run.argv[0]?.slice(-2)).toEqual(['40', 'doc.md'])
  expect(run.asked).toEqual([[0, 1]])
  run.exit()
  await clock.settle()
  const tile = await ui.find({ type: 'Image', key: 'tile-1' })
  expect(tile?.props.rows).toBe(7)
  expect((await ui.find({ type: 'Box', key: 'row-1' }))?.props.height).toBe(7)
  expect(await ui.find({ type: 'Text', text: /To scroll|PgUp PgDn/ })).toBeFalsy()
  expect((await ui.find({ type: 'Text', text: /stopped/ }))?.text).toContain('Run /mddog again')
  await ui.unmount()
})

test('a refused open tool leaves /mddog registered and the session start passed on', async () => {
  const handlers = new Map<string, Function>()
  register(((name: string, ...rest: unknown[]) => handlers.set(name, rest.at(-1) as Function)) as unknown as On, {})
  const commands: string[] = []
  const logged: string[] = []
  const $ = {
    ui: { log: (text: string, o: { to: string }) => logged.push(`${o.to}: ${text}`) },
    command: { register: async (c: { name: string }) => commands.push(c.name) },
    tool: { register: () => Promise.reject(new Error('allowedMcpServers (managed): plugins outside policy may not add tools')) },
  }
  const passed = await handlers.get('session.start')?.($, { cwd: '/work' }, async () => 'next')
  expect(passed).toBe('next')
  expect(commands).toEqual(['mddog'])
  expect(logged.join('\n')).toContain('debug: mddog: the open tool')
})

test('the model opens a file in the pane with the open tool', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('tool.register', (_, e) => ({ value: { tool: `mcp__mddog__${e.name}` } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('fs.exists', (_, e) => ({ value: e.path.endsWith('notes/plan.md') }))
  on('session.cwd', () => ({ value: '/work' }))
  const { argv: spawned } = mdd(on, { tiles: [{ file: '/tmp/t/1-0.png', rows: 12 }] })

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  const missing = await $.tool.call({ tool: 'mcp__mddog__open', path: ' ' })
  expect(missing.isError).toBe(true)
  expect(missing.text).toContain('path')
  expect((await $.tool.call({ tool: 'mcp__mddog__open', path: 'nope.md' })).text).toContain('does not exist')

  const ran = await $.tool.call({ tool: 'mcp__mddog__open', path: 'notes/plan.md' })
  expect(String(ran.result)).toContain('notes/plan.md')

  const ui = await $.ui.mount({ ...PANE, props: { ...PANE.props, title: 'plan.md' } })
  expect(spawned[0]?.slice(-2)).toEqual(['40', 'notes/plan.md'])
  expect((await ui.find({ type: 'Image', key: 'tile-0' }))?.props.rows).toBe(12)
  await ui.unmount()
})

type Handler = (...args: unknown[]) => Promise<unknown>

// The plugin over a stand-in for the engine, because the test kit can't answer a plugin's own $.ui.scroll.
// `drawn` is the tree's height in rows at each scroll.
function seat(surface: 'terminal' | 'desktop', page: Page, at: (line: number) => object | undefined, drawn: (scroll: number) => number, unreadable?: string) {
  const handlers = new Map<string, Handler>()
  register(((name: string, ...rest: unknown[]) => handlers.set(name, rest.at(-1) as Handler)) as unknown as On, {})
  const log = { opens: 0, page: 1, lines: [] as number[], offsets: [] as number[], print: (_: string) => {} }
  const props = { ...PANE.props, bodyColumns: surface === 'desktop' ? 80 : 40 }
  const draw = () => void handlers.get('ui.render')?.($, { ...PANE, surface, props }, () => {})
  const $ = {
    session: { cwd: async () => '/work' },
    fs: { exists: async () => true, read: async () => ({ base64: 'AAAA' }) },
    clock: { sleep: async () => {}, after: () => ({ cancel: () => {} }) },
    process: {
      open: async () => {
        log.opens++
        const pieces = [unreadable ?? line(page, [])]
        let wake = () => {}
        log.print = text => (pieces.push(text), wake())
        return { token: { pieces, wait: () => new Promise<void>(r => (wake = r)) } }
      },
      read: async ({ token }: { token: { pieces: string[]; wait: () => Promise<void> } }) => {
        if (token.pieces.length === 0) await token.wait()
        return { stream: unreadable ? 'stderr' : 'stdout', text: token.pieces.splice(0).join('') }
      },
      send: async (e: { text: string }) => {
        const ask = JSON.parse(e.text) as Ask
        if (ask.line === undefined) return log.print(line(page, ask.want, log.page))
        log.lines.push(ask.line)
        const answer = at(ask.line)
        if (answer) log.print(`${JSON.stringify({ ...JSON.parse(line(page, [], log.page)), at: { line: ask.line, ...answer } })}\n`)
      },
      close: async () => {},
    },
    ui: {
      open: async () => ({ isPlaced: true }),
      invalidate: draw,
      resolve: () => ({ Box: 'Box', Text: 'Text', Image: 'Image', Svg: 'Svg' }),
      scroll: async () => {
        const e = { component: 'Pane', requestId: 'mddog', offset: 0, by: 0, bodyRows: 20, contentRows: drawn(log.offsets.length), origin: { kind: 'plugin', name: 'mddog' } }
        return handlers.get('ui.scroll')?.($, e, async (e: { offset: number }) => (log.offsets.push(e.offset), {}))
      },
    },
  }
  const open = async (path: string, line?: number) => {
    const ran = (await handlers.get('tool.run')?.($, { tool: 'mcp__mddog__open', path, line })) as { result?: string; deny?: string } | undefined
    return ran?.result ?? ran?.deny ?? ''
  }
  return { log, open, end: () => handlers.get('session.end')?.($, {}, () => {}) }
}

test('the open tool scrolls to a line, and keeps the mdd of a file that already shows', async () => {
  const page = { tiles: [{ file: '/tmp/t/1-0.png', rows: 100 }, { file: '/tmp/t/1-1.png', rows: 57 }] }
  const { log, open, end } = seat('terminal', page, n => (n > 57 ? { error: 'plan.md has 57 lines' } : { row: n * 2 }), () => 157)
  expect(await open('notes/plan.md', 42)).toContain('scrolled to line 42')
  expect(log).toMatchObject({ opens: 1, lines: [42], offsets: [84] })
  // The same line again scrolls again: the user may have moved the pane since.
  expect(await open('/work/./notes//plan.md', 42)).toContain('scrolled to line 42')
  expect(await open('notes/plan.md')).not.toContain('scrolled')
  const past = await open('./notes/plan.md', 58)
  expect(past).toContain('mddog error')
  expect(past).toContain('plan.md has 57 lines')
  expect(log).toMatchObject({ opens: 1, lines: [42, 42, 58], offsets: [84, 84] })
  expect(await open('other.md', 3)).toContain('scrolled to line 3')
  expect(log).toMatchObject({ opens: 2, offsets: [84, 84, 6] })
  await end()
})

test('the open tool says why a file shows no page, without waiting for one', async () => {
  const { open, end } = seat('terminal', { tiles: [] }, () => undefined, () => 1, "mdd: can't read notes: it's a directory\n")
  expect(await open('notes', 3)).toContain("can't read notes")
  await end()
})

test('an error about the page before is asked again on the new one', async () => {
  const page = { tiles: [{ file: '/tmp/t/1-0.png', rows: 100 }] }
  const { log, open, end } = seat('terminal', page, n => {
    if (log.lines.length > 1) return { row: n }
    const { print } = log
    log.print = text => print(text + line(page, [], (log.page = 2)))
    return { error: 'plan.md has 4 lines' }
  }, () => 100)
  expect(await open('plan.md', 5)).toContain('scrolled to line 5')
  expect(log.lines).toEqual([5, 5])
  await end()
})

test('the open tool refuses a line that is not a whole number from 1', async () => {
  const { log, open, end } = seat('terminal', { tiles: [{ file: '/tmp/t/1-0.png', rows: 9 }] }, () => ({ row: 0 }), () => 9)
  for (const line of ['7', 1.5, 0, -1, NaN, null]) expect(await open('plan.md', line as number)).toContain('line must be')
  expect(log.opens).toBe(0)
  await end()
})

test('on the desktop a line lands in the rows the app drew, once their number holds', async () => {
  // 200 mdd rows of 16 px are 3,200 px: 160 rows of 20 px. The app still reports the page before at first.
  const tiles = Array.from({ length: 20 }, (_, i) => ({ file: `/tmp/t/1-${i}.webp`, rows: 10, width: 1392, height: 320, bytes: 3 }))
  const { log, open, end } = seat('desktop', { tiles }, () => ({ row: 100 }), n => (n < 2 ? 80 : 160))
  expect(await open('plan.md', 42)).toContain('scrolled to line 42')
  expect(log.offsets[0]).toBe(40)
  expect(log.offsets.at(-1)).toBe(80)
  expect(log.lines).toEqual([42])
  await end()
})

test('the open tool gives up on a line without an answer, and a newer call ends the one before', async () => {
  const { log, open, end } = seat('terminal', { tiles: [{ file: '/tmp/t/1-0.png', rows: 100 }] }, n => (n === 1 ? undefined : { row: n }), () => 100)
  expect(await open('plan.md', 1)).toContain('within 15 seconds')
  expect(log.lines).toEqual([1])
  await end()

  const again = seat('terminal', { tiles: [{ file: '/tmp/t/1-0.png', rows: 100 }] }, n => ({ row: n }), () => 100)
  const [first, second] = await Promise.all([again.open('plan.md', 5), again.open('plan.md', 6)])
  expect(first).toContain('a newer request came first')
  expect(second).toContain('scrolled to line 6')
  expect(again.log.offsets).toEqual([6])
  await again.end()
})

test('only the tiles nearest the view are mounted, so the images stay under the terminal storage limit', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  const tiles = Array.from({ length: 10 }, (_, i) => ({ file: `/tmp/t/1-${i}.png`, rows: 50 }))
  mdd(on, { keep: 2, tiles })

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const top = await $.ui.mount(PANE)
  for (const i of [0, 1]) expect(await top.find({ type: 'Image', key: `tile-${i}` })).toBeTruthy()
  expect(await top.find({ type: 'Image', key: 'tile-2' })).toBeFalsy()
  await top.unmount()

  const middle = await $.ui.mount({ ...PANE, props: { ...PANE.props, scroll: { offset: 260, bodyRows: 20 } } })
  for (const i of [4, 5]) expect(await middle.find({ type: 'Image', key: `tile-${i}` })).toBeTruthy()
  for (const i of [0, 1, 6]) expect(await middle.find({ type: 'Image', key: `tile-${i}` })).toBeFalsy()
  await middle.unmount()
})

test('a child that a newer render aborts starts again', async ($, on) => {
  let spawns = 0
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  mdd(on, { tiles: [{ file: '/tmp/t/1-0.png', rows: 12 }] }, () => {
    if (++spawns === 1) throw new Error('aborted')
  })

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const ui = await $.ui.mount(PANE)
  expect((await ui.find({ type: 'Image', key: 'tile-0' }))?.props.rows).toBe(12)
  expect(spawns).toBe(2)
  expect(await ui.find({ type: 'Text', text: /couldn't run/ })).toBeFalsy()
  await ui.unmount()
})

test('a child that keeps failing to start ends in an error until the next /mddog', async ($, on) => {
  let spawns = 0
  const clock = mock.clock(on)
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  let failing = true
  mdd(on, { tiles: [{ file: '/tmp/t/1-0.png', rows: 12 }] }, () => {
    spawns++
    if (failing || spawns === 5) throw new Error('aborted')
  })

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const ui = await $.ui.mount(PANE)
  for (let i = 0; i < 4; i++) await clock.settle()
  expect((await ui.find({ type: 'Text', text: /couldn't run/ }))?.text).toContain("couldn't run mdd:")
  expect(spawns).toBe(4)

  failing = false
  await $.command.run(mddog('doc.md'))
  for (let i = 0; i < 4; i++) await clock.settle()
  expect((await ui.find({ type: 'Image', key: 'tile-0' }))?.props.rows).toBe(12)
  expect(spawns).toBe(6)
  await ui.unmount()
})

test('the open tool says so when the pane waits undrawn on a narrow terminal', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('tool.register', (_, e) => ({ value: { tool: `mcp__mddog__${e.name}` } }))
  on('ui.open', () => ({ value: { isPlaced: false, reason: 'unasked panes need 144 columns, the terminal has 100' } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  const { argv } = mdd(on, { tiles: [{ file: '/tmp/t/1-0.png', rows: 12 }] })

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  const ran = String((await $.tool.call({ tool: 'mcp__mddog__open', path: 'doc.md' })).result)
  expect(ran).toContain('mddog error')
  expect(ran).toContain('144 columns')
  expect(ran).toContain('Zoom out until the pane appears')
  expect(ran).toContain('/mddog doc.md')
  expect(ran).not.toContain('Showing')
  expect(argv.length).toBe(0)

  // A wider terminal seats the waiting pane later, and its first render starts mdd.
  const ui = await $.ui.mount(PANE)
  expect((await ui.find({ type: 'Image', key: 'tile-0' }))?.props.rows).toBe(12)
  expect(argv.length).toBe(1)
  await ui.unmount()
})

test('the desktop pane draws WebP tiles as Svgs of a set CSS size, a window of them under the drawing limit', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  // 15 tiles of 87 columns at 2x, 1392x640 px, each 45,000 base64 characters: about what mdd --webp writes for fixtures/gfm.md.
  on('fs.read', () => ({ value: { base64: 'A'.repeat(45_000) } }))
  const tiles = Array.from({ length: 15 }, (_, i) => ({ file: `/tmp/t/1-${i}.webp`, rows: 20, width: 1392, height: 640, bytes: 33_750 }))
  const { argv: spawned } = mdd(on, { tiles })

  await $.session.start({ cwd: '/work', surface: 'desktop', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const props = { ...PANE.props, bodyColumns: 80, scroll: { offset: 0, bodyRows: 40 } }
  const top = await $.ui.mount({ ...PANE, surface: 'desktop', props })
  expect(spawned[0]?.join(' ')).toContain('--webp')
  expect(spawned[0]?.slice(-2)).toEqual(['87', 'doc.md'])
  const all = (await top.findAll({ type: 'Svg' })).map(s => s.props as { source: string; alt: string; width?: number; height?: number; isInteractive?: boolean })
  const drawn = all.filter(s => s.source.includes('<image'))
  expect(drawn.length).toBe(5)
  expect(drawn[0]?.source).toContain('href="data:image/webp;base64,AAAA')
  expect(all.reduce((n, s) => n + s.source.length, 0)).toBeLessThan(262_144)
  // 80 columns at 8.75 CSS px lays out 87 mdd columns, drawn 696 CSS px wide: every Svg the same, tiles at 1x.
  expect(all.every(s => s.width === 696 && !s.isInteractive && s.source.includes('width="1392"'))).toBe(true)
  expect(drawn.every(s => s.height === 320)).toBe(true)
  // The gaps add up to the tiles they stand for, in Svgs no taller than 4096 px.
  const heights = all.map(s => Number(/height="(\d+)"/.exec(s.source)?.[1]))
  expect(heights.reduce((a, b) => a + b, 0)).toBe(15 * 640)
  expect(Math.max(...heights)).toBeLessThanOrEqual(4096)
  expect(all.reduce((n, s) => n + (s.height ?? 0), 0)).toBe(15 * 320)
  // The desktop draws an Svg with no content and a blank alt as nothing, so each gap has both.
  expect(all.filter(s => !s.source.includes('<image')).every(s => s.source.includes('<rect') && s.alt.trim() !== '')).toBe(true)
  await top.unmount()

  // About 16.4 rows a tile (320 CSS px over 19.5 px a row), so offset 160 is in tile 10.
  const deep = await $.ui.mount({ ...PANE, surface: 'desktop', props: { ...props, scroll: { offset: 160, bodyRows: 40 } } })
  const alts = (await deep.findAll({ type: 'Svg' })).map(s => (s.props as { alt: string }).alt)
  expect(alts).toContain('doc.md, part 10 of 15')
  expect(alts).not.toContain('doc.md, part 1 of 15')
  await deep.unmount()
})

test('the desktop pane keeps a long page under the drawing limit, gaps included', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  let reads = 0
  on('fs.read', () => {
    reads++
    return { value: { base64: 'A'.repeat(45_000) } }
  })
  // 3,000 tiles: about 470 gap Svgs of 4096 px, past the room the tiles leave.
  const tiles = Array.from({ length: 3000 }, (_, i) => ({ file: `/tmp/t/1-${i}.webp`, rows: 20, width: 1600, height: 640, bytes: 33_750 }))
  mdd(on, { tiles })

  await $.session.start({ cwd: '/work', surface: 'desktop', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop', props: { ...PANE.props, bodyColumns: 80, scroll: { offset: 15_000, bodyRows: 40 } } })
  const all = (await ui.findAll({ type: 'Svg' })).map(s => String((s.props as { source: string }).source))
  expect(all.some(s => s.includes('<image'))).toBe(true)
  expect(all.reduce((n, s) => n + s.length, 0)).toBeLessThan(262_144)
  // Only the tiles drawn are read, not all 3,000.
  expect(reads).toBeLessThan(10)
  await ui.unmount()
})

test('the desktop pane draws the tiles in view first, and leaves a tile too big for one Svg a gap', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('fs.read', (_, e) => ({ value: { base64: 'A'.repeat(e.path.endsWith('-3.webp') ? 133_336 : 90_000) } }))
  // Each tile about 14.3 rows (640 px of 1600 at 87 columns), so a view of 40 rows from the top shows tiles 0 to 2. Tile 3 is past 131,072 characters.
  const tiles = Array.from({ length: 6 }, (_, i) => ({ file: `/tmp/t/1-${i}.webp`, rows: 20, width: 1600, height: 640, bytes: i === 3 ? 100_002 : 67_500 }))
  mdd(on, { tiles })

  await $.session.start({ cwd: '/work', surface: 'desktop', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const props = { ...PANE.props, bodyColumns: 80, scroll: { offset: 0, bodyRows: 40 } }
  const top = await $.ui.mount({ ...PANE, surface: 'desktop', props })
  const alts = (await top.findAll({ type: 'Svg' })).map(s => (s.props as { alt: string }).alt)
  // Two 90,000-character tiles fill the budget: the first two in view, not one each side.
  expect(alts.filter(a => /part \d+ of/.test(a))).toEqual(['doc.md, part 1 of 6', 'doc.md, part 2 of 6'])
  await top.unmount()

  const at3 = await $.ui.mount({ ...PANE, surface: 'desktop', props: { ...props, scroll: { offset: 45, bodyRows: 10 } } })
  const svgs = (await at3.findAll({ type: 'Svg' })).map(s => s.props as { alt: string; source: string })
  expect(svgs.map(s => s.alt)).not.toContain('doc.md, part 4 of 6')
  expect(svgs.every(s => s.source.length <= 131_072)).toBe(true)
  await at3.unmount()
})

test('the terminal and the desktop draw the pane at once, each from its own mdd', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('fs.read', () => ({ value: { base64: 'AAAA' } }))
  const { argv: spawned } = child(on, (want, argv) => {
    const webp = argv.join(' ').includes('--webp')
    const tile = webp ? { file: '/tmp/t/1-0.webp', rows: 20, width: 1392, height: 640, bytes: 3 } : { file: '/tmp/t/1-0.png', rows: 20 }
    return line({ tiles: [tile] }, want ?? [])
  })

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  for (let round = 0; round < 3; round++) {
    const term = await $.ui.mount(PANE)
    const desk = await $.ui.mount({ ...PANE, surface: 'desktop', props: { ...PANE.props, bodyColumns: 80 } })
    await term.unmount()
    await desk.unmount()
  }
  expect(spawned.length).toBe(2)
  expect(spawned.map(a => a.join(' ').includes('--webp')).sort()).toEqual([false, true])
})

test('the desktop pane covers the view and a tile each side with small copies, then sharpens the view while it fits', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('fs.read', (_, e) => ({ value: { base64: 'A'.repeat(e.path.endsWith('s.webp') ? 13_336 : 80_000) } }))
  // 10 tiles of 160 CSS px (about 8.2 rows): a 40-row view shows tiles 0 to 4. Sharp ones take 80,000
  // characters, so only two fit; small copies take 13,336.
  const tiles = Array.from({ length: 10 }, (_, i) => ({
    file: `/tmp/t/1-${i}.webp`, rows: 10, width: 1392, height: 320, bytes: 60_000,
    small: { file: `/tmp/t/1-${i}s.webp`, width: 696, height: 160, bytes: 10_002 },
  }))
  mdd(on, { tiles })

  await $.session.start({ cwd: '/work', surface: 'desktop', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop', props: { ...PANE.props, bodyColumns: 80, scroll: { offset: 0, bodyRows: 40 } } })
  const svgs = (await ui.findAll({ type: 'Svg' })).map(s => s.props as { alt: string; source: string; height: number })
  const part = (n: number) => svgs.find(s => s.alt === `doc.md, part ${n} of 10`)
  // The view and the tile below it are all drawn: none is left a gap.
  for (const n of [1, 2, 3, 4, 5, 6]) expect(part(n)).toBeDefined()
  expect(part(1)?.source).toContain('width="1392"')
  expect(part(2)?.source).toContain('width="1392"')
  expect(part(3)?.source).toContain('width="696"')
  // A small copy takes the same CSS size as the sharp tile.
  expect(part(3)?.height).toBe(part(1)?.height)
  expect(svgs.reduce((n, s) => n + s.source.length, 0)).toBeLessThan(262_144)
  await ui.unmount()
})

test('a scroll on the desktop measures the row, so a deep offset draws the tiles in view', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('fs.read', () => ({ value: { base64: 'A'.repeat(100_000) } }))
  on('ui.scroll', () => ({}))
  // 10 tiles of 160 CSS px, 1,600 in all, at 100,000 characters: two fit a drawing.
  const tiles = Array.from({ length: 10 }, (_, i) => ({ file: `/tmp/t/1-${i}.webp`, rows: 10, width: 1392, height: 320, bytes: 75_000 }))
  mdd(on, { tiles })

  await $.session.start({ cwd: '/work', surface: 'desktop', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const props = { ...PANE.props, bodyColumns: 80, scroll: { offset: 0, bodyRows: 4 } }
  await (await $.ui.mount({ ...PANE, surface: 'desktop', props })).unmount()
  // 1,600 CSS px over 64 rows: 25 px a row, not the 19.5 assumed.
  await $.ui.scroll({ component: 'Pane', requestId: 'mddog', offset: 1, by: 1, bodyRows: 4, contentRows: 64, origin: { kind: 'person' } })
  // Row 40 is at 1,000 CSS px, in tile 7; at 19.5 px it would be tile 5.
  const deep = await $.ui.mount({ ...PANE, surface: 'desktop', props: { ...props, scroll: { offset: 40, bodyRows: 4 } } })
  const alts = (await deep.findAll({ type: 'Svg' })).map(s => (s.props as { alt: string }).alt)
  expect(alts).toContain('doc.md, part 7 of 10')
  expect(alts).not.toContain('doc.md, part 5 of 10')
  await deep.unmount()
})

test('once scrolling stops, the margins give way so the view goes sharp', async ($, on) => {
  const clock = mock.clock(on)
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('ui.scroll', () => ({}))
  on('fs.read', (_, e) => ({ value: { base64: 'A'.repeat(e.path.endsWith('s.webp') ? 26_668 : 114_668) } }))
  // Tiles of 160 CSS px (8.2 rows): a 16-row view shows tiles 0 and 1. Two sharp ones and two small ones
  // fit the budget, but not two sharp ones and three small ones.
  const tiles = Array.from({ length: 6 }, (_, i) => ({
    file: `/tmp/t/1-${i}.webp`, rows: 10, width: 1392, height: 320, bytes: 86_000,
    small: { file: `/tmp/t/1-${i}s.webp`, width: 696, height: 160, bytes: 20_000 },
  }))
  mdd(on, { tiles })

  await $.session.start({ cwd: '/work', surface: 'desktop', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const props = { ...PANE.props, bodyColumns: 80, scroll: { offset: 0, bodyRows: 16 } }
  const width = async () => {
    const ui = await $.ui.mount({ ...PANE, surface: 'desktop', props })
    const svgs = (await ui.findAll({ type: 'Svg' })).map(s => s.props as { alt: string; source: string })
    await ui.unmount()
    return (n: number) => /width="(\d+)"/.exec(svgs.find(s => s.alt === `doc.md, part ${n} of 6`)?.source ?? '')?.[1]
  }
  await width()
  await $.ui.scroll({ component: 'Pane', requestId: 'mddog', offset: 0, by: 1, bodyRows: 16, contentRows: 50, origin: { kind: 'person' } })
  const moving = await width()
  expect([moving(1), moving(2), moving(3)]).toEqual(['1392', '696', '696'])
  await clock.advance(300)
  const settled = await width()
  expect([settled(1), settled(2)]).toEqual(['1392', '1392'])
})

test('the desktop and the terminal draw the line mdd really prints', async ($, on) => {
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('fs.read', () => ({ value: { base64: 'AAAA' } }))
  child(on, (want, argv) => `${JSON.stringify({ ...(argv.join(' ').includes('--webp') ? webp : png), ...(want ? {} : { tiles: [] }) })}\n`)

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const term = await $.ui.mount(PANE)
  expect((await term.find({ type: 'Image', key: 'tile-0' }))?.props.rows).toBe(png.rows)
  expect(await term.find({ type: 'Text', text: /older|couldn't/ })).toBeFalsy()
  await term.unmount()
  const desk = await $.ui.mount({ ...PANE, surface: 'desktop', props: { ...PANE.props, bodyColumns: 80 } })
  const svgs = (await desk.findAll({ type: 'Svg' })).map(s => s.props as { alt: string; source: string })
  expect(svgs.find(s => s.alt === 'doc.md, part 1 of 1')?.source).toContain('data:image/webp;base64,AAAA')
  await desk.unmount()
})

test('an mdd with another protocol says which side to update instead of drawing', async ($, on) => {
  let protocol: number | undefined
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  child(on, () => `${JSON.stringify({ ...png, protocol })}\n`)

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  for (const [sent, says] of [[undefined, /mdd is older.*install\.sh/], [PROTOCOL + 1, /plugin is older.*claude plugin update mddog@mddog/]] as const) {
    protocol = sent
    await $.command.run(mddog('doc.md'))
    const ui = await $.ui.mount(PANE)
    expect((await ui.find({ type: 'Text', text: says }))?.text).toBeTruthy()
    expect(await ui.find({ type: 'Image', key: 'tile-0' })).toBeFalsy()
    await ui.unmount()
  }
})

test('a scroll asks for the tiles now in view, and a changed page swaps in without a blank', async ($, on) => {
  const clock = mock.clock(on)
  on('command.register', () => ({ value: { command: 'mddog' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.cwd', () => ({ value: '/work' }))
  on('fs.exists', () => ({ value: true }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  const tiles = (page: number) => Array.from({ length: 30 }, (_, i) => ({ file: `/tmp/t/${page}-${i}.png`, rows: 50 }))
  const run = mdd(on, { keep: 15, tiles: tiles(1) })

  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  await $.command.run(mddog('doc.md'))
  const top = await $.ui.mount(PANE)
  await clock.settle()
  expect(run.asked).toEqual([[0, 1]])
  expect((await top.findAll({ type: 'Image' })).length).toBe(2)

  run.print(line({ keep: 15, tiles: tiles(2) }, [0, 1], 2))
  await clock.settle()
  expect((await top.findAll({ type: 'Image' })).map(i => (i.props.source as { file: string }).file)).toEqual(['/tmp/t/2-0.png', '/tmp/t/2-1.png'])
  // mdd remembers the last request, so the new page needs no other.
  expect(run.asked.length).toBe(1)
  await top.unmount()

  const deep = await $.ui.mount({ ...PANE, props: { ...PANE.props, scroll: { offset: 1010, bodyRows: 20 } } })
  await clock.settle()
  expect(run.asked.at(-1)).toEqual([20, 19, 21])
  expect(await deep.find({ type: 'Image', key: 'tile-20' })).toBeTruthy()
  await deep.unmount()
})

test('a Claude Code without $.process.open says to update it', () => {
  expect(tooOld(new TypeError("$.process.open is not a function. (In '$.process.open({')"))).toContain('claude update')
  expect(tooOld(new Error('aborted'))).toBe(undefined)
})
