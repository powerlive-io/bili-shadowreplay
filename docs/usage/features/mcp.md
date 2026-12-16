---
title: "MCP Server"
---


BSR 提供 MCP Server，让支持 MCP 的外部 Agent 完成从录播到投稿草稿的流程：查询直播间和录播、根据字幕和弹幕挑选时间点、切出素材、把素材编排成切片，并为素材或切片创建投稿草稿。投稿草稿由用户在 BSR 的投稿页检查后自行发布，MCP 不会发布视频。服务采用 [MCP Streamable HTTP 传输](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports#streamable-http)，支持协议版本 `2025-11-25`、`2025-06-18` 和 `2025-03-26`。

## 启用服务

在 BSR 设置页的 **MCP Server** 下，打开 **启用 MCP Server**。切换开关会立即启动或停止服务，页面随即显示实际运行状态和连接地址。设置会自动保存，重启 BSR 后仍然生效。

默认端口为 `18763`。如需更改，在 **MCP 端口** 中输入 `1024–65535` 之间的整数，然后点击 **保存端口**。服务运行时会立即切换到新端口；服务关闭时也会保存配置，下一次启用时使用新端口。未点击保存的输入不会影响服务开关或页面中的连接地址。

端口被占用时，BSR 会显示明确的错误，不会自动选择其他端口。运行中的服务更换端口失败时，原端口和原服务保持可用。选择空闲端口后重新保存即可；如果初次启用失败，可以先保存空闲端口，再启用服务。

MCP Server 默认关闭。桌面模式和 headless 模式均可使用，也可通过连接 headless API 的网页设置页面控制开关。在 headless 模式下，可以编辑 `config.toml` 的根配置项并重新启动 BSR：

```toml
mcp_enabled = true
mcp_port = 18763
```

这两个配置项应放在 `[llm]`、`[auto_generate]` 等表之前。可以将 `mcp_port` 改为其他有效端口。

## 连接外部 Agent

在外部 Agent 的 MCP 配置中新增服务，选择 **HTTP / Streamable HTTP** 传输，并填写设置页面显示的连接地址。默认地址为：

```text
http://127.0.0.1:18763/mcp
```

设置页面提供地址和配置示例的复制按钮。以下示例适用于使用 `mcpServers` 格式且支持 `type: "http"` 的客户端；字段名称和传输类型的写法因客户端而异，请以客户端说明为准，连接时使用完整的 HTTP URL：

```json
{
  "mcpServers": {
    "bsr": {
      "type": "http",
      "url": "http://127.0.0.1:18763/mcp"
    }
  }
}
```

如果使用自定义端口，请替换示例 URL 中的 `18763`。保存新的端口后，必须同步更新外部 Agent 的 MCP URL，并重新连接。

BSR 必须保持运行。客户端连接后会自动发现当前可用工具，可以先让 Agent 列出直播间或查询录播，确认连接正常。

## 可用操作

桌面模式和 headless 模式提供以下工具。只读 headless 模式会隐藏并拒绝执行其中的修改工具。

| 范围 | 操作 | 工具 |
| --- | --- | --- |
| 账号 | 查询已配置账号、移除账号 | `get_accounts`、`remove_account` |
| 直播间 | 查询直播间和录制状态、添加或移除直播间 | `get_recorder_list`、`get_recorder_info`、`add_recorder`、`remove_recorder` |
| 录播 | 查询列表和详情、查询近期录制、删除录播 | `get_archives`、`get_archive`、`get_recent_record`、`get_recent_record_all`、`delete_archive`、`delete_archives` |
| 弹幕 | 读取弹幕（可按时间段）、分析弹幕高峰、搜索关键词 | `get_danmu_record`、`analyze_danmu_highlights`、`search_danmu_keywords` |
| 素材 | 查询列表、详情和封面，从录播生成素材，删除素材 | `get_videos`、`get_all_videos`、`get_video`、`get_video_cover`、`generate_materials`、`clip_range`、`delete_video` |
| 字幕 | 读取或生成录播及素材字幕、将字幕压制到素材 | `get_archive_subtitle`、`get_video_subtitle`、`generate_archive_subtitle`、`generate_video_subtitle`、`encode_video_subtitle` |
| 切片 | 查询、新建和删除切片，设置主轨片段，修改标题备注，设置弹幕压制和画质码率 | `get_projects`、`get_project`、`create_project`、`set_project_clips`、`update_project_info`、`update_project_output_settings`、`delete_project` |
| 切片时间轴 | 查看合成帧率、片段和各轨内容，按帧试排或保存局部修改 | `get_project_composition`、`edit_project_composition` |
| 投稿草稿 | 查询分区，查询投稿记录，创建和修改草稿，设置是否压制弹幕，删除记录 | `get_video_typelist`、`get_uploads`、`get_upload`、`create_upload_draft`、`update_upload_draft`、`update_upload_danmu`、`delete_upload` |
| 后台任务 | 查询任务列表或单个任务、取消任务、删除任务记录 | `get_background_tasks`、`get_task`、`cancel_task`、`delete_background_task` |

### 时间基准

`get_danmu_record`、`analyze_danmu_highlights` 和 `search_danmu_keywords` 返回的时间都是**从录播开始算起的秒数**，与 `generate_materials`、`clip_range` 的 `ranges` 使用同一基准，可以直接用作切片区间。录播开始之前收到的弹幕不会返回。`get_danmu_record` 可以用 `start`、`end`（同样以秒计）只读取一段时间内的弹幕，避免一次返回整场直播的弹幕。

### 生成素材

`generate_materials` 与素材生成对话框一致：默认每个选区生成一个素材；`merge` 为 `true` 时按顺序合并为一个素材；`create_project` 为 `true` 时同时创建一个依次播放这些素材的切片。`clip_range` 始终把所有选区合并为一个素材。两者的 `clip_range_params` 只要求 `room_id`、`live_id`、`platform`、`title` 和 `ranges`，其余字段可省略：`note`、`cover` 默认为空（自动截取封面），`danmu`、`fix_encoding` 默认为 `false`，`local_offset` 默认为 `0`。

### 后台任务

[MCP 后台任务：从任务编号到素材 ID，再交给用户发布](https://bsr.powerlive.io/diagrams/mcp-task-handoff.html)

`generate_materials`、`clip_range`、`generate_video_subtitle` 和 `generate_archive_subtitle` 会先短暂等待结果。快速完成时，调用直接返回 `status: "success"` 和 `result`；能立即发现的错误（如素材不存在）直接作为调用错误返回。

如果工作仍在后台执行，用返回的 `task_id` 作为 `get_task` 的 `id` 参数。`task.status` 为 `pending` 或 `processing` 时继续查询，`failed` 或 `cancelled` 时停止，不创建草稿。素材任务成功后从 `task.metadata.result` 取 `video_id`（`clip_range`）或 `material_ids`、可选的 `project_id`（`generate_materials`）；字幕任务成功后用 `get_video_subtitle` 或 `get_archive_subtitle` 读取字幕。

队列中的任务可用 `cancel_task` 取消；字幕识别不在任务队列中，无法取消。

`encode_video_subtitle` 立即返回排队任务，不代表视频已压制完成。用结果中的 `task_id` 调用 `get_task` 查看状态。

### 切片

`create_project` 为每个素材创建一个完整长度的片段，片段会自动带上素材已识别的字幕。`get_project` 返回解析后的时间轴：`clips` 依次首尾相接播放，`start`、`end` 是片段在素材内的入点和出点（秒）。

`set_project_clips` 按给定顺序替换整条主轨。传入已有片段的 `clip_id`（且素材相同）时保留该片段，锚定在它上面的字幕、文字、贴纸、画中画和音频随之保留；未传入的片段及锚定在其上的内容会被移除。新片段会自动带上素材已识别的字幕。切片正在编辑窗口中打开时不要调用，编辑窗口保存时会覆盖这次修改。

#### 按帧编辑时间轴

先用 `get_project_composition` 传入切片 `id`，读取已保存时间轴的版本 `revision`、导出帧率 `fps`、输出尺寸、主轨长度 `main_duration_frames` 和合成总长度 `duration_frames`。`clips` 按播放顺序列出片段，`items` 依次列出叠加轨（从下到上）、音频轨和字幕。用 `offset` 和 `limit` 翻页查看 `items`（每页默认 100 条，最多 200 条），总数见 `total_items`。被裁剪完全隐藏的内容标记为 `hidden: true`，仍可按 ID 编辑。

`edit_project_composition` 每次接受 1–100 项 `edits`，默认只试排（`dry_run: true`）。例如切片为 30 fps 时，以下请求在第 1 秒加上持续 2 秒的标题，并从片头播放 3 秒配乐，首尾各淡入、淡出半秒：

```json
{
  "id": 12,
  "revision": "替换为刚读到的版本",
  "dry_run": true,
  "edits": [
    {
      "op": "add", "from_frame": 30, "duration_frames": 60,
      "item": { "kind": "text", "text": "精彩回放", "style": "yellow", "position": { "x": 960, "y": 180 } }
    },
    {
      "op": "add", "from_frame": 0, "duration_frames": 90,
      "item": { "kind": "audio", "audio_id": 7, "volume": 0.4, "fade_in_frames": 15, "fade_out_frames": 15 }
    }
  ]
}
```

- 帧号从 0 开始，结束帧不包含在内。`from_frame` 是**切片时间轴**上的起点，不是片段内的偏移。`source_start_frame` 是素材或音频内的入点，也用切片的 `fps` 换算。新增或重新定时要同时传入起点和时长，起点须在主轨上且距末尾至少 0.1 秒，时长为 0.1 秒至 24 小时。字幕（`subtitle`）不能跨片段；其他内容可以跨片段，超过主轨的部分以黑底继续播放。
- `text`、`sticker`、`video`（画中画）的位置是 1920×1080 坐标系中的中心点。贴纸用内置 ID（如 `builtin:1f600`）或已导入的贴纸 ID；画中画用 `material_id`。音频用音频库 `audio_id` 或带声音的 `material_id`，二选一。音量 `volume` 为 0–1.5，1 为原声。工具不接受文件路径、图片网址、脚本或整条时间轴 JSON。
- `update` 传已有 `id` 和相同的 `item.kind`，只改指定字段；`remove` 只传 `op` 和要删除的项目 `id`。同一 ID 每批只能编辑一次。主轨片段（`clip`）只允许 `update`，须排在其他操作之前；可用 `item.index` 调整顺序（从 0 起），用 `item.source_start_frame` 和外层 `duration_frames` 裁剪，也可调整原声音量。后续操作按调整后的时间轴定位。
- 试排结果包含修改后的片段和本次编辑的项目，`edited_ids` 按请求顺序返回。确认后将原请求改为 `dry_run: false` 保存，以保存结果中的 ID 为准。任一操作无效或版本已变化，整批均不保存。版本过期时重新读取、核对并试排，不要直接替换版本重试。操作前请先保存并关闭编辑窗口，避免与未保存的修改冲突。

按帧编辑只保存工程，不会生成视频文件或投稿。需要核对字幕样式和文字、贴纸的位置时，可在 BSR 中打开保存后的切片预览并导出。

### 投稿草稿

`create_upload_draft` 为素材或切片创建投稿草稿，可填写标题、简介、标签、分区（`tid`，用 `get_video_typelist` 查询）、动态和投稿账号（`uid`，用 `get_accounts` 查询 B 站账号）。未填写的字段使用投稿页的默认值，封面默认使用来源的封面。`update_upload_draft` 只修改传入的字段。

MCP 不提供发布工具。草稿出现在 BSR 的投稿页，由用户检查投稿信息、封面后点击发布；切片中的字幕、文字和贴纸也在发布时生成。投稿进行中或已发布的记录无法再修改。

`get_video_cover` 会读取输出目录内的封面文件，或解码数据库中遗留的 Base64 图片 data URL，返回图片内容块，并附带视频 ID 和封面文件名（内嵌封面为 `null`）。支持 JPEG、PNG、GIF 和 WebP，MIME 类型按图片内容判断；没有封面、文件无法读取或格式不支持时返回工具错误。

`extract_video_frames` 在桌面模式和 headless 模式均可使用，返回 JPEG 图片内容块和对应时间戳。运行环境需要具备匹配的原生媒体运行库，并能读取素材视频文件；只读 headless 模式也可使用此工具。

以下工具依赖现有桌面视频处理模块，仅桌面模式提供；headless 模式不会显示这些工具。

| 操作 | 工具 |
| --- | --- |
| 读取视频或录播的媒体元数据 | `get_video_metadata`、`get_archive_metadata` |
| 合并素材 | `merge_videos` |
| 提取视频音频 | `extract_video_audio` |

具体工具、参数和说明由 MCP 的工具列表提供。媒体处理通过剪辑、合并、提取帧和提取音频等结构化操作调用；任意参数接口 `generic_ffmpeg_command` 已从 Tauri、HTTP API 和内置助手移除。MCP Server 也不提供任意 FFmpeg 命令执行、打开桌面窗口或发布投稿的工具。

启用服务后，同机外部 Agent 可以访问 BSR 中的内容，并执行工具列表中的修改和删除操作。这些调用由外部 MCP 客户端负责向用户确认，不会进入 BSR 内置 AI 助手的审批流程。只读 headless 模式仅提供查询工具，并在服务端拒绝修改操作。

## 本机地址与 Docker

MCP Server 使用单独配置的端口（默认 `18763`），仅监听 BSR 所在机器或容器的 `127.0.0.1`。它不随 headless HTTP API 的监听地址或端口改变。

桌面 BSR 和 Agent 在同一台机器上时可直接使用上面的地址。如果网页设置连接的是另一台机器上的 BSR，所显示的 `127.0.0.1` 指的是 BSR 所在机器，无法直接从网页所在机器访问；需让 Agent 在 BSR 所在机器运行，或配置适当的本机端口转发。

在 Docker 中，`127.0.0.1` 指容器内部。**仅将容器的 MCP 端口映射到宿主机不足以访问服务**，因为服务不监听容器的外部网络接口。请让 Agent 与 BSR 在同一容器内运行、共享网络命名空间，或使用能连接到容器内部回环地址的转发方式。

## 连接排查

- 设置显示“已关闭”：先启用 MCP Server。
- 设置显示端口占用或启动错误：检查设置中的 MCP 端口是否被其他进程占用，选择空闲端口并保存，或释放原端口后再次启用。BSR 不会自动更换端口。
- 更改端口后客户端无法连接：将外部 Agent 的 MCP URL 更新为设置中显示的新地址，并重新连接。
- 客户端连接失败：确认使用 HTTP / Streamable HTTP 传输、完整的 `/mcp` 路径，并确认 Agent 与 BSR 的 `127.0.0.1` 位于同一台机器或网络命名空间。
- 只能看到查询工具：检查 BSR 是否以只读 headless 模式启动。
- 找不到媒体元数据、音频提取或合并工具：这些工具仅桌面模式提供。
- 视频帧提取失败：确认配置的输出目录中存在对应视频文件，并查看原生媒体运行库或解码错误日志。
- 网页设置中无法复制：浏览器可能限制了剪贴板访问，可直接选择地址或配置示例手动复制。
