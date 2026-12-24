const labels: Record<string, string> = {
  load_tool_group: "加载相关工具",
  inspect_archive_range: "核对录播画面",
  get_recorder_list: "查看录制房间", get_recorder_info: "读取房间信息",
  get_project_composition: "查看切片时间轴", edit_project_composition: "按帧编辑切片",
  cut_project_ranges: "裁剪主轨", analyze_material_rhythm: "分析音频节奏和弹幕",
  highlight_danmu: "突出观众弹幕", preview_project_frames: "抽查合成画面",
  get_archives: "查找录播", get_archive: "读取录播", get_recent_record: "查找最近录播",
  design_upload_cover: "预览草稿封面", design_upload_cover_ai: "AI 设计草稿封面", apply_upload_cover: "应用草稿封面",
  get_recent_record_all: "查找最近录播", get_archive_subtitle: "读取字幕",
  get_danmu_record: "读取弹幕", analyze_danmu_highlights: "分析弹幕高光", find_clip_candidates: "筛选切片候选",
  search_danmu_keywords: "检索弹幕关键词", get_videos: "查找素材",
  get_all_videos: "查找素材", get_video: "读取素材", get_projects: "查找切片工程", clip_range: "生成素材",
  delete_archive: "删除录播", delete_archives: "批量删除录播", generate_archive_subtitle: "生成录播字幕",
  get_accounts: "查看账户", remove_account: "移除账户", add_recorder: "添加录制房间", remove_recorder: "移除录制房间",
  get_background_tasks: "查看后台任务", delete_background_task: "删除任务记录",
  get_recorder_status: "查看录制状态", set_recorder_enabled: "启停房间录制", set_recorder_audio_only: "设置仅录音频",
  get_recording_storage_backends: "查看录制存储", set_recorder_storage: "设置房间录制存储", get_library_stats: "查看录播库统计",
  get_archives_by_parent_id: "查找同场录播", generate_whole_clip: "生成完整录播素材",
  get_archive_summary_statuses: "查看录播总结状态", get_archive_summary: "读取录播总结",
  generate_archive_summary: "生成录播总结", delete_archive_summary: "删除录播总结",
  update_video_note: "修改素材备注", get_material_usage: "查看素材引用", get_material_danmu: "读取素材弹幕",
  get_audio_files: "查看音频库", prepare_sound_effect: "准备本地配乐或音效", rename_audio_file: "重命名音频", get_audio_usage: "查看音频引用", delete_audio_file: "删除音频",
  get_cover_stickers: "查看封面贴纸", list_recording_screenshots: "查看录播图库",
  get_recording_screenshot: "读取录播截图", save_recording_screenshot: "保存录播截图", delete_recording_screenshot: "删除录播截图",
  update_upload_render_settings: "修改投稿草稿压制参数", get_workflow_settings: "查看录制与生成设置",
  update_auto_generate: "设置自动生成完整录播", update_status_check_interval: "设置开播检查间隔",
  update_stream_ipv4_only: "设置直播流下载仅使用 IPv4",
  update_danmu_ass_options: "设置弹幕样式", update_subtitle_setting: "设置自动字幕", update_notify: "设置通知偏好",
  get_powerlive_hotwords: "查看 PowerLive 热词", update_powerlive_hotwords: "修改 PowerLive 热词",
  update_powerlive_sentence_max_length: "设置 PowerLive 字幕行长",
  get_video_cover: "读取素材封面", delete_video: "删除素材", get_video_typelist: "读取投稿分区",
  get_video_subtitle: "读取素材字幕", generate_video_subtitle: "生成素材字幕", encode_video_subtitle: "压制素材字幕",
  get_task: "查看任务进度", cancel_task: "取消任务", generate_materials: "按选区生成素材",
  get_project: "读取切片时间轴", create_project: "新建切片", set_project_clips: "替换切片主轨",
  import_project_subtitles: "导入素材字幕到切片",
  prepare_rough_subtitles: "补充切片字幕",
  transcribe_project_materials: "批量转写切片工程的短素材",
  update_project_info: "修改切片信息", update_project_output_settings: "修改切片导出设置",
  delete_project: "删除切片及导出文件", get_uploads: "查看投稿列表", get_upload: "查看投稿信息",
  create_upload_draft: "新建投稿草稿", update_upload_draft: "修改投稿草稿",
  update_upload_danmu: "修改投稿弹幕设置", delete_upload: "删除投稿记录及关联文件",
  extract_video_frames: "提取画面", get_video_metadata: "读取素材信息", merge_videos: "合并素材",
  extract_video_audio: "提取音频", get_archive_metadata: "读取录播信息",
  export_project: "导出切片",
  inspect_material_story: "浏览素材分段与画面布局",
  plan_graphic_story: "试排分镜与镜头节奏",
  review_export_audio: "检查成片混音",
};
export function toolLabel(name: string) {
  return Object.prototype.hasOwnProperty.call(labels, name) ? labels[name] : name;
}

export function subtitleImportLabel(receipt: Record<string, unknown>) {
  const { imported_cues, replaced_local_cues } = receipt;
  const imported = imported_cues ? `导入 ${imported_cues} 条素材字幕` : "没有新增字幕";
  return typeof replaced_local_cues === "number" && replaced_local_cues > 0
    ? `${imported} · 替换 ${replaced_local_cues} 条未修改的离线草稿`
    : imported;
}
