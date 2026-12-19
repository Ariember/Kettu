// Pure validation guards for manually added or discovered MCP servers in GPUI.
// Enforces complete, unambiguous visible targets (canonical credential-free URLs or
// JSON argv for standard npx/uvx packages) while rejecting secrets, plaintext header/env
// values, dangerous environment variables, hidden/control characters, and project scope.
import { harnessOf, isAgentId } from '@shared/agents'
import { createRedactor } from '@shared/log/redact'
import { MARKET_NAME, type MarketServer, type McpSpec } from '@shared/marketplace'
import {
  isSensitiveUrlParam,
  redactMcpPreviewUrl,
  redactMcpPreviewUrlsInText,
} from '@shared/mcp-terminal'
import { classifyHost } from '@shared/network-host'
import { isPublicHost } from '../../../src/agent-host/plugin-runtime/network'

const MANUAL_MCP_ID = /^manual:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/
const HEADER_NAME_RE = /^[!#$%&'*+.^_`|~0-9A-Za-z-]{1,128}$/
const ENV_NAME_RE = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/
const SHELL_REFERENCE_RE = /^(?:(?:Bearer|Basic) )?\$\{[A-Za-z_][A-Za-z0-9_]{0,127}\}$/
const SECRET_VALUE_PREFIX_RE = /^(?:bearer|basic|token)\s+\S/i
const NPM_PACKAGE_RE =
  /^(?:@[a-z0-9][a-z0-9._-]{0,63}\/)?[a-z0-9][a-z0-9._-]{0,127}(?:@[A-Za-z0-9][A-Za-z0-9._+-]{0,63})?$/
const PYPI_PACKAGE_RE =
  /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,126}[A-Za-z0-9])?(?:(?:@|==)[A-Za-z0-9][A-Za-z0-9._+-]{0,63})?$/

// Reject all control characters (C0/DEL/C1), Unicode format/BiDi/zero-width characters,
// and line/paragraph separators.
const HIDDEN_OR_CONTROL_RE = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u
// Non-ASCII whitespace (NBSP, thin space, ideographic space, etc.) can spoof visible tokens.
const NON_ASCII_SPACE_RE = /[^\S ]/
// Shell and Windows cmd.exe metacharacters (npx runs via `cmd /c` on Windows).
const STDIO_METACHAR_RE = /[&|<>^%!;`$"'(){}*?\\]/
const RELATIVE_OR_LOCAL_PATH_RE = /^(?:\.\.?$|\.\.?[/\\]|[/\\~]|[A-Za-z]:)/
const PATH_TRAVERSAL_RE = /(?:^|\/)\.\.(?:\/|$)/

const MAX_URL_CHARS = 512
const MAX_TARGET_CHARS = 1024
const MAX_STDIO_ARGS = 16
const MAX_ARG_CHARS = 256
const MAX_SPEC_VALUES = 32
const MAX_TITLE_CHARS = 200
const MAX_IMPORTED_FROM = 64
const MAX_ORIGIN_PATH_CHARS = 4096
const MAX_ORIGIN_APP_CHARS = 100
const MAX_ORIGIN_ENTRY_CHARS = 256
const MAX_INPUT_DESCRIPTION_CHARS = 1000
const MAX_INPUT_TITLE_CHARS = 200
const MAX_INPUT_PREFIX_CHARS = 64

const SERVER_KEYS = new Set([
  'id',
  'name',
  'title',
  'source',
  'version',
  'spec',
  'agents',
  'on',
  'importedFrom',
])
const ORIGIN_KEYS = new Set(['path', 'agentId', 'app', 'entryName'])
const HTTP_SPEC_KEYS = new Set(['type', 'transport', 'url', 'headers'])
const STDIO_SPEC_KEYS = new Set(['type', 'command', 'args', 'env'])
const LITERAL_VALUE_KEYS = new Set(['name', 'value'])
const INPUT_VALUE_KEYS = new Set([
  'name',
  'input',
  'secret',
  'required',
  'description',
  'prefix',
  'title',
  'kind',
  'default',
  'min',
  'max',
])
const INPUT_KINDS = new Set(['string', 'number', 'boolean', 'directory', 'file'])

const NPX_PRE_FLAGS = new Set(['-y', '--yes', '-q', '--quiet'])
const UVX_PRE_FLAGS = new Set(['-q', '--quiet'])

const FORBIDDEN_PACKAGE_NAMES = new Set([
  'sh',
  'bash',
  'zsh',
  'fish',
  'dash',
  'cmd',
  'powershell',
  'pwsh',
  'node',
  'npm',
  'npx',
  'python',
  'python3',
  'pip',
  'pip3',
  'uv',
  'uvx',
  'ruby',
  'perl',
  'php',
  'lua',
  'env',
  'eval',
  'exec',
  'sudo',
  'su',
  'ssh',
  'curl',
  'wget',
])

const FORBIDDEN_SHORT_FLAGS = new Set(['-c', '-e', '-h', '-H', '-k', '-p', '-s', '-u'])

const FORBIDDEN_LONG_FLAGS = new Set([
  'call',
  'cmd',
  'command',
  'config',
  'config-file',
  'cookie',
  'cookies',
  'default-index',
  'directory',
  'env',
  'env-file',
  'eval',
  'exec',
  'extra-index-url',
  'find-links',
  'from',
  'globalconfig',
  'header',
  'headers',
  'index',
  'index-url',
  'node-arg',
  'node-options',
  'onload-script',
  'package',
  'prefix',
  'project',
  'python',
  'registry',
  'script-shell',
  'shell',
  'userconfig',
  'with',
  'with-editable',
  'with-requirements',
])

const EXTRA_SENSITIVE_SEGMENTS = new Set([
  'header',
  'headers',
  'env',
  'oauth',
  'cert',
  'pem',
  'pkcs',
  'apikey',
  'secret',
  'token',
  'password',
  'passwd',
  'pwd',
  'credential',
  'credentials',
])

const FORBIDDEN_HTTP_HEADERS = new Set([
  'host',
  'connection',
  'content-length',
  'transfer-encoding',
  'upgrade',
  'te',
  'trailer',
  'keep-alive',
  'expect',
  'proxy-authorization',
  'proxy-connection',
])

// Environment variables that can implicitly execute code, preload native modules,
// redirect package registries/interpreters/TLS/proxies, or tamper with Kettu internals.
const DANGEROUS_ENV_EXACT = new Set([
  'PATH',
  'PATHEXT',
  'COMSPEC',
  'SYSTEMROOT',
  'WINDIR',
  'IFS',
  'ENV',
  'BASH_ENV',
  'CDPATH',
  'GLOBIGNORE',
  'SHELL',
  'SHELLOPTS',
  'BASHOPTS',
  'ZDOTDIR',
  'FPATH',
  'GCONV_PATH',
  'GETCONF_DIR',
  'HOSTALIASES',
  'LOCALDOMAIN',
  'NLSPATH',
  'RESOLV_HOST_CONF',
  'RES_OPTIONS',
  'TMPDIR',
  'TEMP',
  'TMP',
  'HOME',
  'USERPROFILE',
  'APPDATA',
  'LOCALAPPDATA',
  'PROGRAMDATA',
  'PROGRAMFILES',
  'PSMODULEPATH',
  'PROMPT',
  'XDG_CONFIG_HOME',
  'XDG_DATA_HOME',
  'XDG_CACHE_HOME',
  'NODE_OPTIONS',
  'NODE_PATH',
  'NODE_EXTRA_CA_CERTS',
  'NODE_TLS_REJECT_UNAUTHORIZED',
  'NODE_REPL_EXTERNAL_MODULE',
  'NODE_V8_COVERAGE',
  'NODE_REDIRECT_WARNINGS',
  'NODE_PRESERVE_SYMLINKS',
  'NODE_ICU_DATA',
  'ELECTRON_RUN_AS_NODE',
  'V8_FLAGS',
  'DENO_DIR',
  'BUN_INSTALL',
  'VIRTUAL_ENV',
  'CONDA_PREFIX',
  'RUBYOPT',
  'RUBYLIB',
  'PERL5OPT',
  'PERL5LIB',
  'PERLLIB',
  'JAVA_TOOL_OPTIONS',
  '_JAVA_OPTIONS',
  'JDK_JAVA_OPTIONS',
  'CLASSPATH',
  'DOTNET_STARTUP_HOOKS',
  'CORECLR_PROFILER',
  'CORECLR_PROFILER_PATH',
  'COR_PROFILER',
  'COR_PROFILER_PATH',
  'GOPATH',
  'GOBIN',
  'GOFLAGS',
  'GOROOT',
  'CARGO_HOME',
  'RUSTUP_HOME',
  'RUSTC_WRAPPER',
  'RUSTFLAGS',
  'EDITOR',
  'VISUAL',
  'PAGER',
  'BROWSER',
  'GIT_SSH',
  'GIT_SSH_COMMAND',
  'GIT_EXEC_PATH',
  'GIT_CONFIG',
  'GIT_EXTERNAL_DIFF',
  'GIT_ASKPASS',
  'SSH_ASKPASS',
  'ASKPASS',
  'GIT_TEMPLATE_DIR',
  'GIT_DIR',
  'GIT_WORK_TREE',
  'SSL_CERT_FILE',
  'SSL_CERT_DIR',
  'REQUESTS_CA_BUNDLE',
  'CURL_CA_BUNDLE',
  'HTTP_PROXY',
  'HTTPS_PROXY',
  'ALL_PROXY',
  'NO_PROXY',
  'FTP_PROXY',
])

const DANGEROUS_ENV_PREFIXES = [
  'LD_',
  'DYLD_',
  'NPM_CONFIG_',
  'NPX_',
  'YARN_',
  'PNPM_',
  'COREPACK_',
  'PYTHON',
  'PIP_',
  'UV_',
  'POETRY_',
  'PIPENV_',
  'GIT_CONFIG_',
  'KETTU_',
] as const

const redactSecrets = createRedactor()

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function hasOnlyKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): boolean {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) return false
  }
  return true
}

function hasHiddenOrControlChars(text: string): boolean {
  return !text.isWellFormed() || HIDDEN_OR_CONTROL_RE.test(text)
}

function safeDecodeStrict(text: string): string | null {
  try {
    return decodeURIComponent(text.replace(/\+/g, ' '))
  } catch {
    return null
  }
}

function isDangerousEnvName(name: string): boolean {
  const upper = name.toUpperCase()
  if (DANGEROUS_ENV_EXACT.has(upper)) return true
  return DANGEROUS_ENV_PREFIXES.some((prefix) => upper.startsWith(prefix))
}

function isSensitiveParamOrFlag(name: string): boolean {
  const clean = name.replace(/^-+/, '').trim()
  if (!clean) return false
  if (isSensitiveUrlParam(clean)) return true
  const lower = clean.toLowerCase()
  if (FORBIDDEN_LONG_FLAGS.has(lower)) return true
  const segments = clean
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean)
  return segments.some((segment) => EXTRA_SENSITIVE_SEGMENTS.has(segment))
}

function containsSecretPattern(text: string): boolean {
  if (!text) return false
  if (redactSecrets(text) !== text) return true
  if (redactMcpPreviewUrlsInText(text) !== text) return true
  if (SECRET_VALUE_PREFIX_RE.test(text.trim())) return true
  return false
}

function checkMcpValues(raw: unknown, kind: 'header' | 'env'): boolean {
  if (!Array.isArray(raw) || raw.length > MAX_SPEC_VALUES) return false
  const seen = new Set<string>()
  for (const entry of raw) {
    if (!isPlainObject(entry)) return false
    const { name } = entry
    if (typeof name !== 'string' || hasHiddenOrControlChars(name)) return false
    if (kind === 'header') {
      if (!HEADER_NAME_RE.test(name)) return false
      const lower = name.toLowerCase()
      if (FORBIDDEN_HTTP_HEADERS.has(lower) || seen.has(lower)) return false
      seen.add(lower)
    } else {
      if (!ENV_NAME_RE.test(name) || isDangerousEnvName(name)) return false
      // Deduplicate env keys case-insensitively so Windows/POSIX cannot collide.
      const upper = name.toUpperCase()
      if (seen.has(upper)) return false
      seen.add(upper)
    }

    if (Object.hasOwn(entry, 'input')) {
      if (!hasOnlyKeys(entry, INPUT_VALUE_KEYS)) return false
      if (
        entry.input !== true ||
        typeof entry.secret !== 'boolean' ||
        typeof entry.required !== 'boolean'
      ) {
        return false
      }
      if (entry.description !== undefined) {
        if (
          typeof entry.description !== 'string' ||
          entry.description.length > MAX_INPUT_DESCRIPTION_CHARS ||
          hasHiddenOrControlChars(entry.description) ||
          containsSecretPattern(entry.description)
        ) {
          return false
        }
      }
      if (entry.prefix !== undefined) {
        if (
          typeof entry.prefix !== 'string' ||
          entry.prefix.length > MAX_INPUT_PREFIX_CHARS ||
          hasHiddenOrControlChars(entry.prefix) ||
          containsSecretPattern(entry.prefix)
        ) {
          return false
        }
      }
      if (entry.title !== undefined) {
        if (
          typeof entry.title !== 'string' ||
          entry.title.length === 0 ||
          entry.title.length > MAX_INPUT_TITLE_CHARS ||
          hasHiddenOrControlChars(entry.title) ||
          containsSecretPattern(entry.title)
        ) {
          return false
        }
      }
      if (
        entry.kind !== undefined &&
        (typeof entry.kind !== 'string' || !INPUT_KINDS.has(entry.kind))
      ) {
        return false
      }
      // Never allow plaintext default values to smuggle secrets or literal header/env values.
      if (entry.default !== undefined && entry.default !== '') {
        return false
      }
      for (const bound of [entry.min, entry.max]) {
        if (bound !== undefined && (typeof bound !== 'number' || !Number.isFinite(bound))) {
          return false
        }
      }
      continue
    }

    if (!hasOnlyKeys(entry, LITERAL_VALUE_KEYS)) return false
    const { value } = entry
    if (typeof value !== 'string' || hasHiddenOrControlChars(value)) return false
    // Plaintext literal header/env values are forbidden; only empty literals or ${ENV_VAR}
    // references produced by config parsing are allowed.
    if (value !== '' && !SHELL_REFERENCE_RE.test(value)) return false
  }
  return true
}

function validateManualHttpUrl(raw: unknown): string | null {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > MAX_URL_CHARS) return null
  if (hasHiddenOrControlChars(raw) || /\s/.test(raw) || raw.includes('\\')) return null
  const schemeEnd = raw.indexOf('://')
  if (schemeEnd <= 0) return null
  const afterScheme = raw.slice(schemeEnd + 3)
  const slashIdx = afterScheme.search(/[/?#]/)
  const authority = slashIdx < 0 ? afterScheme : afterScheme.slice(0, slashIdx)
  if (!authority || authority.includes('@') || authority.includes('\\')) return null

  const parsed = URL.parse(raw)
  if (!parsed) return null
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return null
  if (parsed.username !== '' || parsed.password !== '' || parsed.hash !== '') return null
  if (!parsed.hostname || parsed.port === '0') return null

  const rawPath = slashIdx < 0 ? '' : afterScheme.slice(slashIdx).split(/[?#]/, 1)[0]!
  if (PATH_TRAVERSAL_RE.test(rawPath)) return null

  const classified = classifyHost(parsed.hostname)
  if (classified.kind === 'invalid' || classified.hasZone || classified.nonStandardIpv4Embedding) {
    return null
  }

  let rawHost: string
  if (authority.startsWith('[')) {
    const closeIdx = authority.indexOf(']')
    if (closeIdx < 0) return null
    rawHost = authority.slice(0, closeIdx + 1).toLowerCase()
  } else {
    const colonIdx = authority.indexOf(':')
    rawHost = (colonIdx < 0 ? authority : authority.slice(0, colonIdx)).toLowerCase()
  }

  const legalLoopback =
    (rawHost === 'localhost' || rawHost === '127.0.0.1' || rawHost === '[::1]') &&
    (parsed.hostname === 'localhost' ||
      parsed.hostname === '127.0.0.1' ||
      parsed.hostname === '[::1]')

  if (parsed.protocol === 'http:') {
    if (!legalLoopback) return null
  } else if (!legalLoopback) {
    if (classified.kind !== 'hostname' && classified.kind !== 'public') return null
    const normalizedHost = parsed.hostname.endsWith('.')
      ? parsed.hostname.slice(0, -1)
      : parsed.hostname
    if (classified.kind === 'hostname' && !normalizedHost.includes('.')) return null
    if (!isPublicHost(parsed.hostname)) return null
  }

  if (redactMcpPreviewUrl(raw) !== raw || redactMcpPreviewUrl(parsed.href) !== parsed.href) {
    return null
  }

  const decodedPath = safeDecodeStrict(parsed.pathname)
  if (decodedPath === null || hasHiddenOrControlChars(decodedPath)) return null
  if (containsSecretPattern(parsed.pathname) || containsSecretPattern(decodedPath)) return null

  if (parsed.search) {
    const rawQuery = parsed.search.slice(1)
    for (const part of rawQuery.split('&')) {
      if (!part) continue
      const eq = part.indexOf('=')
      const rawKey = eq < 0 ? part : part.slice(0, eq)
      const rawVal = eq < 0 ? '' : part.slice(eq + 1)
      const decodedKey = safeDecodeStrict(rawKey)
      const decodedVal = safeDecodeStrict(rawVal)
      if (decodedKey === null || decodedVal === null) return null
      if (hasHiddenOrControlChars(decodedKey) || hasHiddenOrControlChars(decodedVal)) return null
      if (isSensitiveUrlParam(decodedKey)) return null
      if (
        containsSecretPattern(decodedVal) ||
        containsSecretPattern(`${decodedKey}=${decodedVal}`)
      ) {
        return null
      }
    }
  }

  if (containsSecretPattern(raw) || containsSecretPattern(parsed.href)) return null
  return parsed.href.length <= MAX_TARGET_CHARS ? parsed.href : null
}

function isSafePackageSpecifier(runner: 'npx' | 'uvx', pkg: string): boolean {
  if (pkg.length === 0 || pkg.length > MAX_ARG_CHARS) return false
  if (hasHiddenOrControlChars(pkg) || /\s/.test(pkg) || pkg.includes('..')) return false
  const matches = runner === 'npx' ? NPM_PACKAGE_RE.test(pkg) : PYPI_PACKAGE_RE.test(pkg)
  if (!matches) return false
  const bare = pkg.startsWith('@') ? pkg : pkg.split(/[@=]/, 1)[0]!.toLowerCase()
  return !FORBIDDEN_PACKAGE_NAMES.has(bare)
}

function isSafeTrailingArg(arg: string): boolean {
  if (arg.length === 0 || arg.length > MAX_ARG_CHARS) return false
  if (arg.trim() !== arg) return false
  if (hasHiddenOrControlChars(arg) || NON_ASCII_SPACE_RE.test(arg)) return false
  if (STDIO_METACHAR_RE.test(arg)) return false
  if (containsSecretPattern(arg)) return false
  if (RELATIVE_OR_LOCAL_PATH_RE.test(arg) || PATH_TRAVERSAL_RE.test(arg)) return false

  if (arg.startsWith('-')) {
    if (FORBIDDEN_SHORT_FLAGS.has(arg)) return false
    if (!arg.startsWith('--') && arg.length > 2) {
      // Reject combined or attached short flags like -c... / -e... / -H... / -u...
      if (FORBIDDEN_SHORT_FLAGS.has(arg.slice(0, 2))) return false
    }
    const eqIdx = arg.indexOf('=')
    const colonIdx = arg.indexOf(':')
    const splitIdx =
      eqIdx > 0 && colonIdx > 0 ? Math.min(eqIdx, colonIdx) : Math.max(eqIdx, colonIdx)
    const flagName = splitIdx > 0 ? arg.slice(0, splitIdx) : arg
    const flagVal = splitIdx > 0 ? arg.slice(splitIdx + 1) : ''
    if (isSensitiveParamOrFlag(flagName)) return false
    if (flagVal) {
      if (RELATIVE_OR_LOCAL_PATH_RE.test(flagVal) || PATH_TRAVERSAL_RE.test(flagVal)) return false
      if (flagVal.includes('://') && validateManualHttpUrl(flagVal) === null) return false
      if (containsSecretPattern(flagVal)) return false
    }
    return true
  }

  if (arg.includes('://') && !arg.includes('=')) {
    return validateManualHttpUrl(arg) !== null
  }

  const eqIdx = arg.indexOf('=')
  if (eqIdx > 0) {
    const left = arg.slice(0, eqIdx)
    const right = arg.slice(eqIdx + 1)
    if (isSensitiveParamOrFlag(left) || isDangerousEnvName(left)) return false
    if (RELATIVE_OR_LOCAL_PATH_RE.test(right) || PATH_TRAVERSAL_RE.test(right)) return false
    if (right.includes('://') && validateManualHttpUrl(right) === null) return false
    if (containsSecretPattern(right)) return false
    return true
  }
  if (arg.includes('://')) {
    return validateManualHttpUrl(arg) !== null
  }
  return true
}

function validateManualStdioTarget(spec: Record<string, unknown>): string | null {
  if (!hasOnlyKeys(spec, STDIO_SPEC_KEYS)) return null
  const { command, args, env } = spec
  if (command !== 'npx' && command !== 'uvx') return null
  if (!Array.isArray(args) || args.length === 0 || args.length > MAX_STDIO_ARGS) return null
  if (!args.every((arg): arg is string => typeof arg === 'string')) return null
  if (!checkMcpValues(env, 'env')) return null

  const preFlags = command === 'npx' ? NPX_PRE_FLAGS : UVX_PRE_FLAGS
  let index = 0
  while (index < args.length && preFlags.has(args[index]!)) {
    index += 1
  }
  if (index >= args.length) return null

  const pkg = args[index]!
  if (!isSafePackageSpecifier(command, pkg)) return null

  for (let i = index + 1; i < args.length; i += 1) {
    if (!isSafeTrailingArg(args[i]!)) return null
  }

  const rendered = JSON.stringify([command, ...args])
  if (rendered.length > MAX_TARGET_CHARS || hasHiddenOrControlChars(rendered)) return null
  return rendered
}

function isValidManualOrigin(raw: unknown): boolean {
  if (!isPlainObject(raw) || !hasOnlyKeys(raw, ORIGIN_KEYS)) return false
  const { path, agentId, app, entryName } = raw
  if (
    typeof path !== 'string' ||
    path.length === 0 ||
    path.length > MAX_ORIGIN_PATH_CHARS ||
    hasHiddenOrControlChars(path)
  ) {
    return false
  }
  if (agentId !== undefined && (!isAgentId(agentId) || harnessOf(agentId) === 'fake-agent')) {
    return false
  }
  if (
    app !== undefined &&
    (typeof app !== 'string' ||
      app.length === 0 ||
      app.length > MAX_ORIGIN_APP_CHARS ||
      hasHiddenOrControlChars(app))
  ) {
    return false
  }
  if (
    entryName !== undefined &&
    (typeof entryName !== 'string' ||
      entryName.length === 0 ||
      entryName.length > MAX_ORIGIN_ENTRY_CHARS ||
      hasHiddenOrControlChars(entryName))
  ) {
    return false
  }
  return true
}

/**
 * Returns a complete, unambiguous visible preview target for a manual MCP spec
 * (canonical credential-free HTTP(S) URL or JSON argv for standard npx/uvx packages),
 * or `null` when the spec is unsupported, unsafe, ambiguous, or carries secrets.
 */
export function manualMcpTarget(spec: McpSpec): string | null {
  if (!isPlainObject(spec)) return null
  if (spec.type === 'http') {
    if (!hasOnlyKeys(spec, HTTP_SPEC_KEYS)) return null
    if (spec.transport !== 'streamable-http' && spec.transport !== 'sse') return null
    if (!checkMcpValues(spec.headers, 'header')) return null
    return validateManualHttpUrl(spec.url)
  }
  if (spec.type === 'stdio') {
    return validateManualStdioTarget(spec)
  }
  return null
}

/**
 * Validates that `value` is a strictly shaped manual `MarketServer` (as produced by
 * `importedServer` for local single-choice all-agents manual MCP entries) and passes
 * `manualMcpTarget(spec)`.
 */
export function isManualMcpServer(value: unknown): value is MarketServer {
  if (!isPlainObject(value) || !hasOnlyKeys(value, SERVER_KEYS)) return false
  const { id, name, title, source, version, spec, agents, on, importedFrom } = value
  if (source !== 'manual') return false
  if (typeof id !== 'string' || !MANUAL_MCP_ID.test(id)) return false
  if (typeof name !== 'string' || !MARKET_NAME.test(name) || name === 'kettu') return false
  if (
    typeof title !== 'string' ||
    title.length === 0 ||
    title.length > MAX_TITLE_CHARS ||
    title.trim() !== title ||
    hasHiddenOrControlChars(title) ||
    containsSecretPattern(title)
  ) {
    return false
  }
  if (version !== null) return false
  if (agents !== 'all') return false
  if (typeof on !== 'boolean') return false
  if (importedFrom !== undefined) {
    if (!Array.isArray(importedFrom) || importedFrom.length > MAX_IMPORTED_FROM) return false
    if (!importedFrom.every(isValidManualOrigin)) return false
  }
  return manualMcpTarget(spec as McpSpec) !== null
}
