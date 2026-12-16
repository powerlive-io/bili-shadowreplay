const labels: Record<string, string> = {
  get_recorder_list: "查看录制房间", get_recorder_info: "读取房间信息",
  get_archives: "查找录播", get_archive: "读取录播", get_recent_record: "查找最近录播",
  design_upload_cover: "预览草稿封面", design_upload_cover_ai: "AI 设计草稿封面", apply_upload_cover: "应用草稿封面",
  get_recent_record_all: "查找最近录播", get_archive_subtitle: "读取字幕",
  get_danmu_record: "读取弹幕", analyze_danmu_highlights: "分析弹幕高光",
  search_danmu_keywords: "检索弹幕关键词", get_videos: "查找素材",
  get_all_videos: "查找素材", get_video: "读取素材", get_projects: "查找切片工程", clip_range: "生成素材",
  delete_archive: "删除录播", delete_archives: "批量删除录播", generate_archive_subtitle: "生成录播字幕",
  get_accounts: "查看账户", remove_account: "移除账户", add_recorder: "添加录制房间", remove_recorder: "移除录制房间",
  get_background_tasks: "查看后台任务", delete_background_task: "删除任务记录",
  get_video_cover: "读取素材封面", delete_video: "删除素材", get_video_typelist: "读取投稿分区",
  get_video_subtitle: "读取素材字幕", generate_video_subtitle: "生成素材字幕", encode_video_subtitle: "压制素材字幕",
  post_video_to_bilibili: "投稿到 B 站", open_clip: "打开素材预览", list_folder: "查看文件夹",
  extract_video_frames: "提取画面", get_video_metadata: "读取素材信息", merge_videos: "合并素材",
  extract_video_audio: "提取音频", get_archive_metadata: "读取录播信息",
};
export function toolLabel(name: string) {
  return Object.prototype.hasOwnProperty.call(labels, name) ? labels[name] : name;
}
