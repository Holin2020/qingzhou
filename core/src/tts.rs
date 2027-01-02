//! v40: official optional offline TTS voice packs (data-only extension kind "tts").
//!
//! Security model:
//! - Only official Ed25519-signed registry entries are accepted; local/unsigned TTS zips are refused.
//! - Package contains only a strict JSON manifest, license/notice docs and model/WASM assets (no JS/HTML).
//! - Core serves whitelisted assets of installed/enabled packs over the authenticated loopback API; no code runs in Rust.
//! - Built-in UI adapter ("lvdou-wasm-v1") runs WASM/model assets offline in WebView.
//!
//! Storage/transaction model (v40 review fix):
//! - Each installed revision lives in its own immutable directory: <data>/tts/<id>/revisions/<rev>/.
//! - Install/update writes a complete revision directory first, validates all constraints, persists state,
//!   and only then cleans old revisions. A failed state save removes the staged revision and keeps the old one.
//! - At most KEEP_REVISIONS recent revision directories are retained for real rollback; older history is metadata only.
//! - Delete uses rename-to-trash + state save + remove, restoring both state and directory on failure.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const TTS_FORMAT: &str = "qingzhou-tts";
pub const MAX_TTS_VOICES: usize = 8;
pub const MAX_TTS_HISTORY: usize = 10;
pub const KEEP_TTS_REVISIONS: usize = 3;
pub const SUPPORTED_ENGINES: &[&str] = &["lvdou-wasm-v1"];
const REQUIRED_ASSET_KEYS: &[&str] = &["tts_wasm", "g2p_wasm", "tts_model", "g2p_model"];
const REQUIRED_DOCS: &[&str] = &["LICENSE", "MODEL_LICENSE.md", "THIRD_PARTY_NOTICES.md"];
const ALLOWED_EXT: &[&str] = &["wasm", "lvd", "zg2u", "md", "txt", "json", "bin"];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TtsManifest {
    pub format: String,
    #[serde(default)]
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub min_app_version: String,
    pub engine: String,
    #[serde(default)]
    pub voice: String,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub model_license: String,
    #[serde(default)]
    pub source_repo: String,
    #[serde(default)]
    pub source_commit: String,
    #[serde(default)]
    pub noncommercial: bool,
    #[serde(default)]
    pub assets: BTreeMap<String, String>,
}

fn default_sample_rate() -> u32 { 24000 }
fn default_enabled() -> bool { true }
fn now_ts() -> u64 { crate::store::now_ts() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsFileInfo {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsRevision {
    pub rev: String,
    pub version: String,
    pub created_at: u64,
    pub note: String,
    pub source: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub homepage: String,
    pub min_app_version: String,
    pub engine: String,
    pub voice: String,
    pub sample_rate: u32,
    pub license: String,
    pub model_license: String,
    pub source_repo: String,
    pub source_commit: String,
    pub noncommercial: bool,
    pub assets: BTreeMap<String, String>,
    #[serde(default)]
    pub files: Vec<TtsFileInfo>,
    #[serde(default = "default_local_source")]
    pub source: String,
    #[serde(default)]
    pub official: bool,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub signature_status: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub current_rev: String,
    #[serde(default)]
    pub history: Vec<TtsRevision>,
}

fn default_local_source() -> String { "local".to_string() }

pub fn tts_root(root: &Path) -> PathBuf { root.join("tts") }
pub fn tts_active_path(root: &Path) -> PathBuf { root.join("tts_active.json") }
pub fn revisions_root(root: &Path, id: &str) -> PathBuf { tts_root(root).join(id).join("revisions") }
pub fn revision_dir(root: &Path, id: &str, rev: &str) -> PathBuf { revisions_root(root, id).join(rev) }

fn ensure_allowed_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    for k in obj.keys() {
        if !allowed.iter().any(|a| *a == k.as_str()) {
            return Err(format!("tts.json 含不支持的字段：{}", k));
        }
    }
    Ok(())
}

fn field(v: Option<&Value>, label: &str, max: usize, required: bool) -> Result<String, String> {
    match v {
        None | Some(Value::Null) => {
            if required { Err(format!("tts.json 缺少 {}", label)) } else { Ok(String::new()) }
        }
        Some(Value::String(s)) => {
            let t = s.trim().to_string();
            if t.chars().count() > max { return Err(format!("tts.json {} 过长（最多 {} 字符）", label, max)); }
            if required && t.is_empty() { return Err(format!("tts.json {} 不能为空", label)); }
            Ok(t)
        }
        _ => Err(format!("tts.json {} 必须是字符串", label)),
    }
}

fn valid_version(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn valid_asset_path(s: &str) -> Result<String, String> {
    let p = crate::extensions::safe_package_path(s)?;
    let lower = p.to_ascii_lowercase();
    let ext = if p == "LICENSE" { "txt" } else { lower.rsplit('.').next().unwrap_or("") };
    if !ALLOWED_EXT.contains(&ext) {
        return Err(format!("TTS 语音包不允许的文件类型：{}（仅允许模型/WASM/许可文本，不允许脚本或网页）", p));
    }
    if ext == "wasm" || ext == "lvd" || ext == "zg2u" || ext == "bin" {
        if !(p.starts_with("engine/") || p.starts_with("models/")) {
            return Err(format!("TTS 二进制资产必须位于 engine/ 或 models/ 下：{}", p));
        }
    }
    Ok(p)
}

pub fn parse_tts_manifest(v: &Value) -> Result<TtsManifest, String> {
    let obj = v.as_object().ok_or_else(|| "tts.json 必须是 JSON 对象".to_string())?;
    ensure_allowed_keys(obj, &["format", "schema", "id", "name", "version", "description", "author", "homepage", "min_app_version", "engine", "voice", "sample_rate", "license", "model_license", "source_repo", "source_commit", "noncommercial", "assets"])?;
    let format = field(obj.get("format"), "format", 40, true)?;
    if format != TTS_FORMAT { return Err(format!("tts.json format 必须是 {}", TTS_FORMAT)); }
    let schema = obj.get("schema").and_then(|x| x.as_u64()).ok_or_else(|| "tts.json 缺少 schema（应为 1）".to_string())?;
    if schema != 1 { return Err(format!("不支持的 TTS schema：{}（只支持 1）", schema)); }
    let id = field(obj.get("id"), "id", 40, true)?;
    if !crate::extensions::is_valid_id(&id) { return Err(format!("TTS id 无效：{}", id)); }
    let name = field(obj.get("name"), "name", 80, true)?;
    let version = field(obj.get("version"), "version", 32, true)?;
    if !valid_version(&version) { return Err(format!("TTS version 无效：{}", version)); }
    let description = field(obj.get("description"), "description", 1000, false)?;
    let author = field(obj.get("author"), "author", 160, true)?;
    let homepage = field(obj.get("homepage"), "homepage", 300, false)?;
    let min_app_version = field(obj.get("min_app_version"), "min_app_version", 32, false)?;
    let engine = field(obj.get("engine"), "engine", 64, true)?;
    if !SUPPORTED_ENGINES.contains(&engine.as_str()) {
        return Err(format!("当前轻舟不支持 TTS 引擎 {}（已拒绝）", engine));
    }
    let voice = field(obj.get("voice"), "voice", 80, false)?;
    let sample_rate = match obj.get("sample_rate") {
        None | Some(Value::Null) => default_sample_rate(),
        Some(Value::Number(n)) => n.as_u64().ok_or_else(|| "tts.json sample_rate 必须是整数".to_string())? as u32,
        Some(_) => return Err("tts.json sample_rate 必须是整数".to_string()),
    };
    if engine == "lvdou-wasm-v1" && sample_rate != 24000 { return Err("lvdou-wasm-v1 的 sample_rate 必须为 24000".into()); }
    let license = field(obj.get("license"), "license", 200, true)?;
    let model_license = field(obj.get("model_license"), "model_license", 200, true)?;
    let source_repo = field(obj.get("source_repo"), "source_repo", 300, false)?;
    let source_commit = field(obj.get("source_commit"), "source_commit", 80, false)?;
    let noncommercial = obj.get("noncommercial").and_then(|x| x.as_bool()).unwrap_or(false);
    if engine == "lvdou-wasm-v1" && !noncommercial { return Err("绿豆 TTS 语音包必须声明 noncommercial=true（BZNSYP 语料仅限非商业）".into()); }
    let assets_obj = obj.get("assets").and_then(|x| x.as_object()).ok_or_else(|| "tts.json 缺少 assets 对象".to_string())?;
    let mut assets = BTreeMap::new();
    for (k, val) in assets_obj {
        let s = val.as_str().ok_or_else(|| format!("tts.json assets.{} 必须是字符串路径", k))?;
        let p = valid_asset_path(s)?;
        if k.trim().is_empty() || k.chars().count() > 40 { return Err("tts.json assets 键名无效".into()); }
        assets.insert(k.clone(), p);
    }
    for req in REQUIRED_ASSET_KEYS { if !assets.contains_key(*req) { return Err(format!("tts.json assets 缺少必要资产：{}", req)); } }
    Ok(TtsManifest { format, schema: schema as u32, id, name, version, description, author, homepage, min_app_version, engine, voice, sample_rate, license, model_license, source_repo, source_commit, noncommercial, assets })
}

pub fn parse_tts_package_entries(entries: Vec<(String, Vec<u8>)>) -> Result<(TtsManifest, BTreeMap<String, Vec<u8>>, Vec<TtsFileInfo>), String> {
    let mut map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (name, data) in entries {
        let safe = valid_asset_path(&name)?;
        if map.insert(safe.clone(), data).is_some() { return Err(format!("TTS 语音包存在重复路径：{}", safe)); }
    }
    let manifest_bytes = map.get("tts.json").ok_or_else(|| "TTS 语音包缺少 tts.json".to_string())?;
    if manifest_bytes.len() > 128 * 1024 { return Err("tts.json 过大（最多 128KB）".into()); }
    let manifest_val: Value = serde_json::from_slice(manifest_bytes).map_err(|e| format!("tts.json 不是有效 JSON：{}", e))?;
    let manifest = parse_tts_manifest(&manifest_val)?;
    for req in REQUIRED_DOCS { if !map.contains_key(*req) { return Err(format!("TTS 语音包缺少许可/来源文件：{}", req)); } }
    for (_k, p) in &manifest.assets { if !map.contains_key(p) { return Err(format!("TTS 语音包缺少 assets 声明的文件：{}", p)); } }
    let mut allowed_files: Vec<String> = manifest.assets.values().cloned().collect();
    for d in REQUIRED_DOCS { allowed_files.push((*d).to_string()); }
    allowed_files.push("tts.json".into());
    allowed_files.sort(); allowed_files.dedup();
    for name in map.keys() {
        if !allowed_files.iter().any(|a| a == name) { return Err(format!("TTS 语音包含未在 tts.json 声明的文件：{}", name)); }
    }
    let mut files = Vec::new();
    for (name, data) in &map {
        files.push(TtsFileInfo { path: name.clone(), size: data.len() as u64, sha256: crate::extensions::sha256_hex(data) });
    }
    Ok((manifest, map, files))
}

fn write_revision_files(root: &Path, id: &str, rev: &str, files: &BTreeMap<String, Vec<u8>>, file_infos: &[TtsFileInfo]) -> Result<PathBuf, String> {
    let revs = revisions_root(root, id);
    fs::create_dir_all(&revs).map_err(|e| format!("创建 TTS 版本目录失败：{}", e))?;
    let stage = revs.join(format!(".stage-{}", rev));
    if stage.exists() { let _ = fs::remove_dir_all(&stage); }
    fs::create_dir_all(&stage).map_err(|e| format!("创建 TTS 暂存目录失败：{}", e))?;
    let write_res: Result<(), String> = (|| {
        for (name, data) in files {
            let safe = crate::extensions::safe_package_path(name)?;
            let mut p = stage.clone();
            for part in safe.split('/') { p.push(part); }
            if !p.starts_with(&stage) { return Err("TTS 路径越界".into()); }
            if let Some(parent) = p.parent() { fs::create_dir_all(parent).map_err(|e| format!("创建 TTS 子目录失败：{}", e))?; }
            fs::write(&p, data).map_err(|e| format!("写入 TTS 资源失败（{}）：{}", safe, e))?;
        }
        // Verify staged files against manifest-derived infos before publishing the revision.
        for info in file_infos {
            let safe = crate::extensions::safe_package_path(&info.path)?;
            let mut p = stage.clone();
            for part in safe.split('/') { p.push(part); }
            let bytes = fs::read(&p).map_err(|e| format!("校验暂存 TTS 资源失败（{}）：{}", info.path, e))?;
            if bytes.len() as u64 != info.size || crate::extensions::sha256_hex(&bytes) != info.sha256 {
                return Err(format!("TTS 资源写入校验失败：{}", info.path));
            }
        }
        Ok(())
    })();
    if let Err(e) = write_res { let _ = fs::remove_dir_all(&stage); return Err(e); }
    let final_dir = revs.join(rev);
    if fs::rename(&stage, &final_dir).is_err() {
        // Another revision with this rev should be impossible; clean stage and report.
        let _ = fs::remove_dir_all(&stage);
        return Err("发布 TTS 版本目录失败（版本冲突）".into());
    }
    Ok(final_dir)
}

fn collect_stale_errors(root: &Path, id: &str, keep_revs: &[String]) -> Vec<String> {
    let mut errs = Vec::new();
    let id_dir = tts_root(root).join(id);
    if let Ok(rd) = fs::read_dir(&id_dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with(".old-") || name.starts_with(".tmp-") || name.starts_with(".stage-") {
                let path = ent.path();
                let res = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
                if let Err(e) = res { if path.exists() { errs.push(format!("{}: {}", name, e)); } }
            }
        }
    }
    let revs = revisions_root(root, id);
    if let Ok(rd) = fs::read_dir(&revs) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let path = ent.path();
            if name.starts_with(".stage-") || name.starts_with(".tmp-") || name.starts_with(".old-") {
                if let Err(e) = fs::remove_dir_all(&path) { if path.exists() { errs.push(format!("revisions/{}: {}", name, e)); } }
            } else if !keep_revs.iter().any(|r| r == &name) {
                if let Err(e) = fs::remove_dir_all(&path) { if path.exists() { errs.push(format!("revisions/{}: {}", name, e)); } }
            }
        }
    }
    errs
}

fn keep_revision_ids(rec: &TtsRecord) -> Vec<String> {
    let mut keep: Vec<String> = Vec::new();
    if !rec.current_rev.trim().is_empty() { keep.push(rec.current_rev.clone()); }
    for h in rec.history.iter().rev() {
        if !h.rev.trim().is_empty() && !keep.contains(&h.rev) { keep.push(h.rev.clone()); }
        if keep.len() >= KEEP_TTS_REVISIONS { break; }
    }
    keep
}

fn cleanup_after_commit(root: &Path, rec: &TtsRecord) {
    let keep = keep_revision_ids(rec);
    let _ = collect_stale_errors(root, &rec.id, &keep);
    let _ = fs::remove_dir(tts_root(root).join(&rec.id)); // only succeeds if empty; harmless
}

/// Transactional install/update. Writes a complete revision dir, persists state atomically, and only
/// then prunes old revisions. On state save failure the staged revision is removed and the old state/files stay.
pub fn install_tts(store: &crate::store::Store, manifest: &TtsManifest, files: &BTreeMap<String, Vec<u8>>, file_infos: &[TtsFileInfo], source: &str, official: bool, signature_status: &str, archive_sha: &str, note: &str) -> Result<TtsRecord, String> {
    if !official { return Err("离线 TTS 语音包仅接受官方签名扩展（本地/未签名包已拒绝）".into()); }
    let old_state = store.ext_snapshot();
    let existing_idx = old_state.tts.iter().position(|p| p.id == manifest.id);
    if existing_idx.is_none() && old_state.tts.len() >= MAX_TTS_VOICES {
        return Err(format!("离线 TTS 语音包数量已达上限（最多 {} 个）", MAX_TTS_VOICES));
    }
    // Validate assets/paths again before writing anything.
    for info in file_infos {
        let safe = valid_asset_path(&info.path)?;
        if !files.contains_key(&safe) { return Err(format!("TTS 文件列表不一致：{}", safe)); }
    }
    let now = now_ts();
    let rev = crate::store::new_id("ttsrev");
    let revision = TtsRevision { rev: rev.clone(), version: manifest.version.clone(), created_at: now, note: note.to_string(), source: source.to_string(), sha256: archive_sha.to_string() };
    // 1) Write complete new revision into its own directory (validated hashes inside).
    write_revision_files(store.root(), &manifest.id, &rev, files, file_infos)?;
    // 2) Build new state in memory.
    let rec = if let Some(idx) = existing_idx {
        let old = old_state.tts[idx].clone();
        let mut history = old.history.clone();
        history.push(revision);
        if history.len() > MAX_TTS_HISTORY { let drop_count = history.len() - MAX_TTS_HISTORY; history.drain(0..drop_count); }
        let same_trust = old.official == official && old.source == source && old.engine == manifest.engine;
        TtsRecord {
            id: manifest.id.clone(), name: manifest.name.clone(), version: manifest.version.clone(), description: manifest.description.clone(),
            author: manifest.author.clone(), homepage: manifest.homepage.clone(), min_app_version: manifest.min_app_version.clone(),
            engine: manifest.engine.clone(), voice: manifest.voice.clone(), sample_rate: manifest.sample_rate,
            license: manifest.license.clone(), model_license: manifest.model_license.clone(), source_repo: manifest.source_repo.clone(), source_commit: manifest.source_commit.clone(),
            noncommercial: manifest.noncommercial, assets: manifest.assets.clone(), files: file_infos.to_vec(),
            source: source.to_string(), official, enabled: old.enabled && same_trust, signature_status: signature_status.to_string(),
            sha256: archive_sha.to_string(), created_at: old.created_at, updated_at: now, current_rev: rev.clone(), history,
        }
    } else {
        TtsRecord {
            id: manifest.id.clone(), name: manifest.name.clone(), version: manifest.version.clone(), description: manifest.description.clone(),
            author: manifest.author.clone(), homepage: manifest.homepage.clone(), min_app_version: manifest.min_app_version.clone(),
            engine: manifest.engine.clone(), voice: manifest.voice.clone(), sample_rate: manifest.sample_rate,
            license: manifest.license.clone(), model_license: manifest.model_license.clone(), source_repo: manifest.source_repo.clone(), source_commit: manifest.source_commit.clone(),
            noncommercial: manifest.noncommercial, assets: manifest.assets.clone(), files: file_infos.to_vec(),
            source: source.to_string(), official, enabled: true, signature_status: signature_status.to_string(),
            sha256: archive_sha.to_string(), created_at: now, updated_at: now, current_rev: rev.clone(), history: vec![revision],
        }
    };
    let mut new_state = old_state.clone();
    if let Some(idx) = existing_idx { new_state.tts[idx] = rec.clone(); } else { new_state.tts.push(rec.clone()); }
    // 3) Persist state pointing to the new revision. On failure remove the new revision only.
    if let Err(e) = store.save_ext_state(&new_state) {
        let _ = fs::remove_dir_all(revision_dir(store.root(), &manifest.id, &rev));
        let _ = fs::remove_dir(tts_root(store.root()).join(&manifest.id));
        return Err(format!("保存 TTS 扩展状态失败，已回滚：{}", e));
    }
    // 4) Persisted: prune stale dirs and old revisions outside the retained keep set.
    cleanup_after_commit(store.root(), &rec);
    Ok(rec)
}

pub fn rollback_tts(store: &crate::store::Store, id: &str, rev: &str) -> Result<TtsRecord, String> {
    if !crate::extensions::is_valid_id(id) { return Err("TTS id 无效".into()); }
    if rev.trim().is_empty() || rev.contains('/') || rev.contains('\\') || rev.contains("..") { return Err("TTS 版本 rev 无效".into()); }
    let old_state = store.ext_snapshot();
    let idx = old_state.tts.iter().position(|t| t.id == id).ok_or_else(|| format!("TTS 语音包 {} 不存在", id))?;
    let old = old_state.tts[idx].clone();
    if old.current_rev == rev { return Ok(old); }
    let hist = old.history.iter().find(|h| h.rev == rev).cloned().ok_or_else(|| "该版本不在 TTS 版本历史中".to_string())?;
    let dir = revision_dir(store.root(), id, rev);
    if !dir.is_dir() { return Err("该历史版本的文件已清理，无法回滚（仅保留最近版本可回滚）".into()); }
    // Real rollback: rebuild the record (manifest metadata + full file list including docs/tts.json)
    // from the retained revision dir, not only version/sha flags. Re-validate the whole revision safely.
    fn collect(dir: &Path, cur: &Path, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
        let rd = fs::read_dir(cur).map_err(|e| format!("读取历史版本目录失败：{}", e))?;
        for ent in rd.flatten() {
            let path = ent.path();
            if path.is_dir() { collect(dir, &path, out)?; continue; }
            let rel = path.strip_prefix(dir).map_err(|_| "历史版本路径越界".to_string())?.to_string_lossy().replace('\\', "/");
            let bytes = fs::read(&path).map_err(|e| format!("读取历史版本文件 {} 失败：{}", rel, e))?;
            out.push((rel, bytes));
        }
        Ok(())
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    collect(&dir, &dir, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let (man, _map, files) = parse_tts_package_entries(entries)?;
    if man.id != id { return Err("历史版本 tts.json 的 id 不匹配".into()); }
    let mut rec = old.clone();
    rec.current_rev = rev.to_string();
    rec.version = man.version.clone();
    rec.name = man.name.clone(); rec.description = man.description.clone(); rec.author = man.author.clone(); rec.homepage = man.homepage.clone();
    rec.min_app_version = man.min_app_version.clone(); rec.engine = man.engine.clone(); rec.voice = man.voice.clone(); rec.sample_rate = man.sample_rate;
    rec.license = man.license.clone(); rec.model_license = man.model_license.clone(); rec.source_repo = man.source_repo.clone(); rec.source_commit = man.source_commit.clone();
    rec.noncommercial = man.noncommercial; rec.assets = man.assets.clone(); rec.files = files;
    rec.sha256 = hist.sha256.clone();
    rec.source = hist.source.clone();
    rec.enabled = old.enabled && old.official && old.source == rec.source;
    rec.updated_at = now_ts();
    let mut new_state = old_state.clone();
    new_state.tts[idx] = rec.clone();
    store.save_ext_state(&new_state).map_err(|e| format!("保存 TTS 回滚状态失败：{}", e))?;
    cleanup_after_commit(store.root(), &rec);
    Ok(rec)
}

pub fn tts_plugin_public(rec: &TtsRecord, active_id: &str, root: &Path) -> Value {
    json!({
        "id": rec.id, "name": rec.name, "version": rec.version, "description": rec.description,
        "author": rec.author, "homepage": rec.homepage, "min_app_version": rec.min_app_version,
        "engine": rec.engine, "voice": rec.voice, "sample_rate": rec.sample_rate,
        "license": rec.license, "model_license": rec.model_license,
        "source_repo": rec.source_repo, "source_commit": rec.source_commit, "noncommercial": rec.noncommercial,
        "assets": rec.assets, "files": rec.files,
        "source": rec.source, "source_label": crate::extensions::source_label(&rec.source), "official": rec.official,
        "signature_status": rec.signature_status, "enabled": rec.enabled, "active": rec.id == active_id,
        "sha256": rec.sha256, "created_at": rec.created_at, "updated_at": rec.updated_at, "current_rev": rec.current_rev,
        "history": rec.history.iter().map(|h| json!({
            "rev": h.rev, "version": h.version, "created_at": h.created_at, "note": h.note, "source": h.source,
            "current": h.rev == rec.current_rev,
            "rollback_available": h.rev != rec.current_rev && revision_dir(root, &rec.id, &h.rev).is_dir()
        })).collect::<Vec<_>>()
    })
}

pub fn read_active_id(store: &crate::store::Store) -> String {
    let path = tts_active_path(store.root());
    let raw = fs::read_to_string(path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null);
    raw.get("id").and_then(|x| x.as_str()).unwrap_or("").trim().to_string()
}

/// Active voice = active pointer if installed+enabled, else first enabled TTS pack.
pub fn effective_active_id(state: &crate::extensions::ExtensionState, pointer: &str) -> String {
    if !pointer.is_empty() {
        if let Some(r) = state.tts.iter().find(|t| t.id == pointer && t.enabled) { return r.id.clone(); }
    }
    state.tts.iter().find(|t| t.enabled).map(|t| t.id.clone()).unwrap_or_default()
}

/// v42: current enabled+active voice pack (dynamic model-tool visibility + speak_text bridge use).
pub fn active_tts_record(store: &crate::store::Store) -> Option<TtsRecord> {
    let state = store.ext_snapshot();
    let ptr = read_active_id(store);
    let id = effective_active_id(&state, &ptr);
    if id.is_empty() { return None; }
    state.tts.into_iter().find(|t| t.id == id && t.enabled)
}

pub fn tts_plugins_public(store: &crate::store::Store) -> Vec<Value> {
    let state = store.ext_snapshot();
    let ptr = read_active_id(store);
    let active = effective_active_id(&state, &ptr);
    state.tts.iter().map(|r| tts_plugin_public(r, &active, store.root())).collect()
}

pub fn tts_status_json(store: &crate::store::Store) -> Value {
    let state = store.ext_snapshot();
    let ptr = read_active_id(store);
    let active_id = effective_active_id(&state, &ptr);
    let active = state.tts.iter().find(|t| t.id == active_id && t.enabled).map(|r| {
        let mut v = tts_plugin_public(r, &active_id, store.root());
        if let Some(m) = v.as_object_mut() {
            m.insert("asset_urls".into(), Value::Object(r.assets.iter().map(|(k, p)| (k.clone(), Value::String(format!("/api/tts/asset?id={}&file={}&rev={}", r.id, p, r.current_rev)))).collect()));
        }
        v
    });
    json!({
        "ok": true,
        "engine_supported": SUPPORTED_ENGINES,
        "installed": state.tts.len(),
        "active_id": active_id,
        "active": active,
        "voices": state.tts.iter().map(|r| tts_plugin_public(r, &active_id, store.root())).collect::<Vec<_>>(),
        "notice": "离线 TTS 语音包为可选官方扩展：模型随扩展本地安装，合成完全离线。绿豆 TTS 模型/拼音模型基于标贝 BZNSYP(CSMSC) 语料，仅限非商业使用；源码 MIT，模型非商业，不得商用或声称标贝授权。"
    })
}

pub fn set_active_tts(store: &crate::store::Store, id: &str) -> Result<Value, String> {
    if !crate::extensions::is_valid_id(id) { return Err("TTS id 无效".into()); }
    let state = store.ext_snapshot();
    let rec = state.tts.iter().find(|t| t.id == id).ok_or_else(|| format!("TTS 语音包 {} 不存在", id))?;
    if !rec.enabled { return Err("该 TTS 语音包已停用，请先启用".into()); }
    let path = tts_active_path(store.root());
    let tmp = path.with_extension("json.tmp");
    let data = json!({"id": id, "updated_at": now_ts()}).to_string();
    fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, &path)).map_err(|e| format!("保存当前语音包失败：{}", e))?;
    Ok(tts_status_json(store))
}

pub fn toggle_tts(store: &crate::store::Store, id: &str, enabled: bool) -> Result<TtsRecord, String> {
    if !crate::extensions::is_valid_id(id) { return Err("TTS id 无效".into()); }
    let mut state = store.ext_snapshot();
    let rec = state.tts.iter_mut().find(|p| p.id == id).ok_or_else(|| format!("TTS 语音包 {} 不存在", id))?;
    rec.enabled = enabled;
    rec.updated_at = now_ts();
    let out = rec.clone();
    store.save_ext_state(&state)?;
    Ok(out)
}

pub fn delete_tts(store: &crate::store::Store, id: &str) -> Result<bool, String> {
    if !crate::extensions::is_valid_id(id) { return Err("TTS id 无效".into()); }
    let old_state = store.ext_snapshot();
    let before = old_state.tts.len();
    let mut new_state = old_state.clone();
    new_state.tts.retain(|p| p.id != id);
    if new_state.tts.len() == before { return Ok(false); }
    let dir = tts_root(store.root()).join(id);
    let trash = tts_root(store.root()).join(format!(".trash-{}-{}", id, crate::store::new_id("del")));
    let had_dir = dir.exists();
    if had_dir {
        if let Err(e) = fs::rename(&dir, &trash) {
            return Err(format!("删除 TTS 语音包失败（文件可能被占用或权限不足），未删除：{}", e));
        }
    }
    if let Err(e) = store.save_ext_state(&new_state) {
        if !had_dir {
            return Err(format!("删除 TTS 状态保存失败，未删除记录：{}", e));
        }
        match fs::rename(&trash, &dir) {
            Ok(_) => return Err(format!("删除 TTS 状态保存失败，已回滚：{}", e)),
            Err(re) => return Err(format!(
                "删除 TTS 状态保存失败且恢复目录失败：状态未删除、记录仍在，文件在 {}，请释放占用后重试或人工恢复（state={}；rename={}）",
                trash.display(), e, re
            )),
        }
    }
    let mut cleanup_errors: Vec<String> = Vec::new();
    if had_dir {
        if let Err(e) = fs::remove_dir_all(&trash) {
            // Attempt full rollback (directory + state) so delete can be retried.
            let mut dir_ok = false;
            for _ in 0..12 {
                if fs::rename(&trash, &dir).is_ok() { dir_ok = true; break; }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            let state_ok = if dir_ok { store.save_ext_state(&old_state).is_ok() } else { false };
            let extra = if dir_ok && state_ok { "，已恢复语音包，可释放占用后重试".to_string() } else { "，回滚不完整，请检查数据目录".to_string() };
            return Err(format!("删除 TTS 文件失败（可能被占用）：{}{}", e, extra));
        }
    }
    if read_active_id(store) == id { let _ = fs::remove_file(tts_active_path(store.root())); }
    // Clean stale temp/old/trash dirs at tts root; collect failures instead of silently ignoring.
    if let Ok(rd) = fs::read_dir(tts_root(store.root())) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with(".old-") || name.starts_with(".tmp-") || name.starts_with(".stage-") || name.starts_with(".trash-") {
                let path = ent.path();
                let res = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
                if let Err(e) = res { if path.exists() { cleanup_errors.push(format!("{}: {}", name, e)); } }
            }
        }
    }
    if !cleanup_errors.is_empty() {
        return Err(format!("TTS 语音包记录已删除，但清理残留文件失败：{}", cleanup_errors.join("; ")));
    }
    Ok(true)
}

/// Return bytes + path for a whitelisted asset of the current revision of an enabled TTS pack.
pub fn tts_asset_bytes(store: &crate::store::Store, id: &str, file: &str) -> Result<(Vec<u8>, String), String> {
    if !crate::extensions::is_valid_id(id) { return Err("TTS id 无效".into()); }
    let safe = crate::extensions::safe_package_path(file)?;
    let state = store.ext_snapshot();
    let rec = state.tts.iter().find(|t| t.id == id).ok_or_else(|| format!("TTS 语音包 {} 未安装", id))?;
    if !rec.enabled { return Err("TTS 语音包已停用".into()); }
    if !rec.assets.values().any(|a| a == &safe) { return Err("TTS 资源不在资产白名单".into()); }
    let base = if !rec.current_rev.is_empty() { revision_dir(store.root(), id, &rec.current_rev) } else { tts_root(store.root()).join(id) };
    let mut p = base.clone();
    for part in safe.split('/') { p.push(part); }
    if !p.starts_with(&base) { return Err("路径越界".into()); }
    let meta = fs::symlink_metadata(&p).map_err(|_| format!("TTS 资源不存在：{}", safe))?;
    if !meta.is_file() { return Err("TTS 资源不是普通文件".into()); }
    if meta.len() > crate::extensions::MAX_EXTRACTED_BYTES as u64 { return Err("TTS 资源过大".into()); }
    let bytes = fs::read(&p).map_err(|e| format!("读取 TTS 资源失败：{}", e))?;
    Ok((bytes, safe))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::ExtensionState;

    fn manifest_val(version: &str) -> Value {
        json!({
            "format": "qingzhou-tts", "schema": 1, "id": "official-tts-test", "name": "测试离线语音", "version": version,
            "description": "test", "author": "di404", "homepage": "https://github.com/di404/lvdou-tts", "min_app_version": "0.40.0",
            "engine": "lvdou-wasm-v1", "voice": "绿豆", "sample_rate": 24000,
            "license": "MIT (source) + non-commercial model license", "model_license": "MODEL_LICENSE.md",
            "source_repo": "https://github.com/di404/lvdou-tts", "source_commit": "385eb2d0e4ef8729466e5b89a149e0821aef1f89", "noncommercial": true,
            "assets": {"tts_wasm":"engine/lvdou.wasm","g2p_wasm":"engine/g2p.wasm","tts_model":"models/lvdou.lvd","g2p_model":"models/g2p.zg2u"}
        })
    }
    fn files_raw() -> BTreeMap<String, Vec<u8>> {
        let mut m = BTreeMap::new();
        m.insert("tts.json".into(), manifest_val("1.0.0").to_string().into_bytes());
        for d in REQUIRED_DOCS { m.insert((*d).into(), b"notice".to_vec()); }
        m.insert("engine/lvdou.wasm".into(), b"wasm-tts".to_vec());
        m.insert("engine/g2p.wasm".into(), b"wasm-g2p".to_vec());
        m.insert("models/lvdou.lvd".into(), vec![1u8; 64]);
        m.insert("models/g2p.zg2u".into(), vec![2u8; 32]);
        m
    }
    fn pkg(id: &str, version: &str, model: &[u8]) -> (TtsManifest, BTreeMap<String, Vec<u8>>, Vec<TtsFileInfo>) {
        let mut mv = manifest_val(version);
        mv["id"] = json!(id);
        let mut m = files_raw();
        m.insert("tts.json".into(), mv.to_string().into_bytes());
        m.insert("models/lvdou.lvd".into(), model.to_vec());
        let infos: Vec<TtsFileInfo> = m.iter().map(|(name, data)| TtsFileInfo { path: name.clone(), size: data.len() as u64, sha256: crate::extensions::sha256_hex(data) }).collect();
        let man = parse_tts_manifest(&mv).unwrap();
        (man, m, infos)
    }
    fn store() -> (crate::store::Store, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let s = crate::store::Store::open(d.path()).unwrap();
        (s, d)
    }
    fn install(store: &crate::store::Store, id: &str, version: &str, model: &[u8]) -> TtsRecord {
        let (man, files, infos) = pkg(id, version, model);
        install_tts(store, &man, &files, &infos, "official", true, "verified_ed25519", &format!("sha-{}-{}", id, version), "registry").unwrap()
    }

    #[test]
    fn manifest_requires_noncommercial_and_known_engine_and_assets() {
        let m = parse_tts_manifest(&manifest_val("1.0.0")).unwrap();
        assert_eq!(m.engine, "lvdou-wasm-v1");
        assert!(m.noncommercial);
        let mut bad = manifest_val("1.0.0"); bad["noncommercial"] = json!(false);
        assert!(parse_tts_manifest(&bad).unwrap_err().contains("noncommercial"));
        let mut bad2 = manifest_val("1.0.0"); bad2["engine"] = json!("star-wasm-v1");
        assert!(parse_tts_manifest(&bad2).unwrap_err().contains("不支持 TTS 引擎"));
        let mut bad3 = manifest_val("1.0.0"); bad3["assets"].as_object_mut().unwrap().remove("tts_model");
        assert!(parse_tts_manifest(&bad3).unwrap_err().contains("tts_model"));
    }

    #[test]
    fn package_rejects_js_html_and_undeclared_files() {
        let mut f = files_raw();
        f.insert("engine/evil.js".into(), b"alert(1)".to_vec());
        assert!(parse_tts_package_entries(f.into_iter().collect()).unwrap_err().contains("不允许的文件类型"));
        let mut f2 = files_raw(); f2.insert("models/extra.bin".into(), b"x".to_vec());
        assert!(parse_tts_package_entries(f2.into_iter().collect()).unwrap_err().contains("未在 tts.json 声明"));
        let mut f3 = files_raw(); f3.remove("MODEL_LICENSE.md");
        assert!(parse_tts_package_entries(f3.into_iter().collect()).unwrap_err().contains("MODEL_LICENSE.md"));
    }

    #[test]
    fn install_toggle_active_asset_delete_roundtrip_and_refuse_non_official() {
        let (s, _d) = store();
        let (m, map, infos) = pkg("official-tts-test", "1.0.0", &vec![1u8; 64]);
        let mut st = ExtensionState::default();
        let _ = &mut st;
        assert!(install_tts(&s, &m, &map, &infos, "official", false, "x", "sha", "note").is_err());
        let rec = install(&s, "official-tts-test", "1.0.0", &vec![1u8; 64]);
        assert_eq!(rec.id, "official-tts-test"); assert!(rec.enabled); assert_eq!(rec.source_commit, "385eb2d0e4ef8729466e5b89a149e0821aef1f89");
        assert!(revision_dir(s.root(), "official-tts-test", &rec.current_rev).join("tts.json").is_file());
        let stj = tts_status_json(&s);
        assert_eq!(stj["active_id"], "official-tts-test");
        assert_eq!(stj["active"]["assets"]["tts_wasm"], "engine/lvdou.wasm");
        assert!(stj["active"]["asset_urls"]["tts_model"].as_str().unwrap().contains("rev="));
        assert!(stj["notice"].as_str().unwrap().contains("非商业"));
        let (bytes, p) = tts_asset_bytes(&s, "official-tts-test", "engine/lvdou.wasm").unwrap();
        assert_eq!(bytes, b"wasm-tts"); assert_eq!(p, "engine/lvdou.wasm");
        assert!(tts_asset_bytes(&s, "official-tts-test", "../tts.json").is_err());
        assert!(tts_asset_bytes(&s, "official-tts-test", "tts.json").is_err());
        let active = set_active_tts(&s, "official-tts-test").unwrap();
        assert_eq!(active["active_id"], "official-tts-test");
        let off = toggle_tts(&s, "official-tts-test", false).unwrap();
        assert!(!off.enabled);
        assert_eq!(tts_status_json(&s)["active_id"], "");
        assert!(tts_asset_bytes(&s, "official-tts-test", "engine/lvdou.wasm").is_err());
        assert!(delete_tts(&s, "official-tts-test").unwrap());
        assert!(!tts_root(s.root()).join("official-tts-test").exists());
    }

    #[test]
    fn update_keeps_revisions_rollback_and_prunes_with_history_flags() {
        let (s, _d) = store();
        let r1 = install(&s, "official-tts-test", "1.0.0", b"one");
        let rev1 = r1.current_rev.clone();
        let r2 = install(&s, "official-tts-test", "1.0.1", b"two");
        let rev2 = r2.current_rev.clone();
        assert_ne!(rev1, rev2);
        assert_eq!(r2.history.len(), 2);
        assert!(revision_dir(s.root(), "official-tts-test", &rev1).is_dir());
        assert!(revision_dir(s.root(), "official-tts-test", &rev2).is_dir());
        assert_eq!(tts_asset_bytes(&s, "official-tts-test", "models/lvdou.lvd").unwrap().0, b"two");
        let back = rollback_tts(&s, "official-tts-test", &rev1).unwrap();
        assert_eq!(back.current_rev, rev1); assert_eq!(back.version, "1.0.0");
        assert_eq!(tts_asset_bytes(&s, "official-tts-test", "models/lvdou.lvd").unwrap().0, b"one");
        let stj = tts_status_json(&s);
        let hist = stj["active"]["history"].as_array().unwrap();
        assert_eq!(hist.len(), 2);
        assert!(hist.iter().any(|h| h["rev"] == rev2 && h["rollback_available"] == true));
        // Install 1.0.2/1.0.3/1.0.4 -> keep only latest 3 revision dirs; old history remains metadata-only.
        let r3 = install(&s, "official-tts-test", "1.0.2", b"three"); let _ = r3;
        let r4 = install(&s, "official-tts-test", "1.0.3", b"four"); let _ = r4;
        let r5 = install(&s, "official-tts-test", "1.0.4", b"five");
        assert_eq!(r5.history.len(), 5);
        let dirs: Vec<String> = fs::read_dir(revisions_root(s.root(), "official-tts-test")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(dirs.len(), KEEP_TTS_REVISIONS, "only last KEEP_REVISIONS real revision dirs retained: {:?}", dirs);
        assert!(!revision_dir(s.root(), "official-tts-test", &rev1).exists());
        let stj2 = tts_status_json(&s);
        let hist2 = stj2["active"]["history"].as_array().unwrap();
        assert!(hist2.iter().any(|h| h["rev"] == rev1 && h["rollback_available"] == false));
        assert!(rollback_tts(&s, "official-tts-test", &rev1).is_err(), "pruned revision must not be rollbackable");
        // current rev is retained and rollback to a kept older rev works.
        let kept_old = hist2.iter().find(|h| h["rollback_available"] == true).unwrap()["rev"].as_str().unwrap().to_string();
        assert!(rollback_tts(&s, "official-tts-test", &kept_old).is_ok());
    }

    #[test]
    fn max_voices_limit_is_checked_before_writing_revision_and_failed_state_save_rolls_back() {
        let (s, _d) = store();
        for i in 0..MAX_TTS_VOICES {
            install(&s, &format!("official-tts-{}", i), "1.0.0", b"x");
        }
        let (man9, files9, infos9) = pkg("official-tts-9", "1.0.0", b"x");
        let err = install_tts(&s, &man9, &files9, &infos9, "official", true, "verified_ed25519", "sha9", "note").unwrap_err();
        assert!(err.contains("上限"), "{}", err);
        assert!(!tts_root(s.root()).join("official-tts-9").exists(), "limit failure must not leave staged files");
        // State persistence failure on update keeps old revision and removes new one.
        let rec1 = s.ext_snapshot().tts.iter().find(|t| t.id == "official-tts-0").unwrap().clone();
        let old_rev = rec1.current_rev.clone();
        let (man2, files2, infos2) = pkg("official-tts-0", "1.0.1", b"new");
        let ext_file = s.root().join("extensions.json");
        fs::remove_file(&ext_file).unwrap();
        fs::create_dir(&ext_file).unwrap();
        let err2 = install_tts(&s, &man2, &files2, &infos2, "official", true, "verified_ed25519", "sha2", "note").unwrap_err();
        assert!(err2.contains("保存 TTS 扩展状态失败"), "{}", err2);
        assert_eq!(s.ext_snapshot().tts.iter().find(|t| t.id == "official-tts-0").unwrap().current_rev, old_rev);
        let dirs: Vec<String> = fs::read_dir(revisions_root(s.root(), "official-tts-0")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(dirs, vec![old_rev.clone()], "failed save must leave only old revision dir: {:?}", dirs);
        assert_eq!(tts_asset_bytes(&s, "official-tts-0", "models/lvdou.lvd").unwrap().0, b"x");
        fs::remove_dir(&ext_file).unwrap();
        let rec2 = install(&s, "official-tts-0", "1.0.1", b"new");
        assert_ne!(rec2.current_rev, old_rev);
        assert_eq!(tts_asset_bytes(&s, "official-tts-0", "models/lvdou.lvd").unwrap().0, b"new");
    }

    #[test]
    fn rollback_state_save_failure_keeps_current_and_delete_cleans_stale_or_reports_locked() {
        let (s, _d) = store();
        let r1 = install(&s, "official-tts-test", "1.0.0", b"one");
        let rev1 = r1.current_rev.clone();
        let _r2 = install(&s, "official-tts-test", "1.0.1", b"two");
        let cur = s.ext_snapshot().tts[0].current_rev.clone();
        let ext_file = s.root().join("extensions.json");
        fs::remove_file(&ext_file).unwrap(); fs::create_dir(&ext_file).unwrap();
        assert!(rollback_tts(&s, "official-tts-test", &rev1).is_err());
        assert_eq!(s.ext_snapshot().tts[0].current_rev, cur);
        fs::remove_dir(&ext_file).unwrap();
        // Stale .old-* / .tmp-* dirs should be cleaned by install/delete cleanup.
        let stale = tts_root(s.root()).join(".old-stale"); fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("x"), b"x").unwrap();
        // Windows: readonly model file makes delete fail and must roll back state/dir for retry.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let model = revision_dir(s.root(), "official-tts-test", &cur).join("models").join("lvdou.lvd");
            let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&model).unwrap();
            let err = delete_tts(&s, "official-tts-test").unwrap_err();
            assert!(err.contains("删除 TTS"), "{}", err);
            assert!(s.ext_snapshot().tts.iter().any(|t| t.id == "official-tts-test"), "failed delete must keep/restore record: {}", err);
            assert!(revision_dir(s.root(), "official-tts-test", &cur).is_dir(), "failed delete must restore revision dir");
            drop(lock);
        }
        assert!(delete_tts(&s, "official-tts-test").unwrap());
        assert!(!stale.exists(), "stale .old-* dir must be cleaned");
        assert!(!tts_root(s.root()).join("official-tts-test").exists());
    }
    #[test]
    fn v42_generic_speak_text_tool_tracks_tts_state_and_validates_without_hardcoding_voice() {
        let (s, _d) = store();
        let names = |st: &crate::store::Store| -> Vec<String> {
            crate::tools::tools_json_for(st).as_array().unwrap().iter()
                .map(|t| t["function"]["name"].as_str().unwrap_or("").to_string()).collect()
        };
        let n0 = names(&s);
        assert!(!n0.iter().any(|n| n == "speak_text"), "no voice pack => no speak_text tool: {:?}", n0.iter().filter(|n| n.contains("speak")).collect::<Vec<_>>());
        let c0 = crate::tools::runtime_tools_context(&s);
        assert!(c0.contains("没有已安装并启用的离线 TTS 语音包") && c0.contains("设置→扩展→离线 TTS 语音包") && c0.contains("speak_text"), "{}", c0);
        let rec = install(&s, "official-tts-test", "1.0.0", &vec![1u8; 64]);
        let n1 = names(&s);
        assert!(n1.iter().any(|n| n == "speak_text"), "any compatible active TTS pack => generic speak_text tool");
        let c1 = crate::tools::runtime_tools_context(&s);
        assert!(c1.contains("speak_text") && c1.contains(&rec.name) && c1.contains("仅限非商业") && c1.contains("lvdou-wasm-v1"), "{}", c1);
        assert!(!crate::tools::needs_approval_in(&s, "speak_text", false), "interactive speak_text is harmless read-only action (no approval)");
        assert!(!crate::tools::is_read_only_tool_in(&s, "speak_text"), "unattended scheduler must deny speak_text");
        // Validation happens before any frontend bridge wait.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let reg = crate::agent::RunRegistry::new();
        let err_empty = rt.block_on(crate::tools::run_tool_in_agent_with_registry(&s, "default", "speak_text", &json!({"text":"   "}), false, None, Some(&reg))).unwrap_err();
        assert!(err_empty.contains("非空 text"), "{}", err_empty);
        let long = "字".repeat(2001);
        let err_long = rt.block_on(crate::tools::run_tool_in_agent_with_registry(&s, "default", "speak_text", &json!({"text": long}), false, None, Some(&reg))).unwrap_err();
        assert!(err_long.contains("最多 2000 字"), "{}", err_long);
        let err_speed = rt.block_on(crate::tools::run_tool_in_agent_with_registry(&s, "default", "speak_text", &json!({"text":"你好","speed":9}), false, None, Some(&reg))).unwrap_err();
        assert!(err_speed.contains("0.7 到 1.5"), "{}", err_speed);
        let err_no_bridge = rt.block_on(crate::tools::run_tool_in_agent_with_registry(&s, "default", "speak_text", &json!({"text":"你好"}), false, None, None)).unwrap_err();
        assert!(err_no_bridge.contains("缺少应用运行时"), "{}", err_no_bridge);
        // Disable => tool disappears and prompt gives guidance; re-enable => returns; delete => guidance again.
        toggle_tts(&s, &rec.id, false).unwrap();
        assert!(!names(&s).iter().any(|n| n == "speak_text"));
        assert!(crate::tools::runtime_tools_context(&s).contains("没有已安装并启用的离线 TTS 语音包"));
        toggle_tts(&s, &rec.id, true).unwrap();
        assert!(names(&s).iter().any(|n| n == "speak_text"));
        assert!(delete_tts(&s, &rec.id).unwrap());
        assert!(!names(&s).iter().any(|n| n == "speak_text"));
        let err_novoice = rt.block_on(crate::tools::run_tool_in_agent_with_registry(&s, "default", "speak_text", &json!({"text":"你好"}), false, None, Some(&reg))).unwrap_err();
        assert!(err_novoice.contains("未安装启用的离线 TTS 语音包") && err_novoice.contains("设置→扩展→离线 TTS 语音包"), "{}", err_novoice);
    }

}
