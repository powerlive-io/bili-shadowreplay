import { test, expect } from "./fixtures";
import { bvid, title } from "./submission";

for (const code of [0, 21001]) {
  test(`submit a video file through the local creator API (code ${code})`, async ({ page, bsr }) => {
    await page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: "投稿" }).click();
    await page.getByRole("button", { name: "新建投稿" }).click();
    const source = page.getByRole("dialog", { name: "新建投稿" });
    await source.getByRole("tab", { name: "视频文件" }).click();
    await source.locator('input[type="file"]').setInputFiles(bsr.media);
    await source.getByRole("button", { name: "下一步" }).click();

    const editor = page.getByRole("dialog", { name: "视频投稿" });
    await expect(editor.getByRole("img", { name: "视频封面" })).toBeVisible();
    await editor.getByPlaceholder("输入视频标题").fill(title);
    await editor.getByRole("combobox", { name: "投稿账号" }).selectOption("12345");
    // Don't click Submit unless the Rust client reached the loopback-only category list.
    await editor.getByRole("combobox", { name: "子分区" }).selectOption({ label: "E2E 本地分区" });
    await editor.getByRole("button", { name: "投稿", exact: true }).click();
    await page.getByRole("dialog", { name: "进行中的任务" }).getByRole("button", { name: "关闭" }).click();

    const row = page.getByRole("row").filter({ hasText: title });
    const uploads = () => bsr.invoke<{ id: number }[]>("get_uploads");
    async function uploadTasks() {
      const tasks = await bsr.invoke<{ id: string; task_type: string; metadata: string }[]>("get_tasks");
      return tasks
        .filter((task) => task.task_type === "upload")
        .map((task) => ({ ...task, metadata: JSON.parse(task.metadata) }));
    }

    await expect.poll(() => bsr.submission.received).toBe(true);
    const [upload] = await uploads();
    expect(upload).toMatchObject({ source: "file", uid: "12345", status: "submitting" });
    const [task] = await uploadTasks();
    expect(task).toMatchObject({ status: "processing", metadata: { upload_id: upload.id, title } });
    bsr.submission.reply(code);

    await expect(row).toContainText(code ? "投稿失败" : "已投稿");
    if (code) {
      await expect(row).toContainText(`错误码 ${code}`);
      await expect(row.getByRole("link")).toHaveCount(0);
    } else {
      await expect(row.getByRole("link", { name: bvid })).toBeVisible();
    }
    expect(await uploads()).toMatchObject([
      {
        id: upload.id,
        status: code ? "failed" : "posted",
        bvid: code ? "" : bvid,
      },
    ]);
    await expect.poll(uploadTasks).toMatchObject([
      {
        id: task.id,
        status: code ? "failed" : "success",
        message: code ? expect.stringContaining(`错误码 ${code}`) : `投稿成功：${bvid}`,
      },
    ]);
  });
}
