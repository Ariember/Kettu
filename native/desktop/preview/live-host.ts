// Local development and packaged desktop host entry.
// The stdio pipe is private to this GPUI process and carries NDJSON plus
// length-delimited binary frames for high-rate Remote Desktop JPEG video.
import process from 'node:process'
import type { AgentStatus } from '@shared/agent-host'
import { writeLog } from '@shared/log/process-log'
import { LiveClient } from './live-client'
import { LivePipeWriter } from './live-pipe'
import type { LiveResponse } from './live-protocol'
import { parseResume, type Resume } from './live-sidecar'
import { startLiveService } from './live-service'
import { acceptLoopback } from './live-loopback'

// A 1 MiB editable file can expand sixfold when escaped as JSON. Leave room
// for the selected directory, relative path and the versioned envelope.
const MAX_LINE = 7 * 1024 * 1024

async function* requestLines(): AsyncGenerator<string> {
  process.stdin.setEncoding('utf8')
  let buffered = ''
  for await (const chunk of process.stdin) {
    buffered += chunk
    let nl = buffered.indexOf('\n')
    while (nl >= 0 && nl <= MAX_LINE) {
      const line = buffered.slice(0, nl)
      buffered = buffered.slice(nl + 1)
      yield line
      nl = buffered.indexOf('\n')
    }
    if (buffered.length > MAX_LINE) throw new RangeError('Invalid request size')
  }
}

export async function startLiveHost(): Promise<void> {
  const managed = process.env.KETTU_GPUI_SIDECAR === '1'
  delete process.env.KETTU_GPUI_SIDECAR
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
    const lines = requestLines()
    let header: Resume | undefined
    if (managed) {
      const first = await lines.next()
      if (first.done || stopped) return
      header = parseResume(first.value)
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
      header?.loopback,
      header?.routineRuns,
      header?.hosts,
    )
    if (stopped) return
    client = new LiveClient(service.port, write, service.runtime)
    for (const status of early.values()) client.receive({ type: 'agent.status', status })
    early.clear()
    const live = client
    const owner = service
    let seen = 0
    let lastRequest = performance.now()
    const start = async (resume?: Resume): Promise<void> => {
      const options = live
        .loadAgentOptions()
        .catch(() => writeLog('warn', 'live-host', 'agent_options_cache_failed'))
      await live.start(resume)
      if (stopped) return
      const discovery = live.loadAgents().catch(() => {
        if (stopped) return
        failed = true
        write({ v: 1, op: 'error', error: 'host_start_failed' })
        stop()
      })
      if (!managed) return
      if (resume) {
        if (Object.keys(resume.rows).length) await options
        await live.restoreRows(resume)
      }
      void Promise.all([options, discovery]).then(() => {
        if (stopped) return
        // The parent checks the receipt count before closing stdin. A request
        // crossing this notification keeps the same process alive.
        const checkIdle = () => {
          if (stopped) return
          const remaining = 60_000 - (performance.now() - lastRequest)
          if (remaining > 0) {
            setTimeout(checkIdle, Math.ceil(remaining)).unref()
            return
          }
          const state = owner.canSleep() ? live.sleepState() : undefined
          if (state && Buffer.byteLength(JSON.stringify(state)) <= MAX_LINE) {
            write({ v: 1, op: 'quiescent', seen, resume: state })
          }
          // Work may finish without a new request. The broker can also decline
          // an idle receipt if another request was already in flight.
          setTimeout(checkIdle, 5_000).unref()
        }
        checkIdle()
      })
    }
    await start(header)
    const loopback = !!header?.loopback
    header = undefined
    for await (const line of lines) {
      if (stopped) break
      seen++
      lastRequest = performance.now()
      if (loopback && line.startsWith('{"op":"localSocket",'))
        acceptLoopback(line, owner.acceptSocket)
      else client.processLine(line)
    }
  } catch (error) {
    if (!stopped) {
      failed = true
      const busy = error instanceof Error && 'code' in error && error.code === 'profile_busy'
      const invalid = error instanceof RangeError && error.message === 'Invalid request size'
      write({
        v: 1,
        op: 'error',
        error: invalid ? 'invalid_request' : busy ? 'profile_busy' : 'host_start_failed',
      })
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
