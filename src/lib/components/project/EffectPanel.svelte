<script lang="ts">
  const effects = [
    { id: "freeze", label: "定格", hint: "定格当前主轨画面，原声和字幕继续播放" },
    { id: "backdrop", label: "底色", hint: "在图层下方添加全屏底色，可调颜色和不透明度" },
    { id: "spotlight", label: "聚光灯", hint: "突出画面中的亮区，压暗周围画面" },
    { id: "fade-to-black", label: "淡黑", hint: "以播放头为中心淡入黑场再淡出" },
    { id: "flash", label: "闪白", hint: "以播放头为中心闪白" },
  ] as const;

  let { canFreeze, canAdd, onFreeze, onAdd }: {
    canFreeze: boolean;
    canAdd: boolean;
    onFreeze: () => void;
    onAdd: (effect: Exclude<typeof effects[number]["id"], "freeze">) => void;
  } = $props();
  const uid = $props.id();
</script>

<details class="preset-section" open>
  <summary>画面效果</summary>
  <div class="preset-grid grid-cols-2 auto-rows-fr">
    {#each effects as { id, label, hint }}
      <button type="button" class="preset-tile" title={hint}
        disabled={id === "freeze" ? !canFreeze : !canAdd}
        onclick={() => id === "freeze" ? onFreeze() : onAdd(id)}>
        <svg aria-hidden="true" viewBox="0 0 80 44" class="w-full rounded">
          {#if id === "backdrop"}
            <pattern id="{uid}-grid" width="16" height="16" patternUnits="userSpaceOnUse">
              <rect width="16" height="16" fill="#596579" />
              <path d="M0 0h8v8H0zM8 8h8v8H8z" fill="#404c60" />
            </pattern>
            <rect width="80" height="44" fill="url(#{uid}-grid)" />
            <path d="M0 0H64L27 44H0Z" fill="#598ac2" fill-opacity=".8" />
            <path d="M0 0H45L8 44H0Z" fill="#85e3ff" />
          {:else}
            <rect width="80" height="44" fill="#7bb5e7" />
            <circle cx="55" cy="13" r="7" fill="#ffe5a0" />
            <path d="M0 29L24 9L47 30L67 18L80 30V44H0Z" fill="#466497" />
            <path d="M0 24L20 33L43 21L68 35L80 31V44H0Z" fill="#233c60" />
            {#if id === "freeze"}
              <circle cx="40" cy="22" r="14" fill="#071222" fill-opacity=".7" />
              <path d="M36 15v14M44 15v14" stroke="white" stroke-width="4" />
            {:else if id === "spotlight"}
              <path fill="#06111f" fill-opacity=".78" fill-rule="evenodd"
                d="M0 0H80V44H0Z M35 16a16 15 0 1 0 32 0a16 15 0 1 0 -32 0" />
            {:else}
              <linearGradient id="{uid}-{id}">
                <stop stop-color={id === "flash" ? "white" : "black"} stop-opacity="0" />
                <stop offset="1" stop-color={id === "flash" ? "white" : "black"} />
              </linearGradient>
              <rect width="80" height="44" fill="url(#{uid}-{id})" />
            {/if}
          {/if}
        </svg>
        {label}
      </button>
    {/each}
  </div>
</details>
