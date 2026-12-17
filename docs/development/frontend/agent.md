---
title: "AI Agent"
---


## 概述

BiliBili ShadowReplay 使用基于 [Rig](https://github.com/0xPlaygrounds/rig) 的 Rust AI Agent，用于查询和分析录播、字幕与弹幕，生成素材、编辑切片工程和准备投稿草稿。

Agent 主体位于 `src-tauri/src/agent/`。前端的 `src/lib/agent/agent.ts` 负责发送消息；查询和修改都由 Rust 在模型循环内执行。授权规则写在 `prompt.md` 中，不是服务端逐项拦截。

## 架构

[AI 工具调用：对话授权与 Rust 执行](https://bsr.powerlive.io/diagrams/agent-tools.html)

每次请求携带完整对话记录，用户、助手和工具消息分别转换为 Rig 的对应角色。桌面使用请求专属的 Tauri IPC Channel，Web 使用 `POST /api/agent_chat_stream` 的 NDJSON 响应体，不通过公共事件广播对话。`text` 是模型正文增量，`tool` 更新同一 ID 的工具状态，`nextTurn` 清空上一轮临时正文。桌面 command 的返回值和 Web 的 `done.response` 是最终结果。旧客户端仍可使用非流式 `agent_chat`。

### 授权和自主剪辑

读取无需批准，包括截图、素材帧、工程和投稿详情。结果会进入所选模型的上下文；使用云模型时请注意数据范围。模型根据用户的明确指令判断任务是否已获授权，不明确就用普通消息说明范围和影响，等用户回复。同一任务不逐步询问，拒绝、撤回、新任务或扩大范围时重新判断。数据库仅记录业务数据，不保存全局授权开关。要从服务端禁止写入，请使用只读 headless 模式。

例如「从昨晚的录播里剪一条约 45 秒的通关高光，建新工程，不投稿」。助手先用 `find_clip_candidates` 选段，按时间窗核对字幕和弹幕，再用 `generate_materials` 的 `create_project: true, merge: false, align_project: true` 创建切片。工程按实际素材时间校正关键帧偏移并带入已有录播字幕。助手可使用 `get_project_composition` 检查时间轴，通过 `edit_project_composition` 试排、保存、回读，最后用 `ProjectList` 提供打开入口。生成任务返回 `task_id` 时可用 `get_task` 的 `wait_seconds` 等待，减少模型往返。一次请求最多 24 轮。

### OpenUI 分析结果

桌面和 Web 聊天界面在请求中发送 `supportsOpenUI: true`。Rust 为所有模型服务附加同一份展示约定（`src-tauri/src/agent/openui.md`）；不声明此能力的客户端继续收到 Markdown 格式提示。

例如，问小轴「按时长列出最近三场录播」或「根据字幕和弹幕，按录播时间列出高光片段和依据」。模型可以在 Markdown 段落之间插入完整的 `openui` 代码块：`Report` 展示标题和结论，`ResultTable` 展示对比表，`Timeline` 展示时间线。报告前后的说明、追问和其他代码块保留原有顺序。模型漏标语言时，以 `root = Report(` 开头的独立无语言代码块也会被识别。

前端按需加载 `@openuidev/svelte-lang`，随正文增量渲染未闭合的报告，不把半成品存入历史。最终无效的程序保留为源码，不会执行工具。

`ArchivePreview("room_id", "live_id")` 在回复完成后向本地目录查询真实录播，展示标题、封面、时长和日期；封面缺失时保留占位图。只有用户点击才会打开项目已有的录播播放器。存储不可用或记录不存在时不能打开；模型不能指定媒体 URL、文件路径或任意命令。新旧报告都通过只读 `get_agent_archive` 精确匹配房间和录播 ID，再使用目录记录中的平台，不猜测平台，也不放宽按平台查询直播间的接口。

多项结果使用专用列表，每页 3 项，只读取当前页靠近视口的记录：

| 组件 | 输入（由工具返回） | 入口 |
| --- | --- | --- |
| `ArchiveList` | `{roomId, liveId}` 数组 | 打开录播播放器 |
| `MaterialList` | 素材数字 ID 数组 | 预览素材文件 |
| `ProjectList` | `get_projects` 返回的切片工程数字 ID 数组（按房间查询须同时传 `platform` 和 `room_id`） | 打开剪辑工程 |
| `RoomList` | `{platform, roomId}` 数组 | 查看录制中的场次，或进入平台直播间（如有） |

素材和工程通过只读 `get_media_list_item` 取封面与摘要，不打开编辑器、不探测媒体文件。`Timeline` 仍使用原来的输入格式，默认每页 4 个时间点；超长说明可在列表内滚动阅读。`ResultTable` 保留给统计和普通比较。

同一报告中连续出现的不同类型资源列表，共用一个分类栏。首次切换到某分类时才挂载它的列表，切回时保留已看的页码；方向键、Home 和 End 也能切换。时间线、表格或另一份同类列表会分开呈现，不会把两段分析重排到一起。长时间线除了逐页翻看，还可以按每页实际的起止时间直接选择时间段；这只浏览报告，不会改变播放器进度。

## 模型配置

在「设置 → AI 模型」选择提供商。GLM、Kimi、DeepSeek、OpenRouter 和 OpenAI 使用下列官方 API，只需填写 API Key 和模型名称，再点击「保存配置」。

| 提供商 ID | API 地址 |
| --- | --- |
| `glm` | `https://open.bigmodel.cn/api/paas/v4`（智谱开放平台通用 API） |
| `kimi` | `https://api.moonshot.cn/v1`（Kimi 国内开放平台） |
| `deepseek` | `https://api.deepseek.com` |
| `openrouter` | `https://openrouter.ai/api/v1` |
| `openai` | `https://api.openai.com/v1` |

- `custom`（自定义）：用于 OpenAI Chat Completions 兼容网关、区域 API 或 Coding Plan 等其他地址。旧版 `openai` 配置如果使用自定义地址，会按 `custom` 读取，保留原地址、密钥和模型。
- `ollama`：不需要 API Key。地址留空时使用 `http://localhost:11434`，也可以填写其他 Ollama 服务地址。

桌面端可以获取服务商的模型列表；如果接口不提供列表，仍可手动填写。Web 端直接填写模型名称。助手顶栏的齿轮菜单可以在已保存的服务中快速切换模型；助手、录播总结和 AI 封面共用这份配置。请按功能选择支持工具调用或图像输入的模型。DeepSeek 预设在助手对话中关闭思考模式。GLM 和 Kimi 的推理上下文只保留在 BSR 进程内，仅对同一服务、模型和密钥复用，不发送到浏览器。

Rust 根据已保存的提供商解析 API 地址，`agent_chat` 不需要前端重发密钥。密钥保存在运行 BSR 的机器上，不会作为工具结果返回；请限制对应用配置文件的访问，不要在共享设备上保存敏感密钥。

## 请求流程

前端直接传入完整消息列表：

```typescript
const response = await agentChat(messages, onProgress);
// response.content: 最终回答或错误信息
// response.toolCalls: Rust 已执行的读取和编辑轨迹
```

`agentChat` 最终调用的 Tauri command 请求结构为：

```typescript
interface AgentRequest {
  supportsOpenUI?: boolean;
  messages: Array<{
    role: 'user' | 'assistant' | 'tool';
    content: string;
    toolCalls?: Array<{ id: string; name: string; args: object }>;
    toolCallId?: string;
    continuationId?: string;
  }>;
}
```

## BSR 工具

Rust Agent 将每项能力注册为独立的具名工具。模型直接调用 `get_danmu_record` 等工具，只传该工具自己的参数，不传 `bsr` 或 `{ action, args }`。助手和 [MCP 工具列表](../../usage/features/mcp.md#可用操作) 来自 `src-tauri/src/mcp/tools.rs` 的同一个目录，使用相同的参数、平台限制、只读过滤、任务状态和结果。助手在进程内调用，不需要开启 MCP Server。

新增工具时，为操作定义参数和说明，在 `Action` 中登记名称、风险和执行分支，补充 `src/lib/agent/tool-label.ts` 的中文名称。所有具名工具均会直接执行，调用前按 MCP 参数规则校验，分发时再核对当前模式。不要把操作名直接作为 IPC 命令或 HTTP 路由。不要暴露任意文件访问、直接投稿或任意 FFmpeg 命令；投稿通过草稿审核。

工具在 Rust 进程内直接访问 `Database` 和 `RecorderManager`。`get_accounts` 返回前会屏蔽 Cookie，避免凭据进入模型上下文。

`media.rs` 在发送给模型前将工具返回的封面、截图和视频帧拆成文字结果和后续图片消息。同一批工具先返回所有 `tool_call_id` 的结果，再送入图片，避免 Chat Completions 拒收带图片的工具消息。

## 工具调用轨迹

每次工具调用都会记录：

```typescript
interface ToolCall {
  id: string;
  name: string;
  args: Record<string, unknown>;
  executed: boolean;
  error?: string;
  writeReceipt?: Record<string, unknown>;
}
```

新调用的 `executed` 都是 `true`，浏览器不会再次调用。成功写入的完成帧和最终轨迹还会携带 `writeReceipt`，仅记录目标、任务状态和产物 ID 等信息，不包含完整工程或媒体。旧对话中 `executed: false` 的卡片仍可确认或拒绝；`confirm_agent_tool` 只用于兼容这些记录，会重新校验工具、参数和只读限制。

GLM 和 Kimi 的回复可携带 `continuationId`。前端在后续请求中原样附上这个标识，Rust 用它取回该模型的原始工具调用和结果。上下文缓存有大小上限；当缓存失效或切换模型时，仍可使用可见对话和旧版工具结果，但不会伪造原模型的工具协议消息。

## 错误处理

流式接口在最终响应中报告配置和模型错误。传输中断不会把草稿里的工具请求提升为可执行操作。`AgentResponse` 包含：

- `error`：错误信息
- `toolCalls`：失败前已经执行的工具轨迹
- `content`：成功时的最终回答

模型出错、达到轮数上限或流式连接中断时，前端保留已收到的工具完成记录。续聊时把其中的写入回执作为助手文本发给模型，供其查询原任务、复用已有工程，不重放工具调用或错误正文。未收到完成帧或最终结果的操作无法由回执判断是否生效。

## 对话历史

AI 页面将对话保存在浏览器的 IndexedDB 中，刷新后可继续之前的对话。如果只有旧版 `localStorage` 记录，会先将它迁入 IndexedDB，写入成功后才删除旧记录。每次请求都携带当前完整的消息列表。

对话越长，每次请求占用的上下文越多。如果模型提示上下文过长，可以在页面上清空对话，开始新会话。
