import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import {
  McpConfigError,
  parseConfiguredMcpNames,
  parseMcpConfig,
  type ConfigLayout,
  type McpConfigFile,
} from './mcp-config'
import {
  McpDiscoveryService,
  readConfiguredMcpNames,
  readMcpConfig,
  readOwnMcpServers,
} from './mcp-discovery'
import { parseMcpPaste } from './mcp-paste'

const tempDirs: string[] = []

async function makeTempDir(): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'kettu-mcp-config-'))
  tempDirs.push(dir)
  return dir
}

afterEach(async () => {
  await Promise.all(tempDirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })))
})

const ALL_LAYOUTS: readonly ConfigLayout[] = [
  'standard',
  'claude',
  'codex',
  'opencode',
  'vscode',
  'zed',
  'yaml',
]

const JSON_LAYOUTS: readonly ConfigLayout[] = ['standard', 'claude', 'opencode', 'vscode', 'zed']

function fileFor(layout: ConfigLayout, filePath = '/tmp/mcp_config.json'): McpConfigFile {
  return { path: filePath, layout, agentId: 'antigravity' }
}

describe('parseMcpConfig and parseConfiguredMcpNames empty and malformed inputs', () => {
  it.each([
    ['0-byte empty string', ''],
    ['whitespace only', '   \r\n\t  \n'],
    ['UTF-8 BOM only', '\uFEFF'],
    ['UTF-8 BOM with whitespace', '\uFEFF  \r\n\t '],
  ])('treats %s as empty config without error across all layouts', (_label, text) => {
    for (const layout of ALL_LAYOUTS) {
      const file = fileFor(layout)
      expect(parseMcpConfig(text, file)).toEqual({ servers: [] })
      expect(parseConfiguredMcpNames(text, file)).toEqual([])
    }
  })

  it('treats comment-only JSONC, TOML, and YAML configs as empty without error', () => {
    for (const layout of JSON_LAYOUTS) {
      const file = fileFor(layout)
      for (const text of [
        '// no servers yet\n',
        '/* block comment */\n',
        '\uFEFF// bom comment\n',
      ]) {
        expect(parseMcpConfig(text, file)).toEqual({ servers: [] })
        expect(parseConfiguredMcpNames(text, file)).toEqual([])
      }
    }

    const codexFile = fileFor('codex', '/tmp/config.toml')
    expect(parseMcpConfig('# no servers yet\n', codexFile)).toEqual({ servers: [] })
    expect(parseConfiguredMcpNames('# no servers yet\n', codexFile)).toEqual([])

    const yamlFile = fileFor('yaml', '/tmp/cordis.patch.yml')
    expect(parseMcpConfig('# no patches yet\n', yamlFile)).toEqual({ servers: [] })
    expect(parseConfiguredMcpNames('# no patches yet\n', yamlFile)).toEqual([])
  })

  it('parses valid JSON prefixed with a UTF-8 BOM', () => {
    const file = fileFor('standard')
    const text = '\uFEFF{"mcpServers":{"docs":{"command":"npx","args":["-y","docs-mcp"]}}}'
    const parsed = parseMcpConfig(text, file)
    expect(parsed.error).toBeUndefined()
    expect(parsed.servers).toHaveLength(1)
    expect(parsed.servers[0]?.name).toBe('docs')
    expect(parseConfiguredMcpNames(text, file)).toEqual(['docs'])
  })

  it.each([
    ['unclosed brace', '{', 1],
    ['missing property value', '{"mcpServers": }', 1],
    ['broken JSON after comment', '// header\n{\n  "mcpServers":\n}', 4],
    ['broken JSON after UTF-8 BOM', '\uFEFF{\n  bad\n}', 2],
    ['unterminated block comment', '/* unterminated', 1],
  ])('still reports invalid-json for %s', (_label, text, expectedLine) => {
    const file = fileFor('standard')
    const parsed = parseMcpConfig(text, file)
    expect(parsed.servers).toEqual([])
    expect(parsed.error).toMatchObject({ reason: 'invalid-json', line: expectedLine })
    expect(parseConfiguredMcpNames(text, file)).toEqual([])
  })

  it('still reports invalid-server for non-object JSON and YAML roots', () => {
    const jsonFile = fileFor('standard')
    for (const text of ['null', '[]', '"hello"', '123', 'true']) {
      const parsed = parseMcpConfig(text, jsonFile)
      expect(parsed.servers).toEqual([])
      expect(parsed.error).toMatchObject({ reason: 'invalid-server' })
    }

    const yamlFile = fileFor('yaml', '/tmp/cordis.patch.yml')
    for (const text of ['null\n', '"hello"\n', '123\n']) {
      const parsed = parseMcpConfig(text, yamlFile)
      expect(parsed.servers).toEqual([])
      expect(parsed.error).toMatchObject({ reason: 'invalid-server' })
    }
  })

  it('still reports invalid-toml and invalid-yaml for malformed configs', () => {
    const codexFile = fileFor('codex', '/tmp/config.toml')
    const badToml = parseMcpConfig('[mcp_servers.a\ncommand = "npx"\n', codexFile)
    expect(badToml.servers).toEqual([])
    expect(badToml.error).toMatchObject({ reason: 'invalid-toml', line: 2 })

    const yamlFile = fileFor('yaml', '/tmp/cordis.patch.yml')
    const badYaml = parseMcpConfig('mcpServers:\n  - [unclosed\n', yamlFile)
    expect(badYaml.servers).toEqual([])
    expect(badYaml.error).toMatchObject({ reason: 'invalid-yaml', line: 3 })
  })
})

describe('MCP discovery and firstOf handling for empty config files', () => {
  it('silently skips empty and BOM-only mcp_config.json while surfacing valid servers and broken JSON', async () => {
    const dir = await makeTempDir()
    const emptyFile = path.join(dir, 'empty-mcp_config.json')
    const blankFile = path.join(dir, 'blank-mcp_config.json')
    const bomFile = path.join(dir, 'bom-mcp_config.json')
    const validFile = path.join(dir, 'valid-mcp_config.json')
    const brokenFile = path.join(dir, 'broken-mcp_config.json')
    const missingFile = path.join(dir, 'missing-mcp_config.json')

    await writeFile(emptyFile, Buffer.alloc(0))
    await writeFile(blankFile, '   \r\n\t  ', 'utf8')
    await writeFile(bomFile, Buffer.from([0xef, 0xbb, 0xbf]))
    await writeFile(
      validFile,
      JSON.stringify({ mcpServers: { docs: { command: 'npx', args: ['-y', 'docs-mcp'] } } }),
      'utf8',
    )
    await writeFile(brokenFile, '{\n  "mcpServers": \n}', 'utf8')

    expect(
      await readMcpConfig({ path: missingFile, layout: 'standard', agentId: 'antigravity' }),
    ).toBeNull()
    expect(
      await readMcpConfig({ path: emptyFile, layout: 'standard', agentId: 'antigravity' }),
    ).toEqual({ servers: [] })

    const files: McpConfigFile[] = [
      { path: emptyFile, layout: 'standard', agentId: 'antigravity' },
      { path: blankFile, layout: 'standard', agentId: 'antigravity' },
      { path: bomFile, layout: 'standard', agentId: 'antigravity' },
      { path: validFile, layout: 'standard', agentId: 'antigravity' },
      { path: brokenFile, layout: 'standard', agentId: 'antigravity' },
      { path: missingFile, layout: 'standard', agentId: 'antigravity' },
    ]
    const service = new McpDiscoveryService({
      files: () => files,
      library: () => [],
      changed: () => {},
    })
    try {
      const summary = await service.scan()
      expect(summary.servers).toHaveLength(1)
      expect(summary.servers[0]?.name).toBe('docs')
      expect(summary.errors).toEqual([
        {
          source: {
            path: brokenFile,
            agentId: 'antigravity',
            app: undefined,
            project: undefined,
          },
          reason: 'invalid-json',
          line: 3,
        },
      ])
    } finally {
      service.stop()
    }
  })

  it('preserves firstOf semantics when the first existing file is empty', async () => {
    const dir = await makeTempDir()
    const firstFile = path.join(dir, '.mcp.json')
    const secondFile = path.join(dir, 'mcp.json')

    await writeFile(firstFile, Buffer.alloc(0))
    await writeFile(
      secondFile,
      JSON.stringify({ mcpServers: { fallback: { command: 'npx', args: ['-y', 'fallback'] } } }),
      'utf8',
    )

    const files: McpConfigFile[] = [
      { path: firstFile, layout: 'standard', agentId: 'codebuddy', firstOf: 'codebuddy' },
      { path: secondFile, layout: 'standard', agentId: 'codebuddy', firstOf: 'codebuddy' },
    ]

    const service = new McpDiscoveryService({
      files: () => files,
      library: () => [],
      changed: () => {},
    })
    try {
      const summary = await service.scan()
      expect(summary.servers).toEqual([])
      expect(summary.errors).toEqual([])
    } finally {
      service.stop()
    }

    expect(await readOwnMcpServers(files)).toEqual([])
    expect(await readConfiguredMcpNames(files)).toEqual([])

    const missingFirst: McpConfigFile[] = [
      {
        path: path.join(dir, 'missing.json'),
        layout: 'standard',
        agentId: 'codebuddy',
        firstOf: 'codebuddy',
      },
      { path: secondFile, layout: 'standard', agentId: 'codebuddy', firstOf: 'codebuddy' },
    ]
    expect((await readOwnMcpServers(missingFirst)).map((s) => s.name)).toEqual(['fallback'])
    expect(await readConfiguredMcpNames(missingFirst)).toEqual(['fallback'])
  })

  it('enforces 2 MiB size limit, rejects directories as not-file, filters bridge specs, and keeps secrets out of errors', async () => {
    const dir = await makeTempDir()
    const asDir = path.join(dir, 'not-a-file.json')
    const tooLarge = path.join(dir, 'huge.json')
    const mixed = path.join(dir, 'mixed.json')
    const brokenSecret = path.join(dir, 'broken-secret.json')

    await mkdir(asDir)
    await writeFile(tooLarge, Buffer.alloc(2 * 1024 * 1024 + 1, 0x20))
    await writeFile(
      mixed,
      JSON.stringify({
        mcpServers: {
          bridge: {
            command: '/usr/local/bin/kettu-mcp-bridge',
            args: ['mcp', 'connect', 'docs', '--agent', 'codex'],
          },
          real: {
            command: 'node',
            args: ['server.js'],
            env: { API_KEY: 'TOP_SECRET_VALUE_123', ['__proto__']: 'proto-secret' },
          },
        },
      }),
      'utf8',
    )
    await writeFile(
      brokenSecret,
      '{\n  "mcpServers": {\n    "a": { "env": { "TOKEN": "LEAK_GUARD_999" }\n  }\n}',
      'utf8',
    )

    expect(
      await readMcpConfig({ path: asDir, layout: 'standard', agentId: 'antigravity' }),
    ).toEqual({
      servers: [],
      error: {
        source: { path: asDir, agentId: 'antigravity', app: undefined, project: undefined },
        reason: 'not-file',
      },
    })

    expect(
      await readMcpConfig({ path: tooLarge, layout: 'standard', agentId: 'antigravity' }),
    ).toEqual({
      servers: [],
      error: {
        source: { path: tooLarge, agentId: 'antigravity', app: undefined, project: undefined },
        reason: 'too-large',
      },
    })

    const parsedMixed = await readMcpConfig({
      path: mixed,
      layout: 'standard',
      agentId: 'antigravity',
    })
    expect(parsedMixed?.servers).toHaveLength(2)
    const real = parsedMixed?.servers.find((s) => s.name === 'real')
    expect(Object.getPrototypeOf(real?.secrets)).toBeNull()
    expect(real?.secrets.API_KEY).toBe('TOP_SECRET_VALUE_123')
    expect(real?.secrets['__proto__']).toBe('proto-secret')

    const service = new McpDiscoveryService({
      files: () => [
        { path: mixed, layout: 'standard', agentId: 'antigravity' },
        { path: brokenSecret, layout: 'standard', agentId: 'antigravity' },
      ],
      library: () => [],
      changed: () => {},
    })
    try {
      const summary = await service.scan()
      expect(summary.servers.map((s) => s.name)).toEqual(['real'])
      expect(summary.errors).toHaveLength(1)
      expect(summary.errors[0]?.reason).toBe('invalid-json')
      expect(JSON.stringify(summary)).not.toContain('TOP_SECRET_VALUE_123')
      expect(JSON.stringify(summary)).not.toContain('LEAK_GUARD_999')
    } finally {
      service.stop()
    }
  })
})

describe('JSONC layouts and parseMcpPaste semantics', () => {
  it('handles claude projects, disabledMcpServers, zed settings merge, and case-insensitive header overrides', () => {
    const claudeJson = `// claude config
    {
      "tipsHistory": [1, 2, 3],
      "mcpServers": {
        "global": { "command": "node", "args": ["g.js"], },
        "muted": { "url": "https://user:pass@bad.example.com/mcp" }
      },
      "projects": {
        "/proj/a": {
          "history": ["ignored"],
          "mcpServers": {
            "remote": {
              "url": "https://mcp.example.com/v1",
              "headers": { "authorization": "Bearer old-secret", "X-Key": "secret-val" },
              "bearer_token_env_var": "API_TOKEN"
            }
          },
          "disabledMcpServers": ["muted"]
        }
      }
    }`
    const claudeFile: McpConfigFile = {
      path: '/tmp/.claude.json',
      layout: 'claude',
      agentId: 'claude-code',
      projects: ['/proj/a'],
      respectProjectDisabled: true,
    }
    const parsed = parseMcpConfig(claudeJson, claudeFile)
    expect(parsed.servers.map((s) => s.name)).toEqual(['global', 'remote'])
    expect(parsed.servers[1]?.source.project).toBe('/proj/a')
    expect(parsed.servers[1]?.spec).toEqual({
      type: 'http',
      transport: 'streamable-http',
      url: 'https://mcp.example.com/v1',
      headers: [
        { name: 'Authorization', value: 'Bearer ${API_TOKEN}' },
        { name: 'X-Key', input: true, secret: true, required: true },
      ],
    })
    expect(parsed.servers[1]?.secrets).toEqual({ 'X-Key': 'secret-val' })
    // Disabled server still carried an invalid credential URL, so invalid-server is reported.
    expect(parsed.error).toMatchObject({ reason: 'invalid-server' })
    expect(parseConfiguredMcpNames(claudeJson, claudeFile)).toEqual(['global', 'remote'])

    const zedJson = JSON.stringify({
      context_servers: {
        ext: { source: 'extension' },
        custom: { settings: { command: 'node', args: ['a.js'] }, args: ['b.js'] },
      },
    })
    const zedParsed = parseMcpConfig(zedJson, fileFor('zed', '/tmp/settings.json'))
    expect(zedParsed.error).toBeUndefined()
    expect(zedParsed.servers).toHaveLength(1)
    expect(zedParsed.servers[0]?.spec).toEqual({
      type: 'stdio',
      command: 'node',
      args: ['b.js'],
      env: [],
    })
  })

  it('parses JSON snippets, URLs, CLI commands, and rejects invalid pastes cleanly', () => {
    const pastedJson = parseMcpPaste(
      JSON.stringify({
        mcpServers: {
          docs: {
            command: 'npx',
            args: ['-y', 'docs-mcp'],
            env: { TOKEN: '', HOME: '${HOME}', KEY: 'val' },
          },
        },
      }),
    )
    expect(pastedJson).toHaveLength(1)
    expect(pastedJson[0]?.spec).toEqual({
      type: 'stdio',
      command: 'npx',
      args: ['-y', 'docs-mcp'],
      env: [
        { name: 'TOKEN', input: true, secret: true, required: true },
        { name: 'HOME', value: '${HOME}' },
        { name: 'KEY', input: true, secret: true, required: true },
      ],
    })
    expect(pastedJson[0]?.secrets).toEqual({ KEY: 'val' })

    const pastedUrl = parseMcpPaste('https://api.example.com/mcp')
    expect(pastedUrl[0]?.name).toBe('api')
    expect(pastedUrl[0]?.spec).toMatchObject({ type: 'http', url: 'https://api.example.com/mcp' })

    const pastedCli = parseMcpPaste(
      'codex mcp add -e TOKEN=abc local -- npx -y @modelcontextprotocol/server-memory',
    )
    expect(pastedCli[0]?.name).toBe('local')
    expect(pastedCli[0]?.spec).toMatchObject({
      type: 'stdio',
      command: 'npx',
      args: ['-y', '@modelcontextprotocol/server-memory'],
    })
    expect(pastedCli[0]?.secrets).toEqual({ TOKEN: 'abc' })

    const pastedGeneric = parseMcpPaste('npx -y @example/notes@2.0.0 --port 8080')
    expect(pastedGeneric[0]?.name).toBe('notes')

    expect(() =>
      parseMcpPaste('{\n  // comment\n  "mcpServers": { "docs": { "command": "node" } }\n}'),
    ).toThrow('Enter a URL, a command, or an MCP configuration.')
    expect(() => parseMcpPaste('{"mcpServers": { "docs": { "command": "node", } }}')).toThrow(
      'Enter a URL, a command, or an MCP configuration.',
    )
    expect(() => parseMcpPaste('{"mcpServers":{}}')).toThrow(
      'Enter a URL, a command, or an MCP configuration.',
    )
    expect(() =>
      parseMcpPaste(JSON.stringify({ mcpServers: { off: { command: 'node', disabled: true } } })),
    ).toThrow('Enter a URL, a command, or an MCP configuration.')
    expect(() => parseMcpPaste('npx "unclosed')).toThrow(
      'Enter a URL, a command, or an MCP configuration.',
    )
    expect(() =>
      parseMcpPaste(
        JSON.stringify({ mcpServers: { bad: { url: 'https://user:pass@example.com/mcp' } } }),
      ),
    ).toThrow(McpConfigError)
    expect(() => parseMcpPaste('https://user:pass@example.com/mcp')).toThrow(McpConfigError)
  })

  it('preserves JS key order for non-digit 1-char keys, numeric indices, and duplicate keys in JSONC', () => {
    const jsonc = `{
      "mcpServers": {
        "!": { "command": "node", "args": ["bang.js"] },
        "2": { "command": "node", "args": ["two.js"] },
        "a": { "command": "node", "args": ["first.js"] },
        "-": { "command": "node", "args": ["dash.js"] },
        "0": { "command": "node", "args": ["zero.js"] },
        "a": { "command": "node", "args": ["second.js"] }
      }
    }`
    const parsed = parseMcpConfig(jsonc, fileFor('standard'))
    expect(parsed.error).toBeUndefined()
    expect(parsed.servers.map((s) => s.name)).toEqual(['0', '2', '!', 'a', '-'])
    const aServer = parsed.servers.find((s) => s.name === 'a')
    expect(aServer?.spec).toEqual({
      type: 'stdio',
      command: 'node',
      args: ['second.js'],
      env: [],
    })
    expect(parseConfiguredMcpNames(jsonc, fileFor('standard'))).toEqual(['0', '2', '!', 'a', '-'])
  })
})
