<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import type { VideoOverlay } from "../../interface";
  import { VideoFollower } from "../../project-player";
  import { overlayActive, overlaySourceAt, videoPlacementAt, videoWindow, type PlacedOverlay } from "../../project-timeline";

  // One video overlay of the preview, kept on the project's clock: it plays
  // while the project plays over it, and shows the right frame when paused.
  // It is always muted: the preview's sound plays its sound, as every other.

  interface Props {
    placed: PlacedOverlay;
    url: string;
    /** Project time. */
    time: number;
    frameRate: number;
    playing: boolean;
    /** The project's clock waits to start, which an overlay waits for where it is. */
    waiting: boolean;
    /** CSS pixels per pixel of the 1920×1080 frame. */
    unit: number;
    unitX: number;
    unitY: number;
    /** Width over height, until the video knows its own. */
    aspect: number;
    onAspect: (aspect: number) => void;
  }

  let { placed, url, time, frameRate, playing, waiting, unit, unitX, unitY, aspect, onAspect }: Props = $props();

  /** Just inside the file: holding 50 ms early would skip the last two frames at 60 fps. */
  const END_MARGIN = 0.001;

  let video: HTMLVideoElement = $state();
  let follower: VideoFollower | null = null;
  let item = $derived(placed.item as VideoOverlay);
  let active = $derived(overlayActive(placed, time, frameRate));
  let placement = $derived(videoPlacementAt(item, placed, time, frameRate));
  let width = $derived(placement.width * unit);
  let region = $derived(videoWindow(item, aspect));
  let height = $derived(width / region.aspect);

  /** Material time to show at the project's time. */
  function target() {
    const at = item.playback_rate != null && !playing && frameRate > 0
      ? Math.floor(time * frameRate + 1e-6) / frameRate : time;
    const into = Math.min(Math.max(at - placed.start, 0), placed.end - placed.start);
    return overlaySourceAt(item, placed.skip + into);
  }

  function sync() {
    if (!video || video.readyState < 1) return;
    follower ??= new VideoFollower(video);
    // A material's stored length can run a little past what its file plays.
    // There the last frame is held: playing an ended video restarts it.
    const last = Number.isFinite(video.duration) && video.duration > 0 ? Math.max(0, video.duration - END_MARGIN) : Infinity;
    if (active && playing && !waiting) follower.play(target(), last, item.playback_rate);
    // A seek or loop restart must also reposition the overlay while the clock waits.
    else follower.rest(Math.min(target(), last));
  }

  $effect(() => {
    time;
    frameRate;
    playing;
    waiting;
    placed;
    item.playback_rate;
    item.source_start;
    untrack(sync);
  });

  // A detached element would go on playing.
  onDestroy(() => {
    follower?.dispose();
    if (!video) return;
    video.pause();
    video.removeAttribute("src");
    video.load();
  });
</script>

<div
  class="overlay-video"
  class:visible={active}
  style:left="{placement.x * unitX - width / 2}px"
  style:top="{placement.y * unitY - height / 2}px"
  style:width="{width}px"
  style:height="{height}px"
  style:transform="rotate({placement.rotation}deg)"
  style:opacity={item.opacity ?? 1}
>
  <!-- svelte-ignore a11y_media_has_caption -->
  <video
    bind:this={video}
    src={url}
    preload="auto"
    playsinline
    muted
    style:left="{region.left * 100}%"
    style:top="{region.top * 100}%"
    style:width="{region.width * 100}%"
    style:height="{region.height * 100}%"
    onloadedmetadata={() => {
      if (video.videoWidth && video.videoHeight) onAspect(video.videoWidth / video.videoHeight);
      sync();
    }}
    onseeked={sync}
  ></video>
</div>

<style>
  .overlay-video {
    position: absolute;
    overflow: hidden;
    visibility: hidden;
    pointer-events: none;
  }

  .overlay-video.visible {
    visibility: visible;
  }

  video {
    position: absolute;
    max-width: none;
    max-height: none;
    object-fit: fill;
  }
</style>
