import { test, expect } from "./fixtures";
import { expectEditorExport } from "./media";

test("import an MP4, trim a slice, burn in a subtitle and download the video", async ({
  page,
  bsr,
}, testInfo) => {
  const title = "BSR editor test";
  const subtitle = "BSR E2E SUBTITLE";

  const editor = await test.step("Import the video and create a slice from its material row", async () => {
    await page.getByRole("button", { name: "素材", exact: true }).click();
    await page.getByRole("button", { name: "导入视频" }).click();
    const [chooser] = await Promise.all([
      page.waitForEvent("filechooser"),
      page.getByRole("button", { name: "选择或拖拽文件" }).click(),
    ]);
    await chooser.setFiles(bsr.media);
    await page.getByLabel("视频标题", { exact: true }).fill(title);
    await page.getByRole("button", { name: "开始导入" }).click();
    await expect(page.getByRole("heading", { name: "导入外部视频" })).toBeHidden({ timeout: 30_000 });

    const material = page.getByRole("row").filter({ hasText: title });
    await expect(material).toContainText("外部视频");
    await expect(material).toContainText("0:12");
    const [popup] = await Promise.all([
      page.waitForEvent("popup"),
      material.getByTitle("用此素材新建切片").click(),
    ]);
    return popup;
  });

  const clips = editor.locator('[data-kind="clips"]');
  const frame = editor.getByLabel("当前帧，输入帧号跳转");
  const clock = editor.locator(".transport .clock");
  async function seek(seconds: number) {
    await frame.fill(String(seconds * 30));
    await frame.press("Enter");
    await expect(clock).toContainText(`0:${String(seconds).padStart(2, "0")}.000 /`);
  }

  await test.step("Keep source seconds 2–8 using frame-accurate splits", async () => {
    await expect(clips).toHaveAttribute("title", `${title}（0:12.0）`);
    const split = editor.getByRole("button", { name: "分割", exact: true });
    const remove = editor.getByTitle("删除选中 (Delete)");

    // Work backwards so both cuts use the original 30 fps source positions.
    // Splitting selects the right-hand piece; delete that tail first.
    await seek(8);
    await split.click();
    await expect(clips).toHaveCount(2);
    await remove.click();
    await expect(clips).toHaveCount(1);

    await seek(2);
    await split.click();
    await expect(clips).toHaveCount(2);
    await clips.first().click();
    await remove.click();
    await expect(clips).toHaveAttribute("title", `${title}（0:06.0）`);
  });

  await test.step("Add a two-second subtitle at output second 1 and verify autosave", async () => {
    await seek(1);
    await editor.getByTitle("在播放头处添加字幕").click();
    const text = editor.getByPlaceholder("输入字幕文本");
    await text.fill(subtitle);
    await text.press("Enter");
    await expect(editor.getByText("已保存", { exact: true })).toBeVisible();

    await editor.reload();
    await expect(text).toHaveValue(subtitle);
    await expect(clock).toHaveText("0:00.000 / 0:06.000");
  });

  await test.step("Render the saved slice and verify the downloaded MP4", async () => {
    await editor.getByRole("button", { name: "导出", exact: true }).click();
    const settings = editor.getByRole("dialog", { name: "导出设置" });
    await settings.getByLabel("编码格式").selectOption("h264");
    await settings.getByLabel("分辨率").selectOption("original");
    const [download] = await Promise.all([
      editor.waitForEvent("download", { timeout: 60_000 }),
      settings.getByRole("button", { name: "导出并下载" }).click(),
    ]);
    expect(download.suggestedFilename()).toBe(`${title}.mp4`);
    const outputPath = testInfo.outputPath("editor-export.mp4");
    await download.saveAs(outputPath);
    expectEditorExport(outputPath, bsr.media);
  });
});
