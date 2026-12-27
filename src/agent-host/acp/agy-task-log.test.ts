import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { describe, expect, it } from 'vitest'
import {
  extractShortTaskId,
  findAgyTaskCompletionFromTranscript,
  findAgyTaskLogFromTranscript,
  parseAgyTaskCompletions,
  readFileLogSlice,
  sliceTextAsTaskLog,
} from './agy-task-log'

describe('agy-task-log completion parsing and large transcript scanning', () => {
  it('parses finished, failed, signal-terminated, canceled, truncated, and batched task notifications while ignoring heartbeats', () => {
    expect(
      parseAgyTaskCompletions(
        'The following is a <SYSTEM_MESSAGE>\n' +
          '[Message] timestamp=2026-12-17T08:00:00Z sender=s-1/task-16 priority=MESSAGE_PRIORITY_HIGH ' +
          'content=Task id "s-1/task-16" finished with result:\n' +
          'Duration: 2s\n' +
          'Command exited with code 1.\n\n' +
          "Command output:\nERROR 1054 (42S22): Unknown column 'label_type' in 'field list'\n",
      ),
    ).toEqual([
      {
        taskId: 's-1/task-16',
        status: 'failed',
        summary: 'Command exited with code 1.',
      },
    ])

    expect(
      parseAgyTaskCompletions(
        '<SYSTEM_MESSAGE>\n' +
          '[Message] timestamp=2026-12-17T08:23:45Z sender=s-1/task-82 priority=MESSAGE_PRIORITY_LOW ' +
          'content=Task id "s-1/task-82" was canceled with result:\n' +
          'Tool execution was canceled\n' +
          'Log: file:///tmp/task-82.log\n' +
          '</SYSTEM_MESSAGE>',
      ),
    ).toEqual([
      {
        taskId: 's-1/task-82',
        status: 'stopped',
        summary: 'Tool execution was canceled',
      },
    ])

    expect(
      parseAgyTaskCompletions(
        'Task id "s-1/task-177" finished with result:\n' +
          "The tool's output was truncated due to being too long.\n\n" +
          'Here is a preview with the middle of the output truncated:\n' +
          'Duration: 32s\n' +
          'Command exited with code 1.\n',
      ),
    ).toEqual([
      {
        taskId: 's-1/task-177',
        status: 'failed',
        summary: 'Command exited with code 1.',
      },
    ])

    expect(
      parseAgyTaskCompletions(
        '<SYSTEM_MESSAGE>\n' +
          '[Message] timestamp=2026-12-17T08:00:01Z sender=s-1/task-12 content=Task id "s-1/task-12" finished with result:\n' +
          'Duration: 1s\nCommand exited with code 0.\n' +
          '[Message] timestamp=2026-12-17T08:00:02Z sender=s-1/task-16 content=Task id "s-1/task-16" finished with result:\n' +
          'Duration: 2s\nCommand exited with code 1.\n' +
          '</SYSTEM_MESSAGE>',
      ),
    ).toEqual([
      { taskId: 's-1/task-12', status: 'completed', summary: 'Command exited with code 0.' },
      { taskId: 's-1/task-16', status: 'failed', summary: 'Command exited with code 1.' },
    ])

    expect(
      parseAgyTaskCompletions(
        '<SYSTEM_MESSAGE>\n' +
          '[Message] timestamp=2026-12-17T07:13:32Z sender=s-1/task-140 ' +
          'content=Background command is still running after 120s: pnpm test\n' +
          '</SYSTEM_MESSAGE>',
      ),
    ).toEqual([])
  })

  it('extracts short task ids from full ids and task log paths', () => {
    expect(extractShortTaskId('conv-1/task-42', null)).toBe('task-42')
    expect(extractShortTaskId(null, '/tmp/brain/conv-1/.system_generated/tasks/task-42.log')).toBe(
      'task-42',
    )
    expect(extractShortTaskId(null, '/tmp/evil.log')).toBeNull()
  })

  it('locates task logs and completion/cancellation records past 256 KiB from EOF in long transcripts', async () => {
    const fakeHome = await mkdtemp(path.join(os.tmpdir(), 'kettu-agy-task-log-'))
    try {
      const sessionId = 'session-long-6725'
      const base = path.join(fakeHome, '.gemini', 'antigravity-cli', 'brain', sessionId)
      const logsDir = path.join(base, '.system_generated', 'logs')
      const tasksDir = path.join(base, '.system_generated', 'tasks')
      await mkdir(logsDir, { recursive: true })
      await mkdir(tasksDir, { recursive: true })
      const log16 = path.join(tasksDir, 'task-16.log')
      await writeFile(log16, "ERROR 1054 (42S22): Unknown column 'label_type' in 'field list'\n")

      const startedAt = Date.parse('2026-12-17T08:00:00Z')
      const startLine = JSON.stringify({
        step_index: 16,
        type: 'GENERIC',
        status: 'RUNNING',
        created_at: '2026-12-17T08:00:01Z',
        content:
          `Tool is running as a background task with task id: ${sessionId}/task-16\n` +
          'Task Description: mysql -u root -e "SELECT label_type FROM items"\n' +
          `Task logs are available at: ${pathToFileURL(log16).href}`,
      })
      const finishLine = JSON.stringify({
        step_index: 17,
        type: 'SYSTEM_MESSAGE',
        status: 'DONE',
        created_at: '2026-12-17T08:00:03Z',
        content:
          `<SYSTEM_MESSAGE>\n[Message] sender=${sessionId}/task-16 ` +
          `content=Task id "${sessionId}/task-16" finished with result:\n` +
          'Duration: 2s\nCommand exited with code 1.\n</SYSTEM_MESSAGE>',
      })
      const cancelLine = JSON.stringify({
        step_index: 19,
        type: 'SYSTEM_MESSAGE',
        status: 'DONE',
        created_at: '2026-12-17T08:01:00Z',
        content:
          `<SYSTEM_MESSAGE>\n[Message] sender=${sessionId}/task-19 ` +
          `content=Task id "${sessionId}/task-19" was canceled with result:\n` +
          'Tool execution was canceled\n</SYSTEM_MESSAGE>',
      })
      // Append > 350 KiB of later conversation steps so the records sit well past 256 KiB from EOF.
      const filler = Array.from({ length: 400 }, (_, i) =>
        JSON.stringify({
          step_index: 20 + i,
          type: 'PLANNER_RESPONSE',
          status: 'DONE',
          content: `Step ${i}: ${'x'.repeat(900)}`,
        }),
      ).join('\n')

      await writeFile(
        path.join(logsDir, 'transcript.jsonl'),
        `${startLine}\n${finishLine}\n${cancelLine}\n${filler}\n`,
        'utf8',
      )

      const resolvedLog = await findAgyTaskLogFromTranscript(
        sessionId,
        'mysql -u root -e "SELECT label_type FROM items"',
        startedAt,
        fakeHome,
      )
      expect(resolvedLog).toBe(path.resolve(log16))

      const failed = await findAgyTaskCompletionFromTranscript(
        sessionId,
        null,
        resolvedLog,
        fakeHome,
      )
      expect(failed).toEqual({
        status: 'failed',
        summary: 'Command exited with code 1.',
      })

      const canceled = await findAgyTaskCompletionFromTranscript(
        sessionId,
        `${sessionId}/task-19`,
        null,
        fakeHome,
      )
      expect(canceled).toEqual({
        status: 'stopped',
        summary: 'Tool execution was canceled',
      })
    } finally {
      await rm(fakeHome, { recursive: true, force: true })
    }
  })

  it('returns contiguous file and in-memory pages while the log grows (#7152, #7153)', async () => {
    const fakeDir = await mkdtemp(path.join(os.tmpdir(), 'kettu-agy-task-log-pages-'))
    try {
      const makeLog = (count: number) =>
        Array.from({ length: count }, (_, idx) => {
          const prefix = `LINE-${String(idx + 1).padStart(4, '0')}:`
          return `${prefix}${'z'.repeat(1024 - prefix.length - 1)}\n`
        }).join('')

      const logFile = path.join(fakeDir, 'task-7152.log')
      const content256 = makeLog(256)
      await writeFile(logFile, content256, 'utf8')

      const tail = await readFileLogSlice(logFile, {}, fakeDir)
      expect(tail).toMatchObject({
        startOffset: 193 * 1024,
        endOffset: 256 * 1024,
        hasEarlier: true,
      })
      expect(tail.output).toBe(content256.slice(193 * 1024))

      const content257 = makeLog(257)
      await writeFile(logFile, content257, 'utf8')
      const earlier = await readFileLogSlice(logFile, { beforeOffset: tail.startOffset }, fakeDir)
      const refreshed = await readFileLogSlice(logFile, {}, fakeDir)
      expect(earlier.endOffset).toBe(tail.startOffset)
      expect(earlier.output + tail.output).toBe(content256.slice(130 * 1024))
      expect(refreshed.output).toBe(content257.slice(194 * 1024))
      expect(refreshed.endOffset).toBe(257 * 1024)

      const last = sliceTextAsTaskLog(content256)
      const middle = sliceTextAsTaskLog(content256, { beforeOffset: last.startOffset })
      const first = sliceTextAsTaskLog(content256, { beforeOffset: middle.startOffset })
      expect(last.output).toBe(tail.output)
      expect(middle.output).toBe(earlier.output)
      expect(first.output + middle.output + last.output).toBe(content256.slice(67 * 1024))
      expect(sliceTextAsTaskLog(content256)).toEqual(last)
    } finally {
      await rm(fakeDir, { recursive: true, force: true })
    }
  })
})
