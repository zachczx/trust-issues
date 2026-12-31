<script>
  import { untrack } from 'svelte';
  import Icon from './Icon.svelte';
  import { codeLabel, formatNumber, formatTime, statusLabel } from './format.js';
  import { countLines, logFilters, readLine } from './log.js';

  // One run's log, newest first, with the counts that filter it. While a run is
  // on, the list holds still when it is pointed at or scrolled down, so a line
  // does not move from under the pointer.
  let {
    entries = [],
    limit = 400,
    verbose = false,
    live = false,
    onOpenFile = () => {},
    onShowFindings = () => {},
    onMenu = () => {},
  } = $props();

  let filter = $state('all');
  let listEl = $state(null);
  let hovering = $state(false);
  let scrolled = $state(false);
  let frozen = $state.raw(null);

  let holds = $derived(live && (hovering || scrolled));
  $effect(() => {
    if (holds) {
      untrack(() => (frozen ??= entries));
    } else {
      frozen = null;
    }
  });

  let source = $derived(frozen ?? entries);
  let pending = $derived.by(() => {
    if (!frozen) return 0;
    const newest = frozen.at(-1)?.id;
    return entries.length - 1 - entries.findIndex((entry) => entry.id === newest);
  });
  let counts = $derived(countLines(source));
  let chips = $derived(logFilters.filter(([level]) => counts[level] || filter === level));
  let rows = $derived(
    source
      .map((entry) => ({ entry, ...readLine(entry) }))
      .filter((row) => filter === 'all' || (row.entry.level === filter && row.path))
      .reverse()
  );

  function showLatest() {
    frozen = null;
    scrolled = false;
    hovering = false;
    if (listEl) listEl.scrollTop = 0;
  }

  function iconFor(level) {
    if (level === 'ok') return 'check';
    return level === 'info' ? 'dot' : 'priority';
  }
</script>

{#if chips.length}
  <div class="chips" role="group" aria-label="Filter the log">
    {#if filter !== 'all'}
      <button class="chip" type="button" onclick={() => (filter = 'all')}>All</button>
    {/if}
    {#each chips as [level, one, many] (level)}
      <button
        class="chip tabular"
        type="button"
        aria-pressed={filter === level}
        onclick={() => (filter = filter === level ? 'all' : level)}
      >
        {formatNumber(counts[level])}
        {counts[level] === 1 ? one : many}
      </button>
    {/each}
  </div>
{/if}

{#if source.length >= limit}
  <p class="note">
    Only the latest lines are kept here.
    <button class="link" type="button" onclick={() => onShowFindings(filter)}>
      Show every file in the list
    </button>
  </p>
{/if}

<div class="log-wrap">
  {#if pending > 0}
    <button class="latest tabular" type="button" onclick={showLatest}>
      {formatNumber(pending)} new {pending === 1 ? 'line' : 'lines'}
    </button>
  {/if}
  <ul
    class="log-list"
    bind:this={listEl}
    onscroll={() => (scrolled = listEl.scrollTop > 8)}
    onpointerenter={() => (hovering = true)}
    onpointerleave={() => (hovering = false)}
  >
    {#each rows as { entry, path, message, code } (entry.id)}
      <li oncontextmenu={(event) => onMenu(event, { entry, path, message, code })}>
        <span class="log-badge" data-level={entry.level} aria-hidden="true">
          <Icon name={iconFor(entry.level)} size={13} />
        </span>
        <div class="log-words">
          {#if path && !verbose}
            <button class="log-file" type="button" title={path} onclick={() => onOpenFile({ path, message, code, level: entry.level })}>
              {path}
            </button>
            <small title={message}>
              <span class="visually-hidden">{statusLabel(entry.level)}:</span>
              {codeLabel(code)}
            </small>
          {:else}
            <span class={['log-text', verbose && 'mono']}>{entry.message}</span>
          {/if}
        </div>
        <span class="log-time tabular">{formatTime(entry.ts)}</span>
      </li>
    {:else}
      <li class="none">{filter === 'all' ? 'No runs yet.' : 'No lines match this filter.'}</li>
    {/each}
  </ul>
</div>

<style>
  .chips {
    display: flex;
    flex-wrap: wrap;
    flex: none;
    gap: 6px;
  }

  .chip {
    min-height: var(--control);
    padding: 0 var(--space-3);
    border: 1px solid var(--color-outline);
    border-radius: var(--radius-button);
    color: var(--color-muted);
    font-weight: 500;
    transition: border-radius var(--spring-fast);
  }

  .chip:active {
    border-radius: var(--radius-pressed);
    transition-duration: 80ms;
  }

  .chip:hover {
    background: var(--color-inset-hover);
    color: var(--color-ink);
  }

  .chip[aria-pressed='true'] {
    border-color: transparent;
    background: var(--color-tonal);
    color: var(--color-tonal-ink);
  }

  .note {
    flex: none;
    margin: 0;
    color: var(--color-subtle);
    font-size: var(--text-caption);
    line-height: 16px;
  }

  .link {
    color: var(--color-action);
    font-weight: 500;
    text-decoration: underline;
    text-underline-offset: 2px;
  }

  .log-wrap {
    position: relative;
    display: flex;
    flex: 1;
    min-height: 120px;
  }

  .latest {
    position: absolute;
    top: 4px;
    left: 50%;
    translate: -50% 0;
    z-index: 1;
    min-height: 28px;
    padding: 0 var(--space-3);
    border-radius: var(--radius-full);
    background: var(--color-toast);
    color: var(--color-toast-ink);
    font-size: var(--text-caption);
    font-weight: 500;
    box-shadow: var(--shadow-float);
  }

  .log-list {
    flex: 1;
    min-width: 0;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    list-style: none;
    scrollbar-color: var(--color-rule) transparent;
  }

  li {
    display: grid;
    grid-template-columns: 18px minmax(0, 1fr) auto;
    align-items: start;
    gap: var(--space-2);
    padding: 5px 6px;
    font-size: var(--text-caption);
    line-height: 16px;
  }

  li:not(.none) {
    content-visibility: auto;
    contain-intrinsic-height: auto 42px;
  }

  /* The newest line. The ones under it have already arrived. */
  li:first-child {
    animation: enter-down 160ms ease-out;
  }

  li.none {
    display: block;
    color: var(--color-subtle);
  }

  .log-badge {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    color: var(--color-subtle);
  }

  .log-badge[data-level='ok'] {
    color: var(--color-success);
  }

  .log-badge[data-level='warn'] {
    background: var(--color-alert-fill);
    color: var(--color-alert-fill-ink);
  }

  .log-badge[data-level='unverified'] {
    background: var(--color-warn-surface);
    color: var(--color-warn-ink);
  }

  .log-badge[data-level='error'] {
    background: var(--color-error-surface);
    color: var(--color-error-ink);
  }

  .log-words {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    min-width: 0;
  }

  .log-file {
    max-width: 100%;
    color: var(--color-ink);
    line-height: 16px;
    text-align: left;
    overflow-wrap: anywhere;
  }

  .log-file:hover {
    text-decoration: underline;
    text-underline-offset: 2px;
  }

  small {
    color: var(--color-subtle);
    font-size: inherit;
  }

  .log-text {
    color: var(--color-ink);
    overflow-wrap: anywhere;
  }

  .log-time {
    color: var(--color-subtle);
    white-space: nowrap;
  }
</style>
