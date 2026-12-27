// End-to-end isolated integration tests connecting the GPUI preview handoff handler
// (`BotMentionsService`) directly to real `Attachments`, `Files`, `SessionManager`, and
// `BotManager` with a local in-process fake agent (no real CLI sign-in, no user config, no
// outbound network, and zero mocked RPC replies).

import { mkdir, mkdtemp, realpath, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { HostMethod, HostParams, Project } from '@shared/agent-host'
import type { AgentId } from '@shared/agents'
import { DEFAULT_BOT_LIMITS } from '@shared/bots'
import { DEFAULT_SETTINGS, type HostSettings } from '@shared/settings'
import type { ConfigOption, FromSession, StopReason } from '@shared/thread'
import { BotMentionsService } from '../../../native/desktop/preview/live-bot-mentions'
import type { ServiceContext } from '../../../native/desktop/preview/live-services'
import type { AgentManager } from '../agents'
import { Attachments } from '../attachments'
import type { PromptBlock, SessionTarget } from '../connection'
import { Diagnostics } from '../diagnostics'
import { FilesService } from '../files'
import type { Projects } from '../projects'
import type { ScratchFolders } from '../scratch'
import { SessionManager } from '../sessions'
import type { SessionEvents } from '../sessions/deps'
import { returnedFile, sessionsFile } from '../storage'
import { BotManager } from './manager'

// Valid 1x1 transparent PNG.
const TINY_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
)

const ARTIFACT_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'

function makeHostSettings(): HostSettings {
  return {
    locale: 'en',
    initialSetupDone: true,
    agents: {},
    addedAgents: [],
    disabledAgents: [],
    proxy: { mode: 'environment' },
    git: { ...DEFAULT_SETTINGS.git },
    mcp: { kettu: { off: [] } },
    marketplace: { mcp: [], skills: [] },
    startModes: {},
    idleSessions: DEFAULT_SETTINGS.idleSessions,
    workflow: DEFAULT_SETTINGS.workflow,
    startedSessions: DEFAULT_SETTINGS.startedSessions,
    bots: { maxConcurrent: 8, allowAgentHandoff: true },
    usage: { fromComputer: false },
    sessionTitles: true,
    promptSuggestions: true,
    continueAfterLimit: true,
    agentPasswords: false,
    lightModel: { mode: 'small' },
    defaultAgent: 'claude-code',
    computerUse: DEFAULT_SETTINGS.computerUse,
    downloadService: false,
  }
}

function fakeAgentStatus(
  id: AgentId,
): ReturnType<ConstructorParameters<typeof BotManager>[0]['agents']>[number] {
  return {
    id,
    name: 'Claude Code',
    shortName: 'Claude',
    harnessId: id,
    harnessName: 'Claude Code',
    isDefault: true,
    hidden: false,
    disabled: false,
    apiKey: null,
    state: 'ready',
    version: '1.0.0',
    package: null,
    signIn: 'signed-in',
    authMethods: [],
    canLogout: false,
    account: null,
    limits: [],
    capabilities: {
      mcp: true,
      mcpHttp: true,
      resumeSession: true,
      forkSession: false,
      image: true,
      audio: false,
      embeddedContext: true,
      loadSession: true,
    },
    kettuServer: { runs: true, ready: true },
    installed: true,
    authenticated: true,
    message: null,
  } as unknown as ReturnType<ConstructorParameters<typeof BotManager>[0]['agents']>[number]
}

interface CapturedPrompt {
  acpSessionId: string
  cwd: string
  blocks: PromptBlock[]
}

let nextAgentMsgId = 1
function emitAgentReply(target: SessionTarget, markdown: string): void {
  target.apply({
    patches: [
      {
        op: 'entry.add',
        entry: {
          kind: 'agent',
          id: `agent-reply-${nextAgentMsgId++}`,
          markdown,
          attachments: [],
          streaming: false,
        },
      },
    ],
    effects: [],
  })
}

describe('BotMentionsService -> real Attachments + SessionManager + BotManager E2E', () => {
  let tmpDir: string
  let projectDir: string
  const activeSessions: SessionManager[] = []
  const activeBots: BotManager[] = []

  beforeEach(async () => {
    tmpDir = await realpath(await mkdtemp(path.join(tmpdir(), 'kettu-bot-mention-e2e-')))
    projectDir = path.join(tmpDir, 'workspace')
    await mkdir(path.join(projectDir, 'src'), { recursive: true })
  })

  afterEach(async () => {
    for (const bots of activeBots.splice(0)) {
      await bots.dispose()
    }
    for (const sessions of activeSessions.splice(0)) {
      sessions.shutdown()
      await sessions.flush()
    }
    await rm(tmpDir, { recursive: true, force: true })
  })

  async function createRealStack(options?: {
    onPrompt?: (
      acpSessionId: string,
      blocks: PromptBlock[],
      target: SessionTarget,
      cwd: string,
    ) => Promise<void> | void
  }) {
    const platform =
      process.platform === 'win32' ? 'win32' : process.platform === 'linux' ? 'linux' : 'darwin'
    const log = () => {}
    const attachments = new Attachments({ userDataPath: tmpDir, log })
    const files = new FilesService({
      platform,
      exec: async () => ({
        code: 1,
        stdout: '',
        stderr: '',
        failure: null,
        message: '',
      }),
      media: async () => null,
      describeMedia: async () => null,
      trash: async () => {},
    })
    const targets = new Map<string, SessionTarget>()
    const acpCwds = new Map<string, string>()
    const prompts: CapturedPrompt[] = []
    let nextAcp = 1

    const modeOption: ConfigOption = {
      id: 'mode',
      name: 'Mode',
      category: 'mode',
      type: 'select',
      value: 'auto',
      choices: [
        { value: 'default', name: 'Ask' },
        { value: 'auto', name: 'Auto' },
        { value: 'bypassPermissions', name: 'Full access' },
      ],
    }

    const connection = {
      isClosed: false,
      closed: new Promise<void>(() => {}),
      register: (acpId: string, target: SessionTarget) => {
        targets.set(acpId, target)
      },
      unregister: (acpId: string) => {
        targets.delete(acpId)
      },
      reopen: () => {},
      newSession: async (cwd: string) => {
        const acpId = `acp-sess-${nextAcp++}`
        acpCwds.set(acpId, cwd)
        return {
          sessionId: acpId,
          config: structuredClone([modeOption]),
          commands: [],
        }
      },
      loadSession: async (acpId: string, cwd: string) => {
        acpCwds.set(acpId, cwd)
        return {
          config: structuredClone([modeOption]),
          commands: [],
        }
      },
      setConfigOption: async () => structuredClone([modeOption]),
      setMode: async () => {},
      prompt: async (acpSessionId: string, blocks: PromptBlock[]) => {
        const cwd = acpCwds.get(acpSessionId) ?? ''
        prompts.push({ acpSessionId, cwd, blocks: structuredClone(blocks) })
        const target = targets.get(acpSessionId)
        if (target && options?.onPrompt) {
          await options.onPrompt(acpSessionId, blocks, target, cwd)
        }
        return { stopReason: 'end_turn' as StopReason, tokens: null, models: [] }
      },
      cancel: async () => {},
      closeSession: async () => {},
    }

    const runtime = {
      agentId: 'claude-code' as AgentId,
      init: {
        capabilities: {
          loadSession: true,
          closeSession: true,
          prompt: { image: true, audio: false, embeddedContext: true },
        },
      },
      connection,
    }

    const botsRef: { current: BotManager | null } = { current: null }
    const deliveredReports: Array<{ sessionId: string; text: string; from: FromSession }> = []
    const handoffEntries = new Map<
      string,
      {
        sessionId: string
        botId: string
        botSessionId: string | null
        prompt: string
        status: string
        summary: string | null
        dispatches?: unknown[]
      }
    >()
    let nextEntry = 1

    const sessions = new SessionManager({
      platform,
      userDataPath: tmpDir,
      attachments,
      agents: {
        has: () => true,
        isDisabled: () => false,
        assertEnabled: () => {},
        runningConfig: () => null,
        sessionsChanged: () => {},
        restoreConfig: (_agentId: string, config: unknown[]) => config,
        status: () => ({ capabilities: runtime.init.capabilities, limits: [] }),
        whileOpening: (_agentId: string, start: Promise<unknown>) => start,
        runtime: () => runtime,
        ensureReady: async () => runtime,
        name: () => 'Claude Code',
        signedIn: () => {},
        authRequired: () => {},
        hasContext: () => false,
        refreshLimits: async () => {},
      } as unknown as AgentManager,
      projects: {
        list: () => [{ path: projectDir, name: 'workspace' }],
        resolveDirectory: async (folder: string) => folder,
        add: async () => {},
      } as unknown as Projects,
      scratch: { contains: () => false } as unknown as ScratchFolders,
      file: sessionsFile(tmpDir, log),
      returned: returnedFile(tmpDir, log),
      portOpen: () => false,
      threads: null,
      reportsDir: path.join(tmpDir, 'reports'),
      diagnostics: new Diagnostics(),
      git: () => null,
      events: new Proxy(
        {
          summary: (summary: Parameters<SessionEvents['summary']>[0]) => {
            if (!botsRef.current) return
            void botsRef.current.onLocalSessionUpdate({
              sessionId: summary.id,
              status: summary.status,
              permissionCount: summary.permissionCount,
              error: summary.error ?? null,
              branch: summary.branch,
              archivedAt: summary.archivedAt,
              origin: summary.origin,
              workPending: summary.workPending === true,
              lastTurnEndedAt: summary.lastTurn?.endedAt ?? null,
              lastTurnReason: summary.lastTurn?.reason ?? null,
              interrupted: summary.interrupted ?? null,
              outsideTurns: true as const,
            })
          },
        } as Partial<SessionEvents>,
        {
          get(target, prop) {
            if (prop in target) return target[prop as keyof SessionEvents]
            return () => {}
          },
        },
      ) as SessionEvents,
      settings: () => makeHostSettings(),
    })
    activeSessions.push(sessions)
    await sessions.load()

    const testProject: Project = {
      path: projectDir,
      name: 'workspace',
      missing: false,
      lastOpenedAt: 0,
    }

    const bots = new BotManager({
      userDataPath: tmpDir,
      platform,
      reportDebounceMs: 10,
      hostName: () => 'Local Test PC',
      settings: () => makeHostSettings(),
      projects: () => [testProject],
      agents: () => [fakeAgentStatus('claude-code')],
      sessions: {
        createMainSession: (p) => sessions.createBotMainSession(p),
        createWorkSession: (p) => sessions.createBotWorkSession(p),
        sendMessage: async (sid, content, options) => {
          const { portId, device, ...queueOptions } = options ?? {}
          await sessions.queue(
            sid,
            content,
            portId,
            device,
            undefined,
            Object.keys(queueOptions).length > 0 ? queueOptions : undefined,
          )
        },
        deliverReport: async (sid, text, from) => {
          deliveredReports.push({ sessionId: sid, text, from })
          return true
        },
        readLatestReply: (sid) => sessions.lastReply(sid),
        archiveSession: (sid) => sessions.archive(sid, true),
        deleteSession: (sid) => sessions.delete(sid),
        stopSession: (sid) => sessions.cancel(sid),
        deleteBotSessions: async () => [],
        countBotWorkSessions: () => 0,
        isSessionRunning: (sid) => sessions.has(sid) && sessions.summary(sid).status === 'running',
        workState: (sid) =>
          sessions.has(sid)
            ? {
                status: sessions.summary(sid).status,
                permissionCount: sessions.summary(sid).permissionCount,
                error: sessions.summary(sid).error ?? null,
                lastTurnEndedAt: sessions.summary(sid).lastTurn?.endedAt ?? null,
                workPending: sessions.summary(sid).workPending === true,
              }
            : null,
        hasActiveMainSession: (sid) => sessions.has(sid),
        isBotMainNonEmpty: (sid) => sessions.has(sid),
        starterRank: (sid) => (sessions.has(sid) ? sessions.starterRank(sid) : null),
        sessionTitle: (sid) => (sessions.has(sid) ? sessions.summary(sid).title : null),
        addHandoffEntry: (sessionId, entry) => {
          const entryId = `entry-ho-${nextEntry++}`
          handoffEntries.set(entryId, {
            sessionId,
            botId: entry.botId,
            botSessionId: entry.botSessionId,
            prompt: entry.prompt,
            status: 'sent',
            summary: null,
          })
          return entryId
        },
        updateHandoffEntry: (_sessionId, entryId, changes) => {
          const existing = handoffEntries.get(entryId)
          if (!existing) return
          if (changes.status !== undefined) existing.status = changes.status
          if (changes.summary !== undefined) existing.summary = changes.summary
          if (changes.dispatches !== undefined) existing.dispatches = changes.dispatches
        },
        upsertReceiptJob: () => {},
      },
      emit: () => {},
      log,
    })
    botsRef.current = bots
    activeBots.push(bots)
    await bots.load()

    const rowSessions = new Map<number, string>()
    const ctx = {
      profile: 'test',
      locale: () => 'en',
      cloud: () => false,
      emit: () => {},
      session: (rowId: number) => {
        const sid = rowSessions.get(rowId)
        if (!sid) throw new Error('session_not_started')
        return sid
      },
      workspace: (_rowId: number, rawProject: unknown) =>
        typeof rawProject === 'string' && rawProject.trim() ? rawProject : projectDir,
      project: (rawProject: unknown) =>
        typeof rawProject === 'string' && rawProject.trim() ? rawProject : projectDir,
      port: {
        async request(method: HostMethod, params: unknown) {
          switch (method) {
            case 'attachments.add': {
              const { source, thumb } = params as HostParams<'attachments.add'>
              if ('projectPath' in source) {
                const found = await files.locate(source.projectPath, source.path)
                return attachments.addPath(found.path, found.kind, thumb)
              }
              if ('filePath' in source) {
                return attachments.addFile(source.filePath, platform, thumb)
              }
              if ('folderPath' in source) {
                return attachments.addFolder(source.folderPath, platform)
              }
              return attachments.add(source, thumb)
            }
            case 'attachments.remove': {
              const { id } = params as HostParams<'attachments.remove'>
              await attachments.remove(id)
              return undefined
            }
            case 'bots.handoff': {
              const handoffParams = params as HostParams<'bots.handoff'>
              // Mirrors `src/agent-host/host.ts`: client RPC always sets `byUser: true`.
              return bots.handoff({
                ...handoffParams,
                byUser: true,
              })
            }
            default:
              throw new Error(`Unexpected RPC method in E2E harness: ${method}`)
          }
        },
      },
    } as unknown as ServiceContext

    const mentions = new BotMentionsService(ctx)
    return {
      attachments,
      files,
      sessions,
      bots,
      mentions,
      prompts,
      deliveredReports,
      handoffEntries,
      rowSessions,
    }
  }

  it('routes BotMentionsService through real Attachments + BotManager + SessionManager into Bot main chat and bot_work, carrying text, resources, images, copies, artifacts, and settling backfill', async () => {
    const appFile = path.join(projectDir, 'src', 'app.ts')
    const shotFile = path.join(projectDir, 'src', 'shot.png')
    await writeFile(appFile, 'export const version = 42\n', 'utf8')
    await writeFile(shotFile, TINY_PNG)
    const appStat = await stat(appFile)
    const shotStat = await stat(shotFile)

    let workSessionPrompted = false
    const stackRef: { current: Awaited<ReturnType<typeof createRealStack>> | null } = {
      current: null,
    }

    let resolveMainDispatched!: () => void
    const mainDispatched = new Promise<void>((resolve) => {
      resolveMainDispatched = resolve
    })
    const stack = await createRealStack({
      onPrompt: async (acpSessionId, blocks, target) => {
        const current = stackRef.current!
        const joinedText = blocks
          .map((block) => (block.type === 'text' ? block.text : ''))
          .join('\n')
        if (joinedText.includes('Execute handed-off audit:')) {
          workSessionPrompted = true
          // Wait until the main initial turn has emitted its reply and yield briefly so it
          // settles into `waiting_requests` before `bot_work` completes.
          await mainDispatched
          await new Promise((resolve) => setTimeout(resolve, 60))
          emitAgentReply(
            target,
            'Audit complete: src/app.ts, shot.png, paste.txt, and clip.png verified.',
          )
        } else if (joinedText.includes('[From session regular-user-sess-1]')) {
          // Simulate the Bot's main agent receiving the user @Bot handoff and dispatching a real
          // `bot_work` session carrying the same task context & resource references; BotManager
          // automatically links the request to the active handoff turn.
          const targetBot = (await current.bots.list()).bots.find((b) => b.handle === 'auditor')!
          expect(current.bots.isMainServingHandoff(targetBot.mainSessionId!)).toBe(true)
          await current.bots.dispatch({
            botId: targetBot.id,
            targetHostId: null,
            projectPath: projectDir,
            title: 'Audit workspace resources and attachments',
            prompt: `Execute handed-off audit:\n${joinedText}`,
            source: { kind: 'main' },
          })
          emitAgentReply(target, 'Dispatched audit work session.')
          resolveMainDispatched()
        } else if (acpSessionId) {
          // Summary turn after bot_work finishes.
          emitAgentReply(target, 'Final handoff summary: all files and screenshots checked.')
        }
      },
    })
    stackRef.current = stack

    const auditor = await stack.bots.create({
      name: 'Code Auditor',
      handle: 'auditor',
      agentId: 'claude-code',
      grants: [{ kind: 'project', hostId: null, path: projectDir, level: 'commands' }],
      limits: { ...DEFAULT_BOT_LIMITS, maxConcurrent: 4 },
    })

    stack.rowSessions.set(0, 'regular-user-sess-1')

    const pasteCopy = Buffer.from('Pasted stack trace: ECONNRESET at retry.ts:88', 'utf8').toString(
      'base64',
    )
    const res = await stack.mentions.handle(0, 1, {
      action: 'mention.handoff',
      botId: auditor.id,
      body: 'Please audit these changes and screenshots',
      contextSummary: 'Checkout retry fix',
      project: projectDir,
      attachments: [
        {
          kind: 'file',
          path: 'src/app.ts',
          size: appStat.size,
          modified: Math.round(appStat.mtimeMs),
        },
        { kind: 'folder', path: 'src' },
        {
          kind: 'image',
          path: 'src/shot.png',
          size: shotStat.size,
          modified: Math.round(shotStat.mtimeMs),
        },
        { kind: 'copy', name: 'paste.txt', data: pasteCopy },
        { kind: 'picture', name: 'clip.png', data: TINY_PNG.toString('base64') },
      ],
      artifacts: [ARTIFACT_ID],
    })

    expect(res.action).toBe('mention.handoff')
    expect(res.botId).toBe(auditor.id)
    expect(res.botSessionId).toBeTruthy()
    expect(res.entryId).toBeTruthy()

    // Wait for Bot main turn -> real `bot_work` turn -> summary turn -> handoff settlement backfill.
    await vi.waitFor(
      () => {
        const entry = stack.handoffEntries.get(res.entryId)
        expect(
          {
            workSessionPrompted,
            entry,
            deliveredCount: stack.deliveredReports.length,
            promptCount: stack.prompts.length,
          },
          `handoff settlement state: ${JSON.stringify(entry)}`,
        ).toMatchObject({
          workSessionPrompted: true,
          entry: { status: 'completed' },
          deliveredCount: 1,
        })
      },
      { timeout: 2_000 },
    )

    // 1. Verify the Bot's main session agent received BOTH the formatted handoff text AND the
    //    real resolved attachment blocks (disk image, pasted text copy, clipboard PNG).
    const mainPrompt = stack.prompts.find((p) =>
      p.blocks.some(
        (b) =>
          b.type === 'text' &&
          b.text.includes('[From session regular-user-sess-1]') &&
          !b.text.includes('Execute handed-off audit:'),
      ),
    )
    expect(mainPrompt).toBeDefined()
    const mainText = mainPrompt!.blocks
      .filter((b): b is Extract<PromptBlock, { type: 'text' }> => b.type === 'text')
      .map((b) => b.text)
      .join('\n')
    expect(mainText).toContain('Please audit these changes and screenshots')
    expect(mainText).toContain('[From session regular-user-sess-1]\nCheckout retry fix')
    expect(mainText).toContain('- File: `src/app.ts`')
    expect(mainText).toContain('- Folder: `src/`')
    expect(mainText).toContain('- File: `src/shot.png`')
    expect(mainText).toContain(`kettu://artifact/${ARTIFACT_ID}`)

    const mainImageBlocks = mainPrompt!.blocks.filter((b) => b.type === 'image')
    expect(mainImageBlocks).toHaveLength(2) // shot.png + clip.png resolved as real image blocks
    const mainHasPastedCopy = mainPrompt!.blocks.some(
      (b) =>
        (b.type === 'resource' &&
          'text' in b.resource &&
          b.resource.text.includes('ECONNRESET at retry.ts:88')) ||
        (b.type === 'text' && b.text.includes('ECONNRESET at retry.ts:88')),
    )
    expect(mainHasPastedCopy).toBe(true)

    // 2. Verify the spawned real `bot_work` session received the forwarded task & resource refs.
    const workPrompt = stack.prompts.find((p) =>
      p.blocks.some((b) => b.type === 'text' && b.text.includes('Execute handed-off audit:')),
    )
    expect(workPrompt).toBeDefined()
    expect(workPrompt!.cwd).toBe(projectDir)
    const workText = workPrompt!.blocks
      .filter((b): b is Extract<PromptBlock, { type: 'text' }> => b.type === 'text')
      .map((b) => b.text)
      .join('\n')
    expect(workText).toContain('Please audit these changes and screenshots')
    expect(workText).toContain('- File: `src/app.ts`')
    expect(workText).toContain('- Folder: `src/`')
    expect(workText).toContain(`kettu://artifact/${ARTIFACT_ID}`)

    // 3. Verify the summary turn received `bot_work`'s report AND the source session's handoff
    //    entry & report backfill completed cleanly.
    const summaryPrompt = stack.prompts.find((p) =>
      p.blocks.some(
        (b) =>
          b.type === 'text' &&
          b.text.includes(
            'Audit complete: src/app.ts, shot.png, paste.txt, and clip.png verified.',
          ),
      ),
    )
    expect(summaryPrompt).toBeDefined()
    const entry = stack.handoffEntries.get(res.entryId)
    expect(entry?.status).toBe('completed')
    expect(entry?.summary).toContain('Final handoff summary: all files and screenshots checked.')
    expect(stack.deliveredReports[0]?.sessionId).toBe('regular-user-sess-1')
    expect(stack.deliveredReports[0]?.text).toContain(
      'Final handoff summary: all files and screenshots checked.',
    )

    // 4. Verify unconsumed workspace file/folder attachment records were cleaned up (no leak).
    const allRemaining = await stack.attachments.held([])
    expect(allRemaining).toEqual([])
  })

  it('reaches private and paused Bots via user @handle (byUser: true) and rolls back staged Attachments on real BotManager rejection', async () => {
    const stack = await createRealStack({
      onPrompt: async (_acpId, _blocks, target) => {
        emitAgentReply(target, 'Private paused Bot answered directly.')
      },
    })

    const privatePaused = await stack.bots.create({
      name: 'Secret Vault',
      handle: 'vault',
      agentId: 'claude-code',
      grants: [],
    })
    await stack.bots.update(privatePaused.id, {
      collab: { acceptHandoffs: false, private: true, exceptions: [] },
    })
    await stack.bots.setPaused(privatePaused.id, true)

    const otherBot = await stack.bots.create({
      name: 'Peer Bot',
      handle: 'peer',
      agentId: 'claude-code',
      grants: [],
    })
    const otherMainId = await stack.bots.ensureMainSession(otherBot.id)

    // Non-user agent calls (from either a regular session or another Bot) cannot see a private
    // Bot (`not found`), while an active non-private paused Bot rejects agent calls with `paused`.
    await expect(
      stack.bots.handoff({
        botId: privatePaused.id,
        sessionId: 'regular-user-sess-2',
        text: 'Agent call cannot see private bot',
      }),
    ).rejects.toThrow(/not found/i)
    await expect(
      stack.bots.handoff({
        botId: privatePaused.id,
        sessionId: otherMainId,
        text: 'Peer bot should not see private bot',
      }),
    ).rejects.toThrow(/not found/i)

    // User's own `@vault` handoff via BotMentionsService (`byUser: true`) succeeds even when
    // private + paused.
    stack.rowSessions.set(1, 'regular-user-sess-2')
    const ok = await stack.mentions.handle(1, 2, {
      action: 'mention.handoff',
      botId: privatePaused.id,
      body: 'Direct user handoff to private paused bot',
      attachments: [{ kind: 'picture', name: 'proof.png', data: TINY_PNG.toString('base64') }],
    })
    expect(ok.botId).toBe(privatePaused.id)
    await vi.waitFor(() => {
      const entry = stack.handoffEntries.get(ok.entryId)
      expect(entry?.status, JSON.stringify(entry)).toBe('completed')
    })

    // Self-handoff from the Bot's own main session is rejected by real BotManager (`conflict`)
    // AND BotMentionsService cleans up every staged attachment from real `Attachments`.
    const removeSpy = vi.spyOn(stack.attachments, 'remove')
    stack.rowSessions.set(2, ok.botSessionId)
    await expect(
      stack.mentions.handle(2, 3, {
        action: 'mention.handoff',
        botId: privatePaused.id,
        body: 'Self handoff must fail and clean up',
        attachments: [{ kind: 'picture', name: 'rollback.png', data: TINY_PNG.toString('base64') }],
      }),
    ).rejects.toMatchObject({ code: 'conflict' })
    expect(removeSpy).toHaveBeenCalledTimes(1)
  })

  it('delivers attachment-only @Bot handoff (empty body + PNG) through real Attachments and BotManager (#7716)', async () => {
    const stack = await createRealStack({
      onPrompt: async (_acpId, _blocks, target) => {
        emitAgentReply(target, 'Inspected attached screenshot.')
      },
    })

    const reviewer = await stack.bots.create({
      name: 'UI Reviewer',
      handle: 'ui',
      agentId: 'claude-code',
      grants: [],
    })
    stack.rowSessions.set(5, 'regular-user-sess-3')

    const res = await stack.mentions.handle(5, 10, {
      action: 'mention.handoff',
      botId: reviewer.id,
      body: '',
      contextSummary: 'Visual check',
      attachments: [{ kind: 'picture', name: 'only-shot.png', data: TINY_PNG.toString('base64') }],
    })

    await vi.waitFor(() => {
      expect(stack.handoffEntries.get(res.entryId)?.status).toBe('completed')
      expect(stack.deliveredReports).toHaveLength(1)
    })

    expect(stack.prompts).toHaveLength(1)
    const imageBlocks = stack.prompts[0]!.blocks.filter((b) => b.type === 'image')
    expect(imageBlocks).toHaveLength(1)
    const promptText = stack.prompts[0]!.blocks.filter(
      (b): b is Extract<PromptBlock, { type: 'text' }> => b.type === 'text',
    )
      .map((b) => b.text)
      .join('\n')
    expect(promptText).toContain('Attached: only-shot.png')
    expect(promptText).toContain('[From session regular-user-sess-3]\nVisual check')
    expect(stack.deliveredReports[0]?.text).toContain('Inspected attached screenshot.')
  })
})
