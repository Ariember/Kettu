import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { mkdtemp, readdir, rename, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { test } from 'node:test'
import { promisify } from 'node:util'
import { build } from 'vite'

const run = promisify(execFile)

test(
  'installed host keeps its code cache local and optional',
  { skip: process.platform !== 'win32' },
  async () => {
    const dir = await mkdtemp(join(tmpdir(), 'kettu bootstrap-'))
    try {
      const runtime = join(dir, 'runtime')
      const local = join(dir, 'local')
      const env = {
        ...process.env,
        APPDATA: join(dir, 'roaming'),
        LOCALAPPDATA: local,
        USERPROFILE: join(dir, 'home'),
        HOME: join(dir, 'home'),
        KETTU_USER_DATA: join(dir, 'roaming', 'Oinas'),
      }
      for (const key of [
        'KETTU_GPUI_DATA_DIR',
        'NODE_COMPILE_CACHE',
        'NODE_DISABLE_COMPILE_CACHE',
        'NODE_OPTIONS',
        'NODE_PATH',
      ])
        delete env[key]

      const bundle = await build({
        configFile: join(import.meta.dirname, 'vite.live.config.mts'),
        mode: 'desktop',
        build: { outDir: runtime },
      })
      const host = bundle.output.find((file) => file.fileName === 'live-host.cjs')
      // Worker paths are resolved relative to the service's __dirname.
      assert.ok(Object.keys(host.modules).some((id) => id.endsWith('/preview/live-service.ts')))
      // Include shared chunks: moving an eager import into a second file saves no startup memory.
      const chunks = new Map(
        bundle.output.filter((file) => file.type === 'chunk').map((file) => [file.fileName, file]),
      )
      function staticChunks(entry) {
        const loaded = new Set([entry])
        for (const chunk of loaded) {
          for (const name of chunk.imports) {
            const dependency = chunks.get(name)
            if (dependency) loaded.add(dependency)
          }
        }
        return loaded
      }
      const startup = staticChunks(host)
      for (const chunk of startup) {
        assert.ok(!chunk.imports.includes('node:sqlite'))
        assert.ok(!/[\u0100-\uffff]/.test(chunk.code), `${chunk.fileName} fits one-byte V8 text`)
      }
      // Every eager file costs a synchronous CommonJS lookup and read on launch.
      assert.ok(startup.size <= 50, `Host startup loads ${startup.size} files`)
      const shared = [...startup].find((chunk) => chunk.name === 'host-startup')
      assert.ok(shared)
      for (const entry of chunks.values()) {
        if (!entry.isEntry || entry === host) continue
        assert.ok(!staticChunks(entry).has(shared), entry.fileName)
      }
      const loaded = [...startup].flatMap((chunk) => Object.keys(chunk.modules))
      assert.ok(
        ![...chunks.values()].some((chunk) =>
          Object.keys(chunk.modules).some((id) => id.endsWith('/preview/live-rd.ts')),
        ),
      )
      const deferred = [
        'artifacts',
        'bots',
        'devices',
        'drafts',
        'files',
        'git',
        'hosting-runtime',
        'market',
        'options',
        'providers',
        'remote-runtime',
        'remote-terminal',
        'remote-workspace',
        'search',
        'tasks',
        'terminal',
        'usage',
        'workflows',
      ]
      for (const name of deferred) {
        const file = '/preview/live-' + name + '.ts'
        assert.ok(
          [...chunks.values()].some((chunk) =>
            Object.keys(chunk.modules).some((id) => id.endsWith(file)),
          ),
          file,
        )
        assert.ok(!loaded.some((id) => id.endsWith(file)), file)
      }
      assert.deepEqual(
        loaded.filter(
          (id) =>
            /\/agent-host\/(acp|claude|cline|codex|dsh|opencode|pi|zcode)\/(driver|connection)\.ts$/.test(
              id,
            ) ||
            /\/remote-host\/(client|server|notifications|web-push-sender)\.ts$/.test(id) ||
            id.endsWith('/usage/prices.json') ||
            id.endsWith('/assets/tokens.css?raw'),
        ),
        [],
      )
      // Reject the locale before any profile or agent can start.
      const boot = async (override, warning = false) => {
        await assert.rejects(
          run(
            process.execPath,
            [
              '--no-global-search-paths',
              '--optimize-for-size',
              '--expose-gc',
              'desktop.cjs',
              'invalid-locale',
            ],
            {
              cwd: runtime,
              env: { ...env, ...override },
              windowsHide: true,
              timeout: 30000,
            },
          ),
          (error) => {
            assert.equal(error.code, 1)
            assert.deepEqual(JSON.parse(error.stdout), {
              v: 1,
              op: 'error',
              error: 'host_start_failed',
            })
            assert.equal(error.stderr.includes('Host code cache unavailable'), warning)
            assert.doesNotMatch(error.stderr, /private-startup-detail/)
            return true
          },
        )
      }
      await boot({ KETTU_GPUI_DATA_DIR: join(dir, 'isolated') })
      await boot({ NODE_DISABLE_COMPILE_CACHE: '1' })
      await assert.rejects(readdir(local), { code: 'ENOENT' })
      const blocked = join(dir, 'file')
      await writeFile(blocked, 'not a folder')
      await boot({ LOCALAPPDATA: blocked }, true)
      await boot({})
      const files = await readdir(join(local, 'Oinas', 'Code Cache'), {
        recursive: true,
        withFileTypes: true,
      })
      assert.ok(files.some((entry) => entry.isFile()))
      await boot({})
      // A damaged installation must still report a safe protocol error.
      const entry = join(runtime, 'live-host.cjs')
      await rename(entry, join(runtime, 'missing.cjs'))
      await boot({})
      await writeFile(entry, '')
      await boot({})
      await writeFile(
        entry,
        'exports.startLiveHost = async () => { throw new Error("private-startup-detail") }',
      )
      await boot({})
      await assert.rejects(readdir(env.APPDATA), { code: 'ENOENT' })
    } finally {
      await rm(dir, { recursive: true, force: true, maxRetries: 3 })
    }
  },
)
