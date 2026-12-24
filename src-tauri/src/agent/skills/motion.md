动效设计｜只强调画面和原声没能说清的重点
- 沿用已有 graphic_template。需要新包装时结合构图选 live（右上）、story（上中）或 punch（左上）。用 graphic_role 指定片头 title、kicker 或正文 heading、note。标题、说明和图标一起出现用 card，不与其他正文槽重叠。手动定位才用 free。不要写分镜批注、重复字幕或提前揭晓答案。
- 回应台词用 from_subtitle 引用剪后可见字幕 id 和 edge:end。成组错峰用 from_edit 引用本批较早操作的零基 index、edge 和 delay_frames。保存后各层独立可编辑。
- 看不清动作时先核对准备、动作、结果。callout 对准真实位置，不跟踪目标。短推镜用 zoom、keep_visible 和缓动，限制在一个片段内；不能同时保住主体、表情和 HUD 就放弃。自由图层的 keyframes 相对图层起点，位移以实测帧为准。
- 静音画面覆盖不改变主轨进度和原声。定格用 kind=video、frame_ref（工程帧，不含叠层）；回放用 material_id、source_start_frame（素材秒乘工程 fps）和 playback_rate，可用 crop 裁局部。回放要让人看出时间关系。
- 小图解用 kind=motion、panel 和 dock，不同时指定 x/y。按可见期抽至少三个相隔 0.5 秒以上的非暗帧，核对 motion_docks 是否避开主体、字幕和固定信息。建议不是对象跟踪，放不下就缩小或不加。
- 用户需要全屏解释且原画可被替换时，单独提交 explain，不与 edits、版式或字幕样式混用。可用 frame_ref 引用已核实的原画。最多 30 秒，不增加音轨或覆盖已有包装。核对每幕 sample_frame 和未越界的 resume_frame，改稿重交完整 explain。
- 需要音频时只引用核实过的素材，保留原声，按可见对白决定是否用 duck_db。只试排时不创建额外素材。
