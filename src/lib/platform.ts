const labels = new Map<string, string>([
  ["bilibili", "B站"],
  ["douyin", "抖音"],
  ["douyu", "斗鱼"],
  ["huya", "虎牙"],
  ["kuaishou", "快手"],
  ["tiktok", "TikTok"],
  ["twitch", "Twitch"],
  ["youtube", "YouTube"],
  ["rtmp", "RTMP 推流"],
]);

/** Display name of a live platform, or the id itself for unknown platforms. */
export function platformLabel(platform: string | undefined): string {
  if (!platform) return "未知";
  return labels.get(platform.toLowerCase()) ?? platform;
}

/** A recognized link can prefill the room dialog even when it won't switch pages. */
export function parseRoomDeepLink(url: string): { platform: string; canNavigate: boolean } | null {
  const prefix = /^bsr:\/\/([^/]+)\//.exec(url);
  if (!prefix) return null;
  const path = url.slice(prefix[0].length).split("?")[0];
  switch (prefix[1]) {
    case "live.bilibili.com":
      return { platform: "bilibili", canNavigate: !!path };
    case "live.douyin.com":
      return { platform: "douyin", canNavigate: !!path };
    case "www.douyu.com":
    case "live.douyu.com":
      // Douyu links can specify the room in the query instead of the path.
      return { platform: "douyu", canNavigate: true };
    case "live.kuaishou.com":
      return { platform: "kuaishou", canNavigate: !!path.replace(/^u\//, "") };
    case "live.tiktok.com":
      return { platform: "tiktok", canNavigate: !!path };
    case "www.twitch.tv":
    case "m.twitch.tv":
    case "twitch.tv":
      return { platform: "twitch", canNavigate: !!path.split("/")[0] };
    case "www.youtube.com":
    case "youtube.com":
    case "youtu.be":
      return { platform: "youtube", canNavigate: true };
    default:
      return null;
  }
}

/**
 * Web page of a live room, or null when the platform has none. Room ids that
 * are already URLs are returned as they are.
 */
export function liveRoomUrl(platform: string | undefined, roomId: string): string | null {
  if (!platform) return null;
  if (roomId.startsWith("http")) return roomId;
  switch (platform.toLowerCase()) {
    case "bilibili":
      return `https://live.bilibili.com/${roomId}`;
    case "douyin":
      return `https://live.douyin.com/${roomId}`;
    case "douyu":
      return `https://www.douyu.com/${roomId}`;
    case "huya":
      return `https://www.huya.com/${roomId}`;
    case "kuaishou":
      return `https://live.kuaishou.com/u/${roomId}`;
    case "tiktok":
      return `https://www.tiktok.com/${roomId}/live`;
    case "twitch":
      return `https://www.twitch.tv/${roomId}`;
    case "youtube": {
      if (roomId.startsWith("legacy-c-")) {
        return `https://www.youtube.com/c/${roomId.slice(9)}/live`;
      }
      if (roomId.startsWith("legacy-user-")) {
        return `https://www.youtube.com/user/${roomId.slice(12)}/live`;
      }
      if (/^[A-Za-z0-9_-]{11}$/.test(roomId)) {
        return `https://www.youtube.com/watch?v=${roomId}`;
      }
      if (roomId.startsWith("UC")) {
        return `https://www.youtube.com/channel/${roomId}/live`;
      }
      const handle = roomId.startsWith("@") ? roomId : `@${roomId}`;
      return `https://www.youtube.com/${handle}/live`;
    }
    default:
      return null;
  }
}
