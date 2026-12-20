#!/usr/bin/env bash
# Run nox LSP typecheck across workspace Narra files

set -euo pipefail

resolve_root() {
  if [[ -n ${DEVENV_ROOT:-} ]]; then
    printf '%s\n' "${DEVENV_ROOT}"
    return
  fi
  local script_dir
  script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
  cd -- "${script_dir}/.." && pwd
}

main() {
  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  exec node --input-type=module - "${root_dir}" "$@" <<'EOF'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const SKIP_DIRS = new Set(['.git', '.narra', 'target', 'build', 'node_modules'])
const PACKAGE_HEADER_RE = /^\s*\[package\]\s*(?:#.*)?$/m
const SEVERITY_LABEL = new Map([
  [1, 'error'],
  [2, 'warning'],
  [3, 'info'],
  [4, 'hint'],
])

const [, rootArg, ...rawTargets] = process.argv
const rootDir = path.resolve(rootArg)
const targets = rawTargets.length > 0 ? rawTargets : [rootDir]

function collectNraFiles(targetPath, out) {
  let stat
  try {
    stat = fs.lstatSync(targetPath)
  } catch (err) {
    console.error(`${targetPath}: ${err.message}`)
    process.exit(2)
  }
  if (stat.isSymbolicLink()) {
    return
  }
  if (stat.isFile()) {
    if (targetPath.endsWith('.nra')) {
      out.add(fs.realpathSync(targetPath))
    }
    return
  }
  if (!stat.isDirectory()) {
    return
  }
  for (const entry of fs.readdirSync(targetPath, { withFileTypes: true })) {
    if (entry.isDirectory() && (SKIP_DIRS.has(entry.name) || entry.name.startsWith('.devenv'))) {
      continue
    }
    collectNraFiles(path.join(targetPath, entry.name), out)
  }
}

function findPackageRoot(filePath) {
  let dir = path.dirname(filePath)
  while (true) {
    const manifest = path.join(dir, 'narra.toml')
    if (fs.existsSync(manifest) && PACKAGE_HEADER_RE.test(fs.readFileSync(manifest, 'utf8'))) {
      return dir
    }
    const parent = path.dirname(dir)
    if (parent === dir) {
      return null
    }
    dir = parent
  }
}

function selectOpenFiles(files) {
  const pkgRepresentatives = new Map()
  const standalone = []
  for (const file of files) {
    const pkgRoot = findPackageRoot(file)
    const srcPrefix = pkgRoot === null ? null : path.join(pkgRoot, 'src') + path.sep
    if (srcPrefix !== null && file.startsWith(srcPrefix)) {
      if (!pkgRepresentatives.has(pkgRoot)) {
        pkgRepresentatives.set(pkgRoot, file)
      }
    } else {
      standalone.push(file)
    }
  }
  return [...pkgRepresentatives.values(), ...standalone]
}

function encodeFrame(message) {
  const body = Buffer.from(JSON.stringify(message), 'utf8')
  const header = Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, 'ascii')
  return Buffer.concat([header, body])
}

function parseFrames(buffer) {
  const messages = []
  let offset = 0
  while (offset < buffer.length) {
    const headerEnd = buffer.indexOf('\r\n\r\n', offset)
    if (headerEnd === -1) {
      throw new Error('incomplete LSP frame header from nox')
    }
    const header = buffer.subarray(offset, headerEnd).toString('ascii')
    const match = header.match(/^Content-Length:\s*(\d+)$/im)
    if (!match) {
      throw new Error(`missing Content-Length header from nox: ${header}`)
    }
    const length = Number(match[1])
    const bodyStart = headerEnd + 4
    const bodyEnd = bodyStart + length
    if (bodyEnd > buffer.length) {
      throw new Error('truncated LSP frame body from nox')
    }
    messages.push(JSON.parse(buffer.subarray(bodyStart, bodyEnd).toString('utf8')))
    offset = bodyEnd
  }
  return messages
}

function formatDisplayPath(filePath) {
  const rel = path.relative(process.cwd(), filePath)
  if (rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel)) {
    return rel
  }
  return filePath
}

const fileSet = new Set()
for (const target of targets) {
  collectNraFiles(target, fileSet)
}
const files = [...fileSet].sort()
if (files.length === 0) {
  process.exit(0)
}

const openFiles = selectOpenFiles(files)
const frames = [
  encodeFrame({
    jsonrpc: '2.0',
    id: 1,
    method: 'initialize',
    params: {
      processId: null,
      rootUri: pathToFileURL(rootDir).href,
      capabilities: {
        general: {
          positionEncodings: ['utf-8'],
        },
      },
      initializationOptions: {
        lint: false,
      },
    },
  }),
  encodeFrame({ jsonrpc: '2.0', method: 'initialized', params: {} }),
  ...openFiles.map((file) =>
    encodeFrame({
      jsonrpc: '2.0',
      method: 'textDocument/didOpen',
      params: {
        textDocument: {
          uri: pathToFileURL(file).href,
          languageId: 'narra',
          version: 1,
          text: fs.readFileSync(file, 'utf8'),
        },
      },
    }),
  ),
  encodeFrame({ jsonrpc: '2.0', id: 2, method: 'shutdown', params: null }),
  encodeFrame({ jsonrpc: '2.0', method: 'exit', params: null }),
]

const res = spawnSync('nox', ['lsp', '--serial', '--full'], {
  input: Buffer.concat(frames),
  maxBuffer: 64 * 1024 * 1024,
})
if (res.error) {
  console.error(`failed to run nox: ${res.error.message}`)
  process.exit(2)
}
if (res.status !== 0) {
  if (res.stderr.length > 0) {
    process.stderr.write(res.stderr)
  }
  console.error(`nox lsp exited with status ${res.status}`)
  process.exit(2)
}

// Overwrite per URI because opening a dependency also republishes its dependent packages
const latestByUri = new Map()
for (const msg of parseFrames(res.stdout)) {
  if (msg.error) {
    console.error(`nox lsp error: ${JSON.stringify(msg.error)}`)
    process.exit(2)
  }
  if (msg.method === 'textDocument/publishDiagnostics') {
    latestByUri.set(msg.params.uri, msg.params.diagnostics)
  }
}

const missing = files.filter((file) => !latestByUri.has(pathToFileURL(file).href))
if (missing.length > 0) {
  console.error(`nox lsp did not report diagnostics for:\n${missing.join('\n')}`)
  process.exit(2)
}

const entries = []
for (const [uri, diagnostics] of latestByUri) {
  const filePath = fileURLToPath(uri)
  for (const diag of diagnostics) {
    entries.push({
      filePath,
      line: diag.range.start.line + 1,
      col: diag.range.start.character + 1,
      severity: diag.severity,
      code: diag.code,
      message: diag.message,
    })
  }
}

entries.sort(
  (a, b) =>
    a.filePath.localeCompare(b.filePath) ||
    a.line - b.line ||
    a.col - b.col ||
    String(a.code).localeCompare(String(b.code)),
)

let errors = 0
let warnings = 0
for (const entry of entries) {
  if (entry.severity === 1) {
    errors += 1
  } else if (entry.severity === 2) {
    warnings += 1
  }
  const label = SEVERITY_LABEL.get(entry.severity) ?? 'error'
  console.log(`${formatDisplayPath(entry.filePath)}:${entry.line}:${entry.col}: ${label}[${entry.code}]: ${entry.message}`)
}

if (entries.length > 0) {
  console.log(`${errors} error(s), ${warnings} warning(s)`)
  process.exit(1)
}
EOF
}

main "$@"
