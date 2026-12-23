// OS backends for GPUI desktop `LivePluginSystem` (Windows, macOS, Linux).
// Passes all user/plugin payloads over stdin/stdout (never argv or logs), uses trusted
// absolute OS binary paths, hides Windows helper windows, and cleans up every child
// process, tray notification, and global hotkey registration on close().

import { execFile, spawn, type ChildProcess } from 'node:child_process'
import { constants as fsConstants } from 'node:fs'
import { access } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import { openableUrl, PLUGIN_CLIPBOARD_CHARS } from '@shared/plugin-system'
import {
  formatPluginNotificationTitle,
  isWaylandSession,
  openPluginFile,
  type GlobalShortcutRegistry,
  type PluginSystemClipboard,
  type ShownNotice,
} from '../../../src/host-services/plugin-system'
import { resolveClipboardCandidates, type ClipboardCommandSpec } from './live-account-sync'
import {
  DEFAULT_OPEN_TIMEOUT_MS,
  isSafeOpenableFilePath,
  openLocalPath,
  validateLocalActionPath,
  type FileActionCommandRequest,
  type FileActionCommandResult,
  type FileActionCommandRunner,
} from './live-file-actions'

const MAX_COMMAND_OUTPUT_BYTES = 2 * 1024 * 1024
const DEFAULT_OS_TIMEOUT_MS = 10_000
const WORKER_READY_TIMEOUT_MS = 15_000
const WORKER_REPLY_TIMEOUT_MS = 5_000
const WORKER_SHUTDOWN_TIMEOUT_MS = 1_500
const DARWIN_OSASCRIPT_PATH = '/usr/bin/osascript'
const LINUX_GIO_CANDIDATES = ['/usr/bin/gio', '/bin/gio'] as const
const LINUX_XDG_OPEN_CANDIDATES = ['/usr/bin/xdg-open', '/bin/xdg-open'] as const
const LINUX_WL_PASTE_CANDIDATES = ['/usr/bin/wl-paste', '/usr/local/bin/wl-paste'] as const
const LINUX_XCLIP_CANDIDATES = ['/usr/bin/xclip', '/usr/local/bin/xclip'] as const
const LINUX_XSEL_CANDIDATES = ['/usr/bin/xsel', '/usr/local/bin/xsel'] as const
const LINUX_GDBUS_CANDIDATES = ['/usr/bin/gdbus', '/bin/gdbus'] as const

const URL_OK_SENTINEL = 'KETTU_URL_OK'
const CLIP_OK_PREFIX = 'KETTU_CLIP_OK:'
const CLIP_CONCEALED_SENTINEL = 'KETTU_CLIP_CONCEALED'
const CLIP_TOO_LARGE_SENTINEL = 'KETTU_CLIP_TOO_LARGE'
const CLIP_WRITE_OK_SENTINEL = 'KETTU_CLIP_WRITE_OK'
const NOTIFY_OK_SENTINEL = 'KETTU_NOTIFY_OK'

// Win32 RegisterHotKey modifier bitmasks.
const MOD_ALT = 0x0001
const MOD_CONTROL = 0x0002
const MOD_SHIFT = 0x0004
const MOD_NOREPEAT = 0x4000

const WINDOWS_KEY_VK: Readonly<Record<string, number>> = {
  ',': 0xbc,
  '.': 0xbe,
  '/': 0xbf,
  ';': 0xba,
  "'": 0xde,
  '[': 0xdb,
  ']': 0xdd,
  '\\': 0xdc,
  '`': 0xc0,
  '-': 0xbd,
  '=': 0xbb,
  Space: 0x20,
  Tab: 0x09,
  Enter: 0x0d,
  Return: 0x0d,
  Backspace: 0x08,
  Delete: 0x2e,
  Insert: 0x2d,
  Escape: 0x1b,
  Up: 0x26,
  Down: 0x28,
  Left: 0x25,
  Right: 0x27,
  Home: 0x24,
  End: 0x23,
  PageUp: 0x21,
  PageDown: 0x22,
}

export interface WindowsHotKeySpec {
  modifiers: number
  vk: number
}

/** Converts an Electron-style accelerator (`Control+Shift+K`) to Win32 RegisterHotKey values. */
export function acceleratorToWindowsHotKey(accelerator: string): WindowsHotKeySpec | null {
  if (typeof accelerator !== 'string' || accelerator.trim().length === 0) return null
  const parts = accelerator.trim().split(/\+(?=.)/)
  if (parts.length < 2) return null
  const keyToken = parts.pop()!
  let modifiers = 0
  for (const rawPart of parts) {
    const part = rawPart.trim().toLowerCase()
    if (part === 'control' || part === 'ctrl' || part === 'cmdorctrl' || part === 'mod') {
      if ((modifiers & MOD_CONTROL) !== 0) return null
      modifiers |= MOD_CONTROL
    } else if (part === 'alt' || part === 'option' || part === 'opt') {
      if ((modifiers & MOD_ALT) !== 0) return null
      modifiers |= MOD_ALT
    } else if (part === 'shift') {
      if ((modifiers & MOD_SHIFT) !== 0) return null
      modifiers |= MOD_SHIFT
    } else {
      return null
    }
  }
  if (modifiers === 0) return null

  let vk: number | undefined
  if (keyToken.length === 1) {
    const upper = keyToken.toUpperCase()
    const code = upper.charCodeAt(0)
    if ((code >= 0x41 && code <= 0x5a) || (code >= 0x30 && code <= 0x39)) {
      vk = code
    } else {
      vk = WINDOWS_KEY_VK[keyToken]
    }
  } else if (/^F(?:[1-9]|1[0-9]|2[0-4])$/i.test(keyToken)) {
    const num = Number.parseInt(keyToken.slice(1), 10)
    vk = 0x6f + num
  } else {
    vk = WINDOWS_KEY_VK[keyToken]
  }

  if (vk === undefined) return null
  return { modifiers: modifiers | MOD_NOREPEAT, vk }
}

// Static Windows PowerShell + C# 5.0 helper for opening a validated http/https/mailto URL.
// URL arrives only as Base64-encoded UTF-8 JSON on stdin (never in argv).
export const WINDOWS_OPEN_URL_SCRIPT = [
  "$ErrorActionPreference = 'Stop'",
  '$raw = [Console]::In.ReadToEnd().Trim()',
  'if (-not $raw) { exit 2 }',
  '$json = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($raw))',
  '$payload = $json | ConvertFrom-Json',
  '$target = [string]$payload.url',
  'if (-not $target) { exit 2 }',
  "$code = @'",
  'using System;',
  'using System.Diagnostics;',
  '',
  'public static class KettuWinOpenUrl {',
  '    public static bool Open(string target) {',
  '        Uri uri;',
  '        if (!Uri.TryCreate(target, UriKind.Absolute, out uri)) return false;',
  '        string scheme = uri.Scheme.ToLowerInvariant();',
  '        if (scheme != "http" && scheme != "https" && scheme != "mailto") return false;',
  '        if (!string.IsNullOrEmpty(uri.UserInfo)) return false;',
  '        ProcessStartInfo psi = new ProcessStartInfo(uri.AbsoluteUri);',
  '        psi.UseShellExecute = true;',
  '        psi.ErrorDialog = false;',
  '        Process.Start(psi);',
  '        return true;',
  '    }',
  '}',
  "'@",
  'Add-Type -TypeDefinition $code -Language CSharp',
  'if (-not [KettuWinOpenUrl]::Open($target)) { exit 3 }',
  '[Console]::Out.Write("KETTU_URL_OK")',
].join('\n')

// Static macOS JXA helper for opening http/https/mailto URLs via stdin (never in argv).
export const DARWIN_OPEN_URL_SCRIPT = [
  "ObjC.import('AppKit');",
  "ObjC.import('Foundation');",
  'const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;',
  'const raw = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding));',
  'const payload = JSON.parse(raw);',
  'const target = typeof payload.url === "string" ? payload.url : "";',
  'if (!target) { throw new Error("INVALID"); }',
  'const url = $.NSURL.URLWithString(target);',
  'if (!url || !$.NSWorkspace.sharedWorkspace.openURL(url)) { throw new Error("OPEN_FAILED"); }',
  '"KETTU_URL_OK";',
].join('\n')

// Static Windows PowerShell + C# 5.0 STA helper for reading UTF-16LE clipboard text while
// refusing Windows password-manager concealed formats. Outputs Base64 UTF-8 on stdout.
export const WINDOWS_CLIPBOARD_READ_SCRIPT = [
  "$ErrorActionPreference = 'Stop'",
  '$maxRaw = [Console]::In.ReadToEnd().Trim()',
  '$maxChars = 500000',
  'if ($maxRaw) { $maxChars = [int]$maxRaw }',
  "$code = @'",
  'using System;',
  'using System.Text;',
  'using System.Threading;',
  'using System.Runtime.InteropServices;',
  '',
  'public static class KettuWinClipRead {',
  '    private const uint CF_UNICODETEXT = 13;',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern bool OpenClipboard(IntPtr hWndNewOwner);',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern bool CloseClipboard();',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool IsClipboardFormatAvailable(uint format);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern IntPtr GetClipboardData(uint uFormat);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern uint RegisterClipboardFormatW(string lpszFormat);',
  '',
  '    [DllImport("kernel32.dll")]',
  '    private static extern IntPtr GlobalLock(IntPtr hMem);',
  '',
  '    [DllImport("kernel32.dll")]',
  '    private static extern bool GlobalUnlock(IntPtr hMem);',
  '',
  '    [DllImport("kernel32.dll")]',
  '    private static extern UIntPtr GlobalSize(IntPtr hMem);',
  '',
  '    private static bool IsFormatZeroDword(string name) {',
  '        uint fmt = RegisterClipboardFormatW(name);',
  '        if (fmt == 0 || !IsClipboardFormatAvailable(fmt)) return false;',
  '        IntPtr h = GetClipboardData(fmt);',
  '        if (h == IntPtr.Zero) return false;',
  '        ulong size = GlobalSize(h).ToUInt64();',
  '        if (size < 4UL) return false;',
  '        IntPtr ptr = GlobalLock(h);',
  '        if (ptr == IntPtr.Zero) return false;',
  '        try {',
  '            return Marshal.ReadInt32(ptr) == 0;',
  '        } finally {',
  '            GlobalUnlock(h);',
  '        }',
  '    }',
  '',
  '    private static bool IsConcealed() {',
  '        uint exclude = RegisterClipboardFormatW("ExcludeClipboardContentFromMonitorProcessing");',
  '        if (exclude != 0 && IsClipboardFormatAvailable(exclude)) return true;',
  '        uint ignore = RegisterClipboardFormatW("Clipboard Viewer Ignore");',
  '        if (ignore != 0 && IsClipboardFormatAvailable(ignore)) return true;',
  '        if (IsFormatZeroDword("CanIncludeInClipboardHistory")) return true;',
  '        return false;',
  '    }',
  '',
  '    public static string Read(int maxChars) {',
  '        bool opened = false;',
  '        for (int i = 0; i < 10; i++) {',
  '            if (OpenClipboard(IntPtr.Zero)) { opened = true; break; }',
  '            Thread.Sleep(15);',
  '        }',
  '        if (!opened) return "ERR:OPEN";',
  '        try {',
  '            if (IsConcealed()) return "KETTU_CLIP_CONCEALED";',
  '            if (!IsClipboardFormatAvailable(CF_UNICODETEXT)) return "KETTU_CLIP_OK:";',
  '            IntPtr h = GetClipboardData(CF_UNICODETEXT);',
  '            if (h == IntPtr.Zero) return "KETTU_CLIP_OK:";',
  '            ulong maxBytes = ((ulong)(maxChars + 2)) * 2UL;',
  '            ulong bytes = GlobalSize(h).ToUInt64();',
  '            if (bytes > maxBytes && bytes < 0x10000000UL) {',
  '                IntPtr lp = GlobalLock(h);',
  '                if (lp == IntPtr.Zero) return "ERR:LOCK";',
  '                try {',
  '                    string full = Marshal.PtrToStringUni(lp) ?? "";',
  '                    if (full.Length > maxChars) return "KETTU_CLIP_TOO_LARGE";',
  '                    return "KETTU_CLIP_OK:" + Convert.ToBase64String(Encoding.UTF8.GetBytes(full));',
  '                } finally {',
  '                    GlobalUnlock(h);',
  '                }',
  '            }',
  '            if (bytes >= 0x10000000UL) return "KETTU_CLIP_TOO_LARGE";',
  '            IntPtr ptr = GlobalLock(h);',
  '            if (ptr == IntPtr.Zero) return "ERR:LOCK";',
  '            try {',
  '                string text = Marshal.PtrToStringUni(ptr) ?? "";',
  '                if (text.Length > maxChars) return "KETTU_CLIP_TOO_LARGE";',
  '                return "KETTU_CLIP_OK:" + Convert.ToBase64String(Encoding.UTF8.GetBytes(text));',
  '            } finally {',
  '                GlobalUnlock(h);',
  '            }',
  '        } finally {',
  '            CloseClipboard();',
  '        }',
  '    }',
  '}',
  "'@",
  'Add-Type -TypeDefinition $code -Language CSharp',
  '$res = [KettuWinClipRead]::Read($maxChars)',
  'if ($res.StartsWith("ERR:")) { exit 3 }',
  '[Console]::Out.Write($res)',
].join('\n')

// Static Windows PowerShell + C# 5.0 STA helper for writing UTF-16LE clipboard text.
// Text arrives only as Base64-encoded UTF-8 JSON on stdin (never in argv).
export const WINDOWS_CLIPBOARD_WRITE_SCRIPT = [
  "$ErrorActionPreference = 'Stop'",
  '$raw = [Console]::In.ReadToEnd().Trim()',
  'if (-not $raw) { exit 2 }',
  '$json = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($raw))',
  '$payload = $json | ConvertFrom-Json',
  '$text = [string]$payload.text',
  "$code = @'",
  'using System;',
  'using System.Threading;',
  'using System.Runtime.InteropServices;',
  '',
  'public static class KettuWinClipWrite {',
  '    private const uint CF_UNICODETEXT = 13;',
  '    private const uint GMEM_MOVEABLE = 0x0002;',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern bool OpenClipboard(IntPtr hWndNewOwner);',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern bool CloseClipboard();',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern bool EmptyClipboard();',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern IntPtr SetClipboardData(uint uFormat, IntPtr hMem);',
  '',
  '    [DllImport("kernel32.dll", SetLastError = true)]',
  '    private static extern IntPtr GlobalAlloc(uint uFlags, UIntPtr dwBytes);',
  '',
  '    [DllImport("kernel32.dll")]',
  '    private static extern IntPtr GlobalLock(IntPtr hMem);',
  '',
  '    [DllImport("kernel32.dll")]',
  '    private static extern bool GlobalUnlock(IntPtr hMem);',
  '',
  '    [DllImport("kernel32.dll")]',
  '    private static extern IntPtr GlobalFree(IntPtr hMem);',
  '',
  '    public static bool Write(string text) {',
  '        if (text == null) text = "";',
  '        bool opened = false;',
  '        for (int i = 0; i < 10; i++) {',
  '            if (OpenClipboard(IntPtr.Zero)) { opened = true; break; }',
  '            Thread.Sleep(15);',
  '        }',
  '        if (!opened) return false;',
  '        IntPtr hGlobal = IntPtr.Zero;',
  '        try {',
  '            if (!EmptyClipboard()) return false;',
  '            int chars = text.Length + 1;',
  '            hGlobal = GlobalAlloc(GMEM_MOVEABLE, (UIntPtr)(chars * 2));',
  '            if (hGlobal == IntPtr.Zero) return false;',
  '            IntPtr ptr = GlobalLock(hGlobal);',
  '            if (ptr == IntPtr.Zero) { GlobalFree(hGlobal); hGlobal = IntPtr.Zero; return false; }',
  '            try {',
  '                char[] buf = new char[chars];',
  '                text.CopyTo(0, buf, 0, text.Length);',
  "                buf[text.Length] = '\\0';",
  '                Marshal.Copy(buf, 0, ptr, chars);',
  '            } finally {',
  '                GlobalUnlock(hGlobal);',
  '            }',
  '            if (SetClipboardData(CF_UNICODETEXT, hGlobal) == IntPtr.Zero) {',
  '                GlobalFree(hGlobal);',
  '                hGlobal = IntPtr.Zero;',
  '                return false;',
  '            }',
  '            hGlobal = IntPtr.Zero;',
  '            return true;',
  '        } finally {',
  '            if (hGlobal != IntPtr.Zero) GlobalFree(hGlobal);',
  '            CloseClipboard();',
  '        }',
  '    }',
  '}',
  "'@",
  'Add-Type -TypeDefinition $code -Language CSharp',
  'if (-not [KettuWinClipWrite]::Write($text)) { exit 3 }',
  '[Console]::Out.Write("KETTU_CLIP_WRITE_OK")',
].join('\n')

// Static macOS JXA helper: atomically checks org.nspasteboard.ConcealedType and reads UTF-8 text.
export const DARWIN_CLIPBOARD_READ_SCRIPT = [
  "ObjC.import('AppKit');",
  "ObjC.import('Foundation');",
  'const pb = $.NSPasteboard.generalPasteboard;',
  'const types = pb.types;',
  'let concealed = false;',
  'if (types) {',
  '  const n = types.count;',
  '  for (let i = 0; i < n; i++) {',
  '    if (ObjC.unwrap(types.objectAtIndex(i)) === "org.nspasteboard.ConcealedType") {',
  '      concealed = true;',
  '      break;',
  '    }',
  '  }',
  '}',
  'if (concealed) {',
  '  "KETTU_CLIP_CONCEALED";',
  '} else {',
  '  const str = pb.stringForType($.NSPasteboardTypeString);',
  '  if (!str) {',
  '    "KETTU_CLIP_OK:";',
  '  } else {',
  '    const data = str.dataUsingEncoding($.NSUTF8StringEncoding);',
  '    const b64 = ObjC.unwrap(data.base64EncodedStringWithOptions(0));',
  '    "KETTU_CLIP_OK:" + b64;',
  '  }',
  '}',
].join('\n')

// Static macOS JXA helper for displaying a notification via stdin JSON (never in argv).
export const DARWIN_NOTIFY_SCRIPT = [
  "ObjC.import('Foundation');",
  'const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;',
  'const raw = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding));',
  'const payload = JSON.parse(raw);',
  'const app = Application.currentApplication();',
  'app.includeStandardAdditions = true;',
  'app.displayNotification(String(payload.body || ""), { withTitle: String(payload.title || "Kettu") });',
  '"KETTU_NOTIFY_OK";',
].join('\n')

// Static macOS JXA helper for focusing parent Kettu app by PID.
export const DARWIN_FOCUS_PID_SCRIPT = [
  "ObjC.import('AppKit');",
  "ObjC.import('Foundation');",
  'const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;',
  'const raw = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding));',
  'const pid = Number(raw.trim());',
  'if (Number.isSafeInteger(pid) && pid > 0) {',
  '  const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(pid);',
  '  if (app) app.activateWithOptions($.NSApplicationActivateIgnoringOtherApps);',
  '}',
  '"OK";',
].join('\n')

// Static Windows persistent STA Win32 message-loop helper for global hotkeys (RegisterHotKey /
// UnregisterHotKey / WM_HOTKEY), system toast notifications (Shell_NotifyIconW + click/close),
// and parent-window activation (FocusPid). Communicates strictly via ASCII line commands over
// stdin/stdout with Base64-encoded UTF-8 notification text (never in argv or logs). On QUIT or
// stdin EOF, automatically unregisters every hotkey and deletes every active notification icon.
export const WINDOWS_PLUGIN_SYSTEM_WORKER_SCRIPT = [
  "$ErrorActionPreference = 'Stop'",
  "$code = @'",
  'using System;',
  'using System.Text;',
  'using System.Threading;',
  'using System.Diagnostics;',
  'using System.Collections.Generic;',
  'using System.Collections.Concurrent;',
  'using System.Runtime.InteropServices;',
  '',
  'public static class KettuPluginSystemWorker {',
  '    private const uint WM_HOTKEY = 0x0312;',
  '    private const uint WM_APP_CMD = 0x8001;',
  '    private const uint WM_APP_TRAY = 0x8002;',
  '    private const uint NIF_MESSAGE = 0x00000001;',
  '    private const uint NIF_ICON = 0x00000002;',
  '    private const uint NIF_TIP = 0x00000004;',
  '    private const uint NIF_INFO = 0x00000010;',
  '    private const uint NIIF_NONE = 0x00000000;',
  '    private const uint NIIF_NOSOUND = 0x00000010;',
  '    private const uint NIM_ADD = 0x00000000;',
  '    private const uint NIM_DELETE = 0x00000002;',
  '    private const uint NIN_BALLOONHIDE = 0x0403;',
  '    private const uint NIN_BALLOONTIMEOUT = 0x0404;',
  '    private const uint NIN_BALLOONUSERCLICK = 0x0405;',
  '    private const uint GW_OWNER = 4;',
  '    private const int SW_SHOW = 5;',
  '    private const int SW_RESTORE = 9;',
  '',
  '    private delegate IntPtr WndProcDelegate(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);',
  '    private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);',
  '',
  '    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]',
  '    private struct WNDCLASSEXW {',
  '        public uint cbSize;',
  '        public uint style;',
  '        public IntPtr lpfnWndProc;',
  '        public int cbClsExtra;',
  '        public int cbWndExtra;',
  '        public IntPtr hInstance;',
  '        public IntPtr hIcon;',
  '        public IntPtr hCursor;',
  '        public IntPtr hbrBackground;',
  '        public string lpszMenuName;',
  '        public string lpszClassName;',
  '        public IntPtr hIconSm;',
  '    }',
  '',
  '    [StructLayout(LayoutKind.Sequential)]',
  '    private struct POINT { public int x; public int y; }',
  '',
  '    [StructLayout(LayoutKind.Sequential)]',
  '    private struct MSG {',
  '        public IntPtr hwnd;',
  '        public uint message;',
  '        public IntPtr wParam;',
  '        public IntPtr lParam;',
  '        public uint time;',
  '        public POINT pt;',
  '    }',
  '',
  '    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]',
  '    private struct NOTIFYICONDATAW {',
  '        public uint cbSize;',
  '        public IntPtr hWnd;',
  '        public uint uID;',
  '        public uint uFlags;',
  '        public uint uCallbackMessage;',
  '        public IntPtr hIcon;',
  '        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]',
  '        public string szTip;',
  '        public uint dwState;',
  '        public uint dwStateMask;',
  '        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]',
  '        public string szInfo;',
  '        public uint uTimeoutOrVersion;',
  '        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)]',
  '        public string szInfoTitle;',
  '        public uint dwInfoFlags;',
  '        public Guid guidItem;',
  '        public IntPtr hBalloonIcon;',
  '    }',
  '',
  '    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern IntPtr GetModuleHandleW(string lpModuleName);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]',
  '    private static extern ushort RegisterClassExW(ref WNDCLASSEXW lpwcx);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]',
  '    private static extern IntPtr CreateWindowExW(',
  '        uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,',
  '        int x, int y, int nWidth, int nHeight,',
  '        IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool DestroyWindow(IntPtr hWnd);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern int GetMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool TranslateMessage(ref MSG lpMsg);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern IntPtr DispatchMessageW(ref MSG lpMsg);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern void PostQuitMessage(int nExitCode);',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern bool RegisterHotKey(IntPtr hWnd, int id, uint fsModifiers, uint vk);',
  '',
  '    [DllImport("user32.dll", SetLastError = true)]',
  '    private static extern bool UnregisterHotKey(IntPtr hWnd, int id);',
  '',
  '    [DllImport("user32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern IntPtr LoadIconW(IntPtr hInstance, IntPtr lpIconName);',
  '',
  '    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]',
  '    private static extern bool Shell_NotifyIconW(uint dwMessage, ref NOTIFYICONDATAW lpData);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool IsWindowVisible(IntPtr hWnd);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern IntPtr GetWindow(IntPtr hWnd, uint uCmd);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool IsIconic(IntPtr hWnd);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool SetForegroundWindow(IntPtr hWnd);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool BringWindowToTop(IntPtr hWnd);',
  '',
  '    [DllImport("user32.dll")]',
  '    private static extern bool AllowSetForegroundWindow(uint dwProcessId);',
  '',
  '    private static readonly object _outLock = new object();',
  '    private static readonly ConcurrentQueue<string> _queue = new ConcurrentQueue<string>();',
  '    private static readonly HashSet<int> _hotkeys = new HashSet<int>();',
  '    private static readonly HashSet<uint> _notices = new HashSet<uint>();',
  '    private static WndProcDelegate _wndProc;',
  '    private static IntPtr _hwnd = IntPtr.Zero;',
  '    private static IntPtr _icon = IntPtr.Zero;',
  '    private static bool _shuttingDown = false;',
  '',
  '    private static void Emit(string line) {',
  '        lock (_outLock) {',
  '            Console.Out.WriteLine(line);',
  '            Console.Out.Flush();',
  '        }',
  '    }',
  '',
  '    private static string DecodeB64(string b64) {',
  '        if (string.IsNullOrEmpty(b64) || b64 == "-") return "";',
  '        try {',
  '            return Encoding.UTF8.GetString(Convert.FromBase64String(b64));',
  '        } catch {',
  '            return "";',
  '        }',
  '    }',
  '',
  '    private static string Truncate(string s, int max) {',
  '        if (string.IsNullOrEmpty(s)) return "";',
  '        if (s.Length <= max) return s;',
  '        int len = max - 1;',
  '        if (len > 0 && char.IsHighSurrogate(s[len - 1])) len--;',
  '        return s.Substring(0, len) + "\\u2026";',
  '    }',
  '',
  '    private static void DeleteNoticeIcon(uint id) {',
  '        NOTIFYICONDATAW nid = new NOTIFYICONDATAW();',
  '        nid.cbSize = (uint)Marshal.SizeOf(typeof(NOTIFYICONDATAW));',
  '        nid.hWnd = _hwnd;',
  '        nid.uID = id;',
  '        Shell_NotifyIconW(NIM_DELETE, ref nid);',
  '    }',
  '',
  '    private static bool ShowNoticeIcon(uint id, string title, string body) {',
  '        if (_notices.Contains(id)) {',
  '            DeleteNoticeIcon(id);',
  '            _notices.Remove(id);',
  '        }',
  '        NOTIFYICONDATAW nid = new NOTIFYICONDATAW();',
  '        nid.cbSize = (uint)Marshal.SizeOf(typeof(NOTIFYICONDATAW));',
  '        nid.hWnd = _hwnd;',
  '        nid.uID = id;',
  '        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO;',
  '        nid.uCallbackMessage = WM_APP_TRAY;',
  '        nid.hIcon = _icon;',
  '        nid.szTip = "Kettu";',
  '        nid.szInfoTitle = Truncate(title, 63);',
  '        nid.szInfo = Truncate(string.IsNullOrEmpty(body) ? " " : body, 255);',
  '        nid.dwInfoFlags = NIIF_NONE | NIIF_NOSOUND;',
  '        bool ok = Shell_NotifyIconW(NIM_ADD, ref nid);',
  '        if (ok) _notices.Add(id);',
  '        return ok;',
  '    }',
  '',
  '    private static bool FocusPid(uint pid) {',
  '        if (pid == 0) return false;',
  '        IntPtr found = IntPtr.Zero;',
  '        EnumWindows(delegate(IntPtr h, IntPtr lp) {',
  '            if (!IsWindowVisible(h)) return true;',
  '            if (GetWindow(h, GW_OWNER) != IntPtr.Zero) return true;',
  '            uint wpid;',
  '            GetWindowThreadProcessId(h, out wpid);',
  '            if (wpid == pid) {',
  '                found = h;',
  '                return false;',
  '            }',
  '            return true;',
  '        }, IntPtr.Zero);',
  '        if (found == IntPtr.Zero) return false;',
  '        AllowSetForegroundWindow(pid);',
  '        ShowWindow(found, IsIconic(found) ? SW_RESTORE : SW_SHOW);',
  '        SetForegroundWindow(found);',
  '        BringWindowToTop(found);',
  '        return true;',
  '    }',
  '',
  '    private static void CleanupAndQuit() {',
  '        if (_shuttingDown) return;',
  '        _shuttingDown = true;',
  '        foreach (int id in _hotkeys) {',
  '            try { UnregisterHotKey(_hwnd, id); } catch {}',
  '        }',
  '        _hotkeys.Clear();',
  '        foreach (uint nid in _notices) {',
  '            try { DeleteNoticeIcon(nid); } catch {}',
  '        }',
  '        _notices.Clear();',
  '        if (_hwnd != IntPtr.Zero) {',
  '            DestroyWindow(_hwnd);',
  '            _hwnd = IntPtr.Zero;',
  '        }',
  '        PostQuitMessage(0);',
  '    }',
  '',
  '    private static void ProcessQueue() {',
  '        string line;',
  '        while (_queue.TryDequeue(out line)) {',
  '            if (string.IsNullOrEmpty(line)) continue;',
  "            string[] parts = line.Split(' ');",
  '            string op = parts[0];',
  '            if (op == "QUIT") {',
  '                CleanupAndQuit();',
  '                return;',
  '            }',
  '            if (op == "HOTKEY_REG" && parts.Length >= 5) {',
  '                int reqId; int id; uint mods; uint vk;',
  '                if (int.TryParse(parts[1], out reqId) && int.TryParse(parts[2], out id) &&',
  '                    uint.TryParse(parts[3], out mods) && uint.TryParse(parts[4], out vk)) {',
  '                    bool ok = RegisterHotKey(_hwnd, id, mods, vk);',
  '                    if (ok) _hotkeys.Add(id);',
  '                    Emit("REPLY " + reqId + " " + (ok ? "1" : "0"));',
  '                }',
  '            } else if (op == "HOTKEY_UNREG" && parts.Length >= 3) {',
  '                int reqId; int id;',
  '                if (int.TryParse(parts[1], out reqId) && int.TryParse(parts[2], out id)) {',
  '                    bool ok = true;',
  '                    if (_hotkeys.Remove(id)) ok = UnregisterHotKey(_hwnd, id);',
  '                    Emit("REPLY " + reqId + " " + (ok ? "1" : "0"));',
  '                }',
  '            } else if (op == "NOTIFY_SHOW" && parts.Length >= 5) {',
  '                int reqId; uint id;',
  '                if (int.TryParse(parts[1], out reqId) && uint.TryParse(parts[2], out id)) {',
  '                    string title = DecodeB64(parts[3]);',
  '                    string body = DecodeB64(parts[4]);',
  '                    bool ok = ShowNoticeIcon(id, title, body);',
  '                    Emit("REPLY " + reqId + " " + (ok ? "1" : "0"));',
  '                }',
  '            } else if (op == "NOTIFY_CLOSE" && parts.Length >= 3) {',
  '                int reqId; uint id;',
  '                if (int.TryParse(parts[1], out reqId) && uint.TryParse(parts[2], out id)) {',
  '                    if (_notices.Remove(id)) DeleteNoticeIcon(id);',
  '                    Emit("REPLY " + reqId + " 1");',
  '                }',
  '            } else if (op == "FOCUS_PID" && parts.Length >= 3) {',
  '                int reqId; uint pid;',
  '                if (int.TryParse(parts[1], out reqId) && uint.TryParse(parts[2], out pid)) {',
  '                    bool ok = FocusPid(pid);',
  '                    Emit("REPLY " + reqId + " " + (ok ? "1" : "0"));',
  '                }',
  '            }',
  '        }',
  '    }',
  '',
  '    private static IntPtr WndProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam) {',
  '        if (msg == WM_APP_CMD) {',
  '            ProcessQueue();',
  '            return IntPtr.Zero;',
  '        }',
  '        if (msg == WM_HOTKEY) {',
  '            int id = wParam.ToInt32();',
  '            if (_hotkeys.Contains(id)) Emit("HOTKEY " + id);',
  '            return IntPtr.Zero;',
  '        }',
  '        if (msg == WM_APP_TRAY) {',
  '            uint id = (uint)wParam.ToInt64();',
  '            uint evt = (uint)(lParam.ToInt64() & 0xFFFF);',
  '            if (evt == NIN_BALLOONUSERCLICK) {',
  '                if (_notices.Remove(id)) DeleteNoticeIcon(id);',
  '                Emit("NOTIFY_CLICK " + id);',
  '            } else if (evt == NIN_BALLOONTIMEOUT || evt == NIN_BALLOONHIDE) {',
  '                if (_notices.Remove(id)) DeleteNoticeIcon(id);',
  '                Emit("NOTIFY_CLOSE " + id);',
  '            }',
  '            return IntPtr.Zero;',
  '        }',
  '        return DefWindowProcW(hWnd, msg, wParam, lParam);',
  '    }',
  '',
  '    public static int Run() {',
  '        _wndProc = new WndProcDelegate(WndProc);',
  '        IntPtr hInst = GetModuleHandleW(null);',
  '        string cls = "KettuPluginSys_" + Process.GetCurrentProcess().Id;',
  '        WNDCLASSEXW wc = new WNDCLASSEXW();',
  '        wc.cbSize = (uint)Marshal.SizeOf(typeof(WNDCLASSEXW));',
  '        wc.lpfnWndProc = Marshal.GetFunctionPointerForDelegate(_wndProc);',
  '        wc.hInstance = hInst;',
  '        wc.lpszClassName = cls;',
  '        if (RegisterClassExW(ref wc) == 0) return 2;',
  '        _hwnd = CreateWindowExW(0, cls, "", 0, 0, 0, 0, 0, IntPtr.Zero, IntPtr.Zero, hInst, IntPtr.Zero);',
  '        if (_hwnd == IntPtr.Zero) return 3;',
  '        _icon = LoadIconW(IntPtr.Zero, (IntPtr)32512);',
  '        Thread reader = new Thread(delegate() {',
  '            try {',
  '                string line;',
  '                while ((line = Console.In.ReadLine()) != null) {',
  '                    string trimmed = line.Trim();',
  '                    if (trimmed.Length == 0) continue;',
  '                    _queue.Enqueue(trimmed);',
  '                    PostMessageW(_hwnd, WM_APP_CMD, IntPtr.Zero, IntPtr.Zero);',
  '                    if (trimmed == "QUIT") return;',
  '                }',
  '            } catch {}',
  '            _queue.Enqueue("QUIT");',
  '            if (_hwnd != IntPtr.Zero) PostMessageW(_hwnd, WM_APP_CMD, IntPtr.Zero, IntPtr.Zero);',
  '        });',
  '        reader.IsBackground = true;',
  '        reader.Start();',
  '        Emit("READY");',
  '        MSG msg;',
  '        while (GetMessageW(out msg, IntPtr.Zero, 0, 0) > 0) {',
  '            TranslateMessage(ref msg);',
  '            DispatchMessageW(ref msg);',
  '        }',
  '        return 0;',
  '    }',
  '}',
  "'@",
  'Add-Type -TypeDefinition $code -Language CSharp',
  'exit ([KettuPluginSystemWorker]::Run())',
].join('\n')

function encodeBase64(text: string): string {
  return text.length === 0 ? '-' : Buffer.from(text, 'utf8').toString('base64')
}

function encodeBase64Json(payload: unknown): string {
  return Buffer.from(JSON.stringify(payload), 'utf8').toString('base64')
}

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

function hasLinuxDesktopSession(env: NodeJS.ProcessEnv): boolean {
  const present = (value: string | undefined): boolean =>
    typeof value === 'string' && value.trim().length > 0 && !hasControlChars(value)
  return (
    present(env.DBUS_SESSION_BUS_ADDRESS) || present(env.DISPLAY) || present(env.WAYLAND_DISPLAY)
  )
}

export function resolveWindowsPowerShellPath(env: NodeJS.ProcessEnv): string | null {
  const rawRoot = env.SystemRoot ?? env.WINDIR ?? 'C:\\Windows'
  const validRoot = validateLocalActionPath(rawRoot, 'win32')
  if (!validRoot) return null
  return path.win32.join(validRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe')
}

async function defaultFileExists(commandPath: string): Promise<boolean> {
  try {
    await access(commandPath, fsConstants.R_OK)
    return true
  } catch {
    return false
  }
}

async function resolveFirstExisting(
  candidates: readonly string[],
  fileExists: (candidate: string) => Promise<boolean>,
): Promise<string | null> {
  for (const candidate of candidates) {
    if (await fileExists(candidate)) return candidate
  }
  return null
}

function createAbortError(): Error {
  const error = new Error('Operation aborted')
  error.name = 'AbortError'
  return error
}

function defaultRunCommand(request: FileActionCommandRequest): Promise<FileActionCommandResult> {
  return new Promise((resolve, reject) => {
    if (request.signal?.aborted) {
      reject(createAbortError())
      return
    }
    let settled = false
    let child: ReturnType<typeof execFile> | null = null

    const killChild = (): void => {
      try {
        child?.kill()
      } catch {
        // Ignore already-exited child errors.
      }
    }

    const onAbort = (): void => {
      killChild()
      finish(createAbortError())
    }

    const timer = setTimeout(() => {
      killChild()
      finish(new Error('command_timeout'))
    }, request.timeoutMs)
    timer.unref?.()

    const finish = (error: Error | null, result?: FileActionCommandResult): void => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      request.signal?.removeEventListener('abort', onAbort)
      if (error) reject(error)
      else resolve(result!)
    }

    request.signal?.addEventListener('abort', onAbort, { once: true })

    child = execFile(
      request.command,
      [...request.args],
      {
        windowsHide: true,
        encoding: 'utf8',
        maxBuffer: MAX_COMMAND_OUTPUT_BYTES,
      },
      (error, stdout, stderr) => {
        if (error) {
          finish(error)
          return
        }
        finish(null, {
          stdout: typeof stdout === 'string' ? stdout : '',
          stderr: typeof stderr === 'string' ? stderr : '',
        })
      },
    )

    child.on('error', (error) => finish(error))

    if (request.stdin !== undefined) {
      if (!child.stdin) {
        killChild()
        finish(new Error('stdin_unavailable'))
        return
      }
      child.stdin.on('error', () => {
        // Exit callback handles process failures.
      })
      child.stdin.end(request.stdin, 'utf8')
    } else {
      child.stdin?.end()
    }
  })
}

export type WorkerSpawnFn = (command: string, args: readonly string[]) => ChildProcess

export interface WindowsWorkerOptions {
  env?: NodeJS.ProcessEnv
  fileExists?: (candidate: string) => Promise<boolean>
  spawnWorker?: WorkerSpawnFn
  readyTimeoutMs?: number
  replyTimeoutMs?: number
  shutdownTimeoutMs?: number
  onCrash?: () => void
}

interface PendingReply {
  resolve: (ok: boolean) => void
  reject: (error: Error) => void
  timer: ReturnType<typeof setTimeout>
}

interface NoticeCallbacks {
  clicked(): void
  closed(): void
}

/**
 * Lazy persistent Windows STA Win32 helper process for global hotkeys, system notifications
 * with click/close callbacks, and parent window activation.
 */
export class WindowsPluginSystemWorker {
  private readonly env: NodeJS.ProcessEnv
  private readonly fileExists: (candidate: string) => Promise<boolean>
  private readonly spawnWorker: WorkerSpawnFn
  private readonly readyTimeoutMs: number
  private readonly replyTimeoutMs: number
  private readonly shutdownTimeoutMs: number
  private readonly onCrash?: () => void

  private child: ChildProcess | null = null
  private startPromise: Promise<void> | null = null
  private ready = false
  private closed = false
  private closePromise: Promise<void> | null = null
  private stdoutBuffer = ''
  private nextReqId = 1
  private nextItemId = 1
  private readonly pendingReplies = new Map<number, PendingReply>()
  private readonly hotkeys = new Map<number, () => void>()
  private readonly notices = new Map<number, NoticeCallbacks>()

  constructor(options: WindowsWorkerOptions = {}) {
    this.env = options.env ?? process.env
    this.fileExists =
      options.fileExists ?? (options.spawnWorker ? async () => true : defaultFileExists)
    this.spawnWorker =
      options.spawnWorker ??
      ((command, args) =>
        spawn(command, [...args], {
          stdio: ['pipe', 'pipe', 'ignore'],
          windowsHide: true,
          shell: false,
        }))
    this.readyTimeoutMs = options.readyTimeoutMs ?? WORKER_READY_TIMEOUT_MS
    this.replyTimeoutMs = options.replyTimeoutMs ?? WORKER_REPLY_TIMEOUT_MS
    this.shutdownTimeoutMs = options.shutdownTimeoutMs ?? WORKER_SHUTDOWN_TIMEOUT_MS
    this.onCrash = options.onCrash
  }

  get running(): boolean {
    return this.child !== null && !this.closed
  }

  async registerHotKey(spec: WindowsHotKeySpec, callback: () => void): Promise<number | null> {
    if (this.closed) return null
    await this.ensureStarted()
    const id = this.nextItemId++
    this.hotkeys.set(id, callback)
    const ok = await this.sendCommand(`HOTKEY_REG`, `${id} ${spec.modifiers} ${spec.vk}`).catch(
      () => false,
    )
    if (!ok || this.closed) {
      this.hotkeys.delete(id)
      return null
    }
    return id
  }

  async unregisterHotKey(id: number): Promise<void> {
    this.hotkeys.delete(id)
    if (!this.child || !this.ready || this.closed) return
    await this.sendCommand('HOTKEY_UNREG', `${id}`).catch(() => undefined)
  }

  async showNotification(
    title: string,
    body: string,
    callbacks: NoticeCallbacks,
  ): Promise<ShownNotice | null> {
    if (this.closed) return null
    await this.ensureStarted()
    const id = this.nextItemId++
    this.notices.set(id, callbacks)
    const ok = await this.sendCommand(
      'NOTIFY_SHOW',
      `${id} ${encodeBase64(title)} ${encodeBase64(body)}`,
    ).catch(() => false)
    if (!ok || this.closed) {
      this.notices.delete(id)
      return null
    }
    return {
      close: () => {
        if (!this.notices.delete(id)) return
        if (!this.child || !this.ready || this.closed) return
        void this.sendCommand('NOTIFY_CLOSE', `${id}`).catch(() => undefined)
      },
    }
  }

  async focusPid(pid: number): Promise<boolean> {
    if (this.closed || !Number.isSafeInteger(pid) || pid <= 0) return false
    await this.ensureStarted()
    return this.sendCommand('FOCUS_PID', `${pid}`).catch(() => false)
  }

  close(): Promise<void> {
    if (this.closePromise) return this.closePromise
    this.closed = true
    this.closePromise = this.closeInternal()
    return this.closePromise
  }

  private async closeInternal(): Promise<void> {
    const activeChild = this.child
    this.rejectPendingReplies('worker_closed')
    this.hotkeys.clear()
    this.notices.clear()
    if (!activeChild) {
      this.ready = false
      this.startPromise = null
      return
    }

    await new Promise<void>((resolve) => {
      let done = false
      const finish = (): void => {
        if (done) return
        done = true
        clearTimeout(timer)
        activeChild.off('exit', finish)
        activeChild.off('close', finish)
        resolve()
      }
      const timer = setTimeout(() => {
        try {
          activeChild.kill()
        } catch {
          // Ignore already-exited process errors.
        }
        finish()
      }, this.shutdownTimeoutMs)

      if (activeChild.exitCode !== null || activeChild.signalCode !== null) {
        finish()
        return
      }
      activeChild.once('exit', finish)
      activeChild.once('close', finish)
      try {
        activeChild.stdin?.end('QUIT\n', 'utf8')
      } catch {
        try {
          activeChild.kill()
        } catch {
          // Ignore kill errors.
        }
        finish()
      }
    })

    if (this.child === activeChild) {
      this.child = null
      this.ready = false
      this.startPromise = null
    }
  }

  private ensureStarted(): Promise<void> {
    if (this.closed) return Promise.reject(new Error('worker_closed'))
    if (this.ready && this.child) return Promise.resolve()
    if (this.startPromise) return this.startPromise
    this.startPromise = this.startWorker().catch((error) => {
      this.startPromise = null
      throw error
    })
    return this.startPromise
  }

  private async startWorker(): Promise<void> {
    const psExe = resolveWindowsPowerShellPath(this.env)
    if (!psExe || !(await this.fileExists(psExe))) {
      throw new Error('powershell_unavailable')
    }
    if (this.closed) throw new Error('worker_closed')

    const child = this.spawnWorker(psExe, [
      '-NoProfile',
      '-NonInteractive',
      '-STA',
      '-Command',
      WINDOWS_PLUGIN_SYSTEM_WORKER_SCRIPT,
    ])
    this.child = child
    this.ready = false
    this.stdoutBuffer = ''

    child.stdin?.on('error', () => {
      // Exit handler cleans up broken pipe.
    })

    await new Promise<void>((resolve, reject) => {
      let settled = false
      const finish = (error?: Error): void => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        if (error) {
          this.cleanupDeadChild(child)
          reject(error)
        } else {
          this.ready = true
          resolve()
        }
      }

      const timer = setTimeout(() => {
        try {
          child.kill()
        } catch {
          // Ignore kill errors.
        }
        finish(new Error('worker_start_timeout'))
      }, this.readyTimeoutMs)
      timer.unref?.()

      child.stdout?.setEncoding('utf8')
      child.stdout?.on('data', (chunk: string) => {
        this.stdoutBuffer += chunk
        let idx = this.stdoutBuffer.indexOf('\n')
        while (idx !== -1) {
          const line = this.stdoutBuffer.slice(0, idx).trim()
          this.stdoutBuffer = this.stdoutBuffer.slice(idx + 1)
          if (line === 'READY') {
            finish()
          } else if (line.length > 0) {
            this.handleWorkerLine(line)
          }
          idx = this.stdoutBuffer.indexOf('\n')
        }
      })

      child.once('error', () => finish(new Error('worker_spawn_failed')))
      child.once('exit', () => {
        if (!settled) {
          finish(new Error('worker_exited_early'))
        } else {
          this.cleanupDeadChild(child)
        }
      })
    })
  }

  private cleanupDeadChild(dead: ChildProcess): void {
    if (this.child !== dead) return
    this.child = null
    this.ready = false
    this.startPromise = null
    this.rejectPendingReplies('worker_exited')
    const activeNotices = [...this.notices.values()]
    this.notices.clear()
    this.hotkeys.clear()
    if (!this.closed) {
      for (const notice of activeNotices) {
        try {
          notice.closed()
        } catch {
          // Ignore callback errors.
        }
      }
      this.onCrash?.()
    }
  }

  private rejectPendingReplies(reason: string): void {
    for (const [reqId, pending] of [...this.pendingReplies]) {
      this.pendingReplies.delete(reqId)
      clearTimeout(pending.timer)
      pending.reject(new Error(reason))
    }
  }

  private handleWorkerLine(line: string): void {
    const parts = line.split(' ')
    const kind = parts[0]
    if (kind === 'REPLY' && parts.length >= 3) {
      const reqId = Number.parseInt(parts[1]!, 10)
      const pending = this.pendingReplies.get(reqId)
      if (!pending) return
      this.pendingReplies.delete(reqId)
      clearTimeout(pending.timer)
      pending.resolve(parts[2] === '1')
      return
    }
    if (kind === 'HOTKEY' && parts.length >= 2) {
      const id = Number.parseInt(parts[1]!, 10)
      const callback = this.hotkeys.get(id)
      if (!this.closed && callback) callback()
      return
    }
    if (kind === 'NOTIFY_CLICK' && parts.length >= 2) {
      const id = Number.parseInt(parts[1]!, 10)
      const notice = this.notices.get(id)
      this.notices.delete(id)
      if (!this.closed && notice) notice.clicked()
      return
    }
    if (kind === 'NOTIFY_CLOSE' && parts.length >= 2) {
      const id = Number.parseInt(parts[1]!, 10)
      const notice = this.notices.get(id)
      this.notices.delete(id)
      if (notice) notice.closed()
    }
  }

  private sendCommand(op: string, args: string): Promise<boolean> {
    if (this.closed || !this.child || !this.child.stdin || !this.ready) {
      return Promise.reject(new Error('worker_not_ready'))
    }
    const reqId = this.nextReqId++
    return new Promise<boolean>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingReplies.delete(reqId)
        reject(new Error('worker_reply_timeout'))
      }, this.replyTimeoutMs)
      timer.unref?.()
      this.pendingReplies.set(reqId, { resolve, reject, timer })
      try {
        this.child!.stdin!.write(`${op} ${reqId} ${args}\n`, 'utf8')
      } catch {
        this.pendingReplies.delete(reqId)
        clearTimeout(timer)
        reject(new Error('worker_write_failed'))
      }
    })
  }
}

export interface LivePluginSystemOsOptions {
  platform?: NodeJS.Platform
  env?: NodeJS.ProcessEnv
  parentPid?: number
  signal?: AbortSignal
  timeoutMs?: number
  runCommand?: FileActionCommandRunner
  fileExists?: (candidate: string) => Promise<boolean>
  spawnWorker?: WorkerSpawnFn
  showKettu?: () => void
}

export interface LivePluginSystemOsBackend {
  supports: { notify(): boolean; shortcuts(): boolean }
  notify(
    words: { title: string; body: string; plugin: string },
    done: { clicked(): void; closed(): void },
  ): Promise<ShownNotice | null>
  openUrl(url: string): Promise<void>
  openFile(filePath: string, root: string): Promise<void>
  clipboard: PluginSystemClipboard
  registry: GlobalShortcutRegistry
  showKettu(): void
  close(): Promise<void>
}

class ConcealedClipboardError extends Error {
  constructor() {
    super('The clipboard holds a password, which plugins cannot read')
  }
}

async function runClipboardSpecs(
  specs: readonly ClipboardCommandSpec[],
  stdin: string,
  runCommand: FileActionCommandRunner,
  fileExists: (candidate: string) => Promise<boolean>,
  timeoutMs: number,
  signal?: AbortSignal,
): Promise<boolean> {
  for (const spec of specs) {
    if (signal?.aborted) return false
    if (!(await fileExists(spec.command))) continue
    try {
      await runCommand({
        command: spec.command,
        args: spec.args,
        stdin,
        timeoutMs,
        signal,
      })
      return true
    } catch {
      // Try next clipboard tool candidate without leaking clipboard contents.
    }
  }
  return false
}

function parseEncodedClipboardOutput(stdout: string): { concealed: boolean; text: string } {
  const trimmed = stdout.trim()
  if (trimmed === CLIP_CONCEALED_SENTINEL) {
    return { concealed: true, text: '' }
  }
  if (trimmed === CLIP_TOO_LARGE_SENTINEL) {
    throw new Error(`The clipboard holds more than ${PLUGIN_CLIPBOARD_CHARS} characters`)
  }
  if (!trimmed.startsWith(CLIP_OK_PREFIX)) {
    throw new Error('Could not read the clipboard')
  }
  const encoded = trimmed.slice(CLIP_OK_PREFIX.length)
  const text = encoded.length === 0 ? '' : Buffer.from(encoded, 'base64').toString('utf8')
  return { concealed: false, text }
}

/**
 * Builds real OS capability handlers for GPUI desktop `LivePluginSystem` without Electron.
 * Reuses `openPluginFile`, `openLocalPath`, `validateLocalActionPath`, and `resolveClipboardCandidates`.
 */
export function createLivePluginSystemOs(
  options: LivePluginSystemOsOptions = {},
): LivePluginSystemOsBackend {
  const platform = options.platform ?? process.platform
  const env = options.env ?? process.env
  const parentPid = options.parentPid ?? process.ppid
  const timeoutMs =
    typeof options.timeoutMs === 'number' &&
    Number.isFinite(options.timeoutMs) &&
    options.timeoutMs > 0
      ? Math.min(Math.floor(options.timeoutMs), 60_000)
      : DEFAULT_OS_TIMEOUT_MS
  const runCommand = options.runCommand ?? defaultRunCommand
  const fileExists =
    options.fileExists ?? (options.runCommand ? async () => true : defaultFileExists)
  const signal = options.signal

  const registeredByAccelerator = new Map<string, number>()
  const winWorker =
    platform === 'win32'
      ? new WindowsPluginSystemWorker({
          env,
          fileExists: options.fileExists ?? (options.spawnWorker ? async () => true : undefined),
          spawnWorker: options.spawnWorker,
          onCrash: () => {
            registeredByAccelerator.clear()
          },
        })
      : null

  const supports = {
    notify: (): boolean => {
      if (platform === 'win32') return resolveWindowsPowerShellPath(env) !== null
      if (platform === 'darwin') return true
      if (platform === 'linux') return hasLinuxDesktopSession(env)
      return false
    },
    shortcuts: (): boolean => {
      if (platform === 'win32') return resolveWindowsPowerShellPath(env) !== null
      if (isWaylandSession(platform, env)) return false
      return false
    },
  }

  const openUrl = async (rawUrl: string): Promise<void> => {
    const safeUrl = openableUrl(rawUrl)
    if (!safeUrl) throw new Error('Invalid URL')

    if (platform === 'win32') {
      const psExe = resolveWindowsPowerShellPath(env)
      if (!psExe || !(await fileExists(psExe))) throw new Error('Could not open the link')
      const res = await runCommand({
        command: psExe,
        args: ['-NoProfile', '-NonInteractive', '-Command', WINDOWS_OPEN_URL_SCRIPT],
        stdin: encodeBase64Json({ url: safeUrl }),
        timeoutMs,
        signal,
      })
      if (res.stdout.trim() !== URL_OK_SENTINEL) throw new Error('Could not open the link')
      return
    }

    if (platform === 'darwin') {
      if (!(await fileExists(DARWIN_OSASCRIPT_PATH))) throw new Error('Could not open the link')
      const res = await runCommand({
        command: DARWIN_OSASCRIPT_PATH,
        args: ['-l', 'JavaScript', '-e', DARWIN_OPEN_URL_SCRIPT],
        stdin: JSON.stringify({ url: safeUrl }),
        timeoutMs,
        signal,
      })
      if (res.stdout.trim() !== URL_OK_SENTINEL) throw new Error('Could not open the link')
      return
    }

    if (platform === 'linux' && hasLinuxDesktopSession(env)) {
      const gio = await resolveFirstExisting(LINUX_GIO_CANDIDATES, fileExists)
      if (gio) {
        await runCommand({ command: gio, args: ['open', '--', safeUrl], timeoutMs, signal })
        return
      }
      const xdg = await resolveFirstExisting(LINUX_XDG_OPEN_CANDIDATES, fileExists)
      if (xdg) {
        await runCommand({ command: xdg, args: [safeUrl], timeoutMs, signal })
        return
      }
    }

    throw new Error('Could not open the link')
  }

  const openFile = async (filePath: string, root: string): Promise<void> => {
    const validTarget = validateLocalActionPath(filePath, platform)
    const validRoot = validateLocalActionPath(root, platform)
    if (!validTarget || !validRoot) throw new Error('invalid_path')

    await openPluginFile(validTarget, validRoot, {
      platform: platform as Platform,
      env,
      openPath: async (resolved) => {
        if (!isSafeOpenableFilePath(resolved)) throw new Error('file_executable')
        const ok = await openLocalPath(resolved, {
          platform,
          env,
          signal,
          timeoutMs: Math.min(timeoutMs, DEFAULT_OPEN_TIMEOUT_MS),
          runCommand: options.runCommand,
          fileExists: options.fileExists,
        })
        if (!ok) throw new Error('file_open_failed')
      },
    })
  }

  const readClipboardAtomic = async (): Promise<{ concealed: boolean; text: string }> => {
    if (platform === 'win32') {
      const psExe = resolveWindowsPowerShellPath(env)
      if (!psExe || !(await fileExists(psExe))) throw new Error('Could not read the clipboard')
      const res = await runCommand({
        command: psExe,
        args: ['-NoProfile', '-NonInteractive', '-STA', '-Command', WINDOWS_CLIPBOARD_READ_SCRIPT],
        stdin: String(PLUGIN_CLIPBOARD_CHARS),
        timeoutMs,
        signal,
      })
      return parseEncodedClipboardOutput(res.stdout)
    }

    if (platform === 'darwin') {
      if (!(await fileExists(DARWIN_OSASCRIPT_PATH)))
        throw new Error('Could not read the clipboard')
      const res = await runCommand({
        command: DARWIN_OSASCRIPT_PATH,
        args: ['-l', 'JavaScript', '-e', DARWIN_CLIPBOARD_READ_SCRIPT],
        timeoutMs,
        signal,
      })
      return parseEncodedClipboardOutput(res.stdout)
    }

    if (platform === 'linux' && hasLinuxDesktopSession(env)) {
      const hasWayland =
        typeof env.WAYLAND_DISPLAY === 'string' && env.WAYLAND_DISPLAY.trim().length > 0
      const hasX11 = typeof env.DISPLAY === 'string' && env.DISPLAY.trim().length > 0
      if (hasWayland) {
        const wlPaste = await resolveFirstExisting(LINUX_WL_PASTE_CANDIDATES, fileExists)
        if (wlPaste) {
          try {
            const res = await runCommand({
              command: wlPaste,
              args: ['--no-newline'],
              timeoutMs,
              signal,
            })
            return { concealed: false, text: res.stdout }
          } catch {
            return { concealed: false, text: '' }
          }
        }
      }
      if (hasX11) {
        const xclip = await resolveFirstExisting(LINUX_XCLIP_CANDIDATES, fileExists)
        if (xclip) {
          try {
            const res = await runCommand({
              command: xclip,
              args: ['-selection', 'clipboard', '-o'],
              timeoutMs,
              signal,
            })
            return { concealed: false, text: res.stdout }
          } catch {
            return { concealed: false, text: '' }
          }
        }
        const xsel = await resolveFirstExisting(LINUX_XSEL_CANDIDATES, fileExists)
        if (xsel) {
          try {
            const res = await runCommand({
              command: xsel,
              args: ['--clipboard', '--output'],
              timeoutMs,
              signal,
            })
            return { concealed: false, text: res.stdout }
          } catch {
            return { concealed: false, text: '' }
          }
        }
      }
    }

    throw new Error('Could not read the clipboard')
  }

  const clipboard: PluginSystemClipboard = {
    async readText(): Promise<string> {
      const result = await readClipboardAtomic()
      if (result.concealed) throw new ConcealedClipboardError()
      return result.text
    },
    async writeText(text: string): Promise<void> {
      if (platform === 'win32') {
        const psExe = resolveWindowsPowerShellPath(env)
        if (!psExe || !(await fileExists(psExe)))
          throw new Error('Could not write to the clipboard')
        const res = await runCommand({
          command: psExe,
          args: [
            '-NoProfile',
            '-NonInteractive',
            '-STA',
            '-Command',
            WINDOWS_CLIPBOARD_WRITE_SCRIPT,
          ],
          stdin: encodeBase64Json({ text }),
          timeoutMs,
          signal,
        })
        if (res.stdout.trim() !== CLIP_WRITE_OK_SENTINEL) {
          throw new Error('Could not write to the clipboard')
        }
        return
      }

      const specs = resolveClipboardCandidates(platform, env)
      const ok = await runClipboardSpecs(specs, text, runCommand, fileExists, timeoutMs, signal)
      if (!ok) throw new Error('Could not write to the clipboard')
    },
  }

  const notify = async (
    words: { title: string; body: string; plugin: string },
    done: { clicked(): void; closed(): void },
  ): Promise<ShownNotice | null> => {
    const formattedTitle = formatPluginNotificationTitle(words.plugin, words.title)
    if (platform === 'win32' && winWorker) {
      // Win32 Shell_NotifyIconW treats an empty szInfo body as dismissing the balloon.
      const displayTitle = words.body.length > 0 ? formattedTitle : words.plugin
      const displayBody = words.body.length > 0 ? words.body : words.title
      return winWorker.showNotification(displayTitle, displayBody, done)
    }

    if (platform === 'darwin') {
      if (!(await fileExists(DARWIN_OSASCRIPT_PATH))) return null
      const res = await runCommand({
        command: DARWIN_OSASCRIPT_PATH,
        args: ['-l', 'JavaScript', '-e', DARWIN_NOTIFY_SCRIPT],
        stdin: JSON.stringify({ title: formattedTitle, body: words.body }),
        timeoutMs,
        signal,
      })
      if (res.stdout.trim() !== NOTIFY_OK_SENTINEL) return null
      return { close: () => undefined }
    }

    if (platform === 'linux' && hasLinuxDesktopSession(env)) {
      const gdbus = await resolveFirstExisting(LINUX_GDBUS_CANDIDATES, fileExists)
      if (!gdbus) return null
      const res = await runCommand({
        command: gdbus,
        args: [
          'call',
          '--session',
          '--dest',
          'org.freedesktop.Notifications',
          '--object-path',
          '/org/freedesktop/Notifications',
          '--method',
          'org.freedesktop.Notifications.Notify',
          'Kettu',
          '0',
          '',
          formattedTitle,
          words.body,
          '[]',
          '{}',
          '-1',
        ],
        timeoutMs,
        signal,
      })
      const match = /\(uint32\s+(\d+),?\)/.exec(res.stdout)
      const noticeId = match?.[1]
      return {
        close: () => {
          if (!noticeId) return
          void runCommand({
            command: gdbus,
            args: [
              'call',
              '--session',
              '--dest',
              'org.freedesktop.Notifications',
              '--object-path',
              '/org/freedesktop/Notifications',
              '--method',
              'org.freedesktop.Notifications.CloseNotification',
              noticeId,
            ],
            timeoutMs: 3_000,
          }).catch(() => undefined)
        },
      }
    }

    return null
  }

  const registry: GlobalShortcutRegistry = {
    async register(accelerator: string, callback: () => void): Promise<boolean> {
      if (platform !== 'win32' || !winWorker) return false
      const spec = acceleratorToWindowsHotKey(accelerator)
      if (!spec) return false
      if (registeredByAccelerator.has(accelerator)) return false
      const id = await winWorker.registerHotKey(spec, callback)
      if (id === null) return false
      registeredByAccelerator.set(accelerator, id)
      return true
    },
    async unregister(accelerator: string): Promise<void> {
      const id = registeredByAccelerator.get(accelerator)
      registeredByAccelerator.delete(accelerator)
      if (id !== undefined && winWorker) {
        await winWorker.unregisterHotKey(id)
      }
    },
    isRegistered(accelerator: string): boolean {
      return registeredByAccelerator.has(accelerator)
    },
  }

  const showKettu = (): void => {
    if (options.showKettu) {
      options.showKettu()
      return
    }
    if (platform === 'win32' && winWorker && Number.isSafeInteger(parentPid) && parentPid > 0) {
      void winWorker.focusPid(parentPid).catch(() => undefined)
      return
    }
    if (platform === 'darwin' && Number.isSafeInteger(parentPid) && parentPid > 0) {
      void runCommand({
        command: DARWIN_OSASCRIPT_PATH,
        args: ['-l', 'JavaScript', '-e', DARWIN_FOCUS_PID_SCRIPT],
        stdin: String(parentPid),
        timeoutMs: 3_000,
        signal,
      }).catch(() => undefined)
    }
  }

  const close = async (): Promise<void> => {
    registeredByAccelerator.clear()
    await winWorker?.close()
  }

  return {
    supports,
    notify,
    openUrl,
    openFile,
    clipboard,
    registry,
    showKettu,
    close,
  }
}
