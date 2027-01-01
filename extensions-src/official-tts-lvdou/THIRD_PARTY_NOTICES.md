# Third-party notices / 来源与第三方许可

本扩展包是轻舟（Qingzhou）对 **绿豆 TTS (lvdou-tts)** 的官方可选离线 TTS 语音包封装，不是绿豆原作者发布的应用。

## 绿豆 TTS (lvdou-tts)
- 作者 / Author: di404
- 仓库 / Source: https://github.com/di404/lvdou-tts
- 固定 commit: 385eb2d0e4ef8729466e5b89a149e0821aef1f89 (2027-01-01)
- 源码与文档许可: MIT License, Copyright (c) 2026-2027 di404 —— 完整文本见同包 LICENSE。
- 复用文件:
  - engine/lvdou.wasm（由上游 src/lvdou.cpp 编译的 WebAssembly 推理引擎）
  - engine/g2p.wasm（上游拼音推理 WebAssembly）
  - models/lvdou-89kb.lvd（上游 models/lvdou-89kb.lvd；web/models/lvdou.lvd 同内容）
  - models/g2p.zg2u（上游 web/models/g2p.zg2u）
  - 内置适配器 core/ui/tts-engine.js 改写自上游 web/js/engine.js（MIT），文件头保留版权/MIT 声明。
- 源码/文档 MIT 许可不适用于模型权重、拼音模型、训练语料或其他第三方数据。

## 模型与语料许可（非商业）
- 上方 modal: MODEL_LICENSE.md 随包保留。
- 语音模型 lvdou-89kb.lvd 使用标贝 **BZNSYP / CSMSC** 语料训练；标贝公开语料条款仅限**非商业用途**。
- 拼音模型 g2p.zg2u 使用 BZNSYP 文本/拼音标注，并结合 **pypinyin** 词典构建。
- 在作者有权授权范围内，语音模型/拼音模型可用于非商业使用、修改及再分发，须保留 MODEL_LICENSE.md、本来源声明及第三方许可；第三方权利与语料条款仍适用。
- 本说明不代表标贝对训练产物商用或再分发的授权；**不得商用、不得声称标贝授权或可商用**。商业用途请自行另行确认相关权利和授权。

## pypinyin
- 仓库: https://github.com/mozillazg/python-pinyin （MIT License；拼音词典用于构建 g2p 模型，不随本包分发源码）。
- 相关许可与版权归 pypinyin 作者所有。

## 语音包数据边界
- 包内只有 tts.json、许可/来源说明文本、WASM 推理引擎与模型文件；不包含任意 JavaScript/HTML、shell 脚本或网络权限声明。
- 语音合成完全在本机轻舟 WebView 内通过 WebAssembly 完成，不联网；扩展仅可按官方签名注册表安装/更新。
