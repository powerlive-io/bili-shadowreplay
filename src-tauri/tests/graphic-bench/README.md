# 图文导演：五题离线创作基准

评测一次 `create_project` 交付能否生成符合题意的可编辑短片。测试默认忽略，**不调用模型**，不读取已有工程或录播库。每题用独立的临时空库、内置图文组件和静音底片，经实际创建、保存、抽帧流程重放。参考稿是可运行的例子，不是唯一正确的分镜，也不代表模型成绩。

## 输入

- `prompts.json`：通用 `instruction` 和五条中文题目。盲测时把通用指令、**一道**题和同一版本的 `create_project` 工具说明（含 `continue_motion`）交给创作者。每题独立作答，答题前不看本目录的参考稿、评分细则或其他答卷。
- `reference/{science,profile,game,data,product}.json`：五份完整参数。盲测时另建一个目录，用同名的五个普通 JSON 文件保存原始答卷，不修补、不套 `arguments` 外壳、不加代码围栏。只接受 `material_ids: []`、非空 `title` 和 `story`；不允许 `audio`、`brand.font`、`brand.logo_sticker_id`。不需要外部文件或服务。
- `criteria.json`：画幅、总秒数、幕数和逐题人工审看要点。先封存答卷再看。对比不同批次时保留版本、工具说明、创作条件和原始文件，固定机器、字体、导出选项，不把重复尝试后的最好结果当作首次回答。

## 运行

需具备项目的 headless 构建和本地渲染环境（含中文字体）。从仓库根目录执行，`BSR_TRIAL_OUT` 必须是**不存在**的目录，父目录须存在。以下两次运行使用不同输出路径：

```sh
cd src-tauri
runs=$(mktemp -d)
unset BSR_BENCH_INPUT BSR_TRIAL_EXPORT
BSR_TRIAL_OUT="$runs/reference" \
  cargo test --no-default-features --features headless graphic_director_benchmark -- --ignored --nocapture

# 换成存有五份原始答卷的目录；设 BSR_TRIAL_EXPORT=1 另存每题 MP4。
BSR_BENCH_INPUT=/absolute/path/to/responses BSR_TRIAL_OUT="$runs/blind" \
  cargo test --no-default-features --features headless graphic_director_benchmark -- --ignored --nocapture
```

仅**未设置** `BSR_BENCH_INPUT` 时读 `reference/`。空路径、缺文件、无效参数都不回退。单题出错后继续其他题，写完报告再失败；输出目录冲突、输入目录不存在等配置错误直接失败。

## 如何读证据

根目录的 `report.json` 按 `cases.<题名>` 列出题目、`expected`、实际画幅、各项 `checks` 和以下证据；无效答卷记录 `error`。各题子目录保留 `input.json`、`timeline.json`、`review.json`、从 0 编号的 `scene-N.jpg`，以及显式要求导出时的 `final.mp4`。

- `stats.seconds`、`cuts` 来自保存的时间轴，起点与时长以秒计，`midpoint_frame` 和 `sample_frames` 是从 0 开始的项目帧。校验静音、每幕时长、中点预览、审片时钟和请求的导出文件。画幅、总秒数、幕数与题目不符也会失败。
- `motion` 是保存后各运动图层的项目时钟，不等于可见区间。参考 `game` 前两幕各 5 秒，第一幕定义路线和计数器，第二幕仅给相同 `layout`、新文案、秒数和 `continue_motion: true`。30 fps 下从 0.5 秒（帧 15）出发，5 秒切幕（帧 150）到河道拐角，9.5 秒（帧 285）到侧门。检查切幕前后是否连贯，不能只看两张中点图。
- `stats.styles` 统计每题主题、逐幕布局、强调、计数器、续播和实际内置静态插画；路线、图表、序列按声明的图层计数（含嵌套，续播不重复计）。`render_ms` 为一次重放的本机耗时，含可选导出，不含创作时间。
- `stats.sampled_frames`、`dark_center_frames`、按问题分类的 `artwork_flags` 和 `warnings` 按审片批次累计，不跨批去重。`story_flags` 是全片层面的提示，只计一次。用 `review.json` 查原始帧和图层。深色底、透明边界和通用缩略图提示并非必然缺陷；未采到的帧也可能有问题。
- `aggregate` 列出总题数、完成重放并取得证据的题数、失败题名、各约束满足题数及上述统计之和。统计包含已渲染但未满足题目约束的答卷，不用参考稿补缺。参考稿合计 **17 幕、76 秒**。

最后对照 `expected.review`，逐条记录“满足 / 不满足 / 无法判断”及对应幕、帧或原文。尤其核对科普计算、人物原话、战术转折、数据基期和产品操作反馈。检查动态衔接时建议导出再看。通过测试不等于事实正确、版面美观或完成了自主审片；不以元素数量、告警数或耗时折算审美分。
