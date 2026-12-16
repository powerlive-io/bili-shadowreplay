import {
  Bell,
  Bot,
  Captions,
  DiscAlbum,
  FileText,
  HardDrive,
  Network,
  Plug,
  SquareBottomDashedScissors,
  UserRound,
} from "lucide-svelte";

interface SettingsSection {
  title: string;
  icon: typeof FileText;
  /** By default the section is shown after the server configuration loads. */
  availability?: "always" | "web";
  options: { id: string; title: string; keywords: string[] }[];
}

/** Settings in page order. Option ids match `data-setting` anchors. */
export const settingsSections = {
  powerlive: {
    title: "PowerLive",
    icon: UserRound,
    availability: "always",
    options: [{ id: "powerlive", title: "PowerLive 账号", keywords: ["account", "credit"] }],
  },
  general: {
    title: "基础设置",
    icon: FileText,
    availability: "always",
    options: [
      { id: "theme", title: "外观主题", keywords: ["theme", "appearance", "dark", "light"] },
      { id: "launch-at-login", title: "开机自动启动", keywords: ["autostart", "startup", "launch"] },
      { id: "status-check-interval", title: "直播间状态检查间隔", keywords: ["interval", "status", "polling"] },
      { id: "webhook", title: "Webhook URL", keywords: ["webhook"] },
    ],
  },
  api: {
    title: "API 服务器配置",
    icon: FileText,
    availability: "web",
    options: [{ id: "api-endpoint", title: "API 服务器地址", keywords: ["api", "server", "endpoint"] }],
  },
  network: {
    title: "网络设置",
    icon: Network,
    options: [
      { id: "stream-ipv4-only", title: "直播流下载仅使用 IPv4", keywords: ["network", "IPv6", "CDN", "分片", "超时"] },
    ],
  },
  mcp: {
    title: "MCP Server",
    icon: Plug,
    options: [
      { id: "mcp-enabled", title: "启用 MCP Server", keywords: ["mcp", "agent"] },
      { id: "mcp-port", title: "MCP 端口", keywords: ["mcp", "port"] },
      { id: "mcp-url", title: "连接地址（Streamable HTTP）", keywords: ["mcp", "url", "config"] },
    ],
  },
  storage: {
    title: "存储设置",
    icon: HardDrive,
    options: [
      { id: "recording-storage", title: "录制存储", keywords: ["recording", "storage", "backend", "default", "path", "录播", "默认"] },
      { id: "output-path", title: "素材保存路径", keywords: ["output", "material", "path"] },
      { id: "log-folder", title: "日志文件夹", keywords: ["log", "logs"] },
    ],
  },
  notifications: {
    title: "通知设置",
    icon: Bell,
    options: [
      { id: "notify-live-start", title: "直播开始通知", keywords: ["notification", "live start"] },
      { id: "notify-live-end", title: "下播通知", keywords: ["notification", "live end"] },
      { id: "notify-clip", title: "素材生成通知", keywords: ["notification", "material"] },
      { id: "notify-post", title: "投稿完成通知", keywords: ["notification", "upload", "post"] },
    ],
  },
  llm: {
    title: "AI 模型",
    icon: Bot,
    options: [
      { id: "llm-provider", title: "模型提供商", keywords: ["llm", "provider", "glm", "智谱", "kimi", "deepseek", "openrouter", "openai", "ollama", "自定义"] },
      { id: "llm-endpoint", title: "API Endpoint", keywords: ["llm", "endpoint"] },
      { id: "llm-api-key", title: "API Key", keywords: ["llm", "key", "token"] },
      { id: "llm-model", title: "模型名称", keywords: ["llm", "model"] },
    ],
  },
  subtitles: {
    title: "字幕生成",
    icon: Captions,
    options: [
      { id: "auto-subtitle", title: "自动生成字幕", keywords: ["subtitle", "auto"] },
      { id: "subtitle-generator", title: "字幕服务提供商", keywords: ["字幕生成器类型", "subtitle", "provider", "generator", "whisper", "PowerLive", "MOSS", "腾讯云"] },
      { id: "transcribe-credentials", title: "云转写凭据", keywords: ["字幕", "MOSS", "腾讯云", "API Key"] },
      { id: "powerlive-hotwords", title: "PowerLive 全局词库", keywords: ["powerlive", "hotword", "subtitle", "热词"] },
      { id: "powerlive-sentence-length", title: "每条字幕最多字数", keywords: ["powerlive", "sentence", "length"] },
      { id: "whisper-model", title: "Whisper 模型路径", keywords: ["whisper", "model"] },
      { id: "whisper-endpoint", title: "OpenAI API 端点", keywords: ["whisper", "endpoint"] },
      { id: "whisper-api-key", title: "OpenAI API 密钥", keywords: ["whisper", "key"] },
      { id: "whisper-prompt", title: "Whisper 提示词", keywords: ["whisper", "prompt"] },
      { id: "whisper-language", title: "Whisper 语言", keywords: ["whisper", "language"] },
    ],
  },
  "clip-naming": {
    title: "素材文件名格式",
    icon: DiscAlbum,
    options: [{ id: "clip-name-format", title: "文件名格式", keywords: ["material", "filename", "format"] }],
  },
  danmu: {
    title: "弹幕样式",
    icon: Captions,
    options: [
      { id: "danmu-font-size", title: "字体大小", keywords: ["danmaku", "font", "size", "preview"] },
      { id: "danmu-opacity", title: "不透明度", keywords: ["danmaku", "opacity", "preview"] },
      { id: "danmu-display-area", title: "显示区域", keywords: ["danmaku", "area", "弹幕区域"] },
    ],
  },
  "auto-generate": {
    title: "自动素材生成",
    icon: SquareBottomDashedScissors,
    options: [
      { id: "auto-generate", title: "生成整场录播素材", keywords: ["auto", "material", "whole"] },
      { id: "auto-generate-danmu", title: "整场生成时压制弹幕", keywords: ["auto", "material", "danmaku"] },
      { id: "auto-generate-encoding", title: "自动生成编码设置", keywords: ["auto", "codec", "hevc", "h264", "bitrate", "resolution", "画质", "码率", "分辨率", "竖屏", "4k", "2k", "1080p"] },
    ],
  },
} satisfies Record<string, SettingsSection>;

export type SettingsSectionId = keyof typeof settingsSections;
export type SettingsTarget = string | { section: SettingsSectionId };

const sectionIds = Object.keys(settingsSections) as SettingsSectionId[];

export function visibleSettingsSections(desktop: boolean, hasConfig: boolean) {
  return sectionIds.filter((id) => {
    const { availability }: SettingsSection = settingsSections[id];
    if (availability === "always") return true;
    if (availability === "web") return !desktop;
    return hasConfig;
  });
}
