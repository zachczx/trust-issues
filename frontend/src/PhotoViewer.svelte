<script>
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import { previewUrl } from './bridge.js';
  import { codeLabel, formatBytes, formatNumber, statusLabel } from './format.js';

  // The full-window viewer, over the findings in items. Arrow keys step, the
  // wheel zooms at the pointer, a double-click toggles fit and 100%, dragging
  // pans, and Escape closes. more says the list has files that are not in items.
  let {
    items,
    index = $bindable(0),
    more = false,
    onReveal = () => {},
    onCopyPath = () => {},
    onClose = () => {},
  } = $props();

  const maxScale = 8;
  let dialogEl;
  let nameEl;
  let stage = $state(null);
  let stageWidth = $state(0);
  let stageHeight = $state(0);
  let natural = $state({ width: 0, height: 0 });
  // scale 0 means fit to the stage; otherwise pixels per image pixel.
  let scale = $state(0);
  let offset = $state({ x: 0, y: 0 });
  let dragging = $state(false);
  let failed = $state(false);

  let count = $derived(items.length);
  let item = $derived(items[index]);
  let src = $derived(previewUrl(item));
  let name = $derived(item.rel_path.split('\\').pop());

  let fitScale = $derived(
    natural.width && stageWidth && stageHeight
      ? Math.min(1, stageWidth / natural.width, stageHeight / natural.height)
      : 1
  );
  let shown = $derived(scale || fitScale);
  let zoomed = $derived(shown > fitScale + 0.001);

  // Where the image sits: centred on an axis it does not fill, otherwise
  // clamped so an edge never pulls inside the stage.
  let position = $derived.by(() => {
    const clampAxis = (value, size, room) =>
      size <= room ? (room - size) / 2 : Math.min(0, Math.max(room - size, value));
    return {
      x: clampAxis(offset.x, natural.width * shown, stageWidth),
      y: clampAxis(offset.y, natural.height * shown, stageHeight),
    };
  });

  onMount(() => {
    // A modal dialog, so that it covers the summary when opened from there.
    dialogEl.showModal();
    // The name takes the focus, so no control opens with a ring around it.
    nameEl.focus();
  });

  // Each new image starts fitted.
  $effect.pre(() => {
    void src;
    scale = 0;
    offset = { x: 0, y: 0 };
    natural = { width: 0, height: 0 };
    failed = false;
  });

  function step(by) {
    index = (index + by + count) % count;
  }

  // Zooms to next, keeping the image point under (x, y) in the stage still.
  function zoomTo(next, x = stageWidth / 2, y = stageHeight / 2) {
    if (!natural.width) return;
    const target = Math.min(maxScale, Math.max(fitScale, next));
    const from = position;
    const ratio = target / shown;
    offset = { x: x - (x - from.x) * ratio, y: y - (y - from.y) * ratio };
    scale = target <= fitScale + 0.001 ? 0 : target;
  }

  function stagePoint(event) {
    const rect = stage.getBoundingClientRect();
    return [event.clientX - rect.left, event.clientY - rect.top];
  }

  function handleWheel(event) {
    event.preventDefault();
    zoomTo(shown * Math.exp(-event.deltaY * 0.0015), ...stagePoint(event));
  }

  function startPan(event) {
    if (event.button !== 0 || !zoomed) return;
    event.preventDefault();
    const target = event.currentTarget;
    target.setPointerCapture(event.pointerId);
    dragging = true;
    const start = { x: event.clientX, y: event.clientY, from: position };
    const move = (moveEvent) => {
      offset = {
        x: start.from.x + moveEvent.clientX - start.x,
        y: start.from.y + moveEvent.clientY - start.y,
      };
    };
    const end = () => {
      dragging = false;
      offset = position;
      target.removeEventListener('pointermove', move);
      target.removeEventListener('pointerup', end);
      target.removeEventListener('pointercancel', end);
    };
    target.addEventListener('pointermove', move);
    target.addEventListener('pointerup', end);
    target.addEventListener('pointercancel', end);
  }

  const keys = {
    ArrowRight: () => step(1),
    ArrowDown: () => step(1),
    ArrowLeft: () => step(-1),
    ArrowUp: () => step(-1),
    Home: () => (index = 0),
    End: () => (index = count - 1),
    0: () => zoomTo(fitScale),
    1: () => zoomTo(1),
    '+': () => zoomTo(shown * 1.25),
    '=': () => zoomTo(shown * 1.25),
    '-': () => zoomTo(shown / 1.25),
  };

  function handleKeydown(event) {
    if (event.ctrlKey || event.metaKey || event.altKey || !keys[event.key]) return;
    event.preventDefault();
    keys[event.key]();
  }
</script>

<dialog
  class="viewer"
  bind:this={dialogEl}
  aria-label={`File ${index + 1} of ${count}`}
  onkeydown={handleKeydown}
  onclose={onClose}
>
  <div class="bar">
    {#if count > 1}
      <span class="count tabular">
        {formatNumber(index + 1)} / {formatNumber(count)}{more ? '+' : ''}
      </span>
    {/if}
    <span class="name path-text" title={item.rel_path} tabindex="-1" bind:this={nameEl}>
      {name}
    </span>
    <div class="zoom" role="group" aria-label="Zoom">
      <button
        type="button"
        onclick={() => zoomTo(shown / 1.25)}
        disabled={!zoomed}
        aria-label="Zoom out"
        title="Zoom out (-)"
      >
        <Icon name="remove" size={16} />
      </button>
      <button
        class="level"
        type="button"
        onclick={() => zoomTo(zoomed ? fitScale : 1)}
        disabled={!natural.width}
        title={zoomed ? 'Fit to window (0)' : 'Actual pixels (1)'}
      >
        {zoomed ? '' : 'Fit · '}{Math.round(shown * 100)}%
      </button>
      <button
        type="button"
        onclick={() => zoomTo(shown * 1.25)}
        disabled={!natural.width || shown >= maxScale}
        aria-label="Zoom in"
        title="Zoom in (+)"
      >
        <Icon name="add" size={16} />
      </button>
    </div>
    <button class="text-button" type="button" onclick={() => onCopyPath(item)}>Copy path</button>
    <button class="text-button" type="button" onclick={() => onReveal(item)}>Reveal</button>
    <button
      class="icon-button"
      type="button"
      onclick={() => dialogEl.close()}
      aria-label="Close the viewer"
      title="Close (Esc)"
    >
      <Icon name="close" size={18} />
    </button>
  </div>

  <div class="body">
    {#if count > 1}
      <button class="step" type="button" onclick={() => step(-1)} aria-label="Previous">
        <Icon name="chevronLeft" size={24} />
      </button>
    {/if}
    <div
      class={['stage', zoomed && 'zoomed', dragging && 'dragging']}
      bind:this={stage}
      bind:clientWidth={stageWidth}
      bind:clientHeight={stageHeight}
      role="presentation"
      onwheel={handleWheel}
      ondblclick={(event) => zoomTo(zoomed ? fitScale : 1, ...stagePoint(event))}
      onpointerdown={startPan}
    >
      {#key src}
        {#if failed}
          <p class="notice">
            This file cannot be shown. It may be damaged or gone, or need a tool that is not
            installed.
          </p>
        {:else}
          {#if !natural.width}<p class="notice">Loading…</p>{/if}
          <img
            {src}
            alt={name}
            draggable="false"
            onload={(event) =>
              (natural = {
                width: event.currentTarget.naturalWidth,
                height: event.currentTarget.naturalHeight,
              })}
            onerror={() => (failed = true)}
            style:width={natural.width ? `${natural.width}px` : undefined}
            style:height={natural.height ? `${natural.height}px` : undefined}
            style:transform={`translate(${position.x}px, ${position.y}px) scale(${shown})`}
            style:visibility={natural.width ? 'visible' : 'hidden'}
          />
        {/if}
      {/key}
    </div>
    {#if count > 1}
      <button class="step" type="button" onclick={() => step(1)} aria-label="Next">
        <Icon name="chevronRight" size={24} />
      </button>
    {/if}
  </div>

  <div class="footer">
    <div class="finding">
      <span class={`pill pill-${item.status}`}>{statusLabel(item.status)}</span>
      <span class="found" title={item.message}>{codeLabel(item.code)}{item.status === 'ok' ? '' : ` · ${item.message}`}</span>
    </div>
    <div class="facts tabular">
      {#if item.media_kind === 'video'}<span>First frame only</span>{/if}
      <span>{formatBytes(item.size_bytes)}</span>
      <span>{count > 1 ? '← → to step · ' : ''}Wheel to zoom · Esc to close</span>
    </div>
  </div>
</dialog>

<style>
  .viewer {
    width: 100vw;
    height: 100vh;
    max-width: none;
    max-height: none;
    margin: 0;
    padding: 0;
    border: 0;
    background: #0a0f0dfc;
    color: #ecf2ed;
    animation: enter-fade 130ms ease-out;
  }

  .viewer[open] {
    display: flex;
    flex-direction: column;
  }

  .viewer::backdrop {
    background: transparent;
  }

  .bar {
    display: flex;
    align-items: center;
    gap: var(--space-4);
    padding: var(--space-3) var(--space-6);
  }

  .count {
    flex: none;
    font-weight: 500;
  }

  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    color: #bfc9c3;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .name:focus {
    outline: none;
  }

  .viewer .icon-button {
    color: #ecf2ed;
  }

  .text-button {
    min-height: var(--control);
    font-weight: 500;
    white-space: nowrap;
  }

  .text-button:hover {
    text-decoration: underline;
    text-underline-offset: 2px;
  }

  .zoom {
    display: inline-flex;
    flex: none;
    align-items: center;
    border-radius: var(--radius-button);
    background: #ffffff14;
    overflow: hidden;
  }

  .zoom button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: var(--control);
    height: var(--control);
    font-variant-numeric: tabular-nums;
  }

  .zoom .level {
    width: auto;
    min-width: 92px;
    padding: 0 var(--space-2);
    font-weight: 500;
  }

  .zoom button:hover:not(:disabled),
  .viewer .icon-button:hover {
    background: #ffffff1f;
    color: #ecf2ed;
  }

  .zoom button:disabled {
    color: #ecf2ed66;
  }

  .body {
    display: flex;
    flex: 1;
    align-items: center;
    gap: var(--space-3);
    min-height: 0;
    padding: 0 var(--space-4);
  }

  .stage {
    position: relative;
    flex: 1;
    align-self: stretch;
    min-width: 0;
    overflow: hidden;
    cursor: zoom-in;
    touch-action: none;
  }

  .stage.zoomed {
    cursor: grab;
  }

  .stage.dragging {
    cursor: grabbing;
  }

  .stage img {
    position: absolute;
    top: 0;
    left: 0;
    max-width: none;
    border-radius: var(--radius-cell);
    transform-origin: 0 0;
    user-select: none;
  }

  .notice {
    position: absolute;
    inset: 0;
    display: grid;
    place-content: center;
    max-width: 420px;
    margin: auto;
    color: #bfc9c3;
    text-align: center;
  }

  .step {
    display: inline-flex;
    flex: none;
    align-items: center;
    justify-content: center;
    width: 44px;
    height: 64px;
    border-radius: var(--radius-button);
    background: #ffffff14;
  }

  .step:hover {
    background: #ffffff29;
  }

  .footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-4);
    padding: var(--space-2) var(--space-6) var(--space-3);
    font-size: var(--text-caption);
    line-height: 16px;
  }

  .finding {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-width: 0;
  }

  .found {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .facts {
    display: flex;
    flex: none;
    gap: var(--space-4);
    color: #a4aea8;
  }
</style>
