---
title: "AI Agent"
---


## 概述

BiliBili ShadowReplay 使用基于 [Rig](https://github.com/0xPlaygrounds/rig) 的 Rust AI Agent，用于查询和分析录播、字幕与弹幕，生成素材、编辑切片工程和准备投稿草稿。

Agent 主体位于 `src-tauri/src/agent/`。前端的 `src/lib/agent/agent.ts` 负责发送消息；查询和修改由 Rust 执行。`prompt.md` 定义对话授权规则，`tool_plan.rs` 另外拦截需要用户确认的转写和总结。

## 架构

[AI 工具调用：对话授权与 Rust 执行](https://bsr.powerlive.io/diagrams/agent-tools.html)

每次请求携带完整对话记录，用户、助手和工具消息分别转换为 Rig 的对应角色。桌面使用请求专属的 Tauri IPC Channel，Web 使用 `POST /api/agent_chat_stream` 的 NDJSON 响应体，不通过公共事件广播对话。`text` 是模型正文增量，`tool` 更新同一 ID 的工具状态，`nextTurn` 清空上一轮临时正文。桌面 command 的返回值和 Web 的 `done.response` 是最终结果。旧客户端仍可使用非流式 `agent_chat`。

### 停止与调整方向

新客户端在流式请求中设置 `controllable: true`。Rust 注册当前请求，先发 `ready` 帧和随机 `token`。桌面调用 `interrupt_agent`，Web 使用 `POST /api/interrupt_agent`，参数为 `{token, action: "stop" | "steer"}`。只有首个有效请求返回 `true`，结束即注销。令牌不写入对话，不是模型工具，也不能用来取消任意后台任务。

`agent/control.rs` 关闭新工具入口，停止生成、普通读取和等待；已经分发的写入先取得回执。停止跟随长任务不等于取消任务。结束帧的 `interrupted` 指明原因，只保留已执行的记录，不发出未完成的审批卡片。调整方向不是并行发起第二次写入：前端收到 `interrupted: "steer"` 后，才带着回执把补充输入作为新用户消息发送。自然结束、失联、控制失败或仍待批准时保留未发输入。切换应用内标签不会自动停止。

### 授权和自主剪辑

读取无需批准，包括截图、素材帧、工程和投稿详情。结果会进入所选模型的上下文；使用云模型时请注意数据范围。模型根据用户的明确指令判断任务是否已获授权，不明确就用普通消息说明范围和影响，等用户回复。同一任务不逐步询问，拒绝、撤回、新任务或扩大范围时重新判断。数据库仅记录业务数据，不保存全局授权开关。要从服务端禁止写入，请使用只读 headless 模式。

助手直接使用编辑器工具，没有固定剪辑阶段。`prompt.md` 为完整高光推荐选段、粗剪字幕、精简、包装、抽查和调整，具体步骤、顺序和次数由模型按当前需求决定。例如「只把标题换成通关瞬间」可以只改工程标题；「把这个镜头提前两秒」可以直接调整主轨，不要求先建方案、转写或抽帧。

只要方案时用普通消息说明选区和思路。用户回复 `ok` 或调整方向时，沿用对话、录播标识和写入回执；后端不匹配确认词、不锁定原选区、不重放历史操作。已产出工程时以回执为准，已提交的任务按原 ID 查询。

`recorder_manager/danmu_cache.rs` 让候选查询和后台切片共享同场弹幕，最多保留 32 MiB 的解析结果。`agent/archive.rs` 的 `draftId` 仅用于下一条消息复用缓存，限同一模型和连接，最多保留最近一次快照 20 分钟；与模型历史的 `continuationId` 分开，不影响可用工具或授权。续办和剪辑前核对存储、日志版本、录播起点和广告跳过区间，无法验证就重新读取。缓存不持有存储租约，外部 MCP 不共享。

助手设置里的「剪辑风格」默认是高光精剪，也可选择原味切片、整活剪辑、叙事混剪或自定义。偏好保存在当前浏览器或 WebView 的本地存储；`clipStyle` 只接受枚举值。启用自定义时，偏好随每次请求放在最近的用户消息末尾，不写入系统提示或原始消息。本次明确的剪辑要求优先。

例如「从昨晚的录播里剪一条约 45 秒的通关高光，建新工程，不投稿」。可用 `find_clip_candidates` 找候选，用 `generate_materials` 的 `create_project: true, merge: false, align_project: true` 创建切片，按实际素材时间校正关键帧偏移并带入已有录播字幕。已有素材也可直接 `create_project`。对白高光建议在粗剪时调用 `prepare_rough_subtitles`，返回片段覆盖、有限条目和缺口。创建工程、调整主轨本身不会触发额外的助手工具调用。

助手新建工程时不启动素材级自动转写，不修改全局设置。调用补字幕工具时先复用工程字幕和本地素材 SRT，缺失时尝试本机已有的离线模型。没有可靠对白时应说明局限，不把弹幕或猜测当作台词。`generate_video_subtitle` 如需云端，仍要用户核对素材后批准，随后可用 `import_project_subtitles` 导入，不覆盖片段中已有的字幕。手动生成素材和外部 MCP 的自动字幕设置不变。

离线识别优先使用配置目录 `models/whisper-small/sherpa-onnx-whisper-small` 中校验匹配的标准或 int8 模型，否则尝试配置的 whisper.cpp 文件（CPU 模式），不自动下载。最多 32 个片段，每段识别不超过 180 秒，含入出点两侧余量共不超过 300 秒。局部增益和左右声道检测只作用于识别副本。`covered_clips` 表示有至少一条可见字幕，不代表整段识别成功；用 `segments[].captioned_seconds`、`clip_seconds` 和审片的最长无字幕时长核实。后续 SRT 可指定单个 `clip_id` 和 `fill_gaps: true` 补全空缺的整句。

新增的本地字幕带 `local_asr` 标记，切分和重放保留，手动改写文字时移除。旧工程不反推来源。模型通过字幕和画面判断内容；有字幕不等于已试听。没有字幕也可操作时间轴。助手裁剪仍保护已有字幕的语句边界。

精剪时，`analyze_material_rhythm` 分析原声强弱、停顿和弹幕，`cut_project_ranges` 按原工程帧保留、删除、重排或重复区间。包装时重新分析保存后的工程，`highlight_danmu` 引用真实弹幕，`edit_project_composition` 可加贴纸、花字和短暂局部放大。`extract_video_frames` 是素材秒数取样；`preview_project_frames` 是已保存工程的合成帧，不是试排效果，无法核对声音或滚动弹幕。

`quality_checks` 分开给出对白覆盖、最长无字幕时长、被裁断字幕、缺少原声的片段和主轨外尾帧。`editorial` 的节奏复核看连续镜头（单镜头 15 秒起，或任何连续段达到 20 秒），不因叠加文字、贴纸或连续分割而缩短。文字可读性另行提示。这些是复核线索，不是听感或质量评分。

`agent/editing.rs` 从已有的工程读取、保存和抽帧结果提取检查数据给侧栏。字幕边界不足一帧的对齐误差不算截断。后端不额外发起审片、修正或第二轮模型请求，不用固定报告替换模型正文。

`agent/media/context.rs` 仅在发送模型请求前压缩历史工具数据：看过的工具图片保留元数据，过期的大型工程快照和弹幕结果保留摘要与重读入口。最新批次、用户附件、粗剪字幕和授权回执不按旧图片处理。不改对话原文或模型续办缓存。

### 等待与工具范围

`agent/background.rs` 在 Rust 侧跟踪已提交的后台任务，约每 3 秒在同一 `tool` 帧 ID 上更新 `progress`，成功后直接返回产物。确认后续办只查询原任务，不重新提交。`get_task` 未指定等待时仍为即时查询；助手传正数时会在 Rust 中等待，每个任务最多 15 分钟。超时不取消任务，交付任务 ID 以便续查。外部 MCP 的单次等待上限仍为 30 秒。

模型最初看到常用查询、`load_tool_group`，以及可写模式的 `generate_materials` 和 `create_project`。检查候选、素材或工程后自动提供剪辑工具，查询投稿后提供投稿工具；也可直接加载 `editing`、`publishing`、`library`。按组加载只控制发送的工具定义，不代替权限校验。一次请求最多 24 轮，最后一轮不提供工具，留给模型交付结果。

### 跟随剪辑

助手实际创建或修改切片时，页面右侧自动打开编辑器。侧栏跟随当前工具显示录播选区、改动、试排或保存状态和检查提示，不推断所属阶段。可以播放、拖动时间轴、点击操作定位到对应片段，或在试排和已保存版本间对比。侧栏只预览，不会自动保存；手动修改请点「完整编辑器」。关闭后本轮不再自动弹出，可以从助手顶栏重新打开。普通查询、文字方案和恢复历史对话不会触发打开。

`edit_project_composition`、`cut_project_ranges`、`highlight_danmu` 试排成功时，`tool` 完成帧的 `preview` 携带临时时间轴和 `editedIds`（主轨剪辑按结果片段顺序，其余按操作顺序）。它不属于 `call`，不会写入对话历史、发送给模型或返回给 MCP 客户端。正式写入后，侧栏按回执重新读取 `get_project`，并监听 `projects-changed`。后台生成切片时只跟踪本次 `task_id` 对应的 `metadata.result.project_id`。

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

新增工具时，为操作定义参数和说明，在 `Action` 中登记名称、风险和执行分支，在 `tool_plan.rs` 选择工具组（默认 `library`），补充 `src/lib/agent/tool-label.ts` 的中文名称。调用前按 MCP 参数规则校验，分发时再核对当前模式。不要把操作名直接作为 IPC 命令或 HTTP 路由。不要暴露任意文件访问、直接投稿或任意 FFmpeg 命令；投稿通过草稿审核。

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

`executed: true` 的工具不会由浏览器再次调用。后台任务已提交时，进度帧也携带 `writeReceipt`，仅记录目标、任务状态和产物 ID 等信息，不包含完整工程或媒体。`executed: false` 的转写、总结和旧版操作卡片可以确认或拒绝；`confirm_agent_tool` 会重新校验工具、参数和只读限制。

默认日志抑制 Rig 的原始对话、工具参数与返回内容。`agent_tool` 记录操作名、结果和耗时，`agent_run` 记录成功请求的轮次与 token 汇总。反馈附件收集时还会过滤旧版日志中可识别的 Rig 记录；本机已有的日志不会被改写。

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
