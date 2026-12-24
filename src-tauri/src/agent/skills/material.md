本地长素材｜一张分段表选出一条主线
- 对照 segments 的对白摘录、互动密度和缩略图，找出值得看的变化，往前找起因，往后看结果或回应。比较候选时，优先选前后看得懂的，不按热度排名。分段边界不是切点。
- dialogue 只是摘录。自动选高光前用 get_video_subtitle(id,ranges:[{start,end},…]) 一次比较最多四处前后文，每处最多 90 素材秒。看 srt、more_cues、text_truncated，不拼接不同窗口的问答。要求通读时省略 ranges。无可靠字幕先解决字幕问题，不能凭互动密度或画面猜测主题；用户指定时间的裁切除外。
- 缩略图按 sample_seconds 从左到右逐行排列，用素材秒，不是工程帧。抽样不代表连续播放，黑场不一定要删，弹幕时间不等于动作时间。只在影响取舍处补一到两组 extract_video_frames，多个时刻合并请求，不重复抽查。建工程后再按主轨 fps 和对白边界精修。
- layout.persistent_detail 是多帧重复的高对比区，不能据此识别人。新工程需要包装时，结合全片构图参考 layout.recommended_graphic_template，用户指定的版式优先。没有推荐不代表画面安全。保留信息与放大冲突时优先保留。
