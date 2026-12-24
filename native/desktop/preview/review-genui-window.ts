// Pure constructor and strict result validator for the isolated Windows WebView2
// Tier-2 GenUI HTML/SVG/Canvas card window.
//
// Security boundaries:
// - Untrusted HTML is never interpolated into the parent HTML markup; it is assembled with
//   `@shared/genui`'s `buildGenUiSandboxedSrcDoc`, encoded via `safeInlineJson`, and assigned
//   to `<iframe sandbox="allow-scripts">` through `frame.srcdoc` at runtime.
// - The parent shell holds an independent 64-lowercase-hex `bridgeToken` inside a private
//   closure (never exposed to the child frame or `window`) and validates `event.source`,
//   opaque `event.origin === 'null'`, `channel`, and a separate 64-lowercase-hex child token.
// - Child `saveState` messages are cached only in memory; returning to GPUI requires an
//   explicit native-bar action or child `submit`/`dismiss`, and every returned result is
//   strictly validated against the one-time handle and card digest before calling AgentHost RPCs.

import { randomBytes } from 'node:crypto'
import {
  buildGenUiSandboxedSrcDoc,
  GENUI_FRAME_MAX_HTML_BYTES,
  GENUI_KEY_PATTERN,
  GENUI_LIMITS,
  GENUI_SANDBOX_CSP,
  validateGenUiHtml,
  validateGenUiState,
  wrapDecisionSandboxedHtml,
  type GenUiHostTheme,
  type GenUiState,
  type GenUiValue,
} from '@shared/genui'
import { safeInlineJson } from '@shared/sandbox-html-inject'
import { PreviewError } from './protocol'

export type GenUiWindowTheme = 'dark' | 'light'
export type GenUiWindowLocale = 'zh' | 'en'

export type GenUiWindowResult =
  | { kind: 'cancel' }
  | { kind: 'dismiss' }
  | { kind: 'save'; state: GenUiState }
  | {
      kind: 'submit'
      action: string
      label?: string
      summary?: string
      state: GenUiState
      payload?: GenUiState
    }

export interface BuildGenUiWindowInput {
  html: string
  state: GenUiState
  theme: GenUiWindowTheme
  locale: GenUiWindowLocale
  inline?: boolean
  readOnly?: boolean
}

export interface BuildDecisionPreviewWindowInput {
  html: string
  theme: GenUiWindowTheme
  locale: GenUiWindowLocale
}

export interface BuiltGenUiWindow {
  document: string
  bridgeToken: string
}

/** Maximum UTF-8 byte size for the WebView2 window bridge envelope JSON. */
export const GENUI_WINDOW_MAX_MESSAGE_BYTES = 128 * 1024

const UTF8_ENCODER = new TextEncoder()
const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype'])
const SUBMIT_ALLOWED_KEYS = new Set(['kind', 'action', 'label', 'summary', 'state', 'payload'])
const SAVE_ALLOWED_KEYS = new Set(['kind', 'state'])
const KIND_ONLY_KEYS = new Set(['kind'])

// Block NUL, C0/DEL control characters (except tab/LF/CR in state text), and lone surrogates.
// eslint-disable-next-line no-control-regex
const FORBIDDEN_STATE_TEXT_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u
// Single-line metadata (label/summary) rejects all control characters including newlines/tabs.
// eslint-disable-next-line no-control-regex
const FORBIDDEN_SINGLE_LINE_RE = /[\x00-\x1f\x7f\ud800-\udfff]/u

// Offline CSP for the trusted parent shell. Keeps `script-src`/`style-src`/`img-src`/`font-src`
// compatible with `about:srcdoc` CSP inheritance for `GENUI_SANDBOX_CSP` while blocking network,
// eval, forms, frames, media, objects, workers, and manifests.
const PARENT_WINDOW_CSP = `${GENUI_SANDBOX_CSP}; media-src 'none'; worker-src 'none'; manifest-src 'none'`

// Explicit feature-deny policy on the sandboxed child iframe.
const IFRAME_ALLOW_DENY_ALL = [
  "accelerometer 'none'",
  "autoplay 'none'",
  "bluetooth 'none'",
  "camera 'none'",
  "clipboard-read 'none'",
  "clipboard-write 'none'",
  "display-capture 'none'",
  "encrypted-media 'none'",
  "fullscreen 'none'",
  "geolocation 'none'",
  "gyroscope 'none'",
  "hid 'none'",
  "magnetometer 'none'",
  "microphone 'none'",
  "midi 'none'",
  "payment 'none'",
  "picture-in-picture 'none'",
  "publickey-credentials-get 'none'",
  "screen-wake-lock 'none'",
  "serial 'none'",
  "usb 'none'",
  "xr-spatial-tracking 'none'",
].join('; ')

// Semantic theme tokens copied verbatim from `native/desktop/assets/tokens.css` so both the
// parent shell and the sandboxed GenUI card match Kettu's light and dark themes.
const THEME_VARS: Readonly<Record<GenUiWindowTheme, Readonly<Record<string, string>>>> = {
  light: {
    '--bg-app': '#ffffff',
    '--bg-surface': '#ffffff',
    '--bg-subtle': '#f4f4f5',
    '--bg-code-block': '#f5f5f7',
    '--bg-hover': 'rgb(0 0 0 / 4%)',
    '--bg-raised': '#ffffff',
    '--border-default': 'rgb(0 0 0 / 10%)',
    '--border-subtle': 'rgb(0 0 0 / 6%)',
    '--border-strong': 'rgb(0 0 0 / 16%)',
    '--text-primary': '#383838',
    '--text-secondary': '#5c5c5c',
    '--text-tertiary': '#686868',
    '--focus': '#0060e2',
    '--primary-from': 'rgb(0 96 226 / 9%)',
    '--primary-hover-from': 'rgb(0 96 226 / 14%)',
    '--primary-foreground': '#0a59cc',
    '--success': '#2e7550',
    '--success-tint': '#eaf1ed',
    '--warning': '#936600',
    '--warning-tint': '#f9f6f0',
    '--danger': '#ac3b2d',
    '--danger-tint': '#faf3f2',
    '--danger-border': '#f0dcd9',
    '--attention': '#c2410c',
    '--attention-dot': '#fa5615',
    '--merged': '#6f4c8e',
    '--agent-teal': '#2f8f83',
  },
  dark: {
    '--bg-app': '#141416',
    '--bg-surface': '#212124',
    '--bg-subtle': '#2a2a2d',
    '--bg-code-block': '#1b1b1f',
    '--bg-hover': 'rgb(255 255 255 / 6%)',
    '--bg-raised': '#2a2a2d',
    '--border-default': 'rgb(255 255 255 / 12%)',
    '--border-subtle': 'rgb(255 255 255 / 8%)',
    '--border-strong': 'rgb(255 255 255 / 18%)',
    '--text-primary': '#d0d0d0',
    '--text-secondary': '#ababad',
    '--text-tertiary': '#98989b',
    '--focus': '#5b9aff',
    '--primary-from': 'rgb(91 154 255 / 16%)',
    '--primary-hover-from': 'rgb(91 154 255 / 23%)',
    '--primary-foreground': '#a3c6ff',
    '--success': '#6fbf8f',
    '--success-tint': '#1e2a2d',
    '--warning': '#d9b463',
    '--warning-tint': '#272b2d',
    '--danger': '#ea8a7d',
    '--danger-tint': '#28282f',
    '--danger-border': '#413539',
    '--attention': '#fb8a55',
    '--attention-dot': '#fa6e28',
    '--merged': '#b798d4',
    '--agent-teal': '#45a99a',
  },
}

interface ShellCopy {
  lang: string
  windowTitle: string
  previewWindowTitle: string
  frameTitle: string
  toolbarLabel: string
  hint: string
  readOnlyHint: string
  previewHint: string
  draftCached: string
  saveAndReturn: string
  cancel: string
  close: string
  bridgeUnavailable: string
  invalidCardMessage: string
  sendFailed: string
}

const SHELL_COPY: Readonly<Record<GenUiWindowLocale, ShellCopy>> = {
  zh: {
    lang: 'zh-CN',
    windowTitle: 'Kettu · 交互卡片',
    previewWindowTitle: 'Kettu · 方案预览',
    frameTitle: '隔离交互卡片',
    toolbarLabel: 'Kettu 卡片操作栏',
    hint: '在卡片中提交或关闭将直接回传给 Kettu，也可点击“保存并关闭”保存草稿。',
    readOnlyHint: '已结束卡片的只读离线视图。',
    previewHint: '只读离线预览窗口。',
    draftCached: '草稿已暂存，点击“保存并关闭”即可保存到会话。',
    saveAndReturn: '保存并关闭',
    cancel: '取消',
    close: '关闭',
    bridgeUnavailable: '未检测到 Kettu 原生桥接，此页面无法返回结果。',
    invalidCardMessage: '已拦截卡片发出的无效或超限数据。',
    sendFailed: '无法将结果返回 Kettu，请关闭窗口后重试。',
  },
  en: {
    lang: 'en',
    windowTitle: 'Kettu · Interactive Card',
    previewWindowTitle: 'Kettu · Option Preview',
    frameTitle: 'Isolated interactive card',
    toolbarLabel: 'Kettu card controls',
    hint: 'Submitting or dismissing in the card returns directly to Kettu, or click “Save & close” to save a draft.',
    readOnlyHint: 'Read-only offline view of this settled card.',
    previewHint: 'Read-only offline preview window.',
    draftCached: 'Draft cached. Click “Save & close” to save it to the session.',
    saveAndReturn: 'Save & close',
    cancel: 'Cancel',
    close: 'Close',
    bridgeUnavailable: 'Kettu native bridge is unavailable. This page cannot return results.',
    invalidCardMessage: 'Blocked invalid or oversized data from the interactive card.',
    sendFailed: 'Could not return the result to Kettu. Close this window and try again.',
  },
}

function utf8Bytes(text: string): number {
  return UTF8_ENCODER.encode(text).length
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function hasOnlyAllowedDataKeys(
  obj: Record<string, unknown>,
  allowed: ReadonlySet<string>,
): boolean {
  if (Object.getOwnPropertySymbols(obj).length > 0) return false
  const names = Object.getOwnPropertyNames(obj)
  for (const name of names) {
    if (FORBIDDEN_KEYS.has(name) || !allowed.has(name)) return false
    const desc = Object.getOwnPropertyDescriptor(obj, name)
    if (!desc || !desc.enumerable || !('value' in desc)) return false
  }
  return true
}

function parseStrictGenUiState(raw: unknown): GenUiState | null {
  if (!isPlainObject(raw)) return null
  if (Object.getOwnPropertySymbols(raw).length > 0) return null
  const names = Object.getOwnPropertyNames(raw)
  if (names.length > GENUI_LIMITS.maxStateKeys) return null

  const clean: GenUiState = {}
  for (const key of names) {
    if (FORBIDDEN_KEYS.has(key) || !GENUI_KEY_PATTERN.test(key)) return null
    const desc = Object.getOwnPropertyDescriptor(raw, key)
    if (!desc || !desc.enumerable || !('value' in desc)) return null
    const val = desc.value
    let normalized: GenUiValue
    if (val === null || typeof val === 'boolean') {
      normalized = val
    } else if (typeof val === 'number') {
      if (!Number.isFinite(val)) return null
      normalized = Object.is(val, -0) ? 0 : val
    } else if (typeof val === 'string') {
      if (val.length > GENUI_LIMITS.maxTextChars || FORBIDDEN_STATE_TEXT_RE.test(val)) {
        return null
      }
      normalized = val
    } else if (Array.isArray(val)) {
      if (val.length > GENUI_LIMITS.maxTableRows) return null
      const items: string[] = []
      for (let i = 0; i < val.length; i++) {
        if (!Object.hasOwn(val, i)) return null
        const item = val[i]
        if (
          typeof item !== 'string' ||
          item.length > GENUI_LIMITS.maxTextChars ||
          FORBIDDEN_STATE_TEXT_RE.test(item)
        ) {
          return null
        }
        items.push(item)
      }
      normalized = items
    } else {
      return null
    }
    Object.defineProperty(clean, key, {
      value: normalized,
      writable: true,
      enumerable: true,
      configurable: true,
    })
  }

  const checked = validateGenUiState(clean)
  if (!checked.ok) return null
  return checked.value
}

function parseOptionalSingleLine(raw: unknown, maxChars: number): string | undefined | null {
  if (raw === undefined) return undefined
  if (typeof raw !== 'string') return null
  if (raw.length > maxChars || FORBIDDEN_SINGLE_LINE_RE.test(raw)) return null
  const trimmed = raw.trim()
  if (trimmed.length === 0) return null
  return trimmed
}

function safeScriptJson(value: unknown): string {
  return safeInlineJson(value).replaceAll('&', '\\u0026')
}

function randomHex64(): string {
  return randomBytes(32).toString('hex')
}

function formatCssVars(vars: Readonly<Record<string, string>>): string {
  return Object.entries(vars)
    .map(([key, value]) => `  ${key}: ${value};`)
    .join('\n')
}

function buildParentScript(config: {
  inline?: boolean
  bridgeToken: string
  childToken: string | null
  srcDoc: string
  initialState: GenUiState
  readOnly: boolean
  copy: Pick<
    ShellCopy,
    'hint' | 'draftCached' | 'bridgeUnavailable' | 'invalidCardMessage' | 'sendFailed'
  >
}): string {
  const safeConfig = safeScriptJson(config)
  // Self-contained ES5-compatible IIFE: zero global writes, zero storage/URL/console/network access.
  return `(function () {
  'use strict';
  var CFG = ${safeConfig};
  var KEY_RE = /^[a-zA-Z_][a-zA-Z0-9_.-]{0,63}$/;
  var FORBIDDEN_STATE_RE = /[\\x00-\\x08\\x0b\\x0c\\x0e-\\x1f\\x7f\\ud800-\\udfff]/u;
  var FORBIDDEN_LINE_RE = /[\\x00-\\x1f\\x7f\\ud800-\\udfff]/u;
  var MAX_KEYS = ${GENUI_LIMITS.maxStateKeys};
  var MAX_STATE_BYTES = ${GENUI_LIMITS.maxStateBytes};
  var MAX_TEXT_CHARS = ${GENUI_LIMITS.maxTextChars};
  var MAX_ARRAY_ITEMS = ${GENUI_LIMITS.maxTableRows};
  var MAX_LABEL_CHARS = ${GENUI_LIMITS.maxLabelChars};
  var MAX_SUMMARY_CHARS = ${GENUI_LIMITS.maxSummaryChars};
  var MAX_MESSAGE_BYTES = ${GENUI_WINDOW_MAX_MESSAGE_BYTES};
  var encoder = typeof TextEncoder === 'function' ? new TextEncoder() : null;

  var layoutPending = false;
  var requestedHeight = 0;
  var postedHeight = 0;
  var frame = document.getElementById('card-frame');
  var statusEl = document.getElementById('shell-status');
  var saveBtn = document.getElementById('save-btn');
  var cancelBtn = document.getElementById('cancel-btn');
  var settled = false;

  function isForbiddenKey(key) {
    return key === '__proto__' || key === 'constructor' || key === 'prototype';
  }

  function isPlain(value) {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
    var proto = Object.getPrototypeOf(value);
    return proto === Object.prototype || proto === null;
  }

  function byteLength(text) {
    if (encoder) return encoder.encode(text).length;
    var bytes = 0;
    for (var i = 0; i < text.length; i++) {
      var code = text.charCodeAt(i);
      if (code < 0x80) bytes += 1;
      else if (code < 0x800) bytes += 2;
      else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    }
    return bytes;
  }

  function validateState(raw) {
    if (!isPlain(raw)) return null;
    if (typeof Object.getOwnPropertySymbols === 'function' && Object.getOwnPropertySymbols(raw).length > 0) {
      return null;
    }
    var keys = Object.getOwnPropertyNames(raw);
    if (keys.length > MAX_KEYS) return null;
    var out = {};
    for (var i = 0; i < keys.length; i++) {
      var k = keys[i];
      if (isForbiddenKey(k) || !KEY_RE.test(k)) return null;
      var desc = Object.getOwnPropertyDescriptor(raw, k);
      if (!desc || !desc.enumerable || !('value' in desc)) return null;
      var v = desc.value;
      var cleanVal;
      if (v === null || typeof v === 'boolean') {
        cleanVal = v;
      } else if (typeof v === 'number') {
        if (!Number.isFinite(v)) return null;
        cleanVal = Object.is(v, -0) ? 0 : v;
      } else if (typeof v === 'string') {
        if (v.length > MAX_TEXT_CHARS || FORBIDDEN_STATE_RE.test(v)) return null;
        cleanVal = v;
      } else if (Array.isArray(v)) {
        if (v.length > MAX_ARRAY_ITEMS) return null;
        var list = [];
        for (var j = 0; j < v.length; j++) {
          if (!Object.prototype.hasOwnProperty.call(v, j)) return null;
          var item = v[j];
          if (typeof item !== 'string' || item.length > MAX_TEXT_CHARS || FORBIDDEN_STATE_RE.test(item)) {
            return null;
          }
          list.push(item);
        }
        cleanVal = list;
      } else {
        return null;
      }
      Object.defineProperty(out, k, {
        value: cleanVal,
        writable: true,
        enumerable: true,
        configurable: true
      });
    }
    var serialized;
    try {
      serialized = JSON.stringify(out);
    } catch (_) {
      return null;
    }
    if (typeof serialized !== 'string' || byteLength(serialized) > MAX_STATE_BYTES) return null;
    return out;
  }

  function hasAllowedMsgKeys(obj, allowed) {
    if (typeof Object.getOwnPropertySymbols === 'function' && Object.getOwnPropertySymbols(obj).length > 0) {
      return false;
    }
    var keys = Object.getOwnPropertyNames(obj);
    for (var i = 0; i < keys.length; i++) {
      var k = keys[i];
      if (isForbiddenKey(k) || allowed.indexOf(k) === -1) return false;
      var desc = Object.getOwnPropertyDescriptor(obj, k);
      if (!desc || !desc.enumerable || !('value' in desc)) return false;
    }
    return true;
  }

  function parseOptionalLine(raw, maxChars) {
    if (raw === undefined) return { ok: true, value: undefined };
    if (typeof raw !== 'string') return { ok: false, value: undefined };
    if (raw.length > maxChars || FORBIDDEN_LINE_RE.test(raw)) return { ok: false, value: undefined };
    var trimmed = raw.trim();
    if (!trimmed) return { ok: true, value: undefined };
    return { ok: true, value: trimmed };
  }

  function setStatus(text, tone) {
    if (!statusEl) return;
    statusEl.textContent = text;
    statusEl.setAttribute('data-tone', tone || 'neutral');
  }

  function setControlsDisabled(disabled) {
    if (saveBtn) saveBtn.disabled = disabled;
    if (cancelBtn) cancelBtn.disabled = disabled;
  }

  function getNativeBridge() {
    try {
      var ch = window.chrome;
      var wv = ch && ch.webview;
      if (wv && typeof wv.postMessage === 'function') return wv;
    } catch (_) {}
    return null;
  }

  function postResult(data) {
    if (settled) return;
    var bridge = getNativeBridge();
    if (!bridge) {
      setStatus(CFG.copy.bridgeUnavailable, 'error');
      return;
    }
    var wire;
    try {
      wire = JSON.stringify({ token: CFG.bridgeToken, data: data });
    } catch (_) {
      setStatus(CFG.copy.invalidCardMessage, 'error');
      return;
    }
    if (typeof wire !== 'string' || byteLength(wire) > MAX_MESSAGE_BYTES) {
      setStatus(CFG.copy.invalidCardMessage, 'error');
      return;
    }
    try {
      settled = true;
      setControlsDisabled(true);
      bridge.postMessage(wire);
    } catch (_) {
      settled = false;
      setControlsDisabled(false);
      setStatus(CFG.copy.sendFailed, 'error');
    }
  }

  var latestDraft = validateState(CFG.initialState) || {};

  if (frame) {
    frame.srcdoc = CFG.srcDoc;
  }

  if (!getNativeBridge()) {
    setStatus(CFG.copy.bridgeUnavailable, 'error');
  } else {
    setStatus(CFG.copy.hint, 'neutral');
  }

  if (saveBtn && !CFG.readOnly) {
    saveBtn.addEventListener('click', function () {
      var safeDraft = validateState(latestDraft);
      if (!safeDraft) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      postResult({ kind: 'save', state: safeDraft });
    });
  }

  if (cancelBtn) {
    cancelBtn.addEventListener('click', function () {
      postResult({ kind: 'cancel' });
    });
  }

  window.addEventListener('message', function (event) {
    if (settled || CFG.readOnly || !CFG.childToken) return;
    if (!frame || !frame.contentWindow || event.source !== frame.contentWindow) return;
    if (event.origin !== 'null') return;
    var msg = event.data;
    if (!isPlain(msg)) return;
    if (msg.channel !== 'kettu-genui' || msg.token !== CFG.childToken) return;

    if (msg.type === 'resize') {
      if (!CFG.inline || !hasAllowedMsgKeys(msg, ['channel', 'token', 'type', 'height'])) return;
      if (typeof msg.height !== 'number' || !isFinite(msg.height)) return;
      requestedHeight = Math.max(${GENUI_LIMITS.minHeightPx}, Math.min(${GENUI_LIMITS.maxHeightPx}, Math.round(msg.height)));
      if (!layoutPending) {
        layoutPending = true;
        window.requestAnimationFrame(function () {
          layoutPending = false;
          var bridge = getNativeBridge();
          if (settled || !bridge) return;
          var height = requestedHeight + Math.min(128, document.getElementById('controls').offsetHeight);
          if (height === postedHeight) return;
          try {
            bridge.postMessage(JSON.stringify({ token: CFG.bridgeToken, data: { kind: 'resize', height: height } }));
            postedHeight = height;
          } catch (_) {
            setStatus(CFG.copy.sendFailed, 'error');
          }
        });
      }
      return;
    }

    if (msg.type === 'saveState') {
      if (!hasAllowedMsgKeys(msg, ['channel', 'token', 'type', 'state'])) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      var nextDraft = validateState(msg.state);
      if (!nextDraft) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      latestDraft = nextDraft;
      if (getNativeBridge()) {
        setStatus(CFG.copy.draftCached, 'draft');
      }
      return;
    }

    if (msg.type === 'dismiss') {
      if (!hasAllowedMsgKeys(msg, ['channel', 'token', 'type'])) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      postResult({ kind: 'dismiss' });
      return;
    }

    if (msg.type === 'submit') {
      if (!hasAllowedMsgKeys(msg, ['channel', 'token', 'type', 'action', 'label', 'summary', 'state', 'payload'])) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      var action = typeof msg.action === 'string' ? msg.action.trim() : '';
      if (!action || isForbiddenKey(action) || !KEY_RE.test(action)) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      var labelRes = parseOptionalLine(msg.label, MAX_LABEL_CHARS);
      var summaryRes = parseOptionalLine(msg.summary, MAX_SUMMARY_CHARS);
      if (!labelRes.ok || !summaryRes.ok) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      var nextState = msg.state === undefined ? validateState(latestDraft) : validateState(msg.state);
      if (!nextState) {
        setStatus(CFG.copy.invalidCardMessage, 'error');
        return;
      }
      var nextPayload;
      if (msg.payload !== undefined) {
        nextPayload = validateState(msg.payload);
        if (!nextPayload) {
          setStatus(CFG.copy.invalidCardMessage, 'error');
          return;
        }
      }
      var result = { kind: 'submit', action: action, state: nextState };
      if (labelRes.value !== undefined) result.label = labelRes.value;
      if (summaryRes.value !== undefined) result.summary = summaryRes.value;
      if (nextPayload !== undefined) result.payload = nextPayload;
      postResult(result);
    }
  });
})();`
}

function assembleShellDocument(params: {
  theme: GenUiWindowTheme
  copy: ShellCopy
  windowTitle: string
  hintText: string
  readOnly: boolean
  parentScript: string
}): string {
  const { theme, copy, windowTitle, hintText, readOnly, parentScript } = params
  const themeVars = THEME_VARS[theme]
  const actionButtons = readOnly
    ? `<button id="cancel-btn" class="btn btn-secondary" type="button">${copy.close}</button>`
    : `<button id="cancel-btn" class="btn btn-secondary" type="button">${copy.cancel}</button>
      <button id="save-btn" class="btn btn-primary" type="button">${copy.saveAndReturn}</button>`

  return `<!doctype html>
<html lang="${copy.lang}" data-theme="${theme}">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<meta name="referrer" content="no-referrer" />
<meta http-equiv="Content-Security-Policy" content="${PARENT_WINDOW_CSP}" />
<title>${windowTitle}</title>
<style>
:root {
  color-scheme: ${theme};
${formatCssVars(themeVars)}
}
*, *::before, *::after { box-sizing: border-box; }
html, body {
  margin: 0;
  padding: 0;
  width: 100%;
  height: 100%;
  overflow: hidden;
  background: var(--bg-app);
  color: var(--text-primary);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "Inter", "Microsoft YaHei UI", "PingFang SC", sans-serif;
  font-size: 13px;
  line-height: 1.45;
  -webkit-font-smoothing: antialiased;
}
.shell {
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  background: var(--bg-app);
}
.stage {
  flex: 1 1 auto;
  min-height: 0;
  width: 100%;
  display: flex;
  background: var(--bg-surface);
}
.frame {
  flex: 1 1 auto;
  width: 100%;
  height: 100%;
  border: 0;
  display: block;
  background: transparent;
}
.bar {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px 14px;
  flex-wrap: wrap;
  padding: 10px 14px;
  background: var(--bg-subtle);
  border-top: 1px solid var(--border-default);
}
.status {
  flex: 1 1 200px;
  min-width: 0;
  margin: 0;
  font-size: 12px;
  line-height: 1.4;
  color: var(--text-secondary);
}
.status[data-tone="draft"] {
  color: var(--attention);
}
.status[data-tone="error"] {
  color: var(--danger);
  background: var(--danger-tint);
  border: 1px solid var(--danger-border);
  border-radius: 6px;
  padding: 5px 9px;
}
.actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
  margin-left: auto;
}
.btn {
  appearance: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  height: 30px;
  padding: 0 12px;
  border-radius: 7px;
  font: inherit;
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  white-space: nowrap;
  transition: background-color 120ms ease, border-color 120ms ease, opacity 120ms ease;
}
.btn:focus-visible {
  outline: 2px solid var(--focus);
  outline-offset: 1px;
}
.btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
.btn-secondary {
  background: var(--bg-raised);
  color: var(--text-primary);
  border: 1px solid var(--border-default);
}
.btn-secondary:hover:not(:disabled) {
  background: var(--bg-hover);
  border-color: var(--border-strong);
}
.btn-primary {
  background: var(--primary-from);
  color: var(--primary-foreground);
  border: 1px solid transparent;
}
.btn-primary:hover:not(:disabled) {
  background: var(--primary-hover-from);
}
@media (max-width: 480px) {
  .bar { padding: 8px 10px; gap: 8px; }
  .actions { width: 100%; justify-content: flex-end; }
  .btn { height: 28px; padding: 0 10px; font-size: 12px; }
}
@media (prefers-reduced-motion: reduce) {
  .btn { transition: none; }
}
</style>
</head>
<body>
<div class="shell">
  <main class="stage">
    <iframe
      id="card-frame"
      class="frame"
      sandbox="allow-scripts"
      allow="${IFRAME_ALLOW_DENY_ALL}"
      referrerpolicy="no-referrer"
      title="${copy.frameTitle}"
    ></iframe>
  </main>
  <footer id="controls" class="bar" role="region" aria-label="${copy.toolbarLabel}">
    <p id="shell-status" class="status" role="status" aria-live="polite">${hintText}</p>
    <div class="actions">
      ${actionButtons}
    </div>
  </footer>
</div>
<script>
${parentScript}
</script>
</body>
</html>`
}

/**
 * Builds a self-contained offline parent shell document and independent 64-hex bridge token
 * for displaying a Tier-2 GenUI HTML/SVG/Canvas card in an isolated Windows WebView2 window.
 */
export function buildGenUiWindow(input: BuildGenUiWindowInput): BuiltGenUiWindow {
  if (!isPlainObject(input)) {
    throw new PreviewError('invalid_request')
  }
  const { html, state, theme, locale, readOnly } = input
  if (theme !== 'dark' && theme !== 'light') {
    throw new PreviewError('invalid_request')
  }
  if (locale !== 'zh' && locale !== 'en') {
    throw new PreviewError('invalid_request')
  }
  if (readOnly !== undefined && typeof readOnly !== 'boolean') {
    throw new PreviewError('invalid_request')
  }
  const isReadOnly = readOnly === true

  const checkedHtml = validateGenUiHtml(html)
  if (!checkedHtml.ok) {
    throw new PreviewError('invalid_request')
  }

  const cleanState = parseStrictGenUiState(state)
  if (!cleanState) {
    throw new PreviewError('invalid_request')
  }

  const bridgeToken = randomHex64()
  let childToken = randomHex64()
  while (childToken === bridgeToken) {
    childToken = randomHex64()
  }

  const themeVars = THEME_VARS[theme]
  const hostTheme: GenUiHostTheme = {
    mode: theme,
    vars: { ...themeVars },
  }

  const childSrcDoc = buildGenUiSandboxedSrcDoc(
    checkedHtml.value,
    childToken,
    cleanState,
    isReadOnly,
    hostTheme,
  )
  if (utf8Bytes(childSrcDoc) > GENUI_FRAME_MAX_HTML_BYTES) {
    throw new PreviewError('invalid_request')
  }

  const copy = SHELL_COPY[locale]
  const hintText = isReadOnly ? copy.readOnlyHint : copy.hint
  const parentScript = buildParentScript({
    bridgeToken,
    childToken: isReadOnly ? null : childToken,
    inline: input.inline === true,
    srcDoc: childSrcDoc,
    initialState: cleanState,
    readOnly: isReadOnly,
    copy: {
      hint: hintText,
      draftCached: copy.draftCached,
      bridgeUnavailable: copy.bridgeUnavailable,
      invalidCardMessage: copy.invalidCardMessage,
      sendFailed: copy.sendFailed,
    },
  })

  const document = assembleShellDocument({
    theme,
    copy,
    windowTitle: copy.windowTitle,
    hintText,
    readOnly: isReadOnly,
    parentScript,
  })

  return { document, bridgeToken }
}

/**
 * Builds a pure read-only offline parent shell document for previewing a `request_decision`
 * HTML option via `@shared/genui`'s `wrapDecisionSandboxedHtml`, with no interactive GenUI
 * postback controls.
 */
export function buildDecisionPreviewWindow(
  input: BuildDecisionPreviewWindowInput,
): BuiltGenUiWindow {
  if (!isPlainObject(input)) {
    throw new PreviewError('invalid_request')
  }
  const { html, theme, locale } = input
  if (theme !== 'dark' && theme !== 'light') {
    throw new PreviewError('invalid_request')
  }
  if (locale !== 'zh' && locale !== 'en') {
    throw new PreviewError('invalid_request')
  }

  const checkedHtml = validateGenUiHtml(html)
  if (!checkedHtml.ok) {
    throw new PreviewError('invalid_request')
  }

  const childSrcDoc = wrapDecisionSandboxedHtml(checkedHtml.value)
  if (utf8Bytes(childSrcDoc) > GENUI_FRAME_MAX_HTML_BYTES) {
    throw new PreviewError('invalid_request')
  }

  const bridgeToken = randomHex64()
  const copy = SHELL_COPY[locale]
  const parentScript = buildParentScript({
    bridgeToken,
    childToken: null,
    srcDoc: childSrcDoc,
    initialState: {},
    readOnly: true,
    copy: {
      hint: copy.previewHint,
      draftCached: copy.previewHint,
      bridgeUnavailable: copy.bridgeUnavailable,
      invalidCardMessage: copy.invalidCardMessage,
      sendFailed: copy.sendFailed,
    },
  })

  const document = assembleShellDocument({
    theme,
    copy,
    windowTitle: copy.previewWindowTitle,
    hintText: copy.previewHint,
    readOnly: true,
    parentScript,
  })

  return { document, bridgeToken }
}

/**
 * Strictly validates and normalizes an untrusted result object returned by the isolated
 * GenUI WebView2 window before AgentHost dispatch.
 * Never throws; returns `null` for any malformed, oversized, or dangerous payload.
 */
export function parseGenUiWindowResult(raw: unknown): GenUiWindowResult | null {
  try {
    if (!isPlainObject(raw)) return null
    const kindDesc = Object.getOwnPropertyDescriptor(raw, 'kind')
    if (!kindDesc || !kindDesc.enumerable || !('value' in kindDesc)) return null
    const kind = kindDesc.value

    if (kind === 'cancel' || kind === 'dismiss') {
      if (!hasOnlyAllowedDataKeys(raw, KIND_ONLY_KEYS)) return null
      return { kind }
    }

    if (kind === 'save') {
      if (!hasOnlyAllowedDataKeys(raw, SAVE_ALLOWED_KEYS)) return null
      const stateDesc = Object.getOwnPropertyDescriptor(raw, 'state')
      if (!stateDesc || !stateDesc.enumerable || !('value' in stateDesc)) return null
      const state = parseStrictGenUiState(stateDesc.value)
      if (!state) return null
      const result: GenUiWindowResult = { kind: 'save', state }
      if (utf8Bytes(JSON.stringify(result)) > GENUI_WINDOW_MAX_MESSAGE_BYTES) return null
      return result
    }

    if (kind === 'submit') {
      if (!hasOnlyAllowedDataKeys(raw, SUBMIT_ALLOWED_KEYS)) return null
      const actionDesc = Object.getOwnPropertyDescriptor(raw, 'action')
      if (!actionDesc || !actionDesc.enumerable || !('value' in actionDesc)) return null
      const action = actionDesc.value
      if (
        typeof action !== 'string' ||
        FORBIDDEN_KEYS.has(action) ||
        !GENUI_KEY_PATTERN.test(action)
      ) {
        return null
      }

      const stateDesc = Object.getOwnPropertyDescriptor(raw, 'state')
      if (!stateDesc || !stateDesc.enumerable || !('value' in stateDesc)) return null
      const state = parseStrictGenUiState(stateDesc.value)
      if (!state) return null

      const labelDesc = Object.getOwnPropertyDescriptor(raw, 'label')
      const label = parseOptionalSingleLine(labelDesc?.value, GENUI_LIMITS.maxLabelChars)
      if (label === null) return null

      const summaryDesc = Object.getOwnPropertyDescriptor(raw, 'summary')
      const summary = parseOptionalSingleLine(summaryDesc?.value, GENUI_LIMITS.maxSummaryChars)
      if (summary === null) return null

      const payloadDesc = Object.getOwnPropertyDescriptor(raw, 'payload')
      let payload: GenUiState | undefined
      if (payloadDesc !== undefined && payloadDesc.value !== undefined) {
        const checkedPayload = parseStrictGenUiState(payloadDesc.value)
        if (!checkedPayload) return null
        payload = checkedPayload
      }

      const result: GenUiWindowResult = {
        kind: 'submit',
        action,
        ...(label !== undefined ? { label } : {}),
        ...(summary !== undefined ? { summary } : {}),
        state,
        ...(payload !== undefined ? { payload } : {}),
      }
      if (utf8Bytes(JSON.stringify(result)) > GENUI_WINDOW_MAX_MESSAGE_BYTES) return null
      return result
    }

    return null
  } catch {
    return null
  }
}
