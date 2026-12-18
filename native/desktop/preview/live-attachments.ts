// The pipe accepts a selection, never a host attachment id, a URI or an arbitrary
// content block. Only the host can turn a selection into a reference for an agent.
import { Buffer } from 'node:buffer'
import { lstat, realpath } from 'node:fs/promises'
import path from 'node:path'
import { platform } from 'node:process'
import type { HostParams } from '@shared/agent-host'
import {
  ATTACHMENT_BYTES,
  ATTACHMENT_LIMIT,
  EMBED_BYTES,
  IMAGE_BYTES,
  PROMPT_BYTES,
  promptShare,
} from '@shared/attachments'
import { redactLogText } from '@shared/log/process-log'
import type { UserContent } from '@shared/thread'
import { modelImageType, textOf, toArrayBuffer } from '../../../src/agent-host/attachments'
import { isInside, samePath } from '../../../src/agent-host/paths'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'
import { workingPath } from './working'

type Selection =
  | { kind: 'file' | 'image'; path: string; size: number; modified: number }
  | { kind: 'folder'; path: string }
  | { kind: 'copy' | 'picture'; name: string; data: string }

export interface LiveMessage {
  text: string
  attachments?: Selection[]
}

function check(ok: unknown): asserts ok {
  if (!ok) throw new PreviewError('invalid_request')
}

function fields(record: Record<string, unknown>, ...keys: string[]): void {
  check(
    Object.keys(record).length === keys.length && keys.every((key) => Object.hasOwn(record, key)),
  )
}

function selection(value: unknown): Selection {
  check(value && typeof value === 'object' && !Array.isArray(value))
  const item = value as Record<string, unknown>
  const { kind, name, data, path, size, modified } = item
  switch (kind) {
    case 'copy':
    case 'picture':
      fields(item, 'kind', 'name', 'data')
      check(typeof name === 'string' && name.length <= 255 && !/[\\/]/u.test(name))
      check(typeof data === 'string' && data.length <= 4 * Math.ceil(IMAGE_BYTES / 3))
      return { kind, name, data }
    case 'folder':
      fields(item, 'kind', 'path')
      check(typeof path === 'string' && path.length <= 4096)
      return { kind, path }
    case 'file':
    case 'image':
      fields(item, 'kind', 'path', 'size', 'modified')
      check(typeof path === 'string' && path.length <= 4096)
      check(typeof size === 'number' && Number.isSafeInteger(size) && size >= 0)
      check(typeof modified === 'number' && Number.isSafeInteger(modified) && modified >= 0)
      return { kind, path, size, modified }
    default:
      throw new PreviewError('invalid_request')
  }
}

export function parseAttachments(value: unknown): Selection[] {
  check(Array.isArray(value) && value.length > 0 && value.length <= ATTACHMENT_LIMIT)
  const items = value.map(selection)
  // Base64 gets at most 5 MiB of the 7 MiB line. Leave room for escaped text.
  const encoded = items.reduce((sum, item) => sum + ('data' in item ? item.data.length : 0), 0)
  check(encoded <= 4 * Math.ceil(IMAGE_BYTES / 3) + 4 * items.length)
  return items
}

const sensitive =
  /(?:^|\/)(?:\.env(?:\..*)?|\.npmrc|\.netrc|\.pypirc|\.git-credentials|\.ssh|\.aws|\.gnupg|id_(?:rsa|dsa|ecdsa|ed25519)|credentials\.json|[^/]+\.(?:pem|key|p12|pfx))(?:\/|$)/i

function safeName(value: string): void {
  if (!workingPath(value) || /[\\\u202a-\u202e\u2066-\u2069]/u.test(value) || sensitive.test(value))
    throw new PreviewError('operation_restricted')
}

type Source = HostParams<'attachments.add'>['source']

// Copies have no path on the receiving side. In particular, never interpret
// pasted text, a chip's display name or a previous thread entry as a path.
function copied(item: Extract<Selection, { data: string }>): Source {
  safeName(item.name)
  const data = Buffer.from(item.data, 'base64')
  if (data.toString('base64') !== item.data) throw new PreviewError('invalid_request')
  let mimeType = modelImageType(data)
  if (item.kind === 'picture' && !mimeType) throw new PreviewError('invalid_request')
  if (!mimeType && data.length <= EMBED_BYTES) {
    const text = textOf(data)
    if (text !== null) {
      if (redactLogText(text) !== text) throw new PreviewError('operation_restricted')
      mimeType = 'text/plain'
    }
  }
  return {
    name: item.name,
    mimeType: mimeType ?? 'application/octet-stream',
    bytes: toArrayBuffer(data),
  }
}

async function projectSource(
  item: Extract<Selection, { path: string }>,
  projectPath: string,
): Promise<Source> {
  safeName(item.path)
  if (!path.isAbsolute(projectPath) || (platform === 'win32' && !/^[a-z]:[\\/]/i.test(projectPath)))
    throw new PreviewError('operation_restricted')
  const target = path.resolve(projectPath, item.path)
  if (!isInside(target, projectPath, platform)) throw new PreviewError('operation_restricted')
  try {
    let current = projectPath
    let info = await lstat(current)
    const device = info.dev
    for (const part of item.path.split('/')) {
      if (!info.isDirectory() || info.isSymbolicLink())
        throw new PreviewError('operation_restricted')
      current = path.join(current, part)
      info = await lstat(current)
      if (info.isSymbolicLink() || info.dev !== device)
        throw new PreviewError('operation_restricted')
    }
    const canonical = await realpath(target)
    if (!samePath(canonical, target, platform) || !isInside(canonical, projectPath, platform))
      throw new PreviewError('operation_restricted')
    const valid =
      item.kind === 'folder'
        ? info.isDirectory()
        : info.isFile() &&
          info.nlink === 1 &&
          info.size === item.size &&
          Math.abs(info.mtimeMs - item.modified) <= 1
    if (!valid) throw new PreviewError('invalid_path')
  } catch (error) {
    throw error instanceof PreviewError ? error : new PreviewError('invalid_path')
  }
  // Use the same host containment check as project mentions, even after the
  // local check. A folder is a single reference and is never walked here.
  return { projectPath, path: item.path }
}

export async function sendLiveMessage<T>(
  port: HostRequester,
  message: LiveMessage,
  project: () => string,
  send: (content: UserContent[]) => Promise<T>,
): Promise<T> {
  const content: UserContent[] = message.text ? [{ type: 'text', text: message.text }] : []
  if (!message.attachments) return send(content)
  const items = message.attachments
  const root = items.some((item) => 'path' in item) ? project() : ''
  let copies = 0
  let total = 0
  const selections = []
  // Validate the whole batch before registering anything. A rejected second
  // selection must not make the first attachment reach the host.
  for (const item of items) {
    const source = 'path' in item ? await projectSource(item, root) : copied(item)
    const size = 'bytes' in source ? source.bytes.byteLength : 'size' in item ? item.size : 0
    if ('bytes' in source) copies += size
    total += size
    if (
      copies > IMAGE_BYTES ||
      total > ATTACHMENT_BYTES ||
      (item.kind === 'image' && size > IMAGE_BYTES)
    )
      throw new PreviewError('text_too_long')
    const name = 'path' in item ? path.basename(item.path) : item.name
    selections.push({ source, item, name, size })
  }
  let prompt = Buffer.byteLength(message.text)
  const ids: string[] = []
  try {
    for (const { source, item, name, size } of selections) {
      const attachment = await port.request('attachments.add', { source, thumb: null })
      if (typeof attachment.id !== 'string' || !attachment.id || ids.includes(attachment.id))
        throw new PreviewError('invalid_request')
      ids.push(attachment.id)
      if (
        attachment.name !== name ||
        attachment.sent !== null ||
        attachment.size !== (item.kind === 'folder' ? null : size) ||
        (item.kind === 'folder' && attachment.type !== 'folder') ||
        (item.kind === 'file' && attachment.type !== 'file') ||
        ((item.kind === 'image' || item.kind === 'picture') && attachment.type !== 'image')
      )
        throw new PreviewError('invalid_path')
      prompt += promptShare(attachment)
      if (prompt > PROMPT_BYTES) throw new PreviewError('text_too_long')
      // sessions.resolveAttachments owns model capabilities and delivery as
      // an image, embedded context, inline text or a resource link.
      content.push({ type: 'ref', ref: { kind: 'attachment', attachment } })
    }
    return await send(content)
  } catch (error) {
    // No cleanup after acceptance: an asynchronous turn or the queue owns the
    // records then, including when a subsequent open or sendNow fails.
    const cleanup = await Promise.allSettled(
      ids.map((id) => port.request('attachments.remove', { id })),
    )
    if (cleanup.some((result) => result.status === 'rejected'))
      throw new PreviewError('cleanup_failed')
    throw error
  }
}
