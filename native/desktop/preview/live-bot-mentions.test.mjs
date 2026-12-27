// Run alone with `node native/desktop/preview/live-bot-mentions.test.mjs`.
// Verifies BotMentionsService (`mention.handoff`) against `@shared/bot-handoff`,
// `@shared/mention-menu`, real disk file/folder/image/copy/artifact attachments,
// failure rollback, cleanup errors, and remote-host path semantics.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { mkdir, mkdtemp, realpath, rm, stat, symlink, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

// Valid 1x1 transparent PNG.
const TINY_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
)

const ARTIFACT_ID_A = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
const ARTIFACT_ID_B = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'

function createHarness({
  sessionId = 'sess_regular_1',
  workspaceRoot = '',
  remote = false,
  onHandoff,
  onRemove,
  onAdd,
} = {}) {
  let nextAtt = 1
  const calls = []
  const added = new Map()
  const removed = []
  const handoffs = []

  const ctx = {
    profile: 'test',
    locale: () => 'en',
    cloud: () => false,
    emit: () => {},
    session(rowId) {
      if (!sessionId || rowId < 0) throw new Error('session_not_started')
      return sessionId
    },
    workspace(_rowId, rawProject) {
      if (typeof rawProject === 'string' && rawProject.trim()) return rawProject
      if (workspaceRoot) return workspaceRoot
      throw new Error('operation_restricted')
    },
    project(rawProject) {
      if (typeof rawProject === 'string' && rawProject.trim()) return rawProject
      return workspaceRoot
    },
    port: {
      async request(method, params) {
        calls.push({ method, params })
        if (method === 'attachments.add') {
          if (onAdd) return onAdd(params, nextAtt++)
          const id = `att_${nextAtt++}`
          const src = params.source
          let attachment
          if ('projectPath' in src) {
            const rel = src.path
            const name = path.posix.basename(rel)
            const full = remote
              ? src.projectPath.includes('\\')
                ? `${src.projectPath.replace(/\\+$/, '')}\\${rel.replace(/\//g, '\\')}`
                : `${src.projectPath.replace(/\/+$/, '')}/${rel}`
              : path.join(src.projectPath, ...rel.split('/'))
            const uri = remote
              ? full.includes('\\')
                ? `file:///${full.replace(/\\/g, '/')}`
                : `file://${full}`
              : pathToFileURL(full).href
            const isFolder = rel === 'src' || rel.endsWith('docs')
            const isImg = /\.(png|jpg|jpeg|webp|gif)$/i.test(name)
            const size = isFolder
              ? null
              : remote
                ? isImg
                  ? TINY_PNG.length
                  : 12
                : (await stat(full)).size
            attachment = {
              id,
              type: isFolder ? 'folder' : isImg ? 'image' : 'file',
              name,
              uri,
              mimeType: isFolder ? null : isImg ? 'image/png' : 'text/plain',
              size,
              sent: null,
              thumb: null,
              blob: null,
            }
          } else {
            const bytes = Buffer.from(src.bytes)
            const isImg = src.mimeType.startsWith('image/')
            const isTxt = src.mimeType === 'text/plain'
            attachment = {
              id,
              type: isImg ? 'image' : isTxt ? 'text' : 'file',
              name: src.name,
              uri: null,
              mimeType: src.mimeType,
              size: bytes.length,
              sent: null,
              thumb: null,
              blob: null,
            }
          }
          added.set(id, attachment)
          return attachment
        }
        if (method === 'attachments.remove') {
          removed.push(params.id)
          if (onRemove) return onRemove(params)
          added.delete(params.id)
          return undefined
        }
        if (method === 'bots.handoff') {
          handoffs.push(params)
          if (onHandoff) return onHandoff(params)
          return { botSessionId: 'sess_bot_main_1', entryId: 'entry_ho_1' }
        }
        throw new Error(`Unexpected RPC: ${method}`)
      },
    },
  }

  return { ctx, calls, added, removed, handoffs }
}

export async function verifyLiveBotMentions({ BotMentionsService }) {
  const tempRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'kettu-bot-mentions-')))
  try {
    const srcDir = path.join(tempRoot, 'src')
    await mkdir(srcDir, { recursive: true })
    const filePath = path.join(srcDir, 'app.ts')
    await writeFile(filePath, 'export const ok = 1\n', 'utf8')
    const fileInfo = await stat(filePath)
    const imgPath = path.join(srcDir, 'shot.png')
    await writeFile(imgPath, TINY_PNG)
    const imgInfo = await stat(imgPath)
    const envPath = path.join(tempRoot, '.env')
    await writeFile(envPath, 'API_KEY=secret\n', 'utf8')
    const envInfo = await stat(envPath)

    // 1. Short text-only handoff omits `content`, carries `contextSummary`, returns ids.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      const res = await service.handle(0, 1, {
        action: 'mention.handoff',
        botId: 'bot_auditor',
        body: 'Review this branch please',
        contextSummary: 'Refactor   auth\nflow',
      })
      assert.deepEqual(res, {
        action: 'mention.handoff',
        botId: 'bot_auditor',
        botSessionId: 'sess_bot_main_1',
        entryId: 'entry_ho_1',
      })
      assert.equal(h.handoffs.length, 1)
      assert.deepEqual(h.handoffs[0], {
        botId: 'bot_auditor',
        sessionId: 'sess_regular_1',
        text: 'Review this branch please',
        contextSummary: 'Refactor auth flow',
      })
      assert.equal(h.removed.length, 0)
    }

    // 2. Long text (> 4096 chars) promotes full text into `content` and caps `text` at 4096.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      const longBody = 'A'.repeat(4_500)
      await service.handle(0, 2, {
        action: 'mention.handoff',
        botId: 'bot_auditor',
        body: longBody,
      })
      assert.equal(h.handoffs.length, 1)
      assert.equal(h.handoffs[0].text.length, 4_096)
      assert.deepEqual(h.handoffs[0].content, [{ type: 'text', text: longBody }])
    }

    // A local bot can use a granted path without a project. The disk record is
    // released after the host has accepted the resource reference.
    {
      const h = createHarness({
        onAdd({ source }) {
          assert.deepEqual(source, { grantId: 'local-1' })
          return {
            id: 'granted-1',
            name: 'app.ts',
            type: 'file',
            size: fileInfo.size,
            uri: pathToFileURL(filePath).href,
            sent: null,
            thumb: null,
            blob: null,
            mimeType: 'text/plain',
          }
        },
      })
      const modified = Math.floor(fileInfo.mtimeMs)
      const service = new BotMentionsService(h.ctx, {
        async grantUploadPath(localPath, expected) {
          assert.equal(localPath, filePath)
          assert.deepEqual(expected, { size: fileInfo.size, modified })
          return { grantId: 'local-1', isDirectory: false, size: fileInfo.size }
        },
      })
      await service.handle(0, 229, {
        action: 'mention.handoff',
        botId: 'bot_auditor',
        body: 'Review',
        attachments: [{ kind: 'local', localPath: filePath, size: fileInfo.size, modified }],
      })
      assert.ok(h.handoffs[0].text.includes(filePath.replaceAll('\\', '/')))
      assert.deepEqual(h.removed, ['granted-1'])
    }

    // A scoped mention stages bytes on the selected host, retaining the source session.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const dest = createHarness({ workspaceRoot: tempRoot })
      const local = h.ctx.port.request.bind(h.ctx.port)
      h.ctx.port.request = async (method, params) => {
        if (method === 'attachments.read') {
          assert.ok(h.added.has(params.id))
          return { bytes: Uint8Array.from(TINY_PNG).buffer, mimeType: 'image/png' }
        }
        return local(method, params)
      }
      const service = new BotMentionsService(h.ctx, {
        grantUploadPath: () => assert.fail('cross-host handoffs must not grant a local path'),
        targetPort: (host, bot) => {
          assert.equal(host, 'studio')
          assert.equal(bot, 'bot_auditor')
          return dest.ctx.port
        },
      })
      const botId = 'kettu-host:studio:bot_auditor'
      const result = await service.handle(0, 230, {
        action: 'mention.handoff',
        botId,
        body: 'Review',
        attachments: [{ kind: 'picture', name: 'screen.png', data: TINY_PNG.toString('base64') }],
      })
      assert.equal(result.botId, botId)
      assert.equal(h.handoffs.length, 0)
      assert.equal(h.added.size, 0)
      assert.equal(dest.handoffs[0].botId, 'bot_auditor')
      assert.equal(dest.handoffs[0].sessionId, 'sess_regular_1')
      assert.equal(dest.handoffs[0].content[1].ref.attachment.name, 'screen.png')
      await service.handle(0, 231, {
        action: 'mention.handoff',
        botId,
        body: 'Review',
        attachments: [
          {
            kind: 'localImage',
            localPath: imgPath,
            size: imgInfo.size,
            modified: Math.floor(imgInfo.mtimeMs),
          },
        ],
      })
      assert.equal(dest.handoffs[1].content[1].ref.attachment.name, 'shot.png')
      assert.equal(dest.handoffs[1].text, 'Review')
      assert.equal(dest.handoffs[1].content[1].ref.attachment.uri, null)
      assert.equal(h.added.size, 0)
    }

    // Large local media is copied for another host without exposing the selected path.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const dest = createHarness()
      const local = h.ctx.port.request.bind(h.ctx.port)
      const filePath = path.join(tempRoot, 'clip.mp4')
      const bytes = Buffer.alloc(300 * 1024, 4)
      await writeFile(filePath, bytes)
      const modified = Math.floor((await stat(filePath)).mtimeMs)
      h.ctx.port.request = async (method, params) => {
        if (method === 'attachments.read') {
          const source = h.calls.find((call) => call.method === 'attachments.add').params.source
          assert.deepEqual(Buffer.from(source.bytes), bytes)
          return { bytes: source.bytes, mimeType: source.mimeType }
        }
        return local(method, params)
      }
      const service = new BotMentionsService(h.ctx, {
        grantUploadPath: () => assert.fail('cross-host handoffs must not grant a local path'),
        targetPort: () => dest.ctx.port,
      })
      await service.handle(0, 231, {
        action: 'mention.handoff',
        botId: 'kettu-host:studio:bot_auditor',
        body: 'Review',
        attachments: [{ kind: 'local', localPath: filePath, modified, size: bytes.length }],
      })
      assert.equal(h.added.size, 0)
      assert.equal(dest.handoffs[0].text, 'Review')
      assert.equal(dest.handoffs[0].content[1].ref.attachment.mimeType, 'video/mp4')
      const sent = dest.calls.find((call) => call.method === 'attachments.add').params.source
      assert.deepEqual(Object.keys(sent).sort(), ['bytes', 'mimeType', 'name'])
      assert.deepEqual(Buffer.from(sent.bytes), bytes)
    }

    // 3. Mixed attachments (workspace file, folder, disk image, pasted text copy, clipboard PNG)
    //    + deduplicated live artifacts:
    //    - file & folder become `Referenced workspace resources:` and their unconsumed records
    //      are released after handoff succeeds;
    //    - disk image appears in BOTH resources AND carried `content` (NOT released on success);
    //    - copy & picture travel in carried `content` (NOT released on success);
    //    - artifacts append as `kettu://artifact/<id>` lines.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      const copyText = Buffer.from('Long pasted diagnostics line 1\nline 2', 'utf8').toString(
        'base64',
      )
      await service.handle(0, 3, {
        action: 'mention.handoff',
        botId: 'bot_auditor',
        body: 'Check these files and screenshots',
        contextSummary: 'Release check',
        project: tempRoot,
        attachments: [
          {
            kind: 'file',
            path: 'src/app.ts',
            size: fileInfo.size,
            modified: Math.round(fileInfo.mtimeMs),
          },
          { kind: 'folder', path: 'src' },
          {
            kind: 'image',
            path: 'src/shot.png',
            size: imgInfo.size,
            modified: Math.round(imgInfo.mtimeMs),
          },
          { kind: 'copy', name: 'paste.txt', data: copyText },
          { kind: 'picture', name: 'clip.png', data: TINY_PNG.toString('base64') },
        ],
        artifacts: [ARTIFACT_ID_A, ARTIFACT_ID_A, ARTIFACT_ID_B],
      })
      assert.equal(h.handoffs.length, 1)
      const payload = h.handoffs[0]
      assert.equal(payload.botId, 'bot_auditor')
      assert.equal(payload.sessionId, 'sess_regular_1')
      assert.equal(payload.contextSummary, 'Release check')
      assert.match(
        payload.text,
        /^Check these files and screenshots\n\nReferenced workspace resources:/,
      )
      assert.match(payload.text, /- File: `src\/app\.ts`/)
      assert.match(payload.text, /- Folder: `src\/`/)
      assert.match(payload.text, /- File: `src\/shot\.png`/)
      assert.match(
        payload.text,
        new RegExp(`kettu://artifact/${ARTIFACT_ID_A}\\nkettu://artifact/${ARTIFACT_ID_B}$`),
      )
      assert.equal(Array.isArray(payload.content), true)
      assert.equal(payload.content[0].type, 'text')
      const refNames = payload.content.slice(1).map((block) => block.ref.attachment.name)
      assert.deepEqual(refNames, ['shot.png', 'paste.txt', 'clip.png'])
      // Only the 2 unconsumed workspace file/folder records (att_1, att_2) were released.
      assert.deepEqual(h.removed, ['att_1', 'att_2'])
    }

    // 4. Attachment-only handoff (`body: ''` + clipboard PNG) is accepted (#7716).
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      await service.handle(0, 4, {
        action: 'mention.handoff',
        botId: 'bot_auditor',
        body: '',
        attachments: [{ kind: 'picture', name: 'screen.png', data: TINY_PNG.toString('base64') }],
      })
      assert.equal(h.handoffs.length, 1)
      assert.equal(h.handoffs[0].text, '')
      assert.equal(h.handoffs[0].content.length, 1)
      assert.equal(h.handoffs[0].content[0].type, 'ref')
      assert.equal(h.handoffs[0].content[0].ref.attachment.name, 'screen.png')
    }

    // 5. Empty body without attachments or artifacts fails before any host RPC.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      await assert.rejects(
        () =>
          service.handle(0, 5, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: '   \n\t ',
          }),
        { code: 'empty_text' },
      )
      assert.equal(h.calls.length, 0)
    }

    // 6. Unstarted draft session rejects with `session_not_started` before staging attachments.
    {
      const h = createHarness({ sessionId: '', workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      await assert.rejects(
        () =>
          service.handle(0, 6, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'Hello bot',
            attachments: [
              { kind: 'picture', name: 'screen.png', data: TINY_PNG.toString('base64') },
            ],
          }),
        { code: 'session_not_started' },
      )
      assert.equal(h.calls.length, 0)
    }

    // 7. When `bots.handoff` fails, EVERY staged attachment is rolled back via `attachments.remove`.
    {
      const h = createHarness({
        workspaceRoot: tempRoot,
        onHandoff: () => {
          const err = new Error('A Bot cannot hand off work to itself.')
          err.code = 'conflict'
          throw err
        },
      })
      const service = new BotMentionsService(h.ctx)
      await assert.rejects(
        () =>
          service.handle(0, 7, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'Take over',
            project: tempRoot,
            attachments: [
              {
                kind: 'file',
                path: 'src/app.ts',
                size: fileInfo.size,
                modified: Math.round(fileInfo.mtimeMs),
              },
              { kind: 'picture', name: 'clip.png', data: TINY_PNG.toString('base64') },
            ],
          }),
        { code: 'conflict' },
      )
      assert.deepEqual(h.removed, ['att_1', 'att_2'])
      assert.equal(h.added.size, 0)
    }

    // 8. If rollback cleanup fails after a handoff error, reports `cleanup_failed`.
    {
      const h = createHarness({
        workspaceRoot: tempRoot,
        onHandoff: () => {
          throw new Error('network down')
        },
        onRemove: () => {
          throw new Error('remove failed')
        },
      })
      const service = new BotMentionsService(h.ctx)
      await assert.rejects(
        () =>
          service.handle(0, 8, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'Take over',
            attachments: [{ kind: 'picture', name: 'clip.png', data: TINY_PNG.toString('base64') }],
          }),
        { code: 'cleanup_failed' },
      )
    }

    // 9. Security checks: sensitive `.env`, unknown keys, invalid artifact ID, secret in copy,
    //    and symlink escape are rejected before staging.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      await assert.rejects(
        () =>
          service.handle(0, 91, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'Read env',
            project: tempRoot,
            attachments: [
              {
                kind: 'file',
                path: '.env',
                size: envInfo.size,
                modified: Math.round(envInfo.mtimeMs),
              },
            ],
          }),
        { code: 'operation_restricted' },
      )
      await assert.rejects(
        () =>
          service.handle(0, 92, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'Extra key',
            sessionId: 'forged_session',
          }),
        { code: 'invalid_request' },
      )
      await assert.rejects(
        () =>
          service.handle(0, 93, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'Bad artifact',
            artifacts: ['art_invalid'],
          }),
        { code: 'invalid_request' },
      )
      const secretCopy = Buffer.from(
        'token = sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        'utf8',
      ).toString('base64')
      await assert.rejects(
        () =>
          service.handle(0, 94, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'Pasted secret',
            attachments: [{ kind: 'copy', name: 'leak.txt', data: secretCopy }],
          }),
        { code: 'operation_restricted' },
      )
      assert.equal(h.calls.length, 0)

      // Symlink test (best-effort on Windows without symlink privileges).
      let symlinkCreated = false
      const linkPath = path.join(srcDir, 'escape.ts')
      try {
        await symlink(envPath, linkPath)
        symlinkCreated = true
      } catch {
        symlinkCreated = false
      }
      if (symlinkCreated) {
        await assert.rejects(
          () =>
            service.handle(0, 95, {
              action: 'mention.handoff',
              botId: 'bot_auditor',
              body: 'Symlink',
              project: tempRoot,
              attachments: [
                {
                  kind: 'file',
                  path: 'src/escape.ts',
                  size: envInfo.size,
                  modified: Math.round(envInfo.mtimeMs),
                },
              ],
            }),
          { code: 'operation_restricted' },
        )
      }
    }

    // 10. Remote mode skips local lstat and formats POSIX/Windows remote workspace paths cleanly.
    {
      const h = createHarness({ workspaceRoot: '/srv/work/repo', remote: true })
      const service = new BotMentionsService(h.ctx, { remote: true })
      await service.handle(0, 10, {
        action: 'mention.handoff',
        botId: 'bot_remote',
        body: 'Check remote file',
        project: '/srv/work/repo',
        attachments: [{ kind: 'file', path: 'src/main.rs' }],
      })
      assert.equal(h.handoffs.length, 1)
      assert.match(h.handoffs[0].text, /- File: `src\/main\.rs`/)
      assert.deepEqual(h.removed, ['att_1'])
    }

    // 11. Closing blocks further requests.
    {
      const h = createHarness({ workspaceRoot: tempRoot })
      const service = new BotMentionsService(h.ctx)
      service.close()
      await assert.rejects(
        () =>
          service.handle(0, 11, {
            action: 'mention.handoff',
            botId: 'bot_auditor',
            body: 'After close',
          }),
        { code: 'request_failed' },
      )
    }
  } finally {
    await rm(tempRoot, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-bot-mentions.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveBotMentions(module)
  console.log('Live Bot Mentions checks passed.')
}
