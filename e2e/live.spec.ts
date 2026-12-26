import type { Locator } from "@playwright/test";
import { test, expect } from "./fixtures";

async function openPopup(button: Locator) {
  const popup = button.page().waitForEvent("popup");
  await button.click();
  return popup;
}

// currentTime changes as soon as a seek is requested, before a frame is ready.
function frameTime(video: Locator) {
  return video.evaluate((v: HTMLVideoElement) =>
    v.videoWidth > 0 && !v.seeking && v.readyState >= v.HAVE_CURRENT_DATA ? v.currentTime : -1,
  );
}

async function expectPlayback(video: Locator, toggle: Locator) {
  await expect.poll(() => frameTime(video), { timeout: 30_000 }).toBeGreaterThanOrEqual(0);
  if (await video.evaluate((v: HTMLVideoElement) => v.paused)) await toggle.click();
  const start = await video.evaluate((v: HTMLVideoElement) => v.currentTime);
  await expect.poll(() => frameTime(video), { timeout: 15_000 }).toBeGreaterThan(start + 0.5);
}

async function openRecording(button: Locator) {
  const preview = await openPopup(button);
  await expectPlayback(preview.locator("#video"), preview.getByTitle(/^(播放|暂停)$/));
  const expand = preview.getByRole("button", { name: "展开素材检查器" });
  if (await expand.isVisible()) await expand.click();
  return preview;
}

test("record a Bilibili live, cut a DVR range and recover the recording and material after restart", async ({
  page,
  bsr,
}) => {
  test.setTimeout(180_000);
  const roomId = String(bsr.roomId);
  const rooms = page.getByRole("navigation").getByRole("button", { name: "直播间", exact: true });
  const room = page
    .locator(".ui-card")
    .filter({ has: page.getByText(`BILIBILI#${roomId}`, { exact: true }) });
  const offline = room.getByText("直播未开始");
  const recording = room.getByText("录制中", { exact: true });

  await test.step("Add the offline room through the room manager", async () => {
    await rooms.click();
    await page.getByRole("button", { name: "添加直播间", exact: true }).click();
    await page.getByRole("radio", { name: "哔哩哔哩" }).click();
    await page.getByLabel("直播间 ID 或链接").fill(roomId);
    await page.getByRole("button", { name: "添加", exact: true }).click();
    await expect(offline).toBeVisible();
  });

  const preview = await test.step("Go live and wait for recorded media before opening DVR", async () => {
    bsr.live(true);
    await expect(room.getByText("直播进行中")).toBeVisible({ timeout: 45_000 });
    await expect(recording).toBeVisible({ timeout: 30_000 });
    // The recording badge precedes publication of the first HLS segment.
    await expect
      .poll(
        async () => {
          const status = await bsr.invoke<{ current_record: { length: number; size: number } | null }>(
            "get_recorder_status",
            { platform: "bilibili", roomId },
          );
          return status.current_record?.size ? status.current_record.length : 0;
        },
        { timeout: 30_000 },
      )
      .toBeGreaterThanOrEqual(10);
    return openRecording(room.getByRole("button", { name: `预览正在录制的直播间 ${roomId}` }));
  });
  const liveId = new URL(preview.url()).searchParams.get("live_id");
  if (!liveId) throw new Error(`Missing live_id in ${preview.url()}`);

  const selection = await test.step("See floating danmu, drag back and trim a DVR range", async () => {
    await expect(preview.getByTitle("跳转到直播位置")).toBeVisible();
    await expect(preview.locator(".video-stage").getByText("E2E danmu").first()).toBeVisible({
      timeout: 20_000,
    });
    const video = preview.locator("#video");
    const toggle = preview.getByTitle(/^(播放|暂停)$/);
    const track = preview.getByRole("slider", { name: "录播时间线" });
    const duration = Number(await track.getAttribute("aria-valuemax"));
    await expect.poll(() => frameTime(video), { timeout: 15_000 }).toBeGreaterThan(duration / 2);
    await toggle.click();
    await expect(video).toHaveJSProperty("paused", true);

    const box = await track.boundingBox();
    if (!box) throw new Error("Recording timeline is not visible");
    const y = box.y + box.height / 2;
    const target = Number(await track.getAttribute("aria-valuemax")) * 0.15;
    const mouse = preview.mouse;
    await mouse.move(box.x + box.width * 0.85, y);
    await mouse.down();
    await mouse.move(box.x + box.width * 0.15, y, { steps: 10 });
    await mouse.up();
    await expect.poll(() => frameTime(video)).toBeCloseTo(target, 0);

    await preview.getByRole("button", { name: "新建选区" }).click();
    const end = preview.getByRole("slider", { name: "调整选区 1 终点" });
    const originalEnd = Number(await end.getAttribute("aria-valuenow"));
    await expectPlayback(video, toggle);
    // Only the left half of the end handle is inside the clipped range block.
    await end.hover({ position: { x: 2, y: 10 } });
    await mouse.down();
    await mouse.move(box.x + box.width * 0.65, y, { steps: 10 });
    await mouse.up();
    const selectedEnd = Number(await end.getAttribute("aria-valuenow"));
    expect(selectedEnd).toBeLessThan(originalEnd);
    expect(selectedEnd).toBeGreaterThan(originalEnd * 0.5);
    await expect(video).toHaveJSProperty("paused", true);
    await expect.poll(() => frameTime(video)).toBeCloseTo(selectedEnd, 0);
    return selectedEnd - Number(await end.getAttribute("aria-valuemin"));
  });

  const filename = await test.step("Generate one material without creating a project", async () => {
    await preview.getByRole("button", { name: "生成素材" }).click();
    const dialog = preview.getByRole("dialog");
    await dialog.getByRole("checkbox", { name: /同时新建切片/ }).uncheck();
    await dialog.getByRole("button", { name: "确认生成" }).click();
    await preview
      .getByRole("dialog", { name: /进行中的任务/ })
      .getByRole("button", { name: "关闭" })
      .click();
    await preview.getByRole("tab", { name: "素材" }).click();
    const generated = preview.getByRole("article").getByRole("button", { pressed: true });
    await expect(generated).toHaveText(/\S+/, { timeout: 45_000 });
    return generated.innerText();
  });

  await test.step("End the live and wait for the recording to close", async () => {
    await preview.close();
    bsr.live(false);
    await expect(offline).toBeVisible({ timeout: 60_000 });
    await expect(recording).toBeHidden({ timeout: 30_000 });
    const playlist = `${bsr.url}/hls/bilibili/${roomId}/${liveId}/playlist.m3u8`;
    await expect.poll(async () => (await page.request.get(playlist)).text()).toContain("#EXT-X-ENDLIST");
  });

  await test.step("Restart and replay the same archive, saved danmu and generated material", async () => {
    await bsr.restart();
    await rooms.click();
    await expect(offline).toBeVisible();
    await room.getByTitle("录播历史").click();
    const history = page.getByRole("dialog", { name: "录播历史" });
    const replay = await openRecording(history.getByRole("button", { name: /^预览录播：/ }));
    expect(new URL(replay.url()).searchParams.get("live_id")).toBe(liveId);
    await replay.getByRole("tab", { name: "弹幕" }).click();
    await expect(replay.getByRole("complementary").getByText("E2E danmu").first()).toBeVisible();
    await replay.getByRole("tab", { name: "素材" }).click();
    const clip = replay.getByRole("article").filter({ hasText: filename });
    await clip.hover();
    const material = await openPopup(clip.getByTitle("预览素材"));
    await expect(material.getByText(liveId, { exact: true })).toBeVisible();
    const video = material.locator("video");
    await expectPlayback(video, material.getByRole("button", { name: "播放或暂停" }));
    // Stream-copy cuts can include the preceding keyframe (one-second GOP).
    const duration = await video.evaluate((v: HTMLVideoElement) => v.duration);
    expect(Math.abs(duration - selection)).toBeLessThan(1.1);
  });
});
