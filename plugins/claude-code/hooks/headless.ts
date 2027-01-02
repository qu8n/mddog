export const PROTOCOL = 3

// A tile's picture: the sharp one at the top level, and on the desktop a small copy at 1x.
export type Picture = { file: string; width?: number; height?: number; bytes?: number }
export type Drawn = Picture & { tile: number; small?: Picture }
// One line mdd prints: the page, with the tiles drawn since the last line. `width` and `rowHeight` are in
// pixels of a full-size tile. `page` goes up when the page changed, which outdates the tiles before.
export type Out = {
  protocol: typeof PROTOCOL
  keep: number
  page: number
  rows: number
  tileRows: number
  width: number
  rowHeight: number
  tiles: Drawn[]
  at?: At
}
// The row counts from the page's top. Without one, `error` says why.
export type At = { line: number; row?: number; error?: string }
// One line mdd reads: the tiles to draw, by number, the most urgent first. Each line replaces the one before.
export type Ask = { want: number[]; line?: number }

export const UPDATE_MDD = 'curl -fsSL https://mddog.dev/install.sh | sh'
export const UPDATE_PLUGIN = 'claude plugin marketplace update mddog && claude plugin update mddog@mddog'

// 2.1.340 is the first Claude Code known to have $.process.open.
export function tooOld(e: unknown) {
  if (!/process\.open is not a function/.test(String(e))) return undefined
  return 'The mddog plugin needs Claude Code 2.1.340 or later. Run `claude update`, then restart Claude Code.'
}

export function mismatch(protocol: unknown) {
  if (protocol === PROTOCOL) return undefined
  if (typeof protocol === 'number' && protocol > PROTOCOL) {
    return `This mddog plugin is older than mdd (protocol ${PROTOCOL}, mdd prints ${protocol}). Update the plugin with \`${UPDATE_PLUGIN}\`, then restart Claude Code.`
  }
  return `mdd is older than this mddog plugin (protocol ${PROTOCOL}, mdd prints ${typeof protocol === 'number' ? protocol : 'none'}). Update mdd with \`${UPDATE_MDD}\`, then run /mddog again.`
}
