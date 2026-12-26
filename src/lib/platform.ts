interface Platform {
  label: string;
  avatar: string;
  cover?: string;
  account?: "add" | "avatar-only";
}

const platforms = new Map<string, Platform>([
  ["bilibili", { label: "B站", avatar: "/imgs/bilibili_avatar.png", cover: "/imgs/bilibili.png", account: "add" }],
  ["douyin", { label: "抖音", avatar: "/imgs/douyin.png", account: "add" }],
  ["douyu", { label: "斗鱼", avatar: "/imgs/douyu.svg" }],
  ["huya", { label: "虎牙", avatar: "/imgs/huya_avatar.png", cover: "/imgs/huya.png", account: "add" }],
  ["kuaishou", { label: "快手", avatar: "/imgs/kuaishou.svg", account: "add" }],
  ["tiktok", { label: "TikTok", avatar: "/imgs/tiktok.png", account: "add" }],
  ["twitch", { label: "Twitch", avatar: "/imgs/twitch.svg" }],
  ["youtube", { label: "YouTube", avatar: "/imgs/youtube.svg", account: "avatar-only" }],
  ["rtmp", { label: "RTMP 推流", avatar: "/imgs/rtmp.svg" }],
]);

export const roomPlatformOptions = Array.from(platforms, ([id, { label }]) => ({
  id,
  label: id === "bilibili" ? "哔哩哔哩" : label,
}));
export const accountPlatformOptions = roomPlatformOptions.filter(
  ({ id }) => platforms.get(id)?.account === "add",
);

export function defaultAccountAvatar(platform: string): string {
  const info = platforms.get(platform);
  return info?.account ? info.avatar : platforms.get("bilibili")!.avatar;
}

export function defaultRoomImages(platform: string) {
  const { avatar, cover } = platforms.get(platform) ?? platforms.get("huya")!;
  return { avatar, cover: cover ?? avatar };
}

/** Display name of a live platform, or the id itself for unknown platforms. */
export function platformLabel(platform: string | undefined): string {
  if (!platform) return "未知";
  return platforms.get(platform.toLowerCase())?.label ?? platform;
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

/** Parse the add-room dialog input into recorder fields, or null for a missing ID. */
export function parseRoomInput(platform: string, input: string): { roomId: string; extra: string } | null {
  const value = input.trim();
  if (platform === "rtmp") {
    // The server generates the ID; the entire input is the room name.
    return { roomId: "", extra: JSON.stringify({ name: value }) };
  }

  let roomId = platform === "youtube" ? value : value.split(/[?#]/)[0];
  if (platform === "douyu") {
    const rid = new URLSearchParams(value.split("?")[1]?.split("#")[0] || "").get("rid");
    if (rid && /^\d+$/.test(rid)) roomId = rid;
  }
  switch (platform) {
    case "bilibili":
    case "douyin":
    case "douyu":
    case "huya":
    case "kuaishou":
      // Only the path can supply an ID: a host alone is not a room.
      if (roomId.includes("://")) {
        try {
          roomId = new URL(roomId).pathname.split("/").filter(Boolean).pop() ?? "";
        } catch {
          return null;
        }
      }
      break;
    case "tiktok":
      if (roomId.includes("https://") || roomId.includes("bsr://")) {
        roomId = "@" + roomId.split("@").pop().split("/")[0];
      }
      break;
    case "twitch":
      if (roomId.includes("https://") || roomId.includes("bsr://")) {
        roomId = roomId
          .replace(/^(?:https?:|bsr:)\/\/(?:(?:www|m)\.)?twitch\.tv\//, "")
          .split("/")[0];
      }
      roomId = roomId.replace(/^@/, "");
      break;
    case "youtube":
      // Keep the full URL: a watch link pins a broadcast rather than a channel.
      if (roomId.startsWith("bsr://")) roomId = roomId.replace("bsr://", "https://");
      break;
  }
  return roomId.trim() ? { roomId, extra: "" } : null;
}
