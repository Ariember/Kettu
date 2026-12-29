// Evaluated in the top document. A node handle is valid only for the current
// snapshot and only while its owner document is still in the same frame.
function perform(origin, key, method, id, invoke, wait) {
  if (location.origin !== origin) return { failure: 'not_allowed' }
  const node = id ? globalThis[key]?.get(id) : globalThis
  const view = id ? node?.ownerDocument.defaultView : globalThis
  if (!node || !view || (id && (!node.isConnected || view.document !== node.ownerDocument)))
    return { failure: 'stale_ref' }

  switch (method) {
    case 'DOM.resolveNode':
      return { object: { objectId: 'node:' + id, type: 'object', subtype: 'node' } }
    case 'DOM.describeNode':
      return { node: { backendNodeId: id, nodeName: node.nodeName, localName: node.localName } }
    case 'DOM.focus':
      if (typeof node.focus !== 'function' || node.disabled) return { failure: 'invalid' }
      node.focus()
      if (node.getRootNode().activeElement !== node) return { failure: 'invalid' }
      return {}
    case 'DOM.scrollIntoViewIfNeeded': {
      for (let element = node; element; element = element.ownerDocument.defaultView.frameElement) {
        const box = element.getBoundingClientRect()
        const frame = element.ownerDocument.defaultView
        const outside =
          box.left < 0 ||
          box.top < 0 ||
          box.right > frame.innerWidth ||
          box.bottom > frame.innerHeight
        // A viewport hit may still be clipped by a nested scrolling container.
        element.scrollIntoView({
          block: outside ? 'center' : 'nearest',
          inline: 'nearest',
          behavior: 'instant',
        })
      }
      return {}
    }
  }

  const exception = (error) => ({
    exceptionDetails: { exception: { description: String(error).slice(0, 1000) } },
  })
  const result = (value) => {
    if (value === undefined) return { result: { type: 'undefined' } }
    if (value === null) return { result: { type: 'object', subtype: 'null', value: null } }
    try {
      return { result: { type: typeof value, value: JSON.parse(JSON.stringify(value)) } }
    } catch {
      return exception('The function did not return a JSON value.')
    }
  }
  try {
    const value = invoke(node, view, view.document)
    if (!wait || !value || typeof value.then !== 'function') return result(value)
    // Servo returns JSON, never a Promise handle. Retain one cell at most.
    // A late settlement writes only its original cell, never a newer request.
    const cell = { ready: false }
    Object.defineProperty(globalThis, key + '_task', { configurable: true, value: cell })
    Promise.resolve(value)
      .then(result, exception)
      .then((answer) => {
        cell.value = answer
        cell.ready = true
      })
    return { pending: true }
  } catch (error) {
    return exception(error)
  }
}
