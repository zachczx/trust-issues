<script>
  import { onMount } from 'svelte';

  // Asked when the window is closed during an audit. stopping says that the audit
  // is on its way to stopping, which waits for the files being read.
  let { stopping = false, onStop = () => {}, onForce = () => {}, onKeep = () => {} } = $props();

  let dialogEl;
  let keepEl = $state(null);
  onMount(() => {
    dialogEl.showModal();
    keepEl?.focus();
  });
</script>

<dialog bind:this={dialogEl} aria-labelledby="close-title" onclose={onKeep}>
  <div class="modal">
    <h2 id="close-title">{stopping ? 'Stopping the audit…' : 'Stop the audit and close?'}</h2>
    <p>
      {stopping
        ? 'The window closes once the files being read are done. A long video can take minutes.'
        : 'What was checked so far is saved, and you can resume from there next time.'}
    </p>
    <div class="actions">
      {#if stopping}
        <button class="button secondary" type="button" onclick={onForce}>Close now</button>
      {:else}
        <button class="button secondary" type="button" onclick={onStop}>Stop and close</button>
        <button
          class="button primary"
          type="button"
          bind:this={keepEl}
          onclick={() => dialogEl.close()}
        >
          Keep running
        </button>
      {/if}
    </div>
  </div>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 48px));
    margin: auto;
    padding: 0;
    border: 0;
    border-radius: var(--radius-pane);
    background: transparent;
    color: var(--color-ink);
    overflow: visible;
    animation: enter-up 150ms cubic-bezier(0, 0, 0, 1);
  }

  dialog::backdrop {
    background: var(--color-scrim);
  }

  .modal {
    padding: var(--space-5) var(--space-6);
    border: 1px solid var(--color-rule);
    border-radius: var(--radius-pane);
    background: var(--color-canvas);
    box-shadow: var(--shadow-overlay);
  }

  h2 {
    margin: 0;
    font-size: var(--text-title);
    font-variation-settings: var(--font-round);
    line-height: 32px;
  }

  p {
    margin: var(--space-1) 0 var(--space-5);
    color: var(--color-muted);
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: var(--space-2);
  }

  .actions .button.primary {
    min-height: var(--control);
    font-size: var(--text-body);
    line-height: 20px;
  }
</style>
