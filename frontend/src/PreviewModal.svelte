<script>
  import Icon from './Icon.svelte';
  import { previewUrl } from './bridge.js';
  import { formatBytes } from './format.js';

  let { finding, onClose, onReveal } = $props();
  let zoomed = $state(false);

  function onKey(e) {
    if (e.key === 'Escape') onClose();
  }
</script>

<svelte:window onkeydown={onKey} />

{#if finding}
  <div class="overlay" role="dialog" aria-modal="true" aria-label={finding.rel_path}>
    <div class="modal-head">
      <div class="head-info">
        <strong class="modal-title">{finding.rel_path}</strong>
        <span class="modal-meta tabular">
          {formatBytes(finding.size_bytes)} · {finding.message}
        </span>
      </div>
      <div class="head-actions">
        <button type="button" class="button secondary compact" onclick={() => onReveal(finding.rel_path)}>
          <Icon name="folder" size={16} />
          Reveal
        </button>
        <button type="button" class="icon-button" onclick={onClose} aria-label="Close preview">
          <Icon name="close" size={20} />
        </button>
      </div>
    </div>

    <button type="button" class="modal-stage" onclick={() => (zoomed = !zoomed)}>
      <img
        class={[zoomed && 'zoomed']}
        src={previewUrl(finding.rel_path)}
        alt={finding.rel_path}
      />
    </button>
  </div>
{/if}

<style>
  .overlay {
    position: fixed;
    inset: 0;
    z-index: 50;
    background: var(--color-scrim);
    backdrop-filter: blur(12px);
    display: flex;
    flex-direction: column;
    padding: 18px;
    gap: 12px;
  }

  .modal-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 14px;
    border-radius: var(--radius-card);
    background: var(--color-sheet);
    border: 1px solid var(--color-edge);
    box-shadow: var(--shadow-float);
  }

  .head-info {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .modal-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .modal-meta {
    font-size: var(--text-caption);
    color: var(--color-subtle);
  }

  .head-actions {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .modal-stage {
    flex: 1;
    min-height: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    overflow: auto;
    border-radius: var(--radius-pane);
    background: #101211;
    cursor: zoom-in;
  }

  .modal-stage img {
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
  }

  .modal-stage img.zoomed {
    max-width: none;
    max-height: none;
    cursor: zoom-out;
  }
</style>
