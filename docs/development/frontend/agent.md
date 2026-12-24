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

`agent/tool_plan.rs` 根据当前请求中成功的操作加载 `agent/skills/` 下的选材、精剪、审片说明，选材和精剪时还会按风格加载整活或叙事示例。只追加静态说明，不把素材、用户偏好文本或工具参数提升为系统指令。`generate_materials` 新建工程时可附 `storyboard`，如 `[{"at":12.5,"purpose":"铺垫：首次尝试"}]`。最多 12 项，`at` 必须落在本次选区内（录播秒）。分镜是工具记录里的计划，显示在助手侧栏，不作为台词写入工程，也不参与媒体处理或授权。

只要方案时用普通消息说明选区和思路。用户回复 `ok` 或调整方向时，沿用对话、录播标识和写入回执；后端不匹配确认词、不锁定原选区、不重放历史操作。已产出工程时以回执为准，已提交的任务按原 ID 查询。

`recorder_manager/danmu_cache.rs` 让候选查询和后台切片共享同场弹幕，最多保留 32 MiB 的解析结果。`agent/archive.rs` 的 `draftId` 仅用于下一条消息复用缓存，限同一模型和连接，最多保留最近一次快照 20 分钟；与模型历史的 `continuationId` 分开，不影响可用工具或授权。续办和剪辑前核对存储、日志版本、录播起点和广告跳过区间，无法验证就重新读取。缓存不持有存储租约，外部 MCP 不共享。

助手设置里的「剪辑风格」默认是高光精剪，也可选择原味切片、整活剪辑、叙事混剪或自定义。偏好保存在当前浏览器或 WebView 的本地存储；`clipStyle` 只接受枚举值。启用自定义时，偏好随每次请求放在最近的用户消息末尾，不写入系统提示或原始消息。本次明确的剪辑要求优先。

同一设置页的「图文版式」默认自动选版，或可指定新工程优先使用的模板。`graphicTemplate` 只从内置版式表中查找，未知值按自动处理。它是剪辑偏好，不会直接写入当前工程，也不会让原味切片自动加包装。手动设置工程版式请用切片编辑器「文字 → 图文版式」。

例如「从昨晚的录播里剪一条约 45 秒的通关高光，建新工程，不投稿」。先用 `find_clip_candidates` 按字幕找候选，主题词只匹配台词。相邻命中最多间隔 4 秒，首尾最多各留 0.6 秒且不越过其他字幕。候选不等于已通过语义审查，仍需模型逐句判断。用 `generate_materials` 的 `create_project: true, merge: false, align_project: true` 创建切片，按实际素材时间校正关键帧偏移并带入已有录播字幕。

`agent/candidates.rs` 比较候选对白时忽略标点、空格和大小写，优先展示尚未出现的台词。主题检索只比较命中句；无主题时给不同时段留出候选位。主题候选的 `before`、`after` 只供核对；`include_context` 按原锚点和相邻 SRT 原句复查，不参与召回和排序，不会把回答变成全场关键词。补选后 `anchor` 仍是首个命中句，`range` 和 `subtitles` 才是可剪内容。系统能核实原句和时间，是否在回答同一个问题仍由模型判断。

助手按平台、房间、场次记录本次请求返回的候选时间范围和句子角色。`generate_materials` 和 `clip_range` 逐段核对同场候选、完整命中句和重叠。首尾只允许命中句或明确补选的相邻句；不能单剪上下文，或把两次命中之间的过渡句裁成新首尾。校验失败返回 `started:false, subtitle_evidence_required:true`，不提交任务。主题查询失败后不能沿用旧候选，也不能用无关键词检索覆盖主题限制。弹幕缓存不能证明选段有效，也不影响新请求按指定时间直接裁切。外部 MCP 的手动裁切不依赖助手会话状态。

助手新建工程时不启动素材级自动转写，不修改全局设置。`prepare_rough_subtitles` 先复用工程字幕和本地素材 SRT。没有可见字幕或仍有离线草稿时，内置助手按配置选择本地 Whisper 或申请云端转写。`offline_only: true` 只走离线流程。外部 MCP 的同名工具仍然只在本机处理。

云端计划按主轨素材 ID 去重，不转写已有 SRT 的素材。按**完整文件**探测音轨和时长，单个最多 180 秒、整批最多 300 秒，超限项列入 `skipped_material_ids`。`transcribe_project_materials` 是后端产生的待确认卡，不是 MCP 或模型工具。确认时重新计算工程、素材文件、服务和时长，范围已变化则拒绝。用户可同意、仅用离线识别或拒绝；只有同意才提交后台转写。PowerLive 沿用房间和全局热词。成功的 SRT 不覆盖其他来源已写入的文件；工程只在整批成功后按原版本更新，失败后已有 SRT 可复用。任务只记录 ID 和计数，不存字幕正文。

离线识别优先使用配置的 whisper.cpp 文件（CPU 模式），不可用时尝试配置目录 `models/whisper-small/sherpa-onnx-whisper-small` 中校验匹配的标准或 int8 模型，不自动下载。最多 32 个片段，每段识别不超过 180 秒，含入出点两侧余量共不超过 300 秒。局部增益和左右声道检测只作用于识别副本。`covered_clips` 表示有至少一条可见字幕，不代表整段识别成功；用 `segments[].captioned_seconds`、`clip_seconds` 和审片的最长无字幕时长核实。

新增的本地字幕带 `local_asr` 标记，切分和重放保留，手动改写文字、时间或锚点时移除。旧工程不反推来源。模型通过字幕和画面判断内容；有字幕不等于已试听。没有字幕也可操作时间轴。助手裁剪仍保护已有字幕的语句边界。

选材时可用 `inspect_archive_range` 查看录播画面。为限制重复下载，每次助手请求最多 3 次（含并行调用），之后用 `extract_video_frames` 在本地素材上细看。精剪时，`analyze_material_rhythm` 分析原声强弱、停顿和弹幕，`cut_project_ranges` 按原工程帧保留、删除、重排或重复区间。`keep` 和 `remove` 可显式传 `snap_dialogue:true` 吸附到完整语句，核对 `applied_ranges` 后保存。助手直接修剪或替换主轨也会检查对白截断。`edit_project_composition` 同批更新片段后的图层按**新**主轨定位，可以用顶层 `subtitle_style` 调整工程字幕，用 `zoom` 的 `ease_in_frames` / `ease_out_frames` 控制推近和拉回。

`preview_project_frames` 默认看已保存的工程。内置助手可传本轮试排返回的 `preview_id` 看未保存的合成帧。每次请求仅暂存最近一版，最多 4 MiB、5 分钟有效；检查工程 ID、基础版本和试排帧率，失效时直接报错。试排画面返回 `base_revision` 而非 `revision`，不能用于 `highlight_danmu` 的已保存画面校准。两者都不能核对声音或滚动弹幕。抽帧会进入当前模型上下文，需要支持视觉的模型。本轮新建工程后，连续完成 3 次素材抽帧或 3 次指定帧细查会暂停对应操作，自动分页仍可用。成功试排或保存按帧编辑后重新开放。只做审片的独立请求不受此限制。

`quality_checks` 分开给出可见字幕覆盖的区间并集 `captioned_seconds`、最长无字幕时长、被裁断字幕、缺少原声的片段和主轨外尾帧。`editorial` 的节奏复核看连续镜头（单镜头 15 秒起，或任何连续段达到 20 秒），不因叠加文字、贴纸或连续分割而缩短。另有花字可读性提示及 `long_punch_ins`（超过 4 秒的疑似主轨同步放大层，最多 5 条）。这些是复核线索，不是听感或质量评分。

`agent/editing.rs` 从已有的工程读取、保存和抽帧结果提取检查数据给侧栏。字幕边界不足一帧的对齐误差不算截断。后端不额外发起审片、修正或第二轮模型请求，不用固定报告替换模型正文。

`agent/media/context.rs` 仅在发送模型请求前压缩历史工具数据：看过的工具图片保留元数据，过期的大型工程快照和弹幕结果保留摘要与重读入口。最新批次、用户附件、粗剪字幕和授权回执不按旧图片处理。不改对话原文或模型续办缓存。

仅内置助手可在 `edit_project_composition` 中传本轮最新的同工具 `preview_id`、`id`、原始 `revision` 和 `dry_run:false` 确认同一套操作。要先替换其中几项，使用 `dry_run:true`、`replace_indices:[2]` 和 `edits:[完整的第 3 项]`；只替换原下标，不插入或删除，其他项与样式不变。外部 MCP 没有这两个参数。服务端从已执行的本轮调用中恢复参数，并重新执行普通校验与原子写入，不直接写入缓存时间轴，不信任聊天历史。生成的图层 ID 仍以保存回执为准。

### 节拍、构图与声音

录播解释镜头由 `edit_project_composition.explain` 编译为普通轨道。`composition/explain.rs` 将图文编译器的分镜时钟映射到目标工程帧率和各段素材入点，按字幕预留区等比排版。`frame_ref` 和审片共用 `Timeline::main_picture`，只保存解析后的静音视频定格。`MotionDock` 由编辑和审片共用；`motion_docks` 只给建议，不写时间轴。

录播离线验收：从 `src-tauri` 设置 `BSR_TRIAL_MP4` 指向至少 12 秒、带同名 SRT 的本地测试副本（前 5 秒或截取的后段需有可见字幕），`BSR_TRIAL_OUT` 指向新目录，运行 `cargo test --no-default-features --features headless recording_director_benchmark -- --ignored --nocapture`。四个用例在同一素材上独立试排和保存，比较进入、中段、切点和返回帧。设置 `BSR_TRIAL_EXPORT=1` 时还会导出未加图解的对照剪辑，比较四份成片解码后的双声道样本。检查 `report.json` 的 `control.non_silent`，不要把静音对照当作有声证据。素材副本、图片、报告与导出文件仅留本地。

`graphic-templates.json` 是工程编辑器、素材构图推荐和 `edit_project_composition` 的共用版式表。`graphic_template` 保存在工程、`graphic_role` 保存在有角色的图层，渲染仍读已落位的普通元素，升级版式不会改变旧成片。片头用 `title` 和 `kicker`，正文用 `heading` 和 `note`，装饰贴纸用 `sticker`。手调位置、样式等将该图层转为自由排版，切换版式只重排仍有角色的图层。模板文字仍参与遮挡检查，但不建议单独换位置。内置助手可沿用最近的包装试排，以原 `id`、`revision`、`preview_id` 和 `dry_run:true` 加新的 `graphic_template` 比较整套布局，确认时仍只传基础参数与 `dry_run:false`。

`card` 同时占用三个正文位置。标题、说明和图标共用一个文字图层的锚点、变换和动效；`element.card` 持久化子内容和强调色，解除角色不拆卡。`cover-elements.ts::layoutCard` 和原生 `cover/card.rs` 分别用 Canvas 和 Skia 实测字体，图标只接受 `card-icons.json` 内置路径。`graphic-library.ts` 将用户主动命名的外观白名单保存在本机，不把本机库加入模型上下文。

图文工程只通过助手和 MCP 的 `create_project` 工具传入 `story` 创建，切片页不提供独立入口。`handlers/project/graphic_story.rs` 读取 `graphic-stories.json`，在阻塞线程用 Skia 测量文字，按目标画幅解析为普通主轨和图文轨道；不保存另一套播放器或分镜状态。`canvas.rs` 生成可复用、无音轨的 30 fps H.264 素材供现有预览时钟使用。底片物理宽高是输出的三分之一，渲染设为固定画幅，文字按目标尺寸合成。`skills/graphic-story.md` 替代该项目的录播选材与精剪指引。

非原味的组装阶段额外读取 `skills/motion.md`。`preview_project_frames.window` 复用同一草稿槽与图像通道，和 `frames` 共同计入每版三次细查；只抽样画面，不传音视频。`change_hint` 在原生合成后、JPEG 编码前逐格比较，不代表画面主体的速度。

`plan_graphic_story` 在 `editing` 工具组，复用 `graphic_story::compile_timeline` 与图文审片的 `story::flags`，只生成内存中的时间轴和中点拼图。连续分镜按 `continue_motion` 分组，每个文字槽取整段最大高度，插画与计数器各自只生成一条跨段图层。`skills/review.md` 指导模型对照原稿、试排和保存版，不根据告警直接写回。图文离线回归见仓库内 `src-tauri/tests/graphic-bench/README.md`。

`motion:` 表示按工程帧求值的内置图层，不是文件。每个可见帧按「当前帧 − 未裁头时的起始帧」求秒数，再减 `delay`、除以 `seconds` 并限制到 0–1。时间轴预览使用 `motion.ts`；原生审片与导出共用 `cover/motion.rs`。导出用 `RawVideoInput::pull` 在媒体 worker 上按需绘制独立 BGRA 画面，不能把它当作静态 PNG 传给后端。缓存键包含求值参数、片段相位与可见范围；更改绘制效果时需更新渲染版本。永久裁剪和拆分把移除的时间折入 `delay`，非破坏性主轨裁头只使用 `skip`。

`inspect_material_story` 从本地 SRT 和弹幕侧文件提取有界的素材时间索引，一次最多 24 个分段、12 张缩略图。`material_story.rs` 不解码媒体；`review_frames/storyboard.rs` 用项目本地解码路径补上图片，失败仍保留索引。`review_frames/composition.rs` 比较不同素材秒的 24×14 对比度网格，报告固定边缘细节和候选标题位置，不做身份识别。审片复用已解码的主轨画面，按实际图层边界和原生字幕遮罩提醒冲突。侧栏点击提示可跳转工程帧。试排结果不是同步证据。

`from_subtitle` 在同一批主轨编辑之后，按可见字幕的起止帧和非负延迟解析为普通定时项目。`from_edit` 使用同一帧网格，按本批更早的明确定位操作同步其他图层和声音。两者均不会给工程增加跨条目的持久引用。`quality_checks.editorial.early_text_matches` 只提示文字重复，不判断语义：检查前 100 个可见花字，比较附近 8 秒内前后各至多 16 句，忽略刚说过的词和不超过 0.4 秒的提前量，最多给 5 个示例。

`zoom.keep_visible` 是源画面归一化保护框。先限制最大倍率，再把中心约束到能完整显示保护框的位置。起点和峰值间的大小与位置使用相同进度插值，因此中间帧也保留该区域。`quality_checks.zoom_crops` 最多给 20 个静音、同步、未旋转的疑似推镜示例，按实际可见峰值报告，不把裁边量误当保护框。手动调整之后须重新核对。

花字与贴纸的 `animation` 保存在时间轴叠加项上，不写进封面元素。`ArtworkMotion::pose` 和 `artworkPoseAt` 按同一帧网格计算进度，入场约 0.20 秒、退场约 0.13 秒，中间至少一帧完全可见，只有一两帧的图层保持静态。编辑器中选中文字或贴纸即可切换动效。原生审片采样完全显现的画面，导出用单张 PNG 和原始起止帧生成动画，跨编码段不重新入场。

`analyze_material_rhythm` 复用 16 kHz 双声道解码，完整读取后才提供峰值和 RMS。`audio_cuts` 比较硬切两侧各 200 ms；不跨过未读片段，不把连续分割当成硬切，峰值建议只降不升。测量不包含音频轨、画中画和最终编码。

`callout` 写入普通内置贴纸。`duck_db` 则保存在音频项上，默认关闭。前端 `dialogueSpans` 和后端 `Timeline::dialogue` 依据有效字幕及原声音轨合并对白，提前 150 ms 压低、结束后 450 ms 恢复；Web Audio 和原生导出都以单独的线性增益包络与原音量、淡入淡出相乘。测试 `native_dialogue_ducking_survives_segment_cuts_and_fades` 用真实导出的 RMS 验证跨段衰减。

`review_export_audio` 仅读取本次运行里已成功的托管导出，按 48 kHz 逐声道测量编码后音频，最长 20 分钟。`AgentExport` 仅从成功回执的工程号、任务 UUID 构造 `/cache/exports/…` 入口，不接受模型提供的地址。展开后才加载视频；点击风险时间码从前 1.5 秒定位，手动播放。`mix` 只保留数值摘要，任务号匹配才关联到播放器。历史缓存失效不会自动再次导出。

### 录播选段回归

在 `src-tauri` 下运行 `cargo test --no-default-features --features headless agent::`。默认测试在临时库中验证缺字幕、仅弹幕命中、选区越界以及有字幕的实际剪辑流程，不需要私有录播或模型密钥。自动审片首页用空位在超过 8 秒的采样空档中补至多 8 帧（`coverage.pacing_frames`）。抽样不能替代播放；人工验收时逐段核对主题、对白及原声切口，不以时长达标或特效数量评判质量。

### 等待与工具范围

`agent/background.rs` 在 Rust 侧跟踪已提交的后台任务，约每 3 秒在同一 `tool` 帧 ID 上更新 `progress`，成功后直接返回产物。确认后续办只查询原任务，不重新提交。`get_task` 未指定等待时仍为即时查询；助手传正数时会在 Rust 中等待，每个任务最多 15 分钟。超时不取消任务，交付任务 ID 以便续查。外部 MCP 的单次等待上限仍为 30 秒。

模型最初看到常用查询、`load_tool_group`，以及可写模式的 `generate_materials` 和 `create_project`。检查候选、素材或工程后自动提供剪辑工具，查询投稿后提供投稿工具；也可直接加载 `editing`、`publishing`、`library`。按组加载只控制发送的工具定义，不代替权限校验。一次请求通常最多 24 轮，本轮取得新工程的创建回执后最多 32 轮，其中第 29–31 轮只提供核对时间轴、抽帧、按需导出和查询任务的工具。最后一轮不提供工具，留给模型交付结果。模型返回空正文且没有待审批操作，或 DeepSeek 把工具协议当作正文返回时，按失败处理并保留已执行回执，不解析执行正文。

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
