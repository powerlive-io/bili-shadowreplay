import { expect, test } from "./fixtures";

test("resume recording after losing the platform playlist connection", async ({ bsr, page }) => {
  const room = { platform: "bilibili", roomId: String(bsr.roomId) };
  const status = () =>
    bsr.invoke<{
      recorder: { recording: boolean };
      current_record: { length: number; size: number } | null;
    }>("get_recorder_status", room);
  bsr.live(true);
  await bsr.invoke("add_recorder", { ...room, extra: "" });
  await page.getByRole("button", { name: "直播间", exact: true }).click();
  const recording = page.getByText("录制中", { exact: true });
  await expect(recording).toBeVisible({ timeout: 30_000 });
  await expect.poll(async () => (await status()).current_record?.length ?? 0).toBeGreaterThan(1);

  const { discoveries, lastSegment } = bsr.cdn;
  bsr.cdn.disconnected = true;
  await expect.poll(() => bsr.cdn.dropped).toBeGreaterThan(0);
  bsr.cdn.disconnected = false;

  await expect.poll(() => bsr.cdn.discoveries, { timeout: 30_000 }).toBeGreaterThan(discoveries);
  await expect.poll(() => bsr.cdn.lastSegment).toBeGreaterThan(lastSegment);
  await expect(recording).toBeVisible();
  const bytes = (await status()).current_record?.size ?? 0;
  await expect
    .poll(async () => {
      const { recorder, current_record } = await status();
      return recorder.recording ? (current_record?.size ?? 0) : 0;
    })
    .toBeGreaterThan(bytes);
});
