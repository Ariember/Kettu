// Opt-in, local-only sections. Read the selected sources lazily. Restrict ACP
// records to text messages and never include tool arguments, stderr or raw RPCs.
import { homedir } from 'node:os'
import { crc32 } from 'node:zlib'
import type { SessionSummary, TrafficRecord } from '@shared/agent-host'
import { createRedactor } from '@shared/log/redact'
import { PreviewError } from './protocol'

export interface ReportSources {
  sessions(): readonly Pick<
    SessionSummary,
    'updatedAt' | 'title' | 'projectPath' | 'branch' | 'origin'
  >[]
  messages(): readonly TrafficRecord[]
}

const redact = createRedactor({ home: homedir() })
const MAX_SECTION = 2 * 1024 * 1024

export function reportText(value: string) {
  if (Buffer.byteLength(value) > MAX_SECTION) throw new PreviewError('request_failed')
  return redact(
    value
      .toWellFormed()
      .replace(
        /\b(?:authorization|cookie|set-cookie|proxy-authorization)\s*:\s*[^\r\n]*/giu,
        '<redacted>',
      )
      .replace(/\b(?:https?|wss?|socks5?|ssh):\/\/[^\s<>"']+/giu, '<address>'),
  )
    .replace(/\b(?:https?|wss?|socks5?|ssh):\/\/[^\s<>"']+/giu, '<address>')
    .replace(/[^\s<>"']+/gu, (word) =>
      word.includes('@') && word.includes('.') ? '<email>' : word,
    )
    .replace(
      /\b(?:authorization|cookie|pass(?:word|wd)?|auth|key|api[_-]?key|secret|token|credential)\b["']?\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,;]+)/giu,
      '<redacted>',
    )
    .replace(/\b(?:[A-Za-z0-9_+=/-]{32,}|[0-9]{6,})\b/gu, '<redacted>')
}

function record(value: unknown): Record<string, unknown> | undefined {
  if (value && typeof value === 'object' && !Array.isArray(value))
    return value as Record<string, unknown>
}

function plain(value: unknown): string | null {
  const node = record(value)
  if (node?.type !== 'text' || typeof node.text !== 'string') return null
  return node.text
}

function humanText(traffic: TrafficRecord) {
  const params = record(record(traffic.message)?.params)
  if (!params) return null
  if (traffic.method === 'session/prompt' && Array.isArray(params.prompt)) {
    const text = params.prompt.map(plain).filter(Boolean).join('\n')
    return text ? { role: 'user', text, stream: null } : null
  }
  if (traffic.method !== 'session/update') return null
  const update = record(params.update)
  if (
    !update ||
    (update.sessionUpdate !== 'agent_message_chunk' &&
      update.sessionUpdate !== 'user_message_chunk')
  )
    return null
  const text = plain(update.content)
  return text
    ? {
        role: update.sessionUpdate === 'agent_message_chunk' ? 'agent' : 'user',
        text,
        stream: typeof params.sessionId === 'string' ? params.sessionId : null,
      }
    : null
}

function section(rows: unknown[]) {
  const text = JSON.stringify(rows, null, 2) + '\n'
  if (Buffer.byteLength(text) > MAX_SECTION) throw new PreviewError('request_failed')
  return text
}

export function localReportExtras(
  files: Map<string, string>,
  source: ReportSources | undefined,
  request: { titles: boolean; messages: boolean; from: number; to: number },
) {
  if (!request.titles && !request.messages) return
  if (!source) throw new PreviewError('operation_restricted')
  const inRange = (at: number) => Number.isSafeInteger(at) && at >= request.from && at <= request.to
  if (request.titles) {
    const rows = source
      .sessions()
      .filter((session) => session.origin === 'user' && inRange(session.updatedAt))
      .map((s) => ({
        updatedAt: s.updatedAt,
        title: s.title ? reportText(s.title) : null,
        projectPath: reportText(s.projectPath),
        branch: s.branch ? reportText(s.branch) : null,
      }))
    files.set('sessions.json', section(rows))
  }
  if (request.messages) {
    // Reassemble streamed words before masking. A secret may span several
    // consecutive ACP chunks. Session identifiers never leave this function.
    const rows: { at: number; role: string; text: string; stream: string | null }[] = []
    let bytes = 0
    for (const entry of source.messages()) {
      if (!inRange(entry.at)) continue
      const message = humanText(entry)
      if (!message) continue
      bytes += Buffer.byteLength(message.text)
      if (bytes > MAX_SECTION) throw new PreviewError('request_failed')
      const previous = rows.at(-1)
      if (message.stream && previous?.stream === message.stream && previous.role === message.role) {
        previous.text += message.text
      } else rows.push({ at: entry.at, ...message })
    }
    const clean = rows
      .sort((a, b) => a.at - b.at)
      .map(({ at, role, text }) => ({ at, role, text: reportText(text) }))
    files.set('messages.json', section(clean))
  }
}

// Accept only the bounded, metadata-free RGBA PNG made by the Windows client.
// There is no file picker, arbitrary path, desktop capture or URL in this API.
export function reportWindowImage(raw: unknown): Uint8Array {
  const invalid = () => new PreviewError('invalid_request')
  if (typeof raw !== 'string' || raw.length > 5 * 1024 * 1024) throw invalid()
  const png = Buffer.from(raw, 'base64')
  if (
    png.toString('base64') !== raw ||
    png.length < 57 ||
    png.toString('hex', 0, 8) !== '89504e470d0a1a0a'
  )
    throw invalid()
  let body = false
  for (let cursor = 8; cursor + 12 <= png.length;) {
    const size = png.readUInt32BE(cursor)
    const end = cursor + size + 8
    if (end + 4 > png.length || crc32(png.subarray(cursor + 4, end)) !== png.readUInt32BE(end))
      throw invalid()
    const type = png.toString('latin1', cursor + 4, cursor + 8)
    if (cursor === 8) {
      const width = png.readUInt32BE(16),
        height = png.readUInt32BE(20)
      if (
        type !== 'IHDR' ||
        size !== 13 ||
        width < 1 ||
        height < 1 ||
        width > 8192 ||
        height > 8192 ||
        width * height > 12_000_000 ||
        png.toString('hex', 24, 29) !== '0806000000'
      )
        throw invalid()
    } else if (type === 'IDAT') body ||= size > 0
    else if (type === 'IEND' && size === 0 && body && end + 4 === png.length) return png
    else throw invalid()
    cursor = end + 4
  }
  throw invalid()
}
