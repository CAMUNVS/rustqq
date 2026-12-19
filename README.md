<p align="center">
  <img src="assets/icon-rq.svg" width="96" height="96" alt="RustQQ" />
</p>

<h1 align="center">RustQQ</h1>

> **非官方重写（unofficial rewrite）**
>
> **此项目完全由AI生成，也就是说这是wish coding**
> 
> 本项目是 [feijx3/OpenQQ](https://github.com/feijx3/OpenQQ) 的 Rust 重实现，由第三方维护，
> **与上游作者没有隶属、合作或背书关系**。2026-12 起产品名改为 **RustQQ**（原名 OpenQQ-rs）；
> 仓库已迁到 `CAMUNVS/rustqq`，旧 `CAMUNVS/openqq-rs` 链接由 GitHub 自动跳转；上游来源与兼容标识仍保留 OpenQQ 字样。
>
> 上游于 2026-11-30 清空了仓库源码；本项目的 `third_party/openqq-native/` 取自清空前的快照，
> 本地改动（Cookie 读取、发说说、多会话容错等）逐条登记在
> [UPSTREAM.md](third_party/openqq-native/UPSTREAM.md)。
>
> 因为包含上游 AGPL-3.0 代码，**整仓（含本项目新写的 Rust 代码）按 AGPL-3.0-or-later 发布**，
> 著作权归属不因重写而转移。详见 [NOTICE](NOTICE)。

RustQQ 是用 Rust 重写的 QQ 机器人桌面客户端，替代上游 [feijx3/OpenQQ](https://github.com/feijx3/OpenQQ) 的 WebUI：
**原生单进程**——C++ 注入 QQ NT → 命名管道 → Rust 宿主（OneBot v11）→ CPU 光栅界面直接画在窗口里，
不带浏览器、本体不带 Node 运行时（外置模式的 NapCat / SnowLuma 使用随包附带的 Node）。

## 下载

最新版在 [Releases](https://github.com/CAMUNVS/rustqq/releases)：

> RustQQ 0.2.8.4：动效与稳定性版。侧栏指示条按距离调整速度、连续点击从当前位置转向，正文切页原位淡入，外观新增「切换动效：灵动 / 减少动态效果」；接入旅行明信片 / 旅游假期插件，空间说说支持最多 9 张图；修复每日定时补发、WebSocket 断线回执与退出时配置保存等可靠性问题。

| 文件 | 适合 | 说明 |
|---|---|---|
| `RustQQ-Setup-x.y.z.exe` | 装完就用 | 图形向导，可自选安装位置（支持浏览文件夹）、可选开始菜单 / 桌面快捷方式；可在「应用和功能」里卸载 |
| `RustQQ-x.y.z-win64-portable.zip` | 随身带 / 不想装 | 解压即用，配置写在 exe 旁边的 `settings.json` |

安装包默认装到 `%LOCALAPPDATA%\Programs\RustQQ`，**刻意不装到 `Program Files`**：本程序把配置写在 exe 旁边，装到系统目录会因 UAC 文件虚拟化导致「保存设置失败」。安装器允许你自己改位置，但选到系统目录时会先给出提示。

> **注意**：安装包随带热附着所需的上游注入运行时（`native/bin` 与 `native/` 下的 session 脚本），以及外置模式的 NapCat / SnowLuma 运行时（`runtime/`，首次选择时自动解压）；`third_party/` 源码目录不进包，AGPL 署名见 `NOTICE`。

安装包没有做代码签名，首次运行时 Windows 可能弹 SmartScreen 提示（选「更多信息 → 仍要运行」）。

自己出包：

```powershell
powershell -File packaging\build-release.ps1 -Version 0.2.8.4
```

## 它是什么 / 不是什么

- ✅ 本地客户端桥接：在你自己登录的 QQ NT 客户端上注入收发通道
- ✅ 兼容 OneBot v11 正向 WebSocket（NapCat / LLOneBot 等可直接连）
- ❌ 不是协议破解，不碰服务器，只和本机 QQ 客户端交互
- ⚠️ 仅 Windows（注入层 + 帧节奏锁定都绑 Win32）

## 特性

- 八页界面：消息 / 日志 / 插件 / 人格 / 外观 / 连接 / 工作台 / 设置
- **内置协议端（0.2.6）**：NapCat 4.18.41 与 SnowLuma 2.4.2 随安装包分发；设置页只选「原生 / 外置 / 直连」，外置再点 NapCat 或 SnowLuma 切换。exe、参数、工作目录、WebUI 端口、OneBot 反向 WS 全部由 RustQQ 自动生成，不需要装 Node，也不需要在 AstrBot 里手填地址
- **AstrBot 反向 WS**：外置模式自动把协议端接到 `ws://127.0.0.1:6199/ws`，AstrBot 只负责回复；切换协议端会先停另一个，避免同一个 QQ 双回
- 工作台（0.2.4.1 测试版，0.2.4.3 收口，0.2.5 布局对齐）：本地信息台、日志 / 进程监控、全局启动器（`Ctrl+K` / `Ctrl+Alt+Space`）、字幕 / 波形编辑器（SRT 读写、WAV / MP3 波形、MCI 播放）
- QQ 热附着（0.2.4.3）：QQ 已登录运行时也能接管；RustQQ 重启后常驻 hook 自动重连，不再要求退出 QQ 重来
- OneBot v11 服务端（R2）：HTTP / 正向 WS 共用 `127.0.0.1:6700`，30 个 action，事件、图片、引用、@、群管、表情回应已接通
- 外观（0.2.4，不是插件）：背景图（缩放 / 模糊 / 强度，带毛玻璃透出）、主题色 10 预设 + 自定义 hex、明暗与五种底色系、圆角 / 字号，改完即时生效，一键恢复默认
- 60Hz 帧节奏锁定：动效按真实时间推进，帧步距稳定 17~18ms（`sw-after.txt`）
- 人格 + 大模型：人格提示词直接作 system prompt，OpenAI 兼容接口（DeepSeek 等）
- 插件流水线（0.2.8.1 起）：内置插件为 **关键词回复**、**名片点赞**、**空间说说**、**官方机器人告警**、**QQ 应急通道**；其余插件代码保留但暂不注册，等单独修稳后再放回
- **官方机器人告警（0.2.8）**：进程内监控主循环心跳和 QQ 链路，异常时用 QQ 官方机器人发群告警；优先被动回复，主动消息每群每月最多 4 条；`ClientSecret` 走 DPAPI 加密。凭证有效就先连 Gateway 收群事件，群里 @ 一次机器人就会自动记录群 openid 并落盘（多个群取最后 @ 的，仍可手动改）。告警时一般没有 5 分钟被动窗口，群主必须在群设置里打开「机器人主动在群聊内发言」。边界：RustQQ 自身崩溃 / 被强杀 / 整机断网时无法发出
- **QQ 应急通道（0.2.8.1 起，0.2.8.2 修复）**：桥不可用时用 Windows UIA 只读会话和聊天记录，不注入、不读内存；QQ 最小化会自动无焦点恢复。默认只读，只有打开「允许发送」且目标会话在可回白名单里，才用真实键盘发一条纯文本；发送前检查会话标题、输入框回读，发送后回读确认清空，任一步对不上就停手。0.2.8.2 修复未读会话的嵌套文本行解析，停用插件后所有动作都会被拒绝，预演绑定进程/会话/文本。
- 本地 Agent 底座（0.2.4）：记忆、待推事件、抓取去重都存在 `data/agent.db`（SQLite / WAL）；`on_heartbeat` 让输入源在没连 QQ 时也能照常抓，连上后再推
- 空间说说要登录态：设置页「QQ 空间登录态 → 扫码登录空间」会拉起独立小窗口，用手机 QQ 扫码后自动保存 cookie（含 HttpOnly 的 `p_skey`）到 `data/qzone_cookie.json`
- 空间操作：`/发动态` 之外还有 `/删动态`、`/说说评论`、`/说说转发`，不带 tid 就作用于最新一条
- 测试发送白名单：设置页可限定只往指定 QQ / 群发消息，测试期防止误发到别人
- 会话多时会话条横向滚动，不撑爆窗口

## 快速开始

环境：Rust 1.85+（edition 2024）、VS 2022 BuildTools（MSVC + rc.exe）或 LLVM（clang-cl + llvm-rc）。

推荐走 VsDevCmd；如果没装 VS，`build.rs` 会退回 LLVM 的 `llvm-rc.exe`（也可用 `LLVM_RC` 指定），两者都没有才会降级成没图标的 exe：

```powershell
cmd /c "`"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\Common7\Tools\VsDevCmd.bat`" -arch=amd64 -host_arch=amd64 >nul 2>&1 && cargo build"
```

产物 `target\debug\rustqq.exe`，**整个 `target\debug` 目录拷到任意位置都能跑**
（配置写 exe 旁的 `settings.json` / `plugins.json`，注入器资源在 `native\`，构建时自动拷贝）。

首次使用：复制 `settings.example.json` 为 `settings.json`，填入你的大模型 API Key。全新安装首次启动默认**不接管、不拉起 QQ**；需要接 QQ 时先登录 QQ，再到「设置」点「挂接 QQ」或勾选「启动时自动接管 QQ」。

## 连接方式

设置页「运行模式」只留三张卡片：

1. **原生**：RustQQ 自己注入 QQ、自己处理曲线，不依赖外部协议端。
2. **外置**：RustQQ 只做安装器 / 启动器 / 看护，QQ 消息走内置协议端，再以 OneBot v11 反向 WS 交给 AstrBot。
   - 卡片内可切 **NapCat** / **SnowLuma**；同一时间只跑一个。
   - NapCat WebUI：`http://127.0.0.1:6099/webui?token=rustqq-local`
   - SnowLuma WebUI：`http://127.0.0.1:5099`，初始账号 `admin`，初始密码 `rustqq-2026`（首次启动日志也会写，登录后请改）
   - AstrBot WebUI：`http://127.0.0.1:6185`，从 RustQQ 首次启动时账号 `astrbot`，初始密码 `RustQQ-2026`；已有 `data/cmd_config.json` 的实例或改过密码的实例不会被覆盖。
   - AstrBot 默认接 `ws://127.0.0.1:6199/ws`；RustQQ 负责把协议端 OneBot 配置指过去。
3. **直连**：RustQQ 直接把 QQ 桥接暴露给 AstrBot，不需要额外协议端。

协议端和 AstrBot 首次启动都需要先登录 QQ / 配好 AstrBot；只有在你选择外置 / SnowLuma 后，RustQQ 才会拉起 QQ，但不会替你输密码或扫码。

### 协议端、备份与 AstrBot

- **SnowLuma**：使用 [TomyJan/SnowLuma](https://github.com/TomyJan/SnowLuma) 备份仓库的 `v2.4.2` Windows x64 包。
- **NapCat**：用户提供的备份仓库是 [VanillaNahida/NapCatQQ](https://github.com/VanillaNahida/NapCatQQ)，但它目前没有附带 Release 构建产物；官方 `NapNeko/NapCatQQ` 的 Release 也已下架。本项目实际内置社区仍在维护的 [Applepinea/NapCatQQ](https://github.com/Applepinea/NapCatQQ) `v4.18.41` Windows Node 包，内含 `node.exe`、`index.js` 和 QQNT 原生模块。
- **AstrBot**：[AstrBotDevs/AstrBot](https://github.com/AstrBotDevs/AstrBot)。外置模式把协议端当 OneBot 客户端，反向连到 AstrBot 的 `ws://127.0.0.1:6199/ws`；直连模式则让 AstrBot 直接连 RustQQ 的 OneBot 服务端。

版本、来源、SHA-256 和许可说明见 [`packaging/runtime/RUNTIME-NOTICE.md`](packaging/runtime/RUNTIME-NOTICE.md)。下载脚本：`packaging/runtime/fetch-runtimes.ps1`（先走 `ghproxy.net`，失败再直连 GitHub）。

## 配置（settings.json）

| 字段 | 说明 |
|---|---|
| `persona_name` | 人格名，也是群聊点名触发的关键词（为空时不会触发自动回复） |
| `persona_prompt` | 人格提示词全文，作 system prompt |
| `llm_base` / `llm_key` / `llm_model` | OpenAI 兼容端点、Key、模型名 |
| `custom_presets` | `[{name, prompt}]` 自定义人格预设 |

## 本地联调（不碰真 QQ、不花真钱）

```powershell
npm i ws                      # mock-onebot 依赖（只需一次）
node tools\mock-onebot.cjs    # OneBot v11 mock，ws://127.0.0.1:18080
node tools\mock-llm.cjs       # OpenAI 兼容 mock，http://127.0.0.1:18081/v1
```

起 mock 后，在设置页把 WS 地址填 `ws://127.0.0.1:18080` 连接，发消息会在 1s 后收到「收到：…」；
大模型链路填 Base `http://127.0.0.1:18081/v1`、Key 随意，日志里能看到 `llm.request` → `llm.reply`。
`tools/test-*.ps1` 是 GUI 自动化模板（点击 / 滚动 / 截图 / 读帧率探针），路径按脚本自身位置推导。

## 已知限制

- 大模型会按会话保留多轮上下文；上下文只存在内存里，重启后清空
- 图片、引用、@、表情回应已支持；语音发送仍按桥接能力回退
- `ureq` 不读系统代理，连 OpenAI 等境外接口需要自备中转地址
- 时间显示固定按北京时间（UTC+8）
- 入群欢迎目前仅 OneBot WS 通道触发，QQ 桥接未映射入群事件
- QQ 热附着依赖上游注入层快照；QQ 大版本升级可能使 hook 失效（当前验证版本 9.9.38-54985）
- 日志 / 消息各留最近 2000 条

## FAQ

- **exe 没图标？** 构建机既没有 VS 的 `rc.exe`，也没有 LLVM 的 `llvm-rc.exe`。装其中一个，或设置 `LLVM_RC` 指向 `llvm-rc.exe`。
- **第一次启动会自动打开 QQ 吗？** 不会。全新安装默认不接管、不拉起 QQ；需要时在「设置」里勾选「启动时自动接管 QQ」，或直接点「挂接 QQ」。
- **安装包为什么一百多 MB？** 里面带了 NapCat / SnowLuma 两个未修改的 Node 运行时压缩包；首次选择外置时解压到 `%LOCALAPPDATA%\RustQQ\runtime`，之后不会重复解压。
- **外置模式第一次点没反应？** 首次解压 160 MB 需要几秒，日志会写「内置运行时还在准备」，完成后自动继续，不用再点一次。
- **SnowLuma 一直 awaiting login？** 它挂的是已登录的 QQ 进程。先把 QQ 登录好，再切到 SnowLuma；RustQQ 会自动拉起 QQ，但账号密码 / 扫码要你自己完成。
- **怎么清理解压缓存？** 退出 RustQQ 后删 `%LOCALAPPDATA%\RustQQ\runtime`，下次启动会重新解压；`%LOCALAPPDATA%\RustQQ\services` 是自动生成的协议端配置，也可一起删。
- **窗口每次位置不一样？** 0.2.4.3 起首次启动居中，之后记住上次关闭位置（`settings.json` 的 `window_x` / `window_y`）。换显示器布局后若落在屏幕外，删掉这两个字段再启动即可重新居中。
- **时间差 8 小时？** 界面按北京时间显示。
- **为什么没有 Linux 版？** 注入层与帧节奏锁定都只针对 Win32。

## 调试开关

| 环境变量 | 作用 |
|---|---|
| `RUSTQQ_FPS=1/2` | 帧率探针，写 `frames.log` |
| `RUSTQQ_TRACE=1` | cpui 分阶段计时，写 `cpui-trace.log` |
| `RUSTQQ_WS_URL` / `RUSTQQ_WS_TOKEN` | 启动即自动连接 |
| `RUSTQQ_PAGE` | 启动页 |
| `RUSTQQ_HOME` / `RUSTQQ_NATIVE_DIR` | 覆盖配置目录 / 注入器资源目录 |

旧名 `OPENQQ_*` 仍兼容：没设 `RUSTQQ_*` 时会自动回退，旧启动脚本和计划任务不用立刻改。

`Cargo.toml` 里 `[profile.dev] opt-level = 2` **不要删**：cpui 是 CPU 光栅逐像素绘制，
debug 不优化时每帧 30ms+，60Hz 帧节奏直接崩，观感是"动效掉帧"。

## 免责声明

本项目通过注入方式与 QQ NT 客户端交互，可能违反《QQ 软件许可及服务协议》，
账号存在被限制或封禁的风险。仅供学习研究，请勿用于商业用途或大规模部署。

## 许可证与致谢

AGPL-3.0-or-later（见 LICENSE）。第三方代码与修改声明见 [NOTICE](NOTICE)。

- [feijx3/OpenQQ](https://github.com/feijx3/OpenQQ)：QQ NT 注入层（AGPL-3.0-or-later）
- [cpui](https://crates.io/crates/cpui) / cpui-render：CPU 光栅 UI 框架（Apache-2.0，本地补丁见 NOTICE）
- [Applepinea/NapCatQQ](https://github.com/Applepinea/NapCatQQ)：内置 NapCat 4.18.41 Windows Node 包（第三方，许可见包内 LICENSE）
- [TomyJan/SnowLuma](https://github.com/TomyJan/SnowLuma)：内置 SnowLuma 2.4.2 Windows x64 包（第三方，许可见包内 LICENSE / EULA）
