# Collaborator

在 ChatGPT 桌面应用里和 GPT 做长任务时，让 Claude、Gemini 等别家模型在旁边看着：GPT 有没有跑偏、有没有钻牛角尖、说"做完了"是不是真的做完了，下一步该做什么。

只用一家模型时，把关的压力全在你身上。Collaborator 把这份压力分给一到两位来自别家的"监督方"：

- **每一轮都检查**：对照你的目标和约束，判断方向正常、可能偏离、已偏离，还是在原地打转。
- **任务一开始就有第二意见**：监督方在看不到 GPT 方案的情况下各出一份方案，再逐条对比。
- **关键节点细看**：GPT 提出方案、宣称完成、反复失败，或者两位监督方看法不同时，请强模型评审。没被采纳的意见原样保留，你随时可以翻看。
- **结论带得回去**：建议写成可以直接发给 GPT 的话，一键发送；也可以让它随你的下一条消息自动转达。

对话和执行仍然由 GPT 负责，Collaborator 不替你操作电脑，也不改你的文件。

> **现在的状态：0.5.0，预览版。** 已经验证和还没验证的内容，逐条写在[验证台账](docs/verification.md)里。

## 需要什么

- Windows 10 或 11（64 位），装好 ChatGPT 桌面应用。
- 至少一家别家模型的 API 密钥。支持 Anthropic、Gemini，以及提供 OpenAI 兼容接口的服务（例如 DeepSeek、Kimi、通义千问、智谱，或本机运行的模型）。费用由服务商直接向你收取。
- **对话要在本机运行。** 桌面应用里的 Codex 线程选 Local 或 Worktree 即可。由云端协调的对话不会触发本机插件，Collaborator 看不到，也就不能监督。网页版和手机版同理。

## 安装

> 0.5.0 的安装包还没有发布，要等在真实桌面上验收之后。在那之前，下面的命令会提示下载失败，可以先[从源码构建](#从源码构建)，再运行 `powershell -File install.ps1 -Package collaborator-windows-x64.zip`。

从开始菜单打开 PowerShell（不要用 ChatGPT 里的终端），运行：

```powershell
irm https://github.com/QShin21/collaborator/releases/latest/download/install.ps1 | iex
```

脚本会下载安装包、核对校验值，再安装到当前用户目录，不需要管理员权限。程序还没有代码签名，Windows 可能弹出 SmartScreen 提醒；不放心的话，可以先读一遍[安装脚本](packaging/install.ps1)，或者自己编译。

接着在 ChatGPT 桌面应用里：

1. **完全退出并重新打开应用**，确认 Collaborator 插件已启用。
2. **审阅并信任 5 个钩子**：点输入框附近的"Review hooks"，或打开"设置 > Hooks"。不做这一步，Collaborator 收不到对话内容。
3. 从左侧导航打开 Collaborator，完成三步设置：填密钥并选模型、确认哪些内容会发出去、选监督强度和预算。

密钥填在单独的 Windows 窗口里，存进 Windows 凭据管理器，不经过聊天。

插件更新后，钩子可能显示"已修改"，需要重新审阅一次。这是 ChatGPT 的安全设计。

## 使用

在一条本机运行的对话里打开 Collaborator 面板，然后照常和 GPT 说话。面板会自己更新：当前目标、完成情况、正在进行、方向判断、建议下一步。需要你拿主意的事会排在最前面，写明每个选项的代价。

**监督强度**

| 档位 | 怎么检查 |
|---|---|
| 省钱 | 每轮由一个快速模型检查；到了关键节点再请强模型细看 |
| 标准（默认） | 每轮每个监督方各用快速模型检查一次；到了关键节点或意见不同时，请强模型细看 |
| 深度 | 每轮每个监督方都用强模型，并做一次综合。最细，也最贵 |

**怎么带回给 GPT**

- 手动：每条建议都有"立即发给 GPT"和"加入草稿"，发送前能看到全文。
- **自动转达**（默认开）：你发下一条消息时，附上还没处理的评审意见。
- **自动把关**（默认关）：一轮结束时发现明确违反要求，就让 GPT 接着改，每轮最多一次。它会让每轮结束变慢，并多用一些 GPT 额度。

**花费**：可以设每日预算和单条对话预算，到了上限就停止检查。面板上的金额按公开价格估算，以服务商账单为准。

## 隐私

你同意之前，什么都不会发出去。同意之后，你和 GPT 的可见文字、筛过的命令结果会发到**你自己配置的**服务地址；不会主动读取你的文件，也不经过我们的服务器（没有这样的服务器）。形似密钥的内容会在发送前隐藏，但不能保证全部识别。可以随时暂停某条对话，或排除整个目录。细节见[隐私说明](docs/privacy.md)。

## 出问题时

```powershell
& "$env:LOCALAPPDATA\Programs\Collaborator\collaborator.exe" doctor
```

它会逐项检查安装、钩子、后台进程和监督方连接，并说明每个问题怎么处理。

测试密钥时如果提示"服务拒绝了来自当前网络的请求"，换密钥没有用：服务按来源网络拒绝了请求，还没有看密钥。请先确认这项服务支持你所在的地区，或者换一家服务。

## 卸载

```powershell
& "$env:LOCALAPPDATA\Programs\Collaborator\collaborator.exe" uninstall
```

默认保留本机的评审记录和设置；加 `--purge` 一并删除。

## 从源码构建

开发和交叉编译在 Linux 上进行，需要 Rust（版本见 `rust-toolchain.toml`）、Node 22，以及 [llvm-mingw](https://github.com/mstorsjo/llvm-mingw)（它的 `bin` 目录要在 `PATH` 上）。

```bash
cargo test --workspace                                     # 后台、监督逻辑、插件接口
cd ui && npm ci && npm run check && npm test && npm run build   # 面板
cargo fetch && bash packaging/package.sh                   # Windows 安装包，输出到 dist/
node tests/host/gate.mjs --codex <codex 的路径>             # 用真实的 codex 加假模型走一遍集成
```

架构和取舍见[设计说明](docs/design.md)。用自己的密钥评测监督质量见[真实模型评测](docs/evaluation.md)。

## 关于旧版本

0.5.0 是完全重写。`v0.4.0a2` 及更早的标签和发布属于已经停用的旧方案，和现在的程序没有关系。
