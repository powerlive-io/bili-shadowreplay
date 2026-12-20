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
| 选段与弹幕 | 综合字幕和弹幕筛选切片候选、读取弹幕（可按时间段）、分析弹幕高峰、搜索关键词 | `find_clip_candidates`、`get_danmu_record`、`analyze_danmu_highlights`、`search_danmu_keywords` |
| 素材 | 查询列表、详情和封面，从录播生成素材，删除素材 | `get_videos`、`get_all_videos`、`get_video`、`get_video_cover`、`generate_materials`、`clip_range`、`delete_video` |
| 字幕 | 读取或生成录播及素材字幕、将字幕压制到素材 | `get_archive_subtitle`、`get_video_subtitle`、`generate_archive_subtitle`、`generate_video_subtitle`、`encode_video_subtitle` |
| 切片 | 查询、新建和删除切片，设置主轨片段，修改标题备注，设置弹幕压制和画质码率 | `get_projects`、`get_project`、`create_project`、`set_project_clips`、`update_project_info`、`update_project_output_settings`、`delete_project` |
| 切片时间轴 | 查看合成帧率、片段和各轨内容，准备粗剪字幕，按帧试排或保存局部修改 | `get_project_composition`、`prepare_rough_subtitles`、`import_project_subtitles`、`edit_project_composition` |
| 精剪和审片 | 查看音频节奏与弹幕、剪主轨、突出真实弹幕、抽查合成帧 | `analyze_material_rhythm`、`cut_project_ranges`、`highlight_danmu`、`preview_project_frames` |
| 投稿草稿 | 查询分区，查询投稿记录，创建和修改草稿，设置是否压制弹幕，删除记录 | `get_video_typelist`、`get_uploads`、`get_upload`、`create_upload_draft`、`update_upload_draft`、`update_upload_danmu`、`delete_upload` |
| 后台任务 | 查询任务列表或单个任务、取消任务、删除任务记录 | `get_background_tasks`、`get_task`、`cancel_task`、`delete_background_task` |

### 录制与素材库

| 范围 | 操作 | 工具 |
| --- | --- | --- |
| 录制偏好 | 查看房间状态、启停录制、设置仅录音频、查询和选择录制存储 | `get_recorder_status`、`set_recorder_enabled`、`set_recorder_audio_only`、`get_recording_storage_backends`、`set_recorder_storage` |
| 录播库 | 查看总大小（字节）、总时长（秒）和今日录制数，查找同场分段，生成整场素材 | `get_library_stats`、`get_archives_by_parent_id`、`generate_whole_clip` |
| 录播总结 | 查询状态、查看总结和高光、生成或删除单条总结 | `get_archive_summary_statuses`、`get_archive_summary`、`generate_archive_summary`、`delete_archive_summary` |
| 素材 | 修改备注、查询引用它的切片、读取素材弹幕 | `update_video_note`、`get_material_usage`、`get_material_danmu` |
| 音频库 | 查询音频、修改显示名、查看引用、删除未使用的音频 | `get_audio_files`、`rename_audio_file`、`get_audio_usage`、`delete_audio_file` |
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

`find_clip_candidates` 从已有录播字幕和弹幕中选出不重叠的候选区间 `range`，附带附近的台词和观众反应。传 `platform`、`room_id`、`live_id`，可选单段目标时长 `duration_seconds`（5–180，默认 45）、数量上限 `limit`（1–10，默认 5）和关键词 `keywords`（至少命中一个）。缺少一种数据时会利用另一种，不会自行生成字幕。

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

### 切片

`create_project` 为每个素材创建一个完整长度的片段，片段会自动带上素材已识别的字幕。`get_project` 返回解析后的时间轴：`clips` 依次首尾相接播放，`start`、`end` 是片段在素材内的入点和出点（秒）。

素材加入切片后才生成字幕时，等 `generate_video_subtitle` 成功，再调用 `import_project_subtitles`，例如 `{"id":12,"clip_id":"abc"}`。`id` 是已保存的切片 ID，`clip_id` 取自 `get_project_composition` 的 `clips[].id`，省略时处理全部主轨片段。工具只读取本地素材 SRT，按片段裁剪范围和播放位置自动对齐，不用手动换算帧号，不联网或重新转写。

结果中的 `imported_clips` 和 `imported_cues` 是本次新增字幕的片段数和字幕条数。默认跳过已有任何字幕（包括被裁剪隐藏的字幕）的片段，计入 `skipped_existing`。粗剪已有部分字幕、后续取得更完整的 SRT 时，可显式指定 `clip_id` 和 `fill_gaps: true`，只补与已有字幕不重叠的整句，不改已有文字或时间。没有可导入字幕的片段计入 `skipped_no_cues`，没有新增时不写入；遇到并发保存冲突时重新读取切片确认。

`set_project_clips` 按给定顺序替换整条主轨。传入已有片段的 `clip_id`（且素材相同）时保留该片段，锚定在它上面的字幕、文字、贴纸、画中画和音频随之保留；未传入的片段及锚定在其上的内容会被移除。新片段会自动带上素材已识别的字幕。切片正在编辑窗口中打开时不要调用，编辑窗口保存时会覆盖这次修改。

#### 按帧编辑时间轴

先用 `get_project_composition` 传入切片 `id`，读取已保存时间轴的版本 `revision`、导出帧率 `fps`、输出尺寸、主轨长度 `main_duration_frames` 和合成总长度 `duration_frames`。`clips` 按播放顺序列出片段，`items` 依次列出叠加轨（从下到上）、音频轨和字幕。用 `offset` 和 `limit` 翻页查看 `items`（每页默认 100 条，最多 200 条），总数见 `total_items`。被裁剪完全隐藏的内容标记为 `hidden: true`，仍可按 ID 编辑。

**补充切片字幕。** `prepare_rough_subtitles` 传入 `{"id":12}`，对已保存的短选区先复用工程字幕和素材 SRT，再尝试已安装的本地模型。此工具会写入工程，保留已有字幕，不改素材文件，不联网。核对 `visible_cues`、`missing_material_ids`、`limitations`，再用 `get_project_composition` 读取更新后的版本和工程帧号。识别结果是待校对的草稿，不是精确听写。内置助手和外部 MCP 客户端均按需调用；不要求先生成字幕才能调整时间轴。

**精剪主轨。** `analyze_material_rhythm` 传入 `{"id":12}`，按工程绝对帧返回原声强弱区间、持续低音量区间和带 `comment_id` 的真实弹幕。一次分析最多 32 段、20 分钟音频，可用 `clip_id` 限定，查看 `waveform` 和 `waveform_duration_frames` 确认覆盖范围。左右声道分别按当前片段的本底和较响部分判断，`audio_evidence` 提供两声道的 P10/P90 电平。字幕两端各留 200ms 保护区。`quiet_intervals[].review` 只列出值得复核的内侧区间；`audio_only` 没有双侧字幕依据，低音量不等于没人说话。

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

`edit_project_composition` 的 `add` 也支持 `{"kind":"zoom","scale":1.3,"focus_x":0.7,"focus_y":0.4}`，在同一主轨片段内创建静音同步放大的视频层；焦点按画面宽高比例指定，默认居中，后续用 `video` 编辑。

**审片。** 保存后检查 `quality_checks.editorial` 的切点数、连续镜头长度、文字可读性和 `review_pacing` 提示。`preview_project_frames` 只传 `{"id":12}` 自动抽取切点前后、画面叠加和同屏时刻，按 `sheets` 的行优先顺序核对。检查 `coverage`，用 `page` 请求 `next_page` 直到为 null；版本变化要从头检查。需要细看时改传 `{"id":12,"frames":[0,60,120]}`，按顺序返回 1–5 张长边至多 960 像素的 JPEG。两种模式只看已保存的工程，含字幕、花字、贴纸和画中画，不含滚动弹幕和音频；抽样不等于连续播放或听音，详见 `warnings`。

`edit_project_composition` 每次接受 1–100 项 `edits`。例如切片为 30 fps 时，以下请求在第 1 秒加上持续 2 秒的标题，并从片头播放 3 秒配乐，首尾各淡入、淡出半秒：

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
