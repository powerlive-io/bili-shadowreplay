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

同一运行模式下，内置助手和 MCP 使用相同的业务工具目录。内置助手不需要开启 MCP 服务，按需向模型提供工具，自动等待后台任务。助手可以直接读取本地媒体和投稿资料，结果会发送给所选模型。一般修改按对话判断授权，范围不清时先询问。整场转写、录播总结及云端音频转写还需要在助手中确认。外部 MCP 客户端负责自行确认和查询后台任务。只读 headless 模式下，两端都隐藏并拒绝执行修改工具。

`get_projects` 按最后编辑时间倒序分页，`offset` 默认 0，`limit` 默认 20、最多 100。按房间筛选时须同时传入 `platform` 和 `room_id`，不能只传房间号。列表仅返回标识、标题、备注和更新时间；详情用 `get_project` 查询。`create_project` 传 `material_ids: []` 可新建空白切片。

| 范围 | 操作 | 工具 |
| --- | --- | --- |
| 账号 | 查询已配置账号、移除账号 | `get_accounts`、`remove_account` |
| 直播间 | 查询直播间和录制状态、添加或移除直播间 | `get_recorder_list`、`get_recorder_info`、`add_recorder`、`remove_recorder` |
| 录播 | 查询列表和详情、查询近期录制、删除录播 | `get_archives`、`get_archive`、`get_recent_record`、`get_recent_record_all`、`delete_archive`、`delete_archives` |
| 选段与弹幕 | 按录播字幕筛选切片候选、核对录播画面、读取弹幕（可按时间段）、分析弹幕高峰、搜索关键词 | `find_clip_candidates`、`inspect_archive_range`、`get_danmu_record`、`analyze_danmu_highlights`、`search_danmu_keywords` |
| 素材 | 查询列表、详情和封面，从录播生成素材，删除素材 | `get_videos`、`get_all_videos`、`get_video`、`get_video_cover`、`generate_materials`、`clip_range`、`delete_video` |
| 字幕 | 读取或生成录播及素材字幕、将字幕压制到素材 | `get_archive_subtitle`、`get_video_subtitle`、`generate_archive_subtitle`、`generate_video_subtitle`、`encode_video_subtitle` |
| 切片 | 查询、新建和删除切片，设置主轨片段，修改标题备注，设置弹幕压制和画质码率 | `get_projects`、`get_project`、`create_project`、`set_project_clips`、`update_project_info`、`update_project_output_settings`、`delete_project` |
| 切片时间轴 | 查看合成帧率、片段和各轨内容，准备粗剪字幕，按帧试排或保存局部修改 | `get_project_composition`、`prepare_rough_subtitles`、`import_project_subtitles`、`edit_project_composition` |
| 精剪和审片 | 浏览素材分段、查看音频节奏与弹幕、剪主轨、突出真实弹幕、抽查合成帧、检查成片混音 | `inspect_material_story`、`analyze_material_rhythm`、`cut_project_ranges`、`highlight_danmu`、`preview_project_frames`、`review_export_audio` |
| 投稿草稿 | 查询分区，查询投稿记录，创建和修改草稿，设置是否压制弹幕，删除记录 | `get_video_typelist`、`get_uploads`、`get_upload`、`create_upload_draft`、`update_upload_draft`、`update_upload_danmu`、`delete_upload` |
| 后台任务 | 查询任务列表或单个任务、取消任务、删除任务记录 | `get_background_tasks`、`get_task`、`cancel_task`、`delete_background_task` |

### 录制与素材库

| 范围 | 操作 | 工具 |
| --- | --- | --- |
| 录制偏好 | 查看房间状态、启停录制、设置仅录音频、查询和选择录制存储 | `get_recorder_status`、`set_recorder_enabled`、`set_recorder_audio_only`、`get_recording_storage_backends`、`set_recorder_storage` |
| 录播库 | 查看总大小（字节）、总时长（秒）和今日录制数，查找同场分段，生成整场素材 | `get_library_stats`、`get_archives_by_parent_id`、`generate_whole_clip` |
| 录播总结 | 查询状态、查看总结和高光、生成或删除单条总结 | `get_archive_summary_statuses`、`get_archive_summary`、`generate_archive_summary`、`delete_archive_summary` |
| 素材 | 修改备注、查询引用它的切片、读取素材弹幕 | `update_video_note`、`get_material_usage`、`get_material_danmu` |
| 音频库 | 查询音频、准备本地短音效、修改显示名、查看引用、删除未使用的音频 | `get_audio_files`、`prepare_sound_effect`、`rename_audio_file`、`get_audio_usage`、`delete_audio_file` |
| 封面与图库 | 列出导入的贴纸，查找、查看、保存或删除单张录播截图 | `get_cover_stickers`、`list_recording_screenshots`、`get_recording_screenshot`、`save_recording_screenshot`、`delete_recording_screenshot` |
| 投稿草稿 | 修改压制参数，不发布 | `update_upload_render_settings` |

- **房间**：用 `platform` 和 `room_id` 指定房间。`get_recorder_status` 中，`enabled` 是当前运行状态，`auto_start` 是已保存的开关；关闭开关可能中断正在进行的录制。仅录音频和存储偏好用于后续录制。选择存储时传入已有的 `storage_backend_id`，或只传 `use_default: true` 恢复跟随默认存储；不会迁移已有录播，也不会返回存储路径、端点或密钥。
- **整场素材**：从 `get_archives` 取 `parent_id`，用 `get_archives_by_parent_id` 查看同场分段，再调用 `generate_whole_clip`。默认按时间顺序合并整场，也可用 `selected_live_ids` 指定分段及顺序，每次最多 100 段，不可重复。`encode_danmu` 默认关闭，`output_name` 只接受文件名。用返回的 `task_id` 查询 `get_task`，成功后通过 `get_videos` 查看新素材。
- **录播总结**：对已结束的录播调用 `generate_archive_summary` 时，可能向已配置的转写服务和大模型发送音频或转写文本。`force: true` 会先清除原总结和缓存的转写内容。通过 `get_task` 查询进度，完成后用 `get_archive_summary` 获取正文和 `highlights`（起止时间为录播内秒数）。删除总结不会删除原录播，生成中不能删除。
- **素材与音频**：`get_material_danmu` 的 `ts`、`start`（含）和 `end`（不含）是从**素材开头**算起的秒数。画面中已压制的弹幕可能没有独立数据。删除音频前先用 `get_audio_usage` 查看引用；若已保存的切片仍使用该音频，工具会拒绝删除。
- **图库**：查看和删除时只传图库列表中的 PNG 文件名。保存时传入 `录播截图_` 开头的 `.png` 文件名及 Base64 PNG data URL，同名时自动另存。读取和保存的图片上限为 8 MiB。截图、贴纸、音频、总结状态及素材弹幕列表支持 `offset` 和 `limit`（默认 100，最多 500），`has_more` 表示是否还有下一页。
- **压制参数**：`update_upload_render_settings`、`generate_whole_clip` 和 `update_auto_generate` 的 `render_settings` 与切片输出设置相同。例如 `{"codec":"h264","priority":"quality","bitrate_kbps":10000,"resolution":"1080p"}`。修改切片草稿会同步修改切片本身；素材草稿在需要压制弹幕时才使用这些参数。

### 工作流设置

先用 `get_workflow_settings` 查看当前偏好。`update_status_check_interval` 设置开播检查间隔（10–3600 秒），`update_stream_ipv4_only` 设置直播流下载是否仅使用 IPv4，`update_notify` 同时设置开播、下播、素材生成和投稿通知。`update_auto_generate` 设置下播后是否自动生成完整素材及压制弹幕，`update_subtitle_setting` 设置是否自动生成素材字幕（可能向已配置的服务发送音频），`update_danmu_ass_options` 设置预览和压制用的字号、不透明度和显示区域。这些设置全局生效。

`get_powerlive_hotwords` 和 `update_powerlive_hotwords` 默认读取或替换全局热词表；同时传入 `platform` 和 `room_id` 则只操作该房间的热词表。更新前请先读取，空数组会清空选中的词表。`update_powerlive_sentence_max_length` 设置 PowerLive 每行字幕的最大字数（4–50）。这些工具不提供登录凭据、服务地址或密钥的读写。

### 时间基准

`find_clip_candidates` 只从已有录播字幕（包括录播总结缓存的带时间字幕）中选出不重叠的候选 `range`。传 `platform`、`room_id`、`live_id`，可选单段**时长上限** `duration_seconds`（5–180，默认 45）和数量上限 `limit`（1–10，默认 5）。主题检索传 `keywords`，至少一个词须在字幕中出现，不区分大小写。不会为凑时长填满整段，实际候选可以短于 5 秒。

`status` 为 `ready` 时，按 `subtitles` 核对每句的 `time`、`end`、`text` 和 `keyword_hit`。`keyword_hits` 只统计命中的字幕条数。每段最多 12 句，`text_truncated` 表示文字被截短，可用 `get_archive_subtitle` 补读。弹幕只在字幕得分相同时辅助排序。没有可用字幕返回 `subtitle_required`；有字幕但没有合适片段返回 `no_match`。两者都返回空 `candidates`，不读取弹幕（`comment_count: null`），不启动转写。不要用 `analyze_danmu_highlights` 或 `search_danmu_keywords` 代替字幕选段。

主题候选的 `before`、`after` 是 **`range` 外**的原句，每侧最多 3 句、8 秒，遇到字幕重叠、另一处命中或超过 4 秒的间隔就停。需要保留提问或回应时，重复同一检索，增加 `include_context`，例如 `[{"anchor":42.5,"before":["还剩最后一次"],"after":["在桥下面！"]}]`。`anchor` 沿用返回值，`before` 取最末几句、`after` 取最前几句，按时间顺序逐字复制 `text`，同场多段一次传入。不能跳句、重叠、突破 12 句或时长上限。按新 `range` 选段，新增句在 `subtitles` 中标为 `included_context:true`，不改变命中数和排名。邻句不一定相关，请先核对语义。

`inspect_archive_range` 传 `platform`、`room_id`、`live_id`、`start`、`end`（录播秒）及可选的 `count`（1–8，默认 5）。在录播内选取 0.1–60 秒，按等分区间的中点顺序返回 JPEG 及对应的录播时间 `timestamps`。例如 30–40 秒取两张，采样点为 32.5 和 37.5 秒。工具可能从远端读取对应分片，不生成素材或工程。图片不含声音，会发送给调用方。

选段和弹幕工具使用**从录播开始算起的秒数**，与 `generate_materials`、`clip_range` 的 `ranges` 同一基准。录播开始之前收到的弹幕不会返回。`get_danmu_record` 和 `get_archive_subtitle` 可以用 `start`、`end` 限制时间范围。指定任一边界时，字幕工具只返回和该区间相交的 `cues`，保留原始起止秒数和台词；不指定时仍返回完整 SRT。

### 生成素材

`generate_materials` 与素材生成对话框一致：默认每个选区生成一个素材；`merge` 为 `true` 时按顺序合并为一个素材；`create_project` 为 `true` 时同时创建一个依次播放这些素材的切片。`clip_range` 始终把所有选区合并为一个素材。两者的 `clip_range_params` 只要求 `room_id`、`live_id`、`platform`、`title` 和 `ranges`，其余字段可省略：`note`、`cover` 默认为空（自动截取封面），`danmu`、`fix_encoding` 默认为 `false`，`local_offset` 默认为 `0`。

创建工程且不合并素材时，可给 `generate_materials` 传 `align_project: true`。这会在工程里裁去快速切割多保留的关键帧前后内容，按素材实际时间导入选区内已有的录播字幕，字幕仍可编辑。不改动素材文件。默认关闭。

### 后台任务

[MCP 后台任务：从任务编号到素材 ID，再交给用户发布](https://bsr.powerlive.io/diagrams/mcp-task-handoff.html)

`generate_materials`、`clip_range`、`generate_video_subtitle` 和 `generate_archive_subtitle` 会先短暂等待结果。快速完成时，调用直接返回 `status: "success"` 和 `result`；能立即发现的错误（如素材不存在）直接作为调用错误返回。

如果工作仍在后台执行，用返回的 `task_id` 作为 `get_task` 的 `id` 参数。可传 `wait_seconds` 等待完成（0–30 秒，默认立即返回），超时返回最新状态。`task.status` 为 `pending` 或 `processing` 时继续查询，`failed` 或 `cancelled` 时停止，不创建草稿。素材任务成功后从 `task.metadata.result` 取 `video_id`（`clip_range`）或 `material_ids`、可选的 `project_id`（`generate_materials`）；字幕任务成功后用 `get_video_subtitle` 或 `get_archive_subtitle` 读取字幕。

队列中的任务可用 `cancel_task` 取消；字幕识别不在任务队列中，无法取消。

`encode_video_subtitle` 立即返回排队任务，不代表视频已压制完成。用结果中的 `task_id` 调用 `get_task` 查看状态。

### 导出已保存的切片

`export_project` 只接受切片 ID，例如 `{"id": 12}`。它使用已保存的时间轴、画质和弹幕设置排队导出 MP4，不会保存或修改切片。编辑器中尚未保存的更改不会生效，也不能传入路径、脚本或自定义渲染参数。

返回 `task_id`、BSR 所在机器上的 `path` 和相对下载路径 `download`。用 `get_task` 查询，直到 `status` 为 `success` 后再读取 `task.metadata.result.path`，或在 BSR 网页服务（不是 MCP 端口）的 `/cache/` 后拼接 `task.metadata.result.download` 下载。每次导出的文件独立，删除切片或退出 BSR 前请另存。

支持主轨、画中画、音频、文字弹幕、字幕、文字、内置贴纸和导入的 PNG 贴纸。字幕没有保存样式时使用默认样式，不读取浏览器的房间偏好。文字使用 BSR 所在机器的字体和原生绘制，字形、间距和阴影可能与浏览器略有差异。需要联网的图片弹幕、无法解析的样式或缺失的素材会在排队前报错；请在编辑器中处理或直接从编辑器导出。

**检查成片混音。** 导出成功后，向 `review_export_audio` 传 `{"task_id":"刚完成的导出任务 ID"}`，不要传路径或工程 ID。只读取本次运行缓存里的成片，不重新导出。`channels.left/right` 给出采样峰值、发生时间、RMS 和满幅样本数，峰值达到 −1 dBFS 提醒核对，不代表一定削波。`silence` 记录双声道连续至少半秒低于约 −50 dBFS 的位置，最多 12 个区间。`coverage` 说明实际分析范围，最长 20 分钟。这是编码后的混音测量，不是 LUFS、真峰值或对白听校。

### 切片

#### 从文案制作图文视频

先试排时可用只读 `plan_graphic_story`。它不建工程、不写底片、不加载外部素材。接受内置图文能力，不传 `audio` 或自定义 Logo。可省略部分或全部 `layout`、`seconds`；指定值会保留。`target_seconds` 是整片精确目标，分配时考虑文字量、图解条目、演示时长以及每幕 2–12 秒的限制。不可行时返回可用范围，不悄悄改变目标。

```json
{
  "target_seconds": 12,
  "story": {
    "theme": "signal", "resolution": "1080p",
    "scenes": [
      {"title":"信号出发","group":{"layers":[{"route":{"points":[
        {"x":130,"y":700,"label":"发送端"},{"x":500,"y":250,"label":"中继"},
        {"x":850,"y":600,"label":"接收端"}
      ]}}]}},
      {"title":"经过中继","body":"同一条线路，换一段解说。","continue_motion":true},
      {"title":"抵达接收端","seconds":3,"art":"none"}
    ]
  }
}
```

返回可用于创建的完整 `story`、`shots` 和每张至多四幕、按行排列的中点拼图。`shots` 含幕序号（从 1 开始）、起始帧、采样帧（帧号从 0 开始）、时长是否锁定、建议阅读时间和 `review` 提示。先看图确认文意、遮挡和重复构图；必要时调整后再试排。要重新分配时长，记得移除不想锁定的 `seconds`。

在 `create_project` 中同时传 `material_ids: []` 和 `story`，无需已有素材。此操作会保存工程，并在必要时生成可复用的纯色底片素材。不要混用 `room_id`、`platform` 或录播素材 ID。不传 `story` 的空数组仍创建空工程。

```json
{
  "title": "光的旅行",
  "material_ids": [],
  "story": {
    "theme": "orbit",
    "resolution": "1080p",
    "scenes": [
      {"layout":"opening","label":"光的旅行","title":"抬头时，你看见的\n是过去。","art":"orbit","seconds":4},
      {"layout":"focus","title":"月光在路上","highlight":"月光","art":"moon","animate":true,"counter":{"from":0,"to":1.3,"decimals":1,"suffix":"秒"},"motion_seconds":1.3,"seconds":4},
      {"layout":"closing","title":"看得越远，\n看见的就越早。","art":"none","seconds":4}
    ]
  }
}
```

- `theme`：`orbit` 深空、`paper` 纸上、`signal` 信号。`resolution`：`1080p`、`portrait` 或 `square`。创建时按画幅排版，之后只修改输出分辨率不会重排已有图层。
- `scenes`：1–12 幕，每幕 `seconds` 为 2–12 的整数，总时长最多 60 秒。`layout` 可用 `opening`、`focus`、`quote`、`closing`。`art` 可指定 `orbit`、`moon`、`pulse`、`prism` 或 `none`，省略时按构图选择。`label` 最多 16 字，标题最多两行各 10 字，`body` 最多三行各 18 字。支持手动换行。
- 返回 `project.id`、`project.background_material_id`、`project.fps` 与 `project.scenes`（片段 ID、起始帧和帧数）。通过 `preview_project_frames` 查看每幕中段，`get_project_composition` 读取实际图层和版本，`edit_project_composition` 微调，`export_project` 导出。30 fps，默认无声，不需要识别字幕。

- `animate:true` 使 `orbit`、`moon`、`prism` 分别演示卫星公转、月地光路、棱镜分光。`counter` 可独立使用，`to` 必填，`from` 默认 0，`decimals` 为 0–2。两者在幕内 0.5 秒开始，同步运行 `motion_seconds` 秒（缺省为本幕秒数减 1，范围 0.1 至本幕秒数减 0.6）。单行标题的 `highlight` 必须匹配原文，使用主题强调色。

**图解组件组。** 用 `group` 替代本幕 `art` 和 `animate`，与 `counter` 共用演示时钟。例如，以下是一幕的完整输入：

```json
{
  "layout":"focus","title":"跟着数据包","label":"传输耗时示例","seconds":7,
  "motion_seconds":4.8,"counter":{"to":800,"suffix":"毫秒"},
  "group":{"layers":[{"route":{"marker":"packet","points":[
    {"x":105,"y":685,"label":"主播","at":0},
    {"x":355,"y":310,"label":"推流服务器","at":0.25},
    {"x":645,"y":565,"label":"CDN","at":0.625},
    {"x":895,"y":215,"label":"观众","at":1}
  ]}}]}
}
```

`layers` 从底到顶，最多三级、共八层（子组本身也计一层）。每层只选以下一种：

- `route`：2–8 个节点，`x`、`y` 各 40–960，`label` 可省略。`at` 全部省略时按距离分配时间，否则从 0 到 1 严格递增。`curve` 选 `smooth` 或 `straight`，`marker` 选 `packet`、`dot`、`arrow`，`trail` 和 `glow` 默认开启。
- `chart`：如 `{"style":"bars","items":[{"label":"编码","value":20},{"label":"传输","value":45}],"unit":"ms"}`。`bars`、`rank`、`line` 各 2–6 项，`metrics` 1–4 项，`progress` 1 项。`value` 为 0–99999，最多两位小数；单位最多四字。`max` 必须为正且覆盖所有数值，进度图默认 100，其他图自动确定。
- `sequence`：如 `{"style":"compare","items":[{"label":"直达","detail":"延迟更低"},{"label":"缓冲","detail":"抵御抖动"}]}`。`profile` 一项，`compare` 两项，`timeline`、`steps`、`replay` 各 2–4 项。各类图解的条目标签最多 8 字，`detail` 最多 16 字，不写换行。
- `group`：继续嵌套同样结构的 `layers`。不支持文件、脚本或对工程其他轨道的引用。

层的 `x`、`y` 是左上角，`size` 是边长（100–1000），默认占满父级 1000 × 1000 画布，不可越界。`start`、`end` 是父级进度（默认 0、1），开始前隐藏，结束后停留。可选 `mask` 为 `circle` 圆形裁切、`iris` 圆形揭示或 `wipe` 左向右揭示；`blur` 为 0–16，旧版浏览器可能用降采样近似预览。

`story.brand` 可设 `name`（栏目名，最多 16 字）、`font`（已安装字体族）、`accent`（`#RRGGBB`）与 `logo_sticker_id`（贴纸库 `builtin:` 或 `custom:` 引用）。每幕可用 `audio` 指定 `get_audio_files` 中的 `audio_id`，以及 `source_start`、`delay`（秒，默认 0）、`volume`（0–1.5，默认 1）。到素材末尾或幕尾即停，实际秒数见返回的 `project.scenes[].audio.duration`。

**跨幕连续播放。** 首幕指定 `group` 或 `animate:true`，可带计数器。续幕指定 `continue_motion:true`，构图须与首幕一致且不能是 `quote`，不再传图解、计数器或插画。整段不传 `motion_seconds`，共同演示时间为总长减 1 秒，两端各留 0.5 秒。创建回执中的 `scenes[].shared_motion_ids` 是同一批跨幕图层 ID，更新一次即可。不要为每个片段重复添加。对切点帧 `k`，用 `preview_project_frames` 看 `k-1`、`k`、`k+1`。

**工程中的动态组件。** `edit_project_composition` 可新增或更新 `kind:"motion"`。例如：

```json
{
  "op":"add","from_frame":30,"duration_frames":120,
  "item":{"kind":"motion","preset":"counter","size":640,"position":{"x":960,"y":640},
    "motion":{"theme":"orbit","delay":0.5,"seconds":1.3,"from":0,"to":1.3,"decimals":1,"suffix":"秒"}}
}
```

`preset` 为 `flight`、`orbit`、`prism`、`group` 或 `counter`。前三种为正方形插画，`group` 为正方形组件组（必须提供上述结构的 `motion.group`），计数器宽高比 4:1。`size` 为宽度（64–1600），`motion.seconds` 为演示秒数（0.1–60），`delay` 相对未裁剪的起点。只有计数器可在 `motion` 上设置 `from`、`to`（±99999）、`decimals` 和 `suffix`（最多四字）。读回为 `motion:` 贴纸，更新仍用 `kind:"motion"`；省略 `motion` 保留原参数，传入时整体替换。检查一组同步图层时，按共同的起点和时长取帧，不按正文入场时间取帧。

#### 从素材制作切片

**在原声上方叠加全屏解释镜头。** 给 `edit_project_composition` 传 `id`、当前 `revision` 和 `explain`，不同时传 `edits`、`graphic_template` 或 `subtitle_style`。例如在 30 fps 工程第 2 秒开始，引用前一帧作为定格背景，连续演示 6 秒：

```json
{
  "id": 12, "revision": "替换为当前版本", "dry_run": true,
  "explain": {
    "from_frame": 60, "frame_ref": 59, "theme": "orbit",
    "scenes": [
      {"layout":"focus","title":"先到桥头","label":"路线示意","seconds":3,
       "group":{"layers":[{"route":{"marker":"arrow","points":[
         {"x":150,"y":730,"label":"起点","at":0},
         {"x":470,"y":260,"label":"桥头","at":0.5},
         {"x":850,"y":640,"label":"东门","at":1}
       ]}}]}},
      {"layout":"focus","title":"再向东走","seconds":3,"continue_motion":true}
    ]
  }
}
```

`scenes` 沿用图文分镜（1–6 幕，每幕 2–12 秒，合计最多 30 秒，不接受音频；未指定插画且未开动画时默认无图）。`from_frame` 是覆盖开始的工程帧，`frame_ref` 是定格内容的工程帧，二者无需相同。省略后者用纯色，否则用静音定格和半透明底色。只覆盖现有画面，**不插入时间**，不会移动主轨、音轨和字幕。遇到已有可见叠层、超出主轨或字幕留白不足时拒绝。字幕按两行预留，仍需抽帧确认多行和内嵌字幕。

回执 `explain.scenes[].sample_frame` 给出中点，`explain.resume_frame` 是第一个不再被覆盖的帧（本例 240，若等于主轨长度则是终点）。`edited_ids` 按生成的图层顺序返回。保存后，文字、图解、底色、定格都是普通可编辑的时间轴项。用 `kind:"backdrop"` 更新 `effect:backdrop` 的 `fill` 和 `opacity`；也可单独添加底色，再添加文字或图解。试排 ID 不是保存 ID。

**只定格一帧。** `edits` 中用 `{"op":"add","from_frame":90,"duration_frames":45,"item":{"kind":"video","frame_ref":70}}`，可指定 `crop`、`width` 和 `position`。以同批主轨修改后的工程帧为准，引用原素材画面，不含叠层、字幕。不可混用 `material_id`、`source_start_frame`、`playback_rate` 或非零音量。保存为普通静音定格，不会随着原切点重排重新取帧。

**多帧角标建议。** 试排后在角标可见期内抽取多个分散帧，查看 `layout_review.motion_docks`。每个动态图层至少要有三张非暗画面，工程和对应素材时间均相隔至少 0.5 秒。比较四角在最差采样帧上的背景细节，避开持续高对比区域、字幕像素和其他图层。`suggested_dock` 为 `null` 时检查 `reason`，可能需要补采样、缩小或改时间。建议不会自动改工程，不代表识别了人物；逐层调整后重新审片。

**已有切片中的图解。** 先抽帧查看主体、聊天栏和游戏界面，在 `edit_project_composition.edits` 中添加一条 `kind:"motion"`，以实际字幕 ID 或工程帧为起点。`duration_frames` 可以跨切点。`dock` 可选 `top-left`、`top-right`、`bottom-left`、`bottom-right`；按当前画幅、旋转后边界、4% 留白和两行字幕估算位置。不能同时设置 `position.x/y`，不会自动跟踪主体。更换画幅或尺寸时要重新传 `dock` 才会再贴角。`motion.panel` 省略为透明，`soft` 为半透明，`solid` 为实色。底板内的短路径标签（至多四个节点、每个至多四字）会放大。

```json
{
  "op":"add","from_subtitle":{"id":"替换成工程里的字幕ID","edge":"start"},
  "duration_frames":120,
  "item":{"kind":"motion","preset":"group","size":420,"dock":"top-right",
    "motion":{"theme":"orbit","seconds":3.5,"panel":"soft","group":{"layers":[
      {"route":{"marker":"arrow","points":[{"x":160,"y":650,"label":"起点"},{"x":470,"y":240,"label":"转向"},{"x":830,"y":670,"label":"抵达"}]}}
    ]}}}
}
```

**审片与修订。** `preview_project_frames` 中的 `layout_review.artwork_flags` 针对已采样画面，提供图层 ID、帧、建议及可能冲突的 `other_id`。`story_flags` 针对整条图文时间轴，提示三幕及以上同构图、等时长或文字阅读时间偏短。`suggested_frames` 是建议采样点，不代表已经看过。连续动画不计作机械重复。只在确有问题且用户授权时局部试改并对照相同帧；内置助手可用 `preview_id` 复查草稿，外部 MCP 客户端不能使用该会话内标识。

**长素材选段。** 先用 `inspect_material_story`，例如 `{"video_id":42}`。读取本地素材和已有侧文件，按时间顺序提供最多 24 个分段的对白摘录、弹幕数量、醒目留言和互动密度。`sample_seconds` 是素材秒，和缩略图按行一一对应，最多 12 张；索引不是完整转写，也不证明具体动作已经发生。缺字幕或缺弹幕时仍可用；没有 `sheet` 时未取得画面。`layout.persistent_detail` 是重复出现的边缘细节区域 `[左,上,右,下]`，以源画面 0–1 表示；`title_centers` 是 1920×1080 坐标中的候选短标题中心。先看图核实主体，不要直接当作人脸检测或裁剪框。

**核对候选段的前后文。** 例如 `get_video_subtitle({"id":42,"ranges":[{"start":10,"end":35},{"start":180,"end":230}]})`。每次 1–4 个窗口，每个不超过 90 素材秒。按请求顺序分别返回 `windows[].dialogue`，保留与窗口相交的整句起止时间，不把跨边界的句子截在窗口内。先看 `srt` 状态；每窗最多 24 句，`more_cues` 表示还有未显示的句子，每句最多 128 字符，截短时标记 `text_truncated`。需要读完整 SRT 时省略 `ranges`，仍返回 `subtitle` 字符串。

`create_project` 为每个素材创建一个完整长度的片段，片段会自动带上素材已识别的字幕。`get_project` 返回解析后的时间轴：`clips` 依次首尾相接播放，`start`、`end` 是片段在素材内的入点和出点（秒）。

素材加入切片后才生成字幕时，等 `generate_video_subtitle` 成功，再调用 `import_project_subtitles`，例如 `{"id":12,"clip_id":"abc"}`。`id` 是已保存的切片 ID，`clip_id` 取自 `get_project_composition` 的 `clips[].id`，省略时处理全部主轨片段。工具只读取本地素材 SRT，按片段裁剪范围和播放位置自动对齐，不用手动换算帧号，不联网或重新转写。

结果中的 `imported_clips` 和 `imported_cues` 是本次新增字幕的片段数和字幕条数。默认跳过已有任何字幕（包括被裁剪隐藏的字幕）的片段，计入 `skipped_existing`。粗剪已有部分字幕、后续取得更完整的 SRT 时，可显式指定 `clip_id` 和 `fill_gaps: true`，只补与已有字幕不重叠的整句，不改已有文字或时间。没有可导入字幕的片段计入 `skipped_no_cues`，没有新增时不写入；遇到并发保存冲突时重新读取切片确认。

若要用正式 SRT 更新离线草稿，可传 `{"id":12,"replace_local_drafts":true}`，可选 `clip_id` 限定单个片段。只有与新导入整句相交、仍标有 `local_asr` 的可见草稿会被替换，数量见 `replaced_local_cues`；手动调整过文字或时间的字幕会保留。不可与 `fill_gaps: true` 同用。

`set_project_clips` 按给定顺序替换整条主轨。传入已有片段的 `clip_id`（且素材相同）时保留该片段，锚定在它上面的字幕、文字、贴纸、画中画和音频随之保留；未传入的片段及锚定在其上的内容会被移除。新片段会自动带上素材已识别的字幕。切片正在编辑窗口中打开时不要调用，编辑窗口保存时会覆盖这次修改。

#### 按帧编辑时间轴

先用 `get_project_composition` 传入切片 `id`，读取已保存时间轴的版本 `revision`、导出帧率 `fps`、输出尺寸、主轨长度 `main_duration_frames` 和合成总长度 `duration_frames`。`clips` 按播放顺序列出片段，`items` 依次列出叠加轨（从下到上）、音频轨和字幕。用 `offset` 和 `limit` 翻页查看 `items`（每页默认 100 条，最多 200 条），总数见 `total_items`。被裁剪完全隐藏的内容标记为 `hidden: true`，仍可按 ID 编辑。

**补充切片字幕。** 外部 MCP 调用 `prepare_rough_subtitles` 传入 `{"id":12}`，对已保存的短选区先复用工程字幕和素材 SRT，再尝试已安装的本地模型。此工具会写入工程，保留已有字幕，不改素材文件，不联网。核对 `visible_cues`、`missing_material_ids`、`limitations`，再用 `get_project_composition` 读取更新后的版本和工程帧号。识别结果是待校对的草稿，不是精确听写。内置助手另外支持按设置申请云端转写，这张确认卡不是 MCP 工具。

**精剪主轨。** `analyze_material_rhythm` 传入 `{"id":12}`，按工程绝对帧返回原声强弱区间、持续低音量区间和带 `comment_id` 的真实弹幕。一次分析最多 32 段、20 分钟音频，可用 `clip_id` 限定，查看 `waveform` 和 `waveform_duration_frames` 确认覆盖范围。左右声道分别按当前片段的本底和较响部分判断，`audio_evidence` 提供两声道的 P10/P90 电平。字幕两端各留 200ms 保护区。`quiet_intervals[].review` 只列出值得复核的内侧区间；`audio_only` 没有双侧字幕依据，低音量不等于没人说话。

**检查原声。** 剪好主轨后不带 `clip_id` 再分析一次。完整读取的 `clips[].audio_evidence` 中，`sample_peak_dbfs`、`rms_dbfs` 是原始左右声道的采样峰值和均方根电平，`main_peak_dbfs` 和 `peak_risk` 计入片段音量。`audio_cuts` 列出硬切两侧各 200 ms 的电平突变或数字静音，不把同一镜头的连续分割算成硬切。`delta_db` 为切后减切前。采样率为 16 kHz，不含叠加音轨、编码或采样间峰值，不能替代成片试听。

`low_headroom` 表示主轨采样峰值达到 −1 dBFS，需给叠加声和编码留余量；`peak_risk` 表示按当前增益计算超过 0 dBFS。若有 `suggested_volume`，它是建议的绝对值，不是倍率。确认不是有意保留的反差后再用 `{"op":"update","id":"片段 ID","item":{"kind":"clip","volume":0.708}}` 调低音量。连续分割的同增益片段一起调整，保存后重新分析。

**原创音效和配乐。** `prepare_sound_effect` 传入 `{"preset":"ping"}`，在本机音频库创建或复用 WAV，返回 `audio_id` 和秒数 `duration`。一秒音效有 `chime`（上行三音）、`slip`（下行两音）、`ping`（短确认音）和 `landing`（下行收束）；24 秒配乐有 `snowfall`（80 BPM）和 `pursuit`（120 BPM）。这是独立的音频库写操作，不联网，不直接修改工程；后续试排不会撤销该文件。用 `edit_project_composition` 的 `audio` 图层放置，短音效可从 0.4 音量、约 0.85 秒时长、末尾淡出 0.15 秒开始试听。

**对白避让。** 音频项加 `duck_db` 指定对白期间降低的分贝数，例如 `{"op":"update","id":"音频项 ID","item":{"kind":"audio","duck_db":9}}`。支持 1–24 dB，0 关闭，更新时省略保留原值。以可见字幕和有声主轨为依据，提前 150 ms 压低，结束后 450 ms 恢复，相邻短停顿合并。它与原音量、淡入淡出相乘，不检测人声，不改变主轨。没有可用字幕时不启用。

`cut_project_ranges`、`highlight_danmu` 和 `edit_project_composition` 使用最新的 `revision`，默认 `dry_run: true` 只试排，核对后将同样的请求改为 `dry_run: false` 才保存。以下示例在 30 fps 工程中删除原时间轴的第 10–12 秒和第 20–21 秒，后续内容自动衔接：

```json
{
  "id": 12, "revision": "换成读取到的版本", "mode": "remove",
  "ranges": [
    {"from_frame": 300, "duration_frames": 60},
    {"from_frame": 600, "duration_frames": 30}
  ]
}
```

所有区间基于同一份**修改前**的主轨，左闭右开。`keep` 按传入顺序拼接，重复同一区间即可回放；`split` 只在边界切开。关联字幕和叠加项随保留内容移动。一次最多 100 个区间，结果不超过 500 段，每段至少 0.1 秒。无法安全保留隐藏元素或音频淡入淡出时会拒绝修改。保存后重读工程，尤其注意移除高帧率片段后 `fps` 可能变化。

**弹幕时机。** 精剪后重新分析，用 `highlight_danmu` 传入 `id`、`revision` 和 `comment_ids`（1–20 条）。发送时间、原画聊天栏出现时间和主播回应时间不同。按素材和片段分别观察并传入 `sync`，例如：

```json
{
  "id": 12, "revision": "当前版本", "comment_ids": ["分析返回的消息编号"],
  "sync": [{
    "clip_id": "分析返回的片段编号", "reference_comment_id": "分析返回的消息编号",
    "evidence": "visible_chat", "observed_material_seconds": 12.5
  }]
}
```

可用 `observed_project_frame` 替代素材秒数，二者不能同传。`visible_chat` 指在录播画面看到对应消息；`response` 指有真实字幕支持的相关回应，不能用回应时间平移其他消息。观察结果由调用方提供，程序负责校验和换算，并非自动 OCR。内置助手保存高亮前须提供校准，画面引用须有实际抽帧记录。重复、过长、太靠近切点或冲突的文字应删减或放弃，不能挤进字幕区。弹幕强调是可编辑的文字图层，不写入语音字幕。

`cut_project_ranges` 的 `keep` 和 `remove` 可选 `snap_dialogue:true`：落在可见字幕内的边界会吸附到距离最近的句首或句尾，等距时取较早的边界。重叠字幕视为一段，首尾相接的两句仍可在交界处分开。检查返回的 `applied_ranges`（原主轨帧）；区间收缩到零时会拒绝操作，不会静默丢弃。默认不吸附。

`edit_project_composition` 的 `add` 支持 `{"kind":"zoom","scale":1.3,"focus_x":0.7,"focus_y":0.4,"ease_in_frames":8,"ease_out_frames":10}`，在同一主轨片段内创建静音同步放大的视频层；焦点按画面宽高比例指定，默认居中，后续用 `video` 编辑。缓动帧数默认均为 0（瞬时放大），两者之和必须小于 `duration_frames`。自动审片会抽取推近峰值和回落画面。

**保护画面。** 在 `zoom` 的 `item` 中传 `keep_visible: {"left":0.2,"top":0.1,"right":1,"bottom":1}`，表示从源画面左侧 20%、顶部 10% 到右下角都不能裁掉。四边基于不含黑边的源画面，取值 0–1。先尽量保留请求的倍率，再就近约束位移；不足 1.05 倍或无法覆盖画布会报错，此时建议取消推镜。省略时仍按原规则放大。检查 `quality_checks.zoom_crops` 中 `peak_frame` 和实际 `scale`，这里的四边数值代表各侧**裁掉**的比例。保护框由调用方根据画面提供，并非自动检测或跟踪。

**统一标题与贴纸版式。** 先从 `get_project_composition` 读取 `graphic_template`。新工程可参考素材总览的 `layout.recommended_graphic_template`，它避开持续出现的边缘细节，并比较整组区域的背景复杂度。抽样不足或找不到合适位置时为 `null`。在 `edit_project_composition` 顶层选一套版式，之后每条只传用途、内容和时机。

| `graphic_template` | 构图 | 主标题 / 栏目名 / 小标题 / 说明字数上限 |
| --- | --- | --- |
| `live` 直播角标 | 右上薄荷色小标题，墨蓝说明条，避开左上血条 | 12 / 16 / 9 / 11 |
| `story` 叙事居中 | 上方中轴，白色主标题、冰蓝小标题 | 14 / 18 / 10 / 16 |
| `punch` 综艺快切 | 左上黄黑短评、弹入动效，适合左上留空的画面 | 11 / 16 / 9 / 13 |

例如，60 fps 工程中，先出栏目名，10 帧后出主标题；正文的标题、说明与图标合成一张信息卡：

```json
{
  "id": 12,
  "revision": "替换为当前版本",
  "dry_run": true,
  "graphic_template": "live",
  "edits": [
    {"op":"add","from_frame":12,"duration_frames":210,"item":{"kind":"text","graphic_role":"kicker","text":"深夜电台 / 05"}},
    {"op":"add","from_edit":{"index":0,"edge":"start","delay_frames":10},"duration_frames":200,"item":{"kind":"text","graphic_role":"title","text":"听声辨路"}},
    {"op":"add","from_frame":600,"duration_frames":150,"item":{"kind":"text","graphic_role":"card","text":"导航上线","card":{"detail":"欢迎收听《如何回家》","icon":"signal"}}}
  ]
}
```

`card` 是一个自动按内容排版的图层。标题 `text` 最多 9 字；`card.detail` 最多 14 字，空串移除；`card.icon` 选 `signal`、`replay`、`spark`、`person` 或 `none`。更新时只传变化的字段；切回普通文字角色会去掉说明和图标。卡片占用 `heading`、`note` 和装饰 `sticker` 三个位置；若要分别进出，再使用这三种独立角色。

模板控制位置、字号或贴纸尺寸、文字样式和动效，不与手填外观参数混用。单行超长或同角色同时出现会报错，不会自动截字或挪动。已选模板时，新增普通文字默认 `note`，新增装饰贴纸默认 `sticker`。`callout` 对准动作，不跟随装饰贴纸位置；对白字幕和高亮弹幕也不跟随版式。

只传 `id`、`revision` 和新的 `graphic_template` 即可整套试排。保存后 `restyled_count` 表示套版数量；重读工程核对结果。未标记的旧图层不会被重排，可用 `update` 指定 `graphic_role` 纳入模板。只改内容或时间仍保留角色；单独手调外观或设置 `graphic_role:"free"` 则脱离模板，后续切换不覆盖该项。未选模板的工程沿用原来的自由排版。

**对白节拍与动效。** 在 `edits` 中，可用 `from_subtitle` 替代 `from_frame`，按当前工程可见字幕放置花字、贴纸、画中画、推镜或音频。例：对白结束 4 帧后弹出短评：

```json
{
  "op": "add",
  "from_subtitle": {"id":"字幕条目 ID","edge":"end","delay_frames":4},
  "duration_frames": 60,
  "item": {"kind":"text","text":"就差一点","animation":"pop","style":"tag-ink","font_size":64,"position":{"x":960,"y":165}}
}
```

`edge` 选 `start` 或 `end`，`delay_frames` 非负，默认 0。定位使用本批主轨调整后的可见起止帧，不能同时修改所引用字幕，也不能超出主轨。落位后是普通可编辑图层，不持续追踪字幕改动。`quality_checks.editorial.early_text_matches` 会提示花字与后续对白的相同片段，方便检查是否提前揭晓；不自动移动花字。

**多层联动。** 上面的短评若是 `edits[0]`，下一项可用 `{"op":"add","from_edit":{"index":0,"edge":"start","delay_frames":6},"duration_frames":25,"item":{"kind":"audio","audio_id":3,"volume":0.4}}`，让提示音跟随短评延迟 6 帧。`from_frame`、`from_subtitle` 和 `from_edit` 三选一。下标从 0 开始，计算所有操作，只能指向本批前面明确给出位置和时长的图层或音频，不能指向删除、主轨、字幕或只改样式的操作。`end` 是前一项结束后的第一帧；相对定位不能延伸到主轨之外。保存后各项可独立编辑。

花字和贴纸的 `animation` 可选 `rise`（上浮）、`pop`（弹入）、`reveal`（从左揭示，末尾淡出）或 `none`（静态）。新增默认静态，更新时省略则保留。花字预设另有 `frost`（冰蓝描边）、`tag-ink`（墨蓝白字）、`tag-mint`（薄荷深字）。

普通文字还可设置 `tracking`（字距，0–0.25 em，0 重置）和单行 `emphasis`，例如 `{"kind":"text","graphic_role":"free","text":"看见光的轨迹","tracking":0.05,"emphasis":{"phrase":"轨迹","color":"#85E3FF"},"animation":"reveal"}`。只对首个匹配的短语着色，改稿失配自动清除，也可显式传 `null` 清除。信息卡不用这两个字段。揭示是对已有字形进行裁切，不改字词时间戳。

**关键帧。** 自由文字、普通贴纸和局部标注可传 `item.keyframes`，例如 `[{"frame":0,"dx":48,"scale":0.9,"opacity":0,"easing":"ease"},{"frame":12}]`。相对于图层起点的工程帧号从 0 开始，2–8 个点，严格递增，需小于图层帧数。`dx/dy` 默认 0，缩放和透明度默认 1；`easing` 控制到下一点，`linear` 线性，`ease` 平滑起停。首尾外保持端点值，`[]` 清除关键帧。图层时间变化后请重新检查动作。

裁剪或拆分缓动段后，起点可能带 `ease_range: [0.25, 1]`，表示保留原缓动从 25% 到 100% 的时间区间。编辑并回传整组关键帧时保留该值；新建完整缓动时省略。仅到下一点的 `ease` 段可用，两个值必须满足 `0 ≤ 起点 < 终点 ≤ 1`。

**静音回放和局部放大。** 在主轨播放期间叠加 `{"kind":"video","material_id":1,"source_start_frame":600,"playback_rate":0.5,"crop":{"left":0.25,"top":0.5,"right":0.75,"bottom":1}}`。`source_start_frame` 用工程帧率换算素材入点；`playback_rate` 为 0 时定格，0.25–4 时变速，显式 1 也静音。`crop` 是素材内的归一化矩形，不含黑边。新增默认居中适配，传 `width` 与 `position` 可做局部放大窗。回放不能超出素材或主轨，不改变主轨声音和字幕时间。

**聚光灯和转场。** `{"kind":"spotlight","position":{"x":960,"y":540},"width":480,"height":300,"opacity":0.6}` 在亮区外压暗；位置和宽高按 1920 × 1080 分别映射。`{"kind":"transition","preset":"fade-to-black"}` 或 `flash` 在下方画面上叠加淡黑或闪白。切点 C 对应 `from_frame = C - floor(duration_frames / 2)`，时长 0.1–10 秒且至少 3 帧。两种效果都要放在主轨范围内，读回为 `element.src` 以 `effect:` 开头的贴纸，更新仍用 `spotlight` 或 `transition`，不支持额外关键帧。

**单句高亮。** `{"op":"update","id":"字幕ID","item":{"kind":"subtitle","emphasis":{"phrase":"小冰块","color":"#FFE14D"}}}` 只改原句首次精确匹配的连续短语颜色，不跨标签、不插入字幕文本、不改变时轴。更新时省略保留有效强调，传 `null` 清除。

**画幅。** `update_project_output_settings` 的 `render_settings.resolution` 支持 `portrait`（1080 × 1920）、`square`（1080 × 1080）。与横屏预设一样，主画面等比适配、居中补黑边，不自动裁掉边缘信息。修改画幅后重新读取工程再试排。

**图形与插画。** `{"kind":"shape","shape":"rect","width":420,"height":120,"radius":16,"fill":"#85E3FF","position":{"x":960,"y":540}}` 可画圆角矩形，另有 `ellipse`、`line`，宽高 2–1600，支持 `animation` 或 `keyframes`。读回为 `shape:` 贴纸，后续仍用 `kind:"shape"` 修改。插画使用 `kind:"sticker"`，`sticker_id` 为 `builtin:art-主题-图案`，例如 `builtin:art-paper-moon`。只接受内置 ID，不接收 URL 或 SVG 脚本。

**局部强调。** 需要保留四角信息时，可用 `{"op":"add","from_frame":96,"duration_frames":30,"item":{"kind":"callout","preset":"viewfinder","position":{"x":1160,"y":540},"size":300}}` 而不是推镜。`viewfinder`（细线取景框）、`pointer`（精准指针）、`corners`（四角标）、`circle`（手绘圈）、`arrow`（指示箭头）以 `position` 为目标中心，默认弹入。`size` 为 160–1600 的正方形边长；支持翻转、旋转。它不会跟踪运动目标，须核实前后帧。读回是普通贴纸，后续按 `sticker` 修改。

审片返回的 `layout_review.artwork_flags` 提示图层越界、重叠、与字幕像素相交或覆盖高对比细节的抽样帧；`dark_center_frames` 记录主画面中心近黑的帧。花字有时附 `suggested_position`，只在已采样帧内检查其他图层、字幕和背景细节。内置助手试排还会标明对应的 `edited_index`，方便修改原操作。图层检查使用含边距的包围框，可能包含透明部分。它只看采样画面，不判断画中画或移动主体是否被挡。

**字幕样式。** `get_project_composition` 返回 `subtitle_style`。可单独试排 `{"id":12,"revision":"当前版本","subtitle_style":{"font_size":72,"font_color":"#FFFFFF","outline_color":"#141824","outline_width":5,"bold":true,"alignment":2,"margin_v":80}}`，也可与 `edits` 一起提交。字号、描边、阴影和边距用 1920×1080 脚本单位；`alignment` 按数字键盘九宫格定位，2 为下中，8 为上中。只传要改的字段，不要回传只读的 `source`、`font_alpha`、`outline_alpha` 或原始 ASS。样式作用于全片对白，不改花字。纯样式修改的 `edited_ids` 为空。

**复核对白。** `quality_checks.editorial.cut_dialogue` 按剪后顺序给出前 12 个实际切点的工程 `frame` 和两侧最近的可见字幕 `before`、`after`（每句最多 80 字符）。不跨其他切点或超过 4 秒的空档，单纯分割连续镜头不算切点。`null` 表示该侧没有邻近字幕，不代表静音。结合原文判断是否漏掉前提、把不同问题和回答拼在一起。试排和保存均可核对。

**审片。** 保存后检查 `quality_checks.editorial` 的切点数、连续镜头长度、文字可读性和 `review_pacing` 提示。`preview_project_frames` 只传 `{"id":12}` 自动抽取切点前后、画面叠加和同屏时刻，按 `sheets` 的行优先顺序核对。检查 `coverage`，用 `page` 请求 `next_page` 直到为 null；版本变化要从头检查。需要细看时改传 `{"id":12,"frames":[0,60,120]}`，按顺序返回 1–5 张长边至多 960 像素的 JPEG。两种模式只看已保存的工程，含字幕、花字、贴纸和画中画，不含滚动弹幕和音频；抽样不等于连续播放或听音，详见 `warnings`。

**长镜头复核。** 自动审片的 `coverage.pacing_frames` 列出首页用空位补取的工程帧。优先补主轨内最大的采样间隔，间隔超过 8 秒才补，每次最多补 8 帧。不会挤掉切点、叠层或动效采样。这些不是建议删掉的位置，也不能推断帧间没有动作。

**切入暗场。** 切点起半秒内采到中心近黑的主轨画面时，`layout_review.dark_cut_windows` 会给出最多三组 `window` 参数。逐个传回 `preview_project_frames` 核对是闪黑、持续等待还是有意停顿。建议窗口不是实测黑场时长，工具不会自动删除任何画面或对白。

**短时动作抽样。** `preview_project_frames` 传 `{"id":12,"window":{"from_frame":120,"duration_frames":60,"max_frames":12}}`，与 `frames`、`page` 互斥。窗口从 2 帧到约 4 秒，首末必采，最多 24 格，返回一张静音拼图。`window.sample_seconds` 对应各格的工程秒数；`change_hint` 只衡量相邻缩略图的整体亮度变化，会受绘制文字、转场影响，不能代替目标跟踪。

`edit_project_composition` 除了单独修改字幕样式或图文版式，每次接受 1–100 项 `edits`。例如切片为 30 fps 时，以下请求在第 1 秒加上持续 2 秒的标题，并从片头播放 3 秒配乐，首尾各淡入、淡出半秒：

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

**先预览，再应用封面。** 例如，给草稿 `12` 选用素材 `34` 第 `8.5` 秒的画面，调用 `design_upload_cover`：

```json
{ "id": 12, "material_id": 34, "timestamp": 8.5, "title": "最后一秒反超", "style": "tag-red", "x": 0.5, "y": 0.78 }
```

`material_id` 是素材库中的视频 ID，`timestamp` 从素材开头算起，不是录播或切片时间。可先用 `extract_video_frames` 挑选画面。`title` 只改封面文字，默认使用草稿标题（1 至 256 个字符）；`style` 默认 `yellow`，可选样式见工具参数。`x`、`y` 是文字中心距左侧、顶部的比例（0 至 1），会自动调整以适配两种比例。

也可以用 `design_upload_cover_ai` 让已配置的视觉模型选帧和排版。**这会把整段素材中抽取的候选帧和封面标题发送给可能位于远端的模型服务**，不限于切片保留的片段。必须先征得用户明确同意，再传入 `id`、`material_id`、`allow_remote: true` 和可选的 `title`。模型建议失败时，检查返回的 `warning`，此时预览使用默认画面和排版。

两种预览都不修改草稿，依次返回 16:9、4:3 两张 JPEG 图片和 `design_id`，无需回传图片、路径或工程。用户确认后调用 `apply_upload_cover`，只传原草稿的 `id` 和选中的 `design_id`，即可替换两张封面及可继续编辑的封面工程。服务仅保留最近 8 个设计，编号有效期 15 分钟且只能使用一次；草稿有新修改、编号失效或应用失败时，请重新预览并确认。只读模式仅支持本地预览。

`get_video_cover` 会读取输出目录内的封面文件，或解码数据库中遗留的 Base64 图片 data URL，返回图片内容块，并附带视频 ID 和封面文件名（内嵌封面为 `null`）。支持 JPEG、PNG、GIF 和 WebP，MIME 类型按图片内容判断；没有封面、文件无法读取或格式不支持时返回工具错误。

`extract_video_frames` 在桌面模式和 headless 模式均可使用，返回 JPEG 图片内容块和对应时间戳。运行环境需要具备匹配的原生媒体运行库，并能读取素材视频文件；只读 headless 模式也可使用此工具。

以下工具依赖现有桌面视频处理模块，仅桌面模式提供；headless 模式不会显示这些工具。

| 操作 | 工具 |
| --- | --- |
| 读取视频或录播的媒体元数据 | `get_video_metadata`、`get_archive_metadata` |
| 合并素材 | `merge_videos` |
| 提取视频音频 | `extract_video_audio` |

具体工具、参数和说明由 MCP 的工具列表提供。媒体处理通过剪辑、合并、提取帧和提取音频等结构化操作调用；任意参数接口 `generic_ffmpeg_command` 已从 Tauri、HTTP API 和内置助手移除。MCP Server 也不提供任意 FFmpeg 命令执行、打开桌面窗口或发布投稿的工具。

启用服务后，同机外部 Agent 可以访问 BSR 中的内容，并执行工具列表中的修改和删除操作。这些调用由外部 MCP 客户端负责向用户确认，独立于内置助手的对话授权。只读 headless 模式仅提供查询工具，并在服务端拒绝修改操作。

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
