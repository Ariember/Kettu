// What only the network modules may import, since each takes a proxy without knowing the settings.
const PROXY_PARTS = new Set(['proxyFetch', 'createProxyAgent', 'resolveProxyForUrl'])
const NETWORK_GLOBALS = new Set(['fetch', 'WebSocket', 'EventSource', 'XMLHttpRequest'])
const HTTP_MODULES = new Set(['node:http', 'node:https', 'node:http2', 'http', 'https', 'http2'])
const HTTP_CALLS = new Set(['request', 'get', 'connect'])

/** @type {import('eslint').Rule.RuleModule} */
const oneWayOut = {
  meta: {
    type: 'problem',
    schema: [],
    messages: {
      past: '{{ name }} goes out past the proxy. Take a fetch from HostNetwork in src/agent-host/network.ts, hostFetch, or proxiedFetch in the daemon.',
    },
  },
  create(context) {
    /** @param {any} node @param {string} name */
    const report = (node, name) => context.report({ node, messageId: 'past', data: { name } })
    /** @param {any} node */
    const inType = (node) => /^TS(?:TypeQuery|QualifiedName)$/.test(node.parent?.type ?? '')
    /** The names this file has for Node's http modules. @type {Set<string>} */
    const clients = new Set()
    return {
      /** @param {any} node */
      ImportDeclaration(node) {
        if (node.importKind === 'type') return
        const from = String(node.source.value)
        if (from === 'undici') report(node, from)
        for (const part of node.specifiers) {
          if (part.importKind === 'type') continue
          const name = part.type === 'ImportSpecifier' ? part.imported.name : null
          if (HTTP_MODULES.has(from)) {
            if (name === null || name === 'default') clients.add(part.local.name)
            else if (HTTP_CALLS.has(name)) report(part, name)
          } else if (name !== null && PROXY_PARTS.has(name)) report(part, name)
          else if (from === 'ws' && (name === null || name === 'WebSocket')) {
            for (const variable of context.sourceCode.getDeclaredVariables(part)) {
              for (const { identifier } of variable.references) {
                const { parent } = /** @type {any} */ (identifier)
                if (parent.type === 'NewExpression' && parent.callee === identifier) {
                  report(parent, 'WebSocket')
                }
              }
            }
          }
        }
      },
      /** @param {any} node */
      MemberExpression(node) {
        if (inType(node) || node.object.type !== 'Identifier') return
        const name = node.computed ? node.property.value : node.property.name
        const { name: object } = node.object
        if (clients.has(object) && HTTP_CALLS.has(name)) report(node, `${object}.${name}`)
        if ((object === 'globalThis' || object === 'global') && NETWORK_GLOBALS.has(name)) {
          report(node, name)
        }
      },
      'Program:exit'() {
        // Names no scope of the file declares are globals.
        const { globalScope } = context.sourceCode.scopeManager ?? {}
        const uses = [
          ...(globalScope?.through ?? []),
          ...(globalScope?.variables ?? [])
            .filter((variable) => variable.defs.length === 0)
            .flatMap((variable) => variable.references),
        ]
        for (const identifier of new Set(uses.map((use) => use.identifier))) {
          const { name } = /** @type {any} */ (identifier)
          if (NETWORK_GLOBALS.has(name) && !inType(identifier)) report(identifier, name)
        }
      },
    }
  },
}

export default { rules: { 'one-way-out': oneWayOut } }
