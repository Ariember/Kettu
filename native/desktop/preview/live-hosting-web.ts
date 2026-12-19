// The GPUI client only serves an installed web bundle when the owner has
// opted in on this computer. Legacy and synchronized settings cannot grant it.
import { lstat } from 'node:fs/promises'
import { join } from 'node:path'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import type { DirectListenerOptions } from '../../../src/remote-host/direct'
import { WebServer } from '../../../src/remote-host/web'
import { PreviewError } from './protocol'

export class HostingWeb {
  private readonly path: string
  private installed = false
  private allowed = false
  private unreadable = false
  private current: WebServer | undefined

  constructor(
    profile: string,
    private readonly root: string | undefined,
  ) {
    this.path = join(profile, 'remote', 'gpui-web.json')
  }

  snapshot() {
    return {
      webEnabled: this.allowed && this.installed,
      webAvailable: this.installed,
      webError: this.unreadable,
    }
  }

  async load(check: (path: string) => Promise<void>) {
    this.installed = false
    this.allowed = false
    this.unreadable = false
    if (!this.root) return
    try {
      await check(this.path)
      const saved = await readJsonFile(this.path)
      if (saved.kind !== 'missing') {
        const value = saved.kind === 'ok' ? saved.value : null
        if (
          !value ||
          typeof value !== 'object' ||
          !('version' in value) ||
          value.version !== 1 ||
          !('enabled' in value) ||
          typeof value.enabled !== 'boolean'
        ) {
          this.unreadable = true
          return
        }
        this.allowed = value.enabled
      }
      const root = await lstat(this.root)
      const index = await lstat(join(this.root, 'index.html'))
      const assets = await lstat(join(this.root, 'assets'))
      this.installed =
        root.isDirectory() &&
        assets.isDirectory() &&
        index.isFile() &&
        index.nlink === 1 &&
        index.size > 0
      if (!this.installed) this.unreadable = true
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') this.unreadable = true
    }
  }

  async set(enabled: boolean, check: (path: string) => Promise<void>) {
    if (this.unreadable || !this.installed) throw new PreviewError('operation_restricted')
    await check(this.path)
    await check(this.path + '.tmp')
    await writeFileAtomic(this.path, JSON.stringify({ version: 1, enabled }) + '\n', 0o600)
    this.allowed = enabled
    if (!enabled) this.current?.endAll()
  }

  listener({ server, log }: DirectListenerOptions): NonNullable<DirectListenerOptions['web']> {
    return {
      take: (socket, limits) => {
        if (!this.allowed || !this.installed || !this.root || this.unreadable) {
          socket.destroy()
          return
        }
        this.current ??= new WebServer({ root: this.root, server, limits, log })
        this.current.take(socket)
      },
      endAll: () => {
        this.current?.endAll()
        this.current = undefined
      },
    }
  }
}
