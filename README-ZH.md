<p align="center">
  <a href="https://space.pentomake.com">
    <picture>
      <img src="docs\media\readme\space.png" alt="Space">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/pentomake/space/blob/main/LICENSE.md">
    <img src="https://img.shields.io/github/license/pentomake/space?style=for-the-badge&color=red" alt="License">
  </a>
  <a href="https://github.com/pentomake/space/releases">
    <img src="https://img.shields.io/github/v/release/pentomake/space?style=for-the-badge&color=green" alt="Latest Release">
  </a>
  <a href="https://github.com/pentomake/space/blob/main/Cargo.toml">
    <img src="https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fpentomake%2Fspace%2Fmain%2FCargo.toml&query=%24.workspace.package.edition&label=Rust&style=for-the-badge&color=blue" alt="Rust Edition">
  </a>
  <br>
  <a href="README-DE.md">Deutsch</a> | <a href="README.md">English</a> | <a href="README-ES.md">Español</a> | <a href="README-FR.md">Français</a> | <a href="README-PT.md">Português</a> | <a href="README-TR.md">Türkçe</a> | <a href="README-AR.md">العربية</a> | <a href="README-HI.md">हिन्दी</a> | <strong>中文</strong> | <a href="README-JA.md">日本語</a>
</p>

Space 是一个面向编码代理的原生桌面控制应用：把你日常使用的代理 CLI、工具、项目和设备集中到同一个界面。与其困在浏览器标签页里，或被锁死在单一供应商上，不如让 Space 操控你机器上已经装好的编码代理，从 Claude Code 到 Cursor，同时每场会话、每个产物和每项设置都保留在你自己的硬件上。

在界面之下，Space 将一个快速的原生应用与一个真正的引擎结合在一起：一个本地服务，负责管理会话、对话记录、终端和工作区状态，可从应用或 MCP 客户端访问。Linux、macOS 和 Windows 均受支持。

---

### 为什么选择 Space

* **自带代理。** Antigravity、Claude Code、Codex、Cursor、Devin、fx、Grok、Hermes、Muse Code、OpenCode 和 Pi 全部通过各自的原生协议或 ACP 接入同一个界面。你按会话选择 harness 和模型，而无论底层是哪个代理，Space 都让工作流程保持一致。

* **默认原生。** Space 用 Rust 编写，并以 GPUI 渲染；GPUI 是支撑 Zed 的界面框架，已作为项目内代码引入并扩展。没有 Electron，没有浏览器外壳：流式对话记录、带语法高亮的 diff 和实时终端面板即使面对长会话依然流畅。

* **本地优先。** 会话、配置和工作区状态都保存在你自己数据目录下的磁盘上，引擎在应用进程内启动，不需要账号。断网不会中断你的工作；同步是可选的主动选择，而不是必须依赖的功能。

* **为真实工作而构建。** 每次运行都依托持久化的命令队列和崩溃恢复日志，被打断的对话会从断点继续，而不是因重启而丢失进度。

* **是完整的工作区，不是聊天框。** 在对话旁边，Space 附带文件浏览器、内嵌 PTY 终端、Git 变更和 diff 视图、拉取请求面板、内嵌浏览器，以及一个可搜索操作、会话、工作区文件和文件内容的命令面板。

* **需要时就用语音。** 听写和全窗口语音界面运行在本地语音转文字模型上，你的音频永远无需离开这台机器。

---

### 支持的代理

Space 用每个代理 CLI 真正使用的协议与它通信：

* **Antigravity**（Google）：通过 ACP 接入。
* **Claude Code**（Anthropic）：通过其原生流式协议接入。
* **Codex**（OpenAI）：通过其原生 app-server 协议接入。
* **Cursor**：通过 Cursor Agent SDK 接入。
* **Devin**（Cognition）：通过 ACP 接入。
* **fx**（Vercel）：通过其原生 ACP 服务器接入。
* **Grok**（xAI）：Grok Build 代理，通过 ACP 接入。
* **Hermes**（Nous Research）：通过 ACP 接入。
* **Muse Code**（Meta）：通过 Muse Session Protocol（MSP）原生接入。
* **OpenCode**（SST）：通过其 HTTP/SSE 服务器协议原生接入。
* **Pi**：通过其原生 JSONL-RPC 协议接入。

每个 harness 都保持独立安装：Space 只会在侧边栏提示更新，而不会背着你擅自改动什么；输入区里的 harness 和模型选择器支持按会话切换代理：用一个模型做规划，用另一个模型做实现。

---

### 对话

Space 将每场会话保存在本地，开发因此可以延续数天，而不是困在一个窗口里：历史可搜索、可恢复，对话可以重命名或分叉为侧边会话，便于探索另一种方案而不丢原来的对话线索，草稿在重启之后依然存在。

对话记录本身经过虚拟化与增量解析：Markdown、语法高亮、LaTeX 数学、折叠的工具组和固定在底部的流式输出在成千上万条消息下依然流畅。输入区的 Send/Steer/Stop 流程让你把消息排到正在运行的回合后面，中途用一句纠正来改变代理的方向，或者直接打断它。当代理向你提问时，回答直接在会话中完成，图片或截屏也可以就地附着在对话上。

---

### 工作区

Space 把项目当作对话的一部分，而不是另一个独立程序：

* **文件面板**：文件浏览器，支持 Git 状态、重命名和快速编辑。
* **终端**：内嵌的 PTY 标签页，带有限回放，原生渲染。
* **变更**：并排 diff 和 Git 变更视图，就在聊天旁边。
* **拉取请求**：一个专门用于评审、评论和待办跟踪的面板。
* **浏览器**：与工作并置的真正多标签页 webview，用于预览和文档。
* **Appshots**：截取桌面上的任意窗口，并附带应用的辅助功能上下文，让代理看到你所看到的。
* **命令面板**：一次按键即可搜索操作、会话、工作区文件和文件内容。

右侧面板可以在文件、diff、终端、侧边会话、子代理对话记录和浏览器之间切换，而不让对话离开视线。

---

### 语音

听写和全窗口语音界面运行在本地语音转文字模型上：你负责说，Space 负责打字，字幕和实时转写也在同一个界面中显示。你的音频永远不会离开这台机器。

---

### MCP

`space mcp` 运行一个 Model Context Protocol stdio 服务器，为引擎的本地 API 提供代理，让外部工具和其他代理通过标准化接口操控你的 Space 会话。

---

### 安全

发现了漏洞？请私下报告而不是开公开 issue：报告流程和联系方式在 [SECURITY.md](./SECURITY.md)。

---

### 参与贡献

Space 以开放方式开发，欢迎一切贡献。支持更多代理 CLI 的 harness 驱动、对话记录与终端的修复、打包以及文档都很有价值。小的、聚焦的 pull request 最容易评审。

在开始一个较大的改动之前，请先阅读[贡献指南](./CONTRIBUTING.md)，并开一个 issue 讨论方向，使工作与项目本地优先、原生桌面的定位保持一致。每位参与者都同意遵守[行为准则](./CODE_OF_CONDUCT.md)。

---

### 赞助

Space 由一个小团队构建和维护，赞助能让它保持这样：赞助款项用于原生引擎和更多的代理 harness。如果 Space 为你的团队节省了时间，欢迎通过 [space@pentomake.com](mailto:space@pentomake.com) 联系我们成为赞助者。

---

### 许可证

Space 采用 [GPL-3.0 许可证](./LICENSE.md)。
