// @ts-check
// Build and verify the native desktop installer for the current platform and architecture:
//   - Windows: NSIS setup executable (Oinas-<version>-<arch>-setup.exe)
//   - macOS:   DMG containing ad-hoc signed Oinas.app (Oinas-<version>-<arch>.dmg)
//   - Linux:   Debian package installing into /opt/Oinas (Oinas-<version>-<debArch>.deb)
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import {
  accessSync,
  appendFileSync,
  chmodSync,
  closeSync,
  constants,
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
import { dirname, join, resolve } from 'node:path'
import { installerArtifact } from './release.mjs'

const target = `${process.platform}-${process.arch}`
assert.equal(target, process.argv[2], 'The runner must match the desktop target')

const root = resolve(import.meta.dirname, '../..')
const dist = join(root, 'dist')
const pkgName = `Oinas-GPUI-${target}`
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
const filename = installerArtifact(target, version)
const outFile = join(dist, filename)
const unixHelpers = ['kettu-browser-host', 'kettu-mcp-bridge', 'kettu-web-surface']
const scriptHost = 'gpui-html-script-host'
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
  const suffix = process.platform === 'win32' ? '.exe' : ''
  const host = join(dirname(executable), scriptHost + suffix)
  assert(lstatSync(host).isFile() && statSync(host).size > 0, 'Expected the HTML script host')
  if (!suffix) accessSync(host, constants.X_OK)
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
    'live-host.cjs',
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
  if (process.platform !== 'win32') {
    for (const name of unixHelpers) {
      accessSync(join(runtime, name), constants.X_OK)
    }
  }

  const output = execFileSync(executable, ['--version'], {
    cwd: noticesDir,
    encoding: 'utf8',
    windowsHide: true,
  })
  assert.equal(output.trim(), `Oinas GPUI ${version} (standalone)`)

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
  const installDir = join(stage, 'Oinas')
  try {
    // In NSIS, /D=<dir> must be the final argument and unquoted.
    execFileSync(outFile, ['/S', `/D=${installDir}`], { windowsHide: true })
    assertNoElectron(installDir)
    assert(statSync(join(installDir, 'Uninstall.exe')).isFile(), 'Expected Uninstall.exe')
    verifyInstalledLayout({
      executable: join(installDir, 'Oinas.exe'),
      noticesDir: installDir,
      runtime: join(installDir, 'runtime'),
    })
    // _?=<dir> forces the NSIS uninstaller to run synchronously in place.
    execFileSync(join(installDir, 'Uninstall.exe'), ['/S', `_?=${installDir}`], {
      windowsHide: true,
    })
    assert(!existsSync(join(installDir, 'Oinas.exe')), 'Uninstaller should remove Oinas.exe')
    assert(
      !existsSync(join(installDir, scriptHost + '.exe')),
      'Uninstaller left the HTML script host',
    )
  } finally {
    rmSync(stage, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
  }
}

/** @param {string} outIcns */
function buildMacIcns(outIcns) {
  const work = mkdtempSync(join(tmpdir(), 'kettu-icns-'))
  try {
    const iconset = join(work, 'Oinas.iconset')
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
    copyFileSync(join(root, 'build', 'icon.png'), join(iconset, 'icon_512x512@2x.png'))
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
    const appDir = join(dmgRoot, 'Oinas.app')
    const contentsDir = join(appDir, 'Contents')
    const macosDir = join(contentsDir, 'MacOS')
    const resourcesDir = join(contentsDir, 'Resources')
    mkdirSync(macosDir, { recursive: true })
    mkdirSync(resourcesDir, { recursive: true })

    copyFileSync(join(sourceDir, 'Oinas'), join(macosDir, 'Oinas'))
    chmodSync(join(macosDir, 'Oinas'), 0o755)
    copyFileSync(join(sourceDir, scriptHost), join(macosDir, scriptHost))
    chmodSync(join(macosDir, scriptHost), 0o755)
    execFileSync('codesign', ['--force', '--sign', '-', join(macosDir, scriptHost)], {
      stdio: 'inherit',
    })
    cpSync(join(sourceDir, 'runtime'), join(resourcesDir, 'runtime'), {
      recursive: true,
      verbatimSymlinks: true,
    })
    for (const file of ['LICENSE', 'LICENSE-EXCEPTION', 'rust-notices.txt']) {
      copyFileSync(join(sourceDir, file), join(resourcesDir, file))
    }
    buildMacIcns(join(resourcesDir, 'Oinas.icns'))

    const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Oinas</string>
  <key>CFBundleExecutable</key>
  <string>Oinas</string>
  <key>CFBundleIconFile</key>
  <string>Oinas</string>
  <key>CFBundleIdentifier</key>
  <string>sh.kettu.app</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Oinas</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${version}</string>
  <key>CFBundleVersion</key>
  <string>${version}</string>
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

    // Sign nested Mach-O binaries before sealing the app. The host verifies the
    // upstream universal Cua Driver against its original binary.sha256 at runtime.
    const driver = join(resourcesDir, 'runtime', 'cua-driver', 'cua-driver')
    const machoMagics = new Set([
      0xfeedface, 0xfeedfacf, 0xcefaedfe, 0xcffaedfe, 0xcafebabe, 0xbebafeca, 0xcafebabf,
      0xbfbafeca,
    ])
    const magicBuf = Buffer.alloc(4)
    for (const entry of readdirSync(resourcesDir, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile()) continue
      const full = join(entry.parentPath, entry.name)
      if (full === driver) continue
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
      ['create', '-volname', 'Oinas', '-srcfolder', dmgRoot, '-ov', '-format', 'UDZO', outFile],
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
    const mountedApp = join(mount, 'Oinas.app')
    execFileSync('codesign', ['--verify', '--deep', '--strict', mountedApp], { stdio: 'inherit' })
    const originalDriver = join(sourceDir, 'runtime/cua-driver/cua-driver')
    if (existsSync(originalDriver)) {
      const mountedDriver = join(mountedApp, 'Contents/Resources/runtime/cua-driver/cua-driver')
      assert(
        readFileSync(mountedDriver).equals(readFileSync(originalDriver)),
        'Signing the app must preserve the original Cua Driver binary',
      )
    }
    assertNoElectron(mountedApp)
    assert(statSync(join(mountedApp, 'Contents/Info.plist')).isFile())
    assert(
      readFileSync(join(mountedApp, 'Contents/Info.plist'), 'utf8').includes(
        '<string>kettu</string>',
      ),
      'Expected kettu URL scheme in Info.plist',
    )
    assert(statSync(join(mountedApp, 'Contents/Resources/Oinas.icns')).isFile())
    assert.equal(readlinkSync(join(mount, 'Applications')), '/Applications')
    verifyInstalledLayout({
      executable: join(mountedApp, 'Contents/MacOS/Oinas'),
      noticesDir: join(mountedApp, 'Contents/Resources'),
      runtime: join(mountedApp, 'Contents/Resources/runtime'),
    })
  } finally {
    if (mounted) execFileSync('hdiutil', ['detach', mount, '-force'], { stdio: 'inherit' })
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

/**
 * Derive minimum library versions from the actual binaries on each runner.
 * @param {string} stage
 * @param {string} optDir
 */
function linuxDependencies(stage, optDir) {
  // dpkg-shlibdeps reads source package names from debian/control.
  writeFileSync(
    join(stage, 'debian/control'),
    'Source: kettu\n\nPackage: kettu\nArchitecture: any\n',
  )
  const runtime = join(optDir, 'runtime')
  const driver = join(runtime, 'cua-driver/cua-driver')
  const output = execFileSync(
    'dpkg-shlibdeps',
    [
      '-O',
      join(optDir, 'Oinas'),
      join(optDir, scriptHost),
      ...['node', 'kettu-host.node', ...unixHelpers].map((name) => join(runtime, name)),
      ...(existsSync(driver) ? [driver] : []),
    ],
    { cwd: stage, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] },
  )
  const linked = /^shlibs:Depends=(.+)$/m.exec(output)?.[1]
  assert(linked, 'dpkg-shlibdeps did not report any runtime dependencies')
  // GPUI also opens display and graphics libraries dynamically.
  const packages = new Set(linked.split(', ').map((dep) => dep.split(' ')[0]))
  const display = [
    'libx11-xcb1',
    'libxcb1',
    'libxkbcommon-x11-0',
    'libwayland-client0',
    'libvulkan1',
  ]
  return [linked, ...display.filter((name) => !packages.has(name))].join(', ')
}

function buildLinuxInstaller() {
  assertNoElectron(sourceDir)
  const debArch = process.arch === 'arm64' ? 'arm64' : 'amd64'
  // Match the GPUI app_id for Wayland and the window's WM_CLASS for X11.
  const appId = 'sh.kettu.gpui'
  const stage = mkdtempSync(join(tmpdir(), 'kettu-linux-deb-'))
  try {
    const pkgRoot = join(stage, 'debian', 'kettu')
    const debianDir = join(pkgRoot, 'DEBIAN')
    const optDir = join(pkgRoot, 'opt', 'Oinas')
    const binDir = join(pkgRoot, 'usr', 'bin')
    const appsDir = join(pkgRoot, 'usr', 'share', 'applications')
    mkdirSync(debianDir, { recursive: true })
    mkdirSync(optDir, { recursive: true })
    mkdirSync(binDir, { recursive: true })
    mkdirSync(appsDir, { recursive: true })

    cpSync(sourceDir, optDir, { recursive: true, verbatimSymlinks: true })
    chmodSync(join(optDir, 'Oinas'), 0o755)
    chmodSync(join(optDir, scriptHost), 0o755)
    chmodSync(join(optDir, 'runtime', 'node'), 0o755)
    chmodSync(join(optDir, 'runtime', 'kettu-web-surface'), 0o755)
    symlinkSync('/opt/Oinas/Oinas', join(binDir, 'oinas'))

    const desktopEntry = `[Desktop Entry]
Name=Oinas
Comment=Desktop workbench for terminal coding agents
Exec=/opt/Oinas/Oinas %U
Icon=oinas
Terminal=false
Type=Application
Categories=Development;IDE;
MimeType=x-scheme-handler/kettu;
StartupWMClass=${appId}
`
    writeFileSync(join(appsDir, `${appId}.desktop`), desktopEntry, 'utf8')

    const iconsSrc = join(root, 'build', 'icons')
    for (const size of ['16', '24', '32', '48', '64', '128', '256', '512']) {
      const targetIconDir = join(pkgRoot, 'usr/share/icons/hicolor', `${size}x${size}`, 'apps')
      mkdirSync(targetIconDir, { recursive: true })
      copyFileSync(join(iconsSrc, `${size}x${size}.png`), join(targetIconDir, 'oinas.png'))
    }

    const dependencies = linuxDependencies(stage, optDir)
    const installedSizeKiB = Math.max(1, Math.ceil(directorySizeBytes(pkgRoot) / 1024))
    // Keep the package ID so dpkg upgrades older GPUI installations in place.
    const control = `Package: kettu
Version: ${version}
Section: devel
Priority: optional
Architecture: ${debArch}
Maintainer: Ariember <353203063+Ariember@users.noreply.github.com>
Homepage: https://github.com/Ariember/Oinas
Installed-Size: ${installedSizeKiB}
Depends: ${dependencies}
Description: Oinas desktop workbench for terminal coding agents
 Native Rust + GPUI desktop workbench with bundled local agent host runtime.
`
    writeFileSync(join(debianDir, 'control'), control, 'utf8')

    execFileSync('dpkg-deb', ['--root-owner-group', '--build', pkgRoot, outFile], {
      stdio: 'inherit',
    })
    const stat = statSync(outFile)
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${outFile}`)

    // Smoke-test .deb metadata and extracted layout without mutating the runner's system paths.
    for (const [field, expected] of Object.entries({
      Package: 'kettu',
      Version: version,
      Architecture: debArch,
      Depends: dependencies,
    })) {
      const value = execFileSync('dpkg-deb', ['--field', outFile, field], { encoding: 'utf8' })
      assert.equal(value.trim(), expected, `Unexpected ${field} in deb metadata`)
    }

    const extracted = join(stage, 'extracted')
    mkdirSync(extracted)
    execFileSync('dpkg-deb', ['-x', outFile, extracted], { stdio: 'inherit' })
    const installedOpt = join(extracted, 'opt', 'Oinas')
    assertNoElectron(installedOpt)
    assert.equal(readlinkSync(join(extracted, 'usr/bin/oinas')), '/opt/Oinas/Oinas')
    const desktopFile = join(extracted, 'usr/share/applications', `${appId}.desktop`)
    execFileSync('desktop-file-validate', [desktopFile], { stdio: 'inherit' })
    assert(
      readFileSync(desktopFile, 'utf8').includes('MimeType=x-scheme-handler/kettu;'),
      'Expected the kettu URL scheme handler in the desktop entry',
    )
    assert(statSync(join(extracted, 'usr/share/icons/hicolor/512x512/apps/oinas.png')).isFile())
    verifyInstalledLayout({
      executable: join(installedOpt, 'Oinas'),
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
if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `path=dist/${filename}\n`)
