// 生成、校验及（仅测试工作流）临时密钥签名 P15a 探针清单 probe-manifest.json（只用 Node 标准库）。
import { createHash, createPublicKey, generateKeyPairSync, randomBytes, sign, verify } from "node:crypto"
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { parseArgs } from "node:util"

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..")
const SPKI_ED25519 = Buffer.from("302a300506032b6570032100", "hex")
const ARCH_SPECS = [
  { arch: "x86_64", filename: "cloudlink-probe-linux-x86_64", eMachine: 0x003e },
  { arch: "arm64", filename: "cloudlink-probe-linux-arm64", eMachine: 0x00b7 },
]

function fail(message) {
  console.error(`probe-manifest: ${message}`)
  process.exit(1)
}

function sha256Hex(buf) {
  return createHash("sha256").update(buf).digest("hex")
}

function checkElfArch(buf, expectedMachine, filename) {
  if (buf.length < 20 || buf.subarray(0, 4).toString("latin1") !== "\x7fELF" || buf[4] !== 2 || buf[5] !== 1) {
    fail(`${filename} is not a 64-bit little-endian ELF binary`)
  }
  const actualMachine = buf.readUInt16LE(18)
  if (actualMachine !== expectedMachine) {
    fail(`${filename} ELF e_machine mismatch: expected 0x${expectedMachine.toString(16)}, got 0x${actualMachine.toString(16)}`)
  }
}

function decodeTextOrBase64(raw) {
  const trimmed = raw.trim()
  if (trimmed.startsWith("untrusted comment:")) return trimmed
  return Buffer.from(trimmed, "base64").toString("utf8").trim()
}

function verifyMinisign(manifestBytes, sigRaw, pubkeyRaw, expectedVersion) {
  const pubLines = decodeTextOrBase64(pubkeyRaw).split(/\r?\n/)
  const pub = Buffer.from(pubLines[1] ?? "", "base64")
  if (pub.length !== 42 || pub.subarray(0, 2).toString("ascii") !== "Ed") {
    fail("invalid minisign public key format")
  }
  const sigLines = decodeTextOrBase64(sigRaw).split(/\r?\n/)
  const [, sigLine, trustedLine, globalLine] = sigLines
  const sig = Buffer.from(sigLine ?? "", "base64")
  if (sig.length !== 74 || !sig.subarray(2, 10).equals(pub.subarray(2, 10))) {
    fail("signature key id does not match trusted public key")
  }
  if (sig.subarray(0, 2).toString("ascii") !== "ED") {
    fail("legacy unhashed minisign signatures are not permitted")
  }
  const key = createPublicKey({ key: Buffer.concat([SPKI_ED25519, pub.subarray(10)]), format: "der", type: "spki" })
  const message = createHash("blake2b512").update(manifestBytes).digest()
  const rawSig = sig.subarray(10)
  const trusted = (trustedLine ?? "").replace(/^trusted comment: /, "")
  const valid =
    verify(null, message, key, rawSig) &&
    verify(null, Buffer.concat([rawSig, Buffer.from(trusted, "utf8")]), key, Buffer.from(globalLine ?? "", "base64"))
  if (!valid) fail("minisign signature verification failed")
  if (!trusted.split(/[\t ]+/).includes(`version:${expectedVersion}`)) {
    fail(`signature trusted comment does not bind version:${expectedVersion}`)
  }
}

function signEphemeral(manifestBytes, version) {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519")
  const spki = publicKey.export({ format: "der", type: "spki" })
  const rawPub = spki.subarray(spki.length - 32)
  const keyId = randomBytes(8)
  const pubBox = Buffer.concat([Buffer.from("Ed", "ascii"), keyId, rawPub]).toString("base64")
  const pubText = `untrusted comment: minisign ephemeral test public key\n${pubBox}\n`
  const pubB64 = Buffer.from(pubText, "utf8").toString("base64")

  const prehash = createHash("blake2b512").update(manifestBytes).digest()
  const rawSig = sign(null, prehash, privateKey)
  const sigBox = Buffer.concat([Buffer.from("ED", "ascii"), keyId, rawSig]).toString("base64")
  const trusted = `timestamp:${Math.floor(Date.now() / 1000)}\tfile:probe-manifest.json\tversion:${version}`
  const globalSig = sign(null, Buffer.concat([rawSig, Buffer.from(trusted, "utf8")]), privateKey).toString("base64")
  const sigText = `untrusted comment: signature from ephemeral test key\n${sigBox}\ntrusted comment: ${trusted}\n${globalSig}\n`
  const sigB64 = Buffer.from(sigText, "utf8").toString("base64")
  return { pubB64, sigB64 }
}

const { values: args } = parseArgs({
  options: {
    "dist-dir": { type: "string" },
    version: { type: "string" },
    out: { type: "string" },
    "allow-single-arch": { type: "boolean", default: false },
    "verify-sig": { type: "string" },
    pubkey: { type: "string" },
    "sign-ephemeral-out": { type: "string" },
  },
})

const conf = JSON.parse(readFileSync(join(ROOT, "src-tauri/tauri.conf.json"), "utf8"))
const version = (args.version ?? conf.version ?? "").trim()
if (!/^[0-9][A-Za-z0-9.+-]*$/.test(version)) fail(`invalid version: ${version}`)

const distDir = resolve(args["dist-dir"] ?? join(ROOT, "dist-probe"))
const outPath = resolve(args.out ?? join(distDir, "probe-manifest.json"))

if (args["verify-sig"]) {
  const sigRaw = readFileSync(resolve(args["verify-sig"]), "utf8")
  const manifestBytes = readFileSync(outPath)
  const pubkey = args.pubkey
    ? existsSync(args.pubkey)
      ? readFileSync(args.pubkey, "utf8")
      : args.pubkey
    : conf.plugins?.updater?.pubkey
  if (!pubkey?.trim()) fail("missing minisign public key")
  verifyMinisign(manifestBytes, sigRaw, pubkey, version)
  const parsed = JSON.parse(manifestBytes.toString("utf8"))
  if (parsed.version !== version) fail(`manifest version ${parsed.version} != expected ${version}`)
  for (const item of parsed.artifacts ?? []) {
    const filePath = join(distDir, item.filename)
    if (!existsSync(filePath)) fail(`missing artifact referenced by manifest: ${filePath}`)
    const bytes = readFileSync(filePath)
    if (bytes.length !== item.size || sha256Hex(bytes) !== item.sha256) {
      fail(`artifact hash/size mismatch for ${item.filename}`)
    }
  }
  console.log(`verified ${outPath} (${version}) with ${parsed.artifacts.length} artifact(s)`)
  process.exit(0)
}

const artifacts = []
for (const spec of ARCH_SPECS) {
  const filePath = join(distDir, spec.filename)
  if (!existsSync(filePath)) {
    if (args["allow-single-arch"]) continue
    fail(`missing required probe binary: ${filePath}`)
  }
  const bytes = readFileSync(filePath)
  checkElfArch(bytes, spec.eMachine, spec.filename)
  artifacts.push({
    platform: "linux",
    arch: spec.arch,
    filename: spec.filename,
    sha256: sha256Hex(bytes),
    size: statSync(filePath).size,
  })
}

if (artifacts.length === 0) fail(`no probe binaries found in ${distDir}`)
if (!args["allow-single-arch"] && artifacts.length !== 2) {
  fail(`expected both x86_64 and arm64 artifacts, found ${artifacts.length}`)
}

const manifest = {
  schemaVersion: 1,
  product: "cloudlink-probe",
  version,
  protocolVersion: 1,
  builtAt: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
  artifacts,
}
const manifestText = `${JSON.stringify(manifest, null, 2)}\n`
mkdirSync(dirname(outPath), { recursive: true })
writeFileSync(outPath, manifestText)
console.log(`wrote ${outPath} (${artifacts.map((a) => a.arch).join(", ")})`)

if (args["sign-ephemeral-out"]) {
  const sigDir = resolve(args["sign-ephemeral-out"])
  mkdirSync(sigDir, { recursive: true })
  const manifestBytes = Buffer.from(manifestText, "utf8")
  const { pubB64, sigB64 } = signEphemeral(manifestBytes, version)
  verifyMinisign(manifestBytes, sigB64, pubB64, version)
  writeFileSync(join(sigDir, "probe-manifest.json"), manifestBytes)
  writeFileSync(join(sigDir, "probe-manifest.json.sig"), `${sigB64}\n`)
  writeFileSync(join(sigDir, "ephemeral.pub"), `${pubB64}\n`)
  console.log(`signed ephemeral test manifest in ${sigDir}`)
}
