// Local development and packaged desktop host entry.
// The stdio pipe is private to this GPUI process and carries NDJSON plus
// length-delimited binary frames for high-rate Remote Desktop JPEG video.
import process from 'node:process'
import type { AgentStatus } from '@shared/agent-host'
import { writeLog } from '@shared/log/process-log'
import { LiveClient } from './live-client'
import { LivePipeWriter } from './live-pipe'
import type { LiveResponse } from './live-protocol'
import { startLiveService } from './live-service'

// A 1 MiB editable file can expand sixfold when escaped as JSON. Leave room
// for the selected directory, relative path and the versioned envelope.
const MAX_LINE = 7 * 1024 * 1024

export async function startLiveHost(): Promise<void> {
  let client: LiveClient | undefined
  let service: Awaited<ReturnType<typeof startLiveService>> | undefined
  let stopped = false
  let failed = false
  function stop(): void {
    stopped = true
    process.stdin.destroy()
  }
  const writer = new LivePipeWriter(process.stdout, {
    onOverflow() {
      failed = true
      writeLog('error', 'live-host', 'pipe_queue_overflow')
      stop()
    },
    onInvalidBinary() {
      writeLog('warn', 'live-host', 'invalid_binary_frame')
    },
    onError() {
      failed = true
      stop()
    },
  })
  function write(frame: LiveResponse): void {
    if (frame.op === 'agents' && !frame.discovering) {
      const preferred = service?.runtime.settings.defaultAgent()
      if (preferred) frame.defaultAgent = preferred
    }
    if (!stopped) writer.write(frame)
  }
  process.stdout.once('error', () => {
    failed = true
    writer.abort()
    stop()
  })
  process.stdout.once('close', () => {
    writer.abort()
  })
  process.stdin.once('end', stop)
  for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP', 'SIGBREAK'] as const) {
    process.once(signal, stop)
  }

  try {
    const locale = process.argv[2]
    const launchLocale = process.argv[3]
    if (
      (locale !== undefined && locale !== 'zh-CN' && locale !== 'en') ||
      (launchLocale !== undefined && launchLocale !== 'zh-CN' && launchLocale !== 'en')
    ) {
      throw new Error('Unsupported desktop locale')
    }
    // The catalog must precede agent updates, even on a fast local PATH.
    const early = new Map<string, AgentStatus>()
    service = await startLiveService(
      (event) => {
        if (client) client.receive(event)
        else if (event.type === 'agent.status') early.set(event.status.id, event.status)
        else if (event.type === 'agent.removed') early.delete(event.agentId)
      },
      locale,
      launchLocale,
    )
    if (stopped) return
    client = new LiveClient(service.port, write, service.runtime)
    for (const status of early.values()) client.receive({ type: 'agent.status', status })
    early.clear()
    // A cache miss still has the normal per-agent read path.
    void client
      .loadAgentOptions()
      .catch(() => writeLog('warn', 'live-host', 'agent_options_cache_failed'))
    await client.start()
    if (stopped) return
    // Serve workspace requests while CLI discovery runs. A failed discovery must
    // still report the startup error, never an empty list of installed agents.
    void client.loadAgents().catch(() => {
      if (stopped) return
      failed = true
      write({ v: 1, op: 'error', error: 'host_start_failed' })
      stop()
    })
    process.stdin.setEncoding('utf8')
    let buffered = ''
    for await (const chunk of process.stdin) {
      if (stopped) break
      buffered += chunk
      let nl = buffered.indexOf('\n')
      while (nl >= 0 && nl <= MAX_LINE) {
        client.processLine(buffered.slice(0, nl))
        buffered = buffered.slice(nl + 1)
        nl = buffered.indexOf('\n')
      }
      if (buffered.length > MAX_LINE) {
        write({ v: 1, op: 'error', error: 'invalid_request' })
        failed = true
        break
      }
    }
  } catch (error) {
    if (!stopped) {
      failed = true
      const busy = error instanceof Error && 'code' in error && error.code === 'profile_busy'
      write({ v: 1, op: 'error', error: busy ? 'profile_busy' : 'host_start_failed' })
    }
  } finally {
    stopped = true
    try {
      await client?.close()
    } catch {
      failed = true
    }
    try {
      await service?.close()
    } catch {
      failed = true
    }
    // Flush the final frame before exiting, including when startup failed.
    await writer.finish()
    process.exit(failed ? 1 : 0)
  }
}
