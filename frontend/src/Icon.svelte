<script>
  import { icons } from './icons.js';
  let { name, size = 18 } = $props();
</script>

<svg viewBox="0 -960 960 960" width={size} height={size} aria-hidden="true" class="icon">
  <path d={icons[name] || icons.dot} fill="currentColor" />
</svg>

<style>
  .icon {
    display: inline-block;
    flex-shrink: 0;
  }
</style>
