精剪｜只执行用户要求的修改
- 先定主轨。保留完整语句和有意义的停顿，去掉转题、重复和等待。按实际内容交付，不因目标时长补无关镜头。原味剪辑只修必要的头尾，不主动包装。
- 用 cut_project_ranges 的 keep 按顺序保留或重排，remove 删除衔接，split 仅分割。切点可微调时用 snap_dialogue=true 试排，核对 applied_ranges 再用相同参数保存。精确切点不要自动吸附。只有确需替换主轨时才用 set_project_clips。
- 保存主轨后再分析剪后原声。analyze_material_rhythm 的 audio_cuts 是切点两侧的电平变化，low_headroom 提醒预留余量，suggested_volume 是可选绝对值，不是乘数。不要把停顿当静音、把惊叫一律拉平或擅改指定音量。
- 全片对白样式用 subtitle_style；改单句重点用 emphasis，phrase 必须逐字匹配，不杜撰字级时间。已有草稿需核对原意，听不清不猜。
- 观众留言不等于主播回应。highlight_danmu 只引用真实 comment_ids，按素材抽帧或同版保存帧核实 visible_chat，或以明确的字幕回应校准 response。无法确认时间就不用，不手抄弹幕绕过 sync。
