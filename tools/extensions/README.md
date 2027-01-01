# 轻舟扩展发布工具（v20）

这个目录只放**公开**的发布脚本与说明；Ed25519 私钥永远不放在仓库里。

- 钉在 App 里的公钥（raw Ed25519, base64）：`V3ZmaSDqFHogKhhE7p8YftOySjs++QwRwubHOuy72Ps=`
- 私钥位置（本机，仓库外）：`../../.toolchain/qz-ed25519-private.pem`（相对 `projects/qingzhou`；也可用 `QZ_EXTENSION_PRIVATE_KEY` 指定）
- 公钥 PEM（核对用）：`../../.toolchain/qz-ed25519-public.pem`

## 本地示例与签名发布

```powershell
# 在项目根目录 projects/qingzhou 下（需要本机仓库外私有 key 与 node）
node tools/extensions/build-extensions.mjs `
  --src extensions-src/registry-source.json `
  --out-dir extensions `
  --base-url https://raw.githubusercontent.com/Holin2020/qingzhou/main/extensions `
  --mirror-base-urls "https://cdn.jsdelivr.net/gh/Holin2020/qingzhou@main/extensions,https://fastly.jsdelivr.net/gh/Holin2020/qingzhou@main/extensions"
```

脚本做四件事：

1. 把 `extensions-src/registry-source.json` 里每个 `path` 目录确定性压成 deflate ZIP（排序文件、拒绝符号链接/隐藏文件/非法路径/超限包）；
2. 写每个包的 `size` 与 `sha256`；对 `official: true` 的包，用 Ed25519 私钥签名**归档原始字节**，写入注册表条目的 `signature`（base64）；
3. 生成 `dist/extensions/registry.json`（无顶层签名字段，便于客户端直接读取），并用同一把私钥对 registry.json 原始字节签名，写**分离签名** `registry.json.sig`；
4. 用钉住公钥自检每个包签名与注册表签名；私钥与公钥不匹配会直接失败。

v22 默认注册表为 `https://raw.githubusercontent.com/Holin2020/qingzhou/main/extensions/registry.json`；公开仓库的 `extensions/` 目录即发布目录（同时保留 `registry.json.sig` 分离签名与示例 ZIP；镜像地址写进条目 `mirrors[]`）。App v22 新装或从旧占位默认迁移后直接可用，用户点「检查扩展更新」才读取。

## 扩展源 / 注册表格式

`registry-source.json`（构建输入，非客户端请求格式）：

```json
{
  "format": "qingzhou-extensions-source",
  "version": 1,
  "packages": [
    {
      "id": "official-weather", "name": "官方天气示例", "type": "plugin",
      "version": "1.0.0", "path": "official-weather",
      "description": "...", "author": "...", "official": true,
      "min_app_version": "0.20.0",
      "permissions": { "domains": ["wttr.in"], "tools": ["weather"], "secrets": [] }
    }
  ]
}
```

生成的 `registry.json`：`{ format:"qingzhou-registry", version:1, entries:[...] }`。条目字段：`id/name/type(skill|plugin)/version/description/author/official/min_app_version/download_url/mirrors[]/sha256/size/permissions?/signature?`。`official:true` 必须带 `signature`；`permissions` 可选，用于用户确认弹窗展示，客户端会核对它至少列出包内实际域名/密钥/工具（防止把宽权限描述成窄权限）。

## 包格式

### 技能包（skill）

一个 ZIP，根目录有 `SKILL.md`，其余是文本参考/模板文件（UTF-8；不执行代码、不放二进制）。

```markdown
---
id: official-checklist
name: 官方结构化检查清单
version: 1.0.0
description: 一句话说明
trigger: 什么时候该用
applies_to: 轻舟 · 所有渠道
---
# 步骤
1. 需要模板时用 skill_read(id, file) 读取 references/template.md。
```

- 包内路径必须是安全相对路径；禁止 `..`、绝对路径、盘符、隐藏文件；参考文件最多 20 个、单文件 ≤64,000 字符、总计 ≤512KB。
- 技能只是说明：系统提示只注入紧凑索引（id/名称/版本/何时用）；正文和参考文件由模型按需调用 `skill_read` 读取。技能不能动态授予工具、改审批规则或执行代码。
- 同一 id 更新保留历史快照（最多 50 个版本）；历史可用于手动回滚，删除整个技能时一并删除。

### HTTP 插件包（plugin）

ZIP 根目录有 `plugin.json`（或 `manifest.json`）。这是**声明式** schema，不是 JS/代码插件：

```json
{
  "format": "qingzhou-plugin", "schema": 1,
  "id": "official-weather", "name": "官方天气示例", "version": "1.0.0",
  "description": "...", "author": "...", "min_app_version": "0.20.0",
  "secrets": [{ "key": "API_KEY", "label": "API Key", "required": true }],
  "tools": [{
    "name": "weather",
    "description": "查询某地天气",
    "input_schema": { "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] },
    "method": "GET",
    "url_template": "https://api.example.com/weather?city={city}",
    "headers": { "Authorization": "Bearer {{secret.API_KEY}}" },
    "query": {},
    "allowed_domains": ["api.example.com"],
    "timeout_ms": 10000,
    "max_response_bytes": 65536
  }]
}
```

- `method` 只支持 `GET/POST/PUT/PATCH/DELETE`；`GET` 默认只读，不能带 `body_template`。
- `url_template` 必须以 `http://` 或 `https://` 开头，域名部分不能使用占位符/凭据/端口模板；**URL 模板里禁止 `secret.KEY`**，密钥只能放进 headers/query/body 模板。
- 占位符：单花括号 `{arg}` 或双花括号 `{{arg}}`；密钥写作 `{{secret.KEY}}`。参数必须在 `input_schema` 定义；密钥必须在 `secrets` 声明，缺失必填密钥会在发请求前拒绝。
- `allowed_domains` 必填、非空、最多 20 项；支持精确域名与 `*.example.com` 子域通配（不匹配裸根域）；重定向逐跳检查目标域名并限制次数。
- `headers` 禁止覆盖 `Host/Content-Length/Transfer-Encoding/Connection/Upgrade/TE/Trailer`，头值模板渲染后只允许可打印 ASCII/制表符且不能含换行。
- `timeout_ms` 100..30000；`max_response_bytes` 16..262144（默认 65536）。响应超限会截断并标注，输出明确标记为外部不可信资料。
- 审批：写方法或 `read_only` 不成立（或显式 `requires_approval:true`）每次调用都走审批；只读 GET 受「允许联网工具」设置控制（`approve_network` 开启时也要审批），无人值守模式只允许只读 GET。
- `secrets` 单独保存在数据目录的 `plugin_secrets.json`（不进 `extensions.json`、不进导出备份、不进模型消息、API 只返回 configured 布尔，响应/报错做脱敏）。
- 插件 manifest 没有任意 JS 执行、shell、文件系统或本地网络沙箱外能力；当前不支持 OAuth 交互或非 HTTP 协议。

### 离线 TTS 语音包（tts，v40+）

官方可选离线语音扩展。仅接受 **official: true + Ed25519 signature**；本地/未签名 TTS ZIP 被客户端拒绝。ZIP 根目录含 `tts.json`（format `qingzhou-tts`, schema 1），并必须带 `LICENSE`、`MODEL_LICENSE.md`、`THIRD_PARTY_NOTICES.md`。

```json
{
  "format": "qingzhou-tts", "schema": 1,
  "id": "official-tts-lvdou", "name": "绿豆 TTS（离线中文语音）", "version": "1.0.0",
  "author": "di404（绿豆 TTS 原作者）；轻舟官方扩展打包",
  "homepage": "https://github.com/di404/lvdou-tts", "min_app_version": "0.40.0",
  "engine": "lvdou-wasm-v1", "voice": "绿豆（原版）", "sample_rate": 24000,
  "license": "MIT（源码/文档）+ 非商业模型许可（MODEL_LICENSE.md）",
  "model_license": "MODEL_LICENSE.md",
  "source_repo": "https://github.com/di404/lvdou-tts", "source_commit": "385eb2d0e4ef8729466e5b89a149e0821aef1f89",
  "noncommercial": true,
  "assets": { "tts_wasm": "engine/lvdou.wasm", "g2p_wasm": "engine/g2p.wasm", "tts_model": "models/lvdou-89kb.lvd", "g2p_model": "models/g2p.zg2u" }
}
```

- 允许文件：tts.json、许可/说明文本（.md/.txt/LICENSE）、engine/ 或 models/ 下的 .wasm/.lvd/.zg2u/.bin；禁止 .js/.html/.sh 及任何未在 tts.json assets/必需文档中列出的文件；沿用 ZIP ≤512KB、解压 ≤1MB、≤64 文件限制。
- `engine` 目前支持 `lvdou-wasm-v1`（内置 UI 适配器 `core/ui/tts-engine.js`，MIT 改编自绿豆上游 engine.js；模型/拼音模型按 MODEL_LICENSE 非商业）。`noncommercial` 对 lvdou 必须 true；语音模型/拼音模型基于标贝 BZNSYP(CSMSC) 语料，不得商用或声称标贝授权。
- 打包脚本校验 tts.json 的 format/schema/id/version/assets/许可文件与 noncommercial，并在 registry 条目写入 `license`、`noncommercial`；tts registry-source 必须 official=true。
- 语音包在 App 内设置→扩展→「离线 TTS 语音包」安装/启用/设为当前/更新/历史版本回滚/卸载；每个版本保存于独立目录 `tts/<id>/revisions/<rev>/`（保留最近 3 个真实 revision），安装/更新先完整写新 revision 并校验，再原子保存 extensions.json，失败回滚暂存目录；回滚会从目标 revision 重新校验 tts.json/资产并恢复完整记录；删除失败会报错并尝试恢复。`/api/tts/asset` 仅返回当前启用 revision 的白名单资产。备份导入会停用语音包。

## 发布与验收流程

1. 修改 `extensions-src/` 里的包目录与 `registry-source.json`；
2. 运行上面的构建命令（必须能读到仓库外的私钥）；
3. 上传 `extensions/`，保证 `download_url`/`mirrors[]` 是 HTTPS；
4. 在设置→扩展填注册表 URL，点「检查扩展更新」，安装官方包；第三方包需二次确认。

测试夹具在 `tests/fixtures/extensions/`（v1/v2 两套注册表 + 已签包），由 `tests/acceptance.mjs` 与 `tests/ui-dom-harness.mjs` 使用；它们只用于自动化测试，不写入仓库外的私钥。
