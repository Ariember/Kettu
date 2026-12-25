// Live `@Bot` cross-session handoff service for GPUI `--live` mode.
// Validates GPUI draft selections, stages carried attachments onto the host,
// builds bounded `bots.handoff` payloads via `@shared/bot-handoff` and
// `@shared/mention-menu`, releases unconsumed workspace file/folder records on
// success, and rolls back every newly staged attachment on failure.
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
import {
  buildBotHandoffRequest,
  executeBotHandoff,
  planBotHandoffAttachments,
  type HandoffDraftAttachment,
} from '@shared/bot-handoff'
import { hostOfScopedBotId, rawBotIdFromKey } from '@shared/bot-sidebar-dedupe'
import type { HostRequester } from './replica'
import { redactLogText } from '@shared/log/process-log'
import { formatBotHandoffResources } from '@shared/mention-menu'
import type { Platform } from '@shared/platform'
import { PortRequestError } from '@shared/port-rpc'
import type { Attachment } from '@shared/thread'
import { modelImageType, textOf, toArrayBuffer } from '../../../src/agent-host/attachments'
import { isInside, samePath } from '../../../src/agent-host/paths'
import { parseAttachments } from './live-attachments'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import { workingPath } from './working'

const MAX_CONTEXT_SUMMARY_CHARS = 8_000
const MAX_ID_CHARS = 128
const ARTIFACT_ID_RE = /^art_[0-9A-HJKMNP-TV-Z]{26}$/
const SENSITIVE_PATH =
  /(?:^|\/)(?:\.env(?:\..*)?|\.npmrc|\.netrc|\.pypirc|\.git-credentials|\.ssh|\.aws|\.gnupg|id_(?:rsa|dsa|ecdsa|ed25519)|credentials\.json|[^/]+\.(?:pem|key|p12|pfx))(?:\/|$)/i

const HANDOFF_KEYS = new Set([
  'action',
  'botId',
  'body',
  'contextSummary',
  'project',
  'attachments',
  'artifacts',
])

type Selection = ReturnType<typeof parseAttachments>[number]
type AttachmentSource = HostParams<'attachments.add'>['source']

export interface BotMentionsServiceOptions {
  targetPort?: (hostId: string, botId: string) => HostRequester
  /**
   * True when the desktop window talks to a remote host whose filesystem differs from local disk.
   * Local `lstat`/`realpath` checks are skipped and the remote host's `attachments.add` validates
   * canonical containment, file kind, and size.
   */
  remote?: boolean
}

export interface BotMentionHandoffResult {
  action: 'mention.handoff'
  botId: string
  botSessionId: string
  entryId: string
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value))
}

function assertAllowedKeys(record: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(record)) {
    if (!allowed.has(key)) throw new PreviewError('invalid_request')
  }
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\p{Cs}]/u.test(value)
}

function hasForbiddenMultilineCode(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdfff) return true
    if (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d) return true
    if (code === 0x7f || (code >= 0x80 && code <= 0x9f)) return true
  }
  return false
}

function safeId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    !value ||
    value.length > MAX_ID_CHARS ||
    hasControlOrSurrogate(value) ||
    /\s/u.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function safeName(value: string): void {
  if (
    !workingPath(value) ||
    /[\\\u202a-\u202e\u2066-\u2069]/u.test(value) ||
    SENSITIVE_PATH.test(value)
  ) {
    throw new PreviewError('operation_restricted')
  }
}

function safeRemoteProjectPath(projectPath: string): void {
  if (
    typeof projectPath !== 'string' ||
    projectPath.length === 0 ||
    projectPath.length > 4_096 ||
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

function copiedSource(item: Extract<Selection, { data: string }>): AttachmentSource {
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
  remote: boolean,
): Promise<AttachmentSource> {
  safeName(item.path)
  if (remote) {
    safeRemoteProjectPath(projectPath)
    return { projectPath, path: item.path }
  }
  if (item.kind !== 'folder' && (item.size === undefined || item.modified === undefined)) {
    throw new PreviewError('invalid_request')
  }
  if (
    !path.isAbsolute(projectPath) ||
    (platform === 'win32' && !/^[a-z]:[\\/]/i.test(projectPath))
  ) {
    throw new PreviewError('operation_restricted')
  }
  const target = path.resolve(projectPath, item.path)
  if (!isInside(target, projectPath, platform)) throw new PreviewError('operation_restricted')
  try {
    const canonicalProject = await realpath(projectPath)
    let current = projectPath
    let info = await lstat(current)
    const device = info.dev
    for (const part of item.path.split('/')) {
      if (!info.isDirectory() || info.isSymbolicLink()) {
        throw new PreviewError('operation_restricted')
      }
      current = path.join(current, part)
      info = await lstat(current)
      if (info.isSymbolicLink() || info.dev !== device) {
        throw new PreviewError('operation_restricted')
      }
    }
    const canonical = await realpath(target)
    const expectedTarget = path.resolve(canonicalProject, item.path)
    if (
      !samePath(canonical, expectedTarget, platform) ||
      !isInside(canonical, canonicalProject, platform)
    ) {
      throw new PreviewError('operation_restricted')
    }
    const valid =
      item.kind === 'folder'
        ? info.isDirectory()
        : info.isFile() &&
          info.nlink === 1 &&
          info.size === item.size &&
          Math.abs(info.mtimeMs - item.modified!) <= 1
    if (!valid) throw new PreviewError('invalid_path')
  } catch (error) {
    throw error instanceof PreviewError ? error : new PreviewError('invalid_path')
  }
  return { projectPath, path: item.path }
}

/** Validates deduplicated artifact IDs (`art_` + 26 Crockford Base32 chars). */
export function parseArtifactIds(value: unknown): string[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > ATTACHMENT_LIMIT) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of value) {
    if (typeof item !== 'string' || !ARTIFACT_ID_RE.test(item)) {
      throw new PreviewError('invalid_request')
    }
    if (seen.has(item)) continue
    seen.add(item)
    out.push(item)
  }
  return out
}

/** Appends lightweight `kettu://artifact/<id>` lines matching composer artifact references. */
export function formatAttachedArtifactsText(body: string, artifactIds: readonly string[]): string {
  if (artifactIds.length === 0) return body
  const block = artifactIds.map((id) => `kettu://artifact/${id}`).join('\n')
  const trimmed = body.trimEnd()
  return trimmed.trim().length > 0 ? `${trimmed}\n\n${block}` : block
}

/** Infers host platform from a `file://` URI or workspace path for remote hosts. */
export function inferAttachmentPlatform(
  uri: string | null,
  workspaceFolder: string | null,
  remote: boolean,
): Platform {
  if (!remote) {
    if (platform === 'win32' || platform === 'darwin' || platform === 'linux') return platform
    return 'linux'
  }
  if (uri && (/^file:\/\/\/[a-z]:/i.test(uri) || /^file:\/\/(?!localhost\/)[^/]+\//i.test(uri))) {
    return 'win32'
  }
  if (
    workspaceFolder &&
    (/^[a-z]:[\\/]/i.test(workspaceFolder) || workspaceFolder.startsWith('\\\\'))
  ) {
    return 'win32'
  }
  return 'linux'
}

function classifyHandoffError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  const code =
    error instanceof PortRequestError
      ? error.code
      : error instanceof Error && 'code' in error && typeof error.code === 'string'
        ? error.code
        : null
  if (code !== null) {
    if (code === 'not_found') return 'not_found'
    if (code === 'conflict') return 'conflict'
    if (code === 'forbidden') return 'operation_restricted'
    if (code === 'invalid_params') return 'invalid_request'
    if (code === 'unavailable') return 'agent_unavailable'
  }
  return toSafeErrorCode(error, fallback)
}

export class BotMentionsService {
  private closing = false
  private readonly remote: boolean

  constructor(
    private readonly ctx: ServiceContext,
    private readonly options: BotMentionsServiceOptions = {},
  ) {
    this.remote = options.remote === true
  }

  close(): void {
    this.closing = true
  }

  async handle(id: number, _token: number, data: unknown): Promise<BotMentionHandoffResult> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || data.action !== 'mention.handoff') {
      throw new PreviewError('invalid_request')
    }
    assertAllowedKeys(data, HANDOFF_KEYS)

    const botId = typeof data.botId === 'string' ? data.botId : ''
    const botHostId = hostOfScopedBotId(botId)
    const rawId = safeId(rawBotIdFromKey(botId))
    if (botHostId !== null && botId !== 'kettu-host:' + safeId(botHostId) + ':' + rawId) {
      throw new PreviewError('invalid_request')
    }
    const target = botHostId === null ? this.ctx.port : this.options.targetPort?.(botHostId, rawId)
    if (!target) throw new PreviewError('agent_unavailable')
    if (typeof data.body !== 'string' || hasForbiddenMultilineCode(data.body)) {
      throw new PreviewError('invalid_request')
    }
    if (Buffer.byteLength(data.body, 'utf8') > PROMPT_BYTES) {
      throw new PreviewError('text_too_long')
    }
    const body = data.body.trim()

    let contextSummary: string | undefined
    if (data.contextSummary !== undefined && data.contextSummary !== null) {
      if (
        typeof data.contextSummary !== 'string' ||
        hasForbiddenMultilineCode(data.contextSummary)
      ) {
        throw new PreviewError('invalid_request')
      }
      const cleaned = data.contextSummary.replace(/\s+/g, ' ').trim()
      if (cleaned.length > MAX_CONTEXT_SUMMARY_CHARS) {
        contextSummary = cleaned.slice(0, MAX_CONTEXT_SUMMARY_CHARS)
      } else if (cleaned) {
        contextSummary = cleaned
      }
    }

    const selections = data.attachments === undefined ? [] : parseAttachments(data.attachments)
    const artifacts = data.artifacts === undefined ? [] : parseArtifactIds(data.artifacts)

    if (!body && selections.length === 0 && artifacts.length === 0) {
      throw new PreviewError('empty_text')
    }

    let sessionId: string
    try {
      sessionId = safeId(this.ctx.session(id))
    } catch {
      throw new PreviewError('session_not_started')
    }

    const needsWorkspace = selections.some((item) => 'path' in item)
    let workspaceFolder: string | null = null
    if (needsWorkspace) {
      workspaceFolder = this.ctx.workspace(id, data.project)
    } else if (typeof data.project === 'string' && data.project.trim().length > 0) {
      try {
        workspaceFolder = this.ctx.workspace(id, data.project)
      } catch {
        workspaceFolder = null
      }
    }

    // Validate the whole selection batch before staging anything on the host so a rejected
    // second selection never registers the first one.
    let copies = 0
    let total = 0
    const prepared: Array<{
      source: AttachmentSource
      item: Selection
      name: string
      size: number
    }> = []
    for (const item of selections) {
      const source =
        'path' in item
          ? await projectSource(item, workspaceFolder ?? '', this.remote)
          : copiedSource(item)
      const size =
        'bytes' in source ? source.bytes.byteLength : 'size' in item ? (item.size ?? 0) : 0
      if ('bytes' in source) copies += size
      total += size
      if (
        copies > IMAGE_BYTES ||
        total > ATTACHMENT_BYTES ||
        (item.kind === 'image' && size > IMAGE_BYTES)
      ) {
        throw new PreviewError('text_too_long')
      }
      const name = 'path' in item ? path.posix.basename(item.path) : item.name
      prepared.push({ source, item, name, size })
    }

    let promptBytes = Buffer.byteLength(body, 'utf8')
    let actualTotal = 0
    const createdIds: string[] = []
    const stagedDrafts: HandoffDraftAttachment[] = []
    let accepted = false
    let releaseAfterSuccess: readonly { attachment: Attachment }[] = []

    try {
      for (const { source, item, name, size } of prepared) {
        const attachment = await this.ctx.port.request('attachments.add', {
          source,
          thumb: null,
        })
        if (
          typeof attachment.id !== 'string' ||
          !attachment.id ||
          createdIds.includes(attachment.id)
        ) {
          throw new PreviewError('invalid_request')
        }
        createdIds.push(attachment.id)

        const isRemotePath = this.remote && 'path' in item
        const sizeValid =
          item.kind === 'folder'
            ? attachment.size === null
            : isRemotePath
              ? typeof attachment.size === 'number' &&
                Number.isSafeInteger(attachment.size) &&
                attachment.size >= 0 &&
                (item.size === undefined || item.size === 0 || attachment.size === item.size)
              : attachment.size === size
        const typeValid =
          (item.kind === 'folder' && attachment.type === 'folder') ||
          (item.kind === 'file' &&
            (attachment.type === 'file' || (isRemotePath && attachment.type === 'image'))) ||
          ((item.kind === 'image' || item.kind === 'picture') && attachment.type === 'image') ||
          (item.kind === 'copy' &&
            (attachment.type === 'file' ||
              attachment.type === 'text' ||
              attachment.type === 'image'))
        if (attachment.name !== name || attachment.sent !== null || !sizeValid || !typeValid) {
          throw new PreviewError('invalid_path')
        }
        const resolvedSize = attachment.size ?? 0
        actualTotal += resolvedSize
        if (
          actualTotal > ATTACHMENT_BYTES ||
          ((item.kind === 'image' || (isRemotePath && attachment.type === 'image')) &&
            resolvedSize > IMAGE_BYTES)
        ) {
          throw new PreviewError('text_too_long')
        }
        promptBytes += promptShare(attachment)
        if (promptBytes > PROMPT_BYTES) throw new PreviewError('text_too_long')

        stagedDrafts.push({
          name,
          attachment,
          hostId: null,
          platform: inferAttachmentPlatform(attachment.uri, workspaceFolder, this.remote),
        })
      }

      const plan = planBotHandoffAttachments({
        attachments: stagedDrafts,
        workspaceFolder,
        botHostId,
      })
      const withResources = formatBotHandoffResources(body, plan.resources)
      const handoffText = formatAttachedArtifactsText(withResources, artifacts)
      if (!handoffText.trim() && plan.carried.length === 0) {
        throw new PreviewError('empty_text')
      }

      const res = await executeBotHandoff({
        plan,
        botHostId,
        buildRequest: (carriedAttachments) =>
          buildBotHandoffRequest({
            botId: rawId,
            sessionId,
            text: handoffText,
            carriedAttachments,
            ...(contextSummary ? { contextSummary } : {}),
          }),
        readAttachment: (_host, id) => this.ctx.port.request('attachments.read', { id }),
        addAttachment: (_host, params) => target.request('attachments.add', params),
        removeAttachment: async (_host, id) => {
          await target.request('attachments.remove', { id })
        },
        sendHandoff: (payload) => target.request('bots.handoff', payload),
        releaseOriginals: (items) => {
          releaseAfterSuccess = items
        },
      })
      if (
        !res ||
        typeof res.botSessionId !== 'string' ||
        !res.botSessionId ||
        hasControlOrSurrogate(res.botSessionId) ||
        typeof res.entryId !== 'string' ||
        !res.entryId ||
        hasControlOrSurrogate(res.entryId)
      ) {
        throw new PreviewError('request_failed')
      }
      accepted = true
      return {
        action: 'mention.handoff',
        botId,
        botSessionId: res.botSessionId,
        entryId: res.entryId,
      }
    } catch (error) {
      if (!accepted && createdIds.length > 0) {
        const cleanup = await Promise.allSettled(
          createdIds.map((attId) => this.ctx.port.request('attachments.remove', { id: attId })),
        )
        if (cleanup.some((result) => result.status === 'rejected')) {
          throw new PreviewError('cleanup_failed')
        }
      }
      throw new PreviewError(classifyHandoffError(error, 'prompt_failed'))
    } finally {
      if (accepted && releaseAfterSuccess.length > 0) {
        // Release unconsumed disk file/folder records whose paths were formatted into text,
        // matching upstream `releaseOriginals` without failing an already-accepted handoff.
        await Promise.allSettled(
          releaseAfterSuccess.map(({ attachment }) =>
            this.ctx.port.request('attachments.remove', { id: attachment.id }),
          ),
        )
      }
    }
  }
}
