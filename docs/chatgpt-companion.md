# 伴行的 ChatGPT 桌面面板

桌面插件 `0.2.1` 基于远端主线 `7034449` 和 `v0.4.0a2` 的长对话旁听。它通过 ChatGPT 的 MCP App 扩展提供左侧导航入口和对话标签页。原生智能伙伴仍可显示任务进度。伴行的提醒出现在对应的 Codex 聊天中。

## 点击开启旁听

1. 在 ChatGPT 桌面端的左侧导航打开「伴行」，选择「配置模型」或「修改模型」。输入密钥时会打开本机模型设置窗口，保存后面板自动更新。
2. 在第一次运行新版钩子前，到 ChatGPT 的「设置 → Hooks」审阅伴行的 Stop 钩子。安装或更新后，已经打开的 ChatGPT 窗口可能需要重开才能刷新插件。
3. 打开目标本机 Codex 任务，在内容标签页菜单里选「伴行」。根据面板列出的模型和地址确认起始轮次，点「开始旁听」。面板会绑定打开它的任务。点按钮之后遇到的第一个 Stop 事件就会核查。
4. 在同一面板刷新账本。结束时用「结束并清除本机账本」。

新任务的本地记录尚未建立时，可在完成一轮之后打开面板。模型设置与独立版共用。使用环境变量配置模型时，面板显示实际生效的模型。

智能伙伴的右键菜单、动作和气泡由 ChatGPT 管理。当前公开的入口包括全局导航和任务标签页。 [MCP App 扩展规范](https://github.com/openai/mcp-extensions/blob/main/docs/spec.md#mcp-app-entrypoints) · [智能伙伴文档](https://learn.chatgpt.com/docs/pets)

## 从源码安装

需要 Windows、ChatGPT 桌面端的本机 Codex 和带 tkinter 的 Python 3.9+。在仓库根目录构建本地市场包并装入桌面客户端。

```powershell
python -X utf8 packaging/chatgpt/build.py
codex plugin marketplace add (Resolve-Path 'dist/chatgpt-marketplace').Path
codex plugin add banxing@banxing-local
```

原有的技能入口仍可运行离线演示。在本机 Codex 聊天里使用 `$banxing:banxing 打开离线演示`。普通 ChatGPT 网页对话可用明确选定的导出文件单次核查。

## 数据处理与验证

启用钩子后，每轮先检查该任务的本地许可。真实请求受确认的起始轮次和模型地址约束。API 密钥和任务账本由 Windows DPAPI 加密。密钥编辑在本机窗口进行，面板收取模型名、地址和配置状态。改变发送地址或已经读过的历史会暂停旁听。真实模型较慢时，当前实现会延后该轮的完成状态，钩子总超时为 35 秒。

Windows 后端已用合成任务测试点击开启、下一轮检查、账本和结束。面板另在浏览器的沙盒 iframe 内测试了按钮和布局。左侧导航与对话标签页在 ChatGPT 图形界面里的位置仍待人工点测。 [面板验证记录](evidence/EV-2026-015.md)

`0.2.1` 兼容带 `\\?\` 前缀的 Windows 任务路径。任务记录暂时无法读取时，伴行会显示原因，并在后续轮次重试。升级后若 Stop 钩子显示「已修改」，在设置里审阅一次即可继续沿用原有的任务旁听许可。 [Windows 路径回归验证](evidence/EV-2026-016.md)

## 调研依据

- Petdex 的安装器能把素材交给 Codex 原生宠物。它的跨代理状态动画由独立桌面端绘制。 [Petdex 源码](https://github.com/crafter-station/petdex)
- Codex Pet Limit Rings 给原生宠物加用量环。透明窗口跟随宠物移动，运行时由单独的 macOS 进程绘制。 [Limit Rings 实现说明](https://github.com/petergpt/codex-pet-limit-rings)
- OpenPets 提供 MCP 通知和动画接口，由自己的桌宠运行时承接多个代理。 [OpenPets 接口](https://github.com/alterhq/openpets#integration-details)
- ChatGPT 桌面专用的这个包采用 `.codex-plugin/plugin.json`。同版本后端实测，根目录的 Agent Plugins 1.0 清单能加载技能，却漏掉了 Stop 钩子。 [Codex 的兼容性记录](https://github.com/openai/codex/issues/47925)
- 全局和任务入口由 MCP App 注册。任务面板使用 App Server 传来的 `_meta.threadId`，避免把一处点击绑到另一条任务。Stop 钩子里的 `systemMessage` 能把提醒交给聊天界面。 [App Entrypoints 规范](https://github.com/openai/mcp-extensions/blob/main/docs/spec.md#mcp-app-entrypoints) · [Hooks 文档](https://learn.chatgpt.com/docs/hooks#stop)
