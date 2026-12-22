import JSZip from 'jszip'
import { describe, expect, it } from 'vitest'
import type { Bot } from '@shared/bots'
import { openZipBuffer, readZipEntry, type NativeZipEntry } from '../native-zip'
import { botExportName, botExportZip } from './export'

function sampleBot(): Bot {
  return {
    id: 'bot-1',
    name: 'Release Helper',
    handle: 'release',
    description: 'Ships weekly builds',
    avatar: { kind: 'preset', preset: 'fox', palette: 'fox' },
    agentId: 'claude-code',
    model: null,
    effort: null,
    grants: [{ kind: 'computer', hostId: null, level: 'write' }],
    limits: {
      maxConcurrent: 2,
      maxDaily: 20,
      timeLimitMinutes: 30,
      maxUnattendedRounds: 5,
    },
    paused: false,
    mainSessionId: 'session-local-only',
    unread: true,
    lastWorkAt: 1_700_000_000_000,
    idleDismissedAt: 1_700_000_001_000,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_002_000,
  }
}

describe('botExportZip', () => {
  it('writes a portable native zip with stripped local fields, binary avatar, Unicode chats, memory, and space', async () => {
    const bot = sampleBot()
    expect(botExportName(bot, Date.UTC(2026, 3, 2))).toBe('Release Helper-2026-04-02.zip')

    const avatarBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
    const bytes = await botExportZip({
      bot,
      roleMarkdown: '# Role\nKeep releases green.\n',
      avatar: { path: 'avatar.png', data: avatarBytes.toString('base64') },
      chats: [
        {
          title: '发布检查',
          createdAt: Date.UTC(2026, 3, 1, 9, 0, 0),
          turns: [
            {
              number: 1,
              user: 'Check release notes',
              assistant: 'All green.',
              agentId: 'claude-code',
            },
          ],
        },
      ],
      memory: [
        { path: 'notes/release.md', data: Buffer.from('Ship on Fridays').toString('base64') },
      ],
      space: [
        { path: 'checklist.txt', data: Buffer.from('1. tag\n2. build\n').toString('base64') },
      ],
      agentName: () => 'Claude Code',
    })

    expect(bytes).toBeInstanceOf(Uint8Array)

    // Verify via native ZIP reader.
    const reader = await openZipBuffer(Buffer.from(bytes))
    try {
      const entries: NativeZipEntry[] = []
      for (let offset = 0; ;) {
        const page = reader.entries(offset)
        if (page.length === 0) break
        entries.push(...page)
        offset += page.length
      }
      const byPath = new Map(entries.map((entry) => [entry.path, entry]))
      expect([...byPath.keys()]).toEqual([
        'bot.json',
        'ROLE.md',
        'avatar.png',
        'chats/01 发布检查.md',
        'memory/notes/release.md',
        'space/checklist.txt',
      ])

      const def = JSON.parse(
        (await readZipEntry(reader, byPath.get('bot.json')!, 1024 * 1024)).toString('utf8'),
      ) as Record<string, unknown>
      expect(def.handle).toBe('release')
      expect(def).not.toHaveProperty('mainSessionId')
      expect(def).not.toHaveProperty('unread')
      expect(def).not.toHaveProperty('lastWorkAt')
      expect(def).not.toHaveProperty('idleDismissedAt')

      expect(await readZipEntry(reader, byPath.get('avatar.png')!, 1024)).toEqual(avatarBytes)
      expect(
        (await readZipEntry(reader, byPath.get('chats/01 发布检查.md')!, 1024 * 1024)).toString(
          'utf8',
        ),
      ).toContain('All green.')
    } finally {
      await reader.close()
    }

    // Verify independent JSZip readability with CRC-32 checks.
    const zip = await JSZip.loadAsync(bytes, { checkCRC32: true })
    expect(await zip.file('ROLE.md')!.async('string')).toContain('Keep releases green.')
    expect(await zip.file('memory/notes/release.md')!.async('string')).toBe('Ship on Fridays')
    expect(await zip.file('space/checklist.txt')!.async('string')).toBe('1. tag\n2. build\n')
    expect(await zip.file('avatar.png')!.async('nodebuffer')).toEqual(avatarBytes)
  })
})
