// @ts-check
// Build and verify the native desktop installer for the current platform and architecture:
//   - Windows: NSIS setup executable (Kettu-<version>-<arch>-setup.exe)
//   - macOS:   DMG containing ad-hoc signed Kettu.app (Kettu-<version>-<arch>.dmg)
//   - Linux:   Debian package installing into /opt/Kettu (Kettu-<version>-<debArch>.deb)
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import {
  chmodSync,
  closeSync,
  copyFileSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  readSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { installerArtifact } from './release.mjs'

const target = `${process.platform}-${process.arch}`
assert.equal(target, process.argv[2], 'The runner must match the desktop target')

const root = resolve(import.meta.dirname, '../..')
const dist = join(root, 'dist')
const pkgName = `Kettu-GPUI-${target}`
const { version } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'))
assert.match(version, /^\d+\.\d+\.\d+$/, `Expected X.Y.Z version, got ${version}`)

// package:gpui appends a suffix if the destination already exists. Never ship a stale copy.
const packages = readdirSync(dist, { withFileTypes: true }).filter(
  (entry) => entry.isDirectory() && entry.name.startsWith(pkgName),
)
assert.deepEqual(
  packages.map((entry) => entry.name),
  [pkgName],
  'Expected one fresh desktop package',
)

const sourceDir = join(dist, pkgName)
const outFile = join(dist, installerArtifact(target, version))
assert(!existsSync(outFile), `Installer already exists: ${outFile}`)

/** @param {string} dir */
function assertNoElectron(dir) {
  for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
    assert.doesNotMatch(entry.name, /^(?:electron(?:\.exe|\.app)?|chrome_elf\.dll|.*\.asar)$/i)
  }
}

/**
 * Verifies the installed executable, required notices/workers, `--version`, and host kernel.
 * @param {{ executable: string, noticesDir: string, runtime: string }} layout
 */
function verifyInstalledLayout({ executable, noticesDir, runtime }) {
  const windows = process.platform === 'win32'
  const suffix = windows ? '.exe' : ''
  for (const file of ['LICENSE', 'LICENSE-EXCEPTION', 'rust-notices.txt']) {
    const stat = statSync(join(noticesDir, file))
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${file}`)
  }
  for (const file of [
    'LICENSE-node',
    'third-party-notices.txt',
    'kettu-host.node',
    'LICENSE-Pinara',
    'desktop.cjs',
    'kettu-browser-host' + suffix,
    'thread-worker.cjs',
    'usage-worker.cjs',
    'session-router.cjs',
    'agy-worker.cjs',
    'cline-host.cjs',
    'plugin-host.cjs',
    'agents-cli.cjs',
    'kettu-mcp-bridge' + suffix,
    ...(process.platform === 'win32' ? [] : ['kettu-web-surface']),
    'quickjs.wasm',
    'device-worker.cjs',
  ]) {
    const stat = statSync(join(runtime, file))
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty runtime/${file}`)
  }

  const output = execFileSync(executable, ['--version'], {
    cwd: noticesDir,
    encoding: 'utf8',
    windowsHide: true,
  })
  assert.equal(output.trim(), `Kettu GPUI ${version} (standalone)`)

  const nodeTarget = execFileSync(
    join(runtime, 'node' + suffix),
    [
      '--no-global-search-paths',
      '-r',
      join(runtime, 'kettu-host.node'),
      '-p',
      "process.platform + '-' + process.arch",
    ],
    {
      cwd: runtime,
      encoding: 'utf8',
      windowsHide: true,
      env: { ...process.env, NODE_OPTIONS: undefined, NODE_PATH: undefined },
    },
  )
  assert.equal(nodeTarget.trim(), target)
}

/** @returns {string} */
function findMakensis() {
  for (const candidate of [
    process.env.MAKENSIS,
    'C:\\Program Files (x86)\\NSIS\\makensis.exe',
    'C:\\Program Files\\NSIS\\makensis.exe',
  ]) {
    if (candidate && existsSync(candidate)) return candidate
  }
  return 'makensis'
}

function buildWindowsInstaller() {
  assertNoElectron(sourceDir)
  const makensis = findMakensis()
  const script = join(root, 'build', 'installer.nsi')
  const icon = join(root, 'build', 'icon.ico')
  execFileSync(
    makensis,
    [
      `/DAPP_VERSION=${version}`,
      `/DVI_VERSION=${version}.0`,
      `/DARCH=${process.arch}`,
      `/DSOURCE_DIR=${sourceDir}`,
      `/DOUT_FILE=${outFile}`,
      `/DICON_FILE=${icon}`,
      script,
    ],
    { cwd: root, stdio: 'inherit', windowsHide: true },
  )
  const stat = statSync(outFile)
  assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${outFile}`)

  // Smoke-test silent install and silent uninstall in a clean temp directory.
  const stage = mkdtempSync(join(tmpdir(), 'kettu-win-install-'))
  const installDir = join(stage, 'Kettu')
  try {
    // In NSIS, /D=<dir> must be the final argument and unquoted.
    execFileSync(outFile, ['/S', `/D=${installDir}`], { windowsHide: true })
    assertNoElectron(installDir)
    assert(statSync(join(installDir, 'Uninstall.exe')).isFile(), 'Expected Uninstall.exe')
    verifyInstalledLayout({
      executable: join(installDir, 'Kettu.exe'),
      noticesDir: installDir,
      runtime: join(installDir, 'runtime'),
    })
    // _?=<dir> forces the NSIS uninstaller to run synchronously in place.
    execFileSync(join(installDir, 'Uninstall.exe'), ['/S', `_?=${installDir}`], {
      windowsHide: true,
    })
    assert(!existsSync(join(installDir, 'Kettu.exe')), 'Uninstaller should remove Kettu.exe')
  } finally {
    rmSync(stage, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
  }
}

/** @param {string} value */
function xmlEscape(value) {
  return value.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

/** @param {string} outIcns */
function buildMacIcns(outIcns) {
  const work = mkdtempSync(join(tmpdir(), 'kettu-icns-'))
  try {
    const iconset = join(work, 'Kettu.iconset')
    mkdirSync(iconset)
    const iconsDir = join(root, 'build', 'icons')
    /** @type {Array<[string, string]>} */
    const mapping = [
      ['16x16.png', 'icon_16x16.png'],
      ['32x32.png', 'icon_16x16@2x.png'],
      ['32x32.png', 'icon_32x32.png'],
      ['64x64.png', 'icon_32x32@2x.png'],
      ['128x128.png', 'icon_128x128.png'],
      ['256x256.png', 'icon_128x128@2x.png'],
      ['256x256.png', 'icon_256x256.png'],
      ['512x512.png', 'icon_256x256@2x.png'],
      ['512x512.png', 'icon_512x512.png'],
    ]
    for (const [src, dst] of mapping) {
      copyFileSync(join(iconsDir, src), join(iconset, dst))
    }
    execFileSync('sips', [
      '-z',
      '1024',
      '1024',
      join(root, 'build', 'icon.png'),
      '--out',
      join(iconset, 'icon_512x512@2x.png'),
    ])
    execFileSync('iconutil', ['-c', 'icns', iconset, '-o', outIcns])
  } finally {
    rmSync(work, { recursive: true, force: true, maxRetries: 3 })
  }
}

function buildMacInstaller() {
  assertNoElectron(sourceDir)
  const stage = mkdtempSync(join(tmpdir(), 'kettu-mac-dmg-'))
  const mount = join(stage, 'mount')
  let mounted = false
  try {
    const dmgRoot = join(stage, 'dmg')
    const appDir = join(dmgRoot, 'Kettu.app')
    const contentsDir = join(appDir, 'Contents')
    const macosDir = join(contentsDir, 'MacOS')
    const resourcesDir = join(contentsDir, 'Resources')
    mkdirSync(macosDir, { recursive: true })
    mkdirSync(resourcesDir, { recursive: true })

    copyFileSync(join(sourceDir, 'Kettu'), join(macosDir, 'Kettu'))
    chmodSync(join(macosDir, 'Kettu'), 0o755)
    cpSync(join(sourceDir, 'runtime'), join(resourcesDir, 'runtime'), {
      recursive: true,
      verbatimSymlinks: true,
    })
    for (const file of ['LICENSE', 'LICENSE-EXCEPTION', 'rust-notices.txt']) {
      copyFileSync(join(sourceDir, file), join(resourcesDir, file))
    }
    buildMacIcns(join(resourcesDir, 'Kettu.icns'))

    const safeVersion = xmlEscape(version)
    const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Kettu</string>
  <key>CFBundleExecutable</key>
  <string>Kettu</string>
  <key>CFBundleIconFile</key>
  <string>Kettu</string>
  <key>CFBundleIdentifier</key>
  <string>sh.kettu.app</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Kettu</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${safeVersion}</string>
  <key>CFBundleVersion</key>
  <string>${safeVersion}</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeRole</key>
      <string>Viewer</string>
      <key>CFBundleURLName</key>
      <string>sh.kettu.app</string>
      <key>CFBundleURLSchemes</key>
      <array>
        <string>kettu</string>
      </array>
    </dict>
  </array>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
  <key>NSAppleEventsUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to use AppleScript.</string>
  <key>NSCameraUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to access the camera.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to access the microphone.</string>
  <key>NSDesktopFolderUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to access files in your Desktop folder.</string>
  <key>NSDocumentsFolderUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to access files in your Documents folder.</string>
  <key>NSDownloadsFolderUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to access files in your Downloads folder.</string>
  <key>NSRemovableVolumesUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to access files on a removable volume.</string>
  <key>NSNetworkVolumesUsageDescription</key>
  <string>A command that an agent or the terminal runs wants to access files on a network volume.</string>
</dict>
</plist>
`
    writeFileSync(join(contentsDir, 'Info.plist'), plist, 'utf8')

    // Ad-hoc sign nested Mach-O binaries first, then seal Kettu.app so macOS Gatekeeper
    // offers Open Anyway instead of reporting the bundle as damaged.
    const machoMagics = new Set([
      0xfeedface, 0xfeedfacf, 0xcefaedfe, 0xcffaedfe, 0xcafebabe, 0xbebafeca,
    ])
    const magicBuf = Buffer.alloc(4)
    for (const entry of readdirSync(resourcesDir, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile()) continue
      const full = join(entry.parentPath, entry.name)
      const fd = openSync(full, 'r')
      let read = 0
      try {
        read = readSync(fd, magicBuf, 0, 4, 0)
      } finally {
        closeSync(fd)
      }
      if (read === 4 && machoMagics.has(magicBuf.readUInt32BE(0))) {
        execFileSync('codesign', ['--force', '--sign', '-', full], { stdio: 'inherit' })
      }
    }
    execFileSync('codesign', ['--force', '--sign', '-', appDir], { stdio: 'inherit' })
    symlinkSync('/Applications', join(dmgRoot, 'Applications'))

    execFileSync(
      'hdiutil',
      ['create', '-volname', 'Kettu', '-srcfolder', dmgRoot, '-ov', '-format', 'UDZO', outFile],
      { stdio: 'inherit' },
    )
    const stat = statSync(outFile)
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${outFile}`)

    // Smoke-test the mounted DMG contents.
    mkdirSync(mount)
    execFileSync('hdiutil', ['attach', '-nobrowse', '-readonly', '-mountpoint', mount, outFile], {
      stdio: 'inherit',
    })
    mounted = true
    const mountedApp = join(mount, 'Kettu.app')
    assertNoElectron(mountedApp)
    assert(statSync(join(mountedApp, 'Contents/Info.plist')).isFile())
    assert(
      readFileSync(join(mountedApp, 'Contents/Info.plist'), 'utf8').includes(
        '<string>kettu</string>',
      ),
      'Expected kettu URL scheme in Info.plist',
    )
    assert(statSync(join(mountedApp, 'Contents/Resources/Kettu.icns')).isFile())
    assert.equal(readlinkSync(join(mount, 'Applications')), '/Applications')
    verifyInstalledLayout({
      executable: join(mountedApp, 'Contents/MacOS/Kettu'),
      noticesDir: join(mountedApp, 'Contents/Resources'),
      runtime: join(mountedApp, 'Contents/Resources/runtime'),
    })
  } finally {
    if (mounted) {
      try {
        execFileSync('hdiutil', ['detach', mount, '-force'], { stdio: 'ignore' })
      } catch {
        // Ignore cleanup failure if already detached.
      }
    }
    rmSync(stage, { recursive: true, force: true, maxRetries: 3 })
  }
}

/** @param {string} dir */
function directorySizeBytes(dir) {
  let total = 0
  for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue
    const full = join(entry.parentPath, entry.name)
    total += lstatSync(full).size
  }
  return total
}

function buildLinuxInstaller() {
  assertNoElectron(sourceDir)
  const debArch = process.arch === 'arm64' ? 'arm64' : 'amd64'
  const stage = mkdtempSync(join(tmpdir(), 'kettu-linux-deb-'))
  try {
    const pkgRoot = join(stage, 'pkg')
    const debianDir = join(pkgRoot, 'DEBIAN')
    const optDir = join(pkgRoot, 'opt', 'Kettu')
    const binDir = join(pkgRoot, 'usr', 'bin')
    const appsDir = join(pkgRoot, 'usr', 'share', 'applications')
    mkdirSync(debianDir, { recursive: true })
    mkdirSync(optDir, { recursive: true })
    mkdirSync(binDir, { recursive: true })
    mkdirSync(appsDir, { recursive: true })

    cpSync(sourceDir, optDir, { recursive: true, verbatimSymlinks: true })
    chmodSync(join(optDir, 'Kettu'), 0o755)
    chmodSync(join(optDir, 'runtime', 'node'), 0o755)
    chmodSync(join(optDir, 'runtime', 'kettu-web-surface'), 0o755)
    symlinkSync('/opt/Kettu/Kettu', join(binDir, 'kettu'))

    const desktopEntry = `[Desktop Entry]
Name=Kettu
Comment=Desktop workbench for terminal coding agents
Exec=/opt/Kettu/Kettu %U
Icon=kettu
Terminal=false
Type=Application
Categories=Development;IDE;
MimeType=x-scheme-handler/kettu;
StartupWMClass=kettu
`
    writeFileSync(join(appsDir, 'kettu.desktop'), desktopEntry, 'utf8')

    const iconsSrc = join(root, 'build', 'icons')
    for (const size of ['16', '24', '32', '48', '64', '128', '256', '512']) {
      const targetIconDir = join(pkgRoot, 'usr/share/icons/hicolor', `${size}x${size}`, 'apps')
      mkdirSync(targetIconDir, { recursive: true })
      copyFileSync(join(iconsSrc, `${size}x${size}.png`), join(targetIconDir, 'kettu.png'))
    }

    const installedSizeKiB = Math.max(1, Math.ceil(directorySizeBytes(pkgRoot) / 1024))
    const control = `Package: kettu
Version: ${version}
Section: devel
Priority: optional
Architecture: ${debArch}
Maintainer: Ariember <https://github.com/Ariember/Kettu>
Homepage: https://github.com/Ariember/Kettu
Installed-Size: ${installedSizeKiB}
Depends: libfontconfig1, libfreetype6, libxkbcommon0, libxkbcommon-x11-0, libxcb1, libwayland-client0, libwebkit2gtk-4.1-0
Description: Kettu desktop workbench for terminal coding agents
 Native Rust + GPUI desktop workbench with bundled local agent host runtime.
`
    writeFileSync(join(debianDir, 'control'), control, 'utf8')

    const refreshDesktop = `#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
`
    for (const hook of ['postinst', 'postrm']) {
      const hookPath = join(debianDir, hook)
      writeFileSync(hookPath, refreshDesktop, 'utf8')
      chmodSync(hookPath, 0o755)
    }

    execFileSync('dpkg-deb', ['--root-owner-group', '--build', pkgRoot, outFile], {
      stdio: 'inherit',
    })
    const stat = statSync(outFile)
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${outFile}`)

    // Smoke-test .deb metadata and extracted layout without mutating the runner's system paths.
    const info = execFileSync('dpkg-deb', ['--info', outFile], { encoding: 'utf8' })
    assert(info.includes(`Package: kettu`), 'Expected Package: kettu in deb metadata')
    assert(info.includes(`Version: ${version}`), 'Expected matching Version in deb metadata')
    assert(info.includes(`Architecture: ${debArch}`), 'Expected matching Architecture in deb')

    const extracted = join(stage, 'extracted')
    mkdirSync(extracted)
    execFileSync('dpkg-deb', ['-x', outFile, extracted], { stdio: 'inherit' })
    const installedOpt = join(extracted, 'opt', 'Kettu')
    assertNoElectron(installedOpt)
    assert.equal(readlinkSync(join(extracted, 'usr/bin/kettu')), '/opt/Kettu/Kettu')
    assert(statSync(join(extracted, 'usr/share/applications/kettu.desktop')).isFile())
    assert(
      readFileSync(join(extracted, 'usr/share/applications/kettu.desktop'), 'utf8').includes(
        'MimeType=x-scheme-handler/kettu;',
      ),
      'Expected kettu URL scheme handler in kettu.desktop',
    )
    assert(statSync(join(extracted, 'usr/share/icons/hicolor/512x512/apps/kettu.png')).isFile())
    verifyInstalledLayout({
      executable: join(installedOpt, 'Kettu'),
      noticesDir: installedOpt,
      runtime: join(installedOpt, 'runtime'),
    })
  } finally {
    rmSync(stage, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (process.platform === 'win32') {
  buildWindowsInstaller()
} else if (process.platform === 'darwin') {
  buildMacInstaller()
} else if (process.platform === 'linux') {
  buildLinuxInstaller()
} else {
  throw new Error(`Unsupported installer target: ${target}`)
}
console.log(`Built and verified ${outFile}`)
