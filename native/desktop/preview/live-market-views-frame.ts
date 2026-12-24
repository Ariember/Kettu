// Trusted parent-shell + sandboxed inner document builder for custom plugin HTML views
// running inside GPUI's isolated Windows WebView2 window.
//
// Security boundaries:
// - Mirrors upstream `plugin-frame/document.ts`, `plugin-frame/runtime.ts`, and
//   `plugin-frame/connect.ts` without Electron.
// - The plugin's HTML is never interpolated raw into the parent shell: it is packaged with
//   `PLUGIN_FRAME_CSP` + Kettu's `window.kettu` runtime, encoded via `safeInlineJson`, and
//   assigned to `<iframe sandbox="allow-scripts">` via `frame.srcdoc` at runtime.
// - The parent shell renders Kettu's own attribution/control bar above the iframe, authenticates
//   every message with the native WebView2 host using an independent 64-lowercase-hex
//   `bridgeToken` kept inside a private closure, enforces upstream rate limits (`Bucket`) and
//   5s ping heartbeats, and passes `clicked` only when user activation is genuine.
import { randomBytes } from 'node:crypto'
import { PLUGIN_FRAME_CSP, PLUGIN_FRAME_LIMITS } from '@shared/plugin-frame/policy'
import {
  FRAME_PORT,
  FRAME_READY,
  type FrameTheme,
  type PluginFrameConfig,
} from '@shared/plugin-frame/protocol'
import type { PluginViewParams } from '@shared/plugin-views'
import { safeInlineJson } from '@shared/sandbox-html-inject'
import { PreviewError } from './protocol'

export type PluginFrameThemeMode = 'light' | 'dark'

export interface BuildPluginFrameWindowInput {
  html: string
  pluginTitle: string
  viewTitle: string
  view: string
  params: PluginViewParams
  locale: string
  theme: PluginFrameThemeMode
  fit?: boolean
}

export interface BuiltPluginFrameWindow {
  frameId: string
  bridgeToken: string
  document: string
}

/**
 * Max parent+inner document UTF-8 bytes streamed to the isolated WebView2 window via
 * `WebResourceRequested`. Raw plugin HTML is still strictly capped at `PLUGIN_FRAME_LIMITS.html`
 * (8 MiB); the extra headroom absorbs `safeInlineJson` escaping on large HTML pages.
 */
export const PLUGIN_FRAME_WINDOW_MAX_BYTES = 12 * 1024 * 1024

const UTF8_ENCODER = new TextEncoder()

// Semantic CSS custom properties mirrored from `native/desktop/assets/tokens.css`.
export const PLUGIN_FRAME_THEME_TOKENS: Readonly<
  Record<PluginFrameThemeMode, Readonly<Record<string, string>>>
> = {
  light: {
    '--bg-app': '#ffffff',
    '--bg-sidebar': '#f8f8f8',
    '--bg-surface': '#ffffff',
    '--bg-subtle': '#f4f4f5',
    '--bg-code-block': '#f5f5f7',
    '--bg-hover': 'rgb(0 0 0 / 4%)',
    '--bg-selected': 'rgb(0 0 0 / 6%)',
    '--bg-raised': '#ffffff',
    '--border-default': 'rgb(0 0 0 / 10%)',
    '--border-subtle': 'rgb(0 0 0 / 6%)',
    '--border-strong': 'rgb(0 0 0 / 16%)',
    '--text-primary': '#383838',
    '--text-secondary': '#5c5c5c',
    '--text-tertiary': '#686868',
    '--text-placeholder': '#686868',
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
    '--series-1': '#2f6bff',
    '--series-2': '#8b5cf6',
    '--series-3': '#14b8a6',
    '--series-4': '#f59e0b',
    '--series-5': '#ec4899',
    '--series-6': '#64748b',
    '--font-sans': 'Inter, system-ui, -apple-system, sans-serif',
    '--font-mono': '"JetBrains Mono", ui-monospace, monospace',
    '--radius-sm': '6px',
    '--radius-md': '8px',
    '--radius-lg': '12px',
    '--ui-scale': '1',
  },
  dark: {
    '--bg-app': '#141416',
    '--bg-sidebar': '#18181b',
    '--bg-surface': '#212124',
    '--bg-subtle': '#2a2a2d',
    '--bg-code-block': '#1b1b1f',
    '--bg-hover': 'rgb(255 255 255 / 6%)',
    '--bg-selected': 'rgb(255 255 255 / 10%)',
    '--bg-raised': '#2a2a2d',
    '--border-default': 'rgb(255 255 255 / 12%)',
    '--border-subtle': 'rgb(255 255 255 / 8%)',
    '--border-strong': 'rgb(255 255 255 / 18%)',
    '--text-primary': '#d0d0d0',
    '--text-secondary': '#ababad',
    '--text-tertiary': '#98989b',
    '--text-placeholder': '#98989b',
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
    '--series-1': '#2f6bff',
    '--series-2': '#8b5cf6',
    '--series-3': '#14b8a6',
    '--series-4': '#f59e0b',
    '--series-5': '#ec4899',
    '--series-6': '#64748b',
    '--font-sans': 'Inter, system-ui, -apple-system, sans-serif',
    '--font-mono': '"JetBrains Mono", ui-monospace, monospace',
    '--radius-sm': '6px',
    '--radius-md': '8px',
    '--radius-lg': '12px',
    '--ui-scale': '1',
  },
}

export function frameThemeFor(mode: PluginFrameThemeMode): FrameTheme {
  return {
    mode,
    tokens: { ...PLUGIN_FRAME_THEME_TOKENS[mode] },
  }
}

const PARENT_SHELL_CSP = [
  "default-src 'none'",
  // srcdoc inherits this policy as well as PLUGIN_FRAME_CSP. Bundled data scripts
  // must be allowed by both policies. Network scripts remain blocked.
  "script-src 'unsafe-inline' data:",
  "style-src 'unsafe-inline'",
  'img-src data: blob:',
  'font-src data:',
  'media-src data: blob:',
  "connect-src 'none'",
  "worker-src 'none'",
  "object-src 'none'",
  "manifest-src 'none'",
  "form-action 'none'",
  "base-uri 'none'",
].join('; ')

const IFRAME_ALLOW_POLICY = [
  "focus-without-user-activation 'none'",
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

const INNER_BASE_CSS = [
  ':where(html){background:var(--bg-surface);color:var(--text-primary);',
  'font:calc(13px*var(--ui-scale,1))/1.5 var(--font-sans,system-ui),system-ui,sans-serif}',
  ':where(body){margin:0}',
  ':where(button,input,select,textarea){font:inherit;color:inherit}',
  ':where(code,pre,kbd){font-family:var(--font-mono,ui-monospace),monospace}',
  ':where(a){color:var(--primary-foreground)}',
].join('')

function escapeHtml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;')
}

/**
 * Mirrors upstream `plugin-frame/runtime.ts`: exposes frozen `window.kettu` and locks down
 * DOM/network escape hatches before any plugin script executes.
 */
function buildInnerRuntimeScript(config: PluginFrameConfig): string {
  const cfg = safeInlineJson(config)
  const ready = safeInlineJson(FRAME_READY)
  const portMsg = safeInlineJson(FRAME_PORT)
  const maxMsg = PLUGIN_FRAME_LIMITS.message
  const maxLog = PLUGIN_FRAME_LIMITS.logChars
  return `(function(config){
'use strict';
var KEPT=100;
var TAKEN=/^(?:webkit|moz)?RTC|^WebTransport|^XSLTProcessor$|^documentPictureInPicture$/;
var REWRITES=/^stream.*html|^open$/i;
var REFUSED=['srcdoc','<!entity','<!attlist'];
(function closeDoors(){
  function take(from,names){
    if(!from)return;
    var keys=Object.getOwnPropertyNames(from);
    for(var i=0;i<keys.length;i++){
      if(names.test(keys[i])){try{delete from[keys[i]];}catch(_){}}
    }
  }
  take(window,TAKEN);
  take(Element.prototype,REWRITES);
  take(ShadowRoot.prototype,REWRITES);
  take(Document.prototype,REWRITES);
  var tt=window.trustedTypes;
  var apply=Reflect.apply;
  var idxOf=String.prototype.indexOf;
  var toLow=String.prototype.toLowerCase;
  function holds(text,word){return apply(idxOf,apply(toLow,String(text),[]),[word])>=0;}
  if(tt&&typeof tt.createPolicy==='function'){
    try{
      tt.createPolicy('default',{
        createHTML:function(text,_t,sink){
          if(holds(sink,'srcdoc')||holds(sink,'document write'))return null;
          for(var i=0;i<REFUSED.length;i++)if(holds(text,REFUSED[i]))return null;
          return text;
        },
        createScript:function(text,_t,sink){return holds(sink,'location')?null:text;},
        createScriptURL:function(url){return url;}
      });
    }catch(_){}
  }
  try{Object.defineProperty(window,'trustedTypes',{value:undefined});}catch(_){}
})();
var parse=JSON.parse,stringify=JSON.stringify,apply=Reflect.apply;
var portPost=MessagePort.prototype.postMessage;
var stopImm=Event.prototype.stopImmediatePropagation;
var setOnMsg=Object.getOwnPropertyDescriptor(MessagePort.prototype,'onmessage').set;
var getData=Object.getOwnPropertyDescriptor(MessageEvent.prototype,'data').get;
var getPorts=Object.getOwnPropertyDescriptor(MessageEvent.prototype,'ports').get;
var getSource=Object.getOwnPropertyDescriptor(MessageEvent.prototype,'source').get;
var host=window.parent;
var root=document.documentElement;
var post=null,unsent=[];
function say(said){if(post)post(said);else if(unsent.length<KEPT)unsent.push(said);}
var listeners={message:new Set(),theme:new Set(),locale:new Set()};
var waiting=[];
function tell(those,val){
  var arr=Array.from(those);
  for(var i=0;i<arr.length;i++){
    try{arr[i](val);}catch(err){setTimeout(function(e){Promise.reject(e);},0,err);}
  }
}
function on(those,fn){
  if(typeof fn!=='function')throw new TypeError('The listener must be a function');
  those.add(fn);
  return function(){those.delete(fn);};
}
var theme=config.theme,locale=config.locale;
var params=Object.freeze(Object.assign({},config.params));
var named=[];
function dress(){
  root.lang=locale;
  root.dataset.theme=theme.mode;
  root.style.colorScheme=theme.mode;
  for(var i=0;i<named.length;i++){
    if(!(named[i] in theme.tokens))root.style.removeProperty(named[i]);
  }
  named=Object.keys(theme.tokens);
  for(var j=0;j<named.length;j++){root.style.setProperty(named[j],theme.tokens[named[j]]);}
}
dress();
var kettu=Object.freeze({
  view:config.view,
  params:params,
  get theme(){return theme;},
  get locale(){return locale;},
  postMessage:function(message){
    var json=stringify(message);
    if(json===undefined)throw new TypeError('A message is JSON: it cannot be undefined');
    if(json.length>${maxMsg})throw new RangeError('A message is at most 1 MB');
    say({t:'message',json:json});
  },
  onMessage:function(fn){
    var off=on(listeners.message,fn);
    var kept=waiting.splice(0);
    if(kept.length>0)queueMicrotask(function(){for(var i=0;i<kept.length;i++)tell(listeners.message,kept[i]);});
    return off;
  },
  onTheme:function(fn){return on(listeners.theme,fn);},
  onLocale:function(fn){return on(listeners.locale,fn);}
});
Object.defineProperty(window,'kettu',{value:kettu,enumerable:true});
function receive(event){
  var told=apply(getData,event,[]);
  if(!told||typeof told!=='object')return;
  if(told.t==='ping')return say({t:'pong'});
  if(told.t==='theme'){theme=told.theme;dress();return tell(listeners.theme,theme);}
  if(told.t==='locale'){locale=told.locale;dress();return tell(listeners.locale,locale);}
  if(told.t==='message'){
    var msg=parse(told.json);
    if(listeners.message.size>0)return tell(listeners.message,msg);
    if(waiting.length<KEPT)waiting.push(msg);
  }
}
function take(event){
  if(post||apply(getSource,event,[])!==host)return;
  var d=apply(getData,event,[]);
  if(!d||d.t!==${portMsg})return;
  apply(stopImm,event,[]);
  var ports=apply(getPorts,event,[]);
  var port=ports&&ports[0];
  if(!port)return;
  post=function(said){apply(portPost,port,[said]);};
  apply(setOnMsg,port,[receive]);
  var pending=unsent.splice(0);
  for(var i=0;i<pending.length;i++)post(pending[i]);
}
window.addEventListener('message',take,true);
host.postMessage({t:${ready}},'*');
window.addEventListener('pointerdown',function(ev){if(ev.isTrusted)say({t:'pressed'});},true);
window.addEventListener('pagehide',function(ev){if(ev.isTrusted)say({t:'left'});},true);
window.addEventListener('error',function(ev){
  if(ev.message)say({t:'log',text:String(ev.message+' (line '+ev.lineno+')').slice(0,${maxLog})});
});
window.addEventListener('unhandledrejection',function(ev){
  var r=ev.reason;
  say({t:'log',text:String((r&&r.message!==undefined)?r.message:r).slice(0,${maxLog})});
});
var blocked='';
document.addEventListener('securitypolicyviolation',function(ev){
  var what=ev.blockedURI||ev.sourceFile||'something inline';
  var txt='Blocked by the page\\x27s policy: '+what+' ('+ev.effectiveDirective+')';
  if(txt!==blocked){blocked=txt;say({t:'log',text:txt.slice(0,${maxLog})});}
});
window.addEventListener('click',function(ev){
  if(ev.defaultPrevented)return;
  var target=ev.target instanceof Element?ev.target:null;
  var link=target&&target.closest('a[href]');
  if(link&&!String(link.getAttribute('href')||'').startsWith('#'))ev.preventDefault();
  var btn=target&&target.closest('button,input');
  var form=btn&&btn.form;
  if(!form||!btn||['submit','image'].indexOf(btn.type)<0||btn.disabled)return;
  ev.preventDefault();
  if(!form.noValidate&&!btn.formNoValidate&&!form.reportValidity())return;
  form.dispatchEvent(new SubmitEvent('submit',{submitter:btn,bubbles:true,cancelable:true}));
});
if(config.fit&&typeof ResizeObserver==='function'){
  var lastHeight=0,hTimer=0;
  new ResizeObserver(function(){
    if(hTimer)return;
    hTimer=window.setTimeout(function(){
      hTimer=0;
      var px=Math.ceil(root.getBoundingClientRect().height);
      if(px!==lastHeight){lastHeight=px;say({t:'height',px:px});}
    },100);
  }).observe(root);
}
})(${cfg});document.currentScript.remove();`
}

export function buildInnerPluginDocument(html: string, config: PluginFrameConfig): string {
  const noFrames = html.replace(/srcdoc/gi, 'srcdoc_')
  return [
    '<!doctype html><html><head><meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${PLUGIN_FRAME_CSP}">`,
    '<meta http-equiv="x-dns-prefetch-control" content="off">',
    `<script>${buildInnerRuntimeScript(config)}</script>`,
    `<style>${INNER_BASE_CSS}</style>`,
    noFrames,
  ].join('')
}

export function buildPluginFrameWindow(input: BuildPluginFrameWindowInput): BuiltPluginFrameWindow {
  if (typeof input.html !== 'string' || input.html.trim() === '') {
    throw new PreviewError('invalid_request')
  }
  if (UTF8_ENCODER.encode(input.html).length > PLUGIN_FRAME_LIMITS.html) {
    throw new PreviewError('text_too_long')
  }

  const frameId = randomBytes(16).toString('hex')
  const bridgeToken = randomBytes(32).toString('hex')
  const theme = frameThemeFor(input.theme)
  const zh = input.locale.toLowerCase().startsWith('zh')

  const fit = input.fit === true
  const innerDoc = buildInnerPluginDocument(input.html, {
    view: input.view,
    params: input.params,
    locale: input.locale,
    theme,
    fit,
  })

  const byText = zh
    ? `插件 ${input.pluginTitle} 制作的页面`
    : `Page by the plugin ${input.pluginTitle}`
  const closeText = zh ? '关闭' : 'Close'
  const reloadText = zh ? '重新加载' : 'Reload'
  const reloadingText = zh ? '正在重新加载…' : 'Reloading…'
  const stoppedLabels: Record<string, string> = zh
    ? {
        failed: '此页面未能正常启动。点击“重新加载”重试。',
        hung: '此页面长时间未响应，已暂停。点击“重新加载”重试。',
        flood: '此页面发送消息过于频繁，已暂停。点击“重新加载”重试。',
        focus: '此页面试图未经点击抢占焦点，已暂停。点击“重新加载”重试。',
        left: '此页面尝试离开隔离环境，已暂停。点击“重新加载”重试。',
      }
    : {
        failed: 'This page did not start. Click Reload to try again.',
        hung: 'This page stopped responding and was paused. Click Reload to try again.',
        flood: 'This page sent too many messages and was paused. Click Reload to try again.',
        focus:
          'This page tried to take focus without a click and was paused. Click Reload to try again.',
        left: 'This page tried to navigate away and was paused. Click Reload to try again.',
      }
  const titleText = `${input.viewTitle} — ${input.pluginTitle}`

  const cssVars = Object.entries(theme.tokens)
    .map(([k, v]) => `${k}:${v}`)
    .join(';')

  const shellScript = `(function(){
'use strict';
var BRIDGE_TOKEN=${safeInlineJson(bridgeToken)};
var INNER_DOC=${safeInlineJson(innerDoc)};
var FRAME_READY=${safeInlineJson(FRAME_READY)};
var FRAME_PORT=${safeInlineJson(FRAME_PORT)};
var FIT_MODE=${fit ? 'true' : 'false'};
var RELOAD_TEXT=${safeInlineJson(reloadText)};
var RELOADING_TEXT=${safeInlineJson(reloadingText)};
var STOPPED_LABELS=${safeInlineJson(stoppedLabels)};
var MAX_MSG=${PLUGIN_FRAME_LIMITS.message};
var MAX_LOG=${PLUGIN_FRAME_LIMITS.logChars};
var PER_SEC=${PLUGIN_FRAME_LIMITS.perSecond};
var BURST=${PLUGIN_FRAME_LIMITS.burst};
var CHARS_PER_SEC=${PLUGIN_FRAME_LIMITS.charsPerSecond};
var LOG_LINES=20,LOG_WINDOW_SEC=60;
var START_MS=15000,PING_MS=5000,MISSED_MAX=3;
var LEAST_PX=80,MOST_PX=1200,lastHeight=0;

function makeBucket(perSec,most){
  var left=most,at=performance.now();
  return function(amount){
    var n=amount===undefined?1:amount;
    var now=performance.now();
    left=Math.min(most,left+((now-at)/1000)*perSec);
    at=now;
    if(n>left)return false;
    left-=n;
    return true;
  };
}

function sendHost(data){
  try{
    if(window.chrome&&window.chrome.webview&&typeof window.chrome.webview.postMessage==='function'){
      window.chrome.webview.postMessage(JSON.stringify({token:BRIDGE_TOKEN,data:data}));
    }
  }catch(_){}
}

var root=document.documentElement;
function applyShellTheme(t){
  if(!t||typeof t!=='object')return;
  root.dataset.theme=t.mode==='dark'?'dark':'light';
  root.style.colorScheme=root.dataset.theme;
  if(t.tokens&&typeof t.tokens==='object'){
    var keys=Object.keys(t.tokens);
    for(var i=0;i<keys.length;i++)root.style.setProperty(keys[i],String(t.tokens[keys[i]]));
  }
}

var frame=document.getElementById('kpf-frame');
var btnReload=document.getElementById('kpf-reload');
var btnClose=document.getElementById('kpf-close');
var banner=document.getElementById('kpf-banner');

var port=null,startTimer=0,pingTimer=0,handed=false,missed=0,pressedAt=0,stopped=false,reloading=false;
var takeCount=makeBucket(PER_SEC,BURST);
var takeChars=makeBucket(CHARS_PER_SEC,2*CHARS_PER_SEC);
var takeLogs=makeBucket(LOG_LINES/LOG_WINDOW_SEC,LOG_LINES);

function cleanupLink(){
  clearTimeout(startTimer);startTimer=0;
  clearInterval(pingTimer);pingTimer=0;
  if(port){try{port.onmessage=null;port.close();}catch(_){}port=null;}
  handed=false;
}

function setBanner(text){
  if(!banner)return;
  if(text){
    banner.hidden=false;
    banner.textContent=text;
  }else{
    banner.hidden=true;
    banner.textContent='';
  }
}

function stopFrame(why){
  if(stopped)return;
  stopped=true;
  reloading=false;
  if(btnReload){btnReload.disabled=false;btnReload.textContent=RELOAD_TEXT;}
  cleanupLink();
  if(frame)frame.srcdoc='';
  setBanner(STOPPED_LABELS[why]||STOPPED_LABELS.failed||why);
  sendHost({t:'stopped',why:why});
}

function mountFrame(){
  stopped=false;
  reloading=false;
  missed=0;
  pressedAt=0;
  takeCount=makeBucket(PER_SEC,BURST);
  takeChars=makeBucket(CHARS_PER_SEC,2*CHARS_PER_SEC);
  takeLogs=makeBucket(LOG_LINES/LOG_WINDOW_SEC,LOG_LINES);
  cleanupLink();
  if(btnReload){btnReload.disabled=false;btnReload.textContent=RELOAD_TEXT;}
  setBanner('');
  startTimer=setTimeout(function(){stopFrame('failed');},START_MS);
  frame.srcdoc=INNER_DOC;
}

window.addEventListener('message',function(ev){
  if(stopped||reloading||!frame||ev.source!==frame.contentWindow)return;
  if(!takeCount(1))return stopFrame('flood');
  var d=ev.data;
  if(!handed&&d&&typeof d==='object'&&d.t===FRAME_READY){
    handed=true;
    clearTimeout(startTimer);startTimer=0;
    var ch=new MessageChannel();
    port=ch.port1;
    port.onmessage=function(me){
      if(stopped||reloading)return;
      if(!takeCount(1))return stopFrame('flood');
      var said=me.data;
      if(!said||typeof said!=='object')return;
      missed=0;
      if(said.t==='pong')return;
      if(said.t==='pressed'){pressedAt=performance.now();return;}
      if(said.t==='left')return stopFrame('left');
      if(said.t==='height'&&typeof said.px==='number'&&Number.isFinite(said.px)){
        var clamped=Math.min(MOST_PX,Math.max(LEAST_PX,Math.round(said.px)));
        if(FIT_MODE&&frame&&lastHeight!==clamped){
          lastHeight=clamped;
          frame.style.height=clamped+'px';
          sendHost({t:'height',px:clamped});
        }
        return;
      }
      if(said.t==='log'&&typeof said.text==='string'){
        if(!takeLogs(1))return;
        sendHost({t:'log',text:said.text.slice(0,MAX_LOG)});
        return;
      }
      if(said.t==='message'&&typeof said.json==='string'&&said.json.length<=MAX_MSG){
        if(!takeChars(said.json.length))return stopFrame('flood');
        var active=navigator.userActivation&&navigator.userActivation.isActive===true;
        var recentPress=performance.now()-pressedAt<5000;
        var clicked=Boolean(active&&document.activeElement===frame&&recentPress);
        sendHost({t:'message',json:said.json,clicked:clicked});
      }
    };
    frame.contentWindow.postMessage({t:FRAME_PORT},'*',[ch.port2]);
    pingTimer=setInterval(function(){
      missed+=1;
      if(missed>MISSED_MAX)stopFrame('hung');
      else if(port)port.postMessage({t:'ping'});
    },PING_MS);
    sendHost({t:'live'});
  }
});

if(window.chrome&&window.chrome.webview&&typeof window.chrome.webview.addEventListener==='function'){
  window.chrome.webview.addEventListener('message',function(ev){
    var env=ev.data;
    if(typeof env==='string'){try{env=JSON.parse(env);}catch(_){return;}}
    if(!env||typeof env!=='object'||env.token!==BRIDGE_TOKEN)return;
    var told=env.data;
    if(!told||typeof told!=='object')return;
    if(told.t==='theme')applyShellTheme(told.theme);
    if(told.t==='locale'&&typeof told.locale==='string')root.lang=told.locale;
    if(told.t==='trouble'){
      setBanner(typeof told.text==='string'?told.text:'');
      return;
    }
    if(told.t==='reloadFailed'){
      reloading=false;
      if(btnReload){btnReload.disabled=false;btnReload.textContent=RELOAD_TEXT;}
      setBanner(typeof told.text==='string'&&told.text?told.text:STOPPED_LABELS.failed);
      return;
    }
    if(port&&(told.t==='message'||told.t==='theme'||told.t==='locale')){
      try{port.postMessage(told);}catch(_){}
    }
  });
}

if(btnReload)btnReload.addEventListener('click',function(){
  if(reloading)return;
  reloading=true;
  btnReload.disabled=true;
  btnReload.textContent=RELOADING_TEXT;
  cleanupLink();
  sendHost({t:'reload'});
});
if(btnClose)btnClose.addEventListener('click',function(){cleanupLink();sendHost({t:'closed'});});

mountFrame();
})();`

  const document = [
    '<!doctype html>',
    `<html lang="${escapeHtml(input.locale)}" data-theme="${input.theme}" style="color-scheme:${input.theme};${cssVars}">`,
    '<head><meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${PARENT_SHELL_CSP}">`,
    '<meta http-equiv="x-dns-prefetch-control" content="off">',
    `<title>${escapeHtml(titleText)}</title>`,
    '<style>',
    '*{box-sizing:border-box}html,body{margin:0;height:100%;overflow:hidden;background:var(--bg-app);color:var(--text-primary);font:13px/1.4 var(--font-sans,system-ui),sans-serif}',
    '.kpf-root{display:flex;flex-direction:column;height:100%}',
    '.kpf-bar{display:flex;align-items:center;justify-content:space-between;gap:10px;height:40px;padding:0 12px;border-bottom:1px solid var(--border-subtle);background:var(--bg-sidebar);flex:none}',
    '.kpf-meta{display:flex;align-items:center;gap:8px;min-width:0;overflow:hidden}',
    '.kpf-title{font-weight:600;color:var(--text-primary);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}',
    '.kpf-by{font-size:12px;color:var(--text-tertiary);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}',
    '.kpf-tools{display:flex;align-items:center;gap:6px;flex:none}',
    '.kpf-btn{height:26px;padding:0 10px;border-radius:6px;border:1px solid var(--border-default);background:var(--bg-surface);color:var(--text-primary);font:12px/1 var(--font-sans,system-ui),sans-serif;cursor:pointer}',
    '.kpf-btn:hover{background:var(--bg-hover)}',
    '.kpf-banner{padding:8px 12px;background:var(--warning-tint);color:var(--warning);border-bottom:1px solid var(--border-subtle);font-size:12px}',
    '.kpf-frame{flex:1;width:100%;height:100%;border:0;background:var(--bg-surface)}',
    '</style></head>',
    '<body><div class="kpf-root">',
    '<header class="kpf-bar">',
    `<div class="kpf-meta"><span class="kpf-title">${escapeHtml(input.viewTitle)}</span><span class="kpf-by">${escapeHtml(byText)}</span></div>`,
    `<div class="kpf-tools"><button id="kpf-reload" class="kpf-btn" type="button">${escapeHtml(reloadText)}</button><button id="kpf-close" class="kpf-btn" type="button">${escapeHtml(closeText)}</button></div>`,
    '</header>',
    '<div id="kpf-banner" class="kpf-banner" hidden></div>',
    `<iframe id="kpf-frame" class="kpf-frame" sandbox="allow-scripts" allow="${IFRAME_ALLOW_POLICY}" referrerpolicy="no-referrer" title="${escapeHtml(titleText)}"></iframe>`,
    '</div>',
    `<script>${shellScript}</script>`,
    '</body></html>',
  ].join('')

  if (UTF8_ENCODER.encode(document).length > PLUGIN_FRAME_WINDOW_MAX_BYTES) {
    throw new PreviewError('text_too_long')
  }

  return { frameId, bridgeToken, document }
}
