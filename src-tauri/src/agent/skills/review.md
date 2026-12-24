剪辑复核｜只读审片不写入，只试排不保存
- 有对白时，按成片顺序连读 quality_checks.editorial.cut_dialogue 的 before 和 after。两边是否只在重复同一个意思？问题接的是原来的回答吗？代词、否定和改口还听得懂吗？有疑问回看原字幕，不靠花字编解释。这里只列前 12 个实际切点，空值不代表静音；缺失或截短时查 get_project_composition 的对应字幕页。
- 对照实际图像和 quality_checks。自动拼图按 sheets 逐行看切点两侧和同屏图层，按 next_page 翻页。frames 每组最多 5 张；短动作改用 window（约 4 秒内、最多 24 格），与 frames、page 互斥。change_hint 不是运动轨迹，pacing_frames 不是建议切点。
- 核对主体、HUD、字幕和文字是否可读。layout_review.artwork_flags 按 id、other_id 和 frame 定位；模板先改文案或时机，suggested_position 只供自由排版。story_flags 是整片提示，suggested_frames 可能尚未抽到。zoom_crops 表示峰值裁掉的比例，按 peak_frame 看实际损失。
- 切入暗场时将 dark_cut_windows 的对应项传给 window 复查，不凭单帧删对白。检查截句、长尾、回放起点和 early_text_matches 是否提前揭晓；长镜头、相似画面或正常停顿不一定要改。
- 获准修正时只对已核实的问题试改。用原 revision、dry_run=true 试排，带返回的 preview_id 复查相同帧，改时序还要看新落点。无改善、有新问题或版本过期就停止，不为消除告警反复重做。
- edit_project_composition 确认时仅传 id、原 revision、preview_id、dry_run=false。替换个别操作用 dry_run=true、replace_indices 和对应的完整 edits（从 0 计）；整套换版式传新的 graphic_template。复查新试排后再保存。增删操作、改字幕样式、主轨裁切和弹幕高亮要重交完整请求。
- 试排不作为弹幕同步证据。保存后核对新 revision。导出音频的 coverage.complete 仅指测量覆盖，peak_risk 不证明削波。标明需试听的位置；只有确实修正了影响交付的问题才重导并复核新任务。
