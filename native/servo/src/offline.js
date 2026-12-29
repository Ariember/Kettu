// Servo installs this user script when each document's head is created.
// Resource interception and the native delegates enforce policy independently.
;(() => {
  'use strict'
  const define = Object.defineProperty
  const lock = (target, key, value) => {
    if (target && Object.getOwnPropertyDescriptor(target, key)?.configurable !== false) {
      define(target, key, { value, configurable: false, writable: false })
    }
  }
  for (const name of [
    'WebSocket',
    'WebTransport',
    'EventSource',
    'RTCPeerConnection',
    'RTCDataChannel',
    'RTCSessionDescription',
    'RTCIceCandidate',
    'RTCRtpSender',
    'RTCRtpReceiver',
    'RTCRtpTransceiver',
    'RTCPeerConnectionIceEvent',
    'RTCDataChannelEvent',
    'Worker',
    'SharedWorker',
    'ServiceWorkerContainer',
    'showOpenFilePicker',
    'showSaveFilePicker',
    'showDirectoryPicker',
    'FileSystemFileHandle',
    'FileSystemDirectoryHandle',
    'FileSystemWritableFileStream',
  ])
    lock(globalThis, name)
  for (const name of [
    'sendBeacon',
    'mediaDevices',
    'usb',
    'hid',
    'serial',
    'bluetooth',
    'geolocation',
    'credentials',
    'serviceWorker',
    'share',
    'clipboard',
  ]) {
    lock(Navigator.prototype, name)
    lock(navigator, name)
  }
  const proto = HTMLInputElement.prototype
  const originalPicker = proto.showPicker
  lock(proto, 'showPicker', function (...args) {
    if (this.type === 'file') throw new DOMException('File access is disabled', 'NotAllowedError')
    return originalPicker?.apply(this, args)
  })
  if (self !== top || location.href !== '__KETTU_SHELL__') return

  // Only a wake-up crosses the dialog API. The embedder reads the bounded queue
  // from the top-level realm, never from the frame that signalled the wake-up.
  const signal = globalThis.confirm.bind(globalThis)
  const events = new EventTarget()
  let pending = []
  let size = 0
  lock(
    globalThis,
    'kettuHost',
    Object.freeze({
      postMessage(wire) {
        if (
          typeof wire !== 'string' ||
          wire.length > 2 * 1024 * 1024 ||
          pending.length >= 512 ||
          size + wire.length > 4 * 1024 * 1024
        ) {
          signal('kettu:overflow')
          throw new RangeError('Invalid message or full queue')
        }
        size += wire.length
        if (pending.push(wire) === 1) signal('kettu:read')
      },
      addEventListener: events.addEventListener.bind(events),
      removeEventListener: events.removeEventListener.bind(events),
      take() {
        const messages = pending
        pending = []
        size = 0
        return messages
      },
      deliver(data) {
        events.dispatchEvent(new MessageEvent('message', { data }))
        return true
      },
    }),
  )
})()
