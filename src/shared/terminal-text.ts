// A terminal's output as plain text, as an agent reads it and a reply's command bar shows it.

const MAX_CHARS = 64 * 1024

/* eslint-disable no-control-regex */
const OSC = /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?/g
const CSI = /\x1b\[[0-?]*[ -/]*[@-~]/g
const ESCAPE = /\x1b[@-Z\\-_]?/g
const CONTROL = /[\x00-\x08\x0b-\x1f\x7f]/g
const ESCAPES = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])/g
const LOCAL_URL =
  /\bhttps?:\/\/(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]):\d{1,5}(?!\d)(?:[/?#][^\s"'<>`\x00-\x1f\x7f]*)?/gi
/* eslint-enable no-control-regex */
const TRAILING_PUNCTUATION = /[.,;:!?'")\]}]+$/

/**
 * The last address on this computer with a port in a terminal's output, such as a dev server's
 * `http://localhost:5173/`. An address on 0.0.0.0, every interface, opens as localhost.
 */
export function findLocalUrl(text: string): string | null {
  let found: string | null = null
  for (const match of text.replace(ESCAPES, '').matchAll(LOCAL_URL)) found = match[0]
  if (!found) return null
  return found.replace(TRAILING_PUNCTUATION, '').replace(/^(https?:\/\/)0\.0\.0\.0/i, '$1localhost')
}

/** One line after ANSI removal: a carriage return starts it over, a backspace erases. */
export function settleTerminalLine(line: string): string {
  const shown = line.slice(line.lastIndexOf('\r') + 1)
  if (!shown.includes('\b')) return shown.replace(CONTROL, '').trimEnd()
  let out = ''
  for (const char of shown) out = char === '\b' ? out.slice(0, -1) : out + char
  return out.replace(CONTROL, '').trimEnd()
}

/** The last `lines` lines of `raw` output as plain text, at most 64 KiB of it. */
export function plainTail(raw: string, lines: number): string {
  // Only OSC can span lines. Strip other escapes just from the lines that reach the tail.
  const text = raw.includes('\x1b]') ? raw.replace(OSC, '') : raw
  const kept: string[] = []
  for (let end = text.length; end > 0;) {
    const newline = text.lastIndexOf('\n', end - 1)
    let part = text.slice(newline + 1, end)
    if (part.includes('\x1b')) part = part.replace(CSI, '').replace(ESCAPE, '')
    if (end < text.length && part.endsWith('\r')) part = part.slice(0, -1)
    const line = settleTerminalLine(part)
    if (line || kept.length > 0) {
      kept.push(line)
      if (kept.length === lines) break
    }
    end = newline
  }
  while (kept.length > 0 && kept[kept.length - 1] === '') kept.pop()
  const tail = kept.reverse().join('\n')
  return tail.length > MAX_CHARS ? tail.slice(-MAX_CHARS) : tail
}
