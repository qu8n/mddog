import type { Child, EngineInterface, Register, Timer } from 'claude-code'
import { mismatch, tooOld, type Ask, type At, type Drawn, type Out, type Picture } from './headless'

const PANE = 'mddog'
const TOOL = 'mcp__mddog__open'

// The desktop app has no Image element. It draws an Svg as <img src="data:image/svg+xml,...">
// without the scrub it gives interactive ones, so an <image> with a data: WebP inside shows.
// One Svg's source is at most 131,072 characters, and the desktop drops a whole drawing at
// 262,144 characters, so only a window of tiles near the view is read and drawn.
const SVG_MAX_CHARS = 131_072
// Under 262,144 with room to spare: each Svg is charged about 550 characters of markup and props for some 310.
const SVG_BUDGET = 250_000
// The desktop refuses an Svg taller than this, so a long gap is cut into several.
const SVG_MAX_PX = 4096
// A gap Svg's source (about 150 characters) and its props (key, alt, width, height) as the drawing
// serializes them.
const GAP_CHARS = 300
// CSS px per desktop column and row: the code font's advance and line height. Live, 61 and 202 columns
// put the advance at 8.8 to 9; this stays under it, since a tile wider than the pane is cut. ROW_PX only
// picks the tiles near the view until the first scroll measures the real one (View.rowPx).
const COLUMN_PX = 8.75
const ROW_PX = 19.5
// How long after the last scroll the margins give way to sharp tiles in view.
const SETTLE_MS = 300
// CSS px per mdd column: tiles are drawn at this, so the 2x pixels map one to one.
const MDD_COLUMN_PX = 8
// Tiles of the desktop pane to ask for past each end of the view, so a scroll finds them drawn.
const AHEAD = 4
// A page with remote images takes mdd over 4 seconds.
const LOOK_MS = 100
const GIVE_UP_MS = 15_000
// The desktop reports the old page's height for a while, so wait until it holds for this many looks.
const STEADY = 5

// A tile of the page, with its size at full scale and its pictures once mdd drew them.
type Tile = { rows: number; width: number; height: number; sharp?: Picture; small?: Picture }

// One mdd child and its tiles per surface: a session can draw the pane on the terminal and on the
// mobile app at once, at different widths and in different formats.
type View = {
  columns: number
  tiles: Tile[]
  keep: number
  error: string
  // Set from the moment mdd is asked for, before it has a token to close.
  child?: { token?: Child }
  page: number
  drawn: number
  want: number[]
  // `owed` counts the answers still to come, and `at` is the last one.
  at?: At & { page: number }
  owed: number
  aborts: number
  // The Svg sources of the tiles last drawn, by file, so a scroll reads only the tiles new to the view.
  sources: Map<string, string>
  // CSS px per scroll row, as a ui.scroll measured it.
  rowPx?: number
  // Set while the person scrolls, cleared a moment after: margins are drawn only while it is set.
  moving?: Timer
}

// Only the ui.scroll event says how many rows the surface drew, so its hook finds the offset.
type Aim = { view?: View; row: number; contentRows: number; steady: number }

let file = ''
let shownPath = ''
let aim: Aim | undefined
const views = new Map<string, View>()

function view(surface: string) {
  let v = views.get(surface)
  if (!v) views.set(surface, (v = { columns: 0, tiles: [], keep: Infinity, error: '', page: 0, drawn: 0, want: [], owed: 0, aborts: 0, sources: new Map() }))
  return v
}

function hangUp($: EngineInterface, v: View) {
  const token = v.child?.token
  v.child = undefined
  if (token) void $.process.close({ token }).catch(() => {})
}

function stop($: EngineInterface) {
  aim = undefined
  for (const v of views.values()) {
    hangUp($, v)
    v.columns = 0
    v.moving?.cancel()
    v.moving = undefined
  }
}

// Every Svg gets its CSS width and height. Without them the desktop sizes the box from its own guess
// at the pane's width but draws the image at the real one, so tiles overlap or leave gaps.
function svg(w: number, h: number, body = '') {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">${body}</svg>`
}

// The Svg source's length: base64 takes 4 characters per 3 bytes, and the markup under 250.
function chars(t: Picture) {
  return 4 * Math.ceil((t.bytes ?? 0) / 3) + 250
}

async function source($: EngineInterface, t: Picture) {
  const read = await $.fs.read(t.file, { as: 'bytes' })
  return svg(t.width ?? 0, t.height ?? 0, `<image width="${t.width}" height="${t.height}" href="data:image/webp;base64,${read.base64}"/>`)
}

function start($: EngineInterface, v: View, cols: number, webp: boolean) {
  hangUp($, v)
  const child: { token?: Child } = {}
  Object.assign(v, { child, tiles: [], sources: new Map(), columns: cols, page: 0, drawn: 0, want: [], at: undefined, owed: 0 })
  void (async () => {
    let rest = ''
    try {
      const { token } = await $.process.open({
        argv: ['sh', '-c', `exec "\${MDDOG_BIN:-mdd}" --headless "$0"${webp ? ' --webp' : ''} -- "$1"`, String(cols), file],
      })
      if (v.child !== child) return void $.process.close({ token }).catch(() => {})
      child.token = token
      while (v.child === child) {
        const piece = await $.process.read({ token })
        if (v.child !== child || 'exit' in piece) break
        const text = 'text' in piece ? piece.text : ''
        if (piece.stream === 'stderr') {
          v.error = text.trim().split('\n').at(-1) ?? ''
        } else {
          const lines = (rest + text).split('\n')
          rest = lines.pop() ?? ''
          if (lines.length === 0) continue
          for (const line of lines) take(v, JSON.parse(line) as Out)
          // A page has a tile, so this mdd speaks another protocol.
          if (v.tiles.length === 0) hangUp($, v)
        }
        $.ui.invalidate('ui.render')
      }
    } catch (e) {
      const old = tooOld(e)
      if (v.child === child && !old && v.aborts++ < 3) {
        hangUp($, v)
        v.columns = 0
        $.ui.invalidate('ui.render')
        return
      }
      if (v.child === child) v.error = old ?? `couldn't run mdd: ${String(e)}`
    }
    if (v.child === child) {
      hangUp($, v)
      v.error ||= 'mddog stopped. Run /mddog again to restart it.'
      $.ui.invalidate('ui.render')
    }
  })()
}

function take(v: View, out: Out) {
  const wrong = mismatch(out.protocol)
  if (wrong) {
    v.error = wrong
    v.tiles = []
    return
  }
  if (out.page !== v.page) {
    const { rows, tileRows, width, rowHeight } = out
    v.page = out.page
    v.tiles = Array.from({ length: Math.ceil(rows / tileRows) }, (_, i) => {
      const n = Math.min(tileRows, rows - i * tileRows)
      return { rows: n, width, height: n * rowHeight }
    })
  }
  for (const { tile, small, ...sharp } of out.tiles as Drawn[]) {
    const t = v.tiles[tile]
    if (t) Object.assign(t, { sharp, small })
  }
  if (out.at && --v.owed === 0) v.at = { ...out.at, page: out.page }
  v.keep = out.keep
  v.aborts = 0
  if (!out.at?.error) v.error = ''
}

function send($: EngineInterface, v: View, ask: Ask) {
  const token = v.child?.token
  // A child that is gone ends the read loop, which says so.
  if (token) void $.process.send({ token, text: `${JSON.stringify(ask)}\n` }).catch(() => {})
}

function ask($: EngineInterface, v: View, want: number[]) {
  if (!v.child?.token || String(want) === String(v.want)) return
  v.want = want
  send($, v, { want })
}

// The tiles to draw, nearest first, as many as the terminal keeps. Those within a tile of the view are asked for.
function nearest({ tiles, keep }: View, offset: number, rows: number) {
  let top = 0
  const gaps = tiles.map((t, i) => {
    const gap = Math.max(0, top - (offset + rows), offset - (top + t.rows))
    top += t.rows
    return { i, gap }
  })
  const near = gaps.sort((a, b) => a.gap - b.gap).slice(0, keep)
  return { near: new Set(near.map(g => g.i)), want: near.filter(g => g.gap < (tiles[0]?.rows ?? 0)).map(g => g.i) }
}

// The picture to draw for each tile near the view. Small copies cover the view first, and a tile each side
// while the person scrolls; then those go sharp, and tiles further out are added small, while the budget
// lasts. Once scrolling stops the margins give way, so a view full of pictures can go all sharp. A picture
// too big for one Svg is never drawn.
function window({ tiles, columns, rowPx = ROW_PX, moving }: View, offset: number, bodyRows: number) {
  const rows = (t: Tile) => css(columns, t, t.height) / rowPx
  let top = 0
  let at = tiles.length
  let end = tiles.length - 1
  for (const [i, t] of tiles.entries()) {
    if (at === tiles.length && offset < top + rows(t)) at = i
    top += rows(t)
    if (top >= offset + bodyRows) {
      end = i
      break
    }
  }
  at = Math.min(at, end)
  const order = []
  for (let i = at; i <= end; i++) order.push(i)
  for (let step = 1; at - step >= 0 || end + step < tiles.length; step++) {
    if (end + step < tiles.length) order.push(end + step)
    if (at - step >= 0) order.push(at - step)
  }
  const near = new Map<number, Picture>()
  // A gap Svg costs under GAP_CHARS. There is a run of gaps before each drawn tile and one after the last,
  // and a run takes one more Svg per 4096 px.
  const height = tiles.reduce((sum, t) => sum + t.height, 0)
  let spent = GAP_CHARS * (1 + Math.ceil(height / SVG_MAX_PX))
  const put = (i: number, p: Picture | undefined) => {
    const was = near.get(i)
    const cost = p ? chars(p) - (was ? chars(was) : -GAP_CHARS) : 0
    if (!p || chars(p) > SVG_MAX_CHARS || spent + cost > SVG_BUDGET) return
    spent += cost
    near.set(i, p)
  }
  const needed = order.slice(0, end - at + (moving ? 3 : 1))
  for (const i of needed) put(i, tiles[i]?.small ?? tiles[i]?.sharp)
  for (const i of needed) if (tiles[i]?.small) put(i, tiles[i]?.sharp)
  for (const i of order.slice(needed.length)) put(i, tiles[i]?.small ?? tiles[i]?.sharp)
  return { near, want: order.slice(0, end - at + 1 + 2 * AHEAD) }
}

// Blank Svgs as tall as the run of tiles they stand for. The desktop drew an Svg with no content and a
// blank alt as nothing at all, so the page below moved up and the scroll ended early: each gap holds a
// clear rect and says what it stands for.
function gap(columns: number, run: Tile[]) {
  const t = run[0]
  const parts: { source: string; height: number }[] = []
  if (!t) return parts
  for (let h = run.reduce((sum, t) => sum + t.height, 0); h > 0; h -= SVG_MAX_PX) {
    const part = Math.min(h, SVG_MAX_PX)
    parts.push({ source: svg(t.width, part, '<rect width="100%" height="100%" fill-opacity="0"/>'), height: css(columns, t, part) })
  }
  return parts
}

// A tile's pixels in CSS px: the tile is `columns` mdd columns wide.
function css(columns: number, t: Tile, px: number) {
  return (px * columns * MDD_COLUMN_PX) / t.width
}

// Keeps `..`, which leads elsewhere after a symlink.
function absolute(cwd: string, path: string) {
  const parts = (path.startsWith('/') ? path : `${cwd}/${path}`).split('/')
  return `/${parts.filter(part => part && part !== '.').join('/')}`
}

// With a move `next`, a file that already shows stays as it is.
async function show($: EngineInterface, path: string, next?: Aim) {
  const full = absolute(await $.session.cwd(), path)
  aim = next
  const isShown = next && full === shownPath && [...views.values()].some(v => v.child && (v.tiles.length > 0 || !v.error))
  if (!isShown) {
    file = path
    shownPath = full
    for (const v of views.values()) Object.assign(v, { tiles: [], error: '', columns: 0, aborts: 0 })
  }
  const opened = await $.ui.open({ id: PANE, title: path.split('/').at(-1) ?? path })
  // An undrawn pane raises no ui.render, so stop the old file's child. A later seat (a wider terminal) renders and starts a new one.
  if (!opened.isPlaced) stop($)
  $.ui.invalidate('ui.render')
  return opened
}

// Returns why it could not scroll there.
async function point($: EngineInterface, own: Aim, line: number) {
  let asked: View['child']
  for (let waited = 0; waited < GIVE_UP_MS; waited += LOOK_MS) {
    if (aim !== own) return 'the pane was closed, or a newer request came first'
    const all = [...views.values()]
    const v = all.find(v => v.columns > 0 && v.child?.token && v.tiles.length > 0)
    const failed = v ? undefined : all.find(v => v.error)
    if (failed) return failed.error
    if (v && (v.child !== asked || (v.at && v.at.page !== v.page))) {
      asked = v.child
      v.at = undefined
      v.owed++
      own.steady = 0
      send($, v, { want: v.want, line })
    } else if (v?.at?.error) {
      return v.at.error
    } else if (v?.at?.row !== undefined && v.drawn === v.page) {
      Object.assign(own, { view: v, row: v.at.row })
      const { deny } = await $.ui.scroll({ in: PANE, to: 'start' })
      if (!deny && own.steady >= STEADY) return undefined
    }
    await $.clock.sleep(LOOK_MS)
  }
  return `the pane didn't show the line within ${GIVE_UP_MS / 1000} seconds`
}

// The terminal's rows are mdd's own, but the desktop draws the page in rows of another height.
function land(own: Aim, v: View, contentRows: number) {
  const rows = v.tiles.reduce((sum, t) => sum + t.rows, 0)
  const above = v.error ? Math.max(1, contentRows - rows) : 0
  if (contentRows - above === rows) own.steady = STEADY
  else own.steady = contentRows > 0 && contentRows === own.contentRows ? own.steady + 1 : 0
  own.contentRows = contentRows
  return Math.max(0, above + Math.floor((own.row * (contentRows - above)) / rows))
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    await Promise.all([
      $.command.register({
        name: 'mddog',
        description: 'View a Markdown file with mddog in a pane',
        argumentHint: '<file.md | @file.md>',
      }),
      $.tool.register({
        name: 'open',
        description:
          'Show a Markdown file in the mddog pane beside the chat, rendered as a browser shows it (styled like GitHub by default). Use it when the user asks to see, preview, or view a Markdown file. The pane re-renders whenever the file changes, so edit the file to update what they see. When the user asks where that file covers something, or to see a part of it, call this again with `line`: quoting the part in the chat does not scroll the pane.',
        inputSchema: {
          type: 'object',
          properties: {
            path: { type: 'string', description: 'The file, absolute or relative to the working directory' },
            line: {
              type: 'integer',
              description:
                "A line of the file's source, counted from 1, to bring to the top of the pane. Pass it when you talk about one passage of a long document, so the user sees that passage without searching for it.",
            },
          },
          required: ['path'],
        },
        isDeferred: false,
      }).catch(err => $.ui.log(`mddog: the open tool isn't available: ${String(err)}`, { to: 'debug' })),
    ])
    return next(e)
  })

  on('command.run', { command: 'mddog' }, async ($, e) => {
    const arg = e.args.trim().replace(/^@/, '')
    if (!arg) return { text: 'Usage: /mddog <file.md>' }
    if (!(await $.fs.exists(arg))) return { text: `${arg} does not exist.` }
    const [, cwd] = await Promise.all([show($, arg), $.session.cwd()])
    return {
      text: `Opened ${arg} in the mddog pane.`,
      context: [
        `The user opened ${arg} (relative to ${cwd}) in a mddog pane beside the chat. The pane re-renders whenever the file changes on disk, so to change what they see, edit that file with your usual tools.`,
      ],
    }
  })

  // Served at tool.run, after the permission check: where sec-default is seated, a call served at
  // tool.call was never allowed, so the mdd child it starts is refused as a repeat of a Bash call.
  on('tool.run', { tool: TOOL }, async ($, e) => {
    const path = typeof e.path === 'string' ? e.path.trim() : ''
    if (!path) return { deny: 'path is required: the Markdown file to show' }
    const line = e.line
    if (line !== undefined && !(typeof line === 'number' && Number.isSafeInteger(line) && line >= 1)) {
      return { deny: 'line must be a whole number, counted from 1' }
    }
    if (!(await $.fs.exists(path))) return { deny: `${path} does not exist` }
    const own: Aim = { row: 0, contentRows: 0, steady: 0 }
    const opened = await show($, path, own)
    if (!opened.isPlaced) {
      const message = `Claude Code requires a wider terminal view. Zoom out until the pane appears or run \`/mddog ${path}\`.`
      return {
        result: `mddog error: ${opened.reason}. Send user this message verbatim, with nothing added:\n\n${message}`,
      }
    }
    const error = line === undefined ? undefined : await point($, own, line)
    if (error) return { result: `mddog error: can't scroll to line ${line} of ${path}: ${error}` }
    const place = line === undefined ? '' : `, scrolled to line ${line}`
    return {
      result: `Showing ${path} in the mddog pane beside the chat${place}. It re-renders whenever the file changes on disk. When the user asks about a part of the file, call this tool again with that part's \`line\`, so the pane shows it.`,
    }
  })

  on('session.end', ($, e, next) => {
    stop($)
    views.clear()
    file = ''
    shownPath = ''
    return next(e)
  })

  on('ui.close', { id: PANE }, ($, e, next) => {
    stop($)
    return next(e)
  })

  // A scroll says how many rows the tree takes, and the tree is all Svgs of known CSS height, so it measures
  // the row: offsets then map to the right tiles however far down. The event names no surface, so it
  // measures only while one surface draws tiles.
  on('ui.scroll', { component: 'Pane', requestId: PANE }, ($, e, next) => {
    const drawing = [...views.values()].filter(v => v.tiles.length > 0)
    const v = drawing.length === 1 ? drawing[0] : undefined
    if (v && e.contentRows > 0) {
      const px = v.tiles.reduce((sum, t) => sum + css(v.columns, t, t.height), 0) / e.contentRows
      if (px > 10 && px < 40) v.rowPx = px
    }
    for (const v of drawing) {
      v.moving?.cancel()
      v.moving = $.clock.after(SETTLE_MS, () => {
        v.moving = undefined
        $.ui.invalidate('ui.render')
      })
    }
    if (e.origin.kind === 'plugin' && aim?.view) return next({ ...e, offset: land(aim, aim.view, e.contentRows) })
    return next(e)
  })

  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e, next) => {
    if (e.surface === 'desktop' || e.surface === 'vscode' || e.surface === 'mobile') {
      const { Box, Text, Svg } = $.ui.resolve(e)
      const v = view(e.surface)
      const cols = Math.min(255, Math.floor((e.props.bodyColumns * COLUMN_PX) / MDD_COLUMN_PX))
      if (file && cols > 0 && cols !== v.columns) start($, v, cols, true)
      if (!file) return <Text dimColor>Run /mddog {'<file.md>'} to view a file here.</Text>
      if (v.tiles.length === 0) return v.error ? <Text color="red">{v.error}</Text> : <Text dimColor>Rendering {file}…</Text>
      // The read below waits, and a new round may land meanwhile, so the drawing uses this round alone.
      const { tiles, columns, page } = v
      const { near, want } = window(v, e.props.scroll.offset, e.props.scroll.bodyRows)
      ask($, v, want)
      const read = new Map<string, string>()
      await Promise.all([...near.values()].map(async p => {
        // A file the next round already swept is left a gap until that round's tiles arrive.
        const s = v.sources.get(p.file) ?? (await source($, p).catch(() => undefined))
        if (s) read.set(p.file, s)
      }))
      if (v.tiles === tiles) Object.assign(v, { sources: read, drawn: page })
      const drawn: { key: string; source: string; alt: string; height: number }[] = []
      let run: Tile[] = []
      const flush = (at: number) => {
        drawn.push(...gap(columns, run).map((g, n) => ({ key: `gap-${at}-${n}`, alt: 'Not shown yet', ...g })))
        run = []
      }
      for (const [i, t] of tiles.entries()) {
        const s = read.get(near.get(i)?.file ?? '')
        if (!s) {
          run.push(t)
          continue
        }
        flush(i)
        drawn.push({ key: `tile-${i}`, source: s, alt: `${file}, part ${i + 1} of ${tiles.length}`, height: css(columns, t, t.height) })
      }
      flush(tiles.length)
      return (
        <Box flexDirection="column">
          {v.error && <Text color="red">{v.error}</Text>}
          {drawn.map(d => <Svg key={d.key} source={d.source} alt={d.alt} width={columns * MDD_COLUMN_PX} height={d.height} />)}
        </Box>
      )
    }
    if (e.surface !== 'terminal') return next(e)
    const { Box, Text, Image } = $.ui.resolve(e)
    const v = view(e.surface)
    const cols = Math.min(255, e.props.bodyColumns)
    if (file && cols > 0 && cols !== v.columns) start($, v, cols, false)
    if (!file) return <Text dimColor>Run /mddog {'<file.md>'} to view a file here.</Text>
    if (v.tiles.length === 0) return v.error ? <Text color="red">{v.error}</Text> : <Text dimColor>Rendering {file}…</Text>
    const { near, want } = nearest(v, e.props.scroll.offset, e.props.scroll.bodyRows)
    ask($, v, want)
    v.drawn = v.page
    return (
      <Box flexDirection="column">
        {v.error && <Text color="red">{v.error}</Text>}
        {/* An Image takes one row until it loads, so without the Box the pane would lose its place. */}
        {v.tiles.map((t, i) => (
          <Box key={`row-${i}`} height={t.rows}>
            {t.sharp && near.has(i) && <Image key={`tile-${i}`} source={{ file: t.sharp.file, format: 'png' }} columns={v.columns} rows={t.rows} alt={i === 0 ? `${file} (this terminal can't show images)` : ' '} />}
          </Box>
        ))}
      </Box>
    )
  })
}
