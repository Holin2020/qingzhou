#!/usr/bin/env node
// Build, sign and publish Qingzhou extension packages + registry.json.
// The Ed25519 private key is read only from a path outside the repository (default: ../../../../.toolchain/qz-ed25519-private.pem
// relative to tools/extensions). Never copy it into the repo or dist output.
import crypto from "node:crypto";
import zlib from "node:zlib";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PROJECT_ROOT = path.resolve(__dirname, "../..");
function arg(name, def) { const i = process.argv.indexOf("--" + name); return i >= 0 ? process.argv[i + 1] : def; }
const SRC = path.resolve(arg("src", path.join(PROJECT_ROOT, "extensions-src", "registry-source.json")));
const PACKAGES_DIR = path.resolve(arg("packages-dir", path.dirname(SRC)));
const OUT_DIR = path.resolve(arg("out-dir", path.join(PROJECT_ROOT, "dist", "extensions")));
const BASE_URL = arg("base-url", process.env.QZ_EXT_BASE_URL || "https://raw.githubusercontent.com/Holin2020/qingzhou/main/extensions").replace(/\/+$/, "");
const MIRROR_BASES = String(arg("mirror-base-urls", process.env.QZ_EXT_MIRROR_BASE_URLS || "https://cdn.jsdelivr.net/gh/Holin2020/qingzhou@main/extensions,https://fastly.jsdelivr.net/gh/Holin2020/qingzhou@main/extensions")).split(",").map((s) => s.trim().replace(/\/+$/, "")).filter(Boolean);
const KEY_PATH = path.resolve(arg("key", process.env.QZ_EXTENSION_PRIVATE_KEY || path.join(PROJECT_ROOT, "../../.toolchain/qz-ed25519-private.pem")));
const PUB_PATH = arg("pub", null);
const SUPPORTED_MIN = "0.20.0";
const baseOk = BASE_URL.startsWith("https://") || String(BASE_URL).startsWith("http://127.0.0.1") || String(BASE_URL).startsWith("http://localhost");
if (!baseOk) throw new Error("--base-url 必须是 https:// 开头（本机回环测试可用 http://127.0.0.1:端口）");
for (const mb of MIRROR_BASES) if (!(mb.startsWith("https://") || mb.startsWith("http://127.0.0.1") || mb.startsWith("http://localhost"))) throw new Error("--mirror-base-urls 必须是 https:// 开头：" + mb);
const keyText = fs.readFileSync(KEY_PATH, "utf8");
const privateKey = crypto.createPrivateKey(keyText);
const publicKey = crypto.createPublicKey(privateKey);
if (privateKey.asymmetricKeyType !== "ed25519") throw new Error("签名密钥必须是 Ed25519");
const rawPub = publicKey.export({ type: "spki", format: "der" }).subarray(-32).toString("base64");
const PINNED = "V3ZmaSDqFHogKhhE7p8YftOySjs++QwRwubHOuy72Ps=";
if (rawPub !== PINNED) throw new Error("私钥与 App 内置公钥不匹配；拒绝发布");
if (PUB_PATH) { const pem = fs.readFileSync(PUB_PATH, "utf8"); const raw = crypto.createPublicKey(pem).export({ type: "spki", format: "der" }).subarray(-32).toString("base64"); if (raw !== rawPub) throw new Error("--pub 与私钥不匹配"); }

function crc32(buf) { let c = 0xffffffff; for (const b of buf) { c ^= b; for (let i = 0; i < 8; i++) c = (c & 1) ? ((c >>> 1) ^ 0xedb88320) : (c >>> 1); } return (c ^ 0xffffffff) >>> 0; }
function listFiles(root) {
  const out = [];
  (function walk(dir) {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      if (ent.name.startsWith(".") || ent.name === "node_modules") throw new Error("包目录不能包含隐藏/缓存项：" + path.join(dir, ent.name));
      const full = path.join(dir, ent.name); const st = fs.lstatSync(full);
      if (st.isSymbolicLink()) throw new Error("包目录不允许符号链接：" + full);
      if (st.isDirectory()) walk(full);
      else if (st.isFile()) out.push(path.relative(root, full).split(path.sep).join("/"));
    }
  })(root);
  out.sort(); return out;
}
function makeZip(root) {
  const names = listFiles(root); if (!names.length || names.length > 64) throw new Error("包文件数需在 1..64：" + root);
  let total = 0; const locals = [], centrals = []; let offset = 0;
  for (const name of names) {
    if (name.length > 240 || name.includes(":") || name.split("/").some((p) => !p || p.startsWith(".") || p.endsWith(" ") || p.endsWith("."))) throw new Error("包内路径不安全：" + name);
    const data = fs.readFileSync(path.join(root, name)); total += data.length;
    if (data.length > 512 * 1024 || total > 1024 * 1024) throw new Error("包内容超过大小上限：" + root);
    const nb = Buffer.from(name, "utf8"); const comp = zlib.deflateRawSync(data, { level: 9 }); const crc = crc32(data);
    const lh = Buffer.alloc(30); lh.writeUInt32LE(0x04034b50, 0); lh.writeUInt16LE(20, 4); lh.writeUInt16LE(0x800, 6); lh.writeUInt16LE(8, 8); lh.writeUInt32LE(crc, 14); lh.writeUInt32LE(comp.length, 18); lh.writeUInt32LE(data.length, 22); lh.writeUInt16LE(nb.length, 26);
    const local = Buffer.concat([lh, nb, comp]); locals.push(local);
    const ch = Buffer.alloc(46); ch.writeUInt32LE(0x02014b50, 0); ch.writeUInt16LE(20, 4); ch.writeUInt16LE(20, 6); ch.writeUInt16LE(0x800, 8); ch.writeUInt16LE(8, 10); ch.writeUInt32LE(crc, 16); ch.writeUInt32LE(comp.length, 20); ch.writeUInt32LE(data.length, 24); ch.writeUInt16LE(nb.length, 28); ch.writeUInt32LE(offset, 42);
    centrals.push(Buffer.concat([ch, nb])); offset += local.length;
  }
  const cd = Buffer.concat(centrals); const e = Buffer.alloc(22); e.writeUInt32LE(0x06054b50, 0); e.writeUInt16LE(names.length, 8); e.writeUInt16LE(names.length, 10); e.writeUInt32LE(cd.length, 12); e.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, cd, e]);
}
function sha256(buf) { return crypto.createHash("sha256").update(buf).digest("hex"); }
function signB64(buf) { return crypto.sign(null, buf, privateKey).toString("base64"); }
function validId(id) { return /^[a-z0-9][a-z0-9_-]{0,39}$/.test(id); }

const src = JSON.parse(fs.readFileSync(SRC, "utf8"));
if (src.format !== "qingzhou-extensions-source" || src.version !== 1) throw new Error("扩展源 format/version 应为 qingzhou-extensions-source / 1");
if (!Array.isArray(src.packages) || !src.packages.length || src.packages.length > 100) throw new Error("packages 需要 1..100 个条目");
fs.rmSync(OUT_DIR, { recursive: true, force: true });
fs.mkdirSync(OUT_DIR, { recursive: true });
const entries = []; const seen = new Set();
for (const p of src.packages) {
  if (!validId(p.id)) throw new Error("无效 id：" + p.id);
  if (p.type !== "skill" && p.type !== "plugin" && p.type !== "tts") throw new Error("type 只能是 skill/plugin/tts：" + p.id);
  if (seen.has(p.type + ":" + p.id)) throw new Error("重复条目：" + p.id);
  seen.add(p.type + ":" + p.id);
  if (!p.version || /\s/.test(p.version)) throw new Error("无效 version：" + p.id);
  if (!p.path || p.path.includes("..") || path.isAbsolute(p.path)) throw new Error("无效 path：" + p.id);
  const dir = path.resolve(PACKAGES_DIR, p.path);
  if (!dir.startsWith(PACKAGES_DIR + path.sep)) throw new Error("path 越界：" + p.id);
  if (p.type === "skill" && !fs.existsSync(path.join(dir, "SKILL.md"))) throw new Error("技能包缺少 SKILL.md：" + p.id);
  if (p.type === "plugin" && !fs.existsSync(path.join(dir, "plugin.json"))) throw new Error("插件包缺少 plugin.json：" + p.id);
  if (p.type === "tts") {
    if (!p.official) throw new Error("离线 TTS 语音包必须 official=true（仅官方签名条目）：" + p.id);
    const tpath = path.join(dir, "tts.json");
    if (!fs.existsSync(tpath)) throw new Error("TTS 语音包缺少 tts.json：" + p.id);
    const man = JSON.parse(fs.readFileSync(tpath, "utf8"));
    if (man.format !== "qingzhou-tts" || man.schema !== 1) throw new Error("tts.json format/schema 应为本 qingzhou-tts / 1：" + p.id);
    if (man.id !== p.id || man.version !== p.version) throw new Error("tts.json id/version 与源清单不一致：" + p.id);
    if (man.noncommercial !== true) throw new Error("TTS 语音包必须声明 noncommercial=true：" + p.id);
    for (const req of ["tts_wasm","g2p_wasm","tts_model","g2p_model"]) { if (!man.assets || !man.assets[req]) throw new Error("tts.json assets 缺少 " + req + "：" + p.id); }
    for (const doc of ["LICENSE","MODEL_LICENSE.md","THIRD_PARTY_NOTICES.md"]) { if (!fs.existsSync(path.join(dir, doc))) throw new Error("TTS 语音包缺少 " + doc + "：" + p.id); }
  }
  if (p.type === "plugin") {
    const man = JSON.parse(fs.readFileSync(path.join(dir, "plugin.json"), "utf8"));
    if (man.id !== p.id || man.version !== p.version) throw new Error("plugin.json id/version 与源清单不一致：" + p.id);
    if (p.permissions && Array.isArray(p.permissions.domains)) {
      const perms = new Set(p.permissions.domains.map((x) => String(x).toLowerCase()));
      for (const t of man.tools || []) for (const d of t.allowed_domains || man.allowed_domains || []) if (!perms.has(String(d).toLowerCase())) throw new Error("permissions.domains 未列出实际域名 " + d + "：" + p.id);
    }
  }
  const zip = makeZip(dir); const filename = p.id + "-" + p.version + ".zip";
  fs.writeFileSync(path.join(OUT_DIR, filename), zip);
  const sig = p.official ? signB64(zip) : undefined;
  const entry = { id: p.id, name: p.name || p.id, type: p.type, version: p.version, description: p.description || "", author: p.author || "", official: !!p.official, min_app_version: p.min_app_version || SUPPORTED_MIN, download_url: BASE_URL + "/" + filename, mirrors: MIRROR_BASES.map((mb) => mb + "/" + filename), sha256: sha256(zip), size: zip.length };
  if (entry.official) entry.signature = sig;
  if (p.permissions) entry.permissions = p.permissions;
  if (p.license) entry.license = p.license;
  if (typeof p.noncommercial === "boolean") entry.noncommercial = p.noncommercial;
  entries.push(entry);
}
const registry = { format: "qingzhou-registry", version: 1, entries };
const registryBytes = Buffer.from(JSON.stringify(registry, null, 2) + "\n", "utf8");
fs.writeFileSync(path.join(OUT_DIR, "registry.json"), registryBytes);
// Detached registry signature over the exact published registry.json bytes.
fs.writeFileSync(path.join(OUT_DIR, "registry.json.sig"), signB64(registryBytes) + "\n");
// Self-check every emitted signature against the pinned raw public key.
for (const e of entries) if (e.official) {
  const zip = fs.readFileSync(path.join(OUT_DIR, path.basename(e.download_url)));
  if (!crypto.verify(null, zip, publicKey, Buffer.from(e.signature, "base64"))) throw new Error("自检失败：包签名无效 " + e.id);
}
if (!crypto.verify(null, registryBytes, publicKey, Buffer.from(fs.readFileSync(path.join(OUT_DIR, "registry.json.sig"), "utf8").trim(), "base64"))) throw new Error("自检失败：注册表签名无效");
console.log(JSON.stringify({ ok: true, out_dir: OUT_DIR, base_url: BASE_URL, mirror_bases: MIRROR_BASES, pinned_public_key_raw_b64: rawPub, entries: entries.length, files: fs.readdirSync(OUT_DIR).sort() }, null, 2));
