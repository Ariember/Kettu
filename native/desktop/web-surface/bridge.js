;(() => {
  const listeners = new Set()
  const port = globalThis.webkit.messageHandlers.kettu
  const webview = Object.freeze({
    postMessage: (wire) => port.postMessage(String(wire)),
    addEventListener: (name, fn) => {
      if (name === 'message') listeners.add(fn)
    },
    removeEventListener: (name, fn) => {
      if (name === 'message') listeners.delete(fn)
    },
  })
  const chrome = globalThis.chrome || (globalThis.chrome = {})
  Object.defineProperty(chrome, 'webview', { value: webview })
  Object.defineProperty(window, '__kettuTell', {
    value: (wire) => {
      // Match WebView2's PostWebMessageAsJson event data.
      const data = JSON.parse(wire)
      for (const listener of listeners) listener({ data })
    },
  })
})()
