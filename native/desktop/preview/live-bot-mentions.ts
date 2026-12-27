// Live `@Bot` cross-session handoff service for GPUI `--live` mode.
// Validates GPUI draft selections, stages carried attachments onto the host,
// builds bounded `bots.handoff` payloads via `@shared/bot-handoff` and
// `@shared/mention-menu`, releases unconsumed workspace file/folder records on
// success, and rolls back every newly staged attachment on failure.
import { Buffer } from 'node:buffer'
import { platform } from 'node:process'
import { ATTACHMENT_LIMIT, PROMPT_BYTES } from '@shared/attachments'
import {
  buildBotHandoffRequest,
  executeBotHandoff,
  planBotHandoffAttachments,
  type HandoffDraftAttachment,
} from '@shared/bot-handoff'
import { hostOfScopedBotId, rawBotIdFromKey } from '@shared/bot-sidebar-dedupe'
import type { HostRequester } from './replica'
import { formatBotHandoffResources } from '@shared/mention-menu'
import type { Platform } from '@shared/platform'
import { PortRequestError } from '@shared/port-rpc'
import type { Attachment } from '@shared/thread'
import {
  parseAttachments,
  stageAttachments,
  releaseAttachments,
  type SendLiveMessageOptions,
} from './live-attachments'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_CONTEXT_SUMMARY_CHARS = 8_000
const MAX_ID_CHARS = 128
const ARTIFACT_ID_RE = /^art_[0-9A-HJKMNP-TV-Z]{26}$/
const HANDOFF_KEYS = new Set([
  'action',
  'botId',
  'body',
  'contextSummary',
  'project',
  'attachments',
  'artifacts',
])

export interface BotMentionsServiceOptions extends SendLiveMessageOptions {
  targetPort?: (hostId: string, botId: string) => HostRequester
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

    let staged: Attachment[] = []
    let accepted = false
    let releaseAfterSuccess: readonly { attachment: Attachment }[] = []
    try {
      staged = await stageAttachments(
        this.ctx.port,
        selections,
        () => workspaceFolder ?? '',
        { ...this.options, crossHost: botHostId !== null },
        Buffer.byteLength(body, 'utf8'),
      )
      const stagedDrafts: HandoffDraftAttachment[] = staged.map((attachment) => ({
        name: attachment.name,
        attachment,
        hostId: null,
        platform: inferAttachmentPlatform(attachment.uri, workspaceFolder, this.remote),
      }))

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
      if (!accepted) await releaseAttachments(this.ctx.port, staged)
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
