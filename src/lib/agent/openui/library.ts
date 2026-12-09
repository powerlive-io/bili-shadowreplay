import { createLibrary, defineComponent } from "@openuidev/svelte-lang";
import { z } from "zod/v4";
import Report from "./Report.svelte";
import ResultTable, { schema as tableSchema } from "./ResultTable.svelte";
import Timeline, { schema as timelineSchema } from "./Timeline.svelte";
import ArchivePreview, { schema as archiveSchema } from "./ArchivePreview.svelte";
import ArchiveList, { schema as archiveListSchema } from "./ArchiveList.svelte";
import MaterialList, { schema as materialListSchema } from "./MaterialList.svelte";
import ProjectList, { schema as projectListSchema } from "./ProjectList.svelte";
import RoomList, { schema as roomListSchema } from "./RoomList.svelte";

const table = defineComponent({
  name: "ResultTable", props: tableSchema, component: ResultTable,
  description: "录播、视频等只读数据的对比表",
});
const timeline = defineComponent({
  name: "Timeline", props: timelineSchema, component: Timeline,
  description: "按录播内时间排列的片段与依据",
});
const preview = defineComponent({
  name: "ArchivePreview", props: archiveSchema, component: ArchivePreview,
  description: "按真实 room_id 和 live_id 展示录播封面、时长与播放器入口",
});
const lists = [
  defineComponent({ name: "ArchiveList", props: archiveListSchema, component: ArchiveList, description: "可打开播放的录播列表" }),
  defineComponent({ name: "MaterialList", props: materialListSchema, component: MaterialList, description: "带封面和预览入口的视频素材" }),
  defineComponent({ name: "ProjectList", props: projectListSchema, component: ProjectList, description: "可打开剪辑工程的切片列表" }),
  defineComponent({ name: "RoomList", props: roomListSchema, component: RoomList, description: "直播间封面、录制状态和查看入口" }),
];
const report = defineComponent({
  name: "Report", component: Report, description: "带标题、结论和数据的分析结果",
  props: z.object({
    title: z.string(),
    summary: z.string(),
    sections: z.array(z.union([preview.ref, table.ref, timeline.ref, ...lists.map(list => list.ref)])),
  }),
});

export const library = createLibrary({ root: "Report", components: [report, preview, table, timeline, ...lists] });
