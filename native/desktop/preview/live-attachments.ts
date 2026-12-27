// The pipe accepts a selection, never a host attachment id, a URI or an arbitrary
// content block. Only the host can turn a selection into a reference for an agent.
import { Buffer } from 'node:buffer'
import { constants as fsConstants, type Stats } from 'node:fs'
import { lstat, open, realpath } from 'node:fs/promises'
import path from 'node:path'
import { platform } from 'node:process'
import type { HostParams } from '@shared/agent-host'
import {
  ATTACHMENT_BYTES,
  ATTACHMENT_LIMIT,
  EMBED_BYTES,
  IMAGE_BYTES,
  MODEL_IMAGE_TYPES,
  PROMPT_BYTES,
  THUMB_CHARS,
  promptShare,
} from '@shared/attachments'
import { isAnimatedGif } from '@shared/image-info'
import { redactLogText } from '@shared/log/process-log'
import { REDACTED } from '@shared/log/redact'
import { PLUGIN_REF_ID, PLUGIN_REF_LIMITS, type PluginMentionRef } from '@shared/plugin-refs'
import { PLUGIN_ID } from '@shared/plugins'
import type { Attachment, UserContent } from '@shared/thread'
import {
  binaryAttachmentMime,
  modelImageType,
  textOf,
  toArrayBuffer,
} from '../../../src/agent-host/attachments'
import { isInside, samePath } from '../../../src/agent-host/paths'
import { validateLocalActionPath } from './live-file-actions'
import type { UploadPathGranter } from './live-files'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'
import type { HostRequester } from './replica'
import { workingPath } from './working'

type LocalSelection =
  | { kind: 'local'; localPath: string; size: number | null; modified: number }
  | { kind: 'localImage'; localPath: string; size: number; modified: number; thumb?: string }

type Selection =
  | LocalSelection
  | { kind: 'file'; path: string; size?: number; modified?: number }
  | { kind: 'image'; path: string; size?: number; modified?: number; thumb?: string }
  | { kind: 'folder'; path: string }
  | { kind: 'copy'; name: string; data: string }
  | { kind: 'picture'; name: string; data: string; thumb?: string }

export interface TerminalMentionRef {
  terminalId: string
  name: string
}

export interface LiveMessage {
  text: string
  attachments?: Selection[]
  pluginMentions?: PluginMentionRef[]
  terminalRefs?: TerminalMentionRef[]
}

export interface SendLiveMessageOptions {
  /**
   * When true, `projectPath` and project-relative `file`/`image`/`folder` selections belong to a
   * remote host. Local disk inspection (`lstat`/`realpath`) is skipped so the remote host's
   * `attachments.add` validates canonical containment, file kind, and authoritative byte size.
   */
  remote?: boolean
  grantUploadPath?: UploadPathGranter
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
  const { kind, name, data, path, size, modified, thumb } = item
  switch (kind) {
    case 'local':
    case 'localImage': {
      const { localPath } = item
      const hasThumb = kind === 'localImage' && Object.hasOwn(item, 'thumb')
      fields(item, 'kind', 'localPath', 'size', 'modified', ...(hasThumb ? ['thumb'] : []))
      check(typeof localPath === 'string' && localPath.length > 0 && localPath.length <= 4096)
      check(typeof modified === 'number' && Number.isSafeInteger(modified) && modified >= 0)
      if (kind === 'local' && size === null) return { kind, localPath, size, modified }
      check(typeof size === 'number' && Number.isSafeInteger(size) && size >= 0)
      if (hasThumb) {
        check(isValidThumbDataUrl(thumb))
        return { kind, localPath, size, modified, thumb }
      }
      return { kind, localPath, size, modified }
    }
    case 'copy':
      fields(item, 'kind', 'name', 'data')
      check(typeof name === 'string' && name.length <= 255 && !/[\\/]/u.test(name))
      check(typeof data === 'string' && data.length <= 4 * Math.ceil(IMAGE_BYTES / 3))
      return { kind, name, data }
    case 'picture': {
      const hasThumb = Object.hasOwn(item, 'thumb')
      if (hasThumb) {
        fields(item, 'kind', 'name', 'data', 'thumb')
        check(isValidThumbDataUrl(thumb))
      } else {
        fields(item, 'kind', 'name', 'data')
      }
      check(typeof name === 'string' && name.length <= 255 && !/[\\/]/u.test(name))
      check(typeof data === 'string' && data.length <= 4 * Math.ceil(IMAGE_BYTES / 3))
      return hasThumb ? { kind, name, data, thumb: thumb as string } : { kind, name, data }
    }
    case 'folder':
      fields(item, 'kind', 'path')
      check(typeof path === 'string' && path.length <= 4096)
      return { kind, path }
    case 'file': {
      const hasSize = Object.hasOwn(item, 'size')
      const hasModified = Object.hasOwn(item, 'modified')
      if (hasSize || hasModified) {
        fields(item, 'kind', 'path', 'size', 'modified')
        check(typeof path === 'string' && path.length <= 4096)
        check(typeof size === 'number' && Number.isSafeInteger(size) && size >= 0)
        check(typeof modified === 'number' && Number.isSafeInteger(modified) && modified >= 0)
        return { kind, path, size, modified }
      }
      fields(item, 'kind', 'path')
      check(typeof path === 'string' && path.length <= 4096)
      return { kind, path }
    }
    case 'image': {
      const hasSize = Object.hasOwn(item, 'size')
      const hasModified = Object.hasOwn(item, 'modified')
      const hasThumb = Object.hasOwn(item, 'thumb')
      const expected = ['kind', 'path']
      if (hasSize || hasModified) expected.push('size', 'modified')
      if (hasThumb) {
        expected.push('thumb')
        check(isValidThumbDataUrl(thumb))
      }
      fields(item, ...expected)
      check(typeof path === 'string' && path.length <= 4096)
      if (hasSize || hasModified) {
        check(typeof size === 'number' && Number.isSafeInteger(size) && size >= 0)
        check(typeof modified === 'number' && Number.isSafeInteger(modified) && modified >= 0)
        return hasThumb
          ? { kind, path, size, modified, thumb: thumb as string }
          : { kind, path, size, modified }
      }
      return hasThumb ? { kind, path, thumb: thumb as string } : { kind, path }
    }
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

function pluginMention(value: unknown): PluginMentionRef {
  check(value && typeof value === 'object' && !Array.isArray(value))
  const item = value as Record<string, unknown>
  fields(item, 'pluginId', 'source', 'item', 'word', 'name')
  const { pluginId, source, item: itemId, word, name } = item
  check(
    typeof pluginId === 'string' &&
      PLUGIN_ID.test(pluginId) &&
      typeof source === 'string' &&
      PLUGIN_REF_ID.test(source) &&
      typeof itemId === 'string' &&
      itemId.length > 0 &&
      itemId.length <= PLUGIN_REF_LIMITS.itemId &&
      !/[\p{Cc}\p{Cs}]/u.test(itemId) &&
      typeof word === 'string' &&
      word.length > 0 &&
      word.length <= PLUGIN_REF_LIMITS.itemWord &&
      !/[\s\p{Cc}\p{Cs}]/u.test(word) &&
      typeof name === 'string' &&
      name.length > 0 &&
      name.length <= PLUGIN_REF_LIMITS.itemTitle &&
      !/[\p{Cc}\p{Cs}]/u.test(name),
  )
  return { pluginId, source, item: itemId, word, name }
}

export function parsePluginMentions(value: unknown): PluginMentionRef[] {
  check(Array.isArray(value) && value.length > 0 && value.length <= PLUGIN_REF_LIMITS.perMessage)
  return value.map(pluginMention)
}

const MAX_TERMINAL_REFS_PER_MESSAGE = 32
const TERMINAL_ID_CHARS = 128
const TERMINAL_NAME_CHARS = 256

function terminalRef(value: unknown): TerminalMentionRef {
  check(value && typeof value === 'object' && !Array.isArray(value))
  const item = value as Record<string, unknown>
  fields(item, 'terminalId', 'name')
  const { terminalId, name } = item
  check(
    typeof terminalId === 'string' &&
      terminalId.length > 0 &&
      terminalId.length <= TERMINAL_ID_CHARS &&
      !/[\p{Cc}\p{Cs}]/u.test(terminalId) &&
      typeof name === 'string' &&
      name.length > 0 &&
      name.length <= TERMINAL_NAME_CHARS &&
      !/[\p{Cc}\p{Cs}]/u.test(name),
  )
  return { terminalId, name }
}

export function parseTerminalRefs(value: unknown): TerminalMentionRef[] {
  check(Array.isArray(value) && value.length > 0 && value.length <= MAX_TERMINAL_REFS_PER_MESSAGE)
  return value.map(terminalRef)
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
  return byteSource(item.name, data, item.kind === 'picture')
}

function byteSource(name: string, data: Buffer, picture: boolean): Source {
  let mimeType = modelImageType(data)
  if (picture && !mimeType) throw new PreviewError('invalid_request')
  if (!mimeType && data.length <= EMBED_BYTES) {
    const text = textOf(data)
    if (text !== null) {
      if (redactLogText(text) !== text) throw new PreviewError('operation_restricted')
      mimeType = binaryAttachmentMime(name) ?? 'text/plain'
    }
  }
  return {
    name,
    mimeType: mimeType ?? binaryAttachmentMime(name) ?? 'application/octet-stream',
    bytes: toArrayBuffer(data),
  }
}

function safeRemoteProjectPath(projectPath: string): void {
  if (
    typeof projectPath !== 'string' ||
    projectPath.length === 0 ||
    projectPath.length > 4096 ||
    /[\p{Cc}\p{Cs}\u202a-\u202e\u2066-\u2069]/u.test(projectPath) ||
    projectPath.startsWith('//') ||
    projectPath.startsWith('\\\\') ||
    projectPath.startsWith('\\??\\')
  ) {
    throw new PreviewError('operation_restricted')
  }
  const isPosixAbs = projectPath.startsWith('/')
  const isWinAbs = /^[a-z]:[\\/]/i.test(projectPath)
  if (!isPosixAbs && !isWinAbs) throw new PreviewError('operation_restricted')
}

async function projectSource(
  item: Extract<Selection, { path: string }>,
  projectPath: string,
  remote: boolean,
): Promise<Source> {
  safeName(item.path)
  if (remote) {
    // Remote project paths belong to the remote host's filesystem (POSIX or Windows).
    // Never probe them against local disk; let the remote host's `attachments.add` validate
    // canonical containment, symlink safety, file kind, and size.
    safeRemoteProjectPath(projectPath)
    return { projectPath, path: item.path }
  }
  const size = item.kind === 'folder' ? null : item.size
  const modified = item.kind === 'folder' ? undefined : item.modified
  check(size !== undefined && (size === null || modified !== undefined))
  if (!path.isAbsolute(projectPath) || (platform === 'win32' && !/^[a-z]:[\\/]/i.test(projectPath)))
    throw new PreviewError('operation_restricted')
  await checkDiskPath(projectPath, item.path, size, modified)
  return { projectPath, path: item.path }
}

async function checkDiskPath(
  root: string,
  relative: string,
  size: number | null,
  modified?: number,
): Promise<void> {
  const target = path.resolve(root, relative)
  if (!isInside(target, root, platform)) throw new PreviewError('operation_restricted')
  try {
    let current = root
    let info = await lstat(current)
    const device = info.dev
    for (const part of relative.split('/')) {
      if (!info.isDirectory() || info.isSymbolicLink())
        throw new PreviewError('operation_restricted')
      current = path.join(current, part)
      info = await lstat(current)
      if (info.isSymbolicLink() || info.dev !== device)
        throw new PreviewError('operation_restricted')
    }
    const canonical = await realpath(target)
    if (!samePath(canonical, target, platform) || !isInside(canonical, root, platform))
      throw new PreviewError('operation_restricted')
    const valid =
      size === null ? info.isDirectory() : info.isFile() && info.nlink === 1 && info.size === size
    if (!valid || (modified !== undefined && Math.abs(info.mtimeMs - modified) > 1))
      throw new PreviewError('invalid_path')
  } catch (error) {
    throw error instanceof PreviewError ? error : new PreviewError('invalid_path')
  }
}

export async function readLocalUploadBytes(
  localPath: string,
  limit: number,
  snapshot?: { size: number; modified: number },
): Promise<Buffer> {
  const validPath = validateLocalActionPath(localPath, platform)
  if (!validPath) throw new PreviewError('invalid_path')
  let info: Stats
  try {
    info = await lstat(validPath)
  } catch (error) {
    if (
      error instanceof Error &&
      'code' in error &&
      (error.code === 'ENOENT' || error.code === 'ENOTDIR')
    )
      throw new PreviewError('not_found')
    throw error
  }
  if (info.isSymbolicLink() || !info.isFile()) {
    throw new PreviewError('operation_restricted')
  }
  if (info.size > limit) {
    throw new PreviewError('text_too_long')
  }
  const flags =
    fsConstants.O_RDONLY |
    (platform !== 'win32' && typeof fsConstants.O_NOFOLLOW === 'number'
      ? fsConstants.O_NOFOLLOW
      : 0)
  const handle = await open(validPath, flags)
  try {
    const fdInfo = await handle.stat()
    if (!fdInfo.isFile() || fdInfo.dev !== info.dev) {
      throw new PreviewError('operation_restricted')
    }
    if (info.ino !== 0 && fdInfo.ino !== info.ino) {
      throw new PreviewError('conflict')
    }
    if (
      snapshot &&
      (fdInfo.nlink !== 1 ||
        fdInfo.size !== snapshot.size ||
        Math.abs(fdInfo.mtimeMs - snapshot.modified) > 1)
    )
      throw new PreviewError('invalid_path')
    if (fdInfo.size > limit) {
      throw new PreviewError('text_too_long')
    }
    const buf = Buffer.allocUnsafe(Math.min(fdInfo.size + 1, limit + 1))
    let offset = 0
    while (offset < buf.length) {
      const { bytesRead } = await handle.read(buf, offset, buf.length - offset, offset)
      if (bytesRead === 0) break
      offset += bytesRead
    }
    if (offset > limit) throw new PreviewError('text_too_long')
    if (snapshot && (offset !== snapshot.size || (await handle.stat()).mtimeMs !== fdInfo.mtimeMs))
      throw new PreviewError('invalid_path')
    return buf.subarray(0, offset)
  } finally {
    await handle.close()
  }
}

async function localSource(
  item: LocalSelection,
  options: SendLiveMessageOptions,
  crossHost: boolean,
): Promise<Source | (() => Promise<Source>)> {
  const { grantUploadPath } = options
  if (options.remote || !grantUploadPath) throw new PreviewError('operation_restricted')
  const { localPath, size, modified } = item
  const root = path.parse(localPath).root
  if (
    platform === 'win32'
      ? !/^[a-z]:[\\/]$/i.test(root)
      : root !== '/' || /^\/(dev|proc|sys)(\/|$)/.test(localPath)
  )
    throw new PreviewError('operation_restricted')
  const relative = localPath.slice(root.length).split(path.sep).join('/')
  safeName(relative)
  await checkDiskPath(root, relative, size, modified)
  if (crossHost) {
    if (size === null) throw new PreviewError('operation_restricted')
    if (size > IMAGE_BYTES) throw new PreviewError('text_too_long')
    return byteSource(
      path.basename(localPath),
      await readLocalUploadBytes(localPath, IMAGE_BYTES, { size, modified }),
      item.kind === 'localImage',
    )
  }
  if (size !== null && size <= EMBED_BYTES && item.kind === 'local') {
    const text = textOf(await readLocalUploadBytes(localPath, EMBED_BYTES, { size, modified }))
    if (text !== null && redactLogText(text) !== text)
      throw new PreviewError('operation_restricted')
  }
  // Defer the one-shot grant until the whole batch has passed preflight.
  return async () => {
    const grant = await grantUploadPath(localPath, { size, modified })
    if (!grant.grantId || grant.isDirectory !== (size === null) || grant.size !== (size ?? 0))
      throw new PreviewError('invalid_path')
    return { grantId: grant.grantId }
  }
}

export async function sendLiveMessage<T>(
  port: HostRequester,
  message: LiveMessage,
  project: () => string,
  send: (content: UserContent[]) => Promise<T>,
  options: SendLiveMessageOptions = {},
): Promise<T> {
  const content: UserContent[] = message.text ? [{ type: 'text', text: message.text }] : []
  if (message.pluginMentions) {
    for (const ref of message.pluginMentions) {
      content.push({
        type: 'ref',
        ref: {
          kind: 'plugin',
          pluginId: ref.pluginId,
          source: ref.source,
          item: ref.item,
          word: ref.word,
          name: ref.name,
        },
      })
    }
  }
  if (message.terminalRefs) {
    for (const ref of message.terminalRefs) {
      content.push({
        type: 'ref',
        ref: {
          kind: 'terminal',
          terminalId: ref.terminalId,
          name: ref.name,
        },
      })
    }
  }
  if (!message.attachments) return send(content)
  const attachments = await stageAttachments(
    port,
    message.attachments,
    project,
    options,
    Buffer.byteLength(message.text),
  )
  try {
    for (const attachment of attachments) {
      content.push({ type: 'ref', ref: { kind: 'attachment', attachment } })
    }
    return await send(content)
  } catch (error) {
    // After acceptance, the asynchronous turn or queue owns the records.
    await releaseAttachments(port, attachments)
    throw error
  }
}

export async function releaseAttachments(
  port: HostRequester,
  attachments: readonly Attachment[],
): Promise<void> {
  const cleanup = await Promise.allSettled(
    attachments.map(({ id }) => port.request('attachments.remove', { id })),
  )
  if (cleanup.some((result) => result.status === 'rejected'))
    throw new PreviewError('cleanup_failed')
}

function attachmentKind(item: Selection, crossHost: boolean) {
  if (item.kind === 'localImage') return 'image'
  if (item.kind !== 'local') return item.kind
  if (item.size === null) return 'folder'
  return crossHost ? 'copy' : 'file'
}

export async function stageAttachments(
  port: HostRequester,
  items: Selection[],
  project: () => string,
  options: SendLiveMessageOptions & { crossHost?: boolean },
  prompt = 0,
): Promise<Attachment[]> {
  const remote = options.remote === true
  const crossHost = options.crossHost === true
  const root = items.some((item) => 'path' in item) ? project() : ''
  let copies = 0
  let total = 0
  const selections = []
  // Validate the whole batch before registering anything. A rejected second
  // selection must not make the first attachment reach the host.
  for (const item of items) {
    const source =
      'localPath' in item
        ? await localSource(item, options, crossHost)
        : 'path' in item
          ? await projectSource(item, root, remote)
          : copied(item)
    const size = 'bytes' in source ? source.bytes.byteLength : 'size' in item ? (item.size ?? 0) : 0
    if ('bytes' in source) copies += size
    const kind = attachmentKind(item, crossHost)
    const diskReference = kind === 'file' && !remote
    if (!diskReference) total += size
    if (
      copies > IMAGE_BYTES ||
      total > ATTACHMENT_BYTES ||
      (kind === 'image' && size > IMAGE_BYTES)
    )
      throw new PreviewError('text_too_long')
    const name =
      'localPath' in item
        ? path.basename(item.localPath)
        : 'path' in item
          ? path.posix.basename(item.path)
          : item.name
    selections.push({ source, item, name, size, kind, diskReference })
  }
  let actualTotal = 0
  const attachments: Attachment[] = []
  try {
    for (const { source, item, name, size, kind, diskReference } of selections) {
      const thumb = 'thumb' in item && item.thumb ? item.thumb : null
      const attachment = await port.request('attachments.add', {
        source: typeof source === 'function' ? await source() : source,
        thumb,
      })
      if (!isValidAttachmentId(attachment.id) || attachments.some(({ id }) => id === attachment.id))
        throw new PreviewError('invalid_request')
      attachments.push(attachment)
      const isRemotePath = remote && 'path' in item && item.kind !== 'folder'
      const sizeValid =
        kind === 'folder'
          ? attachment.size === null
          : isRemotePath
            ? typeof attachment.size === 'number' &&
              Number.isSafeInteger(attachment.size) &&
              attachment.size >= 0 &&
              (item.size === undefined || item.size === 0 || attachment.size === item.size)
            : attachment.size === size
      const typeValid =
        (kind === 'folder' && attachment.type === 'folder') ||
        (kind === 'file' &&
          (attachment.type === 'file' || (isRemotePath && attachment.type === 'image'))) ||
        ((kind === 'image' || kind === 'picture') && attachment.type === 'image') ||
        (kind === 'copy' &&
          (attachment.type === 'file' || attachment.type === 'text' || attachment.type === 'image'))
      if (attachment.name !== name || attachment.sent !== null || !sizeValid || !typeValid)
        throw new PreviewError('invalid_path')
      const resolvedSize = attachment.size ?? 0
      if (!diskReference) actualTotal += resolvedSize
      const animated = attachment.animated === true
      if (
        actualTotal > ATTACHMENT_BYTES ||
        (!animated &&
          (kind === 'image' || (isRemotePath && attachment.type === 'image')) &&
          resolvedSize > IMAGE_BYTES)
      ) {
        throw new PreviewError('text_too_long')
      }
      prompt += promptShare(attachment)
      if (prompt > PROMPT_BYTES) throw new PreviewError('text_too_long')
    }
    return attachments
  } catch (error) {
    await releaseAttachments(port, attachments)
    throw error
  }
}

const ATTACHMENT_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/
const THUMB_DATA_URL_RE = /^data:image\/(?:png|jpeg|webp|gif);base64,[A-Za-z0-9+/]+={0,2}$/
const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/
const MAX_HELD_IDS = 200
// Allow reading images up to 10 MiB (~13.3 MiB base64, within GPUI's 16 MiB pipe frame)
// so oversized host-held/remote images can be downscaled off the UI thread and synced back
// via `attachments.update`.
const MAX_READ_IMAGE_BYTES = 10 * 1024 * 1024

export function isValidAttachmentId(value: unknown): value is string {
  return typeof value === 'string' && ATTACHMENT_ID_RE.test(value)
}

export function isValidThumbDataUrl(value: unknown): value is string {
  return typeof value === 'string' && value.length <= THUMB_CHARS && THUMB_DATA_URL_RE.test(value)
}

function decodeBoundedImageBase64(raw: unknown, maxBytes: number): Buffer {
  check(typeof raw === 'string')
  const trimmed = raw.trim()
  check(trimmed.length > 0 && trimmed.length % 4 === 0 && BASE64_RE.test(trimmed))
  const maxEncoded = Math.ceil(maxBytes / 3) * 4
  if (trimmed.length > maxEncoded) throw new PreviewError('text_too_long')
  const bytes = Buffer.from(trimmed, 'base64')
  if (bytes.length === 0 || bytes.length > maxBytes) throw new PreviewError('text_too_long')
  return bytes
}

export async function handleAttachmentRead(port: HostRequester, rawId: unknown) {
  check(isValidAttachmentId(rawId))
  const result = await port.request('attachments.read', { id: rawId })
  if (!result || typeof result !== 'object' || !(result.bytes instanceof ArrayBuffer)) {
    throw new PreviewError('request_failed')
  }
  const buf = Buffer.from(result.bytes)
  if (buf.length > ATTACHMENT_BYTES) throw new PreviewError('text_too_long')
  const detectedImage = modelImageType(buf)
  if (detectedImage && buf.length <= MAX_READ_IMAGE_BYTES) {
    const animated = detectedImage === 'image/gif' && isAnimatedGif(buf)
    return {
      id: rawId,
      kind: 'image' as const,
      mimeType: detectedImage,
      size: buf.length,
      data: buf.toString('base64'),
      ...(animated ? { animated: true } : {}),
    }
  }
  if (buf.length <= EMBED_BYTES) {
    const decodedText = textOf(buf)
    if (decodedText !== null) {
      const text = redactLogText(decodedText)
      const redacted = text !== decodedText || text.includes(REDACTED)
      return {
        id: rawId,
        kind: 'text' as const,
        mimeType:
          typeof result.mimeType === 'string' && result.mimeType.length > 0
            ? result.mimeType
            : 'text/plain',
        size: buf.length,
        text,
        redacted,
      }
    }
  }
  return {
    id: rawId,
    kind: 'binary' as const,
    mimeType:
      typeof result.mimeType === 'string' && result.mimeType.length > 0
        ? result.mimeType
        : 'application/octet-stream',
    size: buf.length,
  }
}

export async function handleAttachmentUpdate(
  port: HostRequester,
  params: { id: unknown; thumb: unknown; scaled?: unknown },
) {
  check(isValidAttachmentId(params.id))
  let thumb: string | null = null
  if (params.thumb !== null && params.thumb !== undefined) {
    check(isValidThumbDataUrl(params.thumb))
    thumb = params.thumb
  }
  let scaled: { bytes: ArrayBuffer; mimeType: string } | null = null
  if (params.scaled !== null && params.scaled !== undefined) {
    check(typeof params.scaled === 'object' && !Array.isArray(params.scaled))
    const rec = params.scaled as Record<string, unknown>
    fields(rec, 'mimeType', 'dataBase64')
    check(typeof rec.mimeType === 'string' && MODEL_IMAGE_TYPES.includes(rec.mimeType))
    const bytes = decodeBoundedImageBase64(rec.dataBase64, IMAGE_BYTES)
    const detected = modelImageType(bytes)
    check(detected === rec.mimeType)
    scaled = { mimeType: rec.mimeType, bytes: toArrayBuffer(bytes) }
  }
  const updated = await port.request('attachments.update', {
    id: params.id,
    thumb,
    scaled,
  })
  return {
    id: updated.id,
    type: updated.type,
    name: updated.name,
    mimeType: updated.mimeType,
    size: updated.size,
    thumb: updated.thumb,
    ...(updated.animated ? { animated: true } : {}),
  }
}

export async function handleAttachmentHeld(port: HostRequester, rawIds: unknown) {
  check(Array.isArray(rawIds) && rawIds.length <= MAX_HELD_IDS)
  const unique: string[] = []
  const allowed = new Set<string>()
  for (const item of rawIds) {
    check(isValidAttachmentId(item))
    if (!allowed.has(item)) {
      allowed.add(item)
      unique.push(item)
    }
  }
  if (unique.length === 0) return { ids: [] as string[] }
  const held = await port.request('attachments.held', { ids: unique })
  if (!Array.isArray(held)) throw new PreviewError('request_failed')
  return {
    ids: held.filter((id): id is string => typeof id === 'string' && allowed.has(id)),
  }
}

export async function handleAttachmentStage(
  port: HostRequester,
  rawSelection: unknown,
  resolveProject: () => string,
  options: SendLiveMessageOptions = {},
) {
  const [attachment] = await stageAttachments(
    port,
    [selection(rawSelection)],
    resolveProject,
    options,
  )
  const animated = attachment.animated === true
  return {
    id: attachment.id,
    type: attachment.type,
    name: attachment.name,
    mimeType: attachment.mimeType,
    size: attachment.size,
    thumb: attachment.thumb,
    ...(animated ? { animated: true } : {}),
  }
}

export async function handleAttachmentRemove(port: HostRequester, rawId: unknown) {
  check(isValidAttachmentId(rawId))
  await port.request('attachments.remove', { id: rawId })
  return { id: rawId, removed: true as const }
}

export type AttachmentsServiceContext = Pick<ServiceContext, 'port'> &
  SendLiveMessageOptions & {
    workspace?: ServiceContext['workspace']
  }

export class AttachmentsService {
  private closed = false
  private readonly stagedByRow = new Map<number, Set<string>>()

  constructor(private readonly ctx: AttachmentsServiceContext) {}

  private trackStaged(rowId: number, attachmentId: string): void {
    let set = this.stagedByRow.get(rowId)
    if (!set) {
      set = new Set()
      this.stagedByRow.set(rowId, set)
    }
    set.add(attachmentId)
  }

  private untrackStaged(attachmentId: string): void {
    for (const [rowId, set] of this.stagedByRow) {
      if (set.delete(attachmentId) && set.size === 0) {
        this.stagedByRow.delete(rowId)
      }
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('session_closed')
    if (
      !Number.isSafeInteger(id) ||
      id < 0 ||
      !Number.isSafeInteger(token) ||
      token <= 0 ||
      !data ||
      typeof data !== 'object' ||
      Array.isArray(data)
    ) {
      throw new PreviewError('invalid_request')
    }
    const body = data as Record<string, unknown>
    try {
      switch (body.action) {
        case 'stage': {
          check(Object.hasOwn(body, 'selection'))
          for (const key of Object.keys(body)) {
            check(key === 'action' || key === 'selection' || key === 'project')
          }
          const resolveProject = () => {
            if (!this.ctx.workspace) throw new PreviewError('operation_restricted')
            const requested = typeof body.project === 'string' ? body.project : undefined
            return this.ctx.workspace(id, requested)
          }
          const staged = await handleAttachmentStage(
            this.ctx.port,
            body.selection,
            resolveProject,
            this.ctx,
          )
          if (this.closed) {
            await this.ctx.port.request('attachments.remove', { id: staged.id }).catch(() => {})
            throw new PreviewError('session_closed')
          }
          this.trackStaged(id, staged.id)
          return staged
        }
        case 'read':
          fields(body, 'action', 'id')
          return await handleAttachmentRead(this.ctx.port, body.id)
        case 'update':
          check(Object.hasOwn(body, 'id') && Object.hasOwn(body, 'thumb'))
          for (const key of Object.keys(body)) {
            check(key === 'action' || key === 'id' || key === 'thumb' || key === 'scaled')
          }
          return await handleAttachmentUpdate(this.ctx.port, {
            id: body.id,
            thumb: body.thumb,
            scaled: body.scaled ?? null,
          })
        case 'held': {
          fields(body, 'action', 'ids')
          const result = await handleAttachmentHeld(this.ctx.port, body.ids)
          const heldSet = new Set(result.ids)
          for (const queried of body.ids as string[]) {
            if (!heldSet.has(queried)) this.untrackStaged(queried)
          }
          return result
        }
        case 'remove': {
          fields(body, 'action', 'id')
          const removed = await handleAttachmentRemove(this.ctx.port, body.id)
          this.untrackStaged(removed.id)
          return removed
        }
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.stagedByRow.clear()
  }
}
