<script lang="ts">
  import { ArrowDown, ArrowUp, Plus, Trash2 } from "lucide-svelte";
  import { validGroup, type MotionGroup, type MotionLayer } from "./motion-group";
  import type { Chart } from "./motion-chart";
  import type { Sequence } from "./motion-sequence";
  import {
    chartLayer, chartStyles, copyData, groupLimit, itemLimits, layerOptions, loadGroups, presets,
    routeLayer, sequenceLayer, sequenceStyles, storeGroups, type SavedGroup,
  } from "./group-editor";

  let { group, onChange }: { group: MotionGroup; onChange: (next: MotionGroup) => void } = $props();
  let library = $state(loadGroups());
  let name = $state("");
  let preset = $state(0);
  let error = $state("");
  let selection = $state("1");
  type Style = Chart["style"] | Sequence["style"];
  let pendingStyle = $state<Style>();
  const options = $derived(layerOptions(group));
  const current = $derived(options.find(option => option.key === selection) ?? options[0]);
  const layer = $derived(current.layers[current.index]);
  const size = $derived(layer.size ?? 1000);
  const points = $derived(layer.route?.points);
  const timed = $derived(points?.[0].at != null);
  const data = $derived(layer.chart ?? layer.sequence);
  const [minItems, maxItems] = $derived(data ? itemLimits(data.style) : [0, 0]);

  function save(entries: SavedGroup[]) {
    if (!storeGroups(entries)) {
      error = "无法保存，请检查组件组或本机存储空间。";
      return;
    }
    library = entries;
    name = error = "";
  }

  function saveCurrent() {
    const entries = loadGroups();
    if (!name.trim()) return;
    if (entries.some(entry => entry.name === name.trim())) {
      error = "组名已存在，请换一个名称。";
      return;
    }
    save([{ name: name.trim(), group: copyData(group) }, ...entries]);
  }

  function apply(next: MotionGroup, key: string) {
    if (!validGroup(next)) {
      error = "未应用：请检查位置、时间顺序、文字长度或数值范围。";
      return false;
    }
    error = "";
    pendingStyle = undefined;
    selection = key;
    onChange(next);
    return true;
  }

  // Always write a new root, including when editing a nested layer. The
  // timeline's undo history and the other instances must keep their values.
  function edit(change: (item: MotionLayer, siblings: MotionLayer[], index: number) => void, offset = 0) {
    const next = copyData(group);
    const { layers, index, key } = layerOptions(next).find(option => option.key === current.key);
    change(layers[index], layers, index);
    return apply(next, key.slice(0, key.lastIndexOf(".") + 1) + (index + offset + 1));
  }

  function move(offset: number) {
    edit((item, layers, i) => {
      layers[i] = layers[i + offset];
      layers[i + offset] = item;
    }, offset);
  }

  const insertions = [
    { label: "路径", create: routeLayer }, { label: "图表", create: chartLayer },
    { label: "序列", create: sequenceLayer },
    { label: "子组", nested: true, create: () => ({ group: { layers: [routeLayer()] } }) },
  ];

  function timeNodes(enabled: boolean) {
    edit(({ route }) => route.points.forEach((point, i) => {
      if (enabled) point.at = i / (points.length - 1);
      else delete point.at;
    }));
  }

  function insertNode(i: number) {
    edit(({ route }) => {
      const a = points[i], b = points[i + 1];
      route.points.splice(i + 1, 0, {
        x: Math.round((a.x + b.x) / 2), y: Math.round((a.y + b.y) / 2),
        ...(timed ? { at: (a.at + b.at) / 2 } : {}),
      });
    });
  }

  function removeNode(i: number) {
    edit(({ route }) => {
      route.points.splice(i, 1);
      if (timed) {
        route.points[0].at = 0;
        route.points[route.points.length - 1].at = 1;
      }
    });
  }

  function addItem(item: MotionLayer) {
    if (item.chart) item.chart.items.push({ label: "新数据", value: 0 });
    else item.sequence.items.push({ label: "新条目", detail: "说明" });
  }

  function changeStyle(style: Style) {
    const [min, max] = itemLimits(style);
    return edit(item => {
      const target = item.chart ?? item.sequence;
      target.style = style;
      target.items.splice(max);
      while (target.items.length < min) addItem(item);
      if (style === "progress" && item.chart.max == null && item.chart.items[0].value > 100) {
        item.chart.max = item.chart.items[0].value;
      }
    });
  }

  function commit(event: KeyboardEvent) {
    if (event.key === "Enter" && !event.isComposing) (event.currentTarget as HTMLInputElement).blur();
  }
</script>

{#snippet numberField(label: string, value: number, min: number, max: number, change: (n: number) => boolean,
  disabled = false, placeholder = "")}
  <input class="ui-input" type="number" step="any" {min} {max} {disabled} {placeholder}
    aria-label={label} title={`${label}（${min}–${max}）`} value={value == null ? "" : +value.toFixed(6)}
    onkeydown={commit} onchange={event => {
      const input = event.currentTarget;
      if ((!input.value && !placeholder) || !input.validity.valid) error = `${label}应为 ${min}–${max}。`;
      else if (change(input.value ? input.valueAsNumber : undefined)) return;
      input.value = value == null ? "" : String(+value.toFixed(6));
    }} />
{/snippet}

{#snippet textField(label: string, value: string, placeholder: string, limit: number, change: (v: string) => boolean)}
  <input class="ui-input" aria-label={label} title={`${label}（最多 ${limit} 字）`} {placeholder} value={value ?? ""}
    onkeydown={commit} onchange={event => {
      const input = event.currentTarget;
      const text = input.value.trim();
      if ([...text].length > limit) error = `${label}最多 ${limit} 字。`;
      else if (change(text)) {
        input.value = text;
        return;
      }
      input.value = value ?? "";
    }} />
{/snippet}

<section class="group-editor min-w-0 space-y-1.5 text-[11px] text-fg-secondary" aria-label="组件组编辑">
  <div class="flex gap-1">
    <select class="ui-input flex-1" aria-label="组件组预设" bind:value={preset}>
      {#each presets as entry, i}<option value={i}>{entry.name}</option>{/each}
    </select>
    <button type="button" class="ui-btn ui-btn-sm" onclick={() => apply(presets[preset].create(), "1")}>替换整组</button>
  </div>
  <details ontoggle={() => library = loadGroups()}>
    <summary class="cursor-pointer py-0.5">本机组件组（{library.length}/{groupLimit}）</summary>
    <div class="my-1 flex gap-1">
      <input class="ui-input flex-1" aria-label="组件组名称" placeholder="组件组名称" bind:value={name} maxlength="32" />
      <button type="button" class="ui-btn ui-btn-sm" disabled={!name.trim() || library.length >= groupLimit}
        onclick={saveCurrent}>保存整组</button>
    </div>
    {#each library as entry}
      <div class="flex items-center gap-1 py-0.5">
        <span class="min-w-0 flex-1 truncate" title={entry.name}>{entry.name}</span>
        <button type="button" class="ui-btn ui-btn-sm" aria-label={`用「${entry.name}」替换整组`}
          onclick={() => apply(copyData(entry.group), "1")}>替换整组</button>
        <button type="button" class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost" aria-label={`移除本机组「${entry.name}」`}
          onclick={() => save(loadGroups().filter(item => item.name !== entry.name))}><Trash2 size={13}/></button>
      </div>
    {/each}
  </details>
  <div class="flex items-center gap-1 border-t border-line pt-1.5">
    <select class="ui-input flex-1" aria-label="选择图层" value={current.key}
      onchange={event => { selection = event.currentTarget.value; pendingStyle = undefined; error = ""; }}>
      {#each options as option}
        <option value={option.key}>{option.key}　{option.label}</option>
      {/each}
    </select>
    <button type="button" class="ui-btn ui-btn-sm ui-btn-icon" aria-label="上移图层" title="上移图层"
      disabled={!current.index} onclick={() => move(-1)}><ArrowUp size={13}/></button>
    <button type="button" class="ui-btn ui-btn-sm ui-btn-icon" aria-label="下移图层" title="下移图层"
      disabled={current.index === current.layers.length - 1} onclick={() => move(1)}><ArrowDown size={13}/></button>
    <button type="button" class="ui-btn ui-btn-sm ui-btn-icon" aria-label="删除图层" title="删除图层"
      disabled={current.layers.length === 1}
      onclick={() => edit((_, layers, i) => layers.splice(i, 1), current.index ? -1 : 0)}><Trash2 size={13}/></button>
  </div>
  <div class="grid grid-cols-4 gap-1" role="group" aria-label="在当前层之后插入">
    {#each insertions as entry}
      <button type="button" class="ui-btn ui-btn-sm !gap-0 !px-0" aria-label={`插入${entry.label}`}
        disabled={options.length + (entry.nested ? 2 : 1) > 8 || (entry.nested && current.key.split(".").length >= 3)}
        onclick={() => edit((_, layers, i) => layers.splice(i + 1, 0, entry.create()), 1)}>
        <Plus size={12}/>{entry.label}
      </button>
    {/each}
  </div>
  <details>
    <summary class="cursor-pointer py-0.5 tabular-nums">位置与时间 · {size} / 1000 · {Math.round((layer.start ?? 0) * 100)}–{Math.round((layer.end ?? 1) * 100)}%</summary>
    <div class="my-1 grid grid-cols-3 gap-1">
      <label>左侧 X{@render numberField("左侧 X", layer.x ?? 0, 0, 1000 - size, n => edit(item => item.x = n))}</label>
      <label>顶部 Y{@render numberField("顶部 Y", layer.y ?? 0, 0, 1000 - size, n => edit(item => item.y = n))}</label>
      <label>尺寸{@render numberField("图层尺寸", size, 100, 1000 - Math.max(layer.x ?? 0, layer.y ?? 0), n => edit(item => item.size = n))}</label>
      <label>开始 %{@render numberField("开始百分比", (layer.start ?? 0) * 100, 0, 100, n => edit(item => item.start = n / 100))}</label>
      <label>结束 %{@render numberField("结束百分比", (layer.end ?? 1) * 100, 0, 100, n => edit(item => item.end = n / 100))}</label>
      <label>模糊{@render numberField("图层模糊", layer.blur ?? 0, 0, 16, n => edit(item => item.blur = n))}</label>
    </div>
    <label class="flex items-center gap-2">遮罩
      <select class="ui-input flex-1" aria-label="图层遮罩" value={layer.mask ?? ""} onchange={event => {
        const mask = event.currentTarget.value as MotionLayer["mask"];
        edit(item => { if (mask) item.mask = mask; else delete item.mask; });
      }}>
        <option value="">无</option><option value="circle">圆形裁切</option>
        <option value="iris">圆形扩张揭示</option><option value="wipe">从左向右揭示</option>
      </select>
    </label>
    <p class="mt-1 text-fg-muted">先缩小尺寸再移动。开始前隐藏，结束后定格。</p>
  </details>
  {#if layer.group}
    <button type="button" class="ui-btn ui-btn-sm w-full" onclick={() => selection = `${current.key}.1`}>编辑子组（{layer.group.layers.length} 层）</button>
  {:else if layer.route}
    <div class="grid grid-cols-2 gap-1">
      <select class="ui-input" aria-label="路径曲线" value={layer.route.curve ?? "smooth"}
        onchange={e => edit(item => item.route.curve = e.currentTarget.value as "smooth" | "straight")}>
        <option value="smooth">平滑曲线</option><option value="straight">直线</option>
      </select>
      <select class="ui-input" aria-label="路径标记" value={layer.route.marker ?? "packet"}
        onchange={e => edit(item => item.route.marker = e.currentTarget.value as "packet" | "dot" | "arrow")}>
        <option value="packet">数据包</option><option value="dot">圆点</option><option value="arrow">箭头</option>
      </select>
    </div>
    <div class="flex flex-wrap items-center gap-2">
      <label><input type="checkbox" checked={layer.route.trail ?? true}
        onchange={e => edit(item => item.route.trail = e.currentTarget.checked)} /> 尾迹</label>
      <label><input type="checkbox" checked={layer.route.glow ?? true}
        onchange={e => edit(item => item.route.glow = e.currentTarget.checked)} /> 发光</label>
      <label><input type="checkbox" aria-label="指定到达时间" checked={timed} onchange={e => timeNodes(e.currentTarget.checked)} /> 指定到达时间</label>
    </div>
    <div class="node text-fg-muted" class:timed>
      <span>节点</span><span>X</span><span>Y</span>{#if timed}<span>到达 %</span>{/if}
    </div>
    {#each points as point, i}
      <div class="node" class:timed>
        {@render textField(`节点 ${i + 1} 标签`, point.label, "选填", 8, text => edit(({ route }) => {
          if (text) route.points[i].label = text;
          else delete route.points[i].label;
        }))}
        {@render numberField(`节点 ${i + 1} X`, point.x, 40, 960, n => edit(({ route }) => route.points[i].x = n))}
        {@render numberField(`节点 ${i + 1} Y`, point.y, 40, 960, n => edit(({ route }) => route.points[i].y = n))}
        {#if timed}
          {@render numberField(`节点 ${i + 1} 到达百分比`, point.at * 100, 0, 100,
            n => edit(({ route }) => route.points[i].at = n / 100), i === 0 || i === points.length - 1)}
        {/if}
        <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost !px-0" aria-label={`在节点 ${i + 1} 后插入`}
          disabled={points.length === 8 || i === points.length - 1} onclick={() => insertNode(i)}><Plus size={13}/></button>
        <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost !px-0" aria-label={`删除节点 ${i + 1}`}
          disabled={points.length <= 2} onclick={() => removeNode(i)}><Trash2 size={13}/></button>
      </div>
    {/each}
  {:else if data}
    <div class="flex items-center gap-1">
      <select class="ui-input flex-1" aria-label="展示样式" value={data.style}
        onchange={e => {
          const style = e.currentTarget.value as Style;
          if (itemLimits(style)[1] < data.items.length) pendingStyle = style;
          else if (changeStyle(style)) return;
          e.currentTarget.value = data.style;
        }}>
        {#each Object.entries(layer.chart ? chartStyles : sequenceStyles) as [key, label]}
          <option value={key}>{label}</option>
        {/each}
      </select>
      <button type="button" class="ui-btn ui-btn-sm" disabled={data.items.length >= maxItems}
        onclick={() => edit(addItem)}><Plus size={12}/>添加条目</button>
    </div>
    {#if pendingStyle}
      <div class="flex flex-wrap items-center gap-1" role="group" aria-label="确认减少条目">
        <span class="mr-auto text-warning-fg">仅保留前 {itemLimits(pendingStyle)[1]} 项</span>
        <button type="button" class="ui-btn ui-btn-sm" onclick={() => pendingStyle = undefined}>放弃</button>
        <button type="button" class="ui-btn ui-btn-sm" onclick={() => changeStyle(pendingStyle)}>切换样式</button>
      </div>
    {/if}
    {#if layer.chart}
      <div class="grid grid-cols-2 gap-1">
        <label>单位{@render textField("图表单位", layer.chart.unit, "选填", 4, text => edit(({ chart }) => {
          if (text) chart.unit = text;
          else delete chart.unit;
        }))}</label>
        <label>最大值{@render numberField("图表最大值", layer.chart.max, 0, 99999, n => edit(({ chart }) => {
          if (n == null) delete chart.max;
          else chart.max = n;
        }), false, data.style === "progress" ? "100" : "自动")}</label>
      </div>
    {/if}
    {#each data.items as row, i}
      <div class="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)_26px] gap-1">
        {@render textField(`条目 ${i + 1} 标签`, row.label, "标签", 8, text => edit(item => (item.chart ?? item.sequence).items[i].label = text))}
        {#if "value" in row}
          {@render numberField(`条目 ${i + 1} 数值`, row.value, 0, 99999, n => edit(({ chart }) => chart.items[i].value = n))}
        {:else}
          {@render textField(`条目 ${i + 1} 说明`, row.detail, "说明", 16, text => edit(({ sequence }) => sequence.items[i].detail = text))}
        {/if}
        <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost ui-btn-icon" aria-label={`删除条目 ${i + 1}`}
          disabled={data.items.length <= minItems} onclick={() => edit(item => (item.chart ?? item.sequence).items.splice(i, 1))}>
          <Trash2 size={13}/>
        </button>
      </div>
    {/each}
  {/if}
  {#if error}<p role="alert" class="text-danger-fg">{error}</p>{/if}
</section>

<style>
  .group-editor .ui-input {
    display: block;
    min-width: 0;
    width: 100%;
    height: 26px;
    padding-inline: 4px;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }
  .group-editor select.ui-input { padding-right: 22px; }
  .group-editor input[type="number"] { appearance: textfield; }
  .group-editor input::-webkit-inner-spin-button { appearance: none; }
  .node {
    display: grid;
    align-items: center;
    grid-template-columns: minmax(0, 1.5fr) repeat(2, minmax(0, 1fr)) 22px 22px;
    gap: 2px;
  }
  .node.timed { grid-template-columns: minmax(0, 1.4fr) repeat(3, minmax(0, 1fr)) 22px 22px; }
</style>
