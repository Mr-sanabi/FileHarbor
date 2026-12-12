<script lang="ts">
  import { categories, formatBytes } from './types';
  import type { Category, Snapshot } from './types';

  let {
    totals,
    active,
    phase,
    fileCount,
    totalBytes,
    onselect,
  }: {
    totals: number[];
    active: Category | null;
    phase: Snapshot['scan']['phase'];
    fileCount: number;
    totalBytes: number;
    onselect: (category: Category) => void;
  } = $props();

  type Item = (typeof categories)[number] & { bytes: number };
  type Tile = Item & { left: number; top: number; width: number; height: number };

  function layout(items: Item[], left = 0, top = 0, width = 100, height = 100): Tile[] {
    if (!items.length) return [];
    if (items.length === 1) return [{ ...items[0], left, top, width, height }];

    // Divide the longer edge in proportion to each contiguous group's bytes.
    const total = items.reduce((sum, item) => sum + item.bytes, 0);
    let split = 1;
    let firstGroup = items[0].bytes;
    while (split < items.length - 1) {
      const next = firstGroup + items[split].bytes;
      if (Math.abs(total / 2 - next) >= Math.abs(total / 2 - firstGroup)) break;
      firstGroup = next;
      split += 1;
    }
    const first = items.slice(0, split);
    const second = items.slice(split);
    const ratio = firstGroup / total;
    if (width >= height) {
      const cut = width * ratio;
      return [
        ...layout(first, left, top, cut, height),
        ...layout(second, left + cut, top, width - cut, height),
      ];
    }
    const cut = height * ratio;
    return [
      ...layout(first, left, top, width, cut),
      ...layout(second, left, top + cut, width, height - cut),
    ];
  }

  const tiles = $derived(
    layout(
      categories
        .map((item, index) => ({ ...item, bytes: totals[index] ?? 0 }))
        .filter(({ bytes }) => bytes > 0),
    ),
  );
  let focusedCategory = $state<Category | null>(null);
  const focusedTile = $derived(tiles.find((tile) => tile.id === focusedCategory));
</script>

<section class="treemap-panel" aria-labelledby="treemap-title">
  <header class="treemap-heading">
    <div>
      <h2 id="treemap-title">Space by category</h2>
      <span class="treemap-scope">Entire catalog</span>
    </div>
    <div class="treemap-summary">
      <strong class="stat-value">{formatBytes(totalBytes)}</strong>
      <span><span class="stat-value">{fileCount.toLocaleString('en-US')}</span> items</span>
    </div>
    {#if focusedTile}
      <div class="treemap-focus-label" aria-hidden="true">
        <strong>{focusedTile.label}</strong>
        <span>{formatBytes(focusedTile.bytes)}</span>
      </div>
    {/if}
  </header>
  <div class="treemap" role="group" aria-label="Catalog size categories">
    {#each tiles as tile (tile.id)}
      <button
        type="button"
        class="treemap-tile"
        style:left={`${tile.left}%`}
        style:top={`${tile.top}%`}
        style:width={`${tile.width}%`}
        style:height={`${tile.height}%`}
        style:--tile-color={tile.color}
        aria-label={`View ${tile.label}, ${formatBytes(tile.bytes)}`}
        aria-pressed={active === tile.id}
        title={`${tile.label}: ${formatBytes(tile.bytes)}`}
        onfocus={() => (focusedCategory = tile.id)}
        onblur={() => (focusedCategory = null)}
        onclick={() => onselect(tile.id)}
      >
        <span class="treemap-tile-label" aria-hidden="true">
          <strong>{active === tile.id ? '✓ ' : ''}{tile.label}</strong>
          <span>{formatBytes(tile.bytes)}</span>
        </span>
      </button>
    {:else}
      <p class="treemap-empty">
        {phase === 'scanning'
          ? 'Waiting for the first results…'
          : phase === 'completed'
            ? 'No sizes to chart for this scan.'
            : phase === 'stopped' || phase === 'failed'
              ? 'No sizes gathered before the scan ended.'
              : 'Run a scan to chart catalog sizes.'}
      </p>
    {/each}
  </div>
</section>
