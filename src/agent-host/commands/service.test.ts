import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { mergeCommands } from '@shared/slash'
import { HostError } from '../errors'
import { CommandsService, USER_COMMANDS_DIR, type KeptTool } from './service'

const log = () => {}

let root: string

beforeEach(async () => {
  root = await mkdtemp(path.join(os.tmpdir(), 'kettu-commands-'))
})

afterEach(async () => {
  await rm(root, { recursive: true, force: true })
})

function createService(kept: { skills: KeptTool[]; mcp: KeptTool[] } = { skills: [], mcp: [] }) {
  const userDataPath = path.join(root, 'user-data')
  const commands = new CommandsService({
    userDataPath,
    kept: () => kept,
    log,
  })
  return { userDataPath, commands }
}

describe('CommandsService', () => {
  it('lists and expands user-folder commands, honoring agent-own precedence and user qualifier', async () => {
    const { userDataPath, commands } = createService()
    const userDir = path.join(userDataPath, USER_COMMANDS_DIR)
    await mkdir(userDir, { recursive: true })
    await writeFile(
      path.join(userDir, 'review.md'),
      '---\ndescription: User review\n---\nUser text\n',
    )

    const listed = await commands.list()
    expect(listed).toEqual([
      { name: 'review', description: 'User review', origin: { kind: 'user' } },
    ])

    const detailed = await commands.listDetailed()
    expect(detailed).toEqual([
      {
        name: 'review',
        description: 'User review',
        origin: 'user',
        file: path.join(userDir, 'review.md'),
      },
    ])

    const merged = mergeCommands({
      builtin: [],
      kettu: listed,
      agent: [{ name: 'review', description: 'Agent review' }],
    })
    expect(merged.map((item) => item.name)).toEqual(['user:review', 'review'])

    // Agent's own `/review` passes through untouched when present in `agentOwn`.
    await expect(commands.expand('/review ', new Set(['review']))).resolves.toBeNull()

    // Without agentOwn, user folder owns bare `/review` and `/user:review`.
    expect((await commands.expand('/review ', new Set()))?.run).toEqual({
      name: 'review',
      origin: { kind: 'user' },
      sent: 'User text',
    })
    expect((await commands.expand('/user:review ', new Set()))?.run).toEqual({
      name: 'review',
      origin: { kind: 'user' },
      sent: 'User text',
    })

    // Unknown qualifiers or stale plugin ids do not match.
    await expect(commands.expand('/other:review ', new Set())).resolves.toBeNull()
    await expect(commands.expand('/user:review#p000000000000 ', new Set())).resolves.toBeNull()
  })

  it('fills arguments, rejects missing required arguments, and checks required skills and MCP servers', async () => {
    const kept = {
      skills: [{ id: 's1', name: 'audit', on: false }],
      mcp: [{ id: 'm1', name: 'github', on: true }],
    }
    const { userDataPath, commands } = createService(kept)
    const userDir = path.join(userDataPath, USER_COMMANDS_DIR)
    await mkdir(userDir, { recursive: true })
    await writeFile(
      path.join(userDir, 'audit.md'),
      [
        '---',
        'description: Audit target',
        'arguments:',
        '  - name: target',
        'skills:',
        '  - audit',
        'mcp:',
        '  - github',
        '---',
        'Audit {{target}}',
        '',
      ].join('\n'),
    )

    await expect(commands.expand('/audit', new Set())).rejects.toBeInstanceOf(HostError)
    await expect(commands.expand('/audit', new Set())).rejects.toMatchObject({
      code: 'invalid_params',
    })

    // Skill is installed but disabled -> rejected with invalid_params.
    await expect(commands.expand('/audit src/app.ts', new Set())).rejects.toMatchObject({
      code: 'invalid_params',
    })

    // Turning the skill on allows expansion.
    kept.skills[0]!.on = true
    const expanded = await commands.expand('/audit src/app.ts', new Set())
    expect(expanded).toEqual({
      run: {
        name: 'audit',
        origin: { kind: 'user' },
        sent: 'Audit src/app.ts',
      },
      needs: { skills: ['audit'], mcp: ['github'] },
    })
  })
})
